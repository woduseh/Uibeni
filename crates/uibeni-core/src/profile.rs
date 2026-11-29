use crate::{
    error::{Result, UibeniError},
    manifest::{sanitize_workspace_rel_path, validate_identifier, StudioManifest},
    planner::{extract_winner_refs, ResolvedSlot},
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

// https://docs.novelai.net/en/subscription (2026-11-20): Opus free tier caps at 28 steps and 1024x1024 area.
pub const NOVELAI_FREE_MAX_STEPS: u32 = 28;
pub const NOVELAI_FREE_MAX_PIXELS: u64 = 1024 * 1024;
// https://docs.novelai.net/en/image/precisereference (2026-11-20): Precise Reference is V4.5-only (+5 Anlas/ref).
pub const NOVELAI_REFERENCE_ANLAS: u32 = 5;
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
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Position2D {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NovelAiCharacterSpec {
    pub prompt: String,
    #[serde(default)]
    pub negative_prompt: String,
    #[serde(default)]
    pub position: Option<Position2D>,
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
    pub optional: Option<bool>,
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
    #[serde(default)]
    pub cfg_rescale: f64,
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
}

fn default_nai_model() -> String {
    "nai-diffusion-4-5-full".to_string()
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
    5.0
}
fn default_nai_sampler() -> String {
    "k_euler_ancestral".to_string()
}
fn default_nai_noise_schedule() -> String {
    "karras".to_string()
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
    #[serde(default = "default_comfy_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_comfy_poll_interval_ms")]
    pub poll_interval_ms: u64,
    #[serde(default)]
    pub bindings: BTreeMap<String, ComfyBindingValue>,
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
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedNovelAiRef {
    pub source: ImageBindingRef,
    pub strength: f64,
    pub secondary_strength: f64,
    pub information_extracted: f64,
    pub description: String,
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

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedComfyUiSpec {
    pub workflow_rel_path: String,
    pub timeout_ms: u64,
    pub poll_interval_ms: u64,
    pub workflow_template: BTreeMap<String, Value>,
    pub bindings: Vec<ResolvedComfyBinding>,
}

pub fn novelai_supports_precise_reference(model: &str) -> bool {
    model.starts_with("nai-diffusion-4-5")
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

pub fn load_profile(workspace_dir: &Path, rel_path: &str) -> Result<RenderProfile> {
    let norm = sanitize_workspace_rel_path(rel_path)?;
    let full = workspace_dir.join(&norm);
    let raw = fs::read_to_string(&full).map_err(|err| {
        UibeniError::Profile(format!("failed to read profile '{}': {err}", full.display()))
    })?;
    let profile: RenderProfile = serde_saphyr::from_str(&raw)?;
    validate_profile(workspace_dir, &profile)?;
    Ok(profile)
}

pub fn parse_profile_str(yaml: &str) -> Result<RenderProfile> {
    let profile: RenderProfile = serde_saphyr::from_str(yaml)?;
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
            for r in &nai.reference_images {
                if !r.strength.is_finite() || !(0.0..=1.0).contains(&r.strength) {
                    return Err(UibeniError::Profile(format!(
                        "reference strength must be 0.0..=1.0, got {}",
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
        for target in comfy.bindings.keys() {
            let (node_id, _) = parse_comfy_binding_path(target)?;
            if !workflow.contains_key(node_id) {
                return Err(UibeniError::Binding(format!(
                    "binding '{target}' references unknown ComfyUI node '{node_id}' in '{}'",
                    comfy.workflow
                )));
            }
        }
    }
    Ok(())
}

pub fn parse_comfy_binding_path(path: &str) -> Result<(&str, &str)> {
    let mut parts = path.splitn(3, '.');
    let (Some(node_id), Some(inputs_kw), Some(field)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(UibeniError::Binding(format!(
            "invalid ComfyUI binding path '{path}' (expected '<node_id>.inputs.<field>')"
        )));
    };
    if node_id.trim().is_empty() || inputs_kw != "inputs" || field.trim().is_empty() {
        return Err(UibeniError::Binding(format!(
            "invalid ComfyUI binding path '{path}' (expected '<node_id>.inputs.<field>')"
        )));
    }
    Ok((node_id, field))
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
        || obj.get("links").and_then(Value::as_array).is_some()
    {
        return Err(UibeniError::Workflow(
            "ComfyUI workflow is in UI graph format ('nodes'/'links'); export via 'Workflow -> Export (API)'"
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
        let replacement = if key == "slot.id" {
            slot.id.as_str()
        } else {
            slot.vars.get(key).map(String::as_str).unwrap_or("")
        };
        output.push_str(replacement);
        rest = &after[end + 2..];
    }
    output.push_str(rest);
    Ok(output)
}

pub fn parse_image_binding_ref(raw: &str) -> Result<ImageBindingRef> {
    let trimmed = raw.trim();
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
        "invalid image binding '{raw}' (expected @image(<rel_path>) or @winner(<slot_id>))"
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
            "Precise Reference (director_reference_images) is only supported on NovelAI V4.5 models, got '{model}'"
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
    let base_caption = normalize_prompt_commas(&render_slot_template(&nai.base_caption, slot)?);
    let negative_prompt =
        normalize_prompt_commas(&render_slot_template(&nai.negative_prompt, slot)?);

    let mut characters = Vec::with_capacity(nai.characters.len());
    for ch in &nai.characters {
        characters.push(ResolvedNovelAiCharacter {
            prompt: normalize_prompt_commas(&render_slot_template(&ch.prompt, slot)?),
            negative_prompt: normalize_prompt_commas(&render_slot_template(
                &ch.negative_prompt,
                slot,
            )?),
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
        references.push(ResolvedNovelAiRef {
            source: parsed,
            strength: spec.strength,
            secondary_strength: spec.secondary_strength,
            information_extracted: spec.information_extracted,
            description: spec.description.clone(),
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

    let estimated_anlas = estimate_novelai_anlas(
        &nai.model,
        nai.width,
        nai.height,
        nai.steps,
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

pub fn resolve_comfyui_spec(
    workspace_dir: &Path,
    comfy: &ComfyUiProfile,
    slot: &ResolvedSlot,
) -> Result<ResolvedComfyUiSpec> {
    let workflow_template = load_comfy_workflow(workspace_dir, &comfy.workflow)?;
    let mut bindings = Vec::with_capacity(comfy.bindings.len());

    for (target, value) in &comfy.bindings {
        let (node_id, field) = parse_comfy_binding_path(target)?;
        if !workflow_template.contains_key(node_id) {
            return Err(UibeniError::Binding(format!(
                "binding '{target}' references unknown ComfyUI node '{node_id}'"
            )));
        }

        let resolved_val = match value {
            ComfyBindingValue::Bool(b) => Some(ResolvedComfyValue::Json(Value::Bool(*b))),
            ComfyBindingValue::Int(i) => Some(ResolvedComfyValue::Json(Value::from(*i))),
            ComfyBindingValue::Float(f) => Some(ResolvedComfyValue::Json(Value::from(*f))),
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
                                    None
                                } else {
                                    Some(ResolvedComfyValue::Image(parse_image_binding_ref(
                                        &fb_rendered,
                                    )?))
                                }
                            } else if *optional {
                                None
                            } else {
                                return Err(UibeniError::Binding(format!(
                                    "ComfyUI image binding '{target}' self-references '{}'",
                                    slot.id
                                )));
                            }
                        } else {
                            Some(ResolvedComfyValue::Image(parsed))
                        }
                    }
                    None if *optional => None,
                    None => {
                        return Err(UibeniError::Binding(format!(
                            "ComfyUI image binding '{target}' resolved to empty for slot '{}'",
                            slot.id
                        )));
                    }
                }
            }
            ComfyBindingValue::Template(tpl) => {
                let rendered = render_slot_template(tpl, slot)?;
                let trimmed = rendered.trim();
                if let Some(offset) = parse_seed_directive(trimmed) {
                    Some(ResolvedComfyValue::Seed { offset })
                } else if trimmed.starts_with("@image(") || trimmed.starts_with("@winner(") {
                    let parsed = parse_image_binding_ref(trimmed)?;
                    Some(ResolvedComfyValue::Image(parsed))
                } else {
                    Some(ResolvedComfyValue::Json(Value::String(
                        normalize_prompt_commas(&rendered),
                    )))
                }
            }
        };

        if let Some(val) = resolved_val {
            bindings.push(ResolvedComfyBinding {
                node_id: node_id.to_string(),
                field: field.to_string(),
                value: val,
            });
        }
    }

    Ok(ResolvedComfyUiSpec {
        workflow_rel_path: sanitize_workspace_rel_path(&comfy.workflow)?,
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
            let resolved = resolve_comfyui_spec(workspace_dir, comfy, slot)?;
            for binding in resolved.bindings {
                if let ResolvedComfyValue::Image(ImageBindingRef::WinnerSlot(target)) =
                    binding.value
                {
                    if target != slot.id {
                        deps.insert(target);
                    }
                }
            }
        }
    }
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
            let resolved = resolve_comfyui_spec(workspace_dir, comfy, slot).ok()?;
            for b in resolved.bindings {
                if let ResolvedComfyValue::Image(ImageBindingRef::ImageFile(rel)) = b.value {
                    let full = workspace_dir.join(rel);
                    if full.is_file() {
                        return Some(full);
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

fn normalize_prompt_commas(input: &str) -> String {
    let mut parts = Vec::new();
    for segment in input.split(',') {
        let trimmed = segment.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed);
        }
    }
    parts.join(", ")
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

        let v5_bad_yaml = r#"
backend: novelai
model: nai-diffusion-5-full
width: 832
height: 1216
steps: 28
base_caption: "1girl, {{emotion_tags}}"
reference_images:
  - source: "{{anchor}}"
"#;
        let v5_bad = parse_profile_str(v5_bad_yaml).unwrap();
        assert_eq!(estimate_slot_anlas(&v5_bad, anchor_slot).unwrap(), 0);
        assert!(estimate_slot_anlas(&v5_bad, derived_slot).is_err());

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
    fn comfyui_rejects_ui_workflow_and_resolves_dual_bindings() {
        let ui_json = r#"{"nodes": [{"id": 1}], "links": []}"#;
        assert!(parse_comfy_workflow_json(ui_json).is_err());

        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("workflows")).unwrap();
        fs::create_dir_all(dir.path().join("profiles")).unwrap();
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
            output_rel_path: "assets/other/image/Char_default.webp".into(),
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
}
