import { RotateCcw, Save } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type { CropRect } from '../types';

interface CropEditorProps {
  imageSrc: string;
  imageWidth: number;
  imageHeight: number;
  initialCrop: CropRect | null;
  saving: boolean;
  onSave: (crop: CropRect | null) => Promise<void>;
}

const DEFAULT_CROP: CropRect = { x: 0, y: 0, w: 1, h: 1 };

function clampCrop(rect: CropRect): CropRect {
  const w = Math.min(1, Math.max(0.15, rect.w));
  const h = Math.min(1, Math.max(0.15, rect.h));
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
  onSave,
}: CropEditorProps) {
  const [rect, setRect] = useState<CropRect>(initialCrop ?? DEFAULT_CROP);
  const [aspectPreset, setAspectPreset] = useState<'free' | '1:1' | '3:4' | '4:5'>('free');
  const stageRef = useRef<HTMLDivElement | null>(null);
  const dragRef = useRef<{ startX: number; startY: number; origX: number; origY: number } | null>(
    null,
  );

  useEffect(() => {
    setRect(initialCrop ?? DEFAULT_CROP);
    if (!initialCrop) {
      setAspectPreset('free');
    }
  }, [initialCrop]);

  const imgRatio = imageWidth > 0 && imageHeight > 0 ? imageWidth / imageHeight : 0.8;

  function applyAspectPreset(preset: 'free' | '1:1' | '3:4' | '4:5') {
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

  function handleScaleChange(nextWidth: number) {
    const ratio = rect.w > 0 ? rect.h / rect.w : 1;
    const w = Math.min(1, Math.max(0.2, nextWidth));
    const h = Math.min(1, Math.max(0.2, w * ratio));
    const centerX = rect.x + rect.w / 2;
    const centerY = rect.y + rect.h / 2;
    setRect(
      clampCrop({
        x: centerX - w / 2,
        y: centerY - h / 2,
        w,
        h,
      }),
    );
  }

  function handlePointerDown(event: React.PointerEvent<HTMLDivElement>) {
    event.currentTarget.setPointerCapture(event.pointerId);
    dragRef.current = {
      startX: event.clientX,
      startY: event.clientY,
      origX: rect.x,
      origY: rect.y,
    };
  }

  function handlePointerMove(event: React.PointerEvent<HTMLDivElement>) {
    if (!dragRef.current || !stageRef.current) return;
    const bounds = stageRef.current.getBoundingClientRect();
    if (bounds.width <= 0 || bounds.height <= 0) return;
    const dx = (event.clientX - dragRef.current.startX) / bounds.width;
    const dy = (event.clientY - dragRef.current.startY) / bounds.height;
    setRect((prev) =>
      clampCrop({
        ...prev,
        x: dragRef.current ? dragRef.current.origX + dx : prev.x,
        y: dragRef.current ? dragRef.current.origY + dy : prev.y,
      }),
    );
  }

  function handlePointerUp(event: React.PointerEvent<HTMLDivElement>) {
    if (dragRef.current) {
      event.currentTarget.releasePointerCapture(event.pointerId);
      dragRef.current = null;
    }
  }

  const isFullFrame = rect.x <= 0.002 && rect.y <= 0.002 && rect.w >= 0.998 && rect.h >= 0.998;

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
            onPointerDown={handlePointerDown}
            onPointerMove={handlePointerMove}
            onPointerUp={handlePointerUp}
          >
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
        </div>
      </div>

      <div className="crop-controls">
        <div className="crop-control-section">
          <div className="control-label">비율 프리셋</div>
          <div className="segmented-control" role="tablist" aria-label="크롭 비율 프리셋">
            {(
              [
                ['free', '원본'],
                ['1:1', '1:1 아이콘'],
                ['3:4', '3:4 상반신'],
                ['4:5', '4:5 스탠딩'],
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
            <span>가로 위치 X</span>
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
            <span>세로 위치 Y</span>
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
            <span>프레임 크기</span>
            <input
              type="range"
              min={0.25}
              max={1}
              step={0.01}
              value={rect.w}
              onChange={(e) => handleScaleChange(Number(e.target.value))}
            />
            <strong className="num">
              {Math.round(rect.w * imageWidth)} × {Math.round(rect.h * imageHeight)}
            </strong>
          </label>
        </div>

        <p className="crop-hint">
          이미지 위의 밝은 프레임을 드래그해 얼굴 중심과 여백 오프셋을 바로 맞출 수 있어요.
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
          <button
            type="button"
            className="btn-primary"
            disabled={saving}
            onClick={() => void onSave(isFullFrame ? null : rect)}
          >
            <Save size={15} />
            {saving ? '저장 중...' : '프레이밍 저장'}
          </button>
        </div>
      </div>
    </div>
  );
}
