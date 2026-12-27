use crate::{
    comfyui::sha256_hex,
    error::{Result, UibeniError},
    imgops::{
        compute_dhash64_rgb, compute_sharpness_rgb, dhash_distance, ensure_thumbnail_from_file,
        resize_dynamic_to_rgb_fit, ResizeQuality, SHEET_BG_COLOR, THUMB_MAX_SIDE,
    },
    manifest::{load_manifest, SelectionState},
    paths::clean_display_path,
    planner::{resolve_slot_plan, ResolvedSlot},
    profile::resolve_review_inputs,
    store::{runtime_dir, AtelierStore, CandidateRecord, SelectionRecord},
    write_atomic,
};
use image::{Rgb, RgbImage};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

const TILE_MAX_SIDE: u32 = 512;
const MEGA_TILE_MAX_SIDE: u32 = 360;
const TILE_GUTTER: u32 = 12;
const HEADER_HEIGHT: u32 = 40;
const MEGA_ROW_HEADER_HEIGHT: u32 = 32;
const MEGA_ROW_GAP: u32 = 16;
const MEGA_MAX_COLS: u32 = 8;
const WEBP_SAFE_MAX_HEIGHT: u32 = 15_500;
const BORDER_PX: u32 = 4;

const ROW_HEADER_BG: Rgb<u8> = Rgb([26, 29, 36]);
const BORDER_REF: Rgb<u8> = Rgb([229, 169, 59]);
const BORDER_SELECTED: Rgb<u8> = Rgb([46, 182, 125]);
const BORDER_INGEST: Rgb<u8> = Rgb([56, 189, 248]);
const BORDER_NORMAL: Rgb<u8> = Rgb([52, 57, 68]);
const PILL_BG: Rgb<u8> = Rgb([15, 18, 24]);
const PILL_REF_BG: Rgb<u8> = Rgb([168, 92, 16]);
const PILL_SEL_BG: Rgb<u8> = Rgb([22, 128, 84]);
const PILL_INGEST_BG: Rgb<u8> = Rgb([12, 74, 110]);
const PILL_WARN_BG: Rgb<u8> = Rgb([154, 52, 18]);
const TEXT_WHITE: Rgb<u8> = Rgb([244, 246, 248]);
const TEXT_MUTED: Rgb<u8> = Rgb([155, 161, 174]);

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

struct SlotRowPlan<'a> {
    slot_id: String,
    is_anchor: bool,
    selection: SelectionRecord,
    ref_source: Option<String>,
    ref_path: Option<PathBuf>,
    ref_cached_dhash: Option<u64>,
    candidates: Vec<(&'a CandidateRecord, String)>,
}

// Active badges must match the transaction's created_at ASC, id ASC order.
// Studio and unreject number only recoverable rejects, newest first.
pub(crate) fn numbered_candidates<'a>(
    runtime_dir: &Path,
    candidates: &'a [CandidateRecord],
) -> Vec<(&'a CandidateRecord, String)> {
    let mut entries = Vec::with_capacity(candidates.len());
    let mut rejected = Vec::new();
    for cand in candidates {
        if cand.rejected {
            rejected.push(cand);
        } else {
            entries.push((cand, format!("#{}", entries.len() + 1)));
        }
    }
    rejected.sort_unstable_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut visible = 0;
    for cand in rejected {
        let badge = if runtime_dir.join(&cand.file_rel_path).is_file() {
            visible += 1;
            format!("X{visible}")
        } else {
            "X-".into()
        };
        entries.push((cand, badge));
    }
    entries
}

fn text_glyph_width(text: &str, scale: u32) -> u32 {
    (text.chars().count() as u32) * (6 * scale)
}

