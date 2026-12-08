import { AlertTriangle, Play, Sparkles, X } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import type { StudioSlotView } from '../types';

export type BatchLaunchKind = 'enqueue' | 'refine';
export type BatchLaunchScope = 'selected' | 'filtered' | 'all';

const SOFT_BATCH_WARN_IMAGES = 64;

interface BatchLaunchPopoverProps {
  kind: BatchLaunchKind;
  allSlots: StudioSlotView[];
  filteredSlots: StudioSlotView[];
  selectedSlotIds: ReadonlySet<string>;
  hasActiveFilter: boolean;
  maxAnlas: number;
  busy: boolean;
  onUpdateMaxAnlas: (next: number) => void;
  onConfirm: (opts: {
    slotIds: string[];
    samplesPerSlot: number;
    maxAnlas: number;
    maxImages?: number;
  }) => void;
  onClose: () => void;
}

function isEligibleSlot(slot: StudioSlotView, kind: BatchLaunchKind): boolean {
  if (slot.selection.state === 'locked') return false;
  if (kind === 'refine') {
    return slot.selection.state === 'staged';
  }
  return slot.selection.state === 'empty';
}

export function BatchLaunchPopover({
  kind,
  allSlots,
  filteredSlots,
  selectedSlotIds,
  hasActiveFilter,
  maxAnlas,
  busy,
  onUpdateMaxAnlas,
  onConfirm,
  onClose,
}: BatchLaunchPopoverProps) {
  const popoverRef = useRef<HTMLElement | null>(null);

  const selectedEligible = useMemo(() => {
    if (selectedSlotIds.size === 0) return [];
    return allSlots.filter((s) => {
      if (!selectedSlotIds.has(s.id)) return false;
      if (s.selection.state === 'locked') return false;
      return kind === 'refine' ? s.selection.state === 'staged' : true;
    });
  }, [allSlots, selectedSlotIds, kind]);

  const filteredEligible = useMemo(
    () => filteredSlots.filter((s) => isEligibleSlot(s, kind)),
    [filteredSlots, kind],
  );

  const allEligible = useMemo(
    () => allSlots.filter((s) => isEligibleSlot(s, kind)),
    [allSlots, kind],
  );

  const defaultScope: BatchLaunchScope =
    selectedEligible.length > 0
      ? 'selected'
      : hasActiveFilter && filteredEligible.length > 0
        ? 'filtered'
        : 'all';

  const [scope, setScope] = useState<BatchLaunchScope>(defaultScope);
  const [samplesPerSlot, setSamplesPerSlot] = useState<number>(1);

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.key === 'Escape') {
        event.preventDefault();
        onClose();
      }
    }
    function onPointerDown(event: MouseEvent) {
      const target = event.target as HTMLElement | null;
      if (target?.closest('.batch-trigger-anchor, .selection-bar')) {
        return;
      }
      if (popoverRef.current && !popoverRef.current.contains(event.target as Node)) {
        onClose();
      }
    }
    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('mousedown', onPointerDown);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('mousedown', onPointerDown);
    };
  }, [onClose]);

  const effectiveScope: BatchLaunchScope =
    scope === 'selected' && selectedEligible.length === 0
      ? defaultScope
      : scope === 'filtered' && !hasActiveFilter
        ? defaultScope
        : scope;

  const targetSlots =
    effectiveScope === 'selected'
      ? selectedEligible
      : effectiveScope === 'filtered'
        ? filteredEligible
        : allEligible;

  const totalImages = targetSlots.length * samplesPerSlot;
  const estimatedAnlas = useMemo(() => {
    if (kind === 'refine') return 0;
    return targetSlots.reduce((sum, s) => sum + s.estimated_anlas * samplesPerSlot, 0);
  }, [kind, targetSlots, samplesPerSlot]);

  const overBudget = estimatedAnlas > maxAnlas;
  const overBatchWarning = totalImages > SOFT_BATCH_WARN_IMAGES;
  const canLaunch = !busy && targetSlots.length > 0 && !overBudget;

  return (
    <section
      ref={popoverRef}
      aria-label={kind === 'enqueue' ? '일괄 생성 확인' : '일괄 리파인 확인'}
      className="batch-popover"
    >
      <div className="batch-popover-head">
        <div className="batch-popover-title">
          {kind === 'enqueue' ? <Play size={14} /> : <Sparkles size={14} />}
          <strong>{kind === 'enqueue' ? '배치 생성 확인' : '2단계 리파인 확인'}</strong>
        </div>
        <button type="button" className="icon-btn" aria-label="팝오버 닫기" onClick={onClose}>
          <X size={15} />
        </button>
      </div>

      <div className="batch-popover-section">
        <span className="batch-popover-label">대상 범위</span>
        <div className="segmented-control" role="tablist" aria-label="배치 대상 범위">
          {selectedEligible.length > 0 ? (
            <button
              type="button"
              role="tab"
              aria-selected={effectiveScope === 'selected'}
              className={effectiveScope === 'selected' ? 'seg-item active' : 'seg-item'}
              onClick={() => setScope('selected')}
            >
              선택됨 ({selectedEligible.length})
            </button>
          ) : null}
          {hasActiveFilter ? (
            <button
              type="button"
              role="tab"
              aria-selected={effectiveScope === 'filtered'}
              className={effectiveScope === 'filtered' ? 'seg-item active' : 'seg-item'}
              onClick={() => setScope('filtered')}
            >
              현재 필터 ({filteredEligible.length})
            </button>
          ) : null}
          <button
            type="button"
            role="tab"
            aria-selected={effectiveScope === 'all'}
            className={effectiveScope === 'all' ? 'seg-item active' : 'seg-item'}
            onClick={() => setScope('all')}
          >
            전체 {kind === 'enqueue' ? '미선정' : '가승인'} ({allEligible.length})
          </button>
        </div>
      </div>

      <div className="batch-popover-section">
        <span className="batch-popover-label">슬롯당 샘플 수</span>
        <div className="segmented-control" role="tablist" aria-label="슬롯당 샘플 수">
          {[1, 2, 3, 4].map((n) => (
            <button
              key={n}
              type="button"
              role="tab"
              aria-selected={samplesPerSlot === n}
              className={samplesPerSlot === n ? 'seg-item active' : 'seg-item'}
              onClick={() => setSamplesPerSlot(n)}
            >
              {n}장
            </button>
          ))}
        </div>
      </div>

      <div className="batch-popover-summary num">
        <span>대상 {targetSlots.length}슬롯</span>
        <span>총 {totalImages}장</span>
        {kind === 'enqueue' ? (
          <span className={overBudget ? 'tone-beni' : 'tone-ok'}>
            예상 {estimatedAnlas} / 상한 {maxAnlas} Anlas
          </span>
        ) : (
          <span className="tone-muted">상한 {maxAnlas} Anlas</span>
        )}
      </div>

      {overBatchWarning ? (
        <div className="batch-popover-warn">
          <AlertTriangle size={14} />
          <span>
            대량 배치({totalImages}장)입니다. 확인 후 그대로 큐에 등록하거나 범위·샘플 수를 줄일 수
            있어요.
          </span>
        </div>
      ) : null}

      {overBudget ? (
        <div className="batch-popover-warn">
          <AlertTriangle size={14} />
          <span>
            예상 비용({estimatedAnlas} Anlas)이 현재 상한({maxAnlas})을 초과해요.
          </span>
          <button
            type="button"
            className="bar-action"
            onClick={() => onUpdateMaxAnlas(estimatedAnlas)}
          >
            상한을 {estimatedAnlas}로 올리기
          </button>
        </div>
      ) : null}

      <div className="batch-popover-actions">
        <button type="button" className="btn-secondary" onClick={onClose}>
          취소
        </button>
        <button
          type="button"
          className="btn-primary"
          disabled={!canLaunch}
          onClick={() =>
            onConfirm({
              slotIds: targetSlots.map((s) => s.id),
              samplesPerSlot,
              maxAnlas,
              ...(overBatchWarning ? { maxImages: totalImages } : {}),
            })
          }
        >
          {kind === 'enqueue' ? <Play size={14} /> : <Sparkles size={14} />}
          <span>{totalImages}장 큐에 등록</span>
        </button>
      </div>
    </section>
  );
}
