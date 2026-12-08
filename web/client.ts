import {
  controlBatch,
  enqueueBatch,
  explainSlotPlan,
  exportAtelier,
  gcAtelier,
  getInitialWorkspace,
  initWorkspace,
  listRejected,
  loadPlanPreflight,
  loadStudioSnapshot,
  lockAllStaged,
  lockPick,
  pickAtelierFolder,
  refineBatch,
  rejectCandidate,
  rerollSlot,
  setCropBatch,
  setSlotCrop,
  stagePick,
  subscribeAtelierChanges,
  subscribeAtelierJob,
  subscribeAtelierPreview,
  subscribeAtelierProgress,
  subscribeAtelierThumbsReady,
  unlockSlot,
  unrejectCandidate,
} from './api';
import type {
  CropRect,
  ExplainPlanReport,
  ExportReport,
  GcReport,
  LivePreviewEvent,
  LiveProgressInfo,
  PreflightSummary,
  RerollOptions,
  StudioCandidateView,
  StudioSnapshot,
  ThumbsReadyItem,
} from './types';

export interface StudioEventHandlers {
  onChanged?: (payload: { workspaceDir: string; changedPaths: string[] }) => void;
  onProgress?: (payload: {
    workspaceDir: string;
    progress: LiveProgressInfo | null;
    slotId?: string | null;
  }) => void;
  onPreview?: (payload: { workspaceDir: string; preview: LivePreviewEvent }) => void;
  onThumbsReady?: (payload: { workspaceDir: string; thumbs: ThumbsReadyItem[] }) => void;
  onJob?: (payload: { workspaceDir: string; job: Record<string, unknown> }) => void;
}

export interface StudioClient {
  readonly isDesktop: boolean;
  getInitialWorkspace(): Promise<string | null>;
  pickFolder(): Promise<string | null>;
  loadSnapshot(workspaceDir: string): Promise<StudioSnapshot>;
  initWorkspace(
    dir: string,
    name: string,
    targetBotDir: string | null,
    preset: string,
    fromImage?: string | null,
  ): Promise<{ workspace_dir: string; manifest_path: string }>;
  stagePick(workspaceDir: string, slotId: string, candidateId: string): Promise<void>;
  lockPick(workspaceDir: string, slotId: string, candidateId: string): Promise<void>;
  lockAllStaged(
    workspaceDir: string,
  ): Promise<{ locked_count: number; promoted_waiting_jobs: number }>;
  unlockSlot(workspaceDir: string, slotId: string): Promise<void>;
  setSlotCrop(workspaceDir: string, slotId: string, crop: CropRect | null): Promise<void>;
  setCropBatch(
    workspaceDir: string,
    slotIds: string[],
    crop: CropRect | null,
  ): Promise<{ updated_count: number }>;
  rejectCandidate(workspaceDir: string, slotId: string, candidateId: string): Promise<void>;
  unrejectCandidate(
    workspaceDir: string,
    slotId: string,
    candidateId: string,
  ): Promise<{ restored_count: number }>;
  listRejected(workspaceDir: string, slotId: string): Promise<StudioCandidateView[]>;
  rerollSlot(workspaceDir: string, slotId: string, options: RerollOptions): Promise<void>;
  enqueueBatch(
    workspaceDir: string,
    options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number; maxImages?: number },
  ): Promise<{ enqueued: number; message?: string }>;
  refineBatch(
    workspaceDir: string,
    options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number; maxImages?: number },
  ): Promise<{ enqueued: number; message?: string }>;
  runPreflight(workspaceDir: string, refreshCache?: boolean): Promise<PreflightSummary>;
  explainSlot(workspaceDir: string, slotId: string): Promise<ExplainPlanReport>;
  controlBatch(
    workspaceDir: string,
    action: 'pause' | 'resume' | 'cancel' | 'recover',
    opts?: { acknowledgeDiscard?: boolean; slotIds?: string[] },
  ): Promise<Record<string, unknown>>;
  exportAtelier(
    workspaceDir: string,
    opts: { includeStaged: boolean; dryRun: boolean; force: boolean; pruneOrphans: boolean },
  ): Promise<ExportReport>;
  gcAtelier(workspaceDir: string, dryRun?: boolean): Promise<GcReport>;
  subscribeEvents(handlers: StudioEventHandlers): Promise<(() => void) | null>;
}

export class TauriStudioClient implements StudioClient {
  readonly isDesktop = true;

