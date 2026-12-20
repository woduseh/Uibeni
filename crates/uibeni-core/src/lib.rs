pub mod cache;
pub mod comfyui;
pub mod config;
pub mod danbooru;
pub mod doctor;
pub mod error;
pub mod export;
pub mod imgops;
pub mod ingest;
pub mod live_stream;
pub mod manifest;
pub mod meta;
pub mod novelai;
pub mod paths;
pub mod planner;
pub mod profile;
pub mod rpc;
pub mod service;
pub mod sheet;
pub mod store;
pub mod worker;

#[cfg(test)]
mod ts_bindings;

use crate::{
    error::{Result, UibeniError},
    manifest::{parse_manifest, MANIFEST_FILENAME},
    planner::resolve_slot_plan,
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InitPreset {
    #[default]
    NaiV5,
    Comfyui,
}

impl InitPreset {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "nai-v5" | "nai_v5" | "v5" | "novelai" => Ok(Self::NaiV5),
            "comfyui" | "comfy" | "comfy-anima-ilxl" | "comfy_anima_ilxl" => Ok(Self::Comfyui),
            other => Err(UibeniError::Manifest(format!(
                "unknown init preset '{other}' (expected nai-v5|comfyui)"
            ))),
        }
    }
}

// YAML 1.2 Core Schema: only `true`/`false` are booleans, so unquoted `y: 0.5` or `id: no`/`on` stay strings.
pub fn from_yaml_str<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T> {
    let options = serde_saphyr::options! {
        strict_booleans: true,
    };
    Ok(serde_saphyr::from_str_with_options(raw, options)?)
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("uibeni"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = path.with_file_name(tmp_name);
    fs::write(&tmp_path, bytes)?;

    // Windows MoveFileExW can transiently fail with ERROR_ACCESS_DENIED (5) or
    // ERROR_SHARING_VIOLATION (32) when WebView2 or Defender briefly holds a read handle.
    let retry_delays_ms = [10u64, 25, 50, 100, 150];
    let mut attempt = 0usize;
    loop {
        match fs::rename(&tmp_path, path) {
            Ok(()) => return Ok(()),
            Err(err) => {
                let is_transient_win_lock = cfg!(windows)
                    && (err.kind() == std::io::ErrorKind::PermissionDenied
                        || matches!(err.raw_os_error(), Some(5 | 32 | 33)));
                if is_transient_win_lock && attempt < retry_delays_ms.len() {
                    std::thread::sleep(std::time::Duration::from_millis(retry_delays_ms[attempt]));
                    attempt += 1;
                    continue;
                }
                let _ = fs::remove_file(&tmp_path);
                return Err(err.into());
            }
        }
    }
}

pub fn init_workspace(dir: &Path, name: &str) -> Result<PathBuf> {
    init_workspace_with_options(dir, name, None, InitPreset::default())
}

pub fn init_workspace_with_options(
    dir: &Path,
    name: &str,
    target_bot_dir: Option<&str>,
    preset: InitPreset,
) -> Result<PathBuf> {
    init_workspace_files(dir, name, target_bot_dir, preset, &[])
}

fn starter_manifest(
    name: &str,
    target_bot_dir: Option<&str>,
    preset: InitPreset,
) -> Result<String> {
    let safe_name = if name.trim().is_empty() {
        "uibeni-atelier"
    } else {
        name.trim()
    };
    let target_dir = target_bot_dir
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("../works/bots/sample-bot");

    let (default_profile, axes_yaml, rules_yaml) = match preset {
        InitPreset::Comfyui => (
            "profiles/comfy-emotion.yaml",
            include_str!("../templates/manifests/legacy-axes.yaml"),
            include_str!("../templates/manifests/comfy-rules.yaml"),
        ),
        InitPreset::NaiV5 => (
            "profiles/nai_v5.yaml",
            include_str!("../templates/manifests/v5-axes.yaml"),
            include_str!("../templates/manifests/v5-rules.yaml"),
        ),
    };

    let manifest_yaml = format!(
        r#"version: 1
name: {}
default_profile: {default_profile}

target:
  dir: {}
  assets_subdir: assets/other/image
  icon_path: assets/icon/image/main.png
  format:
    kind: webp_lossy
    quality: 86
  max_dimension: 1280

{axes_yaml}
{rules_yaml}"#,
        serde_json::to_string(safe_name)?,
        serde_json::to_string(target_dir)?,
    );

    let parsed = parse_manifest(&manifest_yaml)?;
    resolve_slot_plan(&parsed)?;
    Ok(manifest_yaml)
}

fn starter_files(preset: InitPreset) -> &'static [(&'static str, &'static str)] {
    macro_rules! template {
        ($path:literal) => {
            ($path, include_str!(concat!("../templates/", $path)))
        };
    }
    match preset {
        InitPreset::NaiV5 => &[
            template!("profiles/nai_v5.yaml"),
            template!("profiles/nai_v5_icon.yaml"),
        ],
        InitPreset::Comfyui => &[
            template!("profiles/comfy-anchor.yaml"),
            template!("profiles/comfy-emotion.yaml"),
            template!("workflows/anima_ilxl_anchor.json"),
            template!("workflows/anima_ilxl_emotion.json"),
        ],
    }
}

