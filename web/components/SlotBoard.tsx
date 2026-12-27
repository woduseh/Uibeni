import { Anchor, Check, FileDiff, GitBranch, Lock, Sparkles, Square } from 'lucide-react';
import { memo, useEffect, useMemo, useRef } from 'react';
import {
  type MatrixLayout,
  buildMatrixLayout,
  buildSlotSections,
  displayedCandidate,
  slotSelectionCandidateId,
} from '../boardLogic';
import { resolveImageSrc, resolveThumbSrc } from '../client';
import { computeCroppedAspectRatio } from '../cropMath';
import type { MatrixDensity, StudioCandidateView, StudioSlotView } from '../types';

export type BoardViewMode = 'matrix' | 'grid';

interface SlotBoardProps {
  slots: StudioSlotView[];
  allSlots: StudioSlotView[];
  axes: Record<string, string[]>;
  matrixLayout?: MatrixLayout | null;
  viewMode: BoardViewMode;
  density: MatrixDensity;
  rowAxis: string;
  colAxis: string;
  focusedSlotId: string | null;
  selectedSlotIds?: ReadonlySet<string>;
  previewCandidateBySlot: Record<string, string>;
  onChangeRowAxis: (axis: string) => void;
  onChangeColAxis: (axis: string) => void;
  onPreviewCandidate: (slotId: string, candidateId: string) => void;
  onFocusSlot: (slotId: string) => void;
  onToggleSelectSlot?: (slotId: string, opts: { shift: boolean }) => void;
  onOpenSlot: (slot: StudioSlotView, candidateId?: string) => void;
  onCancelSlotJob?: (slotId: string) => void;
}

export function slotStatusText(slot: StudioSlotView): string {
  if (slot.has_uncertain_job) return '확인 필요';
  if (slot.active_job_status === 'cancelling') return '결과 보존 중';
  if (slot.active_job_status === 'running' || slot.active_job_status === 'submitting') {
    return '생성 중';
  }
  if (slot.active_job_status === 'queued') return '대기 중';
  if (slot.active_job_status === 'waiting_anchor') return '앵커 대기';
  if (slot.selection.state === 'locked') return '잠금';
  if (slot.selection.state === 'staged') {
    return slot.has_unreviewed_refine ? '리파인 대기' : '가승인';
  }
  return '미선정';
}

export function slotRailClass(slot: StudioSlotView): string {
  if (slot.has_uncertain_job) return 'rail-uncertain';
  if (slot.selection.state === 'locked') return 'rail-locked';
  if (slot.selection.state === 'staged') return 'rail-staged';
  return 'rail-empty';
}

function candidateCueLabel(
  cand: StudioCandidateView | null,
): { text: string; warn: boolean } | null {
  if (!cand) return null;
  const firstHint = cand.quality_hints?.[0];
  if (firstHint) {
    return { text: firstHint, warn: true };
  }
  if (cand.backend.toLowerCase() === 'nanobanana') return { text: 'NB', warn: false };
  if (cand.stage === 'ingest') return { text: '편집본', warn: false };
  if (cand.stage === 'refine') {
    return { text: 'refine', warn: false };
  }
  return null;
}

interface SlotCardProps
  extends Pick<
    SlotBoardProps,
    'onPreviewCandidate' | 'onFocusSlot' | 'onToggleSelectSlot' | 'onOpenSlot' | 'onCancelSlotJob'
  > {
  slot: StudioSlotView;
  compact?: boolean;
  compactTitle?: string;
  isFocused: boolean;
  isSelected?: boolean;
  previewCandidateId?: string;
}

