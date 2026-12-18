use crate::{
    error::{Result, UibeniError},
    presets::{enrich_outfit_virtual_fields, expand_axis_spec_items},
    store::{deserialize_optional_crop_rect, CropRect},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};

pub const MANIFEST_FILENAME: &str = "uibeni.yaml";
pub const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudioManifest {
    #[serde(default = "default_version")]
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub default_profile: Option<String>,
    #[serde(default)]
    pub default_refine_profile: Option<String>,
    #[serde(default)]
    pub target: Option<ExportTarget>,
    #[serde(default)]
    pub characters: Vec<CharacterManifestSpec>,
    #[serde(default, deserialize_with = "deserialize_axes_map")]
    pub axes: BTreeMap<String, Vec<AxisItem>>,
    #[serde(default)]
    pub rules: Vec<SlotRule>,
    #[serde(default)]
    pub slots: Vec<CustomSlot>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

fn default_version() -> u32 {
    MANIFEST_VERSION
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportTarget {
    #[serde(alias = "target_dir", alias = "work_dir", alias = "dir")]
    pub uifumi_bot_dir: String,
    #[serde(default = "default_assets_subdir")]
    pub assets_subdir: String,
    #[serde(default)]
    pub icon_path: Option<String>,
    #[serde(default)]
    pub format: ExportFormat,
    #[serde(default)]
    pub max_dimension: Option<u32>,
}

fn default_assets_subdir() -> String {
    "assets/other/image".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExportFormat {
    WebpLossy { quality: u8 },
    WebpLossless,
    Png,
}

impl Default for ExportFormat {
    fn default() -> Self {
        Self::WebpLossy { quality: 88 }
    }
}

impl ExportFormat {
    pub fn extension(&self) -> &'static str {
        match self {
            Self::WebpLossy { .. } | Self::WebpLossless => "webp",
            Self::Png => "png",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AxisItem {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AxisPresetSpec {
    #[serde(default)]
    presets: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    items: Vec<AxisItem>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RawAxisDefinition {
    List(Vec<AxisItem>),
    Spec(AxisPresetSpec),
}

fn deserialize_axes_map<'de, D>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, Vec<AxisItem>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw_map: BTreeMap<String, RawAxisDefinition> = BTreeMap::deserialize(deserializer)?;
    let mut expanded = BTreeMap::new();
    for (axis_name, def) in raw_map {
        let items = match def {
            RawAxisDefinition::List(mut list) => {
                for item in &mut list {
                    enrich_outfit_virtual_fields(item);
                }
                list
            }
            RawAxisDefinition::Spec(spec) => {
                expand_axis_spec_items(&axis_name, &spec.presets, &spec.exclude, spec.items)
                    .map_err(serde::de::Error::custom)?
            }
        };
        expanded.insert(axis_name, items);
    }
    Ok(expanded)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub enum SlotRole {
    #[default]
    Inline,
    Icon,
    Reference,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AxisSelector {
    #[default]
    All,
    Include(Vec<String>),
    Exclude(Vec<String>),
}

impl<'de> Deserialize<'de> for AxisSelector {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Tagged {
            All,
            Include(Vec<String>),
            Exclude(Vec<String>),
        }

        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            List(Vec<String>),
            Tagged(Tagged),
        }

        match Repr::deserialize(deserializer)? {
            Repr::List(items) => Ok(Self::Include(items)),
            Repr::Tagged(Tagged::All) => Ok(Self::All),
            Repr::Tagged(Tagged::Include(items)) => Ok(Self::Include(items)),
            Repr::Tagged(Tagged::Exclude(items)) => Ok(Self::Exclude(items)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct UimoriVisualFraming {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "focalX",
        alias = "focal_x"
    )]
    pub focal_x: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "focalY",
        alias = "focal_y"
    )]
    pub focal_y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
}

impl UimoriVisualFraming {
    pub fn is_empty(&self) -> bool {
        self.focal_x.is_none() && self.focal_y.is_none() && self.scale.is_none()
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(fx) = self.focal_x {
            if !fx.is_finite() || !(0.0..=1.0).contains(&fx) {
                return Err(UibeniError::Manifest(format!(
                    "visual.framing.focal_x must be 0.0..=1.0, got {fx}"
                )));
            }
        }
        if let Some(fy) = self.focal_y {
            if !fy.is_finite() || !(0.0..=1.0).contains(&fy) {
                return Err(UibeniError::Manifest(format!(
                    "visual.framing.focal_y must be 0.0..=1.0, got {fy}"
                )));
            }
        }
        if let Some(scale) = self.scale {
            if !scale.is_finite() || !(0.25..=4.0).contains(&scale) {
                return Err(UibeniError::Manifest(format!(
                    "visual.framing.scale must be 0.25..=4.0, got {scale}"
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UimoriVisualSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "entityId")]
    pub entity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "locationId")]
    pub location_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "outfitId")]
    pub outfit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "use",
        alias = "use_mode"
    )]
    pub use_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framing: Option<UimoriVisualFraming>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "allowedUse")]
    pub allowed_use: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "setAsPortrait"
    )]
    pub set_as_portrait: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "themeAssetName"
    )]
    pub theme_asset_name: Option<String>,
}

