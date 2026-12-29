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
import * as api from '../api';
import { type StudioClient, TauriStudioClient } from '../client';
import { useAtelierSession } from '../hooks/useAtelierSession';
import type { ExportReport, PreflightSummary, StudioSnapshot } from '../types';
import { makeCandidate, makeSlot, makeSnapshot } from './fixtures';
import { createMockClient, deferred } from './mockClient';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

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
  it('sends the staged IDs in a single guarded review.lock request without any crop fields', async () => {
    const rpc = vi
      .spyOn(api, 'rpc')
      .mockResolvedValue({ locked_count: 2, promoted_waiting_jobs: 0 });
    const locks = { Hero: 'hero-B', Other: 'other-C' };
    await new TauriStudioClient().lockSelectedStaged('alpha', locks);
    expect(rpc).toHaveBeenCalledExactlyOnceWith('review', {
      workspace_dir: 'alpha',
      action: 'lock',
      require_staged: true,
      locks,
    });
  });

  it('sends batch unlock, ingest, doctor, env status, and extended export options over canonical RPC', async () => {
    const rpc = vi.spyOn(api, 'rpc').mockResolvedValue({});
    const client = new TauriStudioClient();
    await client.unlockSlots('alpha', ['hero', 'side']);
    await client.ingestCandidate('alpha', 'hero', {
      imagePath: 'C:/edits/hero.png',
      parentCandidateId: 'c1',
      canvasFit: 'contain',
      backend: 'external',
      autoStage: true,
    });
    await client.runDoctor('alpha');
    await client.checkEnvStatus();
    await client.exportAtelier('alpha', {
      includeStaged: true,
      dryRun: false,
      force: true,
      pruneOrphans: true,
      overwriteExternal: true,
      target: 'bot',
      targetDir: 'D:/out',
    });
    expect(rpc.mock.calls).toEqual([
      ['review', { action: 'unlock', workspace_dir: 'alpha', slot_ids: ['hero', 'side'] }],
      [
        'review',
        {
          action: 'ingest',
          workspace_dir: 'alpha',
          slot_id: 'hero',
          image_path: 'C:/edits/hero.png',
          parent_candidate_id: 'c1',
          canvas_fit: 'contain',
          backend: 'external',
          auto_stage: true,
        },
      ],
      ['plan', { action: 'doctor', workspace_dir: 'alpha' }],
      ['env', { action: 'status' }],
      [
        'export',
        {
          workspace_dir: 'alpha',
          include_staged: true,
          dry_run: false,
          force: true,
          prune_orphans: true,
          overwrite_external: true,
          target: 'bot',
          target_dir: 'D:/out',
        },
      ],
    ]);
  });

  it('unlocks selected locked slots in one batch and previews GC before deleting', async () => {
    const locked = makeSlot('locked', {
      selection: { state: 'locked', candidate_id: 'c1' },
      candidates: [makeCandidate('c1', '#1')],
    });
    const staged = makeSlot('staged', {
      selection: { state: 'staged', candidate_id: 'c2' },
      candidates: [makeCandidate('c2', '#1')],
    });
    const alpha = makeSnapshot('alpha', 'A', [locked, staged]);
    const { client } = createMockClient({ alpha });
    vi.mocked(client.gcAtelier)
      .mockResolvedValueOnce({
        dry_run: true,
        removed_rejected_files: 0,
        removed_orphan_thumbs: 0,
        removed_temp_sheets: 0,
        freed_bytes: 0,
      })
      .mockResolvedValueOnce({
        dry_run: true,
        removed_rejected_files: 2,
        removed_orphan_thumbs: 1,
        removed_temp_sheets: 0,
        freed_bytes: 20480,
      })
      .mockResolvedValueOnce({
        dry_run: false,
        removed_rejected_files: 2,
        removed_orphan_thumbs: 1,
        removed_temp_sheets: 0,
        freed_bytes: 20480,
      });

    const { result } = renderHook(() => useAtelierSession({ client }));
    await act(async () => {
      await result.current.refreshWorkspace('alpha');
    });

    await act(async () => {
      expect(await result.current.unlockSelectedLocked(['locked', 'staged'])).toBe(true);
    });
    expect(client.unlockSlots).toHaveBeenCalledExactlyOnceWith('alpha', ['locked']);

    await act(async () => {
      await result.current.previewGc();
    });
    expect(result.current.gcPreview).toBeNull();
    expect(result.current.toasts.at(-1)?.message).toContain('정리할 임시 파일');

    await act(async () => {
      await result.current.previewGc();
    });
    expect(result.current.gcPreview?.removed_rejected_files).toBe(2);

    await act(async () => {
      await result.current.runGc();
    });
    expect(result.current.gcPreview).toBeNull();
    expect(vi.mocked(client.gcAtelier).mock.calls).toEqual([
      ['alpha', true],
      ['alpha', true],
      ['alpha', false],
    ]);
  });

  it('guards Studio staging and unstaging against a lock saved by another client', async () => {
    const rpc = vi.spyOn(api, 'rpc').mockResolvedValue({ unstaged_count: 2 });
    const client = new TauriStudioClient();
    await client.stagePick('alpha', 'hero', 'B');
    await client.unstageSlot('alpha', 'hero');
    await client.unstageSlots('alpha', ['hero', 'other']);
    expect(rpc.mock.calls).toEqual([
      [
        'review',
        {
          workspace_dir: 'alpha',
          action: 'stage_pick',
          slot_id: 'hero',
          candidate_id: 'B',
          require_unlocked: true,
        },
      ],
      [
        'review',
        {
          workspace_dir: 'alpha',
          action: 'unstage',
          slot_id: 'hero',
          require_unlocked: true,
        },
      ],
      [
        'review',
        {
          workspace_dir: 'alpha',
          action: 'unstage',
          slot_ids: ['hero', 'other'],
          require_unlocked: true,
        },
      ],
    ]);
  });

  it('unstages single and selected staged slots while preserving crops and keeping snapshot intact on error', async () => {
    const crop = { x: 0.1, y: 0.2, w: 0.7, h: 0.6 };
    const stagedA = makeSlot('hero', {
      selection: { state: 'staged', candidate_id: 'c1' },
      candidates: [makeCandidate('c1', '#1')],
      crop,
    });
    const stagedB = makeSlot('side', {
      selection: { state: 'staged', candidate_id: 'c2' },
      candidates: [makeCandidate('c2', '#1')],
    });
    const locked = makeSlot('locked', {
      selection: { state: 'locked', candidate_id: 'c3' },
      candidates: [makeCandidate('c3', '#1')],
    });
    const alpha = makeSnapshot('alpha', 'A', [stagedA, stagedB, locked]);
    const { client } = createMockClient({ alpha });
    const { result } = renderHook(() => useAtelierSession({ client }));
    await act(async () => {
      await result.current.refreshWorkspace('alpha');
    });

    vi.mocked(client.unstageSlot).mockRejectedValueOnce(new Error('slot locked'));
    await act(async () => {
      expect(await result.current.unstageSlot(stagedA)).toBe(false);
    });
    expect(result.current.errorMessage).toContain('slot locked');
    expect(result.current.snapshot?.staged_slots).toBe(2);

    const refresh = deferred<StudioSnapshot>();
    vi.mocked(client.loadSnapshot).mockReturnValueOnce(refresh.promise);
    await act(async () => {
      expect(await result.current.unstageSelectedStaged(['hero', 'locked', 'unknown'])).toBe(true);
    });
    expect(client.unstageSlots).toHaveBeenCalledExactlyOnceWith('alpha', ['hero']);
    expect(result.current.snapshot?.staged_slots).toBe(1);
    expect(result.current.snapshot?.empty_slots).toBe(1);
    expect(result.current.snapshot?.slots[0].selection).toEqual({ state: 'empty' });
    expect(result.current.snapshot?.slots[0].crop).toEqual(crop);
    expect(result.current.snapshot?.slots[2].selection).toEqual({
      state: 'locked',
      candidate_id: 'c3',
    });
    await act(async () => refresh.resolve(result.current.snapshot ?? alpha));
  });

  it('locks only the selected staged candidates in one call and preserves each crop', async () => {
    const staged = Array.from({ length: 21 }, (_, index) => {
      const id = `hero-${index}`;
      return makeSlot(id, {
        selection: { state: 'staged', candidate_id: `${id}-B` },
        candidates: [makeCandidate(`${id}-A`, '#1'), makeCandidate(`${id}-B`, '#2')],
        crop: { x: index / 100, y: 0, w: 0.5, h: 1 },
      });
    });
    const locked = makeSlot('locked', { selection: { state: 'locked', candidate_id: 'keep' } });
    const slots = [...staged, locked, makeSlot('empty')];
    const alpha = makeSnapshot('alpha', 'A', slots);
    const { client } = createMockClient({ alpha });
    const { result } = renderHook(() => useAtelierSession({ client }));
    await act(async () => {
      await result.current.refreshWorkspace('alpha');
    });
    expect(await result.current.lockSelectedStaged(['locked', 'empty', 'unknown'])).toBe(false);
    const selected = staged.slice(0, 20).map((slot) => slot.id);
    const refresh = deferred<StudioSnapshot>();
    vi.mocked(client.loadSnapshot).mockReturnValueOnce(refresh.promise);
    await act(async () => {
      expect(
        await result.current.lockSelectedStaged([...selected, selected[0], 'locked', 'empty']),
      ).toBe(true);
    });
    expect(client.lockPick).not.toHaveBeenCalled();
    expect(client.lockAllStaged).not.toHaveBeenCalled();
    expect(client.lockSelectedStaged).toHaveBeenCalledExactlyOnceWith(
      'alpha',
      Object.fromEntries(selected.map((id) => [id, `${id}-B`])),
    );
    expect(client.loadSnapshot).toHaveBeenCalledTimes(2);
    const saved = result.current.snapshot;
    expect(saved?.locked_slots).toBe(21);
    expect(saved?.staged_slots).toBe(1);
    expect(saved?.slots.slice(20)).toEqual(slots.slice(20));
    for (const [index, id] of selected.entries()) {
      expect(saved?.slots[index].selection).toEqual({ state: 'locked', candidate_id: `${id}-B` });
      expect(saved?.slots[index].crop).toEqual(slots[index].crop);
    }
    expect(result.current.toasts).toHaveLength(1);
    expect(result.current.toasts[0].message).toContain('20개');
    await act(async () => refresh.resolve(saved ?? alpha));
  });

  it('preserves staged picks and suppresses success on a failed or unconfirmed batch', async () => {
    const { client, result, alpha } = await openSession();
    vi.mocked(client.lockSelectedStaged)
      .mockRejectedValueOnce(new Error('hero changed'))
      .mockResolvedValueOnce({ locked_count: 0, promoted_waiting_jobs: 0 });
    for (const error of ['hero changed', '0개']) {
      await act(async () => {
        expect(await result.current.lockSelectedStaged(['hero'])).toBe(false);
      });
      expect(result.current.errorMessage).toContain(error);
      expect(result.current.toasts).toHaveLength(0);
      expect(result.current.snapshot).toEqual(alpha);
    }
    expect(client.lockPick).not.toHaveBeenCalled();
    expect(client.loadSnapshot).toHaveBeenCalledTimes(3);
  });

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
      void result.current.runExport({
        includeStaged: false,
        dryRun: false,
        force: false,
        pruneOrphans: false,
      });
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

  it('replays early thumbnail events only into the matching snapshot, including a first open', async () => {
    const candidate = makeCandidate('C', '#1', { thumb_path: null });
    const slot = makeSlot('hero', { candidates: [candidate] });
    const alpha = makeSnapshot('C:/alpha', 'Alpha', [slot]);
    const beta = makeSnapshot('C:/beta', 'Beta', [slot]);
    const { client, getHandlers } = createMockClient({});
    const { result } = renderHook(() => useAtelierSession({ client }));
    const ready = (workspaceDir: string, thumbPath: string) =>
      getHandlers().onThumbsReady?.({
        workspaceDir,
        thumbs: [{ sha256: candidate.sha256, thumbPath }],
      });
    const thumb = () => result.current.snapshot?.slots[0].candidates[0].thumb_path;
    const first = deferred<StudioSnapshot>();
    const second = deferred<StudioSnapshot>();
    const third = deferred<StudioSnapshot>();
    vi.mocked(client.loadSnapshot)
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise)
      .mockReturnValueOnce(third.promise);
    await act(async () => {
      void result.current.refreshWorkspace('alpha');
      ready('C:/alpha', 'a.webp');
      ready('C:/beta', 'wrong.webp');
      first.resolve(alpha);
    });
    expect(thumb()).toBe('a.webp');
    await act(async () => {
      getHandlers().onChanged?.({ workspaceDir: 'C:/alpha', changedPaths: [] });
      ready('C:/alpha', 'fresh.webp');
    });
    expect(thumb()).toBe('fresh.webp');
    await act(async () => second.resolve(alpha));
    expect(thumb()).toBe('fresh.webp');
    await act(async () => {
      void result.current.refreshWorkspace('C:/beta');
      ready('C:/beta', 'b.webp');
      ready('C:/alpha', 'a.webp');
      third.resolve(beta);
    });
    expect(thumb()).toBe('b.webp');
    expect(client.loadSnapshot).toHaveBeenCalledTimes(3);
  });

  it('merges early external changes into one follow-up read and reuses only unchanged slots', async () => {
    const first = deferred<StudioSnapshot>();
    const second = deferred<StudioSnapshot>();
    const { client, getHandlers } = createMockClient({});
    const { result } = renderHook(() => useAtelierSession({ client }));
    const load = vi
      .mocked(client.loadSnapshot)
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    const alpha = makeSnapshot('C:/alpha', 'Alpha', [
      makeSlot('hero', { candidates: [makeCandidate('A', '#1')] }),
      makeSlot('unchanged'),
    ]);
    await act(async () => {
      void result.current.refreshWorkspace('alpha');
      for (let i = 0; i < 4; i++)
        getHandlers().onChanged?.({
          workspaceDir: 'C:/alpha',
          changedPaths: ['.uibeni/queue.db-wal'],
        });
      first.resolve(alpha);
    });
    expect(load).toHaveBeenCalledTimes(2);
    const before = result.current.snapshot;
    const next = structuredClone(alpha);
    next.slots[0].candidates[0].recipe = { scale: 7 };
    await act(async () => second.resolve(next));
    expect(result.current.snapshot?.slots[0]).not.toBe(before?.slots[0]);
    expect(result.current.snapshot?.slots[0].candidates[0].recipe).toEqual({ scale: 7 });
    expect(result.current.snapshot?.slots[1]).toBe(before?.slots[1]);
    const slots = result.current.snapshot?.slots;
    const queueOnly = structuredClone(next);
    queueOnly.queue.paused = true;
    load.mockResolvedValueOnce(queueOnly);
    await act(async () =>
      getHandlers().onChanged?.({ workspaceDir: 'C:/alpha', changedPaths: [] }),
    );
    expect(result.current.snapshot?.queue.paused).toBe(true);
    expect(result.current.snapshot?.slots).toBe(slots);
  });

  it('ignores an old view and stale workspace change notifications during navigation', async () => {
    const { result, client, getHandlers, beta, slot } = await openSession();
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

  it('catches up the original board when a switch fails during a CLI edit', async () => {
    const { result, client, slot, getHandlers } = await openSession();
    const next = deferred<StudioSnapshot>();
    const updated = makeSnapshot('alpha', 'Alpha', [
      { ...slot, selection: { state: 'locked', candidate_id: 'c2' } },
    ]);
    const load = vi
      .mocked(client.loadSnapshot)
      .mockClear()
      .mockReturnValueOnce(next.promise)
      .mockResolvedValueOnce(updated);
    await act(async () => {
      void result.current.refreshWorkspace('beta');
      for (let i = 0; i < 3; i++)
        getHandlers().onChanged?.({ workspaceDir: 'alpha', changedPaths: [] });
    });
    expect(result.current.switching).toBe(true);
    expect(load).toHaveBeenCalledTimes(1);
    await act(async () => next.reject(new Error('bad manifest')));
    expect(result.current.switching).toBe(false);
    expect(load.mock.calls).toEqual([['beta'], ['alpha']]);
    expect(result.current.snapshot?.locked_slots).toBe(1);
    expect(result.current.errorMessage).toContain('bad manifest');
  });

  it('catches CLI changes during a reload through another path to the same workspace', async () => {
    const { result, client, alpha, slot, getHandlers } = await openSession();
    const opening = deferred<StudioSnapshot>();
    const load = vi
      .mocked(client.loadSnapshot)
      .mockClear()
      .mockReturnValueOnce(opening.promise)
      .mockResolvedValueOnce(
        makeSnapshot('alpha', 'A', [
          { ...slot, selection: { state: 'locked', candidate_id: 'c2' } },
        ]),
      );
    await act(async () => {
      void result.current.refreshWorkspace('./alpha');
      for (let i = 0; i < 3; i++)
        getHandlers().onChanged?.({ workspaceDir: 'alpha', changedPaths: [] });
      opening.resolve(alpha);
    });
    expect(load).toHaveBeenCalledTimes(2);
    expect(result.current.snapshot?.locked_slots).toBe(1);
    expect(result.current.workspaceDir).toBe('alpha');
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

  it('useAtelierSession resets maxAnlas on workspace switch, patches ready thumbnails, and rejects non-winner on locked slot', async () => {
    const snapA = makeSnapshot('C:/atelier/alpha', 'Alpha', [
      makeSlot('Char_Home_Default', {
        axis_values: { emotion: 'Default', outfit: 'Home' },
        is_anchor: true,
        active_job_status: 'running',
        selection: { state: 'locked', candidate_id: 'c1' },
        candidates: [makeCandidate('c1', '#1', { thumb_path: null }), makeCandidate('c2', '#2')],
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
          <span data-testid="c1-thumb">{lockedSlot?.candidates[0]?.thumb_path ?? 'missing'}</span>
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
      getHandlers().onThumbsReady?.({
        workspaceDir: 'C:/atelier/alpha',
        thumbs: [{ sha256: 'sha_c1', thumbPath: 'C:/atelier/alpha/.uibeni/thumbs/sha_c1.webp' }],
      });
    });
    expect(screen.getByTestId('c1-thumb').textContent).toBe(
      'C:/atelier/alpha/.uibeni/thumbs/sha_c1.webp',
    );

    fireEvent.click(screen.getByText('switch-beta'));
    await waitFor(() => {
      expect(screen.getByTestId('ws-name').textContent).toBe('Beta');
    });
    expect(onSwitched).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId('max-anlas').textContent).toBe('0');
  });
});
