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
  QueueCounts,
  SelectionState,
  SlotCatalog,
  SlotRole,
  StudioCandidateView,
  StudioQueueSummary,
  StudioSlotView,
  StudioSnapshot,
  WorkerLeaseInfo,
} from './generated/types';

export type SlotFilterKind = 'all' | 'empty' | 'staged' | 'locked' | 'uncertain';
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
