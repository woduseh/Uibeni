// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { BatchLaunchPopover } from '../components/BatchLaunchPopover';
import { CropEditor } from '../components/CropEditor';
import { ExportModal } from '../components/ExportModal';
import { LightboxModal } from '../components/LightboxModal';
import { PreflightModal } from '../components/PreflightModal';
import { SlotBoard } from '../components/SlotBoard';
import { makeCandidate, makeSlot } from './fixtures';

beforeAll(() => {
  if (typeof HTMLDialogElement !== 'undefined') {
    HTMLDialogElement.prototype.showModal = function showModal() {
      this.setAttribute('open', '');
    };
    HTMLDialogElement.prototype.close = function close() {
      this.removeAttribute('open');
    };
  }
  if (typeof Element !== 'undefined' && !Element.prototype.scrollIntoView) {
    Element.prototype.scrollIntoView = () => {};
  }
});

afterEach(() => {
  cleanup();
});

describe('Studio UI regression suite', () => {
  it('renders colAxis value (emotion) on matrix cards even when Rust BTreeMap serializes keys alphabetically', () => {
    const slots = [
      makeSlot('Char_Home_Default', {
        axis_values: { emotion: 'Default', outfit: 'Home' },
        is_anchor: true,
        candidates: [makeCandidate('c1', '#1', { width: 1024, height: 1024 })],
        crop: { x: 0.1, y: 0.1, w: 0.5, h: 0.5 },
      }),
      makeSlot('Char_Home_Smile', {
        axis_values: { emotion: 'Smile', outfit: 'Home' },
        candidates: [makeCandidate('c2', '#1')],
      }),
    ];

    const { container } = render(
      <SlotBoard
        slots={slots}
        allSlots={slots}
        axes={{ emotion: ['Default', 'Smile'], outfit: ['Home'] }}
        viewMode="matrix"
        density="m"
        rowAxis="outfit"
        colAxis="emotion"
        focusedSlotId={null}
        previewCandidateBySlot={{}}
        onChangeRowAxis={() => {}}
        onChangeColAxis={() => {}}
        onPreviewCandidate={() => {}}
        onFocusSlot={() => {}}
        onOpenSlot={() => {}}
      />,
    );

    const cardHeadings = Array.from(container.querySelectorAll('.slot-tile .tile-id')).map((el) =>
      el.textContent?.trim(),
    );
    expect(cardHeadings).toEqual(['Default', 'Smile']);

    const cropPreview = container.querySelector('.tile-crop-preview') as HTMLElement | null;
    expect(cropPreview).not.toBeNull();
    expect(Number(cropPreview?.dataset.cropAspect)).toBeCloseTo(1, 3);
    const cropImg = cropPreview?.querySelector('img') as HTMLImageElement | null;
    expect(cropImg?.style.width).toBe('200%');
    expect(cropImg?.style.left).toBe('-20%');
  });

  it('preserves dirty CropEditor edits when background snapshot reloads pass a new initialCrop reference', () => {
    const onSave = vi.fn(async () => true);
    const { rerender } = render(
      <CropEditor
        slotId="Slot_A"
        candidateId="cand_1"
        imageSrc="https://example.invalid/cand_1.png"
        imageWidth={832}
        imageHeight={1216}
        initialCrop={{ x: 0.1, y: 0.1, w: 0.8, h: 0.8 }}
        saving={false}
        onSave={onSave}
      />,
    );

    const xSlider = screen.getByLabelText(/가로 X/i) as HTMLInputElement;
    fireEvent.change(xSlider, { target: { value: '0.18' } });
    expect(Number(xSlider.value)).toBeCloseTo(0.18, 2);

    rerender(
      <CropEditor
        slotId="Slot_A"
        candidateId="cand_1"
        imageSrc="https://example.invalid/cand_1.png"
        imageWidth={832}
        imageHeight={1216}
        initialCrop={{ x: 0.1, y: 0.1, w: 0.8, h: 0.8 }}
        saving={false}
        onSave={onSave}
      />,
    );
    expect(Number(xSlider.value)).toBeCloseTo(0.18, 2);

    rerender(
      <CropEditor
        slotId="Slot_B"
        candidateId="cand_2"
        imageSrc="https://example.invalid/cand_2.png"
        imageWidth={832}
        imageHeight={1216}
        initialCrop={{ x: 0.05, y: 0.05, w: 0.9, h: 0.9 }}
        saving={false}
        onSave={onSave}
      />,
    );
    expect(Number(xSlider.value)).toBeCloseTo(0.05, 2);
  });

  it('keeps LightboxModal preferences across slot switches, guards crop shortcuts, allows rejecting non-winner on locked slot, and shows Prompt tab', async () => {
    const slotA = makeSlot('Slot_A', {
      ref_image_path: 'https://example.invalid/ref.png',
      selection: { state: 'locked', candidate_id: 'c_a1' },
      candidates: [makeCandidate('c_a1', '#1'), makeCandidate('c_a2', '#2')],
    });
    const slotB = makeSlot('Slot_B', {
      ref_image_path: 'https://example.invalid/ref.png',
      candidates: [makeCandidate('c_b1', '#1')],
    });
    const onReject = vi.fn();
    const onExplainSlot = vi.fn(async () => ({
      slot_id: 'Slot_B',
      role: 'inline' as const,
      profile: 'profiles/nai_v5.yaml',
      output_rel_path: 'assets/other/image/Slot_B.webp',
      depends_on: [],
      depth: 0,
      is_anchor: false,
      estimated_anlas: 0,
      vars: {},
      compiled: {
        backend: 'novelai' as const,
        model: 'nai-diffusion-5-full',
        effective_model: 'nai-diffusion-5-full',
        width: 832,
        height: 1216,
        steps: 28,
        effective_steps: 28,
        scale: 5.0,
        sampler: 'k_euler_ancestral',
        noise_schedule: 'karras',
        cfg_rescale: 0.25,
        quality_toggle: true,
        uc_preset: 0,
        variety_plus: true,
        base_caption: '1girl, studio portrait',
        negative_prompt: 'blurry',
      },
      lint_warnings: [
        {
          slot_id: 'Slot_B',
          scope: 'base_caption',
          code: 'TAG_TYPO',
          tag: 'smle',
          message: 'unknown tag smle',
          suggestions: ['smile'],
        },
      ],
    }));

    const { rerender } = render(
      <LightboxModal
        slot={slotA}
        slotIndex={0}
        totalFiltered={2}
        activeCandidateId="c_a2"
        busy={false}
        maxAnlas={0}
        autoAdvance
        stageOnClick={false}
        groupSlotCount={2}
        onToggleAutoAdvance={() => {}}
        onToggleStageOnClick={() => {}}
        onSelectCandidate={() => {}}
        onStage={() => {}}
        onUnstage={() => {}}
        onLock={() => {}}
        onUnlock={() => {}}
        onReroll={() => {}}
        onReject={onReject}
        onUnreject={async () => {}}
        onListRejected={async () => []}
        onExplainSlot={onExplainSlot}
        onSaveCrop={async () => true}
        onSaveCropBatch={async () => true}
        onNavigate={() => {}}
        onClose={() => {}}
      />,
    );

    const rejectBtn = screen.getByRole('button', { name: /폐기 \(X\)/i });
    fireEvent.click(rejectBtn);
    expect(onReject).toHaveBeenCalledWith('c_a2');

    fireEvent.click(screen.getByRole('tab', { name: '와이프' }));
    fireEvent.click(screen.getByRole('tab', { name: '알파' }));
    fireEvent.click(screen.getByRole('button', { name: '레시피 및 파라미터 비교' }));

    rerender(
      <LightboxModal
        slot={slotB}
        slotIndex={1}
        totalFiltered={2}
        activeCandidateId="c_b1"
        busy={false}
        maxAnlas={0}
        autoAdvance
        stageOnClick={false}
        groupSlotCount={2}
        onToggleAutoAdvance={() => {}}
        onToggleStageOnClick={() => {}}
        onSelectCandidate={() => {}}
        onStage={() => {}}
        onUnstage={() => {}}
        onLock={() => {}}
        onUnlock={() => {}}
        onReroll={() => {}}
        onReject={onReject}
        onUnreject={async () => {}}
        onListRejected={async () => []}
        onExplainSlot={onExplainSlot}
        onSaveCrop={async () => true}
        onSaveCropBatch={async () => true}
        onNavigate={() => {}}
        onClose={() => {}}
      />,
    );

    expect(screen.getByRole('tab', { name: '와이프' }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByRole('tab', { name: '알파' }).getAttribute('aria-selected')).toBe('true');

    fireEvent.click(screen.getByRole('tab', { name: '프롬프트 · 린트' }));
    await waitFor(() => {
      expect(screen.getByText(/studio portrait/)).toBeTruthy();
      expect(screen.getByText(/TAG_TYPO/)).toBeTruthy();
    });

    fireEvent.click(screen.getByRole('tab', { name: '크롭' }));
    expect(screen.getByRole('tab', { name: '크롭' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(window, { key: 'g' });
    fireEvent.keyDown(window, { key: 'w' });
    expect(screen.getByRole('tab', { name: '크롭' }).getAttribute('aria-selected')).toBe('true');
  });

  it('displays tag lint warnings in PreflightModal instead of showing all-clear', () => {
    render(
      <PreflightModal
        workspaceName="LintCheck"
        loading={false}
        summary={{
          total_slots: 2,
          estimated_anlas_total: 0,
          preflight_issues: [],
          lint_warnings: [
            {
              slot_id: 'Char_Home_Smile',
              scope: 'base_caption',
              code: 'POS_NEG_CONFLICT',
              tag: 'blush',
              message: "'blush' appears in both positive and negative prompt",
              suggestions: [],
            },
          ],
        }}
        onRerun={() => {}}
        onClose={() => {}}
      />,
    );

    expect(screen.getByText(/태그 린트 1건/)).toBeTruthy();
    expect(screen.getByText(/POS_NEG_CONFLICT/)).toBeTruthy();
    expect(
      screen.queryByText(
        /모든 프로필·정적 참조 파일·ComfyUI 노드\/모델·프롬프트 태그 점검을 통과했어요/,
      ),
    ).toBeNull();
  });

  it('switches PreflightModal between preflight, doctor integrity, and backend env status tabs', () => {
    const onRerun = vi.fn();
    const onRunDoctor = vi.fn();
    const onRunEnvStatus = vi.fn();
    const { rerender } = render(
      <PreflightModal
        workspaceName="DiagCheck"
        loading={false}
        summary={{ total_slots: 2, estimated_anlas_total: 0, preflight_issues: [] }}
        doctorLoading={false}
        doctorReport={null}
        envLoading={false}
        envStatus={null}
        onRerun={onRerun}
        onRunDoctor={onRunDoctor}
        onRunEnvStatus={onRunEnvStatus}
        onClose={() => {}}
      />,
    );

    fireEvent.click(screen.getByRole('tab', { name: '무결성 점검' }));
    expect(onRunDoctor).toHaveBeenCalledTimes(1);

    rerender(
      <PreflightModal
        workspaceName="DiagCheck"
        loading={false}
        summary={{ total_slots: 2, estimated_anlas_total: 0, preflight_issues: [] }}
        doctorLoading={false}
        doctorReport={{
          slots: 2,
          candidates: 3,
          selections: 1,
          verified_outputs: 1,
          unverified_outputs: 0,
          unscoped_ledger_entries: 0,
          unregistered_originals: ['candidates/Hero/extra.png'],
          errors: [],
          warnings: ['배포본 1건 미확인'],
        }}
        envLoading={false}
        envStatus={{
          novelai: {
            configured: true,
            source: 'wincred',
            reachable: true,
            account: {
              tier: 'Opus',
              active: true,
              anlas: { subscription: 10000, purchased: 500 },
              usage: { percent: 12, seconds_until_next_percent: 30 },
            },
          },
          comfyui: {
            url: 'http://127.0.0.1:8188',
            reachable: true,
            system: {
              comfyui_version: '0.3.20',
              python_version: '3.12',
              devices: [{ name: 'RTX 4090', vram_total: 24 * 1024 ** 3 }],
            },
          },
        }}
        onRerun={onRerun}
        onRunDoctor={onRunDoctor}
        onRunEnvStatus={onRunEnvStatus}
        onClose={() => {}}
      />,
    );

    expect(screen.getByText(/candidates\/Hero\/extra\.png/)).toBeTruthy();
    expect(screen.getByText(/배포본 1건 미확인/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: /다시 점검/ }));
    expect(onRunDoctor).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByRole('tab', { name: '백엔드 상태' }));
    expect(screen.getByText(/잔여 10500 Anlas/)).toBeTruthy();
    expect(screen.getByText(/RTX 4090/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: /다시 점검/ }));
    expect(onRunEnvStatus).toHaveBeenCalledTimes(1);
    expect(onRerun).not.toHaveBeenCalled();
  });

  it('passes target, targetDir override, and overwriteExternal options from ExportModal', async () => {
    const onRunExport = vi.fn(async () => {});
    const onClearReport = vi.fn();
    render(
      <ExportModal
        workspaceName="MultiTarget"
        targetBotDir="../bot"
        availableTargets={['bot', 'showcase']}
        lockedSlots={2}
        stagedSlots={1}
        busy={false}
        report={null}
        onClearReport={onClearReport}
        onPickFolder={async () => 'D:/custom-export'}
        onRunExport={onRunExport}
        onClose={() => {}}
      />,
    );

    fireEvent.change(screen.getByLabelText('배포 타겟 선택'), { target: { value: 'showcase' } });
    fireEvent.click(screen.getByRole('button', { name: '폴더' }));
    await waitFor(() => {
      expect((screen.getByLabelText('배포 대상 폴더 오버라이드') as HTMLInputElement).value).toBe(
        'D:/custom-export',
      );
    });
    fireEvent.click(screen.getByLabelText('외부에서 수정·미추적된 파일도 덮어쓰기'));
    fireEvent.click(screen.getByRole('button', { name: '타겟 폴더로 배포' }));
    expect(onRunExport).toHaveBeenCalledWith({
      includeStaged: false,
      dryRun: false,
      force: false,
      pruneOrphans: false,
      overwriteExternal: true,
      target: 'showcase',
      targetDir: 'D:/custom-export',
    });
  });

  it('confirms batch enqueue scope, samples, and Anlas budget inside BatchLaunchPopover', () => {
    const slots = [
      makeSlot('Char_Home_Default', { estimated_anlas: 10, selection: { state: 'empty' } }),
      makeSlot('Char_Home_Smile', { estimated_anlas: 10, selection: { state: 'empty' } }),
      makeSlot('Char_School_Default', { estimated_anlas: 10, selection: { state: 'empty' } }),
    ];
    const onConfirm = vi.fn();
    const onUpdateMaxAnlas = vi.fn();

    const { rerender } = render(
      <BatchLaunchPopover
        kind="enqueue"
        allSlots={slots}
        filteredSlots={slots.slice(0, 2)}
        selectedSlotIds={new Set()}
        hasActiveFilter
        maxAnlas={0}
        busy={false}
        onUpdateMaxAnlas={onUpdateMaxAnlas}
        onConfirm={onConfirm}
        onClose={() => {}}
      />,
    );

    expect(screen.getByRole('tab', { name: '현재 필터 (2)' }).getAttribute('aria-selected')).toBe(
      'true',
    );
    fireEvent.click(screen.getByRole('tab', { name: '2장' }));
    const confirmBtn = screen.getByRole('button', { name: /4장 큐에 등록/ }) as HTMLButtonElement;
    expect(confirmBtn.disabled).toBe(true);

    fireEvent.click(screen.getByRole('button', { name: /상한을 40로 올리기/ }));
    expect(onUpdateMaxAnlas).toHaveBeenCalledWith(40);

    rerender(
      <BatchLaunchPopover
        kind="enqueue"
        allSlots={slots}
        filteredSlots={slots.slice(0, 2)}
        selectedSlotIds={new Set()}
        hasActiveFilter
        maxAnlas={40}
        busy={false}
        onUpdateMaxAnlas={onUpdateMaxAnlas}
        onConfirm={onConfirm}
        onClose={() => {}}
      />,
    );
    fireEvent.click(screen.getByRole('button', { name: /4장 큐에 등록/ }));
    expect(onConfirm).toHaveBeenCalledWith({
      slotIds: ['Char_Home_Default', 'Char_Home_Smile'],
      samplesPerSlot: 2,
      maxAnlas: 40,
    });
  });

  it('allows launching large (>64) batches in BatchLaunchPopover after showing soft warning', () => {
    const manySlots = Array.from({ length: 20 }, (_, i) =>
      makeSlot(`Slot_${i}`, { estimated_anlas: 0, selection: { state: 'empty' } }),
    );
    const onConfirm = vi.fn();

    render(
      <BatchLaunchPopover
        kind="enqueue"
        allSlots={manySlots}
        filteredSlots={manySlots}
        selectedSlotIds={new Set()}
        hasActiveFilter={false}
        maxAnlas={0}
        busy={false}
        onUpdateMaxAnlas={() => {}}
        onConfirm={onConfirm}
        onClose={() => {}}
      />,
    );

    fireEvent.click(screen.getByRole('tab', { name: '4장' }));
    expect(screen.getByText(/대량 배치\(80장\)입니다/)).toBeTruthy();
    const confirmBtn = screen.getByRole('button', { name: /80장 큐에 등록/ }) as HTMLButtonElement;
    expect(confirmBtn.disabled).toBe(false);

    fireEvent.click(confirmBtn);
    expect(onConfirm).toHaveBeenCalledWith({
      slotIds: manySlots.map((s) => s.id),
      samplesPerSlot: 4,
      maxAnlas: 0,
      maxImages: 80,
    });
  });

  it('groups multi-1D-axis slots into labeled sections in matrix view without falling back to ungrouped grid', () => {
    const slots = [
      makeSlot('BG_Town', {
        axis_values: { bg_scenes: 'Town' },
        selection: { state: 'locked', candidate_id: 'c_bg' },
        candidates: [makeCandidate('c_bg', '#1')],
      }),
      makeSlot('CG_Ending', {
        axis_values: { solo_cgs: 'Ending' },
        selection: { state: 'staged', candidate_id: 'c_cg' },
        candidates: [makeCandidate('c_cg', '#1')],
      }),
      makeSlot('Icon_Main', { role: 'icon' }),
    ];

    const { container } = render(
      <SlotBoard
        slots={slots}
        allSlots={slots}
        axes={{ bg_scenes: ['Town'], solo_cgs: ['Ending'] }}
        viewMode="matrix"
        density="m"
        rowAxis=""
        colAxis=""
        focusedSlotId={null}
        previewCandidateBySlot={{}}
        onChangeRowAxis={() => {}}
        onChangeColAxis={() => {}}
        onPreviewCandidate={() => {}}
        onFocusSlot={() => {}}
        onOpenSlot={() => {}}
      />,
    );

    const headings = Array.from(container.querySelectorAll('.section-heading')).map((el) =>
      el.textContent?.trim(),
    );
    expect(headings).toEqual([
      'bg_scenes (1/1 잠금)',
      'solo_cgs (0/1 잠금)',
      '단독 · 아이콘 슬롯 (0/1 잠금)',
    ]);
  });
});