fn init_workspace_files(
    dir: &Path,
    name: &str,
    target_bot_dir: Option<&str>,
    preset: InitPreset,
    imports: &[(&str, &[u8])],
) -> Result<PathBuf> {
    let manifest = starter_manifest(name, target_bot_dir, preset)?;
    let mut files = imports.to_vec();
    files.push((MANIFEST_FILENAME, manifest.as_bytes()));
    for &(rel, _) in &files {
        let path = dir.join(rel);
        if path.try_exists()? {
            return Err(UibeniError::Manifest(format!(
                "cannot initialize workspace: '{}' already exists",
                path.display()
            )));
        }
    }

    for folder in ["profiles", "workflows", "refs"] {
        fs::create_dir_all(dir.join(folder))?;
    }

    let mut created = Vec::new();
    let defaults = starter_files(preset)
        .iter()
        .copied()
        .chain([(".gitignore", ".uibeni/\n")])
        .filter(|(rel, _)| !imports.iter().any(|(path, _)| path == rel))
        .filter(|(rel, _)| !dir.join(rel).is_file())
        .map(|(rel, content)| (rel, content.as_bytes()));
    let result = defaults.chain(files).try_for_each(|(rel, bytes)| {
        let path = dir.join(rel);
        let mut file = fs::File::create_new(&path)?;
        created.push(path);
        file.write_all(bytes)
    });
    if let Err(err) = result {
        for path in created {
            let _ = fs::remove_file(path);
        }
        return Err(err.into());
    }
    Ok(dir.join(MANIFEST_FILENAME))
}

#[derive(Debug, Clone)]
pub struct InitFromImageReport {
    pub manifest_path: PathBuf,
    pub copied_ref_rel_path: String,
    pub imported_profile_rel_path: String,
    pub metadata: meta::ImageMetadataReport,
}

