use super::ReviewAction;
use super::{
    batch::{finish_enqueued_batch, launch_worker, prepare_batch_jobs, BatchRequest},
    merge_slot_ids, WorkerLauncher,
};
use crate::{
    config::RuntimeConfig,
    error::{Result, UibeniError},
    ingest::{ingest_candidates, prepare_edit, IngestItem, PrepareEditRequest},
    manifest::{load_manifest, SelectionState},
    paths::{clean_display_path, join_clean_path},
    planner::resolve_slot_plan,
    sheet::{
        build_contact_sheet, build_mega_contact_sheet_page, build_mega_contact_sheets,
        numbered_candidates,
    },
    store::{
        AtelierStore, CandidateRecord, CropRect, JobParamsOverride, QueueCounts,
        ReviewDecisionTxInput, SelectionRecord, UIBENI_RUNTIME_DIR,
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
    pub action: ReviewAction,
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
    pub compact: Option<bool>,
    pub changed_only: Option<bool>,
    pub affected_by: Option<String>,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
    #[serde(default)]
    pub samples_per_slot: Option<usize>,
    #[serde(default)]
    pub max_anlas: Option<u32>,
    #[serde(default)]
    pub max_images: Option<usize>,
    #[serde(default)]
    pub wait_ms: Option<u64>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub all_staged: Option<bool>,
    #[serde(default)]
    pub require_staged: Option<bool>,
    pub require_unlocked: Option<bool>,
    #[serde(default)]
    pub all_locked: Option<bool>,
    #[serde(default)]
    pub picks: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub locks: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub unlocks: Option<Vec<String>>,
    #[serde(default)]
    pub unstages: Option<Vec<String>>,
    #[serde(default)]
    pub crop: Option<CropRect>,
    #[serde(default)]
    pub clear_crop: Option<bool>,
    #[serde(default)]
    pub crops: Option<BTreeMap<String, Option<CropRect>>>,
    #[serde(default)]
    pub dry_run: Option<bool>,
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
    pub canvas_fit: Option<String>,
    #[serde(default)]
    pub auto_stage: Option<bool>,
    #[serde(default)]
    pub auto_lock: Option<bool>,
    #[serde(default)]
    pub ingests: Option<Vec<IngestItem>>,
    #[serde(default)]
    pub inline_image: Option<bool>,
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
}

fn affected_slots(
    slots: &[crate::planner::ResolvedSlot],
    anchor: &str,
) -> Result<BTreeSet<String>> {
    if !slots.iter().any(|s| s.id == anchor) {
        return Err(UibeniError::NotFound(format!(
            "anchor slot '{anchor}' not found"
        )));
    }
    let mut by_depth: Vec<_> = slots.iter().collect();
    by_depth.sort_unstable_by_key(|s| s.depth);
    let mut affected = BTreeSet::from([anchor.to_owned()]);
    for slot in by_depth {
        if slot.depends_on.iter().any(|id| affected.contains(id)) {
            affected.insert(slot.id.clone());
        }
    }
    affected.remove(anchor);
    Ok(affected)
}

// A page can depend on candidates in other slots. Fetch those parents and the current
// anchor winners by ID instead of reading every recipe in the workspace.
fn page_candidates(
    store: &AtelierStore,
    ids: &[String],
    selections: &BTreeMap<String, SelectionRecord>,
    include_rejected: bool,
) -> Result<BTreeMap<String, Vec<CandidateRecord>>> {
    let mut by_slot = store.list_candidates_for_slots(ids, include_rejected)?;
    let mut seen: BTreeSet<_> = by_slot.values().flatten().map(|c| c.id.clone()).collect();
    let mut collect = |candidate: &CandidateRecord, pending: &mut Vec<String>| {
        let anchors = super::changes::anchor_inputs(candidate)
            .iter()
            .filter_map(|input| {
                let slot_id = input.get("slot_id")?.as_str()?;
                selections.get(slot_id)?.state.candidate_id()
            });
        for id in candidate
            .parent_candidate_id
            .as_deref()
            .into_iter()
            .chain(anchors)
        {
            if seen.insert(id.to_owned()) {
                pending.push(id.to_owned());
            }
        }
    };
    let mut pending = Vec::new();
    for candidate in by_slot.values().flatten() {
        collect(candidate, &mut pending);
    }
    while !pending.is_empty() {
        let related = store.candidates_by_ids(&pending, include_rejected)?;
        pending.clear();
        for candidate in related.into_values() {
            collect(&candidate, &mut pending);
            by_slot
                .entry(candidate.slot_id.clone())
                .or_default()
                .push(candidate);
        }
    }
    Ok(by_slot)
}

pub fn review_summary(req: &ReviewRequest) -> Result<Value> {
    use super::changes::{ChangeIndex, Ledgers, PublishState};
    let ws = Path::new(&req.workspace_dir);
    let manifest = load_manifest(ws)?;
    let mut plan = resolve_slot_plan(&manifest)?;
    let compact = req.compact.unwrap_or(false);
    let changed_only = req.changed_only.unwrap_or(false);
    let offset = req.offset.unwrap_or(0);
    if req.limit == Some(0) {
        return Err(UibeniError::Manifest(
            "summary limit must be positive".into(),
        ));
    }
    let impact = if let Some(id) = req.affected_by.as_deref() {
        crate::profile::resolve_profile_graph(ws, &manifest, &mut plan, &mut Default::default())?;
        Some(affected_slots(&plan.slots, id)?)
    } else {
        None
    };
    let merged_ids = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref());
    let requested: Option<BTreeSet<&str>> = merged_ids
        .as_ref()
        .map(|ids| ids.iter().map(String::as_str).collect());
    let needle = req
        .slot_filter
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let slots: Vec<_> = plan
        .slots
        .iter()
        .filter(|slot| {
            let matches = if let Some(ref set) = requested {
                set.contains(slot.id.as_str())
            } else {
                needle.is_empty() || slot.id.to_ascii_lowercase().contains(&needle)
            };
            matches && impact.as_ref().is_none_or(|ids| ids.contains(&slot.id))
        })
        .collect();
    // Only changed_only needs the ledger and candidate history to decide membership.
    let mut total = 0;
    let slots = if changed_only {
        slots.as_slice()
    } else {
        total = slots.len();
        let start = offset.min(total);
        let count = req.limit.unwrap_or(total).min(total - start);
        &slots[start..start + count]
    };
    let rt_clean_path = PathBuf::from(clean_display_path(ws)).join(UIBENI_RUNTIME_DIR);
    let store = AtelierStore::open_read_only(ws)?;
    let mut ledgers = Ledgers::new(ws, &manifest);
    let (selections, counts, last_errors, candidates, paused, lease) = if let Some(store) = &store {
        let _read = store.begin_read_snapshot()?;
        ledgers.load(store)?;
        let include_rejected = req.include_rejected.unwrap_or(false);
        let selections = store.list_selections()?;
        let candidates = if slots.len() == plan.slots.len() {
            store.list_all_candidates(include_rejected)?
        } else {
            let ids: Vec<_> = slots.iter().map(|s| s.id.clone()).collect();
            page_candidates(store, &ids, &selections, include_rejected)?
        };
        let error_slot = match slots {
            [slot] => Some(slot.id.as_str()),
            _ => None,
        };
        (
            selections,
            store.queue_counts(None)?,
            store.latest_error_jobs_by_slot(error_slot)?,
            candidates,
            store.is_paused()?,
            store.read_lease()?,
        )
    } else {
        (
            BTreeMap::new(),
            QueueCounts::default(),
            BTreeMap::new(),
            BTreeMap::new(),
            false,
            None,
        )
    };
    let changes = ChangeIndex::new(&manifest, &ledgers, &selections, &candidates);
    let mut rows = Vec::new();
    for slot in slots {
        let selection = selections
            .get(&slot.id)
            .map(|s| &s.state)
            .unwrap_or(&SelectionState::Empty);
        let publish = changes.publish_state(slot)?;
        let anchor_changed = changes.anchor_changed(&slot.id);
        if changed_only {
            if publish != Some(PublishState::Changed)
                && !(publish == Some(PublishState::Unpublished)
                    && selection.candidate_id().is_some())
                && anchor_changed != Some(true)
            {
                continue;
            }
            total += 1;
            if total <= offset || req.limit.is_some_and(|n| rows.len() >= n) {
                continue;
            }
        }
        let cands = candidates
            .get(&slot.id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let latest = cands
            .iter()
            .rev()
            .find(|c| !c.rejected)
            .or_else(|| cands.last());
        let mut row = json!({
            "slot_id":slot.id,
            "selection":selection,
            "candidate_count":cands.len(),
            "latest_candidate_id":latest.map(|c|&c.id),
            "last_error":last_errors.get(&slot.id),
            "publish_state":publish,
            "anchor_changed":anchor_changed,
        });
        if !compact {
            let selected = selection
                .candidate_id()
                .and_then(|cid| cands.iter().find(|c| c.id == cid));
            row["role"] = json!(slot.role);
            row["depth"] = json!(slot.depth);
            row["is_anchor"] = json!(slot.is_anchor);
            row["depends_on"] = json!(slot.depends_on);
            row["selected_image_path"] =
                json!(selected.map(|c| join_clean_path(&rt_clean_path, &c.file_rel_path)));
            row["latest_candidate_path"] =
                json!(latest.map(|c| join_clean_path(&rt_clean_path, &c.file_rel_path)));
            row["candidates"] = serde_json::to_value(cands)?;
        }
        rows.push(row);
    }
    let end = offset.saturating_add(rows.len());
    let mut summary = json!({
        "workspace_name":manifest.name,
        "queue_counts":counts,
        "paused":paused,
        "lease":lease,
        "matched_slots":total,
        "next_offset":(end<total).then_some(end),
    });
    summary["slots"] = Value::Array(rows);
    Ok(summary)
}

fn reroll_request(req: &ReviewRequest, slot_ids: Vec<String>) -> BatchRequest {
    BatchRequest {
        workspace_dir: req.workspace_dir.clone(),
        action: super::BatchAction::Enqueue,
        profile: req.profile.clone(),
        slot_ids: Some(slot_ids),
        samples_per_slot: req.samples_per_slot,
        max_anlas: req.max_anlas,
        max_images: req.max_images,
        wait_ms: req.wait_ms,
        seed: req.seed,
        slot_seeds: req.slot_seeds.clone(),
        params_override: req.params_override.clone(),
        vars_override: req.vars_override.clone(),
        bindings_override: req.bindings_override.clone(),
        auto_stage: req.auto_stage,
        auto_lock: req.auto_lock,
        ..Default::default()
    }
}

pub fn review_contact_sheet(req: &ReviewRequest) -> Result<Value> {
    let ws = Path::new(&req.workspace_dir);
    if req.limit == Some(0) {
        return Err(UibeniError::Manifest(
            "contact_sheet limit must be positive".into(),
        ));
    }
    let paged = req.offset.is_some() || req.limit.is_some();
    let include_rejected = req.include_rejected.unwrap_or(false);
    if !paged && req.slot_ids.as_ref().is_none_or(Vec::is_empty) {
        if let Some(slot_id) = req
            .slot_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(serde_json::to_value(build_contact_sheet(
                ws,
                slot_id,
                include_rejected,
            )?)?);
        }
    }

    let target_ids = if req.slot_id.is_some() || req.slot_ids.is_some() {
        merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref())
            .filter(|ids| !ids.is_empty())
            .ok_or_else(|| {
                UibeniError::Manifest(
                    "contact_sheet requires a non-empty slot_id or slot_ids when specified".into(),
                )
            })?
    } else {
        let manifest = load_manifest(ws)?;
        let plan = resolve_slot_plan(&manifest)?;
        let (selections, counts) = if let Some(store) = AtelierStore::open_read_only(ws)? {
            let _read = store.begin_read_snapshot()?;
            let mut counts = store.candidate_counts_by_slot()?;
            if include_rejected {
                counts.extend(store.rejected_counts_by_slot()?);
            }
            (store.list_selections()?, counts)
        } else {
            (BTreeMap::new(), BTreeMap::new())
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
            if !counts.contains_key(&slot.id) {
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

    // max_slots_per_sheet controls layout. Slice the requested slots before
    // loading originals so a limited request also bounds decoding and IPC.
    let total = target_ids.len();
    let start = req.offset.unwrap_or(0).min(total);
    let end = start + req.limit.unwrap_or(total).min(total - start);
    let build = if paged {
        build_mega_contact_sheet_page
    } else {
        build_mega_contact_sheets
    };
    let mut report = serde_json::to_value(build(
        ws,
        &target_ids[start..end],
        req.max_slots_per_sheet.unwrap_or(8),
        include_rejected,
    )?)?;
    if paged {
        report["matched_slots"] = json!(total);
        report["next_offset"] = json!((end < total).then_some(end));
    }
    Ok(report)
}

pub fn handle_review(
    req: &ReviewRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    handle_review_with_worker(req, &|ws| launch_worker(ws, runtime, launcher))
}

pub(super) fn handle_review_with_worker(
    req: &ReviewRequest,
    start_worker: &dyn Fn(&Path) -> Result<bool>,
) -> Result<Value> {
    let ws = Path::new(&req.workspace_dir);
    match req.action {
        ReviewAction::Summary => review_summary(req),
        ReviewAction::ContactSheet => review_contact_sheet(req),
        ReviewAction::Decide => handle_review_decide(ws, req, start_worker),
        ReviewAction::PrepareEdit => {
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
        ReviewAction::Ingest => {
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
                    canvas_fit: req.canvas_fit.clone(),
                    auto_stage: req.auto_stage,
                    auto_lock: req.auto_lock,
                }]
            };
            let (mut report, should_start) = ingest_candidates(ws, &items)?;
            if should_start {
                report.worker_started = start_worker(ws)?;
            }
            Ok(serde_json::to_value(report)?)
        }
        ReviewAction::StagePick => {
            let slot_id = req.slot_id.as_deref().ok_or_else(|| {
                UibeniError::Manifest("stage_pick requires 'slot_id'".to_string())
            })?;
            let raw_cid = req.candidate_id.as_deref().ok_or_else(|| {
                UibeniError::Manifest("stage_pick requires 'candidate_id'".to_string())
            })?;
            let mut store = AtelierStore::open(ws)?;
            let prev_studio_rev = store.studio_rev()?;
            let resolved_cid = resolve_candidate_id_or_badge(&store, slot_id, raw_cid)?;
            let (selection, promoted) = store.stage_pick_guarded(
                slot_id,
                &resolved_cid,
                req.require_unlocked.unwrap_or(false),
            )?;
            let studio_rev = store.studio_rev()?;
            let worker_started = if promoted > 0 && !store.is_paused()? {
                start_worker(ws)?
            } else {
                false
            };
            Ok(json!({
                "selection": selection,
                "promoted_waiting_jobs": promoted,
                "worker_started": worker_started,
                "prev_studio_rev": prev_studio_rev,
                "studio_rev": studio_rev,
            }))
        }
        ReviewAction::Lock => handle_review_lock(ws, req, start_worker),
        ReviewAction::Unlock | ReviewAction::Unstage => handle_review_release(ws, req),
        ReviewAction::Inspect => review_inspect(req),
        ReviewAction::Gc => {
            let report = super::gc_workspace(ws, req.dry_run.unwrap_or(false))?;
            Ok(serde_json::to_value(report)?)
        }
        ReviewAction::Reject => {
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
            let rejected = store.reject_candidates(slot_id, &resolved)?;
            let studio_rev = store.studio_rev()?;
            Ok(json!({
                "slot_id": slot_id,
                "rejected_count": rejected,
                "selection": store.get_selection(slot_id)?,
                "prev_studio_rev": prev_studio_rev,
                "studio_rev": studio_rev,
            }))
        }
        ReviewAction::Unreject => {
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
            let prev_studio_rev = store.studio_rev()?;
            let mut resolved = Vec::with_capacity(ids.len());
            for raw in &ids {
                resolved.push(resolve_rejected_id_or_badge(&store, slot_id, raw)?);
            }
            let restored = store.unreject_candidates(slot_id, &resolved)?;
            let studio_rev = store.studio_rev()?;
            Ok(json!({
                "slot_id": slot_id,
                "restored_count": restored,
                "selection": store.get_selection(slot_id)?,
                "prev_studio_rev": prev_studio_rev,
                "studio_rev": studio_rev,
            }))
        }
        ReviewAction::Reroll => {
            let target_slots = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref())
                .filter(|ids| !ids.is_empty())
                .ok_or_else(|| {
                    UibeniError::Manifest(
                        "reroll requires 'slot_id' or non-empty 'slot_ids'".to_string(),
                    )
                })?;
            let batch_req = reroll_request(req, target_slots.clone());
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
            let inserted =
                store.enqueue_prepared_batch(&target_slots, &prepared.jobs, Some(&selections))?;
            finish_enqueued_batch(
                ws,
                &store,
                &prepared,
                &inserted,
                batch_req.wait_ms,
                start_worker,
            )
        }
    }
}

