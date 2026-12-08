import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { type UnlistenFn, listen } from '@tauri-apps/api/event';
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

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export function resolveImageSrc(absPath: string | null | undefined): string | null {
  if (!absPath) return null;
  if (
    absPath.startsWith('data:') ||
    absPath.startsWith('http://') ||
    absPath.startsWith('https://')
  ) {
    return absPath;
  }
  if (isTauriRuntime()) {
    return convertFileSrc(absPath);
  }
  return absPath;
}

export function resolveThumbSrc(cand: StudioCandidateView | null | undefined): string | null {
  if (!cand) return null;
  return resolveImageSrc(cand.thumb_path ?? cand.abs_path);
}

export async function getInitialWorkspace(): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  return invoke<string | null>('get_initial_workspace_cmd');
}

export async function pickAtelierFolder(): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  return invoke<string | null>('pick_folder_cmd');
}

export async function subscribeAtelierChanges(
  onChanged: (payload: { workspaceDir: string; changedPaths: string[] }) => void,
): Promise<UnlistenFn | null> {
  if (!isTauriRuntime()) return null;
  return listen<{ workspaceDir: string; changedPaths: string[] }>('atelier:changed', (event) => {
    onChanged(event.payload);
  });
}

export async function subscribeAtelierProgress(
  onProgress: (payload: {
    workspaceDir: string;
    progress: LiveProgressInfo | null;
    slotId?: string | null;
  }) => void,
): Promise<UnlistenFn | null> {
  if (!isTauriRuntime()) return null;
  return listen<{
    workspaceDir: string;
    progress: LiveProgressInfo | null;
    slotId?: string | null;
  }>('atelier:progress', (event) => {
    onProgress(event.payload);
  });
}

export async function subscribeAtelierPreview(
  onPreview: (payload: { workspaceDir: string; preview: LivePreviewEvent }) => void,
): Promise<UnlistenFn | null> {
  if (!isTauriRuntime()) return null;
  return listen<{ workspaceDir: string; preview: LivePreviewEvent }>('atelier:preview', (event) => {
    onPreview(event.payload);
  });
}

export async function subscribeAtelierThumbsReady(
  onReady: (payload: { workspaceDir: string; thumbs: ThumbsReadyItem[] }) => void,
): Promise<UnlistenFn | null> {
  if (!isTauriRuntime()) return null;
  return listen<{ workspaceDir: string; thumbs: ThumbsReadyItem[] }>(
    'atelier:thumbs-ready',
    (event) => {
      onReady(event.payload);
    },
  );
}

export async function subscribeAtelierJob(
  onJob: (payload: { workspaceDir: string; job: Record<string, unknown> }) => void,
): Promise<UnlistenFn | null> {
  if (!isTauriRuntime()) return null;
  return listen<{ workspaceDir: string; job: Record<string, unknown> }>('atelier:job', (event) => {
    onJob(event.payload);
  });
}

async function rpc<T>(method: string, params?: Record<string, unknown>): Promise<T> {
  const request = params ? { method, params } : { method };
  return invoke<T>('rpc_dispatch', { request });
}

export async function loadStudioSnapshot(workspaceDir: string): Promise<StudioSnapshot> {
  return rpc<StudioSnapshot>('load_studio_snapshot', { workspace_dir: workspaceDir });
}

export async function loadPlanPreflight(
  workspaceDir: string,
  refreshCache = true,
): Promise<PreflightSummary> {
  return rpc<PreflightSummary>('load_plan', {
    workspace_dir: workspaceDir,
    preflight: true,
    refresh_cache: refreshCache,
  });
}

export async function explainSlotPlan(
  workspaceDir: string,
  slotId: string,
): Promise<ExplainPlanReport> {
  return rpc<ExplainPlanReport>('explain_plan', {
    workspace_dir: workspaceDir,
    slot_ids: [slotId],
    lint_tags: true,
  });
}

export async function initWorkspace(
  dir: string,
  name: string,
  targetBotDir: string | null,
  preset: string,
  fromImage?: string | null,
): Promise<{ workspace_dir: string; manifest_path: string }> {
  const trimmedImage = fromImage?.trim();
  return rpc<{ workspace_dir: string; manifest_path: string }>('init_workspace', {
    dir,
    name,
    target_bot_dir: targetBotDir,
    preset,
    ...(trimmedImage ? { from_image: trimmedImage } : {}),
  });
}

export async function stagePick(
  workspaceDir: string,
  slotId: string,
  candidateId: string,
): Promise<void> {
  await rpc('stage_pick', {
    workspace_dir: workspaceDir,
    slot_id: slotId,
    candidate_id: candidateId,
  });
}

export async function lockPick(
  workspaceDir: string,
  slotId: string,
  candidateId: string,
): Promise<void> {
  await rpc('lock_pick', {
    workspace_dir: workspaceDir,
    slot_id: slotId,
    candidate_id: candidateId,
  });
}

