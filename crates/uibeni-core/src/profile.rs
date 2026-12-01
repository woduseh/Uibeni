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
#[serde(untagged)]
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

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedNovelAiRef {
    pub source: ImageBindingRef,
    pub strength: f64,
    pub secondary_strength: f64,
    pub information_extracted: f64,
    pub description: String,
    pub crop: Option<CropRect>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedNovelAiImg2Img {
    pub source: ImageBindingRef,
    pub strength: f64,
    pub noise: f64,
}

#[derive(Debug, Clone, PartialEq)]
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

pub fn novelai_is_v5_precise_reference_model(model: &str) -> bool {
    matches!(
        model.trim(),
        "nai-diffusion-5-full" | "nai-diffusion-5-curated" | NOVELAI_MEDIUM_EFFORT_MODEL
    )
}

pub fn novelai_supports_precise_reference(model: &str) -> bool {
    model.starts_with("nai-diffusion-4-5") || novelai_is_v5_precise_reference_model(model)
}

pub fn novelai_is_medium_effort(model: &str, effort: Option<&str>) -> bool {
    let trimmed = model.trim();
    trimmed == NOVELAI_MEDIUM_EFFORT_MODEL
        || (trimmed == "nai-diffusion-5-full" && effort == Some("medium"))
}

pub fn novelai_effective_model(model: &str, effort: Option<&str>) -> String {
    if novelai_is_medium_effort(model, effort) {
        NOVELAI_MEDIUM_EFFORT_MODEL.to_string()
    } else {
        model.trim().to_string()
    }
}

pub fn novelai_variety_sigma(width: u32, height: u32) -> f64 {
    let area = (u64::from(width) * u64::from(height)).max(64 * 64);
    if area == 1024 * 1024 {
        return NOVELAI_VARIETY_SIGMA_1MP;
    }
    let raw = NOVELAI_VARIETY_BASE_SIGMA * ((area as f64) / (832.0 * 1216.0)).sqrt();
    (raw * 1e12).round() / 1e12
}

pub fn resolve_novelai_reference_caption(
    model: &str,
    raw_description: &str,
    prefer_same_outfit: Option<bool>,
) -> Result<String> {
    let trimmed = raw_description.trim();
    if trimmed.is_empty() {
        return Err(UibeniError::Profile(
            "reference description cannot be empty".to_string(),
        ));
    }
    if novelai_is_v5_precise_reference_model(model) {
        let mapped = match trimmed {
            "outfit" | "costume" => "costume",
            "character" => {
                if prefer_same_outfit == Some(true) {
                    "character_mainoutfit"
                } else {
                    "character"
                }
            }
            "character&style" => {
                if prefer_same_outfit == Some(false) {
                    "character&style_anyoutfit"
                } else {
                    "character&style"
                }
            }
            other => other,
        };
        return Ok(mapped.to_string());
    }
    if matches!(
        trimmed,
        "outfit" | "costume" | "character_mainoutfit" | "character&style_anyoutfit"
    ) {
        return Err(UibeniError::Profile(format!(
            "V5 Precise Reference type '{trimmed}' requires NovelAI V5 Full or Curated, got '{model}'"
        )));
    }
    if prefer_same_outfit.is_some() {
        return Err(UibeniError::Profile(format!(
            "prefer_same_outfit requires NovelAI V5 Full or Curated, got '{model}'"
        )));
    }
    Ok(trimmed.to_string())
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
    let merged = load_profile_value_recursive(
        workspace_dir,
        rel_path,
        &mut visited,
        &mut dep_paths,
        0,
    )?;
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
        UibeniError::Profile(format!("failed to read profile '{}': {err}", full.display()))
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
        RenderProfile::Novelai(nai) => {
            if nai.model.trim().is_empty()
                || !nai
                    .model
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
            {
                return Err(UibeniError::Profile(format!(
                    "invalid NovelAI model '{}'",
                    nai.model
                )));
            }
            if !(64..=2048).contains(&nai.width) || !nai.width.is_multiple_of(64) {
                return Err(UibeniError::Profile(format!(
                    "NovelAI width must be 64..=2048 and a multiple of 64, got {}",
                    nai.width
                )));
            }
            if !(64..=2048).contains(&nai.height) || !nai.height.is_multiple_of(64) {
                return Err(UibeniError::Profile(format!(
                    "NovelAI height must be 64..=2048 and a multiple of 64, got {}",
                    nai.height
                )));
            }
            if !(1..=50).contains(&nai.steps) {
                return Err(UibeniError::Profile(format!(
                    "NovelAI steps must be 1..=50, got {}",
                    nai.steps
                )));
            }
            if !nai.scale.is_finite() || !(0.0..=10.0).contains(&nai.scale) {
                return Err(UibeniError::Profile(format!(
                    "NovelAI scale must be 0.0..=10.0, got {}",
                    nai.scale
                )));
            }
            if !NOVELAI_SAMPLERS.contains(&nai.sampler.as_str()) {
                return Err(UibeniError::Profile(format!(
                    "unsupported NovelAI sampler '{}'",
                    nai.sampler
                )));
            }
            if !nai.cfg_rescale.is_finite() || !(0.0..=1.0).contains(&nai.cfg_rescale) {
                return Err(UibeniError::Profile(format!(
                    "NovelAI cfg_rescale must be 0.0..=1.0, got {}",
                    nai.cfg_rescale
                )));
            }
            if nai.uc_preset > 2 {
                return Err(UibeniError::Profile(format!(
                    "NovelAI uc_preset must be 0..=2, got {}",
                    nai.uc_preset
                )));
            }
            if let Some(ref effort) = nai.effort {
                if !NOVELAI_EFFORTS.contains(&effort.as_str()) {
                    return Err(UibeniError::Profile(format!(
                        "unsupported NovelAI effort '{}' (expected 'high' or 'medium')",
                        effort
                    )));
                }
                if effort == "medium"
                    && !matches!(
                        nai.model.trim(),
                        "nai-diffusion-5-full" | NOVELAI_MEDIUM_EFFORT_MODEL
                    )
                {
                    return Err(UibeniError::Profile(format!(
                        "NovelAI effort 'medium' requires model 'nai-diffusion-5-full', got '{}'",
                        nai.model
                    )));
                }
            }
            if nai.jitter_max_ms < nai.jitter_min_ms {
                return Err(UibeniError::Profile(format!(
                    "jitter_max_ms ({}) must be >= jitter_min_ms ({})",
                    nai.jitter_max_ms, nai.jitter_min_ms
                )));
            }
            if nai.characters.len() > NOVELAI_MAX_CHARACTERS {
                return Err(UibeniError::Profile(format!(
                    "NovelAI supports at most {NOVELAI_MAX_CHARACTERS} character prompts"
                )));
            }
            let max_ref_strength = if novelai_is_v5_precise_reference_model(&nai.model) {
                NOVELAI_V5_MAX_REF_STRENGTH
            } else {
                NOVELAI_V45_MAX_REF_STRENGTH
            };
            for r in &nai.reference_images {
                if !r.strength.is_finite() || !(0.0..=max_ref_strength).contains(&r.strength) {
                    return Err(UibeniError::Profile(format!(
                        "reference strength must be 0.0..={max_ref_strength:.1}, got {}",
                        r.strength
                    )));
                }
                if !r.secondary_strength.is_finite()
                    || !(0.0..=1.0).contains(&r.secondary_strength)
                {
                    return Err(UibeniError::Profile(format!(
                        "reference secondary_strength must be 0.0..=1.0, got {}",
                        r.secondary_strength
                    )));
                }
                if !r.information_extracted.is_finite()
                    || !(0.0..=1.0).contains(&r.information_extracted)
                {
                    return Err(UibeniError::Profile(format!(
                        "reference information_extracted must be 0.0..=1.0, got {}",
                        r.information_extracted
                    )));
                }
                resolve_novelai_reference_caption(
                    &nai.model,
                    &r.description,
                    r.prefer_same_outfit,
                )?;
                if let Some(ref crop) = r.crop {
                    crop.validate().map_err(|_| {
                        UibeniError::Profile(format!(
                            "invalid reference crop rect {:?} (expected normalized x, y, w, h in 0..=1 with x+w<=1, y+h<=1)",
                            crop
                        ))
                    })?;
                }
            }
            if let Some(i2i) = &nai.img2img {
                if !i2i.strength.is_finite() || !(0.01..=0.99).contains(&i2i.strength) {
                    return Err(UibeniError::Profile(format!(
                        "img2img strength must be 0.01..=0.99, got {}",
                        i2i.strength
                    )));
                }
                if !i2i.noise.is_finite() || !(0.0..=0.99).contains(&i2i.noise) {
                    return Err(UibeniError::Profile(format!(
                        "img2img noise must be 0.0..=0.99, got {}",
                        i2i.noise
                    )));
                }
            }
            Ok(())
        }
        RenderProfile::Comfyui(comfy) => {
            sanitize_workspace_rel_path(&comfy.workflow)?;
            if let Some(ref out_sel) = comfy.output_node {
                parse_comfy_node_selector(out_sel)?;
            }
            if let Some(ref batch_path) = comfy.batch_size_binding {
                parse_comfy_binding_path(batch_path)?;
            }
            if !(1..=16).contains(&comfy.max_batch_size) {
                return Err(UibeniError::Profile(format!(
                    "ComfyUI max_batch_size must be 1..=16, got {}",
                    comfy.max_batch_size
                )));
            }
            if !(50..=10_000).contains(&comfy.poll_interval_ms) {
                return Err(UibeniError::Profile(format!(
                    "ComfyUI poll_interval_ms must be 50..=10000, got {}",
                    comfy.poll_interval_ms
                )));
            }
            for target in comfy.bindings.keys() {
                parse_comfy_binding_path(target)?;
            }
            Ok(())
        }
    }
}

