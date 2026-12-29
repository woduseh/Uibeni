import { useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  buildMatrixLayout,
  displayedCandidate,
  navigateBoardKey,
  reconcileAxisSelection,
  sectionOrder,
} from '../boardLogic';
import type { BoardViewMode } from '../components/SlotBoard';
import type { StudioSlotView, StudioSnapshot } from '../types';
import type { AtelierSession } from './useAtelierSession';
import { useReviewShortcuts } from './useReviewShortcuts';

const DIRECTIONS: Record<string, 'up' | 'down' | 'left' | 'right'> = {
  arrowup: 'up',
  arrowdown: 'down',
  arrowleft: 'left',
  arrowright: 'right',
};
const NO_AXES: Record<string, string[]> = {};

interface NavigationOptions {
  snapshot: StudioSnapshot;
  session: AtelierSession;
  filteredSlots: StudioSlotView[];
  viewMode: BoardViewMode;
  autoAdvance: boolean;
  stageOnClick: boolean;
  shortcutsEnabled: boolean;
  onEscape: () => void;
}

export function useReviewNavigation({
  snapshot,
  session,
  filteredSlots,
  viewMode,
  autoAdvance,
  stageOnClick,
  shortcutsEnabled,
  onEscape,
}: NavigationOptions) {
  const { busy, pushToast, lockSlotCandidate, stageSlotCandidate, unstageSlot, rerollSlot } =
    session;
  const allSlots = snapshot.slots;
  const axes = snapshot.axes ?? NO_AXES;
  const [axisChoice, setAxisChoice] = useState({ rowAxis: '', colAxis: '' });
  const { rowAxis, colAxis } = useMemo(
    () =>
      reconcileAxisSelection(Object.keys(axes), axisChoice.rowAxis, axisChoice.colAxis, allSlots),
    [axes, axisChoice, allSlots],
  );
  const setRowAxis = useCallback(
    (next: string) => setAxisChoice({ rowAxis: next, colAxis }),
    [colAxis],
  );
  const setColAxis = useCallback(
    (next: string) => setAxisChoice({ rowAxis, colAxis: next }),
    [rowAxis],
  );
  const [focusedSlotId, setFocusedSlotId] = useState<string | null>(null);
  const [lightboxOpen, setLightboxOpen] = useState(false);
  const [previewCandidateBySlot, setPreviewCandidateBySlot] = useState<Record<string, string>>({});
  const boardRef = useRef<HTMLElement>(null);
  const restoreFocus = useRef(false);
  const pendingAdvance = useRef<symbol | null>(null);

  // A worker or our own pick can change filter membership mid-review. Keep the
  // current slot in its visual position until the reviewer leaves it.
  const pinned =
    lightboxOpen && !filteredSlots.some((s) => s.id === focusedSlotId) ? focusedSlotId : null;
  const slots = useMemo(() => {
    if (!pinned) return filteredSlots;
    const visible = new Set(filteredSlots.map((s) => s.id));
    return allSlots.filter((s) => s.id === pinned || visible.has(s.id));
  }, [allSlots, filteredSlots, pinned]);
  const matrixLayout = useMemo(
    () =>
      viewMode === 'matrix' ? buildMatrixLayout(slots, allSlots, axes, rowAxis, colAxis) : null,
    [allSlots, axes, viewMode, slots, rowAxis, colAxis],
  );
  const order = useMemo(
    () =>
      matrixLayout?.navigationRows.flat() ?? (viewMode === 'matrix' ? sectionOrder(slots) : slots),
    [slots, viewMode, matrixLayout],
  );
  const activeSlotIndex = order.findIndex((s) => s.id === focusedSlotId);
  const activeSlot = order[activeSlotIndex] ?? null;
  const activeCandidateId = activeSlot
    ? (displayedCandidate(activeSlot, previewCandidateBySlot[activeSlot.id])?.id ?? null)
    : null;
  const previewCandidate = useCallback((slotId: string, candidateId: string) => {
    setPreviewCandidateBySlot((prev) =>
      prev[slotId] === candidateId ? prev : { ...prev, [slotId]: candidateId },
    );
  }, []);

  const openSlot = useCallback(
    (slot: StudioSlotView, candidateId?: string) => {
      pendingAdvance.current = null;
      setFocusedSlotId(slot.id);
      if (candidateId) previewCandidate(slot.id, candidateId);
      setLightboxOpen(true);
    },
    [previewCandidate],
  );

  function inspectSlot(slot: StudioSlotView, candidateId?: string) {
    const shown = displayedCandidate(slot, candidateId ?? previewCandidateBySlot[slot.id]);
    openSlot(slot, shown?.id);
  }

  function openSlotById(slotId: string, candidateId?: string) {
    const target = allSlots.find((s) => s.id === slotId);
    if (target) inspectSlot(target, candidateId);
  }

  function closeLightbox() {
    pendingAdvance.current = null;
    if (pinned) {
      const neighbor = order[activeSlotIndex + 1] ?? order[activeSlotIndex - 1];
      setFocusedSlotId(neighbor?.id ?? null);
    }
    restoreFocus.current = true;
    setLightboxOpen(false);
  }

  function navigate(delta: -1 | 1) {
    if (order.length <= 1) return;
    inspectSlot(order[(activeSlotIndex + delta + order.length) % order.length]);
  }

  function selectCandidate(slot: StudioSlotView, candidateId: string) {
    pendingAdvance.current = null;
    previewCandidate(slot.id, candidateId);
    if (!stageOnClick) return;
    if (slot.selection.state === 'locked') {
      pushToast(`${slot.id} 후보 전환 (최종 잠금 변경은 Enter 키)`);
    } else if (
      busy ||
      slot.selection.state !== 'staged' ||
      slot.selection.candidate_id !== candidateId
    ) {
      void stageSlotCandidate(slot, candidateId);
    }
  }

  function stageCandidate(slot: StudioSlotView, candidateId: string) {
    pendingAdvance.current = null;
    previewCandidate(slot.id, candidateId);
    if (
      slot.selection.state !== 'locked' &&
      (busy || slot.selection.state !== 'staged' || slot.selection.candidate_id !== candidateId)
    ) {
      void stageSlotCandidate(slot, candidateId);
    }
  }

  function unstageCandidate(slot: StudioSlotView) {
    pendingAdvance.current = null;
    if (slot.selection.state === 'staged') {
      void unstageSlot(slot);
    }
  }

  // Use the current order when a save completes, never an earlier copy of the
  // queue or an old dialog that was closed while the write was in flight.
  const latest = useRef({ order, activeSlotIndex, activeCandidateId, autoAdvance });
  useLayoutEffect(() => {
    latest.current = { order, activeSlotIndex, activeCandidateId, autoAdvance };
  }, [order, activeSlotIndex, activeCandidateId, autoAdvance]);
  async function lockCandidate(slot: StudioSlotView, candidateId: string) {
    const request = Symbol();
    pendingAdvance.current = request;
    if (!(await lockSlotCandidate(slot, candidateId))) return;
    const current = latest.current;
    const index = current.activeSlotIndex;
    if (
      request !== pendingAdvance.current ||
      !current.autoAdvance ||
      current.activeCandidateId !== candidateId ||
      current.order[index]?.id !== slot.id
    )
      return;
    for (let step = 1; step < current.order.length; step++) {
      const next = current.order[(index + step) % current.order.length];
      if (next.selection.state !== 'locked') {
        inspectSlot(next);
        return;
      }
    }
  }

  useLayoutEffect(() => {
    if (lightboxOpen && !activeSlot) {
      pendingAdvance.current = null;
      setLightboxOpen(false);
    }
    if (!restoreFocus.current || lightboxOpen) return;
    restoreFocus.current = false;
    const button = boardRef.current?.querySelector<HTMLButtonElement>(
      '.is-focused .tile-title-btn',
    );
    button?.focus({ preventScroll: true });
  }, [lightboxOpen, activeSlot]);

  // Pin a newly available result (including a fallback after rejection) while
  // inspecting it. Once closed, cards showing the ordinary pick follow CLI edits.
  const inspectingId = lightboxOpen ? activeSlot?.id : null;
  useLayoutEffect(() => {
    setPreviewCandidateBySlot((prev) => {
      const next: Record<string, string> = {};
      for (const slot of allSlots) {
        if (!prev[slot.id] && slot.id !== inspectingId) continue;
        const shown = displayedCandidate(slot, prev[slot.id]);
        if (shown && (slot.id === inspectingId || shown.id !== displayedCandidate(slot)?.id)) {
          next[slot.id] = shown.id;
        }
      }
      const ids = Object.keys(next);
      return ids.length === Object.keys(prev).length && ids.every((id) => prev[id] === next[id])
        ? prev
        : next;
    });
  }, [allSlots, inspectingId]);

  useReviewShortcuts(!lightboxOpen && shortcutsEnabled, (key, event) => {
    if (key === 'escape') {
      onEscape();
      return;
    }
    const current = activeSlot ?? order[0];
    if (!current) return;
    if (/^[1-9]$/.test(key)) {
      const candidate = current.candidates[Number(key) - 1];
      if (candidate && (!busy || !stageOnClick || current.selection.state === 'locked')) {
        event.preventDefault();
        setFocusedSlotId(current.id);
        selectCandidate(current, candidate.id);
      }
    } else if (key === 'enter') {
      event.preventDefault();
      inspectSlot(current);
    } else if (key === 'r' && activeSlot && !busy) {
      event.preventDefault();
      void rerollSlot(activeSlot);
    } else if (DIRECTIONS[key]) {
      event.preventDefault();
      const direction = DIRECTIONS[key];
      let columns = 1;
      if (!matrixLayout && (direction === 'up' || direction === 'down')) {
        const grid = boardRef.current?.querySelector(':scope > .slot-grid');
        if (grid) columns = getComputedStyle(grid).gridTemplateColumns.split(' ').length;
      }
      const id = navigateBoardKey(direction, focusedSlotId, order, matrixLayout, columns);
      if (id !== focusedSlotId) {
        restoreFocus.current = true;
        setFocusedSlotId(id);
      }
    }
  });

  return {
    boardRef,
    order,
    activeSlot,
    activeSlotIndex,
    activeCandidateId,
    lightboxOpen,
    openSlotById,
    closeLightbox,
    navigate,
    selectCandidate,
    stageCandidate,
    unstageCandidate,
    lockCandidate,
    boardProps: {
      slots,
      allSlots,
      axes,
      matrixLayout,
      viewMode,
      rowAxis,
      colAxis,
      focusedSlotId,
      previewCandidateBySlot,
      onChangeRowAxis: setRowAxis,
      onChangeColAxis: setColAxis,
      onFocusSlot: setFocusedSlotId,
      onPreviewCandidate: previewCandidate,
      onOpenSlot: openSlot,
    },
  };
}
