import {
  invokeTauri,
  isTauriRuntime,
  resolveImageSrc,
  resolveThumbSrc,
  rpc,
  subscribeTauriEvent,
} from './api';
import type {
  CropRect,
  DoctorReport,
  EnvStatusReport,
  ExplainPlanReport,
  ExportReport,
  GcReport,
  IngestCandidateOptions,
  IngestReport,
  PreflightSummary,
  RerollOptions,
  StudioCandidateView,
  StudioExportOptions,
  StudioSnapshot,
  ThumbsReadyItem,
} from './types';

export { isTauriRuntime, resolveImageSrc, resolveThumbSrc };

export interface StudioEventHandlers {
  onChanged?: (payload: { workspaceDir: string; changedPaths: string[] }) => void;
  onThumbsReady?: (payload: { workspaceDir: string; thumbs: ThumbsReadyItem[] }) => void;
}

interface BatchLockResult {
  locked_count: number;
  promoted_waiting_jobs: number;
}

interface BatchUnstageResult {
  unstaged_count: number;
}

interface BatchUnlockResult {
  unlocked_count: number;
}

export interface StudioClient {
  readonly isDesktop: boolean;
  getInitialWorkspace(): Promise<string | null>;
  pickFolder(): Promise<string | null>;
  pickImageFile(): Promise<string | null>;
  loadSnapshot(workspaceDir: string): Promise<StudioSnapshot>;
  initWorkspace(
    dir: string,
    name: string,
    targetBotDir: string | null,
    preset: string,
  ): Promise<{ workspace_dir: string; manifest_path: string }>;
  stagePick(workspaceDir: string, slotId: string, candidateId: string): Promise<void>;
  lockPick(workspaceDir: string, slotId: string, candidateId: string): Promise<void>;
  lockSelectedStaged(workspaceDir: string, locks: Record<string, string>): Promise<BatchLockResult>;
  lockAllStaged(workspaceDir: string): Promise<BatchLockResult>;
  unlockSlot(workspaceDir: string, slotId: string): Promise<void>;
  unlockSlots(workspaceDir: string, slotIds: string[]): Promise<BatchUnlockResult>;
  unstageSlot(workspaceDir: string, slotId: string): Promise<void>;
  unstageSlots(workspaceDir: string, slotIds: string[]): Promise<BatchUnstageResult>;
  ingestCandidate(
    workspaceDir: string,
    slotId: string,
    options: IngestCandidateOptions,
  ): Promise<IngestReport>;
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
  runDoctor(workspaceDir: string): Promise<DoctorReport>;
  checkEnvStatus(): Promise<EnvStatusReport>;
  explainSlot(workspaceDir: string, slotId: string): Promise<ExplainPlanReport>;
  controlBatch(
    workspaceDir: string,
    action: 'pause' | 'resume' | 'cancel' | 'recover',
    opts?: { acknowledgeDiscard?: boolean; slotIds?: string[] },
  ): Promise<Record<string, unknown>>;
  exportAtelier(workspaceDir: string, opts: StudioExportOptions): Promise<ExportReport>;
  gcAtelier(workspaceDir: string, dryRun?: boolean): Promise<GcReport>;
  subscribeEvents(handlers: StudioEventHandlers): Promise<(() => void) | null>;
}

export class TauriStudioClient implements StudioClient {
  readonly isDesktop = true;

  async getInitialWorkspace(): Promise<string | null> {
    if (!isTauriRuntime()) return null;
    return invokeTauri<string | null>('get_initial_workspace_cmd');
  }

  async pickFolder(): Promise<string | null> {
    if (!isTauriRuntime()) return null;
    return invokeTauri<string | null>('pick_folder_cmd');
  }

  async pickImageFile(): Promise<string | null> {
    if (!isTauriRuntime()) return null;
    return invokeTauri<string | null>('pick_image_file_cmd');
  }

  loadSnapshot(workspaceDir: string): Promise<StudioSnapshot> {
    return rpc<StudioSnapshot>('load_studio_snapshot', { workspace_dir: workspaceDir });
  }

  initWorkspace(dir: string, name: string, targetBotDir: string | null, preset: string) {
    return rpc<{ workspace_dir: string; manifest_path: string }>('plan', {
      action: 'init',
      workspace_dir: dir,
      name,
      ...(targetBotDir ? { target_dir: targetBotDir } : {}),
      preset,
    });
  }

