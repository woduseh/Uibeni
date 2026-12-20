use crate::{
    comfyui::sha256_hex,
    error::{Result, UibeniError},
    from_yaml_str,
    imgops::{fit_dimensions, resize_rgb_fast, resize_rgba_fast, ResizeQuality},
    manifest::{
        is_windows_reserved_device_name, load_manifest, sanitize_workspace_rel_path, ExportFormat,
        ExportTarget, SlotRole, StudioManifest,
    },
    paths::path_to_clean_string,
    planner::{resolve_slot_plan, ResolvedSlot},
    store::{runtime_dir, AtelierStore, CropRect, ExportLedgerEntry},
    write_atomic,
};
use image::{
    codecs::jpeg::JpegEncoder, DynamicImage, GenericImageView, ImageFormat, Rgb, RgbImage,
    RgbaImage,
};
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
    pub target_dir: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub include_staged: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub slot_ids: Option<Vec<String>>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub overwrite_external: bool,
    #[serde(default)]
    pub prune_orphans: bool,
    #[serde(default = "default_true")]
    pub write_lockfile: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            target_dir: None,
            target: None,
            include_staged: false,
            dry_run: false,
            slot_ids: None,
            force: false,
            overwrite_external: false,
            prune_orphans: false,
            write_lockfile: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockedSlotProvenance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub selection_state: String,
    pub candidate_id: String,
    pub output_rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abs_path: Option<String>,
    pub asset_stem: String,
    pub format: String,
    #[serde(default)]
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    #[serde(default)]
    pub has_alpha: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_to_use: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub axis_values: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct ExportReport {
    pub dry_run: bool,
    pub include_staged: bool,
    pub target_bot_dir: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub targets: BTreeMap<String, String>,
    pub exported_count: usize,
    #[serde(default)]
    pub unchanged_count: usize,
    pub skipped_empty_count: usize,
    pub skipped_staged_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lockfile_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub orphaned_outputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pruned_orphans: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_slots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub items: Vec<ExportedAssetItem>,
}

mod plan;
mod publish;

use plan::{plan_export, prepare_job, TargetDestination};
use publish::{file_hash, publish, read_optional, FileChange};

pub(crate) fn compute_export_input_hash(
    cand_sha256: &str,
    crop: Option<&CropRect>,
    max_dimension: Option<u32>,
    output_rel_path: &str,
    default_format: &ExportFormat,
) -> Result<String> {
    let mut payload = serde_json::json!({
        "sha256": cand_sha256,
        "crop": crop,
        "max_dimension": max_dimension,
        "output_rel_path": output_rel_path,
        "format": default_format,
    });
    payload.sort_all_objects();
    Ok(sha256_hex(&serde_json::to_vec(&payload)?))
}

