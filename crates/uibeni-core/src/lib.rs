pub mod cache;
pub mod comfyui;
pub mod config;
pub mod danbooru;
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
base_caption: "best quality, very aesthetic, absurdres, upper body, {{outfit_tags}}, {{emotion_tags}}, crisp anime illustration"
negative_prompt: "lowres, bad anatomy, bad hands, extra digits, fewer digits, text, error, missing fingers, cropped, worst quality, low quality, blurry, watermark, signature, multiple views"
characters:
  - prompt: "1girl, solo, {{outfit_tags}}, {{emotion_tags}}"
    negative_prompt: "bad hands, deformed fingers, distorted face"
    position:
      x: 0.5
      y: 0.5
reference_images:
  - source: "{{anchor}}"
    strength: 0.6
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
scale: 5.2
sampler: k_euler_ancestral
noise_schedule: karras
cfg_rescale: 0.3
quality_toggle: true
uc_preset: 0
variety_plus: true
jitter_min_ms: 1500
jitter_max_ms: 3000
base_caption: "{{cast_tags | 1girl, solo}}, {{framing_tags}}, high complexity, year 2025, 0.65::artist:yoneyama mai ::, 0.5::artist:kadeart ::, delicate colored lineart, soft directional lighting, refined anime coloring. {{scene_prose}}"
negative_prompt: "lowres, artistic error, worst quality, bad quality, very displeasing, jpeg artifacts, blurry, bad anatomy, bad hands, extra digits, fewer digits, extra arms, watermark, signature, text, logo, username, speech bubble, multiple views, comic panels, chromatic aberration, dithering, halftone, screentone, mismatched pupils, realistic, photorealistic, 3d, western comic, flat lighting, {{scene_neg}}"
characters:
  - prompt: "{{char_subject | girl}}, {{char_tags}}. {{char_prose}}"
    negative_prompt: "realistic, photorealistic, 3d, bad hands, extra fingers, extra arms, asymmetrical eyes, {{char_neg}}, {{emotion_neg}}"
    position:
      x: 0.5
      y: 0.52
  - prompt: "{{char2_prompt}}"
    negative_prompt: "bad anatomy, bad hands, extra fingers, {{char2_neg}}"
    optional: true
    position:
      x: 0.68
      y: 0.54
"#;

const STARTER_NAI_V5_SPICY_PROFILE: &str = r#"backend: novelai
model: nai-diffusion-5-full
width: 832
height: 1216
steps: 28
scale: 5.3
sampler: k_euler_ancestral
noise_schedule: karras
cfg_rescale: 0.3
quality_toggle: true
uc_preset: 0
variety_plus: true
jitter_min_ms: 1500
jitter_max_ms: 3000
base_caption: "{{cast_tags | 1girl, solo}}, {{framing_tags}}, high complexity, year 2025, 0.6::artist:fkey ::, 0.5::artist:ningen mame ::, taut colored lineart, soft subsurface blush, warm intimate rim lighting, satin fabric sheen. {{scene_prose}}"
negative_prompt: "lowres, artistic error, worst quality, bad quality, very displeasing, jpeg artifacts, blurry, bad anatomy, bad hands, extra digits, fewer digits, extra arms, watermark, signature, text, logo, username, speech bubble, multiple views, comic panels, chromatic aberration, dithering, halftone, screentone, mismatched pupils, realistic, photorealistic, 3d, western comic, harsh plastic skin, flat lighting, {{scene_neg}}"
characters:
  - prompt: "{{char_subject | girl}}, {{char_tags}}. {{char_prose}}"
    negative_prompt: "realistic, photorealistic, 3d, bad hands, extra fingers, extra arms, asymmetrical eyes, {{char_neg}}, {{emotion_neg}}"
    position:
      x: 0.5
      y: 0.53
  - prompt: "{{char2_prompt}}"
    negative_prompt: "bad anatomy, bad hands, extra fingers, {{char2_neg}}"
    optional: true
    position:
      x: 0.68
      y: 0.55
"#;

const STARTER_NAI_V5_DUO_PROFILE: &str = r#"backend: novelai
model: nai-diffusion-5-full
width: 1216
height: 832
steps: 28
scale: 5.2
sampler: k_euler_ancestral
noise_schedule: karras
cfg_rescale: 0.3
quality_toggle: true
uc_preset: 0
variety_plus: true
jitter_min_ms: 1500
jitter_max_ms: 3000
base_caption: "{{cast_tags}}, {{framing_tags}}, high complexity, year 2025, 0.65::artist:yoneyama mai ::, 0.5::artist:kadeart ::, delicate colored lineart, soft directional lighting, refined anime coloring. {{scene_prose}}"
negative_prompt: "lowres, artistic error, worst quality, bad quality, very displeasing, jpeg artifacts, blurry, bad anatomy, bad hands, extra digits, fewer digits, extra arms, watermark, signature, text, logo, username, speech bubble, multiple views, comic panels, chromatic aberration, dithering, halftone, screentone, mismatched pupils, realistic, photorealistic, 3d, western comic, flat lighting, {{scene_neg}}"
characters:
  - prompt: "{{char1_prompt}}"
    negative_prompt: "realistic, 3d, bad hands, extra fingers, {{char1_neg}}"
    optional: true
    position:
      x: 0.34
      y: 0.54
  - prompt: "{{char2_prompt}}"
    negative_prompt: "realistic, 3d, bad hands, extra fingers, {{char2_neg}}"
    optional: true
    position:
      x: 0.68
      y: 0.54
"#;

const STARTER_NAI_V5_ICON_PROFILE: &str = r#"backend: novelai
model: nai-diffusion-5-full
width: 1024
height: 1024
steps: 28
scale: 5.2
sampler: k_euler_ancestral
noise_schedule: karras
cfg_rescale: 0.3
quality_toggle: true
uc_preset: 0
variety_plus: true
jitter_min_ms: 1500
jitter_max_ms: 3000
base_caption: "{{framing_tags}}, high complexity, year 2025, 0.65::artist:yoneyama mai ::, 0.5::artist:kadeart ::, delicate colored lineart, crisp rim lighting, refined anime coloring. {{scene_prose}}"
negative_prompt: "lowres, artistic error, worst quality, bad quality, very displeasing, jpeg artifacts, blurry, watermark, signature, text, logo, username, speech bubble, multiple views, comic panels, chromatic aberration, dithering, halftone, screentone, realistic, photorealistic, 3d, western comic, flat lighting"
characters: []
"#;