const SlotCard = memo(function SlotCard({
  slot,
  compact = false,
  compactTitle,
  isFocused,
  isSelected = false,
  previewCandidateId,
  onPreviewCandidate,
  onFocusSlot,
  onToggleSelectSlot,
  onOpenSlot,
  onCancelSlotJob,
}: SlotCardProps) {
  const cardRef = useRef<HTMLElement | null>(null);
  useEffect(() => {
    if (isFocused) {
      cardRef.current?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    }
  }, [isFocused]);

  const selectedId = slotSelectionCandidateId(slot);
  const previewCand = displayedCandidate(slot, previewCandidateId);
  const showingAlternative =
    previewCand && previewCand.id !== (selectedId ?? slot.candidates[0]?.id);
  const winnerBadge =
    showingAlternative && selectedId && !slot.active_job_status && !slot.has_uncertain_job
      ? slot.candidates.find((candidate) => candidate.id === selectedId)?.badge
      : null;
  const isCancelling = slot.active_job_status === 'cancelling';
  const isGenerating =
    slot.active_job_status === 'running' || slot.active_job_status === 'submitting' || isCancelling;
  const previewSrc = resolveThumbSrc(previewCand);
  const rail = slotRailClass(slot);
  const baseCue = candidateCueLabel(previewCand);
  const cue = baseCue ?? (slot.has_unreviewed_refine ? { text: 'NEW refine', warn: false } : null);

  const cropPreview =
    slot.crop && previewSrc
      ? {
          aspectRatio: computeCroppedAspectRatio(
            slot.crop,
            previewCand?.width ?? 4,
            previewCand?.height ?? 5,
          ),
          imgStyle: {
            width: `${(1 / slot.crop.w) * 100}%`,
            height: `${(1 / slot.crop.h) * 100}%`,
            left: `${-(slot.crop.x / slot.crop.w) * 100}%`,
            top: `${-(slot.crop.y / slot.crop.h) * 100}%`,
          },
        }
      : undefined;

  const displayTitle = compact ? (compactTitle ?? slot.id) : slot.id;

  return (
    <article
      ref={cardRef}
      data-slot-id={slot.id}
      className={`slot-tile ${rail}${isFocused ? ' is-focused' : ''}${isSelected ? ' is-selected' : ''}${compact ? ' is-compact' : ''}`}
      onMouseDown={() => onFocusSlot(slot.id)}
      onClick={(event) => {
        if (onToggleSelectSlot && (event.ctrlKey || event.metaKey || event.shiftKey)) {
          event.preventDefault();
          onToggleSelectSlot(slot.id, { shift: event.shiftKey });
          return;
        }
        onOpenSlot(slot, previewCand?.id);
      }}
    >
      <div className="tile-stage">
        {previewSrc ? (
          cropPreview ? (
            <div className="tile-crop-letterbox">
              <div
                className="tile-crop-preview"
                data-crop-aspect={cropPreview.aspectRatio.toFixed(4)}
                style={{
                  aspectRatio: String(cropPreview.aspectRatio),
                  width: cropPreview.aspectRatio >= 0.8 ? '100%' : 'auto',
                  height: cropPreview.aspectRatio >= 0.8 ? 'auto' : '100%',
                }}
              >
                <img src={previewSrc} alt={slot.id} loading="lazy" style={cropPreview.imgStyle} />
              </div>
            </div>
          ) : (
            <img src={previewSrc} alt={slot.id} loading="lazy" className="tile-image" />
          )
        ) : (
          <div className="tile-empty">
            <span>{slot.is_anchor ? '앵커 후보 대기' : '후보 대기'}</span>
          </div>
        )}

        {showingAlternative ? (
          <span className="tile-preview-badge num">{previewCand.badge} 미리보기</span>
        ) : null}
        {onToggleSelectSlot ? (
          <button
            type="button"
            className={`tile-select-check${isSelected ? ' is-checked' : ''}`}
            aria-label={isSelected ? `${slot.id} 선택 해제` : `${slot.id} 다중 선택`}
            aria-pressed={isSelected}
            onFocus={() => onFocusSlot(slot.id)}
            title="클릭하여 다중 선택 (Ctrl/Shift+클릭 지원)"
            onClick={(event) => {
              event.stopPropagation();
              onFocusSlot(slot.id);
              onToggleSelectSlot(slot.id, { shift: event.shiftKey });
            }}
          >
            {isSelected ? <Check size={12} /> : null}
          </button>
        ) : null}

        {isGenerating ? (
          <div className="tile-live-bar" onClick={(event) => event.stopPropagation()}>
            <div className="tile-live-meta num">
              <span>{isCancelling ? '결과 보존 중' : '생성 중'}</span>
              {onCancelSlotJob && !isCancelling ? (
                <button
                  type="button"
                  className="tile-cut-btn"
                  title="이 슬롯 생성을 중단합니다 (전송 완료된 NovelAI 결과는 후보로 보존)"
                  onClick={() => onCancelSlotJob(slot.id)}
                >
                  <Square size={10} />
                  <span>컷</span>
                </button>
              ) : null}
            </div>
          </div>
        ) : slot.candidates.length > 1 ? (
          <div
            className="tile-quick-dots"
            onClick={(event) => event.stopPropagation()}
            aria-label={`${slot.id} 후보 빠른 미리보기`}
          >
            {slot.candidates.slice(0, 6).map((cand) => {
              const active = previewCand?.id === cand.id;
              return (
                <button
                  key={cand.id}
                  type="button"
                  className={`quick-dot${active ? ' active' : ''}`}
                  title={`후보 ${cand.badge} 미리보기`}
                  aria-pressed={active}
                  onMouseEnter={() => onPreviewCandidate(slot.id, cand.id)}
                  onFocus={() => {
                    onFocusSlot(slot.id);
                    onPreviewCandidate(slot.id, cand.id);
                  }}
                  onClick={() => {
                    onFocusSlot(slot.id);
                    onPreviewCandidate(slot.id, cand.id);
                  }}
                  onKeyDown={(event) => {
                    if (event.key === 'Enter' && !event.repeat) {
                      event.preventDefault();
                      onOpenSlot(slot, previewCand?.id);
                    }
                  }}
                >
                  <span className="sr-only">{cand.badge}</span>
                </button>
              );
            })}
          </div>
        ) : null}
      </div>

      <div className="tile-info">
        <div className="tile-title-row">
          <h3 className="tile-id" title={slot.id}>
            <button
              type="button"
              className="tile-title-btn"
              onFocus={() => onFocusSlot(slot.id)}
              onClick={(event) => {
                if (onToggleSelectSlot && (event.ctrlKey || event.metaKey || event.shiftKey)) {
                  return;
                }
                event.stopPropagation();
                onOpenSlot(slot, previewCand?.id);
              }}
            >
              {displayTitle}
            </button>
          </h3>
          <span className="tile-count num">
            {slot.anchor_changed ? (
              <span className="tile-alert" title="선정본 생성에 사용한 앵커가 변경됐어요">
                <GitBranch size={13} aria-hidden="true" />
                <span className="sr-only">앵커 변경</span>
              </span>
            ) : null}
            {slot.publish_state === 'changed' ? (
              <span
                className="tile-alert"
                title="마지막 배포 이후 선정·크롭 또는 출력 설정이 달라졌어요"
              >
                <FileDiff size={13} aria-hidden="true" />
                <span className="sr-only">배포 후 변경</span>
              </span>
            ) : null}
            {slot.candidates.length}
          </span>
        </div>

        <div className="tile-status-row">
          <span className={`tile-status ${rail}`}>
            {slot.selection.state === 'locked' ? <Lock size={13} /> : null}
            {slot.selection.state === 'staged' ? <Sparkles size={13} /> : null}
            {slot.is_anchor ? <Anchor size={13} /> : null}
            <span>
              {slotStatusText(slot)}
              {winnerBadge ? ` ${winnerBadge}` : ''}
            </span>
          </span>
          <span className={`tile-sub num${cue?.warn ? ' tone-warn' : ''}`}>
            {cue
              ? cue.text
              : slot.crop
                ? '크롭'
                : slot.estimated_anlas > 0
                  ? `${slot.estimated_anlas}A`
                  : `d${slot.depth}`}
          </span>
        </div>
      </div>
    </article>
  );
});

