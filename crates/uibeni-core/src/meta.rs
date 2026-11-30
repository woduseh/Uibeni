use crate::{
    error::{Result, UibeniError},
    profile::{Position2D, NOVELAI_SAMPLERS},
};
use flate2::read::{GzDecoder, ZlibDecoder};
use image::GenericImageView;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
};

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const STEALTH_PNGCOMP_MAGIC: &[u8; 15] = b"stealth_pngcomp";
const STEALTH_PNGINFO_MAGIC: &[u8; 15] = b"stealth_pnginfo";
const MAX_DECOMPRESSED_META_BYTES: u64 = 8 * 1024 * 1024;
const MAX_IMAGE_FILE_BYTES: u64 = 128 * 1024 * 1024;

const NOVELAI_NOISE_SCHEDULES: &[&str] = &["karras", "native", "exponential", "polyexponential"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedCharacterCaption {
    pub prompt: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub negative_prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position2D>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageMetadataReport {
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    pub source_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub software: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inferred_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative_prompt: Option<String>,
    #[serde(default)]
    pub characters: Vec<ExtractedCharacterCaption>,
    #[serde(default)]
    pub artist_tags: Vec<String>,
    #[serde(default)]
    pub style_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfg_rescale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampler: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise_schedule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_toggle: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uc_preset: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variety_plus: Option<bool>,
    #[serde(default)]
    pub raw_keys: Vec<String>,
}

pub fn inspect_image_metadata_path(path: &Path) -> Result<ImageMetadataReport> {
    let meta = fs::metadata(path).map_err(|err| {
        UibeniError::Codec(format!(
            "failed to read image '{}': {err}",
            path.display()
        ))
    })?;
    if meta.len() > MAX_IMAGE_FILE_BYTES {
        return Err(UibeniError::Codec(format!(
            "image '{}' exceeds {} MiB metadata inspection limit",
            path.display(),
            MAX_IMAGE_FILE_BYTES / (1024 * 1024)
        )));
    }
    let bytes = fs::read(path)?;
    inspect_image_metadata_bytes(&bytes)
}

pub fn inspect_image_metadata_bytes(bytes: &[u8]) -> Result<ImageMetadataReport> {
    let format = detect_format(bytes).to_string();
    let decoded = image::load_from_memory(bytes).ok();
    let (img_w, img_h) = decoded
        .as_ref()
        .map(|d| {
            let (w, h) = d.dimensions();
            (Some(w), Some(h))
        })
        .unwrap_or((None, None));

    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    let mut source_kind = "none".to_string();

    if format == "png" {
        let png_fields = parse_png_text_chunks(bytes);
        if !png_fields.is_empty() {
            fields.extend(png_fields);
            source_kind = "png_chunks".to_string();
        }
    }

    if !has_prompt_fields(&fields) {
        if let Some(user_comment) = extract_exif_user_comment(bytes) {
            if let Some(parsed_map) = parse_json_string_map(&user_comment) {
                fields.extend(parsed_map);
            } else {
                fields.insert("UserComment".to_string(), user_comment);
            }
            if source_kind == "none" {
                source_kind = "exif_user_comment".to_string();
            }
        }
    }

    if !has_prompt_fields(&fields) && (format == "png" || format == "webp") {
        if let Some(ref img) = decoded {
            if img.color().has_alpha() {
                if let Some((stealth_kind, stealth_fields)) = decode_stealth_alpha(&img.to_rgba8())
                {
                    fields.extend(stealth_fields);
                    source_kind = stealth_kind.to_string();
                }
            }
        }
    }

    let raw_keys: Vec<String> = fields.keys().cloned().collect();
    let report = interpret_fields(format, img_w, img_h, source_kind, raw_keys, &fields);
    Ok(report)
}

fn detect_format(bytes: &[u8]) -> &'static str {
    if bytes.len() >= 8 && bytes[..8] == PNG_SIGNATURE {
        "png"
    } else if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        "jpeg"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else {
        "unknown"
    }
}

fn has_prompt_fields(fields: &BTreeMap<String, String>) -> bool {
    fields.keys().any(|k| {
        matches!(
            k.to_ascii_lowercase().as_str(),
            "comment" | "description" | "prompt" | "parameters" | "usercomment"
        )
    })
}

fn read_limited<R: Read>(reader: R, max_bytes: u64) -> Option<Vec<u8>> {
    let mut limited = reader.take(max_bytes + 1);
    let mut buf = Vec::new();
    limited.read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    Some(buf)
}

fn inflate_zlib(data: &[u8]) -> Option<Vec<u8>> {
    read_limited(ZlibDecoder::new(data), MAX_DECOMPRESSED_META_BYTES)
}

fn inflate_gzip(data: &[u8]) -> Option<Vec<u8>> {
    read_limited(GzDecoder::new(data), MAX_DECOMPRESSED_META_BYTES)
}

fn decode_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

struct PngChunk<'a> {
    chunk_type: [u8; 4],
    data: &'a [u8],
}

fn iter_png_chunks(bytes: &[u8]) -> Vec<PngChunk<'_>> {
    if bytes.len() < 8 || bytes[..8] != PNG_SIGNATURE {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut pos = 8usize;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let chunk_type = [
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ];
        let data_start = pos + 8;
        let Some(data_end) = data_start.checked_add(len) else {
            break;
        };
        if data_end + 4 > bytes.len() {
            break;
        }
        out.push(PngChunk {
            chunk_type,
            data: &bytes[data_start..data_end],
        });
        pos = data_end + 4;
        if chunk_type == *b"IEND" {
            break;
        }
    }
    out
}