const STARTER_COMFY_ANCHOR_PROFILE: &str = r#"backend: comfyui
workflow: workflows/anima_ilxl_anchor.json
output_node: "@title(IL로 다듬은 이미지 저장)"
timeout_ms: 300000
poll_interval_ms: 800
bindings:
  "@title(아니마 긍정 프롬프트).inputs.text": "newest, year 2024, masterpiece, best quality, score_7, highres, absurdres, 1girl, solo, {{outfit_tags}}, {{emotion_tags}}. A refined high-resolution anime character illustration, {{outfit_natural}}, {{emotion_natural}}."
  "@title(IL 긍정 프롬프트).inputs.text": "masterpiece, best quality, amazing quality, very aesthetic, absurdres, newest, general, 1girl, solo, {{outfit_tags}}, {{emotion_tags}}, crisp eyes, detailed hair"
  "@title(Anima KSampler).inputs.seed": "@seed"
  "@title(ILXL KSampler).inputs.seed": "@seed+1"
"#;

const STARTER_COMFY_EMOTION_PROFILE: &str = r#"backend: comfyui
workflow: workflows/anima_ilxl_emotion.json
output_node: "@title(IL로 다듬은 이미지 저장)"
timeout_ms: 300000
poll_interval_ms: 800
bindings:
  "@title(앵커 이미지 로드).inputs.image": "{{anchor}}"
  "@title(아니마 긍정 프롬프트).inputs.text": "newest, year 2024, masterpiece, best quality, score_7, highres, absurdres, 1girl, solo, {{outfit_tags}}, {{emotion_tags}}. A refined high-resolution anime character illustration, {{outfit_natural}}, {{emotion_natural}}."
  "@title(IL 긍정 프롬프트).inputs.text": "masterpiece, best quality, amazing quality, very aesthetic, absurdres, newest, general, 1girl, solo, {{outfit_tags}}, {{emotion_tags}}, crisp eyes, detailed hair"
  "@title(Anima KSampler).inputs.seed": "@seed"
  "@title(ILXL KSampler).inputs.seed": "@seed+1"
"#;

