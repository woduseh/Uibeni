import {
  controlBatch,
  enqueueBatch,
  exportAtelier,
  gcAtelier,
  getInitialWorkspace,
  initWorkspace,
  isTauriRuntime,
  listRejected,
  loadPlanPreflight,
  loadStudioSnapshot,
  lockAllStaged,
  lockPick,
  pickAtelierFolder,
  refineBatch,
  rejectCandidate,
  rerollSlot,
  setCropBatch,
  setSlotCrop,
  stagePick,
  subscribeAtelierChanges,
  subscribeAtelierJob,
  subscribeAtelierPreview,
  subscribeAtelierProgress,
  subscribeAtelierThumbsReady,
  unlockSlot,
  unrejectCandidate,
} from './api';
import { recalcSnapshot, slotSelectionCandidateId } from './boardLogic';
import {
  createDemoLivePreview,
  createDemoPreflightIssues,
  createDemoRejectedMap,
  createDemoSnapshot,
} from './demoData';
import type {
  CropRect,
  ExportReport,
  GcReport,
  LivePreviewEvent,
  LiveProgressInfo,
  PreflightSummary,
  RerollOptions,
  StudioCandidateView,
  StudioSnapshot,
  ThumbsReadyItem,
} from './types';

export interface StudioEventHandlers {
  onChanged?: (payload: { workspaceDir: string; changedPaths: string[] }) => void;
  onProgress?: (payload: { workspaceDir: string; progress: LiveProgressInfo | null }) => void;
  onPreview?: (payload: { workspaceDir: string; preview: LivePreviewEvent }) => void;
  onThumbsReady?: (payload: { workspaceDir: string; thumbs: ThumbsReadyItem[] }) => void;
  onJob?: (payload: { workspaceDir: string; job: Record<string, unknown> }) => void;
}

export interface StudioClient {
  readonly isDesktop: boolean;
  getInitialWorkspace(): Promise<string | null>;
  pickFolder(): Promise<string | null>;
  loadSnapshot(workspaceDir: string): Promise<StudioSnapshot>;
  initWorkspace(
    dir: string,
    name: string,
    targetBotDir: string | null,
    preset: string,
  ): Promise<{ workspace_dir: string; manifest_path: string }>;
  stagePick(workspaceDir: string, slotId: string, candidateId: string): Promise<void>;
  lockPick(workspaceDir: string, slotId: string, candidateId: string): Promise<void>;
  lockAllStaged(
    workspaceDir: string,
  ): Promise<{ locked_count: number; promoted_waiting_jobs: number }>;
  unlockSlot(workspaceDir: string, slotId: string): Promise<void>;
  setSlotCrop(workspaceDir: string, slotId: string, crop: CropRect | null): Promise<void>;
  setCropBatch(
    workspaceDir: string,
    slotIds: string[],
    crop: CropRect | null,
  ): Promise<{ updated_count: number }>;
  rejectCandidate(workspaceDir: string, slotId: string, candidateId: string): Promise<void>;
  unrejectCandidate(
    workspaceDir: string,
    slotId: string,
    candidateId: string,
  ): Promise<{ restored_count: number }>;
  listRejected(workspaceDir: string, slotId: string): Promise<StudioCandidateView[]>;
  rerollSlot(workspaceDir: string, slotId: string, options: RerollOptions): Promise<void>;
  enqueueBatch(
    workspaceDir: string,
    options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number },
  ): Promise<{ enqueued: number; message?: string }>;
  refineBatch(
    workspaceDir: string,
    options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number },
  ): Promise<{ enqueued: number; message?: string }>;
  runPreflight(workspaceDir: string): Promise<PreflightSummary>;
  controlBatch(
    workspaceDir: string,
    action: 'pause' | 'resume' | 'cancel' | 'recover',
    opts?: { acknowledgeDiscard?: boolean; slotIds?: string[] },
  ): Promise<Record<string, unknown>>;
  exportAtelier(
    workspaceDir: string,
    opts: { includeStaged: boolean; dryRun: boolean; force: boolean; pruneOrphans: boolean },
  ): Promise<ExportReport>;
  gcAtelier(workspaceDir: string, dryRun?: boolean): Promise<GcReport>;
  subscribeEvents(handlers: StudioEventHandlers): Promise<(() => void) | null>;
}

export class TauriStudioClient implements StudioClient {
  readonly isDesktop = true;

  getInitialWorkspace() {
    return getInitialWorkspace();
  }

