import { useCallback, useEffect, useRef, useState } from 'react';
import { isSameWorkspaceDir, patchSnapshotThumbs, recalcSnapshot } from '../boardLogic';
import type { StudioClient } from '../client';
import type {
  CropRect,
  ExplainedSlotSpec,
  ExportReport,
  LivePreviewEvent,
  LiveProgressInfo,
  PreflightSummary,
  RerollOptions,
  StudioSlotView,
  StudioSnapshot,
  ToastItem,
} from '../types';

const RECENT_STORAGE_KEY = 'uibeni.recent_workspaces.v1';

function loadRecentWorkspaces(): string[] {
  try {
    const raw = window.localStorage.getItem(RECENT_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed)
      ? parsed.filter((v): v is string => typeof v === 'string' && v.trim().length > 0).slice(0, 8)
      : [];
  } catch {
    return [];
  }
}

function saveRecentWorkspace(dir: string): string[] {
  const trimmed = dir.trim();
  if (!trimmed) return loadRecentWorkspaces();
  const next = [trimmed, ...loadRecentWorkspaces().filter((d) => d !== trimmed)].slice(0, 8);
  try {
    window.localStorage.setItem(RECENT_STORAGE_KEY, JSON.stringify(next));
  } catch {
    // ignore storage errors
  }
  return next;
}

function mergeProgressFromSnapshot(
  prev: Record<string, LiveProgressInfo>,
  snap: StudioSnapshot,
  workspaceSwitched: boolean,
): Record<string, LiveProgressInfo> {
  const activeSlotSet = new Set<string>();
  for (const s of snap.slots) {
    if (
      s.active_job_status === 'running' ||
      s.active_job_status === 'submitting' ||
      s.active_job_status === 'cancelling'
    ) {
      activeSlotSet.add(s.id);
    }
  }
  const next: Record<string, LiveProgressInfo> = {};
  if (!workspaceSwitched) {
    for (const [sid, info] of Object.entries(prev)) {
      if (activeSlotSet.has(sid)) {
        next[sid] = info;
      }
    }
  }
  const bySlot = snap.queue.live_progress_by_slot;
  if (bySlot) {
    for (const [sid, info] of Object.entries(bySlot)) {
      next[sid] = info;
    }
  } else if (snap.queue.live_progress) {
    next[snap.queue.live_progress.slot_id] = snap.queue.live_progress;
  }
  return next;
}

export interface UseAtelierSessionOptions {
  client: StudioClient;
  onWorkspaceSwitched?: () => void;
}

