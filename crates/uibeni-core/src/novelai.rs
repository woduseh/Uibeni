use crate::{
    error::{Result, UibeniError},
    imgops::{resize_rgba_crop_fast, resize_rgba_fast, CropBox, ResizeQuality},
    profile::{
        novelai_effective_model, novelai_is_medium_effort, novelai_is_v5_precise_reference_model,
        novelai_major_version, novelai_variety_sigma, ResolvedNovelAiCharacter,
        ResolvedNovelAiSpec,
    },
    store::CropRect,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use image::{DynamicImage, GenericImageView, ImageFormat, ImageReader, Rgb, RgbImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    io::{Cursor, Read},
    sync::LazyLock,
    time::Duration,
};
use ureq::{
    tls::{RootCerts, TlsConfig, TlsProvider},
    Agent,
};
use uuid::Uuid;

const MAX_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SUBSCRIPTION_BYTES: u64 = 512 * 1024;
const NOVELAI_TIERS: [&str; 4] = ["Paper", "Tablet", "Scroll", "Opus"];

// https://docs.novelai.net/en/image/multiplecharacters (2026-11-20): V4/V4.5 snap to a 5x5 grid.
const V4_GRID: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 0.9];

// https://image.novelai.net/docs/doc.json (2026-11-20): V4.5 director_reference_images must be
// 1024x1536, 1536x1024, or 1472x1472 with black padding to fit.
const NOVELAI_REFERENCE_CANVASES: [(u32, u32); 3] = [(1024, 1536), (1536, 1024), (1472, 1472)];

// NovelAI V5 Precise Reference buckets (portrait half + 1024x1024 + reversed landscape half).
static NOVELAI_V5_REFERENCE_BUCKETS: LazyLock<Vec<(u32, u32)>> = LazyLock::new(|| {
    let mut portrait = Vec::with_capacity(48);
    let ranges: &[(u32, u32, u32)] = &[
        (256, 4096, 3328),
        (320, 3264, 2752),
        (384, 2688, 2368),
        (448, 2304, 2112),
        (512, 2048, 1856),
        (576, 1792, 1664),
    ];
    for &(w, start_h, end_h) in ranges {
        let mut h = start_h;
        loop {
            portrait.push((w, h));
            if h <= end_h {
                break;
            }
            h -= 64;
        }
    }
    portrait.extend_from_slice(&[
        (640, 1600),
        (640, 1536),
        (704, 1472),
        (704, 1408),
        (768, 1344),
        (768, 1280),
        (832, 1216),
        (896, 1152),
        (960, 1088),
    ]);
    let mut all = Vec::with_capacity(portrait.len() * 2 + 1);
    all.extend_from_slice(&portrait);
    all.push((1024, 1024));
    for &(w, h) in portrait.iter().rev() {
        all.push((h, w));
    }
    all
});

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NovelAiAnlasBalance {
    pub subscription: u64,
    pub purchased: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NovelAiV5Usage {
    pub percent: f64,
    pub seconds_until_next_percent: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NovelAiAccountStatus {
    pub tier: Option<String>,
    pub active: bool,
    pub anlas: Option<NovelAiAnlasBalance>,
    pub usage: Option<NovelAiV5Usage>,
}

#[derive(Debug, Clone)]
pub struct NovelAiImageOutput {
    pub bytes: Vec<u8>,
    pub ext: String,
    pub width: u32,
    pub height: u32,
    pub decoded: DynamicImage,
}

pub struct NovelAiClient {
    agent: Agent,
    base_url: String,
    token: String,
    default_timeout_ms: u64,
    image_cache_key: [u8; 32],
}

impl NovelAiClient {
    pub fn new(base_url: String, token: String, timeout_ms: u64) -> Self {
        Self::new_with_connect_timeout(base_url, token, 10_000, timeout_ms)
    }

    pub fn new_with_connect_timeout(
        base_url: String,
        token: String,
        connect_timeout_ms: u64,
        timeout_ms: u64,
    ) -> Self {
        let tls_config = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let config = Agent::config_builder()
            .tls_config(tls_config)
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_millis(connect_timeout_ms.max(500))))
            .timeout_global(Some(Duration::from_millis(timeout_ms.max(1_000))))
            .build();
        let mut image_cache_key = [0u8; 32];
        image_cache_key[..16].copy_from_slice(Uuid::new_v4().as_bytes());
        image_cache_key[16..].copy_from_slice(Uuid::new_v4().as_bytes());
        Self {
            agent: config.into(),
            base_url: base_url.trim_end_matches('/').to_string(),
            token,
            default_timeout_ms: timeout_ms.max(1_000),
            image_cache_key,
        }
    }

    pub fn fetch_subscription(&self) -> Result<NovelAiAccountStatus> {
        let url = format!("{}/user/subscription", self.base_url);
        let resp = self
            .agent
            .get(&url)
            .header("Authorization", &format!("Bearer {}", self.token))
            .call()
            .map_err(|err| UibeniError::Backend {
                backend: "novelai",
                code: "NOVELAI_UNREACHABLE".to_string(),
                message: err.to_string(),
                uncertain: false,
            })?;

        let status = resp.status().as_u16();
        let body = resp
            .into_body()
            .with_config()
            .limit(MAX_SUBSCRIPTION_BYTES)
            .read_to_vec()
            .map_err(|err| UibeniError::Backend {
                backend: "novelai",
                code: "NOVELAI_RESPONSE_INVALID".to_string(),
                message: err.to_string(),
                uncertain: false,
            })?;

        if !(200..300).contains(&status) {
            return Err(http_rejection(status, &body, false));
        }

        let parsed: Value = serde_json::from_slice(&body).map_err(|err| UibeniError::Backend {
            backend: "novelai",
            code: "NOVELAI_RESPONSE_INVALID".to_string(),
            message: err.to_string(),
            uncertain: false,
        })?;
        parse_subscription_json(&parsed)
    }

    pub fn generate_image<F>(&self, payload: &Value, before_send: F) -> Result<NovelAiImageOutput>
    where
        F: FnOnce() -> Result<()>,
    {
        self.generate_image_with_timeout(payload, self.default_timeout_ms, before_send)
    }

    pub fn generate_image_with_timeout<F>(
        &self,
        payload: &Value,
        timeout_ms: u64,
        before_send: F,
    ) -> Result<NovelAiImageOutput>
    where
        F: FnOnce() -> Result<()>,
    {
        let url = format!("{}/ai/generate-image", self.base_url);
        let (content_type, body_bytes) = if uses_v5_reference_multipart(payload) {
            let (boundary, multipart) =
                build_v5_reference_multipart_body(payload, &self.image_cache_key)?;
            (
                format!("multipart/form-data; boundary={boundary}"),
                multipart,
            )
        } else {
            ("application/json".to_string(), serde_json::to_vec(payload)?)
        };

        before_send()?;

        let resp = self
            .agent
            .post(&url)
            .config()
            .timeout_global(Some(Duration::from_millis(timeout_ms.max(1_000))))
            .build()
            .header("Authorization", &format!("Bearer {}", self.token))
            .header("Content-Type", &content_type)
            .send(&body_bytes)
            .map_err(|err| {
                let preconnect = matches!(
                    err,
                    ureq::Error::HostNotFound | ureq::Error::ConnectionFailed
                );
                UibeniError::Backend {
                    backend: "novelai",
                    code: if preconnect {
                        "NOVELAI_UNREACHABLE".to_string()
                    } else {
                        "NOVELAI_RESULT_UNCERTAIN".to_string()
                    },
                    message: err.to_string(),
                    uncertain: !preconnect,
                }
            })?;

        let status = resp.status().as_u16();
        let body = resp
            .into_body()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(|err| UibeniError::Backend {
                backend: "novelai",
                code: "NOVELAI_RESULT_UNCERTAIN".to_string(),
                message: err.to_string(),
                uncertain: true,
            })?;

        if !(200..300).contains(&status) {
            return Err(http_rejection(status, &body, status >= 500));
        }

        unpack_novelai_image_response(&body)
    }
}

