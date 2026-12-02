import { Anchor, Lock, Sparkles, Square } from 'lucide-react';
import { useEffect, useMemo, useRef } from 'react';
import { resolveImageSrc, resolveThumbSrc } from '../api';
import { type MatrixLayout, buildMatrixLayout, slotSelectionCandidateId } from '../boardLogic';
import type {
  LivePreviewEvent,
  LiveProgressInfo,
  MatrixDensity,
  StudioCandidateView,
  StudioSlotView,
} from '../types';

export type BoardViewMode = 'matrix' | 'grid';

interface SlotBoardProps {
  slots: StudioSlotView[];
  allSlots: StudioSlotView[];
  axes: Record<string, string[]>;
  viewMode: BoardViewMode;
  density: MatrixDensity;
  rowAxis: string;
  colAxis: string;
  focusedSlotId: string | null;
  previewCandidateBySlot: Record<string, string>;
  livePreviewBySlot: Record<string, LivePreviewEvent>;
  liveProgress: LiveProgressInfo | null;
  onChangeRowAxis: (axis: string) => void;
  onChangeColAxis: (axis: string) => void;
  onPreviewCandidate: (slotId: string, candidateId: string) => void;
  onFocusSlot: (slotId: string) => void;
  onOpenSlot: (slot: StudioSlotView) => void;
  onCancelSlotJob?: (slotId: string) => void;
}

export function slotStatusText(slot: StudioSlotView): string {
  if (slot.has_uncertain_job) return '확인 필요';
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
  if (cand.stage === 'ingest' || cand.backend.toLowerCase() === 'nanobanana') {
    return { text: 'NB', warn: false };
  }
  if (cand.stage === 'refine') {
    return { text: 'refine', warn: false };
  }
  return null;
}

interface SlotCardProps {
  slot: StudioSlotView;
  compact?: boolean;
  isFocused: boolean;
  previewCandidateId?: string;
  livePreview?: LivePreviewEvent;
  slotProgress?: LiveProgressInfo | null;
  onPreviewCandidate: (slotId: string, candidateId: string) => void;
  onFocusSlot: (slotId: string) => void;
  onOpenSlot: (slot: StudioSlotView) => void;
  onCancelSlotJob?: (slotId: string) => void;
}

