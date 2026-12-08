use crate::{
    comfyui::sha256_hex,
    error::{Result, UibeniError},
    from_yaml_str,
    imgops::{fit_dimensions, resize_rgb_fast, resize_rgba_fast, ResizeQuality},
    manifest::{
        load_manifest, sanitize_workspace_rel_path, AxisItem, ExportFormat, OutfitManifestSpec,
        SelectionState, SlotRole, StudioManifest,
    },
    paths::{clean_display_path, path_to_clean_string},
    planner::{resolve_slot_plan, ResolvedSlot},
    store::{
        now_epoch_ms, runtime_dir, AtelierStore, CandidateRecord, CropRect, ExportLedgerEntry,
    },
    write_atomic,
};
use image::{DynamicImage, GenericImageView, ImageFormat};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

pub const LOCKFILE_FILENAME: &str = "uibeni.lock.yaml";

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportOptions {
    #[serde(default)]
    pub include_staged: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub slot_ids: Option<Vec<String>>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub prune_orphans: bool,
    #[serde(default = "default_true")]
    pub write_lockfile: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            include_staged: false,
            dry_run: false,
            slot_ids: None,
            force: false,
            prune_orphans: false,
            write_lockfile: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockedSlotProvenance {
    pub selection_state: String,
    pub candidate_id: String,
    pub output_rel_path: String,
    pub sha256: String,
    pub backend: String,
    pub profile_path: String,
    pub seed: u64,
    pub width: u32,
    pub height: u32,
    pub stage: String,
    pub generation_hop: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_candidate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<CropRect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AtelierLockfile {
    pub version: u32,
    pub workspace_name: String,
    #[serde(default)]
    pub slots: BTreeMap<String, LockedSlotProvenance>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct ExportedAssetItem {
    pub slot_id: String,
    pub role: SlotRole,
    pub selection_state: String,
    pub candidate_id: String,
    pub output_rel_path: String,
    pub asset_stem: String,
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct CatalogInlineAsset {
    pub slot_id: String,
    pub asset_stem: String,
    pub output_rel_path: String,
    pub img_tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_to_use: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub axis_values: BTreeMap<String, String>,
    pub vars: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct UimoriOutfitParts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct UimoriOutfitSlot {
    pub id: String,
    pub label: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<UimoriOutfitParts>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct UimoriAppearanceProfile {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gender: Option<String>,
    pub appearance: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_image_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outfits: Vec<UimoriOutfitSlot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_outfit_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct SlotCatalog {
    pub workspace_name: String,
    pub inline_assets: Vec<CatalogInlineAsset>,
    pub icon_asset: Option<String>,
    pub missing_slots: Vec<String>,
    #[serde(default)]
    pub axes_summary: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub illustration_profiles: Vec<UimoriAppearanceProfile>,
    #[serde(default)]
    pub uifumi_lorebook_block: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct ExportReport {
    pub dry_run: bool,
    pub include_staged: bool,
    pub target_bot_dir: String,
    pub exported_count: usize,
    #[serde(default)]
    pub unchanged_count: usize,
    pub skipped_empty_count: usize,
    pub skipped_staged_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub illustration_profiles_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lockfile_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub orphaned_outputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pruned_orphans: Vec<String>,
    pub items: Vec<ExportedAssetItem>,
    pub catalog: SlotCatalog,
}

struct ExportJobSpec {
    slot: ResolvedSlot,
    norm_output: String,
    sel_label: &'static str,
    cand: CandidateRecord,
    crop: Option<CropRect>,
    src_path: PathBuf,
    dest_path: PathBuf,
    dest_existed_before: bool,
    input_hash: String,
    effective_format: ExportFormat,
    effective_max_dimension: Option<u32>,
    ledger_hit: Option<ExportLedgerEntry>,
    existed_in_ledger: bool,
}

struct ProcessedExportRow {
    item: ExportedAssetItem,
    inline_asset: Option<CatalogInlineAsset>,
    icon: Option<String>,
    ledger_entry: Option<ExportLedgerEntry>,
    provenance: LockedSlotProvenance,
}

fn compute_export_input_hash(
    cand_sha256: &str,
    crop: Option<&CropRect>,
    max_dimension: Option<u32>,
    output_rel_path: &str,
    default_format: &ExportFormat,
) -> Result<String> {
    let payload = serde_json::json!({
        "sha256": cand_sha256,
        "crop": crop,
        "max_dimension": max_dimension,
        "output_rel_path": output_rel_path,
        "format": default_format,
    });
    Ok(sha256_hex(&serde_json::to_vec(&payload)?))
}

fn normalize_target_ledger_key(target_bot_dir: &Path) -> String {
    let cleaned = clean_display_path(target_bot_dir).replace('\\', "/");
    let trimmed = cleaned.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

pub fn export_workspace(workspace_dir: &Path, options: &ExportOptions) -> Result<ExportReport> {
    let manifest = load_manifest(workspace_dir)?;
    let target = manifest.target.as_ref().ok_or_else(|| {
        UibeniError::Export("uibeni.yaml has no 'target' section configured".to_string())
    })?;
    let target_bot_dir = resolve_target_dir(workspace_dir, &target.uifumi_bot_dir);
    let target_ledger_key = normalize_target_ledger_key(&target_bot_dir);
    let plan = resolve_slot_plan(&manifest)?;

    let mut store_opt = if options.dry_run {
        AtelierStore::open_read_only(workspace_dir)?
    } else {
        Some(AtelierStore::open(workspace_dir)?)
    };
    let selections = match store_opt.as_ref() {
        Some(store) => store.list_selections()?,
        None => BTreeMap::new(),
    };
    let ledger = match store_opt.as_ref() {
        Some(store) => store.load_export_ledger(&target_ledger_key)?,
        None => BTreeMap::new(),
    };
    let slot_filter: Option<BTreeSet<&str>> = options
        .slot_ids
        .as_ref()
        .map(|ids| ids.iter().map(String::as_str).collect());

    let mut missing_slots = Vec::new();
    let mut skipped_empty_count = 0usize;
    let mut skipped_staged_count = 0usize;
    let mut planned_outputs: BTreeSet<String> = BTreeSet::new();
    let mut pending_slots: Vec<(
        &ResolvedSlot,
        String,
        &'static str,
        String,
        Option<CropRect>,
    )> = Vec::new();
    let mut needed_cand_ids: Vec<String> = Vec::new();

    for slot in &plan.slots {
        let norm_output = validate_export_output_path(&slot.output_rel_path)?;
        planned_outputs.insert(norm_output.clone());

        if let Some(ref filter) = slot_filter {
            if !filter.contains(slot.id.as_str()) {
                continue;
            }
        }

        let sel_rec = selections.get(&slot.id);
        let (sel_label, candidate_id, crop) = match sel_rec.map(|s| &s.state) {
            Some(SelectionState::Locked { candidate_id }) => (
                "locked",
                candidate_id.clone(),
                sel_rec.and_then(|s| s.crop.clone()),
            ),
            Some(SelectionState::Staged { candidate_id }) if options.include_staged => (
                "staged",
                candidate_id.clone(),
                sel_rec.and_then(|s| s.crop.clone()),
            ),
            Some(SelectionState::Staged { .. }) => {
                skipped_staged_count += 1;
                missing_slots.push(slot.id.clone());
                continue;
            }
            _ => {
                skipped_empty_count += 1;
                missing_slots.push(slot.id.clone());
                continue;
            }
        };

        needed_cand_ids.push(candidate_id.clone());
        pending_slots.push((slot, norm_output, sel_label, candidate_id, crop));
    }

    let mut candidates_map = match store_opt.as_ref() {
        Some(store) => store.get_candidates_by_ids(&needed_cand_ids)?,
        None => BTreeMap::new(),
    };
    let rt_dir = store_opt
        .as_ref()
        .map(AtelierStore::runtime_dir)
        .unwrap_or_else(|| runtime_dir(workspace_dir));
    let mut jobs: Vec<ExportJobSpec> = Vec::with_capacity(pending_slots.len());

    for (slot, norm_output, sel_label, candidate_id, crop) in pending_slots {
        let cand = candidates_map.remove(&candidate_id).ok_or_else(|| {
            UibeniError::NotFound(format!(
                "selected candidate '{candidate_id}' for slot '{}' not found",
                slot.id
            ))
        })?;
        let src_path = rt_dir.join(&cand.file_rel_path);
        let dest_path =
            target_bot_dir.join(norm_output.replace('/', std::path::MAIN_SEPARATOR_STR));
        let dest_existed_before = dest_path.is_file();
        let effective_format = slot
            .export_format
            .clone()
            .unwrap_or_else(|| target.format.clone());
        let effective_max_dimension = slot.max_dimension.or(target.max_dimension);
        let input_hash = compute_export_input_hash(
            &cand.sha256,
            crop.as_ref(),
            effective_max_dimension,
            &norm_output,
            &effective_format,
        )?;
        let prev_entry = ledger.get(&norm_output);
        let ledger_hit = if !options.force && dest_existed_before {
            prev_entry.filter(|e| e.input_hash == input_hash).cloned()
        } else {
            None
        };

        jobs.push(ExportJobSpec {
            slot: slot.clone(),
            norm_output,
            sel_label,
            cand,
            crop,
            src_path,
            dest_path,
            dest_existed_before,
            input_hash,
            effective_format,
            effective_max_dimension,
            existed_in_ledger: prev_entry.is_some(),
            ledger_hit,
        });
    }

    let dry_run = options.dry_run;
    let now = now_epoch_ms();

    let processed: Vec<Result<ProcessedExportRow>> = jobs
        .into_par_iter()
        .map(|spec| {
            let asset_stem = Path::new(&spec.norm_output)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&spec.slot.id)
                .to_string();

            let (out_w, out_h, out_bytes_len, fmt_label, status, ledger_entry) =
                if let Some(hit) = spec.ledger_hit {
                    (
                        hit.width,
                        hit.height,
                        hit.bytes,
                        hit.format,
                        "unchanged".to_string(),
                        None,
                    )
                } else {
                    let raw_bytes = fs::read(&spec.src_path).map_err(|err| {
                        UibeniError::Export(format!(
                            "failed to read candidate '{}': {err}",
                            spec.src_path.display()
                        ))
                    })?;
                    let (encoded_bytes, out_w, out_h, fmt_label) = process_and_encode_image(
                        &raw_bytes,
                        spec.crop.as_ref(),
                        spec.effective_max_dimension,
                        &spec.norm_output,
                        &spec.effective_format,
                    )?;
                    if !dry_run {
                        write_atomic(&spec.dest_path, &encoded_bytes)?;
                    }
                    let status = if spec.existed_in_ledger || spec.dest_existed_before {
                        "updated"
                    } else {
                        "added"
                    }
                    .to_string();
                    let entry = ExportLedgerEntry {
                        target_bot_dir: target_ledger_key.clone(),
                        output_rel_path: spec.norm_output.clone(),
                        slot_id: spec.slot.id.clone(),
                        candidate_id: spec.cand.id.clone(),
                        input_hash: spec.input_hash,
                        format: fmt_label.clone(),
                        width: out_w,
                        height: out_h,
                        bytes: encoded_bytes.len(),
                        updated_at: now,
                    };
                    (
                        out_w,
                        out_h,
                        encoded_bytes.len(),
                        fmt_label,
                        status,
                        Some(entry),
                    )
                };

            let inline_asset = if spec.slot.role == SlotRole::Inline {
                Some(CatalogInlineAsset {
                    slot_id: spec.slot.id.clone(),
                    asset_stem: asset_stem.clone(),
                    output_rel_path: spec.norm_output.clone(),
                    img_tag: format!("<img src=\"{asset_stem}\">"),
                    when_to_use: spec.slot.when_to_use.clone(),
                    axis_values: spec.slot.axis_values.clone(),
                    vars: spec.slot.vars.clone(),
                })
            } else {
                None
            };
            let icon = if spec.slot.role == SlotRole::Icon {
                Some(spec.norm_output.clone())
            } else {
                None
            };

            let provenance = LockedSlotProvenance {
                selection_state: spec.sel_label.to_string(),
                candidate_id: spec.cand.id.clone(),
                output_rel_path: spec.norm_output.clone(),
                sha256: spec.cand.sha256,
                backend: spec.cand.backend,
                profile_path: spec.cand.profile_path,
                seed: spec.cand.seed,
                width: out_w,
                height: out_h,
                stage: spec.cand.stage,
                generation_hop: spec.cand.generation_hop,
                parent_candidate_id: spec.cand.parent_candidate_id,
                crop: spec.crop,
                recipe: spec.cand.recipe,
            };

            let item = ExportedAssetItem {
                slot_id: spec.slot.id,
                role: spec.slot.role,
                selection_state: spec.sel_label.to_string(),
                candidate_id: spec.cand.id,
                output_rel_path: spec.norm_output,
                asset_stem,
                format: fmt_label,
                width: out_w,
                height: out_h,
                bytes: out_bytes_len,
                status,
            };

            Ok(ProcessedExportRow {
                item,
                inline_asset,
                icon,
                ledger_entry,
                provenance,
            })
        })
        .collect();

    let mut items = Vec::with_capacity(processed.len());
    let mut inline_assets = Vec::new();
    let mut icon_asset = None;
    let mut ledger_updates = Vec::new();
    let mut exported_provenances: BTreeMap<String, LockedSlotProvenance> = BTreeMap::new();
    let mut unchanged_count = 0usize;

    for res in processed {
        let row = res?;
        if row.item.status == "unchanged" {
            unchanged_count += 1;
        }
        if let Some(inline) = row.inline_asset {
            inline_assets.push(inline);
        }
        if let Some(icon) = row.icon {
            icon_asset = Some(icon);
        }
        if let Some(entry) = row.ledger_entry {
            ledger_updates.push(entry);
        }
        exported_provenances.insert(row.item.slot_id.clone(), row.provenance);
        items.push(row.item);
    }

    if !options.dry_run && !ledger_updates.is_empty() {
        if let Some(store) = store_opt.as_mut() {
            store.upsert_export_ledger_entries(&ledger_updates)?;
        }
    }

    let mut orphaned_outputs = Vec::new();
    let mut pruned_orphans = Vec::new();
    if options.slot_ids.is_none() {
        for tracked_path in ledger.keys() {
            if !planned_outputs.contains(tracked_path) {
                orphaned_outputs.push(tracked_path.clone());
            }
        }
        if options.prune_orphans && !options.dry_run && !orphaned_outputs.is_empty() {
            for rel in &orphaned_outputs {
                if validate_export_output_path(rel).is_ok() {
                    let full = target_bot_dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
                    if full.is_file() {
                        let _ = fs::remove_file(&full);
                    }
                    pruned_orphans.push(rel.clone());
                }
            }
            if let Some(store) = store_opt.as_mut() {
                store.delete_export_ledger_paths(&target_ledger_key, &pruned_orphans)?;
            }
        }
    }

    let axes_summary = build_axes_summary(&manifest.axes, &inline_assets);
    let illustration_profiles = compile_uimori_appearance_profiles(&manifest);
    let illustration_profiles_path =
        (!illustration_profiles.is_empty()).then(|| "illustration-profiles.json".to_string());
    if !options.dry_run && !illustration_profiles.is_empty() {
        let mut profiles_json = serde_json::to_string_pretty(&illustration_profiles)?;
        profiles_json.push('\n');
        write_atomic(
            &target_bot_dir.join("illustration-profiles.json"),
            profiles_json.as_bytes(),
        )?;
    }
    let uifumi_lorebook_block = build_uifumi_lorebook_block(&inline_assets, &axes_summary);

    let planned_slot_ids: BTreeSet<&str> = plan.slots.iter().map(|s| s.id.as_str()).collect();
    let pruned_set: BTreeSet<&str> = pruned_orphans.iter().map(String::as_str).collect();
    let lockfile_path = if !options.dry_run && options.write_lockfile {
        write_atelier_lockfile(
            workspace_dir,
            &target_bot_dir,
            &manifest.name,
            &planned_slot_ids,
            &pruned_set,
            exported_provenances,
        )?
    } else {
        None
    };

    Ok(ExportReport {
        dry_run: options.dry_run,
        include_staged: options.include_staged,
        target_bot_dir: path_to_clean_string(&target_bot_dir),
        exported_count: items.len(),
        unchanged_count,
        skipped_empty_count,
        skipped_staged_count,
        illustration_profiles_path,
        lockfile_path,
        orphaned_outputs,
        pruned_orphans,
        items,
        catalog: SlotCatalog {
            workspace_name: manifest.name,
            inline_assets,
            icon_asset,
            missing_slots,
            axes_summary,
            illustration_profiles,
            uifumi_lorebook_block,
        },
    })
}

fn write_atelier_lockfile(
    workspace_dir: &Path,
    target_bot_dir: &Path,
    workspace_name: &str,
    planned_slot_ids: &BTreeSet<&str>,
    pruned_orphans: &BTreeSet<&str>,
    exported_provenances: BTreeMap<String, LockedSlotProvenance>,
) -> Result<Option<String>> {
    let lock_path = workspace_dir.join(LOCKFILE_FILENAME);
    let existing_bytes = fs::read(&lock_path).ok();

    let mut merged_slots: BTreeMap<String, LockedSlotProvenance> = existing_bytes
        .as_deref()
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|raw| from_yaml_str::<AtelierLockfile>(raw).ok())
        .map(|lf| {
            lf.slots
                .into_iter()
                .filter(|(slot_id, prov)| {
                    planned_slot_ids.contains(slot_id.as_str())
                        && !pruned_orphans.contains(prov.output_rel_path.as_str())
                        && target_bot_dir
                            .join(
                                prov.output_rel_path
                                    .replace('/', std::path::MAIN_SEPARATOR_STR),
                            )
                            .is_file()
                })
                .collect()
        })
        .unwrap_or_default();
    for (slot_id, prov) in exported_provenances {
        merged_slots.insert(slot_id, prov);
    }

    if merged_slots.is_empty() && existing_bytes.is_none() {
        return Ok(None);
    }

    let lockfile = AtelierLockfile {
        version: 1,
        workspace_name: workspace_name.to_string(),
        slots: merged_slots,
    };
    let mut rendered = serde_saphyr::to_string(&lockfile).map_err(|err| {
        UibeniError::Export(format!("failed to serialize {LOCKFILE_FILENAME}: {err}"))
    })?;
    if !rendered.ends_with('\n') {
        rendered.push('\n');
    }
    if existing_bytes.as_deref() != Some(rendered.as_bytes()) {
        write_atomic(&lock_path, rendered.as_bytes())?;
    }
    Ok(Some(path_to_clean_string(&lock_path)))
}

fn non_empty_trimmed(val: Option<&str>, max_chars: usize) -> Option<String> {
    let trimmed = val?.trim().trim_matches(',').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.chars().take(max_chars).collect())
    }
}

fn fold_outer_and_top(outer: Option<&str>, top: Option<&str>) -> Option<String> {
    let joined: Vec<&str> = [outer, top]
        .into_iter()
        .flatten()
        .map(|s| s.trim().trim_matches(',').trim())
        .filter(|s| !s.is_empty())
        .collect();
    if joined.is_empty() {
        None
    } else {
        Some(joined.join(", ").chars().take(500).collect())
    }
}

fn build_uimori_parts(
    head: Option<&str>,
    outer: Option<&str>,
    top: Option<&str>,
    bottom: Option<&str>,
    legs: Option<&str>,
    feet: Option<&str>,
) -> (Option<UimoriOutfitParts>, String) {
    let parts = UimoriOutfitParts {
        head: non_empty_trimmed(head, 500),
        top: fold_outer_and_top(outer, top),
        bottom: non_empty_trimmed(bottom, 500),
        legs: non_empty_trimmed(legs, 500),
        feet: non_empty_trimmed(feet, 500),
    };
    let summary: Vec<&str> = [
        parts.head.as_deref(),
        parts.top.as_deref(),
        parts.bottom.as_deref(),
        parts.legs.as_deref(),
        parts.feet.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect();
    if summary.is_empty() {
        (None, String::new())
    } else {
        let joined = summary.join(", ");
        (Some(parts), joined)
    }
}

fn axis_item_to_uimori_outfit(item: &AxisItem) -> UimoriOutfitSlot {
    let f = &item.fields;
    let (parts, summary) = build_uimori_parts(
        f.get("head").map(String::as_str),
        f.get("outer").map(String::as_str),
        f.get("top").map(String::as_str),
        f.get("bottom").map(String::as_str),
        f.get("legs").map(String::as_str),
        f.get("feet").map(String::as_str),
    );
    let label = non_empty_trimmed(f.get("label").map(String::as_str), 100)
        .unwrap_or_else(|| item.id.chars().take(100).collect());
    let prompt = non_empty_trimmed(f.get("prompt").map(String::as_str), 1000)
        .or_else(|| (!summary.is_empty()).then(|| summary.chars().take(1000).collect()))
        .or_else(|| non_empty_trimmed(f.get("full").map(String::as_str), 1000))
        .or_else(|| non_empty_trimmed(f.get("tags").map(String::as_str), 1000))
        .or_else(|| non_empty_trimmed(f.get("char").map(String::as_str), 1000))
        .unwrap_or_else(|| item.id.clone());
    UimoriOutfitSlot {
        id: item.id.chars().take(100).collect(),
        label,
        prompt,
        parts,
    }
}

fn manifest_spec_to_uimori_outfit(spec: &OutfitManifestSpec) -> UimoriOutfitSlot {
    let (parts, summary) = build_uimori_parts(
        spec.head.as_deref(),
        spec.outer.as_deref(),
        spec.top.as_deref(),
        spec.bottom.as_deref(),
        spec.legs.as_deref(),
        spec.feet.as_deref(),
    );
    let label = non_empty_trimmed(spec.label.as_deref(), 100)
        .unwrap_or_else(|| spec.id.chars().take(100).collect());
    let prompt = non_empty_trimmed(spec.prompt.as_deref(), 1000)
        .or_else(|| (!summary.is_empty()).then(|| summary.chars().take(1000).collect()))
        .unwrap_or_else(|| spec.id.clone());
    UimoriOutfitSlot {
        id: spec.id.chars().take(100).collect(),
        label,
        prompt,
        parts,
    }
}

pub fn compile_uimori_appearance_profiles(
    manifest: &StudioManifest,
) -> Vec<UimoriAppearanceProfile> {
    let mut profiles = Vec::new();
    if !manifest.characters.is_empty() {
        for ch in &manifest.characters {
            let mut outfits: Vec<UimoriOutfitSlot> = Vec::new();
            if let Some(ref axis_name) = ch.outfits_axis {
                if let Some(items) = manifest.axes.get(axis_name) {
                    for item in items {
                        if outfits.len() >= 16 {
                            break;
                        }
                        outfits.push(axis_item_to_uimori_outfit(item));
                    }
                }
            }
            for spec in &ch.outfits {
                let slot = manifest_spec_to_uimori_outfit(spec);
                if let Some(existing) = outfits.iter_mut().find(|o| o.id == slot.id) {
                    *existing = slot;
                } else if outfits.len() < 16 {
                    outfits.push(slot);
                }
            }
            let active_outfit_id = non_empty_trimmed(ch.active_outfit.as_deref(), 100)
                .or_else(|| outfits.first().map(|o| o.id.clone()));
            profiles.push(UimoriAppearanceProfile {
                id: ch.id.chars().take(100).collect(),
                name: ch.name.trim().chars().take(200).collect(),
                gender: non_empty_trimmed(ch.gender.as_deref(), 16),
                appearance: ch.appearance.trim().chars().take(2000).collect(),
                reference_image_id: non_empty_trimmed(ch.reference_image_id.as_deref(), 64),
                outfits,
                active_outfit_id,
            });
        }
        return profiles;
    }

    if let Some(char_axis) = manifest.axes.get("character") {
        let shared_outfits: Vec<UimoriOutfitSlot> = manifest
            .axes
            .get("outfit")
            .map(|items| {
                items
                    .iter()
                    .take(16)
                    .map(axis_item_to_uimori_outfit)
                    .collect()
            })
            .unwrap_or_default();
        for item in char_axis.iter().take(32) {
            let Some(appearance) =
                non_empty_trimmed(item.fields.get("appearance").map(String::as_str), 2000)
            else {
                continue;
            };
            let name = non_empty_trimmed(item.fields.get("name").map(String::as_str), 200)
                .unwrap_or_else(|| item.id.clone());
            let gender = non_empty_trimmed(item.fields.get("gender").map(String::as_str), 16)
                .filter(|g| matches!(g.as_str(), "girl" | "boy" | "other"));
            let reference_image_id = non_empty_trimmed(
                item.fields.get("reference_image_id").map(String::as_str),
                64,
            );
            let active_outfit_id = shared_outfits.first().map(|o| o.id.clone());
            profiles.push(UimoriAppearanceProfile {
                id: item.id.chars().take(100).collect(),
                name,
                gender,
                appearance,
                reference_image_id,
                outfits: shared_outfits.clone(),
                active_outfit_id,
            });
        }
    }

    profiles
}

fn build_axes_summary(
    axes: &BTreeMap<String, Vec<crate::manifest::AxisItem>>,
    inline_assets: &[CatalogInlineAsset],
) -> BTreeMap<String, Vec<String>> {
    let mut summary = BTreeMap::new();
    for (axis_name, items) in axes {
        let mut values: Vec<String> = Vec::new();
        for item in items {
            let present = inline_assets.is_empty()
                || inline_assets.iter().any(|asset| {
                    asset
                        .axis_values
                        .get(axis_name)
                        .map(|v| v == &item.id)
                        .unwrap_or(false)
                        || asset
                            .vars
                            .get(axis_name)
                            .map(|v| v == &item.id)
                            .unwrap_or(false)
                        || asset.asset_stem.split('_').any(|seg| seg == item.id)
                });
            if present && !values.contains(&item.id) {
                values.push(item.id.clone());
            }
        }
        if !values.is_empty() {
            summary.insert(axis_name.clone(), values);
        }
    }
    summary
}

fn build_uifumi_lorebook_block(
    inline_assets: &[CatalogInlineAsset],
    axes_summary: &BTreeMap<String, Vec<String>>,
) -> String {
    if inline_assets.is_empty() {
        return String::new();
    }
    let stems: Vec<&str> = inline_assets
        .iter()
        .map(|a| a.asset_stem.as_str())
        .collect();
    let mut lines = vec![
        "<!-- uifumi:asset-output:start -->".to_string(),
        "[Image Output Rules]".to_string(),
        "- Use `<img src=\"{asset_stem}\">` using only valid filenames below.".to_string(),
    ];
    for (axis, vals) in axes_summary {
        lines.push(format!("- {axis}: {}", vals.join(", ")));
    }
    lines.push(format!(
        "- Available ({}): {}",
        stems.len(),
        stems.join(", ")
    ));
    let guided: Vec<(&str, &str)> = inline_assets
        .iter()
        .filter_map(|a| a.when_to_use.as_deref().map(|w| (a.asset_stem.as_str(), w)))
        .collect();
    if !guided.is_empty() {
        lines.push("- Slot cues:".to_string());
        for (stem, cue) in guided {
            lines.push(format!("  - `{stem}`: {cue}"));
        }
    }
    lines.push("<!-- uifumi:asset-output:end -->".to_string());
    lines.join("\n")
}

fn resolve_target_dir(workspace_dir: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw.trim());
    if p.is_absolute() {
        p
    } else {
        workspace_dir.join(p)
    }
}

fn validate_export_output_path(output_rel_path: &str) -> Result<String> {
    let norm = sanitize_workspace_rel_path(output_rel_path)?;
    if !norm.starts_with("assets/") && !norm.starts_with("refs/") {
        return Err(UibeniError::Export(format!(
            "refusing to write outside assets/ or refs/: '{norm}'"
        )));
    }
    let lower = norm.to_ascii_lowercase();
    if !(lower.ends_with(".webp") || lower.ends_with(".png")) {
        return Err(UibeniError::Export(format!(
            "unsupported export output extension for '{norm}' (expected .webp or .png)"
        )));
    }
    Ok(norm)
}

pub fn process_and_encode_image(
    raw_bytes: &[u8],
    crop: Option<&CropRect>,
    max_dimension: Option<u32>,
    output_rel_path: &str,
    default_format: &ExportFormat,
) -> Result<(Vec<u8>, u32, u32, String)> {
    let mut img = image::load_from_memory(raw_bytes)
        .map_err(|err| UibeniError::Codec(format!("failed to decode image for export: {err}")))?;

    if let Some(rect) = crop {
        rect.validate()?;
        let (w, h) = img.dimensions();
        let x = ((rect.x * f64::from(w)).floor() as u32).min(w.saturating_sub(1));
        let y = ((rect.y * f64::from(h)).floor() as u32).min(h.saturating_sub(1));
        let cw = ((rect.w * f64::from(w)).round() as u32).clamp(1, w.saturating_sub(x));
        let ch = ((rect.h * f64::from(h)).round() as u32).clamp(1, h.saturating_sub(y));
        img = img.crop_imm(x, y, cw, ch);
    }

    let lower = output_rel_path.to_ascii_lowercase();
    let is_png_out = lower.ends_with(".png");

    // Fast path for opaque RGB8 sources: skip RGBA8 round-trip completely.
    if let DynamicImage::ImageRgb8(mut rgb) = img {
        if let Some(max_dim) = max_dimension {
            let (w, h) = rgb.dimensions();
            if max_dim > 0 && (w > max_dim || h > max_dim) {
                let (dw, dh) = fit_dimensions(w, h, max_dim);
                rgb = resize_rgb_fast(&rgb, dw, dh, ResizeQuality::High)?;
            }
        }
        let (out_w, out_h) = rgb.dimensions();
        if is_png_out {
            let mut buf = Cursor::new(Vec::new());
            DynamicImage::ImageRgb8(rgb)
                .write_to(&mut buf, ImageFormat::Png)
                .map_err(|err| UibeniError::Codec(format!("PNG encode failed: {err}")))?;
            return Ok((buf.into_inner(), out_w, out_h, "png".to_string()));
        }
        let (lossless, quality, label) = webp_encode_params(default_format);
        let encoder = webp::Encoder::from_rgb(rgb.as_raw(), out_w, out_h);
        let encoded = encoder
            .encode_simple(lossless, quality)
            .map_err(|err| UibeniError::Codec(format!("WebP encode failed: {err:?}")))?;
        return Ok((encoded.to_vec(), out_w, out_h, label));
    }

    let mut rgba = img.to_rgba8();
    if let Some(max_dim) = max_dimension {
        let (w, h) = rgba.dimensions();
        if max_dim > 0 && (w > max_dim || h > max_dim) {
            let (dw, dh) = fit_dimensions(w, h, max_dim);
            rgba = resize_rgba_fast(&rgba, dw, dh, ResizeQuality::High)?;
        }
    }

    let (out_w, out_h) = rgba.dimensions();
    let has_alpha = rgba
        .as_raw()
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px[3] < 255);

    if is_png_out {
        let clean_img = if has_alpha {
            DynamicImage::ImageRgba8(rgba)
        } else {
            DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(rgba).to_rgb8())
        };
        let mut buf = Cursor::new(Vec::new());
        clean_img
            .write_to(&mut buf, ImageFormat::Png)
            .map_err(|err| UibeniError::Codec(format!("PNG encode failed: {err}")))?;
        return Ok((buf.into_inner(), out_w, out_h, "png".to_string()));
    }

    let (lossless, quality, label) = webp_encode_params(default_format);
    let encoded = if has_alpha || lossless {
        let encoder = webp::Encoder::from_rgba(rgba.as_raw(), out_w, out_h);
        encoder
            .encode_simple(lossless, quality)
            .map_err(|err| UibeniError::Codec(format!("WebP encode failed: {err:?}")))?
    } else {
        let rgb = DynamicImage::ImageRgba8(rgba).to_rgb8();
        let encoder = webp::Encoder::from_rgb(rgb.as_raw(), out_w, out_h);
        encoder
            .encode_simple(false, quality)
            .map_err(|err| UibeniError::Codec(format!("WebP encode failed: {err:?}")))?
    };

    Ok((encoded.to_vec(), out_w, out_h, label))
}

fn webp_encode_params(default_format: &ExportFormat) -> (bool, f32, String) {
    match default_format {
        ExportFormat::WebpLossless => (true, 75.0f32, "webp_lossless".to_string()),
        ExportFormat::WebpLossy { quality } => (
            false,
            f32::from(*quality),
            format!("webp_lossy(q={quality})"),
        ),
        ExportFormat::Png => (false, 88.0f32, "webp_lossy(q=88)".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        comfyui::sha256_hex,
        store::{now_epoch_ms, CandidateRecord},
    };
    use image::Rgba;
    use serde_json::json;
    use tempfile::tempdir;

    fn png_with_secret_text_chunk(w: u32, h: u32, alpha: u8, secret: &str) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| {
            let a = if x < w / 2 && y < h / 2 { alpha } else { 255 };
            Rgba([40, 120, 200, a])
        });
        let mut base = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut base, ImageFormat::Png)
            .unwrap();
        let mut png = base.into_inner();

        let iend_pos = png.len() - 12;
        let payload = format!("Comment\0{secret}").into_bytes();
        let mut chunk = Vec::new();
        chunk.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        chunk.extend_from_slice(b"tEXt");
        chunk.extend_from_slice(&payload);
        let crc = crc32_ieee(&chunk[4..]);
        chunk.extend_from_slice(&crc.to_be_bytes());

        let mut out = Vec::with_capacity(png.len() + chunk.len());
        out.extend_from_slice(&png[..iend_pos]);
        out.extend_from_slice(&chunk);
        out.extend_from_slice(&png[iend_pos..]);
        png = out;
        png
    }

    fn crc32_ieee(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                if (crc & 1) != 0 {
                    crc = (crc >> 1) ^ 0xEDB8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }

    fn make_cand(
        id: &str,
        slot_id: &str,
        rel: &str,
        raw_png: &[u8],
        w: u32,
        h: u32,
    ) -> CandidateRecord {
        CandidateRecord {
            id: id.into(),
            slot_id: slot_id.into(),
            job_id: None,
            backend: "novelai".into(),
            profile_path: "profiles/nai.yaml".into(),
            file_rel_path: rel.into(),
            sha256: sha256_hex(raw_png),
            width: w,
            height: h,
            seed: 1,
            rejected: false,
            meta: json!({}),
            created_at: now_epoch_ms(),
            dhash: None,
            sharpness: None,
            stage: "final".into(),
            parent_candidate_id: None,
            generation_hop: 0,
            recipe: None,
        }
    }

    #[test]
    fn export_crops_resizes_strips_metadata_preserves_alpha_and_reports_added() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("atelier");
        let bot = dir.path().join("bot");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&bot).unwrap();

        let manifest_yaml = format!(
            r#"
version: 1
name: codec-test
target:
  uifumi_bot_dir: "{}"
  assets_subdir: assets/other/image
  icon_path: assets/icon/image/main.png
  format:
    kind: webp_lossy
    quality: 85
  max_dimension: 64
rules:
  - id_template: "Hero_smile"
    role: inline
    vars:
      emotion: "smile"
  - id_template: "Hero_icon"
    role: icon
"#,
            bot.to_string_lossy().replace('\\', "/")
        );
        fs::write(ws.join("uibeni.yaml"), manifest_yaml).unwrap();

        let mut store = AtelierStore::open(&ws).unwrap();
        let secret = "SECRET_PROMPT_METADATA_DO_NOT_LEAK_991";
        let raw_png = png_with_secret_text_chunk(200, 100, 64, secret);
        assert!(raw_png
            .windows(secret.len())
            .any(|w| w == secret.as_bytes()));

        let inline_rel = "candidates/Hero_smile/cand_1.png";
        let icon_rel = "candidates/Hero_icon/cand_2.png";
        write_atomic(&store.runtime_dir().join(inline_rel), &raw_png).unwrap();
        write_atomic(&store.runtime_dir().join(icon_rel), &raw_png).unwrap();

        store
            .insert_candidate_standalone(&make_cand(
                "cand_1",
                "Hero_smile",
                inline_rel,
                &raw_png,
                200,
                100,
            ))
            .unwrap();
        store
            .insert_candidate_standalone(&make_cand(
                "cand_2",
                "Hero_icon",
                icon_rel,
                &raw_png,
                200,
                100,
            ))
            .unwrap();

        store.lock_pick("Hero_smile", "cand_1").unwrap();
        store
            .set_slot_crop(
                "Hero_smile",
                Some(CropRect {
                    x: 0.0,
                    y: 0.0,
                    w: 0.5,
                    h: 1.0,
                }),
                false,
            )
            .unwrap();
        store.stage_pick("Hero_icon", "cand_2").unwrap();

        let locked_only = export_workspace(&ws, &ExportOptions::default()).unwrap();
        assert_eq!(locked_only.exported_count, 1);
        assert_eq!(locked_only.skipped_staged_count, 1);
        assert_eq!(locked_only.items[0].status, "added");

        let all_report = export_workspace(
            &ws,
            &ExportOptions {
                include_staged: true,
                dry_run: false,
                slot_ids: None,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(all_report.exported_count, 2);
        assert_eq!(all_report.unchanged_count, 1);
        let icon_item = all_report
            .items
            .iter()
            .find(|i| i.slot_id == "Hero_icon")
            .unwrap();
        assert_eq!(icon_item.status, "added");

        let repeat_report = export_workspace(
            &ws,
            &ExportOptions {
                include_staged: true,
                dry_run: false,
                slot_ids: None,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(repeat_report.exported_count, 2);
        assert_eq!(repeat_report.unchanged_count, 2);
        assert!(repeat_report.items.iter().all(|i| i.status == "unchanged"));
        assert_eq!(all_report.catalog.inline_assets.len(), 1);
        assert_eq!(
            all_report.catalog.inline_assets[0].img_tag,
            "<img src=\"Hero_smile\">"
        );
        assert_eq!(
            all_report.catalog.icon_asset.as_deref(),
            Some("assets/icon/image/main.png")
        );
        assert!(all_report
            .catalog
            .uifumi_lorebook_block
            .contains("<!-- uifumi:asset-output:start -->"));
        assert!(all_report
            .catalog
            .uifumi_lorebook_block
            .contains("Available (1): Hero_smile"));

        let webp_bytes = fs::read(bot.join("assets/other/image/Hero_smile.webp")).unwrap();
        assert_eq!(&webp_bytes[0..4], b"RIFF");
        assert_eq!(&webp_bytes[8..12], b"WEBP");
        assert!(!webp_bytes
            .windows(secret.len())
            .any(|w| w == secret.as_bytes()));
        let decoded_webp = image::load_from_memory(&webp_bytes).unwrap().to_rgba8();
        assert_eq!(decoded_webp.dimensions(), (64, 64));
        assert!(decoded_webp.get_pixel(2, 2).0[3] < 200);

        let png_bytes = fs::read(bot.join("assets/icon/image/main.png")).unwrap();
        assert_eq!(&png_bytes[0..8], b"\x89PNG\r\n\x1a\n");
        assert!(!png_bytes
            .windows(secret.len())
            .any(|w| w == secret.as_bytes()));

        let (lossless_bytes, lw, lh, _) = process_and_encode_image(
            &raw_png,
            None,
            Some(64),
            "assets/other/image/Hero_smile.webp",
            &ExportFormat::WebpLossless,
        )
        .unwrap();
        assert_eq!((lw, lh), (64, 32));
        assert!(!lossless_bytes
            .windows(secret.len())
            .any(|w| w == secret.as_bytes()));
        let decoded_ll = image::load_from_memory(&lossless_bytes).unwrap().to_rgba8();
        assert_eq!(decoded_ll.get_pixel(2, 2).0[3], 64);
    }

    #[test]
    fn axes_summary_preserves_axis_items_containing_underscores() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("atelier");
        let bot = dir.path().join("bot");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&bot).unwrap();

        let manifest_yaml = format!(
            r#"
version: 1
name: underscore-axis
target:
  uifumi_bot_dir: "{}"
axes:
  outfit:
    - id: school_uniform
      fields: {{ tags: "uniform" }}
  emotion:
    - id: very_happy
      fields: {{ tags: "smile" }}
rules:
  - id_template: "Char_{{{{outfit.id}}}}_{{{{emotion.id}}}}"
    role: inline
    matrix:
      outfit: all
      emotion: all
"#,
            bot.to_string_lossy().replace('\\', "/")
        );
        fs::write(ws.join("uibeni.yaml"), manifest_yaml).unwrap();

        let mut store = AtelierStore::open(&ws).unwrap();
        let raw_png = png_with_secret_text_chunk(32, 32, 255, "none");
        let rel = "candidates/Char_school_uniform_very_happy/cand_u1.png";
        write_atomic(&store.runtime_dir().join(rel), &raw_png).unwrap();
        store
            .insert_candidate_standalone(&make_cand(
                "cand_u1",
                "Char_school_uniform_very_happy",
                rel,
                &raw_png,
                32,
                32,
            ))
            .unwrap();
        store
            .lock_pick("Char_school_uniform_very_happy", "cand_u1")
            .unwrap();

        let report = export_workspace(&ws, &ExportOptions::default()).unwrap();
        assert_eq!(
            report.catalog.axes_summary.get("outfit"),
            Some(&vec!["school_uniform".to_string()])
        );
        assert_eq!(
            report.catalog.axes_summary.get("emotion"),
            Some(&vec!["very_happy".to_string()])
        );

        let updated_manifest = format!(
            r#"
version: 1
name: underscore-axis
target:
  uifumi_bot_dir: "{}"
rules: []
"#,
            bot.to_string_lossy().replace('\\', "/")
        );
        fs::write(ws.join("uibeni.yaml"), updated_manifest).unwrap();

        let orphan_dry = export_workspace(
            &ws,
            &ExportOptions {
                dry_run: true,
                prune_orphans: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            orphan_dry.orphaned_outputs,
            vec!["assets/other/image/Char_school_uniform_very_happy.webp".to_string()]
        );
        assert!(orphan_dry.pruned_orphans.is_empty());
        assert!(bot
            .join("assets/other/image/Char_school_uniform_very_happy.webp")
            .is_file());

        let orphan_pruned = export_workspace(
            &ws,
            &ExportOptions {
                prune_orphans: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(orphan_pruned.pruned_orphans.len(), 1);
        assert!(!bot
            .join("assets/other/image/Char_school_uniform_very_happy.webp")
            .is_file());

        let gc_res = crate::service::gc_workspace(&ws, false).unwrap();
        assert_eq!(gc_res.removed_rejected_files, 0);
    }

    #[test]
    fn export_catalog_emits_when_to_use_cues_for_preset_and_freeform_slots() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("atelier");
        let bot = dir.path().join("bot");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&bot).unwrap();

        let manifest_yaml = format!(
            r#"
version: 1
name: cue-catalog
target:
  uifumi_bot_dir: "{}"
axes:
  emotion:
    presets: [spicy]
rules:
  - id_template: "Heroine_{{{{emotion.id}}}}"
    role: inline
    matrix:
      emotion: [AllureTease]
slots:
  - id: Special_Duo_Banquet
    role: inline
    when_to_use: "연회장 발코니에서 단둘이 마주 서는 특별 이벤트"
"#,
            bot.to_string_lossy().replace('\\', "/")
        );
        fs::write(ws.join("uibeni.yaml"), manifest_yaml).unwrap();

        let mut store = AtelierStore::open(&ws).unwrap();
        let raw_png = png_with_secret_text_chunk(32, 32, 200, "none");
        for (cid, sid) in [("c1", "Heroine_AllureTease"), ("c2", "Special_Duo_Banquet")] {
            let rel = format!("candidates/{sid}/{cid}.png");
            write_atomic(&store.runtime_dir().join(&rel), &raw_png).unwrap();
            store
                .insert_candidate_standalone(&make_cand(cid, sid, &rel, &raw_png, 32, 32))
                .unwrap();
            store.lock_pick(sid, cid).unwrap();
        }

        let report = export_workspace(&ws, &ExportOptions::default()).unwrap();
        assert_eq!(report.exported_count, 2);
        assert!(report
            .catalog
            .uifumi_lorebook_block
            .contains("- Slot cues:"));
        assert!(report
            .catalog
            .uifumi_lorebook_block
            .contains("`Heroine_AllureTease`: 은근한 유혹"));
        assert!(report
            .catalog
            .uifumi_lorebook_block
            .contains("`Special_Duo_Banquet`: 연회장 발코니"));
    }

    #[test]
    fn export_writes_uimori_compatible_illustration_profiles_json_and_folds_outer_into_top() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("atelier");
        let bot = dir.path().join("bot");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&bot).unwrap();

        let manifest_yaml = format!(
            r#"
version: 1
name: uimori-bridge
target:
  uifumi_bot_dir: "{}"
characters:
  - id: temaia
    name: "테마이아"
    gender: girl
    appearance: "platinum-blonde wavy hair, glowing amber-gold almond eyes"
    reference_image_id: Temaia_Default
    outfits_axis: outfit
    active_outfit: SaintessGown
    outfits:
      - id: SleepVeil
        label: "침실 베일"
        top: "sheer ivory negligee"
        legs: "bare legs"
axes:
  outfit:
    - id: SaintessGown
      fields:
        label: "성검 현현 예복"
        head: "translucent lace veil"
        outer: "pale gold filigree shawl"
        top: "draped ivory halter gown"
        bottom: "slit long skirt"
        legs: "bare legs"
        feet: "gold sandals"
rules:
  - id_template: "Temaia_Default"
    role: inline
    matrix:
      outfit: [SaintessGown]
    vars:
      char_tags: "{{{{char.temaia.appearance}}}}, @visible_outfit(outfit, upper body)"
slots:
  - id: Temaia_Special
    role: inline
    vars:
      char_tags: "{{{{char.temaia.appearance}}}}"
"#,
            bot.to_string_lossy().replace('\\', "/")
        );
        fs::write(ws.join("uibeni.yaml"), manifest_yaml).unwrap();

        let manifest = load_manifest(&ws).unwrap();
        let plan = resolve_slot_plan(&manifest).unwrap();
        let special = plan
            .slots
            .iter()
            .find(|s| s.id == "Temaia_Special")
            .unwrap();
        assert_eq!(
            special.vars.get("char_tags").map(String::as_str),
            Some("platinum-blonde wavy hair, glowing amber-gold almond eyes")
        );

        let report = export_workspace(&ws, &ExportOptions::default()).unwrap();
        assert_eq!(
            report.illustration_profiles_path.as_deref(),
            Some("illustration-profiles.json")
        );
        assert_eq!(report.catalog.illustration_profiles.len(), 1);
        let prof = &report.catalog.illustration_profiles[0];
        assert_eq!(prof.id, "temaia");
        assert_eq!(prof.name, "테마이아");
        assert_eq!(prof.gender.as_deref(), Some("girl"));
        assert_eq!(prof.reference_image_id.as_deref(), Some("Temaia_Default"));
        assert_eq!(prof.active_outfit_id.as_deref(), Some("SaintessGown"));
        assert_eq!(prof.outfits.len(), 2);
        let gown_parts = prof.outfits[0].parts.as_ref().unwrap();
        assert_eq!(
            gown_parts.top.as_deref(),
            Some("pale gold filigree shawl, draped ivory halter gown")
        );

        let written_raw = fs::read_to_string(bot.join("illustration-profiles.json")).unwrap();
        let written_json: serde_json::Value = serde_json::from_str(&written_raw).unwrap();
        assert_eq!(written_json[0]["activeOutfitId"], "SaintessGown");
        assert_eq!(written_json[0]["referenceImageId"], "Temaia_Default");
        assert!(written_json[0]["outfits"][0]["parts"]
            .get("outer")
            .is_none());
    }

    #[test]
    fn export_writes_deterministic_lockfile_merges_partial_and_skips_dry_run() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("atelier");
        let bot = dir.path().join("bot");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&bot).unwrap();

        let manifest_yaml = format!(
            r#"
version: 1
name: lockfile-test
target:
  uifumi_bot_dir: "{}"
axes:
  emotion:
    - id: Default
      fields: {{ tags: "neutral" }}
    - id: Smile
      fields: {{ tags: "smile" }}
rules:
  - id_template: "Hero_{{{{emotion.id}}}}"
    role: inline
    matrix:
      emotion: all
"#,
            bot.to_string_lossy().replace('\\', "/")
        );
        fs::write(ws.join("uibeni.yaml"), manifest_yaml).unwrap();

        let mut store = AtelierStore::open(&ws).unwrap();
        let raw_png = png_with_secret_text_chunk(32, 32, 255, "none");
        for (cid, sid, seed) in [("c1", "Hero_Default", 101u64), ("c2", "Hero_Smile", 202u64)] {
            let rel = format!("candidates/{sid}/{cid}.png");
            write_atomic(&store.runtime_dir().join(&rel), &raw_png).unwrap();
            let mut rec = make_cand(cid, sid, &rel, &raw_png, 32, 32);
            rec.seed = seed;
            rec.recipe = Some(serde_json::json!({ "model": "nai-diffusion-5-full", "seed": seed }));
            store.insert_candidate_standalone(&rec).unwrap();
            store.lock_pick(sid, cid).unwrap();
        }
        store
            .set_slot_crop(
                "Hero_Default",
                Some(CropRect {
                    x: 0.0,
                    y: 0.0,
                    w: 0.8,
                    h: 0.8,
                }),
                false,
            )
            .unwrap();

        let lock_path = ws.join(LOCKFILE_FILENAME);

        let dry = export_workspace(
            &ws,
            &ExportOptions {
                dry_run: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(dry.lockfile_path.is_none());
        assert!(!lock_path.exists());

        let disabled = export_workspace(
            &ws,
            &ExportOptions {
                write_lockfile: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(disabled.lockfile_path.is_none());
        assert!(!lock_path.exists());

        let first = export_workspace(&ws, &ExportOptions::default()).unwrap();
        assert!(first.lockfile_path.is_some());
        assert!(lock_path.is_file());
        let first_yaml = fs::read_to_string(&lock_path).unwrap();
        let parsed: AtelierLockfile = from_yaml_str(&first_yaml).unwrap();
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.workspace_name, "lockfile-test");
        assert_eq!(parsed.slots.len(), 2);
        assert_eq!(parsed.slots["Hero_Default"].seed, 101);
        assert!(parsed.slots["Hero_Default"].crop.is_some());
        assert_eq!(parsed.slots["Hero_Smile"].seed, 202);

        let repeat = export_workspace(&ws, &ExportOptions::default()).unwrap();
        assert!(repeat.lockfile_path.is_some());
        let repeat_yaml = fs::read_to_string(&lock_path).unwrap();
        assert_eq!(first_yaml, repeat_yaml);

        let partial = export_workspace(
            &ws,
            &ExportOptions {
                slot_ids: Some(vec!["Hero_Smile".into()]),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(partial.lockfile_path.is_some());
        let after_partial: AtelierLockfile =
            from_yaml_str(&fs::read_to_string(&lock_path).unwrap()).unwrap();
        assert_eq!(after_partial.slots.len(), 2);
        assert!(after_partial.slots.contains_key("Hero_Default"));
        assert!(after_partial.slots.contains_key("Hero_Smile"));

        store.unlock_slot("Hero_Smile").unwrap();
        let after_unlock_export = export_workspace(&ws, &ExportOptions::default()).unwrap();
        assert_eq!(after_unlock_export.skipped_staged_count, 1);
        let after_unlock_lock: AtelierLockfile =
            from_yaml_str(&fs::read_to_string(&lock_path).unwrap()).unwrap();
        assert_eq!(after_unlock_lock.slots.len(), 2);
        assert_eq!(after_unlock_lock.slots["Hero_Smile"].seed, 202);

        let reduced_manifest = format!(
            r#"
version: 1
name: lockfile-test
target:
  uifumi_bot_dir: "{}"
axes:
  emotion:
    - id: Default
      fields: {{ tags: "neutral" }}
rules:
  - id_template: "Hero_{{{{emotion.id}}}}"
    role: inline
    matrix:
      emotion: all
"#,
            bot.to_string_lossy().replace('\\', "/")
        );
        fs::write(ws.join("uibeni.yaml"), reduced_manifest).unwrap();
        export_workspace(
            &ws,
            &ExportOptions {
                prune_orphans: true,
                ..Default::default()
            },
        )
        .unwrap();
        let after_remove_lock: AtelierLockfile =
            from_yaml_str(&fs::read_to_string(&lock_path).unwrap()).unwrap();
        assert_eq!(after_remove_lock.slots.len(), 1);
        assert!(after_remove_lock.slots.contains_key("Hero_Default"));
        assert!(!after_remove_lock.slots.contains_key("Hero_Smile"));
    }

    #[test]
    fn export_ledger_is_scoped_per_target_bot_dir() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("atelier");
        let bot_a = dir.path().join("bot_a");
        let bot_b = dir.path().join("bot_b");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&bot_a).unwrap();
        fs::create_dir_all(&bot_b).unwrap();

        let write_manifest = |target_dir: &Path, include_b: bool| {
            let slot_b_block = if include_b {
                "  - id: Slot_B\n    role: inline\n"
            } else {
                ""
            };
            let yaml = format!(
                "version: 1\nname: scoped-ledger\ntarget:\n  uifumi_bot_dir: \"{}\"\n  format:\n    kind: webp_lossy\n    quality: 88\nslots:\n  - id: Slot_A\n    role: inline\n{slot_b_block}",
                target_dir.to_string_lossy().replace('\\', "/")
            );
            fs::write(ws.join("uibeni.yaml"), yaml).unwrap();
        };

        write_manifest(&bot_a, true);

        let mut store = AtelierStore::open(&ws).unwrap();
        let png_a = png_with_secret_text_chunk(64, 64, 255, "a");
        let png_b = png_with_secret_text_chunk(64, 64, 255, "b");
        write_atomic(
            &store.runtime_dir().join("candidates/Slot_A/cand_a.png"),
            &png_a,
        )
        .unwrap();
        write_atomic(
            &store.runtime_dir().join("candidates/Slot_B/cand_b.png"),
            &png_b,
        )
        .unwrap();
        store
            .insert_candidate_standalone(&make_cand(
                "cand_a",
                "Slot_A",
                "candidates/Slot_A/cand_a.png",
                &png_a,
                64,
                64,
            ))
            .unwrap();
        store
            .insert_candidate_standalone(&make_cand(
                "cand_b",
                "Slot_B",
                "candidates/Slot_B/cand_b.png",
                &png_b,
                64,
                64,
            ))
            .unwrap();
        store.lock_pick("Slot_A", "cand_a").unwrap();
        store.lock_pick("Slot_B", "cand_b").unwrap();
        drop(store);

        let rep_a = export_workspace(&ws, &ExportOptions::default()).unwrap();
        assert_eq!(rep_a.exported_count, 2);
        assert!(bot_a.join("assets/other/image/Slot_A.webp").is_file());
        assert!(bot_a.join("assets/other/image/Slot_B.webp").is_file());

        // Switch target to bot_b (with Slot_B removed from manifest) and place pre-existing files in bot_b.
        write_manifest(&bot_b, false);
        let bot_b_a = bot_b.join("assets/other/image/Slot_A.webp");
        let bot_b_unrelated = bot_b.join("assets/other/image/Slot_B.webp");
        fs::create_dir_all(bot_b_a.parent().unwrap()).unwrap();
        fs::write(&bot_b_a, b"stale-file-in-bot-b").unwrap();
        fs::write(&bot_b_unrelated, b"keep-me-in-bot-b").unwrap();

        let rep_b = export_workspace(
            &ws,
            &ExportOptions {
                prune_orphans: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(rep_b.exported_count, 1);
        assert_eq!(
            rep_b.unchanged_count, 0,
            "bot_a ledger must not skip writing into bot_b"
        );
        assert_eq!(rep_b.items[0].status, "updated");
        assert_ne!(fs::read(&bot_b_a).unwrap(), b"stale-file-in-bot-b");
        assert!(
            rep_b.pruned_orphans.is_empty(),
            "bot_a orphan ledger must not prune files in bot_b"
        );
        assert!(bot_b_unrelated.is_file());

        // Switch back to bot_a (still without Slot_B): bot_a's own Slot_B.webp IS pruned.
        write_manifest(&bot_a, false);
        let rep_a_prune = export_workspace(
            &ws,
            &ExportOptions {
                prune_orphans: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            rep_a_prune.pruned_orphans,
            vec!["assets/other/image/Slot_B.webp".to_string()]
        );
        assert!(!bot_a.join("assets/other/image/Slot_B.webp").exists());
        assert!(bot_b_unrelated.is_file());
    }
}
