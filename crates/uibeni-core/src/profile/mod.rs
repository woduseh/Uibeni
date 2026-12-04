pub mod comfyui;
pub mod novelai;
pub mod prompt;

pub use comfyui::{
    apply_resolved_json_bindings, compile_ui_workflow_to_api,
    extract_comfy_workflow_preflight_checks, lint_comfyui_spec, load_comfy_workflow,
    parse_comfy_binding_path, parse_comfy_node_selector, parse_comfy_workflow_json,
    resolve_comfy_node_selector, resolve_comfyui_output_node, resolve_comfyui_spec,
    resolve_comfyui_spec_with_workflow,
};
pub use novelai::{
    estimate_novelai_anlas, lint_novelai_spec, novelai_effective_model, novelai_is_medium_effort,
    novelai_is_v5_precise_reference_model, novelai_supports_precise_reference,
    novelai_variety_sigma, resolve_novelai_reference_caption, resolve_novelai_spec,
};
pub use prompt::{
    extract_and_apply_inline_negatives, lint_prompt_pair, merge_negative_prompts,
    normalize_prompt_commas, render_slot_template, split_prompt_segments,
    split_top_level_comma_segments, PromptLintWarning,
};

use crate::{
    error::{Result, UibeniError},
    manifest::{sanitize_workspace_rel_path, validate_identifier, StudioManifest},
    planner::{extract_winner_refs, ResolvedSlot},
    store::CropRect,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub const NOVELAI_SAMPLERS: &[&str] = &[
    "k_euler_ancestral",
    "k_euler",
    "k_dpmpp_2s_ancestral",
    "k_dpmpp_2m_sde",
    "k_dpmpp_2m",
    "k_dpmpp_sde",
];
pub const NOVELAI_EFFORTS: &[&str] = &["high", "medium"];
pub const NOVELAI_MEDIUM_EFFORT_MODEL: &str = "nai-diffusion-5-full-medium";
pub const NOVELAI_VARIETY_BASE_SIGMA: f64 = 58.0;
pub const NOVELAI_VARIETY_SIGMA_1MP: f64 = 59.04722600415217;

// https://docs.novelai.net/en/subscription (2026-11-20): Opus free tier caps at 28 steps and 1024x1024 area.
pub const NOVELAI_FREE_MAX_STEPS: u32 = 28;
pub const NOVELAI_FREE_MAX_PIXELS: u64 = 1024 * 1024;
// https://docs.novelai.net/en/image/precisereference (2026-11-30): Precise Reference supports V4.5 (Full/Curated) and V5 (Full/Curated; +5 Anlas/ref, V5 strength 0..=5).
pub const NOVELAI_REFERENCE_ANLAS: u32 = 5;
pub const NOVELAI_V45_MAX_REF_STRENGTH: f64 = 1.0;
pub const NOVELAI_V5_MAX_REF_STRENGTH: f64 = 5.0;
pub const NOVELAI_MAX_CHARACTERS: usize = 6;
pub const NOVELAI_DEFAULT_JITTER_MIN_MS: u64 = 1500;
pub const NOVELAI_DEFAULT_JITTER_MAX_MS: u64 = 3500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "backend", rename_all = "snake_case")]
pub enum RenderProfile {
    Novelai(Box<NovelAiProfile>),
    Comfyui(ComfyUiProfile),
}