function SlotCard({
  slot,
  compact = false,
  isFocused,
  previewCandidateId,
  livePreview,
  slotProgress,
  onPreviewCandidate,
  onFocusSlot,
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
  const shownId = previewCandidateId ?? selectedId;
  const previewCand = slot.candidates.find((c) => c.id === shownId) ?? slot.candidates[0] ?? null;
  const isGenerating =
    slot.active_job_status === 'running' || slot.active_job_status === 'submitting';
  const liveSrc =
    isGenerating && livePreview ? `data:${livePreview.mime};base64,${livePreview.data_b64}` : null;
  const previewSrc = liveSrc ?? resolveThumbSrc(previewCand);
  const rail = slotRailClass(slot);
  const baseCue = candidateCueLabel(previewCand);
  const cue = baseCue ?? (slot.has_unreviewed_refine ? { text: 'NEW refine', warn: false } : null);

  const stepCurrent = livePreview?.step ?? slotProgress?.step ?? 0;
  const stepMax = livePreview?.max_steps ?? slotProgress?.max_steps ?? 0;
  const stepPct = stepMax > 0 ? Math.min(100, Math.round((stepCurrent / stepMax) * 100)) : 0;

  const cropStyle =
    !liveSrc && slot.crop && previewSrc
      ? {
          width: `${(1 / slot.crop.w) * 100}%`,
          height: `${(1 / slot.crop.h) * 100}%`,
          left: `${-(slot.crop.x / slot.crop.w) * 100}%`,
          top: `${-(slot.crop.y / slot.crop.h) * 100}%`,
        }
      : undefined;

  return (
    <article
      ref={cardRef}
      data-slot-id={slot.id}
      className={`slot-tile ${rail}${isFocused ? ' is-focused' : ''}${compact ? ' is-compact' : ''}`}
      onMouseDown={() => onFocusSlot(slot.id)}
      onClick={() => onOpenSlot(slot)}
    >
      <div className="tile-stage">
        {previewSrc ? (
          cropStyle ? (
            <div className="tile-crop-preview">
              <img src={previewSrc} alt={slot.id} loading="lazy" style={cropStyle} />
            </div>
          ) : (
            <img src={previewSrc} alt={slot.id} loading="lazy" className="tile-image" />
          )
        ) : (
          <div className="tile-empty">
            <span>{slot.is_anchor ? '앵커 후보 대기' : '후보 대기'}</span>
          </div>
        )}

        {isGenerating ? (
          <div className="tile-live-bar" onClick={(event) => event.stopPropagation()}>
            <div className="tile-live-meta num">
              <span>{stepMax > 0 ? `LIVE ${stepCurrent}/${stepMax}` : '생성 중'}</span>
              {onCancelSlotJob ? (
                <button
                  type="button"
                  className="tile-cut-btn"
                  title="이 슬롯 생성을 초반 중단합니다"
                  onClick={() => onCancelSlotJob(slot.id)}
                >
                  <Square size={10} />
                  <span>컷</span>
                </button>
              ) : null}
            </div>
            {stepMax > 0 ? (
              <div className="tile-live-track" aria-hidden="true">
                <div className="tile-live-fill" style={{ width: `${stepPct}%` }} />
              </div>
            ) : null}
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
                  onMouseEnter={() => onPreviewCandidate(slot.id, cand.id)}
                  onClick={() => onPreviewCandidate(slot.id, cand.id)}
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
            {compact && slot.axis_values
              ? (Object.values(slot.axis_values).slice(-1)[0] ?? slot.id)
              : slot.id}
          </h3>
          <span className="tile-count num">{slot.candidates.length}</span>
        </div>

        <div className="tile-status-row">
          <span className={`tile-status ${rail}`}>
            {slot.selection.state === 'locked' ? <Lock size={13} /> : null}
            {slot.selection.state === 'staged' ? <Sparkles size={13} /> : null}
            {slot.is_anchor ? <Anchor size={13} /> : null}
            <span>{slotStatusText(slot)}</span>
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
}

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

export function SlotBoard({
  slots,
  allSlots,
  axes,
  viewMode,
  density,
  rowAxis,
  colAxis,
  focusedSlotId,
  previewCandidateBySlot,
  livePreviewBySlot,
  liveProgress,
  onChangeRowAxis,
  onChangeColAxis,
  onPreviewCandidate,
  onFocusSlot,
  onOpenSlot,
  onCancelSlotJob,
}: SlotBoardProps) {
  const axisNames = useMemo(() => Object.keys(axes), [axes]);
  const matrixLayout: MatrixLayout | null = useMemo(() => {
    if (viewMode !== 'matrix' || axisNames.length < 2) return null;
    return buildMatrixLayout(slots, allSlots, axes, rowAxis, colAxis);
  }, [viewMode, axisNames.length, slots, allSlots, axes, rowAxis, colAxis]);

  if (!matrixLayout) {
    return (
      <div className={`slot-grid density-${density}`}>
        {slots.map((slot) => (
          <SlotCard
            key={slot.id}
            slot={slot}
            isFocused={focusedSlotId === slot.id}
            previewCandidateId={previewCandidateBySlot[slot.id]}
            livePreview={livePreviewBySlot[slot.id]}
            slotProgress={liveProgress?.slot_id === slot.id ? liveProgress : null}
            onPreviewCandidate={onPreviewCandidate}
            onFocusSlot={onFocusSlot}
            onOpenSlot={onOpenSlot}
            onCancelSlotJob={onCancelSlotJob}
          />
        ))}
      </div>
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
            const anchorCid = anchorSlot ? slotSelectionCandidateId(anchorSlot) : null;
            const anchorCand = anchorSlot
              ? (anchorSlot.candidates.find((c) => c.id === anchorCid) ??
                anchorSlot.candidates[0] ??
                null)
              : null;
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
                    if (anchorSlot) onOpenSlot(anchorSlot);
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
                        cellSlots.map((slot) => (
                          <SlotCard
                            key={slot.id}
                            slot={slot}
                            compact
                            isFocused={focusedSlotId === slot.id}
                            previewCandidateId={previewCandidateBySlot[slot.id]}
                            livePreview={livePreviewBySlot[slot.id]}
                            slotProgress={liveProgress?.slot_id === slot.id ? liveProgress : null}
                            onPreviewCandidate={onPreviewCandidate}
                            onFocusSlot={onFocusSlot}
                            onOpenSlot={onOpenSlot}
                            onCancelSlotJob={onCancelSlotJob}
                          />
                        ))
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
        <section className="standalone-section" aria-label="단독 및 아이콘 슬롯">
          <h2 className="section-heading">단독 · 아이콘 슬롯</h2>
          <div className={`slot-grid density-${density}`}>
            {matrixLayout.standalone.map((slot) => (
              <SlotCard
                key={slot.id}
                slot={slot}
                isFocused={focusedSlotId === slot.id}
                previewCandidateId={previewCandidateBySlot[slot.id]}
                livePreview={livePreviewBySlot[slot.id]}
                slotProgress={liveProgress?.slot_id === slot.id ? liveProgress : null}
                onPreviewCandidate={onPreviewCandidate}
                onFocusSlot={onFocusSlot}
                onOpenSlot={onOpenSlot}
                onCancelSlotJob={onCancelSlotJob}
              />
            ))}
          </div>
        </section>
      ) : null}
    </div>
  );
}
