// Auto-generated from uibeni-core via ts-rs. Run `UIBENI_UPDATE_TS=1 cargo test -p uibeni-core ts_bindings` to regenerate.

export type SlotRole = "inline" | "icon" | "reference";

export type SelectionState = { "state": "empty" } | { "state": "staged", candidate_id: string, } | { "state": "locked", candidate_id: string, };

export type JobStatus = "queued" | "waiting_anchor" | "submitting" | "running" | "cancelling" | "completed" | "failed" | "cancelled" | "uncertain";

export type CropRect = { x: number, y: number, w: number, h: number, };

export type JobParamsOverride = { scale?: number | null, cfg?: number | null, denoise?: number | null, strength?: number | null, noise?: number | null, steps?: number | null, cfg_rescale?: number | null, sampler?: string | null, noise_schedule?: string | null, variety_plus?: boolean | null, width?: number | null, height?: number | null, model?: string | null, effort?: string | null, };

export type QueueCounts = { queued: number, waiting_anchor: number, submitting: number, running: number, cancelling: number, completed: number, failed: number, cancelled: number, uncertain: number, };

export type WorkerLeaseInfo = { worker_id: string, pid: number, started_at: number, heartbeat_at: number, expires_at: number, active: boolean, event_port?: number | null, };

export type LiveProgressInfo = { job_id: string, slot_id: string, backend: string, node: string | null, step: number, max_steps: number, updated_at: number, };

export type LivePreviewEvent = { job_id: string, slot_id: string, backend: string, step: number, max_steps: number, mime: string, data_b64: string, updated_at: number, };

export type JobRecord = { id: string, batch_id: string, slot_id: string, profile_path: string, backend: string, sample_index: number, seed: number, status: JobStatus, depends_on: Array<string>, estimated_anlas: number, input_hash?: string | null, batch_size: number, stage: string, parent_candidate_id?: string | null, params_override?: JobParamsOverride | null, auto_stage: boolean, auto_lock: boolean, remote_job_id: string | null, candidate_id: string | null, error_code: string | null, error_message: string | null, diagnostic: unknown | null, created_at: number, updated_at: number, };

export type StudioCandidateView = { id: string, badge: string, sha256: string, abs_path: string, thumb_path?: string | null, width: number, height: number, seed: number, backend: string, rejected: boolean, stage: string, generation_hop: number, parent_candidate_id?: string | null, quality_hints?: Array<string>, recipe?: Record<string, unknown> | null, created_at: number, };

export type PublishState = "unpublished" | "current" | "changed" | "unknown";

export type StudioSlotView = { id: string, role: SlotRole, profile: string | null, output_rel_path: string, axis_values?: { [key in string]: string }, depends_on: Array<string>, depth: number, is_anchor: boolean, estimated_anlas: number, selection: SelectionState, crop: CropRect | null, publish_state?: PublishState | null, anchor_changed?: boolean | null, has_uncertain_job: boolean, has_unreviewed_refine: boolean, active_job_status: JobStatus | null, ref_image_path: string | null, ref_label: string | null, rejected_count: number, candidates: Array<StudioCandidateView>, };

export type StudioQueueSummary = { paused: boolean, lease: WorkerLeaseInfo | null, live_progress?: LiveProgressInfo | null, live_progress_by_slot?: { [key in string]: LiveProgressInfo }, counts: QueueCounts, recent_jobs: Array<JobRecord>, };

export type StudioSnapshot = { workspace_dir: string, workspace_name: string, default_profile: string | null, target_bot_dir: string | null, studio_rev: number, axes?: { [key in string]: Array<string> }, total_slots: number, anchor_slots: number, empty_slots: number, staged_slots: number, locked_slots: number, uncertain_slots: number, estimated_anlas_total: number, queue: StudioQueueSummary, slots: Array<StudioSlotView>, };

