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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
        for ov in &rule.overrides {
            if let Some(fmt) = &ov.export_format {
                validate_export_format(fmt)?;
            }
        }
    }
    for custom in &manifest.slots {
        if let Some(fmt) = &custom.export_format {
            validate_export_format(fmt)?;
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
    let first_ok = bytes[0].is_ascii_alphanumeric() || matches!(bytes[0], b'_' | b'-');
    first_ok
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'-' | b'.'))
}

pub(crate) const MAX_ILLUSTRATION_PROFILES: usize = 256;
pub const MAX_LEGACY_CHARACTER_OUTFITS: usize = 16;
pub const MAX_NATIVE_CHARACTER_OUTFITS: usize = 50;
pub const MAX_CHARACTER_APPEARANCE_CHARS: usize = 16_000;

fn validate_characters(manifest: &StudioManifest) -> Result<()> {
    if manifest.characters.len() > MAX_ILLUSTRATION_PROFILES {
        return Err(UibeniError::Manifest(format!(
            "manifest supports at most {MAX_ILLUSTRATION_PROFILES} characters, got {}",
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
            if !matches!(gender.trim(), "girl" | "boy" | "other") {
                return Err(UibeniError::Manifest(format!(
                    "character '{}' gender must be girl | boy | other, got '{gender}'",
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
