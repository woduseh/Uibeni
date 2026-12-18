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
    pub action: EnvAction,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub comfyui_url: Option<String>,
    #[serde(default)]
    pub uimori_url: Option<String>,
    #[serde(default)]
    pub uimori_token_env: Option<String>,
    #[serde(default)]
    pub node_classes: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub target_dir: Option<String>,
    #[serde(default = "default_true")]
    pub include_staged: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub slot_id: Option<String>,
    #[serde(default)]
    pub slot_ids: Option<Vec<String>>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub overwrite_external: bool,
    #[serde(default)]
    pub prune_orphans: bool,
    #[serde(default = "default_true")]
    pub write_lockfile: bool,
    #[serde(default)]
    pub stage_uimori_uploads: bool,
    #[serde(default)]
    pub uimori_url: Option<String>,
    #[serde(default)]
    pub uimori_token_env: Option<String>,
    #[serde(default)]
    pub include_base64: bool,
}

impl Default for ExportRequest {
    fn default() -> Self {
        Self {
            workspace_dir: String::new(),
            target_dir: None,
            include_staged: true,
            dry_run: false,
            slot_id: None,
            slot_ids: None,
            force: false,
            overwrite_external: false,
            prune_orphans: false,
            write_lockfile: true,
            stage_uimori_uploads: false,
            uimori_url: None,
            uimori_token_env: None,
            include_base64: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DanbooruRequest {
    pub action: DanbooruAction,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

// Keep the wire action and the exhaustive internal dispatch in one declaration.
macro_rules! service_commands {
    ($command:ident, $action:ident, $request:ident, $default:ident;
        $($kind:ident { $($field:ident : $ty:ty),* $(,)? }),* $(,)?
    ) => {
        #[derive(Debug, Clone, Deserialize)]
        #[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
        pub enum $command {
            $($kind { $($field: $ty),* }),*
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $action { $($kind),* }

        impl Default for $action {
            fn default() -> Self { Self::$default }
        }

        impl From<$command> for $request {
            fn from(command: $command) -> Self {
                match command {
                    $($command::$kind { $($field),* } => Self {
                        action: $action::$kind,
                        $($field: $field.into(),)*
                        ..Self::default()
                    }),*
                }
            }
        }
    };
}

service_commands! { EnvCommand, EnvAction, EnvRequest, Status;
    Status {
        target: Option<String>,
        comfyui_url: Option<String>,
        uimori_url: Option<String>,
        uimori_token_env: Option<String>,
    },
    InspectComfyui {
        comfyui_url: Option<String>,
        node_classes: Option<Vec<String>>,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanCommand {
    Init {
        workspace_dir: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        target_dir: Option<String>,
        #[serde(default)]
        preset: Option<String>,
        #[serde(default)]
        from_image: Option<String>,
    },
    Doctor {
        workspace_dir: String,
    },
    Plan {
        workspace_dir: String,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        slot_id: Option<String>,
        #[serde(default)]
        slot_ids: Option<Vec<String>>,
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
        slot_id: Option<String>,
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

service_commands! { BatchCommand, BatchAction, BatchRequest, Status;
    Enqueue {
        workspace_dir: String,
        profile: Option<String>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        samples_per_slot: Option<usize>,
        max_anlas: Option<u32>,
        max_images: Option<usize>,
        wait_ms: Option<u64>,
        stage: Option<String>,
        seed: Option<u64>,
        slot_seeds: Option<BTreeMap<String, u64>>,
        params_override: Option<JobParamsOverride>,
        auto_stage: Option<bool>,
        auto_lock: Option<bool>,
    },
    Refine {
        workspace_dir: String,
        profile: Option<String>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        samples_per_slot: Option<usize>,
        max_anlas: Option<u32>,
        max_images: Option<usize>,
        wait_ms: Option<u64>,
        seed: Option<u64>,
        slot_seeds: Option<BTreeMap<String, u64>>,
        params_override: Option<JobParamsOverride>,
        auto_stage: Option<bool>,
        auto_lock: Option<bool>,
    },
    Status {
        workspace_dir: String,
        batch_id: Option<String>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        status: Option<String>,
        limit: Option<usize>,
    },
    Pause {
        workspace_dir: String,
        batch_id: Option<String>,
    },
    Resume {
        workspace_dir: String,
        batch_id: Option<String>,
    },
    Cancel {
        workspace_dir: String,
        batch_id: Option<String>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
    },
    Recover {
        workspace_dir: String,
        batch_id: Option<String>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        acknowledge_discard: Option<bool>,
    },
}

service_commands! { ReviewCommand, ReviewAction, ReviewRequest, Summary;
    Summary {
        workspace_dir: String,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        slot_filter: Option<String>,
        include_rejected: Option<bool>,
        compact: Option<bool>,
        changed_only: Option<bool>,
        affected_by: Option<String>,
        offset: Option<usize>,
        limit: Option<usize>,
    },
    ContactSheet {
        workspace_dir: String,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        slot_filter: Option<String>,
        max_slots_per_sheet: Option<usize>,
        include_rejected: Option<bool>,
        inspect_roi: Option<CropRect>,
        inline_image: Option<bool>,
    },
    Lookbook {
        workspace_dir: String,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        slot_filter: Option<String>,
        columns: Option<u32>,
        title: Option<String>,
        output_path: Option<String>,
        copy_originals_dir: Option<String>,
        inline_image: Option<bool>,
    },
    StagePreview {
        workspace_dir: String,
        bg_path: String,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        sprite_paths: Option<Vec<String>>,
        labels: Option<Vec<String>>,
        mode: Option<String>,
        dialogue_bar: Option<bool>,
        columns: Option<u32>,
        title: Option<String>,
        output_path: Option<String>,
        inline_image: Option<bool>,
    },
    StagePick {
        workspace_dir: String,
        slot_id: String,
        candidate_id: String,
    },
    Lock {
        workspace_dir: String,
        all_staged: Option<bool>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        candidate_id: Option<String>,
        locks: Option<BTreeMap<String, String>>,
        crop: Option<CropRect>,
        clear_crop: Option<bool>,
        crops: Option<BTreeMap<String, Option<CropRect>>>,
    },
    Unlock {
        workspace_dir: String,
        all_locked: Option<bool>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
    },
    Unstage {
        workspace_dir: String,
        all_staged: Option<bool>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
    },
    Inspect {
        workspace_dir: String,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        candidate_id: Option<String>,
        inline_image: Option<bool>,
    },
    Gc {
        workspace_dir: String,
        dry_run: Option<bool>,
    },
    Reject {
        workspace_dir: String,
        slot_id: String,
        candidate_id: Option<String>,
        candidate_ids: Option<Vec<String>>,
    },
    Unreject {
        workspace_dir: String,
        slot_id: String,
        candidate_id: Option<String>,
        candidate_ids: Option<Vec<String>>,
    },
    Reroll {
        workspace_dir: String,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        profile: Option<String>,
        samples_per_slot: Option<usize>,
        max_anlas: Option<u32>,
        max_images: Option<usize>,
        wait_ms: Option<u64>,
        seed: Option<u64>,
        slot_seeds: Option<BTreeMap<String, u64>>,
        params_override: Option<JobParamsOverride>,
        auto_stage: Option<bool>,
        auto_lock: Option<bool>,
    },
    Decide {
        workspace_dir: String,
        picks: Option<BTreeMap<String, String>>,
        locks: Option<BTreeMap<String, String>>,
        unlocks: Option<Vec<String>>,
        unstages: Option<Vec<String>>,
        crops: Option<BTreeMap<String, Option<CropRect>>>,
        rejects: Option<BTreeMap<String, Vec<String>>>,
        reroll_slots: Option<Vec<String>>,
        profile: Option<String>,
        samples_per_slot: Option<usize>,
        max_anlas: Option<u32>,
        max_images: Option<usize>,
        wait_ms: Option<u64>,
        seed: Option<u64>,
        slot_seeds: Option<BTreeMap<String, u64>>,
        params_override: Option<JobParamsOverride>,
        auto_stage: Option<bool>,
        auto_lock: Option<bool>,
    },
    PrepareEdit {
        workspace_dir: String,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        candidate_id: Option<String>,
        stage_dir: Option<String>,
    },
    Ingest {
        workspace_dir: String,
        ingests: Option<Vec<IngestItem>>,
        slot_id: Option<String>,
        image_path: Option<String>,
        parent_candidate_id: Option<String>,
        ref_slot_id: Option<String>,
        instruction: Option<String>,
        backend: Option<String>,
        match_anchor_canvas: Option<bool>,
        feather_region: Option<CropRect>,
        feather_ratio: Option<f32>,
        auto_stage: Option<bool>,
        auto_lock: Option<bool>,
        allow_multi_hop: Option<bool>,
    },
}

service_commands! { DanbooruCommand, DanbooruAction, DanbooruRequest, Search;
    Search {
        query: Option<String>,
        category: Option<String>,
        limit: Option<usize>,
    },
    Validate {
        tags: Option<Vec<String>>,
    },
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
        PlanCommand::Init {
            workspace_dir,
            name,
            target_dir,
            preset,
            from_image,
        } => {
            let ws_trim = workspace_dir.trim();
            if ws_trim.is_empty() {
                return Err(UibeniError::Manifest(
                    "init requires non-empty 'workspace_dir'".to_string(),
                ));
            }
            let ws_path = Path::new(ws_trim);
            let effective_name = name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .or_else(|| {
                    ws_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                })
                .unwrap_or_else(|| "uibeni-atelier".to_string());
            let parsed_preset = preset
                .as_deref()
                .map(crate::InitPreset::parse)
                .transpose()?;
            if let Some(img_raw) = from_image
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let report = crate::init_workspace_from_image(
                    ws_path,
                    &effective_name,
                    target_dir.as_deref(),
                    parsed_preset,
                    Path::new(img_raw),
                )?;
                Ok(serde_json::json!({
                    "workspace_dir": crate::paths::clean_display_path(ws_path),
                    "manifest_path": crate::paths::path_to_clean_string(&report.manifest_path),
                    "copied_ref_rel_path": report.copied_ref_rel_path,
                    "imported_profile_rel_path": report.imported_profile_rel_path,
                    "metadata": report.metadata,
                }))
            } else {
                let manifest_path = crate::init_workspace_with_options(
                    ws_path,
                    &effective_name,
                    target_dir.as_deref(),
                    parsed_preset.unwrap_or_default(),
                )?;
                Ok(serde_json::json!({
                    "workspace_dir": crate::paths::clean_display_path(ws_path),
                    "manifest_path": crate::paths::path_to_clean_string(&manifest_path),
                }))
            }
        }
        PlanCommand::Doctor { workspace_dir } => {
            let report = crate::doctor::inspect_workspace(Path::new(&workspace_dir))?;
            Ok(serde_json::to_value(report)?)
        }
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
            slot_id,
            slot_ids,
            slot_filter,
            preflight,
        } => {
            let merged_ids = super::merge_slot_ids(slot_id.as_deref(), slot_ids.as_deref());
            let plan = handle_plan_cached(
                &PlanRequest {
                    workspace_dir,
                    profile,
                    slot_ids: merged_ids,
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
            slot_id,
            slot_ids,
            slot_filter,
            lint_tags,
        } => {
            let merged_ids = super::merge_slot_ids(slot_id.as_deref(), slot_ids.as_deref());
            let report = handle_explain_plan_cached(
                &ExplainPlanRequest {
                    workspace_dir,
                    profile,
                    slot_ids: merged_ids,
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
