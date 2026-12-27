import { dequal } from 'dequal/lite';
import type {
  ReviewScope,
  SlotFilterKind,
  StudioCandidateView,
  StudioSlotView,
  StudioSnapshot,
  ThumbsReadyItem,
} from './types';

export function slotSelectionCandidateId(slot: StudioSlotView): string | null {
  return slot.selection.state === 'empty' ? null : slot.selection.candidate_id;
}

export function displayedCandidate(slot: StudioSlotView, previewId?: string | null) {
  const selected = slotSelectionCandidateId(slot);
  return (
    (previewId && slot.candidates.find((candidate) => candidate.id === previewId)) ||
    (selected && slot.candidates.find((candidate) => candidate.id === selected)) ||
    slot.candidates[0] ||
    null
  );
}

// IPC recreates every object, even for a queue-only update. Compare the full slot
// including recipes so a reused card and the inspector always see the same data.
export function reconcileSnapshot(prev: StudioSnapshot | null, next: StudioSnapshot) {
  if (!prev || !isSameWorkspaceDir(prev.workspace_dir, next.workspace_dir)) return next;
  const old = new Map(prev.slots.map((slot) => [slot.id, slot]));
  const slots = next.slots.map((slot) => {
    const prior = old.get(slot.id);
    return prior && dequal(prior, slot) ? prior : slot;
  });
  const sameSlots =
    slots.length === prev.slots.length && slots.every((s, i) => s === prev.slots[i]);
  return {
    ...next,
    slots: sameSlots ? prev.slots : slots,
    axes: dequal(prev.axes, next.axes) ? prev.axes : next.axes,
  };
}

interface CandidateLink {
  slotId: string;
  candidate: StudioCandidateView;
}

export function indexCandidateLinks(slots: StudioSlotView[]) {
  const byId = new Map<string, CandidateLink>();
  const children = new Map<string, CandidateLink[]>();
  for (const slot of slots) {
    for (const candidate of slot.candidates) {
      if (candidate.rejected) continue;
      const link = { slotId: slot.id, candidate };
      byId.set(candidate.id, link);
      const parent = candidate.parent_candidate_id;
      if (parent) {
        const list = children.get(parent) ?? [];
        list.push(link);
        children.set(parent, list);
      }
    }
  }
  return { byId, children };
}

export function candidateHistory(
  links: ReturnType<typeof indexCandidateLinks>,
  current: StudioCandidateView,
) {
  const seen = new Set([current.id]);
  const ancestors: CandidateLink[] = [];
  let parent = current.parent_candidate_id;
  while (parent && !seen.has(parent)) {
    const link = links.byId.get(parent);
    if (!link) break;
    ancestors.push(link);
    seen.add(parent);
    parent = link.candidate.parent_candidate_id;
  }
  const children = (links.children.get(current.id) ?? []).filter(
    (link) => !seen.has(link.candidate.id),
  );
  return { ancestors, children, incomplete: Boolean(parent) };
}

export function normalizeWorkspacePath(raw: string): string {
  return raw
    .trim()
    .replace(/^\\\\\?\\/, '')
    .replace(/\\/g, '/')
    .replace(/\/+$/, '')
    .toLowerCase();
}

export function isSameWorkspaceDir(a: string, b: string): boolean {
  const na = normalizeWorkspacePath(a);
  const nb = normalizeWorkspacePath(b);
  return na.length > 0 && na === nb;
}

