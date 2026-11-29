use crate::{
    error::{Result, UibeniError},
    manifest::{load_manifest, SelectionState},
    planner::resolve_slot_plan,
    profile::{first_profile_static_ref_image, load_profile, resolve_slot_profile_path},
    store::AtelierStore,
    write_atomic,
};
use image::{imageops::FilterType, GenericImageView, Rgb, RgbImage};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

const TILE_MAX_SIDE: u32 = 512;
const TILE_GUTTER: u32 = 12;
const HEADER_HEIGHT: u32 = 40;
const BORDER_PX: u32 = 4;

const BG_COLOR: Rgb<u8> = Rgb([20, 23, 31]);
const BORDER_REF: Rgb<u8> = Rgb([245, 158, 11]);
const BORDER_SELECTED: Rgb<u8> = Rgb([34, 197, 94]);
const BORDER_NORMAL: Rgb<u8> = Rgb([51, 65, 85]);
const PILL_BG: Rgb<u8> = Rgb([15, 23, 42]);
const PILL_REF_BG: Rgb<u8> = Rgb([180, 83, 9]);
const PILL_SEL_BG: Rgb<u8> = Rgb([21, 128, 61]);
const TEXT_WHITE: Rgb<u8> = Rgb([248, 250, 252]);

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

struct SheetTile {
    label: String,
    border: Rgb<u8>,
    pill_bg: Rgb<u8>,
    image: RgbImage,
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
    let candidates = store.list_candidates(slot_id, include_rejected)?;
    if candidates.is_empty() {
        return Err(UibeniError::NotFound(format!(
            "slot '{slot_id}' has no candidates to render in contact sheet"
        )));
    }

    let selection = store.get_selection(slot_id)?;
    let mut tiles = Vec::with_capacity(candidates.len() + 1);
    let mut ref_source: Option<String> = None;

    for dep in &slot.depends_on {
        if let Some((winner_cand, winner_path)) = store.resolve_winner_file(dep)? {
            let img = load_resized_rgb(&winner_path, TILE_MAX_SIDE)?;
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
        if let Ok(profile_path) = resolve_slot_profile_path(&manifest, slot, None) {
            if let Ok(profile) = load_profile(workspace_dir, &profile_path) {
                if let Some(static_ref) =
                    first_profile_static_ref_image(workspace_dir, &profile, slot)
                {
                    if let Ok(img) = load_resized_rgb(&static_ref, TILE_MAX_SIDE) {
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
        let img = load_resized_rgb(&full_path, TILE_MAX_SIDE)?;
        let (selected_state, border, pill_bg, label) = match &selection.state {
            SelectionState::Locked { candidate_id } if candidate_id == &cand.id => (
                "locked".to_string(),
                BORDER_SELECTED,
                PILL_SEL_BG,
                format!("{badge} LOCKED"),
            ),
            SelectionState::Staged { candidate_id } if candidate_id == &cand.id => (
                "staged".to_string(),
                BORDER_SELECTED,
                PILL_SEL_BG,
                format!("{badge} STAGED"),
            ),
            _ => ("none".to_string(), BORDER_NORMAL, PILL_BG, badge.clone()),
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

    let tile_w = tiles.iter().map(|t| t.image.width()).max().unwrap_or(256);
    let tile_h = tiles.iter().map(|t| t.image.height()).max().unwrap_or(256);
    let cell_w = tile_w + BORDER_PX * 2;
    let cell_h = tile_h + BORDER_PX * 2;

    let cols = if tiles.len() <= 6 {
        tiles.len().clamp(1, 3) as u32
    } else {
        4u32
    };
    let rows = (tiles.len() as u32).div_ceil(cols);

    let canvas_w = TILE_GUTTER + cols * (cell_w + TILE_GUTTER);
    let canvas_h = HEADER_HEIGHT + TILE_GUTTER + rows * (cell_h + TILE_GUTTER);
    let mut canvas = RgbImage::from_pixel(canvas_w, canvas_h, BG_COLOR);

    let header_text = format!("SLOT: {}", slot_id.to_ascii_uppercase());
    draw_text(&mut canvas, TILE_GUTTER, 10, &header_text, 2, TEXT_WHITE);

    for (index, tile) in tiles.iter().enumerate() {
        let col = (index as u32) % cols;
        let row = (index as u32) / cols;
        let cell_x = TILE_GUTTER + col * (cell_w + TILE_GUTTER);
        let cell_y = HEADER_HEIGHT + TILE_GUTTER + row * (cell_h + TILE_GUTTER);

        fill_rect(&mut canvas, cell_x, cell_y, cell_w, cell_h, tile.border);
        fill_rect(
            &mut canvas,
            cell_x + BORDER_PX,
            cell_y + BORDER_PX,
            tile_w,
            tile_h,
            BG_COLOR,
        );

        let img_x = cell_x + BORDER_PX + (tile_w - tile.image.width()) / 2;
        let img_y = cell_y + BORDER_PX + (tile_h - tile.image.height()) / 2;
        blit_rgb(&mut canvas, &tile.image, img_x, img_y);

        let scale = 3u32;
        let text_w = (tile.label.len() as u32) * (6 * scale);
        let text_h = 8 * scale;
        let pad_x = 10u32;
        let pad_y = 6u32;
        let pill_x = cell_x + BORDER_PX + 8;
        let pill_y = cell_y + BORDER_PX + 8;
        let pill_w = (text_w + pad_x * 2).min(tile_w.saturating_sub(16));
        let pill_h = text_h + pad_y * 2;
        fill_rect(&mut canvas, pill_x, pill_y, pill_w, pill_h, tile.pill_bg);
        draw_text(
            &mut canvas,
            pill_x + pad_x,
            pill_y + pad_y,
            &tile.label,
            scale,
            TEXT_WHITE,
        );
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
        has_ref,
        ref_source,
        candidates: entries,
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
        _ => [0b00000; 7],
    }
}
