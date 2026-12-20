use super::changes::{load_ledgers, ChangeIndex, PublishState};
use crate::{
    cache::AtelierCache,
    error::Result,
    imgops::{
        dhash_distance, ensure_thumbnail_from_file, thumb_abs_path, thumb_rel_path, THUMB_DIR_NAME,
    },
    manifest::{SelectionState, SlotRole},
    paths::{clean_display_path, join_clean_path, path_to_clean_string},
    profile::{
        estimate_slot_anlas, first_profile_static_ref_image, resolve_slot_profile_path,
        RenderProfile,
    },
    store::{
        AtelierStore, CandidateRecord, CropRect, JobRecord, JobStatus, QueueCounts,
        WorkerLeaseInfo, UIBENI_RUNTIME_DIR,
    },
    worker::{read_live_progress, LiveProgressInfo},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct GcReport {
    pub dry_run: bool,
    pub removed_rejected_files: usize,
    pub removed_orphan_thumbs: usize,
    pub removed_temp_sheets: usize,
    #[cfg_attr(test, ts(type = "number"))]
    pub freed_bytes: u64,
}

pub fn gc_workspace(workspace_dir: &Path, dry_run: bool) -> Result<GcReport> {
    if dry_run {
        let Some(store) = AtelierStore::open_read_only(workspace_dir)? else {
            return Ok(GcReport {
                dry_run: true,
                removed_rejected_files: 0,
                removed_orphan_thumbs: 0,
                removed_temp_sheets: 0,
                freed_bytes: 0,
            });
        };
        let rt_dir = store.runtime_dir();
        let mut removed_rejected_files = 0usize;
        let mut freed_bytes = 0u64;
        for cand in store.list_unreferenced_rejected_candidates()? {
            let full = rt_dir.join(&cand.file_rel_path);
            if full.is_file() {
                let size = std::fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
                removed_rejected_files += 1;
                freed_bytes = freed_bytes.saturating_add(size);
            }
        }
        return finish_gc_thumbs_and_sheets(
            &store,
            &rt_dir,
            true,
            removed_rejected_files,
            freed_bytes,
        );
    }

    let Some(mut rw_store) = AtelierStore::open_if_exists(workspace_dir)? else {
        return Ok(GcReport {
            dry_run: false,
            removed_rejected_files: 0,
            removed_orphan_thumbs: 0,
            removed_temp_sheets: 0,
            freed_bytes: 0,
        });
    };

    let rt_dir = rw_store.runtime_dir();
    let victims = rw_store.claim_and_delete_unreferenced_rejected_candidates()?;
    let mut removed_rejected_files = 0usize;
    let mut freed_bytes = 0u64;

    for cand in victims {
        let full = rt_dir.join(&cand.file_rel_path);
        if full.is_file() {
            let size = std::fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
            if std::fs::remove_file(&full).is_ok() {
                removed_rejected_files += 1;
                freed_bytes = freed_bytes.saturating_add(size);
            }
        }
    }

    finish_gc_thumbs_and_sheets(
        &rw_store,
        &rt_dir,
        false,
        removed_rejected_files,
        freed_bytes,
    )
}

fn finish_gc_thumbs_and_sheets(
    store: &AtelierStore,
    rt_dir: &Path,
    dry_run: bool,
    removed_rejected_files: usize,
    mut freed_bytes: u64,
) -> Result<GcReport> {
    let mut removed_orphan_thumbs = 0usize;
    let mut removed_temp_sheets = 0usize;

    let active_thumb_names: BTreeSet<String> = store
        .list_active_candidate_sha256s()?
        .into_iter()
        .filter_map(|sha| {
            Path::new(&thumb_rel_path(&sha))
                .file_name()
                .and_then(|n| n.to_str())
                .map(String::from)
        })
        .collect();
    let thumbs_dir = rt_dir.join(THUMB_DIR_NAME);
    if thumbs_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&thumbs_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !active_thumb_names.contains(fname) {
                    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    if dry_run || std::fs::remove_file(&path).is_ok() {
                        removed_orphan_thumbs += 1;
                        freed_bytes = freed_bytes.saturating_add(size);
                    }
                }
            }
        }
    }

    let sheets_dir = rt_dir.join("sheets");
    if sheets_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&sheets_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    if dry_run || std::fs::remove_file(&path).is_ok() {
                        removed_temp_sheets += 1;
                        freed_bytes = freed_bytes.saturating_add(size);
                    }
                }
            }
        }
    }

    Ok(GcReport {
        dry_run,
        removed_rejected_files,
        removed_orphan_thumbs,
        removed_temp_sheets,
        freed_bytes,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct StudioCandidateView {
    pub id: String,
    pub badge: String,
    pub sha256: String,
    pub abs_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb_path: Option<String>,
    pub width: u32,
    pub height: u32,
    #[cfg_attr(test, ts(type = "number"))]
    pub seed: u64,
    pub backend: String,
    pub rejected: bool,
    pub stage: String,
    pub generation_hop: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_candidate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quality_hints: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(type = "Record<string, unknown> | null"))]
    pub recipe: Option<Value>,
    #[cfg_attr(test, ts(type = "number"))]
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct StudioSlotView {
    pub id: String,
    pub role: SlotRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default = "default_true_export")]
    pub export: bool,
    pub output_rel_path: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub axis_values: BTreeMap<String, String>,
    pub depends_on: Vec<String>,
    pub depth: usize,
    pub is_anchor: bool,
    pub estimated_anlas: u32,
    pub selection: SelectionState,
    pub crop: Option<CropRect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_state: Option<PublishState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_changed: Option<bool>,
    pub has_uncertain_job: bool,
    #[serde(default)]
    pub has_unreviewed_refine: bool,
    pub active_job_status: Option<JobStatus>,
    pub ref_image_path: Option<String>,
    pub ref_label: Option<String>,
    pub rejected_count: usize,
    pub candidates: Vec<StudioCandidateView>,
}

