use crate::{
    comfyui::sha256_hex,
    error::{Result, UibeniError},
    manifest::{load_manifest, SelectionState, StudioManifest},
    planner::{resolve_slot_plan, ResolvedSlot},
    profile::{first_profile_static_ref_image, load_profile, resolve_slot_profile_path},
    store::AtelierStore,
    write_atomic,
};
use image::{imageops::FilterType, GenericImageView, Rgb, RgbImage};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

const TILE_MAX_SIDE: u32 = 512;
const MEGA_TILE_MAX_SIDE: u32 = 360;
const TILE_GUTTER: u32 = 12;
const HEADER_HEIGHT: u32 = 40;
const MEGA_ROW_HEADER_HEIGHT: u32 = 32;
const MEGA_ROW_GAP: u32 = 16;
const MEGA_MAX_COLS: u32 = 5;
const BORDER_PX: u32 = 4;

const BG_COLOR: Rgb<u8> = Rgb([20, 23, 31]);
const ROW_HEADER_BG: Rgb<u8> = Rgb([30, 41, 59]);
const BORDER_REF: Rgb<u8> = Rgb([245, 158, 11]);
const BORDER_SELECTED: Rgb<u8> = Rgb([34, 197, 94]);
const BORDER_INGEST: Rgb<u8> = Rgb([56, 189, 248]);
const BORDER_NORMAL: Rgb<u8> = Rgb([51, 65, 85]);
const PILL_BG: Rgb<u8> = Rgb([15, 23, 42]);
const PILL_REF_BG: Rgb<u8> = Rgb([180, 83, 9]);
const PILL_SEL_BG: Rgb<u8> = Rgb([21, 128, 61]);
const PILL_INGEST_BG: Rgb<u8> = Rgb([12, 74, 110]);
const TEXT_WHITE: Rgb<u8> = Rgb([248, 250, 252]);
const TEXT_MUTED: Rgb<u8> = Rgb([148, 163, 184]);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContactSheetCandidateEntry {
    pub badge: String,
    pub candidate_id: String,
    pub seed: u64,
    pub width: u32,
    pub height: u32,
    pub selected_state: String,
    pub rejected: bool,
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
    border: Rgb<u8>,
    pill_bg: Rgb<u8>,
    image: RgbImage,
}

struct PreparedSlotRow {
    slot_id: String,
    selection_state: String,
    has_ref: bool,
    ref_source: Option<String>,
    tiles: Vec<SheetTile>,
    entries: Vec<ContactSheetCandidateEntry>,
}

