// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
} from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { StudioClient, StudioEventHandlers } from '../client';
import { useAtelierSession } from '../hooks/useAtelierSession';
import type { ExportReport, PreflightSummary, StudioSnapshot } from '../types';
import { makeCandidate, makeSlot, makeSnapshot } from './fixtures';

afterEach(() => {
  cleanup();
});

function createMockClient(
  snapshotsByDir: Record<string, StudioSnapshot>,
  initialWorkspace: string | null = null,
) {
  let handlers: StudioEventHandlers = {};
  const client: StudioClient = {
    isDesktop: false,
    getInitialWorkspace: vi.fn(async () => initialWorkspace),
    pickFolder: vi.fn(async () => null),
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
    lockAllStaged: vi.fn(async () => ({ locked_count: 0, promoted_waiting_jobs: 0 })),
    unlockSlot: vi.fn(async () => {}),
    setSlotCrop: vi.fn(async () => {}),
    setCropBatch: vi.fn(async () => ({ updated_count: 1 })),
    rejectCandidate: vi.fn(async () => {}),
    unrejectCandidate: vi.fn(async () => ({ restored_count: 1 })),
    listRejected: vi.fn(async () => []),
    rerollSlot: vi.fn<StudioClient['rerollSlot']>(),
    enqueueBatch: vi.fn<StudioClient['enqueueBatch']>(),
    refineBatch: vi.fn<StudioClient['refineBatch']>(),
    runPreflight: vi.fn<StudioClient['runPreflight']>(),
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

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((ok, fail) => {
    resolve = ok;
    reject = fail;
  });
  return { promise, resolve, reject };
}

async function openSession() {
  const slot = makeSlot('hero', {
    selection: { state: 'staged', candidate_id: 'c1' },
    candidates: [makeCandidate('c1', '#1'), makeCandidate('c2', '#2')],
  });
  const alpha = makeSnapshot('alpha', 'A', [slot]);
  const beta = makeSnapshot('beta', 'B', [makeSlot('hero')]);
  const { client, getHandlers } = createMockClient({ alpha, beta });
  const { result } = renderHook(() => useAtelierSession({ client }));
  await act(async () => {
    await result.current.refreshWorkspace('alpha');
  });
  return { client, getHandlers, result, slot, alpha, beta };
}

describe('Studio session writes and snapshots', () => {
  it('does not switch back to the initial or newly created folder after another explicit open', async () => {
    const { client } = createMockClient({ beta: makeSnapshot('beta', 'B', []) });
    const initial = deferred<string>();
    const create = deferred<Awaited<ReturnType<StudioClient['initWorkspace']>>>();
    vi.mocked(client.getInitialWorkspace).mockReturnValueOnce(initial.promise);
    vi.mocked(client.initWorkspace).mockReturnValueOnce(create.promise);
    const { result } = renderHook(() => useAtelierSession({ client }));
    await act(async () => {
      void result.current.createWorkspace('alpha', 'A', null, 'nai-v5');
      initial.resolve('other');
    });
    expect(result.current.loading).toBe(true);
    await act(async () => {
      await result.current.refreshWorkspace('beta');
      create.resolve({ workspace_dir: 'alpha', manifest_path: 'alpha/uibeni.yaml' });
    });
    expect(client.loadSnapshot).toHaveBeenCalledTimes(1);
    expect(result.current.workspaceDir).toBe('beta');
    expect(result.current.toasts).toHaveLength(0);
    expect(result.current.loading).toBe(false);
    expect(result.current.errorMessage).toBeNull();
  });

  it('keeps failed saves visible across refreshes and never claims a pending lock was saved', async () => {
    const { result, client, slot, getHandlers } = await openSession();
    const write = deferred<void>();
    vi.mocked(client.lockPick).mockReturnValueOnce(write.promise);
    let saved: Promise<boolean> | undefined;
    act(() => {
      saved = result.current.lockSlotCandidate(slot, 'c1');
    });
    expect(result.current.snapshot?.locked_slots).toBe(0);
    expect(result.current.toasts).toHaveLength(0);
    await act(async () => {
      write.reject(new Error('lock rejected'));
      expect(await saved).toBe(false);
    });
    await act(async () => getHandlers().onChanged?.({ workspaceDir: 'alpha', changedPaths: [] }));
    expect(result.current.snapshot?.slots[0].selection).toEqual(slot.selection);
    expect(result.current.errorMessage).toContain('lock rejected');
    expect(result.current.toasts.some((toast) => toast.tone === 'ok')).toBe(false);
    vi.mocked(client.stagePick).mockRejectedValueOnce(new Error('stage rejected'));
    await act(async () => {
      await result.current.stageSlotCandidate(slot, 'c2');
    });
    expect(result.current.errorMessage).toContain('stage rejected');
    expect(result.current.snapshot?.slots[0].selection).toEqual(slot.selection);
    vi.mocked(client.setSlotCrop).mockRejectedValueOnce(new Error('crop rejected'));
    await act(async () => {
      expect(await result.current.saveCrop(slot, { x: 0, y: 0, w: 1, h: 0.5 })).toBe(false);
    });
    expect(result.current.errorMessage).toContain('crop rejected');
    expect(result.current.snapshot?.slots[0].crop).toBeNull();
    expect(result.current.toasts).toHaveLength(0);
  });

  it('isolates delayed errors, success callbacks, preflight, and undo actions from new workspaces', async () => {
    const { result, client, slot } = await openSession();
    await act(async () => {
      await result.current.rejectCandidate(slot, 'c2');
    });
    const undo = result.current.toasts[0].onAction;
    expect(undo).toBeDefined();
    const write = deferred<void>();
    const check = deferred<PreflightSummary>();
    vi.mocked(client.lockPick).mockReturnValueOnce(write.promise);
    vi.mocked(client.runPreflight).mockReturnValueOnce(check.promise);
    await act(async () => {
      void result.current.lockSlotCandidate(slot, 'c1');
      void result.current.runPreflight();
    });
    await act(async () => {
      await result.current.refreshWorkspace('beta');
    });
    expect(result.current.toasts).toHaveLength(0);
    expect(result.current.preflightLoading).toBe(false);
    await act(async () => {
      undo?.();
      write.reject(new Error('old lock failed'));
      check.resolve({ total_slots: 1, estimated_anlas_total: 0, preflight_issues: [] });
    });
    expect(client.unrejectCandidate).not.toHaveBeenCalled();
    expect(result.current.snapshot?.workspace_dir).toBe('beta');
    expect(result.current.preflightSummary).toBeNull();
    expect(result.current.errorMessage).toBeNull();

    const exportResult = deferred<ExportReport>();
    vi.mocked(client.exportAtelier).mockReturnValueOnce(exportResult.promise);
    await act(async () => {
      void result.current.runExport(false, false, false, false);
    });
    await act(async () => {
      await result.current.refreshWorkspace('alpha');
    });
    await act(async () => {
      await result.current.refreshWorkspace('beta');
      exportResult.resolve({ exported_count: 1 } as ExportReport);
    });
    expect(result.current.busy).toBe(false);
    expect(result.current.exportReport).toBeNull();
    expect(result.current.toasts).toHaveLength(0);
  });

  it('coalesces background reads, preserves drafts and discards a snapshot taken before save', async () => {
    const { result, client, slot, alpha, getHandlers } = await openSession();
    const first = deferred<StudioSnapshot>();
    const next = deferred<StudioSnapshot>();
    const load = vi
      .mocked(client.loadSnapshot)
      .mockClear()
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(next.promise);
    await act(async () => {
      void result.current.refreshWorkspace('alpha');
      for (let i = 0; i < 6; i++)
        getHandlers().onChanged?.({ workspaceDir: 'alpha', changedPaths: [] });
    });
    expect(load).toHaveBeenCalledTimes(1);
    await act(async () => {
      await result.current.lockSlotCandidate(slot, 'c1');
    });
    await act(async () => first.resolve(alpha));
    expect(load).toHaveBeenCalledTimes(2);
    expect(result.current.snapshot?.locked_slots).toBe(1);
    const latest = makeSnapshot('alpha', 'A', [
      { ...slot, selection: { state: 'locked', candidate_id: 'c1' } },
    ]);
    latest.studio_rev = 2;
    await act(async () => next.resolve(latest));
    expect(result.current.snapshot?.studio_rev).toBe(2);
    expect(result.current.loading).toBe(false);
    act(() => result.current.setWorkspaceDir('draft'));
    await act(async () => getHandlers().onChanged?.({ workspaceDir: 'alpha', changedPaths: [] }));
    expect(load).toHaveBeenCalledTimes(3);
    expect(result.current.workspaceDir).toBe('draft');
  });

  it('keeps progress out of the board snapshot and ignores an old view during navigation', async () => {
    const { result, client, getHandlers, beta, slot } = await openSession();
    const snapshot = result.current.snapshot;
    act(() =>
      getHandlers().onProgress?.({
        workspaceDir: 'alpha',
        progress: {
          job_id: 'j1',
          slot_id: 'hero',
          backend: 'novelai',
          node: null,
          step: 1,
          max_steps: 2,
          updated_at: 1,
        },
      }),
    );
    expect(result.current.snapshot).toBe(snapshot);
    expect(result.current.liveProgressBySlot.hero.step).toBe(1);
    act(() =>
      getHandlers().onJob?.({
        workspaceDir: 'alpha',
        job: { job_id: 'older', slot_id: 'hero', status: 'completed' },
      }),
    );
    expect(result.current.liveProgressBySlot.hero.step).toBe(1);
    act(() =>
      getHandlers().onJob?.({
        workspaceDir: 'alpha',
        job: { slot_id: 'hero', status: 'completed' },
      }),
    );
    expect(result.current.liveProgressBySlot).toEqual({});
    const load = deferred<StudioSnapshot>();
    vi.mocked(client.loadSnapshot).mockReturnValueOnce(load.promise);
    await act(async () => {
      const write = result.current.lockSlotCandidate(slot, 'c1');
      void result.current.refreshWorkspace('beta');
      getHandlers().onChanged?.({ workspaceDir: 'alpha', changedPaths: [] });
      await write;
      load.resolve(beta);
    });
    expect(result.current.snapshot?.workspace_dir).toBe('beta');
    expect(result.current.loading).toBe(false);
  });

  it('sends rapid edits in order and stops pending edits when switching workspaces', async () => {
    const { result, client, slot } = await openSession();
    const first = deferred<void>();
    const second = deferred<void>();
    vi.mocked(client.stagePick).mockReturnValueOnce(first.promise);
    vi.mocked(client.lockPick).mockReturnValueOnce(second.promise);
    await act(async () => {
      void result.current.stageSlotCandidate(slot, 'c2');
      void result.current.lockSlotCandidate(slot, 'c2');
      void result.current.unlockSlot(slot);
    });
    expect(client.lockPick).not.toHaveBeenCalled();
    await act(async () => first.resolve());
    expect(client.lockPick).toHaveBeenCalledWith('alpha', 'hero', 'c2');
    expect(result.current.busy).toBe(true);
    await act(async () => {
      await result.current.refreshWorkspace('beta');
      second.resolve();
    });
    expect(client.unlockSlot).not.toHaveBeenCalled();
    expect(result.current.toasts).toHaveLength(0);
    expect(result.current.busy).toBe(false);
    expect(result.current.snapshot?.workspace_dir).toBe('beta');
  });

  it('keeps the rejected edit visible if the next edit was submitted before the error', async () => {
    const { client, result, slot } = await openSession();
    const first = deferred<void>();
    vi.mocked(client.stagePick).mockReturnValueOnce(first.promise);
    await act(async () => {
      const stage = result.current.stageSlotCandidate(slot, 'c2');
      const lock = result.current.lockSlotCandidate(slot, 'c1');
      first.reject(new Error('stage rejected'));
      expect(await stage).toBe(false);
      expect(await lock).toBe(true);
    });
    expect(result.current.errorMessage).toContain('stage rejected');
    expect(result.current.toasts).toHaveLength(1);
    expect(result.current.toasts[0].message).toContain('잠금');
  });

  it('useAtelierSession resets maxAnlas on workspace switch, isolates multi-lane progress, and rejects non-winner on locked slot', async () => {
    const snapA = makeSnapshot('C:/atelier/alpha', 'Alpha', [
      makeSlot('Char_Home_Default', {
        axis_values: { emotion: 'Default', outfit: 'Home' },
        is_anchor: true,
        active_job_status: 'running',
        selection: { state: 'locked', candidate_id: 'c1' },
        candidates: [makeCandidate('c1', '#1'), makeCandidate('c2', '#2')],
      }),
      makeSlot('Char_Home_Smile', {
        axis_values: { emotion: 'Smile', outfit: 'Home' },
        active_job_status: 'running',
      }),
    ]);
    const snapB = makeSnapshot('C:/atelier/beta', 'Beta', [
      makeSlot('Beta_Slot', {
        axis_values: { emotion: 'Default', outfit: 'Home' },
      }),
    ]);

    const { client, getHandlers } = createMockClient(
      {
        'C:/atelier/alpha': snapA,
        'C:/atelier/beta': snapB,
      },
      'C:/atelier/alpha',
    );
    const onSwitched = vi.fn();

    function SessionHarness() {
      const s = useAtelierSession({ client, onWorkspaceSwitched: onSwitched });
      const lockedSlot = s.snapshot?.slots[0];
      return (
        <div>
          <span data-testid="ws-name">{s.snapshot?.workspace_name ?? 'none'}</span>
          <span data-testid="max-anlas">{s.maxAnlas}</span>
          <span data-testid="progress-keys">
            {Object.keys(s.liveProgressBySlot).sort().join(',')}
          </span>
          <span data-testid="error-msg">{s.errorMessage ?? ''}</span>
          <button type="button" onClick={() => s.setMaxAnlas(50)}>
            raise-anlas
          </button>
          <button type="button" onClick={() => void s.refreshWorkspace('C:/atelier/beta')}>
            switch-beta
          </button>
          <button
            type="button"
            onClick={() => lockedSlot && void s.rejectCandidate(lockedSlot, 'c2')}
          >
            reject-non-winner
          </button>
          <button
            type="button"
            onClick={() => lockedSlot && void s.rejectCandidate(lockedSlot, 'c1')}
          >
            reject-winner
          </button>
        </div>
      );
    }

    render(<SessionHarness />);
    await waitFor(() => {
      expect(screen.getByTestId('ws-name').textContent).toBe('Alpha');
    });

    fireEvent.click(screen.getByText('raise-anlas'));
    expect(screen.getByTestId('max-anlas').textContent).toBe('50');

    fireEvent.click(screen.getByText('reject-winner'));
    expect(client.rejectCandidate).not.toHaveBeenCalled();
    expect(screen.getByTestId('error-msg').textContent).toContain('잠금');

    fireEvent.click(screen.getByText('reject-non-winner'));
    await waitFor(() => {
      expect(client.rejectCandidate).toHaveBeenCalledWith(
        'C:/atelier/alpha',
        'Char_Home_Default',
        'c2',
      );
    });

    act(() => {
      const h = getHandlers();
      h.onProgress?.({
        workspaceDir: 'C:/atelier/alpha',
        progress: {
          job_id: 'j1',
          slot_id: 'Char_Home_Default',
          backend: 'novelai',
          node: 'generate',
          step: 1,
          max_steps: 2,
          updated_at: Date.now(),
        },
      });
      h.onProgress?.({
        workspaceDir: 'C:/atelier/alpha',
        progress: {
          job_id: 'j2',
          slot_id: 'Char_Home_Smile',
          backend: 'comfyui',
          node: 'KSampler',
          step: 7,
          max_steps: 20,
          updated_at: Date.now(),
        },
      });
    });
    expect(screen.getByTestId('progress-keys').textContent).toBe(
      'Char_Home_Default,Char_Home_Smile',
    );

    act(() => {
      getHandlers().onProgress?.({
        workspaceDir: 'C:/atelier/alpha',
        progress: null,
        slotId: 'Char_Home_Default',
      });
    });
    expect(screen.getByTestId('progress-keys').textContent).toBe('Char_Home_Smile');

    fireEvent.click(screen.getByText('switch-beta'));
    await waitFor(() => {
      expect(screen.getByTestId('ws-name').textContent).toBe('Beta');
    });
    expect(onSwitched).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId('max-anlas').textContent).toBe('0');
    expect(screen.getByTestId('progress-keys').textContent).toBe('');
  });
});