fn handle_review_lock(
    ws: &Path,
    req: &ReviewRequest,
    start_worker: &dyn Fn(&Path) -> Result<bool>,
) -> Result<Value> {
    let mut store = AtelierStore::open(ws)?;
    let all_staged = req.all_staged.unwrap_or(false);
    let target_ids = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref());

    let expected = all_staged.then(|| store.list_selections()).transpose()?;
    let mut locks_map = req.locks.clone().unwrap_or_default();
    if let Some(selections) = &expected {
        for (slot_id, sel) in selections {
            if let SelectionState::Staged { candidate_id } = &sel.state {
                locks_map
                    .entry(slot_id.clone())
                    .or_insert_with(|| candidate_id.clone());
            }
        }
    }
    if let Some(ref ids) = target_ids {
        let raw_cid = req.candidate_id.clone().unwrap_or_default();
        for sid in ids {
            locks_map
                .entry(sid.clone())
                .or_insert_with(|| raw_cid.clone());
        }
    }

    let mut crops_map = req.crops.clone().unwrap_or_default();
    let clear_crop = req.clear_crop.unwrap_or(false);
    if clear_crop || req.crop.is_some() {
        let crop_targets = target_ids.unwrap_or_else(|| locks_map.keys().cloned().collect());
        let crop = if clear_crop { None } else { req.crop.clone() };
        for sid in crop_targets {
            crops_map.entry(sid).or_insert_with(|| crop.clone());
        }
    }

    if !all_staged && locks_map.is_empty() && crops_map.is_empty() {
        return Err(UibeniError::Manifest(
            "lock requires 'all_staged: true', 'locks', 'slot_id', or 'slot_ids'".to_string(),
        ));
    }

    let prev_studio_rev = store.studio_rev()?;
    let tx_out = store.apply_prepared_review_decision(
        &ReviewDecisionTxInput {
            locks: locks_map,
            require_staged: req.require_staged.unwrap_or(false),
            crops: crops_map,
            ..Default::default()
        },
        expected.as_ref(),
    )?;
    let studio_rev = store.studio_rev()?;
    let worker_started = if tx_out.promoted_waiting_jobs > 0 && !store.is_paused()? {
        start_worker(ws)?
    } else {
        false
    };
    Ok(json!({
        "locked_count": tx_out.locked_count,
        "cropped_count": tx_out.cropped_count,
        "promoted_waiting_jobs": tx_out.promoted_waiting_jobs,
        "worker_started": worker_started,
        "selections": tx_out.selections,
        "prev_studio_rev": prev_studio_rev,
        "studio_rev": studio_rev,
    }))
}

