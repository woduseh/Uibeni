use super::{
    compute_export_input_hash, encoded_image_has_alpha, output_ledger_key, output_path_key,
    process_and_encode_image,
    publish::{read_optional, FileChange},
    sha256_hex, validate_export_output_path, ExportOptions, ExportedAssetItem,
    LockedSlotProvenance, Result, UibeniError,
};
use crate::{
    manifest::{ExportTarget, SelectionState},
    paths::join_clean_path,
    planner::ResolvedSlot,
    store::{now_epoch_ms, AtelierStore, CandidateRecord, CropRect, ExportLedgerEntry},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub(super) struct TargetDestination {
    pub dir: PathBuf,
    pub key: String,
    pub has_local_target: bool,
    pub ledger: BTreeMap<String, ExportLedgerEntry>,
}

pub(super) struct ExportPlan<'a> {
    pub jobs: Vec<ExportJob<'a>>,
    pub output_owners: BTreeMap<String, &'a str>,
    pub missing_slots: Vec<String>,
    pub skipped_staged: usize,
}

pub(super) struct ExportJob<'a> {
    pub slot: &'a ResolvedSlot,
    pub dest_key: String,
    pub target: &'a ExportTarget,
    pub output: String,
    pub state: &'static str,
    pub candidate: CandidateRecord,
    pub crop: Option<CropRect>,
}

pub(super) struct Asset {
    pub dest_key: String,
    pub item: ExportedAssetItem,
    pub ledger: ExportLedgerEntry,
    pub provenance: LockedSlotProvenance,
    pub change: Option<FileChange>,
}

pub(super) fn plan_export<'a>(
    slots: &'a [ResolvedSlot],
    targets: &BTreeMap<&str, (String, &'a ExportTarget)>,
    store: Option<&AtelierStore>,
    filter_target: Option<&str>,
    slot_filter: Option<&BTreeSet<&str>>,
    include_staged: bool,
) -> Result<ExportPlan<'a>> {
    let selections = store
        .map(AtelierStore::list_selections)
        .transpose()?
        .unwrap_or_default();
    let mut missing_slots = Vec::new();
    let mut skipped_staged = 0;
    let mut selected = Vec::new();
    let mut ids = Vec::new();
    let mut output_owners = BTreeMap::new();

    for slot in slots {
        if !slot.export {
            continue;
        }
        let logical = slot.target.as_deref().unwrap_or("default");
        let (dest_key, target) = &targets[logical];
        // A filtered export must also protect files belonging to other targets.
        let in_scope = filter_target.is_none_or(|ft| ft == logical);
        let output = match validate_export_output_path(&slot.output_rel_path) {
            Err(_) if !in_scope => continue,
            result => result?,
        };
        let path = output_path_key(dest_key, &output);
        if let Some(previous) = output_owners.insert(path, slot.id.as_str()) {
            return Err(UibeniError::Export(format!(
                "duplicate output path '{output}' for slots '{previous}' and '{}'",
                slot.id
            )));
        }
        if !in_scope || slot_filter.is_some_and(|set| !set.contains(slot.id.as_str())) {
            continue;
        }
        let selection = selections.get(&slot.id);
        let (state, id) = match selection.map(|s| &s.state) {
            Some(SelectionState::Locked { candidate_id }) => ("locked", candidate_id),
            Some(SelectionState::Staged { candidate_id }) if include_staged => {
                ("staged", candidate_id)
            }
            _ => {
                if selection.is_some_and(|s| matches!(s.state, SelectionState::Staged { .. })) {
                    skipped_staged += 1;
                }
                missing_slots.push(slot.id.clone());
                continue;
            }
        };
        selected.push((
            slot,
            dest_key.clone(),
            *target,
            output,
            state,
            selection.and_then(|s| s.crop.clone()),
        ));
        ids.push(id.clone());
    }

    let mut records = store
        .map(|s| s.get_candidates_by_ids(&ids))
        .transpose()?
        .unwrap_or_default();
    let mut jobs = Vec::with_capacity(selected.len());
    for ((slot, dest_key, target, output, state, crop), id) in selected.into_iter().zip(ids) {
        let candidate = records
            .remove(&id)
            .filter(|c| c.slot_id == slot.id)
            .ok_or_else(|| {
                UibeniError::NotFound(format!(
                    "selected candidate '{id}' for slot '{}' not found",
                    slot.id
                ))
            })?;
        jobs.push(ExportJob {
            slot,
            dest_key,
            target,
            output,
            state,
            candidate,
            crop,
        });
    }
    Ok(ExportPlan {
        jobs,
        output_owners,
        missing_slots,
        skipped_staged,
    })
}

