import {
  AlertTriangle,
  Anchor,
  Download,
  FolderOpen,
  Lock,
  Pause,
  Play,
  RefreshCw,
  RotateCw,
  Search,
  Sparkles,
  X,
  XCircle,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  controlBatch,
  exportAtelier,
  getInitialWorkspace,
  isTauriRuntime,
  loadStudioSnapshot,
  lockAllStaged,
  lockPick,
  pickAtelierFolder,
  rejectCandidate,
  rerollSlot,
  resolveImageSrc,
  setSlotCrop,
  stagePick,
  subscribeAtelierChanges,
  unlockSlot,
} from './api';
import { ExportModal } from './components/ExportModal';
import { LightboxModal } from './components/LightboxModal';
import { createDemoSnapshot } from './demoData';
import type {
  CropRect,
  ExportReport,
  SlotFilterKind,
  StudioSlotView,
  StudioSnapshot,
} from './types';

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

function slotStatusText(slot: StudioSlotView): string {
  if (slot.has_uncertain_job) return '확인 필요';
  if (slot.active_job_status === 'running' || slot.active_job_status === 'submitting') {
    return '생성 중';
  }
  if (slot.active_job_status === 'queued') return '대기 중';
  if (slot.active_job_status === 'waiting_anchor') return '앵커 대기';
  if (slot.selection.state === 'locked') return '최종 잠금';
  if (slot.selection.state === 'staged') return 'AI 가승인';
  return '미선정';
}

function slotRailClass(slot: StudioSlotView): string {
  if (slot.has_uncertain_job) return 'rail-uncertain';
  if (slot.selection.state === 'locked') return 'rail-locked';
  if (slot.selection.state === 'staged') return 'rail-staged';
  return 'rail-empty';
}