fn http_rejection(status: u16, body: &[u8], uncertain: bool) -> UibeniError {
    let code = match status {
        401 | 403 => "NOVELAI_UNAUTHORIZED",
        402 => "NOVELAI_ANLAS_INSUFFICIENT",
        429 => "NOVELAI_BUSY",
        s if s >= 500 => "NOVELAI_RESULT_UNCERTAIN",
        _ => "NOVELAI_REQUEST_REJECTED",
    };
    let detail = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("message").and_then(Value::as_str).map(String::from))
        .unwrap_or_else(|| format!("HTTP {status}"));
    UibeniError::Backend {
        backend: "novelai",
        code: code.to_string(),
        message: detail.chars().take(300).collect(),
        uncertain,
    }
}

pub fn parse_subscription_json(body: &Value) -> Result<NovelAiAccountStatus> {
    let Some(obj) = body.as_object() else {
        return Err(UibeniError::Backend {
            backend: "novelai",
            code: "NOVELAI_RESPONSE_INVALID".to_string(),
            message: "subscription payload is not an object".to_string(),
            uncertain: false,
        });
    };
    let tier = obj
        .get("tier")
        .and_then(Value::as_u64)
        .and_then(|idx| NOVELAI_TIERS.get(idx as usize))
        .map(|s| (*s).to_string());
    let active = obj.get("active").and_then(Value::as_bool).unwrap_or(false);

    let anlas = obj
        .get("trainingStepsLeft")
        .and_then(Value::as_object)
        .and_then(|ts| {
            let fixed = ts.get("fixedTrainingStepsLeft").and_then(Value::as_u64);
            let purchased = ts.get("purchasedTrainingSteps").and_then(Value::as_u64);
            if fixed.is_none() && purchased.is_none() {
                None
            } else {
                Some(NovelAiAnlasBalance {
                    subscription: fixed.unwrap_or(0),
                    purchased: purchased.unwrap_or(0),
                })
            }
        });

    let usage = obj.get("usage").and_then(Value::as_object).and_then(|u| {
        let pct = u.get("percent").and_then(Value::as_f64)?;
        let is_neg = u
            .get("isNegative")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let secs = u
            .get("timeUntilNextPercent")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        Some(NovelAiV5Usage {
            percent: if is_neg { -pct.abs() } else { pct },
            seconds_until_next_percent: secs,
        })
    });

    Ok(NovelAiAccountStatus {
        tier,
        active,
        anlas,
        usage,
    })
}

fn snap_center(model: &str, value: f64) -> f64 {
    if novelai_major_version(model).is_some_and(|major| major >= 5) {
        (value.clamp(0.1, 0.9) * 100.0).round() / 100.0
    } else {
        V4_GRID
            .iter()
            .copied()
            .min_by(|a, b| (a - value).abs().total_cmp(&(b - value).abs()))
            .unwrap_or(0.5)
    }
}

fn build_char_captions(
    model: &str,
    characters: &[ResolvedNovelAiCharacter],
    is_negative: bool,
    use_coords: bool,
    clear_text: bool,
) -> Vec<Value> {
    characters
        .iter()
        .map(|ch| {
            let (x, y) = match &ch.position {
                Some(pos) => (snap_center(model, pos.x), snap_center(model, pos.y)),
                None if use_coords => (0.0, 0.0),
                None => (0.5, 0.5),
            };
            let caption = if clear_text {
                ""
            } else if is_negative {
                ch.negative_prompt.as_str()
            } else {
                ch.prompt.as_str()
            };
            json!({
                "char_caption": caption,
                "centers": [{ "x": x, "y": y }],
            })
        })
        .collect()
}

