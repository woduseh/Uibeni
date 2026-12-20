import type { StudioCandidateView, StudioSlotView, StudioSnapshot } from '../types';

export function makeCandidate(
  id: string,
  badge: string,
  overrides: Partial<StudioCandidateView> = {},
): StudioCandidateView {
  return {
    id,
    badge,
    sha256: `sha_${id}`,
    abs_path: `C:/atelier/.uibeni/candidates/${id}.png`,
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

export function makeSlot(id: string, overrides: Partial<StudioSlotView> = {}): StudioSlotView {
  return {
    id,
    role: 'inline',
    profile: 'profiles/nai_v5.yaml',
    export: true,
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

export function makeSnapshot(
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