fn prepare_slot_row(
    workspace_dir: &Path,
    manifest: &StudioManifest,
    store: &AtelierStore,
    slot: &ResolvedSlot,
    include_rejected: bool,
    max_side: u32,
) -> Result<Option<PreparedSlotRow>> {
    let candidates = store.list_candidates(&slot.id, include_rejected)?;
    if candidates.is_empty() {
        return Ok(None);
    }

    let selection = store.get_selection(&slot.id)?;
    let selection_state = match &selection.state {
        SelectionState::Empty => "empty",
        SelectionState::Staged { .. } => "staged",
        SelectionState::Locked { .. } => "locked",
    }
    .to_string();

    let mut tiles = Vec::with_capacity(candidates.len() + 1);
    let mut ref_source: Option<String> = None;

    for dep in &slot.depends_on {
        if let Some((winner_cand, winner_path)) = store.resolve_winner_file(dep)? {
            let img = load_resized_rgb(&winner_path, max_side)?;
            ref_source = Some(format!("{dep} ({})", winner_cand.id));
            tiles.push(SheetTile {
                label: "REF".to_string(),
                border: BORDER_REF,
                pill_bg: PILL_REF_BG,
                image: img,
            });
            break;
        }
    }

    if ref_source.is_none() {
        if let Ok(profile_path) = resolve_slot_profile_path(manifest, slot, None) {
            if let Ok(profile) = load_profile(workspace_dir, &profile_path) {
                if let Some(static_ref) =
                    first_profile_static_ref_image(workspace_dir, &profile, slot)
                {
                    if let Ok(img) = load_resized_rgb(&static_ref, max_side) {
                        ref_source = Some(
                            static_ref
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("ref")
                                .to_string(),
                        );
                        tiles.push(SheetTile {
                            label: "REF".to_string(),
                            border: BORDER_REF,
                            pill_bg: PILL_REF_BG,
                            image: img,
                        });
                    }
                }
            }
        }
    }

    let has_ref = ref_source.is_some();
    let mut entries = Vec::with_capacity(candidates.len());

    for (idx, cand) in candidates.iter().enumerate() {
        let badge = format!("#{}", idx + 1);
        let full_path = store.runtime_dir().join(&cand.file_rel_path);
        let img = load_resized_rgb(&full_path, max_side)?;
        let is_ingested = cand.backend.eq_ignore_ascii_case("nanobanana")
            || cand
                .meta
                .get("source_kind")
                .and_then(|v| v.as_str())
                == Some("ingest");
        let base_label = if is_ingested {
            format!("{badge} NB")
        } else {
            badge.clone()
        };
        let (selected_state, border, pill_bg, label) = match &selection.state {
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

        tiles.push(SheetTile {
            label,
            border,
            pill_bg,
            image: img,
        });
        entries.push(ContactSheetCandidateEntry {
            badge,
            candidate_id: cand.id.clone(),
            seed: cand.seed,
            width: cand.width,
            height: cand.height,
            selected_state,
            rejected: cand.rejected,
        });
    }

    Ok(Some(PreparedSlotRow {
        slot_id: slot.id.clone(),
        selection_state,
        has_ref,
        ref_source,
        tiles,
        entries,
    }))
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
}

pub fn build_contact_sheet(
    workspace_dir: &Path,
    slot_id: &str,
    include_rejected: bool,
) -> Result<ContactSheetReport> {
    let manifest = load_manifest(workspace_dir)?;
    let plan = resolve_slot_plan(&manifest)?;
    let slot = plan
        .slots
        .iter()
        .find(|s| s.id == slot_id)
        .ok_or_else(|| UibeniError::NotFound(format!("slot '{slot_id}' not found in manifest")))?;

    let store = AtelierStore::open(workspace_dir)?;
    let Some(prepared) = prepare_slot_row(
        workspace_dir,
        &manifest,
        &store,
        slot,
        include_rejected,
        TILE_MAX_SIDE,
    )?
    else {
        return Err(UibeniError::NotFound(format!(
            "slot '{slot_id}' has no candidates to render in contact sheet"
        )));
    };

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
    let rows = (prepared.tiles.len() as u32).div_ceil(cols);

    let canvas_w = TILE_GUTTER + cols * (cell_w + TILE_GUTTER);
    let canvas_h = HEADER_HEIGHT + TILE_GUTTER + rows * (cell_h + TILE_GUTTER);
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

    let sheet_path = store
        .runtime_dir()
        .join("sheets")
        .join(format!("{slot_id}.webp"));
    write_atomic(&sheet_path, &encoded)?;

    Ok(ContactSheetReport {
        slot_id: slot_id.to_string(),
        sheet_path: sheet_path.to_string_lossy().to_string(),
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
    let manifest = load_manifest(workspace_dir)?;
    let plan = resolve_slot_plan(&manifest)?;
    let store = AtelierStore::open(workspace_dir)?;

    let mut prepared_rows = Vec::new();
    let mut skipped_empty_slots = Vec::new();
    for id in slot_ids {
        let slot = plan
            .slots
            .iter()
            .find(|s| &s.id == id)
            .ok_or_else(|| UibeniError::NotFound(format!("slot '{id}' not found in manifest")))?;
        match prepare_slot_row(
            workspace_dir,
            &manifest,
            &store,
            slot,
            include_rejected,
            MEGA_TILE_MAX_SIDE,
        )? {
            Some(row) => prepared_rows.push(row),
            None => skipped_empty_slots.push(id.clone()),
        }
    }

    if prepared_rows.is_empty() {
        return Err(UibeniError::NotFound(
            "none of the requested slots have candidates to render in mega contact sheet"
                .to_string(),
        ));
    }

    let per_sheet = max_slots_per_sheet.clamp(1, 16);
    let total_slots = prepared_rows.len();
    let total_pages = total_slots.div_ceil(per_sheet);
    let key_concat = prepared_rows
        .iter()
        .map(|r| r.slot_id.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let short_hash = &sha256_hex(key_concat.as_bytes())[..8];

    let mut sheets = Vec::with_capacity(total_pages);
    let mut global_row_idx = 0usize;

    for (page_idx, chunk) in prepared_rows.chunks(per_sheet).enumerate() {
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

        for row in chunk {
            global_row_idx += 1;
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
        let sheet_path = store
            .runtime_dir()
            .join("sheets")
            .join(format!("mega_{short_hash}_p{}.webp", page_idx + 1));
        write_atomic(&sheet_path, &encoded)?;

        sheets.push(MegaSheetPage {
            page: page_idx + 1,
            total_pages,
            sheet_path: sheet_path.to_string_lossy().to_string(),
            width: canvas_w,
            height: canvas_h,
            rows: row_summaries,
        });
    }

    Ok(MegaContactSheetReport {
        total_slots,
        skipped_empty_slots,
        page_count: sheets.len(),
        sheets,
    })
}

fn load_resized_rgb(path: &Path, max_side: u32) -> Result<RgbImage> {
    let bytes = fs::read(path).map_err(|err| {
        UibeniError::Codec(format!("failed to read '{}': {err}", path.display()))
    })?;
    let img = image::load_from_memory(&bytes)
        .map_err(|err| UibeniError::Codec(format!("failed to decode '{}': {err}", path.display())))?;
    let (w, h) = img.dimensions();
    let resized = if w > max_side || h > max_side {
        img.resize(max_side, max_side, FilterType::Triangle)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    let mut rgb = RgbImage::new(rgba.width(), rgba.height());
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = u16::from(px.0[3]);
        let inv = 255 - a;
        let r = ((u16::from(px.0[0]) * a + u16::from(BG_COLOR.0[0]) * inv) / 255) as u8;
        let g = ((u16::from(px.0[1]) * a + u16::from(BG_COLOR.0[1]) * inv) / 255) as u8;
        let b = ((u16::from(px.0[2]) * a + u16::from(BG_COLOR.0[2]) * inv) / 255) as u8;
        rgb.put_pixel(x, y, Rgb([r, g, b]));
    }
    Ok(rgb)
}

fn fill_rect(canvas: &mut RgbImage, x0: u32, y0: u32, w: u32, h: u32, color: Rgb<u8>) {
    let max_x = (x0 + w).min(canvas.width());
    let max_y = (y0 + h).min(canvas.height());
    for y in y0..max_y {
        for x in x0..max_x {
            canvas.put_pixel(x, y, color);
        }
    }
}

fn blit_rgb(canvas: &mut RgbImage, src: &RgbImage, x0: u32, y0: u32) {
    let max_x = (x0 + src.width()).min(canvas.width());
    let max_y = (y0 + src.height()).min(canvas.height());
    for y in y0..max_y {
        for x in x0..max_x {
            canvas.put_pixel(x, y, *src.get_pixel(x - x0, y - y0));
        }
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
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '#' => [0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        ':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        _ => [0b00000; 7],
    }
}
