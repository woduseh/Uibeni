import { describe, expect, it } from 'vitest';
import {
  buildMatrixLayout,
  buildSlotSections,
  candidateHistory,
  computeRecipeDiff,
  filterSlots,
  indexCandidateLinks,
  isSameWorkspaceDir,
  navigateBoardKey,
  patchSnapshotThumbs,
  recalcSnapshot,
  reconcileAxisSelection,
} from '../boardLogic';
import { slotStatusText } from '../components/SlotBoard';
import {
  applyHeightWithRatio,
  applyWidthWithRatio,
  clampCrop,
  computeAspectPresetRect,
  isFullFrameCrop,
  presetNormalizedRatio,
} from '../cropMath';
import type { StudioSlotView, StudioSnapshot } from '../types';
import { makeCandidate, makeSlot, makeSnapshot } from './fixtures';

function makeTestSnapshot(): StudioSnapshot {
  const c1 = makeCandidate('c_smile_1', '#1', {
    thumb_path: null,
    seed: 1001,
    recipe: { scale: 5.0, strength: 0.45 },
  });
  const c2 = makeCandidate('c_smile_2', '#2', {
    seed: 2002,
    stage: 'refine',
    parent_candidate_id: 'c_smile_1',
    recipe: { scale: 6.2, strength: 0.55 },
  });

  const slots: StudioSlotView[] = [
    makeSlot('Char_Home_Default', {
      axis_values: { outfit: 'Home', emotion: 'Default' },
      is_anchor: true,
      selection: { state: 'locked', candidate_id: 'c_home_def' },
      candidates: [makeCandidate('c_home_def', '#1')],
    }),
    makeSlot('Char_Home_Smile', {
      axis_values: { outfit: 'Home', emotion: 'Smile' },
      depends_on: ['Char_Home_Default'],
      depth: 1,
      selection: { state: 'staged', candidate_id: 'c_smile_1' },
      has_unreviewed_refine: true,
      candidates: [c1, c2],
    }),
    makeSlot('Char_Home_Angry', {
      axis_values: { outfit: 'Home', emotion: 'Angry' },
      depends_on: ['Char_Home_Default'],
      depth: 1,
      has_uncertain_job: true,
    }),
    makeSlot('Char_School_Default', {
      axis_values: { outfit: 'School', emotion: 'Default' },
      is_anchor: true,
      selection: { state: 'locked', candidate_id: 'c_school_def' },
      candidates: [makeCandidate('c_school_def', '#1')],
    }),
    makeSlot('Char_School_Smile', {
      axis_values: { outfit: 'School', emotion: 'Smile' },
      depends_on: ['Char_School_Default'],
      depth: 1,
      selection: { state: 'staged', candidate_id: 'c_school_smile' },
      candidates: [makeCandidate('c_school_smile', '#1')],
    }),
    makeSlot('Icon_Main', {
      role: 'icon',
      output_rel_path: 'assets/icon/image/main.png',
      selection: { state: 'locked', candidate_id: 'c_icon' },
      candidates: [makeCandidate('c_icon', '#1')],
    }),
  ];

  return {
    ...makeSnapshot('C:/atelier/sample', 'SampleAtelier', slots),
    axes: {
      outfit: ['Home', 'School'],
      emotion: ['Default', 'Smile', 'Angry'],
    },
  };
}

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

    const landscapeRatio = 1216 / 832;
    const lockedSquare = presetNormalizedRatio('1:1', landscapeRatio);
    expect(lockedSquare).not.toBeNull();
    const landscapeSquare = computeAspectPresetRect('1:1', landscapeRatio);
    const clampedAtMaxW = applyWidthWithRatio(landscapeSquare, 1.0, lockedSquare);
    expect((clampedAtMaxW.w * 1216) / (clampedAtMaxW.h * 832)).toBeCloseTo(1, 3);
    expect(clampedAtMaxW.h).toBeLessThanOrEqual(1);
    const clampedAtMaxH = applyHeightWithRatio(landscapeSquare, 1.0, lockedSquare);
    expect((clampedAtMaxH.w * 1216) / (clampedAtMaxH.h * 832)).toBeCloseTo(1, 3);
  });
});

