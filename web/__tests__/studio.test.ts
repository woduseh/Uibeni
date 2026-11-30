import { describe, expect, it } from 'vitest';
import {
  buildMatrixLayout,
  computeRecipeDiff,
  filterSlots,
  isSameWorkspaceDir,
  navigateBoardKey,
  patchSnapshotThumbs,
  reconcileAxisSelection,
} from '../boardLogic';
import { DemoStudioClient } from '../client';
import {
  applyHeightWithRatio,
  applyWidthWithRatio,
  clampCrop,
  computeAspectPresetRect,
  isFullFrameCrop,
  presetNormalizedRatio,
} from '../cropMath';
import { createDemoSnapshot } from '../demoData';

describe('cropMath', () => {
  it('clamps coordinates and minimum dimensions into [0, 1]', () => {
    expect(clampCrop({ x: -0.2, y: 0.95, w: 0.05, h: 0.5 })).toEqual({
      x: 0,
      y: 0.5,
      w: 0.12,
      h: 0.5,
    });
    expect(isFullFrameCrop({ x: 0, y: 0, w: 1, h: 1 })).toBe(true);
    expect(isFullFrameCrop({ x: 0.1, y: 0.1, w: 0.8, h: 0.8 })).toBe(false);
  });

  it('preserves locked aspect ratio on preset and width/height adjustments', () => {
    const imgRatio = 832 / 1216;
    const square = computeAspectPresetRect('1:1', imgRatio);
    const visualRatio = (square.w * 832) / (square.h * 1216);
    expect(visualRatio).toBeCloseTo(1, 2);

    const lockedNorm = presetNormalizedRatio('4:5', imgRatio);
    expect(lockedNorm).not.toBeNull();
    const resizedW = applyWidthWithRatio(square, 0.7, lockedNorm);
    expect((resizedW.w * 832) / (resizedW.h * 1216)).toBeCloseTo(4 / 5, 1);

    const resizedH = applyHeightWithRatio(resizedW, 0.6, lockedNorm);
    expect((resizedH.w * 832) / (resizedH.h * 1216)).toBeCloseTo(4 / 5, 1);
  });
});

describe('boardLogic', () => {
  it('filters slots by state, anchor flag, and search query', () => {
    const snap = createDemoSnapshot();
    expect(filterSlots(snap.slots, 'locked', false, '').length).toBe(3);
    expect(filterSlots(snap.slots, 'all', true, '').map((s) => s.id)).toEqual([
      'Hinano_Home_default',
      'Hinano_School_default',
    ]);
    expect(filterSlots(snap.slots, 'uncertain', false, '').map((s) => s.id)).toEqual([
      'Hinano_Home_angry',
    ]);
    expect(filterSlots(snap.slots, 'all', false, 'icon').map((s) => s.id)).toEqual([
      'Hinano_Main_Icon',
    ]);
  });

  it('builds matrix layout with row progress and supports 2D arrow navigation', () => {
    const snap = createDemoSnapshot();
    const layout = buildMatrixLayout(snap.slots, snap.slots, snap.axes ?? {}, 'outfit', 'emotion');
    expect(layout).not.toBeNull();
    expect(layout?.visibleRows).toEqual(['Home', 'School']);
    expect(layout?.visibleCols).toEqual(['default', 'smile', 'angry', 'embarrassed']);
    expect(layout?.standalone.map((s) => s.id)).toEqual(['Hinano_Main_Icon']);

    expect(layout?.rowProgressByKey.get('Home')).toEqual({ locked: 1, staged: 2, total: 4 });
    expect(layout?.rowProgressByKey.get('School')).toEqual({ locked: 1, staged: 1, total: 4 });

    expect(navigateBoardKey('right', 'Hinano_Home_default', snap.slots, layout)).toBe(
      'Hinano_Home_smile',
    );
    expect(navigateBoardKey('down', 'Hinano_Home_smile', snap.slots, layout)).toBe(
      'Hinano_School_smile',
    );
    expect(navigateBoardKey('down', 'Hinano_School_smile', snap.slots, layout)).toBe(
      'Hinano_Main_Icon',
    );
    expect(navigateBoardKey('up', 'Hinano_Home_default', snap.slots, layout)).toBe(
      'Hinano_Main_Icon',
    );
  });

  it('computes parameter diffs between candidates and patches thumbnails immutably', () => {
    const snap = createDemoSnapshot();
    const smileSlot = snap.slots.find((s) => s.id === 'Hinano_Home_smile');
    expect(smileSlot).toBeDefined();
    const c1 = smileSlot?.candidates[0];
    const c2 = smileSlot?.candidates[1];
    expect(c1 && c2).toBeTruthy();

    if (c1 && c2) {
      const diff = computeRecipeDiff(c1, c2);
      const changedKeys = diff.filter((d) => d.changed).map((d) => d.key);
      expect(changedKeys).toContain('seed');
      expect(changedKeys).toContain('scale');
      expect(changedKeys).toContain('strength');
      expect(changedKeys).not.toContain('backend');

      const patched = patchSnapshotThumbs(snap, [
        { sha256: c1.sha256, thumbPath: 'C:/thumbs/c1.webp' },
      ]);
      expect(patched).not.toBe(snap);
      const updated = patched.slots
        .find((s) => s.id === 'Hinano_Home_smile')
        ?.candidates.find((c) => c.id === c1.id);
      expect(updated?.thumb_path).toBe('C:/thumbs/c1.webp');

      const noop = patchSnapshotThumbs(patched, [
        { sha256: c1.sha256, thumbPath: 'C:/thumbs/c1.webp' },
      ]);
      expect(noop).toBe(patched);
    }
  });

  it('reconciles 3-axis swaps without collapsing row and col axes', () => {
    const axes = ['outfit', 'emotion', 'pose'];
    const initial = reconcileAxisSelection(axes, '', '');
    expect(initial).toEqual({ rowAxis: 'outfit', colAxis: 'emotion' });

    const swapped = reconcileAxisSelection(axes, 'emotion', 'outfit');
    expect(swapped).toEqual({ rowAxis: 'emotion', colAxis: 'outfit' });

    const repeated = reconcileAxisSelection(axes, swapped.rowAxis, swapped.colAxis);
    expect(repeated).toEqual({ rowAxis: 'emotion', colAxis: 'outfit' });

    const custom = reconcileAxisSelection(axes, 'pose', 'emotion');
    expect(custom).toEqual({ rowAxis: 'pose', colAxis: 'emotion' });

    const removedAxis = reconcileAxisSelection(['outfit', 'pose'], 'emotion', 'outfit');
    expect(removedAxis).toEqual({ rowAxis: 'outfit', colAxis: 'pose' });

    expect(reconcileAxisSelection(['outfit'], 'outfit', '')).toEqual({
      rowAxis: '',
      colAxis: '',
    });
  });

  it('normalizes Windows verbatim prefixes, slashes, and casing when matching workspace dirs', () => {
    expect(
      isSameWorkspaceDir(
        '\\\\?\\C:\\Users\\wodus\\atelier\\Hinano\\',
        'c:/users/wodus/atelier/hinano',
      ),
    ).toBe(true);
    expect(isSameWorkspaceDir('C:\\atelier\\Hinano', 'C:\\atelier\\Sora')).toBe(false);
    expect(isSameWorkspaceDir('', '')).toBe(false);
  });
});

