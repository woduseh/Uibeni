use super::{
    batch::{finish_enqueued_batch, launch_worker, prepare_batch_jobs, BatchRequest},
    WorkerLauncher, DEFAULT_MAX_IMAGES,
};
use crate::{
    config::RuntimeConfig,
    error::{Result, UibeniError},
    ingest::{ingest_candidates, prepare_edit, IngestItem, PrepareEditRequest},
    manifest::{load_manifest, SelectionState},
    paths::{clean_display_path, join_clean_path},
    planner::resolve_slot_plan,
    sheet::{
        build_contact_sheet_with_options, build_lookbook, build_mega_contact_sheets_with_options,
        build_stage_preview, ContactSheetOptions, LookbookOptions, StagePreviewOptions,
    },
    store::{
        AtelierStore, CropRect, JobParamsOverride, QueueCounts, ReviewDecisionTxInput,
        UIBENI_RUNTIME_DIR,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
    #[serde(default)]
    pub inspect_roi: Option<CropRect>,
    #[serde(default)]
    pub inline_image: Option<bool>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub slot_seeds: Option<BTreeMap<String, u64>>,
    #[serde(default)]
    pub params_override: Option<JobParamsOverride>,
    #[serde(default)]
    pub columns: Option<u32>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub output_path: Option<String>,
    #[serde(default)]
    pub copy_originals_dir: Option<String>,
    #[serde(default)]
    pub bg_path: Option<String>,
    #[serde(default)]
    pub sprite_paths: Option<Vec<String>>,
    #[serde(default)]
    pub labels: Option<Vec<String>>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub dialogue_bar: Option<bool>,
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
            let ws_display = clean_display_path(ws);
            let rt_clean_path = PathBuf::from(&ws_display).join(UIBENI_RUNTIME_DIR);
            let store_opt = AtelierStore::open_read_only(ws)?;
            let selections = match &store_opt {
                Some(s) => s.list_selections()?,
                None => BTreeMap::new(),
            };
            let counts = match &store_opt {
                Some(s) => s.queue_counts(None)?,
                None => QueueCounts::default(),
            };
            let last_errors = match &store_opt {
                Some(s) => s.latest_error_jobs_by_slot(req.slot_id.as_deref())?,
                None => BTreeMap::new(),
            };
            let include_rejected = req.include_rejected.unwrap_or(false);
            let mut all_cands = if req.slot_id.is_none() {
                match &store_opt {
                    Some(s) => Some(s.list_all_candidates(include_rejected)?),
                    None => Some(BTreeMap::new()),
                }
            } else {
                None
            };
            let slot_ids_filter: Option<BTreeSet<&str>> = req
                .slot_ids
                .as_ref()
                .filter(|ids| !ids.is_empty())
                .map(|ids| ids.iter().map(String::as_str).collect());
            let slot_needle = req
                .slot_filter
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty());

            let mut slots_json = Vec::new();
            for slot in &plan.slots {
                if let Some(ref target_id) = req.slot_id {
                    if &slot.id != target_id {
                        continue;
                    }
                } else {
                    if let Some(ref set) = slot_ids_filter {
                        if !set.contains(slot.id.as_str()) {
                            continue;
                        }
                    }
                    if let Some(ref needle) = slot_needle {
                        if !slot.id.to_ascii_lowercase().contains(needle) {
                            continue;
                        }
                    }
                }
                let sel = selections
                    .get(&slot.id)
                    .map(|s| s.state.clone())
                    .unwrap_or_default();
                let cands = if let Some(ref mut map) = all_cands {
                    map.remove(&slot.id).unwrap_or_default()
                } else {
                    match &store_opt {
                        Some(s) => s.list_candidates(&slot.id, include_rejected)?,
                        None => Vec::new(),
                    }
                };
                let selected_image_path = match sel.candidate_id() {
                    Some(cid) => cands
                        .iter()
                        .find(|c| c.id == cid)
                        .map(|c| c.file_rel_path.clone())
                        .or_else(|| {
                            store_opt
                                .as_ref()
                                .and_then(|s| s.get_candidate(cid).ok().flatten())
                                .map(|c| c.file_rel_path)
                        })
                        .map(|rel| Value::String(join_clean_path(&rt_clean_path, &rel)))
                        .unwrap_or(Value::Null),
                    None => Value::Null,
                };
                let latest_cand = cands
                    .iter()
                    .rev()
                    .find(|c| !c.rejected)
                    .or_else(|| cands.last());
                let latest_candidate_id = latest_cand
                    .map(|c| Value::String(c.id.clone()))
                    .unwrap_or(Value::Null);
                let latest_candidate_path = latest_cand
                    .map(|c| Value::String(join_clean_path(&rt_clean_path, &c.file_rel_path)))
                    .unwrap_or(Value::Null);
                let last_error = last_errors
                    .get(&slot.id)
                    .map(serde_json::to_value)
                    .transpose()?
                    .unwrap_or(Value::Null);
                slots_json.push(json!({
                    "slot_id": slot.id,
                    "role": slot.role,
                    "depth": slot.depth,
                    "is_anchor": slot.is_anchor,
                    "depends_on": slot.depends_on,
                    "selection": sel,
                    "selected_image_path": selected_image_path,
                    "latest_candidate_id": latest_candidate_id,
                    "latest_candidate_path": latest_candidate_path,
                    "last_error": last_error,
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
            let sheet_opts = ContactSheetOptions {
                include_rejected,
                inspect_roi: req.inspect_roi.clone(),
            };
            if let Some(slot_id) = req
                .slot_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if req.slot_ids.as_ref().map(|v| v.is_empty()).unwrap_or(true) {
                    let report = build_contact_sheet_with_options(ws, slot_id, &sheet_opts)?;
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
                let store_opt = AtelierStore::open_read_only(ws)?;
                let selections = match &store_opt {
                    Some(s) => s.list_selections()?,
                    None => BTreeMap::new(),
                };
                let counts = match &store_opt {
                    Some(s) => s.candidate_counts_by_slot()?,
                    None => BTreeMap::new(),
                };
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
                build_mega_contact_sheets_with_options(ws, &target_ids, max_per_sheet, &sheet_opts)?;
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
            let prev_studio_rev = store.studio_rev()?;
            let mut resolved = Vec::with_capacity(ids.len());
            for raw in &ids {
                resolved.push(resolve_candidate_id_or_badge(&store, slot_id, raw)?);
            }
            let rejected = store.reject_candidates(slot_id, &resolved, true)?;
            let studio_rev = store.studio_rev()?;
            Ok(json!({
                "slot_id": slot_id,
                "rejected_count": rejected,
                "selection": store.get_selection(slot_id)?,
                "prev_studio_rev": prev_studio_rev,
                "studio_rev": studio_rev,
            }))
        }
        "unreject" => {
            let slot_id = req
                .slot_id
                .as_deref()
                .ok_or_else(|| UibeniError::Manifest("unreject requires 'slot_id'".to_string()))?;
            let mut ids = Vec::new();
            if let Some(ref single) = req.candidate_id {
                ids.push(single.clone());
            }
            if let Some(ref list) = req.candidate_ids {
                ids.extend(list.iter().cloned());
            }
            if ids.is_empty() {
                return Err(UibeniError::Manifest(
                    "unreject requires 'candidate_id' or 'candidate_ids'".to_string(),
                ));
            }
            let mut store = AtelierStore::open(ws)?;
            let mut resolved = Vec::with_capacity(ids.len());
            for raw in &ids {
                resolved.push(resolve_rejected_id_or_badge(&store, slot_id, raw)?);
            }
            let restored = store.unreject_candidates(slot_id, &resolved, true)?;
            Ok(json!({
                "slot_id": slot_id,
                "restored_count": restored,
                "selection": store.get_selection(slot_id)?,
            }))
        }
        "reroll" => {
            let slot_id = req
                .slot_id
                .as_deref()
                .ok_or_else(|| UibeniError::Manifest("reroll requires 'slot_id'".to_string()))?;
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
                stage: None,
                seed: req.seed,
                slot_seeds: req.slot_seeds.clone(),
                params_override: req.params_override.clone(),
                auto_stage: None,
            };
            let mut store = AtelierStore::open(ws)?;
            let selections = store.list_selections()?;
            let Some(prepared) = prepare_batch_jobs(ws, &batch_req, &selections)? else {
                return Ok(json!({
                    "batch_id": Value::Null,
                    "enqueued": 0,
                    "message": "no slot to reroll",
                    "counts": store.queue_counts(None)?,
                }));
            };
            let inserted = store.clear_staged_and_enqueue_batch(
                &[slot_id.to_string()],
                &prepared.jobs,
                true,
            )?;
            finish_enqueued_batch(
                ws,
                &store,
                &prepared,
                &inserted,
                batch_req.wait_ms,
                runtime,
                launcher,
            )
        }
        "lookbook" => {
            let effective_slot_ids = req.slot_ids.clone().or_else(|| {
                req.slot_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![s.to_string()])
            });
            let report = build_lookbook(
                ws,
                &LookbookOptions {
                    slot_ids: effective_slot_ids,
                    slot_filter: req.slot_filter.clone(),
                    columns: req.columns,
                    title: req.title.clone(),
                    output_path: req.output_path.clone(),
                    copy_originals_dir: req.copy_originals_dir.clone(),
                },
            )?;
            Ok(serde_json::to_value(report)?)
        }
        "stage_preview" => {
            let bg_path = req
                .bg_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    UibeniError::Manifest("stage_preview requires 'bg_path'".to_string())
                })?
                .to_string();
            let effective_slot_ids = req.slot_ids.clone().or_else(|| {
                req.slot_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![s.to_string()])
            });
            let report = build_stage_preview(
                ws,
                &StagePreviewOptions {
                    bg_path,
                    slot_ids: effective_slot_ids,
                    sprite_paths: req.sprite_paths.clone(),
                    labels: req.labels.clone(),
                    mode: req.mode.clone(),
                    dialogue_bar: req.dialogue_bar,
                    columns: req.columns,
                    title: req.title.clone(),
                    output_path: req.output_path.clone(),
                },
            )?;
            Ok(serde_json::to_value(report)?)
        }
        other => Err(UibeniError::Manifest(format!(
            "unsupported uibeni_review action '{other}' (expected summary|contact_sheet|lookbook|stage_preview|stage_pick|reject|unreject|reroll|decide|prepare_edit|ingest)"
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
    let reroll_list: Vec<String> = req
        .reroll_slots
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let prepared_reroll = if !reroll_list.is_empty() {
        let current_selections = store.list_selections()?;
        let batch_req = BatchRequest {
            workspace_dir: req.workspace_dir.clone(),
            action: "enqueue".to_string(),
            profile: req.profile.clone(),
            slot_ids: Some(reroll_list.clone()),
            samples_per_slot: Some(req.samples_per_slot.unwrap_or(1).max(1)),
            max_anlas: Some(req.max_anlas.unwrap_or(0)),
            max_images: Some(DEFAULT_MAX_IMAGES),
            wait_ms: req.wait_ms,
            batch_id: None,
            acknowledge_discard: None,
            stage: None,
            seed: req.seed,
            slot_seeds: req.slot_seeds.clone(),
            params_override: req.params_override.clone(),
            auto_stage: None,
        };
        prepare_batch_jobs(ws, &batch_req, &current_selections)?
    } else {
        None
    };

    let tx_input = ReviewDecisionTxInput {
        rejects: req.rejects.clone().unwrap_or_default(),
        picks: req.picks.clone().unwrap_or_default(),
        crops: req.crops.clone().unwrap_or_default(),
        reroll_slots: reroll_list,
        reroll_jobs: prepared_reroll
            .as_ref()
            .map(|p| p.jobs.clone())
            .unwrap_or_default(),
        by_agent: true,
    };
    let tx_out = store.apply_review_decision(&tx_input)?;

    if let Some(ref prepared) = prepared_reroll {
        let reroll_batch = finish_enqueued_batch(
            ws,
            &store,
            prepared,
            &tx_out.reroll_inserted,
            req.wait_ms,
            runtime,
            launcher,
        )?;
        let reroll_worker_started = reroll_batch
            .get("worker_started")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let worker_started = if reroll_worker_started {
            true
        } else if tx_out.promoted_waiting_jobs > 0 && !store.is_paused()? {
            launch_worker(ws, runtime, launcher)?
        } else {
            false
        };
        return Ok(json!({
            "staged_count": tx_out.staged_count,
            "cropped_count": tx_out.cropped_count,
            "rejected_count": tx_out.rejected_count,
            "promoted_waiting_jobs": tx_out.promoted_waiting_jobs,
            "worker_started": worker_started,
            "reroll_batch": reroll_batch,
            "selections": tx_out.selections,
        }));
    }

    let worker_started = if tx_out.promoted_waiting_jobs > 0 && !store.is_paused()? {
        launch_worker(ws, runtime, launcher)?
    } else {
        false
    };

    Ok(json!({
        "staged_count": tx_out.staged_count,
        "cropped_count": tx_out.cropped_count,
        "rejected_count": tx_out.rejected_count,
        "promoted_waiting_jobs": tx_out.promoted_waiting_jobs,
        "worker_started": worker_started,
        "reroll_batch": Value::Null,
        "selections": tx_out.selections,
    }))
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

pub fn resolve_rejected_id_or_badge(
    store: &AtelierStore,
    slot_id: &str,
    raw: &str,
) -> Result<String> {
    let trimmed = raw.trim();
    let x_num = trimmed
        .strip_prefix("#X")
        .or_else(|| trimmed.strip_prefix("#x"))
        .or_else(|| trimmed.strip_prefix('X'))
        .or_else(|| trimmed.strip_prefix('x'));

    if let Some(num_str) = x_num {
        if let Ok(idx) = num_str.parse::<usize>() {
            if idx >= 1 {
                let all_rejected = store.list_rejected_candidates(slot_id)?;
                let rt_dir = store.runtime_dir();
                let visible: Vec<_> = all_rejected
                    .iter()
                    .filter(|cand| {
                        rt_dir
                            .join(
                                cand.file_rel_path
                                    .replace('/', std::path::MAIN_SEPARATOR_STR),
                            )
                            .is_file()
                    })
                    .collect();
                if let Some(found) = visible.get(idx - 1) {
                    return Ok(found.id.clone());
                }
                if let Some(found) = all_rejected.get(idx - 1) {
                    return Ok(found.id.clone());
                }
            }
        }
    } else if let Some(num_str) = trimmed.strip_prefix('#') {
        if let Ok(idx) = num_str.parse::<usize>() {
            if idx >= 1 {
                let all = store.list_candidates(slot_id, true)?;
                if let Some(found) = all.get(idx - 1) {
                    if found.rejected {
                        return Ok(found.id.clone());
                    }
                }
                let rejected = store.list_rejected_candidates(slot_id)?;
                if let Some(found) = rejected.get(idx - 1) {
                    return Ok(found.id.clone());
                }
            }
        }
    }

    Ok(trimmed.to_string())
}