const STARTER_COMFY_ANCHOR_WORKFLOW: &str = r#"{
  "last_node_id": 130,
  "last_link_id": 180,
  "version": 0.4,
  "nodes": [
    {
      "id": 46,
      "type": "UNETLoader",
      "mode": 0,
      "inputs": [
        { "name": "unet_name", "type": "COMBO", "widget": { "name": "unet_name" }, "link": null },
        { "name": "weight_dtype", "type": "COMBO", "widget": { "name": "weight_dtype" }, "link": null }
      ],
      "outputs": [{ "name": "MODEL", "type": "MODEL", "links": [169] }],
      "widgets_values": ["anima_aestheticV11.safetensors", "default"]
    },
    {
      "id": 120,
      "type": "LoraLoaderModelOnly",
      "mode": 0,
      "inputs": [
        { "name": "model", "type": "MODEL", "link": 169 },
        { "name": "lora_name", "type": "COMBO", "widget": { "name": "lora_name" }, "link": null },
        { "name": "strength_model", "type": "FLOAT", "widget": { "name": "strength_model" }, "link": null }
      ],
      "outputs": [{ "name": "MODEL", "type": "MODEL", "links": [175] }],
      "widgets_values": ["Anima\\anima-turbo-lora-v0.2.safetensors", 1.0]
    },
    {
      "id": 47,
      "type": "ModelSamplingAuraFlow",
      "mode": 0,
      "inputs": [
        { "name": "model", "type": "MODEL", "link": 175 },
        { "name": "shift", "type": "FLOAT", "widget": { "name": "shift" }, "link": null }
      ],
      "outputs": [{ "name": "MODEL", "type": "MODEL", "links": [40] }],
      "widgets_values": [8]
    },
    {
      "id": 39,
      "type": "CLIPLoader",
      "mode": 0,
      "inputs": [
        { "name": "clip_name", "type": "COMBO", "widget": { "name": "clip_name" }, "link": null },
        { "name": "type", "type": "COMBO", "widget": { "name": "type" }, "link": null },
        { "name": "device", "type": "COMBO", "widget": { "name": "device" }, "link": null }
      ],
      "outputs": [{ "name": "CLIP", "type": "CLIP", "links": [44, 114] }],
      "widgets_values": ["qwen_3_06b_base.safetensors", "stable_diffusion", "default"]
    },
    {
      "id": 40,
      "type": "VAELoader",
      "mode": 0,
      "inputs": [
        { "name": "vae_name", "type": "COMBO", "widget": { "name": "vae_name" }, "link": null }
      ],
      "outputs": [{ "name": "VAE", "type": "VAE", "links": [72] }],
      "widgets_values": ["qwen_image_vae.safetensors"]
    },
    {
      "id": 45,
      "type": "CLIPTextEncode",
      "mode": 0,
      "title": "아니마 긍정 프롬프트",
      "inputs": [
        { "name": "clip", "type": "CLIP", "link": 44 },
        { "name": "text", "type": "STRING", "widget": { "name": "text" }, "link": null }
      ],
      "outputs": [{ "name": "CONDITIONING", "type": "CONDITIONING", "links": [41] }],
      "widgets_values": [""]
    },
    {
      "id": 87,
      "type": "CLIPTextEncode",
      "mode": 0,
      "title": "아니마 부정 프롬프트",
      "inputs": [
        { "name": "clip", "type": "CLIP", "link": 114 },
        { "name": "text", "type": "STRING", "widget": { "name": "text" }, "link": null }
      ],
      "outputs": [{ "name": "CONDITIONING", "type": "CONDITIONING", "links": [116] }],
      "widgets_values": ["worst quality, low quality, score_1, score_2, score_3, lowres, blurry, bad anatomy, bad hands, extra digits, fewer digits, watermark, signature, text, multiple views, multiple girls, nsfw"]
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
      "outputs": [{ "name": "LATENT", "type": "LATENT", "links": [168] }],
      "widgets_values": [832, 1216, 1]
    },
    {
      "id": 44,
      "type": "KSampler",
      "mode": 0,
      "title": "Anima KSampler",
      "inputs": [
        { "name": "model", "type": "MODEL", "link": 40 },
        { "name": "positive", "type": "CONDITIONING", "link": 41 },
        { "name": "negative", "type": "CONDITIONING", "link": 116 },
        { "name": "latent_image", "type": "LATENT", "link": 168 },
        { "name": "seed", "type": "INT", "widget": { "name": "seed" }, "link": null },
        { "name": "steps", "type": "INT", "widget": { "name": "steps" }, "link": null },
        { "name": "cfg", "type": "FLOAT", "widget": { "name": "cfg" }, "link": null },
        { "name": "sampler_name", "type": "COMBO", "widget": { "name": "sampler_name" }, "link": null },
        { "name": "scheduler", "type": "COMBO", "widget": { "name": "scheduler" }, "link": null },
        { "name": "denoise", "type": "FLOAT", "widget": { "name": "denoise" }, "link": null }
      ],
      "outputs": [{ "name": "LATENT", "type": "LATENT", "links": [73] }],
      "widgets_values": [1001, "randomize", 8, 1.0, "gradient_estimation", "simple", 1.0]
    },
    {
      "id": 63,
      "type": "VAEDecode",
      "mode": 0,
      "inputs": [
        { "name": "samples", "type": "LATENT", "link": 73 },
        { "name": "vae", "type": "VAE", "link": 72 }
      ],
      "outputs": [{ "name": "IMAGE", "type": "IMAGE", "links": [132] }],
      "widgets_values": []
    },
    {
      "id": 95,
      "type": "UpscaleModelLoader",
      "mode": 0,
      "inputs": [
        { "name": "model_name", "type": "COMBO", "widget": { "name": "model_name" }, "link": null }
      ],
      "outputs": [{ "name": "UPSCALE_MODEL", "type": "UPSCALE_MODEL", "links": [131] }],
      "widgets_values": ["2x-AnimeSharpV4_Fast_RCAN_PU.safetensors"]
    },
    {
      "id": 94,
      "type": "ImageUpscaleWithModel",
      "mode": 0,
      "inputs": [
        { "name": "upscale_model", "type": "UPSCALE_MODEL", "link": 131 },
        { "name": "image", "type": "IMAGE", "link": 132 }
      ],
      "outputs": [{ "name": "IMAGE", "type": "IMAGE", "links": [179] }],
      "widgets_values": []
    },
    {
      "id": 130,
      "type": "ImageScaleToTotalPixels",
      "mode": 0,
      "inputs": [
        { "name": "image", "type": "IMAGE", "link": 179 },
        { "name": "upscale_method", "type": "COMBO", "widget": { "name": "upscale_method" }, "link": null },
        { "name": "megapixels", "type": "FLOAT", "widget": { "name": "megapixels" }, "link": null },
        { "name": "resolution_steps", "type": "INT", "widget": { "name": "resolution_steps" }, "link": null }
      ],
      "outputs": [{ "name": "IMAGE", "type": "IMAGE", "links": [180] }],
      "widgets_values": ["lanczos", 1.35, 1]
    },
    {
      "id": 67,
      "type": "CheckpointLoaderSimple",
      "mode": 0,
      "inputs": [
        { "name": "ckpt_name", "type": "COMBO", "widget": { "name": "ckpt_name" }, "link": null }
      ],
      "outputs": [
        { "name": "MODEL", "type": "MODEL", "links": [78] },
        { "name": "CLIP", "type": "CLIP", "links": [80, 136] },
        { "name": "VAE", "type": "VAE", "links": [121, 134] }
      ],
      "widgets_values": ["rinFlanimeIllustrious_v30.safetensors"]
    },
    {
      "id": 68,
      "type": "LoraLoaderModelOnly",
      "mode": 0,
      "inputs": [
        { "name": "model", "type": "MODEL", "link": 78 },
        { "name": "lora_name", "type": "COMBO", "widget": { "name": "lora_name" }, "link": null },
        { "name": "strength_model", "type": "FLOAT", "widget": { "name": "strength_model" }, "link": null }
      ],
      "outputs": [{ "name": "MODEL", "type": "MODEL", "links": [178] }],
      "widgets_values": ["ILXL\\dmd2_sdxl_4step_lora.safetensors", 1.0]
    },
    {
      "id": 91,
      "type": "CLIPTextEncode",
      "mode": 0,
      "title": "IL 긍정 프롬프트",
      "inputs": [
        { "name": "clip", "type": "CLIP", "link": 136 },
        { "name": "text", "type": "STRING", "widget": { "name": "text" }, "link": null }
      ],
      "outputs": [{ "name": "CONDITIONING", "type": "CONDITIONING", "links": [126] }],
      "widgets_values": [""]
    },
    {
      "id": 70,
      "type": "CLIPTextEncode",
      "mode": 0,
      "title": "IL 부정 프롬프트",
      "inputs": [
        { "name": "clip", "type": "CLIP", "link": 80 },
        { "name": "text", "type": "STRING", "widget": { "name": "text" }, "link": null }
      ],
      "outputs": [{ "name": "CONDITIONING", "type": "CONDITIONING", "links": [106] }],
      "widgets_values": ["nsfw, worst quality, low quality, lowres, bad anatomy, bad hands, extra digits, fewer digits, blurry, watermark, signature, multiple views"]
    },
    {
      "id": 82,
      "type": "VAEEncode",
      "mode": 0,
      "inputs": [
        { "name": "pixels", "type": "IMAGE", "link": 180 },
        { "name": "vae", "type": "VAE", "link": 134 }
      ],
      "outputs": [{ "name": "LATENT", "type": "LATENT", "links": [155] }],
      "widgets_values": []
    },
    {
      "id": 80,
      "type": "KSampler",
      "mode": 0,
      "title": "ILXL KSampler",
      "inputs": [
        { "name": "model", "type": "MODEL", "link": 178 },
        { "name": "positive", "type": "CONDITIONING", "link": 126 },
        { "name": "negative", "type": "CONDITIONING", "link": 106 },
        { "name": "latent_image", "type": "LATENT", "link": 155 },
        { "name": "seed", "type": "INT", "widget": { "name": "seed" }, "link": null },
        { "name": "steps", "type": "INT", "widget": { "name": "steps" }, "link": null },
        { "name": "cfg", "type": "FLOAT", "widget": { "name": "cfg" }, "link": null },
        { "name": "sampler_name", "type": "COMBO", "widget": { "name": "sampler_name" }, "link": null },
        { "name": "scheduler", "type": "COMBO", "widget": { "name": "scheduler" }, "link": null },
        { "name": "denoise", "type": "FLOAT", "widget": { "name": "denoise" }, "link": null }
      ],
      "outputs": [{ "name": "LATENT", "type": "LATENT", "links": [152] }],
      "widgets_values": [1002, "randomize", 4, 1.0, "lcm", "simple", 0.25]
    },
    {
      "id": 79,
      "type": "VAEDecode",
      "mode": 0,
      "inputs": [
        { "name": "samples", "type": "LATENT", "link": 152 },
        { "name": "vae", "type": "VAE", "link": 121 }
      ],
      "outputs": [{ "name": "IMAGE", "type": "IMAGE", "links": [163] }],
      "widgets_values": []
    },
    {
      "id": 107,
      "type": "SaveImage",
      "mode": 0,
      "title": "IL로 다듬은 이미지 저장",
      "inputs": [
        { "name": "images", "type": "IMAGE", "link": 163 },
        { "name": "filename_prefix", "type": "STRING", "widget": { "name": "filename_prefix" }, "link": null }
      ],
      "outputs": [],
      "widgets_values": ["uibeni/anchor"]
    }
  ],
  "links": [
    [40, 47, 0, 44, 0, "MODEL"],
    [41, 45, 0, 44, 1, "CONDITIONING"],
    [44, 39, 0, 45, 0, "CLIP"],
    [72, 40, 0, 63, 1, "VAE"],
    [73, 44, 0, 63, 0, "LATENT"],
    [78, 67, 0, 68, 0, "MODEL"],
    [80, 67, 1, 70, 0, "CLIP"],
    [106, 70, 0, 80, 2, "CONDITIONING"],
    [114, 39, 0, 87, 0, "CLIP"],
    [116, 87, 0, 44, 2, "CONDITIONING"],
    [121, 67, 2, 79, 1, "VAE"],
    [126, 91, 0, 80, 1, "CONDITIONING"],
    [131, 95, 0, 94, 0, "UPSCALE_MODEL"],
    [132, 63, 0, 94, 1, "IMAGE"],
    [134, 67, 2, 82, 1, "VAE"],
    [136, 67, 1, 91, 0, "CLIP"],
    [152, 80, 0, 79, 0, "LATENT"],
    [155, 82, 0, 80, 3, "LATENT"],
    [163, 79, 0, 107, 0, "IMAGE"],
    [168, 119, 0, 44, 3, "LATENT"],
    [169, 46, 0, 120, 0, "MODEL"],
    [175, 120, 0, 47, 0, "MODEL"],
    [178, 68, 0, 80, 0, "MODEL"],
    [179, 94, 0, 130, 0, "IMAGE"],
    [180, 130, 0, 82, 0, "IMAGE"]
  ]
}
"#;

