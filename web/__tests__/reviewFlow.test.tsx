// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, expect, it, vi } from 'vitest';
import { ReviewWorkspace } from '../components/ReviewWorkspace';
import { useAtelierSession } from '../hooks/useAtelierSession';
import type { StudioSlotView } from '../types';
import { makeCandidate, makeSlot, makeSnapshot } from './fixtures';
import { createMockClient, deferred } from './mockClient';

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function showModal() {
    this.setAttribute('open', '');
  };
  HTMLDialogElement.prototype.close = function close() {
    this.removeAttribute('open');
  };
  Element.prototype.scrollIntoView = () => {};
});
afterEach(() => {
  window.localStorage.clear();
  cleanup();
});

const a = makeCandidate('A', '#1');
const b = makeCandidate('B', '#2');
const crop = { x: 0.1, y: 0.2, w: 0.8, h: 0.6 };

function pair(id: string, selection: StudioSlotView['selection'] = { state: 'empty' }) {
  return makeSlot(id, { candidates: [a, b], selection, crop });
}

async function openBoardWithOptions(
  slots: StudioSlotView[],
  opts: { queueDrawerOpen?: boolean } = {},
) {
  const snapshots = {
    studio: makeSnapshot('studio', 'Studio', slots),
    other: makeSnapshot('other', 'Other', structuredClone(slots)),
  };
  const { client, getHandlers } = createMockClient(snapshots, 'studio');
  function Workspace() {
    const session = useAtelierSession({ client });
    if (!session.snapshot) return null;
    return (
      <>
        <button type="button" onClick={() => void session.refreshWorkspace('studio')}>
          새로고침
        </button>
        <button type="button" onClick={() => void session.refreshWorkspace('other')}>
          공방 전환
        </button>
        <ReviewWorkspace
          session={session}
          snapshot={session.snapshot}
          otherModalOpen={false}
          queueDrawerOpen={opts.queueDrawerOpen ?? false}
          onCloseQueue={() => {}}
        />
      </>
    );
  }
  const { container } = render(<Workspace />);
  await screen.findByAltText(slots[0].id);
  const setStudio = (next: StudioSlotView[]) => {
    snapshots.studio = makeSnapshot('studio', 'Studio', next);
  };
  const changed = async (next: StudioSlotView[]) => {
    setStudio(next);
    await act(async () => getHandlers().onChanged?.({ workspaceDir: 'studio', changedPaths: [] }));
  };
  return { container, client, getHandlers, changed, setStudio };
}

function openBoard(...slots: StudioSlotView[]) {
  return openBoardWithOptions(slots);
}

function candidateImage() {
  return document.querySelector<HTMLImageElement>('.compare-candidate img')?.getAttribute('src');
}

it.each(['empty', 'staged', 'locked'] as const)(
  'opens exactly the hovered and clicked candidate with %s selection without a write',
  async (state) => {
    const slot = pair('hero', state === 'empty' ? { state } : { state, candidate_id: a.id });
    const { client } = await openBoard(slot);
    const dot = screen.getByTitle('후보 #2 미리보기');
    fireEvent.mouseEnter(dot);
    const image = screen.getByAltText('hero');
    expect(image.getAttribute('src')).toBe(b.thumb_path);
    fireEvent.click(image);
    expect(candidateImage()).toBe(b.abs_path);
    fireEvent.keyDown(window, { key: 'Escape' });
    fireEvent.click(dot);
    fireEvent.click(screen.getByRole('button', { name: 'hero' }));
    expect(candidateImage()).toBe(b.abs_path);
    expect(client.stagePick).not.toHaveBeenCalled();
    expect(client.lockPick).not.toHaveBeenCalled();
    expect(client.setSlotCrop).not.toHaveBeenCalled();
    expect(client.setCropBatch).not.toHaveBeenCalled();
    expect(slot.crop).toEqual(crop);
  },
);

