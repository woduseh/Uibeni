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
        ensure_worker_spawned, random_seed_u64, run_worker_until_idle,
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
    pub dry_run: Option<bool>,
    #[serde(default)]
    pub compact: Option<bool>,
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

fn job_report(jobs: &[JobRecord], compact: bool) -> Result<Value> {
    if !compact {
        return Ok(serde_json::to_value(jobs)?);
    }
    Ok(Value::Array(
        jobs.iter()
            .map(|job| {
                let mut item = json!({
                    "id":job.id, "slot_id":job.slot_id, "batch_id":job.batch_id,
                    "status":job.status, "backend":job.backend, "seed":job.seed,
                    "sample_index":job.sample_index, "batch_size":job.batch_size,
                    "candidate_id":job.candidate_id, "error_code":job.error_code,
                    "error_message":job.error_message,
                });
                item.as_object_mut().unwrap().retain(|_, v| !v.is_null());
                if job.status == JobStatus::WaitingAnchor {
                    item["depends_on"] = json!(job.depends_on);
                }
                item
            })
            .collect(),
    ))
}

fn batch_slot_ids(req: &BatchRequest) -> Result<Option<Vec<String>>> {
    let slots = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref());
    if slots.as_ref().is_some_and(Vec::is_empty) {
        return Err(UibeniError::Manifest(
            "slot_id or slot_ids must specify at least one non-blank slot ID".into(),
        ));
    }
    Ok(slots)
}

pub fn batch_status(req: &BatchRequest) -> Result<Value> {
    let ws = Path::new(&req.workspace_dir);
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
    let statuses = match status_filter.as_deref() {
        None => Vec::new(),
        Some("active") => vec![
            JobStatus::Queued,
            JobStatus::WaitingAnchor,
            JobStatus::Submitting,
            JobStatus::Running,
            JobStatus::Cancelling,
        ],
        Some(raw) => vec![JobStatus::parse(raw).map_err(|_| {
            UibeniError::Manifest(format!(
                "unsupported batch status filter '{raw}' (expected active|queued|waiting_anchor|\
                 submitting|running|cancelling|completed|failed|cancelled|uncertain)"
            ))
        })?],
    };
    let effective_slots = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref());
    if let Some(store) = AtelierStore::open_read_only(ws)? {
        let _read = store.begin_read_snapshot()?;
        let (counts, total_jobs, jobs) = store.job_page(
            req.batch_id.as_deref(),
            effective_slots.as_deref(),
            &statuses,
            req.limit,
        )?;
        let truncated = jobs.len() < total_jobs;
        let mut page = json!({
            "paused": store.is_paused()?,
            "lease": store.read_lease()?,
            "counts": counts,
            "status_filter": status_filter,
            "total_jobs": total_jobs,
            "truncated": truncated,
        });
        page["jobs"] = job_report(&jobs, req.compact.unwrap_or(false))?;
        Ok(page)
    } else {
        Ok(json!({
            "paused": false,
            "lease": Value::Null,
            "counts": QueueCounts::default(),
            "status_filter": status_filter,
            "total_jobs": 0,
            "truncated": false,
            "jobs": [],
        }))
    }
}

pub(super) fn pause_batch(req: &BatchRequest) -> Result<Value> {
    let mut store = AtelierStore::open(Path::new(&req.workspace_dir))?;
    store.set_paused(true)?;
    Ok(json!({
        "paused": true,
        "counts": store.queue_counts(req.batch_id.as_deref())?,
    }))
}