const STARTER_COMFY_EMOTION_WORKFLOW: &str = r#"{
  "last_node_id": 210,
  "last_link_id": 210,
  "version": 0.4,
  "nodes": [
    {
      "id": 46,
      "type": "UNETLoader",
      "mode": 0,
      "inputs": [
        { "name": "unet_name", "type": "COMBO", "widget": { "name": "unet_name" }, "link": null },
        { "name": "weight_dtype", "type": "COMBO", "widget": { "name": "weight_dtype" }, "link": null }
      ],
      "outputs": [{ "name": "MODEL", "type": "MODEL", "links": [169] }],
      "widgets_values": ["anima_aestheticV11.safetensors", "default"]
    },
    {
      "id": 120,
      "type": "LoraLoaderModelOnly",
      "mode": 0,
      "inputs": [
        { "name": "model", "type": "MODEL", "link": 169 },
        { "name": "lora_name", "type": "COMBO", "widget": { "name": "lora_name" }, "link": null },
        { "name": "strength_model", "type": "FLOAT", "widget": { "name": "strength_model" }, "link": null }
      ],
      "outputs": [{ "name": "MODEL", "type": "MODEL", "links": [175] }],
      "widgets_values": ["Anima\\anima-turbo-lora-v0.2.safetensors", 1.0]
    },
    {
      "id": 47,
      "type": "ModelSamplingAuraFlow",
      "mode": 0,
      "inputs": [
        { "name": "model", "type": "MODEL", "link": 175 },
        { "name": "shift", "type": "FLOAT", "widget": { "name": "shift" }, "link": null }
      ],
      "outputs": [{ "name": "MODEL", "type": "MODEL", "links": [40] }],
      "widgets_values": [8]
    },
    {
      "id": 39,
      "type": "CLIPLoader",
      "mode": 0,
      "inputs": [
        { "name": "clip_name", "type": "COMBO", "widget": { "name": "clip_name" }, "link": null },
        { "name": "type", "type": "COMBO", "widget": { "name": "type" }, "link": null },
        { "name": "device", "type": "COMBO", "widget": { "name": "device" }, "link": null }
      ],
      "outputs": [{ "name": "CLIP", "type": "CLIP", "links": [44, 114] }],
      "widgets_values": ["qwen_3_06b_base.safetensors", "stable_diffusion", "default"]
    },
    {
      "id": 40,
      "type": "VAELoader",
      "mode": 0,
      "inputs": [
        { "name": "vae_name", "type": "COMBO", "widget": { "name": "vae_name" }, "link": null }
      ],
      "outputs": [{ "name": "VAE", "type": "VAE", "links": [72, 204] }],
      "widgets_values": ["qwen_image_vae.safetensors"]
    },
    {
      "id": 200,
      "type": "LoadImage",
      "mode": 0,
      "title": "앵커 이미지 로드",
      "inputs": [
        { "name": "image", "type": "COMBO", "widget": { "name": "image" }, "link": null }
      ],
      "outputs": [
        { "name": "IMAGE", "type": "IMAGE", "links": [201] },
        { "name": "MASK", "type": "MASK", "links": [] }
      ],
      "widgets_values": ["example.png"]
    },
    {
      "id": 201,
      "type": "ImageScale",
      "mode": 0,
      "inputs": [
        { "name": "image", "type": "IMAGE", "link": 201 },
        { "name": "upscale_method", "type": "COMBO", "widget": { "name": "upscale_method" }, "link": null },
        { "name": "width", "type": "INT", "widget": { "name": "width" }, "link": null },
        { "name": "height", "type": "INT", "widget": { "name": "height" }, "link": null },
        { "name": "crop", "type": "COMBO", "widget": { "name": "crop" }, "link": null }
      ],
      "outputs": [{ "name": "IMAGE", "type": "IMAGE", "links": [202] }],
      "widgets_values": ["lanczos", 832, 1216, "center"]
    },
    {
      "id": 202,
      "type": "VAEEncode",
      "mode": 0,
      "inputs": [
        { "name": "pixels", "type": "IMAGE", "link": 202 },
        { "name": "vae", "type": "VAE", "link": 204 }
      ],
      "outputs": [{ "name": "LATENT", "type": "LATENT", "links": [203] }],
      "widgets_values": []
    },
    {
      "id": 45,
      "type": "CLIPTextEncode",
      "mode": 0,
      "title": "아니마 긍정 프롬프트",
      "inputs": [
        { "name": "clip", "type": "CLIP", "link": 44 },
        { "name": "text", "type": "STRING", "widget": { "name": "text" }, "link": null }
      ],
      "outputs": [{ "name": "CONDITIONING", "type": "CONDITIONING", "links": [41] }],
      "widgets_values": [""]
    },
    {
      "id": 87,
      "type": "CLIPTextEncode",
      "mode": 0,
      "title": "아니마 부정 프롬프트",
      "inputs": [
        { "name": "clip", "type": "CLIP", "link": 114 },
        { "name": "text", "type": "STRING", "widget": { "name": "text" }, "link": null }
      ],
      "outputs": [{ "name": "CONDITIONING", "type": "CONDITIONING", "links": [116] }],
      "widgets_values": ["worst quality, low quality, score_1, score_2, score_3, lowres, blurry, bad anatomy, bad hands, extra digits, fewer digits, watermark, signature, text, multiple views, multiple girls, nsfw"]
    },
    {
      "id": 44,
      "type": "KSampler",
      "mode": 0,
      "title": "Anima KSampler",
      "inputs": [
        { "name": "model", "type": "MODEL", "link": 40 },
        { "name": "positive", "type": "CONDITIONING", "link": 41 },
        { "name": "negative", "type": "CONDITIONING", "link": 116 },
        { "name": "latent_image", "type": "LATENT", "link": 203 },
        { "name": "seed", "type": "INT", "widget": { "name": "seed" }, "link": null },
        { "name": "steps", "type": "INT", "widget": { "name": "steps" }, "link": null },
        { "name": "cfg", "type": "FLOAT", "widget": { "name": "cfg" }, "link": null },
        { "name": "sampler_name", "type": "COMBO", "widget": { "name": "sampler_name" }, "link": null },
        { "name": "scheduler", "type": "COMBO", "widget": { "name": "scheduler" }, "link": null },
        { "name": "denoise", "type": "FLOAT", "widget": { "name": "denoise" }, "link": null }
      ],
      "outputs": [{ "name": "LATENT", "type": "LATENT", "links": [73] }],
      "widgets_values": [1001, "randomize", 8, 1.0, "gradient_estimation", "simple", 0.64]
    },
    {
      "id": 63,
      "type": "VAEDecode",
      "mode": 0,
      "inputs": [
        { "name": "samples", "type": "LATENT", "link": 73 },
        { "name": "vae", "type": "VAE", "link": 72 }
      ],
      "outputs": [{ "name": "IMAGE", "type": "IMAGE", "links": [132] }],
      "widgets_values": []
    },
    {
      "id": 95,
      "type": "UpscaleModelLoader",
      "mode": 0,
      "inputs": [
        { "name": "model_name", "type": "COMBO", "widget": { "name": "model_name" }, "link": null }
      ],
      "outputs": [{ "name": "UPSCALE_MODEL", "type": "UPSCALE_MODEL", "links": [131] }],
      "widgets_values": ["2x-AnimeSharpV4_Fast_RCAN_PU.safetensors"]
    },
    {
      "id": 94,
      "type": "ImageUpscaleWithModel",
      "mode": 0,
      "inputs": [
        { "name": "upscale_model", "type": "UPSCALE_MODEL", "link": 131 },
        { "name": "image", "type": "IMAGE", "link": 132 }
      ],
      "outputs": [{ "name": "IMAGE", "type": "IMAGE", "links": [179] }],
      "widgets_values": []
    },
    {
      "id": 130,
      "type": "ImageScaleToTotalPixels",
      "mode": 0,
      "inputs": [
        { "name": "image", "type": "IMAGE", "link": 179 },
        { "name": "upscale_method", "type": "COMBO", "widget": { "name": "upscale_method" }, "link": null },
        { "name": "megapixels", "type": "FLOAT", "widget": { "name": "megapixels" }, "link": null },
        { "name": "resolution_steps", "type": "INT", "widget": { "name": "resolution_steps" }, "link": null }
      ],
      "outputs": [{ "name": "IMAGE", "type": "IMAGE", "links": [180] }],
      "widgets_values": ["lanczos", 1.35, 1]
    },
    {
      "id": 67,
      "type": "CheckpointLoaderSimple",
      "mode": 0,
      "inputs": [
        { "name": "ckpt_name", "type": "COMBO", "widget": { "name": "ckpt_name" }, "link": null }
      ],
      "outputs": [
        { "name": "MODEL", "type": "MODEL", "links": [78] },
        { "name": "CLIP", "type": "CLIP", "links": [80, 136] },
        { "name": "VAE", "type": "VAE", "links": [121, 134] }
      ],
      "widgets_values": ["rinFlanimeIllustrious_v30.safetensors"]
    },
    {
      "id": 68,
      "type": "LoraLoaderModelOnly",
      "mode": 0,
      "inputs": [
        { "name": "model", "type": "MODEL", "link": 78 },
        { "name": "lora_name", "type": "COMBO", "widget": { "name": "lora_name" }, "link": null },
        { "name": "strength_model", "type": "FLOAT", "widget": { "name": "strength_model" }, "link": null }
      ],
      "outputs": [{ "name": "MODEL", "type": "MODEL", "links": [178] }],
      "widgets_values": ["ILXL\\dmd2_sdxl_4step_lora.safetensors", 1.0]
    },
    {
      "id": 91,
      "type": "CLIPTextEncode",
      "mode": 0,
      "title": "IL 긍정 프롬프트",
      "inputs": [
        { "name": "clip", "type": "CLIP", "link": 136 },
        { "name": "text", "type": "STRING", "widget": { "name": "text" }, "link": null }
      ],
      "outputs": [{ "name": "CONDITIONING", "type": "CONDITIONING", "links": [126] }],
      "widgets_values": [""]
    },
    {
      "id": 70,
      "type": "CLIPTextEncode",
      "mode": 0,
      "title": "IL 부정 프롬프트",
      "inputs": [
        { "name": "clip", "type": "CLIP", "link": 80 },
        { "name": "text", "type": "STRING", "widget": { "name": "text" }, "link": null }
      ],
      "outputs": [{ "name": "CONDITIONING", "type": "CONDITIONING", "links": [106] }],
      "widgets_values": ["nsfw, worst quality, low quality, lowres, bad anatomy, bad hands, extra digits, fewer digits, blurry, watermark, signature, multiple views"]
    },
    {
      "id": 82,
      "type": "VAEEncode",
      "mode": 0,
      "inputs": [
        { "name": "pixels", "type": "IMAGE", "link": 180 },
        { "name": "vae", "type": "VAE", "link": 134 }
      ],
      "outputs": [{ "name": "LATENT", "type": "LATENT", "links": [155] }],
      "widgets_values": []
    },
    {
      "id": 80,
      "type": "KSampler",
      "mode": 0,
      "title": "ILXL KSampler",
      "inputs": [
        { "name": "model", "type": "MODEL", "link": 178 },
        { "name": "positive", "type": "CONDITIONING", "link": 126 },
        { "name": "negative", "type": "CONDITIONING", "link": 106 },
        { "name": "latent_image", "type": "LATENT", "link": 155 },
        { "name": "seed", "type": "INT", "widget": { "name": "seed" }, "link": null },
        { "name": "steps", "type": "INT", "widget": { "name": "steps" }, "link": null },
        { "name": "cfg", "type": "FLOAT", "widget": { "name": "cfg" }, "link": null },
        { "name": "sampler_name", "type": "COMBO", "widget": { "name": "sampler_name" }, "link": null },
        { "name": "scheduler", "type": "COMBO", "widget": { "name": "scheduler" }, "link": null },
        { "name": "denoise", "type": "FLOAT", "widget": { "name": "denoise" }, "link": null }
      ],
      "outputs": [{ "name": "LATENT", "type": "LATENT", "links": [152] }],
      "widgets_values": [1002, "randomize", 4, 1.0, "lcm", "simple", 0.25]
    },
    {
      "id": 79,
      "type": "VAEDecode",
      "mode": 0,
      "inputs": [
        { "name": "samples", "type": "LATENT", "link": 152 },
        { "name": "vae", "type": "VAE", "link": 121 }
      ],
      "outputs": [{ "name": "IMAGE", "type": "IMAGE", "links": [163] }],
      "widgets_values": []
    },
    {
      "id": 107,
      "type": "SaveImage",
      "mode": 0,
      "title": "IL로 다듬은 이미지 저장",
      "inputs": [
        { "name": "images", "type": "IMAGE", "link": 163 },
        { "name": "filename_prefix", "type": "STRING", "widget": { "name": "filename_prefix" }, "link": null }
      ],
      "outputs": [],
      "widgets_values": ["uibeni/emotion"]
    }
  ],
  "links": [
    [40, 47, 0, 44, 0, "MODEL"],
    [41, 45, 0, 44, 1, "CONDITIONING"],
    [44, 39, 0, 45, 0, "CLIP"],
    [72, 40, 0, 63, 1, "VAE"],
    [73, 44, 0, 63, 0, "LATENT"],
    [78, 67, 0, 68, 0, "MODEL"],
    [80, 67, 1, 70, 0, "CLIP"],
    [106, 70, 0, 80, 2, "CONDITIONING"],
    [114, 39, 0, 87, 0, "CLIP"],
    [116, 87, 0, 44, 2, "CONDITIONING"],
    [121, 67, 2, 79, 1, "VAE"],
    [126, 91, 0, 80, 1, "CONDITIONING"],
    [131, 95, 0, 94, 0, "UPSCALE_MODEL"],
    [132, 63, 0, 94, 1, "IMAGE"],
    [134, 67, 2, 82, 1, "VAE"],
    [136, 67, 1, 91, 0, "CLIP"],
    [152, 80, 0, 79, 0, "LATENT"],
    [155, 82, 0, 80, 3, "LATENT"],
    [163, 79, 0, 107, 0, "IMAGE"],
    [169, 46, 0, 120, 0, "MODEL"],
    [175, 120, 0, 47, 0, "MODEL"],
    [178, 68, 0, 80, 0, "MODEL"],
    [179, 94, 0, 130, 0, "IMAGE"],
    [180, 130, 0, 82, 0, "IMAGE"],
    [201, 200, 0, 201, 0, "IMAGE"],
    [202, 201, 0, 202, 0, "IMAGE"],
    [203, 202, 0, 44, 3, "LATENT"],
    [204, 40, 0, 202, 1, "VAE"]
  ]
}
"#;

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
    fs::create_dir_all(dir.join("profiles"))?;
    fs::create_dir_all(dir.join("workflows"))?;
    fs::create_dir_all(dir.join("refs"))?;

    let safe_name = if name.trim().is_empty() {
        "uibeni-atelier"
    } else {
        name.trim()
    };
    let target_dir = target_bot_dir
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("../works/bots/sample-bot");

    let legacy_axes_yaml = r#"axes:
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
        natural: "deeply blushing and averting her gaze in embarrassment""#;

    let v5_axes_yaml = r#"characters:
  - id: heroine
    name: "히로인"
    gender: girl
    appearance: "long dark hair, amber eyes"
    outfits_axis: outfit
    active_outfit: Home
    reference_image_id: Char_Home_Default

