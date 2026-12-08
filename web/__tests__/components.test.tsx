// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import type { StudioClient, StudioEventHandlers } from '../client';
import { BatchLaunchPopover } from '../components/BatchLaunchPopover';
import { CropEditor } from '../components/CropEditor';
import { LightboxModal } from '../components/LightboxModal';
import { PreflightModal } from '../components/PreflightModal';
import { SlotBoard } from '../components/SlotBoard';
import { useAtelierSession } from '../hooks/useAtelierSession';
import type {
  ExplainPlanReport,
  ExportReport,
  GcReport,
  PreflightSummary,
  StudioCandidateView,
  StudioSlotView,
  StudioSnapshot,
} from '../types';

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

function makeCandidate(
  id: string,
  badge: string,
  overrides: Partial<StudioCandidateView> = {},
): StudioCandidateView {
  return {
    id,
    badge,
    sha256: `sha_${id}`,
    abs_path: `https://example.invalid/${id}.png`,
    thumb_path: `https://example.invalid/${id}_thumb.webp`,
    width: 832,
    height: 1216,
    seed: 1001,
    backend: 'novelai',
    rejected: false,
    stage: 'final',
    generation_hop: 0,
    parent_candidate_id: null,
    quality_hints: [],
    recipe: { scale: 5.0 },
    created_at: 1_700_000_000_000,
    ...overrides,
  };
}

function makeSlot(id: string, overrides: Partial<StudioSlotView> = {}): StudioSlotView {
  return {
    id,
    role: 'inline',
    profile: 'profiles/nai_v5.yaml',
    output_rel_path: `assets/other/image/${id}.webp`,
    axis_values: {},
    depends_on: [],
    depth: 0,
    is_anchor: false,
    estimated_anlas: 0,
    selection: { state: 'empty' },
    crop: null,
    has_uncertain_job: false,
    has_unreviewed_refine: false,
    active_job_status: null,
    ref_image_path: null,
    ref_label: null,
    rejected_count: 0,
    candidates: [],
    ...overrides,
  };
}

function makeSnapshot(
  workspaceDir: string,
  workspaceName: string,
  slots: StudioSlotView[],
): StudioSnapshot {
  return {
    workspace_dir: workspaceDir,
    workspace_name: workspaceName,
    default_profile: 'profiles/nai_v5.yaml',
    target_bot_dir: '../bot',
    studio_rev: 1,
    axes: {
      emotion: ['Default', 'Smile'],
      outfit: ['Home'],
    },
    total_slots: slots.length,
    anchor_slots: slots.filter((s) => s.is_anchor).length,
    empty_slots: slots.filter((s) => s.selection.state === 'empty').length,
    staged_slots: slots.filter((s) => s.selection.state === 'staged').length,
    locked_slots: slots.filter((s) => s.selection.state === 'locked').length,
    uncertain_slots: slots.filter((s) => s.has_uncertain_job).length,
    estimated_anlas_total: slots.reduce(
      (sum, s) => sum + (s.selection.state === 'empty' ? s.estimated_anlas : 0),
      0,
    ),
    queue: {
      paused: false,
      lease: null,
      live_progress: null,
      live_progress_by_slot: {},
      counts: {
        waiting_anchor: 0,
        queued: 0,
        submitting: 0,
        running: 0,
        cancelling: 0,
        completed: 0,
        failed: 0,
        cancelled: 0,
        uncertain: 0,
      },
      recent_jobs: [],
    },
    slots,
  };
}

function createMockClient(
  snapshotsByDir: Record<string, StudioSnapshot>,
  initialWorkspace: string | null = null,
) {
  let handlers: StudioEventHandlers = {};
  const enqueueBatch = vi.fn(async () => ({ enqueued: 1 }));
  const refineBatch = vi.fn(async () => ({ enqueued: 1 }));
  const rerollSlot = vi.fn(async () => {});
  const rejectCandidate = vi.fn(async () => {});
  const runPreflight = vi.fn(
    async (): Promise<PreflightSummary> => ({
      total_slots: 1,
      estimated_anlas_total: 0,
      preflight_issues: [],
      lint_warnings: [],
    }),
  );
  const explainSlot = vi.fn(
    async (_ws: string, slotId: string): Promise<ExplainPlanReport> => ({
      workspace_name: 'Mock',
      total_slots: 1,
      estimated_anlas_total: 0,
      lint_warning_count: 0,
      slots: [
        {
          slot_id: slotId,
          role: 'inline',
          profile: 'profiles/nai_v5.yaml',
          output_rel_path: `assets/other/image/${slotId}.webp`,
          depends_on: [],
          depth: 0,
          is_anchor: true,
          estimated_anlas: 0,
          vars: {},
          compiled: {
            backend: 'novelai',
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
            base_caption: '1girl, warm smile',
            negative_prompt: 'lowres',
          },
          lint_warnings: [],
        },
      ],
    }),
  );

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
    rejectCandidate,
    unrejectCandidate: vi.fn(async () => ({ restored_count: 1 })),
    listRejected: vi.fn(async () => []),
    rerollSlot,
    enqueueBatch,
    refineBatch,
    runPreflight,
    explainSlot,
    controlBatch: vi.fn(async () => ({ cancelled_pending: 0, cancelled_running: 0 })),
    exportAtelier: vi.fn(async () => ({}) as ExportReport),
    gcAtelier: vi.fn(
      async (): Promise<GcReport> => ({
        dry_run: false,
        removed_rejected_files: 0,
        removed_orphan_thumbs: 0,
        removed_temp_sheets: 0,
        freed_bytes: 0,
      }),
    ),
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
    mocks: { enqueueBatch, refineBatch, rerollSlot, rejectCandidate, runPreflight, explainSlot },
  };
}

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
        livePreviewBySlot={{}}
        liveProgressBySlot={{}}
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
    const onSave = vi.fn(async () => {});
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
        groupSlotCount={2}
        onToggleAutoAdvance={() => {}}
        onSelectCandidate={() => {}}
        onLock={() => {}}
        onUnlock={() => {}}
        onReroll={() => {}}
        onReject={onReject}
        onUnreject={async () => {}}
        onListRejected={async () => []}
        onExplainSlot={onExplainSlot}
        onSaveCrop={async () => {}}
        onSaveCropBatch={async () => {}}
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
        groupSlotCount={2}
        onToggleAutoAdvance={() => {}}
        onSelectCandidate={() => {}}
        onLock={() => {}}
        onUnlock={() => {}}
        onReroll={() => {}}
        onReject={onReject}
        onUnreject={async () => {}}
        onListRejected={async () => []}
        onExplainSlot={onExplainSlot}
        onSaveCrop={async () => {}}
        onSaveCropBatch={async () => {}}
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

    const { client, getHandlers, mocks } = createMockClient(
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
    expect(mocks.rejectCandidate).not.toHaveBeenCalled();
    expect(screen.getByTestId('error-msg').textContent).toContain('잠금');

    fireEvent.click(screen.getByText('reject-non-winner'));
    await waitFor(() => {
      expect(mocks.rejectCandidate).toHaveBeenCalledWith(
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