export function App() {
  const tauriMode = isTauriRuntime();
  const [workspaceDir, setWorkspaceDir] = useState(
    tauriMode ? '' : createDemoSnapshot().workspace_dir,
  );
  const [snapshot, setSnapshot] = useState<StudioSnapshot>(() => createDemoSnapshot());
  const [filter, setFilter] = useState<SlotFilterKind>('all');
  const [anchorsOnly, setAnchorsOnly] = useState(false);
  const [query, setQuery] = useState('');
  const [maxAnlas, setMaxAnlas] = useState(0);

  const [focusedSlotId, setFocusedSlotId] = useState<string | null>(null);
  const [lightboxOpen, setLightboxOpen] = useState(false);
  const [activeCandidateBySlot, setActiveCandidateBySlot] = useState<Record<string, string>>({});

  const [exportOpen, setExportOpen] = useState(false);
  const [exportReport, setExportReport] = useState<ExportReport | null>(null);

  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [statusMessage, setStatusMessage] = useState(
    tauriMode
      ? '에셋 공방 폴더를 열면 실시간 검수 보드가 연결됩니다.'
      : '브라우저 미리보기 화실입니다. 필터·단축키·REF 비교·크롭·배포를 바로 시험해 볼 수 있어요.',
  );
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  const activeDirRef = useRef(workspaceDir);
  activeDirRef.current = workspaceDir;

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
        setStatusMessage(`외부 변경 감지 (${payload.changedPaths.length}건) · 보드 자동 갱신`);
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
  }, [snapshot.slots, filter, anchorsOnly, query]);

  const activeSlotIndex = useMemo(() => {
    if (!focusedSlotId) return -1;
    return filteredSlots.findIndex((s) => s.id === focusedSlotId);
  }, [filteredSlots, focusedSlotId]);

  const activeSlot: StudioSlotView | null =
    activeSlotIndex >= 0 ? filteredSlots[activeSlotIndex] : null;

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

  const handleSelectCandidate = useCallback(
    async (slot: StudioSlotView, candidateId: string) => {
      setActiveCandidateBySlot((prev) => ({ ...prev, [slot.id]: candidateId }));
      if (slot.selection.state === 'locked') {
        setStatusMessage(`${slot.id} 후보 미리보기 전환 (최종 잠금 변경은 Enter 키를 눌러 주세요)`);
        return;
      }
      setBusy(true);
      setErrorMessage(null);
      try {
        if (tauriMode) {
          await stagePick(snapshot.workspace_dir, slot.id, candidateId);
          await refreshWorkspace(snapshot.workspace_dir, true);
        } else {
          setSnapshot((prev) =>
            recalcSnapshot({
              ...prev,
              slots: prev.slots.map((s) =>
                s.id === slot.id
                  ? { ...s, selection: { state: 'staged', candidate_id: candidateId } }
                  : s,
              ),
            }),
          );
        }
        const badge = slot.candidates.find((c) => c.id === candidateId)?.badge ?? '';
        setStatusMessage(`${slot.id} ${badge} 가승인(staged) 선택`);
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [tauriMode, snapshot.workspace_dir, refreshWorkspace],
  );

  const handleLock = useCallback(
    async (slot: StudioSlotView, candidateId: string) => {
      setBusy(true);
      setErrorMessage(null);
      try {
        if (tauriMode) {
          await lockPick(snapshot.workspace_dir, slot.id, candidateId);
          await refreshWorkspace(snapshot.workspace_dir, true);
        } else {
          const pickedCand = slot.candidates.find((c) => c.id === candidateId);
          setSnapshot((prev) =>
            recalcSnapshot({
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
            }),
          );
        }
        setStatusMessage(`${slot.id} 최종 잠금(locked) 확정`);
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [tauriMode, snapshot.workspace_dir, refreshWorkspace],
  );

  const handleLockAllStaged = useCallback(async () => {
    if (snapshot.staged_slots === 0) return;
    setBusy(true);
    setErrorMessage(null);
    try {
      if (tauriMode) {
        const res = await lockAllStaged(snapshot.workspace_dir);
        await refreshWorkspace(snapshot.workspace_dir, true);
        setStatusMessage(`가승인 ${res.locked_count}개 슬롯을 한 번에 최종 잠금(locked)했어요.`);
      } else {
        const count = snapshot.staged_slots;
        setSnapshot((prev) =>
          recalcSnapshot({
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
          }),
        );
        setStatusMessage(`가승인 ${count}개 슬롯을 한 번에 최종 잠금(locked)했어요.`);
      }
    } catch (err) {
      setErrorMessage(String(err));
    } finally {
      setBusy(false);
    }
  }, [tauriMode, snapshot.workspace_dir, snapshot.staged_slots, refreshWorkspace]);

  const handleUnlock = useCallback(
    async (slot: StudioSlotView) => {
      setBusy(true);
      setErrorMessage(null);
      try {
        if (tauriMode) {
          await unlockSlot(snapshot.workspace_dir, slot.id);
          await refreshWorkspace(snapshot.workspace_dir, true);
        } else {
          setSnapshot((prev) =>
            recalcSnapshot({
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
            }),
          );
        }
        setStatusMessage(`${slot.id} 잠금 해제 (가승인 상태로 복귀)`);
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [tauriMode, snapshot.workspace_dir, refreshWorkspace],
  );

  const handleReroll = useCallback(
    async (slot: StudioSlotView) => {
      if (slot.selection.state === 'locked') {
        setErrorMessage(
          `${slot.id} 슬롯은 최종 잠금(locked) 상태입니다. 리롤하려면 먼저 잠금을 해제해 주세요.`,
        );
        return;
      }
      if (slot.estimated_anlas > maxAnlas) {
        setErrorMessage(
          `${slot.id} 리롤에는 예상 ${slot.estimated_anlas} Anlas가 필요합니다. 상단 Anlas 상한(${maxAnlas})을 올린 뒤 다시 시도해 주세요.`,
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
            recalcSnapshot({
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
            }),
          );
        }
        setStatusMessage(`${slot.id} 리롤 1건을 큐에 등록했어요.`);
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [tauriMode, snapshot.workspace_dir, maxAnlas, refreshWorkspace],
  );

  const handleReject = useCallback(
    async (slot: StudioSlotView, candidateId: string) => {
      if (slot.selection.state === 'locked') {
        setErrorMessage(`${slot.id} 슬롯은 잠금 상태라 후보를 폐기할 수 없습니다.`);
        return;
      }
      setBusy(true);
      setErrorMessage(null);
      try {
        if (tauriMode) {
          await rejectCandidate(snapshot.workspace_dir, slot.id, candidateId);
          await refreshWorkspace(snapshot.workspace_dir, true);
        } else {
          setSnapshot((prev) =>
            recalcSnapshot({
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
            }),
          );
        }
        setStatusMessage(`${slot.id} 후보 1건을 폐기했어요.`);
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [tauriMode, snapshot.workspace_dir, refreshWorkspace],
  );

  const handleSaveCrop = useCallback(
    async (slot: StudioSlotView, crop: CropRect | null) => {
      setBusy(true);
      setErrorMessage(null);
      try {
        if (tauriMode) {
          await setSlotCrop(snapshot.workspace_dir, slot.id, crop);
          await refreshWorkspace(snapshot.workspace_dir, true);
        } else {
          setSnapshot((prev) => ({
            ...prev,
            slots: prev.slots.map((s) => (s.id === slot.id ? { ...s, crop } : s)),
          }));
        }
        setStatusMessage(
          crop
            ? `${slot.id} 프레이밍 크롭 좌표를 저장했어요.`
            : `${slot.id} 크롭을 원본으로 초기화했어요.`,
        );
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [tauriMode, snapshot.workspace_dir, refreshWorkspace],
  );

  const handleQueueAction = useCallback(
    async (action: 'pause' | 'resume' | 'cancel' | 'recover') => {
      setBusy(true);
      setErrorMessage(null);
      try {
        if (tauriMode) {
          await controlBatch(
            snapshot.workspace_dir,
            action,
            action === 'recover' ? false : undefined,
          );
          await refreshWorkspace(snapshot.workspace_dir, true);
        } else {
          setSnapshot((prev) => {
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
              },
              slots: prev.slots.map((s) => ({ ...s, has_uncertain_job: false })),
            });
          });
        }
        const msgMap = {
          pause: '배치 큐를 일시정지했어요.',
          resume: '배치 큐를 재개했어요.',
          cancel: '대기 중인 배치 작업을 취소했어요.',
          recover: '불확실(uncertain) 작업 복구 점검을 완료했어요.',
        };
        setStatusMessage(msgMap[action]);
      } catch (err) {
        setErrorMessage(String(err));
      } finally {
        setBusy(false);
      }
    },
    [tauriMode, snapshot.workspace_dir, refreshWorkspace],
  );

  const handleRunExport = useCallback(
    async (includeStaged: boolean, dryRun: boolean) => {
      setBusy(true);
      setErrorMessage(null);
      try {
        if (tauriMode) {
          const report = await exportAtelier(snapshot.workspace_dir, includeStaged, dryRun);
          setExportReport(report);
          setStatusMessage(
            `${dryRun ? '모의 배포' : '배포 완료'}: ${report.exported_count}장 (${report.target_bot_dir})`,
          );
        } else {
          const items = snapshot.slots
            .filter(
              (s) =>
                s.selection.state === 'locked' || (includeStaged && s.selection.state === 'staged'),
            )
            .map((s) => {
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
              };
            });
          const skippedStaged = includeStaged ? 0 : snapshot.staged_slots;
          const report: ExportReport = {
            dry_run: dryRun,
            include_staged: includeStaged,
            target_bot_dir: snapshot.target_bot_dir ?? '../works/bots/fujimiya-hinano',
            exported_count: items.length,
            skipped_empty_count: snapshot.empty_slots,
            skipped_staged_count: skippedStaged,
            items,
            catalog: {
              workspace_name: snapshot.workspace_name,
              inline_assets: items
                .filter((i) => i.role === 'inline')
                .map((i) => ({
                  slot_id: i.slot_id,
                  asset_stem: i.asset_stem,
                  output_rel_path: i.output_rel_path,
                  img_tag: `<img src="${i.asset_stem}">`,
                  vars: {},
                })),
              icon_asset: items.find((i) => i.role === 'icon')?.output_rel_path ?? null,
              missing_slots: snapshot.slots
                .filter((s) => !items.some((i) => i.slot_id === s.id))
                .map((s) => s.id),
            },
          };
          setExportReport(report);
          setStatusMessage(
            `${dryRun ? '모의 배포' : '미리보기 배포'}: ${report.exported_count}장 확인`,
          );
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
      }
      if (isTyping || exportOpen) return;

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

      if (event.key === 'Enter' && lightboxOpen) {
        const cid = resolveActiveCandidateId(current);
        if (cid) {
          event.preventDefault();
          void handleLock(current, cid);
        }
        return;
      }

      if (event.key === 'u' || event.key === 'U') {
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
    resolveActiveCandidateId,
    handleSelectCandidate,
    handleLock,
    handleUnlock,
    handleReroll,
    handleReject,
    navigateFiltered,
  ]);

  const queueCounts = snapshot.queue.counts;
  const activeQueueTotal =
    queueCounts.queued + queueCounts.running + queueCounts.submitting + queueCounts.waiting_anchor;

  return (
    <div className="studio-shell">
      <header className="studio-header">
        <div className="brand-block">
          <span className="brand-mark-dot" aria-hidden="true" />
          <h1 className="brand-wordmark">Uibeni</h1>
          <span className="brand-workspace">{snapshot.workspace_name}</span>
        </div>

        <div className="workspace-bar">
          <input
            type="text"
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
          <button
            type="button"
            className="bar-action"
            onClick={() => void handlePickFolder()}
            title="공방 폴더 찾아보기"
          >
            <FolderOpen size={16} />
            <span>폴더</span>
          </button>
          <button
            type="button"
            className="bar-action"
            disabled={loading}
            onClick={() => void refreshWorkspace(workspaceDir)}
            title="공방 새로고침"
          >
            <RefreshCw size={16} className={loading ? 'spin' : undefined} />
            <span>{loading ? '읽는 중' : '불러오기'}</span>
          </button>
        </div>

        <div className="header-actions">
          {snapshot.staged_slots > 0 && (
            <button
              type="button"
              className="btn-secondary header-lock-all-btn"
              disabled={busy}
              onClick={() => void handleLockAllStaged()}
              title="AI 가승인(staged) 상태인 모든 슬롯을 한 번에 최종 잠금(locked)합니다"
            >
              <Lock size={15} />
              <span>가승인 전체 잠금 ({snapshot.staged_slots})</span>
            </button>
          )}
          <button
            type="button"
            className="btn-primary header-export-btn"
            onClick={() => {
              setExportReport(null);
              setExportOpen(true);
            }}
          >
            <Download size={16} />
            <span>배포하기</span>
          </button>
        </div>
      </header>

      <section className="toolbar-strip" aria-label="슬롯 필터 및 제어">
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

          <label className="anlas-cap" title="리롤 시 허용할 최대 유료 Anlas (기본 0: 무료만 허용)">
            <span>Anlas 상한</span>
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

      <section className="queue-bar" aria-label="작업 큐 상태">
        <div className="queue-stats num">
          <span>
            워커:{' '}
            {snapshot.queue.lease?.active ? '실행 중' : snapshot.queue.paused ? '일시정지' : '대기'}
          </span>
          <span>대기 {queueCounts.queued}</span>
          <span>앵커 대기 {queueCounts.waiting_anchor}</span>
          <span>생성 중 {queueCounts.running + queueCounts.submitting}</span>
          <span>완료 {queueCounts.completed}</span>
          {queueCounts.uncertain > 0 ? (
            <span className="queue-warn">확인 필요 {queueCounts.uncertain}</span>
          ) : null}
        </div>

        <div className="queue-actions">
          <span className="status-inline">{statusMessage}</span>
          {activeQueueTotal > 0 || snapshot.queue.paused ? (
            <button
              type="button"
              className="text-action"
              disabled={busy}
              onClick={() => void handleQueueAction(snapshot.queue.paused ? 'resume' : 'pause')}
            >
              {snapshot.queue.paused ? <Play size={14} /> : <Pause size={14} />}
              <span>{snapshot.queue.paused ? '재개' : '일시정지'}</span>
            </button>
          ) : null}
          {activeQueueTotal > 0 ? (
            <button
              type="button"
              className="text-action"
              disabled={busy}
              onClick={() => void handleQueueAction('cancel')}
            >
              <XCircle size={14} />
              <span>대기 취소</span>
            </button>
          ) : null}
          {queueCounts.uncertain > 0 ? (
            <button
              type="button"
              className="text-action warn"
              disabled={busy}
              onClick={() => void handleQueueAction('recover')}
            >
              <RotateCw size={14} />
              <span>불확실 복구</span>
            </button>
          ) : null}
        </div>
      </section>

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
            <p>매니페스트, 후보 이미지, SQLite 큐 상태를 읽고 있어요.</p>
          </div>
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
          <div className="slot-grid">
            {filteredSlots.map((slot) => {
              const selectedId = slotSelectionCandidateId(slot);
              const previewCand =
                slot.candidates.find((c) => c.id === selectedId) ?? slot.candidates[0] ?? null;
              const previewSrc = previewCand ? resolveImageSrc(previewCand.abs_path) : null;
              const isFocused = focusedSlotId === slot.id;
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
                  key={slot.id}
                  className={`slot-tile ${slotRailClass(slot)}${isFocused ? ' is-focused' : ''}`}
                  onClick={() => openSlotLightbox(slot)}
                >
                  <div className="tile-stage">
                    {previewSrc ? (
                      cropStyle ? (
                        <div className="tile-crop-preview">
                          <img src={previewSrc} alt={slot.id} style={cropStyle} />
                        </div>
                      ) : (
                        <img src={previewSrc} alt={slot.id} className="tile-image" />
                      )
                    ) : (
                      <div className="tile-empty">
                        <span>{slot.is_anchor ? '기준 앵커 후보 대기' : '후보 이미지 대기'}</span>
                      </div>
                    )}
                  </div>

                  <div className="tile-info">
                    <div className="tile-title-row">
                      <h3 className="tile-id" title={slot.id}>
                        {slot.id}
                      </h3>
                      <span className="tile-count num">후보 {slot.candidates.length}</span>
                    </div>

                    <div className="tile-status-row">
                      <span className={`tile-status ${slotRailClass(slot)}`}>
                        {slot.selection.state === 'locked' ? <Lock size={13} /> : null}
                        {slot.selection.state === 'staged' ? <Sparkles size={13} /> : null}
                        {slot.is_anchor ? <Anchor size={13} /> : null}
                        <span>{slotStatusText(slot)}</span>
                      </span>
                      <span className="tile-sub num">
                        {slot.crop
                          ? '크롭 적용'
                          : slot.ref_label
                            ? `REF ${slot.ref_label}`
                            : `d${slot.depth}`}
                      </span>
                    </div>
                  </div>
                </article>
              );
            })}
          </div>
        )}
      </main>

      {lightboxOpen && activeSlot ? (
        <LightboxModal
          key={activeSlot.id}
          slot={activeSlot}
          slotIndex={activeSlotIndex}
          totalFiltered={filteredSlots.length}
          activeCandidateId={resolveActiveCandidateId(activeSlot)}
          busy={busy}
          maxAnlas={maxAnlas}
          onSelectCandidate={(cid) => void handleSelectCandidate(activeSlot, cid)}
          onLock={(cid) => void handleLock(activeSlot, cid)}
          onUnlock={() => void handleUnlock(activeSlot)}
          onReroll={() => void handleReroll(activeSlot)}
          onReject={(cid) => void handleReject(activeSlot, cid)}
          onSaveCrop={(crop) => handleSaveCrop(activeSlot, crop)}
          onNavigate={navigateFiltered}
          onClose={() => setLightboxOpen(false)}
        />
      ) : null}

      {exportOpen ? (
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
