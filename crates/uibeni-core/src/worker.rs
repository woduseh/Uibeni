use crate::{
    comfyui::{sha256_hex, ComfyImageOutput, ComfyUiClient, ComfyWsStream},
    config::RuntimeConfig,
    error::{Result, UibeniError},
    imgops::ensure_thumbnail_from_bytes,
    manifest::{load_manifest, MANIFEST_FILENAME},
    novelai::{
        build_novelai_request, encode_image_as_png, normalize_nai_reference_canvas, NovelAiClient,
    },
    planner::{resolve_slot_plan, ResolvedSlot, SlotPlanSummary},
    profile::{
        load_comfy_workflow, load_profile_with_deps, resolve_comfyui_spec_with_workflow,
        resolve_novelai_spec, ImageBindingRef, RenderProfile, ResolvedComfyUiSpec,
        ResolvedComfyValue, NOVELAI_DEFAULT_JITTER_MIN_MS,
    },
    store::{
        now_epoch_ms, runtime_dir, AtelierStore, CandidateRecord, JobRecord, JobStatus,
        DEFAULT_LEASE_TTL_MS,
    },
    write_atomic,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, UNIX_EPOCH},
};

pub const LIVE_PROGRESS_FILENAME: &str = "progress.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveProgressInfo {
    pub job_id: String,
    pub slot_id: String,
    pub backend: String,
    pub node: Option<String>,
    pub step: u32,
    pub max_steps: u32,
    pub updated_at: i64,
}

pub fn read_live_progress(workspace_dir: &Path) -> Option<LiveProgressInfo> {
    let path = runtime_dir(workspace_dir).join(LIVE_PROGRESS_FILENAME);
    let raw = fs::read_to_string(path).ok()?;
    let info: LiveProgressInfo = serde_json::from_str(&raw).ok()?;
    if now_epoch_ms().saturating_sub(info.updated_at) > 30_000 {
        return None;
    }
    Some(info)
}

fn write_live_progress(workspace_dir: &Path, info: &LiveProgressInfo) {
    let path = runtime_dir(workspace_dir).join(LIVE_PROGRESS_FILENAME);
    if let Ok(bytes) = serde_json::to_vec(info) {
        let _ = write_atomic(&path, &bytes);
    }
}

fn clear_live_progress(workspace_dir: &Path) {
    let path = runtime_dir(workspace_dir).join(LIVE_PROGRESS_FILENAME);
    if path.is_file() {
        let _ = fs::remove_file(path);
    }
}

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

#[derive(Debug, Clone, Default)]
struct LaneStats {
    processed: usize,
    completed: usize,
    failed: usize,
    uncertain: usize,
}

struct LeaseHeartbeatGuard {
    stop_signal: Arc<(Mutex<bool>, Condvar)>,
    lease_lost: Arc<AtomicBool>,
    released: AtomicBool,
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
        let stop_signal = Arc::new((Mutex::new(false), Condvar::new()));
        let stop_bg = Arc::clone(&stop_signal);
        let lease_lost = Arc::new(AtomicBool::new(false));
        let lost_bg = Arc::clone(&lease_lost);
        let ws = workspace_dir.to_path_buf();
        let wid = worker_id.clone();
        let sleep_step = Duration::from_millis(interval_ms.clamp(100, 5_000));

        let handle = thread::spawn(move || {
            let mut store_opt = AtelierStore::open_existing_lightweight(&ws).ok().flatten();
            let (lock, cvar) = &*stop_bg;
            loop {
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                if *guard {
                    break;
                }
                let (guard, _) = cvar
                    .wait_timeout(guard, sleep_step)
                    .unwrap_or_else(|e| e.into_inner());
                if *guard {
                    break;
                }
                drop(guard);

                if store_opt.is_none() {
                    store_opt = AtelierStore::open_existing_lightweight(&ws).ok().flatten();
                }
                if let Some(ref store) = store_opt {
                    match store.refresh_lease(&wid, ttl_ms) {
                        Ok(true) => {}
                        Ok(false) => {
                            lost_bg.store(true, Ordering::SeqCst);
                            break;
                        }
                        Err(_) => {
                            store_opt = None;
                        }
                    }
                }
            }
        });

