use crate::{
    comfyui::sha256_hex,
    error::{Result, UibeniError},
    imgops::{ensure_thumbnail_from_bytes, resize_rgba_fast, ResizeQuality},
    manifest::{load_manifest, SelectionState, SlotRole},
    planner::resolve_slot_plan,
    service::resolve_candidate_id_or_badge,
    store::{now_epoch_ms, AtelierStore, CandidateRecord, CropRect},
    write_atomic,
};
use image::{imageops::crop_imm, DynamicImage, ImageFormat, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrepareEditRequest {
    #[serde(default)]
    pub slot_id: Option<String>,
    #[serde(default)]
    pub slot_ids: Option<Vec<String>>,
    #[serde(default)]
    pub candidate_id: Option<String>,
    #[serde(default)]
    pub stage_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrepareEditItem {
    pub slot_id: String,
    pub role: SlotRole,
    pub vars: BTreeMap<String, String>,
    pub anchor_slot_id: Option<String>,
    pub anchor_candidate_id: Option<String>,
    pub anchor_image_path: Option<String>,
    pub anchor_width: Option<u32>,
    pub anchor_height: Option<u32>,
    pub target_candidate_id: Option<String>,
    pub target_image_path: Option<String>,
    pub target_width: Option<u32>,
    pub target_height: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrepareEditReport {
    pub stage_dir: Option<String>,
    pub items: Vec<PrepareEditItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IngestItem {
    pub slot_id: String,
    pub image_path: String,
    #[serde(default)]
    pub parent_candidate_id: Option<String>,
    #[serde(default)]
    pub ref_slot_id: Option<String>,
    #[serde(default)]
    pub instruction: Option<String>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub match_anchor_canvas: Option<bool>,
    #[serde(default)]
    pub feather_region: Option<CropRect>,
    #[serde(default)]
    pub feather_ratio: Option<f32>,
    #[serde(default)]
    pub auto_stage: Option<bool>,
    #[serde(default)]
    pub allow_multi_hop: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestResultItem {
    pub slot_id: String,
    pub candidate_id: String,
    pub badge: String,
    pub file_path: String,
    pub width: u32,
    pub height: u32,
    pub backend: String,
    pub generation_hop: u32,
    pub feathered: bool,
    pub alignment_offset: Option<[i32; 2]>,
    pub staged: bool,
    pub selection: SelectionState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestReport {
    pub ingested_count: usize,
    pub promoted_waiting_jobs: usize,
    pub worker_started: bool,
    pub items: Vec<IngestResultItem>,
}

pub fn prepare_edit(workspace_dir: &Path, req: &PrepareEditRequest) -> Result<PrepareEditReport> {
    let manifest = load_manifest(workspace_dir)?;
    let plan = resolve_slot_plan(&manifest)?;
    let store = AtelierStore::open(workspace_dir)?;

    let mut requested_ids = Vec::new();
    if let Some(ref single) = req.slot_id {
        let trimmed = single.trim();
        if !trimmed.is_empty() {
            requested_ids.push(trimmed.to_string());
        }
    }
    if let Some(ref list) = req.slot_ids {
        for raw in list {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !requested_ids.iter().any(|existing| existing == trimmed) {
                requested_ids.push(trimmed.to_string());
            }
        }
    }
    if requested_ids.is_empty() {
        return Err(UibeniError::Manifest(
            "prepare_edit requires 'slot_id' or non-empty 'slot_ids'".to_string(),
        ));
    }

    let stage_path = req
        .stage_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    if let Some(ref dir) = stage_path {
        fs::create_dir_all(dir)?;
    }

    let mut items = Vec::with_capacity(requested_ids.len());
    for slot_id in &requested_ids {
        let slot = plan
            .slots
            .iter()
            .find(|s| &s.id == slot_id)
            .ok_or_else(|| UibeniError::NotFound(format!("slot '{slot_id}' not found in plan")))?;

        let anchor_slot_id = slot.depends_on.first().cloned();
        let mut anchor_candidate_id = None;
        let mut anchor_image_path = None;
        let mut anchor_width = None;
        let mut anchor_height = None;

        if let Some(ref dep_slot) = anchor_slot_id {
            if let Some((cand, src_path)) = store.resolve_winner_file(dep_slot)? {
                let resolved_path = if let Some(ref dir) = stage_path {
                    let ext = src_path
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("png");
                    let dest = dir.join(format!("{}__REF.{ext}", slot.id));
                    fs::copy(&src_path, &dest)?;
                    dest
                } else {
                    src_path
                };
                anchor_candidate_id = Some(cand.id);
                anchor_image_path = Some(resolved_path.to_string_lossy().to_string());
                anchor_width = Some(cand.width);
                anchor_height = Some(cand.height);
            }
        }

        let explicit_target = if requested_ids.len() == 1 {
            req.candidate_id.as_deref()
        } else {
            None
        };
        let target_cand_id = if let Some(raw_cid) = explicit_target {
            Some(resolve_candidate_id_or_badge(&store, &slot.id, raw_cid)?)
        } else {
            store
                .get_selection(&slot.id)?
                .state
                .candidate_id()
                .map(ToString::to_string)
        };

        let mut target_candidate_id = None;
        let mut target_image_path = None;
        let mut target_width = None;
        let mut target_height = None;

        if let Some(ref cid) = target_cand_id {
            if let Some(cand) = store.get_candidate(cid)? {
                let src_path = store.runtime_dir().join(&cand.file_rel_path);
                if src_path.is_file() {
                    let resolved_path = if let Some(ref dir) = stage_path {
                        let ext = src_path
                            .extension()
                            .and_then(|s| s.to_str())
                            .unwrap_or("png");
                        let dest = dir.join(format!("{}__TARGET_{}.{ext}", slot.id, cand.id));
                        fs::copy(&src_path, &dest)?;
                        dest
                    } else {
                        src_path
                    };
                    target_candidate_id = Some(cand.id);
                    target_image_path = Some(resolved_path.to_string_lossy().to_string());
                    target_width = Some(cand.width);
                    target_height = Some(cand.height);
                }
            }
        }

        items.push(PrepareEditItem {
            slot_id: slot.id.clone(),
            role: slot.role,
            vars: slot.vars.clone(),
            anchor_slot_id,
            anchor_candidate_id,
            anchor_image_path,
            anchor_width,
            anchor_height,
            target_candidate_id,
            target_image_path,
            target_width,
            target_height,
        });
    }

    Ok(PrepareEditReport {
        stage_dir: stage_path.map(|p| p.to_string_lossy().to_string()),
        items,
    })
}

pub fn ingest_candidates(
    workspace_dir: &Path,
    items: &[IngestItem],
) -> Result<(IngestReport, bool)> {
    if items.is_empty() {
        return Err(UibeniError::Manifest(
            "ingest requires at least one item".to_string(),
        ));
    }

    let manifest = load_manifest(workspace_dir)?;
    let plan = resolve_slot_plan(&manifest)?;
    let mut store = AtelierStore::open(workspace_dir)?;

    let mut results = Vec::with_capacity(items.len());
    let mut total_promoted = 0usize;

    for item in items {
        let slot = plan
            .slots
            .iter()
            .find(|s| s.id == item.slot_id)
            .ok_or_else(|| {
                UibeniError::NotFound(format!("slot '{}' not found in plan", item.slot_id))
            })?;

        let src_path = Path::new(&item.image_path);
        if !src_path.is_file() {
            return Err(UibeniError::NotFound(format!(
                "ingest image file not found: {}",
                src_path.display()
            )));
        }

        let resolved_parent = if let Some(ref raw_parent) = item.parent_candidate_id {
            let cid = resolve_candidate_id_or_badge(&store, &slot.id, raw_parent)?;
            let cand = store.get_candidate(&cid)?.ok_or_else(|| {
                UibeniError::NotFound(format!("parent candidate '{cid}' not found"))
            })?;
            let parent_hop = cand
                .meta
                .get("generation_hop")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            if parent_hop >= 1 && !item.allow_multi_hop.unwrap_or(false) {
                return Err(UibeniError::Manifest(format!(
                    "parent candidate '{}' is already an edited candidate (generation_hop={}); edit from the original anchor or base candidate to prevent multi-hop degradation, or pass allow_multi_hop=true",
                    cand.id, parent_hop
                )));
            }
            Some((cand, parent_hop))
        } else {
            None
        };

        let ref_slot_id = item
            .ref_slot_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| slot.depends_on.first().cloned());

        let base_image_path = if let Some((ref parent, _)) = resolved_parent {
            let p = store.runtime_dir().join(&parent.file_rel_path);
            if p.is_file() {
                Some(p)
            } else {
                None
            }
        } else if let Some(ref anchor_slot) = ref_slot_id {
            store
                .resolve_winner_file(anchor_slot)?
                .map(|(_, path)| path)
        } else {
            None
        };

        if item.feather_region.is_some() && base_image_path.is_none() {
            return Err(UibeniError::Manifest(format!(
                "feather_region on slot '{}' requires an anchor winner or parent_candidate_id",
                slot.id
            )));
        }

        if let Some(ref rect) = item.feather_region {
            rect.validate()?;
        }

        let edited_bytes = fs::read(src_path)?;
        let edited_rgba = image::load_from_memory(&edited_bytes)
            .map_err(|err| {
                UibeniError::Export(format!(
                    "failed to decode ingest image '{}': {err}",
                    src_path.display()
                ))
            })?
            .to_rgba8();

        let match_canvas = item.match_anchor_canvas.unwrap_or(true);
        let (final_rgba, feathered, alignment_offset) =
            if let Some(ref feather_rect) = item.feather_region {
                let base_path = base_image_path.as_ref().expect("checked above");
                let base_rgba = image::open(base_path)
                    .map_err(|err| {
                        UibeniError::Export(format!(
                            "failed to decode base canvas '{}': {err}",
                            base_path.display()
                        ))
                    })?
                    .to_rgba8();
                let fitted = cover_fit_rgba(&edited_rgba, base_rgba.width(), base_rgba.height());
                let ratio = item.feather_ratio.unwrap_or(0.12).clamp(0.02, 0.45);
                let (blended, offset) =
                    composite_feather_region(&base_rgba, &fitted, feather_rect, ratio);
                (blended, true, Some([offset.0, offset.1]))
            } else if match_canvas {
                if let Some(ref base_path) = base_image_path {
                    let (base_w, base_h) = image::image_dimensions(base_path).map_err(|err| {
                        UibeniError::Export(format!(
                            "failed to inspect base canvas '{}': {err}",
                            base_path.display()
                        ))
                    })?;
                    (cover_fit_rgba(&edited_rgba, base_w, base_h), false, None)
                } else {
                    (edited_rgba, false, None)
                }
            } else {
                (edited_rgba, false, None)
            };

        let out_w = final_rgba.width();
        let out_h = final_rgba.height();
        let mut png_bytes = Vec::new();
        DynamicImage::ImageRgba8(final_rgba)
            .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .map_err(|err| UibeniError::Export(format!("failed to encode ingested PNG: {err}")))?;

        let backend = item
            .backend
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("nanobanana")
            .to_string();
        let generation_hop = match &resolved_parent {
            Some((_, hop)) => hop + 1,
            None => 1,
        };

        let candidate_id = format!("cand_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let file_rel_path = format!("candidates/{}/{candidate_id}.png", slot.id);
        let rt_dir = store.runtime_dir();
        let full_path = rt_dir.join(&file_rel_path);
        write_atomic(&full_path, &png_bytes)?;
        let sha = sha256_hex(&png_bytes);
        let _ = ensure_thumbnail_from_bytes(&rt_dir, &sha, &png_bytes);

        let meta = json!({
            "backend": backend,
            "source_kind": "ingest",
            "ref_slot_id": ref_slot_id,
            "parent_candidate_id": resolved_parent.as_ref().map(|(c, _)| c.id.as_str()),
            "generation_hop": generation_hop,
            "instruction": item.instruction,
            "feathered": feathered,
            "feather_region": item.feather_region,
            "alignment_offset": alignment_offset,
            "match_anchor_canvas": match_canvas,
        });

        let record = CandidateRecord {
            id: candidate_id.clone(),
            slot_id: slot.id.clone(),
            job_id: None,
            backend: backend.clone(),
            profile_path: format!("ingest:{backend}"),
            file_rel_path,
            sha256: sha,
            width: out_w,
            height: out_h,
            seed: 0,
            rejected: false,
            meta,
            created_at: now_epoch_ms(),
        };
        store.insert_candidate_standalone(&record)?;

        let active_cands = store.list_candidates(&slot.id, false)?;
        let badge_num = active_cands
            .iter()
            .position(|c| c.id == candidate_id)
            .map(|idx| idx + 1)
            .unwrap_or(active_cands.len());
        let badge = format!("#{badge_num}");

        let (staged, selection) = if item.auto_stage.unwrap_or(false) {
            let (sel_rec, promoted) = store.stage_pick(&slot.id, &candidate_id)?;
            total_promoted += promoted;
            (true, sel_rec.state)
        } else {
            (false, store.get_selection(&slot.id)?.state)
        };

        results.push(IngestResultItem {
            slot_id: slot.id.clone(),
            candidate_id,
            badge,
            file_path: full_path.to_string_lossy().to_string(),
            width: out_w,
            height: out_h,
            backend,
            generation_hop,
            feathered,
            alignment_offset,
            staged,
            selection,
        });
    }

    let should_start_worker = total_promoted > 0 && !store.is_paused()?;
    Ok((
        IngestReport {
            ingested_count: results.len(),
            promoted_waiting_jobs: total_promoted,
            worker_started: false,
            items: results,
        },
        should_start_worker,
    ))
}

pub fn cover_fit_rgba(src: &RgbaImage, target_w: u32, target_h: u32) -> RgbaImage {
    let sw = src.width();
    let sh = src.height();
    if sw == target_w && sh == target_h {
        return src.clone();
    }

    let target_aspect = f64::from(target_w) / f64::from(target_h.max(1));
    let src_aspect = f64::from(sw) / f64::from(sh.max(1));

    let cropped = if (src_aspect - target_aspect).abs() > 1e-4 {
        if src_aspect > target_aspect {
            let cw = ((f64::from(sh) * target_aspect).round() as u32).clamp(1, sw);
            let cx = (sw - cw) / 2;
            crop_imm(src, cx, 0, cw, sh).to_image()
        } else {
            let ch = ((f64::from(sw) / target_aspect).round() as u32).clamp(1, sh);
            let cy = (sh - ch) / 2;
            crop_imm(src, 0, cy, sw, ch).to_image()
        }
    } else {
        src.clone()
    };

    resize_rgba_fast(&cropped, target_w, target_h, ResizeQuality::High)
        .unwrap_or(cropped)
}

#[derive(Debug, Clone, Copy)]
struct RingColorStats {
    base_mean: [f32; 3],
    base_std: [f32; 3],
    edit_mean: [f32; 3],
    edit_std: [f32; 3],
}

#[allow(clippy::too_many_arguments)]
fn estimate_ring_color_transfer(
    base: &RgbaImage,
    edited: &RgbaImage,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    dx: i32,
    dy: i32,
) -> Option<RingColorStats> {
    let w = base.width();
    let h = base.height();
    let pad_x = ((rw as f32) * 0.25).ceil().max(6.0) as u32;
    let pad_y = ((rh as f32) * 0.25).ceil().max(6.0) as u32;
    let ox0 = rx.saturating_sub(pad_x);
    let oy0 = ry.saturating_sub(pad_y);
    let ox1 = (rx + rw + pad_x).min(w);
    let oy1 = (ry + rh + pad_y).min(h);
    let step = (w.max(h) / 256).max(1);

    let mut b_sum = [0.0f64; 3];
    let mut b_sq = [0.0f64; 3];
    let mut e_sum = [0.0f64; 3];
    let mut e_sq = [0.0f64; 3];
    let mut n = 0u64;

    let mut y = oy0;
    while y < oy1 {
        let sy = y as i32 - dy;
        if sy >= 0 && sy < h as i32 {
            let mut x = ox0;
            while x < ox1 {
                let inside = x >= rx && x < rx + rw && y >= ry && y < ry + rh;
                if !inside {
                    let sx = x as i32 - dx;
                    if sx >= 0 && sx < w as i32 {
                        let bp = base.get_pixel(x, y).0;
                        let ep = edited.get_pixel(sx as u32, sy as u32).0;
                        for c in 0..3 {
                            let bv = f64::from(bp[c]);
                            let ev = f64::from(ep[c]);
                            b_sum[c] += bv;
                            b_sq[c] += bv * bv;
                            e_sum[c] += ev;
                            e_sq[c] += ev * ev;
                        }
                        n += 1;
                    }
                }
                x += step;
            }
        }
        y += step;
    }

    if n < 32 {
        return None;
    }
    let nf = n as f64;
    let mut base_mean = [0.0f32; 3];
    let mut base_std = [1.0f32; 3];
    let mut edit_mean = [0.0f32; 3];
    let mut edit_std = [1.0f32; 3];
    for c in 0..3 {
        let bm = b_sum[c] / nf;
        let em = e_sum[c] / nf;
        let bv = ((b_sq[c] / nf) - bm * bm).max(0.0).sqrt();
        let ev = ((e_sq[c] / nf) - em * em).max(0.0).sqrt();
        base_mean[c] = bm as f32;
        edit_mean[c] = em as f32;
        base_std[c] = bv as f32;
        edit_std[c] = ev as f32;
    }
    Some(RingColorStats {
        base_mean,
        base_std,
        edit_mean,
        edit_std,
    })
}

pub fn composite_feather_region(
    base: &RgbaImage,
    edited: &RgbaImage,
    rect: &CropRect,
    feather_ratio: f32,
) -> (RgbaImage, (i32, i32)) {
    let w = base.width();
    let h = base.height();
    let rx = ((rect.x * f64::from(w)).round() as u32).min(w.saturating_sub(1));
    let ry = ((rect.y * f64::from(h)).round() as u32).min(h.saturating_sub(1));
    let rw = ((rect.w * f64::from(w)).round() as u32)
        .max(1)
        .min(w - rx);
    let rh = ((rect.h * f64::from(h)).round() as u32)
        .max(1)
        .min(h - ry);

    let (dx, dy) = align_translation_outside_region(base, edited, rx, ry, rw, rh);
    let color_stats = estimate_ring_color_transfer(base, edited, rx, ry, rw, rh, dx, dy);

    let mut out = base.clone();
    let margin_x = ((rw as f32) * feather_ratio).max(4.0);
    let margin_y = ((rh as f32) * feather_ratio).max(4.0);

    for y in ry..(ry + rh) {
        let ty = ((((y - ry) as f32) + 0.5) / margin_y)
            .min((((ry + rh - 1 - y) as f32) + 0.5) / margin_y)
            .clamp(0.0, 1.0);
        let wy = 0.5 - 0.5 * (std::f32::consts::PI * ty).cos();
        let sy = (y as i32 - dy).clamp(0, h as i32 - 1) as u32;

        for x in rx..(rx + rw) {
            let tx = ((((x - rx) as f32) + 0.5) / margin_x)
                .min((((rx + rw - 1 - x) as f32) + 0.5) / margin_x)
                .clamp(0.0, 1.0);
            let wx = 0.5 - 0.5 * (std::f32::consts::PI * tx).cos();
            let alpha = wx * wy;
            if alpha <= 0.0 {
                continue;
            }
            let sx = (x as i32 - dx).clamp(0, w as i32 - 1) as u32;
            let bp = base.get_pixel(x, y).0;
            let ep = edited.get_pixel(sx, sy).0;
            let inv = 1.0 - alpha;

            let mut blended = [0u8; 4];
            for c in 0..3 {
                let mut ev = f32::from(ep[c]);
                if let Some(stats) = color_stats {
                    let gain = if stats.edit_std[c] > 4.0 && stats.base_std[c] > 4.0 {
                        (stats.base_std[c] / stats.edit_std[c]).clamp(0.86, 1.16)
                    } else {
                        1.0
                    };
                    let delta = (stats.base_mean[c] - stats.edit_mean[c]).clamp(-18.0, 18.0);
                    ev = ((ev - stats.edit_mean[c]) * gain + stats.edit_mean[c] + delta)
                        .clamp(0.0, 255.0);
                }
                blended[c] = (f32::from(bp[c]) * inv + ev * alpha).round() as u8;
            }
            blended[3] = (f32::from(bp[3]) * inv + f32::from(ep[3]) * alpha).round() as u8;
            out.put_pixel(x, y, Rgba(blended));
        }
    }

    (out, (dx, dy))
}

fn align_translation_outside_region(
    base: &RgbaImage,
    edited: &RgbaImage,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
) -> (i32, i32) {
    let w = base.width();
    let h = base.height();
    let scale = ((w.max(h) as f32 / 256.0).ceil() as u32).max(1);
    let sw = (w / scale).max(1);
    let sh = (h / scale).max(1);

    let base_small = if scale > 1 {
        resize_rgba_fast(base, sw, sh, ResizeQuality::Fast).unwrap_or_else(|_| base.clone())
    } else {
        base.clone()
    };
    let edit_small = if scale > 1 {
        resize_rgba_fast(edited, sw, sh, ResizeQuality::Fast).unwrap_or_else(|_| edited.clone())
    } else {
        edited.clone()
    };

    let srx = rx / scale;
    let sry = ry / scale;
    let srw = (rw / scale).max(1);
    let srh = (rh / scale).max(1);
    let pad_x = ((srw as f32) * 0.35).ceil().max(4.0) as u32;
    let pad_y = ((srh as f32) * 0.35).ceil().max(4.0) as u32;

    let outer_x0 = srx.saturating_sub(pad_x);
    let outer_y0 = sry.saturating_sub(pad_y);
    let outer_x1 = (srx + srw + pad_x).min(sw);
    let outer_y1 = (sry + srh + pad_y).min(sh);

    let shrink_x = ((srw as f32) * 0.1).floor() as u32;
    let shrink_y = ((srh as f32) * 0.1).floor() as u32;
    let core_x0 = srx + shrink_x;
    let core_y0 = sry + shrink_y;
    let core_x1 = (srx + srw).saturating_sub(shrink_x);
    let core_y1 = (sry + srh).saturating_sub(shrink_y);

    let mut best_coarse = (0i32, 0i32);
    let mut best_coarse_err = u64::MAX;
    for dy in -4i32..=4 {
        for dx in -4i32..=4 {
            let Some(err) = ring_l1_error(
                &base_small,
                &edit_small,
                outer_x0,
                outer_y0,
                outer_x1,
                outer_y1,
                core_x0,
                core_y0,
                core_x1,
                core_y1,
                dx,
                dy,
                1,
            ) else {
                return (0, 0);
            };
            if err < best_coarse_err
                || (err == best_coarse_err
                    && (dx.abs() + dy.abs()) < (best_coarse.0.abs() + best_coarse.1.abs()))
            {
                best_coarse_err = err;
                best_coarse = (dx, dy);
            }
        }
    }

    let center_dx = best_coarse.0 * (scale as i32);
    let center_dy = best_coarse.1 * (scale as i32);
    let radius = (scale as i32).max(2);

    let full_pad_x = ((rw as f32) * 0.35).ceil().max(12.0) as u32;
    let full_pad_y = ((rh as f32) * 0.35).ceil().max(12.0) as u32;
    let f_outer_x0 = rx.saturating_sub(full_pad_x);
    let f_outer_y0 = ry.saturating_sub(full_pad_y);
    let f_outer_x1 = (rx + rw + full_pad_x).min(w);
    let f_outer_y1 = (ry + rh + full_pad_y).min(h);
    let f_shrink_x = ((rw as f32) * 0.1).floor() as u32;
    let f_shrink_y = ((rh as f32) * 0.1).floor() as u32;
    let f_core_x0 = rx + f_shrink_x;
    let f_core_y0 = ry + f_shrink_y;
    let f_core_x1 = (rx + rw).saturating_sub(f_shrink_x);
    let f_core_y1 = (ry + rh).saturating_sub(f_shrink_y);
    let step = (w.max(h) / 256).max(1);

    let mut best_fine = (center_dx.clamp(-20, 20), center_dy.clamp(-20, 20));
    let mut best_fine_err = u64::MAX;
    for dy in (center_dy - radius).max(-20)..=(center_dy + radius).min(20) {
        for dx in (center_dx - radius).max(-20)..=(center_dx + radius).min(20) {
            let Some(err) = ring_l1_error(
                base,
                edited,
                f_outer_x0,
                f_outer_y0,
                f_outer_x1,
                f_outer_y1,
                f_core_x0,
                f_core_y0,
                f_core_x1,
                f_core_y1,
                dx,
                dy,
                step,
            ) else {
                return (0, 0);
            };
            if err < best_fine_err
                || (err == best_fine_err
                    && (dx.abs() + dy.abs()) < (best_fine.0.abs() + best_fine.1.abs()))
            {
                best_fine_err = err;
                best_fine = (dx, dy);
            }
        }
    }

    best_fine
}

#[allow(clippy::too_many_arguments)]
fn ring_l1_error(
    base: &RgbaImage,
    edited: &RgbaImage,
    outer_x0: u32,
    outer_y0: u32,
    outer_x1: u32,
    outer_y1: u32,
    core_x0: u32,
    core_y0: u32,
    core_x1: u32,
    core_y1: u32,
    dx: i32,
    dy: i32,
    step: u32,
) -> Option<u64> {
    let w = base.width() as i32;
    let h = base.height() as i32;
    let mut sum = 0u64;
    let mut count = 0u64;

    let mut y = outer_y0;
    while y < outer_y1 {
        let sy = y as i32 - dy;
        if sy >= 0 && sy < h {
            let mut x = outer_x0;
            while x < outer_x1 {
                let inside_core = x >= core_x0 && x < core_x1 && y >= core_y0 && y < core_y1;
                if !inside_core {
                    let sx = x as i32 - dx;
                    if sx >= 0 && sx < w {
                        let bp = base.get_pixel(x, y).0;
                        let ep = edited.get_pixel(sx as u32, sy as u32).0;
                        sum += u64::from(bp[0].abs_diff(ep[0]))
                            + u64::from(bp[1].abs_diff(ep[1]))
                            + u64::from(bp[2].abs_diff(ep[2]));
                        count += 1;
                    }
                }
                x += step;
            }
        }
        y += step;
    }

    (sum * 1024).checked_div(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::init_workspace;
    use tempfile::tempdir;

    fn make_png_bytes(img: &RgbaImage) -> Vec<u8> {
        let mut buf = Vec::new();
        DynamicImage::ImageRgba8(img.clone())
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .expect("encode png");
        buf
    }

    #[test]
    fn ingest_matches_anchor_canvas_enforces_one_hop_and_respects_locked_slot() {
        let dir = tempdir().expect("tempdir");
        init_workspace(dir.path(), "ingest-test").expect("init");

        let mut store = AtelierStore::open(dir.path()).expect("open");
        let anchor_img = RgbaImage::from_pixel(120, 180, Rgba([40, 60, 120, 255]));
        let anchor_bytes = make_png_bytes(&anchor_img);
        let anchor_rel = "candidates/Char_Home_default/cand_anchor01.png";
        write_atomic(&store.runtime_dir().join(anchor_rel), &anchor_bytes).expect("write anchor");
        store
            .insert_candidate_standalone(&CandidateRecord {
                id: "cand_anchor01".to_string(),
                slot_id: "Char_Home_default".to_string(),
                job_id: None,
                backend: "novelai".to_string(),
                profile_path: "profiles/nai-v45.yaml".to_string(),
                file_rel_path: anchor_rel.to_string(),
                sha256: sha256_hex(&anchor_bytes),
                width: 120,
                height: 180,
                seed: 1,
                rejected: false,
                meta: json!({}),
                created_at: now_epoch_ms(),
            })
            .expect("insert anchor");
        store
            .lock_pick("Char_Home_default", "cand_anchor01")
            .expect("lock anchor");

        let base_happy_rel = "candidates/Char_Home_smile/cand_happy01.png";
        write_atomic(&store.runtime_dir().join(base_happy_rel), &anchor_bytes)
            .expect("write happy");
        store
            .insert_candidate_standalone(&CandidateRecord {
                id: "cand_happy01".to_string(),
                slot_id: "Char_Home_smile".to_string(),
                job_id: None,
                backend: "novelai".to_string(),
                profile_path: "profiles/nai-v45.yaml".to_string(),
                file_rel_path: base_happy_rel.to_string(),
                sha256: sha256_hex(&anchor_bytes),
                width: 120,
                height: 180,
                seed: 2,
                rejected: false,
                meta: json!({}),
                created_at: now_epoch_ms(),
            })
            .expect("insert happy");
        store
            .lock_pick("Char_Home_smile", "cand_happy01")
            .expect("lock happy");
        drop(store);

        let edited_path = dir.path().join("nb_edit.png");
        let wide_edit = RgbaImage::from_pixel(200, 240, Rgba([220, 100, 90, 255]));
        fs::write(&edited_path, make_png_bytes(&wide_edit)).expect("write edit");

        let (report, _) = ingest_candidates(
            dir.path(),
            &[IngestItem {
                slot_id: "Char_Home_smile".to_string(),
                image_path: edited_path.to_string_lossy().to_string(),
                parent_candidate_id: Some("#1".to_string()),
                instruction: Some("fix brooch".to_string()),
                auto_stage: Some(false),
                ..Default::default()
            }],
        )
        .expect("ingest on locked slot with auto_stage=false");
        assert_eq!(report.ingested_count, 1);
        let first = &report.items[0];
        assert_eq!(first.width, 120);
        assert_eq!(first.height, 180);
        assert_eq!(first.badge, "#2");
        assert_eq!(first.generation_hop, 1);
        assert_eq!(
            first.selection,
            SelectionState::Locked {
                candidate_id: "cand_happy01".to_string()
            }
        );

        let multi_hop_err = ingest_candidates(
            dir.path(),
            &[IngestItem {
                slot_id: "Char_Home_smile".to_string(),
                image_path: edited_path.to_string_lossy().to_string(),
                parent_candidate_id: Some(first.candidate_id.clone()),
                ..Default::default()
            }],
        )
        .expect_err("hop-2 must be blocked by default");
        assert!(multi_hop_err.to_string().contains("generation_hop=1"));

        let locked_err = ingest_candidates(
            dir.path(),
            &[IngestItem {
                slot_id: "Char_Home_smile".to_string(),
                image_path: edited_path.to_string_lossy().to_string(),
                auto_stage: Some(true),
                ..Default::default()
            }],
        )
        .expect_err("auto_stage=true must reject locked slot");
        assert!(matches!(locked_err, UibeniError::SlotLocked(_)));
    }

    #[test]
    fn feather_region_recovers_pixel_shift_and_locks_outer_body_pixels() {
        let w = 160u32;
        let h = 200u32;
        let mut base = RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let stripe = if (x / 12 + y / 12) % 2 == 0 { 40u8 } else { 180u8 };
                let ring = if (x as i32 - 80).abs() == 36 || (y as i32 - 70).abs() == 36 {
                    240u8
                } else {
                    stripe
                };
                base.put_pixel(x, y, Rgba([ring, (x as u8).wrapping_mul(2), y as u8, 255]));
            }
        }

        let shift_x = 4i32;
        let shift_y = -3i32;
        let mut edited = RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let src_x = (x as i32 + shift_x).clamp(0, w as i32 - 1) as u32;
                let src_y = (y as i32 + shift_y).clamp(0, h as i32 - 1) as u32;
                edited.put_pixel(x, y, *base.get_pixel(src_x, src_y));
            }
        }
        for y in 55i32..85 {
            for x in 65i32..95 {
                let ex = (x - shift_x) as u32;
                let ey = (y - shift_y) as u32;
                edited.put_pixel(ex, ey, Rgba([250, 30, 80, 255]));
            }
        }

        let rect = CropRect {
            x: 50.0 / f64::from(w),
            y: 40.0 / f64::from(h),
            w: 60.0 / f64::from(w),
            h: 60.0 / f64::from(h),
        };
        let (blended, (dx, dy)) = composite_feather_region(&base, &edited, &rect, 0.15);

        assert!((dx - shift_x).abs() <= 1, "dx={dx} expected ~{shift_x}");
        assert!((dy - shift_y).abs() <= 1, "dy={dy} expected ~{shift_y}");

        for y in 0..h {
            for x in 0..w {
                let outside = !(50..110).contains(&x) || !(40..100).contains(&y);
                if outside {
                    assert_eq!(blended.get_pixel(x, y), base.get_pixel(x, y));
                }
            }
        }

        let center = blended.get_pixel(80, 70).0;
        assert!(center[0] > 235 && center[1] < 50);
    }
}