const MATRIX_COL_TRACK: Record<MatrixDensity, string> = {
  s: 'minmax(128px, 168px)',
  m: 'minmax(176px, 240px)',
  l: 'minmax(236px, 1fr)',
};

const MATRIX_ROW_HEAD_WIDTH: Record<MatrixDensity, number> = {
  s: 138,
  m: 168,
  l: 192,
};

export const SlotBoard = memo(function SlotBoard({
  slots,
  allSlots,
  axes,
  matrixLayout: precomputedMatrixLayout,
  viewMode,
  density,
  rowAxis,
  colAxis,
  focusedSlotId,
  selectedSlotIds,
  previewCandidateBySlot,
  onChangeRowAxis,
  onChangeColAxis,
  onPreviewCandidate,
  onFocusSlot,
  onToggleSelectSlot,
  onOpenSlot,
  onCancelSlotJob,
}: SlotBoardProps) {
  const axisNames = useMemo(() => Object.keys(axes), [axes]);
  const computedMatrixLayout: MatrixLayout | null = useMemo(() => {
    if (precomputedMatrixLayout !== undefined) return precomputedMatrixLayout;
    if (viewMode !== 'matrix' || axisNames.length < 2) return null;
    return buildMatrixLayout(slots, allSlots, axes, rowAxis, colAxis);
  }, [
    precomputedMatrixLayout,
    viewMode,
    axisNames.length,
    slots,
    allSlots,
    axes,
    rowAxis,
    colAxis,
  ]);

  const matrixLayout = computedMatrixLayout;
  const slotSections = useMemo(
    () => (!matrixLayout && viewMode === 'matrix' ? buildSlotSections(slots, allSlots) : []),
    [matrixLayout, viewMode, slots, allSlots],
  );
  const standaloneSections = useMemo(
    () =>
      matrixLayout && matrixLayout.standalone.length > 0
        ? buildSlotSections(matrixLayout.standalone, allSlots)
        : [],
    [matrixLayout, allSlots],
  );
  function renderSlot(slot: StudioSlotView, compactTitle?: string) {
    return (
      <SlotCard
        key={slot.id}
        slot={slot}
        compact={compactTitle !== undefined}
        compactTitle={compactTitle}
        isFocused={focusedSlotId === slot.id}
        isSelected={selectedSlotIds?.has(slot.id) ?? false}
        previewCandidateId={previewCandidateBySlot[slot.id]}
        onPreviewCandidate={onPreviewCandidate}
        onFocusSlot={onFocusSlot}
        onToggleSelectSlot={onToggleSelectSlot}
        onOpenSlot={onOpenSlot}
        onCancelSlotJob={onCancelSlotJob}
      />
    );
  }

  if (!matrixLayout) {
    if (slotSections.length > 0) {
      return (
        <div className={`matrix-stack density-${density}`}>
          {slotSections.map((section) => (
            <section key={section.key} className="standalone-section" aria-label={section.title}>
              <h2 className="section-heading">
                {section.title}{' '}
                <span className="tone-muted num">
                  ({section.locked}/{section.total} 잠금)
                </span>
              </h2>
              <div className={`slot-grid density-${density}`}>
                {section.slots.map((slot) => renderSlot(slot))}
              </div>
            </section>
          ))}
        </div>
      );
    }
    return (
      <div className={`slot-grid density-${density}`}>{slots.map((slot) => renderSlot(slot))}</div>
    );
  }

  const colTrack = MATRIX_COL_TRACK[density];
  const rowHeadWidth = MATRIX_ROW_HEAD_WIDTH[density];

  return (
    <div className={`matrix-stack density-${density}`}>
      {axisNames.length > 2 ? (
        <div className="matrix-axis-bar">
          <label className="axis-select-label">
            <span>행 축</span>
            <select value={rowAxis} onChange={(event) => onChangeRowAxis(event.target.value)}>
              {axisNames.map((name) => (
                <option key={name} value={name} disabled={name === colAxis}>
                  {name}
                </option>
              ))}
            </select>
          </label>
          <label className="axis-select-label">
            <span>열 축</span>
            <select value={colAxis} onChange={(event) => onChangeColAxis(event.target.value)}>
              {axisNames.map((name) => (
                <option key={name} value={name} disabled={name === rowAxis}>
                  {name}
                </option>
              ))}
            </select>
          </label>
        </div>
      ) : null}

      <div className="matrix-scroll">
        <div
          className="matrix-table"
          style={{
            gridTemplateColumns: `${rowHeadWidth}px repeat(${matrixLayout.visibleCols.length}, ${colTrack})`,
          }}
        >
          <div className="matrix-corner">
            <span>
              {rowAxis} / {colAxis}
            </span>
          </div>
          {matrixLayout.visibleCols.map((colVal) => (
            <div key={colVal} className="matrix-col-head">
              {colVal}
            </div>
          ))}

          {matrixLayout.visibleRows.map((rowVal) => {
            const anchorSlot = matrixLayout.rowAnchorByKey.get(rowVal) ?? null;
            const anchorCand = anchorSlot ? displayedCandidate(anchorSlot) : null;
            const anchorThumb =
              resolveThumbSrc(anchorCand) ?? resolveImageSrc(anchorSlot?.ref_image_path);
            const prog = matrixLayout.rowProgressByKey.get(rowVal);
            const lockPct =
              prog && prog.total > 0 ? Math.round((prog.locked / prog.total) * 100) : 0;
            const stagedPct =
              prog && prog.total > 0 ? Math.round((prog.staged / prog.total) * 100) : 0;

            return (
              <div key={rowVal} className="matrix-row-group">
                <div
                  className="matrix-row-head"
                  onClick={() => {
                    if (anchorSlot) onOpenSlot(anchorSlot, anchorCand?.id);
                  }}
                >
                  <div className="matrix-row-ref">
                    {anchorThumb ? (
                      <img src={anchorThumb} alt={`${rowVal} 기준 앵커`} loading="lazy" />
                    ) : (
                      <span className="matrix-row-ref-empty">REF</span>
                    )}
                  </div>
                  <div className="matrix-row-meta">
                    <strong>{rowVal}</strong>
                    <span className="tone-muted num">
                      {prog
                        ? `${prog.locked}/${prog.total} 잠금`
                        : anchorSlot
                          ? `앵커 ${slotStatusText(anchorSlot)}`
                          : '그룹 행'}
                    </span>
                    {prog && prog.total > 0 ? (
                      <div
                        className="row-progress-track"
                        title={`잠금 ${prog.locked}, 가승인 ${prog.staged}, 전체 ${prog.total}`}
                      >
                        <div className="row-progress-locked" style={{ width: `${lockPct}%` }} />
                        <div className="row-progress-staged" style={{ width: `${stagedPct}%` }} />
                      </div>
                    ) : null}
                  </div>
                </div>

                {matrixLayout.visibleCols.map((colVal) => {
                  const cellSlots = matrixLayout.cellMap.get(`${rowVal}\u0000${colVal}`) ?? [];
                  return (
                    <div key={`${rowVal}-${colVal}`} className="matrix-cell">
                      {cellSlots.length === 0 ? (
                        <div className="matrix-cell-empty" aria-hidden="true" />
                      ) : (
                        cellSlots.map((slot) => {
                          const extraAxes = Object.entries(slot.axis_values ?? {})
                            .filter(([k]) => k !== rowAxis && k !== colAxis)
                            .map(([, v]) => v);
                          const cellTitle =
                            extraAxes.length > 0
                              ? `${slot.axis_values?.[colAxis] ?? colVal} · ${extraAxes.join(' / ')}`
                              : (slot.axis_values?.[colAxis] ?? colVal);
                          return renderSlot(slot, cellTitle);
                        })
                      )}
                    </div>
                  );
                })}
              </div>
            );
          })}
        </div>
      </div>

      {matrixLayout.standalone.length > 0 ? (
        standaloneSections.length > 0 ? (
          standaloneSections.map((section) => (
            <section key={section.key} className="standalone-section" aria-label={section.title}>
              <h2 className="section-heading">
                {section.title}{' '}
                <span className="tone-muted num">
                  ({section.locked}/{section.total} 잠금)
                </span>
              </h2>
              <div className={`slot-grid density-${density}`}>
                {section.slots.map((slot) => renderSlot(slot))}
              </div>
            </section>
          ))
        ) : (
          <section className="standalone-section" aria-label="단독 및 아이콘 슬롯">
            <h2 className="section-heading">단독 · 아이콘 슬롯</h2>
            <div className={`slot-grid density-${density}`}>
              {matrixLayout.standalone.map((slot) => renderSlot(slot))}
            </div>
          </section>
        )
      ) : null}
    </div>
  );
});
