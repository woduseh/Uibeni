import { Layers, RotateCcw, Save } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import {
  type AspectPreset,
  DEFAULT_CROP,
  applyHeightWithRatio,
  applyWidthWithRatio,
  clampCrop,
  computeAspectPresetRect,
  cropRectsEqual,
  isFullFrameCrop,
  presetNormalizedRatio,
} from '../cropMath';
import type { CropRect } from '../types';

interface CropEditorProps {
  slotId: string;
  candidateId: string;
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

type DragHandle = 'move' | 'nw' | 'ne' | 'sw' | 'se';

export function CropEditor({
  slotId,
  candidateId,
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
  const [dirty, setDirty] = useState(false);
  const prevIdentityRef = useRef(`${slotId}\u0000${candidateId}`);
  const lastAppliedInitialRef = useRef<CropRect | null>(initialCrop);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const dragRef = useRef<{
    handle: DragHandle;
    startX: number;
    startY: number;
    orig: CropRect;
  } | null>(null);

  useEffect(() => {
    const nextIdentity = `${slotId}\u0000${candidateId}`;
    const identityChanged = prevIdentityRef.current !== nextIdentity;
    if (identityChanged) {
      prevIdentityRef.current = nextIdentity;
      lastAppliedInitialRef.current = initialCrop;
      setRect(initialCrop ?? DEFAULT_CROP);
      setAspectPreset('free');
      setDirty(false);
      return;
    }
    if (!dirty && !cropRectsEqual(lastAppliedInitialRef.current, initialCrop)) {
      lastAppliedInitialRef.current = initialCrop;
      setRect(initialCrop ?? DEFAULT_CROP);
      if (!initialCrop) {
        setAspectPreset('free');
      }
    }
  }, [slotId, candidateId, initialCrop, dirty]);

  const imgRatio = imageWidth > 0 && imageHeight > 0 ? imageWidth / imageHeight : 0.8;

  function applyAspectPreset(preset: AspectPreset) {
    setAspectPreset(preset);
    setRect(computeAspectPresetRect(preset, imgRatio));
    setDirty(true);
  }

  function handleWidthChange(nextW: number) {
    const lockedNormRatio = presetNormalizedRatio(aspectPreset, imgRatio);
    setRect((prev) => applyWidthWithRatio(prev, nextW, lockedNormRatio));
    setDirty(true);
  }

  function handleHeightChange(nextH: number) {
    const lockedNormRatio = presetNormalizedRatio(aspectPreset, imgRatio);
    setRect((prev) => applyHeightWithRatio(prev, nextH, lockedNormRatio));
    setDirty(true);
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
      setDirty(true);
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

    const lockedNormRatio = presetNormalizedRatio(aspectPreset, imgRatio);
    if (lockedNormRatio) {
      const availW = handle === 'nw' || handle === 'sw' ? x2 : 1 - x1;
      const availH = handle === 'nw' || handle === 'ne' ? y2 : 1 - y1;
      const minW = Math.max(minSize, minSize * lockedNormRatio);
      const maxW = Math.max(minW, Math.min(availW, availH * lockedNormRatio));
      const w = Math.min(maxW, Math.max(minW, x2 - x1));
      const h = w / lockedNormRatio;
      if (handle === 'nw' || handle === 'sw') {
        x1 = x2 - w;
      } else {
        x2 = x1 + w;
      }
      if (handle === 'nw' || handle === 'ne') {
        y1 = y2 - h;
      } else {
        y2 = y1 + h;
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
    setDirty(true);
  }

  function endDrag(event: React.PointerEvent<HTMLElement>) {
    if (dragRef.current) {
      if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
        event.currentTarget.releasePointerCapture(event.pointerId);
      }
      dragRef.current = null;
    }
  }

  const payload = isFullFrameCrop(rect) ? null : rect;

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
            onPointerCancel={endDrag}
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
                onPointerCancel={endDrag}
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
              onChange={(e) => {
                setRect((prev) => clampCrop({ ...prev, x: Number(e.target.value) }));
                setDirty(true);
              }}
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
              onChange={(e) => {
                setRect((prev) => clampCrop({ ...prev, y: Number(e.target.value) }));
                setDirty(true);
              }}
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
              setDirty(false);
              lastAppliedInitialRef.current = null;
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
              onClick={() => {
                void onSaveBatch(payload).then(() => {
                  lastAppliedInitialRef.current = payload;
                  setDirty(false);
                });
              }}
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
            onClick={() => {
              void onSave(payload).then(() => {
                lastAppliedInitialRef.current = payload;
                setDirty(false);
              });
            }}
          >
            <Save size={15} />
            {saving ? '저장 중...' : dirty ? '프레이밍 저장 *' : '프레이밍 저장'}
          </button>
        </div>
      </div>
    </div>
  );
}