pub fn validate_profile(workspace_dir: &Path, profile: &RenderProfile) -> Result<()> {
    validate_profile_structure(profile)?;
    if let RenderProfile::Comfyui(comfy) = profile {
        let workflow = load_comfy_workflow(workspace_dir, &comfy.workflow)?;
        if let Some(ref out_sel) = comfy.output_node {
            let selector = parse_comfy_node_selector(out_sel)?;
            resolve_comfy_node_selector(&workflow, &selector, &comfy.workflow, "output_node")?;
        }
        if let Some(ref batch_path) = comfy.batch_size_binding {
            let (selector, _) = parse_comfy_binding_path(batch_path)?;
            resolve_comfy_node_selector(
                &workflow,
                &selector,
                &comfy.workflow,
                "batch_size_binding",
            )?;
        }
        for target in comfy.bindings.keys() {
            let (selector, _) = parse_comfy_binding_path(target)?;
            resolve_comfy_node_selector(&workflow, &selector, &comfy.workflow, target)?;
        }
    }
    Ok(())
}

pub fn parse_comfy_node_selector(raw: &str) -> Result<ComfyNodeSelector> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(UibeniError::Binding(
            "ComfyUI node selector must not be empty".to_string(),
        ));
    }
    if let Some(rest) = trimmed.strip_prefix("@title(") {
        let Some(title) = rest.strip_suffix(')') else {
            return Err(UibeniError::Binding(format!(
                "invalid ComfyUI @title selector '{raw}' (missing closing ')')"
            )));
        };
        let title = title.trim();
        if title.is_empty() {
            return Err(UibeniError::Binding(format!(
                "empty ComfyUI @title selector '{raw}'"
            )));
        }
        return Ok(ComfyNodeSelector::Title(title.to_string()));
    }
    Ok(ComfyNodeSelector::Id(trimmed.to_string()))
}

