import {
  Activity,
  AlertTriangle,
  Download,
  FolderOpen,
  FolderPlus,
  Grid,
  LayoutGrid,
  Lock,
  Play,
  RefreshCw,
  Search,
  ShieldCheck,
  Sparkles,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  buildMatrixLayout,
  filterSlots,
  isSameWorkspaceDir,
  navigateBoardKey,
  patchSnapshotThumbs,
  recalcSnapshot,
  reconcileAxisSelection,
  slotSelectionCandidateId,
} from './boardLogic';
import { type StudioClient, createStudioClient } from './client';
import { ExportModal } from './components/ExportModal';
import { LightboxModal, type LightboxMode } from './components/LightboxModal';
import { PreflightModal } from './components/PreflightModal';
import { QueueDrawer } from './components/QueueDrawer';
import { type BoardViewMode, SlotBoard } from './components/SlotBoard';
import { ToastStack } from './components/ToastStack';
import type {
  CropRect,
  ExportReport,
  LivePreviewEvent,
  MatrixDensity,
  PreflightSummary,
  RerollOptions,
  SlotFilterKind,
  StudioSlotView,
  StudioSnapshot,
  ToastItem,
} from './types';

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

function BeniHankoMark() {
  return (
    <svg
      className="brand-hanko"
      width="24"
      height="24"
      viewBox="0 0 24 24"
      fill="none"
      aria-hidden="true"
    >
      <rect x="1.5" y="1.5" width="21" height="21" rx="4" fill="#E0435B" />
      <rect x="4" y="4" width="16" height="16" rx="2" stroke="#15171B" strokeWidth="1.4" />
      <path
        d="M8.5 7.8V13.1C8.5 15.1 9.95 16.5 12 16.5C14.05 16.5 15.5 15.1 15.5 13.1V7.8"
        stroke="#F5F6F8"
        strokeWidth="2.1"
        strokeLinecap="round"
      />
    </svg>
  );
}

interface AppProps {
  client?: StudioClient;
}

