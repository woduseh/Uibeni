import {
  Check,
  ChevronLeft,
  ChevronRight,
  Columns2,
  Crop,
  Grid2x2,
  Info,
  Layers,
  Lock,
  LockOpen,
  RefreshCw,
  SlidersHorizontal,
  Square,
  Trash2,
  Undo2,
  X,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { displayedCandidate } from '../boardLogic';
import { resolveImageSrc } from '../client';
import { useCandidateComparison } from '../hooks/useCandidateComparison';
import { useCanvasZoom } from '../hooks/useCanvasZoom';
import { useReviewShortcuts } from '../hooks/useReviewShortcuts';
import type {
  CropRect,
  ExplainedSlotSpec,
  IngestCandidateOptions,
  RerollOptions,
  StudioCandidateView,
  StudioSlotView,
  ToastItem,
} from '../types';
import { CandidateStrip } from './CandidateStrip';
import { ComparisonCanvas } from './ComparisonCanvas';
import { CropEditor } from './CropEditor';
import { LightboxInspector } from './LightboxInspector';
import { PUBLISH_LABELS } from './ReviewScopeFilter';
import { ToastStack } from './ToastStack';

export type LightboxMode = 'compare' | 'grid' | 'wipe' | 'onion' | 'crop';
export type CanvasBackdrop = 'dark' | 'neutral' | 'checker';

interface LightboxModalProps {
  slot: StudioSlotView;
  allSlots?: StudioSlotView[];
  onInspectCandidate?: (slotId: string, candidateId: string) => void;
  slotIndex: number;
  totalFiltered: number;
  activeCandidateId: string | null;
  busy: boolean;
  maxAnlas: number;
  autoAdvance: boolean;
  stageOnClick: boolean;
  groupSlotCount: number;
  groupLabel?: string;
  onToggleAutoAdvance: (next: boolean) => void;
  onToggleStageOnClick: (next: boolean) => void;
  onSelectCandidate: (candidateId: string) => void;
  onStage: (candidateId: string) => void;
  onUnstage: () => void;
  onLock: (candidateId: string) => void;
  onUnlock: () => void;
  onReroll: (options?: Partial<RerollOptions>) => void;
  onReject: (candidateId: string) => void;
  onUnreject: (candidateId: string) => Promise<void>;
  onListRejected: () => Promise<StudioCandidateView[]>;
  onIngest?: (options: IngestCandidateOptions) => Promise<string | null>;
  onPickImageFile?: () => Promise<string | null>;
  onExplainSlot?: (slotId: string) => Promise<ExplainedSlotSpec | null>;
  onCancelSlotJob?: () => void;
  onSaveCrop: (crop: CropRect | null) => Promise<boolean>;
  onSaveCropBatch: (crop: CropRect | null) => Promise<boolean>;
  onNavigate: (delta: -1 | 1) => void;
  onClose: () => void;
  toasts?: ToastItem[];
  onDismissToast?: (id: string) => void;
}

export function LightboxModal({
  slot,
  allSlots,
  onInspectCandidate,
  slotIndex,
  totalFiltered,
  activeCandidateId,
  busy,
  maxAnlas,
  autoAdvance,
  stageOnClick,
  groupSlotCount,
  groupLabel,
  onToggleAutoAdvance,
  onToggleStageOnClick,
  onSelectCandidate,
  onStage,
  onUnstage,
  onLock,
  onUnlock,
  onReroll,
  onReject,
  onUnreject,
  onListRejected,
  onIngest,
  onPickImageFile,
  onExplainSlot,
  onCancelSlotJob,
  onSaveCrop,
  onSaveCropBatch,
  onNavigate,
  onClose,
  toasts = [],
  onDismissToast,
}: LightboxModalProps) {
  const [mode, setMode] = useState<LightboxMode>('compare');
  const [backdrop, setBackdrop] = useState<CanvasBackdrop>('dark');
  const [flickerRef, setFlickerRef] = useState(false);
  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [pendingIngestPreview, setPendingIngestPreview] = useState<{
    slotId: string;
    candidateId: string;
  } | null>(null);
  const dialogRef = useRef<HTMLDialogElement | null>(null);

  const activeCandidate = displayedCandidate(slot, activeCandidateId);
  const activeSrc = resolveImageSrc(activeCandidate?.abs_path);
  const comparison = useCandidateComparison(slot, allSlots, activeCandidate);
  const { choices: comparisons, compared, refSrc, incomplete } = comparison;
  const viewport = useCanvasZoom(slot.id);
  const { zoom, cycleZoom, bodyRef: lightboxBodyRef } = viewport;
  const zoomableMode = mode === 'compare' || mode === 'wipe' || mode === 'onion';

  useLayoutEffect(() => {
    const dialog = dialogRef.current;
    if (dialog && !dialog.open) {
      dialog.showModal();
      dialog.focus({ preventScroll: true });
    }
    return () => {
      if (dialog?.open) {
        dialog.close();
      }
    };
  }, []);

  useEffect(() => {
    if (!activeSrc || ((mode === 'wipe' || mode === 'onion') && !refSrc)) setMode('compare');
  }, [activeSrc, refSrc, mode]);

  useEffect(() => {
    if (!pendingIngestPreview) return;
    if (pendingIngestPreview.slotId !== slot.id) {
      setPendingIngestPreview(null);
      return;
    }
    if (slot.candidates.some((c) => c.id === pendingIngestPreview.candidateId)) {
      const targetId = pendingIngestPreview.candidateId;
      setPendingIngestPreview(null);
      onInspectCandidate?.(slot.id, targetId);
    }
  }, [pendingIngestPreview, slot.id, slot.candidates, onInspectCandidate]);

  const isCancelling = slot.active_job_status === 'cancelling';
  const isGenerating =
    slot.active_job_status === 'running' || slot.active_job_status === 'submitting' || isCancelling;

  const isLocked = slot.selection.state === 'locked';
  const isStaged = slot.selection.state === 'staged';
  const lockedId = slot.selection.state === 'locked' ? slot.selection.candidate_id : null;
  const stagedId = slot.selection.state === 'staged' ? slot.selection.candidate_id : null;
  const isActiveCandLocked = Boolean(
    activeCandidate && isLocked && lockedId === activeCandidate.id,
  );
  const isActiveCandStaged = Boolean(
    activeCandidate && isStaged && stagedId === activeCandidate.id,
  );

  function focusDialog() {
    dialogRef.current?.focus({ preventScroll: true });
  }
  function pick(candidateId: string) {
    onSelectCandidate(candidateId);
    focusDialog();
  }
  function inspectNext(delta: -1 | 1) {
    const count = slot.candidates.length;
    if (count < 2 || !onInspectCandidate) return;
    const current = slot.candidates.findIndex((c) => c.id === activeCandidate?.id);
    onInspectCandidate(slot.id, slot.candidates[(current + delta + count) % count].id);
    focusDialog();
  }
  useReviewShortcuts(true, (key, event) => {
    if (key === 'escape') {
      event.preventDefault();
      onClose();
      return;
    }
    if (mode === 'crop') return;
    if (event.code === 'Space' && mode === 'compare' && refSrc) {
      event.preventDefault();
      setFlickerRef(true);
    } else if (flickerRef) {
      return;
    } else if (key === 'z' && zoomableMode) {
      cycleZoom();
    } else if (key === 'g' && activeCandidate) {
      setMode(mode === 'grid' ? 'compare' : 'grid');
    } else if ((key === 'w' || key === 'o') && refSrc && activeCandidate) {
      const next = key === 'w' ? 'wipe' : 'onion';
      setMode(mode === next ? 'compare' : next);
    } else if (key === 'i') {
      setInspectorOpen((prev) => !prev);
    } else if ((key === 'arrowup' || key === 'arrowdown') && onInspectCandidate) {
      event.preventDefault();
      inspectNext(key === 'arrowup' ? -1 : 1);
    } else if (key === 'arrowleft' || key === 'arrowright') {
      event.preventDefault();
      onNavigate(key === 'arrowleft' ? -1 : 1);
      focusDialog();
    } else if (/^[1-9]$/.test(key)) {
      const candidate = slot.candidates[Number(key) - 1];
      if (candidate && (!busy || isLocked || !stageOnClick)) {
        pick(candidate.id);
      }
    } else if (!busy) {
      if (key === 'enter' && activeCandidate && !isActiveCandLocked) {
        event.preventDefault();
        onLock(activeCandidate.id);
      } else if (key === 's' && activeCandidate && !isLocked && !isActiveCandStaged) {
        onStage(activeCandidate.id);
      } else if (key === 'u' && isLocked) {
        onUnlock();
      } else if (key === 'u' && isStaged) {
        onUnstage();
      } else if (key === 'r' && !isLocked) {
        onReroll();
      } else if ((key === 'x' || key === 'delete') && activeCandidate && !isActiveCandLocked) {
        onReject(activeCandidate.id);
      }
    }
  });

  useEffect(() => {
    function onKeyUp(event: KeyboardEvent) {
      if (event.code === 'Space') setFlickerRef(false);
    }
    function onWindowBlur() {
      setFlickerRef(false);
    }
    window.addEventListener('keyup', onKeyUp);
    window.addEventListener('blur', onWindowBlur);
    return () => {
      window.removeEventListener('keyup', onKeyUp);
      window.removeEventListener('blur', onWindowBlur);
    };
  }, []);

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
              {` · 예상 ${slot.estimated_anlas} Anlas`}
              {slot.publish_state ? ` · ${PUBLISH_LABELS[slot.publish_state]}` : ''}
              {slot.anchor_changed ? ' · 선정본 앵커 변경' : ''}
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
                onClick={cycleZoom}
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
                onClick={() => {
                  onNavigate(-1);
                  focusDialog();
                }}
              >
                <ChevronLeft size={18} />
              </button>
              <button
                type="button"
                className="icon-btn"
                aria-label="다음 슬롯"
                disabled={totalFiltered <= 1}
                onClick={() => {
                  onNavigate(1);
                  focusDialog();
                }}
              >
                <ChevronRight size={18} />
              </button>
            </div>

            <button type="button" className="icon-btn" aria-label="닫기" onClick={onClose}>
              <X size={18} />
            </button>
          </div>
        </header>

        {mode !== 'crop' && activeCandidate && (comparisons.length > 0 || incomplete) ? (
          <div className="comparison-source">
            {comparisons.length > 0 ? (
              <label>
                <span>비교 기준</span>
                <select
                  value={compared?.candidate.id ?? ''}
                  onChange={(event) => comparison.choose(event.target.value)}
                >
                  {slot.ref_image_path ? (
                    <option value="">REF · {slot.ref_label ?? '기준 이미지'}</option>
                  ) : null}
                  {comparisons.map(({ candidate, slotId, label }) => (
                    <option key={candidate.id} value={candidate.id}>
                      {label} · {slotId} {candidate.badge} · {candidate.backend}
                    </option>
                  ))}
                </select>
              </label>
            ) : null}
            {compared && onInspectCandidate ? (
              <button
                type="button"
                className="bar-action"
                title="선정 상태를 바꾸지 않고 이 후보를 열어요"
                onClick={() => {
                  comparison.swap();
                  onInspectCandidate(compared.slotId, compared.candidate.id);
                  focusDialog();
                }}
              >
                기준 후보 열기 <ChevronRight size={13} />
              </button>
            ) : null}
            {incomplete ? (
              <span className="tone-warn">이전 후보를 모두 찾을 수 없어요.</span>
            ) : null}
          </div>
        ) : null}

        {isGenerating ? (
          <div className="lightbox-live-banner">
            <span className="num">
              {isCancelling ? '취소 요청됨 · 전송 완료된 결과를 후보로 보존 중' : '실시간 생성 중'}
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
            ) : (
              <ComparisonCanvas
                slot={slot}
                mode={mode}
                backdrop={backdrop}
                activeCandidate={activeCandidate}
                activeSrc={activeSrc}
                comparison={comparison}
                viewport={viewport}
                flickerRef={flickerRef}
                onSelectCandidate={pick}
                onLock={onLock}
              />
            )}
          </div>

          <LightboxInspector
            slot={slot}
            activeCandidate={activeCandidate}
            inspectorOpen={inspectorOpen}
            onExplainSlot={onExplainSlot}
            maxAnlas={maxAnlas}
            busy={busy}
            onReroll={onReroll}
          />
        </div>

        <footer className="lightbox-footer">
          <CandidateStrip
            key={slot.id}
            slot={slot}
            activeCandidate={activeCandidate}
            busy={busy}
            stageOnClick={stageOnClick}
            onSelectCandidate={pick}
            onListRejected={onListRejected}
            onUnreject={onUnreject}
            onIngest={
              onIngest
                ? async (opts) => {
                    const createdId = await onIngest(opts);
                    if (createdId) {
                      setPendingIngestPreview({
                        slotId: slot.id,
                        candidateId: createdId,
                      });
                      focusDialog();
                      return true;
                    }
                    return false;
                  }
                : undefined
            }
            onPickImageFile={onPickImageFile}
          />
          <div className="lightbox-actions">
            <div className="lightbox-left-meta">
              <span className="shortcut-legend">
                ← → 슬롯 · ↑ ↓ 미리보기 ·{' '}
                {isLocked ? '1~9 전환' : stageOnClick ? '1~9 가승인' : '1~9 미리보기'} · Space 비교
                · Z/휠 줌 · W 와이프 · O 어니언 · I 레시피
              </span>
              <label
                className="anchor-toggle"
                title="켜면 후보 클릭과 숫자 1~9로 바로 가승인하고, 끄면 미리보기만 전환해요"
              >
                <input
                  type="checkbox"
                  checked={stageOnClick}
                  onChange={(event) => onToggleStageOnClick(event.target.checked)}
                />
                <span>클릭 시 바로 가승인</span>
              </label>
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
                  disabled={busy || flickerRef}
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
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={busy || flickerRef}
                  onClick={onUnlock}
                >
                  <LockOpen size={15} />
                  잠금 해제 (U)
                </button>
              ) : null}

              {isStaged ? (
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={busy || flickerRef}
                  title="가승인을 취소하고 미선정 상태로 되돌립니다 (U)"
                  onClick={onUnstage}
                >
                  <Undo2 size={15} />
                  가승인 해제 (U)
                </button>
              ) : null}

              {activeCandidate && !isLocked && !isActiveCandStaged ? (
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={busy || flickerRef}
                  title="현재 후보를 가승인(staged)합니다 (S)"
                  onClick={() => onStage(activeCandidate.id)}
                >
                  <Check size={15} />
                  {isStaged ? `${activeCandidate.badge}로 가승인 변경 (S)` : '가승인 (S)'}
                </button>
              ) : null}

              {activeCandidate ? (
                <button
                  type="button"
                  className="btn-primary"
                  disabled={busy || flickerRef || isActiveCandLocked}
                  onClick={() => onLock(activeCandidate.id)}
                >
                  <Lock size={15} />
                  {isActiveCandLocked
                    ? '최종 잠금됨'
                    : isLocked
                      ? `${activeCandidate.badge}로 잠금 변경 (Enter)`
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