pub fn parse_comfy_binding_path(path: &str) -> Result<(ComfyNodeSelector, String)> {
    let trimmed = path.trim();
    if let Some(rest) = trimmed.strip_prefix("@title(") {
        let Some(split_idx) = rest.find(").inputs.") else {
            return Err(UibeniError::Binding(format!(
                "invalid ComfyUI binding path '{path}' (expected '@title(<Node Title>).inputs.<field>')"
            )));
        };
        let title = rest[..split_idx].trim();
        let field = rest[split_idx + ").inputs.".len()..].trim();
        if title.is_empty() || field.is_empty() {
            return Err(UibeniError::Binding(format!(
                "invalid ComfyUI binding path '{path}' (expected '@title(<Node Title>).inputs.<field>')"
            )));
        }
        return Ok((ComfyNodeSelector::Title(title.to_string()), field.to_string()));
    }

    let mut parts = trimmed.splitn(3, '.');
    let (Some(node_id), Some(inputs_kw), Some(field)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(UibeniError::Binding(format!(
            "invalid ComfyUI binding path '{path}' (expected '<node_id>.inputs.<field>' or '@title(<Node Title>).inputs.<field>')"
        )));
    };
    if node_id.trim().is_empty() || inputs_kw != "inputs" || field.trim().is_empty() {
        return Err(UibeniError::Binding(format!(
            "invalid ComfyUI binding path '{path}' (expected '<node_id>.inputs.<field>' or '@title(<Node Title>).inputs.<field>')"
        )));
    }
    Ok((
        ComfyNodeSelector::Id(node_id.trim().to_string()),
        field.trim().to_string(),
    ))
}

pub fn resolve_comfy_node_selector(
    workflow: &BTreeMap<String, Value>,
    selector: &ComfyNodeSelector,
    workflow_label: &str,
    context: &str,
) -> Result<String> {
    match selector {
        ComfyNodeSelector::Id(node_id) => {
            if workflow.contains_key(node_id) {
                Ok(node_id.clone())
            } else {
                Err(UibeniError::Binding(format!(
                    "'{context}' references unknown ComfyUI node '{node_id}' in '{workflow_label}'"
                )))
            }
        }
        ComfyNodeSelector::Title(title) => {
            let needle = title.trim();
            let mut matches = Vec::new();
            for (node_id, node_val) in workflow {
                let node_title = node_val
                    .get("_meta")
                    .and_then(|m| m.get("title"))
                    .and_then(Value::as_str)
                    .map(str::trim);
                if node_title == Some(needle) {
                    matches.push(node_id.clone());
                }
            }
            match matches.len() {
                0 => Err(UibeniError::Binding(format!(
                    "'{context}' found no ComfyUI node with title '{needle}' in '{workflow_label}'"
                ))),
                1 => Ok(matches.remove(0)),
                _ => Err(UibeniError::Binding(format!(
                    "'{context}' matched multiple ComfyUI nodes with title '{needle}' in '{workflow_label}': [{}]",
                    matches.join(", ")
                ))),
            }
        }
    }
}

pub fn load_comfy_workflow(
    workspace_dir: &Path,
    workflow_rel_path: &str,
) -> Result<BTreeMap<String, Value>> {
    let norm = sanitize_workspace_rel_path(workflow_rel_path)?;
    let full = workspace_dir.join(&norm);
    let raw = fs::read_to_string(&full).map_err(|err| {
        UibeniError::Workflow(format!(
            "failed to read ComfyUI workflow '{}': {err}",
            full.display()
        ))
    })?;
    parse_comfy_workflow_json(&raw)
}

pub fn parse_comfy_workflow_json(raw: &str) -> Result<BTreeMap<String, Value>> {
    let cleaned = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let parsed: Value = serde_json::from_str(cleaned)
        .map_err(|err| UibeniError::Workflow(format!("invalid ComfyUI workflow JSON: {err}")))?;
    let Some(obj) = parsed.as_object() else {
        return Err(UibeniError::Workflow(
            "ComfyUI workflow JSON root must be an object".to_string(),
        ));
    };
    if obj.is_empty() {
        return Err(UibeniError::Workflow(
            "ComfyUI workflow JSON must not be empty".to_string(),
        ));
    }
    if obj.get("nodes").and_then(Value::as_array).is_some()
        && obj.get("links").and_then(Value::as_array).is_some()
    {
        return compile_ui_workflow_to_api(obj);
    }
    if obj.get("nodes").and_then(Value::as_array).is_some()
        || obj.get("links").and_then(Value::as_array).is_some()
    {
        return Err(UibeniError::Workflow(
            "incomplete ComfyUI UI graph JSON (expected both 'nodes' and 'links' arrays)"
                .to_string(),
        ));
    }
    let mut nodes = BTreeMap::new();
    for (node_id, node_val) in obj {
        let Some(node_obj) = node_val.as_object() else {
            return Err(UibeniError::Workflow(format!(
                "ComfyUI node '{node_id}' must be an object"
            )));
        };
        if node_obj.get("class_type").and_then(Value::as_str).is_none()
            || node_obj.get("inputs").and_then(Value::as_object).is_none()
        {
            return Err(UibeniError::Workflow(format!(
                "ComfyUI node '{node_id}' missing string 'class_type' or object 'inputs'"
            )));
        }
        nodes.insert(node_id.clone(), node_val.clone());
    }
    Ok(nodes)
}

