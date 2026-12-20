use crate::{
    error::{Result, UibeniError},
    write_atomic,
};
use fast_image_resize::{
    images::{Image, ImageRef},
    FilterType as FirFilter, PixelType, ResizeAlg, ResizeOptions, Resizer,
};
use image::{DynamicImage, GenericImageView, Rgb, RgbImage, RgbaImage};
use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
};

pub const THUMB_MAX_SIDE: u32 = 360;
pub const THUMB_DIR_NAME: &str = "thumbs";
pub const SHEET_BG_COLOR: Rgb<u8> = Rgb([16, 17, 20]);

thread_local! {
    static THREAD_RESIZER: RefCell<Resizer> = RefCell::new(Resizer::new());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeQuality {
    Fast,
    High,
}

fn resize_options(quality: ResizeQuality) -> ResizeOptions {
    let alg = match quality {
        ResizeQuality::Fast => ResizeAlg::Convolution(FirFilter::Bilinear),
        ResizeQuality::High => ResizeAlg::Convolution(FirFilter::Lanczos3),
    };
    ResizeOptions::new().resize_alg(alg)
}

pub fn resize_rgb_fast(
    src: &RgbImage,
    dst_w: u32,
    dst_h: u32,
    quality: ResizeQuality,
) -> Result<RgbImage> {
    let (src_w, src_h) = src.dimensions();
    let dst_w = dst_w.max(1);
    let dst_h = dst_h.max(1);
    if src_w == dst_w && src_h == dst_h {
        return Ok(src.clone());
    }
    let src_ref = ImageRef::new(src_w, src_h, src.as_raw(), PixelType::U8x3)
        .map_err(|err| UibeniError::Codec(format!("SIMD resize src error: {err}")))?;
    let mut dst = Image::new(dst_w, dst_h, PixelType::U8x3);
    let opts = resize_options(quality);
    THREAD_RESIZER.with(|cell| {
        cell.borrow_mut()
            .resize(&src_ref, &mut dst, Some(&opts))
            .map_err(|err| UibeniError::Codec(format!("SIMD RGB resize failed: {err}")))
    })?;
    RgbImage::from_raw(dst_w, dst_h, dst.into_vec())
        .ok_or_else(|| UibeniError::Codec("failed to assemble resized RGB buffer".to_string()))
}

pub fn resize_rgba_fast(
    src: &RgbaImage,
    dst_w: u32,
    dst_h: u32,
    quality: ResizeQuality,
) -> Result<RgbaImage> {
    let (src_w, src_h) = src.dimensions();
    let dst_w = dst_w.max(1);
    let dst_h = dst_h.max(1);
    if src_w == dst_w && src_h == dst_h {
        return Ok(src.clone());
    }
    let src_ref = ImageRef::new(src_w, src_h, src.as_raw(), PixelType::U8x4)
        .map_err(|err| UibeniError::Codec(format!("SIMD resize src error: {err}")))?;
    let mut dst = Image::new(dst_w, dst_h, PixelType::U8x4);
    let opts = resize_options(quality);
    THREAD_RESIZER.with(|cell| {
        cell.borrow_mut()
            .resize(&src_ref, &mut dst, Some(&opts))
            .map_err(|err| UibeniError::Codec(format!("SIMD RGBA resize failed: {err}")))
    })?;
    RgbaImage::from_raw(dst_w, dst_h, dst.into_vec())
        .ok_or_else(|| UibeniError::Codec("failed to assemble resized RGBA buffer".to_string()))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CropBox {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

pub fn resize_rgba_crop_fast(
    src: &RgbaImage,
    crop: CropBox,
    dst_w: u32,
    dst_h: u32,
    quality: ResizeQuality,
) -> Result<RgbaImage> {
    let (src_w, src_h) = src.dimensions();
    let dst_w = dst_w.max(1);
    let dst_h = dst_h.max(1);
    let src_ref = ImageRef::new(src_w, src_h, src.as_raw(), PixelType::U8x4)
        .map_err(|err| UibeniError::Codec(format!("SIMD crop-resize src error: {err}")))?;
    let mut dst = Image::new(dst_w, dst_h, PixelType::U8x4);
    let opts = resize_options(quality).crop(crop.left, crop.top, crop.width, crop.height);
    THREAD_RESIZER.with(|cell| {
        cell.borrow_mut()
            .resize(&src_ref, &mut dst, Some(&opts))
            .map_err(|err| UibeniError::Codec(format!("SIMD RGBA crop-resize failed: {err}")))
    })?;
    RgbaImage::from_raw(dst_w, dst_h, dst.into_vec()).ok_or_else(|| {
        UibeniError::Codec("failed to assemble crop-resized RGBA buffer".to_string())
    })
}

pub fn fit_dimensions(src_w: u32, src_h: u32, max_side: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 || max_side == 0 || (src_w <= max_side && src_h <= max_side) {
        return (src_w.max(1), src_h.max(1));
    }
    let scale =
        (f64::from(max_side) / f64::from(src_w)).min(f64::from(max_side) / f64::from(src_h));
    let w = ((f64::from(src_w) * scale).round() as u32).clamp(1, max_side);
    let h = ((f64::from(src_h) * scale).round() as u32).clamp(1, max_side);
    (w, h)
}

fn flatten_rgba_to_rgb(resized: &RgbaImage, bg: Rgb<u8>) -> Result<RgbImage> {
    let (dst_w, dst_h) = resized.dimensions();
    let chunks = resized.as_raw().as_chunks::<4>().0;
    let has_alpha = chunks.iter().any(|px| px[3] < 255);
    let mut out = Vec::with_capacity((dst_w as usize) * (dst_h as usize) * 3);
    if !has_alpha {
        for chunk in chunks {
            out.extend_from_slice(&chunk[0..3]);
        }
    } else {
        let bg0 = u16::from(bg.0[0]);
        let bg1 = u16::from(bg.0[1]);
        let bg2 = u16::from(bg.0[2]);
        for chunk in chunks {
            let a = u16::from(chunk[3]);
            let inv = 255 - a;
            out.push(((u16::from(chunk[0]) * a + bg0 * inv) / 255) as u8);
            out.push(((u16::from(chunk[1]) * a + bg1 * inv) / 255) as u8);
            out.push(((u16::from(chunk[2]) * a + bg2 * inv) / 255) as u8);
        }
    }
    RgbImage::from_raw(dst_w, dst_h, out)
        .ok_or_else(|| UibeniError::Codec("failed to pack RGB image".to_string()))
}

pub fn resize_dynamic_to_rgb_fit(
    img: &DynamicImage,
    max_side: u32,
    bg: Rgb<u8>,
    quality: ResizeQuality,
) -> Result<RgbImage> {
    let (w, h) = img.dimensions();
    let (dst_w, dst_h) = fit_dimensions(w, h, max_side);

    match img {
        DynamicImage::ImageRgb8(rgb) => resize_rgb_fast(rgb, dst_w, dst_h, quality),
        DynamicImage::ImageRgba8(rgba) => {
            if w == dst_w && h == dst_h {
                flatten_rgba_to_rgb(rgba, bg)
            } else {
                let resized = resize_rgba_fast(rgba, dst_w, dst_h, quality)?;
                flatten_rgba_to_rgb(&resized, bg)
            }
        }
        _ => {
            let rgba = img.to_rgba8();
            let resized = resize_rgba_fast(&rgba, dst_w, dst_h, quality)?;
            flatten_rgba_to_rgb(&resized, bg)
        }
    }
}

pub fn thumb_rel_path(sha256: &str) -> String {
    let short: String = sha256
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .take(16)
        .collect();
    let key = if short.is_empty() { "unknown" } else { &short };
    format!("{THUMB_DIR_NAME}/{key}_{THUMB_MAX_SIDE}.webp")
}

pub fn thumb_abs_path(runtime_dir: &Path, sha256: &str) -> PathBuf {
    runtime_dir.join(thumb_rel_path(sha256))
}

pub fn ensure_thumbnail_and_metrics_from_image(
    runtime_dir: &Path,
    sha256: &str,
    img: &DynamicImage,
) -> Result<(PathBuf, u64, f32)> {
    let target = thumb_abs_path(runtime_dir, sha256);
    let rgb = resize_dynamic_to_rgb_fit(img, THUMB_MAX_SIDE, SHEET_BG_COLOR, ResizeQuality::Fast)?;
    let dhash = compute_dhash64_rgb(&rgb);
    let sharpness = compute_sharpness_rgb(&rgb);
    if !target.is_file() {
        let encoded = webp::Encoder::from_rgb(rgb.as_raw(), rgb.width(), rgb.height())
            .encode_simple(false, 80.0)
            .map_err(|err| UibeniError::Codec(format!("thumbnail WebP encode failed: {err:?}")))?;
        write_atomic(&target, &encoded)?;
    }
    Ok((target, dhash, sharpness))
}

pub fn ensure_thumbnail_and_metrics_from_bytes(
    runtime_dir: &Path,
    sha256: &str,
    raw_bytes: &[u8],
) -> Result<(PathBuf, u64, f32)> {
    let img = image::load_from_memory(raw_bytes)
        .map_err(|err| UibeniError::Codec(format!("thumbnail decode failed: {err}")))?;
    ensure_thumbnail_and_metrics_from_image(runtime_dir, sha256, &img)
}

pub fn ensure_thumbnail_from_image(
    runtime_dir: &Path,
    sha256: &str,
    img: &DynamicImage,
) -> Result<PathBuf> {
    let target = thumb_abs_path(runtime_dir, sha256);
    if target.is_file() {
        return Ok(target);
    }
    let rgb = resize_dynamic_to_rgb_fit(img, THUMB_MAX_SIDE, SHEET_BG_COLOR, ResizeQuality::Fast)?;
    let encoded = webp::Encoder::from_rgb(rgb.as_raw(), rgb.width(), rgb.height())
        .encode_simple(false, 80.0)
        .map_err(|err| UibeniError::Codec(format!("thumbnail WebP encode failed: {err:?}")))?;
    write_atomic(&target, &encoded)?;
    Ok(target)
}

pub fn ensure_thumbnail_from_bytes(
    runtime_dir: &Path,
    sha256: &str,
    raw_bytes: &[u8],
) -> Result<PathBuf> {
    let target = thumb_abs_path(runtime_dir, sha256);
    if target.is_file() {
        return Ok(target);
    }
    let img = image::load_from_memory(raw_bytes)
        .map_err(|err| UibeniError::Codec(format!("thumbnail decode failed: {err}")))?;
    ensure_thumbnail_from_image(runtime_dir, sha256, &img)
}

pub fn ensure_thumbnail_from_file(
    runtime_dir: &Path,
    sha256: &str,
    src_path: &Path,
) -> Result<PathBuf> {
    let target = thumb_abs_path(runtime_dir, sha256);
    if target.is_file() {
        return Ok(target);
    }
    let bytes = fs::read(src_path)?;
    ensure_thumbnail_from_bytes(runtime_dir, sha256, &bytes)
}

pub fn ensure_thumbnails_batch(
    runtime_dir: &Path,
    items: &[(String, PathBuf)],
) -> Vec<(String, PathBuf)> {
    use rayon::prelude::*;
    items
        .par_iter()
        .filter_map(|(sha, src)| {
            ensure_thumbnail_from_file(runtime_dir, sha, src)
                .ok()
                .map(|path| (sha.clone(), path))
        })
        .collect()
}

pub fn compute_dhash64_rgb(img: &RgbImage) -> u64 {
    let Ok(small) = resize_rgb_fast(img, 9, 8, ResizeQuality::Fast) else {
        return 0;
    };
    let mut hash = 0u64;
    let mut bit = 0u32;
    for y in 0..8 {
        for x in 0..8 {
            let l_px = small.get_pixel(x, y).0;
            let r_px = small.get_pixel(x + 1, y).0;
            let l_lum = 299u32 * u32::from(l_px[0])
                + 587u32 * u32::from(l_px[1])
                + 114u32 * u32::from(l_px[2]);
            let r_lum = 299u32 * u32::from(r_px[0])
                + 587u32 * u32::from(r_px[1])
                + 114u32 * u32::from(r_px[2]);
            if l_lum > r_lum {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    hash
}

pub fn dhash_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

pub fn compute_sharpness_rgb(img: &RgbImage) -> f32 {
    let (w, h) = img.dimensions();
    if w < 3 || h < 3 {
        return 0.0;
    }
    let (sw, sh) = fit_dimensions(w, h, 160);
    let owned_sample;
    let sample = if sw != w || sh != h {
        match resize_rgb_fast(img, sw, sh, ResizeQuality::Fast) {
            Ok(s) => {
                owned_sample = s;
                &owned_sample
            }
            Err(_) => img,
        }
    } else {
        img
    };
    let sw = sample.width() as usize;
    let sh = sample.height() as usize;
    if sw < 3 || sh < 3 {
        return 0.0;
    }
    let raw = sample.as_raw();
    let mut gray = vec![0f32; sw * sh];
    for (idx, px) in raw.as_chunks::<3>().0.iter().enumerate() {
        gray[idx] = 0.299 * f32::from(px[0]) + 0.587 * f32::from(px[1]) + 0.114 * f32::from(px[2]);
    }
    let mut sum = 0.0f64;
    let mut sum_sq = 0.0f64;
    let mut n = 0.0f64;
    for y in 1..(sh - 1) {
        let row = y * sw;
        for x in 1..(sw - 1) {
            let c = gray[row + x];
            let lap = f64::from(
                gray[row - sw + x] + gray[row + sw + x] + gray[row + x - 1] + gray[row + x + 1]
                    - 4.0 * c,
            );
            sum += lap;
            sum_sq += lap * lap;
            n += 1.0;
        }
    }
    if n <= 1.0 {
        return 0.0;
    }
    let mean = sum / n;
    ((sum_sq / n) - mean * mean).max(0.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba};
    use std::io::Cursor;
    use tempfile::tempdir;

    #[test]
    fn simd_resize_thumbnail_and_dhash_metrics_work() {
        let img = RgbImage::from_fn(600, 900, |x, y| {
            let r = ((x * 255) / 600) as u8;
            let g = ((y * 255) / 900) as u8;
            let b = if (x / 12 + y / 12) % 2 == 0 { 220 } else { 40 };
            Rgb([r, g, b])
        });
        let resized = resize_rgb_fast(&img, 240, 360, ResizeQuality::High).unwrap();
        assert_eq!(resized.dimensions(), (240, 360));

        let h1 = compute_dhash64_rgb(&img);
        let h2 = compute_dhash64_rgb(&resized);
        assert!(dhash_distance(h1, h2) <= 4);

        let sharp = compute_sharpness_rgb(&resized);
        let flat = RgbImage::from_pixel(120, 120, Rgb([128, 128, 128]));
        assert!(sharp > 50.0);
        assert!(compute_sharpness_rgb(&flat) < 0.01);

        let dir = tempdir().unwrap();
        let dyn_img = DynamicImage::ImageRgb8(img);
        let (thumb, dh, sh) =
            ensure_thumbnail_and_metrics_from_image(dir.path(), "fedcba98765432109999", &dyn_img)
                .unwrap();
        assert!(thumb.is_file());
        assert_eq!(dh, compute_dhash64_rgb(&resized));
        assert!(sh > 50.0);

        let mut png = Vec::new();
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(500, 750, Rgba([100, 140, 200, 255])))
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        let thumb2 = ensure_thumbnail_from_bytes(dir.path(), "0123456789abcdef9999", &png).unwrap();
        assert!(thumb2.is_file());
        let decoded = image::open(&thumb2).unwrap();
        assert_eq!(decoded.dimensions(), (240, 360));
    }
}