describe('boardLogic & slotStatusText', () => {
  it('distinguishes actual anchor changes from planned dependencies and combines filters', () => {
    const slots = [
      makeSlot('Home', { is_anchor: true, publish_state: 'current' }),
      makeSlot('Smile', {
        depends_on: ['Home'],
        publish_state: 'changed',
        selection: { state: 'staged', candidate_id: 'new' },
      }),
      makeSlot('Angry', { depends_on: ['Home'], anchor_changed: true, publish_state: 'current' }),
      makeSlot('NoRecord'),
    ];
    expect(filterSlots(slots, 'all', false, '', 'anchor:Home')).toEqual([slots[1], slots[2]]);
    expect(filterSlots(slots, 'all', false, '', 'anchor_changed')).toEqual([slots[2]]);
    expect(filterSlots(slots, 'all', false, '', 'anchor_unknown')).toEqual([slots[1]]);
    expect(filterSlots(slots, 'staged', false, 'smile', 'changed')).toEqual([slots[1]]);
    expect(filterSlots(slots, 'locked', false, '', 'changed')).toEqual([]);
    expect(filterSlots(slots, 'all', false, '', 'unknown')).toEqual([slots[3]]);
  });

  it('finds the original across slots without following rejected or cyclic links', () => {
    const source = makeCandidate('source', '#1');
    const edit = makeCandidate('edit', '#1', { parent_candidate_id: source.id });
    const matte = makeCandidate('matte', '#2', { parent_candidate_id: edit.id });
    const branch = makeCandidate('branch', '#3', { parent_candidate_id: edit.id });
    const draft = makeCandidate('draft', '#4', { parent_candidate_id: edit.id, rejected: true });
    const slots = [
      makeSlot('A', { candidates: [source] }),
      makeSlot('B', { candidates: [edit, matte, branch, draft] }),
    ];
    const links = indexCandidateLinks(slots);
    expect(candidateHistory(links, matte).ancestors.map((item) => item.slotId)).toEqual(['B', 'A']);
    expect(candidateHistory(links, edit).children.map((item) => item.candidate.id)).toEqual([
      'matte',
      'branch',
    ]);
    expect(candidateHistory(indexCandidateLinks(slots.slice(1)), matte).incomplete).toBe(true);
    source.parent_candidate_id = matte.id;
    const cycle = candidateHistory(indexCandidateLinks(slots), matte);
    expect(cycle.incomplete).toBe(true);
    expect(cycle.ancestors).toHaveLength(2);
    expect(cycle.children).toEqual([]);
  });

  it('filters slots by state, anchor flag, and search query', () => {
    const snap = makeTestSnapshot();
    expect(filterSlots(snap.slots, 'locked', false, '').length).toBe(3);
    expect(filterSlots(snap.slots, 'all', true, '').map((s) => s.id)).toEqual([
      'Char_Home_Default',
      'Char_School_Default',
    ]);
    expect(filterSlots(snap.slots, 'uncertain', false, '').map((s) => s.id)).toEqual([
      'Char_Home_Angry',
    ]);
    expect(filterSlots(snap.slots, 'all', false, 'icon').map((s) => s.id)).toEqual(['Icon_Main']);
  });

  it('builds matrix layout with row progress and supports 2D arrow navigation', () => {
    const snap = makeTestSnapshot();
    const layout = buildMatrixLayout(snap.slots, snap.slots, snap.axes ?? {}, 'outfit', 'emotion');
    expect(layout).not.toBeNull();
    expect(layout?.visibleRows).toEqual(['Home', 'School']);
    expect(layout?.visibleCols).toEqual(['Default', 'Smile', 'Angry']);
    expect(layout?.standalone.map((s) => s.id)).toEqual(['Icon_Main']);

    expect(layout?.rowProgressByKey.get('Home')).toEqual({ locked: 1, staged: 1, total: 3 });
    expect(layout?.rowProgressByKey.get('School')).toEqual({ locked: 1, staged: 1, total: 2 });

    expect(navigateBoardKey('right', 'Char_Home_Default', snap.slots, layout)).toBe(
      'Char_Home_Smile',
    );
    expect(navigateBoardKey('down', 'Char_Home_Smile', snap.slots, layout)).toBe(
      'Char_School_Smile',
    );
    expect(navigateBoardKey('down', 'Char_School_Smile', snap.slots, layout)).toBe('Icon_Main');
    expect(navigateBoardKey('up', 'Char_Home_Default', snap.slots, layout)).toBe('Icon_Main');

    const multiSlots: StudioSlotView[] = [
      makeSlot('S_Home_Smile_A', {
        axis_values: { emotion: 'Smile', outfit: 'Home', pose: 'A' },
      }),
      makeSlot('S_Home_Smile_B', {
        axis_values: { emotion: 'Smile', outfit: 'Home', pose: 'B' },
      }),
    ];
    const multiLayout = buildMatrixLayout(
      multiSlots,
      multiSlots,
      { outfit: ['Home'], emotion: ['Smile'], pose: ['A', 'B'] },
      'outfit',
      'emotion',
    );
    expect(navigateBoardKey('right', 'S_Home_Smile_A', multiSlots, multiLayout)).toBe(
      'S_Home_Smile_B',
    );
  });

  it('moves one rendered grid row vertically, including a partial final row', () => {
    const slots = Array.from({ length: 11 }, (_, i) => makeSlot(String(i)));
    expect(navigateBoardKey('down', '0', slots, null, 4)).toBe('4');
    expect(navigateBoardKey('up', '6', slots, null, 4)).toBe('2');
    expect(navigateBoardKey('down', '7', slots, null, 4)).toBe('10');
    expect(navigateBoardKey('down', '8', slots, null, 4)).toBe('0');
    expect(navigateBoardKey('left', '4', slots, null, 4)).toBe('3');
  });

  it('computes parameter diffs between candidates and patches thumbnails immutably', () => {
    const snap = makeTestSnapshot();
    const smileSlot = snap.slots.find((s) => s.id === 'Char_Home_Smile');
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
        .find((s) => s.id === 'Char_Home_Smile')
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

    // Multi-1D disjoint axes (e.g. leman-chronicles: bg_scenes, solo_cgs, heroines_stand)
    const disjointSlots = [
      makeSlot('BG_Town', { axis_values: { bg_scenes: 'Town' } }),
      makeSlot('CG_Intro', { axis_values: { solo_cgs: 'Intro' } }),
      makeSlot('Stand_A', { axis_values: { heroines_stand: 'A' } }),
    ];
    expect(
      reconcileAxisSelection(['bg_scenes', 'heroines_stand', 'solo_cgs'], '', '', disjointSlots),
    ).toEqual({ rowAxis: '', colAxis: '' });

    const sections = buildSlotSections(disjointSlots);
    expect(sections.map((s) => s.title)).toEqual(['bg_scenes', 'solo_cgs', 'heroines_stand']);

    // Mixed 1D + 2D axes picks the co-occurring 2D pair instead of alphabetical first two
    const mixedSlots = [
      makeSlot('BG_Town', { axis_values: { bg_scenes: 'Town' } }),
      makeSlot('Char_Alice_Default', { axis_values: { char: 'Alice', emotion: 'Default' } }),
      makeSlot('Char_Alice_Smile', { axis_values: { char: 'Alice', emotion: 'Smile' } }),
    ];
    expect(reconcileAxisSelection(['bg_scenes', 'char', 'emotion'], '', '', mixedSlots)).toEqual({
      rowAxis: 'char',
      colAxis: 'emotion',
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

  it('surfaces unreviewed refine state in slotStatusText', () => {
    const snap = makeTestSnapshot();
    const withRefine = snap.slots.find((s) => s.id === 'Char_Home_Smile');
    const plainStaged = snap.slots.find((s) => s.id === 'Char_School_Smile');
    expect(withRefine && slotStatusText(withRefine)).toBe('리파인 대기');
    expect(plainStaged && slotStatusText(plainStaged)).toBe('가승인');
    expect(slotStatusText(makeSlot('Draining', { active_job_status: 'cancelling' }))).toBe(
      '결과 보존 중',
    );
  });

  it('recomputes has_unreviewed_refine and dependent winner refs during optimistic recalcSnapshot', () => {
    const snap = makeTestSnapshot();
    const synced = recalcSnapshot(snap);
    const schoolSmileRef = synced.slots.find((s) => s.id === 'Char_School_Smile');
    expect(schoolSmileRef?.ref_label).toBe('Char_School_Default');
    expect(schoolSmileRef?.ref_image_path).toBe('C:/atelier/.uibeni/candidates/c_school_def.png');

    const stagedChild = recalcSnapshot({
      ...synced,
      slots: synced.slots.map((s) =>
        s.id === 'Char_Home_Smile'
          ? { ...s, selection: { state: 'staged', candidate_id: 'c_smile_2' } }
          : s,
      ),
    });
    expect(stagedChild.slots.find((s) => s.id === 'Char_Home_Smile')?.has_unreviewed_refine).toBe(
      false,
    );
    expect(stagedChild.slots.find((s) => s.id === 'Char_School_Smile')).toBe(schoolSmileRef);

    const lockedParent = recalcSnapshot({
      ...synced,
      slots: synced.slots.map((s) =>
        s.id === 'Char_Home_Smile'
          ? { ...s, selection: { state: 'locked', candidate_id: 'c_smile_1' } }
          : s,
      ),
    });
    expect(lockedParent.slots.find((s) => s.id === 'Char_Home_Smile')?.has_unreviewed_refine).toBe(
      false,
    );

    const rejectedChild = recalcSnapshot({
      ...synced,
      slots: synced.slots.map((s) =>
        s.id === 'Char_Home_Smile'
          ? { ...s, candidates: s.candidates.filter((c) => c.id !== 'c_smile_2') }
          : s,
      ),
    });
    expect(rejectedChild.slots.find((s) => s.id === 'Char_Home_Smile')?.has_unreviewed_refine).toBe(
      false,
    );

    const clearedAnchor = recalcSnapshot({
      ...synced,
      slots: synced.slots.map((s) =>
        s.id === 'Char_Home_Default'
          ? { ...s, selection: { state: 'empty' } }
          : s.id === 'Char_School_Smile'
            ? { ...s, ref_image_path: 'C:/atelier/refs/static.png', ref_label: 'static.png' }
            : s,
      ),
    });
    expect(clearedAnchor.slots.find((s) => s.id === 'Char_Home_Smile')?.ref_image_path).toBeNull();
    expect(clearedAnchor.slots.find((s) => s.id === 'Char_Home_Smile')?.ref_label).toBeNull();
    expect(clearedAnchor.slots.find((s) => s.id === 'Char_School_Smile')?.ref_label).toBe(
      'Char_School_Default',
    );
  });
});