fn crop_reference_image(img: DynamicImage, crop: &CropRect) -> Result<DynamicImage> {
    crop.validate()?;
    let (src_w, src_h) = img.dimensions();
    if src_w == 0 || src_h == 0 {
        return Err(UibeniError::Codec(
            "reference image has zero dimensions".to_string(),
        ));
    }
    let px_x = ((crop.x * f64::from(src_w)).round() as u32).min(src_w.saturating_sub(1));
    let px_y = ((crop.y * f64::from(src_h)).round() as u32).min(src_h.saturating_sub(1));
    let max_w = src_w.saturating_sub(px_x).max(1);
    let max_h = src_h.saturating_sub(px_y).max(1);
    let px_w = ((crop.w * f64::from(src_w)).round() as u32).clamp(1, max_w);
    let px_h = ((crop.h * f64::from(src_h)).round() as u32).clamp(1, max_h);
    Ok(img.crop_imm(px_x, px_y, px_w, px_h))
}

fn normalize_nai_reference_image(img: &DynamicImage) -> Result<Vec<u8>> {
    let (src_w, src_h) = img.dimensions();
    if src_w == 0 || src_h == 0 {
        return Err(UibeniError::Codec(
            "reference image has zero dimensions".to_string(),
        ));
    }
    let ratio = f64::from(src_w) / f64::from(src_h);
    let (canvas_w, canvas_h) = NOVELAI_REFERENCE_CANVASES
        .iter()
        .copied()
        .min_by(|&(w1, h1), &(w2, h2)| {
            let d1 = ((f64::from(w1) / f64::from(h1)) / ratio).ln().abs();
            let d2 = ((f64::from(w2) / f64::from(h2)) / ratio).ln().abs();
            d1.total_cmp(&d2)
        })
        .unwrap_or((1024, 1536));

    let scale =
        (f64::from(canvas_w) / f64::from(src_w)).min(f64::from(canvas_h) / f64::from(src_h));
    let target_w = ((f64::from(src_w) * scale).round() as u32).clamp(1, canvas_w);
    let target_h = ((f64::from(src_h) * scale).round() as u32).clamp(1, canvas_h);
    let resized = resize_rgba_fast(&img.to_rgba8(), target_w, target_h, ResizeQuality::High)?;

    let mut canvas = RgbImage::from_pixel(canvas_w, canvas_h, Rgb([0, 0, 0]));
    let offset_x = ((canvas_w - target_w) / 2) as usize;
    let offset_y = ((canvas_h - target_h) / 2) as usize;
    let dst_stride = (canvas_w as usize) * 3;
    let src_stride = (target_w as usize) * 4;
    let dst_raw = canvas.as_mut();
    let src_raw = resized.as_raw();

    for y in 0..(target_h as usize) {
        let s_row = &src_raw[y * src_stride..(y + 1) * src_stride];
        let d_start = (offset_y + y) * dst_stride + offset_x * 3;
        let d_row = &mut dst_raw[d_start..d_start + (target_w as usize) * 3];
        for (x, px) in s_row.as_chunks::<4>().0.iter().enumerate() {
            let a = u16::from(px[3]);
            let d = x * 3;
            if a == 255 {
                d_row[d] = px[0];
                d_row[d + 1] = px[1];
                d_row[d + 2] = px[2];
            } else {
                d_row[d] = ((u16::from(px[0]) * a) / 255) as u8;
                d_row[d + 1] = ((u16::from(px[1]) * a) / 255) as u8;
                d_row[d + 2] = ((u16::from(px[2]) * a) / 255) as u8;
            }
        }
    }

    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(canvas)
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|err| UibeniError::Codec(format!("failed to encode reference PNG: {err}")))?;
    Ok(out.into_inner())
}

pub fn normalize_nai_reference_canvas(bytes: &[u8]) -> Result<Vec<u8>> {
    let img = image::load_from_memory(bytes)
        .map_err(|err| UibeniError::Codec(format!("failed to decode reference image: {err}")))?;
    normalize_nai_reference_image(&img)
}

fn normalize_nai_v5_reference_image(
    img: &DynamicImage,
    passthrough_bytes: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let (src_w, src_h) = img.dimensions();
    if src_w == 0 || src_h == 0 {
        return Err(UibeniError::Codec(
            "reference image has zero dimensions".to_string(),
        ));
    }
    let log_ratio = (f64::from(src_w) / f64::from(src_h)).ln();
    let (bucket_w, bucket_h) = NOVELAI_V5_REFERENCE_BUCKETS
        .iter()
        .copied()
        .min_by(|&(w1, h1), &(w2, h2)| {
            let d1 = (log_ratio - (f64::from(w1) / f64::from(h1)).ln()).abs();
            let d2 = (log_ratio - (f64::from(w2) / f64::from(h2)).ln()).abs();
            d1.total_cmp(&d2)
        })
        .unwrap_or((1024, 1024));

    if let Some(bytes) = passthrough_bytes {
        if src_w == bucket_w
            && src_h == bucket_h
            && detect_image_ext(bytes) == Some("png")
            && ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png)
                .into_dimensions()
                .is_ok()
        {
            return Ok(bytes.to_vec());
        }
    }

    let resized = if src_w == bucket_w && src_h == bucket_h {
        img.to_rgba8()
    } else {
        let scale =
            (f64::from(bucket_w) / f64::from(src_w)).max(f64::from(bucket_h) / f64::from(src_h));
        let scaled_w = ((f64::from(src_w) * scale + 0.5).floor() as u32).max(bucket_w);
        let scaled_h = ((f64::from(src_h) * scale + 0.5).floor() as u32).max(bucket_h);
        let left = (scaled_w - bucket_w) / 2;
        let top = (scaled_h - bucket_h) / 2;
        let crop_left = f64::from(left) * f64::from(src_w) / f64::from(scaled_w);
        let crop_top = f64::from(top) * f64::from(src_h) / f64::from(scaled_h);
        let crop_w = f64::from(bucket_w) * f64::from(src_w) / f64::from(scaled_w);
        let crop_h = f64::from(bucket_h) * f64::from(src_h) / f64::from(scaled_h);
        resize_rgba_crop_fast(
            &img.to_rgba8(),
            CropBox {
                left: crop_left,
                top: crop_top,
                width: crop_w,
                height: crop_h,
            },
            bucket_w,
            bucket_h,
            ResizeQuality::High,
        )?
    };

    let mut out = Cursor::new(Vec::new());
    if img.color().has_alpha() {
        DynamicImage::ImageRgba8(resized)
            .write_to(&mut out, ImageFormat::Png)
            .map_err(|err| {
                UibeniError::Codec(format!("failed to encode V5 reference PNG: {err}"))
            })?;
    } else {
        DynamicImage::ImageRgba8(resized)
            .to_rgb8()
            .write_to(&mut out, ImageFormat::Png)
            .map_err(|err| {
                UibeniError::Codec(format!("failed to encode V5 reference PNG: {err}"))
            })?;
    }
    Ok(out.into_inner())
}

