export type {
  CatalogInlineAsset,
  CropRect,
  ExportReport,
  ExportedAssetItem,
  GcReport,
  JobParamsOverride,
  JobRecord,
  JobStatus,
  LivePreviewEvent,
  LiveProgressInfo,
  PreflightIssue,
  PromptLintWarning,
  QueueCounts,
  SelectionState,
  SlotCatalog,
  SlotRole,
  StudioCandidateView,
  StudioQueueSummary,
  StudioSlotView,
  StudioSnapshot,
  UimoriEntityAssetAlias,
  UimoriEntityStoryUiProjection,
  UimoriVisualAsset,
  UimoriVisualFraming,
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

export interface CompiledComfyBinding {
  node_id: string;
  field: string;
  kind: string;
  value: unknown;
}

export interface ExplainedNovelAiCharacter {
  prompt: string;
  negative_prompt: string;
  x?: number;
  y?: number;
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