export function reconcileAxisSelection(
  axisNames: string[],
  prevRow: string,
  prevCol: string,
  slots?: StudioSlotView[],
): { rowAxis: string; colAxis: string } {
  if (axisNames.length < 2) {
    return { rowAxis: '', colAxis: '' };
  }
  if (slots && slots.length > 0) {
    const axisSet = new Set(axisNames);
    const pairCounts = new Map<string, number>();
    const pairKey = (a: string, b: string) => (a < b ? `${a}\u0000${b}` : `${b}\u0000${a}`);

    for (const slot of slots) {
      const present = Object.keys(slot.axis_values ?? {}).filter((k) => axisSet.has(k));
      for (let i = 0; i < present.length; i += 1) {
        for (let j = i + 1; j < present.length; j += 1) {
          const a = present[i];
          const b = present[j];
          if (!a || !b) continue;
          const key = pairKey(a, b);
          pairCounts.set(key, (pairCounts.get(key) ?? 0) + 1);
        }
      }
    }

    if (pairCounts.size === 0) {
      return { rowAxis: '', colAxis: '' };
    }

    const countFor = (a: string, b: string) =>
      a && b && a !== b && axisSet.has(a) && axisSet.has(b)
        ? (pairCounts.get(pairKey(a, b)) ?? 0)
        : 0;

    if (countFor(prevRow, prevCol) > 0) {
      return { rowAxis: prevRow, colAxis: prevCol };
    }

    if (prevRow && axisSet.has(prevRow)) {
      if (countFor(prevRow, 'emotion') > 0) {
        return { rowAxis: prevRow, colAxis: 'emotion' };
      }
      let bestCol = '';
      let bestColCount = 0;
      for (const candidate of axisNames) {
        const c = countFor(prevRow, candidate);
        if (c > bestColCount) {
          bestColCount = c;
          bestCol = candidate;
        }
      }
      if (bestCol) {
        return { rowAxis: prevRow, colAxis: bestCol };
      }
    }

    if (countFor('outfit', 'emotion') > 0) {
      return { rowAxis: 'outfit', colAxis: 'emotion' };
    }

    let bestRow = '';
    let bestCol = '';
    let bestCount = 0;
    for (let i = 0; i < axisNames.length; i += 1) {
      for (let j = 0; j < axisNames.length; j += 1) {
        if (i === j) continue;
        const r = axisNames[i] ?? '';
        const c = axisNames[j] ?? '';
        const count = countFor(r, c);
        if (count > bestCount || (count === bestCount && count > 0 && c === 'emotion')) {
          bestCount = count;
          bestRow = r;
          bestCol = c;
        }
      }
    }
    return { rowAxis: bestRow, colAxis: bestCol };
  }

  const preferredRow = axisNames.includes('outfit') ? 'outfit' : (axisNames[0] ?? '');
  const nextRow = prevRow && axisNames.includes(prevRow) ? prevRow : preferredRow;
  const fallbackCol =
    axisNames.includes('emotion') && nextRow !== 'emotion'
      ? 'emotion'
      : (axisNames.find((n) => n !== nextRow) ?? '');
  const nextCol =
    prevCol && axisNames.includes(prevCol) && prevCol !== nextRow ? prevCol : fallbackCol;
  return { rowAxis: nextRow, colAxis: nextCol };
}

export interface SlotSection {
  key: string;
  title: string;
  slots: StudioSlotView[];
  locked: number;
  staged: number;
  total: number;
}

function slotSectionKey(slot: StudioSlotView): string | null {
  const explicit = slot.group?.trim();
  if (explicit) return explicit;
  const firstAxis = Object.keys(slot.axis_values ?? {})[0];
  return firstAxis ?? null;
}

export function buildSlotSections(
  slots: StudioSlotView[],
  allSlots: StudioSlotView[] = slots,
): SlotSection[] {
  if (slots.length === 0) return [];
  let hasExplicitGroup = false;
  const buckets = new Map<string, StudioSlotView[]>();
  const UNGROUPED_KEY = '__ungrouped__';

  for (const slot of slots) {
    if (slot.group?.trim()) hasExplicitGroup = true;
    const rawKey = slotSectionKey(slot);
    const key = rawKey ?? UNGROUPED_KEY;
    const list = buckets.get(key) ?? [];
    list.push(slot);
    buckets.set(key, list);
  }

  const hasMultipleGroups = buckets.size >= 2 || (hasExplicitGroup && !buckets.has(UNGROUPED_KEY));
  if (!hasMultipleGroups) {
    return [];
  }

  const progressByKey = new Map<string, { locked: number; staged: number; total: number }>();
  for (const slot of allSlots) {
    const key = slotSectionKey(slot) ?? UNGROUPED_KEY;
    const prog = progressByKey.get(key) ?? { locked: 0, staged: 0, total: 0 };
    prog.total += 1;
    if (slot.selection.state === 'locked') prog.locked += 1;
    else if (slot.selection.state === 'staged') prog.staged += 1;
    progressByKey.set(key, prog);
  }

  const sections: SlotSection[] = [];
  for (const [key, groupSlots] of buckets.entries()) {
    const prog = progressByKey.get(key) ?? { locked: 0, staged: 0, total: groupSlots.length };
    sections.push({
      key,
      title: key === UNGROUPED_KEY ? '단독 · 아이콘 슬롯' : key,
      slots: groupSlots,
      locked: prog.locked,
      staged: prog.staged,
      total: prog.total,
    });
  }
  return sections;
}