fn default_true_export() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct StudioQueueSummary {
    pub paused: bool,
    pub lease: Option<WorkerLeaseInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_progress: Option<LiveProgressInfo>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub live_progress_by_slot: BTreeMap<String, LiveProgressInfo>,
    pub counts: QueueCounts,
    pub recent_jobs: Vec<JobRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct StudioSnapshot {
    pub workspace_dir: String,
    pub workspace_name: String,
    pub default_profile: Option<String>,
    pub target_bot_dir: Option<String>,
    #[cfg_attr(test, ts(type = "number"))]
    pub studio_rev: i64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub axes: BTreeMap<String, Vec<String>>,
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

fn compute_candidate_quality_hints(
    cand: &CandidateRecord,
    ref_dhash: Option<u64>,
    is_anchor: bool,
) -> Vec<String> {
    let mut hints = Vec::new();
    if !is_anchor {
        if let (Some(rdh), Some(cdh)) = (ref_dhash, cand.dhash) {
            if dhash_distance(rdh, cdh) <= 2 {
                hints.push("SAME?".to_string());
            }
        }
    }
    if cand.width >= 128 && cand.height >= 128 {
        if let Some(sharp) = cand.sharpness {
            if sharp < 8.0 {
                hints.push("BLUR?".to_string());
            }
        }
    }
    hints
}

fn build_candidate_view(
    rt_clean_path: &Path,
    cand: &CandidateRecord,
    badge: String,
    ref_dhash: Option<u64>,
    is_anchor: bool,
    missing_thumbs: &mut Vec<(String, PathBuf)>,
    seen_missing: &mut BTreeSet<String>,
) -> StudioCandidateView {
    let tpath = thumb_abs_path(rt_clean_path, &cand.sha256);
    let abs_path = join_clean_path(rt_clean_path, &cand.file_rel_path);
    let thumb_path = if tpath.is_file() {
        Some(path_to_clean_string(&tpath))
    } else {
        if seen_missing.insert(cand.sha256.clone()) {
            let src = rt_clean_path.join(
                cand.file_rel_path
                    .replace('/', std::path::MAIN_SEPARATOR_STR),
            );
            if src.is_file() {
                missing_thumbs.push((cand.sha256.clone(), src));
            }
        }
        None
    };

    StudioCandidateView {
        id: cand.id.clone(),
        badge,
        sha256: cand.sha256.clone(),
        abs_path,
        thumb_path,
        width: cand.width,
        height: cand.height,
        seed: cand.seed,
        backend: cand.backend.clone(),
        rejected: cand.rejected,
        stage: cand.stage.clone(),
        generation_hop: cand.generation_hop,
        parent_candidate_id: cand.parent_candidate_id.clone(),
        quality_hints: compute_candidate_quality_hints(cand, ref_dhash, is_anchor),
        recipe: cand.recipe.clone(),
        created_at: cand.created_at,
    }
}

pub fn studio_db_fingerprint(workspace_dir: &Path) -> Result<Option<String>> {
    let Some(store) = AtelierStore::open_read_only(workspace_dir)? else {
        return Ok(None);
    };
    Ok(Some(store.studio_db_fingerprint()?))
}

pub fn studio_db_rev(workspace_dir: &Path) -> Result<Option<i64>> {
    let Some(store) = AtelierStore::open_read_only(workspace_dir)? else {
        return Ok(None);
    };
    Ok(Some(store.studio_rev()?))
}

pub fn handle_list_rejected(
    workspace_dir: &Path,
    slot_id: &str,
) -> Result<Vec<StudioCandidateView>> {
    let ws_display = clean_display_path(workspace_dir);
    let rt_clean_path = PathBuf::from(&ws_display).join(UIBENI_RUNTIME_DIR);
    let Some(store) = AtelierStore::open_read_only(workspace_dir)? else {
        return Ok(Vec::new());
    };
    let rejected = store.list_rejected_candidates(slot_id)?;
    let mut missing = Vec::new();
    let mut seen = BTreeSet::new();
    Ok(rejected
        .iter()
        .filter(|cand| {
            rt_clean_path
                .join(
                    cand.file_rel_path
                        .replace('/', std::path::MAIN_SEPARATOR_STR),
                )
                .is_file()
        })
        .enumerate()
        .map(|(idx, cand)| {
            build_candidate_view(
                &rt_clean_path,
                cand,
                format!("X{}", idx + 1),
                None,
                true,
                &mut missing,
                &mut seen,
            )
        })
        .collect())
}

pub fn handle_studio_snapshot_cached(
    workspace_dir: &Path,
    cache: &mut AtelierCache,
) -> Result<(StudioSnapshot, Vec<(String, PathBuf)>)> {
    let ws_display = clean_display_path(workspace_dir);
    let ws_clean_path = PathBuf::from(&ws_display);
    let rt_clean_path = ws_clean_path.join(UIBENI_RUNTIME_DIR);

    let entry = cache.entry_mut(workspace_dir);
    let (manifest_ref, plan_ref) = entry.get_or_load_manifest_and_plan(workspace_dir)?;
    let manifest = manifest_ref.clone();
    let mut plan = plan_ref.clone();
    // A broken profile must not prevent review of existing images.
    let graph_ready =
        crate::profile::resolve_profile_graph(workspace_dir, &manifest, &mut plan, entry).is_ok();
    let ledgers = load_ledgers(
        workspace_dir,
        &manifest,
        entry.get_or_open_ro_store(workspace_dir)?,
    )?;

    let (
        studio_rev,
        selections,
        active_and_uncertain,
        recent_jobs,
        queue_counts,
        paused,
        lease,
        all_candidates,
        rejected_counts,
    ) = {
        let store_opt = entry.get_or_open_ro_store(workspace_dir)?;
        match store_opt {
            Some(store) => {
                let b = store.read_snapshot_bundle()?;
                (
                    b.studio_rev,
                    b.selections,
                    b.active_and_uncertain,
                    b.recent_jobs,
                    b.queue_counts,
                    b.paused,
                    b.lease,
                    b.all_candidates,
                    b.rejected_counts,
                )
            }
            None => (
                0,
                BTreeMap::new(),
                Vec::new(),
                Vec::new(),
                QueueCounts::default(),
                false,
                None,
                BTreeMap::new(),
                BTreeMap::new(),
            ),
        }
    };

    let changes = ChangeIndex::new(
        workspace_dir,
        &manifest,
        &ledgers,
        &selections,
        &all_candidates,
    );
    let mut uncertain_by_slot: BTreeSet<String> = BTreeSet::new();
    let mut active_job_by_slot: BTreeMap<String, JobStatus> = BTreeMap::new();
    for job in &active_and_uncertain {
        if job.status == JobStatus::Uncertain {
            uncertain_by_slot.insert(job.slot_id.clone());
        }
        if matches!(
            job.status,
            JobStatus::Running
                | JobStatus::Submitting
                | JobStatus::Cancelling
                | JobStatus::Queued
                | JobStatus::WaitingAnchor
        ) {
            active_job_by_slot
                .entry(job.slot_id.clone())
                .or_insert(job.status);
        }
    }

    let mut winner_info_by_slot: BTreeMap<&str, (String, Option<u64>)> = BTreeMap::new();
    for (slot_id, sel) in &selections {
        if let Some(cid) = sel.state.candidate_id() {
            if let Some(cand) = all_candidates
                .get(slot_id)
                .and_then(|list| list.iter().find(|c| c.id == cid))
            {
                let full = rt_clean_path.join(
                    cand.file_rel_path
                        .replace('/', std::path::MAIN_SEPARATOR_STR),
                );
                if full.is_file() {
                    winner_info_by_slot
                        .insert(slot_id.as_str(), (path_to_clean_string(&full), cand.dhash));
                }
            }
        }
    }

    let mut slots = Vec::with_capacity(plan.slots.len());
    let mut missing_thumbs: Vec<(String, PathBuf)> = Vec::new();
    let mut seen_missing_thumbs: BTreeSet<String> = BTreeSet::new();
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
        let mut estimated_anlas = slot.estimated_anlas;
        let mut loaded_profile: Option<RenderProfile> = None;

        if let Ok(p_path) = resolve_slot_profile_path(&manifest, slot, None) {
            profile_path_opt = Some(p_path.clone());
            if workspace_dir.join(&p_path).is_file() {
                if let Ok(prof) = entry.get_or_load_profile(workspace_dir, &p_path) {
                    if !graph_ready {
                        estimated_anlas = estimate_slot_anlas(&prof, slot).unwrap_or_default();
                    }
                    if matches!(selection, SelectionState::Empty) {
                        estimated_anlas_total =
                            estimated_anlas_total.saturating_add(estimated_anlas);
                    }
                    loaded_profile = Some(prof);
                }
            }
        }

        let mut ref_image_path = None;
        let mut ref_label = None;
        let mut ref_dhash = None;
        for dep in &slot.depends_on {
            if let Some((path, dhash)) = winner_info_by_slot.get(dep.as_str()) {
                ref_image_path = Some(path.clone());
                ref_label = Some(dep.clone());
                ref_dhash = *dhash;
                break;
            }
        }
        if ref_image_path.is_none() {
            if let Some(ref prof) = loaded_profile {
                if let Some(static_ref) = first_profile_static_ref_image(&ws_clean_path, prof, slot)
                {
                    ref_label = static_ref
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(String::from);
                    ref_image_path = Some(path_to_clean_string(&static_ref));
                }
            }
        }

        let candidates: Vec<StudioCandidateView> = all_candidates
            .get(&slot.id)
            .map(|list| {
                list.iter()
                    .enumerate()
                    .map(|(idx, cand)| {
                        build_candidate_view(
                            &rt_clean_path,
                            cand,
                            format!("#{}", idx + 1),
                            ref_dhash,
                            slot.is_anchor,
                            &mut missing_thumbs,
                            &mut seen_missing_thumbs,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        let has_unreviewed_refine = match &selection {
            SelectionState::Staged { candidate_id } => candidates.iter().any(|c| {
                !c.rejected && c.parent_candidate_id.as_deref() == Some(candidate_id.as_str())
            }),
            _ => false,
        };

        slots.push(StudioSlotView {
            id: slot.id.clone(),
            role: slot.role,
            group: slot.group.clone(),
            profile: profile_path_opt,
            target: slot.target.clone(),
            export: slot.export,
            output_rel_path: slot.output_rel_path.clone(),
            axis_values: slot.axis_values.clone(),
            depends_on: slot.depends_on.clone(),
            depth: slot.depth,
            is_anchor: slot.is_anchor,
            estimated_anlas,
            selection,
            crop,
            publish_state: changes.publish_state(slot)?,
            anchor_changed: changes.anchor_changed(&slot.id),
            has_uncertain_job,
            has_unreviewed_refine,
            active_job_status: active_job_by_slot.get(&slot.id).copied(),
            ref_image_path,
            ref_label,
            rejected_count: rejected_counts.get(&slot.id).copied().unwrap_or(0),
            candidates,
        });
    }

    let axes: BTreeMap<String, Vec<String>> = manifest
        .axes
        .iter()
        .map(|(k, items)| (k.clone(), items.iter().map(|i| i.id.clone()).collect()))
        .collect();

    let live_progress = read_live_progress(workspace_dir);
    let mut live_progress_by_slot = BTreeMap::new();
    if let Some(ref lp) = live_progress {
        live_progress_by_slot.insert(lp.slot_id.clone(), lp.clone());
    }

    let target_bot_dir = manifest.display_target_summary();
    let snapshot = StudioSnapshot {
        workspace_dir: ws_display,
        workspace_name: manifest.name,
        default_profile: manifest.default_profile,
        target_bot_dir,
        studio_rev,
        axes,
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
            live_progress,
            live_progress_by_slot,
            counts: queue_counts,
            recent_jobs,
        },
        slots,
    };

    Ok((snapshot, missing_thumbs))
}

pub fn handle_studio_snapshot(workspace_dir: &Path) -> Result<StudioSnapshot> {
    let mut cache = AtelierCache::default();
    let (mut snapshot, missing_thumbs) = handle_studio_snapshot_cached(workspace_dir, &mut cache)?;
    if !missing_thumbs.is_empty() {
        use rayon::prelude::*;
        let rt_clean_path = PathBuf::from(&snapshot.workspace_dir).join(UIBENI_RUNTIME_DIR);
        let built: BTreeMap<String, String> = missing_thumbs
            .par_iter()
            .filter_map(|(sha, src)| {
                ensure_thumbnail_from_file(&rt_clean_path, sha, src)
                    .ok()
                    .map(|p| (sha.clone(), path_to_clean_string(&p)))
            })
            .collect();
        if !built.is_empty() {
            for slot in &mut snapshot.slots {
                for cand in &mut slot.candidates {
                    if cand.thumb_path.is_none() {
                        if let Some(tp) = built.get(&cand.sha256) {
                            cand.thumb_path = Some(tp.clone());
                        }
                    }
                }
            }
        }
    }
    Ok(snapshot)
}
