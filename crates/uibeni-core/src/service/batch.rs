use super::{WorkerLauncher, DEFAULT_MAX_IMAGES, MAX_WAIT_MS};
use crate::{
    comfyui::{ComfyHistoryPoll, ComfyUiClient},
    config::RuntimeConfig,
    error::{Result, UibeniError},
    manifest::{load_manifest, SelectionState},
    planner::resolve_slot_plan,
    profile::{
        collect_effective_dependencies, estimate_slot_anlas, load_profile,
        resolve_comfyui_output_node, resolve_slot_profile_path, resolve_slot_refine_profile_path,
        RenderProfile,
    },
    store::{
        AtelierStore, JobParamsOverride, JobRecord, JobStatus, NewJobInput, QueueCounts,
        SelectionRecord,
    },
    worker::{
        ensure_worker_spawned, random_seed_u64, read_live_progress, run_worker_until_idle,
        save_comfy_outputs_and_complete,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchRequest {
    pub workspace_dir: String,
    pub action: String,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub slot_ids: Option<Vec<String>>,
    #[serde(default)]
    pub samples_per_slot: Option<usize>,
    #[serde(default)]
    pub max_anlas: Option<u32>,
    #[serde(default)]
    pub max_images: Option<usize>,
    #[serde(default)]
    pub wait_ms: Option<u64>,
    #[serde(default)]
    pub batch_id: Option<String>,
    #[serde(default)]
    pub acknowledge_discard: Option<bool>,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub slot_seeds: Option<BTreeMap<String, u64>>,
    #[serde(default)]
    pub params_override: Option<JobParamsOverride>,
    #[serde(default)]
    pub auto_stage: Option<bool>,
}

pub fn handle_batch(
    req: &BatchRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let ws = Path::new(&req.workspace_dir);
    match req.action.as_str() {
        "enqueue" => batch_enqueue(ws, req, runtime, launcher),
        "refine" => batch_refine(ws, req, runtime, launcher),
        "status" => {
            if let Some(store) = AtelierStore::open_read_only(ws)? {
                let counts = store.queue_counts(req.batch_id.as_deref())?;
                let jobs = store.list_jobs(req.batch_id.as_deref(), None)?;
                Ok(json!({
                    "paused": store.is_paused()?,
                    "lease": store.read_lease()?,
                    "live_progress": read_live_progress(ws),
                    "counts": counts,
                    "jobs": jobs,
                }))
            } else {
                Ok(json!({
                    "paused": false,
                    "lease": Value::Null,
                    "live_progress": read_live_progress(ws),
                    "counts": QueueCounts::default(),
                    "jobs": [],
                }))
            }
        }
        "pause" => {
            let mut store = AtelierStore::open(ws)?;
            store.set_paused(true)?;
            Ok(json!({
                "paused": true,
                "counts": store.queue_counts(req.batch_id.as_deref())?,
            }))
        }
        "resume" => {
            let mut store = AtelierStore::open(ws)?;
            store.set_paused(false)?;
            let promoted = store.promote_waiting_jobs()?;
            let counts = store.queue_counts(req.batch_id.as_deref())?;
            let worker_started = if counts.queued > 0 {
                launch_worker(ws, runtime, launcher)?
            } else {
                false
            };
            Ok(json!({
                "paused": false,
                "promoted_waiting_jobs": promoted,
                "worker_started": worker_started,
                "counts": store.queue_counts(req.batch_id.as_deref())?,
            }))
        }
        "cancel" => {
            let mut store = AtelierStore::open(ws)?;
            let (cancelled_pending, running_jobs, pending_remote_prompts) = store
                .cancel_pending_and_list_running(req.batch_id.as_deref(), req.slot_ids.as_deref())?;
            let mut remote_cancelled = 0usize;
            let mut draining_running = 0usize;
            if !running_jobs.is_empty() || !pending_remote_prompts.is_empty() {
                let comfy = ComfyUiClient::new(
                    runtime.comfyui_url.clone(),
                    runtime.comfyui_auth_header.clone(),
                    5_000,
                );
                for pid in pending_remote_prompts {
                    let _ = comfy.cancel_prompt(&pid);
                }
                for job in running_jobs {
                    if job.backend == "novelai" {
                        if store.mark_job_cancelling(&job.id)? {
                            draining_running += 1;
                        }
                        continue;
                    }
                    if job.backend == "comfyui" {
                        if let Some(ref pid) = job.remote_job_id {
                            let _ = comfy.cancel_prompt(pid);
                        }
                    }
                    if store.mark_job_cancelled(&job.id)? {
                        remote_cancelled += 1;
                    }
                }
            }
            Ok(json!({
                "cancelled_pending": cancelled_pending,
                "cancelled_running": remote_cancelled,
                "draining_running": draining_running,
                "counts": store.queue_counts(req.batch_id.as_deref())?,
            }))
        }
        "recover" => batch_recover(ws, req, runtime, launcher),
        other => Err(UibeniError::Manifest(format!(
            "unsupported uibeni_batch action '{other}' (expected enqueue|refine|status|pause|resume|cancel|recover)"
        ))),
    }
}

fn normalize_params_override(raw: Option<&JobParamsOverride>) -> Result<Option<JobParamsOverride>> {
    let Some(ov) = raw else {
        return Ok(None);
    };
    if ov.is_empty() {
        return Ok(None);
    }
    ov.validate()?;
    Ok(Some(ov.clone()))
}

fn resolve_job_base_seed(
    slot_id: &str,
    slot_manifest_seed: Option<u64>,
    req_seed: Option<u64>,
    req_slot_seeds: Option<&BTreeMap<String, u64>>,
) -> Option<u64> {
    req_slot_seeds
        .and_then(|map| map.get(slot_id).copied())
        .or(req_seed)
        .or(slot_manifest_seed)
}

fn validate_auto_stage(auto_stage: bool, samples_per_slot: usize) -> Result<()> {
    if auto_stage && samples_per_slot != 1 {
        return Err(UibeniError::Manifest(
            "auto_stage=true requires samples_per_slot=1 so a single deterministic winner is staged"
                .to_string(),
        ));
    }
    Ok(())
}

pub(super) struct PreparedBatch {
    pub batch_id: String,
    pub jobs: Vec<NewJobInput>,
    pub total_estimated_anlas: u32,
    pub max_anlas: u32,
}

pub(super) fn prepare_batch_jobs(
    ws: &Path,
    req: &BatchRequest,
    selections: &BTreeMap<String, SelectionRecord>,
) -> Result<Option<PreparedBatch>> {
    let manifest = load_manifest(ws)?;
    let plan = resolve_slot_plan(&manifest)?;

    let target_slots: Vec<_> = if let Some(ref requested) = req.slot_ids {
        if requested.is_empty() {
            return Err(UibeniError::Manifest(
                "slot_ids must not be empty when specified".to_string(),
            ));
        }
        let mut selected = Vec::with_capacity(requested.len());
        let mut seen = BTreeSet::new();
        for id in requested {
            if !seen.insert(id.as_str()) {
                continue;
            }
            let slot = plan.slots.iter().find(|s| &s.id == id).ok_or_else(|| {
                UibeniError::NotFound(format!("slot '{id}' not found in manifest"))
            })?;
            if let Some(sel) = selections.get(&slot.id) {
                if !sel.state.can_agent_update() {
                    return Err(UibeniError::SlotLocked(slot.id.clone()));
                }
            }
            selected.push(slot.clone());
        }
        selected
    } else {
        plan.slots
            .iter()
            .filter(|slot| {
                selections
                    .get(&slot.id)
                    .map(|s| matches!(s.state, SelectionState::Empty))
                    .unwrap_or(true)
            })
            .cloned()
            .collect()
    };

    if target_slots.is_empty() {
        return Ok(None);
    }

    let samples_per_slot = req.samples_per_slot.unwrap_or(1).max(1);
    let auto_stage = req.auto_stage.unwrap_or(false);
    validate_auto_stage(auto_stage, samples_per_slot)?;

    let max_images = req.max_images.unwrap_or(DEFAULT_MAX_IMAGES).max(1);
    let max_anlas = req.max_anlas.unwrap_or(0);

    let total_images = target_slots.len().saturating_mul(samples_per_slot);
    if total_images > max_images {
        return Err(UibeniError::BatchLimitExceeded {
            requested: total_images,
            max_images,
        });
    }

    let params_override = normalize_params_override(req.params_override.as_ref())?;
    let batch_id = format!("batch_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let mut profile_cache: BTreeMap<String, RenderProfile> = BTreeMap::new();
    let mut new_jobs = Vec::with_capacity(total_images);
    let mut total_estimated_anlas = 0u32;
    let mut anlas_reasons = Vec::new();

    for slot in &target_slots {
        let profile_path = resolve_slot_profile_path(&manifest, slot, req.profile.as_deref())?;
        if !profile_cache.contains_key(&profile_path) {
            let loaded = load_profile(ws, &profile_path)?;
            profile_cache.insert(profile_path.clone(), loaded);
        }
        let profile = &profile_cache[&profile_path];
        let slot_anlas = estimate_slot_anlas(profile, slot)?;
        let slot_total_anlas = slot_anlas.saturating_mul(samples_per_slot as u32);
        if slot_total_anlas > 0 {
            total_estimated_anlas = total_estimated_anlas.saturating_add(slot_total_anlas);
            if anlas_reasons.len() < 4 {
                anlas_reasons.push(format!(
                    "{} ({} Anlas x {})",
                    slot.id, slot_anlas, samples_per_slot
                ));
            }
        }
        let deps = collect_effective_dependencies(ws, profile, slot)?;
        let backend = profile.backend_name().to_string();
        let stage = req
            .stage
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("final")
            .to_string();
        let native_chunk = match profile {
            RenderProfile::Comfyui(comfy) if comfy.batch_size_binding.is_some() => {
                comfy.max_batch_size.clamp(1, 16) as usize
            }
            _ => 1,
        };

        let mut remaining = samples_per_slot;
        let mut next_sample_idx = 1usize;
        while remaining > 0 {
            let chunk = remaining.min(native_chunk);
            let job_seed =
                match resolve_job_base_seed(&slot.id, slot.seed, req.seed, req.slot_seeds.as_ref())
                {
                    Some(base) => base.saturating_add((next_sample_idx - 1) as u64),
                    None => random_seed_u64(),
                };
            new_jobs.push(NewJobInput {
                id: format!("job_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
                batch_id: batch_id.clone(),
                slot_id: slot.id.clone(),
                profile_path: profile_path.clone(),
                backend: backend.clone(),
                sample_index: next_sample_idx as u32,
                seed: job_seed,
                depends_on: deps.clone(),
                estimated_anlas: slot_anlas.saturating_mul(chunk as u32),
                batch_size: chunk as u32,
                stage: stage.clone(),
                parent_candidate_id: None,
                params_override: params_override.clone(),
                auto_stage,
            });
            remaining -= chunk;
            next_sample_idx += chunk;
        }
    }

    if total_estimated_anlas > max_anlas {
        return Err(UibeniError::BudgetExceeded {
            estimated_anlas: total_estimated_anlas,
            max_anlas,
            reason: anlas_reasons.join(", "),
        });
    }

    Ok(Some(PreparedBatch {
        batch_id,
        jobs: new_jobs,
        total_estimated_anlas,
        max_anlas,
    }))
}

pub(super) fn finish_enqueued_batch(
    ws: &Path,
    store: &AtelierStore,
    prepared: &PreparedBatch,
    inserted: &[JobRecord],
    wait_ms_opt: Option<u64>,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let queued_count = inserted
        .iter()
        .filter(|j| j.status == JobStatus::Queued)
        .count();
    let waiting_count = inserted
        .iter()
        .filter(|j| j.status == JobStatus::WaitingAnchor)
        .count();

    let worker_started = if queued_count > 0 {
        launch_worker(ws, runtime, launcher)?
    } else {
        false
    };

    let wait_ms = wait_ms_opt.unwrap_or(0).min(MAX_WAIT_MS);
    if wait_ms > 0 && queued_count > 0 {
        let start = Instant::now();
        let deadline = Duration::from_millis(wait_ms);
        while start.elapsed() < deadline {
            let current_jobs = store.list_jobs(Some(&prepared.batch_id), None)?;
            if current_jobs
                .iter()
                .all(|j| j.status.is_terminal_or_parked())
            {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    let final_jobs = store.list_jobs(Some(&prepared.batch_id), None)?;
    let counts = store.queue_counts(Some(&prepared.batch_id))?;

    Ok(json!({
        "batch_id": prepared.batch_id,
        "enqueued": inserted.len(),
        "initial_queued": queued_count,
        "initial_waiting_anchor": waiting_count,
        "estimated_anlas": prepared.total_estimated_anlas,
        "max_anlas": prepared.max_anlas,
        "worker_started": worker_started,
        "counts": counts,
        "jobs": final_jobs,
    }))
}

fn batch_enqueue(
    ws: &Path,
    req: &BatchRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let mut store = AtelierStore::open(ws)?;
    let selections = store.list_selections()?;
    let Some(prepared) = prepare_batch_jobs(ws, req, &selections)? else {
        return Ok(json!({
            "batch_id": Value::Null,
            "enqueued": 0,
            "message": "no incomplete slots to enqueue",
            "counts": store.queue_counts(None)?,
        }));
    };

    let inserted = store.clear_staged_and_enqueue_batch(&[], &prepared.jobs, true)?;
    finish_enqueued_batch(
        ws,
        &store,
        &prepared,
        &inserted,
        req.wait_ms,
        runtime,
        launcher,
    )
}

fn batch_refine(
    ws: &Path,
    req: &BatchRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let manifest = load_manifest(ws)?;
    let plan = resolve_slot_plan(&manifest)?;
    let mut store = AtelierStore::open(ws)?;
    let selections = store.list_selections()?;

    let target_slots: Vec<(&crate::planner::ResolvedSlot, String)> = if let Some(ref requested) =
        req.slot_ids
    {
        if requested.is_empty() {
            return Err(UibeniError::Manifest(
                "slot_ids must not be empty when specified".to_string(),
            ));
        }
        let mut out = Vec::with_capacity(requested.len());
        let mut seen = BTreeSet::new();
        for id in requested {
            if !seen.insert(id.as_str()) {
                continue;
            }
            let slot = plan.slots.iter().find(|s| &s.id == id).ok_or_else(|| {
                UibeniError::NotFound(format!("slot '{id}' not found in manifest"))
            })?;
            let sel = selections.get(&slot.id);
            match sel.map(|s| &s.state) {
                Some(SelectionState::Locked { .. }) => {
                    return Err(UibeniError::SlotLocked(slot.id.clone()));
                }
                Some(SelectionState::Staged { candidate_id }) => {
                    out.push((slot, candidate_id.clone()));
                }
                _ => {
                    return Err(UibeniError::Manifest(format!(
                            "slot '{}' has no staged candidate to refine (stage a draft candidate first)",
                            slot.id
                        )));
                }
            }
        }
        out
    } else {
        plan.slots
            .iter()
            .filter_map(|slot| match selections.get(&slot.id).map(|s| &s.state) {
                Some(SelectionState::Staged { candidate_id }) => Some((slot, candidate_id.clone())),
                _ => None,
            })
            .collect()
    };

    if target_slots.is_empty() {
        return Ok(json!({
            "batch_id": Value::Null,
            "enqueued": 0,
            "message": "no staged slots to refine",
            "counts": store.queue_counts(None)?,
        }));
    }

    let samples_per_slot = req.samples_per_slot.unwrap_or(1).max(1);
    let auto_stage = req.auto_stage.unwrap_or(false);
    validate_auto_stage(auto_stage, samples_per_slot)?;

    let max_images = req.max_images.unwrap_or(DEFAULT_MAX_IMAGES).max(1);
    let max_anlas = req.max_anlas.unwrap_or(0);
    let total_images = target_slots.len().saturating_mul(samples_per_slot);
    if total_images > max_images {
        return Err(UibeniError::BatchLimitExceeded {
            requested: total_images,
            max_images,
        });
    }

    let params_override = normalize_params_override(req.params_override.as_ref())?;
    let batch_id = format!("batch_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let mut profile_cache: BTreeMap<String, RenderProfile> = BTreeMap::new();
    let mut new_jobs = Vec::with_capacity(total_images);
    let mut total_estimated_anlas = 0u32;
    let mut anlas_reasons = Vec::new();

    for (slot, parent_cand_id) in &target_slots {
        let primary_profile = resolve_slot_profile_path(&manifest, slot, None)
            .ok()
            .and_then(|p_path| {
                if !profile_cache.contains_key(&p_path) && ws.join(&p_path).is_file() {
                    if let Ok(loaded) = load_profile(ws, &p_path) {
                        profile_cache.insert(p_path.clone(), loaded);
                    }
                }
                profile_cache.get(&p_path).cloned()
            });
        let refine_path = resolve_slot_refine_profile_path(
            &manifest,
            slot,
            primary_profile.as_ref(),
            req.profile.as_deref(),
        )?;
        if !profile_cache.contains_key(&refine_path) {
            let loaded = load_profile(ws, &refine_path)?;
            profile_cache.insert(refine_path.clone(), loaded);
        }
        let profile = &profile_cache[&refine_path];
        let slot_anlas = estimate_slot_anlas(profile, slot)?;
        let slot_total_anlas = slot_anlas.saturating_mul(samples_per_slot as u32);
        if slot_total_anlas > 0 {
            total_estimated_anlas = total_estimated_anlas.saturating_add(slot_total_anlas);
            if anlas_reasons.len() < 4 {
                anlas_reasons.push(format!(
                    "{} ({} Anlas x {})",
                    slot.id, slot_anlas, samples_per_slot
                ));
            }
        }
        let deps = collect_effective_dependencies(ws, profile, slot)?;
        let backend = profile.backend_name().to_string();
        let native_chunk = match profile {
            RenderProfile::Comfyui(comfy) if comfy.batch_size_binding.is_some() => {
                comfy.max_batch_size.clamp(1, 16) as usize
            }
            _ => 1,
        };
        let mut remaining = samples_per_slot;
        let mut next_sample_idx = 1usize;
        while remaining > 0 {
            let chunk = remaining.min(native_chunk);
            let job_seed =
                match resolve_job_base_seed(&slot.id, slot.seed, req.seed, req.slot_seeds.as_ref())
                {
                    Some(base) => base.saturating_add((next_sample_idx - 1) as u64),
                    None => random_seed_u64(),
                };
            new_jobs.push(NewJobInput {
                id: format!("job_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
                batch_id: batch_id.clone(),
                slot_id: slot.id.clone(),
                profile_path: refine_path.clone(),
                backend: backend.clone(),
                sample_index: next_sample_idx as u32,
                seed: job_seed,
                depends_on: deps.clone(),
                estimated_anlas: slot_anlas.saturating_mul(chunk as u32),
                batch_size: chunk as u32,
                stage: "refine".to_string(),
                parent_candidate_id: Some(parent_cand_id.clone()),
                params_override: params_override.clone(),
                auto_stage,
            });
            remaining -= chunk;
            next_sample_idx += chunk;
        }
    }

    if total_estimated_anlas > max_anlas {
        return Err(UibeniError::BudgetExceeded {
            estimated_anlas: total_estimated_anlas,
            max_anlas,
            reason: anlas_reasons.join(", "),
        });
    }

    let prepared = PreparedBatch {
        batch_id,
        jobs: new_jobs,
        total_estimated_anlas,
        max_anlas,
    };
    let inserted = store.clear_staged_and_enqueue_batch(&[], &prepared.jobs, true)?;
    finish_enqueued_batch(
        ws,
        &store,
        &prepared,
        &inserted,
        req.wait_ms,
        runtime,
        launcher,
    )
}

fn batch_recover(
    ws: &Path,
    req: &BatchRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let mut store = AtelierStore::open(ws)?;
    let uncertain_jobs = store.list_jobs(req.batch_id.as_deref(), Some(JobStatus::Uncertain))?;
    let slot_filter: Option<BTreeSet<&str>> = req
        .slot_ids
        .as_ref()
        .map(|ids| ids.iter().map(String::as_str).collect());
    let discard = req.acknowledge_discard.unwrap_or(false);

    let comfy = ComfyUiClient::new(
        runtime.comfyui_url.clone(),
        runtime.comfyui_auth_header.clone(),
        30_000,
    );

    let mut recovered_completed = Vec::new();
    let mut still_running = Vec::new();
    let mut marked_failed = Vec::new();
    let mut unrecoverable = Vec::new();

    for job in uncertain_jobs {
        if let Some(ref filter) = slot_filter {
            if !filter.contains(job.slot_id.as_str()) {
                continue;
            }
        }
        if job.backend == "comfyui" {
            if let Some(ref prompt_id) = job.remote_job_id {
                let output_node = load_profile(ws, &job.profile_path)
                    .ok()
                    .and_then(|p| match p {
                        RenderProfile::Comfyui(comfy) => {
                            resolve_comfyui_output_node(ws, &comfy).ok().flatten()
                        }
                        RenderProfile::Novelai(_) => None,
                    });
                match comfy.fetch_history_once_with_limit(
                    prompt_id,
                    output_node.as_deref(),
                    job.batch_size.max(1) as usize,
                ) {
                    Ok(ComfyHistoryPoll::Completed(images)) => {
                        if !images.is_empty() {
                            save_comfy_outputs_and_complete(
                                &mut store, &job, &images, None, prompt_id, None, true,
                            )?;
                            recovered_completed.push(job.id.clone());
                        }
                    }
                    Ok(ComfyHistoryPoll::Error(msgs)) => {
                        store.fail_job(
                            &job.id,
                            "COMFYUI_EXECUTION_FAILED",
                            &msgs.join("; "),
                            None,
                        )?;
                        marked_failed.push(job.id.clone());
                    }
                    Ok(ComfyHistoryPoll::Pending) => {
                        if comfy.is_prompt_in_queue(prompt_id).unwrap_or(false) {
                            store.requeue_comfy_job_for_reattach(&job.id, prompt_id)?;
                            still_running.push(job.id.clone());
                        } else {
                            store.fail_job(
                                &job.id,
                                "COMFYUI_NOT_FOUND_ON_SERVER",
                                "prompt_id not found in ComfyUI queue or history; safe to enqueue manually",
                                None,
                            )?;
                            marked_failed.push(job.id.clone());
                        }
                    }
                    Err(err) => {
                        unrecoverable.push(json!({
                            "job_id": job.id,
                            "slot_id": job.slot_id,
                            "backend": job.backend,
                            "reason": format!("failed to query ComfyUI history: {err}"),
                        }));
                    }
                }
                continue;
            }
        }

        if discard {
            store.fail_job(
                &job.id,
                "UNCERTAIN_DISCARDED_BY_USER",
                "uncertain job acknowledged and discarded without auto-resubmitting",
                None,
            )?;
            marked_failed.push(job.id.clone());
        } else {
            unrecoverable.push(json!({
                "job_id": job.id,
                "slot_id": job.slot_id,
                "backend": job.backend,
                "reason": "no remote_job_id available for reconciliation; pass acknowledge_discard=true to clear without auto-resubmitting",
            }));
        }
    }

    let paused = store.is_paused()?;
    drop(store);

    let worker_started = if !still_running.is_empty() && !paused {
        launch_worker(ws, runtime, launcher)?
    } else {
        false
    };

    let store = AtelierStore::open(ws)?;
    Ok(json!({
        "recovered_completed": recovered_completed,
        "still_running": still_running,
        "marked_failed": marked_failed,
        "unrecoverable": unrecoverable,
        "worker_started": worker_started,
        "counts": store.queue_counts(req.batch_id.as_deref())?,
    }))
}

pub(super) fn launch_worker(
    ws: &Path,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<bool> {
    match launcher {
        WorkerLauncher::SpawnDetached => ensure_worker_spawned(ws),
        WorkerLauncher::RunInline(opts) => {
            let report = run_worker_until_idle(ws, runtime, opts)?;
            Ok(report.acquired)
        }
        WorkerLauncher::None => Ok(false),
    }
}