fn handle_review_release(ws: &Path, req: &ReviewRequest) -> Result<Value> {
    let mut store = AtelierStore::open(ws)?;
    let unlock = req.action == ReviewAction::Unlock;
    let (action, flag, all) = if unlock {
        ("unlock", "all_locked", req.all_locked)
    } else {
        ("unstage", "all_staged", req.all_staged)
    };
    let mut targets: BTreeSet<_> = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref())
        .unwrap_or_default()
        .into_iter()
        .collect();
    let expected = all
        .unwrap_or(false)
        .then(|| store.list_selections())
        .transpose()?;
    if let Some(selections) = &expected {
        for (id, sel) in selections {
            if matches!(
                (unlock, &sel.state),
                (true, SelectionState::Locked { .. }) | (false, SelectionState::Staged { .. })
            ) {
                targets.insert(id.clone());
            }
        }
    } else if targets.is_empty() {
        return Err(UibeniError::Manifest(format!(
            "{action} requires '{flag}: true', 'slot_id', or 'slot_ids'"
        )));
    }

    let mut edit = ReviewDecisionTxInput::default();
    if unlock {
        edit.unlocks.extend(targets);
    } else {
        edit.unstages.extend(targets);
        edit.require_unlocked = req.require_unlocked.unwrap_or(false);
    }
    let prev_studio_rev = store.studio_rev()?;
    let tx_out = store.apply_prepared_review_decision(&edit, expected.as_ref())?;
    let mut result = json!({
        "selections": tx_out.selections,
        "prev_studio_rev": prev_studio_rev,
        "studio_rev": store.studio_rev()?,
    });
    if unlock {
        result["unlocked_count"] = tx_out.unlocked_count.into();
    } else {
        result["unstaged_count"] = tx_out.unstaged_count.into();
    }
    Ok(result)
}