export function computeHasUnreviewedRefine(slot: StudioSlotView): boolean {
  if (slot.selection.state !== 'staged') {
    return false;
  }
  const selectedId = slot.selection.candidate_id;
  return slot.candidates.some((c) => !c.rejected && c.parent_candidate_id === selectedId);
}

export function recalcSnapshot(snap: StudioSnapshot): StudioSnapshot {
  const winnerPathBySlot = new Map<string, string>();
  for (const slot of snap.slots) {
    const cid = slotSelectionCandidateId(slot);
    if (!cid) continue;
    const cand = slot.candidates.find((c) => c.id === cid);
    if (cand) {
      winnerPathBySlot.set(slot.id, cand.abs_path);
    }
  }

  let slotsChanged = false;
  const nextSlots = snap.slots.map((slot) => {
    const nextRefine = computeHasUnreviewedRefine(slot);
    let nextRefPath = slot.ref_image_path;
    let nextRefLabel = slot.ref_label;

    if (slot.depends_on.length > 0) {
      let matchedDep: string | null = null;
      let matchedPath: string | null = null;
      for (const dep of slot.depends_on) {
        const depPath = winnerPathBySlot.get(dep);
        if (depPath) {
          matchedDep = dep;
          matchedPath = depPath;
          break;
        }
      }
      if (matchedDep && matchedPath) {
        nextRefPath = matchedPath;
        nextRefLabel = matchedDep;
      } else if (slot.ref_label && slot.depends_on.includes(slot.ref_label)) {
        nextRefPath = null;
        nextRefLabel = null;
      }
    }

    if (
      slot.has_unreviewed_refine !== nextRefine ||
      slot.ref_image_path !== nextRefPath ||
      slot.ref_label !== nextRefLabel
    ) {
      slotsChanged = true;
      return {
        ...slot,
        has_unreviewed_refine: nextRefine,
        ref_image_path: nextRefPath,
        ref_label: nextRefLabel,
      };
    }
    return slot;
  });

  const resolvedSlots = slotsChanged ? nextSlots : snap.slots;
  let empty = 0;
  let staged = 0;
  let locked = 0;
  let uncertain = 0;
  let anchors = 0;
  let anlas = 0;

  for (const slot of resolvedSlots) {
    if (slot.is_anchor) {
      anchors += 1;
    }
    if (slot.selection.state === 'empty') {
      empty += 1;
      anlas += slot.estimated_anlas;
    } else if (slot.selection.state === 'staged') {
      staged += 1;
    } else {
      locked += 1;
    }
    if (slot.has_uncertain_job) {
      uncertain += 1;
    }
  }

  return {
    ...snap,
    slots: resolvedSlots,
    total_slots: resolvedSlots.length,
    anchor_slots: anchors,
    empty_slots: empty,
    staged_slots: staged,
    locked_slots: locked,
    uncertain_slots: uncertain,
    estimated_anlas_total: anlas,
  };
}

export function lacksAnchorRecord(slot: StudioSlotView): boolean {
  return (
    slot.depends_on.length > 0 && slot.selection.state !== 'empty' && slot.anchor_changed == null
  );
}

export function filterSlots(
  slots: StudioSlotView[],
  filter: SlotFilterKind,
  anchorsOnly: boolean,
  query: string,
  scope: ReviewScope = 'all',
): StudioSlotView[] {
  const needle = query.trim().toLowerCase();
  const anchor = scope.startsWith('anchor:') ? scope.slice('anchor:'.length) : null;
  return slots.filter((slot) => {
    if (anchorsOnly && !slot.is_anchor) return false;
    if (filter === 'empty' && slot.selection.state !== 'empty') return false;
    if (filter === 'staged' && slot.selection.state !== 'staged') return false;
    if (filter === 'locked' && slot.selection.state !== 'locked') return false;
    if (filter === 'uncertain' && !slot.has_uncertain_job) return false;
    if (anchor !== null) {
      if (!slot.depends_on.includes(anchor)) return false;
    } else if (scope === 'anchor_changed') {
      if (!slot.anchor_changed) return false;
    } else if (scope === 'anchor_unknown') {
      if (!lacksAnchorRecord(slot)) return false;
    } else if (scope !== 'all' && (slot.publish_state ?? 'unknown') !== scope) {
      return false;
    }
    if (needle) {
      const match =
        slot.id.toLowerCase().includes(needle) ||
        slot.output_rel_path.toLowerCase().includes(needle);
      if (!match) return false;
    }
    return true;
  });
}