  pickFolder() {
    return pickAtelierFolder();
  }

  loadSnapshot(workspaceDir: string) {
    return loadStudioSnapshot(workspaceDir);
  }

  initWorkspace(dir: string, name: string, targetBotDir: string | null, preset: string) {
    return initWorkspace(dir, name, targetBotDir, preset);
  }

  stagePick(workspaceDir: string, slotId: string, candidateId: string) {
    return stagePick(workspaceDir, slotId, candidateId);
  }

  lockPick(workspaceDir: string, slotId: string, candidateId: string) {
    return lockPick(workspaceDir, slotId, candidateId);
  }

  lockAllStaged(workspaceDir: string) {
    return lockAllStaged(workspaceDir);
  }

  unlockSlot(workspaceDir: string, slotId: string) {
    return unlockSlot(workspaceDir, slotId);
  }

  setSlotCrop(workspaceDir: string, slotId: string, crop: CropRect | null) {
    return setSlotCrop(workspaceDir, slotId, crop);
  }

  setCropBatch(workspaceDir: string, slotIds: string[], crop: CropRect | null) {
    return setCropBatch(workspaceDir, slotIds, crop);
  }

  rejectCandidate(workspaceDir: string, slotId: string, candidateId: string) {
    return rejectCandidate(workspaceDir, slotId, candidateId);
  }

  unrejectCandidate(workspaceDir: string, slotId: string, candidateId: string) {
    return unrejectCandidate(workspaceDir, slotId, candidateId);
  }

  listRejected(workspaceDir: string, slotId: string) {
    return listRejected(workspaceDir, slotId);
  }

  rerollSlot(workspaceDir: string, slotId: string, options: RerollOptions) {
    return rerollSlot(workspaceDir, slotId, options);
  }

  enqueueBatch(
    workspaceDir: string,
    options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number },
  ) {
    return enqueueBatch(workspaceDir, options);
  }

  refineBatch(
    workspaceDir: string,
    options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number },
  ) {
    return refineBatch(workspaceDir, options);
  }

  runPreflight(workspaceDir: string) {
    return loadPlanPreflight(workspaceDir);
  }

  controlBatch(
    workspaceDir: string,
    action: 'pause' | 'resume' | 'cancel' | 'recover',
    opts?: { acknowledgeDiscard?: boolean; slotIds?: string[] },
  ) {
    return controlBatch(workspaceDir, action, opts);
  }

  exportAtelier(
    workspaceDir: string,
    opts: { includeStaged: boolean; dryRun: boolean; force: boolean; pruneOrphans: boolean },
  ) {
    return exportAtelier(
      workspaceDir,
      opts.includeStaged,
      opts.dryRun,
      opts.force,
      opts.pruneOrphans,
    );
  }

  gcAtelier(workspaceDir: string, dryRun = false) {
    return gcAtelier(workspaceDir, dryRun);
  }

  async subscribeEvents(handlers: StudioEventHandlers): Promise<(() => void) | null> {
    const unsubs: Array<() => void> = [];
    if (handlers.onChanged) {
      const fn = await subscribeAtelierChanges(handlers.onChanged);
      if (fn) unsubs.push(fn);
    }
    if (handlers.onProgress) {
      const fn = await subscribeAtelierProgress(handlers.onProgress);
      if (fn) unsubs.push(fn);
    }
    if (handlers.onPreview) {
      const fn = await subscribeAtelierPreview(handlers.onPreview);
      if (fn) unsubs.push(fn);
    }
    if (handlers.onThumbsReady) {
      const fn = await subscribeAtelierThumbsReady(handlers.onThumbsReady);
      if (fn) unsubs.push(fn);
    }
    if (handlers.onJob) {
      const fn = await subscribeAtelierJob(handlers.onJob);
      if (fn) unsubs.push(fn);
    }
    if (unsubs.length === 0) return null;
    return () => {
      for (const fn of unsubs) {
        fn();
      }
    };
  }
}

function cloneSnap(snap: StudioSnapshot): StudioSnapshot {
  return structuredClone(snap);
}

export class DemoStudioClient implements StudioClient {
  readonly isDesktop = false;
  private snapshot: StudioSnapshot;
  private rejectedBySlot: Record<string, StudioCandidateView[]>;
  private initialPreview: LivePreviewEvent | null;

  constructor(initial?: StudioSnapshot) {
    this.snapshot = initial ? cloneSnap(initial) : createDemoSnapshot();
    this.rejectedBySlot = createDemoRejectedMap();
    this.initialPreview = createDemoLivePreview();
  }

