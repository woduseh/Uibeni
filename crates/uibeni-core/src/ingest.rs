use crate::{
    comfyui::sha256_hex,
    error::{Result, UibeniError},
    imgops::{
        ensure_thumbnail_and_metrics_from_image, fit_dimensions, resize_rgba_fast, ResizeQuality,
    },
    manifest::{load_manifest, SelectionState, SlotRole},
    paths::path_to_clean_string,
    planner::resolve_slot_plan,
    profile::resolve_review_inputs,
    service::{merge_slot_ids, resolve_candidate_id_or_badge},
    store::{now_epoch_ms, AtelierStore, CandidateRecord},
    write_atomic,
};
use image::{
    imageops::{crop_imm, overlay},
    DynamicImage, ImageFormat, Rgba, RgbaImage,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap},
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasFitPolicy {
    #[default]
    Cover,
    Contain,
    None,
    Stretch,
}

impl CanvasFitPolicy {
    pub fn parse_opt(raw: Option<&str>, match_anchor_canvas: Option<bool>) -> Result<Self> {
        if let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) {
            return match s.to_ascii_lowercase().as_str() {
                "cover" => Ok(Self::Cover),
                "contain" => Ok(Self::Contain),
                "none" | "original" => Ok(Self::None),
                "stretch" => Ok(Self::Stretch),
                other => Err(UibeniError::Manifest(format!(
                    "unsupported canvas_fit '{other}' (expected 'cover', 'contain', 'none', or 'stretch')"
                ))),
            };
        }
        if match_anchor_canvas == Some(false) {
            Ok(Self::None)
        } else {
            Ok(Self::Cover)
        }
    }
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
    pub canvas_fit: Option<String>,
    #[serde(default)]
    pub auto_stage: Option<bool>,
    #[serde(default)]
    pub auto_lock: Option<bool>,
}

impl IngestItem {
    fn explicit_ref_slot(&self) -> Option<&str> {
        self.ref_slot_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
    }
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
    pub canvas_fit: String,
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

fn first_selected_anchor(
    store: &AtelierStore,
    dependencies: &[String],
) -> Result<Option<(CandidateRecord, PathBuf)>> {
    for id in dependencies {
        if let Some(winner) = store.resolve_winner_file(id)? {
            return Ok(Some(winner));
        }
    }
    Ok(None)
}

pub fn prepare_edit(workspace_dir: &Path, req: &PrepareEditRequest) -> Result<PrepareEditReport> {
    let manifest = load_manifest(workspace_dir)?;
    let mut plan = resolve_slot_plan(&manifest)?;
    let requested_ids = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref())
        .filter(|ids| !ids.is_empty())
        .ok_or_else(|| {
            UibeniError::Manifest("prepare_edit requires 'slot_id' or non-empty 'slot_ids'".into())
        })?;
    let explicit_target = req
        .candidate_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let static_refs = resolve_review_inputs(workspace_dir, &manifest, &mut plan, &requested_ids);

    let stage_path = req
        .stage_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    // Resolve every requested slot and badge before copying even the first REF.
    let mut copies = Vec::new();
    let mut output_path = |src: &Path, name: String| {
        let Some(dir) = &stage_path else {
            return path_to_clean_string(src);
        };
        let ext = src.extension().and_then(|s| s.to_str()).unwrap_or("png");
        let dest = dir.join(format!("{name}.{ext}"));
        copies.push((src.to_owned(), dest.clone()));
        path_to_clean_string(&dest)
    };

