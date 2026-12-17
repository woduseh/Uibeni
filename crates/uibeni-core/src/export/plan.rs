use super::{
    compute_export_input_hash, encoded_image_has_alpha, output_ledger_key,
    process_and_encode_image,
    publish::{read_optional, FileChange},
    sha256_hex, validate_export_output_path, CatalogInlineAsset, ExportOptions, ExportedAssetItem,
    LockedSlotProvenance, Result, UibeniError,
};
use crate::{
    manifest::{ExportTarget, SelectionState, SlotRole},
    planner::ResolvedSlot,
    store::{now_epoch_ms, AtelierStore, CandidateRecord, CropRect, ExportLedgerEntry},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

pub(super) struct ExportPlan<'a> {
    pub jobs: Vec<ExportJob<'a>>,
    pub outputs: BTreeSet<String>,
    pub missing_slots: Vec<String>,
    pub skipped_staged: usize,
}

pub(super) struct ExportJob<'a> {
    slot: &'a ResolvedSlot,
    output: String,
    state: &'static str,
    candidate: CandidateRecord,
    crop: Option<CropRect>,
}

pub(super) struct Asset {
    pub item: ExportedAssetItem,
    pub inline: Option<CatalogInlineAsset>,
    pub ledger: ExportLedgerEntry,
    pub provenance: LockedSlotProvenance,
    pub change: Option<FileChange>,
}

pub(super) fn plan_export<'a>(
    slots: &'a [ResolvedSlot],
    store: Option<&AtelierStore>,
    options: &ExportOptions,
) -> Result<ExportPlan<'a>> {
    let selections = store
        .map(AtelierStore::list_selections)
        .transpose()?
        .unwrap_or_default();
    let filter = options
        .slot_ids
        .as_ref()
        .map(|ids| ids.iter().collect::<BTreeSet<_>>());
    let mut missing_slots = Vec::new();
    let mut skipped_staged = 0;
    let mut outputs = BTreeSet::new();
    let mut selected = Vec::new();
    let mut ids = Vec::new();
    for slot in slots {
        let output = validate_export_output_path(&slot.output_rel_path)?;
        if !outputs.insert(output_ledger_key(&output)) {
            return Err(UibeniError::Export(format!(
                "duplicate output path '{output}'"
            )));
        }
        if filter.as_ref().is_some_and(|set| !set.contains(&slot.id)) {
            continue;
        }
        let selection = selections.get(&slot.id);
        let (state, id) = match selection.map(|s| &s.state) {
            Some(SelectionState::Locked { candidate_id }) => ("locked", candidate_id),
            Some(SelectionState::Staged { candidate_id }) if options.include_staged => {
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
        selected.push((slot, output, state, selection.and_then(|s| s.crop.clone())));
        ids.push(id.clone());
    }
    let mut records = store
        .map(|s| s.get_candidates_by_ids(&ids))
        .transpose()?
        .unwrap_or_default();
    let mut jobs = Vec::with_capacity(selected.len());
    for ((slot, output, state, crop), id) in selected.into_iter().zip(ids) {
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
            output,
            state,
            candidate,
            crop,
        });
    }
    Ok(ExportPlan {
        jobs,
        outputs,
        missing_slots,
        skipped_staged,
    })
}

pub(super) struct Destination<'a> {
    pub target: &'a ExportTarget,
    pub dir: &'a Path,
    pub key: &'a str,
    pub ledger: &'a BTreeMap<String, ExportLedgerEntry>,
    pub runtime: &'a Path,
    pub options: &'a ExportOptions,
}

impl Destination<'_> {
    pub fn prepare(&self, job: ExportJob<'_>) -> Result<Asset> {
        let ExportJob {
            slot,
            output,
            state,
            candidate: cand,
            crop,
        } = job;
        let format = slot.export_format.as_ref().unwrap_or(&self.target.format);
        let max_dimension = slot.max_dimension.or(self.target.max_dimension);
        let input_hash =
            compute_export_input_hash(&cand.sha256, crop.as_ref(), max_dimension, &output, format)?;
        let prev = self.ledger.get(&output_ledger_key(&output));
        let path = self.dir.join(&output);
        let existing_bytes = read_optional(&path)?;
        let current = existing_bytes.as_deref().map(sha256_hex);
        let managed = prev.and_then(|e| e.output_sha256.as_ref());
        let matches_ledger = current.is_some() && current.as_ref() == managed;
        let renamed = prev.is_some_and(|e| e.output_rel_path != output);
        let cache_hit = prev.filter(|e| {
            !self.options.force && !renamed && matches_ledger && e.input_hash == input_hash
        });
        let mut change = None;
        let (width, height, bytes, format, output_sha256, has_alpha) = if let Some(hit) = cache_hit
        {
            (
                hit.width,
                hit.height,
                hit.bytes,
                hit.format.clone(),
                hit.output_sha256.clone(),
                existing_bytes
                    .as_deref()
                    .is_some_and(encoded_image_has_alpha),
            )
        } else {
            let source = self.runtime.join(&cand.file_rel_path);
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
            if renamed || !same_bytes {
                if !same_bytes && current.is_some() && !matches_ledger {
                    return Err(UibeniError::Export(format!(
                        "'{}' 파일이 외부에서 수정됐거나 이전 배포본임을 확인할 수 없어요. 원본을 다른 곳으로 옮긴 뒤 다시 배포해 주세요.",path.display()
                    )));
                }
                change = Some(FileChange {
                    path,
                    expected_hash: current,
                    contents: Some(encoded),
                });
            }
            (width, height, bytes, format, Some(digest), has_alpha)
        };
        let status = if change.is_none() {
            "unchanged"
        } else if prev.is_some() {
            "updated"
        } else {
            "added"
        };
        let asset_stem = Path::new(&output)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&slot.id)
            .to_string();
        let inline = (slot.role == SlotRole::Inline).then(|| CatalogInlineAsset {
            slot_id: slot.id.clone(),
            asset_stem: asset_stem.clone(),
            output_rel_path: output.clone(),
            img_tag: format!("<img src=\"{asset_stem}\">"),
            uimori_cue: format!("{{{{img::{asset_stem}}}}}"),
            has_alpha,
            when_to_use: slot.when_to_use.clone(),
            axis_values: slot.axis_values.clone(),
            vars: slot.vars.clone(),
        });
        let item = ExportedAssetItem {
            slot_id: slot.id.clone(),
            role: slot.role,
            selection_state: state.into(),
            candidate_id: cand.id.clone(),
            output_rel_path: output.clone(),
            asset_stem,
            format: format.clone(),
            width,
            height,
            bytes,
            has_alpha,
            sha256: output_sha256.clone(),
            status: status.into(),
        };
        let ledger = ExportLedgerEntry {
            target_bot_dir: self.key.into(),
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
        if self.options.dry_run {
            change = None;
        }
        Ok(Asset {
            item,
            inline,
            ledger,
            provenance,
            change,
        })
    }
}