#[derive(Debug, Clone)]
struct UiLinkRecord {
    origin_id: String,
    origin_slot: usize,
    link_type: String,
}

#[derive(Debug, Clone)]
struct UiNodeRecord<'a> {
    id: String,
    node_type: &'a str,
    mode: u64,
    title: Option<&'a str>,
    inputs: &'a [Value],
    outputs: &'a [Value],
    widgets_values: Option<&'a Value>,
}

fn json_id_to_string(v: &Value) -> Option<String> {
    if let Some(n) = v.as_i64() {
        Some(n.to_string())
    } else if let Some(u) = v.as_u64() {
        Some(u.to_string())
    } else {
        v.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }
}

fn is_ui_passthrough_reroute(node_type: &str) -> bool {
    matches!(node_type, "Reroute" | "Reroute (rgthree)")
}

fn is_ui_non_execution_node(node: &UiNodeRecord<'_>) -> bool {
    matches!(node.node_type, "Note" | "MarkdownNote")
        || (node.inputs.is_empty() && node.outputs.is_empty())
}

fn comfy_types_compatible(in_type: &str, out_type: &str) -> bool {
    in_type == out_type || in_type == "*" || out_type == "*"
}

fn resolve_ui_link(
    link_id: &str,
    links_by_id: &BTreeMap<String, UiLinkRecord>,
    nodes_by_id: &BTreeMap<String, UiNodeRecord<'_>>,
    visited: &mut BTreeSet<String>,
) -> Result<Option<(String, usize)>> {
    if !visited.insert(link_id.to_string()) {
        return Err(UibeniError::Workflow(format!(
            "cyclic ComfyUI link detected while tracing link '{link_id}'"
        )));
    }
    let Some(link) = links_by_id.get(link_id) else {
        return Ok(None);
    };
    let Some(origin) = nodes_by_id.get(&link.origin_id) else {
        return Ok(None);
    };

    if origin.mode == 2 || is_ui_non_execution_node(origin) {
        return Ok(None);
    }

    if is_ui_passthrough_reroute(origin.node_type) {
        let next_link = origin
            .inputs
            .iter()
            .find_map(|inp| inp.get("link").and_then(json_id_to_string));
        return match next_link {
            Some(next_id) => resolve_ui_link(&next_id, links_by_id, nodes_by_id, visited),
            None => Ok(None),
        };
    }

    if origin.mode == 4 {
        let out_type = origin
            .outputs
            .get(link.origin_slot)
            .and_then(|o| o.get("type"))
            .and_then(Value::as_str)
            .unwrap_or(link.link_type.as_str());

        let direct_same_slot = origin
            .inputs
            .get(link.origin_slot)
            .and_then(|inp| {
                let lid = inp.get("link").and_then(json_id_to_string)?;
                let in_type = inp.get("type").and_then(Value::as_str).unwrap_or("*");
                comfy_types_compatible(in_type, out_type).then_some(lid)
            });

        let matched_by_type = direct_same_slot.or_else(|| {
            origin.inputs.iter().find_map(|inp| {
                let lid = inp.get("link").and_then(json_id_to_string)?;
                let in_type = inp.get("type").and_then(Value::as_str).unwrap_or("*");
                comfy_types_compatible(in_type, out_type).then_some(lid)
            })
        });

        let fallback_slot = matched_by_type.or_else(|| {
            origin
                .inputs
                .get(link.origin_slot)
                .and_then(|inp| inp.get("link").and_then(json_id_to_string))
        });

        return match fallback_slot {
            Some(next_id) => resolve_ui_link(&next_id, links_by_id, nodes_by_id, visited),
            None => Ok(None),
        };
    }

    Ok(Some((origin.id.clone(), link.origin_slot)))
}