  async stagePick(workspaceDir: string, slotId: string, candidateId: string): Promise<void> {
    await rpc('review', {
      action: 'stage_pick',
      workspace_dir: workspaceDir,
      slot_id: slotId,
      candidate_id: candidateId,
      require_unlocked: true,
    });
  }

  async lockPick(workspaceDir: string, slotId: string, candidateId: string): Promise<void> {
    await rpc('review', {
      action: 'lock',
      workspace_dir: workspaceDir,
      slot_id: slotId,
      candidate_id: candidateId,
    });
  }

  lockSelectedStaged(workspaceDir: string, locks: Record<string, string>) {
    return rpc<BatchLockResult>('review', {
      action: 'lock',
      workspace_dir: workspaceDir,
      locks,
      require_staged: true,
    });
  }

  lockAllStaged(workspaceDir: string) {
    return rpc<BatchLockResult>('review', {
      action: 'lock',
      workspace_dir: workspaceDir,
      all_staged: true,
      require_staged: true,
    });
  }

  async unlockSlot(workspaceDir: string, slotId: string): Promise<void> {
    await rpc('review', {
      action: 'unlock',
      workspace_dir: workspaceDir,
      slot_id: slotId,
    });
  }

  unlockSlots(workspaceDir: string, slotIds: string[]) {
    return rpc<BatchUnlockResult>('review', {
      action: 'unlock',
      workspace_dir: workspaceDir,
      slot_ids: slotIds,
    });
  }

  async unstageSlot(workspaceDir: string, slotId: string): Promise<void> {
    await rpc('review', {
      action: 'unstage',
      workspace_dir: workspaceDir,
      slot_id: slotId,
      require_unlocked: true,
    });
  }

  unstageSlots(workspaceDir: string, slotIds: string[]) {
    return rpc<BatchUnstageResult>('review', {
      action: 'unstage',
      workspace_dir: workspaceDir,
      slot_ids: slotIds,
      require_unlocked: true,
    });
  }

  ingestCandidate(workspaceDir: string, slotId: string, options: IngestCandidateOptions) {
    return rpc<IngestReport>('review', {
      action: 'ingest',
      workspace_dir: workspaceDir,
      slot_id: slotId,
      image_path: options.imagePath,
      ...(options.parentCandidateId ? { parent_candidate_id: options.parentCandidateId } : {}),
      ...(options.canvasFit ? { canvas_fit: options.canvasFit } : {}),
      ...(options.backend ? { backend: options.backend } : {}),
      ...(options.autoStage !== undefined ? { auto_stage: options.autoStage } : {}),
      ...(options.autoLock !== undefined ? { auto_lock: options.autoLock } : {}),
    });
  }

  async setSlotCrop(workspaceDir: string, slotId: string, crop: CropRect | null): Promise<void> {
    await rpc('review', {
      action: 'decide',
      workspace_dir: workspaceDir,
      crops: { [slotId]: crop },
    });
  }

  async setCropBatch(
    workspaceDir: string,
    slotIds: string[],
    crop: CropRect | null,
  ): Promise<{ updated_count: number }> {
    const res = await rpc<{ cropped_count: number }>('review', {
      action: 'decide',
      workspace_dir: workspaceDir,
      crops: Object.fromEntries(slotIds.map((id) => [id, crop])),
    });
    return { updated_count: res.cropped_count };
  }

  async rejectCandidate(workspaceDir: string, slotId: string, candidateId: string): Promise<void> {
    await rpc('review', {
      action: 'reject',
      workspace_dir: workspaceDir,
      slot_id: slotId,
      candidate_id: candidateId,
    });
  }

  unrejectCandidate(workspaceDir: string, slotId: string, candidateId: string) {
    return rpc<{ restored_count: number }>('review', {
      action: 'unreject',
      workspace_dir: workspaceDir,
      slot_id: slotId,
      candidate_id: candidateId,
    });
  }

  listRejected(workspaceDir: string, slotId: string) {
    return rpc<StudioCandidateView[]>('list_rejected', {
      workspace_dir: workspaceDir,
      slot_id: slotId,
    });
  }

