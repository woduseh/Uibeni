import {
  AlertTriangle,
  ChevronLeft,
  ChevronRight,
  Columns2,
  Crop,
  Grid2x2,
  History,
  Info,
  Layers,
  Lock,
  LockOpen,
  RefreshCw,
  RotateCcw,
  SlidersHorizontal,
  Square,
  Trash2,
  X,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { resolveImageSrc, resolveThumbSrc } from '../api';
import { computeRecipeDiff } from '../boardLogic';
import type {
  CropRect,
  ExplainedSlotSpec,
  JobParamsOverride,
  LivePreviewEvent,
  LiveProgressInfo,
  RerollOptions,
  StudioCandidateView,
  StudioSlotView,
  ToastItem,
} from '../types';
import { CropEditor } from './CropEditor';
import { ToastStack } from './ToastStack';

export type LightboxMode = 'compare' | 'grid' | 'wipe' | 'onion' | 'crop';
type CanvasBackdrop = 'dark' | 'neutral' | 'checker';
type InspectorTab = 'recipe' | 'prompt';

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
  livePreview?: LivePreviewEvent;
  slotProgress?: LiveProgressInfo | null;
  onToggleAutoAdvance: (next: boolean) => void;
  onSelectCandidate: (candidateId: string) => void;
  onLock: (candidateId: string) => void;
  onUnlock: () => void;
  onReroll: (options?: Partial<RerollOptions>) => void;
  onReject: (candidateId: string) => void;
  onUnreject: (candidateId: string) => Promise<void>;
  onListRejected: () => Promise<StudioCandidateView[]>;
  onExplainSlot?: (slotId: string) => Promise<ExplainedSlotSpec | null>;
  onCancelSlotJob?: () => void;
  onSaveCrop: (crop: CropRect | null) => Promise<void>;
  onSaveCropBatch: (crop: CropRect | null) => Promise<void>;
  onNavigate: (delta: -1 | 1) => void;
  onModeChange?: (mode: LightboxMode) => void;
  onClose: () => void;
  toasts?: ToastItem[];
  onDismissToast?: (id: string) => void;
}

