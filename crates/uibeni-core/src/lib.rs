pub mod comfyui;
pub mod config;
pub mod danbooru;
pub mod error;
pub mod export;
pub mod manifest;
pub mod novelai;
pub mod planner;
pub mod profile;
pub mod rpc;
pub mod service;
pub mod sheet;
pub mod store;
pub mod worker;

use crate::{
    error::Result,
    manifest::{parse_manifest, MANIFEST_FILENAME},
    planner::resolve_slot_plan,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

const STARTER_NAI_V45_PROFILE: &str = r#"backend: novelai
model: nai-diffusion-4-5-full
width: 832
height: 1216
steps: 28
scale: 5.0
sampler: k_euler_ancestral
noise_schedule: karras
jitter_min_ms: 1500
jitter_max_ms: 3500
base_caption: "1girl, solo, upper body, {{outfit_tags}}, {{emotion_tags}}, masterpiece, best quality"
negative_prompt: "lowres, bad anatomy, bad hands, text, error, missing fingers, cropped, worst quality, low quality, blurry"
reference_images:
  - source: "{{anchor}}"
    strength: 0.65
    secondary_strength: 0.0
    information_extracted: 1.0
    description: "character&style"
    optional: true
"#;

const STARTER_NAI_V5_PROFILE: &str = r#"backend: novelai
model: nai-diffusion-5-full
width: 832
height: 1216
steps: 28
scale: 5.0
sampler: k_euler_ancestral
noise_schedule: karras
jitter_min_ms: 1500
jitter_max_ms: 3500
base_caption: "1girl, solo, upper body, {{outfit_tags}}, {{emotion_tags}}, masterpiece, best quality"
negative_prompt: "lowres, bad anatomy, bad hands, text, error, missing fingers, cropped, worst quality, low quality, blurry"
"#;

const STARTER_COMFY_PROFILE: &str = r#"backend: comfyui
workflow: workflows/anima-ilxl-api.json
timeout_ms: 300000
poll_interval_ms: 1000
bindings:
  "6.inputs.text": "masterpiece, {{outfit_natural}}, {{emotion_natural}}"
  "12.inputs.text": "1girl, solo, {{outfit_tags}}, {{emotion_tags}}"
  "3.inputs.seed": "@seed"
"#;

const STARTER_COMFY_WORKFLOW: &str = r#"{
  "3": {
    "class_type": "KSampler",
    "inputs": {
      "seed": 0,
      "steps": 24,
      "cfg": 5.5,
      "sampler_name": "euler_ancestral",
      "scheduler": "karras",
      "denoise": 1.0
    }
  },
  "6": {
    "class_type": "CLIPTextEncode",
    "inputs": {
      "text": ""
    }
  },
  "12": {
    "class_type": "CLIPTextEncode",
    "inputs": {
      "text": ""
    }
  }
}
"#;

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
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

pub fn init_workspace(dir: &Path, name: &str) -> Result<PathBuf> {
    fs::create_dir_all(dir.join("profiles"))?;
    fs::create_dir_all(dir.join("workflows"))?;
    fs::create_dir_all(dir.join("refs"))?;

    let safe_name = if name.trim().is_empty() {
        "uibeni-atelier"
    } else {
        name.trim()
    };

    let manifest_yaml = format!(
        r#"version: 1
name: "{safe_name}"
default_profile: profiles/nai-v45-ref.yaml

target:
  uifumi_bot_dir: ../works/bots/sample-bot
  assets_subdir: assets/other/image
  icon_path: assets/icon/image/main.png
  format:
    kind: webp_lossy
    quality: 88
  max_dimension: 1216

axes:
  outfit:
    - id: Home
      fields:
        tags: "casual cardigan, warm indoor lighting"
        natural: "wearing a soft casual cardigan in warm indoor lighting"
    - id: School
      fields:
        tags: "navy blazer school uniform, classroom hallway"
        natural: "wearing a navy blazer school uniform in a sunlit hallway"
  emotion:
    - id: default
      fields:
        tags: "calm neutral expression, gentle gaze"
        natural: "a calm neutral expression looking gently toward the viewer"
    - id: smile
      fields:
        tags: "warm smile, relaxed eyes"
        natural: "a warm genuine smile with relaxed eyes"
    - id: angry
      fields:
        tags: "angry, furrowed brow, glaring"
        natural: "visibly angry with furrowed brows and a sharp glare"
    - id: embarrassed
      fields:
        tags: "deep blush, averting gaze, flustered"
        natural: "deeply blushing and averting her gaze in embarrassment"

rules:
  - name: main-emotions
    role: inline
    id_template: "Char_{{{{outfit.id}}}}_{{{{emotion.id}}}}"
    matrix:
      outfit: all
      emotion: all
    vars:
      outfit_tags: "{{{{outfit.tags}}}}"
      outfit_natural: "{{{{outfit.natural}}}}"
      emotion_tags: "{{{{emotion.tags}}}}"
      emotion_natural: "{{{{emotion.natural}}}}"
      anchor: "@winner(Char_{{{{outfit.id}}}}_default)"

  - name: main-icon
    role: icon
    id_template: "Char_Main_Icon"
    vars:
      emotion_tags: "gentle smile, upper body portrait"
"#
    );

    let parsed = parse_manifest(&manifest_yaml)?;
    let _ = resolve_slot_plan(&parsed)?;

    let manifest_path = dir.join(MANIFEST_FILENAME);
    fs::write(&manifest_path, manifest_yaml)?;

    let starter_files = [
        ("profiles/nai-v45-ref.yaml", STARTER_NAI_V45_PROFILE),
        ("profiles/nai-v5.yaml", STARTER_NAI_V5_PROFILE),
        ("profiles/comfy-anima-ilxl.yaml", STARTER_COMFY_PROFILE),
        ("workflows/anima-ilxl-api.json", STARTER_COMFY_WORKFLOW),
    ];
    for (rel, content) in starter_files {
        let target = dir.join(rel);
        if !target.exists() {
            fs::write(&target, content)?;
        }
    }

    let gitignore_path = dir.join(".gitignore");
    if !gitignore_path.exists() {
        fs::write(&gitignore_path, ".uibeni/\n")?;
    }

    Ok(manifest_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{manifest::load_manifest, profile::load_profile};
    use tempfile::tempdir;

    #[test]
    fn init_workspace_creates_valid_manifest_and_plan() {
        let dir = tempdir().unwrap();
        let manifest_path = init_workspace(dir.path(), "Sample Atelier").unwrap();
        assert!(manifest_path.exists());
        assert!(dir.path().join("profiles").is_dir());
        assert!(dir.path().join("workflows").is_dir());
        assert!(dir.path().join("refs").is_dir());
        assert!(dir.path().join("profiles/nai-v45-ref.yaml").is_file());
        assert!(dir.path().join("profiles/nai-v5.yaml").is_file());
        assert!(dir.path().join("profiles/comfy-anima-ilxl.yaml").is_file());
        assert!(dir.path().join("workflows/anima-ilxl-api.json").is_file());

        let manifest = load_manifest(dir.path()).unwrap();
        let plan = resolve_slot_plan(&manifest).unwrap();
        assert_eq!(plan.total_slots, 9);
        assert_eq!(plan.anchor_slots, 2);
        assert_eq!(plan.max_depth, 1);

        load_profile(dir.path(), "profiles/nai-v45-ref.yaml").unwrap();
        load_profile(dir.path(), "profiles/nai-v5.yaml").unwrap();
        load_profile(dir.path(), "profiles/comfy-anima-ilxl.yaml").unwrap();
    }
}
