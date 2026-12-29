use super::{
    handle_batch, handle_env, handle_explain_plan_cached, handle_plan_cached, handle_review,
    BatchRequest, ExplainPlanRequest, PlanRequest, ReviewRequest, WorkerLauncher,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub target_dir: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default = "default_true")]
    pub include_staged: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub changed_only: bool,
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
}

impl Default for ExportRequest {
    fn default() -> Self {
        Self {
            workspace_dir: String::new(),
            target_dir: None,
            target: None,
            include_staged: true,
            dry_run: false,
            changed_only: false,
            slot_id: None,
            slot_ids: None,
            force: false,
            overwrite_external: false,
            prune_orphans: false,
            write_lockfile: true,
        }
    }
}

// Both CLI schema discovery and contract tests use the same exhaustive list.
macro_rules! command_fields {
    ($command:ident; $($kind:ident ($name:literal) { $($field:ident),* }),* $(,)?) => {
        impl $command {
            pub fn fields_for_action(action: &str) -> Option<&'static [&'static str]> {
                match action {
                    $($name => Some(&[$(stringify!($field)),*]),)*
                    _ => None,
                }
            }

            pub fn action_and_fields(&self) -> (&'static str, &'static [&'static str]) {
                match self {
                    $(Self::$kind { $($field: _),* } => ($name, &[$(stringify!($field)),*])),*
                }
            }
        }
    };
}