// ComfyUI LiteGraph v0.3+ UI workflow JSON stores node inputs with `widget` markers and
// injects a virtual `control_after_generate` string after `seed`/`noise_seed` inside `widgets_values`.
pub fn compile_ui_workflow_to_api(
    root: &serde_json::Map<String, Value>,
) -> Result<BTreeMap<String, Value>> {
    let nodes_arr = root
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| UibeniError::Workflow("UI workflow missing 'nodes' array".to_string()))?;
    let links_arr = root
        .get("links")
        .and_then(Value::as_array)
        .ok_or_else(|| UibeniError::Workflow("UI workflow missing 'links' array".to_string()))?;

    let mut links_by_id: BTreeMap<String, UiLinkRecord> = BTreeMap::new();
    for entry in links_arr {
        let Some(arr) = entry.as_array() else {
            continue;
        };
        if arr.len() < 5 {
            continue;
        }
        let Some(link_id) = json_id_to_string(&arr[0]) else {
            continue;
        };
        let Some(origin_id) = json_id_to_string(&arr[1]) else {
            continue;
        };
        let Some(origin_slot) = arr[2].as_u64().map(|v| v as usize) else {
            continue;
        };
        let link_type = arr
            .get(5)
            .and_then(Value::as_str)
            .unwrap_or("*")
            .to_string();
        links_by_id.insert(
            link_id,
            UiLinkRecord {
                origin_id,
                origin_slot,
                link_type,
            },
        );
    }

    let mut nodes_by_id: BTreeMap<String, UiNodeRecord<'_>> = BTreeMap::new();
    for node_val in nodes_arr {
        let Some(obj) = node_val.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(json_id_to_string) else {
            return Err(UibeniError::Workflow(
                "UI workflow node missing 'id'".to_string(),
            ));
        };
        let Some(node_type) = obj.get("type").and_then(Value::as_str) else {
            return Err(UibeniError::Workflow(format!(
                "UI workflow node '{id}' missing string 'type'"
            )));
        };
        let mode = obj.get("mode").and_then(Value::as_u64).unwrap_or(0);
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let inputs = obj
            .get("inputs")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let outputs = obj
            .get("outputs")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let widgets_values = obj.get("widgets_values");
        nodes_by_id.insert(
            id.clone(),
            UiNodeRecord {
                id,
                node_type,
                mode,
                title,
                inputs,
                outputs,
                widgets_values,
            },
        );
    }

    let mut api_nodes = BTreeMap::new();
    for (node_id, node) in &nodes_by_id {
        if node.mode == 2
            || node.mode == 4
            || is_ui_non_execution_node(node)
            || is_ui_passthrough_reroute(node.node_type)
        {
            continue;
        }

        let mut api_inputs = serde_json::Map::new();
        let widget_input_count = node
            .inputs
            .iter()
            .filter(|inp| inp.get("widget").is_some())
            .count();

        match node.widgets_values {
            Some(Value::Object(wmap)) => {
                for inp in node.inputs {
                    let Some(name) = inp.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    if let Some(link_id) = inp.get("link").and_then(json_id_to_string) {
                        let mut visited = BTreeSet::new();
                        if let Some((oid, oslot)) =
                            resolve_ui_link(&link_id, &links_by_id, &nodes_by_id, &mut visited)?
                        {
                            api_inputs
                                .insert(name.to_string(), serde_json::json!([oid, oslot]));
                        }
                    } else if inp.get("widget").is_some() {
                        if let Some(val) = wmap.get(name) {
                            if !val.is_null() {
                                api_inputs.insert(name.to_string(), val.clone());
                            }
                        }
                    }
                }
            }
            Some(Value::Array(warr)) => {
                if widget_input_count == 0 && !warr.is_empty() {
                    return Err(UibeniError::Workflow(format!(
                        "UI workflow node '{node_id}' ({}) has widgets_values without v0.3+ input widget metadata; re-save in ComfyUI v0.3+ or export via 'Workflow -> Export (API)'",
                        node.node_type
                    )));
                }
                let mut wi = 0usize;
                let mut remaining_widgets = widget_input_count;
                for inp in node.inputs {
                    let Some(name) = inp.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let has_widget = inp.get("widget").is_some();
                    let widget_val = if has_widget {
                        let val = warr.get(wi).cloned();
                        wi = wi.saturating_add(1);
                        remaining_widgets = remaining_widgets.saturating_sub(1);
                        if matches!(name, "seed" | "noise_seed")
                            && warr.len().saturating_sub(wi) > remaining_widgets
                        {
                            if let Some(ctrl) = warr.get(wi).and_then(Value::as_str) {
                                if matches!(ctrl, "fixed" | "increment" | "decrement" | "randomize")
                                {
                                    wi = wi.saturating_add(1);
                                }
                            }
                        }
                        val
                    } else {
                        None
                    };

                    if let Some(link_id) = inp.get("link").and_then(json_id_to_string) {
                        let mut visited = BTreeSet::new();
                        if let Some((oid, oslot)) =
                            resolve_ui_link(&link_id, &links_by_id, &nodes_by_id, &mut visited)?
                        {
                            api_inputs
                                .insert(name.to_string(), serde_json::json!([oid, oslot]));
                        }
                    } else if let Some(val) = widget_val {
                        if !val.is_null() {
                            api_inputs.insert(name.to_string(), val);
                        }
                    }
                }
            }
            _ => {
                for inp in node.inputs {
                    let Some(name) = inp.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    if let Some(link_id) = inp.get("link").and_then(json_id_to_string) {
                        let mut visited = BTreeSet::new();
                        if let Some((oid, oslot)) =
                            resolve_ui_link(&link_id, &links_by_id, &nodes_by_id, &mut visited)?
                        {
                            api_inputs
                                .insert(name.to_string(), serde_json::json!([oid, oslot]));
                        }
                    }
                }
            }
        }

        let mut api_node = serde_json::Map::new();
        api_node.insert(
            "class_type".to_string(),
            Value::String(node.node_type.to_string()),
        );
        api_node.insert("inputs".to_string(), Value::Object(api_inputs));
        if let Some(title) = node.title {
            api_node.insert("_meta".to_string(), serde_json::json!({ "title": title }));
        }
        api_nodes.insert(node_id.clone(), Value::Object(api_node));
    }

    if api_nodes.is_empty() {
        return Err(UibeniError::Workflow(
            "ComfyUI UI workflow produced zero active execution nodes".to_string(),
        ));
    }
    Ok(api_nodes)
}

pub fn render_slot_template(template: &str, slot: &ResolvedSlot) -> Result<String> {
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        output.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(UibeniError::Binding(format!(
                "unclosed template placeholder in '{template}'"
            )));
        };
        let key = after[..end].trim();
        let (var_key, default_val) = match key.split_once('|') {
            Some((k, d)) => (k.trim(), d.trim()),
            None => (key, ""),
        };
        let replacement = if var_key == "slot.id" {
            slot.id.as_str()
        } else {
            slot.vars
                .get(var_key)
                .map(String::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(default_val)
        };
        output.push_str(replacement);
        rest = &after[end + 2..];
    }
    output.push_str(rest);
    Ok(output)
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