describe('DemoStudioClient', () => {
  it('supports stage, lock, unlock, reject, unreject, crop batch, and seed/variant reroll', async () => {
    const client = new DemoStudioClient();
    const ws = (await client.getInitialWorkspace()) ?? '';
    const initial = await client.loadSnapshot(ws);

    await client.stagePick(ws, 'Hinano_Home_angry', 'cand_home_angry_1');
    let snap = await client.loadSnapshot(ws);
    expect(snap.slots.find((s) => s.id === 'Hinano_Home_angry')?.selection).toEqual({
      state: 'staged',
      candidate_id: 'cand_home_angry_1',
    });

    await client.rejectCandidate(ws, 'Hinano_Home_angry', 'cand_home_angry_1');
    snap = await client.loadSnapshot(ws);
    const angryAfterReject = snap.slots.find((s) => s.id === 'Hinano_Home_angry');
    expect(angryAfterReject?.selection).toEqual({ state: 'empty' });
    expect(angryAfterReject?.candidates.length).toBe(1);
    expect(angryAfterReject?.rejected_count).toBe(1);

    const rejected = await client.listRejected(ws, 'Hinano_Home_angry');
    expect(rejected.map((c) => c.id)).toEqual(['cand_home_angry_1']);

    const restored = await client.unrejectCandidate(ws, 'Hinano_Home_angry', 'cand_home_angry_1');
    expect(restored.restored_count).toBe(1);
    snap = await client.loadSnapshot(ws);
    const angryAfterRestore = snap.slots.find((s) => s.id === 'Hinano_Home_angry');
    expect(angryAfterRestore?.candidates.length).toBe(2);
    expect(angryAfterRestore?.rejected_count).toBe(0);

    await client.setCropBatch(ws, ['Hinano_Home_default', 'Hinano_Home_smile'], {
      x: 0.1,
      y: 0.05,
      w: 0.8,
      h: 0.8,
    });
    snap = await client.loadSnapshot(ws);
    expect(snap.slots.find((s) => s.id === 'Hinano_Home_smile')?.crop?.w).toBe(0.8);

    await expect(
      client.rerollSlot(ws, 'Hinano_Home_smile', { samplesPerSlot: 1, maxAnlas: 0 }),
    ).rejects.toThrow(/Anlas/);

    await client.rerollSlot(ws, 'Hinano_Home_smile', {
      samplesPerSlot: 1,
      maxAnlas: 10,
      seed: 551102,
      paramsOverride: { scale: 6.2, strength: 0.55 },
    });
    snap = await client.loadSnapshot(ws);
    expect(snap.queue.recent_jobs[0]?.seed).toBe(551102);
    expect(snap.queue.recent_jobs[0]?.params_override).toEqual({ scale: 6.2, strength: 0.55 });

    await client.controlBatch(ws, 'cancel', { slotIds: ['Hinano_School_angry'] });
    snap = await client.loadSnapshot(ws);
    expect(snap.slots.find((s) => s.id === 'Hinano_School_angry')?.active_job_status).toBeNull();
    expect(snap.queue.live_progress).toBeNull();

    const preflight = await client.runPreflight(ws);
    expect(preflight.total_slots).toBe(initial.total_slots);

    const exported = await client.exportAtelier(ws, {
      includeStaged: false,
      dryRun: true,
      force: false,
      pruneOrphans: false,
    });
    expect(exported.exported_count).toBe(3);
    expect(exported.catalog.uifumi_lorebook_block).toContain('uifumi:asset-output:start');
  });
});