it('uses board previews for Enter, slot navigation and the subsequent deliberate lock', async () => {
  const next = makeSlot('next', {
    candidates: [makeCandidate('C', '#1'), makeCandidate('D', '#2')],
  });
  const { client } = await openBoard(pair('hero'), next);
  const dots = screen.getAllByTitle('후보 #2 미리보기');
  fireEvent.mouseEnter(dots[1]);
  fireEvent.mouseEnter(dots[0]);
  fireEvent.keyDown(window, { key: 'Enter' });
  expect(candidateImage()).toBe(b.abs_path);
  fireEvent.keyDown(window, { key: 'ArrowRight' });
  expect(candidateImage()).toBe(next.candidates[1].abs_path);
  fireEvent.keyDown(window, { key: 'ArrowLeft' });
  expect(candidateImage()).toBe(b.abs_path);
  expect(client.stagePick).not.toHaveBeenCalled();
  await act(async () => fireEvent.keyDown(window, { key: 'Enter' }));
  expect(client.lockPick).toHaveBeenCalledWith('studio', 'hero', 'B');
  expect(candidateImage()).toBe(next.candidates[1].abs_path);
});

it('keeps a crop on the same candidate when a worker changes filter membership', async () => {
  const slot = pair('hero');
  const next = makeSlot('next', { candidates: [makeCandidate('C', '#1')] });
  const { changed, getHandlers, client } = await openBoard(slot, next);
  fireEvent.click(screen.getByRole('tab', { name: /미선정/ }));
  fireEvent.click(screen.getByAltText('hero'));
  fireEvent.click(screen.getByRole('tab', { name: '크롭' }));
  const width = screen.getByLabelText(/너비 W/) as HTMLInputElement;
  fireEvent.change(width, { target: { value: '0.5' } });
  await changed([{ ...slot, selection: { state: 'staged', candidate_id: 'B' } }, next]);
  act(() =>
    getHandlers().onThumbsReady?.({
      workspaceDir: 'studio',
      thumbs: [{ sha256: a.sha256, thumbPath: 'new.webp' }],
    }),
  );
  expect(screen.getByLabelText(/너비 W/)).toBe(width);
  expect(width.value).toBe('0.5');
  expect(screen.getByAltText('프레이밍 크롭 대상 후보').getAttribute('src')).toBe(a.abs_path);
  expect(client.setSlotCrop).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole('button', { name: '다음 슬롯' }));
  expect(screen.getByAltText('프레이밍 크롭 대상 후보').getAttribute('src')).toBe(
    next.candidates[0].abs_path,
  );
});

it('retains the mounted board during an explicit reload of the same workshop', async () => {
  const slot = pair('hero');
  const { client } = await openBoard(slot);
  const image = screen.getByAltText('hero');
  const read = deferred<ReturnType<typeof makeSnapshot>>();
  vi.mocked(client.loadSnapshot).mockReturnValueOnce(read.promise);
  fireEvent.click(screen.getByRole('button', { name: '새로고침' }));
  expect(image.isConnected).toBe(true);
  await act(async () => read.resolve(makeSnapshot('studio', 'Studio', [slot])));
  expect(screen.getByAltText('hero')).toBe(image);
});

it('keeps display preferences across workshops but clears previews, filters and selection', async () => {
  const slot = { ...pair('hero'), axis_values: { outfit: 'Home', emotion: 'Smile' } };
  await openBoard(slot);
  fireEvent.click(screen.getByRole('tab', { name: '그리드' }));
  fireEvent.click(screen.getByTitle('타일 밀도 L'));
  fireEvent.change(screen.getByLabelText('슬롯 이름 검색'), { target: { value: 'hero' } });
  fireEvent.click(screen.getByLabelText('hero 다중 선택'));
  fireEvent.click(screen.getByTitle('후보 #2 미리보기'));
  fireEvent.click(screen.getByAltText('hero'));
  fireEvent.click(screen.getByLabelText('잠금 후 다음 미확정 이동'));
  fireEvent.click(screen.getByLabelText('클릭 시 바로 가승인'));
  fireEvent.keyDown(window, { key: 'Escape' });
  await act(async () => fireEvent.click(screen.getByText('공방 전환')));
  expect(screen.getByRole('tab', { name: '그리드', selected: true })).toBeTruthy();
  expect(screen.getByTitle('타일 밀도 L').getAttribute('aria-selected')).toBe('true');
  expect((screen.getByLabelText('슬롯 이름 검색') as HTMLInputElement).value).toBe('');
  expect(screen.queryByText('1개 슬롯 선택됨')).toBeNull();
  fireEvent.click(screen.getByAltText('hero'));
  expect(candidateImage()).toBe(a.abs_path);
  expect((screen.getByLabelText('잠금 후 다음 미확정 이동') as HTMLInputElement).checked).toBe(
    false,
  );
  expect((screen.getByLabelText('클릭 시 바로 가승인') as HTMLInputElement).checked).toBe(true);
});