fn plan_slot_row<'a>(
    runtime_dir: &Path,
    slot: &ResolvedSlot,
    selections: &BTreeMap<String, SelectionRecord>,
    all_candidates: &'a BTreeMap<String, Vec<CandidateRecord>>,
    static_ref: Option<&PathBuf>,
) -> Option<SlotRowPlan<'a>> {
    let candidates = numbered_candidates(runtime_dir, all_candidates.get(&slot.id)?);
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

    if let Some(image) = static_ref.filter(|_| ref_path.is_none()) {
        ref_source = Some(
            image
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("ref")
                .to_string(),
        );
        ref_path = Some(image.clone());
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

// A failed tile keeps its position. A cached thumbnail cannot stand in for a
// missing original, and one broken file must not hide the rest of the sheet.
fn preview_tile(
    path: &Path,
    sha: Option<&str>,
    runtime_dir: &Path,
    max_side: u32,
) -> (RgbImage, Option<&'static str>) {
    let warning = if path.is_file() {
        if let Ok(image) = load_tile_rgb(path, sha, runtime_dir, max_side) {
            return (image, None);
        }
        "UNREADABLE"
    } else {
        "MISSING"
    };
    let mut image = RgbImage::from_pixel(256, 192, SHEET_BG_COLOR);
    draw_text(&mut image, 24, 80, warning, 3, TEXT_WHITE);
    (image, Some(warning))
}

fn materialize_slot_rows_parallel(
    runtime_dir: &Path,
    row_plans: Vec<SlotRowPlan<'_>>,
    max_side: u32,
) -> Vec<PreparedSlotRow> {
    let mut unique_refs: Vec<(PathBuf, Option<u64>)> = Vec::new();
    for rp in &row_plans {
        if let Some(ref p) = rp.ref_path {
            if !unique_refs.iter().any(|(u, _)| u == p) {
                unique_refs.push((p.clone(), rp.ref_cached_dhash));
            }
        }
    }

    let decoded_refs: HashMap<_, _> = unique_refs
        .into_par_iter()
        .map(|(path, cached_dh)| {
            let (img, warning) = preview_tile(&path, None, runtime_dir, max_side);
            let dhash = warning
                .is_none()
                .then(|| cached_dh.unwrap_or_else(|| compute_dhash64_rgb(&img)));
            (path, (Arc::new(img), dhash, warning))
        })
        .collect();

    row_plans
        .into_par_iter()
        .map(|mut rp| {
            let selection_state = match &rp.selection.state {
                SelectionState::Empty => "empty",
                SelectionState::Staged { .. } => "staged",
                SelectionState::Locked { .. } => "locked",
            }
            .to_string();

            let mut tiles = Vec::with_capacity(rp.candidates.len() + 1);
            let mut ref_dhash: Option<u64> = rp.ref_cached_dhash;

            if let Some(ref p) = rp.ref_path {
                if let Some((ref_img, dh, warning)) = decoded_refs.get(p) {
                    ref_dhash = *dh;
                    if let (Some(source), Some(reason)) = (&mut rp.ref_source, warning) {
                        source.push_str(&format!(" [{reason}]"));
                    }
                    tiles.push(SheetTile {
                        label: "REF".to_string(),
                        hint_label: warning.map(str::to_owned),
                        border: BORDER_REF,
                        pill_bg: PILL_REF_BG,
                        image: Arc::clone(ref_img),
                    });
                }
            }

            let cand_results: Vec<(SheetTile, ContactSheetCandidateEntry)> = rp
                .candidates
                .into_par_iter()
                .map(|(cand, badge)| {
                    let full_path = runtime_dir.join(&cand.file_rel_path);
                    let (img, warning) =
                        preview_tile(&full_path, Some(&cand.sha256), runtime_dir, max_side);
                    let mut quality_hints = Vec::new();
                    if let Some(reason) = warning {
                        quality_hints.push(reason.to_owned());
                    } else if !rp.is_anchor {
                        if let Some(rdh) = ref_dhash {
                            let cdh = cand.dhash.unwrap_or_else(|| compute_dhash64_rgb(&img));
                            if dhash_distance(rdh, cdh) <= 2 {
                                quality_hints.push("SAME?".to_string());
                            }
                        }
                    }
                    if warning.is_none() && cand.width >= 128 && cand.height >= 128 {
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
                        format!("{badge} EDIT")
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
                    (tile, entry)
                })
                .collect();

            let mut entries = Vec::with_capacity(cand_results.len());
            for (tile, entry) in cand_results {
                tiles.push(tile);
                entries.push(entry);
            }

            PreparedSlotRow {
                slot_id: rp.slot_id,
                selection_state,
                has_ref: rp.ref_source.is_some(),
                ref_source: rp.ref_source,
                tiles,
                entries,
            }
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
        SHEET_BG_COLOR,
    );

    let img_x = cell_x + BORDER_PX + (tile_w - tile.image.width()) / 2;
    let img_y = cell_y + BORDER_PX + (tile_h - tile.image.height()) / 2;
    blit_rgb(canvas, &tile.image, img_x, img_y);

    let text_w = text_glyph_width(&tile.label, pill_scale);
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
        let hw = text_glyph_width(hint, hs);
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

// A subsequent review must not overwrite the image associated with an earlier
// badge map. Identical renders share one disposable file until the next GC.
fn save_sheet(runtime_dir: &Path, bytes: &[u8]) -> Result<String> {
    let digest = sha256_hex(bytes);
    let path = runtime_dir
        .join("sheets")
        .join(format!("sheet_{digest}.webp"));
    if fs::read(&path).ok().as_deref() != Some(bytes) {
        write_atomic(&path, bytes)?;
    }
    Ok(clean_display_path(&path))
}

fn prepare_sheet_rows(
    workspace_dir: &Path,
    slot_ids: &[String],
    include_rejected: bool,
    max_side: u32,
) -> Result<(Vec<PreparedSlotRow>, Vec<String>)> {
    if slot_ids.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let manifest = load_manifest(workspace_dir)?;
    let mut plan = resolve_slot_plan(&manifest)?;
    let static_refs = resolve_review_inputs(workspace_dir, &manifest, &mut plan, slot_ids);
    let by_id: HashMap<_, _> = plan.slots.iter().map(|slot| (&slot.id, slot)).collect();
    let mut needed_slots = Vec::with_capacity(slot_ids.len() * 2);
    for id in slot_ids {
        let slot = by_id
            .get(id)
            .ok_or_else(|| UibeniError::NotFound(format!("slot '{id}' not found in manifest")))?;
        needed_slots.push(id.clone());
        needed_slots.extend(slot.depends_on.iter().cloned());
    }
    let Some(store) = AtelierStore::open_read_only(workspace_dir)? else {
        return Ok((Vec::new(), slot_ids.to_vec()));
    };
    let (selections, scoped_candidates) = {
        let _read = store.begin_read_snapshot()?;
        (
            store.list_selections()?,
            store.list_candidates_for_slots(&needed_slots, include_rejected)?,
        )
    };
    let rt_dir = store.runtime_dir();
    let mut rows = Vec::with_capacity(slot_ids.len());
    let mut skipped = Vec::new();
    for id in slot_ids {
        match plan_slot_row(
            &rt_dir,
            by_id[id],
            &selections,
            &scoped_candidates,
            static_refs.get(id),
        ) {
            Some(row) => rows.push(row),
            None => skipped.push(id.clone()),
        }
    }
    Ok((
        materialize_slot_rows_parallel(&rt_dir, rows, max_side),
        skipped,
    ))
}

pub fn build_contact_sheet(
    workspace_dir: &Path,
    slot_id: &str,
    include_rejected: bool,
) -> Result<ContactSheetReport> {
    let (mut rows, _) = prepare_sheet_rows(
        workspace_dir,
        &[slot_id.to_owned()],
        include_rejected,
        TILE_MAX_SIDE,
    )?;
    let prepared = rows.pop().ok_or_else(|| {
        UibeniError::NotFound(format!(
            "slot '{slot_id}' has no candidates to render in contact sheet"
        ))
    })?;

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
    let mut canvas = RgbImage::from_pixel(canvas_w, canvas_h, SHEET_BG_COLOR);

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

    Ok(ContactSheetReport {
        slot_id: slot_id.to_string(),
        sheet_path: save_sheet(&runtime_dir(workspace_dir), &encoded)?,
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
    max_slots_per_sheet: usize,
    include_rejected: bool,
) -> Result<MegaContactSheetReport> {
    let report = build_mega_contact_sheet_page(
        workspace_dir,
        slot_ids,
        max_slots_per_sheet,
        include_rejected,
    )?;
    if report.total_slots == 0 {
        return Err(UibeniError::NotFound(
            "none of the requested slots have candidates to render in mega contact sheet"
                .to_string(),
        ));
    }
    Ok(report)
}

// Empty pages still carry skipped IDs so a caller can continue through a
// fixed slot list while some slots are waiting for their first candidates.
pub(crate) fn build_mega_contact_sheet_page(
    workspace_dir: &Path,
    slot_ids: &[String],
    max_slots_per_sheet: usize,
    include_rejected: bool,
) -> Result<MegaContactSheetReport> {
    let (prepared_rows, skipped_empty_slots) = prepare_sheet_rows(
        workspace_dir,
        slot_ids,
        include_rejected,
        MEGA_TILE_MAX_SIDE,
    )?;
    let rt_dir = runtime_dir(workspace_dir);
    let per_sheet = max_slots_per_sheet.clamp(1, 64);
    let total_slots = prepared_rows.len();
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

            let mut canvas = RgbImage::from_pixel(canvas_w, canvas_h, SHEET_BG_COLOR);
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
                    let hint_w = text_glyph_width(&ref_hint, 2);
                    let title_end = TILE_GUTTER + 10 + text_glyph_width(&row_title, 2) + 24;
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
            Ok(MegaSheetPage {
                page: page_idx + 1,
                total_pages,
                sheet_path: save_sheet(&rt_dir, &encoded)?,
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

fn load_tile_rgb(
    src_path: &Path,
    sha256_opt: Option<&str>,
    runtime_dir: &Path,
    max_side: u32,
) -> Result<RgbImage> {
    if max_side <= THUMB_MAX_SIDE {
        if let Some(sha) = sha256_opt {
            if let Ok(thumb_path) = ensure_thumbnail_from_file(runtime_dir, sha, src_path) {
                if let Ok(bytes) = fs::read(&thumb_path) {
                    if let Ok(img) = image::load_from_memory(&bytes) {
                        return resize_dynamic_to_rgb_fit(
                            &img,
                            max_side,
                            SHEET_BG_COLOR,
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
    resize_dynamic_to_rgb_fit(&img, max_side, SHEET_BG_COLOR, ResizeQuality::Fast)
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
        ' ' => [0; 7],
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
        _ => [
            0b00000, 0b00100, 0b01010, 0b10001, 0b01010, 0b00100, 0b00000,
        ],
    }
}
