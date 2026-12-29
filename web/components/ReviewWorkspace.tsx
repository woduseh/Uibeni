import {
  CheckSquare,
  Grid,
  LayoutGrid,
  Lock,
  LockOpen,
  Play,
  Search,
  Sparkles,
  Undo2,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { buildSlotSections, filterSlots } from '../boardLogic';
import type { AtelierSession } from '../hooks/useAtelierSession';
import { useReviewNavigation } from '../hooks/useReviewNavigation';
import { useSlotSelection } from '../hooks/useSlotSelection';
import type { MatrixDensity, ReviewScope, SlotFilterKind, StudioSnapshot } from '../types';
import { type BatchLaunchKind, BatchLaunchPopover } from './BatchLaunchPopover';
import { LightboxModal } from './LightboxModal';
import { QueueDrawer } from './QueueDrawer';
import { ReviewScopeFilter } from './ReviewScopeFilter';
import { type BoardViewMode, SlotBoard } from './SlotBoard';
import { ErrorBanner, ToastStack } from './ToastStack';

interface ReviewWorkspaceProps {
  session: AtelierSession;
  snapshot: StudioSnapshot;
  otherModalOpen: boolean;
  queueDrawerOpen: boolean;
  onCloseQueue: () => void;
}

type BatchTrigger = { kind: BatchLaunchKind; anchor: 'toolbar' | 'selection' };

const STAGE_ON_CLICK_STORAGE_KEY = 'uibeni.stage_on_click.v1';

function loadStageOnClick(): boolean {
  try {
    return window.localStorage.getItem(STAGE_ON_CLICK_STORAGE_KEY) === 'true';
  } catch {
    return false;
  }
}

function saveStageOnClick(enabled: boolean): void {
  try {
    window.localStorage.setItem(STAGE_ON_CLICK_STORAGE_KEY, String(enabled));
  } catch {
    // Ignore storage unavailability.
  }
}

function useBoardPreferences() {
  const [viewMode, setViewMode] = useState<BoardViewMode>('matrix');
  const [density, setDensity] = useState<MatrixDensity>('m');
  const [autoAdvance, setAutoAdvance] = useState(true);
  const [stageOnClick, setStageOnClickState] = useState<boolean>(() => loadStageOnClick());
  const setStageOnClick = useCallback((next: boolean) => {
    setStageOnClickState(next);
    saveStageOnClick(next);
  }, []);
  return {
    viewMode,
    setViewMode,
    density,
    setDensity,
    autoAdvance,
    setAutoAdvance,
    stageOnClick,
    setStageOnClick,
  };
}

export function ReviewWorkspace(props: ReviewWorkspaceProps) {
  const preferences = useBoardPreferences();
  return <ReviewBoard key={props.snapshot.workspace_dir} {...props} {...preferences} />;
}

function ReviewBoard({
  session,
  snapshot,
  otherModalOpen,
  queueDrawerOpen,
  onCloseQueue,
  viewMode,
  setViewMode,
  density,
  setDensity,
  autoAdvance,
  setAutoAdvance,
  stageOnClick,
  setStageOnClick,
}: ReviewWorkspaceProps & ReturnType<typeof useBoardPreferences>) {
  const {
    busy,
    loading,
    maxAnlas,
    setMaxAnlas,
    errorMessage,
    setErrorMessage,
    statusMessage,
    toasts,
    dismissToast,
    modalToasts,
    dismissModalToast,
    lockSelectedStaged,
    unlockSlot,
    unlockSelectedLocked,
    unstageSelectedStaged,
    ingestSlotCandidate,
    pickImageFile,
    rerollSlot,
    rejectCandidate,
    unrejectCandidate,
    saveCrop,
    saveCropBatch,
    runBatchEnqueue,
    runBatchRefine,
    explainSlot,
    cancelSlotJob,
    runQueueAction,
    gcPreview,
    gcPreviewLoading,
    previewGc,
    clearGcPreview,
    runGc,
  } = session;
  const allSlots = snapshot.slots;
  const [filter, setFilter] = useState<SlotFilterKind>('all');
  const [scope, setScope] = useState<ReviewScope>('all');
  const [anchorsOnly, setAnchorsOnly] = useState(false);
  const [query, setQuery] = useState('');
  const [batch, setBatch] = useState<BatchTrigger | null>(null);
  const resetFilters = useCallback(() => {
    setFilter('all');
    setScope('all');
    setAnchorsOnly(false);
    setQuery('');
  }, []);

  const filteredSlots = useMemo(
    () => filterSlots(allSlots, filter, anchorsOnly, query, scope),
    [allSlots, filter, anchorsOnly, query, scope],
  );

  const {
    boardRef,
    boardProps,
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
  } = useReviewNavigation({
    snapshot,
    session,
    filteredSlots,
    viewMode,
    autoAdvance,
    stageOnClick,
    shortcutsEnabled: !otherModalOpen && !batch && !session.switching,
    onEscape() {
      if (queueDrawerOpen) onCloseQueue();
      else if (selectedSlotIds.size) clearSelection();
    },
  });
  const { rowAxis, colAxis } = boardProps;
  const {
    selectedSlotIds,
    toggle,
    clearSelection,
    selectedStagedCount,
    selectedLockedCount,
    lockSelection,
    unstageSelection,
    unlockSelection,
  } = useSlotSelection(
    allSlots,
    order,
    lockSelectedStaged,
    unstageSelectedStaged,
    unlockSelectedLocked,
  );
  const anyModalOpen = lightboxOpen || otherModalOpen;
  const activeSlotGroup = useMemo(() => {
    if (!activeSlot) return { ids: [] as string[], label: undefined as string | undefined };
    const rowVal = rowAxis ? activeSlot.axis_values?.[rowAxis] : undefined;
    if (rowVal && rowAxis) {
      const ids = allSlots.filter((s) => s.axis_values?.[rowAxis] === rowVal).map((s) => s.id);
      return { ids, label: `${rowVal} 행` };
    }
    if (activeSlot.group) {
      const ids = allSlots.filter((s) => s.group === activeSlot.group).map((s) => s.id);
      return { ids, label: `${activeSlot.group} 그룹` };
    }
    return { ids: [activeSlot.id], label: undefined };
  }, [allSlots, activeSlot, rowAxis]);

  const activeSlotId = activeSlot?.id;

  const listRejected = useCallback(
    () => (activeSlotId ? session.listRejected(activeSlotId) : Promise.resolve([])),
    [activeSlotId, session.listRejected],
  );
  const hasGroupedSections = useMemo(
    () => buildSlotSections(allSlots, allSlots).length > 0,
    [allSlots],
  );
  const hasMatrixAxes = Boolean((rowAxis && colAxis) || hasGroupedSections);
  const hasActiveFilter =
    filter !== 'all' || scope !== 'all' || anchorsOnly || query.trim().length > 0;

  const canOpenEnqueuePopover = snapshot.empty_slots > 0 || selectedSlotIds.size > 0;
  const canOpenRefinePopover = snapshot.staged_slots > 0;
  const toolbarKind = batch?.anchor === 'toolbar' ? batch.kind : null;
  const selectionKind = batch?.anchor === 'selection' ? batch.kind : null;
  useEffect(() => {
    if (selectionKind && !selectedSlotIds.size) setBatch(null);
  }, [selectionKind, selectedSlotIds.size]);
  function toggleBatch(kind: BatchLaunchKind, anchor: BatchTrigger['anchor']) {
    setBatch(batch?.kind === kind && batch.anchor === anchor ? null : { kind, anchor });
  }
  const popover = batch ? (
    <BatchLaunchPopover
      key={batch.kind}
      kind={batch.kind}
      allSlots={allSlots}
      filteredSlots={filteredSlots}
      selectedSlotIds={selectedSlotIds}
      hasActiveFilter={hasActiveFilter}
      maxAnlas={maxAnlas}
      busy={busy}
      onUpdateMaxAnlas={setMaxAnlas}
      onConfirm={(opts) => {
        setBatch(null);
        if (batch.kind === 'enqueue') void runBatchEnqueue(opts);
        else void runBatchRefine(opts);
      }}
      onClose={() => setBatch(null)}
    />
  ) : null;
  return (
    <div className="review-workspace" inert={session.switching} aria-busy={loading}>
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
              className={`btn-secondary toolbar-batch-btn${toolbarKind === 'enqueue' ? ' is-open' : ''}`}
              disabled={busy || !canOpenEnqueuePopover}
              aria-expanded={toolbarKind === 'enqueue'}
              onClick={() => toggleBatch('enqueue', 'toolbar')}
              title="대상 범위·샘플 수·예상 Anlas를 확인한 뒤 배치 생성을 등록합니다"
            >
              <Play size={14} />
              <span>배치 생성</span>
            </button>

            <button
              type="button"
              className={`btn-secondary toolbar-batch-btn${toolbarKind === 'refine' ? ' is-open' : ''}`}
              disabled={busy || !canOpenRefinePopover}
              aria-expanded={toolbarKind === 'refine'}
              onClick={() => toggleBatch('refine', 'toolbar')}
              title="대상 범위와 샘플 수를 확인한 뒤 2단계 리파인을 등록합니다"
            >
              <Sparkles size={14} />
              <span>리파인</span>
            </button>

            {toolbarKind && popover}
          </div>
        </div>
      </section>
      {selectedSlotIds.size > 0 ? (
        <section className="selection-bar" aria-label="다중 선택 일괄 작업">
          <div className="selection-bar-info num">
            <CheckSquare size={15} />
            <span>{selectedSlotIds.size}개 슬롯 선택됨</span>
          </div>
          <div className="selection-bar-actions">
            {selectedStagedCount > 0 ? (
              <>
                <button
                  type="button"
                  className="bar-action"
                  disabled={busy}
                  onClick={() => {
                    setBatch(null);
                    void lockSelection();
                  }}
                >
                  <Lock size={14} />
                  <span>선택 가승인 잠금 ({selectedStagedCount})</span>
                </button>
                <button
                  type="button"
                  className="bar-action"
                  disabled={busy}
                  onClick={() => {
                    setBatch(null);
                    void unstageSelection();
                  }}
                >
                  <Undo2 size={14} />
                  <span>선택 가승인 해제 ({selectedStagedCount})</span>
                </button>
              </>
            ) : null}
            {selectedLockedCount > 0 ? (
              <button
                type="button"
                className="bar-action"
                disabled={busy}
                onClick={() => {
                  setBatch(null);
                  void unlockSelection();
                }}
              >
                <LockOpen size={14} />
                <span>선택 잠금 해제 ({selectedLockedCount})</span>
              </button>
            ) : null}
            <button
              type="button"
              className="bar-action"
              disabled={busy}
              aria-expanded={selectionKind === 'enqueue'}
              onClick={() => toggleBatch('enqueue', 'selection')}
            >
              <Play size={14} />
              <span>선택 생성</span>
            </button>
            {selectedStagedCount > 0 ? (
              <button
                type="button"
                className="bar-action"
                disabled={busy}
                aria-expanded={selectionKind === 'refine'}
                onClick={() => toggleBatch('refine', 'selection')}
              >
                <Sparkles size={14} />
                <span>선택 리파인</span>
              </button>
            ) : null}
            <button type="button" className="bar-action" onClick={clearSelection}>
              <X size={14} />
              <span>선택 해제</span>
            </button>
          </div>
          {selectionKind && popover}
        </section>
      ) : null}

      {errorMessage && !anyModalOpen ? (
        <ErrorBanner message={errorMessage} onDismiss={() => setErrorMessage(null)} />
      ) : null}

      <main ref={boardRef} className={`board-main${selectedSlotIds.size ? ' has-selection' : ''}`}>
        {filteredSlots.length === 0 && !lightboxOpen ? (
          <div className="empty-state">
            <h2>조건에 맞는 슬롯이 없습니다</h2>
            <p>다른 상태 필터를 선택하거나 검색어를 지워 전체 슬롯을 확인해 보세요.</p>
            <button type="button" className="btn-secondary" onClick={resetFilters}>
              필터 초기화
            </button>
          </div>
        ) : (
          <SlotBoard
            {...boardProps}
            density={density}
            selectedSlotIds={selectedSlotIds}
            onToggleSelectSlot={toggle}
            onCancelSlotJob={cancelSlotJob}
          />
        )}
      </main>
      {!anyModalOpen ? (
        <ToastStack toasts={toasts} lifted={queueDrawerOpen} onDismiss={dismissToast} />
      ) : null}

      <QueueDrawer
        open={queueDrawerOpen}
        queue={snapshot.queue}
        busy={busy}
        statusMessage={statusMessage}
        gcPreview={gcPreview}
        gcPreviewLoading={gcPreviewLoading}
        onQueueAction={(action, discard) => void runQueueAction(action, discard)}
        onPreviewGc={() => void previewGc()}
        onCancelGc={clearGcPreview}
        onRunGc={() => void runGc()}
        onSelectSlot={openSlotById}
        onClose={onCloseQueue}
      />

      {lightboxOpen && activeSlot ? (
        <LightboxModal
          slot={activeSlot}
          allSlots={allSlots}
          onInspectCandidate={openSlotById}
          slotIndex={activeSlotIndex}
          totalFiltered={order.length}
          activeCandidateId={activeCandidateId}
          busy={busy}
          maxAnlas={maxAnlas}
          autoAdvance={autoAdvance}
          stageOnClick={stageOnClick}
          groupSlotCount={activeSlotGroup.ids.length}
          groupLabel={activeSlotGroup.label}
          onToggleAutoAdvance={setAutoAdvance}
          onToggleStageOnClick={setStageOnClick}
          onSelectCandidate={(cid) => selectCandidate(activeSlot, cid)}
          onStage={(cid) => stageCandidate(activeSlot, cid)}
          onUnstage={() => unstageCandidate(activeSlot)}
          onLock={(cid) => void lockCandidate(activeSlot, cid)}
          onUnlock={() => void unlockSlot(activeSlot)}
          onReroll={(opts) => void rerollSlot(activeSlot, opts)}
          onReject={(cid) => void rejectCandidate(activeSlot, cid)}
          onUnreject={(cid) => unrejectCandidate(activeSlot.id, cid)}
          onListRejected={listRejected}
          onIngest={(opts) => ingestSlotCandidate(activeSlot, opts)}
          onPickImageFile={pickImageFile}
          onExplainSlot={explainSlot}
          onCancelSlotJob={() => void cancelSlotJob(activeSlot.id)}
          onSaveCrop={(crop) => saveCrop(activeSlot, crop)}
          onSaveCropBatch={(crop) => saveCropBatch(activeSlotGroup.ids, crop)}
          onNavigate={navigate}
          onClose={closeLightbox}
          toasts={modalToasts}
          onDismissToast={dismissModalToast}
        />
      ) : null}
    </div>
  );
}