pub(crate) fn output_ledger_key(output: &str) -> String {
    let normalized = output.replace('\\', "/");
    if cfg!(windows) {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

pub(crate) fn index_ledger(
    raw_ledger: &BTreeMap<String, ExportLedgerEntry>,
) -> BTreeMap<String, ExportLedgerEntry> {
    let mut ledger = BTreeMap::<String, ExportLedgerEntry>::new();
    for entry in raw_ledger.values() {
        let path = output_ledger_key(&entry.output_rel_path);
        if ledger
            .get(&path)
            .is_none_or(|e| e.updated_at <= entry.updated_at)
        {
            ledger.insert(path, entry.clone());
        }
    }
    ledger
}

pub(crate) fn normalize_target_ledger_key(target_bot_dir: &Path) -> String {
    // A new target must have the same key before and after its directory is created.
    let absolute =
        std::path::absolute(target_bot_dir).unwrap_or_else(|_| target_bot_dir.to_owned());
    let resolved = absolute
        .ancestors()
        .find_map(|part| {
            let ancestor = fs::canonicalize(part).ok()?;
            Some(ancestor.join(absolute.strip_prefix(part).ok()?))
        })
        .unwrap_or(absolute);
    let clean = path_to_clean_string(&resolved).replace('\\', "/");
    let key = clean.trim_end_matches('/');
    if cfg!(windows) {
        key.to_ascii_lowercase()
    } else {
        key.into()
    }
}

#[derive(Default)]
struct Changes {
    files: Vec<FileChange>,
    upserts: Vec<ExportLedgerEntry>,
    obsolete: Vec<(String, String)>,
    warnings: Vec<String>,
}

fn default_virtual_target(dir: String) -> ExportTarget {
    ExportTarget {
        dir,
        assets_subdir: "assets/other/image".to_string(),
        icon_path: None,
        format: ExportFormat::default(),
        max_dimension: None,
    }
}

fn slot_matches_target_filter(
    manifest: &StudioManifest,
    slot: &ResolvedSlot,
    filter_target: &str,
) -> bool {
    match slot.target.as_deref() {
        Some(name) => name == filter_target,
        None => match manifest.resolve_target(None) {
            Some((Some(name), _)) => name == filter_target,
            Some((None, _)) => filter_target == "default",
            None => false,
        },
    }
}

pub fn export_workspace(workspace_dir: &Path, options: &ExportOptions) -> Result<ExportReport> {
    let manifest = load_manifest(workspace_dir)?;
    let override_dir = options
        .target_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let filter_target = options
        .target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(ft) = filter_target {
        if manifest.resolve_target(Some(ft)).is_none() {
            return Err(UibeniError::Export(format!(
                "unknown export target '{ft}' (check 'targets:' in uibeni.yaml)"
            )));
        }
    }

    let plan = resolve_slot_plan(&manifest)?;
    let has_any_exported_slot = plan.slots.iter().any(|s| s.export);

    // Ensure at least one target exists unless dry_run or override_dir is supplied.
    if override_dir.is_none()
        && manifest.target.is_none()
        && manifest.targets.is_empty()
        && !options.dry_run
    {
        return Err(UibeniError::Export(
            "uibeni.yaml has no 'target' or 'targets' section configured (pass 'target_dir' or 'dry_run: true')"
                .to_string(),
        ));
    }

    let mut destinations: BTreeMap<String, TargetDestination> = BTreeMap::new();
    let mut raw_ledgers_by_key: BTreeMap<String, BTreeMap<String, ExportLedgerEntry>> =
        BTreeMap::new();
    let mut slot_targets: BTreeMap<String, (String, Option<String>)> = BTreeMap::new();
    let mut named_targets_report: BTreeMap<String, String> = BTreeMap::new();

    // Register manifest-configured targets first so even an empty-slot export knows its primary target dir & orphans.
    if let Some(ov) = override_dir {
        let base_spec = filter_target
            .and_then(|ft| manifest.resolve_target(Some(ft)).map(|(_, t)| t.clone()))
            .or_else(|| manifest.resolve_target(None).map(|(_, t)| t.clone()))
            .unwrap_or_else(|| default_virtual_target(ov.to_string()));
        let mut overridden = base_spec;
        overridden.dir = ov.to_string();
        let dir = resolve_target_dir(workspace_dir, &overridden.dir);
        let key = normalize_target_ledger_key(&dir);
        if let Some(ft) = filter_target {
            named_targets_report.insert(ft.to_string(), path_to_clean_string(&dir));
        }
        destinations.insert(
            key.clone(),
            TargetDestination {
                name: filter_target.map(str::to_owned),
                target: overridden,
                dir,
                key,
                has_local_target: true,
                ledger: BTreeMap::new(),
                planned_outputs: BTreeSet::new(),
            },
        );
    } else {
        for (name_opt, spec) in manifest.all_targets() {
            if let Some(ft) = filter_target {
                let effective_name = name_opt.unwrap_or("default");
                if effective_name != ft {
                    continue;
                }
            }
            let dir = resolve_target_dir(workspace_dir, &spec.dir);
            let key = normalize_target_ledger_key(&dir);
            if let Some(name) = name_opt {
                named_targets_report.insert(name.to_string(), path_to_clean_string(&dir));
            }
            destinations
                .entry(key.clone())
                .or_insert_with(|| TargetDestination {
                    name: name_opt.map(str::to_owned),
                    target: spec.clone(),
                    dir,
                    key,
                    has_local_target: true,
                    ledger: BTreeMap::new(),
                    planned_outputs: BTreeSet::new(),
                });
        }
    }

    for slot in &plan.slots {
        if !slot.export {
            continue;
        }
        if let Some(ft) = filter_target {
            if !slot_matches_target_filter(&manifest, slot, ft) {
                continue;
            }
        }
        if let Some(ov) = override_dir {
            let dir = resolve_target_dir(workspace_dir, ov);
            let key = normalize_target_ledger_key(&dir);
            let mut spec = manifest
                .resolve_target(slot.target.as_deref())
                .map(|(_, t)| t.clone())
                .unwrap_or_else(|| default_virtual_target(ov.to_string()));
            spec.dir = ov.to_string();
            destinations
                .entry(key.clone())
                .or_insert_with(|| TargetDestination {
                    name: slot.target.clone(),
                    target: spec,
                    dir,
                    key: key.clone(),
                    has_local_target: true,
                    ledger: BTreeMap::new(),
                    planned_outputs: BTreeSet::new(),
                });
            slot_targets.insert(slot.id.clone(), (key, slot.target.clone()));
        } else if let Some((resolved_name, spec)) = manifest.resolve_target(slot.target.as_deref())
        {
            let dir = resolve_target_dir(workspace_dir, &spec.dir);
            let key = normalize_target_ledger_key(&dir);
            destinations
                .entry(key.clone())
                .or_insert_with(|| TargetDestination {
                    name: resolved_name.map(str::to_owned),
                    target: spec.clone(),
                    dir,
                    key: key.clone(),
                    has_local_target: true,
                    ledger: BTreeMap::new(),
                    planned_outputs: BTreeSet::new(),
                });
            slot_targets.insert(slot.id.clone(), (key, resolved_name.map(str::to_owned)));
        } else if options.dry_run {
            let key = "__virtual__".to_string();
            destinations
                .entry(key.clone())
                .or_insert_with(|| TargetDestination {
                    name: None,
                    target: default_virtual_target(String::new()),
                    dir: PathBuf::new(),
                    key: key.clone(),
                    has_local_target: false,
                    ledger: BTreeMap::new(),
                    planned_outputs: BTreeSet::new(),
                });
            slot_targets.insert(slot.id.clone(), (key, None));
        } else if has_any_exported_slot {
            return Err(UibeniError::Export(format!(
                "slot '{}' has no resolved export target",
                slot.id
            )));
        }
    }

    let has_local_target = destinations.values().any(|d| d.has_local_target);
    let write_local = has_local_target && !options.dry_run;
    let mut store = if write_local {
        Some(AtelierStore::open(workspace_dir)?)
    } else {
        AtelierStore::open_read_only(workspace_dir)?
    };

    for (key, dest) in &mut destinations {
        if dest.has_local_target {
            let raw = store
                .as_ref()
                .map(|s| s.load_export_ledger(key))
                .transpose()?
                .unwrap_or_default();
            dest.ledger = index_ledger(&raw);
            raw_ledgers_by_key.insert(key.clone(), raw);
        }
    }

    let pending = plan_export(
        &plan.slots,
        &slot_targets,
        &mut destinations,
        store.as_ref(),
        options,
    )?;

    let runtime = runtime_dir(workspace_dir);
    let assets: Vec<plan::Asset> = pending
        .jobs
        .into_par_iter()
        .map(|job| {
            let dest = &destinations[&job.dest_key];
            prepare_job(job, dest, &runtime, options)
        })
        .collect::<Result<_>>()?;

    let mut changes = Changes::default();
    let mut items = Vec::with_capacity(assets.len());
    let mut exported_provenances: BTreeMap<String, LockedSlotProvenance> = BTreeMap::new();
    let mut published_paths_by_key: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();

    for asset in assets {
        let dest = &destinations[&asset.dest_key];
        if let Some(change) = asset.change {
            changes.files.push(change);
        }
        if dest.has_local_target {
            let path = asset.item.output_rel_path.clone();
            published_paths_by_key
                .entry(asset.dest_key.clone())
                .or_default()
                .insert(output_ledger_key(&path), path.clone());
            let raw_ledger = raw_ledgers_by_key.get(&asset.dest_key);
            let previous = raw_ledger.and_then(|m| m.get(&path));
            if !previous.is_some_and(|prev| {
                prev.input_hash == asset.ledger.input_hash
                    && prev.output_sha256 == asset.ledger.output_sha256
                    && prev.candidate_id == asset.ledger.candidate_id
                    && prev.slot_id == asset.ledger.slot_id
            }) {
                changes.upserts.push(asset.ledger);
            }
        }
        exported_provenances.insert(asset.item.slot_id.clone(), asset.provenance);
        items.push(asset.item);
    }

    let mut orphaned_outputs = Vec::new();
    let mut pruned_orphans = Vec::new();

    if has_local_target {
        for (key, dest) in &destinations {
            if !dest.has_local_target {
                continue;
            }
            if let Some(raw_ledger) = raw_ledgers_by_key.get(key) {
                if let Some(published) = published_paths_by_key.get(key) {
                    for path in raw_ledger.keys() {
                        if published
                            .get(&output_ledger_key(path))
                            .is_some_and(|new| new != path)
                        {
                            changes.obsolete.push((key.clone(), path.clone()));
                        }
                    }
                }
            }
            let (orphans, pruned) = changes.plan_orphans(dest, options)?;
            orphaned_outputs.extend(orphans);
            pruned_orphans.extend(pruned);
        }

        let lockfile_path = if options.write_lockfile {
            changes.plan_lockfile(
                workspace_dir,
                &manifest,
                override_dir,
                filter_target,
                &plan.slots,
                exported_provenances,
                options,
            )?
        } else {
            None
        };

        if !options.dry_run {
            let store = store.as_mut().expect("non-dry runs have an open store");
            publish(changes.files, || {
                store.apply_export_ledger_batch(&changes.upserts, &changes.obsolete)
            })?;
        }

        let primary_dir = resolve_primary_report_dir(
            workspace_dir,
            &manifest,
            override_dir,
            filter_target,
            &destinations,
        );

        return Ok(ExportReport {
            dry_run: options.dry_run,
            include_staged: options.include_staged,
            target_bot_dir: primary_dir,
            targets: named_targets_report,
            exported_count: items.len(),
            unchanged_count: items.iter().filter(|i| i.status == "unchanged").count(),
            skipped_empty_count: pending.missing_slots.len() - pending.skipped_staged,
            skipped_staged_count: pending.skipped_staged,
            lockfile_path,
            orphaned_outputs,
            pruned_orphans,
            missing_slots: pending.missing_slots,
            warnings: changes.warnings,
            items,
        });
    }

    Ok(ExportReport {
        dry_run: options.dry_run,
        include_staged: options.include_staged,
        target_bot_dir: String::new(),
        targets: BTreeMap::new(),
        exported_count: items.len(),
        unchanged_count: items.iter().filter(|i| i.status == "unchanged").count(),
        skipped_empty_count: pending.missing_slots.len() - pending.skipped_staged,
        skipped_staged_count: pending.skipped_staged,
        lockfile_path: None,
        orphaned_outputs: Vec::new(),
        pruned_orphans: Vec::new(),
        missing_slots: pending.missing_slots,
        warnings: changes.warnings,
        items,
    })
}

fn resolve_primary_report_dir(
    workspace_dir: &Path,
    manifest: &StudioManifest,
    override_dir: Option<&str>,
    filter_target: Option<&str>,
    destinations: &BTreeMap<String, TargetDestination>,
) -> String {
    if let Some(ov) = override_dir {
        return path_to_clean_string(&resolve_target_dir(workspace_dir, ov));
    }
    if let Some(ft) = filter_target {
        if let Some((_, t)) = manifest.resolve_target(Some(ft)) {
            return path_to_clean_string(&resolve_target_dir(workspace_dir, &t.dir));
        }
    }
    if let Some((_, t)) = manifest.resolve_target(None) {
        return path_to_clean_string(&resolve_target_dir(workspace_dir, &t.dir));
    }
    destinations
        .values()
        .find(|d| d.has_local_target)
        .map(|d| path_to_clean_string(&d.dir))
        .unwrap_or_default()
}

impl Changes {
    fn plan_orphans(
        &mut self,
        dest: &TargetDestination,
        options: &ExportOptions,
    ) -> Result<(Vec<String>, Vec<String>)> {
        let mut orphans = Vec::new();
        let mut pruned = Vec::new();
        if options.slot_ids.is_some() {
            return Ok((orphans, pruned));
        }
        for (key, entry) in &dest.ledger {
            if dest.planned_outputs.contains(key) {
                continue;
            }
            let rel = validate_export_output_path(&entry.output_rel_path)?;
            let display_rel = match dest.name.as_deref() {
                Some(t_name) if options.target.is_none() && dest.name.is_some() => {
                    // Keep bare relative path for single-target compatibility when only 1 target exists
                    let _ = t_name;
                    rel.clone()
                }
                _ => rel.clone(),
            };
            orphans.push(display_rel.clone());
            if !options.prune_orphans {
                continue;
            }
            let path = dest.dir.join(&rel);
            if let Some(hash) = file_hash(&path)? {
                if entry.output_sha256.as_ref() != Some(&hash) {
                    self.warnings.push(format!(
                        "원래 배포한 파일인지 확인할 수 없어 ‘{rel}’을 유지했어요."
                    ));
                    continue;
                }
                self.files.push(FileChange {
                    path,
                    expected_hash: Some(hash),
                    contents: None,
                });
            }
            if !options.dry_run {
                self.obsolete
                    .push((dest.key.clone(), entry.output_rel_path.clone()));
                pruned.push(display_rel);
            }
        }
        Ok((orphans, pruned))
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_lockfile(
        &mut self,
        workspace_dir: &Path,
        manifest: &StudioManifest,
        override_dir: Option<&str>,
        filter_target: Option<&str>,
        slots: &[ResolvedSlot],
        exported: BTreeMap<String, LockedSlotProvenance>,
        options: &ExportOptions,
    ) -> Result<Option<String>> {
        let path = workspace_dir.join(LOCKFILE_FILENAME);
        let existing = read_optional(&path)?;
        let mut lock = if let Some(bytes) = &existing {
            let text = std::str::from_utf8(bytes)
                .map_err(|e| UibeniError::Export(format!("{LOCKFILE_FILENAME}: {e}")))?;
            let lock: AtelierLockfile = from_yaml_str(text)
                .map_err(|e| UibeniError::Export(format!("{LOCKFILE_FILENAME}: {e}")))?;
            if lock.version != 1 {
                return Err(UibeniError::Export(format!(
                    "unsupported {LOCKFILE_FILENAME} version {}",
                    lock.version
                )));
            }
            lock
        } else {
            AtelierLockfile {
                version: 1,
                workspace_name: manifest.name.clone(),
                slots: BTreeMap::new(),
            }
        };
        if options.dry_run || (exported.is_empty() && self.obsolete.is_empty()) {
            return Ok(None);
        }
        let is_partial = options.slot_ids.is_some() || filter_target.is_some();
        if !is_partial {
            let planned: BTreeSet<_> = slots
                .iter()
                .filter(|s| s.export)
                .map(|s| s.id.as_str())
                .collect();
            let removed: BTreeSet<(String, String)> = self
                .obsolete
                .iter()
                .map(|(k, p)| (k.clone(), output_ledger_key(p)))
                .collect();
            lock.slots.retain(|id, prov| {
                if !planned.contains(id.as_str()) {
                    return false;
                }
                let target_dir_opt = if let Some(ov) = override_dir {
                    Some(resolve_target_dir(workspace_dir, ov))
                } else {
                    manifest
                        .resolve_target(prov.target.as_deref())
                        .map(|(_, t)| resolve_target_dir(workspace_dir, &t.dir))
                };
                let Some(t_dir) = target_dir_opt else {
                    return false;
                };
                let t_key = normalize_target_ledger_key(&t_dir);
                !removed.contains(&(t_key, output_ledger_key(&prov.output_rel_path)))
                    && t_dir.join(&prov.output_rel_path).is_file()
            });
        }
        lock.workspace_name = manifest.name.clone();
        lock.slots.extend(exported);
        if lock.slots.is_empty() && existing.is_none() {
            return Ok(None);
        }
        let mut rendered = serde_saphyr::to_string(&lock).map_err(|err| {
            UibeniError::Export(format!("failed to serialize {LOCKFILE_FILENAME}: {err}"))
        })?;
        if !rendered.ends_with('\n') {
            rendered.push('\n');
        }
        let display = path_to_clean_string(&path);
        if existing.as_deref() != Some(rendered.as_bytes()) {
            self.files.push(FileChange {
                path,
                expected_hash: existing.as_deref().map(sha256_hex),
                contents: Some(rendered.into_bytes()),
            });
        }
        Ok(Some(display))
    }
}

pub(crate) fn resolve_target_dir(workspace_dir: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw.trim());
    if p.is_absolute() {
        p
    } else {
        workspace_dir.join(p)
    }
}

pub(crate) fn validate_export_output_path(output_rel_path: &str) -> Result<String> {
    let norm = sanitize_workspace_rel_path(output_rel_path)?;
    for seg in norm.split('/') {
        if seg.starts_with('.') {
            return Err(UibeniError::Export(format!(
                "refusing to write into hidden directory or dotfile: '{norm}'"
            )));
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Err(UibeniError::Export(format!(
                "export path segment '{seg}' must not end with a dot or space: '{norm}'"
            )));
        }
        if seg
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        {
            return Err(UibeniError::Export(format!(
                "export path segment '{seg}' contains invalid filename characters: '{norm}'"
            )));
        }
        if is_windows_reserved_device_name(seg) {
            return Err(UibeniError::Export(format!(
                "export path segment '{seg}' is a Windows reserved device name: '{norm}'"
            )));
        }
    }
    let lower = norm.to_ascii_lowercase();
    if !(lower.ends_with(".webp")
        || lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg"))
    {
        return Err(UibeniError::Export(format!(
            "unsupported export output extension for '{norm}' (expected .webp, .png, .jpg, or .jpeg)"
        )));
    }
    Ok(norm)
}

fn flatten_rgba_over_white(rgba: &RgbaImage) -> RgbImage {
    let (w, h) = rgba.dimensions();
    RgbImage::from_fn(w, h, |x, y| {
        let px = rgba.get_pixel(x, y).0;
        let a = u16::from(px[3]);
        if a == 255 {
            Rgb([px[0], px[1], px[2]])
        } else {
            let inv = 255 - a;
            let r = ((u16::from(px[0]) * a + 255 * inv + 127) / 255) as u8;
            let g = ((u16::from(px[1]) * a + 255 * inv + 127) / 255) as u8;
            let b = ((u16::from(px[2]) * a + 255 * inv + 127) / 255) as u8;
            Rgb([r, g, b])
        }
    })
}

fn encode_jpeg_rgb(rgb: &RgbImage, quality: u8) -> Result<(Vec<u8>, String)> {
    let q = quality.clamp(1, 100);
    let mut buf = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut buf, q);
    encoder
        .encode_image(rgb)
        .map_err(|err| UibeniError::Codec(format!("JPEG encode failed: {err}")))?;
    Ok((buf, format!("jpeg(q={q})")))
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
    let is_png_out = lower.ends_with(".png")
        || (matches!(default_format, ExportFormat::Png)
            && !lower.ends_with(".webp")
            && !lower.ends_with(".jpg")
            && !lower.ends_with(".jpeg"));
    let is_jpeg_out = lower.ends_with(".jpg") || lower.ends_with(".jpeg");
    let jpeg_quality = match default_format {
        ExportFormat::Jpeg { quality } => *quality,
        _ => 90,
    };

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
        if is_jpeg_out {
            let (encoded, label) = encode_jpeg_rgb(&rgb, jpeg_quality)?;
            return Ok((encoded, out_w, out_h, label));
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

    if is_jpeg_out {
        let rgb = if has_alpha {
            flatten_rgba_over_white(&rgba)
        } else {
            DynamicImage::ImageRgba8(rgba).to_rgb8()
        };
        let (encoded, label) = encode_jpeg_rgb(&rgb, jpeg_quality)?;
        return Ok((encoded, out_w, out_h, label));
    }

    let (lossless, quality, label) = webp_encode_params(default_format);
    let encoded = if has_alpha {
        let encoder = webp::Encoder::from_rgba(rgba.as_raw(), out_w, out_h);
        encoder
            .encode_simple(lossless, quality)
            .map_err(|err| UibeniError::Codec(format!("WebP encode failed: {err:?}")))?
    } else {
        let rgb = DynamicImage::ImageRgba8(rgba).to_rgb8();
        let encoder = webp::Encoder::from_rgb(rgb.as_raw(), out_w, out_h);
        encoder
            .encode_simple(lossless, quality)
            .map_err(|err| UibeniError::Codec(format!("WebP encode failed: {err:?}")))?
    };

    Ok((encoded.to_vec(), out_w, out_h, label))
}

pub(crate) fn encoded_image_has_alpha(bytes: &[u8]) -> bool {
    if bytes.len() >= 26 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        return matches!(bytes[25], 4 | 6);
    }
    if bytes.len() >= 25 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return match &bytes[12..16] {
            b"VP8X" => (bytes[20] & 0x10) != 0,
            b"VP8L" => bytes[20] == 0x2f && (bytes[24] & 0x10) != 0,
            _ => false,
        };
    }
    false
}

fn webp_encode_params(default_format: &ExportFormat) -> (bool, f32, String) {
    match default_format {
        // Inheriting a lossless PNG target onto an explicit `.webp` path stays lossless instead of silently degrading to q=88.
        ExportFormat::WebpLossless | ExportFormat::Png => {
            (true, 75.0f32, "webp_lossless".to_string())
        }
        ExportFormat::WebpLossy { quality } | ExportFormat::Jpeg { quality } => (
            false,
            f32::from(*quality),
            format!("webp_lossy(q={quality})"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{now_epoch_ms, CandidateRecord};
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
        let png = base.into_inner();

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
        out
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
            seed: 42,
            rejected: false,
            meta: json!({}),
            created_at: now_epoch_ms(),
            dhash: None,
            sharpness: None,
            stage: "final".into(),
            parent_candidate_id: None,
            generation_hop: 0,
            recipe: Some(json!({ "backend": "novelai", "seed": 42 })),
        }
    }

    #[test]
    fn export_crops_resizes_strips_metadata_preserves_alpha_and_reports_added() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path().join("atelier");
        let bot = tmp.path().join("bot");
        fs::create_dir_all(&ws).unwrap();

        let manifest_yaml = format!(
            r#"version: 1
name: test-atelier
target:
  dir: '{}'
  assets_subdir: assets/other/image
  icon_path: assets/icon/image/main.png
  max_dimension: 512
slots:
  - id: Hero_Sprite
    role: inline
    when_to_use: "전신 투명 스탠딩"
  - id: Main_Icon
    role: icon
"#,
            bot.to_string_lossy().replace('\\', "/")
        );
        fs::write(ws.join("uibeni.yaml"), manifest_yaml).unwrap();

        let mut store = AtelierStore::open(&ws).unwrap();
        let rt = store.runtime_dir();
        fs::create_dir_all(rt.join("candidates/Hero_Sprite")).unwrap();
        fs::create_dir_all(rt.join("candidates/Main_Icon")).unwrap();

        let secret = "SECRET_PROMPT_DO_NOT_LEAK_777";
        let alpha_png = png_with_secret_text_chunk(800, 1200, 0, secret);
        let opaque_png = png_with_secret_text_chunk(1024, 1024, 255, secret);

        let sprite_rel = "candidates/Hero_Sprite/cand_1.png";
        let icon_rel = "candidates/Main_Icon/cand_2.png";
        fs::write(rt.join(sprite_rel), &alpha_png).unwrap();
        fs::write(rt.join(icon_rel), &opaque_png).unwrap();

        store
            .insert_candidate_standalone(&make_cand(
                "cand_1",
                "Hero_Sprite",
                sprite_rel,
                &alpha_png,
                800,
                1200,
            ))
            .unwrap();
        store
            .insert_candidate_standalone(&make_cand(
                "cand_2",
                "Main_Icon",
                icon_rel,
                &opaque_png,
                1024,
                1024,
            ))
            .unwrap();
        store.lock_pick("Hero_Sprite", "cand_1").unwrap();
        store
            .set_slot_crop(
                "Hero_Sprite",
                Some(CropRect {
                    x: 0.0,
                    y: 0.0,
                    w: 0.5,
                    h: 0.5,
                }),
                false,
            )
            .unwrap();
        store.lock_pick("Main_Icon", "cand_2").unwrap();
        drop(store);

        let report = export_workspace(&ws, &ExportOptions::default()).unwrap();
        assert_eq!(report.exported_count, 2);
        assert_eq!(report.unchanged_count, 0);

        let sprite_item = report
            .items
            .iter()
            .find(|i| i.slot_id == "Hero_Sprite")
            .unwrap();
        assert!(sprite_item.has_alpha);
        assert!(sprite_item.height <= 512);
        assert_eq!(sprite_item.status, "added");
        assert_eq!(sprite_item.when_to_use.as_deref(), Some("전신 투명 스탠딩"));

        let sprite_bytes = fs::read(bot.join("assets/other/image/Hero_Sprite.webp")).unwrap();
        let icon_bytes = fs::read(bot.join("assets/icon/image/main.png")).unwrap();
        assert!(!String::from_utf8_lossy(&sprite_bytes).contains(secret));
        assert!(!String::from_utf8_lossy(&icon_bytes).contains(secret));

        // Second export hits ledger cache -> unchanged.
        let report2 = export_workspace(&ws, &ExportOptions::default()).unwrap();
        assert_eq!(report2.exported_count, 2);
        assert_eq!(report2.unchanged_count, 2);
    }

    #[test]
    fn multi_target_export_routes_charx_risum_and_release_while_skipping_reference_anchors() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path().join("atelier");
        let bot_dir = tmp.path().join("works/bots/hero");
        let mod_dir = tmp.path().join("works/modules/hero-cg");
        let rel_dir = tmp.path().join("dist/releases/hero");
        fs::create_dir_all(&ws).unwrap();

        let manifest_yaml = r#"version: 1
name: risu-release-suite
targets:
  bot:
    dir: ../works/bots/hero
    assets_subdir: assets/other/image
  module:
    dir: ../works/modules/hero-cg
    assets_subdir: assets
  release:
    dir: ../dist/releases/hero
    assets_subdir: ""
    format:
      kind: jpeg
      quality: 92
slots:
  - id: Turnaround_Anchor
    role: reference
  - id: Standing_Smile
    target: bot
    output_path: "assets/other/image/히나노 미소.webp"
    vars:
      ref: "@winner(Turnaround_Anchor)"
  - id: Event_CG_01
    target: module
    vars:
      ref: "@winner(Turnaround_Anchor)"
  - id: Showcase_Banner
    target: release
    vars:
      ref: "@winner(Turnaround_Anchor)"
"#;
        fs::write(ws.join("uibeni.yaml"), manifest_yaml).unwrap();

        let mut store = AtelierStore::open(&ws).unwrap();
        let rt = store.runtime_dir();
        let png = png_with_secret_text_chunk(256, 256, 128, "NO_LEAK");
        for (idx, slot) in [
            "Turnaround_Anchor",
            "Standing_Smile",
            "Event_CG_01",
            "Showcase_Banner",
        ]
        .iter()
        .enumerate()
        {
            let dir = rt.join("candidates").join(slot);
            fs::create_dir_all(&dir).unwrap();
            let rel = format!("candidates/{slot}/c{idx}.png");
            fs::write(rt.join(&rel), &png).unwrap();
            let cid = format!("c{idx}");
            store
                .insert_candidate_standalone(&make_cand(&cid, slot, &rel, &png, 256, 256))
                .unwrap();
            store.lock_pick(slot, &cid).unwrap();
        }
        drop(store);

        let report = export_workspace(&ws, &ExportOptions::default()).unwrap();
        assert_eq!(report.exported_count, 3);
        assert_eq!(report.targets.len(), 3);

        // Internal reference anchor MUST NOT leak into any target folder!
        assert!(!bot_dir.join("refs/Turnaround_Anchor.png").exists());
        assert!(!mod_dir.join("refs/Turnaround_Anchor.png").exists());
        assert!(!rel_dir.join("refs/Turnaround_Anchor.png").exists());

        // Korean + space filename in .charx target
        assert!(bot_dir
            .join("assets/other/image/히나노 미소.webp")
            .is_file());
        // Flat assets/ in .risum target
        assert!(mod_dir.join("assets/Event_CG_01.webp").is_file());
        // JPEG showcase banner in release target
        let banner_bytes = fs::read(rel_dir.join("Showcase_Banner.jpg")).unwrap();
        assert_eq!(&banner_bytes[0..2], &[0xFF, 0xD8]);

        // Lockfile records target keys cleanly
        let lock_raw = fs::read_to_string(ws.join(LOCKFILE_FILENAME)).unwrap();
        let lock: AtelierLockfile = from_yaml_str(&lock_raw).unwrap();
        assert_eq!(lock.slots.len(), 3);
        assert!(!lock.slots.contains_key("Turnaround_Anchor"));
        assert_eq!(lock.slots["Standing_Smile"].target.as_deref(), Some("bot"));
        assert_eq!(lock.slots["Event_CG_01"].target.as_deref(), Some("module"));
        assert_eq!(
            lock.slots["Showcase_Banner"].target.as_deref(),
            Some("release")
        );
    }

    #[test]
    fn png_export_format_never_silently_degrades_to_lossy_webp() {
        let png = png_with_secret_text_chunk(128, 128, 255, "CLEAN");
        let (webp_bytes, _, _, label) =
            process_and_encode_image(&png, None, None, "assets/bg.webp", &ExportFormat::Png)
                .unwrap();
        assert_eq!(label, "webp_lossless");
        assert_eq!(&webp_bytes[0..4], b"RIFF");
        assert_eq!(&webp_bytes[12..16], b"VP8L");

        let (png_bytes, _, _, png_label) =
            process_and_encode_image(&png, None, None, "assets/bg", &ExportFormat::Png).unwrap();
        assert_eq!(png_label, "png");
        assert_eq!(&png_bytes[0..8], b"\x89PNG\r\n\x1a\n");
    }
}