axes:
  outfit:
    - id: Home
      fields:
        label: "실내복"
        outer: "soft loungewear cardigan"
        top: "white camisole"
        bottom: "pleated lounge shorts"
        legs: "bare legs"
        feet: "indoor slippers"
        scene: "Warm sunlit apartment living room, soft afternoon light filtering through sheer curtains, cozy indoor atmosphere."
    - id: School
      fields:
        label: "교복"
        outer: "tailored navy blazer"
        top: "crisp white blouse, ribbon tie"
        bottom: "pleated check skirt"
        legs: "black kneehighs"
        feet: "brown loafers"
        scene: "Bright school hallway by tall windows, crisp morning sunlight, gentle depth of field."
  emotion:
    presets: [core6]
    exclude: [Sad, Surprised]"#;

    let v5_spicy_axes_yaml = r#"characters:
  - id: heroine
    name: "히로인"
    gender: girl
    appearance: "long dark hair, amber eyes"
    outfits_axis: outfit
    active_outfit: Daywear
    reference_image_id: Char_Daywear_Default

axes:
  outfit:
    - id: Daywear
      fields:
        label: "일상복"
        top: "off-shoulder knit sweater, delicate choker"
        bottom: "pleated mini skirt"
        legs: "sheer black thighhighs"
        feet: "loafers"
        scene: "Sunlit private studio apartment with warm wood tones and sheer curtains."
    - id: Boudoir
      fields:
        label: "침실 슬립"
        top: "sheer black lace negligee camisole, thin straps"
        bottom: "matching lace shorts"
        legs: "bare legs"
        scene: "Dimly lit bedroom at night, warm bedside lamp glow across rumpled satin sheets."
  emotion:
    presets: [core6, spicy]
    exclude: [Sad, Surprised]"#;

    let (default_profile, axes_yaml, rules_yaml) = match preset {
        InitPreset::ComfyAnimaIlxl => (
            "profiles/comfy-emotion.yaml",
            legacy_axes_yaml,
            r#"rules:
  - name: anchor-defaults
    role: inline
    profile: profiles/comfy-anchor.yaml
    id_template: "Char_{{outfit.id}}_default"
    matrix:
      outfit: all
    vars:
      outfit_tags: "{{outfit.tags}}"
      outfit_natural: "{{outfit.natural}}"
      emotion_tags: "calm neutral expression, gentle gaze"
      emotion_natural: "a calm neutral expression looking gently toward the viewer"

  - name: derived-emotions
    role: inline
    profile: profiles/comfy-emotion.yaml
    id_template: "Char_{{outfit.id}}_{{emotion.id}}"
    matrix:
      outfit: all
      emotion:
        exclude: [default]
    vars:
      outfit_tags: "{{outfit.tags}}"
      outfit_natural: "{{outfit.natural}}"
      emotion_tags: "{{emotion.tags}}"
      emotion_natural: "{{emotion.natural}}"
      anchor: "@winner(Char_{{outfit.id}}_default)"

  - name: main-icon
    role: icon
    profile: profiles/comfy-emotion.yaml
    id_template: "Char_Main_Icon"
    vars:
      outfit_tags: "navy blazer school uniform, upper body portrait"
      outfit_natural: "close-up head-and-shoulders portrait in a navy blazer school uniform"
      emotion_tags: "gentle smile, looking at viewer"
      emotion_natural: "a warm gentle smile looking straight at the viewer"
      anchor: "@winner(Char_School_default)"
"#,
        ),
        InitPreset::NaiV5 => (
            "profiles/nai_v5.yaml",
            v5_axes_yaml,
            r#"rules:
  - name: main-emotions
    role: inline
    profile: profiles/nai_v5.yaml
    id_template: "Char_{{outfit.id}}_{{emotion.id}}"
    when_to_use_template: "{{outfit.label}} — {{emotion.when_to_use}}"
    matrix:
      outfit: all
      emotion: all
    vars:
      cast_tags: "1girl, solo"
      framing_tags: "{{emotion.framing}}"
      scene_prose: "{{outfit.scene}}"
      char_tags: "{{char.heroine.appearance}}, @visible_outfit(outfit, {{emotion.framing}}), {{emotion.tags}}"
      char_prose: "{{emotion.pose_hint}}"
      emotion_neg: "{{emotion.neg}}"

slots:
  - id: Icon_Main
    role: icon
    profile: profiles/nai_v5_icon.yaml
    vars:
      framing_tags: "no humans, centered composition, emblem still life, depth of field"
      scene_prose: "A ribbon-tied school notebook and a warm teacup resting on a sunlit wooden desk by the window, soft bokeh, delicate specular highlights."
"#,
        ),
        InitPreset::NaiV5Spicy => (
            "profiles/nai_v5_spicy.yaml",
            v5_spicy_axes_yaml,
            r#"rules:
  - name: daywear-variations
    role: inline
    profile: profiles/nai_v5_spicy.yaml
    id_template: "Char_Daywear_{{emotion.id}}"
    matrix:
      outfit: [Daywear]
      emotion: [Default, Smile, Blush, Angry, AllureTease, FlusteredHeat]
    vars:
      cast_tags: "1girl, solo"
      framing_tags: "{{emotion.framing}}"
      scene_prose: "{{outfit.scene}}"
      char_tags: "{{char.heroine.appearance}}, @visible_outfit(outfit, {{emotion.framing}}), {{emotion.tags}}"
      char_prose: "{{emotion.pose_hint}}"
      emotion_neg: "{{emotion.neg}}"

  - name: boudoir-spicy
    role: inline
    profile: profiles/nai_v5_spicy.yaml
    id_template: "Char_Boudoir_{{emotion.id}}"
    matrix:
      outfit: [Boudoir]
      emotion: [AllureTease, ShyCover, Afterglow, WetCling]
    vars:
      cast_tags: "1girl, solo"
      framing_tags: "{{emotion.framing}}"
      scene_prose: "{{outfit.scene}}"
      char_tags: "{{char.heroine.appearance}}, @visible_outfit(outfit, {{emotion.framing}}), {{emotion.tags}}"
      char_prose: "{{emotion.pose_hint}}"
      emotion_neg: "{{emotion.neg}}"

slots:
  - id: Icon_Main
    role: icon
    profile: profiles/nai_v5_icon.yaml
    vars:
      framing_tags: "no humans, centered composition, emblem still life, depth of field"
      scene_prose: "A silk choker ribbon and a crystal perfume bottle glowing in warm evening candlelight on a vanity table."
  - id: Bespoke_Midnight_Toast
    role: inline
    profile: profiles/nai_v5_spicy.yaml
    when_to_use: "심야 독대·와인잔을 기울이며 은밀하게 유혹하는 특별 연출"
    vars:
      cast_tags: "1girl, solo"
      framing_tags: "pov, upper body, close-up, depth of field"
      scene_prose: "Dimly lit balcony overlooking city night lights, warm indoor glow reflecting on a wine glass."
      char_tags: "{{char.heroine.appearance}}, off-shoulder black dress, bare shoulders, seductive smile, half-closed eyes, blush"
      char_prose: "Swirling a glass of red wine while leaning against the balcony railing and gazing intently into the viewer's eyes."
"#,
        ),
        InitPreset::Hybrid | InitPreset::NaiV45 => (
            "profiles/nai-v45-ref.yaml",
            legacy_axes_yaml,
            r#"rules:
  - name: main-emotions
    role: inline
    id_template: "Char_{{outfit.id}}_{{emotion.id}}"
    matrix:
      outfit: all
      emotion: all
    vars:
      outfit_tags: "{{outfit.tags}}"
      outfit_natural: "{{outfit.natural}}"
      emotion_tags: "{{emotion.tags}}"
      emotion_natural: "{{emotion.natural}}"
      anchor: "@winner(Char_{{outfit.id}}_default)"

  - name: main-icon
    role: icon
    id_template: "Char_Main_Icon"
    vars:
      emotion_tags: "gentle smile, upper body portrait"
"#,
        ),
    };

    let manifest_yaml = format!(
        r#"version: 1
name: "{safe_name}"
default_profile: {default_profile}

target:
  uifumi_bot_dir: "{target_dir}"
  assets_subdir: assets/other/image
  icon_path: assets/icon/image/main.png
  format:
    kind: webp_lossy
    quality: 86
  max_dimension: 1280

{axes_yaml}

{rules_yaml}"#
    );

    let parsed = parse_manifest(&manifest_yaml)?;
    let _ = resolve_slot_plan(&parsed)?;

    let manifest_path = dir.join(MANIFEST_FILENAME);
    fs::write(&manifest_path, manifest_yaml)?;

    let starter_files: &[(&str, &str)] = match preset {
        InitPreset::NaiV5 | InitPreset::NaiV5Spicy => &[
            ("profiles/nai_v5.yaml", STARTER_NAI_V5_PROFILE),
            ("profiles/nai_v5_spicy.yaml", STARTER_NAI_V5_SPICY_PROFILE),
            ("profiles/nai_v5_duo.yaml", STARTER_NAI_V5_DUO_PROFILE),
            ("profiles/nai_v5_icon.yaml", STARTER_NAI_V5_ICON_PROFILE),
        ],
        _ => &[
            ("profiles/nai-v45-ref.yaml", STARTER_NAI_V45_PROFILE),
            ("profiles/nai-v5.yaml", STARTER_NAI_V5_PROFILE),
            ("profiles/nai-v5-spicy.yaml", STARTER_NAI_V5_SPICY_PROFILE),
            ("profiles/comfy-anchor.yaml", STARTER_COMFY_ANCHOR_PROFILE),
            ("profiles/comfy-emotion.yaml", STARTER_COMFY_EMOTION_PROFILE),
            (
                "workflows/anima_ilxl_anchor.json",
                STARTER_COMFY_ANCHOR_WORKFLOW,
            ),
            (
                "workflows/anima_ilxl_emotion.json",
                STARTER_COMFY_EMOTION_WORKFLOW,
            ),
        ],
    };
    for &(rel, content) in starter_files {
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
    let report = meta::inspect_image_metadata_path(image_path)?;
    let effective_preset = preset.unwrap_or(InitPreset::NaiV5);
    let manifest_path = init_workspace_with_options(dir, name, target_bot_dir, effective_preset)?;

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
    fs::copy(image_path, dir.join(&copied_ref_rel_path))?;

    let imported_profile_rel_path = match effective_preset {
        InitPreset::NaiV5Spicy => "profiles/nai_v5_spicy.yaml",
        _ => "profiles/nai_v5.yaml",
    }
    .to_string();
    let profile_yaml = meta::build_imported_nai_v5_profile_yaml(&report, &copied_ref_rel_path);
    fs::write(dir.join(&imported_profile_rel_path), &profile_yaml)?;
    profile::load_profile(dir, &imported_profile_rel_path)?;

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
        assert_eq!(resolved_main.width, 832);
        assert_eq!(resolved_main.height, 1216);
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
