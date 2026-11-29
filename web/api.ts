import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { type UnlistenFn, listen } from '@tauri-apps/api/event';
import type { CropRect, ExportReport, StudioCandidateView, StudioSnapshot } from './types';

export interface GcReport {
  dry_run: boolean;
  removed_rejected_files: number;
  removed_orphan_thumbs: number;
  removed_temp_sheets: number;
  freed_bytes: number;
}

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

async function rpc<T>(method: string, params?: Record<string, unknown>): Promise<T> {
  const request = params ? { method, params } : { method };
  return invoke<T>('rpc_dispatch', { request });
}

export async function loadStudioSnapshot(workspaceDir: string): Promise<StudioSnapshot> {
  return rpc<StudioSnapshot>('load_studio_snapshot', { workspace_dir: workspaceDir });
}

export async function initWorkspace(
  dir: string,
  name: string,
  targetBotDir: string | null,
  preset: string,
): Promise<{ workspace_dir: string; manifest_path: string }> {
  return rpc<{ workspace_dir: string; manifest_path: string }>('init_workspace', {
    dir,
    name,
    target_bot_dir: targetBotDir,
    preset,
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
  await rpc('review', {
    workspace_dir: workspaceDir,
    action: 'reject',
    slot_id: slotId,
    candidate_id: candidateId,
  });
}

export async function rerollSlot(
  workspaceDir: string,
  slotId: string,
  samplesPerSlot: number,
  maxAnlas: number,
): Promise<void> {
  await rpc('review', {
    workspace_dir: workspaceDir,
    action: 'reroll',
    slot_id: slotId,
    samples_per_slot: samplesPerSlot,
    max_anlas: maxAnlas,
  });
}

export async function controlBatch(
  workspaceDir: string,
  action: 'pause' | 'resume' | 'cancel' | 'recover',
  acknowledgeDiscard?: boolean,
): Promise<Record<string, unknown>> {
  return rpc<Record<string, unknown>>('batch', {
    workspace_dir: workspaceDir,
    action,
    ...(acknowledgeDiscard !== undefined ? { acknowledge_discard: acknowledgeDiscard } : {}),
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