pub(super) fn prepare_job(
    job: ExportJob<'_>,
    dest: &TargetDestination,
    runtime: &Path,
    options: &ExportOptions,
) -> Result<Asset> {
    let ExportJob {
        slot,
        dest_key,
        target,
        output,
        state,
        candidate: cand,
        crop,
    } = job;
    let format = slot.export_format.as_ref().unwrap_or(&target.format);
    let max_dimension = slot.max_dimension.or(target.max_dimension);
    let input_hash =
        compute_export_input_hash(&cand.sha256, crop.as_ref(), max_dimension, &output, format)?;
    let prev = if dest.has_local_target {
        dest.ledger.get(&output_ledger_key(&output))
    } else {
        None
    };
    let path = dest.dir.join(&output);
    let existing_bytes = if dest.has_local_target {
        read_optional(&path)?
    } else {
        None
    };
    let current = existing_bytes.as_deref().map(sha256_hex);
    let managed = prev.and_then(|e| e.output_sha256.as_ref());
    let matches_ledger = current.is_some() && current.as_ref() == managed;
    let renamed = prev.is_some_and(|e| e.output_rel_path != output);
    let cache_hit =
        prev.filter(|e| !options.force && !renamed && matches_ledger && e.input_hash == input_hash);
    let mut change = None;
    let (width, height, bytes, format, output_sha256, has_alpha) = if let Some(hit) = cache_hit {
        let has_alpha = existing_bytes
            .as_deref()
            .is_some_and(encoded_image_has_alpha);
        (
            hit.width,
            hit.height,
            hit.bytes,
            hit.format.clone(),
            hit.output_sha256.clone(),
            has_alpha,
        )
    } else {
        let source = runtime.join(&cand.file_rel_path);
        let raw = fs::read(&source).map_err(|err| {
            UibeniError::Export(format!(
                "failed to read candidate '{}': {err}",
                source.display()
            ))
        })?;
        if sha256_hex(&raw) != cand.sha256 {
            return Err(UibeniError::Export(format!(
                "candidate '{}' changed on disk",
                source.display()
            )));
        }
        let (encoded, width, height, format) =
            process_and_encode_image(&raw, crop.as_ref(), max_dimension, &output, format)?;
        let has_alpha = encoded_image_has_alpha(&encoded);
        let bytes = encoded.len();
        let digest = sha256_hex(&encoded);
        let same_bytes = current.as_ref() == Some(&digest);
        if dest.has_local_target && (renamed || !same_bytes) {
            if !same_bytes && current.is_some() && !matches_ledger && !options.overwrite_external {
                return Err(UibeniError::Export(format!(
                    "'{}' 파일이 외부에서 수정됐거나 이전 배포본임을 확인할 수 없어요. 원본을 다른 곳으로 옮기거나 overwrite_external=true로 다시 배포해 주세요.",
                    path.display()
                )));
            }
            change = Some(FileChange {
                path: path.clone(),
                expected_hash: current,
                contents: Some(encoded),
            });
        }
        (width, height, bytes, format, Some(digest), has_alpha)
    };
    let status = if !dest.has_local_target {
        "virtual"
    } else if change.is_none() {
        "unchanged"
    } else if prev.is_some() {
        "updated"
    } else {
        "added"
    };
    let lower_out = output.to_ascii_lowercase();
    let mime = if format == "png" || lower_out.ends_with(".png") {
        "image/png".to_string()
    } else if format.starts_with("jpeg")
        || lower_out.ends_with(".jpg")
        || lower_out.ends_with(".jpeg")
    {
        "image/jpeg".to_string()
    } else {
        "image/webp".to_string()
    };
    let abs_path =
        (dest.has_local_target && !options.dry_run).then(|| join_clean_path(&dest.dir, &output));
    let asset_stem = Path::new(&output)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&slot.id)
        .to_string();

    let item = ExportedAssetItem {
        slot_id: slot.id.clone(),
        role: slot.role,
        target: slot.target.clone(),
        selection_state: state.into(),
        candidate_id: cand.id.clone(),
        output_rel_path: output.clone(),
        abs_path,
        asset_stem,
        format: format.clone(),
        mime,
        width,
        height,
        bytes,
        has_alpha,
        sha256: output_sha256.clone(),
        status: status.into(),
        when_to_use: slot.when_to_use.clone(),
        axis_values: slot.axis_values.clone(),
    };
    let ledger = ExportLedgerEntry {
        target_bot_dir: dest.key.clone(),
        output_rel_path: output.clone(),
        slot_id: slot.id.clone(),
        candidate_id: cand.id.clone(),
        input_hash,
        output_sha256,
        format,
        width,
        height,
        bytes,
        updated_at: now_epoch_ms(),
    };
    let provenance = LockedSlotProvenance {
        target: slot.target.clone(),
        selection_state: state.into(),
        candidate_id: cand.id,
        output_rel_path: output,
        sha256: cand.sha256,
        backend: cand.backend,
        profile_path: cand.profile_path,
        seed: cand.seed,
        width,
        height,
        stage: cand.stage,
        generation_hop: cand.generation_hop,
        parent_candidate_id: cand.parent_candidate_id,
        crop,
        recipe: cand.recipe,
    };
    if options.dry_run {
        change = None;
    }
    Ok(Asset {
        dest_key,
        item,
        ledger,
        provenance,
        change,
    })
}