it('tracks CLI picks again after closing the default view, but preserves a deliberate preview', async () => {
  const slot = pair('hero', { state: 'staged', candidate_id: 'A' });
  const { changed } = await openBoard(slot);
  fireEvent.click(screen.getByAltText('hero'));
  fireEvent.keyDown(window, { key: 'Escape' });
  await changed([pair('hero', { state: 'locked', candidate_id: 'B' })]);
  expect(screen.getByAltText('hero').getAttribute('src')).toBe(b.thumb_path);
  fireEvent.mouseEnter(screen.getByTitle('후보 #1 미리보기'));
  await changed([pair('hero', { state: 'staged', candidate_id: 'B' })]);
  expect(screen.getByAltText('hero').getAttribute('src')).toBe(a.thumb_path);
  expect(screen.getByText('가승인 #2')).toBeTruthy();
});

it('keeps keyboard focus and shift selection in the visible matrix order', async () => {
  const card = (id: string, outfit: string, emotion: string) =>
    makeSlot(id, {
      axis_values: { outfit, emotion },
      candidates: [makeCandidate(id, '#1')],
    });
  // makeSnapshot declares Home/Default before Home/Smile, unlike the input order.
  const smile = card('SmileSlot', 'Home', 'Smile');
  const standalone = makeSlot('Extra', { candidates: [makeCandidate('Extra', '#1')] });
  const home = card('HomeSlot', 'Home', 'Default');
  const { container } = await openBoard(smile, standalone, home);
  const buttons = container.querySelectorAll<HTMLButtonElement>('.tile-title-btn');
  act(() => buttons[0].focus());
  fireEvent.keyDown(buttons[0], { key: 'ArrowRight' });
  expect(document.activeElement).toBe(buttons[1]);
  fireEvent.click(buttons[1]);
  expect(candidateImage()).toBe(smile.candidates[0].abs_path);
  fireEvent.keyDown(window, { key: 'ArrowRight' });
  expect(candidateImage()).toBe(standalone.candidates[0].abs_path);
  fireEvent.keyDown(window, { key: 'Escape' });
  expect(document.activeElement).toBe(buttons[2]);
  fireEvent.click(screen.getByLabelText('HomeSlot 다중 선택'));
  fireEvent.click(screen.getByLabelText('SmileSlot 다중 선택'), { shiftKey: true });
  expect(screen.getByText('2개 슬롯 선택됨')).toBeTruthy();
  expect(screen.getByLabelText('Extra 다중 선택')).toBeTruthy();
});

it('opens the visible preview even if the keyboard is still on a different dot', async () => {
  const { client } = await openBoard(pair('hero'));
  const first = screen.getByTitle('후보 #1 미리보기');
  act(() => first.focus());
  fireEvent.mouseEnter(screen.getByTitle('후보 #2 미리보기'));
  fireEvent.keyDown(first, { key: 'Enter' });
  expect(candidateImage()).toBe(b.abs_path);
  expect(client.stagePick).not.toHaveBeenCalled();
});