  async getInitialWorkspace() {
    return this.snapshot.workspace_dir;
  }

  async pickFolder() {
    return null;
  }

  async loadSnapshot(_workspaceDir: string) {
    return cloneSnap(this.snapshot);
  }

  async initWorkspace(dir: string, name: string, targetBotDir: string | null, _preset: string) {
    this.snapshot = {
      ...this.snapshot,
      workspace_dir: dir,
      workspace_name: name,
      target_bot_dir: targetBotDir,
      studio_rev: this.snapshot.studio_rev + 1,
    };
    return { workspace_dir: dir, manifest_path: `${dir}\\uibeni.yaml` };
  }

  async stagePick(_workspaceDir: string, slotId: string, candidateId: string) {
    this.snapshot = recalcSnapshot({
      ...this.snapshot,
      studio_rev: this.snapshot.studio_rev + 1,
      slots: this.snapshot.slots.map((s) =>
        s.id === slotId && s.selection.state !== 'locked'
          ? { ...s, selection: { state: 'staged', candidate_id: candidateId } }
          : s,
      ),
    });
  }

  async lockPick(_workspaceDir: string, slotId: string, candidateId: string) {
    const slot = this.snapshot.slots.find((s) => s.id === slotId);
    const picked = slot?.candidates.find((c) => c.id === candidateId);
    this.snapshot = recalcSnapshot({
      ...this.snapshot,
      studio_rev: this.snapshot.studio_rev + 1,
      slots: this.snapshot.slots.map((s) => {
        if (s.id === slotId) {
          return { ...s, selection: { state: 'locked', candidate_id: candidateId } };
        }
        if (picked && s.depends_on.includes(slotId)) {
          return { ...s, ref_image_path: picked.abs_path, ref_label: slotId };
        }
        return s;
      }),
    });
  }

  async lockAllStaged(_workspaceDir: string) {
    let lockedCount = 0;
    this.snapshot = recalcSnapshot({
      ...this.snapshot,
      studio_rev: this.snapshot.studio_rev + 1,
      slots: this.snapshot.slots.map((s) => {
        if (s.selection.state === 'staged') {
          lockedCount += 1;
          return {
            ...s,
            selection: { state: 'locked', candidate_id: s.selection.candidate_id },
          };
        }
        return s;
      }),
    });
    return { locked_count: lockedCount, promoted_waiting_jobs: 0 };
  }

  async unlockSlot(_workspaceDir: string, slotId: string) {
    this.snapshot = recalcSnapshot({
      ...this.snapshot,
      studio_rev: this.snapshot.studio_rev + 1,
      slots: this.snapshot.slots.map((s) =>
        s.id === slotId && s.selection.state === 'locked'
          ? { ...s, selection: { state: 'staged', candidate_id: s.selection.candidate_id } }
          : s,
      ),
    });
  }

  async setSlotCrop(_workspaceDir: string, slotId: string, crop: CropRect | null) {
    this.snapshot = {
      ...this.snapshot,
      studio_rev: this.snapshot.studio_rev + 1,
      slots: this.snapshot.slots.map((s) => (s.id === slotId ? { ...s, crop } : s)),
    };
  }

  async setCropBatch(_workspaceDir: string, slotIds: string[], crop: CropRect | null) {
    const idSet = new Set(slotIds);
    let updated = 0;
    this.snapshot = {
      ...this.snapshot,
      studio_rev: this.snapshot.studio_rev + 1,
      slots: this.snapshot.slots.map((s) => {
        if (idSet.has(s.id)) {
          updated += 1;
          return { ...s, crop };
        }
        return s;
      }),
    };
    return { updated_count: updated };
  }

  async rejectCandidate(_workspaceDir: string, slotId: string, candidateId: string) {
    const slot = this.snapshot.slots.find((s) => s.id === slotId);
    if (!slot) throw new Error(`slot '${slotId}' not found`);
    if (slot.selection.state === 'locked') {
      throw new Error(`slot '${slotId}' is locked`);
    }
    const target = slot.candidates.find((c) => c.id === candidateId);
    if (!target) return;

    const bucket = this.rejectedBySlot[slotId] ?? [];
    this.rejectedBySlot[slotId] = [
      ...bucket,
      { ...target, rejected: true, badge: `X${bucket.length + 1}` },
    ];

    this.snapshot = recalcSnapshot({
      ...this.snapshot,
      studio_rev: this.snapshot.studio_rev + 1,
      slots: this.snapshot.slots.map((s) => {
        if (s.id !== slotId) return s;
        const remaining = s.candidates
          .filter((c) => c.id !== candidateId)
          .map((c, idx) => ({ ...c, badge: `#${idx + 1}` }));
        const resetSel = s.selection.state === 'staged' && s.selection.candidate_id === candidateId;
        return {
          ...s,
          candidates: remaining,
          rejected_count: this.rejectedBySlot[slotId]?.length ?? s.rejected_count + 1,
          selection: resetSel ? { state: 'empty' } : s.selection,
        };
      }),
    });
  }

