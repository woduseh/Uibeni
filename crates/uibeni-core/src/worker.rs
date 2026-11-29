use crate::{
    comfyui::{sha256_hex, ComfyUiClient},
    config::RuntimeConfig,
    error::{Result, UibeniError},
    manifest::load_manifest,
    novelai::{
        build_novelai_request, encode_image_as_png, normalize_nai_reference_canvas, NovelAiClient,
    },
    planner::{resolve_slot_plan, ResolvedSlot},
    profile::{
        load_profile, resolve_comfyui_spec, resolve_novelai_spec, ImageBindingRef, RenderProfile,
        ResolvedComfyValue, NOVELAI_DEFAULT_JITTER_MIN_MS,
    },
    store::{
        now_epoch_ms, AtelierStore, CandidateRecord, JobRecord, JobStatus, DEFAULT_LEASE_TTL_MS,
    },
    write_atomic,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Debug, Clone)]
pub struct WorkerOptions {
    pub lease_ttl_ms: i64,
    pub heartbeat_interval_ms: u64,
    pub min_jitter_floor_ms: u64,
}

impl Default for WorkerOptions {
    fn default() -> Self {
        Self {
            lease_ttl_ms: DEFAULT_LEASE_TTL_MS,
            heartbeat_interval_ms: 2_000,
            min_jitter_floor_ms: NOVELAI_DEFAULT_JITTER_MIN_MS,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkerRunReport {
    pub acquired: bool,
    pub fenced_stale_jobs: usize,
    pub processed: usize,
    pub completed: usize,
    pub failed: usize,
    pub uncertain: usize,
}

struct LeaseHeartbeatGuard {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    workspace_dir: PathBuf,
    worker_id: String,
}

impl LeaseHeartbeatGuard {
    fn start(
        workspace_dir: &Path,
        worker_id: String,
        ttl_ms: i64,
        interval_ms: u64,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let ws = workspace_dir.to_path_buf();
        let wid = worker_id.clone();
        let sleep_step = Duration::from_millis(interval_ms.clamp(100, 5_000));

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                thread::sleep(sleep_step);
                if stop_bg.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(store) = AtelierStore::open(&ws) {
                    let _ = store.refresh_lease(&wid, ttl_ms);
                }
            }
        });

        Self {
            stop,
            handle: Some(handle),
            workspace_dir: workspace_dir.to_path_buf(),
            worker_id,
        }
    }
}

impl Drop for LeaseHeartbeatGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        if let Ok(store) = AtelierStore::open(&self.workspace_dir) {
            let _ = store.release_lease(&self.worker_id);
        }
    }
}

pub fn ensure_worker_spawned(workspace_dir: &Path) -> Result<bool> {
    let store = AtelierStore::open(workspace_dir)?;
    if store.has_active_lease()? {
        return Ok(false);
    }
    let bin = resolve_uibeni_cli_bin()?;
    let mut cmd = Command::new(bin);
    cmd.arg("worker")
        .arg("--workspace")
        .arg(workspace_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Win32 CreateProcessW: CREATE_NO_WINDOW (0x08000000) | CREATE_NEW_PROCESS_GROUP (0x00000200).
        // DETACHED_PROCESS must NOT be combined with CREATE_NO_WINDOW (returns ERROR_INVALID_PARAMETER).
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }

    cmd.spawn()?;
    Ok(true)
}