export function App({ client: injectedClient }: AppProps = {}) {
  const client = useMemo(() => injectedClient ?? createStudioClient(), [injectedClient]);

  const [workspaceDir, setWorkspaceDir] = useState('');
  const [snapshot, setSnapshot] = useState<StudioSnapshot | null>(null);
  const [recentWorkspaces, setRecentWorkspaces] = useState<string[]>(() => loadRecentWorkspaces());

  const [filter, setFilter] = useState<SlotFilterKind>('all');
  const [anchorsOnly, setAnchorsOnly] = useState(false);
  const [query, setQuery] = useState('');
  const [maxAnlas, setMaxAnlas] = useState(0);
  const [viewMode, setViewMode] = useState<BoardViewMode>('matrix');
  const [density, setDensity] = useState<MatrixDensity>('m');
  const [axisSelection, setAxisSelection] = useState<{ rowAxis: string; colAxis: string }>({
    rowAxis: '',
    colAxis: '',
  });
  const { rowAxis, colAxis } = axisSelection;
  const setRowAxis = useCallback((nextRow: string) => {
    setAxisSelection((prev) => ({ rowAxis: nextRow, colAxis: prev.colAxis }));
  }, []);
  const setColAxis = useCallback((nextCol: string) => {
    setAxisSelection((prev) => ({ rowAxis: prev.rowAxis, colAxis: nextCol }));
  }, []);
  const [autoAdvance, setAutoAdvance] = useState(true);

  const [focusedSlotId, setFocusedSlotId] = useState<string | null>(null);
  const [lightboxOpen, setLightboxOpen] = useState(false);
  const [lightboxMode, setLightboxMode] = useState<LightboxMode>('compare');
  const [activeCandidateBySlot, setActiveCandidateBySlot] = useState<Record<string, string>>({});
  const [previewCandidateBySlot, setPreviewCandidateBySlot] = useState<Record<string, string>>({});
  const [livePreviewBySlot, setLivePreviewBySlot] = useState<Record<string, LivePreviewEvent>>({});

  const [queueDrawerOpen, setQueueDrawerOpen] = useState(false);
  const [exportOpen, setExportOpen] = useState(false);
  const [exportReport, setExportReport] = useState<ExportReport | null>(null);
  const [preflightOpen, setPreflightOpen] = useState(false);
  const [preflightLoading, setPreflightLoading] = useState(false);
  const [preflightSummary, setPreflightSummary] = useState<PreflightSummary | null>(null);

  const [initDir, setInitDir] = useState('');
  const [initName, setInitName] = useState('');
  const [initPreset, setInitPreset] = useState('nai-v5');
  const [initTargetBot, setInitTargetBot] = useState('');
  const [initFromImage, setInitFromImage] = useState('');

  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [statusMessage, setStatusMessage] = useState(
    '에셋 공방 폴더를 열면 실시간 검수 보드가 연결됩니다.',
  );
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [toasts, setToasts] = useState<ToastItem[]>([]);

  const activeDirRef = useRef(workspaceDir);
  activeDirRef.current = workspaceDir;
  const toastTimersRef = useRef<Map<string, number>>(new Map());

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

  const axesKey = useMemo(() => Object.keys(snapshot?.axes ?? {}).join('\u0000'), [snapshot?.axes]);
  const workspaceKey = snapshot?.workspace_dir ?? '';

  useEffect(() => {
    if (!workspaceKey) return;
    const names = axesKey ? axesKey.split('\u0000') : [];
    setAxisSelection((prev) => reconcileAxisSelection(names, prev.rowAxis, prev.colAxis));
  }, [workspaceKey, axesKey]);

  const anyModalOpen = lightboxOpen || exportOpen || preflightOpen;
  useEffect(() => {
    if (errorMessage && anyModalOpen) {
      pushToast(errorMessage, { tone: 'warn' });
    }
  }, [errorMessage, anyModalOpen, pushToast]);

  const refreshWorkspace = useCallback(
    async (targetDir: string, silent = false) => {
      const trimmed = targetDir.trim();
      if (!trimmed) {
        setErrorMessage('에셋 공방 폴더 경로를 입력해 주세요.');
        return;
      }
      if (!silent) {
        setLoading(true);
      }
      setErrorMessage(null);
      try {
        const next = await client.loadSnapshot(trimmed);
        setSnapshot(next);
        setWorkspaceDir(next.workspace_dir);
        if (client.isDesktop) {
          setRecentWorkspaces(saveRecentWorkspace(next.workspace_dir));
        }
        setStatusMessage(
          `${next.workspace_name} · 총 ${next.total_slots}개 슬롯 (잠금 ${next.locked_slots}, 가승인 ${next.staged_slots})`,
        );
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        if (!silent) {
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
          setSnapshot((prev) =>
            prev
              ? {
                  ...prev,
                  queue: {
                    ...prev.queue,
                    live_progress: payload.progress,
                  },
                }
              : prev,
          );
          if (!payload.progress) {
            setLivePreviewBySlot({});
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

  const filteredSlots = useMemo(
    () => (snapshot ? filterSlots(snapshot.slots, filter, anchorsOnly, query) : []),
    [snapshot, filter, anchorsOnly, query],
  );

  const matrixLayout = useMemo(() => {
    if (!snapshot || viewMode !== 'matrix') return null;
    return buildMatrixLayout(filteredSlots, snapshot.slots, snapshot.axes ?? {}, rowAxis, colAxis);
  }, [snapshot, viewMode, filteredSlots, rowAxis, colAxis]);

  const activeSlotIndex = useMemo(() => {
    if (!focusedSlotId) return -1;
    return filteredSlots.findIndex((s) => s.id === focusedSlotId);
  }, [filteredSlots, focusedSlotId]);

  const activeSlot: StudioSlotView | null =
    activeSlotIndex >= 0 ? filteredSlots[activeSlotIndex] : null;

  const activeSlotGroup = useMemo(() => {
    if (!snapshot || !activeSlot)
      return { ids: [] as string[], label: undefined as string | undefined };
    const rowVal = rowAxis ? activeSlot.axis_values?.[rowAxis] : undefined;
    if (rowVal && rowAxis) {
      const ids = snapshot.slots
        .filter((s) => s.axis_values?.[rowAxis] === rowVal)
        .map((s) => s.id);
      return { ids, label: `${rowVal} 행` };
    }
    return { ids: [activeSlot.id], label: undefined };
  }, [snapshot, activeSlot, rowAxis]);

  const resolveActiveCandidateId = useCallback(
    (slot: StudioSlotView | null): string | null => {
      if (!slot || slot.candidates.length === 0) return null;
      const explicit = activeCandidateBySlot[slot.id];
      if (explicit && slot.candidates.some((c) => c.id === explicit)) {
        return explicit;
      }
      const selected = slotSelectionCandidateId(slot);
      if (selected && slot.candidates.some((c) => c.id === selected)) {
        return selected;
      }
      return slot.candidates[0]?.id ?? null;
    },
    [activeCandidateBySlot],
  );

  const openSlotLightbox = useCallback((slot: StudioSlotView) => {
    setFocusedSlotId(slot.id);
    const chosen = slotSelectionCandidateId(slot) ?? slot.candidates[0]?.id ?? null;
    if (chosen) {
      setActiveCandidateBySlot((prev) => ({ ...prev, [slot.id]: chosen }));
    }
    setLightboxOpen(true);
  }, []);

  const openSlotById = useCallback(
    (slotId: string) => {
      const target = snapshot?.slots.find((s) => s.id === slotId);
      if (target) {
        setFilter('all');
        setAnchorsOnly(false);
        setQuery('');
        openSlotLightbox(target);
      }
    },
    [snapshot, openSlotLightbox],
  );

  const handlePickFolder = useCallback(async () => {
    const picked = await client.pickFolder();
    if (picked) {
      setWorkspaceDir(picked);
      await refreshWorkspace(picked);
    }
  }, [client, refreshWorkspace]);

  const handleCreateWorkspace = useCallback(
    async (event: React.FormEvent) => {
      event.preventDefault();
      if (!initDir.trim() || !initName.trim()) {
        setErrorMessage('새 공방 폴더 경로와 이름을 모두 입력해 주세요.');
        return;
      }
      setBusy(true);
      setErrorMessage(null);
      try {
        await client.initWorkspace(
          initDir.trim(),
          initName.trim(),
          initTargetBot.trim() || null,
          initPreset,
          initFromImage.trim() || null,
        );
        await refreshWorkspace(initDir.trim());
        pushToast(`새 공방 ${initName.trim()} 초기화 완료`, { tone: 'ok' });
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [
      client,
      initDir,
      initName,
      initTargetBot,
      initPreset,
      initFromImage,
      refreshWorkspace,
      pushToast,
    ],
  );

  const advanceToNextUnconfirmed = useCallback(
    (justLockedSlotId: string) => {
      if (!autoAdvance || filteredSlots.length <= 1) return;
      const startIdx = filteredSlots.findIndex((s) => s.id === justLockedSlotId);
      for (let step = 1; step < filteredSlots.length; step += 1) {
        const cand = filteredSlots[(startIdx + step) % filteredSlots.length];
        if (cand && cand.selection.state !== 'locked') {
          setFocusedSlotId(cand.id);
          return;
        }
      }
    },
    [autoAdvance, filteredSlots],
  );

  const handleSelectCandidate = useCallback(
    async (slot: StudioSlotView, candidateId: string) => {
      setActiveCandidateBySlot((prev) => ({ ...prev, [slot.id]: candidateId }));
      if (slot.selection.state === 'locked') {
        pushToast(`${slot.id} 후보 전환 (최종 잠금 변경은 Enter 키)`);
        return;
      }
      if (!snapshot) return;
      const prevSnap = snapshot;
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
        await client.stagePick(prevSnap.workspace_dir, slot.id, candidateId);
      } catch (err) {
        setSnapshot(prevSnap);
        setErrorMessage(String(err));
      }
    },
    [client, snapshot, pushToast],
  );

  const handleLock = useCallback(
    async (slot: StudioSlotView, candidateId: string) => {
      if (!snapshot) return;
      const prevSnap = snapshot;
      const pickedCand = slot.candidates.find((c) => c.id === candidateId);
      setErrorMessage(null);
      setSnapshot((prev) =>
        prev
          ? recalcSnapshot({
              ...prev,
              slots: prev.slots.map((s) => {
                if (s.id === slot.id) {
                  return {
                    ...s,
                    selection: { state: 'locked', candidate_id: candidateId },
                  };
                }
                if (s.depends_on.includes(slot.id) && pickedCand) {
                  return {
                    ...s,
                    ref_image_path: pickedCand.abs_path,
                    ref_label: slot.id,
                  };
                }
                return s;
              }),
            })
          : prev,
      );
      pushToast(`${slot.id} 최종 잠금(locked) 확정`, { tone: 'ok' });
      advanceToNextUnconfirmed(slot.id);

      try {
        await client.lockPick(prevSnap.workspace_dir, slot.id, candidateId);
      } catch (err) {
        setSnapshot(prevSnap);
        setErrorMessage(String(err));
      }
    },
    [client, snapshot, advanceToNextUnconfirmed, pushToast],
  );

  const handleLockAllStaged = useCallback(async () => {
    if (!snapshot || snapshot.staged_slots === 0) return;
    const prevSnap = snapshot;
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
      const res = await client.lockAllStaged(prevSnap.workspace_dir);
      pushToast(`가승인 ${res.locked_count}개 슬롯을 한 번에 최종 잠금했어요.`, { tone: 'ok' });
    } catch (err) {
      setSnapshot(prevSnap);
      setErrorMessage(String(err));
    } finally {
      setBusy(false);
    }
  }, [client, snapshot, pushToast]);

  const handleUnlock = useCallback(
    async (slot: StudioSlotView) => {
      if (!snapshot) return;
      const prevSnap = snapshot;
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
        await client.unlockSlot(prevSnap.workspace_dir, slot.id);
      } catch (err) {
        setSnapshot(prevSnap);
        setErrorMessage(String(err));
      }
    },
    [client, snapshot, pushToast],
  );

  const handleReroll = useCallback(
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

  const handleUnreject = useCallback(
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

  const handleReject = useCallback(
    async (slot: StudioSlotView, candidateId: string) => {
      if (!snapshot) return;
      if (slot.selection.state === 'locked') {
        setErrorMessage(`${slot.id} 슬롯은 잠금 상태라 후보를 폐기할 수 없습니다.`);
        return;
      }
      const prevSnap = snapshot;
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
        await client.rejectCandidate(prevSnap.workspace_dir, slot.id, candidateId);
        pushToast(`${slot.id} 후보 1건을 폐기했어요.`, {
          tone: 'info',
          actionLabel: '실행 취소',
          onAction: () => {
            void handleUnreject(slot.id, candidateId);
          },
        });
      } catch (err) {
        setSnapshot(prevSnap);
        setErrorMessage(String(err));
      }
    },
    [client, snapshot, pushToast, handleUnreject],
  );

  const handleSaveCrop = useCallback(
    async (slot: StudioSlotView, crop: CropRect | null) => {
      if (!snapshot) return;
      const prevSnap = snapshot;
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
        await client.setSlotCrop(prevSnap.workspace_dir, slot.id, crop);
        pushToast(crop ? `${slot.id} 프레이밍 크롭 저장 완료` : `${slot.id} 크롭 원본 복원`, {
          tone: 'ok',
        });
      } catch (err) {
        setSnapshot(prevSnap);
        setErrorMessage(String(err));
      }
    },
    [client, snapshot, pushToast],
  );

  const handleSaveCropBatch = useCallback(
    async (slotIds: string[], crop: CropRect | null) => {
      if (!snapshot || slotIds.length === 0) return;
      const prevSnap = snapshot;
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
        await client.setCropBatch(prevSnap.workspace_dir, slotIds, crop);
        pushToast(`${slotIds.length}개 슬롯에 동일 프레이밍 크롭을 일괄 적용했어요.`, {
          tone: 'ok',
        });
      } catch (err) {
        setSnapshot(prevSnap);
        setErrorMessage(String(err));
      }
    },
    [client, snapshot, pushToast],
  );

  const handleEnqueueEmpty = useCallback(async () => {
    if (!snapshot) return;
    setBusy(true);
    setErrorMessage(null);
    try {
      const res = await client.enqueueBatch(snapshot.workspace_dir, {
        samplesPerSlot: 1,
        maxAnlas,
      });
      await refreshWorkspace(snapshot.workspace_dir, true);
      pushToast(
        res.enqueued > 0
          ? `미선정 슬롯 생성 ${res.enqueued}건을 큐에 등록했어요.`
          : (res.message ?? '등록할 미선정 슬롯이 없습니다.'),
        { tone: res.enqueued > 0 ? 'ok' : 'info' },
      );
    } catch (err) {
      setErrorMessage(String(err));
    } finally {
      setBusy(false);
    }
  }, [client, snapshot, maxAnlas, refreshWorkspace, pushToast]);

  const handleRefineStaged = useCallback(async () => {
    if (!snapshot) return;
    setBusy(true);
    setErrorMessage(null);
    try {
      const res = await client.refineBatch(snapshot.workspace_dir, {
        samplesPerSlot: 1,
        maxAnlas,
      });
      await refreshWorkspace(snapshot.workspace_dir, true);
      pushToast(
        res.enqueued > 0
          ? `가승인 슬롯 리파인 ${res.enqueued}건을 큐에 등록했어요.`
          : (res.message ?? '리파인할 가승인 슬롯이 없습니다.'),
        { tone: res.enqueued > 0 ? 'ok' : 'info' },
      );
    } catch (err) {
      setErrorMessage(String(err));
    } finally {
      setBusy(false);
    }
  }, [client, snapshot, maxAnlas, refreshWorkspace, pushToast]);

  const handleRunPreflight = useCallback(async () => {
    if (!snapshot) return;
    setPreflightOpen(true);
    setPreflightLoading(true);
    setErrorMessage(null);
    try {
      const result = await client.runPreflight(snapshot.workspace_dir);
      setPreflightSummary(result);
    } catch (err) {
      setErrorMessage(String(err));
      setPreflightOpen(false);
    } finally {
      setPreflightLoading(false);
    }
  }, [client, snapshot]);

  const handleCancelSlotJob = useCallback(
    async (slotId: string) => {
      if (!snapshot) return;
      setBusy(true);
      setErrorMessage(null);
      try {
        await client.controlBatch(snapshot.workspace_dir, 'cancel', { slotIds: [slotId] });
        setLivePreviewBySlot((prev) => {
          const next = { ...prev };
          delete next[slotId];
          return next;
        });
        await refreshWorkspace(snapshot.workspace_dir, true);
        pushToast(`${slotId} 생성을 초반 중단했어요.`, { tone: 'warn' });
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [client, snapshot, refreshWorkspace, pushToast],
  );

  const handleQueueAction = useCallback(
    async (action: 'pause' | 'resume' | 'cancel' | 'recover', discard?: boolean) => {
      if (!snapshot) return;
      setBusy(true);
      setErrorMessage(null);
      try {
        await client.controlBatch(snapshot.workspace_dir, action, {
          acknowledgeDiscard: discard,
        });
        if (action === 'cancel') {
          setLivePreviewBySlot({});
        }
        await refreshWorkspace(snapshot.workspace_dir, true);
        const msgMap = {
          pause: '배치 큐를 일시정지했어요.',
          resume: '배치 큐를 재개했어요.',
          cancel: '대기·실행 중인 배치 작업을 취소했어요.',
          recover: discard
            ? '회수 불가 불확실(uncertain) 작업을 자동 재제출 없이 정리했어요.'
            : '불확실(uncertain) 작업 결과 회수를 점검했어요.',
        };
        pushToast(msgMap[action]);
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [client, snapshot, refreshWorkspace, pushToast],
  );

  const handleRunGc = useCallback(async () => {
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

  const handleRunExport = useCallback(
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

  const navigateFiltered = useCallback(
    (delta: -1 | 1) => {
      if (filteredSlots.length === 0) return;
      const nextIndex =
        activeSlotIndex < 0
          ? 0
          : (activeSlotIndex + delta + filteredSlots.length) % filteredSlots.length;
      const nextSlot = filteredSlots[nextIndex];
      if (nextSlot) {
        setFocusedSlotId(nextSlot.id);
      }
    },
    [filteredSlots, activeSlotIndex],
  );

  useEffect(() => {
    if (lightboxOpen && !activeSlot) {
      setLightboxOpen(false);
    }
  }, [lightboxOpen, activeSlot]);

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      const target = event.target as HTMLElement | null;
      const isTyping =
        target &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.tagName === 'SELECT' ||
          target.isContentEditable);

      if (event.key === 'Escape') {
        if (preflightOpen) {
          setPreflightOpen(false);
          return;
        }
        if (exportOpen) {
          setExportOpen(false);
          return;
        }
        if (lightboxOpen) {
          setLightboxOpen(false);
          return;
        }
        if (queueDrawerOpen) {
          setQueueDrawerOpen(false);
          return;
        }
      }
      if (isTyping || exportOpen || preflightOpen) return;
      if (lightboxOpen && lightboxMode === 'crop') return;

      const isInteractiveControl = Boolean(
        target &&
          (target.tagName === 'BUTTON' ||
            target.tagName === 'A' ||
            target.closest('button, a, [role="button"], [role="tab"]')),
      );

      const current = activeSlot ?? filteredSlots[0] ?? null;
      if (!current) return;

      if (event.key >= '1' && event.key <= '9') {
        const idx = Number(event.key) - 1;
        const cand = current.candidates[idx];
        if (cand) {
          event.preventDefault();
          setFocusedSlotId(current.id);
          void handleSelectCandidate(current, cand.id);
        }
        return;
      }

      if (event.key === 'Enter') {
        if (isInteractiveControl) return;
        event.preventDefault();
        if (lightboxOpen) {
          const cid = resolveActiveCandidateId(current);
          if (cid) {
            void handleLock(current, cid);
          }
        } else {
          openSlotLightbox(current);
        }
        return;
      }

      if ((event.key === 'u' || event.key === 'U') && lightboxOpen) {
        if (current.selection.state === 'locked') {
          event.preventDefault();
          void handleUnlock(current);
        }
        return;
      }

      if (event.key === 'r' || event.key === 'R') {
        event.preventDefault();
        void handleReroll(current);
        return;
      }

      if ((event.key === 'x' || event.key === 'X' || event.key === 'Delete') && lightboxOpen) {
        const cid = resolveActiveCandidateId(current);
        if (cid) {
          event.preventDefault();
          void handleReject(current, cid);
        }
        return;
      }

      if (lightboxOpen) {
        if (event.key === 'ArrowLeft') {
          event.preventDefault();
          navigateFiltered(-1);
          return;
        }
        if (event.key === 'ArrowRight') {
          event.preventDefault();
          navigateFiltered(1);
        }
        return;
      }

      const dirMap: Record<string, 'up' | 'down' | 'left' | 'right'> = {
        ArrowUp: 'up',
        ArrowDown: 'down',
        ArrowLeft: 'left',
        ArrowRight: 'right',
      };
      const dir = dirMap[event.key];
      if (dir) {
        event.preventDefault();
        const nextId = navigateBoardKey(dir, focusedSlotId, filteredSlots, matrixLayout);
        if (nextId) {
          setFocusedSlotId(nextId);
        }
      }
    }

    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [
    activeSlot,
    focusedSlotId,
    filteredSlots,
    matrixLayout,
    lightboxOpen,
    lightboxMode,
    exportOpen,
    preflightOpen,
    queueDrawerOpen,
    resolveActiveCandidateId,
    openSlotLightbox,
    handleSelectCandidate,
    handleLock,
    handleUnlock,
    handleReroll,
    handleReject,
    navigateFiltered,
  ]);

  const queueCounts = snapshot?.queue.counts;
  const activeQueueTotal = queueCounts
    ? queueCounts.queued + queueCounts.running + queueCounts.submitting + queueCounts.waiting_anchor
    : 0;
  const hasMatrixAxes = Object.keys(snapshot?.axes ?? {}).length >= 2;

  return (
    <div className="studio-shell">
      <header className="studio-header">
        <div className="brand-block">
          <BeniHankoMark />
          <h1 className="brand-wordmark">Uibeni</h1>
          {snapshot ? <span className="brand-workspace">{snapshot.workspace_name}</span> : null}
        </div>

        <div className="workspace-bar">
          <input
            type="text"
            list="uibeni-recent-list"
            value={workspaceDir}
            onChange={(event) => setWorkspaceDir(event.target.value)}
            placeholder="에셋 공방 폴더 경로 입력"
            aria-label="에셋 공방 폴더 경로"
            onKeyDown={(event) => {
              if (event.key === 'Enter') {
                void refreshWorkspace(workspaceDir);
              }
            }}
          />
          <datalist id="uibeni-recent-list">
            {recentWorkspaces.map((dir) => (
              <option key={dir} value={dir} />
            ))}
          </datalist>
          <button
            type="button"
            className="bar-action"
            onClick={() => void handlePickFolder()}
            title="공방 폴더 찾아보기"
          >
            <FolderOpen size={15} />
            <span>폴더</span>
          </button>
          <button
            type="button"
            className="bar-action"
            disabled={loading}
            onClick={() => void refreshWorkspace(workspaceDir)}
            title="공방 새로고침"
          >
            <RefreshCw size={15} className={loading ? 'spin' : undefined} />
            <span>{loading ? '읽는 중' : '불러오기'}</span>
          </button>
        </div>

        <div className="header-actions">
          {snapshot ? (
            <button
              type="button"
              className="btn-secondary"
              disabled={busy}
              onClick={() => void handleRunPreflight()}
              title="프로필·정적 참조·ComfyUI 노드/모델 사전 점검"
            >
              <ShieldCheck size={15} />
              <span>사전 점검</span>
            </button>
          ) : null}

          {snapshot ? (
            <button
              type="button"
              className={`btn-secondary queue-toggle-btn${queueCounts && queueCounts.uncertain > 0 ? ' has-warn' : ''}${queueDrawerOpen ? ' is-open' : ''}`}
              onClick={() => setQueueDrawerOpen((prev) => !prev)}
              aria-expanded={queueDrawerOpen}
            >
              <Activity size={15} />
              <span className="num">
                {queueCounts && queueCounts.uncertain > 0
                  ? `확인 필요 ${queueCounts.uncertain}`
                  : activeQueueTotal > 0
                    ? `큐 ${activeQueueTotal}`
                    : '큐 · 로그'}
              </span>
            </button>
          ) : null}

          {snapshot && snapshot.staged_slots > 0 ? (
            <button
              type="button"
              className="btn-secondary header-lock-all-btn"
              disabled={busy}
              onClick={() => void handleLockAllStaged()}
              title="AI 가승인(staged) 슬롯을 한 번에 최종 잠금(locked)합니다"
            >
              <Lock size={15} />
              <span className="num">가승인 잠금 ({snapshot.staged_slots})</span>
            </button>
          ) : null}

          <button
            type="button"
            className="btn-primary header-export-btn"
            disabled={!snapshot}
            onClick={() => {
              setExportReport(null);
              setExportOpen(true);
            }}
          >
            <Download size={15} />
            <span>배포하기</span>
          </button>
        </div>
      </header>

      {snapshot ? (
        <section className="toolbar-strip" aria-label="슬롯 필터 및 뷰 제어">
          <div className="segmented-control" role="tablist" aria-label="슬롯 상태 필터">
            {(
              [
                ['all', '전체', snapshot.total_slots],
                ['empty', '미선정', snapshot.empty_slots],
                ['staged', '가승인', snapshot.staged_slots],
                ['locked', '잠금', snapshot.locked_slots],
                ['uncertain', '확인 필요', snapshot.uncertain_slots],
              ] as const
            ).map(([key, label, count]) => (
              <button
                key={key}
                type="button"
                role="tab"
                aria-selected={filter === key}
                className={filter === key ? 'seg-item active' : 'seg-item'}
                onClick={() => setFilter(key)}
              >
                <span>{label}</span>
                <span className="seg-count num">{count}</span>
              </button>
            ))}
          </div>

          <div className="toolbar-right">
            {hasMatrixAxes ? (
              <div className="segmented-control" role="tablist" aria-label="보드 보기 방식">
                <button
                  type="button"
                  role="tab"
                  aria-selected={viewMode === 'matrix'}
                  className={viewMode === 'matrix' ? 'seg-item active' : 'seg-item'}
                  onClick={() => setViewMode('matrix')}
                >
                  <Grid size={14} />
                  매트릭스
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={viewMode === 'grid'}
                  className={viewMode === 'grid' ? 'seg-item active' : 'seg-item'}
                  onClick={() => setViewMode('grid')}
                >
                  <LayoutGrid size={14} />
                  그리드
                </button>
              </div>
            ) : null}

            <div className="segmented-control" role="tablist" aria-label="타일 밀도">
              {(
                [
                  ['s', 'S'],
                  ['m', 'M'],
                  ['l', 'L'],
                ] as const
              ).map(([key, label]) => (
                <button
                  key={key}
                  type="button"
                  role="tab"
                  aria-selected={density === key}
                  className={density === key ? 'seg-item active' : 'seg-item'}
                  onClick={() => setDensity(key)}
                  title={`타일 밀도 ${label}`}
                >
                  {label}
                </button>
              ))}
            </div>

            <label className="anchor-toggle">
              <input
                type="checkbox"
                checked={anchorsOnly}
                onChange={(event) => setAnchorsOnly(event.target.checked)}
              />
              <span>앵커만</span>
            </label>

            <div className="search-box">
              <Search size={15} aria-hidden="true" />
              <input
                type="search"
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                placeholder="슬롯 검색"
                aria-label="슬롯 이름 검색"
              />
            </div>

            <label
              className="anlas-cap"
              title="생성·리롤 시 허용할 최대 유료 Anlas (기본 0: 무료만 허용)"
            >
              <span>Anlas</span>
              <input
                type="number"
                min={0}
                max={1000}
                step={5}
                value={maxAnlas}
                onChange={(event) => setMaxAnlas(Math.max(0, Number(event.target.value) || 0))}
              />
            </label>

            <button
              type="button"
              className="btn-secondary toolbar-batch-btn"
              disabled={busy || snapshot.empty_slots === 0}
              onClick={() => void handleEnqueueEmpty()}
              title={`미선정 슬롯 ${snapshot.empty_slots}개를 1장씩 일괄 생성 큐에 등록합니다`}
            >
              <Play size={14} />
              <span>미선정 생성</span>
            </button>

            <button
              type="button"
              className="btn-secondary toolbar-batch-btn"
              disabled={busy || snapshot.staged_slots === 0}
              onClick={() => void handleRefineStaged()}
              title={`가승인 슬롯 ${snapshot.staged_slots}개를 2단계 리파인 큐에 등록합니다`}
            >
              <Sparkles size={14} />
              <span>리파인</span>
            </button>
          </div>
        </section>
      ) : null}

      {errorMessage ? (
        <div className="error-banner" role="alert">
          <div className="error-banner-body">
            <AlertTriangle size={16} />
            <span>{errorMessage}</span>
          </div>
          <button
            type="button"
            className="icon-btn"
            aria-label="오류 닫기"
            onClick={() => setErrorMessage(null)}
          >
            <X size={16} />
          </button>
        </div>
      ) : null}

      <main className="board-main">
        {loading ? (
          <div className="empty-state">
            <h2>화실 데이터를 불러오는 중입니다</h2>
            <p>매니페스트, 360px 썸네일 캐시, SQLite 큐 상태를 읽고 있어요.</p>
          </div>
        ) : !snapshot ? (
          <section className="launcher-workbench" aria-label="에셋 공방 시작">
            <div className="launcher-lead">
              <h2>에셋 공방 열기</h2>
              <p>
                평문 <code>uibeni.yaml</code> 공방 폴더를 열면 복장×감정 매트릭스 라이트테이블과
                실시간 큐가 즉시 연결됩니다.
              </p>
              <div className="launcher-primary-row">
                <button
                  type="button"
                  className="btn-primary"
                  onClick={() => void handlePickFolder()}
                >
                  <FolderOpen size={16} />
                  공방 폴더 찾아보기
                </button>
              </div>

              {recentWorkspaces.length > 0 ? (
                <div className="launcher-recent">
                  <h3>최근 연 공방</h3>
                  <ul>
                    {recentWorkspaces.map((dir) => (
                      <li key={dir}>
                        <button
                          type="button"
                          className="recent-item"
                          onClick={() => {
                            setWorkspaceDir(dir);
                            void refreshWorkspace(dir);
                          }}
                        >
                          {dir}
                        </button>
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}
            </div>

            <form className="launcher-init" onSubmit={(e) => void handleCreateWorkspace(e)}>
              <h2>새 공방 초기화</h2>
              <label className="field-stack">
                <span>생성할 폴더 경로</span>
                <input
                  type="text"
                  value={initDir}
                  onChange={(e) => setInitDir(e.target.value)}
                  placeholder="예: D:\ateliers\my-character"
                />
              </label>
              <label className="field-stack">
                <span>공방 이름</span>
                <input
                  type="text"
                  value={initName}
                  onChange={(e) => setInitName(e.target.value)}
                  placeholder="예: seo-riha"
                />
              </label>
              <label className="field-stack">
                <span>프리셋</span>
                <select value={initPreset} onChange={(e) => setInitPreset(e.target.value)}>
                  <option value="nai-v5">NovelAI V5 Full (0 Anlas 기본)</option>
                  <option value="nai-v5-spicy">NovelAI V5 Spicy (0 Anlas · 성인 팩)</option>
                  <option value="comfy-anima-ilxl">ComfyUI Anima + ILXL 2단</option>
                  <option value="hybrid">Hybrid (NAI V4.5 + ComfyUI)</option>
                  <option value="nai-v45">NovelAI V4.5 Precise Reference</option>
                </select>
              </label>
              <label className="field-stack">
                <span>연결할 uifumi 봇 경로 (선택)</span>
                <input
                  type="text"
                  value={initTargetBot}
                  onChange={(e) => setInitTargetBot(e.target.value)}
                  placeholder="예: ../works/bots/seo-riha"
                />
              </label>
              <label className="field-stack">
                <span>레퍼런스 이미지 부트스트랩 (선택)</span>
                <input
                  type="text"
                  value={initFromImage}
                  onChange={(e) => setInitFromImage(e.target.value)}
                  placeholder="예: D:\refs\style_sample.png (메타·화풍 자동 추출)"
                />
              </label>
              <button type="submit" className="btn-secondary" disabled={busy}>
                <FolderPlus size={15} />새 공방 만들고 열기
              </button>
            </form>
          </section>
        ) : filteredSlots.length === 0 ? (
          <div className="empty-state">
            <h2>조건에 맞는 슬롯이 없습니다</h2>
            <p>다른 상태 필터를 선택하거나 검색어를 지워 전체 슬롯을 확인해 보세요.</p>
            <button
              type="button"
              className="btn-secondary"
              onClick={() => {
                setFilter('all');
                setAnchorsOnly(false);
                setQuery('');
              }}
            >
              필터 초기화
            </button>
          </div>
        ) : (
          <SlotBoard
            slots={filteredSlots}
            allSlots={snapshot.slots}
            axes={snapshot.axes ?? {}}
            viewMode={viewMode}
            density={density}
            rowAxis={rowAxis}
            colAxis={colAxis}
            focusedSlotId={focusedSlotId}
            previewCandidateBySlot={previewCandidateBySlot}
            livePreviewBySlot={livePreviewBySlot}
            liveProgress={snapshot.queue.live_progress ?? null}
            onChangeRowAxis={setRowAxis}
            onChangeColAxis={setColAxis}
            onPreviewCandidate={(slotId, candidateId) =>
              setPreviewCandidateBySlot((prev) => ({ ...prev, [slotId]: candidateId }))
            }
            onFocusSlot={setFocusedSlotId}
            onOpenSlot={openSlotLightbox}
            onCancelSlotJob={(slotId) => void handleCancelSlotJob(slotId)}
          />
        )}
      </main>

      {!(lightboxOpen || exportOpen || preflightOpen) ? (
        <ToastStack toasts={toasts} lifted={queueDrawerOpen} onDismiss={dismissToast} />
      ) : null}

      {snapshot ? (
        <QueueDrawer
          open={queueDrawerOpen}
          queue={snapshot.queue}
          busy={busy}
          statusMessage={statusMessage}
          onQueueAction={(action, discard) => void handleQueueAction(action, discard)}
          onRunGc={() => void handleRunGc()}
          onSelectSlot={openSlotById}
          onClose={() => setQueueDrawerOpen(false)}
        />
      ) : null}

      {snapshot && lightboxOpen && activeSlot ? (
        <LightboxModal
          key={activeSlot.id}
          slot={activeSlot}
          slotIndex={activeSlotIndex}
          totalFiltered={filteredSlots.length}
          activeCandidateId={resolveActiveCandidateId(activeSlot)}
          busy={busy}
          maxAnlas={maxAnlas}
          autoAdvance={autoAdvance}
          groupSlotCount={activeSlotGroup.ids.length}
          groupLabel={activeSlotGroup.label}
          livePreview={livePreviewBySlot[activeSlot.id]}
          slotProgress={
            snapshot.queue.live_progress?.slot_id === activeSlot.id
              ? snapshot.queue.live_progress
              : null
          }
          onToggleAutoAdvance={setAutoAdvance}
          onSelectCandidate={(cid) => void handleSelectCandidate(activeSlot, cid)}
          onLock={(cid) => void handleLock(activeSlot, cid)}
          onUnlock={() => void handleUnlock(activeSlot)}
          onReroll={(opts) => void handleReroll(activeSlot, opts)}
          onReject={(cid) => void handleReject(activeSlot, cid)}
          onUnreject={(cid) => handleUnreject(activeSlot.id, cid)}
          onListRejected={() => client.listRejected(snapshot.workspace_dir, activeSlot.id)}
          onCancelSlotJob={() => void handleCancelSlotJob(activeSlot.id)}
          onSaveCrop={(crop) => handleSaveCrop(activeSlot, crop)}
          onSaveCropBatch={(crop) => handleSaveCropBatch(activeSlotGroup.ids, crop)}
          onNavigate={navigateFiltered}
          onModeChange={setLightboxMode}
          onClose={() => {
            setLightboxMode('compare');
            setLightboxOpen(false);
          }}
          toasts={toasts}
          onDismissToast={dismissToast}
        />
      ) : null}

      {snapshot && exportOpen ? (
        <ExportModal
          workspaceName={snapshot.workspace_name}
          targetBotDir={snapshot.target_bot_dir}
          lockedSlots={snapshot.locked_slots}
          stagedSlots={snapshot.staged_slots}
          busy={busy}
          report={exportReport}
          onRunExport={handleRunExport}
          onClose={() => setExportOpen(false)}
          toasts={toasts}
          onDismissToast={dismissToast}
        />
      ) : null}

      {snapshot && preflightOpen ? (
        <PreflightModal
          workspaceName={snapshot.workspace_name}
          loading={preflightLoading}
          summary={preflightSummary}
          onRerun={() => void handleRunPreflight()}
          onClose={() => setPreflightOpen(false)}
          toasts={toasts}
          onDismissToast={dismissToast}
        />
      ) : null}
    </div>
  );
}
