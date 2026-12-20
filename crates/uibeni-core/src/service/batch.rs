use super::BatchAction;
use super::{merge_slot_ids, WorkerLauncher, MAX_WAIT_MS};
use crate::{
    cache::WorkspaceCacheEntry,
    comfyui::{ComfyHistoryPoll, ComfyUiClient},
    config::RuntimeConfig,
    error::{Result, UibeniError},
    manifest::{load_manifest, SelectionState},
    planner::{resolve_slot_plan, selected_slot_indices},
    profile::{
        compile_slot_with_override, finish_selected_graph, load_profile,
        resolve_comfyui_output_node, resolve_slot_profile_path, resolve_slot_refine_profile_path,
        ImageBindingRef, RenderProfile,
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
    pub action: BatchAction,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub slot_id: Option<String>,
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
    pub vars_override: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub bindings_override: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub auto_stage: Option<bool>,
    #[serde(default)]
    pub auto_lock: Option<bool>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

fn counts_from_jobs(jobs: &[JobRecord]) -> QueueCounts {
    let mut counts = QueueCounts::default();
    for job in jobs {
        match job.status {
            JobStatus::Queued => counts.queued += 1,
            JobStatus::WaitingAnchor => counts.waiting_anchor += 1,
            JobStatus::Submitting => counts.submitting += 1,
            JobStatus::Running => counts.running += 1,
            JobStatus::Cancelling => counts.cancelling += 1,
            JobStatus::Completed => counts.completed += 1,
            JobStatus::Failed => counts.failed += 1,
            JobStatus::Cancelled => counts.cancelled += 1,
            JobStatus::Uncertain => counts.uncertain += 1,
        }
    }
    counts
}

pub fn handle_batch(
    req: &BatchRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let ws = Path::new(&req.workspace_dir);
    match req.action {
        BatchAction::Enqueue | BatchAction::Refine => batch_enqueue(ws, req, runtime, launcher),
        BatchAction::Status => {
            if req.limit == Some(0) {
                return Err(UibeniError::Manifest(
                    "status limit must be positive".to_string(),
                ));
            }
            let status_filter = req
                .status
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase);
            let parsed_single_status = match status_filter.as_deref() {
                None | Some("active") => None,
                Some(raw) => Some(JobStatus::parse(raw).map_err(|_| {
                    UibeniError::Manifest(format!(
                        "unsupported batch status filter '{raw}' (expected active|queued|waiting_anchor|submitting|running|cancelling|completed|failed|cancelled|uncertain)"
                    ))
                })?),
            };
            let effective_slots = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref());
            if let Some(store) = AtelierStore::open_read_only(ws)? {
                let mut jobs = store.list_jobs(req.batch_id.as_deref(), None)?;
                let counts = if let Some(ref filter_ids) = effective_slots {
                    let filter_set: BTreeSet<&str> =
                        filter_ids.iter().map(String::as_str).collect();
                    jobs.retain(|j| filter_set.contains(j.slot_id.as_str()));
                    counts_from_jobs(&jobs)
                } else {
                    store.queue_counts(req.batch_id.as_deref())?
                };
                if status_filter.as_deref() == Some("active") {
                    jobs.retain(|j| {
                        matches!(
                            j.status,
                            JobStatus::Queued
                                | JobStatus::WaitingAnchor
                                | JobStatus::Submitting
                                | JobStatus::Running
                                | JobStatus::Cancelling
                        )
                    });
                } else if let Some(wanted) = parsed_single_status {
                    jobs.retain(|j| j.status == wanted);
                }
                let total_jobs = jobs.len();
                let truncated = if let Some(limit) = req.limit {
                    if jobs.len() > limit {
                        let start = jobs.len() - limit;
                        jobs.drain(..start);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                Ok(json!({
                    "paused": store.is_paused()?,
                    "lease": store.read_lease()?,
                    "live_progress": read_live_progress(ws),
                    "counts": counts,
                    "status_filter": status_filter,
                    "total_jobs": total_jobs,
                    "truncated": truncated,
                    "jobs": jobs,
                }))
            } else {
                Ok(json!({
                    "paused": false,
                    "lease": Value::Null,
                    "live_progress": read_live_progress(ws),
                    "counts": QueueCounts::default(),
                    "status_filter": status_filter,
                    "total_jobs": 0,
                    "truncated": false,
                    "jobs": [],
                }))
            }
        }
        BatchAction::Pause => {
            let mut store = AtelierStore::open(ws)?;
            store.set_paused(true)?;
            Ok(json!({
                "paused": true,
                "counts": store.queue_counts(req.batch_id.as_deref())?,
            }))
        }
        BatchAction::Resume => {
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
        BatchAction::Cancel => {
            let effective_slots = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref());
            let mut store = AtelierStore::open(ws)?;
            let (cancelled_pending, running_jobs, pending_remote_prompts) = store
                .cancel_pending_and_list_running(
                    req.batch_id.as_deref(),
                    effective_slots.as_deref(),
                )?;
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
        BatchAction::Recover => batch_recover(ws, req, runtime, launcher),
    }
}

fn normalize_params_override(
    raw: Option<&JobParamsOverride>,
    vars_override: Option<&BTreeMap<String, String>>,
    bindings_override: Option<&BTreeMap<String, Value>>,
) -> Result<Option<JobParamsOverride>> {
    let mut ov = raw.cloned().unwrap_or_default();
    if let Some(vars) = vars_override {
        for (k, v) in vars {
            ov.vars.insert(k.clone(), v.clone());
        }
    }
    if let Some(bindings) = bindings_override {
        for (k, v) in bindings {
            ov.bindings.insert(k.clone(), v.clone());
        }
    }
    if ov.is_empty() {
        return Ok(None);
    }
    ov.validate()?;
    Ok(Some(ov))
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

pub(super) struct PreparedBatch {
    pub batch_id: String,
    pub jobs: Vec<NewJobInput>,
    pub total_estimated_anlas: u32,
    pub max_anlas: Option<u32>,
}

pub(super) fn prepare_batch_jobs(
    ws: &Path,
    req: &BatchRequest,
    selections: &BTreeMap<String, SelectionRecord>,
) -> Result<Option<PreparedBatch>> {
    let manifest = load_manifest(ws)?;
    let mut plan = resolve_slot_plan(&manifest)?;
    let refine = req.action == BatchAction::Refine;
    let effective_slot_ids = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref());
    let explicit = effective_slot_ids.is_some();
    let indices = selected_slot_indices(&plan.slots, effective_slot_ids.as_deref(), None)?;
    let mut target_slots = Vec::new();
    for idx in indices {
        let id = &plan.slots[idx].id;
        let state = selections
            .get(id)
            .map(|sel| &sel.state)
            .unwrap_or(&SelectionState::Empty);
        match state {
            SelectionState::Locked { .. } if !explicit => continue,
            SelectionState::Empty if refine && explicit => {
                return Err(UibeniError::Manifest(format!(
                    "slot '{id}' has no selected candidate to refine (stage or lock a candidate first)"
                )))
            }
            SelectionState::Empty if refine => continue,
            SelectionState::Staged { .. } if !refine && !explicit => continue,
            _ => target_slots.push(idx),
        }
    }

    if target_slots.is_empty() {
        return Ok(None);
    }

    let samples_per_slot = req.samples_per_slot.unwrap_or(1).max(1);
    let auto_lock = req.auto_lock.unwrap_or(false);
    let auto_stage = req.auto_stage.unwrap_or(false) || auto_lock;

    let total_images = target_slots.len().saturating_mul(samples_per_slot);
    if let Some(raw_max) = req.max_images {
        let max_images = raw_max.max(1);
        if total_images > max_images {
            return Err(UibeniError::BatchLimitExceeded {
                requested: total_images,
                max_images,
            });
        }
    }

    let params_override = normalize_params_override(
        req.params_override.as_ref(),
        req.vars_override.as_ref(),
        req.bindings_override.as_ref(),
    )?;
    let batch_id = format!("batch_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let mut cache = WorkspaceCacheEntry::default();
    let mut new_jobs = Vec::with_capacity(total_images);
    let mut total_estimated_anlas = 0u32;
    let mut anlas_reasons = Vec::new();

    let stage = if refine {
        "refine"
    } else {
        req.stage
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("final")
    };
    for &idx in &target_slots {
        let slot = &mut plan.slots[idx];
        let profile_path = if refine {
            let primary = if req.profile.as_deref().is_none_or(|s| s.trim().is_empty())
                && (slot.profile.is_some() || manifest.default_profile.is_some())
            {
                let path = resolve_slot_profile_path(&manifest, slot, None)?;
                Some(cache.get_or_load_profile(ws, &path)?)
            } else {
                None
            };
            resolve_slot_refine_profile_path(slot, primary.as_ref(), req.profile.as_deref())?
        } else {
            resolve_slot_profile_path(&manifest, slot, req.profile.as_deref())?
        };
        let profile = cache.get_or_load_profile(ws, &profile_path)?;
        let spec =
            compile_slot_with_override(ws, &mut cache, &profile, slot, params_override.as_ref())?;
        let parent_candidate_id = if refine {
            selections[&slot.id].state.candidate_id().map(str::to_owned)
        } else {
            None
        };
        if parent_candidate_id.is_none()
            && spec
                .image_sources()
                .iter()
                .any(|source| matches!(source, ImageBindingRef::ParentCandidate))
        {
            return Err(UibeniError::Binding(format!(
                "slot '{}' requires a parent candidate; use refine",
                slot.id
            )));
        }
        let slot_anlas = slot.estimated_anlas;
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
        let input_hash = spec.input_hash(ws)?;
        let backend = profile.backend_name().to_string();
        let native_chunk = match profile {
            RenderProfile::Comfyui(comfy) if comfy.batch_size_binding.is_some() => {
                comfy.max_batch_size.clamp(1, 256) as usize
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
                input_hash: Some(input_hash.clone()),
                id: format!("job_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
                batch_id: batch_id.clone(),
                slot_id: slot.id.clone(),
                profile_path: profile_path.clone(),
                backend: backend.clone(),
                sample_index: next_sample_idx as u32,
                seed: job_seed,
                depends_on: slot.depends_on.clone(),
                estimated_anlas: slot_anlas.saturating_mul(chunk as u32),
                batch_size: chunk as u32,
                stage: stage.to_string(),
                parent_candidate_id: parent_candidate_id.clone(),
                params_override: params_override.clone(),
                auto_stage,
                auto_lock,
            });
            remaining -= chunk;
            next_sample_idx += chunk;
        }
    }

    finish_selected_graph(ws, &manifest, &mut plan.slots, &mut cache, &target_slots)?;
    if let Some(max_anlas) = req.max_anlas {
        if total_estimated_anlas > max_anlas {
            return Err(UibeniError::BudgetExceeded {
                estimated_anlas: total_estimated_anlas,
                max_anlas,
                reason: anlas_reasons.join(", "),
            });
        }
    }

    Ok(Some(PreparedBatch {
        batch_id,
        jobs: new_jobs,
        total_estimated_anlas,
        max_anlas: req.max_anlas,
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

    let can_run = queued_count > 0 && !store.is_paused()?;
    let worker_started = if can_run {
        launch_worker(ws, runtime, launcher)?
    } else {
        false
    };

    let wait_ms = wait_ms_opt.unwrap_or(0).min(MAX_WAIT_MS);
    if wait_ms > 0 && can_run {
        let start = Instant::now();
        let deadline = Duration::from_millis(wait_ms);
        while start.elapsed() < deadline && !store.is_paused()? {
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
            "message": if req.action == BatchAction::Refine { "no staged slots to refine" } else { "no incomplete slots to enqueue" },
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

fn batch_recover(
    ws: &Path,
    req: &BatchRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let mut store = AtelierStore::open(ws)?;
    let uncertain_jobs = store.list_jobs(req.batch_id.as_deref(), Some(JobStatus::Uncertain))?;
    let effective_slots = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref());
    let slot_filter: Option<BTreeSet<&str>> = effective_slots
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
        if job.error_code.as_deref() == Some("RESULT_UNREGISTERED") && !discard {
            unrecoverable.push(json!({
                "job_id": job.id,
                "slot_id": job.slot_id,
                "backend": job.backend,
                "reason": job.error_message,
                "recovery": "Run uibeni doctor and ingest the saved original before clearing this job.",
            }));
            continue;
        }
        if job.backend == "comfyui" && job.error_code.as_deref() != Some("RESULT_UNREGISTERED") {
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
                    Ok(ComfyHistoryPoll::Pending) => match comfy.is_prompt_in_queue(prompt_id) {
                        Ok(true) => {
                            store.requeue_comfy_job_for_reattach(&job.id, prompt_id)?;
                            still_running.push(job.id.clone());
                        }
                        Ok(false) => {
                            store.fail_job(
                                &job.id,
                                "COMFYUI_NOT_FOUND_ON_SERVER",
                                "prompt_id not found in ComfyUI queue or history",
                                None,
                            )?;
                            marked_failed.push(job.id.clone());
                        }
                        Err(err) => unrecoverable.push(json!({
                            "job_id": job.id,
                            "slot_id": job.slot_id,
                            "backend": job.backend,
                            "reason": format!("failed to query ComfyUI queue: {err}"),
                        })),
                    },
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