export type ExportedAssetItem = { slot_id: string, role: SlotRole, selection_state: string, candidate_id: string, output_rel_path: string, abs_path?: string | null, asset_stem: string, uimori_asset_id: string, format: string, mime: string, width: number, height: number, bytes: number, has_alpha: boolean, allowed_use: string, set_as_portrait?: boolean, theme_asset_name?: string | null, theme_css_var?: string | null, uimori_visual_asset?: UimoriVisualAsset | null, uimori_upload_id?: string | null, base64_data_uri?: string | null, sha256?: string | null, status: string, };

export type CatalogInlineAsset = { slot_id: string, asset_stem: string, uimori_asset_id: string, output_rel_path: string, mime: string, img_tag: string, uimori_cue: string, has_alpha: boolean, theme_asset_name?: string | null, theme_css_var?: string | null, uimori_visual_asset?: UimoriVisualAsset | null, when_to_use?: string | null, axis_values?: { [key in string]: string }, vars: { [key in string]: string }, };

export type UimoriVisualFraming = { focalX?: number | null, focalY?: number | null, scale?: number | null, };

export type UimoriVisualAsset = { role: string, entityId?: string | null, locationId?: string | null, outfitId?: string | null, expression?: string | null, event?: string | null, aliases?: Array<string>, tags?: Array<string>, use?: string | null, framing?: UimoriVisualFraming | null, alt?: string | null, };

export type UimoriOutfitParts = { head?: string | null, top?: string | null, bottom?: string | null, legs?: string | null, feet?: string | null, };

export type UimoriOutfitSlot = { id: string, label: string, prompt: string, parts?: UimoriOutfitParts | null, referenceImageId?: string | null, referenceCrop?: CropRect | null, };

export type UimoriAppearanceProfile = { id: string, name: string, gender?: string | null, appearance: string, referenceImageId?: string | null, referenceCrop?: CropRect | null, outfits?: Array<UimoriOutfitSlot>, activeOutfitId?: string | null, };

export type UimoriEntityOutfitProjection = { id: string, name: string, promptMd: string, referenceImageId?: string | null, referenceCrop?: CropRect | null, };

export type UimoriEntityIllustrationProjection = { gender?: string | null, appearanceMd: string, referenceImageId?: string | null, outfits?: Array<UimoriEntityOutfitProjection>, activeOutfitId?: string | null, };

export type UimoriEntityAssetAlias = { alias: string, imageId: string, };

export type UimoriEntityStoryUiProjection = { assetAliases?: Array<UimoriEntityAssetAlias>, };

export type UimoriEntityProjectionEntry = { entityId: string, name: string, referenceCrop?: CropRect | null, illustration: UimoriEntityIllustrationProjection, storyUi?: UimoriEntityStoryUiProjection | null, };

export type SlotCatalog = { workspace_name: string, inline_assets: Array<CatalogInlineAsset>, icon_asset: string | null, missing_slots: Array<string>, axes_summary: { [key in string]: Array<string> }, illustration_profiles?: Array<UimoriAppearanceProfile>, uimori_entity_projections?: Array<UimoriEntityProjectionEntry>, uimori_visual_assets?: { [key in string]: UimoriVisualAsset }, uifumi_lorebook_block: string, };

export type ExportReport = { dry_run: boolean, include_staged: boolean, target_bot_dir: string, exported_count: number, unchanged_count: number, skipped_empty_count: number, skipped_staged_count: number, illustration_profiles_path?: string | null, lockfile_path?: string | null, uimori_staged_url?: string | null, uimori_staged_count: number, orphaned_outputs?: Array<string>, pruned_orphans?: Array<string>, warnings?: Array<string>, items: Array<ExportedAssetItem>, catalog: SlotCatalog, };

export type GcReport = { dry_run: boolean, removed_rejected_files: number, removed_orphan_thumbs: number, removed_temp_sheets: number, freed_bytes: number, };

export type PreflightIssue = { severity: string, code: string, target: string, message: string, };

export type PromptLintWarning = { slot_id: string, scope: string, code: string, tag: string, message: string, suggestions?: Array<string>, };