  getInitialWorkspace() {
    return getInitialWorkspace();
  }

  pickFolder() {
    return pickAtelierFolder();
  }

  loadSnapshot(workspaceDir: string) {
    return loadStudioSnapshot(workspaceDir);
  }

  initWorkspace(
    dir: string,
    name: string,
    targetBotDir: string | null,
    preset: string,
    fromImage?: string | null,
  ) {
    return initWorkspace(dir, name, targetBotDir, preset, fromImage);
  }

  stagePick(workspaceDir: string, slotId: string, candidateId: string) {
    return stagePick(workspaceDir, slotId, candidateId);
  }

  lockPick(workspaceDir: string, slotId: string, candidateId: string) {
    return lockPick(workspaceDir, slotId, candidateId);
  }

  lockAllStaged(workspaceDir: string) {
    return lockAllStaged(workspaceDir);
  }

  unlockSlot(workspaceDir: string, slotId: string) {
    return unlockSlot(workspaceDir, slotId);
  }

  setSlotCrop(workspaceDir: string, slotId: string, crop: CropRect | null) {
    return setSlotCrop(workspaceDir, slotId, crop);
  }

  setCropBatch(workspaceDir: string, slotIds: string[], crop: CropRect | null) {
    return setCropBatch(workspaceDir, slotIds, crop);
  }

  rejectCandidate(workspaceDir: string, slotId: string, candidateId: string) {
    return rejectCandidate(workspaceDir, slotId, candidateId);
  }

  unrejectCandidate(workspaceDir: string, slotId: string, candidateId: string) {
    return unrejectCandidate(workspaceDir, slotId, candidateId);
  }

  listRejected(workspaceDir: string, slotId: string) {
    return listRejected(workspaceDir, slotId);
  }

  rerollSlot(workspaceDir: string, slotId: string, options: RerollOptions) {
    return rerollSlot(workspaceDir, slotId, options);
  }

  enqueueBatch(
    workspaceDir: string,
    options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number; maxImages?: number },
  ) {
    return enqueueBatch(workspaceDir, options);
  }

  refineBatch(
    workspaceDir: string,
    options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number; maxImages?: number },
  ) {
    return refineBatch(workspaceDir, options);
  }

  runPreflight(workspaceDir: string, refreshCache = true) {
    return loadPlanPreflight(workspaceDir, refreshCache);
  }

  explainSlot(workspaceDir: string, slotId: string) {
    return explainSlotPlan(workspaceDir, slotId);
  }

  controlBatch(
    workspaceDir: string,
    action: 'pause' | 'resume' | 'cancel' | 'recover',
    opts?: { acknowledgeDiscard?: boolean; slotIds?: string[] },
  ) {
    return controlBatch(workspaceDir, action, opts);
  }

  exportAtelier(
    workspaceDir: string,
    opts: { includeStaged: boolean; dryRun: boolean; force: boolean; pruneOrphans: boolean },
  ) {
    return exportAtelier(
      workspaceDir,
      opts.includeStaged,
      opts.dryRun,
      opts.force,
      opts.pruneOrphans,
    );
  }

  gcAtelier(workspaceDir: string, dryRun = false) {
    return gcAtelier(workspaceDir, dryRun);
  }

  async subscribeEvents(handlers: StudioEventHandlers): Promise<(() => void) | null> {
    const unsubs: Array<() => void> = [];
    if (handlers.onChanged) {
      const fn = await subscribeAtelierChanges(handlers.onChanged);
      if (fn) unsubs.push(fn);
    }
    if (handlers.onProgress) {
      const fn = await subscribeAtelierProgress(handlers.onProgress);
      if (fn) unsubs.push(fn);
    }
    if (handlers.onPreview) {
      const fn = await subscribeAtelierPreview(handlers.onPreview);
      if (fn) unsubs.push(fn);
    }
    if (handlers.onThumbsReady) {
      const fn = await subscribeAtelierThumbsReady(handlers.onThumbsReady);
      if (fn) unsubs.push(fn);
    }
    if (handlers.onJob) {
      const fn = await subscribeAtelierJob(handlers.onJob);
      if (fn) unsubs.push(fn);
    }
    if (unsubs.length === 0) return null;
    return () => {
      for (const fn of unsubs) {
        fn();
      }
    };
  }
}

export function createStudioClient(): StudioClient {
  return new TauriStudioClient();
}
