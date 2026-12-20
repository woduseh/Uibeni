use crate::{
    comfyui::sha256_hex,
    error::{Result, UibeniError},
    imgops::{ensure_thumbnail_and_metrics_from_image, resize_rgba_fast, ResizeQuality},
    manifest::{load_manifest, SelectionState, SlotRole},
    paths::path_to_clean_string,
    planner::resolve_slot_plan,
    service::resolve_candidate_id_or_badge,
    store::{now_epoch_ms, AtelierStore, CandidateRecord, CropRect},
    write_atomic,
};
use image::{imageops::crop_imm, DynamicImage, ImageFormat, Rgba, RgbaImage};
use rayon::prelude::*;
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
#[serde(deny_unknown_fields)]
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
    pub auto_lock: Option<bool>,
    #[serde(default)]
    pub allow_multi_hop: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanvasFitMode {
    Original,
    Exact,
    Cover,
    Stretch,
}

impl CanvasFitMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Exact => "exact",
            Self::Cover => "cover",
            Self::Stretch => "stretch",
        }
    }
}

// Minor aspect-bucket deltas (e.g. NAI 832x1216 13:19 vs Nano Banana 3 832x1248 2:3 = 2.6%)
// are probed against the anchor to pick cover-crop vs stretch-fit without distorting wide mismatches.
const SMALL_ASPECT_DELTA_MAX: f64 = 1.08;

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
    pub canvas_fit: String,
    pub feathered: bool,
    pub alignment_offset: Option<[i32; 2]>,
    pub staged: bool,
    #[serde(default)]
    pub locked: bool,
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
    let store_opt = AtelierStore::open_read_only(workspace_dir)?;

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

        let explicit_target = if requested_ids.len() == 1 {
            req.candidate_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        } else {
            None
        };

        let mut target_candidate_id = None;
        let mut target_image_path = None;
        let mut target_width = None;
        let mut target_height = None;

        if let Some(ref store) = store_opt {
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
                    anchor_image_path = Some(path_to_clean_string(&resolved_path));
                    anchor_width = Some(cand.width);
                    anchor_height = Some(cand.height);
                }
            }

            let target_cand_id = if let Some(raw_cid) = explicit_target {
                Some(resolve_candidate_id_or_badge(store, &slot.id, raw_cid)?)
            } else if let Some(cid) = store.get_selection(&slot.id)?.state.candidate_id() {
                Some(cid.to_string())
            } else {
                store
                    .list_candidates(&slot.id, false)?
                    .last()
                    .map(|c| c.id.clone())
            };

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
                        target_image_path = Some(path_to_clean_string(&resolved_path));
                        target_width = Some(cand.width);
                        target_height = Some(cand.height);
                    }
                }
            }
        } else if let Some(raw_cid) = explicit_target {
            return Err(UibeniError::NotFound(format!(
                "candidate '{raw_cid}' not found for slot '{}'",
                slot.id
            )));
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
        stage_dir: stage_path.as_deref().map(path_to_clean_string),
        items,
    })
}

struct ValidatedIngestSpec {
    slot_id: String,
    src_path: PathBuf,
    base_image_path: Option<PathBuf>,
    parent_candidate_id: Option<String>,
    ref_slot_id: Option<String>,
    instruction: Option<String>,
    backend: String,
    generation_hop: u32,
    match_canvas: bool,
    feather_region: Option<CropRect>,
    feather_ratio: f32,
    auto_stage: bool,
    auto_lock: bool,
}

struct PreparedIngestArtifact {
    full_path: PathBuf,
    record: CandidateRecord,
    canvas_fit: CanvasFitMode,
    feathered: bool,
    alignment_offset: Option<[i32; 2]>,
    auto_stage: bool,
    auto_lock: bool,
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
    let rt_dir = store.runtime_dir();

