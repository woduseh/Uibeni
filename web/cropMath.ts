import type { CropRect } from './types';

export const DEFAULT_CROP: CropRect = { x: 0, y: 0, w: 1, h: 1 };
export type AspectPreset = 'free' | '1:1' | '3:4' | '4:5';

export function clampCrop(rect: CropRect): CropRect {
  const w = Math.min(1, Math.max(0.12, rect.w));
  const h = Math.min(1, Math.max(0.12, rect.h));
  const x = Math.min(1 - w, Math.max(0, rect.x));
  const y = Math.min(1 - h, Math.max(0, rect.y));
  return {
    x: Math.round(x * 1000) / 1000,
    y: Math.round(y * 1000) / 1000,
    w: Math.round(w * 1000) / 1000,
    h: Math.round(h * 1000) / 1000,
  };
}

export function presetNormalizedRatio(preset: AspectPreset, imgRatio: number): number | null {
  if (preset === 'free' || imgRatio <= 0) return null;
  const targetRatio = preset === '1:1' ? 1 : preset === '3:4' ? 3 / 4 : 4 / 5;
  return targetRatio / imgRatio;
}

export function computeAspectPresetRect(preset: AspectPreset, imgRatio: number): CropRect {
  if (preset === 'free') {
    return DEFAULT_CROP;
  }
  const safeRatio = imgRatio > 0 ? imgRatio : 0.8;
  const targetRatio = preset === '1:1' ? 1 : preset === '3:4' ? 3 / 4 : 4 / 5;
  let w = 0.84;
  let h = (w * safeRatio) / targetRatio;
  if (h > 0.92) {
    h = 0.92;
    w = (h * targetRatio) / safeRatio;
  }
  return clampCrop({
    x: (1 - w) / 2,
    y: Math.max(0.04, (1 - h) / 3),
    w,
    h,
  });
}

export function applyWidthWithRatio(
  rect: CropRect,
  nextW: number,
  lockedNormRatio: number | null,
): CropRect {
  const centerX = rect.x + rect.w / 2;
  const centerY = rect.y + rect.h / 2;
  const w = Math.min(1, Math.max(0.15, nextW));
  const h = lockedNormRatio ? Math.min(1, Math.max(0.15, w / lockedNormRatio)) : rect.h;
  return clampCrop({
    x: centerX - w / 2,
    y: centerY - h / 2,
    w,
    h,
  });
}

export function applyHeightWithRatio(
  rect: CropRect,
  nextH: number,
  lockedNormRatio: number | null,
): CropRect {
  const centerX = rect.x + rect.w / 2;
  const centerY = rect.y + rect.h / 2;
  const h = Math.min(1, Math.max(0.15, nextH));
  const w = lockedNormRatio ? Math.min(1, Math.max(0.15, h * lockedNormRatio)) : rect.w;
  return clampCrop({
    x: centerX - w / 2,
    y: centerY - h / 2,
    w,
    h,
  });
}

export function isFullFrameCrop(rect: CropRect): boolean {
  return rect.x <= 0.002 && rect.y <= 0.002 && rect.w >= 0.998 && rect.h >= 0.998;
}