it('compares and swaps siblings, inspects by arrow and never locks the hidden side of a flicker', async () => {
  const c = makeCandidate('C', '#3');
  const slot = { ...pair('hero', { state: 'locked', candidate_id: 'A' }), candidates: [a, b, c] };
  const { client, changed } = await openBoard(slot);
  fireEvent.click(screen.getByTitle('후보 #2 미리보기'));
  fireEvent.click(screen.getByAltText('hero'));
  const picker = screen.getByRole('combobox', { name: '비교 기준' });
  fireEvent.change(picker, { target: { value: 'C' } });
  await changed([{ ...slot, candidates: [...slot.candidates, makeCandidate('D', '#4')] }]);
  expect(screen.getByAltText('기준 이미지 hero #3').getAttribute('src')).toBe(c.abs_path);
  expect(candidateImage()).toBe(b.abs_path);
  fireEvent.click(screen.getByRole('button', { name: '기준 후보 열기' }));
  expect(candidateImage()).toBe(c.abs_path);
  expect(screen.getByAltText('기준 이미지 hero #2').getAttribute('src')).toBe(b.abs_path);
  fireEvent.keyDown(window, { key: ' ', code: 'Space' });
  expect(candidateImage()).toBe(b.abs_path);
  fireEvent.keyDown(window, { key: 'Enter' });
  fireEvent.keyDown(window, { key: 'x' });
  fireEvent.click(screen.getByRole('button', { name: /잠금 변경/ }));
  fireEvent.click(screen.getByRole('button', { name: /폐기 \(X\)/ }));
  fireEvent.keyUp(window, { key: ' ', code: 'Space' });
  expect(candidateImage()).toBe(c.abs_path);
  fireEvent.keyDown(window, { key: 'ArrowUp' });
  expect(candidateImage()).toBe(b.abs_path);
  fireEvent.keyDown(window, { key: 'ArrowDown' });
  expect(candidateImage()).toBe(c.abs_path);
  expect(client.stagePick).not.toHaveBeenCalled();
  expect(client.lockPick).not.toHaveBeenCalled();
  expect(client.rejectCandidate).not.toHaveBeenCalled();
  expect(client.setSlotCrop).not.toHaveBeenCalled();
});

it('pins a worker’s first result and falls back to a surviving pick if it disappears', async () => {
  const other = makeSlot('other', { candidates: [makeCandidate('Z', '#1')] });
  const { changed } = await openBoard(other, makeSlot('hero'));
  fireEvent.click(screen.getByRole('button', { name: 'hero' }));
  await changed([other, makeSlot('hero', { candidates: [a] })]);
  fireEvent.click(screen.getByRole('tab', { name: '크롭' }));
  const width = screen.getByLabelText(/너비 W/) as HTMLInputElement;
  fireEvent.change(width, { target: { value: '0.55' } });
  const staged = pair('hero', { state: 'staged', candidate_id: 'B' });
  await changed([other, staged]);
  expect(width.value).toBe('0.55');
  expect(screen.getByAltText('프레이밍 크롭 대상 후보').getAttribute('src')).toBe(a.abs_path);
  await changed([other, { ...staged, candidates: [makeCandidate('C', '#1'), b] }]);
  expect(screen.getByAltText('프레이밍 크롭 대상 후보').getAttribute('src')).toBe(b.abs_path);
  expect(width.value).toBe('0.8');
  fireEvent.keyDown(window, { key: 'Escape' });
  expect(screen.getByAltText('hero').getAttribute('src')).toBe(b.thumb_path);
});

it.each(['inspect', 'reopen'] as const)(
  'does not auto-advance after a delayed lock and %s',
  async (action) => {
    const next = makeSlot('next', { candidates: [makeCandidate('C', '#1')] });
    const { client } = await openBoard(pair('hero'), next);
    const saving = deferred<void>();
    vi.mocked(client.lockPick).mockReturnValueOnce(saving.promise);
    fireEvent.click(screen.getByAltText('hero'));
    fireEvent.keyDown(window, { key: 'Enter' });
    if (action === 'reopen') {
      fireEvent.keyDown(window, { key: 'Escape' });
      fireEvent.click(screen.getByAltText('hero'));
    } else fireEvent.keyDown(window, { key: 'ArrowDown' });
    await act(async () => saving.resolve());
    expect(candidateImage()).toBe(action === 'reopen' ? a.abs_path : b.abs_path);
    expect(client.lockPick).toHaveBeenCalledExactlyOnceWith('studio', 'hero', 'A');
  },
);