    // Phase 1: Validate every item upfront so no orphan files or partial DB rows are written on error.
    let mut specs = Vec::with_capacity(items.len());
    for item in items {
        let slot = plan
            .slots
            .iter()
            .find(|s| s.id == item.slot_id)
            .ok_or_else(|| {
                UibeniError::NotFound(format!("slot '{}' not found in plan", item.slot_id))
            })?;

        let auto_lock = item.auto_lock.unwrap_or(false);
        let auto_stage = item.auto_stage.unwrap_or(false) || auto_lock;

        let src_path = PathBuf::from(&item.image_path);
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
            let parent_hop = cand.generation_hop.max(
                cand.meta
                    .get("generation_hop")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32,
            );
            if parent_hop >= 1 && !item.allow_multi_hop.unwrap_or(true) {
                return Err(UibeniError::Manifest(format!(
                    "parent candidate '{}' is already an edited candidate (generation_hop={}); pass allow_multi_hop=true to permit chained edits",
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

        let (base_image_path, anchor_hop) = if let Some((ref parent, _)) = resolved_parent {
            let p = rt_dir.join(&parent.file_rel_path);
            if p.is_file() {
                (Some(p), 0)
            } else {
                (None, 0)
            }
        } else if let Some(ref anchor_slot) = ref_slot_id {
            match store.resolve_winner_file(anchor_slot)? {
                Some((anchor_cand, path)) => {
                    let hop = anchor_cand.generation_hop.max(
                        anchor_cand
                            .meta
                            .get("generation_hop")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0) as u32,
                    );
                    (Some(path), hop)
                }
                None => (None, 0),
            }
        } else {
            (None, 0)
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

        let backend = item
            .backend
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("nanobanana")
            .to_string();
        let generation_hop = match &resolved_parent {
            Some((_, hop)) => hop + 1,
            None => anchor_hop + 1,
        };

        specs.push(ValidatedIngestSpec {
            slot_id: slot.id.clone(),
            src_path,
            base_image_path,
            parent_candidate_id: resolved_parent.map(|(c, _)| c.id),
            ref_slot_id,
            instruction: item.instruction.clone(),
            backend,
            generation_hop,
            match_canvas: item.match_anchor_canvas.unwrap_or(true),
            feather_region: item.feather_region.clone(),
            feather_ratio: item.feather_ratio.unwrap_or(0.12).clamp(0.02, 0.45),
            auto_stage,
            auto_lock,
        });
    }

    // Phase 2: Parallel image processing, feather blending, PNG encode, and direct-from-image thumb+metrics.
    let base_ts = now_epoch_ms();
    let process_spec =
        |(idx, spec): (usize, ValidatedIngestSpec)| -> Result<PreparedIngestArtifact> {
            let edited_bytes = fs::read(&spec.src_path)?;
            let edited_rgba = image::load_from_memory(&edited_bytes)
                .map_err(|err| {
                    UibeniError::Export(format!(
                        "failed to decode ingest image '{}': {err}",
                        spec.src_path.display()
                    ))
                })?
                .to_rgba8();

            let (final_rgba, canvas_fit, feathered, alignment_offset) =
                if let Some(ref feather_rect) = spec.feather_region {
                    let base_path = spec.base_image_path.as_ref().expect("checked above");
                    let base_rgba = image::open(base_path)
                        .map_err(|err| {
                            UibeniError::Export(format!(
                                "failed to decode base canvas '{}': {err}",
                                base_path.display()
                            ))
                        })?
                        .to_rgba8();
                    let (fitted, fit_mode) =
                        fit_to_base_canvas(&base_rgba, &edited_rgba, Some(feather_rect));
                    let (blended, offset) = composite_feather_region(
                        &base_rgba,
                        &fitted,
                        feather_rect,
                        spec.feather_ratio,
                    );
                    (blended, fit_mode, true, Some([offset.0, offset.1]))
                } else if spec.match_canvas {
                    if let Some(ref base_path) = spec.base_image_path {
                        let (base_w, base_h) =
                            image::image_dimensions(base_path).map_err(|err| {
                                UibeniError::Export(format!(
                                    "failed to inspect base canvas '{}': {err}",
                                    base_path.display()
                                ))
                            })?;
                        if edited_rgba.width() == base_w && edited_rgba.height() == base_h {
                            (edited_rgba, CanvasFitMode::Exact, false, None)
                        } else if should_probe_stretch_fit(
                            edited_rgba.width(),
                            edited_rgba.height(),
                            base_w,
                            base_h,
                        ) {
                            let base_rgba = image::open(base_path)
                                .map_err(|err| {
                                    UibeniError::Export(format!(
                                        "failed to decode base canvas '{}': {err}",
                                        base_path.display()
                                    ))
                                })?
                                .to_rgba8();
                            let (fitted, fit_mode) =
                                fit_to_base_canvas(&base_rgba, &edited_rgba, None);
                            (fitted, fit_mode, false, None)
                        } else {
                            (
                                cover_fit_rgba(&edited_rgba, base_w, base_h),
                                CanvasFitMode::Cover,
                                false,
                                None,
                            )
                        }
                    } else {
                        (edited_rgba, CanvasFitMode::Original, false, None)
                    }
                } else {
                    (edited_rgba, CanvasFitMode::Original, false, None)
                };

            let out_w = final_rgba.width();
            let out_h = final_rgba.height();
            let final_dyn = DynamicImage::ImageRgba8(final_rgba);
            let mut png_bytes = Vec::new();
            final_dyn
                .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
                .map_err(|err| {
                    UibeniError::Export(format!("failed to encode ingested PNG: {err}"))
                })?;

            let candidate_id = format!("cand_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
            let file_rel_path = format!("candidates/{}/{candidate_id}.png", spec.slot_id);
            let full_path = rt_dir.join(&file_rel_path);
            write_atomic(&full_path, &png_bytes)?;
            let sha = sha256_hex(&png_bytes);
            let (dhash, sharpness) =
                match ensure_thumbnail_and_metrics_from_image(&rt_dir, &sha, &final_dyn) {
                    Ok((_, dh, sh)) => (Some(dh), Some(sh)),
                    Err(_) => (None, None),
                };

            let meta = json!({
                "backend": spec.backend,
                "source_kind": "ingest",
                "ref_slot_id": spec.ref_slot_id,
                "parent_candidate_id": spec.parent_candidate_id,
                "generation_hop": spec.generation_hop,
                "instruction": spec.instruction,
                "canvas_fit": canvas_fit.as_str(),
                "feathered": feathered,
                "feather_region": spec.feather_region,
                "alignment_offset": alignment_offset,
                "match_anchor_canvas": spec.match_canvas,
            });
            let recipe = json!({
                "backend": spec.backend,
                "source_kind": "ingest",
                "instruction": spec.instruction,
                "parent_candidate_id": spec.parent_candidate_id,
                "ref_slot_id": spec.ref_slot_id,
                "generation_hop": spec.generation_hop,
                "canvas_fit": canvas_fit.as_str(),
                "feathered": feathered,
                "alignment_offset": alignment_offset,
            });

            let record = CandidateRecord {
                id: candidate_id,
                slot_id: spec.slot_id,
                job_id: None,
                backend: spec.backend.clone(),
                profile_path: format!("ingest:{}", spec.backend),
                file_rel_path,
                sha256: sha,
                width: out_w,
                height: out_h,
                seed: 0,
                rejected: false,
                meta,
                created_at: base_ts + idx as i64,
                dhash,
                sharpness,
                stage: "ingest".to_string(),
                parent_candidate_id: spec.parent_candidate_id,
                generation_hop: spec.generation_hop,
                recipe: Some(recipe),
            };

            Ok(PreparedIngestArtifact {
                full_path,
                record,
                canvas_fit,
                feathered,
                alignment_offset,
                auto_stage: spec.auto_stage,
                auto_lock: spec.auto_lock,
            })
        };

    let processed: Vec<Result<PreparedIngestArtifact>> = if specs.len() > 1 {
        specs
            .into_par_iter()
            .enumerate()
            .map(process_spec)
            .collect()
    } else {
        specs.into_iter().enumerate().map(process_spec).collect()
    };

    let mut artifacts = Vec::with_capacity(processed.len());
    let mut first_err = None;
    for res in processed {
        match res {
            Ok(a) => artifacts.push(a),
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }
    if let Some(err) = first_err {
        for written in &artifacts {
            let _ = fs::remove_file(&written.full_path);
        }
        return Err(err);
    }

    // Phase 3: Single atomic BEGIN IMMEDIATE commit for all candidates + auto_stage/auto_lock + promotion.
    let tx_items: Vec<(CandidateRecord, bool, bool)> = artifacts
        .iter()
        .map(|a| (a.record.clone(), a.auto_stage, a.auto_lock))
        .collect();
    let (tx_results, total_promoted) = match store.insert_candidates_and_stage_batch(&tx_items) {
        Ok(ok) => ok,
        Err(err) => {
            for written in &artifacts {
                let _ = fs::remove_file(&written.full_path);
            }
            return Err(err);
        }
    };

    let mut results = Vec::with_capacity(artifacts.len());
    for (art, (badge, selection)) in artifacts.into_iter().zip(tx_results) {
        results.push(IngestResultItem {
            slot_id: art.record.slot_id,
            candidate_id: art.record.id,
            badge,
            file_path: path_to_clean_string(&art.full_path),
            width: art.record.width,
            height: art.record.height,
            backend: art.record.backend,
            generation_hop: art.record.generation_hop,
            canvas_fit: art.canvas_fit.as_str().to_string(),
            feathered: art.feathered,
            alignment_offset: art.alignment_offset,
            staged: art.auto_stage,
            locked: art.auto_lock,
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

fn cover_crop_rgba(src: &RgbaImage, target_w: u32, target_h: u32) -> RgbaImage {
    let sw = src.width();
    let sh = src.height();
    let target_aspect = f64::from(target_w) / f64::from(target_h.max(1));
    let src_aspect = f64::from(sw) / f64::from(sh.max(1));

    if (src_aspect - target_aspect).abs() > 1e-4 {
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
    }
}

pub fn cover_fit_rgba(src: &RgbaImage, target_w: u32, target_h: u32) -> RgbaImage {
    if src.width() == target_w && src.height() == target_h {
        return src.clone();
    }
    let cropped = cover_crop_rgba(src, target_w, target_h);
    resize_rgba_fast(&cropped, target_w, target_h, ResizeQuality::High).unwrap_or(cropped)
}

fn should_probe_stretch_fit(src_w: u32, src_h: u32, target_w: u32, target_h: u32) -> bool {
    if src_w == 0 || src_h == 0 || target_w == 0 || target_h == 0 {
        return false;
    }
    let src_aspect = f64::from(src_w) / f64::from(src_h);
    let target_aspect = f64::from(target_w) / f64::from(target_h);
    if (src_aspect - target_aspect).abs() <= 1e-4 {
        return false;
    }
    let ratio = (src_aspect / target_aspect).max(target_aspect / src_aspect);
    ratio <= SMALL_ASPECT_DELTA_MAX
}

fn composite_pixel_over_white(px: [u8; 4]) -> [u8; 3] {
    let a = u16::from(px[3]);
    if a == 255 {
        [px[0], px[1], px[2]]
    } else {
        let inv = 255 - a;
        [
            ((u16::from(px[0]) * a + 255 * inv + 127) / 255) as u8,
            ((u16::from(px[1]) * a + 255 * inv + 127) / 255) as u8,
            ((u16::from(px[2]) * a + 255 * inv + 127) / 255) as u8,
        ]
    }
}

fn canvas_alignment_l1_error(
    base: &RgbaImage,
    cand: &RgbaImage,
    exclude_region: Option<&CropRect>,
    compare_alpha: bool,
) -> u64 {
    let w = base.width();
    let h = base.height();
    let ex = exclude_region.map(|rect| {
        let x0 = ((rect.x * f64::from(w)).floor() as u32).min(w);
        let y0 = ((rect.y * f64::from(h)).floor() as u32).min(h);
        let x1 = (((rect.x + rect.w) * f64::from(w)).ceil() as u32).min(w);
        let y1 = (((rect.y + rect.h) * f64::from(h)).ceil() as u32).min(h);
        (x0, y0, x1, y1)
    });

    let compute = |skip: Option<(u32, u32, u32, u32)>| -> Option<u64> {
        let mut sum = 0u64;
        let mut count = 0u64;
        for y in 0..h {
            for x in 0..w {
                if let Some((x0, y0, x1, y1)) = skip {
                    if x >= x0 && x < x1 && y >= y0 && y < y1 {
                        continue;
                    }
                }
                let bp = base.get_pixel(x, y).0;
                let cp = cand.get_pixel(x, y).0;
                let bc = composite_pixel_over_white(bp);
                let cc = composite_pixel_over_white(cp);
                sum += u64::from(bc[0].abs_diff(cc[0]))
                    + u64::from(bc[1].abs_diff(cc[1]))
                    + u64::from(bc[2].abs_diff(cc[2]));
                if compare_alpha {
                    sum += u64::from(bp[3].abs_diff(cp[3]));
                }
                count += 1;
            }
        }
        (sum * 1024).checked_div(count)
    };

    compute(ex).or_else(|| compute(None)).unwrap_or(u64::MAX)
}

pub fn fit_to_base_canvas(
    base: &RgbaImage,
    edited: &RgbaImage,
    exclude_region: Option<&CropRect>,
) -> (RgbaImage, CanvasFitMode) {
    let bw = base.width();
    let bh = base.height();
    if edited.width() == bw && edited.height() == bh {
        return (edited.clone(), CanvasFitMode::Exact);
    }
    if !should_probe_stretch_fit(edited.width(), edited.height(), bw, bh) {
        return (cover_fit_rgba(edited, bw, bh), CanvasFitMode::Cover);
    }

    let scale = ((bw.max(bh) as f32 / 256.0).ceil() as u32).max(1);
    let dw = (bw / scale).max(1);
    let dh = (bh / scale).max(1);

    let base_small = if scale > 1 {
        resize_rgba_fast(base, dw, dh, ResizeQuality::Fast).unwrap_or_else(|_| base.clone())
    } else {
        base.clone()
    };
    let cropped_edited = cover_crop_rgba(edited, bw, bh);
    let cover_small = resize_rgba_fast(&cropped_edited, dw, dh, ResizeQuality::Fast)
        .unwrap_or_else(|_| cropped_edited.clone());
    let stretch_small =
        resize_rgba_fast(edited, dw, dh, ResizeQuality::Fast).unwrap_or_else(|_| edited.clone());

    let both_alpha =
        base_small.pixels().any(|p| p.0[3] < 250) && stretch_small.pixels().any(|p| p.0[3] < 250);
    let cover_err =
        canvas_alignment_l1_error(&base_small, &cover_small, exclude_region, both_alpha);
    let stretch_err =
        canvas_alignment_l1_error(&base_small, &stretch_small, exclude_region, both_alpha);

    if stretch_err < cover_err {
        let fitted = resize_rgba_fast(edited, bw, bh, ResizeQuality::High)
            .unwrap_or_else(|_| edited.clone());
        (fitted, CanvasFitMode::Stretch)
    } else {
        let fitted = resize_rgba_fast(&cropped_edited, bw, bh, ResizeQuality::High)
            .unwrap_or(cropped_edited);
        (fitted, CanvasFitMode::Cover)
    }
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
    let rw = ((rect.w * f64::from(w)).round() as u32).max(1).min(w - rx);
    let rh = ((rect.h * f64::from(h)).round() as u32).max(1).min(h - ry);

    let (dx, dy) = align_translation_outside_region(base, edited, rx, ry, rw, rh);
    let color_stats = estimate_ring_color_transfer(base, edited, rx, ry, rw, rh, dx, dy);

    let color_gains_deltas = color_stats.map(|stats| {
        let mut gains = [1.0f32; 3];
        let mut deltas = [0.0f32; 3];
        for c in 0..3 {
            gains[c] = if stats.edit_std[c] > 4.0 && stats.base_std[c] > 4.0 {
                (stats.base_std[c] / stats.edit_std[c]).clamp(0.86, 1.16)
            } else {
                1.0
            };
            deltas[c] = (stats.base_mean[c] - stats.edit_mean[c]).clamp(-18.0, 18.0);
        }
        (stats.edit_mean, gains, deltas)
    });

    let mut out = base.clone();
    let margin_x = ((rw as f32) * feather_ratio).max(4.0);
    let margin_y = ((rh as f32) * feather_ratio).max(4.0);

    // Precompute 1D raised-cosine horizontal weights once (O(rw) instead of O(rw*rh)).
    let wx_table: Vec<f32> = (0..rw)
        .map(|ix| {
            let tx = (((ix as f32) + 0.5) / margin_x)
                .min((((rw - 1 - ix) as f32) + 0.5) / margin_x)
                .clamp(0.0, 1.0);
            0.5 - 0.5 * (std::f32::consts::PI * tx).cos()
        })
        .collect();

    for y in ry..(ry + rh) {
        let iy = y - ry;
        let ty = (((iy as f32) + 0.5) / margin_y)
            .min((((rh - 1 - iy) as f32) + 0.5) / margin_y)
            .clamp(0.0, 1.0);
        let wy = 0.5 - 0.5 * (std::f32::consts::PI * ty).cos();
        if wy <= 0.0 {
            continue;
        }
        let sy = (y as i32 - dy).clamp(0, h as i32 - 1) as u32;

        for (ix, &wx) in wx_table.iter().enumerate() {
            let alpha = wx * wy;
            if alpha <= 0.0 {
                continue;
            }
            let x = rx + ix as u32;
            let sx = (x as i32 - dx).clamp(0, w as i32 - 1) as u32;
            let bp = base.get_pixel(x, y).0;
            let ep = edited.get_pixel(sx, sy).0;
            let inv = 1.0 - alpha;

            let mut blended = [0u8; 4];
            for c in 0..3 {
                let mut ev = f32::from(ep[c]);
                if let Some((edit_mean, gains, deltas)) = color_gains_deltas {
                    ev = ((ev - edit_mean[c]) * gains[c] + edit_mean[c] + deltas[c])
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
                base, edited, f_outer_x0, f_outer_y0, f_outer_x1, f_outer_y1, f_core_x0, f_core_y0,
                f_core_x1, f_core_y1, dx, dy, step,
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
    use crate::{init_workspace_with_options, InitPreset};
    use tempfile::tempdir;

    fn make_png_bytes(img: &RgbaImage) -> Vec<u8> {
        let mut buf = Vec::new();
        DynamicImage::ImageRgba8(img.clone())
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .expect("encode png");
        buf
    }

    fn base_cand(id: &str, slot_id: &str, rel: &str, bytes: &[u8]) -> CandidateRecord {
        CandidateRecord {
            id: id.to_string(),
            slot_id: slot_id.to_string(),
            job_id: None,
            backend: "novelai".to_string(),
            profile_path: "profiles/nai-v45.yaml".to_string(),
            file_rel_path: rel.to_string(),
            sha256: sha256_hex(bytes),
            width: 120,
            height: 180,
            seed: 1,
            rejected: false,
            meta: json!({}),
            created_at: now_epoch_ms(),
            dhash: None,
            sharpness: None,
            stage: "final".to_string(),
            parent_candidate_id: None,
            generation_hop: 0,
            recipe: None,
        }
    }

    #[test]
    fn ingest_matches_anchor_canvas_enforces_one_hop_and_leaves_no_orphans_on_locked_slot() {
        let dir = tempdir().expect("tempdir");
        init_workspace_with_options(dir.path(), "ingest-test", None, InitPreset::Comfyui)
            .expect("init");

        let mut store = AtelierStore::open(dir.path()).expect("open");
        let anchor_img = RgbaImage::from_pixel(120, 180, Rgba([40, 60, 120, 255]));
        let anchor_bytes = make_png_bytes(&anchor_img);
        let anchor_rel = "candidates/Char_Home_default/cand_anchor01.png";
        write_atomic(&store.runtime_dir().join(anchor_rel), &anchor_bytes).expect("write anchor");
        store
            .insert_candidate_standalone(&base_cand(
                "cand_anchor01",
                "Char_Home_default",
                anchor_rel,
                &anchor_bytes,
            ))
            .expect("insert anchor");
        store
            .lock_pick("Char_Home_default", "cand_anchor01")
            .expect("lock anchor");

        let base_happy_rel = "candidates/Char_Home_smile/cand_happy01.png";
        write_atomic(&store.runtime_dir().join(base_happy_rel), &anchor_bytes)
            .expect("write happy");
        store
            .insert_candidate_standalone(&base_cand(
                "cand_happy01",
                "Char_Home_smile",
                base_happy_rel,
                &anchor_bytes,
            ))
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

        // Multi-hop is trusted by default while accurately tracking generation_hop=2.
        let (hop2_ok, _) = ingest_candidates(
            dir.path(),
            &[IngestItem {
                slot_id: "Char_Home_smile".to_string(),
                image_path: edited_path.to_string_lossy().to_string(),
                parent_candidate_id: Some(first.candidate_id.clone()),
                ..Default::default()
            }],
        )
        .expect("hop-2 must succeed by default under trust-first ingest");
        assert_eq!(hop2_ok.items[0].generation_hop, 2);

        // Explicit allow_multi_hop=false still enforces single-hop guard when requested.
        let multi_hop_err = ingest_candidates(
            dir.path(),
            &[IngestItem {
                slot_id: "Char_Home_smile".to_string(),
                image_path: edited_path.to_string_lossy().to_string(),
                parent_candidate_id: Some(first.candidate_id.clone()),
                allow_multi_hop: Some(false),
                ..Default::default()
            }],
        )
        .expect_err("hop-2 must be blocked when allow_multi_hop=false");
        assert!(multi_hop_err.to_string().contains("generation_hop=1"));

        // Failed validation in multi-item batch leaves zero DB/disk orphans.
        let cands_before = AtelierStore::open(dir.path())
            .unwrap()
            .list_candidates("Char_Home_smile", false)
            .unwrap()
            .len();
        let bad_err = ingest_candidates(
            dir.path(),
            &[
                IngestItem {
                    slot_id: "Char_Home_smile".to_string(),
                    image_path: edited_path.to_string_lossy().to_string(),
                    auto_stage: Some(true),
                    ..Default::default()
                },
                IngestItem {
                    slot_id: "Nonexistent_Slot".to_string(),
                    image_path: edited_path.to_string_lossy().to_string(),
                    ..Default::default()
                },
            ],
        )
        .expect_err("unknown slot in batch must fail upfront");
        assert!(matches!(bad_err, UibeniError::NotFound(_)));
        let cands_after = AtelierStore::open(dir.path())
            .unwrap()
            .list_candidates("Char_Home_smile", false)
            .unwrap()
            .len();
        assert_eq!(
            cands_before, cands_after,
            "failed ingest must leave zero DB/disk orphans"
        );
    }

    #[test]
    fn feather_region_recovers_pixel_shift_and_locks_outer_body_pixels() {
        let w = 160u32;
        let h = 200u32;
        let mut base = RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let stripe = if (x / 12 + y / 12) % 2 == 0 {
                    40u8
                } else {
                    180u8
                };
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
        assert_eq!(blended.get_pixel(5, 5), base.get_pixel(5, 5));
        assert_eq!(blended.get_pixel(150, 190), base.get_pixel(150, 190));
        let center_px = blended.get_pixel(80, 70).0;
        assert!(
            center_px[0] > 180,
            "expected edited core red pixel, got {center_px:?}"
        );
    }

    #[test]
    fn prepare_edit_is_read_only_and_falls_back_to_latest_active_candidate() {
        let dir = tempdir().expect("tempdir");
        init_workspace_with_options(dir.path(), "prep-test", None, InitPreset::Comfyui)
            .expect("init");

        let empty_report = prepare_edit(
            dir.path(),
            &PrepareEditRequest {
                slot_id: Some("Char_Home_default".to_string()),
                ..Default::default()
            },
        )
        .expect("prepare_edit on fresh atelier");
        assert!(!dir.path().join(".uibeni").exists());
        assert_eq!(empty_report.items.len(), 1);
        assert!(empty_report.items[0].target_candidate_id.is_none());
        assert!(empty_report.items[0].target_image_path.is_none());

        let mut store = AtelierStore::open(dir.path()).expect("open");
        let img = RgbaImage::from_pixel(64, 64, Rgba([80, 120, 160, 255]));
        let bytes = make_png_bytes(&img);
        for (cid, ts_offset) in [("cand_first", 0i64), ("cand_latest", 50i64)] {
            let rel = format!("candidates/Char_Home_default/{cid}.png");
            write_atomic(&store.runtime_dir().join(&rel), &bytes).expect("write cand");
            let mut rec = base_cand(cid, "Char_Home_default", &rel, &bytes);
            rec.created_at += ts_offset;
            store.insert_candidate_standalone(&rec).expect("insert");
        }

        let fallback = prepare_edit(
            dir.path(),
            &PrepareEditRequest {
                slot_ids: Some(vec!["Char_Home_default".to_string()]),
                ..Default::default()
            },
        )
        .expect("prepare_edit fallback");
        assert_eq!(
            fallback.items[0].target_candidate_id.as_deref(),
            Some("cand_latest")
        );
        assert!(fallback.items[0].target_image_path.is_some());

        store
            .stage_pick("Char_Home_default", "cand_first")
            .expect("stage first");
        let staged = prepare_edit(
            dir.path(),
            &PrepareEditRequest {
                slot_id: Some("Char_Home_default".to_string()),
                ..Default::default()
            },
        )
        .expect("prepare_edit prefers staged");
        assert_eq!(
            staged.items[0].target_candidate_id.as_deref(),
            Some("cand_first")
        );
    }

    #[test]
    fn fit_to_base_canvas_auto_picks_stretch_vs_cover_for_minor_aspect_delta() {
        // Simulate NAI 832x1216 (13:19) downscaled by 4 -> 208x304 vs NB3 2:3 -> 208x312 (2.6% delta).
        let (bw, bh) = (208u32, 304u32);
        let (ew, eh) = (208u32, 312u32);
        let mut base = RgbaImage::from_pixel(bw, bh, Rgba([0, 0, 0, 0]));
        for y in 20..(bh - 20) {
            for x in 24..(bw - 24) {
                let band = if y % 28 < 14 { 210u8 } else { 55u8 };
                let col = if x % 32 < 16 { 180u8 } else { 70u8 };
                base.put_pixel(x, y, Rgba([band, col, ((y * 255) / bh) as u8, 255]));
            }
        }

        // Case 1: NB3-style vertical stretch onto 2:3 opaque white canvas + edited face region.
        let mut base_on_white = RgbaImage::new(bw, bh);
        for y in 0..bh {
            for x in 0..bw {
                let c = composite_pixel_over_white(base.get_pixel(x, y).0);
                base_on_white.put_pixel(x, y, Rgba([c[0], c[1], c[2], 255]));
            }
        }
        let mut stretched =
            resize_rgba_fast(&base_on_white, ew, eh, ResizeQuality::High).expect("stretch");
        for y in 55..95 {
            for x in 75..133 {
                stretched.put_pixel(x, y, Rgba([240, 40, 90, 255]));
            }
        }
        let face_rect = CropRect {
            x: 0.34,
            y: 0.16,
            w: 0.32,
            h: 0.18,
        };
        let (fitted_s, mode_s) = fit_to_base_canvas(&base, &stretched, Some(&face_rect));
        assert_eq!(mode_s, CanvasFitMode::Stretch);
        assert_eq!(fitted_s.dimensions(), (bw, bh));

        // Case 2: Padded 2:3 canvas (4px top/bottom bars, center matches base 1:1) -> Cover must win.
        let mut padded = RgbaImage::from_pixel(ew, eh, Rgba([255, 255, 255, 255]));
        for y in 0..bh {
            for x in 0..bw {
                padded.put_pixel(x, y + 4, *base_on_white.get_pixel(x, y));
            }
        }
        let (fitted_c, mode_c) = fit_to_base_canvas(&base, &padded, Some(&face_rect));
        assert_eq!(mode_c, CanvasFitMode::Cover);
        assert_eq!(fitted_c.dimensions(), (bw, bh));

        // Case 3: Wide aspect mismatch (>8%) stays Cover to prevent anatomical distortion.
        let wide = RgbaImage::from_pixel(260, 260, Rgba([120, 120, 120, 255]));
        let (_, mode_w) = fit_to_base_canvas(&base, &wide, None);
        assert_eq!(mode_w, CanvasFitMode::Cover);
    }

    #[test]
    fn ingest_allows_cross_slot_two_hop_provenance_and_records_stretch_fit() {
        let dir = tempdir().expect("tempdir");
        init_workspace_with_options(dir.path(), "two-hop-test", None, InitPreset::Comfyui)
            .expect("init");

        let (bw, bh) = (104u32, 152u32);
        let (ew, eh) = (104u32, 156u32);
        let mut anchor_img = RgbaImage::new(bw, bh);
        for y in 0..bh {
            for x in 0..bw {
                let v = if (x / 10 + y / 10) % 2 == 0 { 45 } else { 205 };
                anchor_img.put_pixel(x, y, Rgba([v, (y as u8).wrapping_mul(2), 140, 255]));
            }
        }
        let anchor_bytes = make_png_bytes(&anchor_img);

        let mut store = AtelierStore::open(dir.path()).expect("open");
        let anchor_rel = "candidates/Char_Home_default/cand_anchor01.png";
        write_atomic(&store.runtime_dir().join(anchor_rel), &anchor_bytes).expect("write anchor");
        let mut anchor_rec = base_cand(
            "cand_anchor01",
            "Char_Home_default",
            anchor_rel,
            &anchor_bytes,
        );
        anchor_rec.width = bw;
        anchor_rec.height = bh;
        store
            .insert_candidate_standalone(&anchor_rec)
            .expect("insert anchor");
        store
            .lock_pick("Char_Home_default", "cand_anchor01")
            .expect("lock anchor");
        drop(store);

        // Hop 1: NB3 outfit variant on Char_School_default derived from Char_Home_default (stretched 2:3).
        let hop1_src = resize_rgba_fast(&anchor_img, ew, eh, ResizeQuality::High).expect("stretch");
        let hop1_path = dir.path().join("school_nb3.png");
        fs::write(&hop1_path, make_png_bytes(&hop1_src)).expect("write hop1");

        let (hop1_rep, _) = ingest_candidates(
            dir.path(),
            &[IngestItem {
                slot_id: "Char_School_default".to_string(),
                image_path: hop1_path.to_string_lossy().to_string(),
                ref_slot_id: Some("Char_Home_default".to_string()),
                auto_stage: Some(true),
                ..Default::default()
            }],
        )
        .expect("hop-1 outfit ingest");
        assert_eq!(hop1_rep.items[0].generation_hop, 1);
        assert_eq!(hop1_rep.items[0].canvas_fit, "stretch");
        assert_eq!(
            (hop1_rep.items[0].width, hop1_rep.items[0].height),
            (bw, bh)
        );

        // Hop 2: NB3 emotion variant on Char_School_smile depending on @winner(Char_School_default).
        let hop2_path = dir.path().join("school_smile_nb3.png");
        fs::write(&hop2_path, make_png_bytes(&hop1_src)).expect("write hop2");
        let (hop2_rep, _) = ingest_candidates(
            dir.path(),
            &[IngestItem {
                slot_id: "Char_School_smile".to_string(),
                image_path: hop2_path.to_string_lossy().to_string(),
                auto_stage: Some(true),
                ..Default::default()
            }],
        )
        .expect("cross-slot hop-2 emotion ingest must succeed without allow_multi_hop");
        assert_eq!(hop2_rep.items[0].generation_hop, 2);
        assert_eq!(hop2_rep.items[0].canvas_fit, "stretch");
    }
}
