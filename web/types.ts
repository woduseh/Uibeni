export type {
  CropRect,
  ExportReport,
  ExportedAssetItem,
  GcReport,
  JobParamsOverride,
  JobRecord,
  JobStatus,
  PreflightIssue,
  PromptLintWarning,
  QueueCounts,
  SelectionState,
  SlotRole,
  StudioCandidateView,
  StudioQueueSummary,
  StudioSlotView,
  StudioSnapshot,
  WorkerLeaseInfo,
} from './generated/types';

export type SlotFilterKind = 'all' | 'empty' | 'staged' | 'locked' | 'uncertain';
export type ReviewScope =
  | 'all'
  | import('./generated/types').PublishState
  | 'anchor_changed'
  | 'anchor_unknown'
  | `anchor:${string}`;
export type MatrixDensity = 's' | 'm' | 'l';

export interface RerollOptions {
  samplesPerSlot?: number;
  maxAnlas: number;
  seed?: number | null;
  paramsOverride?: import('./generated/types').JobParamsOverride | null;
}

export interface PreflightSummary {
  total_slots: number;
  estimated_anlas_total: number;
  preflight_issues: import('./generated/types').PreflightIssue[];
  lint_warnings?: import('./generated/types').PromptLintWarning[];
}

export interface DoctorReport {
  slots: number;
  candidates: number;
  selections: number;
  verified_outputs: number;
  unverified_outputs: number;
  unscoped_ledger_entries: number;
  unregistered_originals: string[];
  errors: string[];
  warnings: string[];
}

export interface NovelAiEnvStatus {
  configured?: boolean;
  source?: string;
  reachable?: boolean;
  skipped?: boolean;
  account?: {
    tier?: string | null;
    active?: boolean;
    anlas?: {
      subscription: number;
      purchased: number;
    } | null;
    usage?: {
      percent: number;
      seconds_until_next_percent: number;
    } | null;
  } | null;
  error?: string | null;
}

export interface ComfyUiEnvStatus {
  url?: string;
  reachable?: boolean;
  skipped?: boolean;
  system?: {
    os?: string | null;
    comfyui_version?: string | null;
    python_version?: string | null;
    devices?: Array<{
      name: string;
      device_type?: string | null;
      vram_total?: number | null;
      vram_free?: number | null;
    }>;
  } | null;
  error?: string | null;
}

export interface EnvStatusReport {
  novelai: NovelAiEnvStatus;
  comfyui: ComfyUiEnvStatus;
}

export type IngestCanvasFit = 'cover' | 'contain' | 'none' | 'stretch';

export interface IngestCandidateOptions {
  imagePath: string;
  parentCandidateId?: string | null;
  canvasFit?: IngestCanvasFit;
  backend?: string;
  autoStage?: boolean;
  autoLock?: boolean;
}

export interface IngestResultItem {
  slot_id: string;
  candidate_id: string;
  width: number;
  height: number;
  staged: boolean;
  locked: boolean;
}

export interface IngestReport {
  ingested_count: number;
  promoted_waiting_jobs: number;
  worker_started: boolean;
  items: IngestResultItem[];
}

export interface StudioExportOptions {
  includeStaged: boolean;
  dryRun: boolean;
  force: boolean;
  pruneOrphans: boolean;
  overwriteExternal?: boolean;
  target?: string | null;
  targetDir?: string | null;
}

export interface CompiledComfyBinding {
  node_id: string;
  field: string;
  kind: string;
  value: unknown;
}

export interface ExplainedNovelAiCharacter {
  prompt: string;
  negative_prompt: string;
  position?: { x: number; y: number } | null;
}

export type CompiledSlotSpec =
  | {
      backend: 'novelai';
      model: string;
      effective_model: string;
      width: number;
      height: number;
      steps: number;
      effective_steps: number;
      scale: number;
      sampler: string;
      noise_schedule: string;
      cfg_rescale: number;
      quality_toggle: boolean;
      uc_preset: number;
      variety_plus: boolean;
      effort?: string | null;
      base_caption: string;
      negative_prompt: string;
      characters?: ExplainedNovelAiCharacter[];
    }
  | {
      backend: 'comfyui';
      workflow_rel_path: string;
      output_node?: string | null;
      bindings: CompiledComfyBinding[];
    };

export interface ExplainedSlotSpec {
  slot_id: string;
  role: import('./generated/types').SlotRole;
  profile?: string | null;
  output_rel_path: string;
  depends_on: string[];
  depth: number;
  is_anchor: boolean;
  seed?: number | null;
  estimated_anlas: number;
  vars: Record<string, string>;
  compiled?: CompiledSlotSpec | null;
  lint_warnings?: import('./generated/types').PromptLintWarning[];
}

export interface ExplainPlanReport {
  workspace_name: string;
  total_slots: number;
  estimated_anlas_total: number;
  lint_warning_count: number;
  slots: ExplainedSlotSpec[];
}

export interface ThumbsReadyItem {
  sha256: string;
  thumbPath: string;
}

export interface ToastItem {
  id: string;
  message: string;
  tone?: 'info' | 'ok' | 'warn';
  actionLabel?: string;
  onAction?: () => void;
}
