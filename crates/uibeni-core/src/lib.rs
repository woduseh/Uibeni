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
pub mod presets;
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
    NaiV5Spicy,
    Hybrid,
    NaiV45,
    ComfyAnimaIlxl,
}

impl InitPreset {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "nai-v5" | "nai_v5" | "v5" => Ok(Self::NaiV5),
            "nai-v5-spicy" | "nai_v5_spicy" | "v5-spicy" | "v5_spicy" | "spicy" => {
                Ok(Self::NaiV5Spicy)
            }
            "hybrid" => Ok(Self::Hybrid),
            "nai-v45" | "nai_v45" | "v45" => Ok(Self::NaiV45),
            "comfy-anima-ilxl" | "comfy_anima_ilxl" | "comfy" => Ok(Self::ComfyAnimaIlxl),
            other => Err(UibeniError::Manifest(format!(
                "unknown init preset '{other}' (expected nai-v5|nai-v5-spicy|comfy-anima-ilxl|hybrid|nai-v45)"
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
        InitPreset::ComfyAnimaIlxl => (
            "profiles/comfy-emotion.yaml",
            include_str!("../templates/manifests/legacy-axes.yaml"),
            include_str!("../templates/manifests/comfy-rules.yaml"),
        ),
        InitPreset::NaiV5 => (
            "profiles/nai_v5.yaml",
            include_str!("../templates/manifests/v5-axes.yaml"),
            include_str!("../templates/manifests/v5-rules.yaml"),
        ),
        InitPreset::NaiV5Spicy => (
            "profiles/nai_v5_spicy.yaml",
            include_str!("../templates/manifests/v5-spicy-axes.yaml"),
            include_str!("../templates/manifests/v5-spicy-rules.yaml"),
        ),
        InitPreset::Hybrid | InitPreset::NaiV45 => (
            "profiles/nai-v45-ref.yaml",
            include_str!("../templates/manifests/legacy-axes.yaml"),
            include_str!("../templates/manifests/v45-rules.yaml"),
        ),
    };

    let manifest_yaml = format!(
        r#"version: 1
name: {}
default_profile: {default_profile}

target:
  uifumi_bot_dir: {}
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
        InitPreset::NaiV5 | InitPreset::NaiV5Spicy => &[
            template!("profiles/nai_v5.yaml"),
            template!("profiles/nai_v5_spicy.yaml"),
            template!("profiles/nai_v5_duo.yaml"),
            template!("profiles/nai_v5_icon.yaml"),
        ],
        _ => &[
            template!("profiles/nai-v45-ref.yaml"),
            (
                "profiles/nai-v5.yaml",
                include_str!("../templates/profiles/nai_v5.yaml"),
            ),
            (
                "profiles/nai-v5-spicy.yaml",
                include_str!("../templates/profiles/nai_v5_spicy.yaml"),
            ),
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

    let imported_profile_rel_path = match effective_preset {
        InitPreset::NaiV5Spicy => "profiles/nai_v5_spicy.yaml",
        _ => "profiles/nai_v5.yaml",
    }
    .to_string();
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
        for preset in [
            InitPreset::NaiV5,
            InitPreset::NaiV5Spicy,
            InitPreset::Hybrid,
            InitPreset::NaiV45,
            InitPreset::ComfyAnimaIlxl,
        ] {
            let dir = tempdir().unwrap();
            let ws = dir.path();
            init_workspace_with_options(ws, name, Some(target), preset).unwrap();
            let manifest = load_manifest(ws).unwrap();
            assert_eq!(manifest.name, name);
            assert_eq!(manifest.target.unwrap().uifumi_bot_dir, target);
            let mut profiles = 0;
            for entry in fs::read_dir(ws.join("profiles")).unwrap() {
                let file = entry.unwrap().file_name();
                let path = format!("profiles/{}", file.to_string_lossy());
                load_profile(ws, &path).unwrap();
                profiles += 1;
            }
            let modern = matches!(preset, InitPreset::NaiV5 | InitPreset::NaiV5Spicy);
            assert_eq!(profiles, if modern { 4 } else { 5 });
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
        let err = init_workspace_with_options(ws, "Other", None, InitPreset::Hybrid).unwrap_err();
        assert!(err.to_string().contains(MANIFEST_FILENAME));
        assert_eq!(fs::read(&manifest).unwrap(), before);
        assert!(!ws.join("profiles/comfy-anchor.yaml").exists());
    }

    #[test]
    fn init_workspace_from_image_preserves_existing_reference_or_import_profile() {
        let source = tempdir().unwrap();
        let image = source.path().join("sample.png");
        image::RgbaImage::new(64, 64).save(&image).unwrap();
        for rel in ["refs/source.png", "profiles/nai_v5.yaml"] {
            let dir = tempdir().unwrap();
            let ws = dir.path();
            let path = ws.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "original").unwrap();
            let err = init_workspace_from_image(ws, "Test", None, None, &image).unwrap_err();
            assert!(err.to_string().contains("already exists"), "{err}");
            assert_eq!(fs::read_to_string(&path).unwrap(), "original");
            assert!(!ws.join(MANIFEST_FILENAME).exists());
            assert!(!ws.join("profiles/nai_v5_duo.yaml").exists());
        }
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
        assert!(!ws.join("profiles/nai_v5_duo.yaml").exists());
        assert!(!ws.join(MANIFEST_FILENAME).exists());
        fs::remove_dir(conflict).unwrap();
        init_workspace(ws, "Retry").unwrap();
    }

    #[test]
    fn init_workspace_creates_valid_manifest_and_plan() {
        let dir = tempdir().unwrap();
        let manifest_path = init_workspace(dir.path(), "Sample Atelier").unwrap();
        assert!(manifest_path.exists());
        assert!(dir.path().join("profiles").is_dir());
        assert!(dir.path().join("workflows").is_dir());
        assert!(dir.path().join("refs").is_dir());
        assert!(dir.path().join("profiles/nai_v5.yaml").is_file());
        assert!(dir.path().join("profiles/nai_v5_icon.yaml").is_file());

        let default_plan = handle_plan(&PlanRequest {
            workspace_dir: dir.path().to_string_lossy().to_string(),
            profile: None,
            slot_filter: None,
            preflight: true,
            refresh_cache: false,
        })
        .unwrap();
        assert_eq!(default_plan.total_slots, 9);
        assert_eq!(default_plan.estimated_anlas_total, 0);
        assert!(default_plan.preflight_issues.is_empty());

        let hybrid_dir = tempdir().unwrap();
        init_workspace_with_options(
            hybrid_dir.path(),
            "Hybrid Atelier",
            None,
            InitPreset::Hybrid,
        )
        .unwrap();
        assert!(hybrid_dir
            .path()
            .join("profiles/nai-v45-ref.yaml")
            .is_file());
        assert!(hybrid_dir.path().join("profiles/nai-v5.yaml").is_file());
        assert!(hybrid_dir
            .path()
            .join("profiles/comfy-anchor.yaml")
            .is_file());
        assert!(hybrid_dir
            .path()
            .join("profiles/comfy-emotion.yaml")
            .is_file());
        assert!(hybrid_dir
            .path()
            .join("workflows/anima_ilxl_anchor.json")
            .is_file());
        assert!(hybrid_dir
            .path()
            .join("workflows/anima_ilxl_emotion.json")
            .is_file());

        let hybrid_manifest = load_manifest(hybrid_dir.path()).unwrap();
        let hybrid_plan = resolve_slot_plan(&hybrid_manifest).unwrap();
        assert_eq!(hybrid_plan.total_slots, 9);
        assert_eq!(hybrid_plan.anchor_slots, 2);
        assert_eq!(hybrid_plan.max_depth, 1);

        load_profile(hybrid_dir.path(), "profiles/nai-v45-ref.yaml").unwrap();
        load_profile(hybrid_dir.path(), "profiles/nai-v5.yaml").unwrap();
        load_profile(hybrid_dir.path(), "profiles/comfy-anchor.yaml").unwrap();
        load_profile(hybrid_dir.path(), "profiles/comfy-emotion.yaml").unwrap();

        let comfy_dir = tempdir().unwrap();
        init_workspace_with_options(
            comfy_dir.path(),
            "Comfy Pilot",
            Some("../../works/bots/demo"),
            InitPreset::ComfyAnimaIlxl,
        )
        .unwrap();
        let comfy_manifest = load_manifest(comfy_dir.path()).unwrap();
        assert_eq!(
            comfy_manifest.default_profile.as_deref(),
            Some("profiles/comfy-emotion.yaml")
        );
        let comfy_plan = resolve_slot_plan(&comfy_manifest).unwrap();
        assert_eq!(comfy_plan.total_slots, 9);
        assert_eq!(comfy_plan.anchor_slots, 2);
    }

    #[test]
    fn init_workspace_nai_v5_preset_creates_role_split_profiles_and_zero_anlas_plan() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(
            dir.path(),
            "V5 Luminous Atelier",
            Some("../works/bots/v5-bot"),
            InitPreset::NaiV5,
        )
        .unwrap();

        assert!(dir.path().join("profiles/nai_v5.yaml").is_file());
        assert!(dir.path().join("profiles/nai_v5_icon.yaml").is_file());

        let manifest = load_manifest(dir.path()).unwrap();
        assert_eq!(
            manifest.default_profile.as_deref(),
            Some("profiles/nai_v5.yaml")
        );
        assert_eq!(manifest.characters.len(), 1);

        let raw_plan = resolve_slot_plan(&manifest).unwrap();
        assert_eq!(raw_plan.total_slots, 9);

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
        let resolved_main = resolve_novelai_spec(nai_main, home_default).unwrap();
        assert_eq!(resolved_main.model, "nai-diffusion-5-full");
        assert_eq!(resolved_main.width, 768);
        assert_eq!(resolved_main.height, 1152);
        assert_eq!(resolved_main.steps, 28);
        assert!((resolved_main.scale - 5.2).abs() < 1e-6);
        assert_eq!(resolved_main.jitter_min_ms, 1500);
        assert_eq!(resolved_main.jitter_max_ms, 3000);
        assert!(resolved_main.base_caption.contains("1girl, solo"));
        assert!(!resolved_main.base_caption.contains("cardigan"));
        assert_eq!(resolved_main.characters.len(), 1);
        assert!(resolved_main.characters[0].prompt.starts_with("girl,"));
        assert!(!resolved_main.characters[0].prompt.contains("1girl"));
        assert!(resolved_main.characters[0].prompt.contains("cardigan"));
        let pos = resolved_main.characters[0].position.as_ref().unwrap();
        assert!((pos.x - 0.5).abs() < 1e-6);
        assert!((pos.y - 0.52).abs() < 1e-6);

        let home_angry = raw_plan
            .slots
            .iter()
            .find(|s| s.id == "Char_Home_Angry")
            .unwrap();
        let resolved_angry = resolve_novelai_spec(nai_main, home_angry).unwrap();
        assert!(!resolved_angry.characters[0].prompt.contains("-smile"));
        assert!(!resolved_angry.characters[0]
            .prompt
            .contains("indoor slippers"));
        assert!(resolved_angry.characters[0]
            .negative_prompt
            .contains("smile"));

        let icon_slot = raw_plan.slots.iter().find(|s| s.id == "Icon_Main").unwrap();
        assert_eq!(icon_slot.role, SlotRole::Icon);
        assert_eq!(
            icon_slot.profile.as_deref(),
            Some("profiles/nai_v5_icon.yaml")
        );
        assert_eq!(icon_slot.output_rel_path, "assets/icon/image/main.png");
        assert_eq!(estimate_slot_anlas(&icon_prof, icon_slot).unwrap(), 0);
        let RenderProfile::Novelai(ref nai_icon) = icon_prof else {
            panic!("expected NovelAI icon profile");
        };
        let resolved_icon = resolve_novelai_spec(nai_icon, icon_slot).unwrap();
        assert_eq!(resolved_icon.width, 1024);
        assert_eq!(resolved_icon.height, 1024);
        assert!(resolved_icon.characters.is_empty());
        assert!(resolved_icon.base_caption.contains("no humans"));

        let plan = handle_plan(&PlanRequest {
            workspace_dir: dir.path().to_string_lossy().to_string(),
            profile: None,
            slot_filter: None,
            preflight: true,
            refresh_cache: false,
        })
        .unwrap();
        assert_eq!(plan.total_slots, 9);
        assert_eq!(plan.estimated_anlas_total, 0);
        assert!(plan.preflight_issues.is_empty());
        assert!(plan.slots.iter().all(|s| s.estimated_anlas == 0));
    }

    #[test]
    fn init_workspace_nai_v5_spicy_preset_resolves_spicy_and_freeform_slots_at_zero_anlas() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(
            dir.path(),
            "V5 Spicy Atelier",
            Some("../works/bots/spicy-bot"),
            InitPreset::parse("nai-v5-spicy").unwrap(),
        )
        .unwrap();

        assert!(dir.path().join("profiles/nai_v5_spicy.yaml").is_file());
        assert!(dir.path().join("profiles/nai_v5_duo.yaml").is_file());
        assert!(dir.path().join("profiles/nai_v5_icon.yaml").is_file());

        let plan = handle_plan(&PlanRequest {
            workspace_dir: dir.path().to_string_lossy().to_string(),
            profile: None,
            slot_filter: None,
            preflight: true,
            refresh_cache: false,
        })
        .unwrap();
        assert_eq!(plan.total_slots, 12);
        assert_eq!(plan.estimated_anlas_total, 0);
        assert!(plan.preflight_issues.is_empty());

        let spicy_prof = load_profile(dir.path(), "profiles/nai_v5_spicy.yaml").unwrap();
        let RenderProfile::Novelai(ref nai_spicy) = spicy_prof else {
            panic!("expected NovelAI spicy profile");
        };

        let heat_slot = plan
            .slots
            .iter()
            .find(|s| s.id == "Char_Daywear_FlusteredHeat")
            .unwrap();
        let resolved_heat = resolve_novelai_spec(nai_spicy, heat_slot).unwrap();
        assert_eq!(resolved_heat.characters.len(), 1);
        assert!(resolved_heat.characters[0].prompt.contains("nsfw"));
        assert!(resolved_heat.characters[0]
            .prompt
            .contains("full-face blush"));
        assert!(!resolved_heat.characters[0].prompt.contains("loafers"));
        assert!(!resolved_heat.characters[0]
            .prompt
            .contains("pleated mini skirt"));
        assert!(resolved_heat.characters[0].negative_prompt.contains("calm"));

        let bespoke_slot = plan
            .slots
            .iter()
            .find(|s| s.id == "Bespoke_Midnight_Toast")
            .unwrap();
        assert!(bespoke_slot
            .when_to_use
            .as_deref()
            .unwrap_or("")
            .contains("와인잔"));
    }

    #[test]
    fn init_workspace_from_image_copies_ref_and_imports_nai_v5_style_profile() {
        let src_dir = tempdir().unwrap();
        let src_png_path = src_dir.path().join("seed_sample.png");
        let img = image::RgbaImage::from_pixel(64, 64, image::Rgba([80, 100, 140, 255]));
        let mut base = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut base, image::ImageFormat::Png)
            .unwrap();
        let base_bytes = base.into_inner();
        let comment = serde_json::json!({
            "width": 832,
            "height": 1216,
            "steps": 28,
            "scale": 5.4,
            "cfg_rescale": 0.28,
            "sampler": "k_euler_ancestral",
            "noise_schedule": "karras",
            "qualityToggle": true,
            "ucPreset": 0,
            "skip_cfg_above_sigma": 58.0,
            "v4_prompt": {
                "caption": {
                    "base_caption": "1girl, upper body, high complexity, year 2025, 0.55::artist:atie1225 ::, 0.45::artist:anmi ::, sunlit room",
                    "char_captions": []
                }
            },
            "v4_negative_prompt": {
                "caption": {
                    "base_caption": "lowres, worst quality, blurry",
                    "char_captions": []
                }
            }
        });
        let make_text_chunk = |k: &str, v: &str| -> Vec<u8> {
            let mut data = k.as_bytes().to_vec();
            data.push(0);
            data.extend_from_slice(v.as_bytes());
            let mut out = Vec::new();
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(b"tEXt");
            out.extend_from_slice(&data);
            let mut crc = 0xffff_ffffu32;
            for &b in b"tEXt".iter().chain(data.iter()) {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xedb8_8320 & mask);
                }
            }
            out.extend_from_slice(&(!crc).to_be_bytes());
            out
        };
        let iend = base_bytes.windows(4).rposition(|w| w == b"IEND").unwrap() - 4;
        let mut with_meta = Vec::new();
        with_meta.extend_from_slice(&base_bytes[..iend]);
        with_meta.extend_from_slice(&make_text_chunk("Software", "NovelAI"));
        with_meta.extend_from_slice(&make_text_chunk("Source", "NovelAI Diffusion V5 Full"));
        with_meta.extend_from_slice(&make_text_chunk("Comment", &comment.to_string()));
        with_meta.extend_from_slice(&base_bytes[iend..]);
        fs::write(&src_png_path, &with_meta).unwrap();

        let atelier_dir = tempdir().unwrap();
        let init_report = init_workspace_from_image(
            atelier_dir.path(),
            "Imported Atelier",
            None,
            None,
            &src_png_path,
        )
        .unwrap();

        assert!(atelier_dir
            .path()
            .join(&init_report.copied_ref_rel_path)
            .is_file());
        assert_eq!(
            fs::read(atelier_dir.path().join(&init_report.copied_ref_rel_path)).unwrap(),
            with_meta
        );
        assert_eq!(init_report.metadata.source_kind, "png_chunks");
        assert_eq!(
            init_report.metadata.artist_tags,
            vec![
                "0.55::artist:atie1225 ::".to_string(),
                "0.45::artist:anmi ::".to_string()
            ]
        );

        let prof =
            load_profile(atelier_dir.path(), &init_report.imported_profile_rel_path).unwrap();
        let RenderProfile::Novelai(nai) = prof else {
            panic!("expected novelai profile");
        };
        assert_eq!(nai.model, "nai-diffusion-5-full");
        assert!((nai.scale - 5.4).abs() < 1e-6);
        assert!((nai.cfg_rescale - 0.28).abs() < 1e-6);
        assert!(nai.base_caption.contains("0.55::artist:atie1225 ::"));
        assert!(nai.base_caption.contains("0.45::artist:anmi ::"));
        assert!(nai
            .negative_prompt
            .contains("lowres, worst quality, blurry"));

        let plan = handle_plan(&PlanRequest {
            workspace_dir: atelier_dir.path().to_string_lossy().to_string(),
            profile: None,
            slot_filter: None,
            preflight: true,
            refresh_cache: false,
        })
        .unwrap();
        assert_eq!(plan.estimated_anlas_total, 0);
        assert!(plan.preflight_issues.is_empty());
    }
}
