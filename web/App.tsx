import {
  Activity,
  AlertTriangle,
  CheckSquare,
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
  navigateBoardKey,
  reconcileAxisSelection,
  slotSelectionCandidateId,
} from './boardLogic';
import { type StudioClient, createStudioClient } from './client';
import { type BatchLaunchKind, BatchLaunchPopover } from './components/BatchLaunchPopover';
import { ExportModal } from './components/ExportModal';
import { LightboxModal } from './components/LightboxModal';
import { PreflightModal } from './components/PreflightModal';
import { QueueDrawer } from './components/QueueDrawer';
import { ReviewScopeFilter } from './components/ReviewScopeFilter';
import { type BoardViewMode, SlotBoard } from './components/SlotBoard';
import { ToastStack } from './components/ToastStack';
import { useAtelierSession } from './hooks/useAtelierSession';
import { useReviewShortcuts } from './hooks/useReviewShortcuts';
import type { MatrixDensity, ReviewScope, SlotFilterKind, StudioSlotView } from './types';

const BOARD_DIRECTIONS: Record<string, 'up' | 'down' | 'left' | 'right'> = {
  arrowup: 'up',
  arrowdown: 'down',
  arrowleft: 'left',
  arrowright: 'right',
};
const NO_SLOTS: StudioSlotView[] = [];
const NO_AXES: Record<string, string[]> = {};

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

  const [filter, setFilter] = useState<SlotFilterKind>('all');
  const [scope, setScope] = useState<ReviewScope>('all');
  const [anchorsOnly, setAnchorsOnly] = useState(false);
  const [query, setQuery] = useState('');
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
  const [selectedSlotIds, setSelectedSlotIds] = useState<Set<string>>(() => new Set());
  const lastSelectedIdRef = useRef<string | null>(null);
  const [lightboxOpen, setLightboxOpen] = useState(false);
  const [activeCandidateBySlot, setActiveCandidateBySlot] = useState<Record<string, string>>({});
  const [previewCandidateBySlot, setPreviewCandidateBySlot] = useState<Record<string, string>>({});

  const [queueDrawerOpen, setQueueDrawerOpen] = useState(false);
  const [exportOpen, setExportOpen] = useState(false);
  const [preflightOpen, setPreflightOpen] = useState(false);
  const [batchPopoverKind, setBatchPopoverKind] = useState<BatchLaunchKind | null>(null);

  const [initDir, setInitDir] = useState('');
  const [initName, setInitName] = useState('');
  const [initPreset, setInitPreset] = useState('nai-v5');
  const [initTargetBot, setInitTargetBot] = useState('');
  const [initFromImage, setInitFromImage] = useState('');

  const resetFilters = useCallback(() => {
    setFilter('all');
    setScope('all');
    setAnchorsOnly(false);
    setQuery('');
  }, []);

  const resetUiForWorkspaceSwitch = useCallback(() => {
    resetFilters();
    setFocusedSlotId(null);
    setSelectedSlotIds(new Set());
    lastSelectedIdRef.current = null;
    setLightboxOpen(false);
    setActiveCandidateBySlot({});
    setPreviewCandidateBySlot({});
    setExportOpen(false);
    setPreflightOpen(false);
    setBatchPopoverKind(null);
  }, [resetFilters]);

  const session = useAtelierSession({
    client,
    onWorkspaceSwitched: resetUiForWorkspaceSwitch,
  });

  const {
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
    createWorkspace,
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
  } = session;

  const allSlots = snapshot?.slots ?? NO_SLOTS;
  const axes = snapshot?.axes ?? NO_AXES;
  const axesKey = useMemo(() => Object.keys(axes).join('\u0000'), [axes]);
  const workspaceKey = snapshot?.workspace_dir ?? '';

  useEffect(() => {
    if (!workspaceKey) return;
    const names = axesKey ? axesKey.split('\u0000') : [];
    setAxisSelection((prev) => reconcileAxisSelection(names, prev.rowAxis, prev.colAxis));
  }, [workspaceKey, axesKey]);

  const anyModalOpen = lightboxOpen || exportOpen || preflightOpen;
  const modalToasts = errorMessage
    ? [...toasts.slice(-2), { id: 'save-error', message: errorMessage, tone: 'warn' as const }]
    : toasts;
  const dismissModalToast = (id: string) => {
    if (id === 'save-error') setErrorMessage(null);
    else dismissToast(id);
  };

  const filteredSlots = useMemo(
    () => filterSlots(allSlots, filter, anchorsOnly, query, scope),
    [allSlots, filter, anchorsOnly, query, scope],
  );

  const matrixLayout = useMemo(() => {
    if (viewMode !== 'matrix') return null;
    return buildMatrixLayout(filteredSlots, allSlots, axes, rowAxis, colAxis);
  }, [allSlots, axes, viewMode, filteredSlots, rowAxis, colAxis]);

  const activeSlotIndex = useMemo(() => {
    if (!focusedSlotId) return -1;
    return filteredSlots.findIndex((s) => s.id === focusedSlotId);
  }, [filteredSlots, focusedSlotId]);

  const activeSlot: StudioSlotView | null =
    activeSlotIndex >= 0 ? filteredSlots[activeSlotIndex] : null;

  const activeSlotGroup = useMemo(() => {
    if (!activeSlot) return { ids: [] as string[], label: undefined as string | undefined };
    const rowVal = rowAxis ? activeSlot.axis_values?.[rowAxis] : undefined;
    if (rowVal && rowAxis) {
      const ids = allSlots.filter((s) => s.axis_values?.[rowAxis] === rowVal).map((s) => s.id);
      return { ids, label: `${rowVal} 행` };
    }
    return { ids: [activeSlot.id], label: undefined };
  }, [allSlots, activeSlot, rowAxis]);

  const activeSlotId = activeSlot?.id;
  const listRejected = useCallback(
    () => (activeSlotId ? client.listRejected(workspaceKey, activeSlotId) : Promise.resolve([])),
    [client, workspaceKey, activeSlotId],
  );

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

  const openSlotLightbox = useCallback(
    (slot: StudioSlotView, inspectId?: string) => {
      if (!filteredSlots.some((visible) => visible.id === slot.id)) resetFilters();
      setFocusedSlotId(slot.id);
      const chosen = inspectId ?? slotSelectionCandidateId(slot) ?? slot.candidates[0]?.id ?? null;
      if (chosen) {
        setActiveCandidateBySlot((prev) => ({ ...prev, [slot.id]: chosen }));
      }
      setErrorMessage(null);
      setLightboxOpen(true);
    },
    [filteredSlots, resetFilters, setErrorMessage],
  );

  const openSlotById = useCallback(
    (slotId: string, candidateId?: string) => {
      const target = allSlots.find((s) => s.id === slotId);
      if (target) openSlotLightbox(target, candidateId);
    },
    [allSlots, openSlotLightbox],
  );

  const previewCandidate = useCallback((slotId: string, candidateId: string) => {
    setPreviewCandidateBySlot((prev) =>
      prev[slotId] === candidateId ? prev : { ...prev, [slotId]: candidateId },
    );
  }, []);

  const handleToggleSelectSlot = useCallback(
    (slotId: string, opts: { shift: boolean }) => {
      const anchorId = lastSelectedIdRef.current;
      setSelectedSlotIds((prev) => {
        const next = new Set(prev);
        if (opts.shift && anchorId) {
          const anchorIdx = filteredSlots.findIndex((s) => s.id === anchorId);
          const targetIdx = filteredSlots.findIndex((s) => s.id === slotId);
          if (anchorIdx >= 0 && targetIdx >= 0) {
            const [lo, hi] =
              anchorIdx < targetIdx ? [anchorIdx, targetIdx] : [targetIdx, anchorIdx];
            for (let i = lo; i <= hi; i += 1) {
              const id = filteredSlots[i]?.id;
              if (id) next.add(id);
            }
            return next;
          }
        }
        if (next.has(slotId)) {
          next.delete(slotId);
        } else {
          next.add(slotId);
        }
        return next;
      });
      lastSelectedIdRef.current = slotId;
    },
    [filteredSlots],
  );

  const handlePickFolder = useCallback(async () => {
    const picked = await client.pickFolder();
    if (picked) {
      setWorkspaceDir(picked);
      await refreshWorkspace(picked);
    }
  }, [client, setWorkspaceDir, refreshWorkspace]);

  async function handleCreateWorkspace(event: React.FormEvent) {
    event.preventDefault();
    if (!initDir.trim() || !initName.trim()) {
      setErrorMessage('새 공방 폴더 경로와 이름을 모두 입력해 주세요.');
      return;
    }
    await createWorkspace(
      initDir.trim(),
      initName.trim(),
      initTargetBot.trim() || null,
      initPreset,
      initFromImage.trim() || null,
    );
  }

  const advanceToNextUnconfirmed = useCallback(
    (justLockedSlotId: string) => {
      if (!autoAdvance || filteredSlots.length <= 1) return;
      const startIdx = filteredSlots.findIndex((s) => s.id === justLockedSlotId);
      for (let step = 1; step < filteredSlots.length; step += 1) {
        const cand = filteredSlots[(startIdx + step) % filteredSlots.length];
        if (cand && cand.selection.state !== 'locked') {
          setFocusedSlotId((current) => (current === justLockedSlotId ? cand.id : current));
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
      await stageSlotCandidate(slot, candidateId);
    },
    [pushToast, stageSlotCandidate],
  );

  const handleLock = useCallback(
    async (slot: StudioSlotView, candidateId: string) => {
      if (await lockSlotCandidate(slot, candidateId)) advanceToNextUnconfirmed(slot.id);
    },
    [advanceToNextUnconfirmed, lockSlotCandidate],
  );

  const handleRunPreflight = useCallback(async () => {
    if (!snapshot) return;
    setPreflightOpen(true);
    const ok = await runPreflight(true);
    if (ok === false) {
      setPreflightOpen(false);
    }
  }, [snapshot, runPreflight]);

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
    const valid = new Set(allSlots.map((s) => s.id));
    setSelectedSlotIds((prev) => {
      if (prev.size === 0) return prev;
      let changed = false;
      const next = new Set<string>();
      for (const id of prev) {
        if (valid.has(id)) {
          next.add(id);
        } else {
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [allSlots]);

  useEffect(() => {
    if (lightboxOpen && !activeSlot) {
      setLightboxOpen(false);
    }
  }, [lightboxOpen, activeSlot]);

  useReviewShortcuts(!anyModalOpen && !batchPopoverKind && !loading, (key, event) => {
    if (key === 'escape') {
      if (queueDrawerOpen) setQueueDrawerOpen(false);
      else if (selectedSlotIds.size > 0) setSelectedSlotIds(new Set());
      return;
    }
    const current = activeSlot ?? filteredSlots[0];
    if (!current) return;
    if (/^[1-9]$/.test(key)) {
      const candidate = current.candidates[Number(key) - 1];
      if (candidate && !busy) {
        event.preventDefault();
        setFocusedSlotId(current.id);
        void handleSelectCandidate(current, candidate.id);
      }
    } else if (key === 'enter') {
      event.preventDefault();
      openSlotLightbox(current);
    } else if (key === 'r' && activeSlot && !busy) {
      event.preventDefault();
      void rerollSlot(activeSlot);
    } else {
      const direction = BOARD_DIRECTIONS[key];
      if (direction) {
        event.preventDefault();
        setFocusedSlotId(navigateBoardKey(direction, focusedSlotId, filteredSlots, matrixLayout));
      }
    }
  });

  const queueCounts = snapshot?.queue.counts;
  const activeQueueTotal = queueCounts
    ? queueCounts.queued +
      queueCounts.running +
      queueCounts.submitting +
      queueCounts.cancelling +
      queueCounts.waiting_anchor
    : 0;
  const hasMatrixAxes = Object.keys(axes).length >= 2;
  const hasActiveFilter =
    filter !== 'all' || scope !== 'all' || anchorsOnly || query.trim().length > 0;
  const selectedIdsArray = useMemo(() => Array.from(selectedSlotIds), [selectedSlotIds]);
  const selectedStagedCount = useMemo(() => {
    if (selectedSlotIds.size === 0) return 0;
    return allSlots.filter((s) => selectedSlotIds.has(s.id) && s.selection.state === 'staged')
      .length;
  }, [allSlots, selectedSlotIds]);

  const canOpenEnqueuePopover = Boolean(
    snapshot && (snapshot.empty_slots > 0 || selectedSlotIds.size > 0),
  );
  const canOpenRefinePopover = Boolean(snapshot && snapshot.staged_slots > 0);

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
              title="프로필·정적 참조·ComfyUI 노드/모델·프롬프트 태그 사전 점검"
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
              onClick={() => void lockAllStaged()}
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
              setErrorMessage(null);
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

            <ReviewScopeFilter slots={allSlots} scope={scope} onChange={setScope} />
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

            <div className="batch-trigger-anchor">
              <button
                type="button"
                className={`btn-secondary toolbar-batch-btn${batchPopoverKind === 'enqueue' ? ' is-open' : ''}`}
                disabled={busy || !canOpenEnqueuePopover}
                aria-expanded={batchPopoverKind === 'enqueue'}
                onClick={() =>
                  setBatchPopoverKind((prev) => (prev === 'enqueue' ? null : 'enqueue'))
                }
                title="대상 범위·샘플 수·예상 Anlas를 확인한 뒤 배치 생성을 등록합니다"
              >
                <Play size={14} />
                <span>배치 생성</span>
              </button>

              <button
                type="button"
                className={`btn-secondary toolbar-batch-btn${batchPopoverKind === 'refine' ? ' is-open' : ''}`}
                disabled={busy || !canOpenRefinePopover}
                aria-expanded={batchPopoverKind === 'refine'}
                onClick={() => setBatchPopoverKind((prev) => (prev === 'refine' ? null : 'refine'))}
                title="대상 범위와 샘플 수를 확인한 뒤 2단계 리파인을 등록합니다"
              >
                <Sparkles size={14} />
                <span>리파인</span>
              </button>

              {batchPopoverKind ? (
                <BatchLaunchPopover
                  key={batchPopoverKind}
                  kind={batchPopoverKind}
                  allSlots={snapshot.slots}
                  filteredSlots={filteredSlots}
                  selectedSlotIds={selectedSlotIds}
                  hasActiveFilter={hasActiveFilter}
                  maxAnlas={maxAnlas}
                  busy={busy}
                  onUpdateMaxAnlas={setMaxAnlas}
                  onConfirm={(opts) => {
                    const kind = batchPopoverKind;
                    setBatchPopoverKind(null);
                    if (kind === 'enqueue') {
                      void runBatchEnqueue(opts);
                    } else {
                      void runBatchRefine(opts);
                    }
                  }}
                  onClose={() => setBatchPopoverKind(null)}
                />
              ) : null}
            </div>
          </div>
        </section>
      ) : null}

      {snapshot && selectedSlotIds.size > 0 ? (
        <section className="selection-bar" aria-label="다중 선택 일괄 작업">
          <div className="selection-bar-info num">
            <CheckSquare size={15} />
            <span>{selectedSlotIds.size}개 슬롯 선택됨</span>
          </div>
          <div className="selection-bar-actions">
            {selectedStagedCount > 0 ? (
              <button
                type="button"
                className="bar-action"
                disabled={busy}
                onClick={() => {
                  void lockSelectedStaged(selectedIdsArray).then((saved) => {
                    if (saved) setSelectedSlotIds(new Set());
                  });
                }}
              >
                <Lock size={14} />
                <span>선택 가승인 잠금 ({selectedStagedCount})</span>
              </button>
            ) : null}
            <button
              type="button"
              className="bar-action"
              disabled={busy}
              onClick={() => setBatchPopoverKind('enqueue')}
            >
              <Play size={14} />
              <span>선택 생성</span>
            </button>
            {selectedStagedCount > 0 ? (
              <button
                type="button"
                className="bar-action"
                disabled={busy}
                onClick={() => setBatchPopoverKind('refine')}
              >
                <Sparkles size={14} />
                <span>선택 리파인</span>
              </button>
            ) : null}
            <button
              type="button"
              className="bar-action"
              onClick={() => setSelectedSlotIds(new Set())}
            >
              <X size={14} />
              <span>선택 해제</span>
            </button>
          </div>
        </section>
      ) : null}

      {errorMessage && !anyModalOpen ? (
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
            <button type="button" className="btn-secondary" onClick={resetFilters}>
              필터 초기화
            </button>
          </div>
        ) : (
          <SlotBoard
            slots={filteredSlots}
            allSlots={snapshot.slots}
            axes={axes}
            matrixLayout={matrixLayout}
            viewMode={viewMode}
            density={density}
            rowAxis={rowAxis}
            colAxis={colAxis}
            focusedSlotId={focusedSlotId}
            selectedSlotIds={selectedSlotIds}
            previewCandidateBySlot={previewCandidateBySlot}
            livePreviewBySlot={livePreviewBySlot}
            liveProgressBySlot={liveProgressBySlot}
            onChangeRowAxis={setRowAxis}
            onChangeColAxis={setColAxis}
            onPreviewCandidate={previewCandidate}
            onFocusSlot={setFocusedSlotId}
            onToggleSelectSlot={handleToggleSelectSlot}
            onOpenSlot={openSlotLightbox}
            onCancelSlotJob={cancelSlotJob}
          />
        )}
      </main>

      {!(lightboxOpen || exportOpen || preflightOpen) ? (
        <ToastStack toasts={toasts} lifted={queueDrawerOpen} onDismiss={dismissToast} />
      ) : null}

      {snapshot ? (
        <QueueDrawer
          open={queueDrawerOpen}
          queue={{
            ...snapshot.queue,
            live_progress: Object.values(liveProgressBySlot)[0] ?? null,
            live_progress_by_slot: liveProgressBySlot,
          }}
          busy={busy}
          statusMessage={statusMessage}
          onQueueAction={(action, discard) => void runQueueAction(action, discard)}
          onRunGc={() => void runGc()}
          onSelectSlot={openSlotById}
          onClose={() => setQueueDrawerOpen(false)}
        />
      ) : null}

      {snapshot && lightboxOpen && activeSlot ? (
        <LightboxModal
          slot={activeSlot}
          allSlots={allSlots}
          onInspectCandidate={openSlotById}
          slotIndex={activeSlotIndex}
          totalFiltered={filteredSlots.length}
          activeCandidateId={resolveActiveCandidateId(activeSlot)}
          busy={busy}
          maxAnlas={maxAnlas}
          autoAdvance={autoAdvance}
          groupSlotCount={activeSlotGroup.ids.length}
          groupLabel={activeSlotGroup.label}
          livePreview={livePreviewBySlot[activeSlot.id]}
          slotProgress={liveProgressBySlot[activeSlot.id] ?? null}
          onToggleAutoAdvance={setAutoAdvance}
          onSelectCandidate={(cid) => void handleSelectCandidate(activeSlot, cid)}
          onLock={(cid) => void handleLock(activeSlot, cid)}
          onUnlock={() => void unlockSlot(activeSlot)}
          onReroll={(opts) => void rerollSlot(activeSlot, opts)}
          onReject={(cid) => void rejectCandidate(activeSlot, cid)}
          onUnreject={(cid) => unrejectCandidate(activeSlot.id, cid)}
          onListRejected={listRejected}
          onExplainSlot={explainSlot}
          onCancelSlotJob={() => void cancelSlotJob(activeSlot.id)}
          onSaveCrop={(crop) => saveCrop(activeSlot, crop)}
          onSaveCropBatch={(crop) => saveCropBatch(activeSlotGroup.ids, crop)}
          onNavigate={navigateFiltered}
          onClose={() => setLightboxOpen(false)}
          toasts={modalToasts}
          onDismissToast={dismissModalToast}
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
          onClearReport={() => setExportReport(null)}
          onRunExport={runExport}
          onClose={() => setExportOpen(false)}
          toasts={modalToasts}
          onDismissToast={dismissModalToast}
        />
      ) : null}

      {snapshot && preflightOpen ? (
        <PreflightModal
          workspaceName={snapshot.workspace_name}
          loading={preflightLoading}
          summary={preflightSummary}
          onRerun={() => void handleRunPreflight()}
          onClose={() => setPreflightOpen(false)}
          toasts={modalToasts}
          onDismissToast={dismissModalToast}
        />
      ) : null}
    </div>
  );
}
