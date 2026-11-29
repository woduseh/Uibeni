use crate::{
    comfyui::{ComfyHistoryPoll, ComfyUiClient},
    config::{validate_http_base_url, RuntimeConfig, TokenSource},
    danbooru::{search_tags, validate_tags},
    error::{Result, UibeniError},
    export::{export_workspace, ExportOptions, ExportReport},
    ingest::{ingest_candidates, prepare_edit, IngestItem, PrepareEditRequest},
    manifest::{load_manifest, SelectionState, SlotRole},
    novelai::NovelAiClient,
    planner::{resolve_slot_plan, SlotPlanSummary},
    profile::{
        collect_effective_dependencies, estimate_slot_anlas, first_profile_static_ref_image,
        load_profile, resolve_comfyui_output_node, resolve_slot_profile_path, RenderProfile,
    },
    sheet::{build_contact_sheet, build_mega_contact_sheets},
    store::{
        AtelierStore, CropRect, JobRecord, JobStatus, NewJobInput, QueueCounts, WorkerLeaseInfo,
    },
    worker::{
        ensure_worker_spawned, random_seed_u64, run_worker_until_idle, save_candidate_and_complete,
        WorkerOptions,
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

pub const DEFAULT_MAX_IMAGES: usize = 64;
pub const MAX_WAIT_MS: u64 = 120_000;

#[derive(Debug, Clone)]
pub enum WorkerLauncher {
    SpawnDetached,
    RunInline(WorkerOptions),
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvRequest {
    pub action: String,
    #[serde(default)]
    pub comfyui_url: Option<String>,
    #[serde(default)]
    pub node_classes: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub slot_filter: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReviewRequest {
    pub workspace_dir: String,
    pub action: String,
    #[serde(default)]
    pub slot_id: Option<String>,
    #[serde(default)]
    pub slot_ids: Option<Vec<String>>,
    #[serde(default)]
    pub slot_filter: Option<String>,
    #[serde(default)]
    pub max_slots_per_sheet: Option<usize>,
    #[serde(default)]
    pub candidate_id: Option<String>,
    #[serde(default)]
    pub candidate_ids: Option<Vec<String>>,
    #[serde(default)]
    pub include_rejected: Option<bool>,
    #[serde(default)]
    pub samples_per_slot: Option<usize>,
    #[serde(default)]
    pub max_anlas: Option<u32>,
    #[serde(default)]
    pub wait_ms: Option<u64>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub picks: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub crops: Option<BTreeMap<String, CropRect>>,
    #[serde(default)]
    pub rejects: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default)]
    pub reroll_slots: Option<Vec<String>>,
    #[serde(default)]
    pub stage_dir: Option<String>,
    #[serde(default)]
    pub image_path: Option<String>,
    #[serde(default)]
    pub parent_candidate_id: Option<String>,
    #[serde(default)]
    pub ref_slot_id: Option<String>,
    #[serde(default)]
    pub instruction: Option<String>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub match_anchor_canvas: Option<bool>,
    #[serde(default)]
    pub feather_region: Option<CropRect>,
    #[serde(default)]
    pub feather_ratio: Option<f32>,
    #[serde(default)]
    pub auto_stage: Option<bool>,
    #[serde(default)]
    pub allow_multi_hop: Option<bool>,
    #[serde(default)]
    pub ingests: Option<Vec<IngestItem>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub include_staged: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub slot_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DanbooruRequest {
    pub action: String,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

pub fn handle_env(req: &EnvRequest, runtime: &RuntimeConfig) -> Result<Value> {
    let comfy_url = match req.comfyui_url.as_deref() {
        Some(raw) if !raw.trim().is_empty() => validate_http_base_url(raw)?,
        _ => runtime.comfyui_url.clone(),
    };

    match req.action.as_str() {
        "status" => {
            let nai_json = if let Some(ref token) = runtime.novelai_token {
                let client = NovelAiClient::new(runtime.novelai_url.clone(), token.clone(), 15_000);
                match client.fetch_subscription() {
                    Ok(account) => json!({
                        "configured": true,
                        "source": runtime.novelai_token_source,
                        "reachable": true,
                        "account": account,
                        "error": Value::Null,
                    }),
                    Err(err) => json!({
                        "configured": true,
                        "source": runtime.novelai_token_source,
                        "reachable": false,
                        "account": Value::Null,
                        "error": err.to_string(),
                    }),
                }
            } else {
                json!({
                    "configured": false,
                    "source": TokenSource::None,
                    "reachable": false,
                    "account": Value::Null,
                    "error": Value::Null,
                })
            };

            let comfy_client = ComfyUiClient::new(
                comfy_url.clone(),
                runtime.comfyui_auth_header.clone(),
                10_000,
            );
            let comfy_json = match comfy_client.system_stats() {
                Ok(stats) => json!({
                    "url": comfy_url,
                    "reachable": true,
                    "system": stats,
                    "error": Value::Null,
                }),
                Err(err) => json!({
                    "url": comfy_url,
                    "reachable": false,
                    "system": Value::Null,
                    "error": err.to_string(),
                }),
            };

            Ok(json!({
                "novelai": nai_json,
                "comfyui": comfy_json,
            }))
        }
        "inspect_comfyui" => {
            let comfy_client = ComfyUiClient::new(
                comfy_url,
                runtime.comfyui_auth_header.clone(),
                30_000,
            );
            let report = comfy_client.inspect_environment(req.node_classes.as_deref())?;
            Ok(serde_json::to_value(report)?)
        }
        other => Err(UibeniError::Manifest(format!(
            "unsupported uibeni_env action '{other}' (expected 'status' or 'inspect_comfyui')"
        ))),
    }
}

pub fn handle_plan(req: &PlanRequest) -> Result<SlotPlanSummary> {
    let ws = Path::new(&req.workspace_dir);
    let manifest = load_manifest(ws)?;
    let mut plan = resolve_slot_plan(&manifest)?;

    let store_opt = AtelierStore::open_if_exists(ws)?;
    let selections = match &store_opt {
        Some(store) => store.list_selections()?,
        None => BTreeMap::new(),
    };
    let cand_counts = match &store_opt {
        Some(store) => store.candidate_counts_by_slot()?,
        None => BTreeMap::new(),
    };

    if let Some(ref filter) = req.slot_filter {
        let needle = filter.trim().to_ascii_lowercase();
        if !needle.is_empty() {
            plan.slots
                .retain(|s| s.id.to_ascii_lowercase().contains(&needle));
        }
    }

    let mut profile_cache: BTreeMap<String, Option<RenderProfile>> = BTreeMap::new();
    let mut staged_slots = 0usize;
    let mut locked_slots = 0usize;
    let mut incomplete_slots = 0usize;
    let mut estimated_anlas_total = 0u32;

    for slot in &mut plan.slots {
        if let Some(sel) = selections.get(&slot.id) {
            slot.selection = sel.state.clone();
        }
        slot.candidate_count = cand_counts.get(&slot.id).copied().unwrap_or(0);
        match slot.selection {
            SelectionState::Empty => incomplete_slots += 1,
            SelectionState::Staged { .. } => staged_slots += 1,
            SelectionState::Locked { .. } => locked_slots += 1,
        }

        if let Ok(profile_path) = resolve_slot_profile_path(&manifest, slot, req.profile.as_deref()) {
            slot.profile = Some(profile_path.clone());
            let loaded = if let Some(cached) = profile_cache.get(&profile_path) {
                cached.as_ref()
            } else {
                let maybe = if ws.join(&profile_path).is_file() {
                    Some(load_profile(ws, &profile_path)?)
                } else {
                    None
                };
                profile_cache.insert(profile_path.clone(), maybe);
                profile_cache.get(&profile_path).and_then(Option::as_ref)
            };
            if let Some(profile) = loaded {
                let anlas = estimate_slot_anlas(profile, slot)?;
                slot.estimated_anlas = anlas;
                if matches!(slot.selection, SelectionState::Empty) {
                    estimated_anlas_total = estimated_anlas_total.saturating_add(anlas);
                }
            }
        }
    }

    plan.total_slots = plan.slots.len();
    plan.anchor_slots = plan.slots.iter().filter(|s| s.is_anchor).count();
    plan.max_depth = plan.slots.iter().map(|s| s.depth).max().unwrap_or(0);
    plan.incomplete_slots = incomplete_slots;
    plan.staged_slots = staged_slots;
    plan.locked_slots = locked_slots;
    plan.estimated_anlas_total = estimated_anlas_total;

    Ok(plan)
}

pub fn handle_batch(
    req: &BatchRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let ws = Path::new(&req.workspace_dir);
    match req.action.as_str() {
        "enqueue" => batch_enqueue(ws, req, runtime, launcher),
        "status" => {
            let store = AtelierStore::open(ws)?;
            let counts = store.queue_counts(req.batch_id.as_deref())?;
            let jobs = store.list_jobs(req.batch_id.as_deref(), None)?;
            Ok(json!({
                "paused": store.is_paused()?,
                "lease": store.read_lease()?,
                "counts": counts,
                "jobs": jobs,
            }))
        }
        "pause" => {
            let store = AtelierStore::open(ws)?;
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
            let (cancelled_pending, running_jobs) = store.cancel_pending_and_list_running(
                req.batch_id.as_deref(),
                req.slot_ids.as_deref(),
            )?;
            let mut remote_cancelled = 0usize;
            if !running_jobs.is_empty() {
                let comfy = ComfyUiClient::new(
                    runtime.comfyui_url.clone(),
                    runtime.comfyui_auth_header.clone(),
                    5_000,
                );
                for job in running_jobs {
                    if job.backend == "comfyui" {
                        if let Some(ref pid) = job.remote_job_id {
                            let _ = comfy.cancel_prompt(pid);
                        }
                    }
                    store.mark_job_cancelled(&job.id)?;
                    remote_cancelled += 1;
                }
            }
            Ok(json!({
                "cancelled_pending": cancelled_pending,
                "cancelled_running": remote_cancelled,
                "counts": store.queue_counts(req.batch_id.as_deref())?,
            }))
        }
        "recover" => batch_recover(ws, req, runtime),
        other => Err(UibeniError::Manifest(format!(
            "unsupported uibeni_batch action '{other}' (expected enqueue|status|pause|resume|cancel|recover)"
        ))),
    }
}

fn batch_enqueue(
    ws: &Path,
    req: &BatchRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let manifest = load_manifest(ws)?;
    let plan = resolve_slot_plan(&manifest)?;
    let mut store = AtelierStore::open(ws)?;
    let selections = store.list_selections()?;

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
            let slot = plan
                .slots
                .iter()
                .find(|s| &s.id == id)
                .ok_or_else(|| UibeniError::NotFound(format!("slot '{id}' not found in manifest")))?;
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
        return Ok(json!({
            "batch_id": Value::Null,
            "enqueued": 0,
            "message": "no incomplete slots to enqueue",
            "counts": store.queue_counts(None)?,
        }));
    }

    let samples_per_slot = req.samples_per_slot.unwrap_or(1).max(1);
    let max_images = req.max_images.unwrap_or(DEFAULT_MAX_IMAGES).max(1);
    let max_anlas = req.max_anlas.unwrap_or(0);

    let total_images = target_slots.len().saturating_mul(samples_per_slot);
    if total_images > max_images {
        return Err(UibeniError::BatchLimitExceeded {
            requested: total_images,
            max_images,
        });
    }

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

        for sample_idx in 1..=samples_per_slot {
            new_jobs.push(NewJobInput {
                id: format!("job_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
                batch_id: batch_id.clone(),
                slot_id: slot.id.clone(),
                profile_path: profile_path.clone(),
                backend: backend.clone(),
                sample_index: sample_idx as u32,
                seed: random_seed_u64(),
                depends_on: deps.clone(),
                estimated_anlas: slot_anlas,
            });
        }
    }

    if total_estimated_anlas > max_anlas {
        return Err(UibeniError::BudgetExceeded {
            estimated_anlas: total_estimated_anlas,
            max_anlas,
            reason: anlas_reasons.join(", "),
        });
    }

    store.set_paused(false)?;
    let inserted = store.enqueue_batch(&new_jobs)?;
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

    let wait_ms = req.wait_ms.unwrap_or(0).min(MAX_WAIT_MS);
    if wait_ms > 0 && queued_count > 0 {
        let start = Instant::now();
        let deadline = Duration::from_millis(wait_ms);
        while start.elapsed() < deadline {
            let current_jobs = store.list_jobs(Some(&batch_id), None)?;
            if current_jobs.iter().all(|j| j.status.is_terminal_or_parked()) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    let final_jobs = store.list_jobs(Some(&batch_id), None)?;
    let counts = store.queue_counts(Some(&batch_id))?;

    Ok(json!({
        "batch_id": batch_id,
        "enqueued": inserted.len(),
        "initial_queued": queued_count,
        "initial_waiting_anchor": waiting_count,
        "estimated_anlas": total_estimated_anlas,
        "max_anlas": max_anlas,
        "worker_started": worker_started,
        "counts": counts,
        "jobs": final_jobs,
    }))
}

fn batch_recover(ws: &Path, req: &BatchRequest, runtime: &RuntimeConfig) -> Result<Value> {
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
                match comfy.fetch_history_once(prompt_id, output_node.as_deref()) {
                    Ok(ComfyHistoryPoll::Completed(images)) => {
                        if let Some(first) = images.into_iter().next() {
                            let meta = json!({
                                "backend": "comfyui",
                                "recovered": true,
                                "prompt_id": prompt_id,
                                "remote_filename": first.filename,
                                "seed": job.seed,
                            });
                            save_candidate_and_complete(
                                &mut store,
                                &job,
                                &first.bytes,
                                &first.ext,
                                first.width,
                                first.height,
                                meta,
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
                            store.mark_job_running(&job.id, Some(prompt_id))?;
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

    Ok(json!({
        "recovered_completed": recovered_completed,
        "still_running": still_running,
        "marked_failed": marked_failed,
        "unrecoverable": unrecoverable,
        "counts": store.queue_counts(req.batch_id.as_deref())?,
    }))
}

pub fn handle_review(
    req: &ReviewRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let ws = Path::new(&req.workspace_dir);
    match req.action.as_str() {
        "summary" => {
            let manifest = load_manifest(ws)?;
            let plan = resolve_slot_plan(&manifest)?;
            let store = AtelierStore::open(ws)?;
            let selections = store.list_selections()?;
            let counts = store.queue_counts(None)?;

            let mut slots_json = Vec::new();
            for slot in &plan.slots {
                if let Some(ref target_id) = req.slot_id {
                    if &slot.id != target_id {
                        continue;
                    }
                }
                let sel = selections
                    .get(&slot.id)
                    .map(|s| s.state.clone())
                    .unwrap_or_default();
                let cands =
                    store.list_candidates(&slot.id, req.include_rejected.unwrap_or(false))?;
                slots_json.push(json!({
                    "slot_id": slot.id,
                    "role": slot.role,
                    "depth": slot.depth,
                    "is_anchor": slot.is_anchor,
                    "depends_on": slot.depends_on,
                    "selection": sel,
                    "candidate_count": cands.len(),
                    "candidates": cands,
                }));
            }
            Ok(json!({
                "workspace_name": manifest.name,
                "queue_counts": counts,
                "slots": slots_json,
            }))
        }
        "contact_sheet" => {
            let include_rejected = req.include_rejected.unwrap_or(false);
            if let Some(slot_id) = req
                .slot_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if req.slot_ids.as_ref().map(|v| v.is_empty()).unwrap_or(true) {
                    let report = build_contact_sheet(ws, slot_id, include_rejected)?;
                    return Ok(serde_json::to_value(report)?);
                }
            }

            let target_ids: Vec<String> = if let Some(ref ids) = req.slot_ids {
                if ids.is_empty() {
                    return Err(UibeniError::Manifest(
                        "slot_ids must not be empty when specified".to_string(),
                    ));
                }
                ids.clone()
            } else {
                let manifest = load_manifest(ws)?;
                let plan = resolve_slot_plan(&manifest)?;
                let store = AtelierStore::open(ws)?;
                let selections = store.list_selections()?;
                let counts = store.candidate_counts_by_slot()?;
                let needle = req
                    .slot_filter
                    .as_deref()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());

                let mut unconfirmed = Vec::new();
                let mut all_with_candidates = Vec::new();
                for slot in &plan.slots {
                    if let Some(ref f) = needle {
                        if !slot.id.to_ascii_lowercase().contains(f) {
                            continue;
                        }
                    }
                    if counts.get(&slot.id).copied().unwrap_or(0) == 0 && !include_rejected {
                        continue;
                    }
                    all_with_candidates.push(slot.id.clone());
                    let is_locked = selections
                        .get(&slot.id)
                        .map(|s| matches!(s.state, SelectionState::Locked { .. }))
                        .unwrap_or(false);
                    if !is_locked {
                        unconfirmed.push(slot.id.clone());
                    }
                }
                if !unconfirmed.is_empty() {
                    unconfirmed
                } else {
                    all_with_candidates
                }
            };

            let max_per_sheet = req.max_slots_per_sheet.unwrap_or(8);
            let report =
                build_mega_contact_sheets(ws, &target_ids, include_rejected, max_per_sheet)?;
            Ok(serde_json::to_value(report)?)
        }
        "decide" => handle_review_decide(ws, req, runtime, launcher),
        "prepare_edit" => {
            let prep = prepare_edit(
                ws,
                &PrepareEditRequest {
                    slot_id: req.slot_id.clone(),
                    slot_ids: req.slot_ids.clone(),
                    candidate_id: req.candidate_id.clone(),
                    stage_dir: req.stage_dir.clone(),
                },
            )?;
            Ok(serde_json::to_value(prep)?)
        }
        "ingest" => {
            let items = if let Some(ref list) = req.ingests {
                list.clone()
            } else {
                let slot_id = req.slot_id.clone().ok_or_else(|| {
                    UibeniError::Manifest(
                        "ingest requires 'ingests' array or single 'slot_id' + 'image_path'"
                            .to_string(),
                    )
                })?;
                let image_path = req.image_path.clone().ok_or_else(|| {
                    UibeniError::Manifest("ingest requires 'image_path'".to_string())
                })?;
                vec![IngestItem {
                    slot_id,
                    image_path,
                    parent_candidate_id: req.parent_candidate_id.clone(),
                    ref_slot_id: req.ref_slot_id.clone(),
                    instruction: req.instruction.clone(),
                    backend: req.backend.clone(),
                    match_anchor_canvas: req.match_anchor_canvas,
                    feather_region: req.feather_region.clone(),
                    feather_ratio: req.feather_ratio,
                    auto_stage: req.auto_stage,
                    allow_multi_hop: req.allow_multi_hop,
                }]
            };
            let (mut report, should_start) = ingest_candidates(ws, &items)?;
            if should_start {
                report.worker_started = launch_worker(ws, runtime, launcher)?;
            }
            Ok(serde_json::to_value(report)?)
        }
        "stage_pick" => {
            let slot_id = req.slot_id.as_deref().ok_or_else(|| {
                UibeniError::Manifest("stage_pick requires 'slot_id'".to_string())
            })?;
            let raw_cid = req.candidate_id.as_deref().ok_or_else(|| {
                UibeniError::Manifest("stage_pick requires 'candidate_id'".to_string())
            })?;
            let mut store = AtelierStore::open(ws)?;
            let resolved_cid = resolve_candidate_id_or_badge(&store, slot_id, raw_cid)?;
            let (selection, promoted) = store.stage_pick(slot_id, &resolved_cid)?;
            let worker_started = if promoted > 0 && !store.is_paused()? {
                launch_worker(ws, runtime, launcher)?
            } else {
                false
            };
            Ok(json!({
                "selection": selection,
                "promoted_waiting_jobs": promoted,
                "worker_started": worker_started,
            }))
        }
        "reject" => {
            let slot_id = req
                .slot_id
                .as_deref()
                .ok_or_else(|| UibeniError::Manifest("reject requires 'slot_id'".to_string()))?;
            let mut ids = Vec::new();
            if let Some(ref single) = req.candidate_id {
                ids.push(single.clone());
            }
            if let Some(ref list) = req.candidate_ids {
                ids.extend(list.iter().cloned());
            }
            if ids.is_empty() {
                return Err(UibeniError::Manifest(
                    "reject requires 'candidate_id' or 'candidate_ids'".to_string(),
                ));
            }
            let mut store = AtelierStore::open(ws)?;
            let mut resolved = Vec::with_capacity(ids.len());
            for raw in &ids {
                resolved.push(resolve_candidate_id_or_badge(&store, slot_id, raw)?);
            }
            let rejected = store.reject_candidates(slot_id, &resolved, true)?;
            Ok(json!({
                "slot_id": slot_id,
                "rejected_count": rejected,
                "selection": store.get_selection(slot_id)?,
            }))
        }
        "reroll" => {
            let slot_id = req
                .slot_id
                .as_deref()
                .ok_or_else(|| UibeniError::Manifest("reroll requires 'slot_id'".to_string()))?;
            let mut store = AtelierStore::open(ws)?;
            store.clear_staged_for_reroll(slot_id)?;
            drop(store);

            let batch_req = BatchRequest {
                workspace_dir: req.workspace_dir.clone(),
                action: "enqueue".to_string(),
                profile: req.profile.clone(),
                slot_ids: Some(vec![slot_id.to_string()]),
                samples_per_slot: Some(req.samples_per_slot.unwrap_or(1).max(1)),
                max_anlas: Some(req.max_anlas.unwrap_or(0)),
                max_images: Some(DEFAULT_MAX_IMAGES),
                wait_ms: req.wait_ms,
                batch_id: None,
                acknowledge_discard: None,
            };
            batch_enqueue(ws, &batch_req, runtime, launcher)
        }
        other => Err(UibeniError::Manifest(format!(
            "unsupported uibeni_review action '{other}' (expected summary|contact_sheet|stage_pick|reject|reroll|decide|prepare_edit|ingest)"
        ))),
    }
}

fn handle_review_decide(
    ws: &Path,
    req: &ReviewRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let mut store = AtelierStore::open(ws)?;
    let mut rejected_count = 0usize;
    let mut staged_count = 0usize;
    let mut cropped_count = 0usize;
    let mut promoted_waiting_jobs = 0usize;
    let mut selections = BTreeMap::new();

    if let Some(ref rejects) = req.rejects {
        for (slot_id, raw_ids) in rejects {
            if raw_ids.is_empty() {
                continue;
            }
            let mut resolved = Vec::with_capacity(raw_ids.len());
            for raw in raw_ids {
                resolved.push(resolve_candidate_id_or_badge(&store, slot_id, raw)?);
            }
            rejected_count += store.reject_candidates(slot_id, &resolved, true)?;
        }
    }

    if let Some(ref picks) = req.picks {
        for (slot_id, raw_cid) in picks {
            let resolved_cid = resolve_candidate_id_or_badge(&store, slot_id, raw_cid)?;
            let (sel, promoted) = store.stage_pick(slot_id, &resolved_cid)?;
            staged_count += 1;
            promoted_waiting_jobs += promoted;
            selections.insert(slot_id.clone(), sel);
        }
    }

    if let Some(ref crops) = req.crops {
        for (slot_id, rect) in crops {
            let sel = store.set_slot_crop(slot_id, Some(rect.clone()), true)?;
            cropped_count += 1;
            selections.insert(slot_id.clone(), sel);
        }
    }

    let reroll_list: Vec<String> = req
        .reroll_slots
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    if !reroll_list.is_empty() {
        for slot_id in &reroll_list {
            store.clear_staged_for_reroll(slot_id)?;
        }
        drop(store);

        let batch_req = BatchRequest {
            workspace_dir: req.workspace_dir.clone(),
            action: "enqueue".to_string(),
            profile: req.profile.clone(),
            slot_ids: Some(reroll_list),
            samples_per_slot: Some(req.samples_per_slot.unwrap_or(1).max(1)),
            max_anlas: Some(req.max_anlas.unwrap_or(0)),
            max_images: Some(DEFAULT_MAX_IMAGES),
            wait_ms: req.wait_ms,
            batch_id: None,
            acknowledge_discard: None,
        };
        let reroll_batch = batch_enqueue(ws, &batch_req, runtime, launcher)?;
        return Ok(json!({
            "staged_count": staged_count,
            "cropped_count": cropped_count,
            "rejected_count": rejected_count,
            "promoted_waiting_jobs": promoted_waiting_jobs,
            "worker_started": reroll_batch.get("worker_started").cloned().unwrap_or(json!(false)),
            "reroll_batch": reroll_batch,
            "selections": selections,
        }));
    }

    let worker_started = if promoted_waiting_jobs > 0 && !store.is_paused()? {
        launch_worker(ws, runtime, launcher)?
    } else {
        false
    };

    Ok(json!({
        "staged_count": staged_count,
        "cropped_count": cropped_count,
        "rejected_count": rejected_count,
        "promoted_waiting_jobs": promoted_waiting_jobs,
        "worker_started": worker_started,
        "reroll_batch": Value::Null,
        "selections": selections,
    }))
}

pub fn handle_export(req: &ExportRequest) -> Result<ExportReport> {
    export_workspace(
        Path::new(&req.workspace_dir),
        &ExportOptions {
            include_staged: req.include_staged,
            dry_run: req.dry_run,
            slot_ids: req.slot_ids.clone(),
        },
    )
}

pub fn handle_danbooru(req: &DanbooruRequest) -> Result<Value> {
    match req.action.as_str() {
        "search" => {
            let query = req.query.as_deref().unwrap_or("");
            let limit = req.limit.unwrap_or(20);
            let hits = search_tags(query, req.category.as_deref(), limit);
            Ok(json!({
                "query": query,
                "count": hits.len(),
                "tags": hits,
            }))
        }
        "validate" => {
            let tags = req.tags.as_deref().unwrap_or(&[]);
            let results = validate_tags(tags);
            Ok(json!({
                "count": results.len(),
                "results": results,
            }))
        }
        other => Err(UibeniError::Manifest(format!(
            "unsupported danbooru_tag action '{other}' (expected 'search' or 'validate')"
        ))),
    }
}

pub fn resolve_candidate_id_or_badge(
    store: &AtelierStore,
    slot_id: &str,
    raw: &str,
) -> Result<String> {
    let trimmed = raw.trim();
    if let Some(num_str) = trimmed.strip_prefix('#') {
        if let Ok(idx) = num_str.parse::<usize>() {
            if idx >= 1 {
                let active = store.list_candidates(slot_id, false)?;
                if let Some(found) = active.get(idx - 1) {
                    return Ok(found.id.clone());
                }
            }
        }
    }
    Ok(trimmed.to_string())
}

fn launch_worker(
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCandidateView {
    pub id: String,
    pub badge: String,
    pub abs_path: String,
    pub width: u32,
    pub height: u32,
    pub seed: u64,
    pub backend: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioSlotView {
    pub id: String,
    pub role: SlotRole,
    pub profile: Option<String>,
    pub output_rel_path: String,
    pub depends_on: Vec<String>,
    pub depth: usize,
    pub is_anchor: bool,
    pub estimated_anlas: u32,
    pub selection: SelectionState,
    pub crop: Option<CropRect>,
    pub has_uncertain_job: bool,
    pub active_job_status: Option<JobStatus>,
    pub ref_image_path: Option<String>,
    pub ref_label: Option<String>,
    pub candidates: Vec<StudioCandidateView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioQueueSummary {
    pub paused: bool,
    pub lease: Option<WorkerLeaseInfo>,
    pub counts: QueueCounts,
    pub recent_jobs: Vec<JobRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioSnapshot {
    pub workspace_dir: String,
    pub workspace_name: String,
    pub default_profile: Option<String>,
    pub target_bot_dir: Option<String>,
    pub total_slots: usize,
    pub anchor_slots: usize,
    pub empty_slots: usize,
    pub staged_slots: usize,
    pub locked_slots: usize,
    pub uncertain_slots: usize,
    pub estimated_anlas_total: u32,
    pub queue: StudioQueueSummary,
    pub slots: Vec<StudioSlotView>,
}

fn clean_display_path(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy().to_string();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw
    }
}

pub fn handle_studio_snapshot(workspace_dir: &Path) -> Result<StudioSnapshot> {
    let manifest = load_manifest(workspace_dir)?;
    let plan = resolve_slot_plan(&manifest)?;
    let store_opt = AtelierStore::open_if_exists(workspace_dir)?;

    let selections = match &store_opt {
        Some(store) => store.list_selections()?,
        None => BTreeMap::new(),
    };
    let all_jobs = match &store_opt {
        Some(store) => store.list_jobs(None, None)?,
        None => Vec::new(),
    };
    let queue_counts = match &store_opt {
        Some(store) => store.queue_counts(None)?,
        None => QueueCounts::default(),
    };
    let paused = match &store_opt {
        Some(store) => store.is_paused()?,
        None => false,
    };
    let lease = match &store_opt {
        Some(store) => store.read_lease()?,
        None => None,
    };

    let mut uncertain_by_slot: BTreeSet<String> = BTreeSet::new();
    let mut active_job_by_slot: BTreeMap<String, JobStatus> = BTreeMap::new();
    for job in &all_jobs {
        if job.status == JobStatus::Uncertain {
            uncertain_by_slot.insert(job.slot_id.clone());
        }
        if matches!(
            job.status,
            JobStatus::Running | JobStatus::Submitting | JobStatus::Queued | JobStatus::WaitingAnchor
        ) {
            active_job_by_slot
                .entry(job.slot_id.clone())
                .or_insert(job.status);
        }
    }

    let mut profile_cache: BTreeMap<String, Option<RenderProfile>> = BTreeMap::new();
    let mut slots = Vec::with_capacity(plan.slots.len());
    let mut empty_slots = 0usize;
    let mut staged_slots = 0usize;
    let mut locked_slots = 0usize;
    let mut uncertain_slots = 0usize;
    let mut estimated_anlas_total = 0u32;

    for slot in &plan.slots {
        let sel_rec = selections.get(&slot.id);
        let selection = sel_rec
            .map(|s| s.state.clone())
            .unwrap_or(SelectionState::Empty);
        let crop = sel_rec.and_then(|s| s.crop.clone());

        match selection {
            SelectionState::Empty => empty_slots += 1,
            SelectionState::Staged { .. } => staged_slots += 1,
            SelectionState::Locked { .. } => locked_slots += 1,
        }

        let has_uncertain_job = uncertain_by_slot.contains(&slot.id);
        if has_uncertain_job {
            uncertain_slots += 1;
        }

        let mut profile_path_opt = slot.profile.clone();
        let mut estimated_anlas = 0u32;
        let mut loaded_profile: Option<&RenderProfile> = None;

        if let Ok(p_path) = resolve_slot_profile_path(&manifest, slot, None) {
            profile_path_opt = Some(p_path.clone());
            if !profile_cache.contains_key(&p_path) {
                let maybe = if workspace_dir.join(&p_path).is_file() {
                    Some(load_profile(workspace_dir, &p_path)?)
                } else {
                    None
                };
                profile_cache.insert(p_path.clone(), maybe);
            }
            loaded_profile = profile_cache.get(&p_path).and_then(Option::as_ref);
            if let Some(prof) = loaded_profile {
                estimated_anlas = estimate_slot_anlas(prof, slot)?;
                if matches!(selection, SelectionState::Empty) {
                    estimated_anlas_total = estimated_anlas_total.saturating_add(estimated_anlas);
                }
            }
        }

        let mut ref_image_path = None;
        let mut ref_label = None;
        if let Some(store) = &store_opt {
            for dep in &slot.depends_on {
                if let Ok(Some((_, path))) = store.resolve_winner_file(dep) {
                    ref_image_path = Some(clean_display_path(&path));
                    ref_label = Some(dep.clone());
                    break;
                }
            }
        }
        if ref_image_path.is_none() {
            if let Some(prof) = loaded_profile {
                if let Some(static_ref) = first_profile_static_ref_image(workspace_dir, prof, slot) {
                    ref_label = static_ref
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(String::from);
                    ref_image_path = Some(clean_display_path(&static_ref));
                }
            }
        }

        let candidates = if let Some(store) = &store_opt {
            let rt_dir = store.runtime_dir();
            store
                .list_candidates(&slot.id, false)?
                .into_iter()
                .enumerate()
                .map(|(idx, cand)| {
                    let abs = rt_dir.join(&cand.file_rel_path);
                    StudioCandidateView {
                        id: cand.id,
                        badge: format!("#{}", idx + 1),
                        abs_path: clean_display_path(&abs),
                        width: cand.width,
                        height: cand.height,
                        seed: cand.seed,
                        backend: cand.backend,
                        created_at: cand.created_at,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };

        slots.push(StudioSlotView {
            id: slot.id.clone(),
            role: slot.role,
            profile: profile_path_opt,
            output_rel_path: slot.output_rel_path.clone(),
            depends_on: slot.depends_on.clone(),
            depth: slot.depth,
            is_anchor: slot.is_anchor,
            estimated_anlas,
            selection,
            crop,
            has_uncertain_job,
            active_job_status: active_job_by_slot.get(&slot.id).copied(),
            ref_image_path,
            ref_label,
            candidates,
        });
    }

    let mut recent_jobs = all_jobs;
    recent_jobs.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
    recent_jobs.truncate(30);

    Ok(StudioSnapshot {
        workspace_dir: clean_display_path(workspace_dir),
        workspace_name: manifest.name,
        default_profile: manifest.default_profile,
        target_bot_dir: manifest.target.map(|t| t.uifumi_bot_dir),
        total_slots: slots.len(),
        anchor_slots: plan.anchor_slots,
        empty_slots,
        staged_slots,
        locked_slots,
        uncertain_slots,
        estimated_anlas_total,
        queue: StudioQueueSummary {
            paused,
            lease,
            counts: queue_counts,
            recent_jobs,
        },
        slots,
    })
}