impl RenderProfile {
    pub fn backend_name(&self) -> &'static str {
        match self {
            Self::Novelai(_) => "novelai",
            Self::Comfyui(_) => "comfyui",
        }
    }

    pub fn refine_profile(&self) -> Option<&str> {
        match self {
            Self::Novelai(nai) => nai.refine_profile.as_deref(),
            Self::Comfyui(comfy) => comfy.refine_profile.as_deref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Position2D {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum CharacterPositionInput {
    Auto(String),
    Fixed(Position2D),
}

fn deserialize_optional_position<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Position2D>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = Option::<CharacterPositionInput>::deserialize(deserializer)?;
    match opt {
        None => Ok(None),
        Some(CharacterPositionInput::Fixed(pos)) => Ok(Some(pos)),
        Some(CharacterPositionInput::Auto(s)) if s.trim().eq_ignore_ascii_case("auto") => Ok(None),
        Some(CharacterPositionInput::Auto(other)) => Err(serde::de::Error::custom(format!(
            "invalid character position '{other}' (expected {{ x, y }} or 'auto')"
        ))),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NovelAiCharacterSpec {
    pub prompt: String,
    #[serde(default)]
    pub negative_prompt: String,
    #[serde(default, deserialize_with = "deserialize_optional_position")]
    pub position: Option<Position2D>,
    #[serde(default)]
    pub optional: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum CropRectInput {
    Object(CropRect),
    Tuple([f64; 4]),
}

fn deserialize_optional_crop_rect<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<CropRect>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = Option::<CropRectInput>::deserialize(deserializer)?;
    Ok(opt.map(|input| match input {
        CropRectInput::Object(rect) => rect,
        CropRectInput::Tuple([x, y, w, h]) => CropRect { x, y, w, h },
    }))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NovelAiReferenceSpec {
    pub source: String,
    #[serde(default = "default_ref_strength")]
    pub strength: f64,
    #[serde(default)]
    pub secondary_strength: f64,
    #[serde(default = "default_info_extracted")]
    pub information_extracted: f64,
    #[serde(default = "default_ref_description")]
    pub description: String,
    #[serde(default)]
    pub prefer_same_outfit: Option<bool>,
    #[serde(default)]
    pub optional: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_crop_rect")]
    pub crop: Option<CropRect>,
}

// NovelAI V4.5 Precise Reference stiffens facial expressions at strength >= 0.9.
fn default_ref_strength() -> f64 {
    0.65
}

fn default_info_extracted() -> f64 {
    1.0
}

fn default_ref_description() -> String {
    "character&style".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NovelAiImg2ImgSpec {
    pub source: String,
    #[serde(default = "default_img2img_strength")]
    pub strength: f64,
    #[serde(default)]
    pub noise: f64,
    #[serde(default)]
    pub optional: bool,
}

fn default_img2img_strength() -> f64 {
    0.62
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NovelAiProfile {
    #[serde(default = "default_nai_model")]
    pub model: String,
    #[serde(default = "default_nai_width")]
    pub width: u32,
    #[serde(default = "default_nai_height")]
    pub height: u32,
    #[serde(default = "default_nai_steps")]
    pub steps: u32,
    #[serde(default = "default_nai_scale")]
    pub scale: f64,
    #[serde(default = "default_nai_sampler")]
    pub sampler: String,
    #[serde(default = "default_nai_noise_schedule")]
    pub noise_schedule: String,
    #[serde(default = "default_nai_cfg_rescale")]
    pub cfg_rescale: f64,
    #[serde(default = "default_nai_quality_toggle")]
    pub quality_toggle: bool,
    #[serde(default)]
    pub uc_preset: u8,
    #[serde(default)]
    pub variety_plus: bool,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default = "default_nai_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_nai_jitter_min_ms")]
    pub jitter_min_ms: u64,
    #[serde(default = "default_nai_jitter_max_ms")]
    pub jitter_max_ms: u64,
    pub base_caption: String,
    #[serde(default)]
    pub negative_prompt: String,
    #[serde(default)]
    pub characters: Vec<NovelAiCharacterSpec>,
    #[serde(default)]
    pub reference_images: Vec<NovelAiReferenceSpec>,
    #[serde(default)]
    pub img2img: Option<NovelAiImg2ImgSpec>,
    #[serde(default)]
    pub refine_profile: Option<String>,
}

fn default_nai_model() -> String {
    "nai-diffusion-5-full".to_string()
}
fn default_nai_width() -> u32 {
    832
}
fn default_nai_height() -> u32 {
    1216
}
fn default_nai_steps() -> u32 {
    28
}
fn default_nai_scale() -> f64 {
    5.2
}
fn default_nai_sampler() -> String {
    "k_euler_ancestral".to_string()
}
fn default_nai_noise_schedule() -> String {
    "karras".to_string()
}
fn default_nai_cfg_rescale() -> f64 {
    0.3
}
fn default_nai_quality_toggle() -> bool {
    true
}
fn default_nai_timeout_ms() -> u64 {
    120_000
}
fn default_nai_jitter_min_ms() -> u64 {
    NOVELAI_DEFAULT_JITTER_MIN_MS
}
fn default_nai_jitter_max_ms() -> u64 {
    NOVELAI_DEFAULT_JITTER_MAX_MS
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum ComfyBindingValue {
    ImageSpec {
        image: String,
        #[serde(default)]
        fallback: Option<String>,
        #[serde(default)]
        optional: bool,
    },
    Bool(bool),
    Int(i64),
    Float(f64),
    Template(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComfyUiProfile {
    pub workflow: String,
    #[serde(default)]
    pub output_node: Option<String>,
    #[serde(default)]
    pub batch_size_binding: Option<String>,
    #[serde(default = "default_comfy_max_batch_size")]
    pub max_batch_size: u32,
    #[serde(default)]
    pub refine_profile: Option<String>,
    #[serde(default = "default_comfy_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_comfy_poll_interval_ms")]
    pub poll_interval_ms: u64,
    #[serde(default)]
    pub bindings: BTreeMap<String, ComfyBindingValue>,
}

fn default_comfy_max_batch_size() -> u32 {
    4
}
fn default_comfy_timeout_ms() -> u64 {
    300_000
}
fn default_comfy_poll_interval_ms() -> u64 {
    1000
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageBindingRef {
    ImageFile(String),
    WinnerSlot(String),
    ParentCandidate,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResolvedNovelAiRef {
    pub source: ImageBindingRef,
    pub strength: f64,
    pub secondary_strength: f64,
    pub information_extracted: f64,
    pub description: String,
    pub crop: Option<CropRect>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResolvedNovelAiImg2Img {
    pub source: ImageBindingRef,
    pub strength: f64,
    pub noise: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResolvedNovelAiCharacter {
    pub prompt: String,
    pub negative_prompt: String,
    pub position: Option<Position2D>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedNovelAiSpec {
    pub model: String,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub scale: f64,
    pub sampler: String,
    pub noise_schedule: String,
    pub cfg_rescale: f64,
    pub quality_toggle: bool,
    pub uc_preset: u8,
    pub variety_plus: bool,
    pub effort: Option<String>,
    pub timeout_ms: u64,
    pub jitter_min_ms: u64,
    pub jitter_max_ms: u64,
    pub base_caption: String,
    pub negative_prompt: String,
    pub characters: Vec<ResolvedNovelAiCharacter>,
    pub references: Vec<ResolvedNovelAiRef>,
    pub img2img: Option<ResolvedNovelAiImg2Img>,
    pub estimated_anlas: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedComfyValue {
    Json(Value),
    Seed { offset: i64 },
    Image(ImageBindingRef),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedComfyBinding {
    pub node_id: String,
    pub field: String,
    pub value: ResolvedComfyValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComfyNodeSelector {
    Id(String),
    Title(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedComfyUiSpec {
    pub workflow_rel_path: String,
    pub output_node: Option<String>,
    pub batch_size_target: Option<(String, String)>,
    pub timeout_ms: u64,
    pub poll_interval_ms: u64,
    pub workflow_template: BTreeMap<String, Value>,
    pub bindings: Vec<ResolvedComfyBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComfyWorkflowNodeCheck {
    pub node_id: String,
    pub class_type: String,
    pub combo_inputs: Vec<(String, String)>,
}

pub fn resolve_slot_profile_path(
    manifest: &StudioManifest,
    slot: &ResolvedSlot,
    override_profile: Option<&str>,
) -> Result<String> {
    let raw = override_profile
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(slot.profile.as_deref())
        .or(manifest.default_profile.as_deref())
        .ok_or_else(|| {
            UibeniError::Profile(format!(
                "slot '{}' has no profile and manifest has no default_profile",
                slot.id
            ))
        })?;
    sanitize_workspace_rel_path(raw)
}

pub fn resolve_slot_refine_profile_path(
    manifest: &StudioManifest,
    slot: &ResolvedSlot,
    primary_profile: Option<&RenderProfile>,
    override_profile: Option<&str>,
) -> Result<String> {
    let raw = override_profile
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(slot.refine_profile.as_deref())
        .or_else(|| primary_profile.and_then(RenderProfile::refine_profile))
        .or(manifest.default_refine_profile.as_deref())
        .ok_or_else(|| {
            UibeniError::Profile(format!(
                "slot '{}' has no refine_profile configured (pass 'profile' or set refine_profile/default_refine_profile)",
                slot.id
            ))
        })?;
    sanitize_workspace_rel_path(raw)
}

pub fn load_profile(workspace_dir: &Path, rel_path: &str) -> Result<RenderProfile> {
    let (profile, _) = load_profile_with_deps(workspace_dir, rel_path)?;
    Ok(profile)
}

pub fn load_profile_with_deps(
    workspace_dir: &Path,
    rel_path: &str,
) -> Result<(RenderProfile, Vec<PathBuf>)> {
    let mut visited = BTreeSet::new();
    let mut dep_paths = Vec::new();
    let merged =
        load_profile_value_recursive(workspace_dir, rel_path, &mut visited, &mut dep_paths, 0)?;
    let profile: RenderProfile = serde_json::from_value(merged).map_err(|err| {
        UibeniError::Profile(format!("failed to parse profile '{rel_path}': {err}"))
    })?;
    validate_profile(workspace_dir, &profile)?;
    Ok((profile, dep_paths))
}

fn load_profile_value_recursive(
    workspace_dir: &Path,
    rel_path: &str,
    visited: &mut BTreeSet<String>,
    dep_paths: &mut Vec<PathBuf>,
    depth: usize,
) -> Result<Value> {
    if depth > 16 {
        return Err(UibeniError::Profile(format!(
            "profile extends chain exceeded max depth at '{rel_path}'"
        )));
    }
    let norm = sanitize_workspace_rel_path(rel_path)?;
    if !visited.insert(norm.clone()) {
        return Err(UibeniError::Profile(format!(
            "cyclic profile inheritance detected involving '{norm}'"
        )));
    }
    let full = workspace_dir.join(&norm);
    let raw = fs::read_to_string(&full).map_err(|err| {
        UibeniError::Profile(format!(
            "failed to read profile '{}': {err}",
            full.display()
        ))
    })?;
    dep_paths.push(full);
    let mut child_val: Value = crate::from_yaml_str(&raw)?;
    let Some(child_obj) = child_val.as_object_mut() else {
        return Err(UibeniError::Profile(format!(
            "profile '{norm}' root must be a YAML mapping"
        )));
    };
    let parent_rel = child_obj
        .remove("extends")
        .and_then(|v| match v {
            Value::Null => None,
            Value::String(s) if !s.trim().is_empty() => Some(Ok(s)),
            other => Some(Err(UibeniError::Profile(format!(
                "profile '{norm}' has non-string 'extends' value: {other}"
            )))),
        })
        .transpose()?;

    let result = if let Some(parent_path) = parent_rel {
        let parent_val = load_profile_value_recursive(
            workspace_dir,
            &parent_path,
            visited,
            dep_paths,
            depth + 1,
        )?;
        merge_profile_yaml(parent_val, child_val)
    } else {
        child_val
    };
    visited.remove(&norm);
    Ok(result)
}

fn merge_profile_yaml(parent: Value, child: Value) -> Value {
    match (parent, child) {
        (Value::Object(mut p_map), Value::Object(c_map)) => {
            for (k, v) in c_map {
                if k == "bindings" {
                    match (p_map.remove("bindings"), v) {
                        (Some(Value::Object(mut pb)), Value::Object(cb)) => {
                            for (bk, bv) in cb {
                                if bv.is_null() {
                                    pb.remove(&bk);
                                } else {
                                    pb.insert(bk, bv);
                                }
                            }
                            p_map.insert(k, Value::Object(pb));
                        }
                        (_, other) => {
                            p_map.insert(k, other);
                        }
                    }
                } else {
                    p_map.insert(k, v);
                }
            }
            Value::Object(p_map)
        }
        (_, other) => other,
    }
}

pub fn parse_profile_str(yaml: &str) -> Result<RenderProfile> {
    let profile: RenderProfile = crate::from_yaml_str(yaml)?;
    validate_profile_structure(&profile)?;
    Ok(profile)
}

pub fn validate_profile_structure(profile: &RenderProfile) -> Result<()> {
    match profile {
        RenderProfile::Novelai(nai) => novelai::validate_novelai_profile(nai),
        RenderProfile::Comfyui(comfy) => comfyui::validate_comfyui_profile_structure(comfy),
    }
}

pub fn validate_profile(workspace_dir: &Path, profile: &RenderProfile) -> Result<()> {
    validate_profile_structure(profile)?;
    if let RenderProfile::Comfyui(comfy) = profile {
        comfyui::validate_comfyui_profile_workflow(workspace_dir, comfy)?;
    }
    Ok(())
}

pub fn parse_image_binding_ref(raw: &str) -> Result<ImageBindingRef> {
    let trimmed = raw.trim();
    if trimmed == "@candidate" || trimmed == "@parent" {
        return Ok(ImageBindingRef::ParentCandidate);
    }
    if let Some(inner) = trimmed
        .strip_prefix("@image(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let rel = sanitize_workspace_rel_path(inner)?;
        return Ok(ImageBindingRef::ImageFile(rel));
    }
    if let Some(inner) = trimmed
        .strip_prefix("@winner(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let slot_id = inner.trim();
        validate_identifier(slot_id)?;
        return Ok(ImageBindingRef::WinnerSlot(slot_id.to_string()));
    }
    Err(UibeniError::Binding(format!(
        "invalid image binding '{raw}' (expected @image(<rel_path>), @winner(<slot_id>), or @candidate)"
    )))
}

pub(super) fn parse_seed_directive(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed == "@seed" {
        return Some(0);
    }
    if let Some(rest) = trimmed.strip_prefix("@seed+") {
        if let Ok(offset) = rest.trim().parse::<i64>() {
            return Some(offset);
        }
    }
    None
}

pub fn estimate_slot_anlas(profile: &RenderProfile, slot: &ResolvedSlot) -> Result<u32> {
    match profile {
        RenderProfile::Comfyui(_) => Ok(0),
        RenderProfile::Novelai(nai) => Ok(resolve_novelai_spec(nai, slot)?.estimated_anlas),
    }
}

pub fn collect_effective_dependencies(
    workspace_dir: &Path,
    profile: &RenderProfile,
    slot: &ResolvedSlot,
) -> Result<Vec<String>> {
    let mut deps: BTreeSet<String> = slot.depends_on.iter().cloned().collect();
    match profile {
        RenderProfile::Novelai(nai) => {
            let resolved = resolve_novelai_spec(nai, slot)?;
            for r in resolved.references {
                if let ImageBindingRef::WinnerSlot(target) = r.source {
                    if target != slot.id {
                        deps.insert(target);
                    }
                }
            }
            if let Some(i2i) = resolved.img2img {
                if let ImageBindingRef::WinnerSlot(target) = i2i.source {
                    if target != slot.id {
                        deps.insert(target);
                    }
                }
            }
        }
        RenderProfile::Comfyui(comfy) => {
            for (target, value) in &comfy.bindings {
                let resolved_val = comfyui::resolve_comfy_binding_value(target, value, slot)?;
                if let Some(ResolvedComfyValue::Image(ImageBindingRef::WinnerSlot(target_slot))) =
                    resolved_val
                {
                    if target_slot != slot.id {
                        deps.insert(target_slot);
                    }
                }
            }
        }
    }
    let _ = workspace_dir;
    Ok(deps.into_iter().collect())
}

pub fn first_profile_static_ref_image(
    workspace_dir: &Path,
    profile: &RenderProfile,
    slot: &ResolvedSlot,
) -> Option<PathBuf> {
    match profile {
        RenderProfile::Novelai(nai) => {
            let resolved = resolve_novelai_spec(nai, slot).ok()?;
            for r in resolved.references {
                if let ImageBindingRef::ImageFile(rel) = r.source {
                    let full = workspace_dir.join(rel);
                    if full.is_file() {
                        return Some(full);
                    }
                }
            }
            if let Some(i2i) = resolved.img2img {
                if let ImageBindingRef::ImageFile(rel) = i2i.source {
                    let full = workspace_dir.join(rel);
                    if full.is_file() {
                        return Some(full);
                    }
                }
            }
            None
        }
        RenderProfile::Comfyui(comfy) => {
            for value in comfy.bindings.values() {
                let candidate_raw = match value {
                    ComfyBindingValue::ImageSpec {
                        image, fallback, ..
                    } => {
                        let primary = render_slot_template(image, slot).ok().unwrap_or_default();
                        if !primary.trim().is_empty() {
                            Some(primary)
                        } else if let Some(fb) = fallback {
                            render_slot_template(fb, slot)
                                .ok()
                                .filter(|s| !s.trim().is_empty())
                        } else {
                            None
                        }
                    }
                    ComfyBindingValue::Template(tpl) => {
                        let rendered = render_slot_template(tpl, slot).ok().unwrap_or_default();
                        if rendered.trim().starts_with("@image(") {
                            Some(rendered)
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some(raw) = candidate_raw {
                    if let Ok(ImageBindingRef::ImageFile(rel)) = parse_image_binding_ref(&raw) {
                        let full = workspace_dir.join(rel);
                        if full.is_file() {
                            return Some(full);
                        }
                    }
                }
            }
            None
        }
    }
}

pub fn extract_profile_winner_refs(raw_text: &str) -> Vec<String> {
    extract_winner_refs(raw_text)
}

pub fn collect_profile_static_image_refs(
    profile: &RenderProfile,
    slot: &ResolvedSlot,
) -> Vec<String> {
    let mut out = Vec::new();
    match profile {
        RenderProfile::Novelai(nai) => {
            if let Ok(resolved) = resolve_novelai_spec(nai, slot) {
                for r in resolved.references {
                    if let ImageBindingRef::ImageFile(rel) = r.source {
                        out.push(rel);
                    }
                }
                if let Some(i2i) = resolved.img2img {
                    if let ImageBindingRef::ImageFile(rel) = i2i.source {
                        out.push(rel);
                    }
                }
            }
        }
        RenderProfile::Comfyui(comfy) => {
            for (target, value) in &comfy.bindings {
                if let Ok(Some(ResolvedComfyValue::Image(ImageBindingRef::ImageFile(rel)))) =
                    comfyui::resolve_comfy_binding_value(target, value, slot)
                {
                    out.push(rel);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{manifest::parse_manifest, planner::resolve_slot_plan};
    use tempfile::tempdir;

    #[test]
    fn novelai_anlas_and_v5_precise_ref_guardrails() {
        let manifest_yaml = r#"
version: 1
name: test
default_profile: profiles/nai-v45.yaml
axes:
  emotion:
    - id: default
      fields: { tags: "neutral" }
    - id: smile
      fields: { tags: "smile" }
rules:
  - id_template: "Char_{{emotion.id}}"
    matrix: { emotion: all }
    vars:
      emotion_tags: "{{emotion.tags}}"
      anchor: "@winner(Char_default)"
"#;
        let manifest = parse_manifest(manifest_yaml).unwrap();
        let plan = resolve_slot_plan(&manifest).unwrap();
        let anchor_slot = plan.slots.iter().find(|s| s.id == "Char_default").unwrap();
        let derived_slot = plan.slots.iter().find(|s| s.id == "Char_smile").unwrap();

        let v45_yaml = r#"
backend: novelai
model: nai-diffusion-4-5-full
width: 832
height: 1216
steps: 28
base_caption: "1girl, {{emotion_tags}}"
reference_images:
  - source: "{{anchor}}"
    strength: 0.65
"#;
        let v45 = parse_profile_str(v45_yaml).unwrap();
        assert_eq!(estimate_slot_anlas(&v45, anchor_slot).unwrap(), 0);
        assert_eq!(estimate_slot_anlas(&v45, derived_slot).unwrap(), 5);

        let v5_ref_yaml = r#"
backend: novelai
model: nai-diffusion-5-full
width: 832
height: 1216
steps: 28
base_caption: "1girl, {{emotion_tags}}"
reference_images:
  - source: "{{anchor}}"
    strength: 2.5
    secondary_strength: 0.4
    description: character
    prefer_same_outfit: true
    crop: { x: 0.1, y: 0.05, w: 0.6, h: 0.5 }
  - source: "{{anchor}}"
    strength: 1.0
    description: outfit
    crop: [0.2, 0.3, 0.5, 0.6]
  - source: "{{anchor}}"
    strength: 1.5
    description: "character&style"
    prefer_same_outfit: false
"#;
        let v5_ref = parse_profile_str(v5_ref_yaml).unwrap();
        assert_eq!(estimate_slot_anlas(&v5_ref, anchor_slot).unwrap(), 0);
        assert_eq!(estimate_slot_anlas(&v5_ref, derived_slot).unwrap(), 15);
        let RenderProfile::Novelai(v5_prof) = &v5_ref else {
            panic!("expected novelai profile");
        };
        let resolved_v5 = resolve_novelai_spec(v5_prof, derived_slot).unwrap();
        assert_eq!(resolved_v5.references.len(), 3);
        assert_eq!(
            resolved_v5.references[0].description,
            "character_mainoutfit"
        );
        assert_eq!(resolved_v5.references[0].strength, 2.5);
        assert_eq!(resolved_v5.references[0].secondary_strength, 0.0);
        assert_eq!(
            resolved_v5.references[0].crop,
            Some(CropRect {
                x: 0.1,
                y: 0.05,
                w: 0.6,
                h: 0.5,
            })
        );
        assert_eq!(resolved_v5.references[1].description, "costume");
        assert_eq!(
            resolved_v5.references[1].crop,
            Some(CropRect {
                x: 0.2,
                y: 0.3,
                w: 0.5,
                h: 0.6,
            })
        );
        assert_eq!(
            resolved_v5.references[2].description,
            "character&style_anyoutfit"
        );
        assert_eq!(resolved_v5.references[2].crop, None);

        let bad_crop_yaml = r#"
backend: novelai
model: nai-diffusion-5-full
width: 832
height: 1216
steps: 28
base_caption: "1girl"
reference_images:
  - source: "@image(refs/a.png)"
    crop: [0.6, 0.0, 0.5, 1.0]
"#;
        assert!(parse_profile_str(bad_crop_yaml).is_err());

        let v5_medium_yaml = r#"
backend: novelai
model: nai-diffusion-5-full-medium-effort
width: 832
height: 1216
steps: 14
base_caption: "1girl, {{emotion_tags}}"
reference_images:
  - source: "{{anchor}}"
"#;
        let v5_medium = parse_profile_str(v5_medium_yaml).unwrap();
        assert_eq!(estimate_slot_anlas(&v5_medium, anchor_slot).unwrap(), 0);
        assert!(estimate_slot_anlas(&v5_medium, derived_slot).is_err());

        let v45_outfit_yaml = r#"
backend: novelai
model: nai-diffusion-4-5-full
width: 832
height: 1216
steps: 28
base_caption: "1girl"
reference_images:
  - source: "@image(refs/a.png)"
    description: outfit
"#;
        assert!(parse_profile_str(v45_outfit_yaml).is_err());

        let v45_high_strength_yaml = r#"
backend: novelai
model: nai-diffusion-4-5-full
width: 832
height: 1216
steps: 28
base_caption: "1girl"
reference_images:
  - source: "@image(refs/a.png)"
    strength: 2.0
"#;
        assert!(parse_profile_str(v45_high_strength_yaml).is_err());

        let paid_steps_yaml = r#"
backend: novelai
model: nai-diffusion-5-full
width: 832
height: 1216
steps: 35
base_caption: "1girl"
"#;
        let paid_steps = parse_profile_str(paid_steps_yaml).unwrap();
        assert!(estimate_slot_anlas(&paid_steps, anchor_slot).unwrap() > 0);

        let paid_area_yaml = r#"
backend: novelai
model: nai-diffusion-5-full
width: 1216
height: 1216
steps: 24
base_caption: "1girl"
"#;
        let paid_area = parse_profile_str(paid_area_yaml).unwrap();
        assert!(estimate_slot_anlas(&paid_area, anchor_slot).unwrap() > 0);

        let unknown_nai_field = r#"
backend: novelai
model: nai-diffusion-5-full
base_caption: "1girl"
typo_option: true
"#;
        assert!(parse_profile_str(unknown_nai_field).is_err());
    }

    #[test]
    fn comfyui_compiles_ui_workflow_and_resolves_title_and_dual_bindings() {
        let incomplete_ui_json = r#"{"nodes": [{"id": 1}]}"#;
        assert!(parse_comfy_workflow_json(incomplete_ui_json).is_err());

        let ui_workflow = r#"{
          "nodes": [
            {
              "id": 113,
              "type": "Note",
              "mode": 0,
              "inputs": [],
              "outputs": [],
              "widgets_values": ["comment"]
            },
            {
              "id": 456,
              "type": "Bookmark (rgthree)",
              "mode": 0,
              "inputs": [],
              "outputs": [],
              "widgets_values": ["1", 0.7]
            },
            {
              "id": 46,
              "type": "UNETLoader",
              "mode": 0,
              "inputs": [
                { "name": "unet_name", "type": "COMBO", "widget": { "name": "unet_name" }, "link": null },
                { "name": "weight_dtype", "type": "COMBO", "widget": { "name": "weight_dtype" }, "link": null }
              ],
              "outputs": [{ "name": "MODEL", "type": "MODEL", "links": [10] }],
              "widgets_values": ["anima_aestheticV11.safetensors", "default"]
            },
            {
              "id": 125,
              "type": "LoraLoaderModelOnly",
              "mode": 4,
              "inputs": [
                { "name": "model", "type": "MODEL", "link": 10 },
                { "name": "lora_name", "type": "COMBO", "widget": { "name": "lora_name" }, "link": null },
                { "name": "strength_model", "type": "FLOAT", "widget": { "name": "strength_model" }, "link": null }
              ],
              "outputs": [{ "name": "MODEL", "type": "MODEL", "links": [11] }],
              "widgets_values": ["ignored.safetensors", 1]
            },
            {
              "id": 200,
              "type": "Reroute",
              "mode": 0,
              "inputs": [{ "name": "", "type": "*", "link": 11 }],
              "outputs": [{ "name": "", "type": "MODEL", "links": [12] }]
            },
            {
              "id": 45,
              "type": "CLIPTextEncode",
              "mode": 0,
              "title": "아니마 긍정 프롬프트",
              "inputs": [
                { "name": "text", "type": "STRING", "widget": { "name": "text" }, "link": null }
              ],
              "outputs": [{ "name": "CONDITIONING", "type": "CONDITIONING", "links": [13] }],
              "widgets_values": ["default prompt"]
            },
            {
              "id": 119,
              "type": "EmptyLatentImage",
              "mode": 0,
              "inputs": [
                { "name": "width", "type": "INT", "widget": { "name": "width" }, "link": null },
                { "name": "height", "type": "INT", "widget": { "name": "height" }, "link": null },
                { "name": "batch_size", "type": "INT", "widget": { "name": "batch_size" }, "link": null }
              ],
              "outputs": [{ "name": "LATENT", "type": "LATENT", "links": [14] }],
              "widgets_values": [832, 1216, 1]
            },
            {
              "id": 93,
              "type": "LatentUpscaleBy",
              "mode": 4,
              "inputs": [
                { "name": "samples", "type": "LATENT", "link": 14 },
                { "name": "upscale_method", "type": "COMBO", "widget": { "name": "upscale_method" }, "link": null },
                { "name": "scale_by", "type": "FLOAT", "widget": { "name": "scale_by" }, "link": null }
              ],
              "outputs": [{ "name": "LATENT", "type": "LATENT", "links": [15] }],
              "widgets_values": ["nearest-exact", 0.75]
            },
            {
              "id": 44,
              "type": "KSampler",
              "mode": 0,
              "title": "Anima.Sampler",
              "inputs": [
                { "name": "model", "type": "MODEL", "link": 12 },
                { "name": "positive", "type": "CONDITIONING", "link": 13 },
                { "name": "latent_image", "type": "LATENT", "link": 15 },
                { "name": "seed", "type": "INT", "widget": { "name": "seed" }, "link": null },
                { "name": "steps", "type": "INT", "widget": { "name": "steps" }, "link": null },
                { "name": "cfg", "type": "FLOAT", "widget": { "name": "cfg" }, "link": null },
                { "name": "sampler_name", "type": "COMBO", "widget": { "name": "sampler_name" }, "link": null },
                { "name": "scheduler", "type": "COMBO", "widget": { "name": "scheduler" }, "link": null },
                { "name": "denoise", "type": "FLOAT", "widget": { "name": "denoise" }, "link": null }
              ],
              "outputs": [{ "name": "LATENT", "type": "LATENT", "links": [16] }],
              "widgets_values": [42, "increment", 8, 1.0, "euler", "simple", 1.0]
            },
            {
              "id": 121,
              "type": "SaveImage",
              "mode": 4,
              "title": "중간 저장",
              "inputs": [
                { "name": "images", "type": "IMAGE", "link": 16 },
                { "name": "filename_prefix", "type": "STRING", "widget": { "name": "filename_prefix" }, "link": null }
              ],
              "outputs": [],
              "widgets_values": ["draft"]
            },
            {
              "id": 107,
              "type": "SaveImage",
              "mode": 0,
              "title": "IL로 다듬은 이미지 저장",
              "inputs": [
                { "name": "images", "type": "IMAGE", "link": 16 },
                { "name": "filename_prefix", "type": "STRING", "widget": { "name": "filename_prefix" }, "link": null }
              ],
              "outputs": [],
              "widgets_values": ["final"]
            }
          ],
          "links": [
            [10, 46, 0, 125, 0, "MODEL"],
            [11, 125, 0, 200, 0, "MODEL"],
            [12, 200, 0, 44, 0, "MODEL"],
            [13, 45, 0, 44, 1, "CONDITIONING"],
            [14, 119, 0, 93, 0, "LATENT"],
            [15, 93, 0, 44, 2, "LATENT"],
            [16, 44, 0, 107, 0, "IMAGE"]
          ]
        }"#;

        let compiled = parse_comfy_workflow_json(ui_workflow).unwrap();
        assert!(!compiled.contains_key("113"));
        assert!(!compiled.contains_key("456"));
        assert!(!compiled.contains_key("125"));
        assert!(!compiled.contains_key("93"));
        assert!(!compiled.contains_key("200"));
        assert!(!compiled.contains_key("121"));
        assert_eq!(
            compiled["44"]["inputs"]["model"],
            serde_json::json!(["46", 0])
        );
        assert_eq!(
            compiled["44"]["inputs"]["latent_image"],
            serde_json::json!(["119", 0])
        );
        assert_eq!(compiled["44"]["inputs"]["seed"], serde_json::json!(42));
        assert_eq!(compiled["44"]["inputs"]["steps"], serde_json::json!(8));
        assert_eq!(
            compiled["44"]["inputs"]["sampler_name"],
            serde_json::json!("euler")
        );
        assert_eq!(compiled["44"]["inputs"]["denoise"], serde_json::json!(1.0));
        assert_eq!(
            compiled["45"]["_meta"]["title"],
            serde_json::json!("아니마 긍정 프롬프트")
        );
        assert_eq!(
            compiled["107"]["_meta"]["title"],
            serde_json::json!("IL로 다듬은 이미지 저장")
        );

        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("workflows")).unwrap();
        fs::create_dir_all(dir.path().join("profiles")).unwrap();
        fs::write(dir.path().join("workflows/ui.json"), ui_workflow).unwrap();
        fs::write(
            dir.path().join("profiles/ui.yaml"),
            r#"
backend: comfyui
workflow: workflows/ui.json
output_node: "@title(IL로 다듬은 이미지 저장)"
bindings:
  "@title(아니마 긍정 프롬프트).inputs.text": "{{natural}}, high detail"
  "@title(Anima.Sampler).inputs.seed": "@seed"
"#,
        )
        .unwrap();

        let ui_profile = load_profile(dir.path(), "profiles/ui.yaml").unwrap();
        let RenderProfile::Comfyui(ui_comfy) = ui_profile else {
            panic!("expected comfyui profile");
        };
        let mut ui_vars = BTreeMap::new();
        ui_vars.insert("natural".into(), "silver hair".into());
        let ui_slot = ResolvedSlot {
            id: "Riha_default".into(),
            role: crate::manifest::SlotRole::Inline,
            profile: Some("profiles/ui.yaml".into()),
            refine_profile: None,
            output_rel_path: "assets/other/image/Riha_default.webp".into(),
            export_format: None,
            max_dimension: None,
            when_to_use: None,
            seed: None,
            axis_values: BTreeMap::new(),
            vars: ui_vars,
            depends_on: vec![],
            depth: 0,
            is_anchor: true,
            selection: crate::manifest::SelectionState::Empty,
            candidate_count: 0,
            estimated_anlas: 0,
        };
        let resolved_ui = resolve_comfyui_spec(dir.path(), &ui_comfy, &ui_slot).unwrap();
        assert_eq!(resolved_ui.output_node.as_deref(), Some("107"));
        assert!(resolved_ui
            .bindings
            .iter()
            .any(|b| b.node_id == "45" && b.field == "text"));
        assert!(resolved_ui
            .bindings
            .iter()
            .any(|b| b.node_id == "44" && b.value == ResolvedComfyValue::Seed { offset: 0 }));

        let dup_title_wf: BTreeMap<String, Value> = serde_json::from_str(
            r#"{
              "1": { "class_type": "CLIPTextEncode", "inputs": { "text": "" }, "_meta": { "title": "Dup" } },
              "2": { "class_type": "CLIPTextEncode", "inputs": { "text": "" }, "_meta": { "title": "Dup" } }
            }"#,
        )
        .unwrap();
        let dup_err = resolve_comfy_node_selector(
            &dup_title_wf,
            &ComfyNodeSelector::Title("Dup".into()),
            "dup.json",
            "test",
        )
        .unwrap_err();
        assert!(dup_err.to_string().contains("multiple ComfyUI nodes"));

        fs::write(
            dir.path().join("workflows/dual.json"),
            r#"{
              "3": { "class_type": "KSampler", "inputs": { "seed": 0 } },
              "6": { "class_type": "CLIPTextEncode", "inputs": { "text": "" } },
              "12": { "class_type": "CLIPTextEncode", "inputs": { "text": "" } },
              "20": { "class_type": "LoadImage", "inputs": { "image": "" } }
            }"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("profiles/dual.yaml"),
            r#"
backend: comfyui
workflow: workflows/dual.json
bindings:
  "6.inputs.text": "{{natural}}, high detail"
  "12.inputs.text": "1girl, {{tags}}"
  "3.inputs.seed": "@seed"
  "20.inputs.image":
    image: "{{anchor}}"
    fallback: "@image(refs/master.png)"
"#,
        )
        .unwrap();

        let profile = load_profile(dir.path(), "profiles/dual.yaml").unwrap();
        let RenderProfile::Comfyui(comfy) = profile else {
            panic!("expected comfyui profile");
        };

        let mut vars_anchor = BTreeMap::new();
        vars_anchor.insert("natural".into(), "calm neutral".into());
        vars_anchor.insert("tags".into(), "neutral".into());
        let anchor_slot = ResolvedSlot {
            id: "Char_default".into(),
            role: crate::manifest::SlotRole::Inline,
            profile: Some("profiles/dual.yaml".into()),
            refine_profile: None,
            output_rel_path: "assets/other/image/Char_default.webp".into(),
            export_format: None,
            max_dimension: None,
            when_to_use: None,
            seed: None,
            axis_values: BTreeMap::new(),
            vars: vars_anchor,
            depends_on: vec![],
            depth: 0,
            is_anchor: true,
            selection: crate::manifest::SelectionState::Empty,
            candidate_count: 0,
            estimated_anlas: 0,
        };
        let resolved_anchor = resolve_comfyui_spec(dir.path(), &comfy, &anchor_slot).unwrap();
        assert!(resolved_anchor.bindings.iter().any(|b| {
            b.node_id == "20"
                && b.field == "image"
                && b.value
                    == ResolvedComfyValue::Image(ImageBindingRef::ImageFile(
                        "refs/master.png".into(),
                    ))
        }));
        assert!(resolved_anchor
            .bindings
            .iter()
            .any(|b| b.node_id == "3" && b.value == ResolvedComfyValue::Seed { offset: 0 }));

        let mut derived_slot = anchor_slot.clone();
        derived_slot.id = "Char_smile".into();
        derived_slot
            .vars
            .insert("anchor".into(), "@winner(Char_default)".into());
        let resolved_derived = resolve_comfyui_spec(dir.path(), &comfy, &derived_slot).unwrap();
        assert!(resolved_derived.bindings.iter().any(|b| {
            b.node_id == "20"
                && b.value
                    == ResolvedComfyValue::Image(ImageBindingRef::WinnerSlot("Char_default".into()))
        }));
    }

    #[test]
    fn comfyui_inline_negative_subtraction_cleans_positive_and_updates_paired_negative() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("workflows")).unwrap();
        fs::create_dir_all(dir.path().join("profiles")).unwrap();
        fs::write(
            dir.path().join("workflows/paired.json"),
            r#"{
              "3": { "class_type": "KSampler", "inputs": { "positive": ["6", 0], "negative": ["7", 0], "seed": 0 } },
              "6": { "class_type": "CLIPTextEncode", "inputs": { "text": "" }, "_meta": { "title": "Pos" } },
              "7": { "class_type": "CLIPTextEncode", "inputs": { "text": "lowres, worst quality" }, "_meta": { "title": "Neg" } }
            }"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("profiles/paired.yaml"),
            r#"
backend: comfyui
workflow: workflows/paired.json
bindings:
  "@title(Pos).inputs.text": "1girl, gentle smile, {{emotion_tags}}"
  "3.inputs.seed": "@seed"
"#,
        )
        .unwrap();

        let RenderProfile::Comfyui(comfy) =
            load_profile(dir.path(), "profiles/paired.yaml").unwrap()
        else {
            panic!("expected comfyui");
        };
        let mut vars = BTreeMap::new();
        vars.insert(
            "emotion_tags".into(),
            "-smile, -gentle smile, angry, furrowed brow".into(),
        );
        let slot = ResolvedSlot {
            id: "Hero_Angry".into(),
            role: crate::manifest::SlotRole::Inline,
            profile: Some("profiles/paired.yaml".into()),
            refine_profile: None,
            output_rel_path: "assets/other/image/Hero_Angry.webp".into(),
            export_format: None,
            max_dimension: None,
            when_to_use: None,
            seed: None,
            axis_values: BTreeMap::new(),
            vars,
            depends_on: vec![],
            depth: 0,
            is_anchor: false,
            selection: crate::manifest::SelectionState::Empty,
            candidate_count: 0,
            estimated_anlas: 0,
        };
        let resolved = resolve_comfyui_spec(dir.path(), &comfy, &slot).unwrap();
        let pos_binding = resolved
            .bindings
            .iter()
            .find(|b| b.node_id == "6" && b.field == "text")
            .unwrap();
        assert_eq!(
            pos_binding.value,
            ResolvedComfyValue::Json(Value::String("1girl, angry, furrowed brow".into()))
        );
        let neg_binding = resolved
            .bindings
            .iter()
            .find(|b| b.node_id == "7" && b.field == "text")
            .unwrap();
        assert_eq!(
            neg_binding.value,
            ResolvedComfyValue::Json(Value::String(
                "lowres, worst quality, smile, gentle smile".into()
            ))
        );
    }

    #[test]
    fn weight_block_comma_parser_handles_chained_reweights_and_numeric_tags() {
        let chained = split_top_level_comma_segments("1.2::tag1, 0.8::tag2, tag3 ::, tag4");
        assert_eq!(chained, vec!["1.2::tag1, 0.8::tag2, tag3 ::", " tag4"]);

        let chained_segments = split_prompt_segments("1.2::tag1, 0.8::tag2, tag3 ::, tag4, tag5");
        assert_eq!(
            chained_segments,
            vec!["1.2::tag1, 0.8::tag2, tag3 ::", "tag4", "tag5"]
        );

        let numeric_suffix =
            split_prompt_segments("1.2::year 2025::, solo, 1.1::1girl, year 2025::, smile");
        assert_eq!(
            numeric_suffix,
            vec![
                "1.2::year 2025::",
                "solo",
                "1.1::1girl, year 2025::",
                "smile"
            ]
        );

        let bare_num_close = split_prompt_segments("1.2::tag1, 2025::, solo");
        assert_eq!(bare_num_close, vec!["1.2::tag1, 2025::", "solo"]);
    }

    #[test]
    fn profile_extends_inheritance_merges_bindings_and_rejects_cycles() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("profiles")).unwrap();
        fs::create_dir_all(dir.path().join("workflows")).unwrap();
        fs::write(
            dir.path().join("workflows/wf.json"),
            r#"{
              "3": { "class_type": "KSampler", "inputs": { "seed": 0 } },
              "6": { "class_type": "CLIPTextEncode", "inputs": { "text": "" } },
              "7": { "class_type": "CLIPTextEncode", "inputs": { "text": "" } }
            }"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("profiles/base.yaml"),
            r#"
backend: comfyui
workflow: workflows/wf.json
poll_interval_ms: 400
bindings:
  "3.inputs.seed": "@seed"
  "6.inputs.text": "base pos"
  "7.inputs.text": "base neg"
"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("profiles/child.yaml"),
            r#"
extends: profiles/base.yaml
bindings:
  "6.inputs.text": "child pos"
  "7.inputs.text": null
"#,
        )
        .unwrap();

        let RenderProfile::Comfyui(child) =
            load_profile(dir.path(), "profiles/child.yaml").unwrap()
        else {
            panic!("expected comfyui");
        };
        assert_eq!(child.poll_interval_ms, 400);
        assert!(child.bindings.contains_key("3.inputs.seed"));
        assert_eq!(
            child.bindings.get("6.inputs.text"),
            Some(&ComfyBindingValue::Template("child pos".into()))
        );
        assert!(!child.bindings.contains_key("7.inputs.text"));

        fs::write(
            dir.path().join("profiles/cyc_a.yaml"),
            "extends: profiles/cyc_b.yaml\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("profiles/cyc_b.yaml"),
            "extends: profiles/cyc_a.yaml\n",
        )
        .unwrap();
        let err = load_profile(dir.path(), "profiles/cyc_a.yaml").unwrap_err();
        assert!(err.to_string().contains("cyclic profile inheritance"));
    }

    #[test]
    fn inline_negative_subtraction_and_optional_characters_resolve_cleanly() {
        let (pos, neg) = extract_and_apply_inline_negatives(
            "girl, silver-grey hair, gentle smile, v-shaped eyebrows, full-face blush, -1.0::hat ::, -smile, -gentle smile, angry, . Standing poised.",
            "lowres, smile, bad hands",
        );
        assert!(pos.contains("silver-grey hair"));
        assert!(pos.contains("v-shaped eyebrows"));
        assert!(pos.contains("full-face blush"));
        assert!(pos.contains("-1.0::hat ::"));
        assert!(pos.contains("angry"));
        assert!(pos.contains("Standing poised."));
        assert!(!pos.contains("gentle smile"));
        assert!(!pos.contains("-smile"));
        assert!(!pos.contains(", ."));
        assert_eq!(neg, "lowres, smile, bad hands, gentle smile");

        let duo_yaml = r#"
backend: novelai
model: nai-diffusion-5-full
width: 1216
height: 832
steps: 28
base_caption: "{{cast_tags}}, upper body"
negative_prompt: "lowres"
characters:
  - prompt: "{{char1_prompt}}"
    negative_prompt: "bad hands"
    optional: true
    position: { x: 0.35, y: 0.5 }
  - prompt: "{{char2_prompt}}"
    negative_prompt: "bad hands"
    optional: true
    position: { x: 0.68, y: 0.5 }
"#;
        let RenderProfile::Novelai(nai) = parse_profile_str(duo_yaml).unwrap() else {
            panic!("expected novelai");
        };

        let mut solo_vars = BTreeMap::new();
        solo_vars.insert("cast_tags".into(), "1girl, solo".into());
        solo_vars.insert(
            "char1_prompt".into(),
            "girl, silver hair, gentle smile, -gentle smile, angry".into(),
        );
        let solo_slot = ResolvedSlot {
            id: "Solo_Cut".into(),
            role: crate::manifest::SlotRole::Inline,
            profile: None,
            refine_profile: None,
            output_rel_path: "assets/other/image/Solo_Cut.webp".into(),
            export_format: None,
            max_dimension: None,
            when_to_use: None,
            seed: None,
            axis_values: BTreeMap::new(),
            vars: solo_vars,
            depends_on: vec![],
            depth: 0,
            is_anchor: false,
            selection: crate::manifest::SelectionState::Empty,
            candidate_count: 0,
            estimated_anlas: 0,
        };
        let resolved_solo = resolve_novelai_spec(&nai, &solo_slot).unwrap();
        assert_eq!(resolved_solo.characters.len(), 1);
        assert_eq!(
            resolved_solo.characters[0].prompt,
            "girl, silver hair, angry"
        );
        assert_eq!(
            resolved_solo.characters[0].negative_prompt,
            "bad hands, gentle smile"
        );

        let mut duo_vars = solo_slot.vars.clone();
        duo_vars.insert("cast_tags".into(), "2girls".into());
        duo_vars.insert("char2_prompt".into(), "girl, crimson hair, smirk".into());
        let mut duo_slot = solo_slot;
        duo_slot.vars = duo_vars;
        let resolved_duo = resolve_novelai_spec(&nai, &duo_slot).unwrap();
        assert_eq!(resolved_duo.characters.len(), 2);
        assert!(resolved_duo.characters[1].prompt.contains("crimson hair"));

        let fallback_tpl = "{{cast_tags | 1girl, solo}}, {{framing_tags | upper body}}";
        let mut empty_slot = duo_slot.clone();
        empty_slot.vars.clear();
        assert_eq!(
            render_slot_template(fallback_tpl, &empty_slot).unwrap(),
            "1girl, solo, upper body"
        );
        empty_slot.vars.insert("cast_tags".into(), "2girls".into());
        assert_eq!(
            render_slot_template(fallback_tpl, &empty_slot).unwrap(),
            "2girls, upper body"
        );
    }

    #[test]
    fn weight_blocks_support_atomic_linting_and_inline_subtraction() {
        let warnings = lint_prompt_pair(
            "Hero_Default",
            "characters[0]",
            "1.25::pink hair, v_shaped_eyebrows, blue eyes ::, -1.0::hat ::",
            "1.4::blonde hair, blue eyes ::, hat",
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.code == "DANBOORU_TAG_FORMAT" && w.tag == "v_shaped_eyebrows"),
            "expected format warning inside weight block, got {warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.code == "CONFLICTING_PROMPT_TAG" && w.tag == "blue eyes"),
            "expected conflict warning across positive/negative weight blocks, got {warnings:?}"
        );
        assert!(
            !warnings
                .iter()
                .any(|w| w.code == "CONFLICTING_PROMPT_TAG" && w.tag == "hat"),
            "negative-weight block in positive must not conflict with negative prompt: {warnings:?}"
        );

        let (pos, neg) = extract_and_apply_inline_negatives(
            "1girl, 1.25::smile, open mouth ::, 1.1::grin ::, -smile, -grin",
            "lowres",
        );
        assert_eq!(pos, "1girl, 1.25::open mouth ::");
        assert_eq!(neg, "lowres, smile, grin");
    }
}
