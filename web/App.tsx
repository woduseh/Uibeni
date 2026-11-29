import {
  Activity,
  AlertTriangle,
  Download,
  FolderOpen,
  FolderPlus,
  Grid,
  LayoutGrid,
  Lock,
  RefreshCw,
  Search,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  controlBatch,
  exportAtelier,
  gcAtelier,
  getInitialWorkspace,
  initWorkspace,
  isTauriRuntime,
  loadStudioSnapshot,
  lockAllStaged,
  lockPick,
  pickAtelierFolder,
  rejectCandidate,
  rerollSlot,
  setCropBatch,
  setSlotCrop,
  stagePick,
  subscribeAtelierChanges,
  unlockSlot,
} from './api';
import { ExportModal } from './components/ExportModal';
import { LightboxModal } from './components/LightboxModal';
import { QueueDrawer } from './components/QueueDrawer';
import { type BoardViewMode, SlotBoard } from './components/SlotBoard';
import { createDemoSnapshot } from './demoData';
import type {
  CropRect,
  ExportReport,
  SlotFilterKind,
  StudioSlotView,
  StudioSnapshot,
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

function recalcSnapshot(snap: StudioSnapshot): StudioSnapshot {
  let empty = 0;
  let staged = 0;
  let locked = 0;
  let uncertain = 0;
  let anlas = 0;

  for (const slot of snap.slots) {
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
    total_slots: snap.slots.length,
    anchor_slots: snap.slots.filter((s) => s.is_anchor).length,
    empty_slots: empty,
    staged_slots: staged,
    locked_slots: locked,
    uncertain_slots: uncertain,
    estimated_anlas_total: anlas,
  };
}

function slotSelectionCandidateId(slot: StudioSlotView): string | null {
  return slot.selection.state === 'empty' ? null : slot.selection.candidate_id;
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

export function App() {
  const tauriMode = isTauriRuntime();
  const [workspaceDir, setWorkspaceDir] = useState(
    tauriMode ? '' : createDemoSnapshot().workspace_dir,
  );
  const [snapshot, setSnapshot] = useState<StudioSnapshot | null>(() =>
    tauriMode ? null : createDemoSnapshot(),
  );
  const [recentWorkspaces, setRecentWorkspaces] = useState<string[]>(() => loadRecentWorkspaces());

  const [filter, setFilter] = useState<SlotFilterKind>('all');
  const [anchorsOnly, setAnchorsOnly] = useState(false);
  const [query, setQuery] = useState('');
  const [maxAnlas, setMaxAnlas] = useState(0);
  const [viewMode, setViewMode] = useState<BoardViewMode>('matrix');
  const [rowAxis, setRowAxis] = useState('');
  const [colAxis, setColAxis] = useState('');
  const [autoAdvance, setAutoAdvance] = useState(true);

  const [focusedSlotId, setFocusedSlotId] = useState<string | null>(null);
  const [lightboxOpen, setLightboxOpen] = useState(false);
  const [activeCandidateBySlot, setActiveCandidateBySlot] = useState<Record<string, string>>({});
  const [previewCandidateBySlot, setPreviewCandidateBySlot] = useState<Record<string, string>>({});

  const [queueDrawerOpen, setQueueDrawerOpen] = useState(false);
  const [exportOpen, setExportOpen] = useState(false);
  const [exportReport, setExportReport] = useState<ExportReport | null>(null);

  const [initDir, setInitDir] = useState('');
  const [initName, setInitName] = useState('');
  const [initPreset, setInitPreset] = useState('comfy-anima-ilxl');
  const [initTargetBot, setInitTargetBot] = useState('');

  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [statusMessage, setStatusMessage] = useState(
    tauriMode
      ? '에셋 공방 폴더를 열면 실시간 검수 보드가 연결됩니다.'
      : '브라우저 미리보기 화실입니다. 매트릭스·와이프·플리커·크롭·배포를 바로 시험해 보세요.',
  );
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  const activeDirRef = useRef(workspaceDir);
  activeDirRef.current = workspaceDir;

  const syncAxesForSnapshot = useCallback((next: StudioSnapshot) => {
    const names = Object.keys(next.axes ?? {});
    if (names.length >= 2) {
      const preferredRow = names.includes('outfit') ? 'outfit' : names[0];
      const preferredCol = names.includes('emotion')
        ? 'emotion'
        : (names.find((n) => n !== preferredRow) ?? names[1]);
      setRowAxis((prev) => (prev && names.includes(prev) ? prev : preferredRow));
      setColAxis((prev) =>
        prev && names.includes(prev) && prev !== preferredRow ? prev : preferredCol,
      );
    } else {
      setRowAxis('');
      setColAxis('');
    }
  }, []);

  useEffect(() => {
    if (snapshot) {
      syncAxesForSnapshot(snapshot);
    }
  }, [snapshot?.workspace_dir, syncAxesForSnapshot, snapshot]);

  const refreshWorkspace = useCallback(
    async (targetDir: string, silent = false) => {
      const trimmed = targetDir.trim();
      if (!trimmed) {
        setErrorMessage('에셋 공방 폴더 경로를 입력해 주세요.');
        return;
      }
      if (!tauriMode) {
        setStatusMessage('미리보기 화실 상태를 최신으로 맞췄어요.');
        setErrorMessage(null);
        return;
      }
      if (!silent) {
        setLoading(true);
      }
      setErrorMessage(null);
      try {
        const next = await loadStudioSnapshot(trimmed);
        setSnapshot(next);
        setWorkspaceDir(next.workspace_dir);
        setRecentWorkspaces(saveRecentWorkspace(next.workspace_dir));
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
    [tauriMode],
  );

  useEffect(() => {
    if (!tauriMode) return;
    let unlisten: (() => void) | null = null;
    let active = true;

    void getInitialWorkspace().then((initial) => {
      if (active && initial) {
        setWorkspaceDir(initial);
        void refreshWorkspace(initial);
      }
    });

    void subscribeAtelierChanges((payload) => {
      if (!active) return;
      if (activeDirRef.current.trim()) {
        void refreshWorkspace(activeDirRef.current, true);
        setStatusMessage(`변경 감지 (${payload.changedPaths.length}건) · 보드 동기화`);
      }
    }).then((fn) => {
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
  }, [tauriMode, refreshWorkspace]);

  const filteredSlots = useMemo(() => {
    if (!snapshot) return [];
    const needle = query.trim().toLowerCase();
    return snapshot.slots.filter((slot) => {
      if (anchorsOnly && !slot.is_anchor) return false;
      if (filter === 'empty' && slot.selection.state !== 'empty') return false;
      if (filter === 'staged' && slot.selection.state !== 'staged') return false;
      if (filter === 'locked' && slot.selection.state !== 'locked') return false;
      if (filter === 'uncertain' && !slot.has_uncertain_job) return false;
      if (needle) {
        const match =
          slot.id.toLowerCase().includes(needle) ||
          slot.output_rel_path.toLowerCase().includes(needle);
        if (!match) return false;
      }
      return true;
    });
  }, [snapshot, filter, anchorsOnly, query]);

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
    if (!tauriMode) {
      setStatusMessage('브라우저 미리보기 모드에서는 샘플 화실이 열려 있어요.');
      return;
    }
    const picked = await pickAtelierFolder();
    if (picked) {
      setWorkspaceDir(picked);
      await refreshWorkspace(picked);
    }
  }, [tauriMode, refreshWorkspace]);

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
        if (tauriMode) {
          await initWorkspace(
            initDir.trim(),
            initName.trim(),
            initTargetBot.trim() || null,
            initPreset,
          );
          await refreshWorkspace(initDir.trim());
        } else {
          setStatusMessage('브라우저 미리보기에서는 폴더 생성 RPC를 시뮬레이션하지 않습니다.');
        }
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [tauriMode, initDir, initName, initTargetBot, initPreset, refreshWorkspace],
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
        setStatusMessage(`${slot.id} 후보 전환 (최종 잠금 변경은 Enter 키를 눌러 주세요)`);
        return;
      }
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
      setStatusMessage(`${slot.id} ${badge} 가승인(staged)`);

      if (tauriMode && prevSnap) {
        try {
          await stagePick(prevSnap.workspace_dir, slot.id, candidateId);
        } catch (err) {
          setSnapshot(prevSnap);
          setErrorMessage(String(err));
        }
      }
    },
    [tauriMode, snapshot],
  );

  const handleLock = useCallback(
    async (slot: StudioSlotView, candidateId: string) => {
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
      setStatusMessage(`${slot.id} 최종 잠금(locked) 확정`);
      advanceToNextUnconfirmed(slot.id);

      if (tauriMode && prevSnap) {
        try {
          await lockPick(prevSnap.workspace_dir, slot.id, candidateId);
        } catch (err) {
          setSnapshot(prevSnap);
          setErrorMessage(String(err));
        }
      }
    },
    [tauriMode, snapshot, advanceToNextUnconfirmed],
  );

  const handleLockAllStaged = useCallback(async () => {
    if (!snapshot || snapshot.staged_slots === 0) return;
    const prevSnap = snapshot;
    const count = snapshot.staged_slots;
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
      if (tauriMode) {
        const res = await lockAllStaged(prevSnap.workspace_dir);
        setStatusMessage(`가승인 ${res.locked_count}개 슬롯을 한 번에 최종 잠금했어요.`);
      } else {
        setStatusMessage(`가승인 ${count}개 슬롯을 한 번에 최종 잠금했어요.`);
      }
    } catch (err) {
      setSnapshot(prevSnap);
      setErrorMessage(String(err));
    } finally {
      setBusy(false);
    }
  }, [tauriMode, snapshot]);

  const handleUnlock = useCallback(
    async (slot: StudioSlotView) => {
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
      setStatusMessage(`${slot.id} 잠금 해제`);

      if (tauriMode && prevSnap) {
        try {
          await unlockSlot(prevSnap.workspace_dir, slot.id);
        } catch (err) {
          setSnapshot(prevSnap);
          setErrorMessage(String(err));
        }
      }
    },
    [tauriMode, snapshot],
  );

  const handleReroll = useCallback(
    async (slot: StudioSlotView) => {
      if (!snapshot) return;
      if (slot.selection.state === 'locked') {
        setErrorMessage(`${slot.id} 슬롯은 잠금 상태입니다. 먼저 잠금을 해제해 주세요.`);
        return;
      }
      if (slot.estimated_anlas > maxAnlas) {
        setErrorMessage(
          `${slot.id} 리롤에는 예상 ${slot.estimated_anlas} Anlas가 필요합니다. Anlas 상한(${maxAnlas})을 올려 주세요.`,
        );
        return;
      }
      setBusy(true);
      setErrorMessage(null);
      try {
        if (tauriMode) {
          await rerollSlot(snapshot.workspace_dir, slot.id, 1, maxAnlas);
          await refreshWorkspace(snapshot.workspace_dir, true);
        } else {
          setSnapshot((prev) =>
            prev
              ? recalcSnapshot({
                  ...prev,
                  queue: {
                    ...prev.queue,
                    counts: {
                      ...prev.queue.counts,
                      queued: prev.queue.counts.queued + 1,
                    },
                  },
                  slots: prev.slots.map((s) =>
                    s.id === slot.id
                      ? { ...s, selection: { state: 'empty' }, active_job_status: 'queued' }
                      : s,
                  ),
                })
              : prev,
          );
        }
        setStatusMessage(`${slot.id} 리롤 1건을 큐에 등록했어요.`);
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [tauriMode, snapshot, maxAnlas, refreshWorkspace],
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
                  selection: resetSel ? { state: 'empty' } : s.selection,
                };
              }),
            })
          : prev,
      );
      setStatusMessage(`${slot.id} 후보 1건을 폐기했어요.`);

      if (tauriMode) {
        try {
          await rejectCandidate(prevSnap.workspace_dir, slot.id, candidateId);
        } catch (err) {
          setSnapshot(prevSnap);
          setErrorMessage(String(err));
        }
      }
    },
    [tauriMode, snapshot],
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
      setStatusMessage(crop ? `${slot.id} 프레이밍 크롭 저장 완료` : `${slot.id} 크롭 원본 복원`);

      if (tauriMode) {
        try {
          await setSlotCrop(prevSnap.workspace_dir, slot.id, crop);
        } catch (err) {
          setSnapshot(prevSnap);
          setErrorMessage(String(err));
        }
      }
    },
    [tauriMode, snapshot],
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
      setStatusMessage(`${slotIds.length}개 슬롯에 동일 프레이밍 크롭을 일괄 적용했어요.`);

      if (tauriMode) {
        try {
          await setCropBatch(prevSnap.workspace_dir, slotIds, crop);
        } catch (err) {
          setSnapshot(prevSnap);
          setErrorMessage(String(err));
        }
      }
    },
    [tauriMode, snapshot],
  );

  const handleQueueAction = useCallback(
    async (action: 'pause' | 'resume' | 'cancel' | 'recover', discard?: boolean) => {
      if (!snapshot) return;
      setBusy(true);
      setErrorMessage(null);
      try {
        if (tauriMode) {
          await controlBatch(snapshot.workspace_dir, action, discard);
          await refreshWorkspace(snapshot.workspace_dir, true);
        } else {
          setSnapshot((prev) => {
            if (!prev) return prev;
            if (action === 'pause') {
              return { ...prev, queue: { ...prev.queue, paused: true } };
            }
            if (action === 'resume') {
              return { ...prev, queue: { ...prev.queue, paused: false } };
            }
            if (action === 'cancel') {
              return recalcSnapshot({
                ...prev,
                queue: {
                  ...prev.queue,
                  counts: { ...prev.queue.counts, queued: 0, waiting_anchor: 0 },
                },
                slots: prev.slots.map((s) => ({ ...s, active_job_status: null })),
              });
            }
            return recalcSnapshot({
              ...prev,
              queue: {
                ...prev.queue,
                counts: { ...prev.queue.counts, uncertain: 0 },
                recent_jobs: prev.queue.recent_jobs.map((j) =>
                  j.status === 'uncertain' ? { ...j, status: 'failed' } : j,
                ),
              },
              slots: prev.slots.map((s) => ({ ...s, has_uncertain_job: false })),
            });
          });
        }
        const msgMap = {
          pause: '배치 큐를 일시정지했어요.',
          resume: '배치 큐를 재개했어요.',
          cancel: '대기 중인 배치 작업을 취소했어요.',
          recover: discard
            ? '회수 불가 불확실(uncertain) 작업을 자동 재제출 없이 정리했어요.'
            : '불확실(uncertain) 작업 결과 회수를 점검했어요.',
        };
        setStatusMessage(msgMap[action]);
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [tauriMode, snapshot, refreshWorkspace],
  );

  const handleRunGc = useCallback(async () => {
    if (!snapshot) return;
    setBusy(true);
    setErrorMessage(null);
    try {
      if (tauriMode) {
        const res = await gcAtelier(snapshot.workspace_dir, false);
        const kb = Math.round(res.freed_bytes / 1024);
        setStatusMessage(
          `임시 파일 정리 완료 · 폐기 후보 ${res.removed_rejected_files}, 썸네일 ${res.removed_orphan_thumbs}, 시트 ${res.removed_temp_sheets} (${kb} KB 확보)`,
        );
      } else {
        setStatusMessage('미리보기 모드 임시 파일 정리 시뮬레이션 완료 (0 KB)');
      }
    } catch (err) {
      setErrorMessage(String(err));
    } finally {
      setBusy(false);
    }
  }, [tauriMode, snapshot]);

  const handleRunExport = useCallback(
    async (includeStaged: boolean, dryRun: boolean, force: boolean, pruneOrphans: boolean) => {
      if (!snapshot) return;
      setBusy(true);
      setErrorMessage(null);
      try {
        if (tauriMode) {
          const report = await exportAtelier(
            snapshot.workspace_dir,
            includeStaged,
            dryRun,
            force,
            pruneOrphans,
          );
          setExportReport(report);
          setStatusMessage(
            `${dryRun ? '모의 배포' : '배포 완료'} ${report.exported_count}장 (캐시 스킵 ${report.unchanged_count ?? 0})`,
          );
        } else {
          const items = snapshot.slots
            .filter(
              (s) =>
                s.selection.state === 'locked' || (includeStaged && s.selection.state === 'staged'),
            )
            .map((s, idx) => {
              const cid = slotSelectionCandidateId(s) ?? '';
              const stem =
                s.output_rel_path
                  .split('/')
                  .pop()
                  ?.replace(/\.[^.]+$/, '') ?? s.id;
              return {
                slot_id: s.id,
                role: s.role,
                selection_state: s.selection.state,
                candidate_id: cid,
                output_rel_path: s.output_rel_path,
                asset_stem: stem,
                format: s.output_rel_path.endsWith('.png') ? 'png' : 'webp_lossy(q=88)',
                width: s.role === 'icon' ? 512 : 832,
                height: s.role === 'icon' ? 512 : 1216,
                bytes: s.role === 'icon' ? 92_400 : 148_200,
                status: !force && idx === 0 ? 'unchanged' : 'added',
              };
            });
          const inlineAssets = items
            .filter((i) => i.role === 'inline')
            .map((i) => ({
              slot_id: i.slot_id,
              asset_stem: i.asset_stem,
              output_rel_path: i.output_rel_path,
              img_tag: `<img src="${i.asset_stem}">`,
              vars: {},
            }));
          const stems = inlineAssets.map((a) => a.asset_stem).join(', ');
          const report: ExportReport = {
            dry_run: dryRun,
            include_staged: includeStaged,
            target_bot_dir: snapshot.target_bot_dir ?? '../works/bots/fujimiya-hinano',
            exported_count: items.length,
            unchanged_count: items.filter((i) => i.status === 'unchanged').length,
            skipped_empty_count: snapshot.empty_slots,
            skipped_staged_count: includeStaged ? 0 : snapshot.staged_slots,
            orphaned_outputs: [],
            pruned_orphans: [],
            items,
            catalog: {
              workspace_name: snapshot.workspace_name,
              inline_assets: inlineAssets,
              icon_asset: items.find((i) => i.role === 'icon')?.output_rel_path ?? null,
              missing_slots: snapshot.slots
                .filter((s) => !items.some((i) => i.slot_id === s.id))
                .map((s) => s.id),
              uifumi_lorebook_block:
                inlineAssets.length > 0
                  ? [
                      '<!-- uifumi:asset-output:start -->',
                      '[Image Output Rules]',
                      '- Use `<img src="{asset_stem}">` using only valid filenames below.',
                      `- Available (${inlineAssets.length}): ${stems}`,
                      '<!-- uifumi:asset-output:end -->',
                    ].join('\n')
                  : '',
            },
          };
          setExportReport(report);
          setStatusMessage(`${dryRun ? '모의 배포' : '미리보기 배포'} ${report.exported_count}장`);
        }
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [tauriMode, snapshot],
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
      if (isTyping || exportOpen) return;

      const current = activeSlot ?? filteredSlots[0] ?? null;
      if (!current) return;

      if (event.key >= '1' && event.key <= '9' && lightboxOpen) {
        const idx = Number(event.key) - 1;
        const cand = current.candidates[idx];
        if (cand) {
          event.preventDefault();
          setFocusedSlotId(current.id);
          void handleSelectCandidate(current, cand.id);
        }
        return;
      }

      if (event.key === 'Enter' && lightboxOpen) {
        const cid = resolveActiveCandidateId(current);
        if (cid) {
          event.preventDefault();
          void handleLock(current, cid);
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

      if ((event.key === 'r' || event.key === 'R') && lightboxOpen) {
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

      if (event.key === 'ArrowLeft') {
        event.preventDefault();
        navigateFiltered(-1);
        return;
      }
      if (event.key === 'ArrowRight') {
        event.preventDefault();
        navigateFiltered(1);
      }
    }

    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [
    activeSlot,
    filteredSlots,
    lightboxOpen,
    exportOpen,
    queueDrawerOpen,
    resolveActiveCandidateId,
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
              title="리롤 시 허용할 최대 유료 Anlas (기본 0: 무료만 허용)"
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
                평문 `uibeni.yaml` 공방 폴더를 열면 복장×감정 매트릭스 라이트테이블과 실시간 큐가
                즉시 연결됩니다.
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
                  <option value="comfy-anima-ilxl">ComfyUI Anima + ILXL 2단</option>
                  <option value="hybrid">Hybrid (NAI V4.5 + ComfyUI)</option>
                  <option value="nai-v45">NovelAI V4.5 Precise Reference</option>
                  <option value="nai-v5">NovelAI V5 Full</option>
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
            rowAxis={rowAxis}
            colAxis={colAxis}
            focusedSlotId={focusedSlotId}
            previewCandidateBySlot={previewCandidateBySlot}
            onChangeRowAxis={setRowAxis}
            onChangeColAxis={setColAxis}
            onPreviewCandidate={(slotId, candidateId) =>
              setPreviewCandidateBySlot((prev) => ({ ...prev, [slotId]: candidateId }))
            }
            onOpenSlot={openSlotLightbox}
          />
        )}
      </main>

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
          onToggleAutoAdvance={setAutoAdvance}
          onSelectCandidate={(cid) => void handleSelectCandidate(activeSlot, cid)}
          onLock={(cid) => void handleLock(activeSlot, cid)}
          onUnlock={() => void handleUnlock(activeSlot)}
          onReroll={() => void handleReroll(activeSlot)}
          onReject={(cid) => void handleReject(activeSlot, cid)}
          onSaveCrop={(crop) => handleSaveCrop(activeSlot, crop)}
          onSaveCropBatch={(crop) => handleSaveCropBatch(activeSlotGroup.ids, crop)}
          onNavigate={navigateFiltered}
          onClose={() => setLightboxOpen(false)}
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
        />
      ) : null}
    </div>
  );
}