export function useAtelierSession({ client, onWorkspaceSwitched }: UseAtelierSessionOptions) {
  const [workspaceDir, setWorkspaceDir] = useState('');
  const [snapshot, setSnapshot] = useState<StudioSnapshot | null>(null);
  const [recentWorkspaces, setRecentWorkspaces] = useState<string[]>(() => loadRecentWorkspaces());
  const [maxAnlas, setMaxAnlas] = useState(0);

  const [livePreviewBySlot, setLivePreviewBySlot] = useState<Record<string, LivePreviewEvent>>({});
  const [liveProgressBySlot, setLiveProgressBySlot] = useState<Record<string, LiveProgressInfo>>(
    {},
  );

  const [exportReport, setExportReport] = useState<ExportReport | null>(null);
  const [preflightLoading, setPreflightLoading] = useState(false);
  const [preflightSummary, setPreflightSummary] = useState<PreflightSummary | null>(null);

  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [statusMessage, setStatusMessage] = useState(
    '에셋 공방 폴더를 열면 실시간 검수 보드가 연결됩니다.',
  );
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [toasts, setToasts] = useState<ToastItem[]>([]);

  const activeDirRef = useRef(workspaceDir);
  activeDirRef.current = workspaceDir;
  const loadedDirRef = useRef<string | null>(null);
  const refreshSeqRef = useRef(0);
  const toastTimersRef = useRef<Map<string, number>>(new Map());
  const onWorkspaceSwitchedRef = useRef(onWorkspaceSwitched);
  onWorkspaceSwitchedRef.current = onWorkspaceSwitched;

  const dismissToast = useCallback((id: string) => {
    const timer = toastTimersRef.current.get(id);
    if (timer !== undefined) {
      window.clearTimeout(timer);
      toastTimersRef.current.delete(id);
    }
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const pushToast = useCallback(
    (
      message: string,
      opts?: { tone?: ToastItem['tone']; actionLabel?: string; onAction?: () => void },
    ) => {
      setStatusMessage(message);
      const id = `toast_${Date.now()}_${Math.random().toString(36).slice(2, 7)}`;
      const item: ToastItem = {
        id,
        message,
        tone: opts?.tone ?? 'info',
        actionLabel: opts?.actionLabel,
        onAction: opts?.onAction,
      };
      setToasts((prev) => [...prev.slice(-2), item]);
      const timeoutMs = opts?.actionLabel ? 7000 : 4200;
      const timer = window.setTimeout(() => {
        dismissToast(id);
      }, timeoutMs);
      toastTimersRef.current.set(id, timer);
    },
    [dismissToast],
  );

  useEffect(() => {
    const timers = toastTimersRef.current;
    return () => {
      for (const timer of timers.values()) {
        window.clearTimeout(timer);
      }
      timers.clear();
    };
  }, []);

  const refreshWorkspace = useCallback(
    async (targetDir: string, silent = false) => {
      const trimmed = targetDir.trim();
      if (!trimmed) {
        setErrorMessage('에셋 공방 폴더 경로를 입력해 주세요.');
        return;
      }
      const seq = ++refreshSeqRef.current;
      if (!silent) {
        setLoading(true);
      }
      setErrorMessage(null);
      try {
        const next = await client.loadSnapshot(trimmed);
        if (seq !== refreshSeqRef.current) {
          return;
        }
        const switched =
          loadedDirRef.current !== null &&
          !isSameWorkspaceDir(loadedDirRef.current, next.workspace_dir);
        loadedDirRef.current = next.workspace_dir;
        if (switched) {
          setMaxAnlas(0);
          setLivePreviewBySlot({});
          setExportReport(null);
          setPreflightSummary(null);
          onWorkspaceSwitchedRef.current?.();
        }
        setLiveProgressBySlot((prev) => mergeProgressFromSnapshot(prev, next, switched));
        setSnapshot(next);
        setWorkspaceDir(next.workspace_dir);
        if (client.isDesktop) {
          setRecentWorkspaces(saveRecentWorkspace(next.workspace_dir));
        }
        setStatusMessage(
          `${next.workspace_name} · 총 ${next.total_slots}개 슬롯 (잠금 ${next.locked_slots}, 가승인 ${next.staged_slots})`,
        );
      } catch (err) {
        if (seq === refreshSeqRef.current) {
          setErrorMessage(String(err));
        }
      } finally {
        if (!silent && seq === refreshSeqRef.current) {
          setLoading(false);
        }
      }
    },
    [client],
  );

  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let active = true;

    void client.getInitialWorkspace().then((initial) => {
      if (active && initial) {
        setWorkspaceDir(initial);
        void refreshWorkspace(initial);
      }
    });

    void client
      .subscribeEvents({
        onChanged: (payload) => {
          if (!active || !isSameWorkspaceDir(payload.workspaceDir, activeDirRef.current)) return;
          void refreshWorkspace(activeDirRef.current, true);
          setStatusMessage(`변경 감지 (${payload.changedPaths.length}건) · 보드 동기화`);
        },
        onProgress: (payload) => {
          if (!active || !isSameWorkspaceDir(payload.workspaceDir, activeDirRef.current)) return;
          if (payload.progress) {
            const incoming = payload.progress;
            setLiveProgressBySlot((prev) => ({
              ...prev,
              [incoming.slot_id]: incoming,
            }));
            setSnapshot((prev) =>
              prev
                ? {
                    ...prev,
                    queue: {
                      ...prev.queue,
                      live_progress: incoming,
                      live_progress_by_slot: {
                        ...(prev.queue.live_progress_by_slot ?? {}),
                        [incoming.slot_id]: incoming,
                      },
                    },
                  }
                : prev,
            );
          } else {
            const targetSlotId =
              typeof payload.slotId === 'string' && payload.slotId.length > 0
                ? payload.slotId
                : null;
            if (targetSlotId) {
              setLiveProgressBySlot((prev) => {
                if (!(targetSlotId in prev)) return prev;
                const next = { ...prev };
                delete next[targetSlotId];
                return next;
              });
              setLivePreviewBySlot((prev) => {
                if (!(targetSlotId in prev)) return prev;
                const next = { ...prev };
                delete next[targetSlotId];
                return next;
              });
              setSnapshot((prev) => {
                if (!prev) return prev;
                const nextMap = { ...(prev.queue.live_progress_by_slot ?? {}) };
                delete nextMap[targetSlotId];
                const nextPrimary =
                  prev.queue.live_progress?.slot_id === targetSlotId
                    ? (Object.values(nextMap)[0] ?? null)
                    : prev.queue.live_progress;
                return {
                  ...prev,
                  queue: {
                    ...prev.queue,
                    live_progress: nextPrimary,
                    live_progress_by_slot: nextMap,
                  },
                };
              });
            } else {
              setLiveProgressBySlot({});
              setLivePreviewBySlot({});
              setSnapshot((prev) =>
                prev
                  ? {
                      ...prev,
                      queue: {
                        ...prev.queue,
                        live_progress: null,
                        live_progress_by_slot: {},
                      },
                    }
                  : prev,
              );
            }
          }
        },
        onPreview: (payload) => {
          if (!active || !isSameWorkspaceDir(payload.workspaceDir, activeDirRef.current)) return;
          setLivePreviewBySlot((prev) => ({
            ...prev,
            [payload.preview.slot_id]: payload.preview,
          }));
        },
        onThumbsReady: (payload) => {
          if (!active || !isSameWorkspaceDir(payload.workspaceDir, activeDirRef.current)) return;
          setSnapshot((prev) => (prev ? patchSnapshotThumbs(prev, payload.thumbs) : prev));
        },
        onJob: (payload) => {
          if (!active || !isSameWorkspaceDir(payload.workspaceDir, activeDirRef.current)) return;
          const slotId = typeof payload.job.slot_id === 'string' ? payload.job.slot_id : null;
          const status = typeof payload.job.status === 'string' ? payload.job.status : null;
          if (
            slotId &&
            status &&
            ['completed', 'failed', 'cancelled', 'uncertain'].includes(status)
          ) {
            setLivePreviewBySlot((prev) => {
              if (!(slotId in prev)) return prev;
              const next = { ...prev };
              delete next[slotId];
              return next;
            });
            setLiveProgressBySlot((prev) => {
              if (!(slotId in prev)) return prev;
              const next = { ...prev };
              delete next[slotId];
              return next;
            });
          }
        },
      })
      .then((fn) => {
        if (active) {
          unlisten = fn;
        } else {
          fn?.();
        }
      });

    return () => {
      active = false;
      unlisten?.();
    };
  }, [client, refreshWorkspace]);

  const stageSlotCandidate = useCallback(
    async (slot: StudioSlotView, candidateId: string) => {
      if (!snapshot) return;
      const targetWs = snapshot.workspace_dir;
      setErrorMessage(null);
      setSnapshot((prev) =>
        prev
          ? recalcSnapshot({
              ...prev,
              slots: prev.slots.map((s) =>
                s.id === slot.id
                  ? { ...s, selection: { state: 'staged', candidate_id: candidateId } }
                  : s,
              ),
            })
          : prev,
      );
      const badge = slot.candidates.find((c) => c.id === candidateId)?.badge ?? '';
      pushToast(`${slot.id} ${badge} 가승인(staged)`);

      try {
        await client.stagePick(targetWs, slot.id, candidateId);
      } catch (err) {
        setErrorMessage(String(err));
        void refreshWorkspace(targetWs, true);
      }
    },
    [client, snapshot, pushToast, refreshWorkspace],
  );

  const lockSlotCandidate = useCallback(
    async (slot: StudioSlotView, candidateId: string) => {
      if (!snapshot) return;
      const targetWs = snapshot.workspace_dir;
      setErrorMessage(null);
      setSnapshot((prev) =>
        prev
          ? recalcSnapshot({
              ...prev,
              slots: prev.slots.map((s) =>
                s.id === slot.id
                  ? {
                      ...s,
                      selection: { state: 'locked', candidate_id: candidateId },
                    }
                  : s,
              ),
            })
          : prev,
      );
      pushToast(`${slot.id} 최종 잠금(locked) 확정`, { tone: 'ok' });

      try {
        await client.lockPick(targetWs, slot.id, candidateId);
      } catch (err) {
        setErrorMessage(String(err));
        void refreshWorkspace(targetWs, true);
      }
    },
    [client, snapshot, pushToast, refreshWorkspace],
  );

  const lockAllStaged = useCallback(async () => {
    if (!snapshot || snapshot.staged_slots === 0) return;
    const targetWs = snapshot.workspace_dir;
    setBusy(true);
    setErrorMessage(null);
    setSnapshot((prev) =>
      prev
        ? recalcSnapshot({
            ...prev,
            slots: prev.slots.map((s) =>
              s.selection.state === 'staged'
                ? {
                    ...s,
                    selection: {
                      state: 'locked',
                      candidate_id: s.selection.candidate_id,
                    },
                  }
                : s,
            ),
          })
        : prev,
    );
    try {
      const res = await client.lockAllStaged(targetWs);
      pushToast(`가승인 ${res.locked_count}개 슬롯을 한 번에 최종 잠금했어요.`, { tone: 'ok' });
    } catch (err) {
      setErrorMessage(String(err));
      void refreshWorkspace(targetWs, true);
    } finally {
      setBusy(false);
    }
  }, [client, snapshot, pushToast, refreshWorkspace]);

  const lockSelectedStaged = useCallback(
    async (slotIds: string[]) => {
      if (!snapshot || slotIds.length === 0) return;
      const targetWs = snapshot.workspace_dir;
      const targets = snapshot.slots.filter(
        (s) => slotIds.includes(s.id) && s.selection.state === 'staged',
      );
      if (targets.length === 0) return;
      setBusy(true);
      setErrorMessage(null);
      try {
        for (const slot of targets) {
          if (slot.selection.state === 'staged') {
            await client.lockPick(targetWs, slot.id, slot.selection.candidate_id);
          }
        }
        await refreshWorkspace(targetWs, true);
        pushToast(`선택한 가승인 ${targets.length}개 슬롯을 최종 잠금했어요.`, { tone: 'ok' });
      } catch (err) {
        setErrorMessage(String(err));
        void refreshWorkspace(targetWs, true);
      } finally {
        setBusy(false);
      }
    },
    [client, snapshot, pushToast, refreshWorkspace],
  );

  const unlockSlot = useCallback(
    async (slot: StudioSlotView) => {
      if (!snapshot) return;
      const targetWs = snapshot.workspace_dir;
      setErrorMessage(null);
      setSnapshot((prev) =>
        prev
          ? recalcSnapshot({
              ...prev,
              slots: prev.slots.map((s) =>
                s.id === slot.id && s.selection.state === 'locked'
                  ? {
                      ...s,
                      selection: {
                        state: 'staged',
                        candidate_id: s.selection.candidate_id,
                      },
                    }
                  : s,
              ),
            })
          : prev,
      );
      pushToast(`${slot.id} 잠금 해제`);

      try {
        await client.unlockSlot(targetWs, slot.id);
      } catch (err) {
        setErrorMessage(String(err));
        void refreshWorkspace(targetWs, true);
      }
    },
    [client, snapshot, pushToast, refreshWorkspace],
  );

  const rerollSlot = useCallback(
    async (slot: StudioSlotView, options?: Partial<RerollOptions>) => {
      if (!snapshot) return;
      if (slot.selection.state === 'locked') {
        setErrorMessage(`${slot.id} 슬롯은 잠금 상태입니다. 먼저 잠금을 해제해 주세요.`);
        return;
      }
      const samples = options?.samplesPerSlot ?? 1;
      const est = slot.estimated_anlas * samples;
      const budget = options?.maxAnlas ?? maxAnlas;
      if (est > budget) {
        setErrorMessage(
          `${slot.id} 리롤에는 예상 ${est} Anlas가 필요합니다. Anlas 상한(${budget})을 올려 주세요.`,
        );
        return;
      }
      setBusy(true);
      setErrorMessage(null);
      try {
        await client.rerollSlot(snapshot.workspace_dir, slot.id, {
          samplesPerSlot: samples,
          maxAnlas: budget,
          seed: options?.seed,
          paramsOverride: options?.paramsOverride,
        });
        await refreshWorkspace(snapshot.workspace_dir, true);
        const seedNote =
          options?.seed !== undefined && options?.seed !== null ? ` (시드 ${options.seed})` : '';
        pushToast(`${slot.id} 리롤 ${samples}건${seedNote}을 큐에 등록했어요.`, { tone: 'ok' });
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [client, snapshot, maxAnlas, refreshWorkspace, pushToast],
  );

  const unrejectCandidate = useCallback(
    async (slotId: string, candidateId: string) => {
      if (!snapshot) return;
      setBusy(true);
      setErrorMessage(null);
      try {
        const res = await client.unrejectCandidate(snapshot.workspace_dir, slotId, candidateId);
        await refreshWorkspace(snapshot.workspace_dir, true);
        if (res.restored_count > 0) {
          pushToast(`${slotId} 폐기 후보를 복원했어요.`, { tone: 'ok' });
        }
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [client, snapshot, refreshWorkspace, pushToast],
  );

  const rejectCandidate = useCallback(
    async (slot: StudioSlotView, candidateId: string) => {
      if (!snapshot) return;
      if (slot.selection.state === 'locked' && slot.selection.candidate_id === candidateId) {
        setErrorMessage(`${slot.id} 슬롯의 최종 잠금 선정본은 잠금 해제 후 폐기할 수 있어요.`);
        return;
      }
      const targetWs = snapshot.workspace_dir;
      setErrorMessage(null);
      setSnapshot((prev) =>
        prev
          ? recalcSnapshot({
              ...prev,
              slots: prev.slots.map((s) => {
                if (s.id !== slot.id) return s;
                const remaining = s.candidates
                  .filter((c) => c.id !== candidateId)
                  .map((c, idx) => ({ ...c, badge: `#${idx + 1}` }));
                const resetSel =
                  s.selection.state === 'staged' && s.selection.candidate_id === candidateId;
                return {
                  ...s,
                  candidates: remaining,
                  rejected_count: s.rejected_count + 1,
                  selection: resetSel ? { state: 'empty' } : s.selection,
                };
              }),
            })
          : prev,
      );

      try {
        await client.rejectCandidate(targetWs, slot.id, candidateId);
        pushToast(`${slot.id} 후보 1건을 폐기했어요.`, {
          tone: 'info',
          actionLabel: '실행 취소',
          onAction: () => {
            void unrejectCandidate(slot.id, candidateId);
          },
        });
      } catch (err) {
        setErrorMessage(String(err));
        void refreshWorkspace(targetWs, true);
      }
    },
    [client, snapshot, pushToast, unrejectCandidate, refreshWorkspace],
  );

  const saveCrop = useCallback(
    async (slot: StudioSlotView, crop: CropRect | null) => {
      if (!snapshot) return;
      const targetWs = snapshot.workspace_dir;
      setErrorMessage(null);
      setSnapshot((prev) =>
        prev
          ? {
              ...prev,
              slots: prev.slots.map((s) => (s.id === slot.id ? { ...s, crop } : s)),
            }
          : prev,
      );

      try {
        await client.setSlotCrop(targetWs, slot.id, crop);
        pushToast(crop ? `${slot.id} 프레이밍 크롭 저장 완료` : `${slot.id} 크롭 원본 복원`, {
          tone: 'ok',
        });
      } catch (err) {
        setErrorMessage(String(err));
        void refreshWorkspace(targetWs, true);
        throw err;
      }
    },
    [client, snapshot, pushToast, refreshWorkspace],
  );

  const saveCropBatch = useCallback(
    async (slotIds: string[], crop: CropRect | null) => {
      if (!snapshot || slotIds.length === 0) return;
      const targetWs = snapshot.workspace_dir;
      const idSet = new Set(slotIds);
      setErrorMessage(null);
      setSnapshot((prev) =>
        prev
          ? {
              ...prev,
              slots: prev.slots.map((s) => (idSet.has(s.id) ? { ...s, crop } : s)),
            }
          : prev,
      );

      try {
        await client.setCropBatch(targetWs, slotIds, crop);
        pushToast(`${slotIds.length}개 슬롯에 동일 프레이밍 크롭을 일괄 적용했어요.`, {
          tone: 'ok',
        });
      } catch (err) {
        setErrorMessage(String(err));
        void refreshWorkspace(targetWs, true);
        throw err;
      }
    },
    [client, snapshot, pushToast, refreshWorkspace],
  );

  const runBatchEnqueue = useCallback(
    async (opts: {
      slotIds: string[];
      samplesPerSlot: number;
      maxAnlas: number;
      maxImages?: number;
    }) => {
      if (!snapshot) return;
      setBusy(true);
      setErrorMessage(null);
      try {
        const res = await client.enqueueBatch(snapshot.workspace_dir, {
          slotIds: opts.slotIds,
          samplesPerSlot: opts.samplesPerSlot,
          maxAnlas: opts.maxAnlas,
          maxImages: opts.maxImages,
        });
        await refreshWorkspace(snapshot.workspace_dir, true);
        pushToast(
          res.enqueued > 0
            ? `생성 작업 ${res.enqueued}건을 큐에 등록했어요.`
            : (res.message ?? '등록할 슬롯이 없습니다.'),
          { tone: res.enqueued > 0 ? 'ok' : 'info' },
        );
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [client, snapshot, refreshWorkspace, pushToast],
  );

  const runBatchRefine = useCallback(
    async (opts: {
      slotIds: string[];
      samplesPerSlot: number;
      maxAnlas: number;
      maxImages?: number;
    }) => {
      if (!snapshot) return;
      setBusy(true);
      setErrorMessage(null);
      try {
        const res = await client.refineBatch(snapshot.workspace_dir, {
          slotIds: opts.slotIds,
          samplesPerSlot: opts.samplesPerSlot,
          maxAnlas: opts.maxAnlas,
          maxImages: opts.maxImages,
        });
        await refreshWorkspace(snapshot.workspace_dir, true);
        pushToast(
          res.enqueued > 0
            ? `리파인 작업 ${res.enqueued}건을 큐에 등록했어요.`
            : (res.message ?? '리파인할 가승인 슬롯이 없습니다.'),
          { tone: res.enqueued > 0 ? 'ok' : 'info' },
        );
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [client, snapshot, refreshWorkspace, pushToast],
  );

  const runPreflight = useCallback(
    async (refreshCache = true): Promise<boolean> => {
      if (!snapshot) return false;
      setPreflightLoading(true);
      setErrorMessage(null);
      try {
        const result = await client.runPreflight(snapshot.workspace_dir, refreshCache);
        setPreflightSummary(result);
        return true;
      } catch (err) {
        setErrorMessage(String(err));
        return false;
      } finally {
        setPreflightLoading(false);
      }
    },
    [client, snapshot],
  );

  const explainSlot = useCallback(
    async (slotId: string): Promise<ExplainedSlotSpec | null> => {
      if (!snapshot) return null;
      const report = await client.explainSlot(snapshot.workspace_dir, slotId);
      return report.slots[0] ?? null;
    },
    [client, snapshot],
  );

  const cancelSlotJob = useCallback(
    async (slotId: string) => {
      if (!snapshot) return;
      setBusy(true);
      setErrorMessage(null);
      try {
        const res = await client.controlBatch(snapshot.workspace_dir, 'cancel', {
          slotIds: [slotId],
        });
        const draining = Number(res.draining_running ?? 0);
        if (draining === 0) {
          setLivePreviewBySlot((prev) => {
            const next = { ...prev };
            delete next[slotId];
            return next;
          });
          setLiveProgressBySlot((prev) => {
            const next = { ...prev };
            delete next[slotId];
            return next;
          });
        }
        await refreshWorkspace(snapshot.workspace_dir, true);
        pushToast(
          draining > 0
            ? `${slotId} 취소 요청됨 · 이미 전송된 NovelAI 결과는 후보로 보존해요.`
            : `${slotId} 생성을 중단했어요.`,
          { tone: draining > 0 ? 'info' : 'warn' },
        );
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [client, snapshot, refreshWorkspace, pushToast],
  );

  const runQueueAction = useCallback(
    async (action: 'pause' | 'resume' | 'cancel' | 'recover', discard?: boolean) => {
      if (!snapshot) return;
      setBusy(true);
      setErrorMessage(null);
      try {
        const res = await client.controlBatch(snapshot.workspace_dir, action, {
          acknowledgeDiscard: discard,
        });
        const draining = Number(res.draining_running ?? 0);
        if (action === 'cancel' && draining === 0) {
          setLivePreviewBySlot({});
          setLiveProgressBySlot({});
        }
        await refreshWorkspace(snapshot.workspace_dir, true);
        if (action === 'cancel') {
          const pending = Number(res.cancelled_pending ?? 0);
          const running = Number(res.cancelled_running ?? 0);
          pushToast(
            draining > 0
              ? `대기 ${pending}건 취소 · 전송 중 NovelAI ${draining}건은 결과 보존 후 종료해요.`
              : `배치 작업 취소 완료 (대기 ${pending}건, 실행 ${running}건)`,
            { tone: draining > 0 ? 'info' : 'warn' },
          );
        } else {
          const msgMap = {
            pause: '배치 큐를 일시정지했어요.',
            resume: '배치 큐를 재개했어요.',
            recover: discard
              ? '회수 불가 불확실(uncertain) 작업을 자동 재제출 없이 정리했어요.'
              : '불확실(uncertain) 작업 결과 회수 및 재연결을 점검했어요.',
          };
          pushToast(msgMap[action]);
        }
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [client, snapshot, refreshWorkspace, pushToast],
  );

  const runGc = useCallback(async () => {
    if (!snapshot) return;
    setBusy(true);
    setErrorMessage(null);
    try {
      const res = await client.gcAtelier(snapshot.workspace_dir, false);
      const kb = Math.round(res.freed_bytes / 1024);
      pushToast(
        `임시 파일 정리 완료 · 폐기 ${res.removed_rejected_files}, 썸네일 ${res.removed_orphan_thumbs}, 시트 ${res.removed_temp_sheets} (${kb} KB)`,
        { tone: 'ok' },
      );
    } catch (err) {
      setErrorMessage(String(err));
    } finally {
      setBusy(false);
    }
  }, [client, snapshot, pushToast]);

  const runExport = useCallback(
    async (includeStaged: boolean, dryRun: boolean, force: boolean, pruneOrphans: boolean) => {
      if (!snapshot) return;
      setBusy(true);
      setErrorMessage(null);
      try {
        const report = await client.exportAtelier(snapshot.workspace_dir, {
          includeStaged,
          dryRun,
          force,
          pruneOrphans,
        });
        setExportReport(report);
        pushToast(
          `${dryRun ? '모의 배포' : '배포 완료'} ${report.exported_count}장 (캐시 스킵 ${report.unchanged_count ?? 0})`,
          { tone: 'ok' },
        );
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [client, snapshot, pushToast],
  );

  return {
    workspaceDir,
    setWorkspaceDir,
    snapshot,
    recentWorkspaces,
    maxAnlas,
    setMaxAnlas,
    livePreviewBySlot,
    liveProgressBySlot,
    exportReport,
    setExportReport,
    preflightLoading,
    preflightSummary,
    loading,
    busy,
    setBusy,
    statusMessage,
    errorMessage,
    setErrorMessage,
    toasts,
    dismissToast,
    pushToast,
    refreshWorkspace,
    stageSlotCandidate,
    lockSlotCandidate,
    lockAllStaged,
    lockSelectedStaged,
    unlockSlot,
    rerollSlot,
    rejectCandidate,
    unrejectCandidate,
    saveCrop,
    saveCropBatch,
    runBatchEnqueue,
    runBatchRefine,
    runPreflight,
    explainSlot,
    cancelSlotJob,
    runQueueAction,
    runGc,
    runExport,
  };
}
