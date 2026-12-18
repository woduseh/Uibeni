// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, expect, it, vi } from 'vitest';
import { BatchLaunchPopover } from '../components/BatchLaunchPopover';
import { CropEditor } from '../components/CropEditor';
import { ExportModal } from '../components/ExportModal';
import { LightboxModal } from '../components/LightboxModal';
import { ReviewScopeFilter } from '../components/ReviewScopeFilter';
import { makeCandidate, makeSlot } from './fixtures';

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function showModal() {
    this.setAttribute('open', '');
  };
  HTMLDialogElement.prototype.close = function close() {
    this.removeAttribute('open');
  };
});
afterEach(cleanup);

it('compares parent, original and child without writing selection or losing keyboard modes', () => {
  const src = makeCandidate('src', '#1');
  const edit = makeCandidate('edit', '#1', { parent_candidate_id: src.id, generation_hop: 1 });
  const matte = makeCandidate('matte', '#2', { parent_candidate_id: edit.id, generation_hop: 2 });
  const final = makeCandidate('final', '#3', { parent_candidate_id: matte.id, generation_hop: 3 });
  const other = makeSlot('Original', { candidates: [src] });
  const slot = makeSlot('Edited', { candidates: [edit, matte, final] });
  const onInspect = vi.fn();
  const onSelect = vi.fn();
  const onLock = vi.fn();
  const onReroll = vi.fn();
  render(
    <LightboxModal
      slot={slot}
      allSlots={[other, slot]}
      slotIndex={1}
      totalFiltered={2}
      activeCandidateId={matte.id}
      busy={false}
      maxAnlas={0}
      autoAdvance
      groupSlotCount={1}
      onToggleAutoAdvance={vi.fn()}
      onInspectCandidate={onInspect}
      onSelectCandidate={onSelect}
      onLock={onLock}
      onUnlock={vi.fn()}
      onReroll={onReroll}
      onReject={vi.fn()}
      onUnreject={vi.fn()}
      onListRejected={vi.fn()}
      onSaveCrop={vi.fn()}
      onSaveCropBatch={vi.fn()}
      onNavigate={vi.fn()}
      onClose={vi.fn()}
    />,
  );

  const picker = screen.getByRole('combobox', { name: '비교 기준' });
  expect(screen.getByAltText('기준 이미지 Edited #1').getAttribute('src')).toBe(edit.abs_path);
  fireEvent.change(picker, { target: { value: src.id } });
  fireEvent.keyDown(window, { key: 'w' });
  expect(screen.getByAltText('기준 REF 이미지').getAttribute('src')).toBe(src.abs_path);
  fireEvent.click(screen.getByRole('button', { name: '기준 후보 열기' }));
  expect(onInspect).toHaveBeenCalledWith('Original', src.id);
  fireEvent.change(picker, { target: { value: final.id } });
  fireEvent.keyDown(window, { key: 'o' });
  expect(screen.getByAltText('기준 REF 레이어').getAttribute('src')).toBe(final.abs_path);
  expect(onSelect).not.toHaveBeenCalled();
  fireEvent.keyDown(picker, { key: 'r' });
  fireEvent.keyDown(window, { key: 'r', repeat: true });
  expect(onReroll).not.toHaveBeenCalled();
  fireEvent.keyDown(window, { key: 'Enter' });
  expect(onLock).toHaveBeenCalledWith(matte.id);
  fireEvent.click(screen.getByRole('tab', { name: '크롭' }));
  fireEvent.keyDown(window, { key: 'r' });
  expect(onReroll).not.toHaveBeenCalled();
});

it('keeps the crop draft after single, batch or reset save fails', async () => {
  const save = vi.fn(async () => false);
  render(
    <CropEditor
      slotId="test"
      candidateId="crop"
      imageSrc="crop.png"
      imageWidth={200}
      imageHeight={200}
      initialCrop={null}
      saving={false}
      groupSlotCount={2}
      onSave={save}
      onSaveBatch={save}
    />,
  );
  const width = screen.getByLabelText(/너비 W/) as HTMLInputElement;
  fireEvent.change(width, { target: { value: '0.5' } });
  for (const name of [/프레이밍 저장/, /그룹 전체 적용/, /초기화/]) {
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name }));
    });
    expect(width.value).toBe('0.5');
    expect(screen.getByText('프레이밍 저장 *')).toBeTruthy();
  }
  expect(save).toHaveBeenCalledTimes(3);
});

it('keeps an empty selection or filter from silently expanding a batch to every slot', () => {
  const slot = makeSlot('locked', {
    selection: { state: 'locked', candidate_id: 'c1' },
    publish_state: 'changed',
    anchor_changed: true,
    depends_on: ['source'],
  });
  const slots = [slot, makeSlot('empty')];
  const onChange = vi.fn();
  const onConfirm = vi.fn();
  render(
    <>
      <ReviewScopeFilter slots={slots} scope="all" onChange={onChange} />
      <BatchLaunchPopover
        kind="enqueue"
        allSlots={slots}
        filteredSlots={[slot]}
        selectedSlotIds={new Set([slot.id])}
        hasActiveFilter
        maxAnlas={0}
        busy={false}
        onUpdateMaxAnlas={vi.fn()}
        onConfirm={onConfirm}
        onClose={vi.fn()}
      />
    </>,
  );
  const select = screen.getByRole('combobox', { name: '배포 및 앵커 필터' });
  expect(screen.getByRole('option', { name: '배포 후 변경 (1)' })).toBeTruthy();
  expect(screen.getByRole('option', { name: '앵커 변경 (1)' })).toBeTruthy();
  fireEvent.change(select, { target: { value: 'anchor:source' } });
  expect(onChange).toHaveBeenCalledWith('anchor:source');
  fireEvent.click(screen.getByRole('button', { name: '0장 큐에 등록' }));
  fireEvent.click(screen.getByRole('tab', { name: '현재 필터 (0)' }));
  fireEvent.click(screen.getByRole('button', { name: '0장 큐에 등록' }));
  expect(onConfirm).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole('tab', { name: '전체 미선정 (1)' }));
  fireEvent.click(screen.getByRole('button', { name: '1장 큐에 등록' }));
  expect(onConfirm).toHaveBeenCalledWith(expect.objectContaining({ slotIds: ['empty'] }));
});

it('shows skipped files and the scope of forced re-encoding in the export report', () => {
  const clear = vi.fn();
  render(
    <ExportModal
      workspaceName="test"
      targetBotDir="../bot"
      lockedSlots={0}
      stagedSlots={0}
      busy={false}
      report={{
        dry_run: true,
        include_staged: false,
        target_bot_dir: '../bot',
        exported_count: 0,
        unchanged_count: 0,
        skipped_empty_count: 1,
        skipped_staged_count: 0,
        uimori_staged_count: 0,
        catalog: {
          workspace_name: 'test',
          inline_assets: [],
          icon_asset: null,
          missing_slots: [],
          axes_summary: {},
          uifumi_lorebook_block: '',
        },
        items: [],
        warnings: ['외부에서 편집한 이미지 Hero.webp를 유지했어요.'],
      }}
      onRunExport={vi.fn()}
      onClearReport={clear}
      onClose={vi.fn()}
    />,
  );
  expect(screen.getByRole('list', { name: '배포 경고' }).textContent).toContain('Hero.webp');
  expect(screen.getByText(/외부에서 수정한 파일은 보호해요/)).toBeTruthy();
  fireEvent.click(screen.getByLabelText(/다시 인코딩/));
  expect(clear).toHaveBeenCalledOnce();
});