fn parse_seed_directive(raw: &str) -> Option<i64> {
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

pub fn estimate_novelai_anlas(
    model: &str,
    width: u32,
    height: u32,
    steps: u32,
    active_references: usize,
) -> Result<u32> {
    if active_references > 0 && !novelai_supports_precise_reference(model) {
        return Err(UibeniError::Profile(format!(
            "Precise Reference (director_reference_images) requires NovelAI V4.5 (Full/Curated) or V5 (Full/Curated), got '{model}'"
        )));
    }
    let pixels = u64::from(width) * u64::from(height);
    let base_anlas = if steps <= NOVELAI_FREE_MAX_STEPS && pixels <= NOVELAI_FREE_MAX_PIXELS {
        0
    } else {
        let ratio = (pixels as f64 / NOVELAI_FREE_MAX_PIXELS as f64)
            * (steps as f64 / NOVELAI_FREE_MAX_STEPS as f64);
        (ratio * 20.0).ceil().max(1.0) as u32
    };
    let ref_anlas = (active_references as u32).saturating_mul(NOVELAI_REFERENCE_ANLAS);
    Ok(base_anlas.saturating_add(ref_anlas))
}

pub fn resolve_novelai_spec(
    nai: &NovelAiProfile,
    slot: &ResolvedSlot,
) -> Result<ResolvedNovelAiSpec> {
    let (base_caption, negative_prompt) = extract_and_apply_inline_negatives(
        &render_slot_template(&nai.base_caption, slot)?,
        &render_slot_template(&nai.negative_prompt, slot)?,
    );

    let mut characters = Vec::with_capacity(nai.characters.len());
    for ch in &nai.characters {
        let rendered_prompt = render_slot_template(&ch.prompt, slot)?;
        let is_optional = ch.optional.unwrap_or_else(|| ch.prompt.contains("{{"));
        if rendered_prompt.trim().is_empty() && is_optional {
            continue;
        }
        let rendered_neg = render_slot_template(&ch.negative_prompt, slot)?;
        let (clean_prompt, clean_neg) =
            extract_and_apply_inline_negatives(&rendered_prompt, &rendered_neg);
        if clean_prompt.trim().is_empty() && is_optional {
            continue;
        }
        characters.push(ResolvedNovelAiCharacter {
            prompt: clean_prompt,
            negative_prompt: clean_neg,
            position: ch.position.clone(),
        });
    }

    let mut references = Vec::new();
    for spec in &nai.reference_images {
        let rendered = render_slot_template(&spec.source, slot)?;
        let trimmed = rendered.trim();
        let is_optional = spec.optional.unwrap_or_else(|| spec.source.contains("{{"));
        if trimmed.is_empty() {
            if is_optional {
                continue;
            }
            return Err(UibeniError::Binding(format!(
                "required NovelAI reference '{}' resolved to empty for slot '{}'",
                spec.source, slot.id
            )));
        }
        let parsed = parse_image_binding_ref(trimmed)?;
        if matches!(&parsed, ImageBindingRef::WinnerSlot(target) if target == &slot.id) {
            continue;
        }
        let is_v5_ref = novelai_is_v5_precise_reference_model(&nai.model);
        let caption = resolve_novelai_reference_caption(
            &nai.model,
            &spec.description,
            spec.prefer_same_outfit,
        )?;
        references.push(ResolvedNovelAiRef {
            source: parsed,
            strength: spec.strength,
            secondary_strength: if is_v5_ref { 0.0 } else { spec.secondary_strength },
            information_extracted: if is_v5_ref {
                1.0
            } else {
                spec.information_extracted
            },
            description: caption,
            crop: spec.crop.clone(),
        });
    }

    let img2img = if let Some(i2i) = &nai.img2img {
        let rendered = render_slot_template(&i2i.source, slot)?;
        let trimmed = rendered.trim();
        if trimmed.is_empty() {
            if i2i.optional {
                None
            } else {
                return Err(UibeniError::Binding(format!(
                    "required img2img source '{}' resolved to empty for slot '{}'",
                    i2i.source, slot.id
                )));
            }
        } else {
            let parsed = parse_image_binding_ref(trimmed)?;
            if matches!(&parsed, ImageBindingRef::WinnerSlot(target) if target == &slot.id) {
                if i2i.optional {
                    None
                } else {
                    return Err(UibeniError::Binding(format!(
                        "img2img source cannot reference self slot '{}'",
                        slot.id
                    )));
                }
            } else {
                Some(ResolvedNovelAiImg2Img {
                    source: parsed,
                    strength: i2i.strength,
                    noise: i2i.noise,
                })
            }
        }
    } else {
        None
    };

    let effective_model = novelai_effective_model(&nai.model, nai.effort.as_deref());
    let effective_steps = if novelai_is_medium_effort(&nai.model, nai.effort.as_deref()) {
        14
    } else {
        nai.steps
    };
    let estimated_anlas = estimate_novelai_anlas(
        &effective_model,
        nai.width,
        nai.height,
        effective_steps,
        references.len(),
    )?;

    Ok(ResolvedNovelAiSpec {
        model: nai.model.clone(),
        width: nai.width,
        height: nai.height,
        steps: nai.steps,
        scale: nai.scale,
        sampler: nai.sampler.clone(),
        noise_schedule: nai.noise_schedule.clone(),
        cfg_rescale: nai.cfg_rescale,
        quality_toggle: nai.quality_toggle,
        uc_preset: nai.uc_preset,
        variety_plus: nai.variety_plus,
        effort: nai.effort.clone(),
        timeout_ms: nai.timeout_ms,
        jitter_min_ms: nai.jitter_min_ms,
        jitter_max_ms: nai.jitter_max_ms,
        base_caption,
        negative_prompt,
        characters,
        references,
        img2img,
        estimated_anlas,
    })
}

pub fn resolve_comfyui_output_node(
    workspace_dir: &Path,
    comfy: &ComfyUiProfile,
) -> Result<Option<String>> {
    let Some(ref out_sel) = comfy.output_node else {
        return Ok(None);
    };
    let workflow_template = load_comfy_workflow(workspace_dir, &comfy.workflow)?;
    let selector = parse_comfy_node_selector(out_sel)?;
    resolve_comfy_node_selector(&workflow_template, &selector, &comfy.workflow, "output_node")
        .map(Some)
}

pub fn resolve_comfyui_spec(
    workspace_dir: &Path,
    comfy: &ComfyUiProfile,
    slot: &ResolvedSlot,
) -> Result<ResolvedComfyUiSpec> {
    let workflow_template = load_comfy_workflow(workspace_dir, &comfy.workflow)?;
    resolve_comfyui_spec_with_workflow(comfy, slot, workflow_template)
}

pub fn resolve_comfyui_spec_with_workflow(
    comfy: &ComfyUiProfile,
    slot: &ResolvedSlot,
    workflow_template: BTreeMap<String, Value>,
) -> Result<ResolvedComfyUiSpec> {
    let output_node = match comfy.output_node {
        Some(ref out_sel) => {
            let selector = parse_comfy_node_selector(out_sel)?;
            Some(resolve_comfy_node_selector(
                &workflow_template,
                &selector,
                &comfy.workflow,
                "output_node",
            )?)
        }
        None => None,
    };
    let batch_size_target = match comfy.batch_size_binding {
        Some(ref batch_path) => {
            let (selector, field) = parse_comfy_binding_path(batch_path)?;
            let node_id = resolve_comfy_node_selector(
                &workflow_template,
                &selector,
                &comfy.workflow,
                "batch_size_binding",
            )?;
            Some((node_id, field))
        }
        None => None,
    };
    let mut bindings = Vec::with_capacity(comfy.bindings.len());

    for (target, value) in &comfy.bindings {
        let (selector, field) = parse_comfy_binding_path(target)?;
        let node_id =
            resolve_comfy_node_selector(&workflow_template, &selector, &comfy.workflow, target)?;

        if let Some(val) = resolve_comfy_binding_value(target, value, slot)? {
            bindings.push(ResolvedComfyBinding {
                node_id,
                field,
                value: val,
            });
        }
    }

    Ok(ResolvedComfyUiSpec {
        workflow_rel_path: sanitize_workspace_rel_path(&comfy.workflow)?,
        output_node,
        batch_size_target,
        timeout_ms: comfy.timeout_ms,
        poll_interval_ms: comfy.poll_interval_ms,
        workflow_template,
        bindings,
    })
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
                let resolved_val = resolve_comfy_binding_value(target, value, slot)?;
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

fn resolve_comfy_binding_value(
    target: &str,
    value: &ComfyBindingValue,
    slot: &ResolvedSlot,
) -> Result<Option<ResolvedComfyValue>> {
    match value {
        ComfyBindingValue::Bool(b) => Ok(Some(ResolvedComfyValue::Json(Value::Bool(*b)))),
        ComfyBindingValue::Int(i) => Ok(Some(ResolvedComfyValue::Json(Value::from(*i)))),
        ComfyBindingValue::Float(f) => Ok(Some(ResolvedComfyValue::Json(Value::from(*f)))),
        ComfyBindingValue::ImageSpec {
            image,
            fallback,
            optional,
        } => {
            let primary = render_slot_template(image, slot)?;
            let chosen = if !primary.trim().is_empty() {
                Some(primary.trim().to_string())
            } else if let Some(fb) = fallback {
                let fb_rendered = render_slot_template(fb, slot)?;
                if !fb_rendered.trim().is_empty() {
                    Some(fb_rendered.trim().to_string())
                } else {
                    None
                }
            } else {
                None
            };
            match chosen {
                Some(raw_ref) => {
                    let parsed = parse_image_binding_ref(&raw_ref)?;
                    if matches!(&parsed, ImageBindingRef::WinnerSlot(t) if t == &slot.id) {
                        if let Some(fb) = fallback {
                            let fb_rendered = render_slot_template(fb, slot)?;
                            if fb_rendered.trim().is_empty() {
                                Ok(None)
                            } else {
                                Ok(Some(ResolvedComfyValue::Image(parse_image_binding_ref(
                                    &fb_rendered,
                                )?)))
                            }
                        } else if *optional {
                            Ok(None)
                        } else {
                            Err(UibeniError::Binding(format!(
                                "ComfyUI image binding '{target}' self-references '{}'",
                                slot.id
                            )))
                        }
                    } else {
                        Ok(Some(ResolvedComfyValue::Image(parsed)))
                    }
                }
                None if *optional => Ok(None),
                None => Err(UibeniError::Binding(format!(
                    "ComfyUI image binding '{target}' resolved to empty for slot '{}'",
                    slot.id
                ))),
            }
        }
        ComfyBindingValue::Template(tpl) => {
            let rendered = render_slot_template(tpl, slot)?;
            let trimmed = rendered.trim();
            if let Some(offset) = parse_seed_directive(trimmed) {
                Ok(Some(ResolvedComfyValue::Seed { offset }))
            } else if trimmed == "@candidate"
                || trimmed == "@parent"
                || trimmed.starts_with("@image(")
                || trimmed.starts_with("@winner(")
            {
                let parsed = parse_image_binding_ref(trimmed)?;
                Ok(Some(ResolvedComfyValue::Image(parsed)))
            } else {
                Ok(Some(ResolvedComfyValue::Json(Value::String(
                    normalize_prompt_commas(&rendered),
                ))))
            }
        }
    }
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

pub fn collect_profile_static_image_refs(profile: &RenderProfile, slot: &ResolvedSlot) -> Vec<String> {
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
                    resolve_comfy_binding_value(target, value, slot)
                {
                    out.push(rel);
                }
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComfyWorkflowNodeCheck {
    pub node_id: String,
    pub class_type: String,
    pub combo_inputs: Vec<(String, String)>,
}

pub fn extract_comfy_workflow_preflight_checks(
    workflow: &BTreeMap<String, Value>,
) -> Vec<ComfyWorkflowNodeCheck> {
    let mut out = Vec::new();
    for (node_id, node_val) in workflow {
        let Some(class_type) = node_val.get("class_type").and_then(Value::as_str) else {
            continue;
        };
        let mut combo_inputs = Vec::new();
        if let Some(inputs) = node_val.get("inputs").and_then(Value::as_object) {
            let fields: &[&str] = match class_type {
                "CheckpointLoaderSimple" | "CheckpointLoader" => &["ckpt_name"],
                "UNETLoader" => &["unet_name"],
                "CLIPLoader" => &["clip_name"],
                "DualCLIPLoader" => &["clip_name1", "clip_name2"],
                "LoraLoader" | "LoraLoaderModelOnly" => &["lora_name"],
                "VAELoader" => &["vae_name"],
                "UpscaleModelLoader" => &["model_name"],
                "KSampler" | "KSamplerAdvanced" => &["sampler_name", "scheduler"],
                _ => &[],
            };
            for field in fields {
                if let Some(val) = inputs.get(*field).and_then(Value::as_str) {
                    if !val.trim().is_empty() {
                        combo_inputs.push(((*field).to_string(), val.to_string()));
                    }
                }
            }
        }
        out.push(ComfyWorkflowNodeCheck {
            node_id: node_id.clone(),
            class_type: class_type.to_string(),
            combo_inputs,
        });
    }
    out
}

fn split_top_level_comma_segments(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut in_weight_block = false;
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b':' && bytes[i + 1] == b':' {
            in_weight_block = !in_weight_block;
            i += 2;
            continue;
        }
        if bytes[i] == b',' && !in_weight_block {
            out.push(&input[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    out.push(&input[start..]);
    out
}

fn clean_prompt_segment(raw: &str) -> &str {
    let mut s = raw.trim();
    if let Some(after_dot) = s.strip_prefix('.') {
        if !after_dot.starts_with('.') && !after_dot.starts_with(|c: char| c.is_ascii_digit()) {
            s = after_dot.trim_start();
        }
    }
    s
}

fn normalize_prompt_commas(input: &str) -> String {
    let mut parts = Vec::new();
    for segment in split_top_level_comma_segments(input) {
        let trimmed = clean_prompt_segment(segment);
        if !trimmed.is_empty() {
            parts.push(trimmed);
        }
    }
    parts.join(", ")
}

pub fn extract_and_apply_inline_negatives(raw_pos: &str, raw_neg: &str) -> (String, String) {
    let mut raw_positives: Vec<String> = Vec::new();
    let mut subtracted_lower: BTreeSet<String> = BTreeSet::new();
    let mut added_negatives: Vec<String> = Vec::new();

    for segment in split_top_level_comma_segments(raw_pos) {
        let trimmed = clean_prompt_segment(segment);
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('-') {
            let rest_trimmed = rest.trim_start();
            if rest_trimmed
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
            {
                let (neg_part, trailing_prose) = match rest_trimmed.split_once(". ") {
                    Some((n, prose)) => (n, Some(prose.trim())),
                    None => (rest_trimmed, None),
                };
                let clean_neg = neg_part.trim().trim_end_matches('.').trim();
                if !clean_neg.is_empty() {
                    let lower = clean_neg.to_ascii_lowercase();
                    if subtracted_lower.insert(lower) {
                        added_negatives.push(clean_neg.to_string());
                    }
                }
                if let Some(prose) = trailing_prose.filter(|s| !s.is_empty()) {
                    raw_positives.push(prose.to_string());
                }
                continue;
            }
        }
        raw_positives.push(trimmed.to_string());
    }

    let kept_positives: Vec<String> = if subtracted_lower.is_empty() {
        raw_positives
    } else {
        let mut filtered = Vec::with_capacity(raw_positives.len());
        for seg in raw_positives {
            if let Some((first_clause, rest_prose)) = seg.split_once(". ") {
                let norm = first_clause.trim().to_ascii_lowercase();
                if subtracted_lower.contains(&norm) {
                    let trimmed_prose = rest_prose.trim();
                    if !trimmed_prose.is_empty() {
                        filtered.push(trimmed_prose.to_string());
                    }
                    continue;
                }
            }
            let norm = seg.trim().trim_end_matches('.').trim().to_ascii_lowercase();
            if !subtracted_lower.contains(&norm) {
                filtered.push(seg);
            }
        }
        filtered
    };

    let mut neg_parts: Vec<String> = Vec::new();
    let mut seen_neg: BTreeSet<String> = BTreeSet::new();
    for seg in split_top_level_comma_segments(raw_neg) {
        let t = seg.trim();
        if !t.is_empty() && seen_neg.insert(t.to_ascii_lowercase()) {
            neg_parts.push(t.to_string());
        }
    }
    for neg in added_negatives {
        if seen_neg.insert(neg.to_ascii_lowercase()) {
            neg_parts.push(neg);
        }
    }

    (kept_positives.join(", "), neg_parts.join(", "))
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
        assert_eq!(resolved_v5.references[0].description, "character_mainoutfit");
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
        assert_eq!(compiled["44"]["inputs"]["model"], serde_json::json!(["46", 0]));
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
        assert_eq!(
            compiled["44"]["inputs"]["denoise"],
            serde_json::json!(1.0)
        );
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
                && b.value == ResolvedComfyValue::Image(ImageBindingRef::ImageFile("refs/master.png".into()))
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
                && b.value == ResolvedComfyValue::Image(ImageBindingRef::WinnerSlot("Char_default".into()))
        }));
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
        solo_vars.insert("char1_prompt".into(), "girl, silver hair, gentle smile, -gentle smile, angry".into());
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
        assert_eq!(resolved_solo.characters[0].prompt, "girl, silver hair, angry");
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
}