  async unrejectCandidate(_workspaceDir: string, slotId: string, candidateId: string) {
    const bucket = this.rejectedBySlot[slotId] ?? [];
    const target = bucket.find((c) => c.id === candidateId);
    if (!target) return { restored_count: 0 };

    const remainingRejected = bucket
      .filter((c) => c.id !== candidateId)
      .map((c, idx) => ({ ...c, badge: `X${idx + 1}` }));
    this.rejectedBySlot[slotId] = remainingRejected;

    this.snapshot = recalcSnapshot({
      ...this.snapshot,
      studio_rev: this.snapshot.studio_rev + 1,
      slots: this.snapshot.slots.map((s) => {
        if (s.id !== slotId) return s;
        const restored = [...s.candidates, { ...target, rejected: false }]
          .sort((a, b) => a.created_at - b.created_at)
          .map((c, idx) => ({ ...c, badge: `#${idx + 1}` }));
        return {
          ...s,
          candidates: restored,
          rejected_count: remainingRejected.length,
        };
      }),
    });
    return { restored_count: 1 };
  }

  async listRejected(_workspaceDir: string, slotId: string) {
    return structuredClone(this.rejectedBySlot[slotId] ?? []);
  }

  async rerollSlot(_workspaceDir: string, slotId: string, options: RerollOptions) {
    const slot = this.snapshot.slots.find((s) => s.id === slotId);
    if (!slot) throw new Error(`slot '${slotId}' not found`);
    if (slot.selection.state === 'locked') {
      throw new Error(`${slotId} 슬롯은 잠금 상태입니다. 먼저 잠금을 해제해 주세요.`);
    }
    const samples = Math.max(1, options.samplesPerSlot ?? 1);
    const est = slot.estimated_anlas * samples;
    if (est > options.maxAnlas) {
      throw new Error(
        `${slotId} 리롤에는 예상 ${est} Anlas가 필요합니다. Anlas 상한(${options.maxAnlas})을 올려 주세요.`,
      );
    }
    const now = Date.now();
    const seed = options.seed ?? Math.floor(Math.random() * 900_000 + 100_000);
    const newJob = {
      id: `job_demo_${now}`,
      batch_id: `batch_demo_${now}`,
      slot_id: slotId,
      profile_path: slot.profile ?? 'profiles/default.yaml',
      backend: slot.candidates[0]?.backend ?? 'novelai',
      sample_index: 1,
      seed,
      status: 'queued' as const,
      depends_on: slot.depends_on,
      estimated_anlas: est,
      batch_size: samples,
      stage: 'final',
      parent_candidate_id: null,
      params_override: options.paramsOverride ?? null,
      remote_job_id: null,
      candidate_id: null,
      error_code: null,
      error_message: null,
      diagnostic: null,
      created_at: now,
      updated_at: now,
    };

    this.snapshot = recalcSnapshot({
      ...this.snapshot,
      studio_rev: this.snapshot.studio_rev + 1,
      queue: {
        ...this.snapshot.queue,
        counts: {
          ...this.snapshot.queue.counts,
          queued: this.snapshot.queue.counts.queued + samples,
        },
        recent_jobs: [newJob, ...this.snapshot.queue.recent_jobs].slice(0, 30),
      },
      slots: this.snapshot.slots.map((s) =>
        s.id === slotId ? { ...s, selection: { state: 'empty' }, active_job_status: 'queued' } : s,
      ),
    });
  }