pub fn handle_batch(
    req: &BatchRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    if req.dry_run == Some(true) {
        return preview_batch(req);
    }
    let ws = Path::new(&req.workspace_dir);
    match req.action {
        BatchAction::Enqueue | BatchAction::Refine => batch_enqueue(ws, req, runtime, launcher),
        BatchAction::Status => batch_status(req),
        BatchAction::Pause => pause_batch(req),
        BatchAction::Resume => {
            let mut store = AtelierStore::open(ws)?;
            store.set_paused(false)?;
            let promoted = store.promote_waiting_jobs()?;
            let counts = store.queue_counts(req.batch_id.as_deref())?;
            // The pause flag is workspace-wide. batch_id scopes the response
            // only, so a finished batch must not strand another batch's work.
            let any_queued = counts.queued > 0
                || (req.batch_id.is_some() && store.queue_counts(None)?.queued > 0);
            let worker_started = if any_queued {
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
            let effective_slots = batch_slot_ids(req)?;
            let mut store = AtelierStore::open(ws)?;
            let (cancelled_pending, running_jobs, mut remote_prompts) = store
                .cancel_pending_and_list_running(
                    req.batch_id.as_deref(),
                    effective_slots.as_deref(),
                )?;
            let draining_running = running_jobs
                .iter()
                .filter(|j| j.backend == "novelai")
                .count();
            let cancelled_running = running_jobs.len() - draining_running;
            remote_prompts.extend(
                running_jobs
                    .into_iter()
                    .filter(|j| j.backend == "comfyui")
                    .filter_map(|j| j.remote_job_id),
            );
            if !remote_prompts.is_empty() {
                let comfy = ComfyUiClient::new(
                    runtime.comfyui_url.clone(),
                    runtime.comfyui_auth_header.clone(),
                    5_000,
                );
                for pid in remote_prompts {
                    let _ = comfy.cancel_prompt(&pid);
                }
            }
            Ok(json!({
                "cancelled_pending": cancelled_pending,
                "cancelled_running": cancelled_running,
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
    compact: bool,
    preview: BatchPreview,
}

#[derive(Default)]
struct BatchPreview {
    planned_images: usize,
    planned_jobs: usize,
    initial_waiting_anchor: usize,
    slots: Vec<Value>,
}

pub fn preview_batch(req: &BatchRequest) -> Result<Value> {
    if !matches!(req.action, BatchAction::Enqueue | BatchAction::Refine)
        || req.dry_run != Some(true)
    {
        return Err(UibeniError::Manifest(
            "dry_run is for enqueue and refine only".into(),
        ));
    }
    let ws = Path::new(&req.workspace_dir);
    let (selections, paused) = match AtelierStore::open_read_only(ws)? {
        Some(store) => {
            let _read = store.begin_read_snapshot()?;
            (store.list_selections()?, store.is_paused()?)
        }
        None => (BTreeMap::new(), false),
    };
    let (preview, estimated) = prepare_batch_jobs(ws, req, &selections)?
        .map(|p| (p.preview, p.total_estimated_anlas))
        .unwrap_or_default();
    let mut report = json!({
        "planned_images": preview.planned_images, "planned_jobs": preview.planned_jobs,
        "initial_waiting_anchor": preview.initial_waiting_anchor,
        "dry_run": true, "enqueued": 0, "worker_started": false, "paused": paused,
        "estimated_anlas": estimated, "max_anlas": req.max_anlas,
        "auto_stage": req.auto_stage.unwrap_or(false) || req.auto_lock.unwrap_or(false),
        "auto_lock": req.auto_lock.unwrap_or(false),
    });
    report["slots"] = Value::Array(preview.slots);
    Ok(report)
}

pub(super) fn prepare_batch_jobs(
    ws: &Path,
    req: &BatchRequest,
    selections: &BTreeMap<String, SelectionRecord>,
) -> Result<Option<PreparedBatch>> {
    let manifest = load_manifest(ws)?;
    let mut plan = resolve_slot_plan(&manifest)?;
    let refine = req.action == BatchAction::Refine;
    let effective_slot_ids = batch_slot_ids(req)?;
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

    let samples_per_slot = req.samples_per_slot.unwrap_or(1);
    if samples_per_slot == 0 || samples_per_slot > u32::MAX as usize {
        return Err(UibeniError::Manifest(
            "samples_per_slot must be positive and fit the sample index".into(),
        ));
    }
    if target_slots.is_empty() {
        return Ok(None);
    }
    let auto_lock = req.auto_lock.unwrap_or(false);
    let auto_stage = req.auto_stage.unwrap_or(false) || auto_lock;

    let total_images = target_slots.len().saturating_mul(samples_per_slot);
    if let Some(max_images) = req.max_images {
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
    let dry_run = req.dry_run.unwrap_or(false);
    let compact = req.compact.unwrap_or(false);
    let mut preview = BatchPreview::default();
    let mut new_jobs = Vec::new();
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
                comfy.max_batch_size as usize
            }
            _ => 1,
        };

        let seed = resolve_job_base_seed(&slot.id, slot.seed, req.seed, req.slot_seeds.as_ref());
        if dry_run {
            let jobs = samples_per_slot.div_ceil(native_chunk);
            let waiting_for: Vec<_> = slot
                .depends_on
                .iter()
                .filter(|id| {
                    selections
                        .get(*id)
                        .and_then(|s| s.state.candidate_id())
                        .is_none()
                })
                .collect();
            let selection = selections
                .get(&slot.id)
                .map(|s| &s.state)
                .unwrap_or(&SelectionState::Empty);
            let mut row = json!({
                "slot_id":slot.id, "backend":backend, "profile_path":profile_path,
                "selection":selection, "would_unlock":matches!(selection, SelectionState::Locked { .. }),
                "stage":stage, "seed":seed, "samples":samples_per_slot, "jobs":jobs,
                "estimated_anlas":slot_total_anlas, "waiting_for":waiting_for,
                "parent_candidate_id":parent_candidate_id,
            });
            if !compact {
                let (compiled, warnings) = super::plan::explain_spec(&slot.id, spec, true)?;
                row["compiled"] = serde_json::to_value(compiled)?;
                if !warnings.is_empty() {
                    row["lint_warnings"] = serde_json::to_value(warnings)?;
                }
            }
            preview.planned_jobs += jobs;
            preview.planned_images += samples_per_slot;
            if !waiting_for.is_empty() {
                preview.initial_waiting_anchor += jobs;
            }
            preview.slots.push(row);
            continue;
        }

        let mut remaining = samples_per_slot;
        let mut next_sample_idx = 1usize;
        while remaining > 0 {
            let chunk = remaining.min(native_chunk);
            let job_seed = match seed {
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
        compact,
        preview,
    }))
}

pub(super) fn finish_enqueued_batch(
    ws: &Path,
    store: &AtelierStore,
    prepared: &PreparedBatch,
    inserted: &[JobRecord],
    wait_ms_opt: Option<u64>,
    start_worker: &dyn Fn(&Path) -> Result<bool>,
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
    let worker_started = if can_run { start_worker(ws)? } else { false };

    let wait_ms = wait_ms_opt.unwrap_or(0).min(MAX_WAIT_MS);
    if wait_ms > 0 && can_run {
        let start = Instant::now();
        let deadline = Duration::from_millis(wait_ms);
        while start.elapsed() < deadline && !store.is_paused()? {
            if !store.batch_has_pending_work(&prepared.batch_id)? {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    let final_jobs = store.list_jobs(Some(&prepared.batch_id), None)?;
    let counts = counts_from_jobs(&final_jobs);

    let mut report = json!({
        "batch_id": prepared.batch_id,
        "enqueued": inserted.len(),
        "initial_queued": queued_count,
        "initial_waiting_anchor": waiting_count,
        "estimated_anlas": prepared.total_estimated_anlas,
        "max_anlas": prepared.max_anlas,
        "worker_started": worker_started,
        "counts": counts,
    });
    report["jobs"] = job_report(&final_jobs, prepared.compact)?;
    Ok(report)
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

    let inserted = store.enqueue_prepared_batch(&[], &prepared.jobs, Some(&selections))?;
    finish_enqueued_batch(ws, &store, &prepared, &inserted, req.wait_ms, &|ws| {
        launch_worker(ws, runtime, launcher)
    })
}

fn batch_recover(
    ws: &Path,
    req: &BatchRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let effective_slots = batch_slot_ids(req)?;
    let mut store = AtelierStore::open(ws)?;
    let uncertain_jobs = store.list_jobs(req.batch_id.as_deref(), Some(JobStatus::Uncertain))?;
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
    let mut promoted_waiting_jobs = 0;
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
                let history = || {
                    comfy.fetch_history_once_with_limit(
                        prompt_id,
                        output_node.as_deref(),
                        job.batch_size.max(1) as usize,
                    )
                };
                let outcome = match history() {
                    Ok(ComfyHistoryPoll::Pending) => match comfy.is_prompt_in_queue(prompt_id) {
                        Ok(true) => {
                            if store.requeue_comfy_job_for_reattach(&job.id, prompt_id)? {
                                still_running.push(job.id.clone());
                            }
                            continue;
                        }
                        // A prompt can finish between /history and /queue.
                        Ok(false) => history(),
                        Err(err) => {
                            unrecoverable.push(json!({
                                "job_id": job.id,
                                "slot_id": job.slot_id,
                                "backend": job.backend,
                                "reason": format!("failed to query ComfyUI queue: {err}"),
                            }));
                            continue;
                        }
                    },
                    ready => ready,
                };
                match outcome {
                    Ok(ComfyHistoryPoll::Completed(images)) => {
                        // Downloads can outlive a concurrent recovery. Avoid writing
                        // duplicate originals when the job has already moved on.
                        if !images.is_empty()
                            && store.get_job(&job.id)?.is_some_and(|current| {
                                current.status == JobStatus::Uncertain
                                    && current.updated_at == job.updated_at
                                    && current.error_code == job.error_code
                                    && current.remote_job_id == job.remote_job_id
                            })
                        {
                            promoted_waiting_jobs += save_comfy_outputs_and_complete(
                                &mut store, &job, &images, None, prompt_id, None, true,
                            )?;
                            recovered_completed.push(job.id.clone());
                        }
                    }
                    Ok(ComfyHistoryPoll::Error(msgs)) => {
                        if store.fail_uncertain_job(
                            &job,
                            "COMFYUI_EXECUTION_FAILED",
                            &msgs.join("; "),
                        )? {
                            marked_failed.push(job.id.clone());
                        }
                    }
                    Ok(ComfyHistoryPoll::Pending) => {
                        if store.fail_uncertain_job(
                            &job,
                            "COMFYUI_NOT_FOUND_ON_SERVER",
                            "prompt_id not found in ComfyUI queue or history",
                        )? {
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
            if store.fail_uncertain_job(
                &job,
                "UNCERTAIN_DISCARDED_BY_USER",
                "uncertain job acknowledged and discarded without auto-resubmitting",
            )? {
                marked_failed.push(job.id.clone());
            }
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

    let worker_started = if (!still_running.is_empty() || promoted_waiting_jobs > 0) && !paused {
        launch_worker(ws, runtime, launcher)?
    } else {
        false
    };

    let store = AtelierStore::open(ws)?;
    Ok(json!({
        "recovered_completed": recovered_completed,
        "promoted_waiting_jobs": promoted_waiting_jobs,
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