pub fn init_workspace_from_image(
    dir: &Path,
    name: &str,
    target_bot_dir: Option<&str>,
    preset: Option<InitPreset>,
    image_path: &Path,
) -> Result<InitFromImageReport> {
    let image = meta::read_image_for_inspection(image_path)?;
    let report = meta::inspect_image_metadata_bytes(&image)?;
    let effective_preset = preset.unwrap_or(InitPreset::NaiV5);

    let ext = match report.format.as_str() {
        "png" => "png",
        "webp" => "webp",
        "jpeg" => "jpg",
        _ => image_path
            .extension()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty() && s.len() <= 8)
            .unwrap_or("png"),
    };
    let copied_ref_rel_path = format!("refs/source.{ext}");
    let imported_profile_rel_path = "profiles/nai_v5.yaml".to_string();
    let profile_yaml = meta::build_imported_nai_v5_profile_yaml(&report, &copied_ref_rel_path);
    profile::parse_profile_str(&profile_yaml)?;
    let manifest_path = init_workspace_files(
        dir,
        name,
        target_bot_dir,
        effective_preset,
        &[
            (&copied_ref_rel_path, &image),
            (&imported_profile_rel_path, profile_yaml.as_bytes()),
        ],
    )?;

    Ok(InitFromImageReport {
        manifest_path,
        copied_ref_rel_path,
        imported_profile_rel_path,
        metadata: report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        manifest::{load_manifest, SlotRole},
        profile::{estimate_slot_anlas, load_profile, resolve_novelai_spec, RenderProfile},
        service::{handle_plan, PlanRequest},
    };
    use tempfile::tempdir;

    #[test]
    fn init_workspace_all_starters_preserve_names_paths_and_load_every_profile() {
        let name = "화실 \"서재\" #1";
        let target = r"C:\Users\artist\works\봇 #1";
        for preset in [InitPreset::NaiV5, InitPreset::Comfyui] {
            let dir = tempdir().unwrap();
            let ws = dir.path();
            init_workspace_with_options(ws, name, Some(target), preset).unwrap();
            let manifest = load_manifest(ws).unwrap();
            assert_eq!(manifest.name, name);
            assert_eq!(manifest.target.unwrap().dir, target);
            let mut profiles = 0;
            for entry in fs::read_dir(ws.join("profiles")).unwrap() {
                let file = entry.unwrap().file_name();
                let path = format!("profiles/{}", file.to_string_lossy());
                load_profile(ws, &path).unwrap();
                profiles += 1;
            }
            assert_eq!(profiles, 2);
        }
    }

    #[test]
    fn init_workspace_refuses_replacing_manifest_and_preserves_optional_files() {
        let dir = tempdir().unwrap();
        let ws = dir.path();
        let profile = ws.join("profiles/nai_v5.yaml");
        fs::create_dir(ws.join("profiles")).unwrap();
        fs::write(&profile, "existing profile").unwrap();
        fs::write(ws.join(".gitignore"), "custom\n").unwrap();
        let manifest = init_workspace(ws, "Initial").unwrap();
        assert_eq!(fs::read_to_string(profile).unwrap(), "existing profile");
        assert_eq!(
            fs::read_to_string(ws.join(".gitignore")).unwrap(),
            "custom\n"
        );
        let before = fs::read(&manifest).unwrap();
        let err = init_workspace_with_options(ws, "Other", None, InitPreset::Comfyui).unwrap_err();
        assert!(err.to_string().contains(MANIFEST_FILENAME));
        assert_eq!(fs::read(&manifest).unwrap(), before);
        assert!(!ws.join("profiles/comfy-anchor.yaml").exists());
    }

    #[test]
    fn init_failure_removes_only_new_files_before_retry() {
        let dir = tempdir().unwrap();
        let ws = dir.path();
        let conflict = ws.join("profiles/nai_v5_icon.yaml");
        fs::create_dir_all(&conflict).unwrap();
        let custom = ws.join("profiles/nai_v5.yaml");
        fs::write(&custom, "custom").unwrap();
        assert!(init_workspace(ws, "Test").is_err());
        assert_eq!(fs::read_to_string(&custom).unwrap(), "custom");
        assert!(!ws.join(MANIFEST_FILENAME).exists());
        fs::remove_dir(conflict).unwrap();
        init_workspace(ws, "Retry").unwrap();
    }

    #[test]
    fn init_workspace_creates_artist_neutral_starters_and_zero_anlas_plan() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(
            dir.path(),
            "V5 Luminous Atelier",
            Some("../works/bots/v5-bot"),
            InitPreset::NaiV5,
        )
        .unwrap();

        let manifest = load_manifest(dir.path()).unwrap();
        assert_eq!(
            manifest.default_profile.as_deref(),
            Some("profiles/nai_v5.yaml")
        );

        let raw_plan = resolve_slot_plan(&manifest).unwrap();
        assert_eq!(raw_plan.total_slots, 7);

        let main_prof = load_profile(dir.path(), "profiles/nai_v5.yaml").unwrap();
        let icon_prof = load_profile(dir.path(), "profiles/nai_v5_icon.yaml").unwrap();

        let home_default = raw_plan
            .slots
            .iter()
            .find(|s| s.id == "Char_Home_Default")
            .unwrap();
        assert_eq!(home_default.role, SlotRole::Inline);
        assert_eq!(
            home_default.output_rel_path,
            "assets/other/image/Char_Home_Default.webp"
        );
        assert_eq!(estimate_slot_anlas(&main_prof, home_default).unwrap(), 0);

        let RenderProfile::Novelai(ref nai_main) = main_prof else {
            panic!("expected NovelAI profile");
        };
        assert!(!nai_main.base_caption.contains("artist:"));
        let resolved_main = resolve_novelai_spec(nai_main, home_default).unwrap();
        assert_eq!(resolved_main.model, "nai-diffusion-5-full");
        assert_eq!(resolved_main.width, 768);
        assert_eq!(resolved_main.height, 1152);

        let icon_slot = raw_plan.slots.iter().find(|s| s.id == "Icon_Main").unwrap();
        assert_eq!(icon_slot.role, SlotRole::Icon);
        assert_eq!(estimate_slot_anlas(&icon_prof, icon_slot).unwrap(), 0);

        let plan = handle_plan(&PlanRequest {
            workspace_dir: dir.path().to_string_lossy().to_string(),
            preflight: true,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(plan.total_slots, 7);
        assert_eq!(plan.estimated_anlas_total, 0);
        assert!(plan.preflight_issues.is_empty());

        let comfy_dir = tempdir().unwrap();
        init_workspace_with_options(
            comfy_dir.path(),
            "Comfy Pilot",
            Some("../../works/bots/demo"),
            InitPreset::Comfyui,
        )
        .unwrap();
        let comfy_manifest = load_manifest(comfy_dir.path()).unwrap();
        let comfy_plan = resolve_slot_plan(&comfy_manifest).unwrap();
        assert_eq!(comfy_plan.total_slots, 9);
        assert_eq!(comfy_plan.anchor_slots, 2);
    }
}