  async enqueueBatch(
    _workspaceDir: string,
    options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number },
  ) {
    const samples = Math.max(1, options.samplesPerSlot ?? 1);
    const targets = options.slotIds
      ? this.snapshot.slots.filter((s) => options.slotIds?.includes(s.id))
      : this.snapshot.slots.filter((s) => s.selection.state === 'empty');
    if (targets.length === 0) {
      return { enqueued: 0, message: '미선정 슬롯이 없습니다.' };
    }
    const totalAnlas = targets.reduce((sum, s) => sum + s.estimated_anlas * samples, 0);
    if (totalAnlas > options.maxAnlas) {
      throw new Error(
        `일괄 생성 예상 비용 ${totalAnlas} Anlas가 상한(${options.maxAnlas})을 초과합니다.`,
      );
    }
    const idSet = new Set(targets.map((s) => s.id));
    this.snapshot = recalcSnapshot({
      ...this.snapshot,
      studio_rev: this.snapshot.studio_rev + 1,
      queue: {
        ...this.snapshot.queue,
        counts: {
          ...this.snapshot.queue.counts,
          queued: this.snapshot.queue.counts.queued + targets.length * samples,
        },
      },
      slots: this.snapshot.slots.map((s) =>
        idSet.has(s.id) ? { ...s, active_job_status: 'queued' } : s,
      ),
    });
    return { enqueued: targets.length * samples };
  }

  async refineBatch(
    _workspaceDir: string,
    options: { slotIds?: string[]; samplesPerSlot?: number; maxAnlas: number },
  ) {
    const samples = Math.max(1, options.samplesPerSlot ?? 1);
    const targets = options.slotIds
      ? this.snapshot.slots.filter(
          (s) => options.slotIds?.includes(s.id) && s.selection.state === 'staged',
        )
      : this.snapshot.slots.filter((s) => s.selection.state === 'staged');
    if (targets.length === 0) {
      return { enqueued: 0, message: '리파인할 가승인(staged) 슬롯이 없습니다.' };
    }
    const idSet = new Set(targets.map((s) => s.id));
    this.snapshot = recalcSnapshot({
      ...this.snapshot,
      studio_rev: this.snapshot.studio_rev + 1,
      queue: {
        ...this.snapshot.queue,
        counts: {
          ...this.snapshot.queue.counts,
          queued: this.snapshot.queue.counts.queued + targets.length * samples,
        },
      },
      slots: this.snapshot.slots.map((s) =>
        idSet.has(s.id) ? { ...s, active_job_status: 'queued' } : s,
      ),
    });
    return { enqueued: targets.length * samples };
  }

  async runPreflight(_workspaceDir: string): Promise<PreflightSummary> {
    return {
      total_slots: this.snapshot.total_slots,
      estimated_anlas_total: this.snapshot.estimated_anlas_total,
      preflight_issues: createDemoPreflightIssues(),
    };
  }

  async controlBatch(
    _workspaceDir: string,
    action: 'pause' | 'resume' | 'cancel' | 'recover',
    opts?: { acknowledgeDiscard?: boolean; slotIds?: string[] },
  ) {
    if (action === 'pause') {
      this.snapshot = {
        ...this.snapshot,
        queue: { ...this.snapshot.queue, paused: true },
      };
      return { paused: true };
    }
    if (action === 'resume') {
      this.snapshot = {
        ...this.snapshot,
        queue: { ...this.snapshot.queue, paused: false },
      };
      return { paused: false };
    }
    if (action === 'cancel') {
      const targetSet = opts?.slotIds?.length ? new Set(opts.slotIds) : null;
      const clearedRunning =
        !targetSet ||
        (this.snapshot.queue.live_progress &&
          targetSet.has(this.snapshot.queue.live_progress.slot_id));
      if (clearedRunning) {
        this.initialPreview = null;
      }
      this.snapshot = recalcSnapshot({
        ...this.snapshot,
        studio_rev: this.snapshot.studio_rev + 1,
        queue: {
          ...this.snapshot.queue,
          live_progress: clearedRunning ? null : this.snapshot.queue.live_progress,
          counts: {
            ...this.snapshot.queue.counts,
            queued: targetSet ? this.snapshot.queue.counts.queued : 0,
            waiting_anchor: targetSet ? this.snapshot.queue.counts.waiting_anchor : 0,
            running: clearedRunning ? 0 : this.snapshot.queue.counts.running,
          },
          recent_jobs: this.snapshot.queue.recent_jobs.map((j) =>
            (j.status === 'running' || j.status === 'queued') &&
            (!targetSet || targetSet.has(j.slot_id))
              ? { ...j, status: 'cancelled' }
              : j,
          ),
        },
        slots: this.snapshot.slots.map((s) =>
          !targetSet || targetSet.has(s.id) ? { ...s, active_job_status: null } : s,
        ),
      });
      return { cancelled: true };
    }

    this.snapshot = recalcSnapshot({
      ...this.snapshot,
      studio_rev: this.snapshot.studio_rev + 1,
      queue: {
        ...this.snapshot.queue,
        counts: { ...this.snapshot.queue.counts, uncertain: 0 },
        recent_jobs: this.snapshot.queue.recent_jobs.map((j) =>
          j.status === 'uncertain' ? { ...j, status: 'failed' } : j,
        ),
      },
      slots: this.snapshot.slots.map((s) => ({ ...s, has_uncertain_job: false })),
    });
    return { recovered: true };
  }

  async exportAtelier(
    _workspaceDir: string,
    opts: { includeStaged: boolean; dryRun: boolean; force: boolean; pruneOrphans: boolean },
  ): Promise<ExportReport> {
    const items = this.snapshot.slots
      .filter(
        (s) =>
          s.selection.state === 'locked' || (opts.includeStaged && s.selection.state === 'staged'),
      )
      .map((s, idx) => {
        const cid = slotSelectionCandidateId(s) ?? '';
        const stem =
          s.output_rel_path
            .split('/')
            .pop()
            ?.replace(/\.[^.]+$/, '') ?? s.id;
        return {
          slot_id: s.id,
          role: s.role,
          selection_state: s.selection.state,
          candidate_id: cid,
          output_rel_path: s.output_rel_path,
          asset_stem: stem,
          format: s.output_rel_path.endsWith('.png') ? 'png' : 'webp_lossy(q=88)',
          width: s.role === 'icon' ? 512 : 832,
          height: s.role === 'icon' ? 512 : 1216,
          bytes: s.role === 'icon' ? 92_400 : 148_200,
          status: !opts.force && idx === 0 ? 'unchanged' : 'added',
        };
      });
    const inlineAssets = items
      .filter((i) => i.role === 'inline')
      .map((i) => ({
        slot_id: i.slot_id,
        asset_stem: i.asset_stem,
        output_rel_path: i.output_rel_path,
        img_tag: `<img src="${i.asset_stem}">`,
        vars: {},
      }));
    const stems = inlineAssets.map((a) => a.asset_stem).join(', ');
    return {
      dry_run: opts.dryRun,
      include_staged: opts.includeStaged,
      target_bot_dir: this.snapshot.target_bot_dir ?? '../works/bots/fujimiya-hinano',
      exported_count: items.length,
      unchanged_count: items.filter((i) => i.status === 'unchanged').length,
      skipped_empty_count: this.snapshot.empty_slots,
      skipped_staged_count: opts.includeStaged ? 0 : this.snapshot.staged_slots,
      orphaned_outputs: [],
      pruned_orphans: [],
      items,
      catalog: {
        workspace_name: this.snapshot.workspace_name,
        inline_assets: inlineAssets,
        icon_asset: items.find((i) => i.role === 'icon')?.output_rel_path ?? null,
        missing_slots: this.snapshot.slots
          .filter((s) => !items.some((i) => i.slot_id === s.id))
          .map((s) => s.id),
        axes_summary: this.snapshot.axes ?? {},
        uifumi_lorebook_block:
          inlineAssets.length > 0
            ? [
                '<!-- uifumi:asset-output:start -->',
                '[Image Output Rules]',
                '- Use `<img src="{asset_stem}">` using only valid filenames below.',
                `- Available (${inlineAssets.length}): ${stems}`,
                '<!-- uifumi:asset-output:end -->',
              ].join('\n')
            : '',
      },
    };
  }

  async gcAtelier(_workspaceDir: string, dryRun = false): Promise<GcReport> {
    return {
      dry_run: dryRun,
      removed_rejected_files: 0,
      removed_orphan_thumbs: 0,
      removed_temp_sheets: 0,
      freed_bytes: 0,
    };
  }

  async subscribeEvents(handlers: StudioEventHandlers): Promise<(() => void) | null> {
    if (this.initialPreview && handlers.onPreview) {
      const preview = this.initialPreview;
      const wsDir = this.snapshot.workspace_dir;
      const timer = globalThis.setTimeout(() => {
        handlers.onPreview?.({ workspaceDir: wsDir, preview });
      }, 60);
      return () => globalThis.clearTimeout(timer);
    }
    return null;
  }
}

export function createStudioClient(): StudioClient {
  return isTauriRuntime() ? new TauriStudioClient() : new DemoStudioClient();
}