impl UimoriVisualSpec {
    pub fn merge_from(&mut self, other: &Self) {
        if other.role.is_some() {
            self.role = other.role.clone();
        }
        if other.entity_id.is_some() {
            self.entity_id = other.entity_id.clone();
        }
        if other.location_id.is_some() {
            self.location_id = other.location_id.clone();
        }
        if other.outfit_id.is_some() {
            self.outfit_id = other.outfit_id.clone();
        }
        if other.expression.is_some() {
            self.expression = other.expression.clone();
        }
        if other.event.is_some() {
            self.event = other.event.clone();
        }
        if !other.aliases.is_empty() {
            self.aliases = other.aliases.clone();
        }
        if !other.tags.is_empty() {
            self.tags = other.tags.clone();
        }
        if other.use_mode.is_some() {
            self.use_mode = other.use_mode.clone();
        }
        if other.framing.is_some() {
            self.framing = other.framing.clone();
        }
        if other.alt.is_some() {
            self.alt = other.alt.clone();
        }
        if other.allowed_use.is_some() {
            self.allowed_use = other.allowed_use.clone();
        }
        if other.set_as_portrait.is_some() {
            self.set_as_portrait = other.set_as_portrait;
        }
        if other.theme_asset_name.is_some() {
            self.theme_asset_name = other.theme_asset_name.clone();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotOverride {
    pub when: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub refine_profile: Option<String>,
    #[serde(default)]
    pub output_template: Option<String>,
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    #[serde(default)]
    pub export_format: Option<ExportFormat>,
    #[serde(default)]
    pub max_dimension: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual: Option<UimoriVisualSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotRule {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub role: SlotRole,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub refine_profile: Option<String>,
    pub id_template: String,
    #[serde(default)]
    pub output_template: Option<String>,
    #[serde(default)]
    pub when_to_use_template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default)]
    pub matrix: BTreeMap<String, AxisSelector>,
    #[serde(default)]
    pub exclude_combos: Vec<BTreeMap<String, String>>,
    #[serde(default)]
    pub overrides: Vec<SlotOverride>,
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual: Option<UimoriVisualSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutfitManifestSpec {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub head: Option<String>,
    #[serde(default)]
    pub outer: Option<String>,
    #[serde(default)]
    pub top: Option<String>,
    #[serde(default)]
    pub bottom: Option<String>,
    #[serde(default)]
    pub legs: Option<String>,
    #[serde(default)]
    pub feet: Option<String>,
    #[serde(default)]
    pub reference_image_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_crop_rect",
        skip_serializing_if = "Option::is_none"
    )]
    pub reference_crop: Option<CropRect>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterManifestSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub gender: Option<String>,
    pub appearance: String,
    #[serde(default)]
    pub reference_image_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_crop_rect",
        skip_serializing_if = "Option::is_none"
    )]
    pub reference_crop: Option<CropRect>,
    #[serde(default)]
    pub outfits_axis: Option<String>,
    #[serde(default)]
    pub outfits: Vec<OutfitManifestSpec>,
    #[serde(default)]
    pub active_outfit: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        alias = "assetAliases"
    )]
    pub asset_aliases: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomSlot {
    pub id: String,
    #[serde(default)]
    pub role: SlotRole,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub refine_profile: Option<String>,
    #[serde(default)]
    pub output_path: Option<String>,
    #[serde(default)]
    pub export_format: Option<ExportFormat>,
    #[serde(default)]
    pub max_dimension: Option<u32>,
    #[serde(default)]
    pub when_to_use: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual: Option<UimoriVisualSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub enum SelectionState {
    #[default]
    Empty,
    Staged {
        candidate_id: String,
    },
    Locked {
        candidate_id: String,
    },
}

impl SelectionState {
    pub fn can_agent_update(&self) -> bool {
        !matches!(self, Self::Locked { .. })
    }

    pub fn candidate_id(&self) -> Option<&str> {
        match self {
            Self::Empty => None,
            Self::Staged { candidate_id } | Self::Locked { candidate_id } => {
                Some(candidate_id.as_str())
            }
        }
    }
}

pub fn load_manifest(workspace_dir: &Path) -> Result<StudioManifest> {
    let path = workspace_dir.join(MANIFEST_FILENAME);
    let raw = fs::read_to_string(&path).map_err(|err| {
        UibeniError::Manifest(format!("failed to read {}: {err}", path.display()))
    })?;
    parse_manifest(&raw)
}

pub fn parse_manifest(yaml: &str) -> Result<StudioManifest> {
    let manifest: StudioManifest = crate::from_yaml_str(yaml)?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

pub fn validate_manifest(manifest: &StudioManifest) -> Result<()> {
    if manifest.version != MANIFEST_VERSION {
        return Err(UibeniError::Manifest(format!(
            "unsupported manifest version {} (expected {})",
            manifest.version, MANIFEST_VERSION
        )));
    }
    if manifest.name.trim().is_empty() {
        return Err(UibeniError::Manifest(
            "manifest name must not be empty".to_string(),
        ));
    }
    if let Some(target) = &manifest.target {
        validate_export_format(&target.format)?;
    }
    for rule in &manifest.rules {
        if let Some(ref vis) = rule.visual {
            validate_visual_spec_static(vis)?;
        }
        for ov in &rule.overrides {
            if let Some(fmt) = &ov.export_format {
                validate_export_format(fmt)?;
            }
            if let Some(ref vis) = ov.visual {
                validate_visual_spec_static(vis)?;
            }
        }
    }
    for custom in &manifest.slots {
        if let Some(fmt) = &custom.export_format {
            validate_export_format(fmt)?;
        }
        if let Some(ref vis) = custom.visual {
            validate_visual_spec_static(vis)?;
        }
    }
    validate_characters(manifest)?;
    Ok(())
}

pub(crate) fn is_valid_uimori_ref_image_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if matches!(value, "__proto__" | "constructor" | "prototype") {
        return false;
    }
    let first_ok = bytes[0].is_ascii_alphanumeric() || matches!(bytes[0], b'_' | b'-');
    first_ok
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'-' | b'.'))
}

