import { vi } from 'vitest';
import type { StudioClient, StudioEventHandlers } from '../client';
import type { StudioSnapshot } from '../types';

export function createMockClient(
  snapshotsByDir: Record<string, StudioSnapshot>,
  initialWorkspace: string | null = null,
) {
  let handlers: StudioEventHandlers = {};
  const client: StudioClient = {
    isDesktop: false,
    getInitialWorkspace: vi.fn(async () => initialWorkspace),
    pickFolder: vi.fn(async () => null),
    pickImageFile: vi.fn(async () => null),
    loadSnapshot: vi.fn(async (dir: string) => {
      const snap = snapshotsByDir[dir];
      if (!snap) throw new Error(`unknown workspace: ${dir}`);
      return snap;
    }),
    initWorkspace: vi.fn(async (dir: string) => ({
      workspace_dir: dir,
      manifest_path: `${dir}/uibeni.yaml`,
    })),
    stagePick: vi.fn(async () => {}),
    lockPick: vi.fn(async () => {}),
    lockSelectedStaged: vi.fn(async (_dir: string, locks: Record<string, string>) => ({
      locked_count: Object.keys(locks).length,
      promoted_waiting_jobs: 0,
    })),
    lockAllStaged: vi.fn(async () => ({ locked_count: 0, promoted_waiting_jobs: 0 })),
    unlockSlot: vi.fn(async () => {}),
    unlockSlots: vi.fn(async (_dir: string, slotIds: string[]) => ({
      unlocked_count: slotIds.length,
    })),
    unstageSlot: vi.fn(async () => {}),
    unstageSlots: vi.fn(async (_dir: string, slotIds: string[]) => ({
      unstaged_count: slotIds.length,
    })),
    ingestCandidate: vi.fn(async (_dir: string, slotId: string) => ({
      ingested_count: 1,
      promoted_waiting_jobs: 0,
      worker_started: false,
      items: [
        {
          slot_id: slotId,
          candidate_id: 'cand_ingested',
          width: 832,
          height: 1216,
          staged: false,
          locked: false,
        },
      ],
    })),
    setSlotCrop: vi.fn(async () => {}),
    setCropBatch: vi.fn(async () => ({ updated_count: 1 })),
    rejectCandidate: vi.fn(async () => {}),
    unrejectCandidate: vi.fn(async () => ({ restored_count: 1 })),
    listRejected: vi.fn(async () => []),
    rerollSlot: vi.fn<StudioClient['rerollSlot']>(),
    enqueueBatch: vi.fn<StudioClient['enqueueBatch']>(),
    refineBatch: vi.fn<StudioClient['refineBatch']>(),
    runPreflight: vi.fn<StudioClient['runPreflight']>(),
    runDoctor: vi.fn(async () => ({
      slots: 0,
      candidates: 0,
      selections: 0,
      verified_outputs: 0,
      unverified_outputs: 0,
      unscoped_ledger_entries: 0,
      unregistered_originals: [],
      errors: [],
      warnings: [],
    })),
    checkEnvStatus: vi.fn(async () => ({
      novelai: { configured: false, source: 'none', reachable: false },
      comfyui: { url: 'http://127.0.0.1:8188', reachable: false },
    })),
    explainSlot: vi.fn<StudioClient['explainSlot']>(),
    controlBatch: vi.fn(async () => ({ cancelled_pending: 0, cancelled_running: 0 })),
    exportAtelier: vi.fn<StudioClient['exportAtelier']>(),
    gcAtelier: vi.fn<StudioClient['gcAtelier']>(),
    subscribeEvents: vi.fn(async (h: StudioEventHandlers) => {
      handlers = h;
      return () => {
        handlers = {};
      };
    }),
  };

  return {
    client,
    getHandlers: () => handlers,
  };
}

export function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((ok, fail) => {
    resolve = ok;
    reject = fail;
  });
  return { promise, resolve, reject };
}
