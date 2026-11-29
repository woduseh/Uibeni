import { Anchor, Lock, Sparkles } from 'lucide-react';
import { useMemo } from 'react';
import { resolveImageSrc, resolveThumbSrc } from '../api';
import type { StudioSlotView } from '../types';

export type BoardViewMode = 'matrix' | 'grid';

interface SlotBoardProps {
  slots: StudioSlotView[];
  allSlots: StudioSlotView[];
  axes: Record<string, string[]>;
  viewMode: BoardViewMode;
  rowAxis: string;
  colAxis: string;
  focusedSlotId: string | null;
  previewCandidateBySlot: Record<string, string>;
  onChangeRowAxis: (axis: string) => void;
  onChangeColAxis: (axis: string) => void;
  onPreviewCandidate: (slotId: string, candidateId: string) => void;
  onOpenSlot: (slot: StudioSlotView) => void;
}

function slotSelectionCandidateId(slot: StudioSlotView): string | null {
  return slot.selection.state === 'empty' ? null : slot.selection.candidate_id;
}

export function slotStatusText(slot: StudioSlotView): string {
  if (slot.has_uncertain_job) return '확인 필요';
  if (slot.active_job_status === 'running' || slot.active_job_status === 'submitting') {
    return '생성 중';
  }
  if (slot.active_job_status === 'queued') return '대기 중';
  if (slot.active_job_status === 'waiting_anchor') return '앵커 대기';
  if (slot.selection.state === 'locked') return '잠금';
  if (slot.selection.state === 'staged') return '가승인';
  return '미선정';
}

export function slotRailClass(slot: StudioSlotView): string {
  if (slot.has_uncertain_job) return 'rail-uncertain';
  if (slot.selection.state === 'locked') return 'rail-locked';
  if (slot.selection.state === 'staged') return 'rail-staged';
  return 'rail-empty';
}

interface SlotCardProps {
  slot: StudioSlotView;
  compact?: boolean;
  isFocused: boolean;
  previewCandidateId?: string;
  onPreviewCandidate: (slotId: string, candidateId: string) => void;
  onOpenSlot: (slot: StudioSlotView) => void;
}

function SlotCard({
  slot,
  compact = false,
  isFocused,
  previewCandidateId,
  onPreviewCandidate,
  onOpenSlot,
}: SlotCardProps) {
  const selectedId = slotSelectionCandidateId(slot);
  const shownId = previewCandidateId ?? selectedId;
  const previewCand = slot.candidates.find((c) => c.id === shownId) ?? slot.candidates[0] ?? null;
  const previewSrc = resolveThumbSrc(previewCand);
  const rail = slotRailClass(slot);

  const cropStyle =
    slot.crop && previewSrc
      ? {
          width: `${(1 / slot.crop.w) * 100}%`,
          height: `${(1 / slot.crop.h) * 100}%`,
          left: `${-(slot.crop.x / slot.crop.w) * 100}%`,
          top: `${-(slot.crop.y / slot.crop.h) * 100}%`,
        }
      : undefined;

  return (
    <article
      className={`slot-tile ${rail}${isFocused ? ' is-focused' : ''}${compact ? ' is-compact' : ''}`}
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

        {slot.candidates.length > 1 ? (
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
          <span className="tile-sub num">
            {slot.crop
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

export function SlotBoard({
  slots,
  allSlots,
  axes,
  viewMode,
  rowAxis,
  colAxis,
  focusedSlotId,
  previewCandidateBySlot,
  onChangeRowAxis,
  onChangeColAxis,
  onPreviewCandidate,
  onOpenSlot,
}: SlotBoardProps) {
  const axisNames = useMemo(() => Object.keys(axes), [axes]);
  const canRenderMatrix =
    viewMode === 'matrix' &&
    axisNames.length >= 2 &&
    rowAxis.length > 0 &&
    colAxis.length > 0 &&
    rowAxis !== colAxis &&
    Boolean(axes[rowAxis]?.length) &&
    Boolean(axes[colAxis]?.length);

  const matrixLayout = useMemo(() => {
    if (!canRenderMatrix) return null;
    const rowItems = axes[rowAxis] ?? [];
    const colItems = axes[colAxis] ?? [];

    const cellMap = new Map<string, StudioSlotView[]>();
    const standalone: StudioSlotView[] = [];

    for (const slot of slots) {
      const rv = slot.axis_values?.[rowAxis];
      const cv = slot.axis_values?.[colAxis];
      if (rv && cv) {
        const key = `${rv}\u0000${cv}`;
        const list = cellMap.get(key) ?? [];
        list.push(slot);
        cellMap.set(key, list);
      } else {
        standalone.push(slot);
      }
    }

    const rowAnchorByKey = new Map<string, StudioSlotView>();
    for (const slot of allSlots) {
      const rv = slot.axis_values?.[rowAxis];
      if (rv && slot.is_anchor && !rowAnchorByKey.has(rv)) {
        rowAnchorByKey.set(rv, slot);
      }
    }

    const visibleRows = rowItems.filter((rv) =>
      colItems.some((cv) => (cellMap.get(`${rv}\u0000${cv}`)?.length ?? 0) > 0),
    );
    const visibleCols = colItems.filter((cv) =>
      visibleRows.some((rv) => (cellMap.get(`${rv}\u0000${cv}`)?.length ?? 0) > 0),
    );

    return {
      visibleRows,
      visibleCols,
      cellMap,
      rowAnchorByKey,
      standalone,
    };
  }, [canRenderMatrix, axes, rowAxis, colAxis, slots, allSlots]);

  if (!canRenderMatrix || !matrixLayout || matrixLayout.visibleRows.length === 0) {
    return (
      <div className="slot-grid">
        {slots.map((slot) => (
          <SlotCard
            key={slot.id}
            slot={slot}
            isFocused={focusedSlotId === slot.id}
            previewCandidateId={previewCandidateBySlot[slot.id]}
            onPreviewCandidate={onPreviewCandidate}
            onOpenSlot={onOpenSlot}
          />
        ))}
      </div>
    );
  }

  return (
    <div className="matrix-stack">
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
            gridTemplateColumns: `168px repeat(${matrixLayout.visibleCols.length}, minmax(176px, 1fr))`,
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
                    <span className="tone-muted">
                      {anchorSlot ? `앵커 ${slotStatusText(anchorSlot)}` : '그룹 행'}
                    </span>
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
                            onPreviewCandidate={onPreviewCandidate}
                            onOpenSlot={onOpenSlot}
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
          <div className="slot-grid">
            {matrixLayout.standalone.map((slot) => (
              <SlotCard
                key={slot.id}
                slot={slot}
                isFocused={focusedSlotId === slot.id}
                previewCandidateId={previewCandidateBySlot[slot.id]}
                onPreviewCandidate={onPreviewCandidate}
                onOpenSlot={onOpenSlot}
              />
            ))}
          </div>
        </section>
      ) : null}
    </div>
  );
}