pub(crate) fn normalize_uimori_asset_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(64));
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-') {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    let mut slug: String = trimmed.chars().take(64).collect();
    if slug.is_empty()
        || !slug.as_bytes()[0].is_ascii_alphanumeric()
        || matches!(slug.as_str(), "__proto__" | "constructor" | "prototype")
    {
        slug = format!(
            "asset-{}",
            slug.trim_matches(|c: char| !c.is_ascii_alphanumeric())
        );
        slug = slug.trim_end_matches('-').chars().take(64).collect();
        if slug == "asset" {
            slug = "asset-1".to_string();
        }
    }
    slug
}

pub(crate) fn normalize_uimori_theme_asset_name(raw: &str) -> String {
    let base = raw.trim();
    let without_ext = match base.rfind('.') {
        Some(idx) if idx > 0 => &base[..idx],
        _ => base,
    };
    let mut out = String::with_capacity(without_ext.len().min(32));
    let mut prev_dash = false;
    for ch in without_ext.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let cleaned = out.trim_matches('-');
    if cleaned.is_empty() {
        return "asset-1".to_string();
    }
    let with_lead = if cleaned.as_bytes()[0].is_ascii_lowercase() {
        cleaned.to_string()
    } else {
        format!("a-{cleaned}")
    };
    let truncated: String = with_lead.chars().take(32).collect();
    let trimmed = truncated.trim_end_matches('-');
    if trimmed.is_empty() {
        "asset-1".to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn parse_crop_rect_str(raw: &str) -> Option<CropRect> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        let rect: CropRect = serde_json::from_str(trimmed).ok()?;
        rect.validate().ok()?;
        return Some(rect);
    }
    if trimmed.starts_with('[') {
        let arr: [f64; 4] = serde_json::from_str(trimmed).ok()?;
        let rect = CropRect {
            x: arr[0],
            y: arr[1],
            w: arr[2],
            h: arr[3],
        };
        rect.validate().ok()?;
        return Some(rect);
    }
    let parts: Vec<f64> = trimmed
        .split(',')
        .map(|s| s.trim().parse::<f64>().ok())
        .collect::<Option<Vec<_>>>()?;
    if parts.len() != 4 {
        return None;
    }
    let rect = CropRect {
        x: parts[0],
        y: parts[1],
        w: parts[2],
        h: parts[3],
    };
    rect.validate().ok()?;
    Some(rect)
}