export async function lockAllStaged(
  workspaceDir: string,
): Promise<{ locked_count: number; promoted_waiting_jobs: number }> {
  return rpc<{ locked_count: number; promoted_waiting_jobs: number }>('lock_all_staged', {
    workspace_dir: workspaceDir,
  });
}

export async function unlockSlot(workspaceDir: string, slotId: string): Promise<void> {
  await rpc('unlock_slot', {
    workspace_dir: workspaceDir,
    slot_id: slotId,
  });
}

export async function setSlotCrop(
  workspaceDir: string,
  slotId: string,
  crop: CropRect | null,
): Promise<void> {
  await rpc('set_crop', {
    workspace_dir: workspaceDir,
    slot_id: slotId,
    crop,
  });
}

export async function setCropBatch(
  workspaceDir: string,
  slotIds: string[],
  crop: CropRect | null,
): Promise<{ updated_count: number }> {
  return rpc<{ updated_count: number }>('set_crop_batch', {
    workspace_dir: workspaceDir,
    slot_ids: slotIds,
    crop,
  });
}

export async function rejectCandidate(
  workspaceDir: string,
  slotId: string,
  candidateId: string,
): Promise<void> {
  await rpc('reject_candidate', {
    workspace_dir: workspaceDir,
    slot_id: slotId,
    candidate_id: candidateId,
  });
}

export async function unrejectCandidate(
  workspaceDir: string,
  slotId: string,
  candidateId: string,
): Promise<{ restored_count: number }> {
  return rpc<{ restored_count: number }>('unreject_candidate', {
    workspace_dir: workspaceDir,
    slot_id: slotId,
    candidate_id: candidateId,
  });
}

export async function listRejected(
  workspaceDir: string,
  slotId: string,
): Promise<StudioCandidateView[]> {
  return rpc<StudioCandidateView[]>('list_rejected', {
    workspace_dir: workspaceDir,
    slot_id: slotId,
  });
}

export async function rerollSlot(
  workspaceDir: string,
  slotId: string,
  options: RerollOptions,
): Promise<void> {
  await rpc('review', {
    workspace_dir: workspaceDir,
    action: 'reroll',
    slot_id: slotId,
    samples_per_slot: options.samplesPerSlot ?? 1,
    max_anlas: options.maxAnlas,
    ...(options.seed !== undefined && options.seed !== null ? { seed: options.seed } : {}),
    ...(options.paramsOverride ? { params_override: options.paramsOverride } : {}),
  });
}

export async function enqueueBatch(
  workspaceDir: string,
  options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number; maxImages?: number },
): Promise<{ enqueued: number; message?: string }> {
  return rpc<{ enqueued: number; message?: string }>('batch', {
    workspace_dir: workspaceDir,
    action: 'enqueue',
    ...(options.slotIds ? { slot_ids: options.slotIds } : {}),
    samples_per_slot: options.samplesPerSlot ?? 1,
    max_anlas: options.maxAnlas,
    ...(options.maxImages !== undefined ? { max_images: options.maxImages } : {}),
  });
}

export async function refineBatch(
  workspaceDir: string,
  options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number; maxImages?: number },
): Promise<{ enqueued: number; message?: string }> {
  return rpc<{ enqueued: number; message?: string }>('batch', {
    workspace_dir: workspaceDir,
    action: 'refine',
    ...(options.slotIds ? { slot_ids: options.slotIds } : {}),
    samples_per_slot: options.samplesPerSlot ?? 1,
    max_anlas: options.maxAnlas,
    ...(options.maxImages !== undefined ? { max_images: options.maxImages } : {}),
  });
}

export async function controlBatch(
  workspaceDir: string,
  action: 'pause' | 'resume' | 'cancel' | 'recover',
  opts?: { acknowledgeDiscard?: boolean; slotIds?: string[] },
): Promise<Record<string, unknown>> {
  return rpc<Record<string, unknown>>('batch', {
    workspace_dir: workspaceDir,
    action,
    ...(opts?.acknowledgeDiscard !== undefined
      ? { acknowledge_discard: opts.acknowledgeDiscard }
      : {}),
    ...(opts?.slotIds && opts.slotIds.length > 0 ? { slot_ids: opts.slotIds } : {}),
  });
}

export async function exportAtelier(
  workspaceDir: string,
  includeStaged: boolean,
  dryRun: boolean,
  force = false,
  pruneOrphans = false,
): Promise<ExportReport> {
  return rpc<ExportReport>('export', {
    workspace_dir: workspaceDir,
    include_staged: includeStaged,
    dry_run: dryRun,
    force,
    prune_orphans: pruneOrphans,
  });
}

export async function gcAtelier(workspaceDir: string, dryRun = false): Promise<GcReport> {
  return rpc<GcReport>('gc', {
    workspace_dir: workspaceDir,
    dry_run: dryRun,
  });
}