pub fn normalize_nai_v5_reference_canvas(bytes: &[u8]) -> Result<Vec<u8>> {
    let img = image::load_from_memory(bytes)
        .map_err(|err| UibeniError::Codec(format!("failed to decode reference image: {err}")))?;
    normalize_nai_v5_reference_image(&img, Some(bytes))
}

pub fn normalize_nai_reference_canvas_for_model(model: &str, bytes: &[u8]) -> Result<Vec<u8>> {
    normalize_nai_reference_canvas_for_model_with_crop(model, bytes, None)
}

pub fn normalize_nai_reference_canvas_for_model_with_crop(
    model: &str,
    bytes: &[u8],
    crop: Option<&CropRect>,
) -> Result<Vec<u8>> {
    let is_v5 = novelai_is_v5_precise_reference_model(model);
    let Some(rect) = crop else {
        return if is_v5 {
            normalize_nai_v5_reference_canvas(bytes)
        } else {
            normalize_nai_reference_canvas(bytes)
        };
    };
    let img = image::load_from_memory(bytes)
        .map_err(|err| UibeniError::Codec(format!("failed to decode reference image: {err}")))?;
    let cropped = crop_reference_image(img, rect)?;
    if is_v5 {
        normalize_nai_v5_reference_image(&cropped, None)
    } else {
        normalize_nai_reference_image(&cropped)
    }
}

pub fn uses_v5_reference_multipart(payload: &Value) -> bool {
    let model = payload.get("model").and_then(Value::as_str).unwrap_or("");
    novelai_is_v5_precise_reference_model(model)
        && payload
            .get("parameters")
            .and_then(|p| p.get("director_reference_images"))
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty())
}

fn hmac_sha256_hex(key: &[u8; 32], message: &[u8]) -> String {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..32 {
        ipad[i] ^= key[i];
        opad[i] ^= key[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let digest = outer.finalize();

    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

pub fn build_v5_reference_multipart_body(
    payload: &Value,
    cache_key: &[u8; 32],
) -> Result<(String, Vec<u8>)> {
    let mut req = payload.clone();
    let params = req
        .get_mut("parameters")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            UibeniError::Codec("NovelAI request missing parameters object".to_string())
        })?;
    let refs_val = params
        .remove("director_reference_images")
        .ok_or_else(|| UibeniError::Codec("missing director_reference_images".to_string()))?;
    let refs = refs_val.as_array().ok_or_else(|| {
        UibeniError::Codec("director_reference_images must be an array".to_string())
    })?;

    let mut parts: Vec<(String, Vec<u8>, &'static str)> = Vec::with_capacity(refs.len() + 2);

    if let Some(img_b64) = params
        .get("image")
        .and_then(Value::as_str)
        .map(String::from)
    {
        let img_bytes = B64
            .decode(img_b64.as_bytes())
            .map_err(|err| UibeniError::Codec(format!("invalid img2img base64: {err}")))?;
        let key_hex = hmac_sha256_hex(cache_key, img_b64.as_bytes());
        params.insert("image_cache_secret_key".into(), json!(key_hex));
        params.insert("image".into(), json!("image"));
        parts.push(("image".to_string(), img_bytes, "image/png"));
    }

    let mut cached = Vec::with_capacity(refs.len());
    for (idx, val) in refs.iter().enumerate() {
        let encoded = val.as_str().ok_or_else(|| {
            UibeniError::Codec(format!("director_reference_images[{idx}] must be a string"))
        })?;
        let png_bytes = B64
            .decode(encoded.as_bytes())
            .map_err(|err| UibeniError::Codec(format!("invalid reference[{idx}] base64: {err}")))?;
        let part_name = format!("director_ref_{idx}");
        let key_hex = hmac_sha256_hex(cache_key, encoded.as_bytes());
        cached.push(json!({
            "cache_secret_key": key_hex,
            "data": part_name,
        }));
        parts.push((part_name, png_bytes, "image/png"));
    }
    params.insert("director_reference_images_cached".into(), json!(cached));

    let req_bytes = serde_json::to_vec(&req)?;
    parts.push(("request".to_string(), req_bytes, "application/json"));

    let boundary = format!("----uibeni-nai-{}", Uuid::new_v4().simple());
    let mut body = Vec::new();
    for (name, data, content_type) in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"blob\"\r\n")
                .as_bytes(),
        );
        body.extend_from_slice(format!("Content-Type: {content_type}\r\n\r\n").as_bytes());
        body.extend_from_slice(&data);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok((boundary, body))
}

pub fn encode_image_as_png(bytes: &[u8]) -> Result<Vec<u8>> {
    if detect_image_ext(bytes) == Some("png")
        && ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png)
            .into_dimensions()
            .is_ok()
    {
        return Ok(bytes.to_vec());
    }
    let img = image::load_from_memory(bytes)
        .map_err(|err| UibeniError::Codec(format!("failed to decode img2img source: {err}")))?;
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png)
        .map_err(|err| UibeniError::Codec(format!("failed to encode img2img PNG: {err}")))?;
    Ok(out.into_inner())
}

