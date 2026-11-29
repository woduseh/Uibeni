import {
  ChevronLeft,
  ChevronRight,
  Columns2,
  Crop,
  Grid2x2,
  Lock,
  LockOpen,
  RefreshCw,
  SlidersHorizontal,
  Trash2,
  X,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { resolveImageSrc, resolveThumbSrc } from '../api';
import type { CropRect, StudioCandidateView, StudioSlotView } from '../types';
import { CropEditor } from './CropEditor';

type LightboxMode = 'compare' | 'grid' | 'wipe' | 'crop';
type CanvasBackdrop = 'dark' | 'neutral' | 'checker';

interface LightboxModalProps {
  slot: StudioSlotView;
  slotIndex: number;
  totalFiltered: number;
  activeCandidateId: string | null;
  busy: boolean;
  maxAnlas: number;
  autoAdvance: boolean;
  groupSlotCount: number;
  groupLabel?: string;
  onToggleAutoAdvance: (next: boolean) => void;
  onSelectCandidate: (candidateId: string) => void;
  onLock: (candidateId: string) => void;
  onUnlock: () => void;
  onReroll: () => void;
  onReject: (candidateId: string) => void;
  onSaveCrop: (crop: CropRect | null) => Promise<void>;
  onSaveCropBatch: (crop: CropRect | null) => Promise<void>;
  onNavigate: (delta: -1 | 1) => void;
  onClose: () => void;
}

export function LightboxModal({
  slot,
  slotIndex,
  totalFiltered,
  activeCandidateId,
  busy,
  maxAnlas,
  autoAdvance,
  groupSlotCount,
  groupLabel,
  onToggleAutoAdvance,
  onSelectCandidate,
  onLock,
  onUnlock,
  onReroll,
  onReject,
  onSaveCrop,
  onSaveCropBatch,
  onNavigate,
  onClose,
}: LightboxModalProps) {
  const [mode, setMode] = useState<LightboxMode>('compare');
  const [backdrop, setBackdrop] = useState<CanvasBackdrop>('dark');
  const [zoom, setZoom] = useState<1 | 2 | 3>(1);
  const [pan, setPan] = useState<{ x: number; y: number }>({ x: 0, y: 0 });
  const [flickerRef, setFlickerRef] = useState(false);
  const [wipePercent, setWipePercent] = useState(50);

  const shellRef = useRef<HTMLDivElement | null>(null);
  const panDragRef = useRef<{
    startX: number;
    startY: number;
    origX: number;
    origY: number;
  } | null>(null);
  const wipeBoxRef = useRef<HTMLDivElement | null>(null);
  const wipeDraggingRef = useRef(false);

  useEffect(() => {
    shellRef.current?.focus();
  }, []);

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      const target = event.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.tagName === 'SELECT')
      ) {
        return;
      }
      if (event.code === 'Space' && mode === 'compare') {
        event.preventDefault();
        setFlickerRef(true);
        return;
      }
      if (event.key === 'z' || event.key === 'Z') {
        event.preventDefault();
        setZoom((prev) => {
          const next = prev === 1 ? 2 : 1;
          if (next === 1) setPan({ x: 0, y: 0 });
          return next;
        });
        return;
      }
      if (event.key === 'g' || event.key === 'G') {
        event.preventDefault();
        setMode((prev) => (prev === 'grid' ? 'compare' : 'grid'));
        return;
      }
      if (event.key === 'w' || event.key === 'W') {
        if (slot.ref_image_path && slot.candidates.length > 0) {
          event.preventDefault();
          setMode((prev) => (prev === 'wipe' ? 'compare' : 'wipe'));
        }
      }
    }

    function onKeyUp(event: KeyboardEvent) {
      if (event.code === 'Space') {
        setFlickerRef(false);
      }
    }

    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('keyup', onKeyUp);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('keyup', onKeyUp);
    };
  }, [mode, slot.ref_image_path, slot.candidates.length]);

  const activeCandidate: StudioCandidateView | null =
    slot.candidates.find((c) => c.id === activeCandidateId) ?? slot.candidates[0] ?? null;
  const activeSrc = activeCandidate ? resolveImageSrc(activeCandidate.abs_path) : null;
  const refSrc = resolveImageSrc(slot.ref_image_path);

  const isLocked = slot.selection.state === 'locked';
  const lockedId = slot.selection.state === 'locked' ? slot.selection.candidate_id : null;
  const stagedId = slot.selection.state === 'staged' ? slot.selection.candidate_id : null;

  const zoomTransform =
    zoom > 1 ? { transform: `scale(${zoom}) translate(${pan.x}px, ${pan.y}px)` } : undefined;

  function beginPan(event: React.PointerEvent<HTMLDivElement>) {
    if (zoom <= 1) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    panDragRef.current = {
      startX: event.clientX,
      startY: event.clientY,
      origX: pan.x,
      origY: pan.y,
    };
  }

  function movePan(event: React.PointerEvent<HTMLDivElement>) {
    if (!panDragRef.current) return;
    const dx = (event.clientX - panDragRef.current.startX) / zoom;
    const dy = (event.clientY - panDragRef.current.startY) / zoom;
    const bound = 220;
    setPan({
      x: Math.max(-bound, Math.min(bound, panDragRef.current.origX + dx)),
      y: Math.max(-bound, Math.min(bound, panDragRef.current.origY + dy)),
    });
  }

  function endPan(event: React.PointerEvent<HTMLDivElement>) {
    if (panDragRef.current) {
      event.currentTarget.releasePointerCapture(event.pointerId);
      panDragRef.current = null;
    }
  }

  function updateWipeFromPointer(clientX: number) {
    const box = wipeBoxRef.current;
    if (!box) return;
    const bounds = box.getBoundingClientRect();
    if (bounds.width <= 0) return;
    const pct = ((clientX - bounds.left) / bounds.width) * 100;
    setWipePercent(Math.max(0, Math.min(100, Math.round(pct * 10) / 10)));
  }

  return (
    <dialog
      open
      className="modal-backdrop"
      aria-label={`${slot.id} 검수 라이트박스`}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div ref={shellRef} className="lightbox-shell" tabIndex={-1}>
        <header className="lightbox-header">
          <div className="lightbox-title-group">
            <h2>{slot.id}</h2>
            <span className="lightbox-meta num">
              {slotIndex + 1} / {totalFiltered} · {slot.output_rel_path}
              {slot.estimated_anlas > 0 ? ` · 예상 ${slot.estimated_anlas} Anlas` : ' · 무료 생성'}
            </span>
          </div>

          <div className="lightbox-header-controls">
            <div className="segmented-control" role="tablist" aria-label="라이트박스 비교 모드">
              <button
                type="button"
                role="tab"
                aria-selected={mode === 'compare'}
                className={mode === 'compare' ? 'seg-item active' : 'seg-item'}
                onClick={() => setMode('compare')}
              >
                <Columns2 size={15} />
                나란히
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={mode === 'grid'}
                disabled={slot.candidates.length === 0}
                className={mode === 'grid' ? 'seg-item active' : 'seg-item'}
                onClick={() => setMode('grid')}
              >
                <Grid2x2 size={15} />
                2×2 그리드
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={mode === 'wipe'}
                disabled={!activeCandidate || !refSrc}
                className={mode === 'wipe' ? 'seg-item active' : 'seg-item'}
                onClick={() => setMode('wipe')}
              >
                <SlidersHorizontal size={15} />
                와이프
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={mode === 'crop'}
                disabled={!activeCandidate}
                className={mode === 'crop' ? 'seg-item active' : 'seg-item'}
                onClick={() => setMode('crop')}
              >
                <Crop size={15} />
                크롭
              </button>
            </div>

            {mode !== 'crop' ? (
              <div className="segmented-control" role="tablist" aria-label="캔버스 배경톤">
                {(
                  [
                    ['dark', '암실'],
                    ['neutral', '회색'],
                    ['checker', '알파'],
                  ] as const
                ).map(([key, label]) => (
                  <button
                    key={key}
                    type="button"
                    role="tab"
                    aria-selected={backdrop === key}
                    className={backdrop === key ? 'seg-item active' : 'seg-item'}
                    onClick={() => setBackdrop(key)}
                  >
                    {label}
                  </button>
                ))}
              </div>
            ) : null}

            {mode === 'compare' ? (
              <button
                type="button"
                className="icon-btn"
                title={zoom === 1 ? '동기화 확대 (Z)' : `현재 ${zoom}× (클릭 시 전환)`}
                aria-label="동기화 줌 전환"
                onClick={() => {
                  setZoom((prev) => {
                    const next = prev === 1 ? 2 : prev === 2 ? 3 : 1;
                    if (next === 1) setPan({ x: 0, y: 0 });
                    return next;
                  });
                }}
              >
                {zoom > 1 ? <ZoomOut size={17} /> : <ZoomIn size={17} />}
              </button>
            ) : null}

            <div className="nav-pair">
              <button
                type="button"
                className="icon-btn"
                aria-label="이전 슬롯"
                disabled={totalFiltered <= 1}
                onClick={() => onNavigate(-1)}
              >
                <ChevronLeft size={18} />
              </button>
              <button
                type="button"
                className="icon-btn"
                aria-label="다음 슬롯"
                disabled={totalFiltered <= 1}
                onClick={() => onNavigate(1)}
              >
                <ChevronRight size={18} />
              </button>
            </div>

            <button type="button" className="icon-btn" aria-label="닫기" onClick={onClose}>
              <X size={18} />
            </button>
          </div>
        </header>

        <div className="lightbox-body">
          {mode === 'crop' && activeCandidate && activeSrc ? (
            <CropEditor
              key={activeCandidate.id}
              imageSrc={activeSrc}
              imageWidth={activeCandidate.width}
              imageHeight={activeCandidate.height}
              initialCrop={slot.crop}
              saving={busy}
              groupSlotCount={groupSlotCount}
              groupLabel={groupLabel}
              onSave={onSaveCrop}
              onSaveBatch={onSaveCropBatch}
            />
          ) : mode === 'grid' ? (
            <div className="compare-quad-grid">
              {refSrc ? (
                <div className={`quad-cell is-ref canvas-${backdrop}`}>
                  <div className="quad-head">
                    <span className="pane-title-anchor">REF 기준</span>
                    <span className="pane-sub">{slot.ref_label ?? '기준'}</span>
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
                    onClick={() => onSelectCandidate(cand.id)}
                    onDoubleClick={() => onLock(cand.id)}
                  >
                    <div className="quad-head num">
                      <span>
                        {cand.badge}
                        {isCandLocked ? ' · 잠금' : isCandStaged ? ' · 가승인' : ''}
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
          ) : mode === 'wipe' && refSrc && activeSrc ? (
            <div className="wipe-stage-wrap">
              <div className="wipe-caption-bar">
                <span className="pane-title-anchor">왼쪽: REF ({slot.ref_label ?? '기준'})</span>
                <span className="tone-muted num">커튼 위치 {Math.round(wipePercent)}%</span>
                <span>오른쪽: 후보 {activeCandidate?.badge ?? ''}</span>
              </div>
              <div
                ref={wipeBoxRef}
                className={`wipe-stage canvas-${backdrop}`}
                onPointerDown={(event) => {
                  event.currentTarget.setPointerCapture(event.pointerId);
                  wipeDraggingRef.current = true;
                  updateWipeFromPointer(event.clientX);
                }}
                onPointerMove={(event) => {
                  if (wipeDraggingRef.current) {
                    updateWipeFromPointer(event.clientX);
                  }
                }}
                onPointerUp={(event) => {
                  if (wipeDraggingRef.current) {
                    event.currentTarget.releasePointerCapture(event.pointerId);
                    wipeDraggingRef.current = false;
                  }
                }}
              >
                <img src={activeSrc} alt="후보 이미지" className="wipe-layer" draggable={false} />
                <img
                  src={refSrc}
                  alt="기준 REF 이미지"
                  className="wipe-layer wipe-ref-layer"
                  draggable={false}
                  style={{ clipPath: `inset(0 ${100 - wipePercent}% 0 0)` }}
                />
                <div className="wipe-divider" style={{ left: `${wipePercent}%` }}>
                  <span className="wipe-knob" />
                </div>
              </div>
            </div>
          ) : (
            <div className="compare-stage">
              <section className="compare-pane compare-ref">
                <div className="pane-caption">
                  <span className="pane-title-anchor">REF 기준</span>
                  <span className="pane-sub">
                    {slot.ref_label
                      ? slot.ref_label
                      : slot.is_anchor
                        ? '최상위 기준 앵커'
                        : '참조 이미지 없음'}
                  </span>
                </div>
                <div
                  className={`pane-frame canvas-${backdrop}${zoom > 1 ? ' is-zoomed' : ''}`}
                  onPointerDown={beginPan}
                  onPointerMove={movePan}
                  onPointerUp={endPan}
                >
                  {refSrc ? (
                    <img
                      src={refSrc}
                      alt={`기준 이미지 ${slot.ref_label ?? ''}`}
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
                      ? 'REF 플리커 미리보기 (Space 떼면 복귀)'
                      : activeCandidate
                        ? `후보 ${activeCandidate.badge}${zoom > 1 ? ` · ${zoom}×` : ''}`
                        : '생성된 후보 없음'}
                  </span>
                  <span className="pane-sub num">
                    {activeCandidate
                      ? `${activeCandidate.width}×${activeCandidate.height} · ${activeCandidate.backend} · seed ${activeCandidate.seed}`
                      : 'R 키를 눌러 후보를 생성해 보세요'}
                  </span>
                </div>
                <div
                  className={`pane-frame canvas-${backdrop}${zoom > 1 ? ' is-zoomed' : ''}`}
                  onPointerDown={beginPan}
                  onPointerMove={movePan}
                  onPointerUp={endPan}
                >
                  {flickerRef && refSrc ? (
                    <img
                      src={refSrc}
                      alt="REF 플리커 오버레이"
                      draggable={false}
                      style={zoomTransform}
                    />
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
          )}
        </div>

        <footer className="lightbox-footer">
          <div className="filmstrip" aria-label="후보 목록">
            {slot.candidates.length === 0 ? (
              <span className="filmstrip-empty">후보 없음</span>
            ) : (
              slot.candidates.map((cand) => {
                const thumbSrc = resolveThumbSrc(cand);
                const isActive = activeCandidate?.id === cand.id;
                const isCandLocked = lockedId === cand.id;
                const isCandStaged = stagedId === cand.id;
                return (
                  <button
                    key={cand.id}
                    type="button"
                    aria-pressed={isActive}
                    className={`film-thumb${isActive ? ' active' : ''}${isCandLocked ? ' is-locked' : isCandStaged ? ' is-staged' : ''}`}
                    onClick={() => onSelectCandidate(cand.id)}
                  >
                    {thumbSrc ? <img src={thumbSrc} alt={`후보 ${cand.badge}`} /> : null}
                    <span className="film-label num">
                      {cand.badge}
                      {isCandLocked ? ' 잠금' : isCandStaged ? ' 가승인' : ''}
                    </span>
                  </button>
                );
              })
            )}
          </div>

          <div className="lightbox-actions">
            <div className="lightbox-left-meta">
              <span className="shortcut-legend">
                1~9 선택 · Space REF 깜빡이 · Z 줌 · G 2×2 · W 와이프 · Enter 잠금 · ←/→ 이동
              </span>
              <label className="anchor-toggle">
                <input
                  type="checkbox"
                  checked={autoAdvance}
                  onChange={(event) => onToggleAutoAdvance(event.target.checked)}
                />
                <span>잠금 후 다음 미확정 이동</span>
              </label>
            </div>

            <div className="action-buttons">
              {activeCandidate && !isLocked ? (
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={busy}
                  onClick={() => onReject(activeCandidate.id)}
                >
                  <Trash2 size={15} />
                  폐기 (X)
                </button>
              ) : null}

              <button
                type="button"
                className="btn-secondary"
                disabled={busy || isLocked}
                title={
                  isLocked
                    ? '잠긴 슬롯은 먼저 잠금을 해제해야 리롤할 수 있습니다.'
                    : `현재 Anlas 상한: ${maxAnlas}`
                }
                onClick={onReroll}
              >
                <RefreshCw size={15} />
                리롤 (R)
              </button>

              {isLocked ? (
                <button type="button" className="btn-secondary" disabled={busy} onClick={onUnlock}>
                  <LockOpen size={15} />
                  잠금 해제 (U)
                </button>
              ) : null}

              {activeCandidate ? (
                <button
                  type="button"
                  className="btn-primary"
                  disabled={busy || (isLocked && lockedId === activeCandidate.id)}
                  onClick={() => onLock(activeCandidate.id)}
                >
                  <Lock size={15} />
                  {isLocked && lockedId === activeCandidate.id
                    ? '최종 잠금됨'
                    : '최종 잠금 (Enter)'}
                </button>
              ) : null}
            </div>
          </div>
        </footer>
      </div>
    </dialog>
  );
}
