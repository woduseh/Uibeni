import { Layers, RotateCcw, Save } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type { CropRect } from '../types';

interface CropEditorProps {
  imageSrc: string;
  imageWidth: number;
  imageHeight: number;
  initialCrop: CropRect | null;
  saving: boolean;
  groupSlotCount?: number;
  groupLabel?: string;
  onSave: (crop: CropRect | null) => Promise<void>;
  onSaveBatch?: (crop: CropRect | null) => Promise<void>;
}

const DEFAULT_CROP: CropRect = { x: 0, y: 0, w: 1, h: 1 };
type AspectPreset = 'free' | '1:1' | '3:4' | '4:5';
type DragHandle = 'move' | 'nw' | 'ne' | 'sw' | 'se';

function clampCrop(rect: CropRect): CropRect {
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

export function CropEditor({
  imageSrc,
  imageWidth,
  imageHeight,
  initialCrop,
  saving,
  groupSlotCount = 0,
  groupLabel,
  onSave,
  onSaveBatch,
}: CropEditorProps) {
  const [rect, setRect] = useState<CropRect>(initialCrop ?? DEFAULT_CROP);
  const [aspectPreset, setAspectPreset] = useState<AspectPreset>('free');
  const stageRef = useRef<HTMLDivElement | null>(null);
  const dragRef = useRef<{
    handle: DragHandle;
    startX: number;
    startY: number;
    orig: CropRect;
  } | null>(null);

  useEffect(() => {
    setRect(initialCrop ?? DEFAULT_CROP);
    if (!initialCrop) {
      setAspectPreset('free');
    }
  }, [initialCrop]);

  const imgRatio = imageWidth > 0 && imageHeight > 0 ? imageWidth / imageHeight : 0.8;

  function presetNormalizedRatio(preset: AspectPreset): number | null {
    if (preset === 'free') return null;
    const targetRatio = preset === '1:1' ? 1 : preset === '3:4' ? 3 / 4 : 4 / 5;
    return targetRatio / imgRatio;
  }

  function applyAspectPreset(preset: AspectPreset) {
    setAspectPreset(preset);
    if (preset === 'free') {
      setRect(DEFAULT_CROP);
      return;
    }
    const targetRatio = preset === '1:1' ? 1 : preset === '3:4' ? 3 / 4 : 4 / 5;
    let w = 0.84;
    let h = (w * imgRatio) / targetRatio;
    if (h > 0.92) {
      h = 0.92;
      w = (h * targetRatio) / imgRatio;
    }
    setRect(
      clampCrop({
        x: (1 - w) / 2,
        y: Math.max(0.04, (1 - h) / 3),
        w,
        h,
      }),
    );
  }

  function handleWidthChange(nextW: number) {
    const lockedNormRatio = presetNormalizedRatio(aspectPreset);
    const centerX = rect.x + rect.w / 2;
    const centerY = rect.y + rect.h / 2;
    const w = Math.min(1, Math.max(0.15, nextW));
    const h = lockedNormRatio ? Math.min(1, Math.max(0.15, w / lockedNormRatio)) : rect.h;
    setRect(
      clampCrop({
        x: centerX - w / 2,
        y: centerY - h / 2,
        w,
        h,
      }),
    );
  }

  function handleHeightChange(nextH: number) {
    const lockedNormRatio = presetNormalizedRatio(aspectPreset);
    const centerX = rect.x + rect.w / 2;
    const centerY = rect.y + rect.h / 2;
    const h = Math.min(1, Math.max(0.15, nextH));
    const w = lockedNormRatio ? Math.min(1, Math.max(0.15, h * lockedNormRatio)) : rect.w;
    setRect(
      clampCrop({
        x: centerX - w / 2,
        y: centerY - h / 2,
        w,
        h,
      }),
    );
  }

  function beginDrag(handle: DragHandle, event: React.PointerEvent<HTMLElement>) {
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    dragRef.current = {
      handle,
      startX: event.clientX,
      startY: event.clientY,
      orig: { ...rect },
    };
  }

  function handlePointerMove(event: React.PointerEvent<HTMLElement>) {
    if (!dragRef.current || !stageRef.current) return;
    const bounds = stageRef.current.getBoundingClientRect();
    if (bounds.width <= 0 || bounds.height <= 0) return;

    const dx = (event.clientX - dragRef.current.startX) / bounds.width;
    const dy = (event.clientY - dragRef.current.startY) / bounds.height;
    const { handle, orig } = dragRef.current;

    if (handle === 'move') {
      setRect(
        clampCrop({
          ...orig,
          x: orig.x + dx,
          y: orig.y + dy,
        }),
      );
      return;
    }

    const minSize = 0.15;
    let x1 = orig.x;
    let y1 = orig.y;
    let x2 = orig.x + orig.w;
    let y2 = orig.y + orig.h;

    if (handle === 'nw' || handle === 'sw') {
      x1 = Math.min(x2 - minSize, Math.max(0, orig.x + dx));
    } else {
      x2 = Math.max(x1 + minSize, Math.min(1, orig.x + orig.w + dx));
    }
    if (handle === 'nw' || handle === 'ne') {
      y1 = Math.min(y2 - minSize, Math.max(0, orig.y + dy));
    } else {
      y2 = Math.max(y1 + minSize, Math.min(1, orig.y + orig.h + dy));
    }

    const lockedNormRatio = presetNormalizedRatio(aspectPreset);
    if (lockedNormRatio) {
      let w = x2 - x1;
      let h = w / lockedNormRatio;
      if (handle === 'nw' || handle === 'ne') {
        if (y2 - h < 0) {
          h = y2;
          w = h * lockedNormRatio;
        }
        y1 = y2 - h;
      } else {
        if (y1 + h > 1) {
          h = 1 - y1;
          w = h * lockedNormRatio;
        }
        y2 = y1 + h;
      }
      if (handle === 'nw' || handle === 'sw') {
        x1 = Math.max(0, x2 - w);
      } else {
        x2 = Math.min(1, x1 + w);
      }
    }

    setRect(
      clampCrop({
        x: x1,
        y: y1,
        w: x2 - x1,
        h: y2 - y1,
      }),
    );
  }

  function endDrag(event: React.PointerEvent<HTMLElement>) {
    if (dragRef.current) {
      event.currentTarget.releasePointerCapture(event.pointerId);
      dragRef.current = null;
    }
  }

  const isFullFrame = rect.x <= 0.002 && rect.y <= 0.002 && rect.w >= 0.998 && rect.h >= 0.998;
  const payload = isFullFrame ? null : rect;

  return (
    <div className="crop-workspace">
      <div className="crop-stage-wrap">
        <div
          ref={stageRef}
          className="crop-stage"
          style={{ aspectRatio: `${imageWidth} / ${imageHeight}` }}
        >
          <img src={imageSrc} alt="프레이밍 크롭 대상 후보" draggable={false} />
          <div className="crop-scrim" aria-hidden="true" />
          <div
            className="crop-window"
            style={{
              left: `${rect.x * 100}%`,
              top: `${rect.y * 100}%`,
              width: `${rect.w * 100}%`,
              height: `${rect.h * 100}%`,
            }}
            onPointerDown={(e) => beginDrag('move', e)}
            onPointerMove={handlePointerMove}
            onPointerUp={endDrag}
          >
            <div className="crop-window-clip">
              <img
                src={imageSrc}
                alt=""
                aria-hidden="true"
                draggable={false}
                style={{
                  width: `${(1 / rect.w) * 100}%`,
                  height: `${(1 / rect.h) * 100}%`,
                  left: `${-(rect.x / rect.w) * 100}%`,
                  top: `${-(rect.y / rect.h) * 100}%`,
                }}
              />
              <span className="crop-rule-h" />
              <span className="crop-rule-v" />
            </div>
            {(['nw', 'ne', 'sw', 'se'] as const).map((corner) => (
              <span
                key={corner}
                className={`crop-handle handle-${corner}`}
                onPointerDown={(e) => beginDrag(corner, e)}
                onPointerMove={handlePointerMove}
                onPointerUp={endDrag}
              />
            ))}
          </div>
        </div>
      </div>

      <div className="crop-controls">
        <div className="crop-control-section">
          <div className="control-label">비율 프리셋</div>
          <div className="segmented-control" role="tablist" aria-label="크롭 비율 프리셋">
            {(
              [
                ['free', '자유'],
                ['1:1', '1:1'],
                ['3:4', '3:4'],
                ['4:5', '4:5'],
              ] as const
            ).map(([key, label]) => (
              <button
                key={key}
                type="button"
                role="tab"
                aria-selected={aspectPreset === key}
                className={aspectPreset === key ? 'seg-item active' : 'seg-item'}
                onClick={() => applyAspectPreset(key)}
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        <div className="crop-sliders">
          <label className="slider-row">
            <span>가로 X</span>
            <input
              type="range"
              min={0}
              max={Math.max(0, Math.round((1 - rect.w) * 1000) / 1000)}
              step={0.005}
              value={rect.x}
              onChange={(e) => setRect((prev) => clampCrop({ ...prev, x: Number(e.target.value) }))}
            />
            <strong className="num">{Math.round(rect.x * 100)}%</strong>
          </label>
          <label className="slider-row">
            <span>세로 Y</span>
            <input
              type="range"
              min={0}
              max={Math.max(0, Math.round((1 - rect.h) * 1000) / 1000)}
              step={0.005}
              value={rect.y}
              onChange={(e) => setRect((prev) => clampCrop({ ...prev, y: Number(e.target.value) }))}
            />
            <strong className="num">{Math.round(rect.y * 100)}%</strong>
          </label>
          <label className="slider-row">
            <span>너비 W</span>
            <input
              type="range"
              min={0.15}
              max={1}
              step={0.01}
              value={rect.w}
              onChange={(e) => handleWidthChange(Number(e.target.value))}
            />
            <strong className="num">{Math.round(rect.w * imageWidth)}px</strong>
          </label>
          <label className="slider-row">
            <span>높이 H</span>
            <input
              type="range"
              min={0.15}
              max={1}
              step={0.01}
              value={rect.h}
              onChange={(e) => handleHeightChange(Number(e.target.value))}
            />
            <strong className="num">{Math.round(rect.h * imageHeight)}px</strong>
          </label>
        </div>

        <p className="crop-hint">
          프레임 내부를 드래그해 이동하고 네 모서리 핸들을 끌어 크기를 직접 맞출 수 있어요.
        </p>

        <div className="crop-actions">
          <button
            type="button"
            className="btn-secondary"
            disabled={saving}
            onClick={() => {
              setRect(DEFAULT_CROP);
              setAspectPreset('free');
              void onSave(null);
            }}
          >
            <RotateCcw size={15} />
            초기화
          </button>
          {onSaveBatch && groupSlotCount > 1 ? (
            <button
              type="button"
              className="btn-secondary"
              disabled={saving}
              onClick={() => void onSaveBatch(payload)}
            >
              <Layers size={15} />
              {groupLabel
                ? `${groupLabel} 전체 적용 (${groupSlotCount})`
                : `그룹 전체 적용 (${groupSlotCount})`}
            </button>
          ) : null}
          <button
            type="button"
            className="btn-primary"
            disabled={saving}
            onClick={() => void onSave(payload)}
          >
            <Save size={15} />
            {saving ? '저장 중...' : '프레이밍 저장'}
          </button>
        </div>
      </div>
    </div>
  );
}