pub const UIMORI_VISUAL_ROLES: &[&str] = &[
    "background",
    "cutout",
    "portrait",
    "cg",
    "prop",
    "icon",
    "illustration",
];
pub const UIMORI_VISUAL_USES: &[&str] = &["ambient", "cue", "explicit", "hidden"];
pub const UIMORI_ALLOWED_USES: &[&str] = &["profile", "inline", "both"];

fn validate_visual_spec_static(vis: &UimoriVisualSpec) -> Result<()> {
    if let Some(ref role) = vis.role {
        let trimmed = role.trim();
        if !trimmed.contains("{{") && !UIMORI_VISUAL_ROLES.contains(&trimmed) {
            return Err(UibeniError::Manifest(format!(
                "visual.role must be one of {:?}, got '{role}'",
                UIMORI_VISUAL_ROLES
            )));
        }
    }
    if let Some(ref use_mode) = vis.use_mode {
        let trimmed = use_mode.trim();
        if !trimmed.contains("{{") && !UIMORI_VISUAL_USES.contains(&trimmed) {
            return Err(UibeniError::Manifest(format!(
                "visual.use must be one of {:?}, got '{use_mode}'",
                UIMORI_VISUAL_USES
            )));
        }
    }
    if let Some(ref allowed) = vis.allowed_use {
        let trimmed = allowed.trim();
        if !trimmed.contains("{{") && !UIMORI_ALLOWED_USES.contains(&trimmed) {
            return Err(UibeniError::Manifest(format!(
                "visual.allowed_use must be one of {:?}, got '{allowed}'",
                UIMORI_ALLOWED_USES
            )));
        }
    }
    if let Some(ref framing) = vis.framing {
        framing.validate()?;
    }
    if vis.aliases.len() > 32 {
        return Err(UibeniError::Manifest(format!(
            "visual.aliases supports at most 32 entries, got {}",
            vis.aliases.len()
        )));
    }
    if vis.tags.len() > 32 {
        return Err(UibeniError::Manifest(format!(
            "visual.tags supports at most 32 entries, got {}",
            vis.tags.len()
        )));
    }
    Ok(())
}

pub(crate) const MAX_ILLUSTRATION_PROFILES: usize = 256;
pub const MAX_NATIVE_ENTITIES: usize = 1000;
pub const MAX_NATIVE_ASSET_ALIASES: usize = 250;
pub const MAX_LEGACY_CHARACTER_OUTFITS: usize = 16;
pub const MAX_NATIVE_CHARACTER_OUTFITS: usize = 50;
pub const MAX_CHARACTER_APPEARANCE_CHARS: usize = 16_000;

