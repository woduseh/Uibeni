import { useCallback, useState } from 'react';
import type { LivePreviewEvent, LiveProgressInfo, StudioSnapshot } from '../types';

type BySlot<T> = Record<string, T>;

function clearSlot<T extends { job_id: string }>(
  items: BySlot<T>,
  slotId?: string | null,
  jobId?: string,
) {
  if (!slotId) return {};
  const item = items[slotId];
  if (!item || (jobId && item.job_id !== jobId)) return items;
  const next = { ...items };
  delete next[slotId];
  return next;
}

function activeOnly<T>(items: BySlot<T>, active: Set<string>): BySlot<T> {
  return Object.fromEntries(Object.entries(items).filter(([id]) => active.has(id)));
}

export function useAtelierProgress() {
  const [livePreviewBySlot, setPreviews] = useState<BySlot<LivePreviewEvent>>({});
  const [liveProgressBySlot, setProgress] = useState<BySlot<LiveProgressInfo>>({});

  const clearProgress = useCallback((slotId?: string | null, jobId?: string) => {
    setProgress((prev) => clearSlot(prev, slotId, jobId));
    setPreviews((prev) => clearSlot(prev, slotId, jobId));
  }, []);

  const applyProgress = useCallback((progress: LiveProgressInfo) => {
    setProgress((prev) => ({ ...prev, [progress.slot_id]: progress }));
  }, []);

  const applyPreview = useCallback((preview: LivePreviewEvent) => {
    setPreviews((prev) => ({ ...prev, [preview.slot_id]: preview }));
  }, []);

  const syncProgress = useCallback((snap: StudioSnapshot, switched: boolean) => {
    const active = new Set(
      snap.slots
        .filter((s) => ['running', 'submitting', 'cancelling'].includes(s.active_job_status ?? ''))
        .map((s) => s.id),
    );
    setPreviews((prev) => (switched ? {} : activeOnly(prev, active)));
    setProgress((prev) => {
      const next: BySlot<LiveProgressInfo> = switched ? {} : activeOnly(prev, active);
      const { live_progress, live_progress_by_slot } = snap.queue;
      const incoming = Object.values(live_progress_by_slot ?? {});
      if (live_progress) incoming.push(live_progress);
      for (const info of incoming) {
        const current = next[info.slot_id];
        if (active.has(info.slot_id) && (!current || current.updated_at < info.updated_at)) {
          next[info.slot_id] = info;
        }
      }
      return next;
    });
  }, []);

  return {
    livePreviewBySlot,
    liveProgressBySlot,
    clearProgress,
    applyProgress,
    applyPreview,
    syncProgress,
  };
}