function clampPan(x: number, y: number, zoom: number): { x: number; y: number } {
  const bound = Math.max(120, (zoom - 1) * 260);
  return {
    x: Math.max(-bound, Math.min(bound, x)),
    y: Math.max(-bound, Math.min(bound, y)),
  };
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
  livePreview,
  slotProgress,
  onToggleAutoAdvance,
  onSelectCandidate,
  onLock,
  onUnlock,
  onReroll,
  onReject,
  onUnreject,
  onListRejected,
  onExplainSlot,
  onCancelSlotJob,
  onSaveCrop,
  onSaveCropBatch,
  onNavigate,
  onModeChange,
  onClose,
  toasts = [],
  onDismissToast,
}: LightboxModalProps) {
  const [mode, setMode] = useState<LightboxMode>('compare');
  const [backdrop, setBackdrop] = useState<CanvasBackdrop>('dark');
  const [zoom, setZoom] = useState<number>(1);
  const [pan, setPan] = useState<{ x: number; y: number }>({ x: 0, y: 0 });
  const [flickerRef, setFlickerRef] = useState(false);
  const [wipePercent, setWipePercent] = useState(50);
  const [onionOpacity, setOnionOpacity] = useState(55);

  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>('recipe');
  const [diffCandidateId, setDiffCandidateId] = useState<string>('');
  const [onlyDiffs, setOnlyDiffs] = useState(false);
  const [explainedSlot, setExplainedSlot] = useState<ExplainedSlotSpec | null>(null);
  const [loadingExplain, setLoadingExplain] = useState(false);
  const [explainError, setExplainError] = useState<string | null>(null);

  const [lockSeed, setLockSeed] = useState(true);
  const [overridePrimary, setOverridePrimary] = useState('');
  const [overrideSecondary, setOverrideSecondary] = useState('');

  const [rejectedOpen, setRejectedOpen] = useState(false);
  const [rejectedItems, setRejectedItems] = useState<StudioCandidateView[]>([]);
  const [loadingRejected, setLoadingRejected] = useState(false);

  const prevSlotIdRef = useRef<string>(slot.id);

  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const lightboxBodyRef = useRef<HTMLDivElement | null>(null);
  const zoomStateRef = useRef({ zoom: 1, pan: { x: 0, y: 0 } });
  zoomStateRef.current = { zoom, pan };

  const panDragRef = useRef<{
    startX: number;
    startY: number;
    origX: number;
    origY: number;
  } | null>(null);
  const wipeBoxRef = useRef<HTMLDivElement | null>(null);
  const wipeDraggingRef = useRef(false);

  useEffect(() => {
    onModeChange?.(mode);
  }, [mode, onModeChange]);

  useEffect(() => {
    const body = lightboxBodyRef.current;
    if (!body) return;
    if (mode !== 'compare' && mode !== 'wipe' && mode !== 'onion') return;

    function onNativeWheel(event: WheelEvent) {
      const target = event.target as HTMLElement | null;
      const frame = target?.closest('.pane-frame, .wipe-stage, .onion-stage') as HTMLElement | null;
      if (!frame) return;
      event.preventDefault();
      const bounds = frame.getBoundingClientRect();
      const cx = event.clientX - bounds.left - bounds.width / 2;
      const cy = event.clientY - bounds.top - bounds.height / 2;
      const factor = event.deltaY < 0 ? 1.22 : 1 / 1.22;
      const { zoom: curZoom, pan: curPan } = zoomStateRef.current;
      const nextZoom = Math.max(1, Math.min(4, Math.round(curZoom * factor * 100) / 100));
      if (nextZoom <= 1.04) {
        setZoom(1);
        setPan({ x: 0, y: 0 });
        return;
      }
      const deltaInv = 1 / nextZoom - 1 / curZoom;
      setZoom(nextZoom);
      setPan(clampPan(curPan.x + cx * deltaInv, curPan.y + cy * deltaInv, nextZoom));
    }

    body.addEventListener('wheel', onNativeWheel, { passive: false });
    return () => body.removeEventListener('wheel', onNativeWheel);
  }, [mode]);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (dialog && !dialog.open) {
      dialog.showModal();
    }
    return () => {
      if (dialog?.open) {
        dialog.close();
      }
    };
  }, []);

  useEffect(() => {
    if (prevSlotIdRef.current === slot.id) return;
    prevSlotIdRef.current = slot.id;
    setZoom(1);
    setPan({ x: 0, y: 0 });
    setFlickerRef(false);
    setDiffCandidateId('');
    setOverridePrimary('');
    setOverrideSecondary('');
    setRejectedOpen(false);
    setRejectedItems([]);
    setExplainedSlot(null);
    setExplainError(null);
    setMode((prev) => {
      if (
        (prev === 'wipe' || prev === 'onion') &&
        (!slot.ref_image_path || slot.candidates.length === 0)
      ) {
        return 'compare';
      }
      if ((prev === 'grid' || prev === 'crop') && slot.candidates.length === 0) {
        return 'compare';
      }
      return prev;
    });
  }, [slot.id, slot.ref_image_path, slot.candidates.length]);

  useEffect(() => {
    if (!inspectorOpen || inspectorTab !== 'prompt' || !onExplainSlot) return;
    let alive = true;
    setLoadingExplain(true);
    setExplainError(null);
    void onExplainSlot(slot.id)
      .then((spec) => {
        if (alive) setExplainedSlot(spec);
      })
      .catch((err) => {
        if (alive) setExplainError(String(err));
      })
      .finally(() => {
        if (alive) setLoadingExplain(false);
      });
    return () => {
      alive = false;
    };
  }, [inspectorOpen, inspectorTab, slot.id, onExplainSlot]);

  const activeCandidate: StudioCandidateView | null =
    slot.candidates.find((c) => c.id === activeCandidateId) ?? slot.candidates[0] ?? null;
  const activeSrc = activeCandidate ? resolveImageSrc(activeCandidate.abs_path) : null;
  const refSrc = resolveImageSrc(slot.ref_image_path);
  const isCancelling = slot.active_job_status === 'cancelling';
  const isGenerating =
    slot.active_job_status === 'running' || slot.active_job_status === 'submitting' || isCancelling;
  const livePreviewSrc =
    isGenerating && livePreview ? `data:${livePreview.mime};base64,${livePreview.data_b64}` : null;

  const isLocked = slot.selection.state === 'locked';
  const lockedId = slot.selection.state === 'locked' ? slot.selection.candidate_id : null;
  const stagedId = slot.selection.state === 'staged' ? slot.selection.candidate_id : null;
  const isActiveCandLocked = Boolean(
    activeCandidate && isLocked && lockedId === activeCandidate.id,
  );

  const otherCandidates = useMemo(
    () => slot.candidates.filter((c) => c.id !== activeCandidate?.id),
    [slot.candidates, activeCandidate?.id],
  );
  const diffTarget = useMemo(
    () => otherCandidates.find((c) => c.id === diffCandidateId) ?? null,
    [otherCandidates, diffCandidateId],
  );
  const recipeRows = useMemo(() => {
    if (!activeCandidate) return [];
    const rows = computeRecipeDiff(activeCandidate, diffTarget);
    return diffTarget && onlyDiffs ? rows.filter((r) => r.changed) : rows;
  }, [activeCandidate, diffTarget, onlyDiffs]);

  useEffect(() => {
    if (!rejectedOpen) return;
    if (slot.rejected_count === 0) {
      setRejectedItems([]);
      return;
    }
    let alive = true;
    setLoadingRejected(true);
    void onListRejected()
      .then((list) => {
        if (alive) setRejectedItems(list);
      })
      .finally(() => {
        if (alive) setLoadingRejected(false);
      });
    return () => {
      alive = false;
    };
  }, [rejectedOpen, slot.rejected_count, onListRejected]);

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      if (mode === 'crop') return;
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
          const next = prev < 1.5 ? 2 : prev < 2.5 ? 3 : 1;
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
        return;
      }
      if (event.key === 'o' || event.key === 'O') {
        if (slot.ref_image_path && slot.candidates.length > 0) {
          event.preventDefault();
          setMode((prev) => (prev === 'onion' ? 'compare' : 'onion'));
        }
        return;
      }
      if (event.key === 'i' || event.key === 'I') {
        event.preventDefault();
        setInspectorOpen((prev) => !prev);
      }
    }

    function onKeyUp(event: KeyboardEvent) {
      if (event.code === 'Space') {
        setFlickerRef(false);
      }
    }

    function onWindowBlur() {
      setFlickerRef(false);
    }

    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('keyup', onKeyUp);
    window.addEventListener('blur', onWindowBlur);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('keyup', onKeyUp);
      window.removeEventListener('blur', onWindowBlur);
    };
  }, [mode, slot.ref_image_path, slot.candidates.length]);

  const zoomTransform =
    zoom > 1 ? { transform: `scale(${zoom}) translate(${pan.x}px, ${pan.y}px)` } : undefined;
  const zoomableMode = mode === 'compare' || mode === 'wipe' || mode === 'onion';

  function resetZoom() {
    setZoom(1);
    setPan({ x: 0, y: 0 });
  }

  function handleDoubleClickZoom() {
    if (zoom > 1.05) {
      resetZoom();
    } else {
      setZoom(2);
      setPan({ x: 0, y: 0 });
    }
  }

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
    setPan(clampPan(panDragRef.current.origX + dx, panDragRef.current.origY + dy, zoom));
  }

  function endPan(event: React.PointerEvent<HTMLDivElement>) {
    if (panDragRef.current) {
      if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
        event.currentTarget.releasePointerCapture(event.pointerId);
      }
      panDragRef.current = null;
    }
  }

  function endWipeOrPan(event: React.PointerEvent<HTMLDivElement>) {
    if (panDragRef.current) {
      endPan(event);
      return;
    }
    if (wipeDraggingRef.current) {
      if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
        event.currentTarget.releasePointerCapture(event.pointerId);
      }
      wipeDraggingRef.current = false;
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

  const isComfyBackend = (activeCandidate?.backend ?? '').toLowerCase() === 'comfyui';

  function handleSubmitVariantReroll(event: React.FormEvent) {
    event.preventDefault();
    const paramsOverride: JobParamsOverride = {};
    const p1 = overridePrimary.trim() ? Number(overridePrimary) : Number.NaN;
    const p2 = overrideSecondary.trim() ? Number(overrideSecondary) : Number.NaN;
    if (isComfyBackend) {
      if (Number.isFinite(p1)) paramsOverride.cfg = p1;
      if (Number.isFinite(p2)) paramsOverride.denoise = p2;
    } else {
      if (Number.isFinite(p1)) paramsOverride.scale = p1;
      if (Number.isFinite(p2)) paramsOverride.strength = p2;
    }
    const hasOverride = Object.keys(paramsOverride).length > 0;
    onReroll({
      samplesPerSlot: 1,
      maxAnlas,
      seed: lockSeed && activeCandidate ? activeCandidate.seed : null,
      paramsOverride: hasOverride ? paramsOverride : null,
    });
  }

  const stepCurrent = livePreview?.step ?? slotProgress?.step ?? 0;
  const stepMax = livePreview?.max_steps ?? slotProgress?.max_steps ?? 0;

  return (
    <dialog
      ref={dialogRef}
      className="modal-backdrop"
      aria-label={`${slot.id} 검수 라이트박스`}
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div className="lightbox-shell">
        <header className="lightbox-header">
          <div className="lightbox-title-group">
            <h2>{slot.id}</h2>
            <span className="lightbox-meta num">
              {slotIndex + 1} / {totalFiltered} · {slot.output_rel_path}
              {slot.estimated_anlas > 0 ? ` · 예상 ${slot.estimated_anlas} Anlas` : ' · 무료 생성'}
              {zoom > 1 ? ` · ${zoom.toFixed(1)}×` : ''}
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
                2×2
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
                aria-selected={mode === 'onion'}
                disabled={!activeCandidate || !refSrc}
                className={mode === 'onion' ? 'seg-item active' : 'seg-item'}
                onClick={() => setMode('onion')}
              >
                <Layers size={15} />
                어니언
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

            {zoomableMode ? (
              <button
                type="button"
                className="icon-btn"
                title={
                  zoom <= 1
                    ? '동기화 확대 (Z 또는 마우스 휠)'
                    : `현재 ${zoom.toFixed(1)}× (클릭 전환)`
                }
                aria-label="동기화 줌 전환"
                onClick={() => {
                  if (zoom < 1.5) {
                    setZoom(2);
                  } else if (zoom < 2.5) {
                    setZoom(3);
                  } else {
                    resetZoom();
                  }
                }}
              >
                {zoom > 1 ? <ZoomOut size={17} /> : <ZoomIn size={17} />}
              </button>
            ) : null}

            <button
              type="button"
              className={`icon-btn${inspectorOpen ? ' is-active' : ''}`}
              title="레시피 · 파라미터 Diff · 시드 변형 (I)"
              aria-label="레시피 및 파라미터 비교"
              aria-pressed={inspectorOpen}
              onClick={() => setInspectorOpen((prev) => !prev)}
            >
              <Info size={17} />
            </button>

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

        {isGenerating ? (
          <div className="lightbox-live-banner">
            <span className="num">
              {isCancelling
                ? '취소 요청됨 · 전송 완료된 결과를 후보로 보존 중'
                : `실시간 생성 중${stepMax > 0 ? ` · ${stepCurrent}/${stepMax} 스텝` : ''}${slotProgress?.node ? ` (${slotProgress.node})` : ''}`}
            </span>
            {onCancelSlotJob && !isCancelling ? (
              <button
                type="button"
                className="btn-secondary btn-danger btn-compact"
                disabled={busy}
                onClick={onCancelSlotJob}
              >
                <Square size={12} />
                <span>초반 컷 중단</span>
              </button>
            ) : null}
          </div>
        ) : null}

        <div className={`lightbox-workspace${inspectorOpen ? ' has-inspector' : ''}`}>
          <div ref={lightboxBodyRef} className="lightbox-body">
            {mode === 'crop' && activeCandidate && activeSrc ? (
              <CropEditor
                slotId={slot.id}
                candidateId={activeCandidate.id}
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
            ) : mode === 'wipe' && refSrc && activeSrc ? (
              <div className="wipe-stage-wrap">
                <div className="wipe-caption-bar">
                  <span className="pane-title-anchor">왼쪽: REF ({slot.ref_label ?? '기준'})</span>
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
                    오른쪽: 후보 {activeCandidate?.badge ?? ''}
                    {zoom > 1 ? ` · ${zoom.toFixed(1)}×` : ''}
                  </span>
                </div>
                <div
                  ref={wipeBoxRef}
                  className={`wipe-stage canvas-${backdrop}${zoom > 1 ? ' is-zoomed' : ''}`}
                  onDoubleClick={handleDoubleClickZoom}
                  onPointerDown={(event) => {
                    if (zoom > 1) {
                      beginPan(event);
                      return;
                    }
                    event.currentTarget.setPointerCapture(event.pointerId);
                    wipeDraggingRef.current = true;
                    updateWipeFromPointer(event.clientX);
                  }}
                  onPointerMove={(event) => {
                    if (panDragRef.current) {
                      movePan(event);
                      return;
                    }
                    if (wipeDraggingRef.current) {
                      updateWipeFromPointer(event.clientX);
                    }
                  }}
                  onPointerUp={endWipeOrPan}
                  onPointerCancel={endWipeOrPan}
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
                  <div
                    className="wipe-divider"
                    style={{ left: `${wipePercent}%` }}
                    onPointerDown={(event) => {
                      event.stopPropagation();
                      event.currentTarget.setPointerCapture(event.pointerId);
                      wipeDraggingRef.current = true;
                      updateWipeFromPointer(event.clientX);
                    }}
                    onPointerMove={(event) => {
                      if (wipeDraggingRef.current) {
                        event.stopPropagation();
                        updateWipeFromPointer(event.clientX);
                      }
                    }}
                    onPointerUp={(event) => {
                      if (wipeDraggingRef.current) {
                        event.stopPropagation();
                        if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
                          event.currentTarget.releasePointerCapture(event.pointerId);
                        }
                        wipeDraggingRef.current = false;
                      }
                    }}
                    onPointerCancel={(event) => {
                      if (wipeDraggingRef.current) {
                        event.stopPropagation();
                        if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
                          event.currentTarget.releasePointerCapture(event.pointerId);
                        }
                        wipeDraggingRef.current = false;
                      }
                    }}
                  >
                    <span className="wipe-knob" />
                  </div>
                </div>
              </div>
            ) : mode === 'onion' && refSrc && activeSrc ? (
              <div className="wipe-stage-wrap">
                <div className="wipe-caption-bar">
                  <span className="pane-title-anchor">
                    어니언 스킨: REF + 후보 {activeCandidate?.badge}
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
                  onDoubleClick={handleDoubleClickZoom}
                  onPointerDown={beginPan}
                  onPointerMove={movePan}
                  onPointerUp={endPan}
                  onPointerCancel={endPan}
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
                    onDoubleClick={handleDoubleClickZoom}
                    onPointerDown={beginPan}
                    onPointerMove={movePan}
                    onPointerUp={endPan}
                    onPointerCancel={endPan}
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
                          ? `후보 ${activeCandidate.badge}${activeCandidate.stage !== 'final' ? ` · ${activeCandidate.stage}` : ''}${zoom > 1 ? ` · ${zoom.toFixed(1)}×` : ''}`
                          : livePreviewSrc
                            ? `라이브 프리뷰 (${stepCurrent}/${stepMax})`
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
                    onDoubleClick={handleDoubleClickZoom}
                    onPointerDown={beginPan}
                    onPointerMove={movePan}
                    onPointerUp={endPan}
                    onPointerCancel={endPan}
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
                    ) : livePreviewSrc ? (
                      <img
                        src={livePreviewSrc}
                        alt={`${slot.id} 실시간 생성 프리뷰`}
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

          {inspectorOpen ? (
            <aside className="lightbox-inspector" aria-label="레시피 및 프롬프트 진단 패널">
              <div
                className="segmented-control inspector-tabs"
                role="tablist"
                aria-label="인스펙터 탭"
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={inspectorTab === 'recipe'}
                  className={inspectorTab === 'recipe' ? 'seg-item active' : 'seg-item'}
                  onClick={() => setInspectorTab('recipe')}
                >
                  레시피 · 변형
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={inspectorTab === 'prompt'}
                  className={inspectorTab === 'prompt' ? 'seg-item active' : 'seg-item'}
                  onClick={() => setInspectorTab('prompt')}
                >
                  프롬프트 · 린트
                </button>
              </div>

              {inspectorTab === 'prompt' ? (
                <div className="inspector-section">
                  <h3>컴파일된 프롬프트 · 진단</h3>
                  {loadingExplain ? (
                    <p className="tone-muted">슬롯 프롬프트를 컴파일하고 있어요...</p>
                  ) : explainError ? (
                    <p className="tone-beni">{explainError}</p>
                  ) : explainedSlot ? (
                    <div className="prompt-explain-stack">
                      <div className="prompt-meta-line num tone-muted">
                        <span>프로필: {explainedSlot.profile ?? '없음'}</span>
                        <span>예상 {explainedSlot.estimated_anlas}A</span>
                      </div>

                      {explainedSlot.lint_warnings && explainedSlot.lint_warnings.length > 0 ? (
                        <div className="prompt-lint-box">
                          <div className="prompt-block-label tone-warn">
                            <AlertTriangle size={13} />
                            <span>린트 경고 ({explainedSlot.lint_warnings.length}건)</span>
                          </div>
                          <ul className="prompt-lint-list">
                            {explainedSlot.lint_warnings.map((w, idx) => (
                              <li key={`${w.scope}-${w.tag}-${idx}`}>
                                <strong>{w.tag}</strong> ({w.code}): {w.message}
                                {w.suggestions && w.suggestions.length > 0
                                  ? ` → ${w.suggestions.join(', ')}`
                                  : ''}
                              </li>
                            ))}
                          </ul>
                        </div>
                      ) : (
                        <p className="tone-ok prompt-clean-note">태그 린트 경고가 없어요.</p>
                      )}

                      {explainedSlot.compiled?.backend === 'novelai' ? (
                        <>
                          <div className="prompt-block">
                            <span className="prompt-block-label">
                              Base Caption ({explainedSlot.compiled.effective_model},{' '}
                              {explainedSlot.compiled.width}×{explainedSlot.compiled.height},{' '}
                              {explainedSlot.compiled.effective_steps} steps)
                            </span>
                            <pre className="prompt-pre">{explainedSlot.compiled.base_caption}</pre>
                          </div>
                          {explainedSlot.compiled.characters?.map((ch, idx) => (
                            <div key={`char-${idx}`} className="prompt-block">
                              <span className="prompt-block-label">Character #{idx + 1}</span>
                              <pre className="prompt-pre">{ch.prompt}</pre>
                              {ch.negative_prompt ? (
                                <pre className="prompt-pre is-neg">{ch.negative_prompt}</pre>
                              ) : null}
                            </div>
                          ))}
                          {explainedSlot.compiled.negative_prompt ? (
                            <div className="prompt-block">
                              <span className="prompt-block-label">Negative Prompt</span>
                              <pre className="prompt-pre is-neg">
                                {explainedSlot.compiled.negative_prompt}
                              </pre>
                            </div>
                          ) : null}
                        </>
                      ) : explainedSlot.compiled?.backend === 'comfyui' ? (
                        <div className="prompt-block">
                          <span className="prompt-block-label">
                            ComfyUI ({explainedSlot.compiled.workflow_rel_path})
                          </span>
                          <dl className="recipe-list">
                            {explainedSlot.compiled.bindings.map((b, idx) => (
                              <div key={`${b.node_id}-${b.field}-${idx}`} className="recipe-row">
                                <dt>
                                  {b.node_id}.{b.field} ({b.kind})
                                </dt>
                                <dd className="num">
                                  {typeof b.value === 'string' ? b.value : JSON.stringify(b.value)}
                                </dd>
                              </div>
                            ))}
                          </dl>
                        </div>
                      ) : (
                        <p className="tone-muted">컴파일된 백엔드 스펙이 없어요.</p>
                      )}
                    </div>
                  ) : (
                    <p className="tone-muted">프롬프트 진단을 불러올 수 없어요.</p>
                  )}
                </div>
              ) : (
                <>
                  <div className="inspector-section">
                    <div className="inspector-head">
                      <h3>레시피 · 파라미터 비교</h3>
                      {otherCandidates.length > 0 ? (
                        <select
                          aria-label="비교할 후보 선택"
                          value={diffCandidateId}
                          onChange={(e) => setDiffCandidateId(e.target.value)}
                        >
                          <option value="">현재 후보만</option>
                          {otherCandidates.map((c) => (
                            <option key={c.id} value={c.id}>
                              vs {c.badge} ({c.seed})
                            </option>
                          ))}
                        </select>
                      ) : null}
                    </div>

                    {diffTarget ? (
                      <label className="switch-row">
                        <input
                          type="checkbox"
                          checked={onlyDiffs}
                          onChange={(e) => setOnlyDiffs(e.target.checked)}
                        />
                        <span>달라진 항목만 보기</span>
                      </label>
                    ) : null}

                    {activeCandidate ? (
                      <dl className="recipe-list">
                        {recipeRows.map((row) => (
                          <div
                            key={row.key}
                            className={`recipe-row${row.changed ? ' is-changed' : ''}`}
                          >
                            <dt>{row.key}</dt>
                            <dd className="num">
                              <span>{row.left}</span>
                              {diffTarget && row.changed ? (
                                <span className="recipe-diff-other">vs {row.right}</span>
                              ) : null}
                            </dd>
                          </div>
                        ))}
                      </dl>
                    ) : (
                      <p className="tone-muted">표시할 후보 레시피가 없습니다.</p>
                    )}
                  </div>

                  {activeCandidate && !isLocked ? (
                    <form
                      className="inspector-section variant-form"
                      onSubmit={handleSubmitVariantReroll}
                    >
                      <h3>시드 고정 · 변형 리롤</h3>
                      <label className="switch-row">
                        <input
                          type="checkbox"
                          checked={lockSeed}
                          onChange={(e) => setLockSeed(e.target.checked)}
                        />
                        <span className="num">시드 고정 ({activeCandidate.seed})</span>
                      </label>
                      <div className="variant-grid">
                        <label className="field-stack">
                          <span>{isComfyBackend ? 'CFG (선택)' : 'Scale (선택)'}</span>
                          <input
                            type="number"
                            step="0.1"
                            min={0}
                            max={isComfyBackend ? 30 : 10}
                            placeholder={isComfyBackend ? '예: 5.5' : '예: 5.2'}
                            value={overridePrimary}
                            onChange={(e) => setOverridePrimary(e.target.value)}
                          />
                        </label>
                        <label className="field-stack">
                          <span>{isComfyBackend ? 'Denoise (선택)' : 'Strength (선택)'}</span>
                          <input
                            type="number"
                            step="0.02"
                            min={0.01}
                            max={isComfyBackend ? 1 : 0.99}
                            placeholder={isComfyBackend ? '예: 0.55' : '예: 0.60'}
                            value={overrideSecondary}
                            onChange={(e) => setOverrideSecondary(e.target.value)}
                          />
                        </label>
                      </div>
                      <button type="submit" className="btn-secondary" disabled={busy}>
                        <RefreshCw size={14} />
                        <span>이 설정으로 1장 리롤</span>
                      </button>
                    </form>
                  ) : null}
                </>
              )}
            </aside>
          ) : null}
        </div>

        <footer className="lightbox-footer">
          <div className="filmstrip-bar">
            <div className="filmstrip" aria-label="후보 목록">
              {slot.candidates.length === 0 ? (
                <span className="filmstrip-empty">후보 없음</span>
              ) : (
                slot.candidates.map((cand) => {
                  const thumbSrc = resolveThumbSrc(cand);
                  const isActive = activeCandidate?.id === cand.id;
                  const isCandLocked = lockedId === cand.id;
                  const isCandStaged = stagedId === cand.id;
                  const hasWarn = (cand.quality_hints?.length ?? 0) > 0;
                  return (
                    <button
                      key={cand.id}
                      type="button"
                      aria-pressed={isActive}
                      className={`film-thumb${isActive ? ' active' : ''}${isCandLocked ? ' is-locked' : isCandStaged ? ' is-staged' : ''}`}
                      onClick={() => onSelectCandidate(cand.id)}
                    >
                      {thumbSrc ? <img src={thumbSrc} alt={`후보 ${cand.badge}`} /> : null}
                      <span className={`film-label num${hasWarn ? ' tone-warn' : ''}`}>
                        {cand.badge}
                        {isCandLocked
                          ? ' 잠금'
                          : isCandStaged
                            ? ' 가승인'
                            : hasWarn
                              ? ` ${cand.quality_hints?.[0]}`
                              : ''}
                      </span>
                    </button>
                  );
                })
              )}
            </div>

            {slot.rejected_count > 0 ? (
              <button
                type="button"
                className={`btn-secondary rejected-toggle-btn${rejectedOpen ? ' is-active' : ''}`}
                onClick={() => setRejectedOpen((prev) => !prev)}
              >
                <History size={14} />
                <span className="num">폐기됨 {slot.rejected_count}</span>
              </button>
            ) : null}
          </div>

          {rejectedOpen ? (
            <div className="rejected-tray" aria-label="폐기된 후보 복원 트레이">
              {loadingRejected ? (
                <span className="tone-muted">폐기 후보를 불러오는 중...</span>
              ) : rejectedItems.length === 0 ? (
                <span className="tone-muted">폐기된 후보가 없습니다.</span>
              ) : (
                rejectedItems.map((cand) => {
                  const src = resolveThumbSrc(cand);
                  return (
                    <div key={cand.id} className="rejected-item">
                      {src ? <img src={src} alt={`폐기 후보 ${cand.seed}`} /> : null}
                      <div className="rejected-item-meta num">
                        <span>seed {cand.seed}</span>
                        <button
                          type="button"
                          className="bar-action"
                          disabled={busy}
                          onClick={() => void onUnreject(cand.id)}
                        >
                          <RotateCcw size={12} />
                          <span>복원</span>
                        </button>
                      </div>
                    </div>
                  );
                })
              )}
            </div>
          ) : null}

          <div className="lightbox-actions">
            <div className="lightbox-left-meta">
              <span className="shortcut-legend">
                1~9 선택 · Space 깜빡이 · Z/휠 줌 · W 와이프 · O 어니언 · I 레시피 · Enter 잠금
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
              {activeCandidate && !isActiveCandLocked ? (
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={busy}
                  title={
                    isLocked
                      ? '잠금 선정본이 아닌 비선정 후보를 폐기합니다'
                      : '현재 후보를 폐기합니다 (X)'
                  }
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
                onClick={() => onReroll()}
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
      {onDismissToast ? <ToastStack toasts={toasts} onDismiss={onDismissToast} /> : null}
    </dialog>
  );
}