pub fn review_inspect(req: &ReviewRequest) -> Result<Value> {
    let ws = Path::new(&req.workspace_dir);
    let manifest = load_manifest(ws)?;
    let plan = resolve_slot_plan(&manifest)?;
    let target_ids = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref())
        .filter(|ids| !ids.is_empty())
        .ok_or_else(|| {
            UibeniError::Manifest("inspect requires 'slot_id' or non-empty 'slot_ids'".to_string())
        })?;
    let planned_ids: BTreeSet<&str> = plan.slots.iter().map(|s| s.id.as_str()).collect();
    for sid in &target_ids {
        if !planned_ids.contains(sid.as_str()) {
            return Err(UibeniError::NotFound(format!(
                "slot '{sid}' not found in manifest"
            )));
        }
    }
    let rt_clean_path = PathBuf::from(clean_display_path(ws)).join(UIBENI_RUNTIME_DIR);
    let store = AtelierStore::open_read_only(ws)?.ok_or_else(|| {
        UibeniError::NotFound(format!("slot '{}' has no candidates yet", target_ids[0]))
    })?;
    let requested = req
        .candidate_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let requested_badge = requested.and_then(|raw| {
        rejected_badge_number(raw)
            .map(|n| format!("X{n}"))
            .or_else(|| {
                raw.strip_prefix('#')?
                    .parse::<usize>()
                    .ok()
                    .map(|n| format!("#{n}"))
            })
    });
    let include_rejected = requested.is_some()
        && !requested_badge
            .as_deref()
            .is_some_and(|s| s.starts_with('#'));
    let (selections, candidates) = {
        let _read = store.begin_read_snapshot()?;
        (
            store.list_selections()?,
            store.list_candidates_for_slots(&target_ids, include_rejected)?,
        )
    };
    let mut items = Vec::with_capacity(target_ids.len());

    for sid in &target_ids {
        let sel = selections
            .get(sid)
            .cloned()
            .unwrap_or_else(|| SelectionRecord::empty(sid));
        let rows = numbered_candidates(
            &rt_clean_path,
            candidates.get(sid).map(Vec::as_slice).unwrap_or_default(),
        );
        let (chosen, badge) = if let Some(id) = requested.or_else(|| sel.state.candidate_id()) {
            rows.iter()
                .find(|(cand, label)| {
                    requested_badge
                        .as_ref()
                        .map_or_else(|| cand.id == id, |badge| label == badge)
                })
                .ok_or_else(|| {
                    UibeniError::NotFound(format!("candidate '{id}' not found in slot '{sid}'"))
                })?
        } else {
            rows.last().ok_or_else(|| {
                UibeniError::NotFound(format!("slot '{sid}' has no active candidates"))
            })?
        };
        let file_path = join_clean_path(&rt_clean_path, &chosen.file_rel_path);
        let mut item = json!({
            "slot_id": sid,
            "selection": sel.state,
            "crop": sel.crop,
            "candidate_id": chosen.id,
            "badge": badge,
            "file_path": file_path,
            "width": chosen.width,
            "height": chosen.height,
            "seed": chosen.seed,
            "backend": chosen.backend,
            "profile_path": chosen.profile_path,
            "stage": chosen.stage,
            "generation_hop": chosen.generation_hop,
            "parent_candidate_id": chosen.parent_candidate_id,
            "rejected": chosen.rejected,
        });
        if !req.compact.unwrap_or(false) {
            item["recipe"] = json!(chosen.recipe);
        }
        items.push(item);
    }

    Ok(json!({
        "workspace_name": manifest.name,
        "count": items.len(),
        "items": items,
    }))
}