// Keep the wire action, schema introspection, and exhaustive internal dispatch in one declaration.
macro_rules! service_commands {
    ($command:ident, $action:ident, $request:ident, $default:ident;
        $($kind:ident ($action_str:literal) { workspace_dir: String $(, $field:ident : $ty:ty)* $(,)? }),* $(,)?
    ) => {
        #[derive(Debug, Clone, Serialize, Deserialize)]
        #[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
        pub enum $command {
            $($kind {
                workspace_dir: String,
                $(
                    #[serde(default)]
                    $field: $ty,
                )*
            }),*
        }

        impl $command {
            pub fn workspace_dir(&self) -> &str {
                match self {
                    $(Self::$kind { workspace_dir, .. } => workspace_dir.as_str()),*
                }
            }

        }
        command_fields! { $command; $($kind ($action_str) { workspace_dir $(, $field)* }),* }

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $action { $($kind),* }

        impl Default for $action {
            fn default() -> Self { Self::$default }
        }

        impl From<$command> for $request {
            fn from(command: $command) -> Self {
                match command {
                    $($command::$kind { workspace_dir, $($field),* } => Self {
                        workspace_dir,
                        action: $action::$kind,
                        $($field: $field.into(),)*
                        ..Self::default()
                    }),*
                }
            }
        }
    };
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

impl Default for EnvCommand {
    fn default() -> Self {
        Self::Status {
            target: None,
            comfyui_url: None,
        }
    }
}

command_fields! { EnvCommand;
    Status("status") { target, comfyui_url },
    InspectComfyui("inspect_comfyui") { comfyui_url, node_classes },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanCommand {
    Init {
        workspace_dir: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        target_dir: Option<String>,
        #[serde(default)]
        assets_subdir: Option<String>,
        #[serde(default)]
        preset: Option<String>,
        #[serde(default)]
        slot_id: Option<String>,
        #[serde(default)]
        slot_ids: Option<Vec<String>>,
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
        #[serde(default)]
        refresh_cache: bool,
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
}

impl PlanCommand {
    pub fn workspace_dir(&self) -> &str {
        match self {
            Self::Init { workspace_dir, .. }
            | Self::Doctor { workspace_dir }
            | Self::Plan { workspace_dir, .. }
            | Self::Explain { workspace_dir, .. } => workspace_dir.as_str(),
        }
    }
}

command_fields! { PlanCommand;
    Init("init") { workspace_dir, name, target_dir, assets_subdir, preset, slot_id, slot_ids },
    Doctor("doctor") { workspace_dir },
    Plan("plan") { workspace_dir, profile, slot_id, slot_ids, slot_filter, preflight, refresh_cache },
    Explain("explain") { workspace_dir, profile, slot_id, slot_ids, slot_filter, lint_tags },
}

service_commands! { BatchCommand, BatchAction, BatchRequest, Status;
    Enqueue("enqueue") {
        workspace_dir: String,
        dry_run: Option<bool>,
        compact: Option<bool>,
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
        vars_override: Option<BTreeMap<String, String>>,
        bindings_override: Option<BTreeMap<String, Value>>,
        auto_stage: Option<bool>,
        auto_lock: Option<bool>,
    },
    Refine("refine") {
        workspace_dir: String,
        dry_run: Option<bool>,
        compact: Option<bool>,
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
        vars_override: Option<BTreeMap<String, String>>,
        bindings_override: Option<BTreeMap<String, Value>>,
        auto_stage: Option<bool>,
        auto_lock: Option<bool>,
    },
    Status("status") {
        workspace_dir: String,
        compact: Option<bool>,
        batch_id: Option<String>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        status: Option<String>,
        limit: Option<usize>,
    },
    Pause("pause") {
        workspace_dir: String,
        batch_id: Option<String>,
    },
    Resume("resume") {
        workspace_dir: String,
        batch_id: Option<String>,
    },
    Cancel("cancel") {
        workspace_dir: String,
        batch_id: Option<String>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
    },
    Recover("recover") {
        workspace_dir: String,
        batch_id: Option<String>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        acknowledge_discard: Option<bool>,
    },
}

service_commands! { ReviewCommand, ReviewAction, ReviewRequest, Summary;
    Summary("summary") {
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
    ContactSheet("contact_sheet") {
        workspace_dir: String,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        slot_filter: Option<String>,
        max_slots_per_sheet: Option<usize>,
        offset: Option<usize>,
        limit: Option<usize>,
        include_rejected: Option<bool>,
        inline_image: Option<bool>,
    },
    StagePick("stage_pick") {
        workspace_dir: String,
        slot_id: String,
        candidate_id: String,
        require_unlocked: Option<bool>,
    },
    Lock("lock") {
        workspace_dir: String,
        all_staged: Option<bool>,
        require_staged: Option<bool>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        candidate_id: Option<String>,
        locks: Option<BTreeMap<String, String>>,
        crop: Option<CropRect>,
        clear_crop: Option<bool>,
        crops: Option<BTreeMap<String, Option<CropRect>>>,
    },
    Unlock("unlock") {
        workspace_dir: String,
        all_locked: Option<bool>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
    },
    Unstage("unstage") {
        workspace_dir: String,
        all_staged: Option<bool>,
        require_unlocked: Option<bool>,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
    },
    Inspect("inspect") {
        workspace_dir: String,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        candidate_id: Option<String>,
        inline_image: Option<bool>,
        compact: Option<bool>,
    },
    Gc("gc") {
        workspace_dir: String,
        dry_run: Option<bool>,
    },
    Reject("reject") {
        workspace_dir: String,
        slot_id: String,
        candidate_id: Option<String>,
        candidate_ids: Option<Vec<String>>,
    },
    Unreject("unreject") {
        workspace_dir: String,
        slot_id: String,
        candidate_id: Option<String>,
        candidate_ids: Option<Vec<String>>,
    },
    Reroll("reroll") {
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
        vars_override: Option<BTreeMap<String, String>>,
        bindings_override: Option<BTreeMap<String, Value>>,
        auto_stage: Option<bool>,
        auto_lock: Option<bool>,
    },
    Decide("decide") {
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
        vars_override: Option<BTreeMap<String, String>>,
        bindings_override: Option<BTreeMap<String, Value>>,
        auto_stage: Option<bool>,
        auto_lock: Option<bool>,
    },
    PrepareEdit("prepare_edit") {
        workspace_dir: String,
        slot_id: Option<String>,
        slot_ids: Option<Vec<String>>,
        candidate_id: Option<String>,
        stage_dir: Option<String>,
    },
    Ingest("ingest") {
        workspace_dir: String,
        ingests: Option<Vec<IngestItem>>,
        slot_id: Option<String>,
        image_path: Option<String>,
        parent_candidate_id: Option<String>,
        ref_slot_id: Option<String>,
        instruction: Option<String>,
        backend: Option<String>,
        match_anchor_canvas: Option<bool>,
        canvas_fit: Option<String>,
        auto_stage: Option<bool>,
        auto_lock: Option<bool>,
    },
}

impl ReviewCommand {
    pub fn is_optimistic_self_edit(&self) -> bool {
        match self {
            Self::StagePick { .. }
            | Self::Lock { .. }
            | Self::Unlock { .. }
            | Self::Unstage { .. }
            | Self::Reject { .. }
            | Self::Unreject { .. } => true,
            Self::Decide { reroll_slots, .. } => reroll_slots.as_ref().is_none_or(Vec::is_empty),
            _ => false,
        }
    }
}

pub fn dispatch_env_command(cmd: EnvCommand, runtime: &RuntimeConfig) -> Result<Value> {
    handle_env(&cmd, runtime)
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
            assets_subdir,
            preset,
            slot_id,
            slot_ids,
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
                .transpose()?
                .unwrap_or_default();
            let ids = super::merge_slot_ids(slot_id.as_deref(), slot_ids.as_deref());
            let manifest_path = crate::init_workspace_files(
                ws_path,
                &effective_name,
                target_dir.as_deref(),
                parsed_preset,
                ids.as_deref(),
                assets_subdir.as_deref(),
            )?;
            Ok(serde_json::json!({
                "workspace_dir": crate::paths::clean_display_path(ws_path),
                "manifest_path": crate::paths::clean_display_path(&manifest_path),
            }))
        }
        PlanCommand::Doctor { workspace_dir } => {
            let report = crate::doctor::inspect_workspace(Path::new(&workspace_dir))?;
            Ok(serde_json::to_value(report)?)
        }
        PlanCommand::Plan {
            workspace_dir,
            profile,
            slot_id,
            slot_ids,
            slot_filter,
            preflight,
            refresh_cache,
        } => {
            let merged_ids = super::merge_slot_ids(slot_id.as_deref(), slot_ids.as_deref());
            let plan = handle_plan_cached(
                &PlanRequest {
                    workspace_dir,
                    profile,
                    slot_ids: merged_ids,
                    slot_filter,
                    preflight,
                    refresh_cache,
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

// CLI, MCP and Studio share this boundary. A local queue read, pause or
// curation decision must work even if backend credentials are unavailable.
pub fn dispatch_batch_lazy(
    cmd: BatchCommand,
    launcher: &WorkerLauncher,
    load_runtime: impl FnOnce() -> Result<RuntimeConfig>,
) -> Result<Value> {
    let req: BatchRequest = cmd.into();
    match req.action {
        BatchAction::Status => super::batch::batch_status(&req),
        BatchAction::Pause => super::batch::pause_batch(&req),
        _ if req.dry_run == Some(true) => super::batch::preview_batch(&req),
        _ => handle_batch(&req, &load_runtime()?, launcher),
    }
}

pub fn dispatch_review_lazy(
    cmd: ReviewCommand,
    launcher: &WorkerLauncher,
    load_runtime: impl FnOnce() -> Result<RuntimeConfig>,
) -> Result<Value> {
    let req: ReviewRequest = cmd.into();
    let enqueues = req.action == ReviewAction::Reroll
        || req.reroll_slots.as_ref().is_some_and(|ids| !ids.is_empty());
    if enqueues || matches!(launcher, WorkerLauncher::RunInline(_)) {
        return handle_review(&req, &load_runtime()?, launcher);
    }
    super::review::handle_review_with_worker(&req, &|ws| {
        if matches!(launcher, WorkerLauncher::SpawnDetached) {
            crate::worker::ensure_worker_spawned(ws)
        } else {
            Ok(false)
        }
    })
}
