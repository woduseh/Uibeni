export type SlotRole = 'inline' | 'icon' | 'reference';

export type SelectionState =
  | { state: 'empty' }
  | { state: 'staged'; candidate_id: string }
  | { state: 'locked'; candidate_id: string };

export type JobStatus =
  | 'queued'
  | 'waiting_anchor'
  | 'submitting'
  | 'running'
  | 'completed'
  | 'failed'
  | 'cancelled'
  | 'uncertain';

export interface CropRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface StudioCandidateView {
  id: string;
  badge: string;
  abs_path: string;
  thumb_path?: string | null;
  width: number;
  height: number;
  seed: number;
  backend: string;
  created_at: number;
}

export interface StudioSlotView {
  id: string;
  role: SlotRole;
  profile: string | null;
  output_rel_path: string;
  axis_values?: Record<string, string>;
  depends_on: string[];
  depth: number;
  is_anchor: boolean;
  estimated_anlas: number;
  selection: SelectionState;
  crop: CropRect | null;
  has_uncertain_job: boolean;
  active_job_status: JobStatus | null;
  ref_image_path: string | null;
  ref_label: string | null;
  candidates: StudioCandidateView[];
}

export interface WorkerLeaseInfo {
  worker_id: string;
  pid: number;
  started_at: number;
  heartbeat_at: number;
  expires_at: number;
  active: boolean;
}

export interface QueueCounts {
  queued: number;
  waiting_anchor: number;
  submitting: number;
  running: number;
  completed: number;
  failed: number;
  cancelled: number;
  uncertain: number;
}

export interface JobRecord {
  id: string;
  batch_id: string;
  slot_id: string;
  profile_path: string;
  backend: string;
  sample_index: number;
  seed: number;
  status: JobStatus;
  depends_on: string[];
  estimated_anlas: number;
  remote_job_id: string | null;
  candidate_id: string | null;
  error_code: string | null;
  error_message: string | null;
  created_at: number;
  updated_at: number;
}

export interface LiveProgressInfo {
  job_id: string;
  slot_id: string;
  backend: string;
  node?: string | null;
  step: number;
  max_steps: number;
  updated_at: number;
}

export interface StudioQueueSummary {
  paused: boolean;
  lease: WorkerLeaseInfo | null;
  live_progress?: LiveProgressInfo | null;
  counts: QueueCounts;
  recent_jobs: JobRecord[];
}

export interface StudioSnapshot {
  workspace_dir: string;
  workspace_name: string;
  default_profile: string | null;
  target_bot_dir: string | null;
  axes?: Record<string, string[]>;
  total_slots: number;
  anchor_slots: number;
  empty_slots: number;
  staged_slots: number;
  locked_slots: number;
  uncertain_slots: number;
  estimated_anlas_total: number;
  queue: StudioQueueSummary;
  slots: StudioSlotView[];
}

export interface ExportedAssetItem {
  slot_id: string;
  role: SlotRole;
  selection_state: string;
  candidate_id: string;
  output_rel_path: string;
  asset_stem: string;
  format: string;
  width: number;
  height: number;
  bytes: number;
  status?: 'added' | 'updated' | 'unchanged' | string;
}

export interface CatalogInlineAsset {
  slot_id: string;
  asset_stem: string;
  output_rel_path: string;
  img_tag: string;
  axis_values?: Record<string, string>;
  vars: Record<string, string>;
}

export interface ExportReport {
  dry_run: boolean;
  include_staged: boolean;
  target_bot_dir: string;
  exported_count: number;
  unchanged_count?: number;
  skipped_empty_count: number;
  skipped_staged_count: number;
  orphaned_outputs?: string[];
  pruned_orphans?: string[];
  items: ExportedAssetItem[];
  catalog: {
    workspace_name: string;
    inline_assets: CatalogInlineAsset[];
    icon_asset: string | null;
    missing_slots: string[];
    axes_summary?: Record<string, string[]>;
    uifumi_lorebook_block?: string;
  };
}

export type SlotFilterKind = 'all' | 'empty' | 'staged' | 'locked' | 'uncertain';
