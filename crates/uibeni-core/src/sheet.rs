use crate::{
    comfyui::sha256_hex,
    error::{Result, UibeniError},
    imgops::{
        compute_dhash64_rgb, compute_sharpness_rgb, dhash_distance, ensure_thumbnail_from_file,
        fit_dimensions, resize_dynamic_to_rgb_fit, resize_rgb_fast, resize_rgba_fast,
        ResizeQuality, THUMB_MAX_SIDE,
    },
    manifest::{load_manifest, SelectionState, StudioManifest},
    paths::path_to_clean_string,
    planner::{resolve_slot_plan, ResolvedSlot},
    profile::{
        first_profile_static_ref_image, load_profile, resolve_slot_profile_path, RenderProfile,
    },
    store::{now_epoch_ms, runtime_dir, AtelierStore, CandidateRecord, CropRect, SelectionRecord},
    write_atomic,
};
use image::{
    codecs::png::PngEncoder, imageops::crop_imm, DynamicImage, ExtendedColorType, GenericImageView,
    ImageEncoder, Rgb, RgbImage, RgbaImage,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

const TILE_MAX_SIDE: u32 = 512;
const MEGA_TILE_MAX_SIDE: u32 = 360;
const STAGE_GRID_FRAME_MAX_SIDE: u32 = 960;
const STAGE_BANNER_HEIGHT: u32 = 34;
const STAGE_BORDER_PX: u32 = 2;
const TILE_GUTTER: u32 = 12;
const HEADER_HEIGHT: u32 = 40;
const MEGA_ROW_HEADER_HEIGHT: u32 = 32;
const MEGA_ROW_GAP: u32 = 16;
const MEGA_MAX_COLS: u32 = 8;
const WEBP_SAFE_MAX_HEIGHT: u32 = 15_500;
const BORDER_PX: u32 = 4;

const BG_COLOR: Rgb<u8> = Rgb([16, 17, 20]);
const ROW_HEADER_BG: Rgb<u8> = Rgb([26, 29, 36]);
const BORDER_REF: Rgb<u8> = Rgb([229, 169, 59]);
const BORDER_SELECTED: Rgb<u8> = Rgb([46, 182, 125]);
const BORDER_INGEST: Rgb<u8> = Rgb([56, 189, 248]);
const BORDER_NORMAL: Rgb<u8> = Rgb([52, 57, 68]);
const BORDER_LOUPE: Rgb<u8> = Rgb([224, 67, 91]);
const PILL_BG: Rgb<u8> = Rgb([15, 18, 24]);
const PILL_REF_BG: Rgb<u8> = Rgb([168, 92, 16]);
const PILL_SEL_BG: Rgb<u8> = Rgb([22, 128, 84]);
const PILL_INGEST_BG: Rgb<u8> = Rgb([12, 74, 110]);
const PILL_WARN_BG: Rgb<u8> = Rgb([154, 52, 18]);
const TEXT_WHITE: Rgb<u8> = Rgb([244, 246, 248]);
const TEXT_MUTED: Rgb<u8> = Rgb([155, 161, 174]);

#[derive(Debug, Clone, Default)]
pub struct ContactSheetOptions {
    pub include_rejected: bool,
    pub inspect_roi: Option<CropRect>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContactSheetCandidateEntry {
    pub badge: String,
    pub candidate_id: String,
    pub seed: u64,
    pub width: u32,
    pub height: u32,
    pub selected_state: String,
    pub rejected: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quality_hints: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContactSheetReport {
    pub slot_id: String,
    pub sheet_path: String,
    pub width: u32,
    pub height: u32,
    pub has_ref: bool,
    pub ref_source: Option<String>,
    pub candidates: Vec<ContactSheetCandidateEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MegaSheetRowSummary {
    pub row_index: usize,
    pub slot_id: String,
    pub selection_state: String,
    pub has_ref: bool,
    pub ref_source: Option<String>,
    pub candidates: Vec<ContactSheetCandidateEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MegaSheetPage {
    pub page: usize,
    pub total_pages: usize,
    pub sheet_path: String,
    pub width: u32,
    pub height: u32,
    pub rows: Vec<MegaSheetRowSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MegaContactSheetReport {
    pub total_slots: usize,
    pub skipped_empty_slots: Vec<String>,
    pub page_count: usize,
    pub sheets: Vec<MegaSheetPage>,
}

#[derive(Debug, Clone, Default)]
pub struct LookbookOptions {
    pub slot_ids: Option<Vec<String>>,
    pub slot_filter: Option<String>,
    pub columns: Option<u32>,
    pub title: Option<String>,
    pub output_path: Option<String>,
    pub copy_originals_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LookbookCopiedOriginal {
    pub slot_id: String,
    pub candidate_id: String,
    pub seed: u64,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LookbookItemSummary {
    pub slot_id: String,
    pub candidate_id: String,
    pub seed: u64,
    pub selection_state: String,
    pub source_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LookbookReport {
    pub output_path: String,
    pub width: u32,
    pub height: u32,
    pub count: usize,
    pub columns: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_empty_slots: Vec<String>,
    pub items: Vec<LookbookItemSummary>,
    pub copied_originals: Vec<LookbookCopiedOriginal>,
}

#[derive(Debug, Clone, Default)]
pub struct StagePreviewOptions {
    pub bg_path: String,
    pub slot_ids: Option<Vec<String>>,
    pub sprite_paths: Option<Vec<String>>,
    pub labels: Option<Vec<String>>,
    pub mode: Option<String>,
    pub dialogue_bar: Option<bool>,
    pub columns: Option<u32>,
    pub title: Option<String>,
    pub output_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagePreviewReport {
    pub output_path: String,
    pub width: u32,
    pub height: u32,
    pub mode: String,
    pub count: usize,
    pub dialogue_bar: bool,
    pub labels: Vec<String>,
}

struct SheetTile {
    label: String,
    hint_label: Option<String>,
    border: Rgb<u8>,
    pill_bg: Rgb<u8>,
    image: Arc<RgbImage>,
}

struct PreparedSlotRow {
    slot_id: String,
    selection_state: String,
    has_ref: bool,
    ref_source: Option<String>,
    tiles: Vec<SheetTile>,
    entries: Vec<ContactSheetCandidateEntry>,
}

struct SlotRowPlan {
    slot_id: String,
    is_anchor: bool,
    selection: SelectionRecord,
    ref_source: Option<String>,
    ref_path: Option<PathBuf>,
    ref_cached_dhash: Option<u64>,
    candidates: Vec<CandidateRecord>,
}

fn plan_slot_row(
    workspace_dir: &Path,
    runtime_dir: &Path,
    manifest: &StudioManifest,
    slot: &ResolvedSlot,
    selections: &BTreeMap<String, SelectionRecord>,
    all_candidates: &BTreeMap<String, Vec<CandidateRecord>>,
    profile_cache: &mut HashMap<String, Option<RenderProfile>>,
) -> Option<SlotRowPlan> {
    let candidates = all_candidates.get(&slot.id)?.clone();
    if candidates.is_empty() {
        return None;
    }

    let selection = selections
        .get(&slot.id)
        .cloned()
        .unwrap_or_else(|| SelectionRecord::empty(slot.id.clone()));

    let mut ref_source: Option<String> = None;
    let mut ref_path: Option<PathBuf> = None;
    let mut ref_cached_dhash: Option<u64> = None;

    for dep in &slot.depends_on {
        if let Some(dep_sel) = selections.get(dep) {
            if let Some(cid) = dep_sel.state.candidate_id() {
                if let Some(winner_cand) = all_candidates
                    .get(dep)
                    .and_then(|list| list.iter().find(|c| c.id == cid))
                {
                    let p = runtime_dir.join(&winner_cand.file_rel_path);
                    if p.is_file() {
                        ref_source = Some(format!("{dep} ({})", winner_cand.id));
                        ref_path = Some(p);
                        ref_cached_dhash = winner_cand.dhash;
                        break;
                    }
                }
            }
        }
    }

    if ref_path.is_none() {
        if let Ok(profile_path) = resolve_slot_profile_path(manifest, slot, None) {
            if !profile_cache.contains_key(&profile_path) {
                let loaded = load_profile(workspace_dir, &profile_path).ok();
                profile_cache.insert(profile_path.clone(), loaded);
            }
            if let Some(Some(profile)) = profile_cache.get(&profile_path) {
                if let Some(static_ref) =
                    first_profile_static_ref_image(workspace_dir, profile, slot)
                {
                    ref_source = Some(
                        static_ref
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("ref")
                            .to_string(),
                    );
                    ref_path = Some(static_ref);
                }
            }
        }
    }

    Some(SlotRowPlan {
        slot_id: slot.id.clone(),
        is_anchor: slot.is_anchor,
        selection,
        ref_source,
        ref_path,
        ref_cached_dhash,
        candidates,
    })
}

fn materialize_slot_rows_parallel(
    runtime_dir: &Path,
    row_plans: Vec<SlotRowPlan>,
    max_side: u32,
    inspect_roi: Option<&CropRect>,
) -> Result<Vec<PreparedSlotRow>> {
    let mut unique_refs: Vec<(PathBuf, Option<u64>)> = Vec::new();
    for rp in &row_plans {
        if let Some(ref p) = rp.ref_path {
            if !unique_refs.iter().any(|(u, _)| u == p) {
                unique_refs.push((p.clone(), rp.ref_cached_dhash));
            }
        }
    }

    let decoded_refs: HashMap<PathBuf, (Arc<RgbImage>, u64)> = unique_refs
        .into_par_iter()
        .map(
            |(path, cached_dh)| -> Result<(PathBuf, (Arc<RgbImage>, u64))> {
                let img = load_tile_rgb(&path, None, runtime_dir, max_side, inspect_roi)?;
                let dhash = cached_dh.unwrap_or_else(|| compute_dhash64_rgb(&img));
                Ok((path, (Arc::new(img), dhash)))
            },
        )
        .collect::<Result<HashMap<_, _>>>()?;

    row_plans
        .into_par_iter()
        .map(|rp| -> Result<PreparedSlotRow> {
            let selection_state = match &rp.selection.state {
                SelectionState::Empty => "empty",
                SelectionState::Staged { .. } => "staged",
                SelectionState::Locked { .. } => "locked",
            }
            .to_string();

            let mut tiles = Vec::with_capacity(rp.candidates.len() + 1);
            let mut ref_dhash: Option<u64> = rp.ref_cached_dhash;

            if let Some(ref p) = rp.ref_path {
                if let Some((ref_img, dh)) = decoded_refs.get(p) {
                    ref_dhash = Some(*dh);
                    tiles.push(SheetTile {
                        label: "REF".to_string(),
                        hint_label: None,
                        border: BORDER_REF,
                        pill_bg: PILL_REF_BG,
                        image: Arc::clone(ref_img),
                    });
                }
            }

            let cand_results: Vec<Result<(SheetTile, ContactSheetCandidateEntry)>> = rp
                .candidates
                .par_iter()
                .enumerate()
                .map(|(idx, cand)| {
                    let badge = format!("#{}", idx + 1);
                    let full_path = runtime_dir.join(&cand.file_rel_path);
                    let img = load_tile_rgb(
                        &full_path,
                        Some(cand.sha256.as_str()),
                        runtime_dir,
                        max_side,
                        inspect_roi,
                    )?;

                    let mut quality_hints = Vec::new();
                    if !rp.is_anchor {
                        if let Some(rdh) = ref_dhash {
                            let cdh = cand.dhash.unwrap_or_else(|| compute_dhash64_rgb(&img));
                            if dhash_distance(rdh, cdh) <= 2 {
                                quality_hints.push("SAME?".to_string());
                            }
                        }
                    }
                    if cand.width >= 128 && cand.height >= 128 {
                        let sharp = cand
                            .sharpness
                            .unwrap_or_else(|| compute_sharpness_rgb(&img));
                        if sharp < 8.0 {
                            quality_hints.push("BLUR?".to_string());
                        }
                    }

                    let is_ingested = cand.stage == "ingest"
                        || cand.backend.eq_ignore_ascii_case("nanobanana")
                        || cand.meta.get("source_kind").and_then(|v| v.as_str()) == Some("ingest");
                    let base_label = if is_ingested {
                        format!("{badge} NB")
                    } else if cand.stage == "refine" {
                        format!("{badge} REFINE")
                    } else {
                        badge.clone()
                    };
                    let (selected_state, border, pill_bg, label) = match &rp.selection.state {
                        SelectionState::Locked { candidate_id } if candidate_id == &cand.id => (
                            "locked".to_string(),
                            BORDER_SELECTED,
                            PILL_SEL_BG,
                            format!("{base_label} LOCKED"),
                        ),
                        SelectionState::Staged { candidate_id } if candidate_id == &cand.id => (
                            "staged".to_string(),
                            BORDER_SELECTED,
                            PILL_SEL_BG,
                            format!("{base_label} STAGED"),
                        ),
                        _ if is_ingested => (
                            "none".to_string(),
                            BORDER_INGEST,
                            PILL_INGEST_BG,
                            base_label,
                        ),
                        _ => ("none".to_string(), BORDER_NORMAL, PILL_BG, base_label),
                    };

                    let hint_label = if quality_hints.is_empty() {
                        None
                    } else {
                        Some(quality_hints.join(" "))
                    };

                    let tile = SheetTile {
                        label,
                        hint_label,
                        border,
                        pill_bg,
                        image: Arc::new(img),
                    };
                    let entry = ContactSheetCandidateEntry {
                        badge,
                        candidate_id: cand.id.clone(),
                        seed: cand.seed,
                        width: cand.width,
                        height: cand.height,
                        selected_state,
                        rejected: cand.rejected,
                        quality_hints,
                    };
                    Ok((tile, entry))
                })
                .collect();

            let mut entries = Vec::with_capacity(rp.candidates.len());
            for item in cand_results {
                let (tile, entry) = item?;
                tiles.push(tile);
                entries.push(entry);
            }

            Ok(PreparedSlotRow {
                slot_id: rp.slot_id,
                selection_state,
                has_ref: rp.ref_source.is_some(),
                ref_source: rp.ref_source,
                tiles,
                entries,
            })
        })
        .collect()
}

fn draw_tile(
    canvas: &mut RgbImage,
    tile: &SheetTile,
    cell_x: u32,
    cell_y: u32,
    tile_w: u32,
    tile_h: u32,
    pill_scale: u32,
) {
    let cell_w = tile_w + BORDER_PX * 2;
    let cell_h = tile_h + BORDER_PX * 2;
    fill_rect(canvas, cell_x, cell_y, cell_w, cell_h, tile.border);
    fill_rect(
        canvas,
        cell_x + BORDER_PX,
        cell_y + BORDER_PX,
        tile_w,
        tile_h,
        BG_COLOR,
    );

    let img_x = cell_x + BORDER_PX + (tile_w - tile.image.width()) / 2;
    let img_y = cell_y + BORDER_PX + (tile_h - tile.image.height()) / 2;
    blit_rgb(canvas, &tile.image, img_x, img_y);

    let text_w = (tile.label.len() as u32) * (6 * pill_scale);
    let text_h = 8 * pill_scale;
    let pad_x = (pill_scale * 3).max(6);
    let pad_y = (pill_scale * 2).max(4);
    let pill_x = cell_x + BORDER_PX + 6;
    let pill_y = cell_y + BORDER_PX + 6;
    let pill_w = (text_w + pad_x * 2).min(tile_w.saturating_sub(12));
    let pill_h = text_h + pad_y * 2;
    fill_rect(canvas, pill_x, pill_y, pill_w, pill_h, tile.pill_bg);
    draw_text(
        canvas,
        pill_x + pad_x,
        pill_y + pad_y,
        &tile.label,
        pill_scale,
        TEXT_WHITE,
    );

    if let Some(ref hint) = tile.hint_label {
        let hs = pill_scale.saturating_sub(1).max(1);
        let hw = (hint.len() as u32) * (6 * hs);
        let hh = 8 * hs;
        let hpx = (hs * 3).max(5);
        let hpy = (hs * 2).max(3);
        let box_w = (hw + hpx * 2).min(tile_w.saturating_sub(12));
        let box_h = hh + hpy * 2;
        let hx = cell_x + BORDER_PX + 6;
        let hy = cell_y + BORDER_PX + tile_h.saturating_sub(box_h + 6);
        fill_rect(canvas, hx, hy, box_w, box_h, PILL_WARN_BG);
        draw_text(canvas, hx + hpx, hy + hpy, hint, hs, TEXT_WHITE);
    }
}

pub fn build_contact_sheet(
    workspace_dir: &Path,
    slot_id: &str,
    include_rejected: bool,
) -> Result<ContactSheetReport> {
    build_contact_sheet_with_options(
        workspace_dir,
        slot_id,
        &ContactSheetOptions {
            include_rejected,
            inspect_roi: None,
        },
    )
}

pub fn build_contact_sheet_with_options(
    workspace_dir: &Path,
    slot_id: &str,
    options: &ContactSheetOptions,
) -> Result<ContactSheetReport> {
    if let Some(ref roi) = options.inspect_roi {
        roi.validate()?;
    }
    let manifest = load_manifest(workspace_dir)?;
    let plan = resolve_slot_plan(&manifest)?;
    let slot =
        plan.slots.iter().find(|s| s.id == slot_id).ok_or_else(|| {
            UibeniError::NotFound(format!("slot '{slot_id}' not found in manifest"))
        })?;

    let store = AtelierStore::open_read_only(workspace_dir)?.ok_or_else(|| {
        UibeniError::NotFound(format!(
            "slot '{slot_id}' has no candidates to render in contact sheet"
        ))
    })?;
    let selections = store.list_selections()?;
    let mut needed_slots = Vec::with_capacity(1 + slot.depends_on.len());
    needed_slots.push(slot.id.clone());
    needed_slots.extend(slot.depends_on.iter().cloned());
    let scoped_candidates =
        store.list_candidates_for_slots(&needed_slots, options.include_rejected)?;
    let mut profile_cache = HashMap::new();
    let rt_dir = store.runtime_dir();

    let Some(row_plan) = plan_slot_row(
        workspace_dir,
        &rt_dir,
        &manifest,
        slot,
        &selections,
        &scoped_candidates,
        &mut profile_cache,
    ) else {
        return Err(UibeniError::NotFound(format!(
            "slot '{slot_id}' has no candidates to render in contact sheet"
        )));
    };

    let mut rows = materialize_slot_rows_parallel(
        &rt_dir,
        vec![row_plan],
        TILE_MAX_SIDE,
        options.inspect_roi.as_ref(),
    )?;
    let prepared = rows.remove(0);

    let tile_w = prepared
        .tiles
        .iter()
        .map(|t| t.image.width())
        .max()
        .unwrap_or(256);
    let tile_h = prepared
        .tiles
        .iter()
        .map(|t| t.image.height())
        .max()
        .unwrap_or(256);
    let cell_w = tile_w + BORDER_PX * 2;
    let cell_h = tile_h + BORDER_PX * 2;

    let cols = if prepared.tiles.len() <= 6 {
        prepared.tiles.len().clamp(1, 3) as u32
    } else {
        4u32
    };
    let row_count = (prepared.tiles.len() as u32).div_ceil(cols);

    let canvas_w = TILE_GUTTER + cols * (cell_w + TILE_GUTTER);
    let canvas_h = HEADER_HEIGHT + TILE_GUTTER + row_count * (cell_h + TILE_GUTTER);
    let mut canvas = RgbImage::from_pixel(canvas_w, canvas_h, BG_COLOR);

    let header_text = format!("SLOT: {}", slot_id.to_ascii_uppercase());
    draw_text(&mut canvas, TILE_GUTTER, 10, &header_text, 2, TEXT_WHITE);

    for (index, tile) in prepared.tiles.iter().enumerate() {
        let col = (index as u32) % cols;
        let row = (index as u32) / cols;
        let cell_x = TILE_GUTTER + col * (cell_w + TILE_GUTTER);
        let cell_y = HEADER_HEIGHT + TILE_GUTTER + row * (cell_h + TILE_GUTTER);
        draw_tile(&mut canvas, tile, cell_x, cell_y, tile_w, tile_h, 3);
    }

    let encoder = webp::Encoder::from_rgb(canvas.as_raw(), canvas_w, canvas_h);
    let encoded = encoder
        .encode_simple(false, 82.0)
        .map_err(|err| UibeniError::Codec(format!("contact sheet WebP encode failed: {err:?}")))?;

    let sheet_path = rt_dir.join("sheets").join(format!("{slot_id}.webp"));
    write_atomic(&sheet_path, &encoded)?;

    Ok(ContactSheetReport {
        slot_id: slot_id.to_string(),
        sheet_path: path_to_clean_string(&sheet_path),
        width: canvas_w,
        height: canvas_h,
        has_ref: prepared.has_ref,
        ref_source: prepared.ref_source,
        candidates: prepared.entries,
    })
}

pub fn build_mega_contact_sheets(
    workspace_dir: &Path,
    slot_ids: &[String],
    include_rejected: bool,
    max_slots_per_sheet: usize,
) -> Result<MegaContactSheetReport> {
    build_mega_contact_sheets_with_options(
        workspace_dir,
        slot_ids,
        max_slots_per_sheet,
        &ContactSheetOptions {
            include_rejected,
            inspect_roi: None,
        },
    )
}

pub fn build_mega_contact_sheets_with_options(
    workspace_dir: &Path,
    slot_ids: &[String],
    max_slots_per_sheet: usize,
    options: &ContactSheetOptions,
) -> Result<MegaContactSheetReport> {
    if let Some(ref roi) = options.inspect_roi {
        roi.validate()?;
    }
    let manifest = load_manifest(workspace_dir)?;
    let plan = resolve_slot_plan(&manifest)?;
    let store = AtelierStore::open_read_only(workspace_dir)?.ok_or_else(|| {
        UibeniError::NotFound(
            "none of the requested slots have candidates to render in mega contact sheet"
                .to_string(),
        )
    })?;
    let selections = store.list_selections()?;

    let mut needed_slots: Vec<String> = Vec::with_capacity(slot_ids.len() * 2);
    for id in slot_ids {
        let slot =
            plan.slots.iter().find(|s| &s.id == id).ok_or_else(|| {
                UibeniError::NotFound(format!("slot '{id}' not found in manifest"))
            })?;
        needed_slots.push(slot.id.clone());
        needed_slots.extend(slot.depends_on.iter().cloned());
    }
    let scoped_candidates =
        store.list_candidates_for_slots(&needed_slots, options.include_rejected)?;
    let rt_dir = store.runtime_dir();

    let mut profile_cache = HashMap::new();
    let mut row_plans = Vec::new();
    let mut skipped_empty_slots = Vec::new();

    for id in slot_ids {
        let slot = plan
            .slots
            .iter()
            .find(|s| &s.id == id)
            .expect("validated above");
        match plan_slot_row(
            workspace_dir,
            &rt_dir,
            &manifest,
            slot,
            &selections,
            &scoped_candidates,
            &mut profile_cache,
        ) {
            Some(rp) => row_plans.push(rp),
            None => skipped_empty_slots.push(id.clone()),
        }
    }

    if row_plans.is_empty() {
        return Err(UibeniError::NotFound(
            "none of the requested slots have candidates to render in mega contact sheet"
                .to_string(),
        ));
    }

    let prepared_rows = materialize_slot_rows_parallel(
        &rt_dir,
        row_plans,
        MEGA_TILE_MAX_SIDE,
        options.inspect_roi.as_ref(),
    )?;

    let per_sheet = max_slots_per_sheet.clamp(1, 64);
    let total_slots = prepared_rows.len();
    let key_concat = prepared_rows
        .iter()
        .map(|r| r.slot_id.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let short_hash = sha256_hex(key_concat.as_bytes())[..8].to_string();

    let mut page_ranges: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    while start < total_slots {
        let mut end = start;
        let mut max_tile_h = 200u32;
        let mut total_sub_rows = 0u32;
        while end < total_slots && (end - start) < per_sheet {
            let row = &prepared_rows[end];
            let row_tile_h = row
                .tiles
                .iter()
                .map(|t| t.image.height())
                .max()
                .unwrap_or(200);
            let next_max_tile_h = max_tile_h.max(row_tile_h);
            let next_cell_h = next_max_tile_h + BORDER_PX * 2;
            let row_sub_rows = (row.tiles.len() as u32).div_ceil(MEGA_MAX_COLS);
            let next_sub_rows = total_sub_rows + row_sub_rows;
            let next_rows = (end - start + 1) as u32;
            let est_h = HEADER_HEIGHT
                + TILE_GUTTER
                + next_rows * (MEGA_ROW_HEADER_HEIGHT + TILE_GUTTER + MEGA_ROW_GAP)
                + next_sub_rows * (next_cell_h + TILE_GUTTER);
            if end > start && est_h > WEBP_SAFE_MAX_HEIGHT {
                break;
            }
            max_tile_h = next_max_tile_h;
            total_sub_rows = next_sub_rows;
            end += 1;
        }
        page_ranges.push((start, end));
        start = end;
    }

    let total_pages = page_ranges.len();
    let chunks: Vec<(usize, usize, &[PreparedSlotRow])> = page_ranges
        .into_iter()
        .enumerate()
        .map(|(page_idx, (s, e))| (page_idx, s, &prepared_rows[s..e]))
        .collect();

    let sheets: Vec<MegaSheetPage> = chunks
        .into_par_iter()
        .map(|(page_idx, base_row_idx, chunk)| -> Result<MegaSheetPage> {
            let tile_w = chunk
                .iter()
                .flat_map(|r| r.tiles.iter())
                .map(|t| t.image.width())
                .max()
                .unwrap_or(200);
            let tile_h = chunk
                .iter()
                .flat_map(|r| r.tiles.iter())
                .map(|t| t.image.height())
                .max()
                .unwrap_or(200);
            let cell_w = tile_w + BORDER_PX * 2;
            let cell_h = tile_h + BORDER_PX * 2;

            let max_cols = chunk
                .iter()
                .map(|r| (r.tiles.len() as u32).clamp(1, MEGA_MAX_COLS))
                .max()
                .unwrap_or(1);
            let canvas_w = (TILE_GUTTER + max_cols * (cell_w + TILE_GUTTER)).max(720);

            let mut canvas_h = HEADER_HEIGHT + TILE_GUTTER;
            for row in chunk {
                let sub_rows = (row.tiles.len() as u32).div_ceil(MEGA_MAX_COLS);
                canvas_h += MEGA_ROW_HEADER_HEIGHT
                    + TILE_GUTTER
                    + sub_rows * (cell_h + TILE_GUTTER)
                    + MEGA_ROW_GAP;
            }

            let mut canvas = RgbImage::from_pixel(canvas_w, canvas_h, BG_COLOR);
            let top_title = format!(
                "MEGA SHEET P{}/{} ({} SLOTS)",
                page_idx + 1,
                total_pages,
                chunk.len()
            );
            draw_text(&mut canvas, TILE_GUTTER, 10, &top_title, 2, TEXT_WHITE);

            let mut cursor_y = HEADER_HEIGHT + TILE_GUTTER;
            let mut row_summaries = Vec::with_capacity(chunk.len());

            for (offset, row) in chunk.iter().enumerate() {
                let global_row_idx = base_row_idx + offset + 1;
                fill_rect(
                    &mut canvas,
                    TILE_GUTTER,
                    cursor_y,
                    canvas_w.saturating_sub(TILE_GUTTER * 2),
                    MEGA_ROW_HEADER_HEIGHT,
                    ROW_HEADER_BG,
                );
                let row_title = format!(
                    "[{}] {}  ({})",
                    global_row_idx,
                    row.slot_id.to_ascii_uppercase(),
                    row.selection_state.to_ascii_uppercase()
                );
                draw_text(
                    &mut canvas,
                    TILE_GUTTER + 10,
                    cursor_y + 9,
                    &row_title,
                    2,
                    TEXT_WHITE,
                );
                if let Some(ref rs) = row.ref_source {
                    let ref_hint = format!("REF: {}", rs.to_ascii_uppercase());
                    let hint_w = (ref_hint.len() as u32) * 12;
                    let title_end = TILE_GUTTER + 10 + (row_title.len() as u32) * 12 + 24;
                    if canvas_w > TILE_GUTTER + 10 + hint_w && title_end + hint_w < canvas_w {
                        draw_text(
                            &mut canvas,
                            canvas_w - TILE_GUTTER - 10 - hint_w,
                            cursor_y + 9,
                            &ref_hint,
                            2,
                            TEXT_MUTED,
                        );
                    }
                }

                cursor_y += MEGA_ROW_HEADER_HEIGHT + TILE_GUTTER;
                let sub_rows = (row.tiles.len() as u32).div_ceil(MEGA_MAX_COLS);
                for (idx, tile) in row.tiles.iter().enumerate() {
                    let col = (idx as u32) % MEGA_MAX_COLS;
                    let sub_r = (idx as u32) / MEGA_MAX_COLS;
                    let cell_x = TILE_GUTTER + col * (cell_w + TILE_GUTTER);
                    let cell_y = cursor_y + sub_r * (cell_h + TILE_GUTTER);
                    draw_tile(&mut canvas, tile, cell_x, cell_y, tile_w, tile_h, 2);
                }

                cursor_y += sub_rows * (cell_h + TILE_GUTTER) + MEGA_ROW_GAP;
                row_summaries.push(MegaSheetRowSummary {
                    row_index: global_row_idx,
                    slot_id: row.slot_id.clone(),
                    selection_state: row.selection_state.clone(),
                    has_ref: row.has_ref,
                    ref_source: row.ref_source.clone(),
                    candidates: row.entries.clone(),
                });
            }

            let encoder = webp::Encoder::from_rgb(canvas.as_raw(), canvas_w, canvas_h);
            let encoded = encoder.encode_simple(false, 82.0).map_err(|err| {
                UibeniError::Codec(format!("mega contact sheet WebP encode failed: {err:?}"))
            })?;
            let sheet_path = rt_dir
                .join("sheets")
                .join(format!("mega_{short_hash}_p{}.webp", page_idx + 1));
            write_atomic(&sheet_path, &encoded)?;

            Ok(MegaSheetPage {
                page: page_idx + 1,
                total_pages,
                sheet_path: path_to_clean_string(&sheet_path),
                width: canvas_w,
                height: canvas_h,
                rows: row_summaries,
            })
        })
        .collect::<Result<Vec<_>>>()?;

    Ok(MegaContactSheetReport {
        total_slots,
        skipped_empty_slots,
        page_count: sheets.len(),
        sheets,
    })
}

fn resolve_user_path(workspace_dir: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw.trim());
    if p.is_absolute() {
        p
    } else {
        workspace_dir.join(p)
    }
}

fn clean_path_string(path: &Path) -> String {
    path_to_clean_string(path)
}

fn encode_rgb_png(canvas: &RgbImage, label: &str) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    let encoder = PngEncoder::new(&mut buf);
    encoder
        .write_image(
            canvas.as_raw(),
            canvas.width(),
            canvas.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|err| UibeniError::Codec(format!("{label} PNG encode failed: {err}")))?;
    Ok(buf)
}

fn truncate_label_for_width(text: &str, max_px: u32, scale: u32) -> String {
    let char_w = (6 * scale).max(1);
    let max_chars = (max_px / char_w) as usize;
    if max_chars == 0 {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_string();
    }
    if max_chars <= 2 {
        return chars.into_iter().take(max_chars).collect();
    }
    let mut out: String = chars.into_iter().take(max_chars - 2).collect();
    out.push_str("..");
    out
}

fn pick_slot_candidate(
    store: &AtelierStore,
    slot_id: &str,
    selections: &BTreeMap<String, SelectionRecord>,
    active_by_slot: &BTreeMap<String, Vec<CandidateRecord>>,
) -> Result<Option<(CandidateRecord, String)>> {
    if let Some(sel) = selections.get(slot_id) {
        if let Some(cid) = sel.state.candidate_id() {
            let state_label = match &sel.state {
                SelectionState::Locked { .. } => "locked",
                SelectionState::Staged { .. } => "staged",
                SelectionState::Empty => "empty",
            }
            .to_string();
            if let Some(found) = active_by_slot
                .get(slot_id)
                .and_then(|list| list.iter().find(|c| c.id == cid))
                .cloned()
            {
                return Ok(Some((found, state_label)));
            }
            if let Some(found) = store.get_candidate(cid)? {
                return Ok(Some((found, state_label)));
            }
        }
    }
    if let Some(latest) = active_by_slot.get(slot_id).and_then(|list| list.last()) {
        return Ok(Some((latest.clone(), "latest".to_string())));
    }
    Ok(None)
}

pub fn build_lookbook(workspace_dir: &Path, options: &LookbookOptions) -> Result<LookbookReport> {
    let manifest = load_manifest(workspace_dir)?;
    let plan = resolve_slot_plan(&manifest)?;
    let store = AtelierStore::open_read_only(workspace_dir)?.ok_or_else(|| {
        UibeniError::NotFound("no candidates available to render lookbook".to_string())
    })?;
    let selections = store.list_selections()?;
    let rt_dir = store.runtime_dir();

    let target_ids: Vec<String> = if let Some(ref ids) = options.slot_ids {
        if ids.is_empty() {
            return Err(UibeniError::Manifest(
                "slot_ids must not be empty when specified".to_string(),
            ));
        }
        let mut out = Vec::with_capacity(ids.len());
        let mut seen = BTreeSet::new();
        for id in ids {
            if !seen.insert(id.as_str()) {
                continue;
            }
            if !plan.slots.iter().any(|s| &s.id == id) {
                return Err(UibeniError::NotFound(format!(
                    "slot '{id}' not found in manifest"
                )));
            }
            out.push(id.clone());
        }
        out
    } else {
        let needle = options
            .slot_filter
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        plan.slots
            .iter()
            .filter(|slot| {
                needle
                    .as_ref()
                    .is_none_or(|f| slot.id.to_ascii_lowercase().contains(f))
            })
            .map(|slot| slot.id.clone())
            .collect()
    };

    let active_by_slot = store.list_candidates_for_slots(&target_ids, false)?;

    struct ChosenLookbookSlot {
        slot_id: String,
        candidate: CandidateRecord,
        selection_state: String,
        src_path: PathBuf,
    }

    let mut chosen = Vec::new();
    let mut skipped_empty_slots = Vec::new();
    for slot_id in &target_ids {
        match pick_slot_candidate(&store, slot_id, &selections, &active_by_slot)? {
            Some((candidate, selection_state)) => {
                let src_path = rt_dir.join(&candidate.file_rel_path);
                if !src_path.is_file() {
                    return Err(UibeniError::NotFound(format!(
                        "candidate image missing on disk for slot '{slot_id}': {}",
                        src_path.display()
                    )));
                }
                chosen.push(ChosenLookbookSlot {
                    slot_id: slot_id.clone(),
                    candidate,
                    selection_state,
                    src_path,
                });
            }
            None => skipped_empty_slots.push(slot_id.clone()),
        }
    }

    if chosen.is_empty() {
        return Err(UibeniError::NotFound(
            "none of the requested slots have candidates to render lookbook".to_string(),
        ));
    }

    let decoded_tiles: Vec<RgbImage> = chosen
        .par_iter()
        .map(|item| -> Result<RgbImage> {
            let bytes = fs::read(&item.src_path).map_err(|err| {
                UibeniError::Codec(format!(
                    "failed to read '{}': {err}",
                    item.src_path.display()
                ))
            })?;
            let img = image::load_from_memory(&bytes).map_err(|err| {
                UibeniError::Codec(format!(
                    "failed to decode '{}': {err}",
                    item.src_path.display()
                ))
            })?;
            resize_dynamic_to_rgb_fit(&img, TILE_MAX_SIDE, BG_COLOR, ResizeQuality::High)
        })
        .collect::<Result<Vec<_>>>()?;

    let tile_w = decoded_tiles
        .iter()
        .map(RgbImage::width)
        .max()
        .unwrap_or(256);
    let tile_h = decoded_tiles
        .iter()
        .map(RgbImage::height)
        .max()
        .unwrap_or(256);
    let cell_w = tile_w + BORDER_PX * 2;
    let cell_h = tile_h + BORDER_PX * 2;

    let count = chosen.len();
    let cols = match options.columns {
        Some(c) => c.clamp(1, 16).min((count as u32).max(1)),
        None => match count {
            0..=1 => 1,
            2 => 2,
            3 => 3,
            4 => 2,
            5..=6 => 3,
            _ => 4,
        },
    };
    let rows = (count as u32).div_ceil(cols);

    let canvas_w = (TILE_GUTTER + cols * (cell_w + TILE_GUTTER)).max(480);
    let canvas_h = HEADER_HEIGHT + TILE_GUTTER + rows * (cell_h + TILE_GUTTER);
    let mut canvas = RgbImage::from_pixel(canvas_w, canvas_h, BG_COLOR);

    let header_raw = options
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("LOOKBOOK: {} ({} SLOTS)", manifest.name, count));
    let header_text = truncate_label_for_width(
        &header_raw.to_ascii_uppercase(),
        canvas_w.saturating_sub(TILE_GUTTER * 2),
        2,
    );
    draw_text(&mut canvas, TILE_GUTTER, 12, &header_text, 2, TEXT_WHITE);

    let pill_scale = 2u32;
    let pad_x = 6u32;
    let pad_y = 4u32;
    let max_label_px = tile_w.saturating_sub(12 + pad_x * 2);

    for (index, (item, tile_img)) in chosen.iter().zip(decoded_tiles.iter()).enumerate() {
        let col = (index as u32) % cols;
        let row = (index as u32) / cols;
        let cell_x = TILE_GUTTER + col * (cell_w + TILE_GUTTER);
        let cell_y = HEADER_HEIGHT + TILE_GUTTER + row * (cell_h + TILE_GUTTER);

        let is_selected = matches!(item.selection_state.as_str(), "locked" | "staged");
        let border = if is_selected {
            BORDER_SELECTED
        } else {
            BORDER_NORMAL
        };
        let pill_bg = if is_selected { PILL_SEL_BG } else { PILL_BG };

        fill_rect(&mut canvas, cell_x, cell_y, cell_w, cell_h, border);
        fill_rect(
            &mut canvas,
            cell_x + BORDER_PX,
            cell_y + BORDER_PX,
            tile_w,
            tile_h,
            BG_COLOR,
        );

        let img_x = cell_x + BORDER_PX + (tile_w - tile_img.width()) / 2;
        let img_y = cell_y + BORDER_PX + (tile_h - tile_img.height()) / 2;
        blit_rgb(&mut canvas, tile_img, img_x, img_y);

        let top_label = truncate_label_for_width(&item.slot_id, max_label_px, pill_scale);
        if !top_label.is_empty() {
            let text_w = (top_label.chars().count() as u32) * (6 * pill_scale);
            let text_h = 8 * pill_scale;
            let pill_x = cell_x + BORDER_PX + 6;
            let pill_y = cell_y + BORDER_PX + 6;
            let pill_w = (text_w + pad_x * 2).min(tile_w.saturating_sub(12));
            let pill_h = text_h + pad_y * 2;
            fill_rect(&mut canvas, pill_x, pill_y, pill_w, pill_h, pill_bg);
            draw_text(
                &mut canvas,
                pill_x + pad_x,
                pill_y + pad_y,
                &top_label,
                pill_scale,
                TEXT_WHITE,
            );
        }

        let footer_raw = match item.selection_state.as_str() {
            "locked" => format!("SEED:{} LOCKED", item.candidate.seed),
            "staged" => format!("SEED:{} STAGED", item.candidate.seed),
            _ => format!("SEED:{}", item.candidate.seed),
        };
        let footer_scale = 1u32;
        let footer_pad_x = 5u32;
        let footer_pad_y = 3u32;
        let footer_label = truncate_label_for_width(
            &footer_raw,
            tile_w.saturating_sub(12 + footer_pad_x * 2),
            footer_scale,
        );
        if !footer_label.is_empty() {
            let fw = (footer_label.chars().count() as u32) * (6 * footer_scale);
            let fh = 8 * footer_scale;
            let box_w = (fw + footer_pad_x * 2).min(tile_w.saturating_sub(12));
            let box_h = fh + footer_pad_y * 2;
            let fx = cell_x + BORDER_PX + 6;
            let fy = cell_y + BORDER_PX + tile_h.saturating_sub(box_h + 6);
            fill_rect_alpha(&mut canvas, fx, fy, box_w, box_h, [15, 18, 24, 210]);
            draw_text(
                &mut canvas,
                fx + footer_pad_x,
                fy + footer_pad_y,
                &footer_label,
                footer_scale,
                TEXT_MUTED,
            );
        }
    }

    let out_path = match options
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => resolve_user_path(workspace_dir, raw),
        None => rt_dir
            .join("sheets")
            .join(format!("lookbook_{}.png", now_epoch_ms())),
    };
    let png_bytes = encode_rgb_png(&canvas, "lookbook")?;
    write_atomic(&out_path, &png_bytes)?;

    let mut copied_originals = Vec::new();
    if let Some(raw_copy_dir) = options
        .copy_originals_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let copy_dir = resolve_user_path(workspace_dir, raw_copy_dir);
        fs::create_dir_all(&copy_dir)?;
        for item in &chosen {
            let ext = item
                .src_path
                .extension()
                .and_then(|e| e.to_str())
                .filter(|e| !e.is_empty())
                .unwrap_or("png");
            let dst_path = copy_dir.join(format!("{}.{ext}", item.slot_id));
            if item.src_path != dst_path {
                fs::copy(&item.src_path, &dst_path)?;
            }
            copied_originals.push(LookbookCopiedOriginal {
                slot_id: item.slot_id.clone(),
                candidate_id: item.candidate.id.clone(),
                seed: item.candidate.seed,
                path: clean_path_string(&dst_path),
            });
        }
    }

    let items = chosen
        .into_iter()
        .map(|item| LookbookItemSummary {
            slot_id: item.slot_id,
            candidate_id: item.candidate.id,
            seed: item.candidate.seed,
            selection_state: item.selection_state,
            source_path: clean_path_string(&item.src_path),
        })
        .collect();

    Ok(LookbookReport {
        output_path: clean_path_string(&out_path),
        width: canvas_w,
        height: canvas_h,
        count,
        columns: cols,
        skipped_empty_slots,
        items,
        copied_originals,
    })
}

fn flatten_dynamic_to_rgb(img: &DynamicImage, bg: Rgb<u8>) -> RgbImage {
    match img {
        DynamicImage::ImageRgb8(rgb) => rgb.clone(),
        _ => {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            let bg0 = u16::from(bg.0[0]);
            let bg1 = u16::from(bg.0[1]);
            let bg2 = u16::from(bg.0[2]);
            let mut out = Vec::with_capacity((w as usize) * (h as usize) * 3);
            for px in rgba.as_raw().as_chunks::<4>().0 {
                let a = u16::from(px[3]);
                if a == 255 {
                    out.extend_from_slice(&px[0..3]);
                } else {
                    let inv = 255 - a;
                    out.push(((u16::from(px[0]) * a + bg0 * inv + 127) / 255) as u8);
                    out.push(((u16::from(px[1]) * a + bg1 * inv + 127) / 255) as u8);
                    out.push(((u16::from(px[2]) * a + bg2 * inv + 127) / 255) as u8);
                }
            }
            RgbImage::from_raw(w, h, out).expect("valid RGB buffer size")
        }
    }
}

fn premultiply_rgba(src: &RgbaImage) -> RgbaImage {
    let (w, h) = src.dimensions();
    let mut raw = Vec::with_capacity(src.as_raw().len());
    for px in src.as_raw().as_chunks::<4>().0 {
        let a = u16::from(px[3]);
        if a == 255 {
            raw.extend_from_slice(px);
        } else if a == 0 {
            raw.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            raw.push(((u16::from(px[0]) * a + 127) / 255) as u8);
            raw.push(((u16::from(px[1]) * a + 127) / 255) as u8);
            raw.push(((u16::from(px[2]) * a + 127) / 255) as u8);
            raw.push(px[3]);
        }
    }
    RgbaImage::from_raw(w, h, raw).expect("valid RGBA premul buffer")
}

fn composite_sprite_over_rgb(
    canvas: &mut RgbImage,
    sprite_rgba: &RgbaImage,
    center_x: i32,
    bottom_y: i32,
    target_h: u32,
    max_w: u32,
) -> Result<()> {
    let (sw, sh) = sprite_rgba.dimensions();
    if sw == 0 || sh == 0 || target_h == 0 || max_w == 0 {
        return Ok(());
    }
    let scale_h = f64::from(target_h) / f64::from(sh);
    let scale_w = f64::from(max_w) / f64::from(sw);
    let scale = scale_h.min(scale_w);
    let dst_w = ((f64::from(sw) * scale).round() as u32).max(1);
    let dst_h = ((f64::from(sh) * scale).round() as u32).max(1);

    let premul = premultiply_rgba(sprite_rgba);
    let resized = resize_rgba_fast(&premul, dst_w, dst_h, ResizeQuality::High)?;

    let x0 = center_x - (dst_w as i32) / 2;
    let y0 = bottom_y - (dst_h as i32);
    let cw = canvas.width() as i32;
    let ch = canvas.height() as i32;

    let start_dx = x0.max(0);
    let end_dx = (x0 + dst_w as i32).min(cw);
    let start_dy = y0.max(0);
    let end_dy = (y0 + dst_h as i32).min(ch);
    if start_dx >= end_dx || start_dy >= end_dy {
        return Ok(());
    }

    let dst_stride = (canvas.width() as usize) * 3;
    let src_stride = (dst_w as usize) * 4;
    let dst_raw = canvas.as_mut();
    let src_raw = resized.as_raw();

    for dy in start_dy..end_dy {
        let sy = (dy - y0) as usize;
        let dst_row = (dy as usize) * dst_stride;
        let src_row = sy * src_stride;
        for dx in start_dx..end_dx {
            let sx = (dx - x0) as usize;
            let s_idx = src_row + sx * 4;
            let a = u16::from(src_raw[s_idx + 3]);
            if a == 0 {
                continue;
            }
            let d_idx = dst_row + (dx as usize) * 3;
            if a == 255 {
                dst_raw[d_idx] = src_raw[s_idx];
                dst_raw[d_idx + 1] = src_raw[s_idx + 1];
                dst_raw[d_idx + 2] = src_raw[s_idx + 2];
            } else {
                let pr = u16::from(src_raw[s_idx]).min(a);
                let pg = u16::from(src_raw[s_idx + 1]).min(a);
                let pb = u16::from(src_raw[s_idx + 2]).min(a);
                let inv = 255 - a;
                dst_raw[d_idx] =
                    (pr + (u16::from(dst_raw[d_idx]) * inv + 127) / 255).min(255) as u8;
                dst_raw[d_idx + 1] =
                    (pg + (u16::from(dst_raw[d_idx + 1]) * inv + 127) / 255).min(255) as u8;
                dst_raw[d_idx + 2] =
                    (pb + (u16::from(dst_raw[d_idx + 2]) * inv + 127) / 255).min(255) as u8;
            }
        }
    }
    Ok(())
}

fn draw_vn_dialogue_bar(frame: &mut RgbImage) {
    let (fw, fh) = frame.dimensions();
    if fw == 0 || fh == 0 {
        return;
    }
    let bar_h = ((f64::from(fh) * 0.18).round() as u32).clamp(1, fh);
    let bar_y = fh.saturating_sub(bar_h);
    fill_rect_alpha(frame, 0, bar_y, fw, bar_h, [16, 18, 28, 195]);
    fill_rect_alpha(frame, 0, bar_y, fw, 2.min(bar_h), [148, 163, 184, 110]);
}

pub fn build_stage_preview(
    workspace_dir: &Path,
    options: &StagePreviewOptions,
) -> Result<StagePreviewReport> {
    let raw_bg = options.bg_path.trim();
    if raw_bg.is_empty() {
        return Err(UibeniError::Manifest(
            "stage_preview requires non-empty 'bg_path'".to_string(),
        ));
    }
    let bg_abs = resolve_user_path(workspace_dir, raw_bg);
    if !bg_abs.is_file() {
        return Err(UibeniError::NotFound(format!(
            "background image not found: {}",
            bg_abs.display()
        )));
    }
    let bg_bytes = fs::read(&bg_abs).map_err(|err| {
        UibeniError::Codec(format!("failed to read '{}': {err}", bg_abs.display()))
    })?;
    let bg_dyn = image::load_from_memory(&bg_bytes).map_err(|err| {
        UibeniError::Codec(format!("failed to decode '{}': {err}", bg_abs.display()))
    })?;
    let bg_rgb = flatten_dynamic_to_rgb(&bg_dyn, BG_COLOR);

    let mode = options
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ensemble")
        .to_ascii_lowercase();
    if mode != "ensemble" && mode != "grid" {
        return Err(UibeniError::Manifest(format!(
            "unsupported stage_preview mode '{mode}' (expected 'ensemble' or 'grid')"
        )));
    }
    let show_dialogue_bar = options.dialogue_bar.unwrap_or(mode == "grid");

    let mut sprite_entries: Vec<(PathBuf, String)> = Vec::new();
    if let Some(ref slot_ids) = options.slot_ids {
        if !slot_ids.is_empty() {
            let store = AtelierStore::open_read_only(workspace_dir)?.ok_or_else(|| {
                UibeniError::NotFound(
                    "workspace has no candidates database for stage_preview slot_ids".to_string(),
                )
            })?;
            let selections = store.list_selections()?;
            let active_by_slot = store.list_candidates_for_slots(slot_ids, false)?;
            let rt_dir = store.runtime_dir();
            for slot_id in slot_ids {
                let Some((cand, _)) =
                    pick_slot_candidate(&store, slot_id, &selections, &active_by_slot)?
                else {
                    return Err(UibeniError::NotFound(format!(
                        "slot '{slot_id}' has no candidate for stage_preview"
                    )));
                };
                let full_path = rt_dir.join(&cand.file_rel_path);
                if !full_path.is_file() {
                    return Err(UibeniError::NotFound(format!(
                        "candidate image missing on disk for slot '{slot_id}': {}",
                        full_path.display()
                    )));
                }
                sprite_entries.push((full_path, slot_id.clone()));
            }
        }
    }

    if let Some(ref paths) = options.sprite_paths {
        for raw in paths {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let abs = resolve_user_path(workspace_dir, trimmed);
            if !abs.is_file() {
                return Err(UibeniError::NotFound(format!(
                    "sprite image not found: {}",
                    abs.display()
                )));
            }
            let default_label = abs
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("sprite")
                .to_string();
            sprite_entries.push((abs, default_label));
        }
    }

    if sprite_entries.is_empty() {
        return Err(UibeniError::Manifest(
            "stage_preview requires at least one sprite via 'slot_ids' or 'sprite_paths'"
                .to_string(),
        ));
    }

    if let Some(ref custom_labels) = options.labels {
        for (idx, (_, label)) in sprite_entries.iter_mut().enumerate() {
            if let Some(custom) = custom_labels.get(idx) {
                let trimmed = custom.trim();
                if !trimmed.is_empty() {
                    *label = trimmed.to_string();
                }
            }
        }
    }

    let decoded_sprites: Vec<RgbaImage> = sprite_entries
        .par_iter()
        .map(|(path, _)| -> Result<RgbaImage> {
            let bytes = fs::read(path).map_err(|err| {
                UibeniError::Codec(format!("failed to read '{}': {err}", path.display()))
            })?;
            let img = image::load_from_memory(&bytes).map_err(|err| {
                UibeniError::Codec(format!("failed to decode '{}': {err}", path.display()))
            })?;
            Ok(img.to_rgba8())
        })
        .collect::<Result<Vec<_>>>()?;

    let labels: Vec<String> = sprite_entries.into_iter().map(|(_, l)| l).collect();
    let count = decoded_sprites.len();

    let canvas = if mode == "ensemble" {
        let mut stage = bg_rgb;
        let (bg_w, bg_h) = stage.dimensions();
        let target_h = ((f64::from(bg_h) * 0.85).round() as u32).max(1);
        for (idx, sprite) in decoded_sprites.iter().enumerate() {
            let center_x =
                (((idx as f64 + 1.0) / (count as f64 + 1.0)) * f64::from(bg_w)).round() as i32;
            composite_sprite_over_rgb(&mut stage, sprite, center_x, bg_h as i32, target_h, bg_w)?;
        }
        if show_dialogue_bar {
            draw_vn_dialogue_bar(&mut stage);
        }
        stage
    } else {
        let (bg_w, bg_h) = bg_rgb.dimensions();
        let (frame_w, frame_h) = fit_dimensions(bg_w, bg_h, STAGE_GRID_FRAME_MAX_SIDE);
        let bg_frame = resize_rgb_fast(&bg_rgb, frame_w, frame_h, ResizeQuality::High)?;
        let target_h = ((f64::from(frame_h) * 0.85).round() as u32).max(1);

        let frames: Vec<RgbImage> = decoded_sprites
            .par_iter()
            .map(|sprite| -> Result<RgbImage> {
                let mut frame = bg_frame.clone();
                composite_sprite_over_rgb(
                    &mut frame,
                    sprite,
                    (frame_w / 2) as i32,
                    frame_h as i32,
                    target_h,
                    frame_w,
                )?;
                if show_dialogue_bar {
                    draw_vn_dialogue_bar(&mut frame);
                }
                Ok(frame)
            })
            .collect::<Result<Vec<_>>>()?;

        let cols = match options.columns {
            Some(c) => c.clamp(1, 8).min((count as u32).max(1)),
            None => {
                if count <= 1 {
                    1
                } else {
                    2
                }
            }
        };
        let rows = (count as u32).div_ceil(cols);

        let cell_w = frame_w + STAGE_BORDER_PX * 2;
        let cell_h = STAGE_BANNER_HEIGHT + frame_h + STAGE_BORDER_PX * 2;
        let header_h = options
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|_| HEADER_HEIGHT)
            .unwrap_or(0);

        let canvas_w = TILE_GUTTER + cols * (cell_w + TILE_GUTTER);
        let canvas_h = header_h + TILE_GUTTER + rows * (cell_h + TILE_GUTTER);
        let mut grid = RgbImage::from_pixel(canvas_w, canvas_h, BG_COLOR);

        if let Some(title) = options
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let header_text = truncate_label_for_width(
                &title.to_ascii_uppercase(),
                canvas_w.saturating_sub(TILE_GUTTER * 2),
                2,
            );
            draw_text(&mut grid, TILE_GUTTER, 12, &header_text, 2, TEXT_WHITE);
        }

        for (idx, (frame, label)) in frames.iter().zip(labels.iter()).enumerate() {
            let col = (idx as u32) % cols;
            let row = (idx as u32) / cols;
            let cell_x = TILE_GUTTER + col * (cell_w + TILE_GUTTER);
            let cell_y = header_h + TILE_GUTTER + row * (cell_h + TILE_GUTTER);

            fill_rect(&mut grid, cell_x, cell_y, cell_w, cell_h, BORDER_NORMAL);
            let inner_x = cell_x + STAGE_BORDER_PX;
            let inner_y = cell_y + STAGE_BORDER_PX;

            fill_rect(
                &mut grid,
                inner_x,
                inner_y,
                frame_w,
                STAGE_BANNER_HEIGHT,
                ROW_HEADER_BG,
            );

            let idx_tag = format!("#{}", idx + 1);
            let tag_w = (idx_tag.len() as u32) * 12;
            let avail_for_label = frame_w.saturating_sub(24 + tag_w);
            let banner_label = truncate_label_for_width(label, avail_for_label, 2);
            draw_text(
                &mut grid,
                inner_x + 10,
                inner_y + 10,
                &banner_label,
                2,
                TEXT_WHITE,
            );
            if frame_w > tag_w + 20 {
                draw_text(
                    &mut grid,
                    inner_x + frame_w - tag_w - 10,
                    inner_y + 10,
                    &idx_tag,
                    2,
                    TEXT_MUTED,
                );
            }

            blit_rgb(&mut grid, frame, inner_x, inner_y + STAGE_BANNER_HEIGHT);
        }

        grid
    };

    let (width, height) = canvas.dimensions();
    let out_path = match options
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => resolve_user_path(workspace_dir, raw),
        None => runtime_dir(workspace_dir)
            .join("sheets")
            .join(format!("stage_preview_{mode}_{}.png", now_epoch_ms())),
    };
    let png_bytes = encode_rgb_png(&canvas, "stage_preview")?;
    write_atomic(&out_path, &png_bytes)?;

    Ok(StagePreviewReport {
        output_path: clean_path_string(&out_path),
        width,
        height,
        mode,
        count,
        dialogue_bar: show_dialogue_bar,
        labels,
    })
}

fn load_tile_rgb(
    src_path: &Path,
    sha256_opt: Option<&str>,
    runtime_dir: &Path,
    max_side: u32,
    inspect_roi: Option<&CropRect>,
) -> Result<RgbImage> {
    if inspect_roi.is_none() && max_side <= THUMB_MAX_SIDE {
        if let Some(sha) = sha256_opt {
            if let Ok(thumb_path) = ensure_thumbnail_from_file(runtime_dir, sha, src_path) {
                if let Ok(bytes) = fs::read(&thumb_path) {
                    if let Ok(img) = image::load_from_memory(&bytes) {
                        return resize_dynamic_to_rgb_fit(
                            &img,
                            max_side,
                            BG_COLOR,
                            ResizeQuality::Fast,
                        );
                    }
                }
            }
        }
    }

    let bytes = fs::read(src_path).map_err(|err| {
        UibeniError::Codec(format!("failed to read '{}': {err}", src_path.display()))
    })?;
    let img = image::load_from_memory(&bytes).map_err(|err| {
        UibeniError::Codec(format!("failed to decode '{}': {err}", src_path.display()))
    })?;
    let mut tile = resize_dynamic_to_rgb_fit(&img, max_side, BG_COLOR, ResizeQuality::Fast)?;

    if let Some(roi) = inspect_roi {
        let (src_w, src_h) = img.dimensions();
        let rx = ((roi.x * f64::from(src_w)).floor() as u32).min(src_w.saturating_sub(1));
        let ry = ((roi.y * f64::from(src_h)).floor() as u32).min(src_h.saturating_sub(1));
        let rw = ((roi.w * f64::from(src_w)).round() as u32).clamp(1, src_w.saturating_sub(rx));
        let rh = ((roi.h * f64::from(src_h)).round() as u32).clamp(1, src_h.saturating_sub(ry));
        let cropped_rgb = crop_imm(&img, rx, ry, rw, rh).to_image();
        let cropped_dyn = image::DynamicImage::ImageRgba8(cropped_rgb);
        let inset_max = ((tile.width().min(tile.height())) * 42 / 100).max(48);
        let inset =
            resize_dynamic_to_rgb_fit(&cropped_dyn, inset_max, BG_COLOR, ResizeQuality::High)
                .or_else(|_| resize_rgb_fast(&tile, inset_max, inset_max, ResizeQuality::Fast))?;
        let bw = 2u32;
        let box_w = inset.width() + bw * 2;
        let box_h = inset.height() + bw * 2;
        if tile.width() > box_w + 8 && tile.height() > box_h + 8 {
            let ix = tile.width() - box_w - 6;
            let iy = tile.height() - box_h - 6;
            fill_rect(&mut tile, ix, iy, box_w, box_h, BORDER_LOUPE);
            blit_rgb(&mut tile, &inset, ix + bw, iy + bw);
        }
    }

    Ok(tile)
}

fn fill_rect(canvas: &mut RgbImage, x0: u32, y0: u32, w: u32, h: u32, color: Rgb<u8>) {
    let cw = canvas.width();
    let ch = canvas.height();
    if x0 >= cw || y0 >= ch || w == 0 || h == 0 {
        return;
    }
    let max_x = (x0 + w).min(cw);
    let max_y = (y0 + h).min(ch);
    let span_px = (max_x - x0) as usize;
    let stride = (cw as usize) * 3;
    let raw = canvas.as_mut();
    let c = color.0;

    if span_px <= 16 {
        for y in y0..max_y {
            let mut pos = (y as usize) * stride + (x0 as usize) * 3;
            for _ in 0..span_px {
                raw[pos] = c[0];
                raw[pos + 1] = c[1];
                raw[pos + 2] = c[2];
                pos += 3;
            }
        }
        return;
    }

    let first_start = (y0 as usize) * stride + (x0 as usize) * 3;
    let row_len = span_px * 3;
    for chunk in raw[first_start..first_start + row_len]
        .as_chunks_mut::<3>()
        .0
    {
        chunk.copy_from_slice(&c);
    }
    for y in (y0 + 1)..max_y {
        let dst_start = (y as usize) * stride + (x0 as usize) * 3;
        raw.copy_within(first_start..first_start + row_len, dst_start);
    }
}

fn fill_rect_alpha(canvas: &mut RgbImage, x0: u32, y0: u32, w: u32, h: u32, color: [u8; 4]) {
    let cw = canvas.width();
    let ch = canvas.height();
    if x0 >= cw || y0 >= ch || w == 0 || h == 0 || color[3] == 0 {
        return;
    }
    if color[3] == 255 {
        fill_rect(canvas, x0, y0, w, h, Rgb([color[0], color[1], color[2]]));
        return;
    }
    let max_x = (x0 + w).min(cw);
    let max_y = (y0 + h).min(ch);
    let stride = (cw as usize) * 3;
    let raw = canvas.as_mut();
    let a = u16::from(color[3]);
    let inv = 255 - a;
    let sr = u16::from(color[0]) * a;
    let sg = u16::from(color[1]) * a;
    let sb = u16::from(color[2]) * a;

    for y in y0..max_y {
        let mut pos = (y as usize) * stride + (x0 as usize) * 3;
        for _ in x0..max_x {
            raw[pos] = ((sr + u16::from(raw[pos]) * inv + 127) / 255) as u8;
            raw[pos + 1] = ((sg + u16::from(raw[pos + 1]) * inv + 127) / 255) as u8;
            raw[pos + 2] = ((sb + u16::from(raw[pos + 2]) * inv + 127) / 255) as u8;
            pos += 3;
        }
    }
}

fn blit_rgb(canvas: &mut RgbImage, src: &RgbImage, x0: u32, y0: u32) {
    let cw = canvas.width();
    let ch = canvas.height();
    let sw = src.width();
    let sh = src.height();
    if x0 >= cw || y0 >= ch || sw == 0 || sh == 0 {
        return;
    }
    let copy_w = sw.min(cw - x0) as usize;
    let copy_h = sh.min(ch - y0) as usize;
    let dst_stride = (cw as usize) * 3;
    let src_stride = (sw as usize) * 3;
    let row_bytes = copy_w * 3;
    let dst_raw = canvas.as_mut();
    let src_raw = src.as_raw();
    for y in 0..copy_h {
        let d_start = ((y0 as usize) + y) * dst_stride + (x0 as usize) * 3;
        let s_start = y * src_stride;
        dst_raw[d_start..d_start + row_bytes]
            .copy_from_slice(&src_raw[s_start..s_start + row_bytes]);
    }
}

fn draw_text(canvas: &mut RgbImage, x0: u32, y0: u32, text: &str, scale: u32, color: Rgb<u8>) {
    let mut cursor_x = x0;
    for ch in text.chars() {
        let glyph = glyph_5x7(ch.to_ascii_uppercase());
        for (row_idx, bits) in glyph.iter().enumerate() {
            for col_idx in 0..5u32 {
                if (bits & (1 << (4 - col_idx))) != 0 {
                    fill_rect(
                        canvas,
                        cursor_x + col_idx * scale,
                        y0 + (row_idx as u32) * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
        cursor_x += 6 * scale;
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110,
        ],
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '#' => [
            0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010,
        ],
        '-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        '_' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111,
        ],
        ':' => [
            0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000,
        ],
        '.' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100,
        ],
        '/' => [
            0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000,
        ],
        '?' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b00100, 0b00000, 0b00100,
        ],
        '[' => [
            0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110,
        ],
        ']' => [
            0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110,
        ],
        '(' => [
            0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010,
        ],
        ')' => [
            0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000,
        ],
        '|' => [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        '+' => [
            0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000,
        ],
        '=' => [
            0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000,
        ],
        ',' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000,
        ],
        '!' => [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100,
        ],
        '@' => [
            0b01110, 0b10001, 0b10111, 0b10101, 0b10111, 0b10000, 0b01110,
        ],
        '%' => [
            0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011,
        ],
        '&' => [
            0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101,
        ],
        '*' => [
            0b00000, 0b10101, 0b01110, 0b11111, 0b01110, 0b10101, 0b00000,
        ],
        _ => [0b00000; 7],
    }
}