export interface MatrixRowProgress {
  locked: number;
  staged: number;
  total: number;
}

export interface MatrixLayout {
  visibleRows: string[];
  visibleCols: string[];
  navigationRows: StudioSlotView[][];
  cellMap: Map<string, StudioSlotView[]>;
  rowAnchorByKey: Map<string, StudioSlotView>;
  rowProgressByKey: Map<string, MatrixRowProgress>;
  standalone: StudioSlotView[];
}

export function buildMatrixLayout(
  slots: StudioSlotView[],
  allSlots: StudioSlotView[],
  axes: Record<string, string[]>,
  rowAxis: string,
  colAxis: string,
): MatrixLayout | null {
  const rowItems = axes[rowAxis] ?? [];
  const colItems = axes[colAxis] ?? [];
  if (!rowAxis || !colAxis || rowAxis === colAxis || !rowItems.length || !colItems.length) {
    return null;
  }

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
  const rowProgressByKey = new Map<string, MatrixRowProgress>();
  for (const slot of allSlots) {
    const rv = slot.axis_values?.[rowAxis];
    if (!rv) continue;
    if (slot.is_anchor && !rowAnchorByKey.has(rv)) {
      rowAnchorByKey.set(rv, slot);
    }
    const prog = rowProgressByKey.get(rv) ?? { locked: 0, staged: 0, total: 0 };
    prog.total += 1;
    if (slot.selection.state === 'locked') {
      prog.locked += 1;
    } else if (slot.selection.state === 'staged') {
      prog.staged += 1;
    }
    rowProgressByKey.set(rv, prog);
  }

  const visibleRows = rowItems.filter((rv) =>
    colItems.some((cv) => (cellMap.get(`${rv}\u0000${cv}`)?.length ?? 0) > 0),
  );
  const visibleCols = colItems.filter((cv) =>
    visibleRows.some((rv) => (cellMap.get(`${rv}\u0000${cv}`)?.length ?? 0) > 0),
  );

  if (visibleRows.length === 0) {
    return null;
  }

  const navigationRows = visibleRows.map((row) =>
    visibleCols.flatMap((col) => cellMap.get(`${row}\u0000${col}`) ?? []),
  );
  if (standalone.length > 0) navigationRows.push(sectionOrder(standalone));

  return {
    visibleRows,
    visibleCols,
    navigationRows,
    cellMap,
    rowAnchorByKey,
    rowProgressByKey,
    standalone,
  };
}

export function sectionOrder(slots: StudioSlotView[]) {
  const sections = buildSlotSections(slots);
  return sections.length ? sections.flatMap((section) => section.slots) : slots;
}