  async rerollSlot(workspaceDir: string, slotId: string, options: RerollOptions): Promise<void> {
    await rpc('review', {
      action: 'reroll',
      workspace_dir: workspaceDir,
      slot_id: slotId,
      samples_per_slot: options.samplesPerSlot ?? 1,
      max_anlas: options.maxAnlas,
      ...(options.seed !== undefined && options.seed !== null ? { seed: options.seed } : {}),
      ...(options.paramsOverride ? { params_override: options.paramsOverride } : {}),
    });
  }

  enqueueBatch(
    workspaceDir: string,
    options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number; maxImages?: number },
  ) {
    return rpc<{ enqueued: number; message?: string }>('batch', {
      action: 'enqueue',
      workspace_dir: workspaceDir,
      ...(options.slotIds ? { slot_ids: options.slotIds } : {}),
      samples_per_slot: options.samplesPerSlot ?? 1,
      max_anlas: options.maxAnlas,
      ...(options.maxImages !== undefined ? { max_images: options.maxImages } : {}),
    });
  }

  refineBatch(
    workspaceDir: string,
    options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number; maxImages?: number },
  ) {
    return rpc<{ enqueued: number; message?: string }>('batch', {
      action: 'refine',
      workspace_dir: workspaceDir,
      ...(options.slotIds ? { slot_ids: options.slotIds } : {}),
      samples_per_slot: options.samplesPerSlot ?? 1,
      max_anlas: options.maxAnlas,
      ...(options.maxImages !== undefined ? { max_images: options.maxImages } : {}),
    });
  }

  runPreflight(workspaceDir: string, refreshCache = true) {
    return rpc<PreflightSummary>('plan', {
      action: 'plan',
      workspace_dir: workspaceDir,
      preflight: true,
      refresh_cache: refreshCache,
    });
  }

  runDoctor(workspaceDir: string) {
    return rpc<DoctorReport>('plan', {
      action: 'doctor',
      workspace_dir: workspaceDir,
    });
  }

  checkEnvStatus() {
    return rpc<EnvStatusReport>('env', {
      action: 'status',
    });
  }

  explainSlot(workspaceDir: string, slotId: string) {
    return rpc<ExplainPlanReport>('plan', {
      action: 'explain',
      workspace_dir: workspaceDir,
      slot_ids: [slotId],
      lint_tags: true,
    });
  }

  controlBatch(
    workspaceDir: string,
    action: 'pause' | 'resume' | 'cancel' | 'recover',
    opts?: { acknowledgeDiscard?: boolean; slotIds?: string[] },
  ) {
    return rpc<Record<string, unknown>>('batch', {
      action,
      workspace_dir: workspaceDir,
      ...(opts?.acknowledgeDiscard !== undefined
        ? { acknowledge_discard: opts.acknowledgeDiscard }
        : {}),
      ...(opts?.slotIds && opts.slotIds.length > 0 ? { slot_ids: opts.slotIds } : {}),
    });
  }

  exportAtelier(workspaceDir: string, opts: StudioExportOptions) {
    const target = opts.target?.trim() || undefined;
    const targetDir = opts.targetDir?.trim() || undefined;
    return rpc<ExportReport>('export', {
      workspace_dir: workspaceDir,
      include_staged: opts.includeStaged,
      dry_run: opts.dryRun,
      force: opts.force,
      prune_orphans: opts.pruneOrphans,
      ...(opts.overwriteExternal ? { overwrite_external: true } : {}),
      ...(target ? { target } : {}),
      ...(targetDir ? { target_dir: targetDir } : {}),
    });
  }

  gcAtelier(workspaceDir: string, dryRun = false) {
    return rpc<GcReport>('review', {
      action: 'gc',
      workspace_dir: workspaceDir,
      dry_run: dryRun,
    });
  }

  async subscribeEvents(handlers: StudioEventHandlers): Promise<(() => void) | null> {
    const unsubs: Array<() => void> = [];
    if (handlers.onChanged) {
      const fn = await subscribeTauriEvent('atelier:changed', handlers.onChanged);
      if (fn) unsubs.push(fn);
    }
    if (handlers.onThumbsReady) {
      const fn = await subscribeTauriEvent('atelier:thumbs-ready', handlers.onThumbsReady);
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
