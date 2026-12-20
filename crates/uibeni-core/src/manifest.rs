use crate::{
    error::{Result, UibeniError},
    store::JobParamsOverride,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<ExportTarget>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub targets: BTreeMap<String, ExportTarget>,
    #[serde(default)]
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

impl StudioManifest {
    pub fn resolve_target<'a>(
        &'a self,
        requested: Option<&'a str>,
    ) -> Option<(Option<&'a str>, &'a ExportTarget)> {
        if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(t) = self.targets.get(raw) {
                return Some((Some(raw), t));
            }
            if raw == "default" {
                if let Some(t) = &self.target {
                    return Some((None, t));
                }
            }
            return None;
        }
        if let Some(t) = &self.target {
            return Some((None, t));
        }
        if let Some((k, t)) = self.targets.get_key_value("default") {
            return Some((Some(k.as_str()), t));
        }
        if self.targets.len() == 1 {
            let (k, t) = self.targets.iter().next().expect("checked len == 1");
            return Some((Some(k.as_str()), t));
        }
        None
    }

    pub fn display_target_summary(&self) -> Option<String> {
        if self.targets.is_empty() {
            return self.target.as_ref().map(|t| t.dir.clone());
        }
        if self.target.is_none() && self.targets.len() == 1 {
            return self.targets.values().next().map(|t| t.dir.clone());
        }
        let mut parts = Vec::new();
        if let Some(ref base) = self.target {
            parts.push(format!("default: {}", base.dir));
        }
        for (name, t) in &self.targets {
            parts.push(format!("{name}: {}", t.dir));
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    pub fn all_targets(&self) -> Vec<(Option<&str>, &ExportTarget)> {
        let mut out = Vec::new();
        if let Some(ref base) = self.target {
            out.push((None, base));
        }
        for (k, t) in &self.targets {
            out.push((Some(k.as_str()), t));
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportTarget {
    #[serde(alias = "uifumi_bot_dir", alias = "target_dir", alias = "work_dir")]
    pub dir: String,
    #[serde(default = "default_assets_subdir")]
    pub assets_subdir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_path: Option<String>,
    #[serde(default)]
    pub format: ExportFormat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_dimension: Option<u32>,
}

fn default_assets_subdir() -> String {
    "assets/other/image".to_string()
}

fn default_jpeg_quality() -> u8 {
    90
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExportFormat {
    WebpLossy {
        quality: u8,
    },
    WebpLossless,
    Png,
    Jpeg {
        #[serde(default = "default_jpeg_quality")]
        quality: u8,
    },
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
            Self::Jpeg { .. } => "jpg",
        }
    }

    pub fn matches_output_path(&self, output_rel_path: &str) -> bool {
        let lower = output_rel_path.to_ascii_lowercase();
        match self {
            Self::WebpLossy { .. } | Self::WebpLossless => lower.ends_with(".webp"),
            Self::Png => lower.ends_with(".png"),
            Self::Jpeg { .. } => lower.ends_with(".jpg") || lower.ends_with(".jpeg"),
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotOverride {
    pub when: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_template: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<JobParamsOverride>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_format: Option<ExportFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_dimension: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub role: SlotRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export: Option<bool>,
    pub id_template: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_to_use_template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub matrix: BTreeMap<String, AxisSelector>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_combos: Vec<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<SlotOverride>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<JobParamsOverride>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_format: Option<ExportFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_dimension: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomSlot {
    pub id: String,
    #[serde(default)]
    pub role: SlotRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_format: Option<ExportFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_dimension: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_to_use: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<JobParamsOverride>,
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

fn validate_target_entry(label: &str, target: &ExportTarget) -> Result<()> {
    if target.dir.trim().is_empty() {
        return Err(UibeniError::Manifest(format!(
            "export target '{label}' dir must not be empty"
        )));
    }
    validate_export_format(&target.format)
}

fn validate_target_ref(manifest: &StudioManifest, target_name: Option<&str>) -> Result<()> {
    if let Some(raw) = target_name {
        let trimmed = raw.trim();
        if trimmed.is_empty() || manifest.resolve_target(Some(trimmed)).is_none() {
            return Err(UibeniError::Manifest(format!(
                "unknown export target '{raw}' (declare it under 'targets:')"
            )));
        }
    }
    Ok(())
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
        validate_target_entry("target", target)?;
    }
    for (name, target) in &manifest.targets {
        validate_identifier(name)?;
        if name == "default" && manifest.target.is_some() {
            return Err(UibeniError::Manifest(
                "cannot define both top-level 'target:' and 'targets.default:'".to_string(),
            ));
        }
        validate_target_entry(name, target)?;
    }

    for rule in &manifest.rules {
        validate_target_ref(manifest, rule.target.as_deref())?;
        if let Some(fmt) = &rule.export_format {
            validate_export_format(fmt)?;
        }
        if let Some(params) = &rule.params {
            params.validate()?;
        }
        for ov in &rule.overrides {
            validate_target_ref(manifest, ov.target.as_deref())?;
            if let Some(fmt) = &ov.export_format {
                validate_export_format(fmt)?;
            }
            if let Some(params) = &ov.params {
                params.validate()?;
            }
        }
    }
    for custom in &manifest.slots {
        validate_target_ref(manifest, custom.target.as_deref())?;
        if let Some(fmt) = &custom.export_format {
            validate_export_format(fmt)?;
        }
        if let Some(params) = &custom.params {
            params.validate()?;
        }
    }
    Ok(())
}

fn validate_export_format(format: &ExportFormat) -> Result<()> {
    match format {
        ExportFormat::WebpLossy { quality } => {
            if !(1..=100).contains(quality) {
                return Err(UibeniError::Manifest(format!(
                    "webp_lossy quality must be 1..=100, got {quality}"
                )));
            }
        }
        ExportFormat::Jpeg { quality } => {
            if !(1..=100).contains(quality) {
                return Err(UibeniError::Manifest(format!(
                    "jpeg quality must be 1..=100, got {quality}"
                )));
            }
        }
        ExportFormat::WebpLossless | ExportFormat::Png => {}
    }
    Ok(())
}

pub(crate) fn is_windows_reserved_device_name(value: &str) -> bool {
    let base = value.split('.').next().unwrap_or(value).trim();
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
    fn multi_targets_and_aliases_parse_and_validate() {
        let yaml = r#"
version: 1
name: risu-multi-pack
targets:
  bot:
    uifumi_bot_dir: ../../works/bots/hero
    assets_subdir: assets/other/image
  module:
    dir: ../../works/modules/hero-cg
    assets_subdir: assets
  release:
    dir: ../../dist/releases/hero
    assets_subdir: showcase
    format:
      kind: jpeg
      quality: 92
slots:
  - id: Anchor_Ref
    role: reference
  - id: Hero_Smile
    target: bot
  - id: CG_Opening
    target: module
  - id: Promo_Banner
    target: release
"#;
        let parsed = parse_manifest(yaml).unwrap();
        assert_eq!(parsed.targets.len(), 3);
        assert_eq!(parsed.targets["bot"].dir, "../../works/bots/hero");
        assert_eq!(
            parsed.targets["release"].format,
            ExportFormat::Jpeg { quality: 92 }
        );
    }

    #[test]
    fn denies_unknown_fields_and_allows_explicit_meta() {
        let typo_root = r#"
version: 1
name: typo-test
unknown_key: []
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