it('previews clicks and 1–9 by default, supports explicit stage/unstage, and persists the click-to-stage toggle', async () => {
  const { client, setStudio } = await openBoard(pair('hero'));
  vi.mocked(client.stagePick).mockImplementation(async (_dir, _slotId, cid) => {
    setStudio([pair('hero', { state: 'staged', candidate_id: cid })]);
  });
  vi.mocked(client.unstageSlot).mockImplementation(async () => {
    setStudio([pair('hero', { state: 'empty' })]);
  });

  // Board 1–9 previews without staging when click-to-stage is off.
  fireEvent.keyDown(window, { key: '2' });
  expect(screen.getByAltText('hero').getAttribute('src')).toBe(b.thumb_path);
  expect(client.stagePick).not.toHaveBeenCalled();

  // Open lightbox: filmstrip click, 2×2 click, and 1–9 stay preview-only.
  fireEvent.click(screen.getByAltText('hero'));
  expect(candidateImage()).toBe(b.abs_path);
  const toggle = screen.getByLabelText('클릭 시 바로 가승인') as HTMLInputElement;
  expect(toggle.checked).toBe(false);
  fireEvent.click(screen.getByTitle('#1 미리보기'));
  expect(candidateImage()).toBe(a.abs_path);
  fireEvent.keyDown(window, { key: '2' });
  expect(candidateImage()).toBe(b.abs_path);
  fireEvent.click(screen.getByRole('tab', { name: '2×2' }));
  fireEvent.click(screen.getByAltText('hero 후보 #1'));
  fireEvent.click(screen.getByRole('tab', { name: '나란히' }));
  expect(candidateImage()).toBe(a.abs_path);
  expect(client.stagePick).not.toHaveBeenCalled();

  // Explicit stage with S key, change stage to #2 via button, then unstage with U key.
  await act(async () => fireEvent.keyDown(window, { key: 's' }));
  expect(client.stagePick).toHaveBeenLastCalledWith('studio', 'hero', 'A');
  expect(screen.getByRole('button', { name: /가승인 해제 \(U\)/ })).toBeTruthy();

  fireEvent.click(screen.getByTitle('#2 미리보기'));
  expect(client.stagePick).toHaveBeenCalledTimes(1);
  await act(async () =>
    fireEvent.click(screen.getByRole('button', { name: /#2로 가승인 변경 \(S\)/ })),
  );
  expect(client.stagePick).toHaveBeenLastCalledWith('studio', 'hero', 'B');

  await act(async () => fireEvent.keyDown(window, { key: 'u' }));
  expect(client.unstageSlot).toHaveBeenCalledExactlyOnceWith('studio', 'hero');
  expect(candidateImage()).toBe(b.abs_path);
  expect(screen.queryByRole('button', { name: /가승인 해제 \(U\)/ })).toBeNull();
  expect(screen.getByRole('button', { name: /가승인 \(S\)/ })).toBeTruthy();

  // Turning click-to-stage ON persists to localStorage and makes clicks stage immediately.
  fireEvent.click(toggle);
  expect(toggle.checked).toBe(true);
  expect(window.localStorage.getItem('uibeni.stage_on_click.v1')).toBe('true');
  await act(async () => fireEvent.click(screen.getByTitle('#1 가승인')));
  expect(client.stagePick).toHaveBeenLastCalledWith('studio', 'hero', 'A');
});

it('steps locked -> staged -> empty across two U presses and blocks S/U while flickering REF', async () => {
  const locked = {
    ...pair('hero', { state: 'locked', candidate_id: 'A' }),
    ref_image_path: 'ref.png',
  };
  const { client, setStudio } = await openBoard(locked);
  vi.mocked(client.unlockSlot).mockImplementation(async () => {
    setStudio([{ ...locked, selection: { state: 'staged', candidate_id: 'A' } }]);
  });
  vi.mocked(client.unstageSlot).mockImplementation(async () => {
    setStudio([{ ...locked, selection: { state: 'empty' } }]);
  });

  fireEvent.click(screen.getByAltText('hero'));
  fireEvent.keyDown(window, { key: ' ', code: 'Space' });
  fireEvent.keyDown(window, { key: 'u' });
  fireEvent.keyDown(window, { key: 's' });
  expect(client.unlockSlot).not.toHaveBeenCalled();
  expect(client.unstageSlot).not.toHaveBeenCalled();
  fireEvent.keyUp(window, { key: ' ', code: 'Space' });

  await act(async () => fireEvent.keyDown(window, { key: 'u' }));
  expect(client.unlockSlot).toHaveBeenCalledExactlyOnceWith('studio', 'hero');
  expect(client.unstageSlot).not.toHaveBeenCalled();
  await act(async () => fireEvent.keyDown(window, { key: 'u' }));
  expect(client.unstageSlot).toHaveBeenCalledExactlyOnceWith('studio', 'hero');
});

it('sends the final A pick after a rapid A → B → A instead of dropping it as a duplicate', async () => {
  const { client } = await openBoard(pair('hero', { state: 'staged', candidate_id: 'A' }));
  const saving = deferred<void>();
  vi.mocked(client.stagePick).mockReturnValueOnce(saving.promise);
  fireEvent.click(screen.getByAltText('hero'));
  fireEvent.click(screen.getByLabelText('클릭 시 바로 가승인'));
  fireEvent.click(screen.getByTitle('#2 가승인'));
  fireEvent.click(screen.getByTitle('#1 가승인'));
  await act(async () => saving.resolve());
  expect(vi.mocked(client.stagePick).mock.calls).toEqual([
    ['studio', 'hero', 'B'],
    ['studio', 'hero', 'A'],
  ]);
  expect(candidateImage()).toBe(a.abs_path);
});

it('unstages only selected staged slots from the selection bar and keeps non-targets selected', async () => {
  const staged = pair('hero', { state: 'staged', candidate_id: 'A' });
  const other = makeSlot('other', { candidates: [makeCandidate('C', '#1')] });
  const { client } = await openBoard(staged, other);
  fireEvent.click(screen.getByLabelText('hero 다중 선택'));
  fireEvent.click(screen.getByLabelText('other 다중 선택'));
  await act(async () => {
    fireEvent.click(screen.getByRole('button', { name: '선택 가승인 해제 (1)' }));
  });
  expect(client.unstageSlots).toHaveBeenCalledExactlyOnceWith('studio', ['hero']);
  expect(screen.getByLabelText('hero 다중 선택')).toBeTruthy();
  expect(screen.getByLabelText('other 선택 해제')).toBeTruthy();
});

it('unlocks only selected locked slots from the selection bar and keeps non-targets selected', async () => {
  const locked = pair('hero', { state: 'locked', candidate_id: 'A' });
  const other = makeSlot('other', { candidates: [makeCandidate('C', '#1')] });
  const { client } = await openBoard(locked, other);
  fireEvent.click(screen.getByLabelText('hero 다중 선택'));
  fireEvent.click(screen.getByLabelText('other 다중 선택'));
  await act(async () => {
    fireEvent.click(screen.getByRole('button', { name: '선택 잠금 해제 (1)' }));
  });
  expect(client.unlockSlots).toHaveBeenCalledExactlyOnceWith('studio', ['hero']);
  expect(screen.getByLabelText('hero 다중 선택')).toBeTruthy();
  expect(screen.getByLabelText('other 선택 해제')).toBeTruthy();
});

it('previews GC before deleting in QueueDrawer', async () => {
  const { client } = await openBoardWithOptions([pair('hero')], { queueDrawerOpen: true });
  vi.mocked(client.gcAtelier)
    .mockResolvedValueOnce({
      dry_run: true,
      removed_rejected_files: 3,
      removed_orphan_thumbs: 2,
      removed_temp_sheets: 1,
      freed_bytes: 40960,
    })
    .mockResolvedValueOnce({
      dry_run: false,
      removed_rejected_files: 3,
      removed_orphan_thumbs: 2,
      removed_temp_sheets: 1,
      freed_bytes: 40960,
    });

  await act(async () => {
    fireEvent.click(screen.getByRole('button', { name: '임시 파일 정리' }));
  });
  expect(client.gcAtelier).toHaveBeenCalledExactlyOnceWith('studio', true);
  expect(screen.getByRole('region', { name: '임시 파일 정리 확인' }).textContent).toContain(
    '폐기 후보 3건',
  );

  await act(async () => {
    fireEvent.click(screen.getByRole('button', { name: '정리 실행' }));
  });
  expect(vi.mocked(client.gcAtelier).mock.calls).toEqual([
    ['studio', true],
    ['studio', false],
  ]);
  expect(screen.queryByRole('region', { name: '임시 파일 정리 확인' })).toBeNull();
});

it('ingests an external image from the lightbox and previews the imported candidate after reload', async () => {
  const imported = makeCandidate('cand_ext', '#3', { stage: 'ingest', backend: 'external' });
  const initialSlot = pair('hero');
  const { client, setStudio } = await openBoard(initialSlot);
  vi.mocked(client.pickImageFile).mockResolvedValueOnce('C:/edits/hero_edit.png');
  vi.mocked(client.ingestCandidate).mockImplementationOnce(async () => {
    setStudio([
      {
        ...initialSlot,
        candidates: [a, b, imported],
        selection: { state: 'staged', candidate_id: imported.id },
      },
    ]);
    return {
      ingested_count: 1,
      promoted_waiting_jobs: 0,
      worker_started: false,
      items: [
        {
          slot_id: 'hero',
          candidate_id: imported.id,
          width: 832,
          height: 1216,
          staged: true,
          locked: false,
        },
      ],
    };
  });

  fireEvent.click(screen.getByAltText('hero'));
  fireEvent.click(screen.getByRole('button', { name: '이미지 가져오기' }));
  await act(async () => {
    fireEvent.click(screen.getByRole('button', { name: '파일 선택' }));
  });
  fireEvent.change(screen.getByLabelText('캔버스 맞춤 정책'), { target: { value: 'contain' } });
  fireEvent.click(screen.getByLabelText('편입 후 가승인'));
  await act(async () => {
    fireEvent.click(screen.getByRole('button', { name: '후보로 편입' }));
  });

  expect(client.ingestCandidate).toHaveBeenCalledExactlyOnceWith('studio', 'hero', {
    imagePath: 'C:/edits/hero_edit.png',
    parentCandidateId: 'A',
    canvasFit: 'contain',
    backend: 'external',
    autoStage: true,
  });
  expect(candidateImage()).toBe(imported.abs_path);
  expect(screen.queryByRole('form', { name: '외부 이미지 후보 편입' })).toBeNull();
});

it('keeps non-targets, new selections and failed batches selected', async () => {
  const staged = pair('hero', { state: 'staged', candidate_id: 'A' });
  const other = makeSlot('other', { candidates: [makeCandidate('C', '#1')] });
  const extra = makeSlot('extra', { candidates: [makeCandidate('D', '#1')] });
  const { client } = await openBoard(staged, other, extra);
  const lock = vi.mocked(client.lockSelectedStaged);
  lock.mockRejectedValueOnce(new Error('stale pending pick'));
  fireEvent.click(screen.getByLabelText('hero 다중 선택'));
  fireEvent.click(screen.getByLabelText('other 다중 선택'));
  const button = screen.getByRole('button', { name: '선택 가승인 잠금 (1)' });
  await act(async () => fireEvent.click(button));
  expect(screen.getByRole('alert').textContent).toContain('stale pending pick');
  expect(screen.getByText('2개 슬롯 선택됨')).toBeTruthy();
  const saving = deferred<Awaited<ReturnType<typeof lock>>>();
  lock.mockReturnValueOnce(saving.promise);
  fireEvent.click(button);
  fireEvent.click(screen.getByLabelText('extra 다중 선택'));
  await act(async () => saving.resolve({ locked_count: 1, promoted_waiting_jobs: 0 }));
  expect(lock).toHaveBeenLastCalledWith('studio', { hero: 'A' });
  expect(screen.getByLabelText('hero 다중 선택')).toBeTruthy();
  expect(screen.getByLabelText('other 선택 해제')).toBeTruthy();
  expect(screen.getByLabelText('extra 선택 해제')).toBeTruthy();
});

it('closes the selected batch when its last target disappears instead of changing the scope', async () => {
  const other = makeSlot('other', { candidates: [makeCandidate('C', '#1')] });
  const { client, changed } = await openBoard(pair('hero'), other);
  fireEvent.click(screen.getByLabelText('hero 다중 선택'));
  fireEvent.click(screen.getByRole('button', { name: '선택 생성' }));
  expect(screen.getByRole('tab', { name: '선택됨 (1)', selected: true })).toBeTruthy();
  await changed([other]);
  expect(screen.queryByLabelText('일괄 생성 확인')).toBeNull();
  fireEvent.keyDown(window, { key: 'Enter' });
  expect(candidateImage()).toBe(other.candidates[0].abs_path);
  expect(client.enqueueBatch).not.toHaveBeenCalled();
});