export function navigateBoardKey(
  direction: 'up' | 'down' | 'left' | 'right',
  focusedSlotId: string | null,
  filteredSlots: StudioSlotView[],
  matrixLayout: MatrixLayout | null,
  gridColumns = 1,
): string | null {
  if (filteredSlots.length === 0) return null;
  if (!focusedSlotId)
    return matrixLayout?.navigationRows[0]?.[0]?.id ?? filteredSlots[0]?.id ?? null;

  if (matrixLayout) {
    const gridRows = matrixLayout.navigationRows;
    let rIdx = -1;
    let cIdx = -1;
    for (let r = 0; r < gridRows.length; r += 1) {
      const found = gridRows[r]?.findIndex((s) => s.id === focusedSlotId) ?? -1;
      if (found >= 0) {
        rIdx = r;
        cIdx = found;
        break;
      }
    }

    if (rIdx >= 0 && cIdx >= 0) {
      if (direction === 'left' || direction === 'right') {
        const row = gridRows[rIdx] ?? [];
        const delta = direction === 'right' ? 1 : -1;
        const nextCol = cIdx + delta;
        if (nextCol >= 0 && nextCol < row.length) {
          return row[nextCol]?.id ?? focusedSlotId;
        }
        const nextRow = (rIdx + delta + gridRows.length) % gridRows.length;
        const targetRow = gridRows[nextRow] ?? [];
        return (
          (delta > 0 ? targetRow[0]?.id : targetRow[targetRow.length - 1]?.id) ?? focusedSlotId
        );
      }
      const delta = direction === 'down' ? 1 : -1;
      const nextRow = (rIdx + delta + gridRows.length) % gridRows.length;
      const targetRow = gridRows[nextRow] ?? [];
      if (targetRow.length > 0) {
        return targetRow[Math.min(cIdx, targetRow.length - 1)]?.id ?? focusedSlotId;
      }
    }
  }

  const idx = filteredSlots.findIndex((s) => s.id === focusedSlotId);
  if (idx < 0) return filteredSlots[0]?.id ?? null;
  const delta = direction === 'right' || direction === 'down' ? 1 : -1;
  if (gridColumns > 1 && (direction === 'up' || direction === 'down')) {
    const rows = Math.ceil(filteredSlots.length / gridColumns);
    const row = (Math.floor(idx / gridColumns) + delta + rows) % rows;
    const target = Math.min(row * gridColumns + (idx % gridColumns), filteredSlots.length - 1);
    return filteredSlots[target].id;
  }
  const next = (idx + delta + filteredSlots.length) % filteredSlots.length;
  return filteredSlots[next]?.id ?? focusedSlotId;
}

export interface RecipeDiffEntry {
  key: string;
  left: string;
  right: string;
  changed: boolean;
}

function flattenRecipe(cand: StudioCandidateView): Record<string, string> {
  const out: Record<string, string> = {
    backend: cand.backend,
    stage: cand.stage,
    seed: String(cand.seed),
    resolution: `${cand.width}×${cand.height}`,
  };
  if (cand.generation_hop > 0) {
    out.hop = String(cand.generation_hop);
  }
  if (cand.parent_candidate_id) {
    out.parent = cand.parent_candidate_id;
  }
  const recipe = cand.recipe;
  if (!recipe || typeof recipe !== 'object') {
    return out;
  }
  const walk = (prefix: string, obj: Record<string, unknown>) => {
    for (const [k, v] of Object.entries(obj)) {
      if (v === null || v === undefined) continue;
      const fullKey = prefix ? `${prefix}.${k}` : k;
      if (typeof v === 'object' && !Array.isArray(v)) {
        walk(fullKey, v as Record<string, unknown>);
      } else if (Array.isArray(v)) {
        out[fullKey] = JSON.stringify(v);
      } else {
        out[fullKey] = String(v);
      }
    }
  };
  walk('', recipe);
  return out;
}

export function computeRecipeDiff(
  current: StudioCandidateView,
  other: StudioCandidateView | null,
): RecipeDiffEntry[] {
  const curMap = flattenRecipe(current);
  if (!other) {
    return Object.keys(curMap)
      .sort()
      .map((key) => ({
        key,
        left: curMap[key] ?? '',
        right: '',
        changed: false,
      }));
  }
  const otherMap = flattenRecipe(other);
  const allKeys = Array.from(new Set([...Object.keys(curMap), ...Object.keys(otherMap)])).sort();
  return allKeys.map((key) => {
    const left = curMap[key] ?? '—';
    const right = otherMap[key] ?? '—';
    return {
      key,
      left,
      right,
      changed: left !== right,
    };
  });
}

export function patchSnapshotThumbs(
  snap: StudioSnapshot,
  thumbs: ThumbsReadyItem[],
): StudioSnapshot {
  if (thumbs.length === 0) return snap;
  const map = new Map<string, string>();
  for (const item of thumbs) {
    map.set(item.sha256, item.thumbPath);
  }
  let changed = false;
  const nextSlots = snap.slots.map((slot) => {
    let slotChanged = false;
    const nextCandidates = slot.candidates.map((cand) => {
      const nextThumb = map.get(cand.sha256);
      if (nextThumb && cand.thumb_path !== nextThumb) {
        slotChanged = true;
        changed = true;
        return { ...cand, thumb_path: nextThumb };
      }
      return cand;
    });
    return slotChanged ? { ...slot, candidates: nextCandidates } : slot;
  });
  return changed ? { ...snap, slots: nextSlots } : snap;
}
