import { type PointerEvent, useRef, useState } from 'react';
import { resolveImageSrc } from '../client';
import type { useCandidateComparison } from '../hooks/useCandidateComparison';
import type { useCanvasZoom } from '../hooks/useCanvasZoom';
import type { StudioCandidateView, StudioSlotView } from '../types';
import type { CanvasBackdrop, LightboxMode } from './LightboxModal';

interface ComparisonCanvasProps {
  slot: StudioSlotView;
  mode: LightboxMode;
  backdrop: CanvasBackdrop;
  activeCandidate: StudioCandidateView | null;
  activeSrc: string | null;
  comparison: ReturnType<typeof useCandidateComparison>;
  viewport: ReturnType<typeof useCanvasZoom>;
  flickerRef: boolean;
  onSelectCandidate: (candidateId: string) => void;
  onLock: (candidateId: string) => void;
}

export function ComparisonCanvas({
  slot,
  mode,
  backdrop,
  activeCandidate,
  activeSrc,
  comparison,
  viewport,
  flickerRef,
  onSelectCandidate,
  onLock,
}: ComparisonCanvasProps) {
  const { refSrc, refTitle, refLabel, compared } = comparison;
  const { zoom, transform: zoomTransform, gestures } = viewport;
  const lockedId = slot.selection.state === 'locked' ? slot.selection.candidate_id : null;
  const stagedId = slot.selection.state === 'staged' ? slot.selection.candidate_id : null;
  const [wipePercent, setWipePercent] = useState(50);
  const [onionOpacity, setOnionOpacity] = useState(55);

  const wiping = useRef(false);
  function moveDivider(event: PointerEvent<HTMLDivElement>) {
    const bounds = event.currentTarget.getBoundingClientRect();
    if (!bounds.width) return;
    const pct = (100 * (event.clientX - bounds.left)) / bounds.width;
    setWipePercent(Math.max(0, Math.min(100, Math.round(pct * 10) / 10)));
  }
  function endDrag() {
    wiping.current = false;
    gestures.onPointerUp();
  }

  if (mode === 'grid')
    return (
      <div className="compare-quad-grid">
        {refSrc && compared?.slotId !== slot.id ? (
          <div className={`quad-cell is-ref canvas-${backdrop}`}>
            <div className="quad-head">
              <span className="pane-title-anchor">{refTitle}</span>
              <span className="pane-sub">{refLabel ?? '기준'}</span>
            </div>
            <div className="quad-frame">
              <img src={refSrc} alt="REF 기준 이미지" />
            </div>
          </div>
        ) : null}
        {slot.candidates.map((cand) => {
          const src = resolveImageSrc(cand.abs_path);
          const isActive = activeCandidate?.id === cand.id;
          const isCandLocked = lockedId === cand.id;
          const isCandStaged = stagedId === cand.id;
          return (
            <button
              key={cand.id}
              type="button"
              className={`quad-cell canvas-${backdrop}${isActive ? ' active' : ''}${isCandLocked ? ' is-locked' : isCandStaged ? ' is-staged' : ''}`}
              aria-pressed={isActive}
              onClick={(event) => {
                if (event.detail < 2) onSelectCandidate(cand.id);
              }}
              onDoubleClick={() => {
                if (!isCandLocked) onLock(cand.id);
              }}
            >
              <div className="quad-head num">
                <span>
                  {cand.badge}
                  {isCandLocked ? ' · 잠금' : isCandStaged ? ' · 가승인' : ''}
                  {cand.quality_hints?.length ? ` · ${cand.quality_hints[0]}` : ''}
                </span>
                <span className="pane-sub">
                  {cand.backend} · {cand.seed}
                </span>
              </div>
              <div className="quad-frame">
                {src ? <img src={src} alt={`${slot.id} 후보 ${cand.badge}`} /> : null}
              </div>
            </button>
          );
        })}
      </div>
    );
  if (mode === 'wipe' && refSrc && activeSrc)
    return (
      <div className="wipe-stage-wrap">
        <div className="wipe-caption-bar">
          <span className="pane-title-anchor">
            왼쪽 · {refTitle} {refLabel}
          </span>
          <div className="wipe-slider-inline">
            <span className="tone-muted num">커튼 {Math.round(wipePercent)}%</span>
            <input
              type="range"
              min={0}
              max={100}
              step={1}
              aria-label="와이프 커튼 위치"
              value={wipePercent}
              onChange={(e) => setWipePercent(Number(e.target.value))}
            />
          </div>
          <span>
            오른쪽 · 후보 {activeCandidate?.badge ?? ''}
            {zoom > 1 ? ` · ${zoom.toFixed(1)}×` : ''}
          </span>
        </div>
        <div
          className={`wipe-stage canvas-${backdrop}${zoom > 1 ? ' is-zoomed' : ''}`}
          onDoubleClick={gestures.onDoubleClick}
          onPointerDown={(event) => {
            if (
              zoom > 1 &&
              !(event.target instanceof Element && event.target.closest('.wipe-divider'))
            ) {
              gestures.onPointerDown(event);
              return;
            }
            event.currentTarget.setPointerCapture(event.pointerId);
            wiping.current = true;
            moveDivider(event);
          }}
          onPointerMove={(event) =>
            wiping.current ? moveDivider(event) : gestures.onPointerMove(event)
          }
          onPointerUp={endDrag}
          onPointerCancel={endDrag}
          onLostPointerCapture={endDrag}
        >
          <img
            src={activeSrc}
            alt="후보 이미지"
            className="wipe-layer"
            draggable={false}
            style={zoomTransform}
          />
          <div
            className="wipe-clip-wrap"
            style={{ clipPath: `inset(0 ${100 - wipePercent}% 0 0)` }}
          >
            <img
              src={refSrc}
              alt="기준 REF 이미지"
              className="wipe-layer"
              draggable={false}
              style={zoomTransform}
            />
          </div>
          <div className="wipe-divider" style={{ left: `${wipePercent}%` }}>
            <span className="wipe-knob" />
          </div>
        </div>
      </div>
    );
  if (mode === 'onion' && refSrc && activeSrc)
    return (
      <div className="wipe-stage-wrap">
        <div className="wipe-caption-bar">
          <span className="pane-title-anchor">
            어니언 스킨 · {refTitle} + 후보 {activeCandidate?.badge}
          </span>
          <label className="wipe-slider-inline">
            <span className="tone-muted num">후보 불투명도 {onionOpacity}%</span>
            <input
              type="range"
              min={0}
              max={100}
              step={1}
              aria-label="어니언 스킨 후보 불투명도"
              value={onionOpacity}
              onChange={(e) => setOnionOpacity(Number(e.target.value))}
            />
          </label>
          <span className="tone-muted num">
            {zoom > 1 ? `${zoom.toFixed(1)}× · 드래그 이동` : '휠 줌 · 더블클릭 2×'}
          </span>
        </div>
        <div
          className={`onion-stage canvas-${backdrop}${zoom > 1 ? ' is-zoomed' : ''}`}
          {...gestures}
        >
          <img
            src={refSrc}
            alt="기준 REF 레이어"
            className="wipe-layer"
            draggable={false}
            style={zoomTransform}
          />
          <img
            src={activeSrc}
            alt="후보 어니언 오버레이"
            className="wipe-layer"
            draggable={false}
            style={{
              ...zoomTransform,
              opacity: onionOpacity / 100,
            }}
          />
        </div>
      </div>
    );
  return (
    <div className="compare-stage">
      <section className="compare-pane compare-ref">
        <div className="pane-caption">
          <span className="pane-title-anchor">{refTitle}</span>
          <span className="pane-sub">
            {refLabel ? refLabel : slot.is_anchor ? '최상위 기준 앵커' : '참조 이미지 없음'}
          </span>
        </div>
        <div
          className={`pane-frame canvas-${backdrop}${zoom > 1 ? ' is-zoomed' : ''}`}
          {...gestures}
        >
          {refSrc ? (
            <img
              src={refSrc}
              alt={`기준 이미지 ${refLabel ?? ''}`}
              draggable={false}
              style={zoomTransform}
            />
          ) : (
            <div className="pane-empty">
              {slot.is_anchor
                ? '이 슬롯이 파생 감정들의 기준 앵커가 됩니다.'
                : '연결된 REF 앵커가 아직 확정되지 않았습니다.'}
            </div>
          )}
        </div>
      </section>

      <section className="compare-pane compare-candidate">
        <div className="pane-caption">
          <span>
            {flickerRef && refSrc
              ? `${refTitle} 미리보기 (Space 떼면 복귀)`
              : activeCandidate
                ? `후보 ${activeCandidate.badge}${activeCandidate.stage !== 'final' ? ` · ${activeCandidate.stage}` : ''}${zoom > 1 ? ` · ${zoom.toFixed(1)}×` : ''}`
                : '생성된 후보 없음'}
          </span>
          <span className="pane-sub num">
            {activeCandidate
              ? `${activeCandidate.width}×${activeCandidate.height} · ${activeCandidate.backend} · seed ${activeCandidate.seed}${activeCandidate.quality_hints?.length ? ` · ${activeCandidate.quality_hints.join(', ')}` : ''}`
              : 'R 키를 눌러 후보를 생성해 보세요'}
          </span>
        </div>
        <div
          className={`pane-frame canvas-${backdrop}${zoom > 1 ? ' is-zoomed' : ''}`}
          {...gestures}
        >
          {flickerRef && refSrc ? (
            <img src={refSrc} alt="REF 플리커 오버레이" draggable={false} style={zoomTransform} />
          ) : activeSrc ? (
            <img
              src={activeSrc}
              alt={`${slot.id} 후보 ${activeCandidate?.badge ?? ''}`}
              draggable={false}
              style={zoomTransform}
            />
          ) : (
            <div className="pane-empty">아직 이 슬롯에 생성된 후보 이미지가 없어요.</div>
          )}
        </div>
      </section>
    </div>
  );
}