fn handle_review_decide(
    ws: &Path,
    req: &ReviewRequest,
    start_worker: &dyn Fn(&Path) -> Result<bool>,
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

    let (prepared_reroll, expected_rerolls) = if !reroll_list.is_empty() {
        let current_selections = store.list_selections()?;
        let batch_req = reroll_request(req, reroll_list.clone());
        let prepared = prepare_batch_jobs(ws, &batch_req, &current_selections)?;
        (prepared, Some(current_selections))
    } else {
        (None, None)
    };

    let prev_studio_rev = store.studio_rev()?;
    let tx_input = ReviewDecisionTxInput {
        unlocks: req.unlocks.clone().unwrap_or_default(),
        unstages: req.unstages.clone().unwrap_or_default(),
        rejects: req.rejects.clone().unwrap_or_default(),
        picks: req.picks.clone().unwrap_or_default(),
        locks: req.locks.clone().unwrap_or_default(),
        require_staged: false,
        require_unlocked: false,
        crops: req.crops.clone().unwrap_or_default(),
        reroll_slots: reroll_list,
        reroll_jobs: prepared_reroll
            .as_ref()
            .map(|p| p.jobs.clone())
            .unwrap_or_default(),
    };
    let tx_out = store.apply_prepared_review_decision(&tx_input, expected_rerolls.as_ref())?;
    let studio_rev = store.studio_rev()?;

    if let Some(ref prepared) = prepared_reroll {
        let reroll_batch = finish_enqueued_batch(
            ws,
            &store,
            prepared,
            &tx_out.reroll_inserted,
            req.wait_ms,
            start_worker,
        )?;
        let reroll_worker_started = reroll_batch
            .get("worker_started")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let worker_started = if reroll_worker_started {
            true
        } else if tx_out.promoted_waiting_jobs > 0 && !store.is_paused()? {
            start_worker(ws)?
        } else {
            false
        };
        return Ok(json!({
            "staged_count": tx_out.staged_count,
            "locked_count": tx_out.locked_count,
            "unlocked_count": tx_out.unlocked_count,
            "unstaged_count": tx_out.unstaged_count,
            "cropped_count": tx_out.cropped_count,
            "rejected_count": tx_out.rejected_count,
            "promoted_waiting_jobs": tx_out.promoted_waiting_jobs,
            "worker_started": worker_started,
            "reroll_batch": reroll_batch,
            "selections": tx_out.selections,
            "prev_studio_rev": prev_studio_rev,
            "studio_rev": studio_rev,
        }));
    }

    let worker_started = if tx_out.promoted_waiting_jobs > 0 && !store.is_paused()? {
        start_worker(ws)?
    } else {
        false
    };

    Ok(json!({
        "staged_count": tx_out.staged_count,
        "locked_count": tx_out.locked_count,
        "unlocked_count": tx_out.unlocked_count,
        "unstaged_count": tx_out.unstaged_count,
        "cropped_count": tx_out.cropped_count,
        "rejected_count": tx_out.rejected_count,
        "promoted_waiting_jobs": tx_out.promoted_waiting_jobs,
        "worker_started": worker_started,
        "reroll_batch": Value::Null,
        "selections": tx_out.selections,
        "prev_studio_rev": prev_studio_rev,
        "studio_rev": studio_rev,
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

fn rejected_badge_number(raw: &str) -> Option<usize> {
    raw.strip_prefix('#')
        .unwrap_or(raw)
        .strip_prefix(['X', 'x'])?
        .parse()
        .ok()
}

pub fn resolve_rejected_id_or_badge(
    store: &AtelierStore,
    slot_id: &str,
    raw: &str,
) -> Result<String> {
    let trimmed = raw.trim();
    if let Some(idx) = rejected_badge_number(trimmed) {
        let rejected = store.list_rejected_candidates(slot_id)?;
        let badge = format!("X{idx}");
        return numbered_candidates(&store.runtime_dir(), &rejected)
            .into_iter()
            .find(|(_, label)| label == &badge)
            .map(|(cand, _)| cand.id.clone())
            .ok_or_else(|| {
                UibeniError::NotFound(format!(
                    "rejected candidate '{trimmed}' not found in slot '{slot_id}'"
                ))
            });
    }
    if let Some(num_str) = trimmed.strip_prefix('#') {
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