    let store_opt = AtelierStore::open_read_only(workspace_dir)?;
    let snapshot = store_opt
        .as_ref()
        .map(AtelierStore::begin_read_snapshot)
        .transpose()?;
    let mut items = Vec::with_capacity(requested_ids.len());
    for slot_id in &requested_ids {
        let slot = plan
            .slots
            .iter()
            .find(|s| &s.id == slot_id)
            .ok_or_else(|| UibeniError::NotFound(format!("slot '{slot_id}' not found in plan")))?;

        let mut anchor_slot_id = slot.depends_on.first().cloned();
        let mut anchor_candidate_id = None;
        let mut anchor_image_path = None;
        let mut anchor_width = None;
        let mut anchor_height = None;

        let mut target_candidate_id = None;
        let mut target_image_path = None;
        let mut target_width = None;
        let mut target_height = None;

        if let Some(ref store) = store_opt {
            let target = if let Some(raw_cid) = explicit_target {
                let cid = resolve_candidate_id_or_badge(store, &slot.id, raw_cid)?;
                Some(store.get_candidate(&cid)?.ok_or_else(|| {
                    UibeniError::NotFound(format!(
                        "candidate '{raw_cid}' not found for slot '{}'",
                        slot.id
                    ))
                })?)
            } else if let Some(cid) = store.get_selection(&slot.id)?.state.candidate_id() {
                store.get_candidate(cid)?
            } else {
                store.list_candidates(&slot.id, false)?.pop()
            };
            if let Some(cand) = target {
                if cand.slot_id != slot.id {
                    return Err(UibeniError::Manifest(format!(
                        "candidate '{}' belongs to slot '{}', not '{}'",
                        cand.id, cand.slot_id, slot.id
                    )));
                }
                let src_path = store.runtime_dir().join(&cand.file_rel_path);
                if src_path.is_file() {
                    target_image_path = Some(output_path(
                        &src_path,
                        format!("{}__TARGET_{}", slot.id, cand.id),
                    ));
                    target_candidate_id = Some(cand.id);
                    target_width = Some(cand.width);
                    target_height = Some(cand.height);
                } else if explicit_target.is_some() {
                    return Err(UibeniError::NotFound(format!(
                        "candidate '{}' image file '{}' is missing",
                        cand.id,
                        src_path.display()
                    )));
                }
            }

            if let Some((cand, src_path)) = first_selected_anchor(store, &slot.depends_on)? {
                anchor_slot_id = Some(cand.slot_id);
                anchor_candidate_id = Some(cand.id);
                anchor_image_path = Some(output_path(&src_path, format!("{}__REF", slot.id)));
                anchor_width = Some(cand.width);
                anchor_height = Some(cand.height);
            }
        } else if let Some(raw_cid) = explicit_target {
            return Err(UibeniError::NotFound(format!(
                "candidate '{raw_cid}' not found for slot '{}'",
                slot.id
            )));
        }
        if let Some(image) = static_refs
            .get(&slot.id)
            .filter(|_| anchor_image_path.is_none())
        {
            anchor_slot_id = None;
            anchor_image_path = Some(output_path(image, format!("{}__REF", slot.id)));
            if let Ok((width, height)) = image::image_dimensions(image) {
                anchor_width = Some(width);
                anchor_height = Some(height);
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

    drop(snapshot);
    if let Some(ref dir) = stage_path {
        fs::create_dir_all(dir)?;
    }
    for (src, dest) in copies {
        fs::copy(src, dest)?;
    }
    Ok(PrepareEditReport {
        stage_dir: stage_path.as_deref().map(path_to_clean_string),
        items,
    })
}

struct ValidatedIngestSpec {
    slot_id: String,
    src_path: PathBuf,
    base_dimensions: Option<(u32, u32)>,
    parent_candidate_id: Option<String>,
    ref_slot_id: Option<String>,
    instruction: Option<String>,
    backend: String,
    generation_hop: u32,
    fit_policy: CanvasFitPolicy,
    auto_stage: bool,
    auto_lock: bool,
}

struct PreparedIngestArtifact {
    full_path: PathBuf,
    record: CandidateRecord,
    applied_fit: &'static str,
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
    let mut plan = resolve_slot_plan(&manifest)?;
    // Keep the manifest's recipe default separate from profile references
    // that may have no selected candidate at all.
    let by_id: HashMap<_, _> = plan
        .slots
        .iter()
        .enumerate()
        .map(|(idx, slot)| (&slot.id, idx))
        .collect();
    let mut targets = Vec::with_capacity(items.len());
    for item in items {
        let &idx = by_id.get(&item.slot_id).ok_or_else(|| {
            UibeniError::NotFound(format!("slot '{}' not found in plan", item.slot_id))
        })?;
        targets.push((item, idx, plan.slots[idx].depends_on.first().cloned()));
    }
    // Use the same @winner dependencies as prepare_edit. Static style images
    // may be useful for review but must never determine an edit's canvas.
    let automatic_slots = items
        .iter()
        .filter(|item| item.parent_candidate_id.is_none() && item.explicit_ref_slot().is_none())
        .map(|item| &item.slot_id);
    resolve_review_inputs(workspace_dir, &manifest, &mut plan, automatic_slots);
    let mut store = AtelierStore::open(workspace_dir)?;
    let rt_dir = store.runtime_dir();

    // Phase 1: Validate every item upfront so no orphan files or partial DB rows are written on error.
    let mut specs = Vec::with_capacity(items.len());
    for (item, idx, manifest_ref) in targets {
        let slot = &plan.slots[idx];

        let auto_lock = item.auto_lock.unwrap_or(false);
        let auto_stage = item.auto_stage.unwrap_or(false) || auto_lock;
        let fit_policy =
            CanvasFitPolicy::parse_opt(item.canvas_fit.as_deref(), item.match_anchor_canvas)?;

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
            Some(cand)
        } else {
            None
        };

        let explicit_ref = item.explicit_ref_slot();
        let anchor = if resolved_parent.is_some() {
            None
        } else if let Some(id) = explicit_ref {
            store.resolve_winner_file(id)?
        } else {
            first_selected_anchor(&store, &slot.depends_on)?
        };
        let anchor = anchor.as_ref().map(|(candidate, _)| candidate);
        let ref_slot_id = explicit_ref
            .map(str::to_owned)
            .or_else(|| anchor.map(|cand| cand.slot_id.clone()))
            .or(manifest_ref);
        let source = resolved_parent.as_ref().or(anchor);
        let base_dimensions = source.map(|cand| (cand.width, cand.height));
        let generation_hop = source
            .map_or(0, |cand| cand.generation_hop)
            .saturating_add(1);

        let backend = item
            .backend
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("nanobanana")
            .to_string();
        specs.push(ValidatedIngestSpec {
            slot_id: slot.id.clone(),
            src_path,
            base_dimensions,
            parent_candidate_id: resolved_parent.map(|c| c.id),
            ref_slot_id,
            instruction: item.instruction.clone(),
            backend,
            generation_hop,
            fit_policy,
            auto_stage,
            auto_lock,
        });
    }

    // Phase 2: Parallel image processing, deterministic non-distorting canvas alignment, PNG encode, and thumb+metrics.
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

            let (final_rgba, applied_fit) =
                align_canvas_rgba(edited_rgba, spec.base_dimensions, spec.fit_policy);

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

            let recipe = json!({
                "backend": spec.backend,
                "source_kind": "ingest",
                "instruction": spec.instruction,
                "parent_candidate_id": spec.parent_candidate_id,
                "ref_slot_id": spec.ref_slot_id,
                "generation_hop": spec.generation_hop,
                "canvas_fit": applied_fit,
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
                meta: recipe.clone(),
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
                applied_fit,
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
            canvas_fit: art.applied_fit.to_string(),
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

fn align_canvas_rgba(
    src: RgbaImage,
    base_dims: Option<(u32, u32)>,
    policy: CanvasFitPolicy,
) -> (RgbaImage, &'static str) {
    let Some((target_w, target_h)) = base_dims.filter(|(w, h)| *w > 0 && *h > 0) else {
        return (src, "original");
    };
    if policy == CanvasFitPolicy::None {
        return (src, "original");
    }
    if src.width() == target_w && src.height() == target_h {
        return (src, "exact");
    }
    match policy {
        CanvasFitPolicy::Cover => (cover_fit_rgba(&src, target_w, target_h), "cover"),
        CanvasFitPolicy::Contain => (contain_fit_rgba(&src, target_w, target_h), "contain"),
        CanvasFitPolicy::Stretch => {
            let stretched =
                resize_rgba_fast(&src, target_w, target_h, ResizeQuality::High).unwrap_or(src);
            (stretched, "stretch")
        }
        CanvasFitPolicy::None => (src, "original"),
    }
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

fn contain_fit_rgba(src: &RgbaImage, target_w: u32, target_h: u32) -> RgbaImage {
    let scale = (f64::from(target_w) / f64::from(src.width().max(1)))
        .min(f64::from(target_h) / f64::from(src.height().max(1)));
    let dw = ((f64::from(src.width()) * scale).round() as u32).clamp(1, target_w);
    let dh = ((f64::from(src.height()) * scale).round() as u32).clamp(1, target_h);
    let _ = fit_dimensions;
    let fitted = resize_rgba_fast(src, dw, dh, ResizeQuality::High).unwrap_or_else(|_| src.clone());
    let mut canvas = RgbaImage::from_pixel(target_w, target_h, Rgba([0, 0, 0, 0]));
    let ox = i64::from((target_w - fitted.width()) / 2);
    let oy = i64::from((target_h - fitted.height()) / 2);
    overlay(&mut canvas, &fitted, ox, oy);
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{init_workspace_with_options, InitPreset};
    use tempfile::tempdir;

    #[test]
    fn prepare_edit_is_read_only_and_falls_back_to_latest_active_candidate() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(dir.path(), "prep-test", None, InitPreset::Comfyui).unwrap();

        let empty_prep = prepare_edit(
            dir.path(),
            &PrepareEditRequest {
                slot_id: Some("Char_Home_smile".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!dir.path().join(".uibeni").exists());
        assert_eq!(empty_prep.items.len(), 1);
        assert!(empty_prep.items[0].target_candidate_id.is_none());

        let src = dir.path().join("raw.png");
        RgbaImage::from_pixel(64, 96, Rgba([200, 100, 50, 255]))
            .save(&src)
            .unwrap();
        ingest_candidates(
            dir.path(),
            &[IngestItem {
                slot_id: "Char_Home_smile".into(),
                image_path: src.to_string_lossy().into_owned(),
                auto_stage: Some(false),
                ..Default::default()
            }],
        )
        .unwrap();

        let prep = prepare_edit(
            dir.path(),
            &PrepareEditRequest {
                slot_id: Some("Char_Home_smile".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(prep.items[0].target_candidate_id.is_some());
        assert_eq!(prep.items[0].target_width, Some(64));
        assert_eq!(prep.items[0].target_height, Some(96));
    }

    #[test]
    fn ingest_never_silently_stretches_minor_aspect_delta_and_supports_multi_hop() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(dir.path(), "ingest-test", None, InitPreset::Comfyui).unwrap();

        // Anchor 832x1216
        let anchor_src = dir.path().join("anchor.png");
        RgbaImage::from_pixel(832, 1216, Rgba([40, 80, 120, 255]))
            .save(&anchor_src)
            .unwrap();
        ingest_candidates(
            dir.path(),
            &[IngestItem {
                slot_id: "Char_Home_default".into(),
                image_path: anchor_src.to_string_lossy().into_owned(),
                auto_stage: Some(true),
                ..Default::default()
            }],
        )
        .unwrap();

        // Derived 832x1248 (minor 2.6% delta): defaults to distortion-free 'cover', NOT silent 'stretch'!
        let edit_src = dir.path().join("edit.png");
        RgbaImage::from_pixel(832, 1248, Rgba([50, 90, 130, 255]))
            .save(&edit_src)
            .unwrap();
        let (rep1, _) = ingest_candidates(
            dir.path(),
            &[IngestItem {
                slot_id: "Char_Home_smile".into(),
                image_path: edit_src.to_string_lossy().into_owned(),
                auto_stage: Some(true),
                ..Default::default()
            }],
        )
        .unwrap();
        assert_eq!(rep1.items[0].canvas_fit, "cover");
        assert_eq!((rep1.items[0].width, rep1.items[0].height), (832, 1216));

        // Chained 2nd-hop edit (e.g. matting pass) works with zero extra flags!
        let matte_src = dir.path().join("matte.png");
        RgbaImage::from_pixel(832, 1216, Rgba([50, 90, 130, 0]))
            .save(&matte_src)
            .unwrap();
        let (rep2, _) = ingest_candidates(
            dir.path(),
            &[IngestItem {
                slot_id: "Char_Home_smile".into(),
                image_path: matte_src.to_string_lossy().into_owned(),
                parent_candidate_id: Some(rep1.items[0].candidate_id.clone()),
                backend: Some("birefnet-matte".into()),
                auto_stage: Some(true),
                ..Default::default()
            }],
        )
        .unwrap();
        assert_eq!(rep2.items[0].canvas_fit, "exact");
        assert_eq!(rep2.items[0].generation_hop, 3);
    }
}