pub fn build_novelai_request<B: AsRef<[u8]>>(
    spec: &ResolvedNovelAiSpec,
    seed: u64,
    normalized_reference_pngs: &[B],
    img2img_png: Option<&[u8]>,
) -> Value {
    let medium_effort = novelai_is_medium_effort(&spec.model, spec.effort.as_deref());
    let effective_model = novelai_effective_model(&spec.model, spec.effort.as_deref());
    let is_v5_ref = novelai_is_v5_precise_reference_model(&effective_model);
    let use_coords =
        !spec.characters.is_empty() && spec.characters.iter().any(|c| c.position.is_some());
    let mut params = serde_json::Map::new();
    params.insert(
        "params_version".into(),
        json!(if medium_effort { 4 } else { 3 }),
    );
    params.insert("width".into(), json!(spec.width));
    params.insert("height".into(), json!(spec.height));
    params.insert("scale".into(), json!(spec.scale));
    params.insert(
        "sampler".into(),
        json!(if medium_effort {
            "k_euler_ancestral"
        } else {
            spec.sampler.as_str()
        }),
    );
    params.insert(
        "steps".into(),
        json!(if medium_effort { 14 } else { spec.steps }),
    );
    params.insert("seed".into(), json!(seed));
    params.insert("extra_noise_seed".into(), json!(seed));
    params.insert("n_samples".into(), json!(1));
    params.insert("noise_schedule".into(), json!(spec.noise_schedule));
    params.insert("dynamic_thresholding".into(), json!(false));
    params.insert("controlnet_strength".into(), json!(1));
    params.insert("legacy".into(), json!(false));
    params.insert("add_original_image".into(), json!(false));
    params.insert("prefer_brownian".into(), json!(true));
    params.insert("deliberate_euler_ancestral_bug".into(), json!(false));
    params.insert(
        "negative_prompt".into(),
        json!(if medium_effort {
            ""
        } else {
            spec.negative_prompt.as_str()
        }),
    );
    params.insert(
        "v4_prompt".into(),
        json!({
            "caption": {
                "base_caption": spec.base_caption,
                "char_captions": build_char_captions(&effective_model, &spec.characters, false, use_coords, false),
            },
            "use_coords": use_coords,
            "use_order": true,
        }),
    );
    params.insert(
        "v4_negative_prompt".into(),
        json!({
            "caption": {
                "base_caption": if medium_effort { "" } else { spec.negative_prompt.as_str() },
                "char_captions": build_char_captions(&effective_model, &spec.characters, true, use_coords, medium_effort),
            },
            "legacy_uc": false,
        }),
    );

    if medium_effort {
        params.insert("ucPreset".into(), json!(0));
        params.insert("ucPresetId".into(), json!("heavy"));
        params.insert("qualityPresetId".into(), json!("standard"));
        params.insert("tag_hint_qt".into(), json!(1));
        params.insert("tag_hint_uc_preset".into(), json!(2));
        params.insert("normalize_reference_strength_multiple".into(), json!(true));
        params.insert("straight_alpha".into(), json!(true));
        params.insert("image_format".into(), json!("png"));
        params.insert("inpaintImg2ImgStrength".into(), json!(1));
    } else {
        params.insert("ucPreset".into(), json!(spec.uc_preset));
        params.insert("qualityToggle".into(), json!(spec.quality_toggle));
        params.insert("cfg_rescale".into(), json!(spec.cfg_rescale));
        if spec.variety_plus && !(!normalized_reference_pngs.is_empty() && !is_v5_ref) {
            params.insert(
                "skip_cfg_above_sigma".into(),
                json!(novelai_variety_sigma(spec.width, spec.height)),
            );
        }
    }

    let action = if let (Some(i2i_spec), Some(png_bytes)) = (&spec.img2img, img2img_png) {
        params.insert("image".into(), json!(B64.encode(png_bytes)));
        params.insert("strength".into(), json!(i2i_spec.strength));
        params.insert("noise".into(), json!(i2i_spec.noise));
        "img2img"
    } else {
        "generate"
    };

    if !normalized_reference_pngs.is_empty() {
        let images_b64: Vec<String> = normalized_reference_pngs
            .iter()
            .map(|b| B64.encode(b))
            .collect();
        let descs: Vec<Value> = spec
            .references
            .iter()
            .take(normalized_reference_pngs.len())
            .map(|r| {
                json!({
                    "caption": {
                        "base_caption": r.description,
                        "char_captions": [],
                    },
                    "legacy_uc": false,
                })
            })
            .collect();
        let info_extracted: Vec<f64> = spec
            .references
            .iter()
            .take(normalized_reference_pngs.len())
            .map(|r| {
                if is_v5_ref {
                    1.0
                } else {
                    r.information_extracted
                }
            })
            .collect();
        let strengths: Vec<f64> = spec
            .references
            .iter()
            .take(normalized_reference_pngs.len())
            .map(|r| r.strength)
            .collect();
        let secondary: Vec<f64> = spec
            .references
            .iter()
            .take(normalized_reference_pngs.len())
            .map(|r| if is_v5_ref { 0.0 } else { r.secondary_strength })
            .collect();

        params.insert("director_reference_images".into(), json!(images_b64));
        params.insert("director_reference_descriptions".into(), json!(descs));
        params.insert(
            "director_reference_information_extracted".into(),
            json!(info_extracted),
        );
        params.insert(
            "director_reference_strength_values".into(),
            json!(strengths),
        );
        params.insert(
            "director_reference_secondary_strength_values".into(),
            json!(secondary),
        );
        if !is_v5_ref {
            params.insert("inpaintImg2ImgStrength".into(), json!(1));
            params.insert("normalize_reference_strength_multiple".into(), json!(true));
        }
    }

    for (k, v) in &spec.extra_params {
        if v.is_null() {
            params.remove(k);
        } else {
            params.insert(k.clone(), v.clone());
        }
    }

    json!({
        "input": spec.base_caption,
        "model": effective_model,
        "action": action,
        "parameters": Value::Object(params),
    })
}

pub fn detect_image_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("png");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("jpg");
    }
    None
}

