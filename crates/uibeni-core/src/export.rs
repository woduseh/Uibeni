use crate::{
    comfyui::sha256_hex,
    error::{Result, UibeniError},
    from_yaml_str,
    imgops::{fit_dimensions, resize_rgb_fast, resize_rgba_fast, ResizeQuality},
    manifest::{
        is_valid_uimori_ref_image_id, load_manifest, normalize_uimori_asset_slug,
        normalize_uimori_theme_asset_name, parse_crop_rect_str, sanitize_workspace_rel_path,
        AxisItem, ExportFormat, ExportTarget, OutfitManifestSpec, SlotRole, StudioManifest,
        UimoriVisualFraming, MAX_ILLUSTRATION_PROFILES, MAX_LEGACY_CHARACTER_OUTFITS,
        MAX_NATIVE_CHARACTER_OUTFITS, UIMORI_ALLOWED_USES, UIMORI_VISUAL_ROLES, UIMORI_VISUAL_USES,
    },
    paths::path_to_clean_string,
    planner::{resolve_slot_plan, ResolvedSlot},
    store::{runtime_dir, AtelierStore, CropRect, ExportLedgerEntry},
    uimori::{resolve_uimori_token, resolve_uimori_url, UimoriUploadClient},
    write_atomic,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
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
    pub target_dir: Option<String>,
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
    #[serde(default)]
    pub stage_uimori_uploads: bool,
    #[serde(default)]
    pub uimori_url: Option<String>,
    #[serde(default)]
    pub uimori_token_env: Option<String>,
    #[serde(default)]
    pub include_base64: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            target_dir: None,
            include_staged: false,
            dry_run: false,
            slot_ids: None,
            force: false,
            overwrite_external: false,
            prune_orphans: false,
            write_lockfile: true,
            stage_uimori_uploads: false,
            uimori_url: None,
            uimori_token_env: None,
            include_base64: false,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct UimoriVisualAsset {
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outfit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(rename = "use", default, skip_serializing_if = "Option::is_none")]
    pub use_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framing: Option<UimoriVisualFraming>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abs_path: Option<String>,
    pub asset_stem: String,
    #[serde(default)]
    pub uimori_asset_id: String,
    pub format: String,
    #[serde(default)]
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    #[serde(default)]
    pub has_alpha: bool,
    #[serde(default)]
    pub allowed_use: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub set_as_portrait: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_asset_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_css_var: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uimori_visual_asset: Option<UimoriVisualAsset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uimori_upload_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base64_data_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct CatalogInlineAsset {
    pub slot_id: String,
    pub asset_stem: String,
    #[serde(default)]
    pub uimori_asset_id: String,
    pub output_rel_path: String,
    #[serde(default)]
    pub mime: String,
    pub img_tag: String,
    #[serde(default)]
    pub uimori_cue: String,
    #[serde(default)]
    pub has_alpha: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_asset_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_css_var: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uimori_visual_asset: Option<UimoriVisualAsset>,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct UimoriOutfitSlot {
    pub id: String,
    pub label: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<UimoriOutfitParts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_image_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_crop: Option<CropRect>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_crop: Option<CropRect>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outfits: Vec<UimoriOutfitSlot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_outfit_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct UimoriEntityOutfitProjection {
    pub id: String,
    pub name: String,
    pub prompt_md: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_image_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_crop: Option<CropRect>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct UimoriEntityIllustrationProjection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gender: Option<String>,
    pub appearance_md: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_image_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outfits: Vec<UimoriEntityOutfitProjection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_outfit_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct UimoriEntityAssetAlias {
    pub alias: String,
    pub image_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct UimoriEntityStoryUiProjection {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asset_aliases: Vec<UimoriEntityAssetAlias>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct UimoriEntityProjectionEntry {
    pub entity_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_crop: Option<CropRect>,
    pub illustration: UimoriEntityIllustrationProjection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub story_ui: Option<UimoriEntityStoryUiProjection>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uimori_entity_projections: Vec<UimoriEntityProjectionEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub uimori_visual_assets: BTreeMap<String, UimoriVisualAsset>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uimori_staged_url: Option<String>,
    #[serde(default)]
    pub uimori_staged_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub orphaned_outputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pruned_orphans: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub items: Vec<ExportedAssetItem>,
    pub catalog: SlotCatalog,
}

mod plan;
mod publish;

use plan::{plan_export, Destination};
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

pub(crate) enum ExternalProfileOwner {
    CastYaml,
    NativeWork,
}

pub(crate) fn external_profile_owner(dir: &Path) -> Result<Option<ExternalProfileOwner>> {
    if dir.join("cast.yaml").try_exists()? {
        return Ok(Some(ExternalProfileOwner::CastYaml));
    }
    if dir.join("work.yaml").try_exists()?
        || dir.join("visuals.yaml").try_exists()?
        || dir.join("assets.yaml").try_exists()?
        || dir.join(".uimori-native-link.json").try_exists()?
    {
        return Ok(Some(ExternalProfileOwner::NativeWork));
    }
    Ok(None)
}

#[derive(Default)]
struct Changes {
    files: Vec<FileChange>,
    upserts: Vec<ExportLedgerEntry>,
    obsolete: Vec<String>,
    profile_digest: Option<String>,
    warnings: Vec<String>,
}

pub fn export_workspace(workspace_dir: &Path, options: &ExportOptions) -> Result<ExportReport> {
    let manifest = load_manifest(workspace_dir)?;
    let override_dir = options
        .target_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (resolved_target, has_local_target) = match (&manifest.target, override_dir) {
        (Some(base), Some(ov)) => {
            let mut cloned = base.clone();
            cloned.uifumi_bot_dir = ov.to_string();
            (cloned, true)
        }
        (Some(base), None) => (base.clone(), true),
        (None, Some(ov)) => (
            ExportTarget {
                uifumi_bot_dir: ov.to_string(),
                assets_subdir: "assets/other/image".to_string(),
                icon_path: None,
                format: ExportFormat::default(),
                max_dimension: None,
            },
            true,
        ),
        (None, None)
            if options.stage_uimori_uploads || options.include_base64 || options.dry_run =>
        {
            (
                ExportTarget {
                    uifumi_bot_dir: String::new(),
                    assets_subdir: "assets/other/image".to_string(),
                    icon_path: None,
                    format: ExportFormat::default(),
                    max_dimension: None,
                },
                false,
            )
        }
        (None, None) => {
            return Err(UibeniError::Export(
                "uibeni.yaml has no 'target' section configured (pass 'target_dir', 'stage_uimori_uploads: true', 'include_base64: true', or 'dry_run: true')"
                    .to_string(),
            ));
        }
    };
    let target = &resolved_target;
    let target_bot_dir = if has_local_target {
        resolve_target_dir(workspace_dir, &target.uifumi_bot_dir)
    } else {
        PathBuf::new()
    };
    let key = if has_local_target {
        normalize_target_ledger_key(&target_bot_dir)
    } else {
        String::new()
    };
    let plan = resolve_slot_plan(&manifest)?;
    let write_local = has_local_target && !options.dry_run;
    let mut store = if write_local {
        Some(AtelierStore::open(workspace_dir)?)
    } else {
        AtelierStore::open_read_only(workspace_dir)?
    };
    let pending = plan_export(&plan.slots, store.as_ref(), options)?;
    let raw_ledger = if has_local_target {
        store
            .as_ref()
            .map(|s| s.load_export_ledger(&key))
            .transpose()?
            .unwrap_or_default()
    } else {
        BTreeMap::new()
    };
    let ledger = index_ledger(&raw_ledger);
    let illustration_profiles = compile_uimori_appearance_profiles(&manifest);
    let uimori_entity_projections = compile_uimori_entity_projections(&manifest);
    let mut referenced_image_ids = BTreeSet::new();
    for entry in &uimori_entity_projections {
        if let Some(ref rid) = entry.illustration.reference_image_id {
            referenced_image_ids.insert(rid.clone());
        }
        for outfit in &entry.illustration.outfits {
            if let Some(ref rid) = outfit.reference_image_id {
                referenced_image_ids.insert(rid.clone());
            }
        }
    }
    let dest = Destination {
        target,
        dir: &target_bot_dir,
        key: &key,
        ledger: &ledger,
        runtime: &runtime_dir(workspace_dir),
        options,
        has_local_target,
        referenced_image_ids: &referenced_image_ids,
    };
    let mut prepared = pending
        .jobs
        .into_par_iter()
        .map(|job| dest.prepare(job))
        .collect::<Result<Vec<_>>>()?;

    let mut uimori_staged_url = None;
    let mut uimori_staged_count = 0usize;
    if options.stage_uimori_uploads && !options.dry_run && !prepared.is_empty() {
        let base_url = resolve_uimori_url(options.uimori_url.as_deref())?;
        let (token, token_env) = resolve_uimori_token(options.uimori_token_env.as_deref())?;
        let mut client = UimoriUploadClient::new(&base_url, 5_000, 120_000)?;
        client.ensure_authenticated(token.as_deref(), &token_env)?;
        for asset in &mut prepared {
            if let Some(ref bytes) = asset.encoded_bytes {
                let receipt = client.stage_upload(bytes)?;
                asset.item.uimori_upload_id = Some(receipt.upload_id);
                uimori_staged_count += 1;
            }
        }
        uimori_staged_url = Some(client.base_url().to_string());
    }
    if options.include_base64 {
        for asset in &mut prepared {
            if let Some(ref bytes) = asset.encoded_bytes {
                asset.item.base64_data_uri = Some(format!(
                    "data:{};base64,{}",
                    asset.item.mime,
                    B64.encode(bytes)
                ));
            }
        }
    }

    let mut changes = Changes::default();
    let mut items = Vec::with_capacity(prepared.len());
    let mut inline_assets = Vec::new();
    let mut uimori_visual_assets = BTreeMap::new();
    let mut icon_asset = None;
    let mut exported_provenances = BTreeMap::new();
    let mut published_paths = BTreeMap::new();
    for asset in prepared {
        if let Some(change) = asset.change {
            changes.files.push(change);
        }
        if let Some(inline) = asset.inline {
            inline_assets.push(inline);
        }
        if let Some(ref visual) = asset.item.uimori_visual_asset {
            uimori_visual_assets.insert(asset.item.uimori_asset_id.clone(), visual.clone());
        }
        if asset.item.role == SlotRole::Icon {
            icon_asset = Some(asset.item.output_rel_path.clone());
        }
        if has_local_target {
            let path = asset.item.output_rel_path.clone();
            published_paths.insert(output_ledger_key(&path), path.clone());
            let previous = raw_ledger.get(&path);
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

    let (orphaned_outputs, pruned_orphans, illustration_profiles_path, lockfile_path) =
        if has_local_target {
            for path in raw_ledger.keys() {
                if published_paths
                    .get(&output_ledger_key(path))
                    .is_some_and(|new| new != path)
                {
                    changes.obsolete.push(path.clone());
                }
            }
            let (orphans, pruned) = changes.plan_orphans(&dest, &pending.outputs)?;
            let profile_owner = store
                .as_ref()
                .map(|s| s.export_profile_sha256(&key))
                .transpose()?
                .flatten();
            let profiles_path = changes.plan_profiles(
                &target_bot_dir,
                &illustration_profiles,
                profile_owner.as_deref(),
                options.slot_ids.is_some(),
                items.is_empty(),
            )?;
            let lock_path = if options.write_lockfile {
                changes.plan_lockfile(
                    workspace_dir,
                    &target_bot_dir,
                    &manifest.name,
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
                    store.apply_export_ledger_changes(
                        &key,
                        &changes.upserts,
                        &changes.obsolete,
                        changes.profile_digest.as_deref(),
                    )
                })?;
            }
            (orphans, pruned, profiles_path, lock_path)
        } else {
            (Vec::new(), Vec::new(), None, None)
        };

    let axes_summary = build_axes_summary(&manifest.axes, &inline_assets);
    let uifumi_lorebook_block = build_uifumi_lorebook_block(&inline_assets, &axes_summary);
    Ok(ExportReport {
        dry_run: options.dry_run,
        include_staged: options.include_staged,
        target_bot_dir: if has_local_target {
            path_to_clean_string(&target_bot_dir)
        } else {
            String::new()
        },
        exported_count: items.len(),
        unchanged_count: items.iter().filter(|i| i.status == "unchanged").count(),
        skipped_empty_count: pending.missing_slots.len() - pending.skipped_staged,
        skipped_staged_count: pending.skipped_staged,
        illustration_profiles_path,
        lockfile_path,
        uimori_staged_url,
        uimori_staged_count,
        orphaned_outputs,
        pruned_orphans,
        warnings: changes.warnings,
        items,
        catalog: SlotCatalog {
            workspace_name: manifest.name,
            inline_assets,
            icon_asset,
            missing_slots: pending.missing_slots,
            axes_summary,
            illustration_profiles,
            uimori_entity_projections,
            uimori_visual_assets,
            uifumi_lorebook_block,
        },
    })
}

impl Changes {
    fn plan_orphans(
        &mut self,
        dest: &Destination<'_>,
        planned: &BTreeSet<String>,
    ) -> Result<(Vec<String>, Vec<String>)> {
        let options = dest.options;
        let mut orphans = Vec::new();
        let mut pruned = Vec::new();
        if options.slot_ids.is_some() {
            return Ok((orphans, pruned));
        }
        for (key, entry) in dest.ledger {
            if planned.contains(key) {
                continue;
            }
            let rel = validate_export_output_path(&entry.output_rel_path)?;
            orphans.push(rel.clone());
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
                self.obsolete.push(entry.output_rel_path.clone());
                pruned.push(rel);
            }
        }
        Ok((orphans, pruned))
    }

    fn plan_profiles(
        &mut self,
        dir: &Path,
        profiles: &[UimoriAppearanceProfile],
        previous: Option<&str>,
        partial: bool,
        empty: bool,
    ) -> Result<Option<String>> {
        if profiles.is_empty() || partial {
            return Ok(None);
        }
        let name = "illustration-profiles.json";
        // External cast workspaces (`cast.yaml`) and Uimori Native Work workspaces (`work.yaml`)
        // manage character appearance metadata outside legacy `illustration-profiles.json`.
        // Skip generating or overwriting it while letting image asset exports proceed normally.
        if let Some(owner) = external_profile_owner(dir)? {
            let warning = match owner {
                ExternalProfileOwner::CastYaml => {
                    format!("cast.yaml에서 관리하는 {name}은 그대로 두었어요.")
                }
                ExternalProfileOwner::NativeWork => {
                    format!("work.yaml(네이티브 작품) 워크스페이스에서는 {name}을 건너뛰었어요.")
                }
            };
            self.warnings.push(warning);
            return Ok(None);
        }
        let path = dir.join(name);
        let current = file_hash(&path)?;
        if empty && current.is_some() {
            return Ok(None);
        }
        if profiles.len() > MAX_ILLUSTRATION_PROFILES {
            return Err(UibeniError::Export(format!(
                "{name} supports up to {MAX_ILLUSTRATION_PROFILES} profiles, got {}",
                profiles.len()
            )));
        }
        let mut contents = serde_json::to_vec_pretty(profiles)?;
        contents.push(b'\n');
        let hash = sha256_hex(&contents);
        if current.as_ref() != Some(&hash) {
            if current.is_some() && current.as_deref() != previous {
                self.warnings.push(format!(
                    "기존 {name}이 외부에서 수정됐거나 작성 주체가 불분명해 그대로 두었어요."
                ));
                return Ok(None);
            }
            self.files.push(FileChange {
                path,
                expected_hash: current,
                contents: Some(contents),
            });
        }
        if previous != Some(&hash) {
            self.profile_digest = Some(hash);
        }
        Ok(Some(name.into()))
    }

    fn plan_lockfile(
        &mut self,
        workspace_dir: &Path,
        target_bot_dir: &Path,
        workspace_name: &str,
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
                workspace_name: workspace_name.into(),
                slots: BTreeMap::new(),
            }
        };
        if options.dry_run || (exported.is_empty() && self.obsolete.is_empty()) {
            return Ok(None);
        }
        if options.slot_ids.is_none() {
            let planned: BTreeSet<_> = slots.iter().map(|s| s.id.as_str()).collect();
            let removed: BTreeSet<_> = self.obsolete.iter().map(|p| output_ledger_key(p)).collect();
            lock.slots.retain(|id, prov| {
                planned.contains(id.as_str())
                    && !removed.contains(&output_ledger_key(&prov.output_rel_path))
                    && target_bot_dir.join(&prov.output_rel_path).is_file()
            });
        }
        lock.workspace_name = workspace_name.into();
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
    let prompt = non_empty_trimmed(f.get("prompt").map(String::as_str), 2000)
        .or_else(|| (!summary.is_empty()).then(|| summary.chars().take(2000).collect()))
        .or_else(|| non_empty_trimmed(f.get("full").map(String::as_str), 2000))
        .or_else(|| non_empty_trimmed(f.get("tags").map(String::as_str), 2000))
        .or_else(|| non_empty_trimmed(f.get("char").map(String::as_str), 2000))
        .unwrap_or_else(|| item.id.clone());
    let reference_image_id = non_empty_trimmed(f.get("reference_image_id").map(String::as_str), 64)
        .filter(|id| is_valid_uimori_ref_image_id(id));
    let reference_crop = reference_image_id
        .is_some()
        .then(|| {
            f.get("reference_crop")
                .and_then(|raw| parse_crop_rect_str(raw))
        })
        .flatten();
    UimoriOutfitSlot {
        id: item.id.chars().take(100).collect(),
        label,
        prompt,
        parts,
        reference_image_id,
        reference_crop,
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
    let prompt = non_empty_trimmed(spec.prompt.as_deref(), 2000)
        .or_else(|| (!summary.is_empty()).then(|| summary.chars().take(2000).collect()))
        .unwrap_or_else(|| spec.id.clone());
    let reference_image_id = non_empty_trimmed(spec.reference_image_id.as_deref(), 64)
        .filter(|id| is_valid_uimori_ref_image_id(id));
    let reference_crop = reference_image_id
        .is_some()
        .then(|| spec.reference_crop.clone())
        .flatten();
    UimoriOutfitSlot {
        id: spec.id.chars().take(100).collect(),
        label,
        prompt,
        parts,
        reference_image_id,
        reference_crop,
    }
}

fn axis_item_to_entity_outfit(item: &AxisItem) -> UimoriEntityOutfitProjection {
    let f = &item.fields;
    let (_, summary) = build_uimori_parts(
        f.get("head").map(String::as_str),
        f.get("outer").map(String::as_str),
        f.get("top").map(String::as_str),
        f.get("bottom").map(String::as_str),
        f.get("legs").map(String::as_str),
        f.get("feet").map(String::as_str),
    );
    let name = non_empty_trimmed(f.get("label").map(String::as_str), 200)
        .unwrap_or_else(|| item.id.chars().take(200).collect());
    let prompt_md = non_empty_trimmed(f.get("prompt").map(String::as_str), 8000)
        .or_else(|| (!summary.is_empty()).then(|| summary.chars().take(8000).collect()))
        .or_else(|| non_empty_trimmed(f.get("full").map(String::as_str), 8000))
        .or_else(|| non_empty_trimmed(f.get("tags").map(String::as_str), 8000))
        .or_else(|| non_empty_trimmed(f.get("char").map(String::as_str), 8000))
        .unwrap_or_else(|| item.id.clone());
    let reference_image_id = non_empty_trimmed(f.get("reference_image_id").map(String::as_str), 64)
        .filter(|id| is_valid_uimori_ref_image_id(id));
    let reference_crop = reference_image_id
        .is_some()
        .then(|| {
            f.get("reference_crop")
                .and_then(|raw| parse_crop_rect_str(raw))
        })
        .flatten();
    UimoriEntityOutfitProjection {
        id: item.id.chars().take(64).collect(),
        name,
        prompt_md,
        reference_image_id,
        reference_crop,
    }
}

fn manifest_spec_to_entity_outfit(spec: &OutfitManifestSpec) -> UimoriEntityOutfitProjection {
    let (_, summary) = build_uimori_parts(
        spec.head.as_deref(),
        spec.outer.as_deref(),
        spec.top.as_deref(),
        spec.bottom.as_deref(),
        spec.legs.as_deref(),
        spec.feet.as_deref(),
    );
    let name = non_empty_trimmed(spec.label.as_deref(), 200)
        .unwrap_or_else(|| spec.id.chars().take(200).collect());
    let prompt_md = non_empty_trimmed(spec.prompt.as_deref(), 8000)
        .or_else(|| (!summary.is_empty()).then(|| summary.chars().take(8000).collect()))
        .unwrap_or_else(|| spec.id.clone());
    let reference_image_id = non_empty_trimmed(spec.reference_image_id.as_deref(), 64)
        .filter(|id| is_valid_uimori_ref_image_id(id));
    let reference_crop = reference_image_id
        .is_some()
        .then(|| spec.reference_crop.clone())
        .flatten();
    UimoriEntityOutfitProjection {
        id: spec.id.chars().take(64).collect(),
        name,
        prompt_md,
        reference_image_id,
        reference_crop,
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
                        if outfits.len() >= MAX_LEGACY_CHARACTER_OUTFITS {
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
                } else if outfits.len() < MAX_LEGACY_CHARACTER_OUTFITS {
                    outfits.push(slot);
                }
            }
            let active_outfit_id = non_empty_trimmed(ch.active_outfit.as_deref(), 100)
                .filter(|active| outfits.is_empty() || outfits.iter().any(|o| &o.id == active))
                .or_else(|| outfits.first().map(|o| o.id.clone()));
            let reference_image_id = non_empty_trimmed(ch.reference_image_id.as_deref(), 64)
                .filter(|id| is_valid_uimori_ref_image_id(id));
            let reference_crop = reference_image_id
                .is_some()
                .then(|| ch.reference_crop.clone())
                .flatten();
            let legacy_gender = non_empty_trimmed(ch.gender.as_deref(), 100).map(|g| {
                if matches!(g.as_str(), "girl" | "boy" | "other") {
                    g
                } else {
                    "other".to_string()
                }
            });
            profiles.push(UimoriAppearanceProfile {
                id: ch.id.chars().take(100).collect(),
                name: ch.name.trim().chars().take(200).collect(),
                gender: legacy_gender,
                appearance: ch.appearance.trim().chars().take(4000).collect(),
                reference_image_id,
                reference_crop,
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
                    .take(MAX_LEGACY_CHARACTER_OUTFITS)
                    .map(axis_item_to_uimori_outfit)
                    .collect()
            })
            .unwrap_or_default();
        for item in char_axis {
            let Some(appearance) =
                non_empty_trimmed(item.fields.get("appearance").map(String::as_str), 4000)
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
            )
            .filter(|id| is_valid_uimori_ref_image_id(id));
            let reference_crop = reference_image_id
                .is_some()
                .then(|| {
                    item.fields
                        .get("reference_crop")
                        .and_then(|raw| parse_crop_rect_str(raw))
                })
                .flatten();
            let active_outfit_id = shared_outfits.first().map(|o| o.id.clone());
            profiles.push(UimoriAppearanceProfile {
                id: item.id.chars().take(100).collect(),
                name,
                gender,
                appearance,
                reference_image_id,
                reference_crop,
                outfits: shared_outfits.clone(),
                active_outfit_id,
            });
        }
    }

    profiles
}

pub fn compile_uimori_entity_projections(
    manifest: &StudioManifest,
) -> Vec<UimoriEntityProjectionEntry> {
    let mut projections = Vec::new();
    if !manifest.characters.is_empty() {
        for ch in &manifest.characters {
            let mut outfits: Vec<UimoriEntityOutfitProjection> = Vec::new();
            if let Some(ref axis_name) = ch.outfits_axis {
                if let Some(items) = manifest.axes.get(axis_name) {
                    for item in items {
                        if outfits.len() >= MAX_NATIVE_CHARACTER_OUTFITS {
                            break;
                        }
                        outfits.push(axis_item_to_entity_outfit(item));
                    }
                }
            }
            for spec in &ch.outfits {
                let slot = manifest_spec_to_entity_outfit(spec);
                if let Some(existing) = outfits.iter_mut().find(|o| o.id == slot.id) {
                    *existing = slot;
                } else if outfits.len() < MAX_NATIVE_CHARACTER_OUTFITS {
                    outfits.push(slot);
                }
            }
            let active_outfit_id = non_empty_trimmed(ch.active_outfit.as_deref(), 64)
                .filter(|active| outfits.iter().any(|o| &o.id == active))
                .or_else(|| outfits.first().map(|o| o.id.clone()));
            let reference_image_id = non_empty_trimmed(ch.reference_image_id.as_deref(), 64)
                .filter(|id| is_valid_uimori_ref_image_id(id));
            let reference_crop = reference_image_id
                .is_some()
                .then(|| ch.reference_crop.clone())
                .flatten();
            let asset_aliases: Vec<UimoriEntityAssetAlias> = ch
                .asset_aliases
                .iter()
                .filter_map(|(alias, image_id)| {
                    let a = non_empty_trimmed(Some(alias.as_str()), 120)?;
                    let id = non_empty_trimmed(Some(image_id.as_str()), 64)
                        .filter(|v| is_valid_uimori_ref_image_id(v))?;
                    Some(UimoriEntityAssetAlias {
                        alias: a,
                        image_id: id,
                    })
                })
                .collect();
            let story_ui = (!asset_aliases.is_empty())
                .then_some(UimoriEntityStoryUiProjection { asset_aliases });
            projections.push(UimoriEntityProjectionEntry {
                entity_id: ch.id.chars().take(64).collect(),
                name: ch.name.trim().chars().take(200).collect(),
                reference_crop,
                illustration: UimoriEntityIllustrationProjection {
                    gender: non_empty_trimmed(ch.gender.as_deref(), 100),
                    appearance_md: ch.appearance.trim().chars().take(16_000).collect(),
                    reference_image_id,
                    outfits,
                    active_outfit_id,
                },
                story_ui,
            });
        }
        return projections;
    }

    if let Some(char_axis) = manifest.axes.get("character") {
        let shared_outfits: Vec<UimoriEntityOutfitProjection> = manifest
            .axes
            .get("outfit")
            .map(|items| {
                items
                    .iter()
                    .take(MAX_NATIVE_CHARACTER_OUTFITS)
                    .map(axis_item_to_entity_outfit)
                    .collect()
            })
            .unwrap_or_default();
        for item in char_axis {
            let Some(appearance_md) =
                non_empty_trimmed(item.fields.get("appearance").map(String::as_str), 16_000)
            else {
                continue;
            };
            let name = non_empty_trimmed(item.fields.get("name").map(String::as_str), 200)
                .unwrap_or_else(|| item.id.clone());
            let gender = non_empty_trimmed(item.fields.get("gender").map(String::as_str), 100);
            let reference_image_id = non_empty_trimmed(
                item.fields.get("reference_image_id").map(String::as_str),
                64,
            )
            .filter(|id| is_valid_uimori_ref_image_id(id));
            let reference_crop = reference_image_id
                .is_some()
                .then(|| {
                    item.fields
                        .get("reference_crop")
                        .and_then(|raw| parse_crop_rect_str(raw))
                })
                .flatten();
            let active_outfit_id = shared_outfits.first().map(|o| o.id.clone());
            projections.push(UimoriEntityProjectionEntry {
                entity_id: item.id.chars().take(64).collect(),
                name,
                reference_crop,
                illustration: UimoriEntityIllustrationProjection {
                    gender,
                    appearance_md,
                    reference_image_id,
                    outfits: shared_outfits.clone(),
                    active_outfit_id,
                },
                story_ui: None,
            });
        }
    }

    projections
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
    if norm.split('/').any(|seg| seg.starts_with('.')) {
        return Err(UibeniError::Export(format!(
            "refusing to write into hidden directory or dotfile: '{norm}'"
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

pub(crate) fn build_uimori_visual_metadata(
    slot: &ResolvedSlot,
    asset_stem: &str,
    has_alpha: bool,
    referenced_image_ids: &BTreeSet<String>,
) -> (
    String,
    String,
    bool,
    Option<String>,
    Option<String>,
    Option<UimoriVisualAsset>,
) {
    let uimori_asset_id = normalize_uimori_asset_slug(asset_stem);
    let vis = slot.visual.as_ref();

    let allowed_use = vis
        .and_then(|v| v.allowed_use.as_deref())
        .map(str::trim)
        .filter(|v| UIMORI_ALLOWED_USES.contains(v))
        .map(String::from)
        .unwrap_or_else(|| {
            if slot.role == SlotRole::Icon {
                "profile".to_string()
            } else if referenced_image_ids.contains(asset_stem)
                || referenced_image_ids.contains(&uimori_asset_id)
            {
                "both".to_string()
            } else {
                "inline".to_string()
            }
        });

    let set_as_portrait = vis
        .and_then(|v| v.set_as_portrait)
        .unwrap_or(slot.role == SlotRole::Icon);

    let theme_name_raw = vis
        .and_then(|v| v.theme_asset_name.as_deref())
        .unwrap_or(asset_stem);
    let theme_asset_name = Some(normalize_uimori_theme_asset_name(theme_name_raw));
    let theme_css_var = theme_asset_name
        .as_ref()
        .map(|name| format!("var(--theme-image-{name})"));

    let uimori_visual_asset = if slot.role == SlotRole::Reference && vis.is_none() {
        None
    } else {
        let role = vis
            .and_then(|v| v.role.as_deref())
            .map(str::trim)
            .filter(|r| UIMORI_VISUAL_ROLES.contains(r))
            .map(String::from)
            .unwrap_or_else(|| match slot.role {
                SlotRole::Icon => "icon".to_string(),
                _ if has_alpha => "cutout".to_string(),
                _ => "illustration".to_string(),
            });
        let entity_id = vis
            .and_then(|v| v.entity_id.as_deref())
            .or_else(|| slot.axis_values.get("entity").map(String::as_str))
            .or_else(|| slot.axis_values.get("character").map(String::as_str))
            .map(str::trim)
            .filter(|v| is_valid_uimori_ref_image_id(v))
            .map(String::from);
        let location_id = vis
            .and_then(|v| v.location_id.as_deref())
            .or_else(|| slot.axis_values.get("location").map(String::as_str))
            .map(str::trim)
            .filter(|v| is_valid_uimori_ref_image_id(v))
            .map(String::from);
        let outfit_id = vis
            .and_then(|v| v.outfit_id.as_deref())
            .or_else(|| slot.axis_values.get("outfit").map(String::as_str))
            .map(str::trim)
            .filter(|v| is_valid_uimori_ref_image_id(v))
            .map(String::from);
        let expression = vis
            .and_then(|v| v.expression.as_deref())
            .or_else(|| slot.axis_values.get("expression").map(String::as_str))
            .or_else(|| slot.axis_values.get("emotion").map(String::as_str))
            .and_then(|s| non_empty_trimmed(Some(s), 80));
        let event = vis
            .and_then(|v| v.event.as_deref())
            .and_then(|s| non_empty_trimmed(Some(s), 120));
        let aliases: Vec<String> = vis
            .map(|v| {
                let mut seen = BTreeSet::new();
                v.aliases
                    .iter()
                    .filter_map(|a| non_empty_trimmed(Some(a.as_str()), 120))
                    .filter(|a| seen.insert(a.clone()))
                    .take(32)
                    .collect()
            })
            .unwrap_or_default();
        let tags: Vec<String> = vis
            .map(|v| {
                let mut seen = BTreeSet::new();
                v.tags
                    .iter()
                    .filter_map(|t| non_empty_trimmed(Some(t.as_str()), 80))
                    .filter(|t| seen.insert(t.clone()))
                    .take(32)
                    .collect()
            })
            .unwrap_or_default();
        let use_mode = vis
            .and_then(|v| v.use_mode.as_deref())
            .map(str::trim)
            .filter(|u| UIMORI_VISUAL_USES.contains(u))
            .map(String::from);
        let framing = vis
            .and_then(|v| v.framing.as_ref())
            .filter(|f| !f.is_empty() && f.validate().is_ok())
            .cloned();
        let alt = vis
            .and_then(|v| v.alt.as_deref())
            .or(slot.when_to_use.as_deref())
            .and_then(|s| non_empty_trimmed(Some(s), 300));
        Some(UimoriVisualAsset {
            role,
            entity_id,
            location_id,
            outfit_id,
            expression,
            event,
            aliases,
            tags,
            use_mode,
            framing,
            alt,
        })
    };

    (
        uimori_asset_id,
        allowed_use,
        set_as_portrait,
        theme_asset_name,
        theme_css_var,
        uimori_visual_asset,
    )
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
    fn export_skips_illustration_profiles_for_native_work_workspace() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("atelier");
        let work_dir = dir.path().join("native-work");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&work_dir).unwrap();
        fs::write(
            work_dir.join("work.yaml"),
            "version: 1\nslug: sample-work\n",
        )
        .unwrap();

        let write_manifest = |name: &str| {
            let manifest_yaml = format!(
                r#"
version: 1
name: native-work-guard
target:
  uifumi_bot_dir: "{}"
  assets_subdir: assets/other/image
  format:
    kind: webp_lossy
    quality: 85
characters:
  - id: hero
    name: "{name}"
    gender: girl
    appearance: "silver hair, amber eyes"
    reference_image_id: Hero_smile
rules:
  - id_template: "Hero_smile"
    role: inline
"#,
                work_dir.to_string_lossy().replace('\\', "/")
            );
            fs::write(ws.join("uibeni.yaml"), manifest_yaml).unwrap();
        };
        write_manifest("테마이아");

        let mut store = AtelierStore::open(&ws).unwrap();
        let raw_png = png_with_secret_text_chunk(64, 64, 255, "none");
        let inline_rel = "candidates/Hero_smile/cand_1.png";
        write_atomic(&store.runtime_dir().join(inline_rel), &raw_png).unwrap();
        store
            .insert_candidate_standalone(&make_cand(
                "cand_1",
                "Hero_smile",
                inline_rel,
                &raw_png,
                64,
                64,
            ))
            .unwrap();
        store.lock_pick("Hero_smile", "cand_1").unwrap();
        drop(store);

        let profiles_path = work_dir.join("illustration-profiles.json");
        let webp_path = work_dir.join("assets/other/image/Hero_smile.webp");

        let first = export_workspace(&ws, &ExportOptions::default()).unwrap();
        assert_eq!(first.exported_count, 1);
        assert!(first.illustration_profiles_path.is_none());
        assert!(!profiles_path.exists());
        assert!(first
            .warnings
            .iter()
            .any(|w| w.contains("work.yaml") && w.contains("illustration-profiles.json")));
        let webp_bytes = fs::read(&webp_path).unwrap();
        assert_eq!(&webp_bytes[0..4], b"RIFF");
        assert_eq!(&webp_bytes[8..12], b"WEBP");

        // Even with an existing illustration-profiles.json and force=true, work.yaml prevents overwriting it.
        let sentinel = b"[{\"sentinel\":true}]\n";
        fs::write(&profiles_path, sentinel).unwrap();
        write_manifest("테마이아 (수정)");

        let second = export_workspace(
            &ws,
            &ExportOptions {
                force: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(second.exported_count, 1);
        assert!(second.illustration_profiles_path.is_none());
        assert_eq!(fs::read(&profiles_path).unwrap(), sentinel);
        assert!(second
            .warnings
            .iter()
            .any(|w| w.contains("work.yaml") && w.contains("illustration-profiles.json")));
        assert!(webp_path.is_file());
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

        write_manifest(&bot_b, false);
        let bot_b_a = bot_b.join("assets/other/image/Slot_A.webp");
        let bot_b_unrelated = bot_b.join("assets/other/image/Slot_B.webp");
        fs::create_dir_all(bot_b_a.parent().unwrap()).unwrap();
        fs::write(&bot_b_a, b"stale-file-in-bot-b").unwrap();
        fs::write(&bot_b_unrelated, b"keep-me-in-bot-b").unwrap();

        let prune = ExportOptions {
            prune_orphans: true,
            ..Default::default()
        };
        let conflict = export_workspace(&ws, &prune).unwrap_err();
        assert!(conflict.to_string().contains("Slot_A.webp"));
        assert_eq!(fs::read(&bot_b_a).unwrap(), b"stale-file-in-bot-b");
        fs::rename(&bot_b_a, bot_b.join("original.webp")).unwrap();
        let rep_b = export_workspace(&ws, &prune).unwrap();
        assert_eq!(rep_b.exported_count, 1);
        assert_eq!(
            rep_b.unchanged_count, 0,
            "bot_a ledger must not skip writing into bot_b"
        );
        assert_eq!(rep_b.items[0].status, "added");
        assert_ne!(fs::read(&bot_b_a).unwrap(), b"stale-file-in-bot-b");
        fs::remove_file(&bot_b_a).unwrap();
        let restored = export_workspace(&ws, &prune).unwrap();
        assert_eq!(restored.items[0].status, "updated");
        assert!(bot_b_a.is_file());
        assert!(
            rep_b.pruned_orphans.is_empty(),
            "bot_a orphan ledger must not prune files in bot_b"
        );
        assert!(bot_b_unrelated.is_file());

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

    #[test]
    fn uimori_v062_projections_50_outfits_reference_crop_has_alpha_and_target_override() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("atelier");
        let native_target = dir.path().join("native_visuals_only");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&native_target).unwrap();
        fs::write(native_target.join("visuals.yaml"), "assets: {}\n").unwrap();

        let long_appearance = "silver hair, ".repeat(350); // 4550 chars (> 4000 legacy cap, <= 16000 native cap)
        let mut outfits_yaml = String::new();
        for idx in 1..=20 {
            outfits_yaml.push_str(&format!(
                "      - id: outfit_{idx:02}\n        label: Outfit {idx:02}\n        prompt: \"outfit prompt {idx:02}\"\n        reference_image_id: Cutout_Sprite\n        reference_crop: [0.1, 0.05, 0.8, 0.75]\n"
            ));
        }
        // Notice: no `target:` section in uibeni.yaml — exercises ExportOptions.target_dir override!
        let manifest_yaml = format!(
            "version: 1\nname: uimori-v062-test\ncharacters:\n  - id: heroine\n    name: Heroine\n    gender: girl\n    appearance: \"{long_appearance}\"\n    reference_image_id: Opaque_Portrait\n    reference_crop:\n      x: 0.05\n      y: 0.02\n      w: 0.9\n      h: 0.65\n    active_outfit: outfit_18\n    outfits:\n{outfits_yaml}slots:\n  - id: Opaque_Portrait\n    role: inline\n    output_path: assets/other/image/Opaque_Portrait.webp\n  - id: Cutout_Sprite\n    role: inline\n    output_path: assets/other/image/Cutout_Sprite.webp\n"
        );
        fs::write(ws.join("uibeni.yaml"), manifest_yaml).unwrap();

        let mut store = AtelierStore::open(&ws).unwrap();
        let opaque_png = png_with_secret_text_chunk(48, 64, 255, "opaque");
        let alpha_png = png_with_secret_text_chunk(48, 64, 128, "cutout");
        write_atomic(
            &store
                .runtime_dir()
                .join("candidates/Opaque_Portrait/c_opaque.png"),
            &opaque_png,
        )
        .unwrap();
        write_atomic(
            &store
                .runtime_dir()
                .join("candidates/Cutout_Sprite/c_alpha.png"),
            &alpha_png,
        )
        .unwrap();
        store
            .insert_candidate_standalone(&make_cand(
                "c_opaque",
                "Opaque_Portrait",
                "candidates/Opaque_Portrait/c_opaque.png",
                &opaque_png,
                48,
                64,
            ))
            .unwrap();
        store
            .insert_candidate_standalone(&make_cand(
                "c_alpha",
                "Cutout_Sprite",
                "candidates/Cutout_Sprite/c_alpha.png",
                &alpha_png,
                48,
                64,
            ))
            .unwrap();
        store.stage_pick("Opaque_Portrait", "c_opaque").unwrap();
        store.stage_pick("Cutout_Sprite", "c_alpha").unwrap();
        drop(store);

        let opts = ExportOptions {
            target_dir: Some(native_target.to_string_lossy().to_string()),
            include_staged: true,
            ..Default::default()
        };
        let first = export_workspace(&ws, &opts).unwrap();
        assert_eq!(first.exported_count, 2);
        // visuals.yaml marks a Uimori Native Work workspace -> no legacy illustration-profiles.json
        assert!(first.illustration_profiles_path.is_none());
        assert!(!native_target.join("illustration-profiles.json").exists());

        // Check has_alpha and uimori_cue on both fresh encode and second incremental cache-hit run
        let second = export_workspace(&ws, &opts).unwrap();
        assert_eq!(second.unchanged_count, 2);
        for report in [&first, &second] {
            let opaque_item = report
                .items
                .iter()
                .find(|i| i.slot_id == "Opaque_Portrait")
                .unwrap();
            let alpha_item = report
                .items
                .iter()
                .find(|i| i.slot_id == "Cutout_Sprite")
                .unwrap();
            assert!(!opaque_item.has_alpha);
            assert!(alpha_item.has_alpha);

            let opaque_cat = report
                .catalog
                .inline_assets
                .iter()
                .find(|a| a.slot_id == "Opaque_Portrait")
                .unwrap();
            let alpha_cat = report
                .catalog
                .inline_assets
                .iter()
                .find(|a| a.slot_id == "Cutout_Sprite")
                .unwrap();
            assert_eq!(opaque_cat.uimori_cue, "{{img::Opaque_Portrait}}");
            assert!(!opaque_cat.has_alpha);
            assert_eq!(alpha_cat.uimori_cue, "{{img::Cutout_Sprite}}");
            assert!(alpha_cat.has_alpha);
        }

        // Legacy CCv3 illustration_profiles caps at 16 outfits and 4000-char appearance
        let legacy = &first.catalog.illustration_profiles[0];
        assert_eq!(legacy.outfits.len(), 16);
        assert_eq!(legacy.appearance.chars().count(), 4000);
        assert!(legacy.reference_crop.is_some());
        assert!(legacy.outfits[0].reference_crop.is_some());

        // Uimori v0.62 entity projection retains all 20 outfits (up to 50) and full >4000-char appearanceMd
        let proj = &first.catalog.uimori_entity_projections[0];
        assert_eq!(proj.entity_id, "heroine");
        assert!(proj.reference_crop.is_some());
        assert_eq!(proj.illustration.outfits.len(), 20);
        assert_eq!(
            proj.illustration.active_outfit_id.as_deref(),
            Some("outfit_18")
        );
        assert!(proj.illustration.appearance_md.chars().count() > 4000);
        assert_eq!(
            proj.illustration.outfits[17].reference_image_id.as_deref(),
            Some("Cutout_Sprite")
        );
        assert!(proj.illustration.outfits[17].reference_crop.is_some());
    }
}