fn parse_png_text_chunks(bytes: &[u8]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for chunk in iter_png_chunks(bytes) {
        match &chunk.chunk_type {
            b"tEXt" => {
                if let Some(nul) = chunk.data.iter().position(|&b| b == 0) {
                    if nul > 0 {
                        let key = decode_latin1(&chunk.data[..nul]).trim().to_string();
                        if !key.is_empty() {
                            let text_bytes = &chunk.data[nul + 1..];
                            let value = String::from_utf8(text_bytes.to_vec())
                                .unwrap_or_else(|_| decode_latin1(text_bytes));
                            out.insert(key, value);
                        }
                    }
                }
            }
            b"zTXt" => {
                if let Some(nul) = chunk.data.iter().position(|&b| b == 0) {
                    if nul > 0 && nul + 2 <= chunk.data.len() && chunk.data[nul + 1] == 0 {
                        let key = decode_latin1(&chunk.data[..nul]).trim().to_string();
                        if !key.is_empty() {
                            if let Some(inflated) = inflate_zlib(&chunk.data[nul + 2..]) {
                                let value = String::from_utf8(inflated.clone())
                                    .unwrap_or_else(|_| decode_latin1(&inflated));
                                out.insert(key, value);
                            }
                        }
                    }
                }
            }
            b"iTXt" => {
                if let Some(nul) = chunk.data.iter().position(|&b| b == 0) {
                    if nul > 0 && nul + 3 <= chunk.data.len() {
                        let key = String::from_utf8_lossy(&chunk.data[..nul])
                            .trim()
                            .to_string();
                        let compressed = chunk.data[nul + 1] == 1;
                        let method = chunk.data[nul + 2];
                        let mut cursor = nul + 3;
                        if let Some(lang_end) =
                            chunk.data[cursor..].iter().position(|&b| b == 0)
                        {
                            cursor += lang_end + 1;
                            if let Some(tkey_end) =
                                chunk.data[cursor..].iter().position(|&b| b == 0)
                            {
                                cursor += tkey_end + 1;
                                let payload = &chunk.data[cursor..];
                                let text_bytes = if compressed {
                                    if method != 0 {
                                        continue;
                                    }
                                    match inflate_zlib(payload) {
                                        Some(v) => v,
                                        None => continue,
                                    }
                                } else {
                                    payload.to_vec()
                                };
                                if !key.is_empty() && !text_bytes.is_empty() {
                                    out.insert(
                                        key,
                                        String::from_utf8_lossy(&text_bytes).into_owned(),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn find_exif_tiff_slice(bytes: &[u8]) -> Option<&[u8]> {
    match detect_format(bytes) {
        "png" => iter_png_chunks(bytes)
            .into_iter()
            .find(|c| c.chunk_type == *b"eXIf")
            .map(|c| c.data.strip_prefix(b"Exif\0\0").unwrap_or(c.data)),
        "jpeg" => {
            let mut pos = 2usize;
            while pos + 4 <= bytes.len() && bytes[pos] == 0xff {
                let marker = bytes[pos + 1];
                if marker == 0xd9 || marker == 0xda {
                    break;
                }
                let seg_len = u16::from_be_bytes([bytes[pos + 2], bytes[pos + 3]]) as usize;
                if seg_len < 2 || pos + 2 + seg_len > bytes.len() {
                    break;
                }
                if marker == 0xe1 {
                    let payload = &bytes[pos + 4..pos + 2 + seg_len];
                    if let Some(tiff) = payload.strip_prefix(b"Exif\0\0") {
                        return Some(tiff);
                    }
                }
                pos += 2 + seg_len;
            }
            None
        }
        "webp" => {
            let mut pos = 12usize;
            while pos + 8 <= bytes.len() {
                let fourcc = &bytes[pos..pos + 4];
                let len = u32::from_le_bytes([
                    bytes[pos + 4],
                    bytes[pos + 5],
                    bytes[pos + 6],
                    bytes[pos + 7],
                ]) as usize;
                let data_start = pos + 8;
                let Some(data_end) = data_start.checked_add(len) else {
                    break;
                };
                if data_end > bytes.len() {
                    break;
                }
                if fourcc == b"EXIF" {
                    let data = &bytes[data_start..data_end];
                    return Some(data.strip_prefix(b"Exif\0\0").unwrap_or(data));
                }
                pos = data_end + (len % 2);
            }
            None
        }
        _ => None,
    }
}

fn read_tiff_u16(tiff: &[u8], offset: usize, le: bool) -> Option<u16> {
    let slice: [u8; 2] = tiff.get(offset..offset + 2)?.try_into().ok()?;
    Some(if le {
        u16::from_le_bytes(slice)
    } else {
        u16::from_be_bytes(slice)
    })
}

fn read_tiff_u32(tiff: &[u8], offset: usize, le: bool) -> Option<u32> {
    let slice: [u8; 4] = tiff.get(offset..offset + 4)?.try_into().ok()?;
    Some(if le {
        u32::from_le_bytes(slice)
    } else {
        u32::from_be_bytes(slice)
    })
}

fn find_ifd_tag_offset(tiff: &[u8], ifd_offset: usize, target_tag: u16, le: bool) -> Option<usize> {
    let count = usize::from(read_tiff_u16(tiff, ifd_offset, le)?);
    for idx in 0..count {
        let entry = ifd_offset + 2 + idx * 12;
        if entry + 12 > tiff.len() {
            break;
        }
        if read_tiff_u16(tiff, entry, le)? == target_tag {
            return Some(entry);
        }
    }
    None
}

fn extract_exif_user_comment(bytes: &[u8]) -> Option<String> {
    let tiff = find_exif_tiff_slice(bytes)?;
    if tiff.len() < 8 {
        return None;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    if read_tiff_u16(tiff, 2, le)? != 42 {
        return None;
    }
    let ifd0 = read_tiff_u32(tiff, 4, le)? as usize;
    let user_comment_entry = find_ifd_tag_offset(tiff, ifd0, 0x8769, le)
        .and_then(|exif_ptr_entry| {
            let field_type = read_tiff_u16(tiff, exif_ptr_entry + 2, le)?;
            let exif_ifd = if field_type == 3 {
                usize::from(read_tiff_u16(tiff, exif_ptr_entry + 8, le)?)
            } else {
                read_tiff_u32(tiff, exif_ptr_entry + 8, le)? as usize
            };
            find_ifd_tag_offset(tiff, exif_ifd, 0x9286, le)
        })
        .or_else(|| find_ifd_tag_offset(tiff, ifd0, 0x9286, le))?;

    let field_type = read_tiff_u16(tiff, user_comment_entry + 2, le)?;
    let count = read_tiff_u32(tiff, user_comment_entry + 4, le)? as usize;
    let unit_size = match field_type {
        1 | 2 | 6 | 7 => 1usize,
        3 | 8 => 2,
        4 | 9 => 4,
        5 | 10 => 8,
        _ => 1,
    };
    let byte_len = count.checked_mul(unit_size)?;
    let data = if byte_len <= 4 {
        tiff.get(user_comment_entry + 8..user_comment_entry + 8 + byte_len)?
    } else {
        let val_offset = read_tiff_u32(tiff, user_comment_entry + 8, le)? as usize;
        tiff.get(val_offset..val_offset.checked_add(byte_len)?)?
    };
    if data.is_empty() {
        return None;
    }
    let decoded = if let Some(rest) = data.strip_prefix(b"UNICODE\0") {
        let mut units = Vec::with_capacity(rest.len() / 2);
        for &pair in rest.as_chunks::<2>().0 {
            let code = if le {
                u16::from_le_bytes(pair)
            } else {
                u16::from_be_bytes(pair)
            };
            if code != 0 {
                units.push(code);
            }
        }
        String::from_utf16_lossy(&units)
    } else if let Some(rest) = data.strip_prefix(b"ASCII\0\0\0") {
        String::from_utf8_lossy(rest).into_owned()
    } else {
        String::from_utf8_lossy(data).into_owned()
    };
    let trimmed = decoded.trim_matches('\0').trim().to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

// NovelAI embeds metadata in the alpha channel LSBs using column-major (x, y) scan:
// 15-byte magic ("stealth_pngcomp" | "stealth_pnginfo"), 4-byte BE bit length, then payload.
fn decode_stealth_alpha(rgba: &image::RgbaImage) -> Option<(&'static str, BTreeMap<String, String>)> {
    let (width, height) = rgba.dimensions();
    let total_pixels = usize::try_from(width).ok()?.checked_mul(usize::try_from(height).ok()?)?;
    let total_bytes = total_pixels / 8;
    if total_bytes < 19 {
        return None;
    }

    let raw = rgba.as_raw();
    let w = width as usize;
    let h = height as usize;
    let read_byte = |byte_idx: usize| -> u8 {
        let mut acc = 0u8;
        let base_bit = byte_idx * 8;
        for bit in 0..8 {
            let c = base_bit + bit;
            let x = c / h;
            let y = c % h;
            let alpha = raw[(y * w + x) * 4 + 3];
            acc = (acc << 1) | (alpha & 1);
        }
        acc
    };

    let mut magic = [0u8; 15];
    for (idx, slot) in magic.iter_mut().enumerate() {
        *slot = read_byte(idx);
    }
    let kind = if &magic == STEALTH_PNGCOMP_MAGIC {
        "stealth_pngcomp"
    } else if &magic == STEALTH_PNGINFO_MAGIC {
        "stealth_pnginfo"
    } else {
        return None;
    };

    let len_bytes = [
        read_byte(15),
        read_byte(16),
        read_byte(17),
        read_byte(18),
    ];
    let bit_len = u32::from_be_bytes(len_bytes) as usize;
    let payload_len = bit_len / 8;
    if payload_len == 0
        || payload_len as u64 > MAX_DECOMPRESSED_META_BYTES
        || 19usize.checked_add(payload_len)? > total_bytes
    {
        return None;
    }

    let mut payload = Vec::with_capacity(payload_len);
    for idx in 0..payload_len {
        payload.push(read_byte(19 + idx));
    }

    let text_bytes = if kind == "stealth_pngcomp" {
        inflate_gzip(&payload)?
    } else {
        payload
    };
    let text = String::from_utf8(text_bytes).ok()?;
    let map = parse_json_string_map(&text)?;
    Some((kind, map))
}

fn parse_json_string_map(raw: &str) -> Option<BTreeMap<String, String>> {
    let val: Value = serde_json::from_str(raw.trim()).ok()?;
    let obj = val.as_object()?;
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        match v {
            Value::String(s) => {
                out.insert(k.clone(), s.clone());
            }
            Value::Object(_) | Value::Array(_) => {
                out.insert(k.clone(), v.to_string());
            }
            Value::Number(n) => {
                out.insert(k.clone(), n.to_string());
            }
            Value::Bool(b) => {
                out.insert(k.clone(), b.to_string());
            }
            Value::Null => {}
        }
    }
    (!out.is_empty()).then_some(out)
}

fn lookup_ci<'a>(fields: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn non_empty_trimmed(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn parse_comment_json(fields: &BTreeMap<String, String>) -> Option<Value> {
    for key in ["Comment", "UserComment"] {
        if let Some(raw) = lookup_ci(fields, key) {
            if let Ok(val) = serde_json::from_str::<Value>(raw.trim()) {
                if val.is_object() {
                    return Some(val);
                }
            }
        }
    }
    None
}

fn parse_v4_characters(comment: &Value) -> Vec<ExtractedCharacterCaption> {
    let pos_caps = comment
        .get("v4_prompt")
        .and_then(|v| v.get("caption"))
        .and_then(|c| c.get("char_captions"))
        .and_then(Value::as_array);
    let neg_caps = comment
        .get("v4_negative_prompt")
        .and_then(|v| v.get("caption"))
        .and_then(|c| c.get("char_captions"))
        .and_then(Value::as_array);

    let Some(pos_list) = pos_caps else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(pos_list.len());
    for (idx, item) in pos_list.iter().enumerate() {
        let prompt = item
            .get("char_caption")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if prompt.is_empty() {
            continue;
        }
        let negative_prompt = neg_caps
            .and_then(|arr| arr.get(idx))
            .and_then(|v| v.get("char_caption"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let position = item
            .get("centers")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|pt| {
                let x = pt.get("x").and_then(Value::as_f64)?;
                let y = pt.get("y").and_then(Value::as_f64)?;
                if x.is_finite()
                    && y.is_finite()
                    && (0.0..=1.0).contains(&x)
                    && (0.0..=1.0).contains(&y)
                    && !(x == 0.0 && y == 0.0)
                {
                    Some(Position2D { x, y })
                } else {
                    None
                }
            });
        out.push(ExtractedCharacterCaption {
            prompt,
            negative_prompt,
            position,
        });
    }
    out
}

pub fn infer_novelai_model(source: Option<&str>, comment: Option<&Value>) -> Option<String> {
    if let Some(src) = source {
        let lower = src.to_ascii_lowercase();
        if lower.contains("v5") || lower.contains("diffusion-5") || lower.contains("diffusion 5") {
            if lower.contains("curated") {
                return Some("nai-diffusion-5-curated".to_string());
            }
            if lower.contains("medium") {
                return Some("nai-diffusion-5-full-medium".to_string());
            }
            return Some("nai-diffusion-5-full".to_string());
        }
        if lower.contains("v4.5") || lower.contains("4-5") || lower.contains("4.5") {
            if lower.contains("curated") {
                return Some("nai-diffusion-4-5-curated".to_string());
            }
            return Some("nai-diffusion-4-5-full".to_string());
        }
        if lower.contains("v4") || lower.contains("diffusion-4") || lower.contains("diffusion 4") {
            if lower.contains("curated") {
                return Some("nai-diffusion-4-curated-preview".to_string());
            }
            return Some("nai-diffusion-4-full".to_string());
        }
        if lower.contains("v3") || lower.contains("diffusion-3") {
            return Some("nai-diffusion-3".to_string());
        }
    }
    if let Some(c) = comment {
        if c.get("v4_prompt").is_some() {
            if c.get("params_version").and_then(Value::as_u64) == Some(4) {
                return Some("nai-diffusion-5-full-medium".to_string());
            }
            return Some("nai-diffusion-5-full".to_string());
        }
    }
    None
}

pub fn split_prompt_segments(input: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut emphasis_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut brace_depth = 0usize;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' && i + 1 < chars.len() {
            i += 2;
            continue;
        }
        if ch == ':' && i + 1 < chars.len() && chars[i + 1] == ':' {
            let prefix: String = chars[start..i].iter().collect();
            let prefix_trim = prefix.trim_end();
            let looks_opening = prefix_trim
                .rsplit(|c: char| c.is_whitespace() || matches!(c, ',' | '|' | '(' | '[' | '{'))
                .next()
                .is_some_and(|tok| {
                    !tok.is_empty()
                        && tok.parse::<f64>().is_ok()
                        && (emphasis_depth == 0 || !prefix_trim.ends_with("::"))
                });
            if looks_opening {
                emphasis_depth += 1;
            } else {
                emphasis_depth = emphasis_depth.saturating_sub(1);
            }
            i += 2;
            continue;
        }
        match ch {
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '{' => brace_depth += 1,
            '}' => brace_depth = brace_depth.saturating_sub(1),
            ',' | '\n' if emphasis_depth == 0 && paren_depth == 0 && brace_depth == 0 => {
                let seg: String = chars[start..i].iter().collect();
                let trimmed = seg.trim();
                if !trimmed.is_empty() {
                    segments.push(trimmed.to_string());
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let tail: String = chars[start..].iter().collect();
    let trimmed = tail.trim();
    if !trimmed.is_empty() {
        segments.push(trimmed.to_string());
    }
    segments
}

fn is_style_marker_tag(lower_unweighted: &str) -> bool {
    if lower_unweighted.starts_with("year ")
        && lower_unweighted[5..].trim().chars().all(|c| c.is_ascii_digit())
    {
        return true;
    }
    matches!(
        lower_unweighted,
        "low complexity"
            | "medium complexity"
            | "high complexity"
            | "very high complexity"
            | "ultra complexity"
            | "very aesthetic"
            | "aesthetic"
            | "masterpiece"
            | "best quality"
            | "amazing quality"
            | "absurdres"
            | "highres"
            | "newest"
            | "no text"
            | "anime coloring"
            | "refined anime coloring"
            | "delicate colored lineart"
            | "colored lineart"
            | "cel shading"
            | "painterly"
            | "watercolor (medium)"
            | "impasto"
            | "oil painting (medium)"
    )
}

fn unwrap_emphasis(seg: &str) -> &str {
    let s = seg.trim();
    if let Some(open) = s.find("::") {
        let prefix = s[..open].trim();
        if !prefix.is_empty() && prefix.parse::<f64>().is_ok() {
            let rest = s[open + 2..].trim();
            return rest.strip_suffix("::").unwrap_or(rest).trim();
        }
    }
    s.trim_matches(|c| matches!(c, '{' | '}' | '[' | ']')).trim()
}

pub fn extract_artist_and_style_tags(prompt: &str) -> (Vec<String>, Vec<String>) {
    let mut artists = Vec::new();
    let mut styles = Vec::new();
    let mut seen_artist = BTreeSet::new();
    let mut seen_style = BTreeSet::new();

    for seg in split_prompt_segments(prompt) {
        let lower = seg.to_ascii_lowercase();
        let inner_lower = unwrap_emphasis(&lower).to_string();
        if lower.contains("artist:") {
            let key = inner_lower.clone();
            if seen_artist.insert(key) {
                artists.push(seg);
            }
        } else if is_style_marker_tag(&inner_lower) && seen_style.insert(inner_lower) {
            styles.push(seg);
        }
    }
    (artists, styles)
}

fn interpret_fields(
    format: String,
    img_w: Option<u32>,
    img_h: Option<u32>,
    source_kind: String,
    raw_keys: Vec<String>,
    fields: &BTreeMap<String, String>,
) -> ImageMetadataReport {
    let software = non_empty_trimmed(lookup_ci(fields, "Software"));
    let model_source = non_empty_trimmed(lookup_ci(fields, "Source"));
    let comment = parse_comment_json(fields);

    let is_novelai = software
        .as_deref()
        .is_some_and(|s| s.to_ascii_lowercase().contains("novelai"))
        || model_source
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("novelai"))
        || comment
            .as_ref()
            .is_some_and(|c| c.get("v4_prompt").is_some() || c.get("uc").is_some())
        || matches!(
            source_kind.as_str(),
            "stealth_pngcomp" | "stealth_pnginfo"
        );

    let is_comfy = !is_novelai
        && (lookup_ci(fields, "workflow").is_some()
            || lookup_ci(fields, "prompt")
                .is_some_and(|p| p.trim_start().starts_with('{')));

    let is_a1111 = !is_novelai && !is_comfy && lookup_ci(fields, "parameters").is_some();

    let generator = if is_novelai {
        Some("novelai".to_string())
    } else if is_comfy {
        Some("comfyui".to_string())
    } else if is_a1111 {
        Some("a1111".to_string())
    } else {
        None
    };

    if is_novelai {
        let prompt = comment
            .as_ref()
            .and_then(|c| {
                c.get("v4_prompt")
                    .and_then(|v| v.get("caption"))
                    .and_then(|cap| cap.get("base_caption"))
                    .and_then(Value::as_str)
                    .or_else(|| c.get("prompt").and_then(Value::as_str))
            })
            .and_then(|s| non_empty_trimmed(Some(s)))
            .or_else(|| non_empty_trimmed(lookup_ci(fields, "Description")));

        let negative_prompt = comment
            .as_ref()
            .and_then(|c| {
                c.get("v4_negative_prompt")
                    .and_then(|v| v.get("caption"))
                    .and_then(|cap| cap.get("base_caption"))
                    .and_then(Value::as_str)
                    .or_else(|| c.get("uc").and_then(Value::as_str))
                    .or_else(|| c.get("negative_prompt").and_then(Value::as_str))
            })
            .and_then(|s| non_empty_trimmed(Some(s)));

        let characters = comment
            .as_ref()
            .map(parse_v4_characters)
            .unwrap_or_default();

        let (artist_tags, style_tags) = prompt
            .as_deref()
            .map(extract_artist_and_style_tags)
            .unwrap_or_default();

        let width = comment
            .as_ref()
            .and_then(|c| c.get("width").and_then(Value::as_u64))
            .and_then(|v| u32::try_from(v).ok())
            .or(img_w);
        let height = comment
            .as_ref()
            .and_then(|c| c.get("height").and_then(Value::as_u64))
            .and_then(|v| u32::try_from(v).ok())
            .or(img_h);
        let seed = comment
            .as_ref()
            .and_then(|c| c.get("seed").and_then(Value::as_u64));
        let steps = comment
            .as_ref()
            .and_then(|c| c.get("steps").and_then(Value::as_u64))
            .and_then(|v| u32::try_from(v).ok());
        let scale = comment
            .as_ref()
            .and_then(|c| c.get("scale").and_then(Value::as_f64));
        let cfg_rescale = comment
            .as_ref()
            .and_then(|c| c.get("cfg_rescale").and_then(Value::as_f64));
        let sampler = comment
            .as_ref()
            .and_then(|c| c.get("sampler").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let noise_schedule = comment
            .as_ref()
            .and_then(|c| {
                c.get("noise_schedule")
                    .or_else(|| c.get("noiseSchedule"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let quality_toggle = comment
            .as_ref()
            .and_then(|c| c.get("qualityToggle").and_then(Value::as_bool));
        let uc_preset = comment
            .as_ref()
            .and_then(|c| c.get("ucPreset").and_then(Value::as_u64))
            .and_then(|v| u8::try_from(v).ok());
        let variety_plus = comment.as_ref().map(|c| {
            c.get("skip_cfg_above_sigma")
                .is_some_and(|v| v.as_f64().is_some_and(|f| f > 0.0))
        });

        let inferred_model = infer_novelai_model(model_source.as_deref(), comment.as_ref());

        return ImageMetadataReport {
            format,
            width,
            height,
            source_kind,
            generator,
            software,
            model_source,
            inferred_model,
            prompt,
            negative_prompt,
            characters,
            artist_tags,
            style_tags,
            seed,
            steps,
            scale,
            cfg_rescale,
            sampler,
            noise_schedule,
            quality_toggle,
            uc_preset,
            variety_plus,
            raw_keys,
        };
    }

    if is_comfy {
        if let Some(report) = parse_comfyui_prompt_graph(
            format.clone(),
            img_w,
            img_h,
            source_kind.clone(),
            raw_keys.clone(),
            fields,
        ) {
            return report;
        }
    }

    let (prompt, negative_prompt) = if is_a1111 {
        parse_a1111_parameters(lookup_ci(fields, "parameters").unwrap_or(""))
    } else if is_comfy {
        (None, None)
    } else {
        (
            non_empty_trimmed(lookup_ci(fields, "Description"))
                .or_else(|| non_empty_trimmed(lookup_ci(fields, "Prompt"))),
            None,
        )
    };
    let (artist_tags, style_tags) = prompt
        .as_deref()
        .map(extract_artist_and_style_tags)
        .unwrap_or_default();

    ImageMetadataReport {
        format,
        width: img_w,
        height: img_h,
        source_kind,
        generator,
        software,
        model_source,
        inferred_model: None,
        prompt,
        negative_prompt,
        characters: Vec::new(),
        artist_tags,
        style_tags,
        seed: None,
        steps: None,
        scale: None,
        cfg_rescale: None,
        sampler: None,
        noise_schedule: None,
        quality_toggle: None,
        uc_preset: None,
        variety_plus: None,
        raw_keys,
    }
}

fn parse_comfyui_prompt_graph(
    format: String,
    img_w: Option<u32>,
    img_h: Option<u32>,
    source_kind: String,
    raw_keys: Vec<String>,
    fields: &BTreeMap<String, String>,
) -> Option<ImageMetadataReport> {
    let raw = lookup_ci(fields, "prompt")?;
    let graph: Value = serde_json::from_str(raw.trim()).ok()?;
    let nodes = graph.as_object()?;

    let resolve_text_link = |val: Option<&Value>| -> Option<String> {
        let arr = val?.as_array()?;
        let node_id = arr.first()?.as_str()?;
        let node = nodes.get(node_id)?;
        let text = node
            .get("inputs")
            .and_then(|i| i.get("text").or_else(|| i.get("prompt")))
            .and_then(Value::as_str)?
            .trim();
        (!text.is_empty()).then(|| text.to_string())
    };

    let mut prompt = None;
    let mut negative_prompt = None;
    let mut seed = None;
    let mut steps = None;
    let mut scale = None;
    let mut sampler = None;
    let mut noise_schedule = None;
    let mut model_sources = Vec::new();

    for node in nodes.values() {
        let class_type = node
            .get("class_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        let inputs = node.get("inputs");
        if matches!(
            class_type,
            "UNETLoader" | "CheckpointLoaderSimple" | "CheckpointLoader"
        ) {
            if let Some(name) = inputs
                .and_then(|i| i.get("unet_name").or_else(|| i.get("ckpt_name")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                model_sources.push(name.to_string());
            }
        }
        if class_type.contains("KSampler") || class_type == "SamplerCustomAdvanced" {
            let pos = resolve_text_link(inputs.and_then(|i| i.get("positive")));
            let neg = resolve_text_link(inputs.and_then(|i| i.get("negative")));
            if pos.is_some()
                && (prompt.is_none()
                    || pos.as_deref().map_or(0, str::len) > prompt.as_deref().map_or(0, str::len))
            {
                prompt = pos;
                if neg.is_some() {
                    negative_prompt = neg;
                }
                seed = inputs
                    .and_then(|i| i.get("seed").or_else(|| i.get("noise_seed")))
                    .and_then(Value::as_u64);
                steps = inputs
                    .and_then(|i| i.get("steps"))
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                scale = inputs.and_then(|i| i.get("cfg")).and_then(Value::as_f64);
                sampler = inputs
                    .and_then(|i| i.get("sampler_name"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                noise_schedule = inputs
                    .and_then(|i| i.get("scheduler"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
            }
        }
    }

    let (artist_tags, style_tags) = prompt
        .as_deref()
        .map(extract_artist_and_style_tags)
        .unwrap_or_default();

    Some(ImageMetadataReport {
        format,
        width: img_w,
        height: img_h,
        source_kind,
        generator: Some("comfyui".to_string()),
        software: non_empty_trimmed(lookup_ci(fields, "Software")),
        model_source: (!model_sources.is_empty()).then(|| model_sources.join(" + ")),
        inferred_model: None,
        prompt,
        negative_prompt,
        characters: Vec::new(),
        artist_tags,
        style_tags,
        seed,
        steps,
        scale,
        cfg_rescale: None,
        sampler,
        noise_schedule,
        quality_toggle: None,
        uc_preset: None,
        variety_plus: None,
        raw_keys,
    })
}

fn parse_a1111_parameters(raw: &str) -> (Option<String>, Option<String>) {
    let mut pos_lines = Vec::new();
    let mut neg_lines = Vec::new();
    let mut in_neg = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Negative prompt:") {
            in_neg = true;
            if !rest.trim().is_empty() {
                neg_lines.push(rest.trim().to_string());
            }
            continue;
        }
        if trimmed.starts_with("Steps:") {
            break;
        }
        if in_neg {
            if !trimmed.is_empty() {
                neg_lines.push(trimmed.to_string());
            }
        } else if !trimmed.is_empty() {
            pos_lines.push(trimmed.to_string());
        }
    }
    let pos = (!pos_lines.is_empty()).then(|| pos_lines.join(", "));
    let neg = (!neg_lines.is_empty()).then(|| neg_lines.join(", "));
    (pos, neg)
}

pub fn build_imported_nai_v5_profile_yaml(
    report: &ImageMetadataReport,
    ref_rel_path: &str,
) -> String {
    let model = report
        .inferred_model
        .as_deref()
        .filter(|m| m.starts_with("nai-diffusion-5") || m.starts_with("nai-diffusion-4-5"))
        .unwrap_or("nai-diffusion-5-full");
    let round64 = |v: u32, fallback: u32| -> u32 {
        let clamped = v.clamp(64, 2048);
        let snapped = (clamped / 64) * 64;
        if snapped >= 64 {
            snapped
        } else {
            fallback
        }
    };
    let (width, height) = match (report.width, report.height) {
        (Some(w), Some(h)) if u64::from(w) * u64::from(h) <= 1024 * 1024 => {
            (round64(w, 832), round64(h, 1216))
        }
        (Some(w), Some(h)) if w > h => (1216, 832),
        (Some(w), Some(h)) if w == h => (1024, 1024),
        _ => (832, 1216),
    };
    let steps = report.steps.unwrap_or(28).clamp(1, 28);
    let scale = report
        .scale
        .filter(|s| s.is_finite() && (0.0..=10.0).contains(s))
        .unwrap_or(5.2);
    let cfg_rescale = report
        .cfg_rescale
        .filter(|c| c.is_finite() && (0.0..=1.0).contains(c))
        .unwrap_or(0.3);
    let sampler = report
        .sampler
        .as_deref()
        .filter(|s| NOVELAI_SAMPLERS.contains(s))
        .unwrap_or("k_euler_ancestral");
    let noise_schedule = report
        .noise_schedule
        .as_deref()
        .filter(|s| NOVELAI_NOISE_SCHEDULES.contains(s))
        .unwrap_or("karras");
    let quality_toggle = report.quality_toggle.unwrap_or(true);
    let uc_preset = report.uc_preset.filter(|&u| u <= 2).unwrap_or(0);
    let variety_plus = report.variety_plus.unwrap_or(true);

    let mut style_parts = Vec::new();
    if report.style_tags.is_empty() {
        style_parts.push("high complexity".to_string());
    } else {
        style_parts.extend(report.style_tags.iter().cloned());
    }
    style_parts.extend(report.artist_tags.iter().cloned());
    let style_suffix = style_parts.join(", ");

    let base_caption = if style_suffix.is_empty() {
        "{{cast_tags | 1girl, solo}}, {{framing_tags}}, high complexity. {{scene_prose}}".to_string()
    } else {
        format!("{{{{cast_tags | 1girl, solo}}}}, {{{{framing_tags}}}}, {style_suffix}. {{{{scene_prose}}}}")
    };

    let neg_base = report
        .negative_prompt
        .as_deref()
        .filter(|s| !s.is_empty() && s.len() <= 800)
        .unwrap_or("lowres, artistic error, worst quality, bad quality, very displeasing, jpeg artifacts, blurry, bad anatomy, bad hands, extra digits, fewer digits, watermark, signature, text, speech bubble, multiple views, comic panels, realistic, photorealistic, 3d");
    let negative_prompt = format!("{neg_base}, {{{{scene_neg}}}}");

    let yaml_quote = |s: &str| -> String {
        serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
    };

    let mut out = format!(
        r#"backend: novelai
model: {model}
width: {width}
height: {height}
steps: {steps}
scale: {scale}
sampler: {sampler}
noise_schedule: {noise_schedule}
cfg_rescale: {cfg_rescale}
quality_toggle: {quality_toggle}
uc_preset: {uc_preset}
variety_plus: {variety_plus}
jitter_min_ms: 1500
jitter_max_ms: 3000
base_caption: {}
negative_prompt: {}
characters:
  - prompt: "{{{{char_subject | girl}}}}, {{{{char_tags}}}}. {{{{char_prose}}}}"
    negative_prompt: "realistic, photorealistic, 3d, bad hands, extra fingers, extra arms, asymmetrical eyes, {{{{char_neg}}}}, {{{{emotion_neg}}}}"
    position:
      x: 0.5
      y: 0.52
  - prompt: "{{{{char2_prompt}}}}"
    negative_prompt: "bad anatomy, bad hands, extra fingers, {{{{char2_neg}}}}"
    optional: true
    position:
      x: 0.68
      y: 0.54
# Uncomment below to lock identity/style via Precise Reference (+5 Anlas per image):
# reference_images:
#   - source: "@image({ref_rel_path})"
#     description: "character"
#     strength: 0.7
#     # crop: [0.15, 0.05, 0.70, 0.65]
"#,
        yaml_quote(&base_caption),
        yaml_quote(&negative_prompt),
    );
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{
        write::{GzEncoder, ZlibEncoder},
        Compression,
    };
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use std::io::{Cursor, Write};

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    fn png_chunk(chunk_type: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + data.len());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(chunk_type);
        out.extend_from_slice(data);
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(chunk_type);
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
        out
    }

    fn inject_png_chunks(base_png: &[u8], extra: &[Vec<u8>]) -> Vec<u8> {
        let iend_pos = base_png
            .windows(4)
            .rposition(|w| w == b"IEND")
            .expect("IEND present")
            - 4;
        let mut out = Vec::new();
        out.extend_from_slice(&base_png[..iend_pos]);
        for chunk in extra {
            out.extend_from_slice(chunk);
        }
        out.extend_from_slice(&base_png[iend_pos..]);
        out
    }

    fn make_base_png(w: u32, h: u32) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, Rgba([120, 140, 180, 255]));
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();
        buf.into_inner()
    }

    fn encode_stealth_png(w: u32, h: u32, magic: &[u8; 15], payload: &[u8]) -> Vec<u8> {
        let mut stream = Vec::with_capacity(19 + payload.len());
        stream.extend_from_slice(magic);
        stream.extend_from_slice(&((payload.len() * 8) as u32).to_be_bytes());
        stream.extend_from_slice(payload);

        let mut img = RgbaImage::from_pixel(w, h, Rgba([60, 90, 120, 254]));
        let total_bits = stream.len() * 8;
        assert!(total_bits <= (w * h) as usize);
        for c in 0..total_bits {
            let byte = stream[c / 8];
            let bit = (byte >> (7 - (c % 8))) & 1;
            let x = (c / h as usize) as u32;
            let y = (c % h as usize) as u32;
            let px = img.get_pixel_mut(x, y);
            px[3] = (px[3] & 0xfe) | bit;
        }
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();
        buf.into_inner()
    }

    #[test]
    fn extracts_novelai_v5_from_png_text_and_ztxt_chunks() {
        let comment = serde_json::json!({
            "seed": 424242,
            "steps": 28,
            "scale": 5.2,
            "cfg_rescale": 0.3,
            "sampler": "k_euler_ancestral",
            "noise_schedule": "karras",
            "qualityToggle": true,
            "ucPreset": 0,
            "skip_cfg_above_sigma": 58.0,
            "width": 832,
            "height": 1216,
            "v4_prompt": {
                "caption": {
                    "base_caption": "1girl, blue archive, upper body, high complexity, year 2025, 0.55::artist:yoneyama mai ::, 0.45::artist:kadeart ::, soft daylight",
                    "char_captions": [
                        {
                            "char_caption": "girl, shiroko (blue archive), white scarf, gentle smile",
                            "centers": [{"x": 0.5, "y": 0.52}]
                        }
                    ]
                }
            },
            "v4_negative_prompt": {
                "caption": {
                    "base_caption": "lowres, worst quality, blurry",
                    "char_captions": [
                        {
                            "char_caption": "glasses",
                            "centers": [{"x": 0.5, "y": 0.52}]
                        }
                    ]
                }
            }
        });
        let base = make_base_png(64, 64);
        let mut ztxt_data = b"Comment\0\0".to_vec();
        let mut zenc = ZlibEncoder::new(Vec::new(), Compression::default());
        zenc.write_all(comment.to_string().as_bytes()).unwrap();
        ztxt_data.extend_from_slice(&zenc.finish().unwrap());

        let png = inject_png_chunks(
            &base,
            &[
                png_chunk(b"tEXt", b"Software\0NovelAI"),
                png_chunk(b"tEXt", b"Source\0NovelAI Diffusion V5 Full"),
                png_chunk(b"zTXt", &ztxt_data),
            ],
        );

        let report = inspect_image_metadata_bytes(&png).unwrap();
        assert_eq!(report.source_kind, "png_chunks");
        assert_eq!(report.generator.as_deref(), Some("novelai"));
        assert_eq!(report.inferred_model.as_deref(), Some("nai-diffusion-5-full"));
        assert_eq!(report.seed, Some(424242));
        assert_eq!(report.steps, Some(28));
        assert_eq!(report.scale, Some(5.2));
        assert_eq!(report.cfg_rescale, Some(0.3));
        assert_eq!(report.variety_plus, Some(true));
        assert_eq!(report.width, Some(832));
        assert_eq!(report.height, Some(1216));
        assert_eq!(
            report.artist_tags,
            vec![
                "0.55::artist:yoneyama mai ::".to_string(),
                "0.45::artist:kadeart ::".to_string(),
            ]
        );
        assert_eq!(
            report.style_tags,
            vec!["high complexity".to_string(), "year 2025".to_string()]
        );
        assert_eq!(report.characters.len(), 1);
        assert_eq!(
            report.characters[0].prompt,
            "girl, shiroko (blue archive), white scarf, gentle smile"
        );
        assert_eq!(report.characters[0].negative_prompt, "glasses");
        assert_eq!(
            report.characters[0].position,
            Some(Position2D { x: 0.5, y: 0.52 })
        );
    }

    #[test]
    fn extracts_novelai_metadata_from_stealth_pngcomp_alpha_channel() {
        let comment = serde_json::json!({
            "prompt": "1girl, 0.6::artist:anmi ::, high complexity, cherry blossoms",
            "uc": "lowres, blurry",
            "seed": 777,
            "steps": 24,
            "scale": 5.0,
            "sampler": "k_euler_ancestral"
        });
        let envelope = serde_json::json!({
            "Software": "NovelAI",
            "Source": "NovelAI Diffusion V5 Full",
            "Description": "1girl, 0.6::artist:anmi ::, high complexity, cherry blossoms",
            "Comment": comment.to_string(),
        });
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(envelope.to_string().as_bytes()).unwrap();
        let compressed = gz.finish().unwrap();

        let png = encode_stealth_png(96, 96, STEALTH_PNGCOMP_MAGIC, &compressed);
        let report = inspect_image_metadata_bytes(&png).unwrap();
        assert_eq!(report.source_kind, "stealth_pngcomp");
        assert_eq!(report.generator.as_deref(), Some("novelai"));
        assert_eq!(report.seed, Some(777));
        assert_eq!(report.artist_tags, vec!["0.6::artist:anmi ::".to_string()]);
        assert_eq!(report.style_tags, vec!["high complexity".to_string()]);
        assert_eq!(report.negative_prompt.as_deref(), Some("lowres, blurry"));
    }

    #[test]
    fn extracts_uncompressed_stealth_pnginfo_and_handles_plain_png() {
        let plain = make_base_png(32, 32);
        let empty_report = inspect_image_metadata_bytes(&plain).unwrap();
        assert_eq!(empty_report.source_kind, "none");
        assert_eq!(empty_report.generator, None);
        assert_eq!(empty_report.width, Some(32));

        let envelope = serde_json::json!({
            "Software": "NovelAI",
            "Source": "NovelAI Diffusion V4.5 Full",
            "Description": "1boy, artist:mochizuki kei, portrait",
            "Comment": serde_json::json!({"prompt": "1boy, artist:mochizuki kei, portrait", "uc": "worst quality", "seed": 9}).to_string()
        });
        let payload = envelope.to_string();
        let png = encode_stealth_png(96, 96, STEALTH_PNGINFO_MAGIC, payload.as_bytes());
        let report = inspect_image_metadata_bytes(&png).unwrap();
        assert_eq!(report.source_kind, "stealth_pnginfo");
        assert_eq!(report.inferred_model.as_deref(), Some("nai-diffusion-4-5-full"));
        assert_eq!(report.artist_tags, vec!["artist:mochizuki kei".to_string()]);
    }
}