pub fn unpack_novelai_image_response(bytes: &[u8]) -> Result<NovelAiImageOutput> {
    if let Some(ext) = detect_image_ext(bytes) {
        let img = image::load_from_memory(bytes).map_err(|err| UibeniError::Backend {
            backend: "novelai",
            code: "NOVELAI_IMAGE_INVALID".to_string(),
            message: err.to_string(),
            uncertain: false,
        })?;
        let (width, height) = img.dimensions();
        return Ok(NovelAiImageOutput {
            bytes: bytes.to_vec(),
            ext: ext.to_string(),
            width,
            height,
            decoded: img,
        });
    }

    let cursor = Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(cursor).map_err(|err| UibeniError::Backend {
        backend: "novelai",
        code: "NOVELAI_RESPONSE_INVALID".to_string(),
        message: format!("expected image or zip archive: {err}"),
        uncertain: false,
    })?;

    let mut names: Vec<String> = (0..archive.len())
        .filter_map(|idx| archive.by_index(idx).ok().map(|f| f.name().to_string()))
        .filter(|name| {
            let lower = name.to_ascii_lowercase();
            lower.ends_with(".png")
                || lower.ends_with(".webp")
                || lower.ends_with(".jpg")
                || lower.ends_with(".jpeg")
        })
        .collect();
    names.sort();

    for name in names {
        let entry = archive.by_name(&name).map_err(|err| UibeniError::Backend {
            backend: "novelai",
            code: "NOVELAI_RESPONSE_INVALID".to_string(),
            message: err.to_string(),
            uncertain: false,
        })?;
        let mut image_bytes = Vec::new();
        entry
            .take(MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut image_bytes)?;
        if image_bytes.len() as u64 > MAX_RESPONSE_BYTES {
            return Err(UibeniError::Backend {
                backend: "novelai",
                code: "NOVELAI_RESPONSE_INVALID".to_string(),
                message: format!(
                    "decompressed ZIP entry '{name}' exceeds {MAX_RESPONSE_BYTES} byte safety limit"
                ),
                uncertain: false,
            });
        }
        if let Some(ext) = detect_image_ext(&image_bytes) {
            if let Ok(img) = image::load_from_memory(&image_bytes) {
                let (width, height) = img.dimensions();
                return Ok(NovelAiImageOutput {
                    bytes: image_bytes,
                    ext: ext.to_string(),
                    width,
                    height,
                    decoded: img,
                });
            }
        }
    }

    Err(UibeniError::Backend {
        backend: "novelai",
        code: "NOVELAI_IMAGE_INVALID".to_string(),
        message: "zip archive contained no valid image".to_string(),
        uncertain: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn make_png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, Rgba([120, 180, 220, 255]));
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn normalizes_reference_images_to_official_novelai_canvases() {
        let portrait = normalize_nai_reference_canvas(&make_png(400, 600)).unwrap();
        assert_eq!(
            image::load_from_memory(&portrait).unwrap().dimensions(),
            (1024, 1536)
        );

        let landscape = normalize_nai_reference_canvas(&make_png(800, 500)).unwrap();
        assert_eq!(
            image::load_from_memory(&landscape).unwrap().dimensions(),
            (1536, 1024)
        );

        let square = normalize_nai_reference_canvas(&make_png(512, 512)).unwrap();
        assert_eq!(
            image::load_from_memory(&square).unwrap().dimensions(),
            (1472, 1472)
        );

        let png = make_png(32, 32);
        let passthrough = encode_image_as_png(&png).unwrap();
        assert_eq!(passthrough, png);
    }

    #[test]
    fn normalizes_v5_reference_images_to_buckets_with_center_crop_and_alpha() {
        for ((w, h), expected) in [
            ((32, 64), (704, 1408)),
            ((64, 32), (1408, 704)),
            ((48, 48), (1024, 1024)),
            ((64, 1), (4096, 256)),
        ] {
            let rgba = image::RgbaImage::from_pixel(w, h, Rgba([255, 0, 0, 64]));
            let mut raw = Cursor::new(Vec::new());
            DynamicImage::ImageRgba8(rgba)
                .write_to(&mut raw, ImageFormat::Png)
                .unwrap();
            let normalized = normalize_nai_v5_reference_canvas(&raw.into_inner()).unwrap();
            let decoded = image::load_from_memory(&normalized).unwrap();
            assert_eq!(decoded.dimensions(), expected);
            assert!(decoded.color().has_alpha());
            assert_eq!(decoded.to_rgba8().get_pixel(0, 0).0, [255, 0, 0, 64]);
        }

        let mut strip = image::RgbImage::from_pixel(64, 1, Rgb([255, 0, 0]));
        for x in 20..44 {
            strip.put_pixel(x, 0, Rgb([0, 0, 255]));
        }
        let mut strip_raw = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(strip)
            .write_to(&mut strip_raw, ImageFormat::Png)
            .unwrap();
        let cropped = normalize_nai_v5_reference_canvas(&strip_raw.into_inner()).unwrap();
        let decoded = image::load_from_memory(&cropped).unwrap();
        assert_eq!(decoded.dimensions(), (4096, 256));
        let rgb = decoded.to_rgb8();
        assert_eq!(rgb.get_pixel(0, 0).0, [0, 0, 255]);
        assert_eq!(rgb.get_pixel(4095, 0).0, [0, 0, 255]);
    }

    #[test]
    fn crops_reference_before_bucket_normalization_for_v5_and_v45() {
        let mut img = image::RgbImage::from_pixel(100, 100, Rgb([255, 0, 0]));
        for y in 0..100 {
            for x in 50..100 {
                img.put_pixel(x, y, Rgb([0, 200, 80]));
            }
        }
        let mut raw = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_to(&mut raw, ImageFormat::Png)
            .unwrap();
        let bytes = raw.into_inner();
        let right_half = CropRect {
            x: 0.5,
            y: 0.0,
            w: 0.5,
            h: 1.0,
        };

        let v5_out = normalize_nai_reference_canvas_for_model_with_crop(
            "nai-diffusion-5-full",
            &bytes,
            Some(&right_half),
        )
        .unwrap();
        let v5_dec = image::load_from_memory(&v5_out).unwrap();
        assert_eq!(v5_dec.dimensions(), (704, 1408));
        assert_eq!(v5_dec.to_rgb8().get_pixel(352, 704).0, [0, 200, 80]);

        let v45_out = normalize_nai_reference_canvas_for_model_with_crop(
            "nai-diffusion-4-5-full",
            &bytes,
            Some(&right_half),
        )
        .unwrap();
        let v45_dec = image::load_from_memory(&v45_out).unwrap();
        assert_eq!(v45_dec.dimensions(), (1024, 1536));
        assert_eq!(v45_dec.to_rgb8().get_pixel(512, 768).0, [0, 200, 80]);
    }

    #[test]
    fn hmac_sha256_matches_known_vector_and_builds_v5_multipart() {
        let key = [0x0bu8; 32];
        let digest = hmac_sha256_hex(&key, b"Hi There");
        assert_eq!(
            digest,
            "198a607eb44bfbc69903a0f1cf2bbdc5ba0aa3f3d9ae3c1c7a3b1696a0b68cf7"
        );

        let ref_png = make_png(16, 16);
        let ref_b64 = B64.encode(&ref_png);
        let img_png = make_png(8, 8);
        let img_b64 = B64.encode(&img_png);
        let payload = json!({
            "input": "1girl",
            "model": "nai-diffusion-5-full",
            "action": "img2img",
            "parameters": {
                "image": img_b64,
                "director_reference_images": [ref_b64],
                "director_reference_descriptions": [{
                    "caption": { "base_caption": "costume", "char_captions": [] },
                    "legacy_uc": false
                }],
                "director_reference_strength_values": [2.0],
                "director_reference_secondary_strength_values": [0.0],
                "director_reference_information_extracted": [1.0]
            }
        });
        assert!(uses_v5_reference_multipart(&payload));
        let (boundary, body) = build_v5_reference_multipart_body(&payload, &key).unwrap();
        let body_lossy = String::from_utf8_lossy(&body);
        assert!(body_lossy.contains(&format!("--{boundary}\r\n")));
        assert!(body_lossy.contains("name=\"image\"; filename=\"blob\""));
        assert!(body_lossy.contains("name=\"director_ref_0\"; filename=\"blob\""));
        assert!(body_lossy.contains("name=\"request\"; filename=\"blob\""));
        assert!(body_lossy.contains("\"director_reference_images_cached\""));
        assert!(body_lossy.contains("\"image_cache_secret_key\""));
        assert!(!body_lossy.contains("\"director_reference_images\":"));
    }

    #[test]
    fn parses_subscription_payload() {
        let parsed = parse_subscription_json(&json!({
            "tier": 3,
            "active": true,
            "trainingStepsLeft": {
                "fixedTrainingStepsLeft": 10000,
                "purchasedTrainingSteps": 250
            },
            "usage": {
                "percent": 12.5,
                "isNegative": false,
                "timeUntilNextPercent": 420
            }
        }))
        .unwrap();
        assert_eq!(parsed.tier.as_deref(), Some("Opus"));
        assert!(parsed.active);
        assert_eq!(
            parsed.anlas,
            Some(NovelAiAnlasBalance {
                subscription: 10000,
                purchased: 250
            })
        );
        assert_eq!(
            parsed.usage,
            Some(NovelAiV5Usage {
                percent: 12.5,
                seconds_until_next_percent: 420
            })
        );
    }

    #[test]
    fn builds_v5_defaults_variety_plus_mixed_coords_and_medium_effort_requests() {
        use crate::{
            manifest::SlotRole,
            planner::ResolvedSlot,
            profile::{parse_profile_str, resolve_novelai_spec, RenderProfile},
        };
        use std::collections::BTreeMap;

        let slot = ResolvedSlot {
            id: "Test_Cut".into(),
            role: SlotRole::Inline,
            profile: None,
            group: None,
            target: None,
            export: true,
            output_rel_path: "assets/other/image/Test_Cut.webp".into(),
            export_format: None,
            max_dimension: None,
            when_to_use: None,
            seed: None,
            params: None,
            axis_values: BTreeMap::new(),
            vars: BTreeMap::new(),
            depends_on: vec![],
            depth: 0,
            is_anchor: false,
            selection: crate::manifest::SelectionState::Empty,
            candidate_count: 0,
            estimated_anlas: 0,
        };

        // 1. Minimal profile inherits V5 defaults
        let RenderProfile::Novelai(minimal) = parse_profile_str(
            r#"
backend: novelai
base_caption: "1girl, cafe"
"#,
        )
        .unwrap() else {
            panic!("expected novelai");
        };
        assert_eq!(minimal.model, "nai-diffusion-5-full");
        assert!((minimal.scale - 5.2).abs() < 1e-6);
        assert!((minimal.cfg_rescale - 0.3).abs() < 1e-6);
        assert!(minimal.quality_toggle);
        assert_eq!(minimal.uc_preset, 0);
        assert!(!minimal.variety_plus);

        // 2. High Effort V5 with Variety+, mixed fixed/auto coords, custom quality_toggle & uc_preset
        let RenderProfile::Novelai(high) = parse_profile_str(
            r#"
backend: novelai
width: 1024
height: 1024
cfg_rescale: 0.4
quality_toggle: false
uc_preset: 2
variety_plus: true
base_caption: "2girls, library"
negative_prompt: "lowres"
characters:
  - prompt: "girl, mira"
    negative_prompt: "blue hair"
    position: { x: 0.32, y: 0.5 }
  - prompt: "girl, ara"
    negative_prompt: "silver hair"
    position: auto
"#,
        )
        .unwrap() else {
            panic!("expected novelai");
        };
        let high_spec = resolve_novelai_spec(&high, &slot).unwrap();
        let high_req = build_novelai_request::<&[u8]>(&high_spec, 42, &[], None);
        assert_eq!(high_req["model"], json!("nai-diffusion-5-full"));
        let hp = &high_req["parameters"];
        assert_eq!(hp["params_version"], json!(3));
        assert_eq!(hp["extra_noise_seed"], json!(42));
        assert_eq!(hp["cfg_rescale"], json!(0.4));
        assert_eq!(hp["qualityToggle"], json!(false));
        assert_eq!(hp["ucPreset"], json!(2));
        assert_eq!(hp["skip_cfg_above_sigma"], json!(59.04722600415217));
        assert_eq!(hp["v4_prompt"]["use_coords"], json!(true));
        assert_eq!(
            hp["v4_prompt"]["caption"]["char_captions"][0]["centers"][0],
            json!({ "x": 0.32, "y": 0.5 })
        );
        assert_eq!(
            hp["v4_prompt"]["caption"]["char_captions"][1]["centers"][0],
            json!({ "x": 0.0, "y": 0.0 })
        );

        // 3. Medium Effort V5 routes to nai-diffusion-5-full-medium with params_version 4 & 14 steps
        let RenderProfile::Novelai(medium) = parse_profile_str(
            r#"
backend: novelai
model: nai-diffusion-5-full
effort: medium
variety_plus: true
base_caption: "1girl, park"
negative_prompt: "lowres"
characters:
  - prompt: "girl, mira"
    negative_prompt: "blurry"
"#,
        )
        .unwrap() else {
            panic!("expected novelai");
        };
        let med_spec = resolve_novelai_spec(&medium, &slot).unwrap();
        let med_req = build_novelai_request::<&[u8]>(&med_spec, 99, &[], None);
        assert_eq!(med_req["model"], json!("nai-diffusion-5-full-medium"));
        let mp = &med_req["parameters"];
        assert_eq!(mp["params_version"], json!(4));
        assert_eq!(mp["steps"], json!(14));
        assert_eq!(mp["sampler"], json!("k_euler_ancestral"));
        assert_eq!(mp["ucPresetId"], json!("heavy"));
        assert_eq!(mp["qualityPresetId"], json!("standard"));
        assert_eq!(mp["negative_prompt"], json!(""));
        assert_eq!(
            mp["v4_negative_prompt"]["caption"]["base_caption"],
            json!("")
        );
        assert_eq!(
            mp["v4_negative_prompt"]["caption"]["char_captions"][0]["char_caption"],
            json!("")
        );
        assert!(mp.get("skip_cfg_above_sigma").is_none());
        assert!(mp.get("cfg_rescale").is_none());

        // 3b. Medium Effort V5 with Precise Reference uses V5 captions, 5 Anlas/ref, and multipart cached format
        let RenderProfile::Novelai(medium_ref) = parse_profile_str(
            r#"
backend: novelai
model: nai-diffusion-5-full
effort: medium
base_caption: "1girl, cafe"
reference_images:
  - source: "@image(refs/hero.png)"
    description: character
    prefer_same_outfit: true
    strength: 1.4
  - source: "@image(refs/outfit.png)"
    description: outfit
    strength: 0.9
"#,
        )
        .unwrap() else {
            panic!("expected novelai");
        };
        let med_ref_spec = resolve_novelai_spec(&medium_ref, &slot).unwrap();
        assert_eq!(med_ref_spec.estimated_anlas, 10);
        let ref_a = make_png(16, 16);
        let ref_b = make_png(16, 16);
        let med_ref_req = build_novelai_request(
            &med_ref_spec,
            101,
            &[ref_a.as_slice(), ref_b.as_slice()],
            None,
        );
        assert_eq!(med_ref_req["model"], json!("nai-diffusion-5-full-medium"));
        assert!(uses_v5_reference_multipart(&med_ref_req));
        assert_eq!(
            med_ref_req["parameters"]["director_reference_descriptions"][0]["caption"]
                ["base_caption"],
            json!("character_mainoutfit")
        );
        assert_eq!(
            med_ref_req["parameters"]["director_reference_descriptions"][1]["caption"]
                ["base_caption"],
            json!("costume")
        );
        assert_eq!(
            med_ref_req["parameters"]["director_reference_strength_values"],
            json!([1.4, 0.9])
        );
        assert_eq!(
            med_ref_req["parameters"]["director_reference_secondary_strength_values"],
            json!([0.0, 0.0])
        );

        // 4. Accepts V4.5/V5 uc_preset 3/4, and rejects out-of-range uc_preset, medium effort on V4.5, and unknown position strings
        assert!(parse_profile_str("backend: novelai\nbase_caption: x\nuc_preset: 3\n").is_ok());
        assert!(parse_profile_str("backend: novelai\nbase_caption: x\nuc_preset: 4\n").is_ok());
        assert!(parse_profile_str("backend: novelai\nbase_caption: x\nuc_preset: 11\n").is_err());
        assert!(parse_profile_str(
            "backend: novelai\nmodel: nai-diffusion-4-5-full\neffort: medium\nbase_caption: x\n"
        )
        .is_err());
        assert!(
            parse_profile_str(
                "backend: novelai\nbase_caption: x\ncharacters:\n  - prompt: girl\n    position: left\n"
            )
            .is_err()
        );

        // 5. Open extra_params pass-through and V6+ continuous center snapping
        let RenderProfile::Novelai(v6_prof) = parse_profile_str(
            r#"
backend: novelai
model: nai-diffusion-6-full
base_caption: "1girl"
extra_params:
  dynamic_thresholding: true
  future_v6_knob: "experimental"
  prefer_brownian: null
characters:
  - prompt: "heroine"
    position: { x: 0.37, y: 0.64 }
"#,
        )
        .unwrap() else {
            panic!("expected novelai");
        };
        let v6_spec = resolve_novelai_spec(&v6_prof, &slot).unwrap();
        let v6_req = build_novelai_request::<&[u8]>(&v6_spec, 42, &[], None);
        assert_eq!(v6_req["model"], json!("nai-diffusion-6-full"));
        let vp = &v6_req["parameters"];
        assert_eq!(vp["dynamic_thresholding"], json!(true));
        assert_eq!(vp["future_v6_knob"], json!("experimental"));
        assert!(vp.get("prefer_brownian").is_none());
        assert_eq!(
            vp["v4_prompt"]["caption"]["char_captions"][0]["centers"][0],
            json!({ "x": 0.37, "y": 0.64 })
        );
    }
}