        Self {
            stop_signal,
            lease_lost,
            released: AtomicBool::new(false),
            handle: Some(handle),
            workspace_dir: workspace_dir.to_path_buf(),
            worker_id,
        }
    }

    fn is_lease_lost(&self) -> bool {
        self.lease_lost.load(Ordering::SeqCst)
    }

    fn mark_released(&self) {
        self.released.store(true, Ordering::SeqCst);
    }
}

impl Drop for LeaseHeartbeatGuard {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.stop_signal;
            let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
            *stopped = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        if !self.released.load(Ordering::SeqCst) {
            if let Ok(Some(store)) = AtelierStore::open_existing_lightweight(&self.workspace_dir) {
                let _ = store.release_lease(&self.worker_id);
            }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FileStamp {
    modified_ns: u128,
    len: u64,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some(FileStamp {
        modified_ns,
        len: meta.len(),
    })
}

type CachedProfileEntry = (Vec<(PathBuf, Option<FileStamp>)>, RenderProfile);

#[derive(Default)]
struct WorkerSessionCache {
    plan_entry: Option<(Option<FileStamp>, SlotPlanSummary)>,
    profiles: HashMap<String, CachedProfileEntry>,
    comfy_workflows: HashMap<String, (Option<FileStamp>, BTreeMap<String, Value>)>,
    comfy_uploads: HashMap<(String, PathBuf, Option<FileStamp>), String>,
    nai_ref_canvases: HashMap<(PathBuf, Option<FileStamp>), Arc<Vec<u8>>>,
    nai_img2img_pngs: HashMap<(PathBuf, Option<FileStamp>), Arc<Vec<u8>>>,
}

impl WorkerSessionCache {
    fn get_or_load_plan(&mut self, workspace_dir: &Path) -> Result<&SlotPlanSummary> {
        let stamp = file_stamp(&workspace_dir.join(MANIFEST_FILENAME));
        let needs_reload = match &self.plan_entry {
            Some((cached_stamp, _)) => *cached_stamp != stamp,
            None => true,
        };
        if needs_reload {
            let manifest = load_manifest(workspace_dir)?;
            let plan = resolve_slot_plan(&manifest)?;
            self.plan_entry = Some((stamp, plan));
        }
        Ok(&self.plan_entry.as_ref().expect("plan populated").1)
    }

    fn get_or_load_profile(
        &mut self,
        workspace_dir: &Path,
        profile_path: &str,
    ) -> Result<RenderProfile> {
        if let Some((dep_stamps, profile)) = self.profiles.get(profile_path) {
            let fresh = dep_stamps
                .iter()
                .all(|(path, prev)| file_stamp(path) == *prev);
            if fresh {
                return Ok(profile.clone());
            }
        }
        let (loaded, deps) = load_profile_with_deps(workspace_dir, profile_path)?;
        let dep_stamps: Vec<(PathBuf, Option<FileStamp>)> = deps
            .into_iter()
            .map(|p| {
                let st = file_stamp(&p);
                (p, st)
            })
            .collect();
        self.profiles
            .insert(profile_path.to_string(), (dep_stamps, loaded.clone()));
        Ok(loaded)
    }

    fn get_or_load_comfy_workflow(
        &mut self,
        workspace_dir: &Path,
        workflow_path: &str,
    ) -> Result<BTreeMap<String, Value>> {
        let full = workspace_dir.join(workflow_path);
        let stamp = file_stamp(&full);
        if let Some((cached_stamp, workflow)) = self.comfy_workflows.get(workflow_path) {
            if *cached_stamp == stamp {
                return Ok(workflow.clone());
            }
        }
        let loaded = load_comfy_workflow(workspace_dir, workflow_path)?;
        self.comfy_workflows
            .insert(workflow_path.to_string(), (stamp, loaded.clone()));
        Ok(loaded)
    }

    fn get_or_upload_comfy_image(
        &mut self,
        client: &ComfyUiClient,
        store: &AtelierStore,
        local_path: &Path,
    ) -> Result<String> {
        let stamp = file_stamp(local_path);
        let key = (
            client.base_url().to_string(),
            local_path.to_path_buf(),
            stamp,
        );
        if let Some(remote_name) = self.comfy_uploads.get(&key) {
            return Ok(remote_name.clone());
        }
        let remote_name = client.upload_image_cached_with_store(store, local_path)?;
        self.comfy_uploads.insert(key, remote_name.clone());
        Ok(remote_name)
    }

    fn invalidate_comfy_uploads_for(&mut self, base_url: &str) {
        self.comfy_uploads.retain(|(url, _, _), _| url != base_url);
    }

    fn get_or_normalize_nai_ref(&mut self, path: &Path) -> Result<Arc<Vec<u8>>> {
        let stamp = file_stamp(path);
        let key = (path.to_path_buf(), stamp);
        if let Some(cached) = self.nai_ref_canvases.get(&key) {
            return Ok(Arc::clone(cached));
        }
        let raw_bytes = fs::read(path)?;
        let canvas_png = Arc::new(normalize_nai_reference_canvas(&raw_bytes)?);
        self.nai_ref_canvases.insert(key, Arc::clone(&canvas_png));
        Ok(canvas_png)
    }

    fn get_or_encode_nai_img2img(&mut self, path: &Path) -> Result<Arc<Vec<u8>>> {
        let stamp = file_stamp(path);
        let key = (path.to_path_buf(), stamp);
        if let Some(cached) = self.nai_img2img_pngs.get(&key) {
            return Ok(Arc::clone(cached));
        }
        let raw_bytes = fs::read(path)?;
        let encoded = Arc::new(encode_image_as_png(&raw_bytes)?);
        self.nai_img2img_pngs.insert(key, Arc::clone(&encoded));
        Ok(encoded)
    }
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

    let heartbeat = LeaseHeartbeatGuard::start(
        workspace_dir,
        worker_id.clone(),
        options.lease_ttl_ms,
        options.heartbeat_interval_ms,
    );

    let mut last_nai_finished: Option<Instant> = None;
    let mut nai_cache = WorkerSessionCache::default();
    let mut comfy_cache = WorkerSessionCache::default();

    loop {
        if heartbeat.is_lease_lost() {
            break;
        }

        let (nai_res, comfy_res) = thread::scope(|scope| {
            let nai_handle = scope.spawn(|| {
                run_novelai_lane(
                    workspace_dir,
                    runtime,
                    options,
                    &heartbeat,
                    &mut last_nai_finished,
                    &mut nai_cache,
                )
            });
            let comfy_handle = scope.spawn(|| {
                run_comfyui_lane(workspace_dir, runtime, &heartbeat, &mut comfy_cache)
            });
            let nai_out = nai_handle
                .join()
                .unwrap_or_else(|_| Err(UibeniError::Database("novelai lane panicked".into())));
            let comfy_out = comfy_handle
                .join()
                .unwrap_or_else(|_| Err(UibeniError::Database("comfyui lane panicked".into())));
            (nai_out, comfy_out)
        });

        for stats in [nai_res, comfy_res].into_iter().flatten() {
            report.processed += stats.processed;
            report.completed += stats.completed;
            report.failed += stats.failed;
            report.uncertain += stats.uncertain;
        }

        if heartbeat.is_lease_lost() {
            break;
        }
        if store.release_lease_if_idle(&worker_id)? {
            heartbeat.mark_released();
            break;
        }
    }

    clear_live_progress(workspace_dir);
    Ok(report)
}

fn run_novelai_lane(
    workspace_dir: &Path,
    runtime: &RuntimeConfig,
    options: &WorkerOptions,
    heartbeat: &LeaseHeartbeatGuard,
    last_nai_finished: &mut Option<Instant>,
    cache: &mut WorkerSessionCache,
) -> Result<LaneStats> {
    let Some(mut store) = AtelierStore::open_existing_lightweight(workspace_dir)? else {
        return Ok(LaneStats::default());
    };
    let mut stats = LaneStats::default();

    loop {
        if heartbeat.is_lease_lost() {
            break;
        }
        let Some(job) = store.claim_next_queued_job_for_backend("novelai")? else {
            break;
        };
        stats.processed += 1;
        let res = execute_novelai_job_dispatch(
            workspace_dir,
            &mut store,
            runtime,
            options,
            &job,
            last_nai_finished,
            cache,
        );
        record_job_outcome(&store, &job, res, &mut stats);
    }

    Ok(stats)
}

struct InFlightComfyJob {
    job: JobRecord,
    spec: ResolvedComfyUiSpec,
    prompt_id: String,
}

fn run_comfyui_lane(
    workspace_dir: &Path,
    runtime: &RuntimeConfig,
    heartbeat: &LeaseHeartbeatGuard,
    cache: &mut WorkerSessionCache,
) -> Result<LaneStats> {
    let Some(mut store) = AtelierStore::open_existing_lightweight(workspace_dir)? else {
        return Ok(LaneStats::default());
    };
    let mut stats = LaneStats::default();
    let client_id = uuid::Uuid::new_v4().to_string();
    let mut ws: Option<ComfyWsStream> = None;
    let mut ws_attempted = false;

    let mut in_flight = submit_next_comfy_job(
        workspace_dir,
        &mut store,
        runtime,
        heartbeat,
        cache,
        &client_id,
        &mut ws,
        &mut ws_attempted,
        &mut stats,
    );
    let mut prefetched: Option<InFlightComfyJob> = None;

    while let Some(current) = in_flight {
        if prefetched.is_none() && !heartbeat.is_lease_lost() {
            prefetched = submit_next_comfy_job(
                workspace_dir,
                &mut store,
                runtime,
                heartbeat,
                cache,
                &client_id,
                &mut ws,
                &mut ws_attempted,
                &mut stats,
            );
        }

        let res = await_and_save_comfy_job(
            workspace_dir,
            &mut store,
            runtime,
            heartbeat,
            &current,
            &mut ws,
        );
        record_job_outcome(&store, &current.job, res, &mut stats);

        if heartbeat.is_lease_lost() {
            break;
        }
        in_flight = prefetched.take().or_else(|| {
            submit_next_comfy_job(
                workspace_dir,
                &mut store,
                runtime,
                heartbeat,
                cache,
                &client_id,
                &mut ws,
                &mut ws_attempted,
                &mut stats,
            )
        });
    }

    Ok(stats)
}

#[allow(clippy::too_many_arguments)]
fn submit_next_comfy_job(
    workspace_dir: &Path,
    store: &mut AtelierStore,
    runtime: &RuntimeConfig,
    heartbeat: &LeaseHeartbeatGuard,
    cache: &mut WorkerSessionCache,
    client_id: &str,
    ws: &mut Option<ComfyWsStream>,
    ws_attempted: &mut bool,
    stats: &mut LaneStats,
) -> Option<InFlightComfyJob> {
    loop {
        if heartbeat.is_lease_lost() {
            return None;
        }
        let job = match store.claim_next_queued_job_for_backend("comfyui") {
            Ok(Some(j)) => j,
            Ok(None) | Err(_) => return None,
        };
        stats.processed += 1;
        match prepare_and_submit_comfy_job(
            workspace_dir,
            store,
            runtime,
            &job,
            cache,
            client_id,
            ws,
            ws_attempted,
        ) {
            Ok(submitted) => return Some(submitted),
            Err(err) => {
                record_job_outcome(store, &job, Err(err), stats);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_and_submit_comfy_job(
    workspace_dir: &Path,
    store: &AtelierStore,
    runtime: &RuntimeConfig,
    job: &JobRecord,
    cache: &mut WorkerSessionCache,
    client_id: &str,
    ws: &mut Option<ComfyWsStream>,
    ws_attempted: &mut bool,
) -> Result<InFlightComfyJob> {
    let slot = cache
        .get_or_load_plan(workspace_dir)?
        .slots
        .iter()
        .find(|s| s.id == job.slot_id)
        .cloned()
        .ok_or_else(|| {
            UibeniError::NotFound(format!("slot '{}' not found in manifest", job.slot_id))
        })?;
    let profile = cache.get_or_load_profile(workspace_dir, &job.profile_path)?;
    let RenderProfile::Comfyui(comfy_profile) = profile else {
        return Err(UibeniError::Profile(format!(
            "job '{}' routed to comfyui lane but profile '{}' is {}",
            job.id,
            job.profile_path,
            profile.backend_name()
        )));
    };

    let workflow_template = cache.get_or_load_comfy_workflow(workspace_dir, &comfy_profile.workflow)?;
    let spec = resolve_comfyui_spec_with_workflow(&comfy_profile, &slot, workflow_template)?;
    let client = ComfyUiClient::new(
        runtime.comfyui_url.clone(),
        runtime.comfyui_auth_header.clone(),
        spec.timeout_ms,
    );

    if !*ws_attempted {
        *ws_attempted = true;
        *ws = client.connect_ws(client_id);
    }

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
                let local_path = resolve_image_binding_path(workspace_dir, store, img_ref, job)?;
                let remote_name = cache.get_or_upload_comfy_image(&client, store, &local_path)?;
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

    if let Some((ref batch_node_id, ref batch_field)) = spec.batch_size_target {
        if let Some(inputs) = workflow
            .get_mut(batch_node_id)
            .and_then(Value::as_object_mut)
            .and_then(|n| n.get_mut("inputs"))
            .and_then(Value::as_object_mut)
        {
            inputs.insert(batch_field.clone(), Value::from(job.batch_size.max(1)));
        }
    }

    let prompt_id = match client.submit_prompt_with_client_id(&workflow, client_id, || {
        store.mark_job_submitting(&job.id)
    }) {
        Ok(id) => id,
        Err(err) => {
            if had_image_upload {
                let msg = err.to_string().to_ascii_lowercase();
                if msg.contains("loadimage") || msg.contains("invalid image file") {
                    let _ = client.invalidate_upload_cache_with_store(store);
                    cache.invalidate_comfy_uploads_for(client.base_url());
                }
            }
            return Err(err);
        }
    };

    store.mark_job_running(&job.id, Some(&prompt_id))?;

    Ok(InFlightComfyJob {
        job: job.clone(),
        spec,
        prompt_id,
    })
}

fn await_and_save_comfy_job(
    workspace_dir: &Path,
    store: &mut AtelierStore,
    runtime: &RuntimeConfig,
    heartbeat: &LeaseHeartbeatGuard,
    in_flight: &InFlightComfyJob,
    ws: &mut Option<ComfyWsStream>,
) -> Result<()> {
    let client = ComfyUiClient::new(
        runtime.comfyui_url.clone(),
        runtime.comfyui_auth_header.clone(),
        in_flight.spec.timeout_ms,
    );

    let job_id = in_flight.job.id.clone();
    let slot_id = in_flight.job.slot_id.clone();
    let max_images = in_flight.job.batch_size.max(1) as usize;
    let mut last_reported_step: Option<(u32, u32)> = None;

    let images = client.wait_for_prompt_done(
        ws,
        &in_flight.prompt_id,
        in_flight.spec.output_node.as_deref(),
        max_images,
        in_flight.spec.poll_interval_ms,
        in_flight.spec.timeout_ms,
        || {
            heartbeat.is_lease_lost()
                || store
                    .get_job(&job_id)
                    .ok()
                    .flatten()
                    .map(|j| j.status == JobStatus::Cancelled)
                    .unwrap_or(false)
        },
        |evt| {
            let key = (evt.value, evt.max);
            if last_reported_step != Some(key) {
                last_reported_step = Some(key);
                write_live_progress(
                    workspace_dir,
                    &LiveProgressInfo {
                        job_id: job_id.clone(),
                        slot_id: slot_id.clone(),
                        backend: "comfyui".to_string(),
                        node: evt.node,
                        step: evt.value,
                        max_steps: evt.max,
                        updated_at: now_epoch_ms(),
                    },
                );
            }
        },
    )?;

    if images.is_empty() {
        return Err(UibeniError::Backend {
            backend: "comfyui",
            code: "COMFYUI_NO_IMAGE".to_string(),
            message: "ComfyUI returned no output image".to_string(),
            uncertain: false,
        });
    }

    save_comfy_outputs_and_complete(
        store,
        &in_flight.job,
        &images,
        Some(&in_flight.spec.workflow_rel_path),
        &in_flight.prompt_id,
        false,
    )
}

fn record_job_outcome(
    store: &AtelierStore,
    job: &JobRecord,
    result: Result<()>,
    stats: &mut LaneStats,
) {
    match result {
        Ok(()) => stats.completed += 1,
        Err(UibeniError::Backend {
            code,
            message,
            uncertain,
            ..
        }) => {
            if uncertain {
                let _ = store.mark_job_uncertain(&job.id, &code, &message, None);
                stats.uncertain += 1;
            } else if code == "COMFYUI_CANCELLED" {
                let _ = store.mark_job_cancelled(&job.id);
            } else {
                let _ = store.fail_job(&job.id, &code, &message, None);
                stats.failed += 1;
            }
        }
        Err(err) => {
            let already_fenced_or_cancelled = store
                .get_job(&job.id)
                .ok()
                .flatten()
                .is_some_and(|j| matches!(j.status, JobStatus::Cancelled | JobStatus::Uncertain));
            if !already_fenced_or_cancelled {
                let _ = store.fail_job(&job.id, "JOB_EXECUTION_ERROR", &err.to_string(), None);
                stats.failed += 1;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_novelai_job_dispatch(
    workspace_dir: &Path,
    store: &mut AtelierStore,
    runtime: &RuntimeConfig,
    options: &WorkerOptions,
    job: &JobRecord,
    last_nai_finished: &mut Option<Instant>,
    cache: &mut WorkerSessionCache,
) -> Result<()> {
    let slot = cache
        .get_or_load_plan(workspace_dir)?
        .slots
        .iter()
        .find(|s| s.id == job.slot_id)
        .cloned()
        .ok_or_else(|| {
            UibeniError::NotFound(format!("slot '{}' not found in manifest", job.slot_id))
        })?;
    let profile = cache.get_or_load_profile(workspace_dir, &job.profile_path)?;
    let RenderProfile::Novelai(nai_profile) = profile else {
        return Err(UibeniError::Profile(format!(
            "job '{}' routed to novelai lane but profile '{}' is {}",
            job.id,
            job.profile_path,
            profile.backend_name()
        )));
    };
    execute_novelai_job(
        workspace_dir,
        store,
        runtime,
        options,
        job,
        &slot,
        &nai_profile,
        last_nai_finished,
        cache,
    )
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
    cache: &mut WorkerSessionCache,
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
        let path = resolve_image_binding_path(workspace_dir, store, &r.source, job)?;
        normalized_refs.push(cache.get_or_normalize_nai_ref(&path)?);
    }

    let img2img_png = if let Some(ref i2i) = spec.img2img {
        let path = resolve_image_binding_path(workspace_dir, store, &i2i.source, job)?;
        Some(cache.get_or_encode_nai_img2img(&path)?)
    } else {
        None
    };

    let ref_slices: Vec<&[u8]> = normalized_refs.iter().map(|b| b.as_slice()).collect();
    let payload = build_novelai_request(
        &spec,
        job.seed,
        &ref_slices,
        img2img_png.as_deref().map(Vec::as_slice),
    );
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
        "stage": job.stage,
        "parent_candidate_id": job.parent_candidate_id,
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

pub(crate) fn save_comfy_outputs_and_complete(
    store: &mut AtelierStore,
    job: &JobRecord,
    images: &[ComfyImageOutput],
    workflow_rel_path: Option<&str>,
    prompt_id: &str,
    from_uncertain: bool,
) -> Result<()> {
    let rt_dir = store.runtime_dir();
    let mut written_paths: Vec<PathBuf> = Vec::with_capacity(images.len());
    let mut records: Vec<CandidateRecord> = Vec::with_capacity(images.len());
    let base_ts = now_epoch_ms();

    for (idx, img) in images.iter().enumerate() {
        let candidate_id = format!("cand_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let file_rel_path = format!("candidates/{}/{candidate_id}.{}", job.slot_id, img.ext);
        let full_path = rt_dir.join(&file_rel_path);
        if let Err(err) = write_atomic(&full_path, &img.bytes) {
            for p in &written_paths {
                let _ = fs::remove_file(p);
            }
            return Err(err);
        }
        written_paths.push(full_path);

        let sha = sha256_hex(&img.bytes);
        let _ = ensure_thumbnail_from_bytes(&rt_dir, &sha, &img.bytes);
        let effective_seed = job.seed.saturating_add(idx as u64);

        let mut meta = json!({
            "backend": "comfyui",
            "prompt_id": prompt_id,
            "remote_filename": img.filename,
            "seed": effective_seed,
            "batch_index": idx,
            "batch_size": images.len(),
            "stage": job.stage,
            "parent_candidate_id": job.parent_candidate_id,
        });
        if let Some(wf) = workflow_rel_path {
            meta["workflow"] = Value::String(wf.to_string());
        }
        if from_uncertain {
            meta["recovered"] = Value::Bool(true);
        }

        records.push(CandidateRecord {
            id: candidate_id,
            slot_id: job.slot_id.clone(),
            job_id: Some(job.id.clone()),
            backend: job.backend.clone(),
            profile_path: job.profile_path.clone(),
            file_rel_path,
            sha256: sha,
            width: img.width,
            height: img.height,
            seed: effective_seed,
            rejected: false,
            meta,
            created_at: base_ts + idx as i64,
        });
    }

    let res = if from_uncertain {
        store.recover_job_with_candidates(&job.id, &records)
    } else {
        store.complete_job_with_candidates(&job.id, &records)
    };
    if let Err(err) = res {
        for p in &written_paths {
            let _ = fs::remove_file(p);
        }
        return Err(err);
    }
    Ok(())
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
    let rt_dir = store.runtime_dir();
    let full_path = rt_dir.join(&file_rel_path);
    write_atomic(&full_path, bytes)?;
    let sha = sha256_hex(bytes);
    let _ = ensure_thumbnail_from_bytes(&rt_dir, &sha, bytes);

    let record = CandidateRecord {
        id: candidate_id,
        slot_id: job.slot_id.clone(),
        job_id: Some(job.id.clone()),
        backend: job.backend.clone(),
        profile_path: job.profile_path.clone(),
        file_rel_path,
        sha256: sha,
        width,
        height,
        seed: job.seed,
        rejected: false,
        meta,
        created_at: now_epoch_ms(),
    };
    if let Err(err) = store.complete_job_with_candidate(&job.id, &record) {
        let _ = fs::remove_file(&full_path);
        return Err(err);
    }
    Ok(())
}

fn resolve_image_binding_path(
    workspace_dir: &Path,
    store: &AtelierStore,
    binding: &ImageBindingRef,
    job: &JobRecord,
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
        ImageBindingRef::ParentCandidate => {
            let parent_id = job.parent_candidate_id.as_deref().ok_or_else(|| {
                UibeniError::Binding(format!(
                    "job '{}' uses @candidate binding but has no parent_candidate_id",
                    job.id
                ))
            })?;
            let cand = store.get_candidate(parent_id)?.ok_or_else(|| {
                UibeniError::NotFound(format!(
                    "parent candidate '{parent_id}' not found for job '{}'",
                    job.id
                ))
            })?;
            let full = store.runtime_dir().join(&cand.file_rel_path);
            if !full.is_file() {
                return Err(UibeniError::NotFound(format!(
                    "parent candidate image '{}' missing on disk",
                    full.display()
                )));
            }
            Ok(full)
        }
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
