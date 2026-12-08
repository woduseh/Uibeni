use super::{
    handle_batch, handle_danbooru, handle_env, handle_explain_plan_cached, handle_plan_cached,
    handle_review, BatchRequest, ExplainPlanRequest, PlanRequest, ReviewRequest, WorkerLauncher,
};
use crate::{
    cache::AtelierCache,
    config::RuntimeConfig,
    error::{Result, UibeniError},
    ingest::IngestItem,
    store::{CropRect, JobParamsOverride},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvRequest {
    pub action: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub comfyui_url: Option<String>,
    #[serde(default)]
    pub node_classes: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub include_staged: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub slot_ids: Option<Vec<String>>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub prune_orphans: bool,
    #[serde(default = "default_true")]
    pub write_lockfile: bool,
}

impl Default for ExportRequest {
    fn default() -> Self {
        Self {
            workspace_dir: String::new(),
            include_staged: false,
            dry_run: false,
            slot_ids: None,
            force: false,
            prune_orphans: false,
            write_lockfile: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DanbooruRequest {
    pub action: String,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum EnvCommand {
    Status {
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        comfyui_url: Option<String>,
    },
    InspectComfyui {
        #[serde(default)]
        comfyui_url: Option<String>,
        #[serde(default)]
        node_classes: Option<Vec<String>>,
    },
}

impl From<EnvCommand> for EnvRequest {
    fn from(cmd: EnvCommand) -> Self {
        match cmd {
            EnvCommand::Status {
                target,
                comfyui_url,
            } => Self {
                action: "status".to_string(),
                target,
                comfyui_url,
                node_classes: None,
            },
            EnvCommand::InspectComfyui {
                comfyui_url,
                node_classes,
            } => Self {
                action: "inspect_comfyui".to_string(),
                target: None,
                comfyui_url,
                node_classes,
            },
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanCommand {
    Plan {
        workspace_dir: String,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        slot_filter: Option<String>,
        #[serde(default)]
        preflight: bool,
    },
    Explain {
        workspace_dir: String,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        slot_ids: Option<Vec<String>>,
        #[serde(default)]
        slot_filter: Option<String>,
        #[serde(default = "default_true")]
        lint_tags: bool,
    },
    ListPresets {},
    InspectMeta {
        image_path: String,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum BatchCommand {
    Enqueue {
        workspace_dir: String,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        slot_ids: Option<Vec<String>>,
        #[serde(default)]
        samples_per_slot: Option<usize>,
        #[serde(default)]
        max_anlas: Option<u32>,
        #[serde(default)]
        max_images: Option<usize>,
        #[serde(default)]
        wait_ms: Option<u64>,
        #[serde(default)]
        stage: Option<String>,
        #[serde(default)]
        seed: Option<u64>,
        #[serde(default)]
        slot_seeds: Option<BTreeMap<String, u64>>,
        #[serde(default)]
        params_override: Option<JobParamsOverride>,
        #[serde(default)]
        auto_stage: Option<bool>,
    },
    Refine {
        workspace_dir: String,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        slot_ids: Option<Vec<String>>,
        #[serde(default)]
        samples_per_slot: Option<usize>,
        #[serde(default)]
        max_anlas: Option<u32>,
        #[serde(default)]
        max_images: Option<usize>,
        #[serde(default)]
        wait_ms: Option<u64>,
        #[serde(default)]
        seed: Option<u64>,
        #[serde(default)]
        slot_seeds: Option<BTreeMap<String, u64>>,
        #[serde(default)]
        params_override: Option<JobParamsOverride>,
        #[serde(default)]
        auto_stage: Option<bool>,
    },
    Status {
        workspace_dir: String,
        #[serde(default)]
        batch_id: Option<String>,
    },
    Pause {
        workspace_dir: String,
        #[serde(default)]
        batch_id: Option<String>,
    },
    Resume {
        workspace_dir: String,
        #[serde(default)]
        batch_id: Option<String>,
    },
    Cancel {
        workspace_dir: String,
        #[serde(default)]
        batch_id: Option<String>,
        #[serde(default)]
        slot_ids: Option<Vec<String>>,
    },
    Recover {
        workspace_dir: String,
        #[serde(default)]
        batch_id: Option<String>,
        #[serde(default)]
        slot_ids: Option<Vec<String>>,
        #[serde(default)]
        acknowledge_discard: Option<bool>,
    },
}

impl From<BatchCommand> for BatchRequest {
    fn from(cmd: BatchCommand) -> Self {
        match cmd {
            BatchCommand::Enqueue {
                workspace_dir,
                profile,
                slot_ids,
                samples_per_slot,
                max_anlas,
                max_images,
                wait_ms,
                stage,
                seed,
                slot_seeds,
                params_override,
                auto_stage,
            } => Self {
                workspace_dir,
                action: "enqueue".to_string(),
                profile,
                slot_ids,
                samples_per_slot,
                max_anlas,
                max_images,
                wait_ms,
                stage,
                seed,
                slot_seeds,
                params_override,
                auto_stage,
                ..Default::default()
            },
            BatchCommand::Refine {
                workspace_dir,
                profile,
                slot_ids,
                samples_per_slot,
                max_anlas,
                max_images,
                wait_ms,
                seed,
                slot_seeds,
                params_override,
                auto_stage,
            } => Self {
                workspace_dir,
                action: "refine".to_string(),
                profile,
                slot_ids,
                samples_per_slot,
                max_anlas,
                max_images,
                wait_ms,
                seed,
                slot_seeds,
                params_override,
                auto_stage,
                ..Default::default()
            },
            BatchCommand::Status {
                workspace_dir,
                batch_id,
            } => Self {
                workspace_dir,
                action: "status".to_string(),
                batch_id,
                ..Default::default()
            },
            BatchCommand::Pause {
                workspace_dir,
                batch_id,
            } => Self {
                workspace_dir,
                action: "pause".to_string(),
                batch_id,
                ..Default::default()
            },
            BatchCommand::Resume {
                workspace_dir,
                batch_id,
            } => Self {
                workspace_dir,
                action: "resume".to_string(),
                batch_id,
                ..Default::default()
            },
            BatchCommand::Cancel {
                workspace_dir,
                batch_id,
                slot_ids,
            } => Self {
                workspace_dir,
                action: "cancel".to_string(),
                batch_id,
                slot_ids,
                ..Default::default()
            },
            BatchCommand::Recover {
                workspace_dir,
                batch_id,
                slot_ids,
                acknowledge_discard,
            } => Self {
                workspace_dir,
                action: "recover".to_string(),
                batch_id,
                slot_ids,
                acknowledge_discard,
                ..Default::default()
            },
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReviewCommand {
    Summary {
        workspace_dir: String,
        #[serde(default)]
        slot_id: Option<String>,
        #[serde(default)]
        slot_ids: Option<Vec<String>>,
        #[serde(default)]
        slot_filter: Option<String>,
        #[serde(default)]
        include_rejected: Option<bool>,
    },
    ContactSheet {
        workspace_dir: String,
        #[serde(default)]
        slot_id: Option<String>,
        #[serde(default)]
        slot_ids: Option<Vec<String>>,
        #[serde(default)]
        slot_filter: Option<String>,
        #[serde(default)]
        max_slots_per_sheet: Option<usize>,
        #[serde(default)]
        include_rejected: Option<bool>,
        #[serde(default)]
        inspect_roi: Option<CropRect>,
        #[serde(default)]
        inline_image: Option<bool>,
    },
    Lookbook {
        workspace_dir: String,
        #[serde(default)]
        slot_id: Option<String>,
        #[serde(default)]
        slot_ids: Option<Vec<String>>,
        #[serde(default)]
        slot_filter: Option<String>,
        #[serde(default)]
        columns: Option<u32>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        output_path: Option<String>,
        #[serde(default)]
        copy_originals_dir: Option<String>,
        #[serde(default)]
        inline_image: Option<bool>,
    },
    StagePreview {
        workspace_dir: String,
        bg_path: String,
        #[serde(default)]
        slot_id: Option<String>,
        #[serde(default)]
        slot_ids: Option<Vec<String>>,
        #[serde(default)]
        sprite_paths: Option<Vec<String>>,
        #[serde(default)]
        labels: Option<Vec<String>>,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        dialogue_bar: Option<bool>,
        #[serde(default)]
        columns: Option<u32>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        output_path: Option<String>,
        #[serde(default)]
        inline_image: Option<bool>,
    },
    StagePick {
        workspace_dir: String,
        slot_id: String,
        candidate_id: String,
    },
    Reject {
        workspace_dir: String,
        slot_id: String,
        #[serde(default)]
        candidate_id: Option<String>,
        #[serde(default)]
        candidate_ids: Option<Vec<String>>,
    },
    Unreject {
        workspace_dir: String,
        slot_id: String,
        #[serde(default)]
        candidate_id: Option<String>,
        #[serde(default)]
        candidate_ids: Option<Vec<String>>,
    },
    Reroll {
        workspace_dir: String,
        slot_id: String,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        samples_per_slot: Option<usize>,
        #[serde(default)]
        max_anlas: Option<u32>,
        #[serde(default)]
        wait_ms: Option<u64>,
        #[serde(default)]
        seed: Option<u64>,
        #[serde(default)]
        slot_seeds: Option<BTreeMap<String, u64>>,
        #[serde(default)]
        params_override: Option<JobParamsOverride>,
    },
    Decide {
        workspace_dir: String,
        #[serde(default)]
        picks: Option<BTreeMap<String, String>>,
        #[serde(default)]
        crops: Option<BTreeMap<String, CropRect>>,
        #[serde(default)]
        rejects: Option<BTreeMap<String, Vec<String>>>,
        #[serde(default)]
        reroll_slots: Option<Vec<String>>,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        samples_per_slot: Option<usize>,
        #[serde(default)]
        max_anlas: Option<u32>,
        #[serde(default)]
        wait_ms: Option<u64>,
        #[serde(default)]
        seed: Option<u64>,
        #[serde(default)]
        slot_seeds: Option<BTreeMap<String, u64>>,
        #[serde(default)]
        params_override: Option<JobParamsOverride>,
    },
    PrepareEdit {
        workspace_dir: String,
        #[serde(default)]
        slot_id: Option<String>,
        #[serde(default)]
        slot_ids: Option<Vec<String>>,
        #[serde(default)]
        candidate_id: Option<String>,
        #[serde(default)]
        stage_dir: Option<String>,
    },
    Ingest {
        workspace_dir: String,
        #[serde(default)]
        ingests: Option<Vec<IngestItem>>,
        #[serde(default)]
        slot_id: Option<String>,
        #[serde(default)]
        image_path: Option<String>,
        #[serde(default)]
        parent_candidate_id: Option<String>,
        #[serde(default)]
        ref_slot_id: Option<String>,
        #[serde(default)]
        instruction: Option<String>,
        #[serde(default)]
        backend: Option<String>,
        #[serde(default)]
        match_anchor_canvas: Option<bool>,
        #[serde(default)]
        feather_region: Option<CropRect>,
        #[serde(default)]
        feather_ratio: Option<f32>,
        #[serde(default)]
        auto_stage: Option<bool>,
        #[serde(default)]
        allow_multi_hop: Option<bool>,
    },
}

impl From<ReviewCommand> for ReviewRequest {
    fn from(cmd: ReviewCommand) -> Self {
        match cmd {
            ReviewCommand::Summary {
                workspace_dir,
                slot_id,
                slot_ids,
                slot_filter,
                include_rejected,
            } => Self {
                workspace_dir,
                action: "summary".to_string(),
                slot_id,
                slot_ids,
                slot_filter,
                include_rejected,
                ..Default::default()
            },
            ReviewCommand::ContactSheet {
                workspace_dir,
                slot_id,
                slot_ids,
                slot_filter,
                max_slots_per_sheet,
                include_rejected,
                inspect_roi,
                inline_image,
            } => Self {
                workspace_dir,
                action: "contact_sheet".to_string(),
                slot_id,
                slot_ids,
                slot_filter,
                max_slots_per_sheet,
                include_rejected,
                inspect_roi,
                inline_image,
                ..Default::default()
            },
            ReviewCommand::Lookbook {
                workspace_dir,
                slot_id,
                slot_ids,
                slot_filter,
                columns,
                title,
                output_path,
                copy_originals_dir,
                inline_image,
            } => Self {
                workspace_dir,
                action: "lookbook".to_string(),
                slot_id,
                slot_ids,
                slot_filter,
                columns,
                title,
                output_path,
                copy_originals_dir,
                inline_image,
                ..Default::default()
            },
            ReviewCommand::StagePreview {
                workspace_dir,
                bg_path,
                slot_id,
                slot_ids,
                sprite_paths,
                labels,
                mode,
                dialogue_bar,
                columns,
                title,
                output_path,
                inline_image,
            } => Self {
                workspace_dir,
                action: "stage_preview".to_string(),
                bg_path: Some(bg_path),
                slot_id,
                slot_ids,
                sprite_paths,
                labels,
                mode,
                dialogue_bar,
                columns,
                title,
                output_path,
                inline_image,
                ..Default::default()
            },
            ReviewCommand::StagePick {
                workspace_dir,
                slot_id,
                candidate_id,
            } => Self {
                workspace_dir,
                action: "stage_pick".to_string(),
                slot_id: Some(slot_id),
                candidate_id: Some(candidate_id),
                ..Default::default()
            },
            ReviewCommand::Reject {
                workspace_dir,
                slot_id,
                candidate_id,
                candidate_ids,
            } => Self {
                workspace_dir,
                action: "reject".to_string(),
                slot_id: Some(slot_id),
                candidate_id,
                candidate_ids,
                ..Default::default()
            },
            ReviewCommand::Unreject {
                workspace_dir,
                slot_id,
                candidate_id,
                candidate_ids,
            } => Self {
                workspace_dir,
                action: "unreject".to_string(),
                slot_id: Some(slot_id),
                candidate_id,
                candidate_ids,
                ..Default::default()
            },
            ReviewCommand::Reroll {
                workspace_dir,
                slot_id,
                profile,
                samples_per_slot,
                max_anlas,
                wait_ms,
                seed,
                slot_seeds,
                params_override,
            } => Self {
                workspace_dir,
                action: "reroll".to_string(),
                slot_id: Some(slot_id),
                profile,
                samples_per_slot,
                max_anlas,
                wait_ms,
                seed,
                slot_seeds,
                params_override,
                ..Default::default()
            },
            ReviewCommand::Decide {
                workspace_dir,
                picks,
                crops,
                rejects,
                reroll_slots,
                profile,
                samples_per_slot,
                max_anlas,
                wait_ms,
                seed,
                slot_seeds,
                params_override,
            } => Self {
                workspace_dir,
                action: "decide".to_string(),
                picks,
                crops,
                rejects,
                reroll_slots,
                profile,
                samples_per_slot,
                max_anlas,
                wait_ms,
                seed,
                slot_seeds,
                params_override,
                ..Default::default()
            },
            ReviewCommand::PrepareEdit {
                workspace_dir,
                slot_id,
                slot_ids,
                candidate_id,
                stage_dir,
            } => Self {
                workspace_dir,
                action: "prepare_edit".to_string(),
                slot_id,
                slot_ids,
                candidate_id,
                stage_dir,
                ..Default::default()
            },
            ReviewCommand::Ingest {
                workspace_dir,
                ingests,
                slot_id,
                image_path,
                parent_candidate_id,
                ref_slot_id,
                instruction,
                backend,
                match_anchor_canvas,
                feather_region,
                feather_ratio,
                auto_stage,
                allow_multi_hop,
            } => Self {
                workspace_dir,
                action: "ingest".to_string(),
                ingests,
                slot_id,
                image_path,
                parent_candidate_id,
                ref_slot_id,
                instruction,
                backend,
                match_anchor_canvas,
                feather_region,
                feather_ratio,
                auto_stage,
                allow_multi_hop,
                ..Default::default()
            },
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum DanbooruCommand {
    Search {
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        category: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    Validate {
        #[serde(default)]
        tags: Option<Vec<String>>,
    },
}

impl From<DanbooruCommand> for DanbooruRequest {
    fn from(cmd: DanbooruCommand) -> Self {
        match cmd {
            DanbooruCommand::Search {
                query,
                category,
                limit,
            } => Self {
                action: "search".to_string(),
                query,
                tags: None,
                category,
                limit,
            },
            DanbooruCommand::Validate { tags } => Self {
                action: "validate".to_string(),
                query: None,
                tags,
                category: None,
                limit: None,
            },
        }
    }
}

pub fn dispatch_env_command(cmd: EnvCommand, runtime: &RuntimeConfig) -> Result<Value> {
    let req: EnvRequest = cmd.into();
    handle_env(&req, runtime)
}

pub fn dispatch_plan_command(
    cmd: PlanCommand,
    runtime_override: Option<&RuntimeConfig>,
    cache: &mut AtelierCache,
) -> Result<Value> {
    match cmd {
        PlanCommand::ListPresets {} => Ok(crate::presets::preset_catalog_json()),
        PlanCommand::InspectMeta { image_path } => {
            let trimmed = image_path.trim();
            if trimmed.is_empty() {
                return Err(UibeniError::Manifest(
                    "inspect_meta requires non-empty 'image_path'".to_string(),
                ));
            }
            let report = crate::meta::inspect_image_metadata_path(Path::new(trimmed))?;
            Ok(serde_json::to_value(report)?)
        }
        PlanCommand::Plan {
            workspace_dir,
            profile,
            slot_filter,
            preflight,
        } => {
            let plan = handle_plan_cached(
                &PlanRequest {
                    workspace_dir,
                    profile,
                    slot_filter,
                    preflight,
                    refresh_cache: false,
                },
                runtime_override,
                cache,
            )?;
            Ok(serde_json::to_value(plan)?)
        }
        PlanCommand::Explain {
            workspace_dir,
            profile,
            slot_ids,
            slot_filter,
            lint_tags,
        } => {
            let report = handle_explain_plan_cached(
                &ExplainPlanRequest {
                    workspace_dir,
                    profile,
                    slot_ids,
                    slot_filter,
                    lint_tags,
                },
                cache,
            )?;
            Ok(serde_json::to_value(report)?)
        }
    }
}

pub fn dispatch_batch_command(
    cmd: BatchCommand,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let req: BatchRequest = cmd.into();
    handle_batch(&req, runtime, launcher)
}

pub fn dispatch_review_command(
    cmd: ReviewCommand,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let req: ReviewRequest = cmd.into();
    handle_review(&req, runtime, launcher)
}

pub fn dispatch_danbooru_command(cmd: DanbooruCommand) -> Result<Value> {
    let req: DanbooruRequest = cmd.into();
    handle_danbooru(&req)
}