fn resolve_uibeni_cli_bin() -> Result<PathBuf> {
    if let Ok(custom) = env::var("UIBENI_CLI_BIN") {
        let p = PathBuf::from(custom.trim());
        if p.is_file() {
            return Ok(p);
        }
    }
    let current = env::current_exe()?;
    let stem = current
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if stem == "uibeni" {
        return Ok(current);
    }
    if let Some(dir) = current.parent() {
        let sibling = dir.join(if cfg!(windows) { "uibeni.exe" } else { "uibeni" });
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    Ok(current)
}

pub fn run_worker_until_idle(
    workspace_dir: &Path,
    runtime: &RuntimeConfig,
    options: &WorkerOptions,
) -> Result<WorkerRunReport> {
    let mut store = AtelierStore::open(workspace_dir)?;
    let worker_id = format!("worker-{}", uuid::Uuid::new_v4().simple());
    let (acquired, fenced) =
        store.acquire_lease(&worker_id, std::process::id(), options.lease_ttl_ms)?;

    let mut report = WorkerRunReport {
        acquired,
        fenced_stale_jobs: fenced,
        ..Default::default()
    };
    if !acquired {
        return Ok(report);
    }

    let _heartbeat = LeaseHeartbeatGuard::start(
        workspace_dir,
        worker_id,
        options.lease_ttl_ms,
        options.heartbeat_interval_ms,
    );

    let mut last_nai_finished: Option<Instant> = None;

    while let Some(job) = store.claim_next_queued_job()? {
        report.processed += 1;
        match execute_single_job(
            workspace_dir,
            &mut store,
            runtime,
            options,
            &job,
            &mut last_nai_finished,
        ) {
            Ok(()) => report.completed += 1,
            Err(UibeniError::Backend {
                code,
                message,
                uncertain,
                ..
            }) => {
                if uncertain {
                    let _ = store.mark_job_uncertain(&job.id, &code, &message, None);
                    report.uncertain += 1;
                } else if code == "COMFYUI_CANCELLED" {
                    let _ = store.mark_job_cancelled(&job.id);
                } else {
                    let _ = store.fail_job(&job.id, &code, &message, None);
                    report.failed += 1;
                }
            }
            Err(err) => {
                let _ = store.fail_job(&job.id, "JOB_EXECUTION_ERROR", &err.to_string(), None);
                report.failed += 1;
            }
        }
    }

    Ok(report)
}

fn execute_single_job(
    workspace_dir: &Path,
    store: &mut AtelierStore,
    runtime: &RuntimeConfig,
    options: &WorkerOptions,
    job: &JobRecord,
    last_nai_finished: &mut Option<Instant>,
) -> Result<()> {
    let manifest = load_manifest(workspace_dir)?;
    let plan = resolve_slot_plan(&manifest)?;
    let slot = plan
        .slots
        .iter()
        .find(|s| s.id == job.slot_id)
        .ok_or_else(|| {
            UibeniError::NotFound(format!("slot '{}' not found in manifest", job.slot_id))
        })?;
    let profile = load_profile(workspace_dir, &job.profile_path)?;

    match profile {
        RenderProfile::Novelai(nai_profile) => {
            execute_novelai_job(
                workspace_dir,
                store,
                runtime,
                options,
                job,
                slot,
                &nai_profile,
                last_nai_finished,
            )
        }
        RenderProfile::Comfyui(comfy_profile) => {
            execute_comfyui_job(workspace_dir, store, runtime, job, slot, &comfy_profile)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_novelai_job(
    workspace_dir: &Path,
    store: &mut AtelierStore,
    runtime: &RuntimeConfig,
    options: &WorkerOptions,
    job: &JobRecord,
    slot: &ResolvedSlot,
    profile: &crate::profile::NovelAiProfile,
    last_nai_finished: &mut Option<Instant>,
) -> Result<()> {
    let token = runtime.novelai_token.clone().ok_or_else(|| UibeniError::Backend {
        backend: "novelai",
        code: "NOVELAI_TOKEN_MISSING".to_string(),
        message: "NovelAI API token is not configured (set NOVELAI_API_TOKEN or run `uibeni auth set-novelai-token`)".to_string(),
        uncertain: false,
    })?;

    let spec = resolve_novelai_spec(profile, slot)?;

    if let Some(prev) = *last_nai_finished {
        let min_ms = spec.jitter_min_ms.max(options.min_jitter_floor_ms);
        let max_ms = spec.jitter_max_ms.max(min_ms);
        let target_ms = random_range_u64(min_ms, max_ms);
        let elapsed = prev.elapsed();
        let delay = Duration::from_millis(target_ms);
        if delay > elapsed {
            thread::sleep(delay - elapsed);
        }
    }

    let mut normalized_refs = Vec::with_capacity(spec.references.len());
    for r in &spec.references {
        let path = resolve_image_binding_path(workspace_dir, store, &r.source)?;
        let raw_bytes = fs::read(&path)?;
        let canvas_png = normalize_nai_reference_canvas(&raw_bytes)?;
        normalized_refs.push(canvas_png);
    }

    let img2img_png = if let Some(ref i2i) = spec.img2img {
        let path = resolve_image_binding_path(workspace_dir, store, &i2i.source)?;
        let raw_bytes = fs::read(&path)?;
        Some(encode_image_as_png(&raw_bytes)?)
    } else {
        None
    };

    let payload = build_novelai_request(&spec, job.seed, &normalized_refs, img2img_png.as_deref());
    let client = NovelAiClient::new(runtime.novelai_url.clone(), token, spec.timeout_ms);

    let output = client.generate_image(&payload, || store.mark_job_submitting(&job.id));
    *last_nai_finished = Some(Instant::now());
    let output = output?;

    let meta = json!({
        "backend": "novelai",
        "model": spec.model,
        "width": spec.width,
        "height": spec.height,
        "steps": spec.steps,
        "scale": spec.scale,
        "sampler": spec.sampler,
        "seed": job.seed,
        "base_caption": spec.base_caption,
        "references": spec.references.len(),
        "img2img": spec.img2img.is_some(),
    });
    save_candidate_and_complete(
        store,
        job,
        &output.bytes,
        &output.ext,
        output.width,
        output.height,
        meta,
    )
}

fn execute_comfyui_job(
    workspace_dir: &Path,
    store: &mut AtelierStore,
    runtime: &RuntimeConfig,
    job: &JobRecord,
    slot: &ResolvedSlot,
    profile: &crate::profile::ComfyUiProfile,
) -> Result<()> {
    let spec = resolve_comfyui_spec(workspace_dir, profile, slot)?;
    let client = ComfyUiClient::new(
        runtime.comfyui_url.clone(),
        runtime.comfyui_auth_header.clone(),
        spec.timeout_ms,
    );

    let mut workflow = spec.workflow_template.clone();
    let mut had_image_upload = false;
    for binding in &spec.bindings {
        let val = match &binding.value {
            ResolvedComfyValue::Json(v) => v.clone(),
            ResolvedComfyValue::Seed { offset } => {
                let effective = (job.seed as i64).saturating_add(*offset).max(0);
                Value::from(effective)
            }
            ResolvedComfyValue::Image(img_ref) => {
                let local_path = resolve_image_binding_path(workspace_dir, store, img_ref)?;
                let remote_name = client.upload_image_cached(workspace_dir, &local_path)?;
                had_image_upload = true;
                Value::String(remote_name)
            }
        };
        if let Some(inputs) = workflow
            .get_mut(&binding.node_id)
            .and_then(Value::as_object_mut)
            .and_then(|n| n.get_mut("inputs"))
            .and_then(Value::as_object_mut)
        {
            inputs.insert(binding.field.clone(), val);
        }
    }

    let prompt_id = match client.submit_prompt(&workflow, || store.mark_job_submitting(&job.id)) {
        Ok(id) => id,
        Err(err) => {
            if had_image_upload {
                let msg = err.to_string().to_ascii_lowercase();
                if msg.contains("loadimage") || msg.contains("invalid image file") {
                    let _ = client.invalidate_upload_cache(workspace_dir);
                }
            }
            return Err(err);
        }
    };

    store.mark_job_running(&job.id, Some(&prompt_id))?;

    let job_id = job.id.clone();
    let images = client.poll_until_done(
        &prompt_id,
        spec.output_node.as_deref(),
        spec.poll_interval_ms,
        spec.timeout_ms,
        || {
            store
                .get_job(&job_id)
                .ok()
                .flatten()
                .map(|j| j.status == JobStatus::Cancelled)
                .unwrap_or(false)
        },
    )?;

    let first = images.into_iter().next().ok_or_else(|| UibeniError::Backend {
        backend: "comfyui",
        code: "COMFYUI_NO_IMAGE".to_string(),
        message: "ComfyUI returned no output image".to_string(),
        uncertain: false,
    })?;

    let meta = json!({
        "backend": "comfyui",
        "workflow": spec.workflow_rel_path,
        "prompt_id": prompt_id,
        "remote_filename": first.filename,
        "seed": job.seed,
    });
    save_candidate_and_complete(
        store,
        job,
        &first.bytes,
        &first.ext,
        first.width,
        first.height,
        meta,
    )
}

pub(crate) fn save_candidate_and_complete(
    store: &mut AtelierStore,
    job: &JobRecord,
    bytes: &[u8],
    ext: &str,
    width: u32,
    height: u32,
    meta: Value,
) -> Result<()> {
    let candidate_id = format!("cand_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let file_rel_path = format!("candidates/{}/{candidate_id}.{ext}", job.slot_id);
    let full_path = store.runtime_dir().join(&file_rel_path);
    write_atomic(&full_path, bytes)?;

    let record = CandidateRecord {
        id: candidate_id,
        slot_id: job.slot_id.clone(),
        job_id: Some(job.id.clone()),
        backend: job.backend.clone(),
        profile_path: job.profile_path.clone(),
        file_rel_path,
        sha256: sha256_hex(bytes),
        width,
        height,
        seed: job.seed,
        rejected: false,
        meta,
        created_at: now_epoch_ms(),
    };
    store.complete_job_with_candidate(&job.id, &record)
}

fn resolve_image_binding_path(
    workspace_dir: &Path,
    store: &AtelierStore,
    binding: &ImageBindingRef,
) -> Result<PathBuf> {
    match binding {
        ImageBindingRef::ImageFile(rel) => {
            let full = workspace_dir.join(rel);
            if !full.is_file() {
                return Err(UibeniError::NotFound(format!(
                    "reference image '{}' not found at {}",
                    rel,
                    full.display()
                )));
            }
            Ok(full)
        }
        ImageBindingRef::WinnerSlot(target_slot) => store
            .resolve_winner_file(target_slot)?
            .map(|(_, path)| path)
            .ok_or_else(|| {
                UibeniError::Binding(format!(
                    "anchor slot '{target_slot}' has no selected winner yet"
                ))
            }),
    }
}

pub fn random_seed_u64() -> u64 {
    (uuid::Uuid::new_v4().as_u128() & 0x7FFF_FFFF) as u64
}

fn random_range_u64(min: u64, max: u64) -> u64 {
    if max <= min {
        return min;
    }
    let span = max - min + 1;
    let rand_val = (uuid::Uuid::new_v4().as_u128() as u64) % span;
    min + rand_val
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_seed_is_within_i32_positive_range_without_clamping() {
        let mut max_hits = 0usize;
        for _ in 0..64 {
            let s = random_seed_u64();
            assert!(s <= 2_147_483_647);
            if s == 2_147_483_647 {
                max_hits += 1;
            }
        }
        assert!(max_hits < 4);
    }
}