fn validate_characters(manifest: &StudioManifest) -> Result<()> {
    if manifest.characters.len() > MAX_NATIVE_ENTITIES {
        return Err(UibeniError::Manifest(format!(
            "manifest supports at most {MAX_NATIVE_ENTITIES} characters, got {}",
            manifest.characters.len()
        )));
    }
    let mut seen_ids = std::collections::BTreeSet::new();
    for ch in &manifest.characters {
        validate_identifier(&ch.id)?;
        if !seen_ids.insert(ch.id.as_str()) {
            return Err(UibeniError::Manifest(format!(
                "duplicate character id '{}'",
                ch.id
            )));
        }
        let name = ch.name.trim();
        if name.is_empty() || name.chars().count() > 200 {
            return Err(UibeniError::Manifest(format!(
                "character '{}' name must be 1..=200 chars",
                ch.id
            )));
        }
        let appearance = ch.appearance.trim();
        if appearance.is_empty() || appearance.chars().count() > MAX_CHARACTER_APPEARANCE_CHARS {
            return Err(UibeniError::Manifest(format!(
                "character '{}' appearance must be 1..={MAX_CHARACTER_APPEARANCE_CHARS} chars",
                ch.id
            )));
        }
        if let Some(ref gender) = ch.gender {
            let trimmed = gender.trim();
            if trimmed.is_empty() || trimmed.chars().count() > 100 {
                return Err(UibeniError::Manifest(format!(
                    "character '{}' gender must be 1..=100 chars, got '{gender}'",
                    ch.id
                )));
            }
        }
        if let Some(ref ref_id) = ch.reference_image_id {
            if !is_valid_uimori_ref_image_id(ref_id.trim()) {
                return Err(UibeniError::Manifest(format!(
                    "character '{}' has invalid reference_image_id '{ref_id}'",
                    ch.id
                )));
            }
        }
        if let Some(ref crop) = ch.reference_crop {
            crop.validate().map_err(|_| {
                UibeniError::Manifest(format!(
                    "character '{}' has invalid reference_crop {:?} (expected normalized x,y,w,h in 0..=1)",
                    ch.id, crop
                ))
            })?;
        }
        if ch.asset_aliases.len() > MAX_NATIVE_ASSET_ALIASES {
            return Err(UibeniError::Manifest(format!(
                "character '{}' exceeds {MAX_NATIVE_ASSET_ALIASES} asset_aliases ({})",
                ch.id,
                ch.asset_aliases.len()
            )));
        }
        for (alias, image_id) in &ch.asset_aliases {
            let trimmed_alias = alias.trim();
            if trimmed_alias.is_empty() || trimmed_alias.chars().count() > 120 {
                return Err(UibeniError::Manifest(format!(
                    "character '{}' has invalid asset alias '{alias}' (must be 1..=120 chars)",
                    ch.id
                )));
            }
            if !is_valid_uimori_ref_image_id(image_id.trim()) {
                return Err(UibeniError::Manifest(format!(
                    "character '{}' asset alias '{alias}' references invalid image_id '{image_id}'",
                    ch.id
                )));
            }
        }
        let mut outfit_ids = std::collections::BTreeSet::new();
        if let Some(ref axis_name) = ch.outfits_axis {
            let items = manifest.axes.get(axis_name).ok_or_else(|| {
                UibeniError::Manifest(format!(
                    "character '{}' outfits_axis references unknown axis '{axis_name}'",
                    ch.id
                ))
            })?;
            for item in items {
                outfit_ids.insert(item.id.as_str());
                if let Some(ref_id) = item.fields.get("reference_image_id") {
                    if !ref_id.trim().is_empty() && !is_valid_uimori_ref_image_id(ref_id.trim()) {
                        return Err(UibeniError::Manifest(format!(
                            "character '{}' axis outfit '{}' has invalid reference_image_id '{ref_id}'",
                            ch.id, item.id
                        )));
                    }
                }
            }
        }
        for o in &ch.outfits {
            validate_identifier(&o.id)?;
            if let Some(ref ref_id) = o.reference_image_id {
                if !is_valid_uimori_ref_image_id(ref_id.trim()) {
                    return Err(UibeniError::Manifest(format!(
                        "character '{}' outfit '{}' has invalid reference_image_id '{ref_id}'",
                        ch.id, o.id
                    )));
                }
            }
            if let Some(ref crop) = o.reference_crop {
                crop.validate().map_err(|_| {
                    UibeniError::Manifest(format!(
                        "character '{}' outfit '{}' has invalid reference_crop {:?}",
                        ch.id, o.id, crop
                    ))
                })?;
            }
            outfit_ids.insert(o.id.as_str());
        }
        if outfit_ids.len() > MAX_NATIVE_CHARACTER_OUTFITS {
            return Err(UibeniError::Manifest(format!(
                "character '{}' exceeds {MAX_NATIVE_CHARACTER_OUTFITS} outfits ({})",
                ch.id,
                outfit_ids.len()
            )));
        }
        if let Some(ref active) = ch.active_outfit {
            let trimmed = active.trim();
            if !trimmed.is_empty() && !outfit_ids.is_empty() && !outfit_ids.contains(trimmed) {
                return Err(UibeniError::Manifest(format!(
                    "character '{}' active_outfit '{}' does not match any declared outfit",
                    ch.id, trimmed
                )));
            }
        }
    }
    Ok(())
}

fn validate_export_format(format: &ExportFormat) -> Result<()> {
    if let ExportFormat::WebpLossy { quality } = format {
        if !(1..=100).contains(quality) {
            return Err(UibeniError::Manifest(format!(
                "webp_lossy quality must be 1..=100, got {quality}"
            )));
        }
    }
    Ok(())
}

