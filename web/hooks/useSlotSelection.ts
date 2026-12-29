import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { StudioSlotView } from '../types';
import type { AtelierSession } from './useAtelierSession';

export function useSlotSelection(
  allSlots: StudioSlotView[],
  order: StudioSlotView[],
  lockSelectedStaged: AtelierSession['lockSelectedStaged'],
  unstageSelectedStaged: AtelierSession['unstageSelectedStaged'],
  unlockSelectedLocked: AtelierSession['unlockSelectedLocked'],
) {
  const [selectedSlotIds, setSelectedSlotIds] = useState<Set<string>>(() => new Set());
  const lastSelected = useRef<string | null>(null);
  // The range follows the visible order. A thumbnail refresh shouldn't give
  // every card a new click handler.
  const visible = useRef(order);
  useLayoutEffect(() => {
    visible.current = order;
  }, [order]);

  const toggle = useCallback((slotId: string, opts: { shift: boolean }) => {
    const slots = visible.current;
    const anchorId = lastSelected.current;
    const start = opts.shift && anchorId ? slots.findIndex((s) => s.id === anchorId) : -1;
    const end = start >= 0 ? slots.findIndex((s) => s.id === slotId) : -1;
    setSelectedSlotIds((prev) => {
      const next = new Set(prev);
      if (end >= 0 && prev.size) {
        for (let i = Math.min(start, end); i <= Math.max(start, end); i++) next.add(slots[i].id);
      } else if (!next.delete(slotId)) next.add(slotId);
      return next;
    });
    lastSelected.current = slotId;
  }, []);

  useEffect(() => {
    if (!selectedSlotIds.size) return;
    const valid = new Set(allSlots.map((s) => s.id));
    const kept = Array.from(selectedSlotIds).filter((id) => valid.has(id));
    if (kept.length !== selectedSlotIds.size) setSelectedSlotIds(new Set(kept));
  }, [allSlots, selectedSlotIds]);

  function clearSelection() {
    lastSelected.current = null;
    setSelectedSlotIds(new Set());
  }

  const stagedIds = useMemo(
    () =>
      selectedSlotIds.size
        ? allSlots
            .filter((s) => selectedSlotIds.has(s.id) && s.selection.state === 'staged')
            .map((s) => s.id)
        : [],
    [allSlots, selectedSlotIds],
  );

  const lockedIds = useMemo(
    () =>
      selectedSlotIds.size
        ? allSlots
            .filter((s) => selectedSlotIds.has(s.id) && s.selection.state === 'locked')
            .map((s) => s.id)
        : [],
    [allSlots, selectedSlotIds],
  );

  async function lockSelection() {
    if (!(await lockSelectedStaged(stagedIds))) return;
    setSelectedSlotIds((prev) => {
      const next = new Set(prev);
      for (const id of stagedIds) next.delete(id);
      return next;
    });
  }

  async function unstageSelection() {
    if (!(await unstageSelectedStaged(stagedIds))) return;
    setSelectedSlotIds((prev) => {
      const next = new Set(prev);
      for (const id of stagedIds) next.delete(id);
      return next;
    });
  }

  async function unlockSelection() {
    if (!(await unlockSelectedLocked(lockedIds))) return;
    setSelectedSlotIds((prev) => {
      const next = new Set(prev);
      for (const id of lockedIds) next.delete(id);
      return next;
    });
  }

  return {
    selectedSlotIds,
    toggle,
    clearSelection,
    selectedStagedCount: stagedIds.length,
    selectedLockedCount: lockedIds.length,
    lockSelection,
    unstageSelection,
    unlockSelection,
  };
}
