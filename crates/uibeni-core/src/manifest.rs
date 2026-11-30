use crate::{
    error::{Result, UibeniError},
    presets::{enrich_outfit_virtual_fields, expand_axis_spec_items},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};

pub const MANIFEST_FILENAME: &str = "uibeni.yaml";
pub const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    #[serde(default, deserialize_with = "deserialize_axes_map")]
    pub axes: BTreeMap<String, Vec<AxisItem>>,
    #[serde(default)]
    pub rules: Vec<SlotRule>,
    #[serde(default)]
    pub slots: Vec<CustomSlot>,
}

fn default_version() -> u32 {
    MANIFEST_VERSION
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportTarget {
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
pub struct AxisItem {
    pub id: String,
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    #[serde(default)]
    pub matrix: BTreeMap<String, AxisSelector>,
    #[serde(default)]
    pub exclude_combos: Vec<BTreeMap<String, String>>,
    #[serde(default)]
    pub overrides: Vec<SlotOverride>,
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    Staged { candidate_id: String },
    Locked { candidate_id: String },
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

pub fn validate_identifier(value: &str) -> Result<()> {
    let valid = !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    if !valid || value.starts_with('.') {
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
}