fn is_windows_reserved_device_name(value: &str) -> bool {
    let base = value.split('.').next().unwrap_or(value);
    matches!(
        base.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn validate_identifier(value: &str) -> Result<()> {
    let valid = !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    if !valid
        || value.starts_with('.')
        || value.ends_with('.')
        || value.contains("..")
        || is_windows_reserved_device_name(value)
    {
        return Err(UibeniError::InvalidIdentifier(value.to_string()));
    }
    Ok(())
}

pub fn sanitize_workspace_rel_path(rel_path: &str) -> Result<String> {
    let normalized = rel_path.trim().replace('\\', "/");
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized.contains(':')
        || normalized.contains('\0')
    {
        return Err(UibeniError::Manifest(format!(
            "invalid relative path '{rel_path}'"
        )));
    }
    let mut parts = Vec::new();
    for segment in normalized.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err(UibeniError::Manifest(format!(
                "path traversal not allowed in '{rel_path}'"
            )));
        }
        parts.push(segment);
    }
    if parts.is_empty() {
        return Err(UibeniError::Manifest(format!(
            "invalid relative path '{rel_path}'"
        )));
    }
    Ok(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{parse_profile_str, RenderProfile};

    #[test]
    fn yaml_12_strict_booleans_and_shorthand_axis_list() {
        let manifest_yaml = r#"
version: 1
name: yaml12-test
axes:
  flag:
    - id: on
      fields: { label: "active" }
    - id: no
      fields: { label: "refusal" }
    - id: off
      fields: { label: "idle" }
rules:
  - id_template: "Char_{{flag.id}}"
    matrix:
      flag: [on, no]
"#;
        let manifest = parse_manifest(manifest_yaml).unwrap();
        assert_eq!(manifest.axes["flag"].len(), 3);
        assert_eq!(manifest.axes["flag"][0].id, "on");
        assert_eq!(manifest.axes["flag"][1].id, "no");
        assert_eq!(
            manifest.rules[0].matrix["flag"],
            AxisSelector::Include(vec!["on".into(), "no".into()])
        );

        let profile_yaml = r#"
backend: novelai
model: nai-diffusion-5-full
base_caption: "1girl"
characters:
  - prompt: "girl, silver hair"
    position:
      x: 0.5
      y: 0.5
"#;
        let profile = parse_profile_str(profile_yaml).unwrap();
        let RenderProfile::Novelai(nai) = profile else {
            panic!("expected novelai profile");
        };
        let pos = nai.characters[0].position.as_ref().unwrap();
        assert_eq!(pos.x, 0.5);
        assert_eq!(pos.y, 0.5);
    }

    #[test]
    fn rejects_unknown_active_outfit_on_character() {
        let bad_yaml = r#"
version: 1
name: bad-active-outfit
characters:
  - id: temaia
    name: "테마이아"
    gender: girl
    appearance: "platinum-blonde hair, amber eyes"
    active_outfit: TypoOutfit
    outfits:
      - id: SaintessGown
        top: "ivory halter gown"
"#;
        let err = parse_manifest(bad_yaml).unwrap_err().to_string();
        assert!(err.contains("active_outfit 'TypoOutfit'"), "err={err}");
    }

    #[test]
    fn denies_unknown_fields_and_allows_explicit_meta() {
        let typo_root = r#"
version: 1
name: typo-test
character: []
"#;
        assert!(parse_manifest(typo_root).is_err());

        let typo_axis_item = r#"
version: 1
name: typo-axis
axes:
  outfit:
    - id: Home
      top: "missing fields wrapper"
"#;
        assert!(parse_manifest(typo_axis_item).is_err());

        let typo_rule = r#"
version: 1
name: typo-rule
rules:
  - id_template: "Hero"
    exclude_combo: []
"#;
        assert!(parse_manifest(typo_rule).is_err());

        let with_meta = r#"
version: 1
name: meta-ok
meta:
  author: "creator"
  notes: "custom metadata allowed here"
"#;
        let parsed = parse_manifest(with_meta).unwrap();
        assert_eq!(parsed.meta["author"], serde_json::json!("creator"));
    }

    #[test]
    fn validate_identifier_rejects_windows_reserved_and_dot_segments() {
        for bad in [
            "CON",
            "con",
            "Prn",
            "AUX",
            "NUL",
            "nul.png",
            "COM1",
            "com9.webp",
            "LPT1",
            "lpt9.txt",
            "hero.",
            "a..b",
            ".hidden",
            "",
        ] {
            assert!(
                matches!(
                    validate_identifier(bad),
                    Err(UibeniError::InvalidIdentifier(_))
                ),
                "expected InvalidIdentifier for '{bad}'"
            );
        }
        for ok in ["console", "Hero_1.v2", "com10", "lpt0", "Char-Default"] {
            assert!(
                validate_identifier(ok).is_ok(),
                "expected valid identifier for '{ok}'"
            );
        }
    }
}
