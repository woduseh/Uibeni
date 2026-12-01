use crate::{
    cache::AtelierCache,
    comfyui::{extract_comfy_input_choices, ComfyHistoryPoll, ComfyUiClient},
    config::{validate_http_base_url, RuntimeConfig, TokenSource},
    danbooru::{search_tags, validate_tags},
    error::{Result, UibeniError},
    export::{export_workspace, ExportOptions, ExportReport},
    imgops::{
        dhash_distance, ensure_thumbnail_from_file, thumb_abs_path, thumb_rel_path, THUMB_DIR_NAME,
    },
    ingest::{ingest_candidates, prepare_edit, IngestItem, PrepareEditRequest},
    manifest::{load_manifest, SelectionState, SlotRole},
    novelai::NovelAiClient,
    planner::{resolve_slot_plan, PreflightIssue, SlotPlanSummary},
    profile::{
        collect_effective_dependencies, collect_profile_static_image_refs, estimate_slot_anlas,
        extract_comfy_workflow_preflight_checks, first_profile_static_ref_image,
        load_comfy_workflow, load_profile, resolve_comfyui_output_node, resolve_slot_profile_path,
        resolve_slot_refine_profile_path, RenderProfile,
    },
    sheet::{
        build_contact_sheet_with_options, build_lookbook, build_mega_contact_sheets_with_options,
        build_stage_preview, ContactSheetOptions, LookbookOptions, StagePreviewOptions,
    },
    store::{
        AtelierStore, CandidateRecord, CropRect, JobParamsOverride, JobRecord, JobStatus,
        NewJobInput, QueueCounts, ReviewDecisionTxInput, WorkerLeaseInfo,
    },
    worker::{
        ensure_worker_spawned, random_seed_u64, read_live_progress, run_worker_until_idle,
        save_comfy_outputs_and_complete, LiveProgressInfo, WorkerOptions,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

pub const DEFAULT_MAX_IMAGES: usize = 64;
pub const MAX_WAIT_MS: u64 = 120_000;

#[derive(Debug, Clone)]
pub enum WorkerLauncher {
    SpawnDetached,
    RunInline(WorkerOptions),
    None,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
pub struct PlanRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub slot_filter: Option<String>,
    #[serde(default)]
    pub preflight: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatchRequest {
    pub workspace_dir: String,
    pub action: String,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub slot_ids: Option<Vec<String>>,
    #[serde(default)]
    pub samples_per_slot: Option<usize>,
    #[serde(default)]
    pub max_anlas: Option<u32>,
    #[serde(default)]
    pub max_images: Option<usize>,
    #[serde(default)]
    pub wait_ms: Option<u64>,
    #[serde(default)]
    pub batch_id: Option<String>,
    #[serde(default)]
    pub acknowledge_discard: Option<bool>,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub slot_seeds: Option<BTreeMap<String, u64>>,
    #[serde(default)]
    pub params_override: Option<JobParamsOverride>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReviewRequest {
    pub workspace_dir: String,
    pub action: String,
    #[serde(default)]
    pub slot_id: Option<String>,
    #[serde(default)]
    pub slot_ids: Option<Vec<String>>,
    #[serde(default)]
    pub slot_filter: Option<String>,
    #[serde(default)]
    pub max_slots_per_sheet: Option<usize>,
    #[serde(default)]
    pub candidate_id: Option<String>,
    #[serde(default)]
    pub candidate_ids: Option<Vec<String>>,
    #[serde(default)]
    pub include_rejected: Option<bool>,
    #[serde(default)]
    pub samples_per_slot: Option<usize>,
    #[serde(default)]
    pub max_anlas: Option<u32>,
    #[serde(default)]
    pub wait_ms: Option<u64>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub picks: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub crops: Option<BTreeMap<String, CropRect>>,
    #[serde(default)]
    pub rejects: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default)]
    pub reroll_slots: Option<Vec<String>>,
    #[serde(default)]
    pub stage_dir: Option<String>,
    #[serde(default)]
    pub image_path: Option<String>,
    #[serde(default)]
    pub parent_candidate_id: Option<String>,
    #[serde(default)]
    pub ref_slot_id: Option<String>,
    #[serde(default)]
    pub instruction: Option<String>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub match_anchor_canvas: Option<bool>,
    #[serde(default)]
    pub feather_region: Option<CropRect>,
    #[serde(default)]
    pub feather_ratio: Option<f32>,
    #[serde(default)]
    pub auto_stage: Option<bool>,
    #[serde(default)]
    pub allow_multi_hop: Option<bool>,
    #[serde(default)]
    pub ingests: Option<Vec<IngestItem>>,
    #[serde(default)]
    pub inspect_roi: Option<CropRect>,
    #[serde(default)]
    pub inline_image: Option<bool>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub slot_seeds: Option<BTreeMap<String, u64>>,
    #[serde(default)]
    pub params_override: Option<JobParamsOverride>,
    #[serde(default)]
    pub columns: Option<u32>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub output_path: Option<String>,
    #[serde(default)]
    pub copy_originals_dir: Option<String>,
    #[serde(default)]
    pub bg_path: Option<String>,
    #[serde(default)]
    pub sprite_paths: Option<Vec<String>>,
    #[serde(default)]
    pub labels: Option<Vec<String>>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub dialogue_bar: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

fn probe_novelai_status(runtime: &RuntimeConfig) -> Value {
    if let Some(ref token) = runtime.novelai_token {
        let client = NovelAiClient::new_with_connect_timeout(
            runtime.novelai_url.clone(),
            token.clone(),
            2_500,
            15_000,
        );
        match client.fetch_subscription() {
            Ok(account) => json!({
                "configured": true,
                "source": runtime.novelai_token_source,
                "reachable": true,
                "account": account,
                "error": Value::Null,
            }),
            Err(err) => json!({
                "configured": true,
                "source": runtime.novelai_token_source,
                "reachable": false,
                "account": Value::Null,
                "error": err.to_string(),
            }),
        }
    } else {
        json!({
            "configured": false,
            "source": TokenSource::None,
            "reachable": false,
            "account": Value::Null,
            "error": Value::Null,
        })
    }
}

fn probe_comfyui_status(comfy_url: &str, runtime: &RuntimeConfig) -> Value {
    let comfy_client = ComfyUiClient::new_with_connect_timeout(
        comfy_url.to_string(),
        runtime.comfyui_auth_header.clone(),
        2_500,
        10_000,
    );
    match comfy_client.system_stats() {
        Ok(stats) => json!({
            "url": comfy_url,
            "reachable": true,
            "system": stats,
            "error": Value::Null,
        }),
        Err(err) => json!({
            "url": comfy_url,
            "reachable": false,
            "system": Value::Null,
            "error": err.to_string(),
        }),
    }
}

pub fn handle_env(req: &EnvRequest, runtime: &RuntimeConfig) -> Result<Value> {
    let comfy_url = match req.comfyui_url.as_deref() {
        Some(raw) if !raw.trim().is_empty() => validate_http_base_url(raw)?,
        _ => runtime.comfyui_url.clone(),
    };

    match req.action.as_str() {
        "status" => {
            let target = req
                .target
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase)
                .unwrap_or_else(|| "all".to_string());
            let (probe_nai, probe_comfy) = match target.as_str() {
                "all" => (true, true),
                "novelai" => (true, false),
                "comfyui" => (false, true),
                other => {
                    return Err(UibeniError::Manifest(format!(
                        "unsupported uibeni_env target '{other}' (expected 'all', 'novelai', or 'comfyui')"
                    )));
                }
            };

            let (nai_json, comfy_json) = match (probe_nai, probe_comfy) {
                (true, true) => thread::scope(|scope| {
                    let nai_handle = scope.spawn(|| probe_novelai_status(runtime));
                    let comfy_handle = scope.spawn(|| probe_comfyui_status(&comfy_url, runtime));

                    let nai = nai_handle.join().unwrap_or_else(|_| {
                        json!({
                            "configured": runtime.novelai_token.is_some(),
                            "source": runtime.novelai_token_source,
                            "reachable": false,
                            "account": Value::Null,
                            "error": "novelai probe thread panicked",
                        })
                    });
                    let comfy = comfy_handle.join().unwrap_or_else(|_| {
                        json!({
                            "url": comfy_url,
                            "reachable": false,
                            "system": Value::Null,
                            "error": "comfyui probe thread panicked",
                        })
                    });
                    (nai, comfy)
                }),
                (true, false) => (probe_novelai_status(runtime), json!({ "skipped": true })),
                (false, true) => (json!({ "skipped": true }), probe_comfyui_status(&comfy_url, runtime)),
                (false, false) => unreachable!(),
            };

            Ok(json!({
                "novelai": nai_json,
                "comfyui": comfy_json,
            }))
        }
        "inspect_comfyui" => {
            let comfy_client = ComfyUiClient::new(
                comfy_url,
                runtime.comfyui_auth_header.clone(),
                30_000,
            );
            let report = comfy_client.inspect_environment(req.node_classes.as_deref())?;
            Ok(serde_json::to_value(report)?)
        }
        other => Err(UibeniError::Manifest(format!(
            "unsupported uibeni_env action '{other}' (expected 'status' or 'inspect_comfyui')"
        ))),
    }
}

pub fn handle_plan(req: &PlanRequest) -> Result<SlotPlanSummary> {
    handle_plan_with_runtime(req, None)
}

pub fn handle_plan_with_runtime(
    req: &PlanRequest,
    runtime_override: Option<&RuntimeConfig>,
) -> Result<SlotPlanSummary> {
    let ws = Path::new(&req.workspace_dir);
    let manifest = load_manifest(ws)?;
    let mut plan = resolve_slot_plan(&manifest)?;

    let store_opt = AtelierStore::open_read_only(ws)?;
    let selections = match &store_opt {
        Some(store) => store.list_selections()?,
        None => BTreeMap::new(),
    };
    let cand_counts = match &store_opt {
        Some(store) => store.candidate_counts_by_slot()?,
        None => BTreeMap::new(),
    };

    let all_planned_stems: BTreeSet<String> = plan
        .slots
        .iter()
        .filter(|s| s.role != SlotRole::Reference)
        .filter_map(|s| {
            Path::new(&s.output_rel_path)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(ToString::to_string)
                .or_else(|| Some(s.id.clone()))
        })
        .collect();

    if let Some(ref filter) = req.slot_filter {
        let needle = filter.trim().to_ascii_lowercase();
        if !needle.is_empty() {
            plan.slots
                .retain(|s| s.id.to_ascii_lowercase().contains(&needle));
        }
    }

    let mut profile_cache: BTreeMap<String, Option<RenderProfile>> = BTreeMap::new();
    let mut staged_slots = 0usize;
    let mut locked_slots = 0usize;
    let mut incomplete_slots = 0usize;
    let mut estimated_anlas_total = 0u32;
    let mut preflight_issues: Vec<PreflightIssue> = Vec::new();
    let mut checked_static_refs: BTreeSet<String> = BTreeSet::new();
    let mut comfy_workflows_to_check: BTreeSet<String> = BTreeSet::new();

    if req.preflight {
        for ch in &manifest.characters {
            if let Some(ref raw_ref) = ch.reference_image_id {
                let ref_id = raw_ref.trim();
                if !ref_id.is_empty()
                    && !ref_id.starts_with("image-")
                    && !all_planned_stems.contains(ref_id)
                {
                    preflight_issues.push(PreflightIssue {
                        severity: "warning".to_string(),
                        code: "CHARACTER_REF_IMAGE_UNMATCHED".to_string(),
                        target: format!("characters.{}.reference_image_id", ch.id),
                        message: format!(
                            "character '{}' reference_image_id '{}' does not match any planned export asset stem",
                            ch.id, ref_id
                        ),
                    });
                }
            }
        }
    }

    for slot in &mut plan.slots {
        if let Some(sel) = selections.get(&slot.id) {
            slot.selection = sel.state.clone();
        }
        slot.candidate_count = cand_counts.get(&slot.id).copied().unwrap_or(0);
        match slot.selection {
            SelectionState::Empty => incomplete_slots += 1,
            SelectionState::Staged { .. } => staged_slots += 1,
            SelectionState::Locked { .. } => locked_slots += 1,
        }

        if let Ok(profile_path) = resolve_slot_profile_path(&manifest, slot, req.profile.as_deref()) {
            slot.profile = Some(profile_path.clone());
            let loaded = if let Some(cached) = profile_cache.get(&profile_path) {
                cached.as_ref()
            } else {
                let maybe = if ws.join(&profile_path).is_file() {
                    Some(load_profile(ws, &profile_path)?)
                } else {
                    if req.preflight {
                        preflight_issues.push(PreflightIssue {
                            severity: "error".to_string(),
                            code: "PROFILE_MISSING".to_string(),
                            target: profile_path.clone(),
                            message: format!("profile file '{}' not found", profile_path),
                        });
                    }
                    None
                };
                profile_cache.insert(profile_path.clone(), maybe);
                profile_cache.get(&profile_path).and_then(Option::as_ref)
            };
            if let Some(profile) = loaded {
                let anlas = estimate_slot_anlas(profile, slot)?;
                slot.estimated_anlas = anlas;
                if matches!(slot.selection, SelectionState::Empty) {
                    estimated_anlas_total = estimated_anlas_total.saturating_add(anlas);
                }
                if req.preflight {
                    for rel_img in collect_profile_static_image_refs(profile, slot) {
                        if checked_static_refs.insert(rel_img.clone())
                            && !ws.join(&rel_img).is_file()
                        {
                            preflight_issues.push(PreflightIssue {
                                severity: "error".to_string(),
                                code: "REF_IMAGE_MISSING".to_string(),
                                target: rel_img.clone(),
                                message: format!(
                                    "static @image('{rel_img}') referenced by slot '{}' not found",
                                    slot.id
                                ),
                            });
                        }
                    }
                    if let RenderProfile::Comfyui(comfy) = profile {
                        comfy_workflows_to_check.insert(comfy.workflow.clone());
                    }
                }
            }
        }
    }

    if req.preflight && !comfy_workflows_to_check.is_empty() {
        let mut parsed_workflows = Vec::new();
        let mut needed_classes: BTreeSet<String> = BTreeSet::new();
        for wf_path in &comfy_workflows_to_check {
            match load_comfy_workflow(ws, wf_path) {
                Ok(workflow) => {
                    let checks = extract_comfy_workflow_preflight_checks(&workflow);
                    for check in &checks {
                        needed_classes.insert(check.class_type.clone());
                    }
                    parsed_workflows.push((wf_path.clone(), checks));
                }
                Err(err) => {
                    preflight_issues.push(PreflightIssue {
                        severity: "error".to_string(),
                        code: "COMFYUI_WORKFLOW_INVALID".to_string(),
                        target: wf_path.clone(),
                        message: err.to_string(),
                    });
                }
            }
        }

        if !parsed_workflows.is_empty() {
            let loaded_rt = if let Some(rt) = runtime_override {
                Ok(rt.clone())
            } else {
                RuntimeConfig::load()
            };
            if let Ok(rt) = loaded_rt {
                let client = ComfyUiClient::new_with_connect_timeout(
                    rt.comfyui_url.clone(),
                    rt.comfyui_auth_header.clone(),
                    3_000,
                    15_000,
                );
                let class_list: Vec<String> = needed_classes.into_iter().collect();
                match client.fetch_object_info_for_classes(&class_list) {
                    Ok(object_info) => {
                        for (wf_path, checks) in parsed_workflows {
                            for check in checks {
                                if !object_info.contains_key(&check.class_type) {
                                    preflight_issues.push(PreflightIssue {
                                        severity: "error".to_string(),
                                        code: "COMFYUI_NODE_MISSING".to_string(),
                                        target: format!("{wf_path}#{}", check.node_id),
                                        message: format!(
                                            "ComfyUI node class '{}' (node {}) is not installed on {}",
                                            check.class_type, check.node_id, rt.comfyui_url
                                        ),
                                    });
                                    continue;
                                }
                                for (field, value) in check.combo_inputs {
                                    let choices = extract_comfy_input_choices(
                                        &object_info,
                                        &check.class_type,
                                        &field,
                                    );
                                    if !choices.is_empty()
                                        && !comfy_choice_matches(&choices, &value)
                                    {
                                        preflight_issues.push(PreflightIssue {
                                            severity: "error".to_string(),
                                            code: "COMFYUI_ASSET_MISSING".to_string(),
                                            target: format!(
                                                "{wf_path}#{}.inputs.{field}",
                                                check.node_id
                                            ),
                                            message: format!(
                                                "{}.{} = '{}' is not available on ComfyUI server ({})",
                                                check.class_type, field, value, rt.comfyui_url
                                            ),
                                        });
                                    }
                                }
                            }
                        }
                    }
                    Err(err) => {
                        preflight_issues.push(PreflightIssue {
                            severity: "error".to_string(),
                            code: "COMFYUI_UNREACHABLE".to_string(),
                            target: rt.comfyui_url,
                            message: format!(
                                "preflight could not reach ComfyUI /object_info: {err}"
                            ),
                        });
                    }
                }
            }
        }
    }

    plan.total_slots = plan.slots.len();
    plan.anchor_slots = plan.slots.iter().filter(|s| s.is_anchor).count();
    plan.max_depth = plan.slots.iter().map(|s| s.depth).max().unwrap_or(0);
    plan.incomplete_slots = incomplete_slots;
    plan.staged_slots = staged_slots;
    plan.locked_slots = locked_slots;
    plan.estimated_anlas_total = estimated_anlas_total;
    plan.preflight_issues = preflight_issues;

    Ok(plan)
}

fn comfy_choice_matches(choices: &[String], wanted: &str) -> bool {
    let norm_wanted = wanted.replace('\\', "/");
    choices
        .iter()
        .any(|c| c == wanted || c.replace('\\', "/") == norm_wanted)
}

pub fn handle_batch(
    req: &BatchRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let ws = Path::new(&req.workspace_dir);
    match req.action.as_str() {
        "enqueue" => batch_enqueue(ws, req, runtime, launcher),
        "refine" => batch_refine(ws, req, runtime, launcher),
        "status" => {
            if let Some(store) = AtelierStore::open_read_only(ws)? {
                let counts = store.queue_counts(req.batch_id.as_deref())?;
                let jobs = store.list_jobs(req.batch_id.as_deref(), None)?;
                Ok(json!({
                    "paused": store.is_paused()?,
                    "lease": store.read_lease()?,
                    "live_progress": read_live_progress(ws),
                    "counts": counts,
                    "jobs": jobs,
                }))
            } else {
                Ok(json!({
                    "paused": false,
                    "lease": Value::Null,
                    "live_progress": read_live_progress(ws),
                    "counts": QueueCounts::default(),
                    "jobs": [],
                }))
            }
        }
        "pause" => {
            let mut store = AtelierStore::open(ws)?;
            store.set_paused(true)?;
            Ok(json!({
                "paused": true,
                "counts": store.queue_counts(req.batch_id.as_deref())?,
            }))
        }
        "resume" => {
            let mut store = AtelierStore::open(ws)?;
            store.set_paused(false)?;
            let promoted = store.promote_waiting_jobs()?;
            let counts = store.queue_counts(req.batch_id.as_deref())?;
            let worker_started = if counts.queued > 0 {
                launch_worker(ws, runtime, launcher)?
            } else {
                false
            };
            Ok(json!({
                "paused": false,
                "promoted_waiting_jobs": promoted,
                "worker_started": worker_started,
                "counts": store.queue_counts(req.batch_id.as_deref())?,
            }))
        }
        "cancel" => {
            let mut store = AtelierStore::open(ws)?;
            let (cancelled_pending, running_jobs) = store.cancel_pending_and_list_running(
                req.batch_id.as_deref(),
                req.slot_ids.as_deref(),
            )?;
            let mut remote_cancelled = 0usize;
            if !running_jobs.is_empty() {
                let comfy = ComfyUiClient::new(
                    runtime.comfyui_url.clone(),
                    runtime.comfyui_auth_header.clone(),
                    5_000,
                );
                for job in running_jobs {
                    if job.backend == "comfyui" {
                        if let Some(ref pid) = job.remote_job_id {
                            let _ = comfy.cancel_prompt(pid);
                        }
                    }
                    if store.mark_job_cancelled(&job.id)? {
                        remote_cancelled += 1;
                    }
                }
            }
            Ok(json!({
                "cancelled_pending": cancelled_pending,
                "cancelled_running": remote_cancelled,
                "counts": store.queue_counts(req.batch_id.as_deref())?,
            }))
        }
        "recover" => batch_recover(ws, req, runtime),
        other => Err(UibeniError::Manifest(format!(
            "unsupported uibeni_batch action '{other}' (expected enqueue|refine|status|pause|resume|cancel|recover)"
        ))),
    }
}

fn normalize_params_override(
    raw: Option<&JobParamsOverride>,
) -> Result<Option<JobParamsOverride>> {
    let Some(ov) = raw else {
        return Ok(None);
    };
    if ov.is_empty() {
        return Ok(None);
    }
    ov.validate()?;
    Ok(Some(ov.clone()))
}

fn resolve_job_base_seed(
    slot_id: &str,
    slot_manifest_seed: Option<u64>,
    req_seed: Option<u64>,
    req_slot_seeds: Option<&BTreeMap<String, u64>>,
) -> Option<u64> {
    req_slot_seeds
        .and_then(|map| map.get(slot_id).copied())
        .or(req_seed)
        .or(slot_manifest_seed)
}

struct PreparedBatch {
    batch_id: String,
    jobs: Vec<NewJobInput>,
    total_estimated_anlas: u32,
    max_anlas: u32,
}

fn prepare_batch_jobs(
    ws: &Path,
    req: &BatchRequest,
    selections: &BTreeMap<String, crate::store::SelectionRecord>,
) -> Result<Option<PreparedBatch>> {
    let manifest = load_manifest(ws)?;
    let plan = resolve_slot_plan(&manifest)?;

    let target_slots: Vec<_> = if let Some(ref requested) = req.slot_ids {
        if requested.is_empty() {
            return Err(UibeniError::Manifest(
                "slot_ids must not be empty when specified".to_string(),
            ));
        }
        let mut selected = Vec::with_capacity(requested.len());
        let mut seen = BTreeSet::new();
        for id in requested {
            if !seen.insert(id.as_str()) {
                continue;
            }
            let slot = plan
                .slots
                .iter()
                .find(|s| &s.id == id)
                .ok_or_else(|| UibeniError::NotFound(format!("slot '{id}' not found in manifest")))?;
            if let Some(sel) = selections.get(&slot.id) {
                if !sel.state.can_agent_update() {
                    return Err(UibeniError::SlotLocked(slot.id.clone()));
                }
            }
            selected.push(slot.clone());
        }
        selected
    } else {
        plan.slots
            .iter()
            .filter(|slot| {
                selections
                    .get(&slot.id)
                    .map(|s| matches!(s.state, SelectionState::Empty))
                    .unwrap_or(true)
            })
            .cloned()
            .collect()
    };

    if target_slots.is_empty() {
        return Ok(None);
    }

    let samples_per_slot = req.samples_per_slot.unwrap_or(1).max(1);
    let max_images = req.max_images.unwrap_or(DEFAULT_MAX_IMAGES).max(1);
    let max_anlas = req.max_anlas.unwrap_or(0);

    let total_images = target_slots.len().saturating_mul(samples_per_slot);
    if total_images > max_images {
        return Err(UibeniError::BatchLimitExceeded {
            requested: total_images,
            max_images,
        });
    }

    let params_override = normalize_params_override(req.params_override.as_ref())?;
    let batch_id = format!("batch_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let mut profile_cache: BTreeMap<String, RenderProfile> = BTreeMap::new();
    let mut new_jobs = Vec::with_capacity(total_images);
    let mut total_estimated_anlas = 0u32;
    let mut anlas_reasons = Vec::new();

    for slot in &target_slots {
        let profile_path = resolve_slot_profile_path(&manifest, slot, req.profile.as_deref())?;
        if !profile_cache.contains_key(&profile_path) {
            let loaded = load_profile(ws, &profile_path)?;
            profile_cache.insert(profile_path.clone(), loaded);
        }
        let profile = &profile_cache[&profile_path];
        let slot_anlas = estimate_slot_anlas(profile, slot)?;
        let slot_total_anlas = slot_anlas.saturating_mul(samples_per_slot as u32);
        if slot_total_anlas > 0 {
            total_estimated_anlas = total_estimated_anlas.saturating_add(slot_total_anlas);
            if anlas_reasons.len() < 4 {
                anlas_reasons.push(format!(
                    "{} ({} Anlas x {})",
                    slot.id, slot_anlas, samples_per_slot
                ));
            }
        }
        let deps = collect_effective_dependencies(ws, profile, slot)?;
        let backend = profile.backend_name().to_string();
        let stage = req
            .stage
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("final")
            .to_string();
        let native_chunk = match profile {
            RenderProfile::Comfyui(comfy) if comfy.batch_size_binding.is_some() => {
                comfy.max_batch_size.clamp(1, 16) as usize
            }
            _ => 1,
        };

        let mut remaining = samples_per_slot;
        let mut next_sample_idx = 1usize;
        while remaining > 0 {
            let chunk = remaining.min(native_chunk);
            let job_seed = match resolve_job_base_seed(
                &slot.id,
                slot.seed,
                req.seed,
                req.slot_seeds.as_ref(),
            ) {
                Some(base) => base.saturating_add((next_sample_idx - 1) as u64),
                None => random_seed_u64(),
            };
            new_jobs.push(NewJobInput {
                id: format!("job_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
                batch_id: batch_id.clone(),
                slot_id: slot.id.clone(),
                profile_path: profile_path.clone(),
                backend: backend.clone(),
                sample_index: next_sample_idx as u32,
                seed: job_seed,
                depends_on: deps.clone(),
                estimated_anlas: slot_anlas.saturating_mul(chunk as u32),
                batch_size: chunk as u32,
                stage: stage.clone(),
                parent_candidate_id: None,
                params_override: params_override.clone(),
            });
            remaining -= chunk;
            next_sample_idx += chunk;
        }
    }

    if total_estimated_anlas > max_anlas {
        return Err(UibeniError::BudgetExceeded {
            estimated_anlas: total_estimated_anlas,
            max_anlas,
            reason: anlas_reasons.join(", "),
        });
    }

    Ok(Some(PreparedBatch {
        batch_id,
        jobs: new_jobs,
        total_estimated_anlas,
        max_anlas,
    }))
}

fn finish_enqueued_batch(
    ws: &Path,
    store: &AtelierStore,
    prepared: &PreparedBatch,
    inserted: &[JobRecord],
    wait_ms_opt: Option<u64>,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let queued_count = inserted
        .iter()
        .filter(|j| j.status == JobStatus::Queued)
        .count();
    let waiting_count = inserted
        .iter()
        .filter(|j| j.status == JobStatus::WaitingAnchor)
        .count();

    let worker_started = if queued_count > 0 {
        launch_worker(ws, runtime, launcher)?
    } else {
        false
    };

    let wait_ms = wait_ms_opt.unwrap_or(0).min(MAX_WAIT_MS);
    if wait_ms > 0 && queued_count > 0 {
        let start = Instant::now();
        let deadline = Duration::from_millis(wait_ms);
        while start.elapsed() < deadline {
            let current_jobs = store.list_jobs(Some(&prepared.batch_id), None)?;
            if current_jobs.iter().all(|j| j.status.is_terminal_or_parked()) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    let final_jobs = store.list_jobs(Some(&prepared.batch_id), None)?;
    let counts = store.queue_counts(Some(&prepared.batch_id))?;

    Ok(json!({
        "batch_id": prepared.batch_id,
        "enqueued": inserted.len(),
        "initial_queued": queued_count,
        "initial_waiting_anchor": waiting_count,
        "estimated_anlas": prepared.total_estimated_anlas,
        "max_anlas": prepared.max_anlas,
        "worker_started": worker_started,
        "counts": counts,
        "jobs": final_jobs,
    }))
}

fn batch_enqueue(
    ws: &Path,
    req: &BatchRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let mut store = AtelierStore::open(ws)?;
    let selections = store.list_selections()?;
    let Some(prepared) = prepare_batch_jobs(ws, req, &selections)? else {
        return Ok(json!({
            "batch_id": Value::Null,
            "enqueued": 0,
            "message": "no incomplete slots to enqueue",
            "counts": store.queue_counts(None)?,
        }));
    };

    let inserted = store.clear_staged_and_enqueue_batch(&[], &prepared.jobs, true)?;
    finish_enqueued_batch(ws, &store, &prepared, &inserted, req.wait_ms, runtime, launcher)
}

fn batch_refine(
    ws: &Path,
    req: &BatchRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let manifest = load_manifest(ws)?;
    let plan = resolve_slot_plan(&manifest)?;
    let mut store = AtelierStore::open(ws)?;
    let selections = store.list_selections()?;

    let target_slots: Vec<(&crate::planner::ResolvedSlot, String)> =
        if let Some(ref requested) = req.slot_ids {
            if requested.is_empty() {
                return Err(UibeniError::Manifest(
                    "slot_ids must not be empty when specified".to_string(),
                ));
            }
            let mut out = Vec::with_capacity(requested.len());
            let mut seen = BTreeSet::new();
            for id in requested {
                if !seen.insert(id.as_str()) {
                    continue;
                }
                let slot = plan
                    .slots
                    .iter()
                    .find(|s| &s.id == id)
                    .ok_or_else(|| {
                        UibeniError::NotFound(format!("slot '{id}' not found in manifest"))
                    })?;
                let sel = selections.get(&slot.id);
                match sel.map(|s| &s.state) {
                    Some(SelectionState::Locked { .. }) => {
                        return Err(UibeniError::SlotLocked(slot.id.clone()));
                    }
                    Some(SelectionState::Staged { candidate_id }) => {
                        out.push((slot, candidate_id.clone()));
                    }
                    _ => {
                        return Err(UibeniError::Manifest(format!(
                            "slot '{}' has no staged candidate to refine (stage a draft candidate first)",
                            slot.id
                        )));
                    }
                }
            }
            out
        } else {
            plan.slots
                .iter()
                .filter_map(|slot| match selections.get(&slot.id).map(|s| &s.state) {
                    Some(SelectionState::Staged { candidate_id }) => {
                        Some((slot, candidate_id.clone()))
                    }
                    _ => None,
                })
                .collect()
        };

    if target_slots.is_empty() {
        return Ok(json!({
            "batch_id": Value::Null,
            "enqueued": 0,
            "message": "no staged slots to refine",
            "counts": store.queue_counts(None)?,
        }));
    }

    let samples_per_slot = req.samples_per_slot.unwrap_or(1).max(1);
    let max_images = req.max_images.unwrap_or(DEFAULT_MAX_IMAGES).max(1);
    let max_anlas = req.max_anlas.unwrap_or(0);
    let total_images = target_slots.len().saturating_mul(samples_per_slot);
    if total_images > max_images {
        return Err(UibeniError::BatchLimitExceeded {
            requested: total_images,
            max_images,
        });
    }

    let params_override = normalize_params_override(req.params_override.as_ref())?;
    let batch_id = format!("batch_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let mut profile_cache: BTreeMap<String, RenderProfile> = BTreeMap::new();
    let mut new_jobs = Vec::with_capacity(total_images);
    let mut total_estimated_anlas = 0u32;
    let mut anlas_reasons = Vec::new();

    for (slot, parent_cand_id) in &target_slots {
        let primary_profile = resolve_slot_profile_path(&manifest, slot, None)
            .ok()
            .and_then(|p_path| {
                if !profile_cache.contains_key(&p_path) && ws.join(&p_path).is_file() {
                    if let Ok(loaded) = load_profile(ws, &p_path) {
                        profile_cache.insert(p_path.clone(), loaded);
                    }
                }
                profile_cache.get(&p_path).cloned()
            });
        let refine_path = resolve_slot_refine_profile_path(
            &manifest,
            slot,
            primary_profile.as_ref(),
            req.profile.as_deref(),
        )?;
        if !profile_cache.contains_key(&refine_path) {
            let loaded = load_profile(ws, &refine_path)?;
            profile_cache.insert(refine_path.clone(), loaded);
        }
        let profile = &profile_cache[&refine_path];
        let slot_anlas = estimate_slot_anlas(profile, slot)?;
        let slot_total_anlas = slot_anlas.saturating_mul(samples_per_slot as u32);
        if slot_total_anlas > 0 {
            total_estimated_anlas = total_estimated_anlas.saturating_add(slot_total_anlas);
            if anlas_reasons.len() < 4 {
                anlas_reasons.push(format!(
                    "{} ({} Anlas x {})",
                    slot.id, slot_anlas, samples_per_slot
                ));
            }
        }
        let deps = collect_effective_dependencies(ws, profile, slot)?;
        let backend = profile.backend_name().to_string();
        let native_chunk = match profile {
            RenderProfile::Comfyui(comfy) if comfy.batch_size_binding.is_some() => {
                comfy.max_batch_size.clamp(1, 16) as usize
            }
            _ => 1,
        };
        let mut remaining = samples_per_slot;
        let mut next_sample_idx = 1usize;
        while remaining > 0 {
            let chunk = remaining.min(native_chunk);
            let job_seed = match resolve_job_base_seed(
                &slot.id,
                slot.seed,
                req.seed,
                req.slot_seeds.as_ref(),
            ) {
                Some(base) => base.saturating_add((next_sample_idx - 1) as u64),
                None => random_seed_u64(),
            };
            new_jobs.push(NewJobInput {
                id: format!("job_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
                batch_id: batch_id.clone(),
                slot_id: slot.id.clone(),
                profile_path: refine_path.clone(),
                backend: backend.clone(),
                sample_index: next_sample_idx as u32,
                seed: job_seed,
                depends_on: deps.clone(),
                estimated_anlas: slot_anlas.saturating_mul(chunk as u32),
                batch_size: chunk as u32,
                stage: "refine".to_string(),
                parent_candidate_id: Some(parent_cand_id.clone()),
                params_override: params_override.clone(),
            });
            remaining -= chunk;
            next_sample_idx += chunk;
        }
    }

    if total_estimated_anlas > max_anlas {
        return Err(UibeniError::BudgetExceeded {
            estimated_anlas: total_estimated_anlas,
            max_anlas,
            reason: anlas_reasons.join(", "),
        });
    }

    let prepared = PreparedBatch {
        batch_id,
        jobs: new_jobs,
        total_estimated_anlas,
        max_anlas,
    };
    let inserted = store.clear_staged_and_enqueue_batch(&[], &prepared.jobs, true)?;
    finish_enqueued_batch(ws, &store, &prepared, &inserted, req.wait_ms, runtime, launcher)
}

fn batch_recover(ws: &Path, req: &BatchRequest, runtime: &RuntimeConfig) -> Result<Value> {
    let mut store = AtelierStore::open(ws)?;
    let uncertain_jobs = store.list_jobs(req.batch_id.as_deref(), Some(JobStatus::Uncertain))?;
    let slot_filter: Option<BTreeSet<&str>> = req
        .slot_ids
        .as_ref()
        .map(|ids| ids.iter().map(String::as_str).collect());
    let discard = req.acknowledge_discard.unwrap_or(false);

    let comfy = ComfyUiClient::new(
        runtime.comfyui_url.clone(),
        runtime.comfyui_auth_header.clone(),
        30_000,
    );

    let mut recovered_completed = Vec::new();
    let mut still_running = Vec::new();
    let mut marked_failed = Vec::new();
    let mut unrecoverable = Vec::new();

    for job in uncertain_jobs {
        if let Some(ref filter) = slot_filter {
            if !filter.contains(job.slot_id.as_str()) {
                continue;
            }
        }
        if job.backend == "comfyui" {
            if let Some(ref prompt_id) = job.remote_job_id {
                let output_node = load_profile(ws, &job.profile_path)
                    .ok()
                    .and_then(|p| match p {
                        RenderProfile::Comfyui(comfy) => {
                            resolve_comfyui_output_node(ws, &comfy).ok().flatten()
                        }
                        RenderProfile::Novelai(_) => None,
                    });
                match comfy.fetch_history_once_with_limit(
                    prompt_id,
                    output_node.as_deref(),
                    job.batch_size.max(1) as usize,
                ) {
                    Ok(ComfyHistoryPoll::Completed(images)) => {
                        if !images.is_empty() {
                            save_comfy_outputs_and_complete(
                                &mut store,
                                &job,
                                &images,
                                None,
                                prompt_id,
                                None,
                                true,
                            )?;
                            recovered_completed.push(job.id.clone());
                        }
                    }
                    Ok(ComfyHistoryPoll::Error(msgs)) => {
                        store.fail_job(
                            &job.id,
                            "COMFYUI_EXECUTION_FAILED",
                            &msgs.join("; "),
                            None,
                        )?;
                        marked_failed.push(job.id.clone());
                    }
                    Ok(ComfyHistoryPoll::Pending) => {
                        if comfy.is_prompt_in_queue(prompt_id).unwrap_or(false) {
                            store.mark_job_running(&job.id, Some(prompt_id))?;
                            still_running.push(job.id.clone());
                        } else {
                            store.fail_job(
                                &job.id,
                                "COMFYUI_NOT_FOUND_ON_SERVER",
                                "prompt_id not found in ComfyUI queue or history; safe to enqueue manually",
                                None,
                            )?;
                            marked_failed.push(job.id.clone());
                        }
                    }
                    Err(err) => {
                        unrecoverable.push(json!({
                            "job_id": job.id,
                            "slot_id": job.slot_id,
                            "backend": job.backend,
                            "reason": format!("failed to query ComfyUI history: {err}"),
                        }));
                    }
                }
                continue;
            }
        }

        if discard {
            store.fail_job(
                &job.id,
                "UNCERTAIN_DISCARDED_BY_USER",
                "uncertain job acknowledged and discarded without auto-resubmitting",
                None,
            )?;
            marked_failed.push(job.id.clone());
        } else {
            unrecoverable.push(json!({
                "job_id": job.id,
                "slot_id": job.slot_id,
                "backend": job.backend,
                "reason": "no remote_job_id available for reconciliation; pass acknowledge_discard=true to clear without auto-resubmitting",
            }));
        }
    }

    Ok(json!({
        "recovered_completed": recovered_completed,
        "still_running": still_running,
        "marked_failed": marked_failed,
        "unrecoverable": unrecoverable,
        "counts": store.queue_counts(req.batch_id.as_deref())?,
    }))
}

pub fn handle_review(
    req: &ReviewRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let ws = Path::new(&req.workspace_dir);
    match req.action.as_str() {
        "summary" => {
            let manifest = load_manifest(ws)?;
            let plan = resolve_slot_plan(&manifest)?;
            let ws_display = clean_display_path(ws);
            let rt_clean_path = PathBuf::from(&ws_display).join(crate::store::UIBENI_RUNTIME_DIR);
            let store_opt = AtelierStore::open_read_only(ws)?;
            let selections = match &store_opt {
                Some(s) => s.list_selections()?,
                None => BTreeMap::new(),
            };
            let counts = match &store_opt {
                Some(s) => s.queue_counts(None)?,
                None => QueueCounts::default(),
            };
            let last_errors = match &store_opt {
                Some(s) => s.latest_error_jobs_by_slot(req.slot_id.as_deref())?,
                None => BTreeMap::new(),
            };
            let include_rejected = req.include_rejected.unwrap_or(false);
            let mut all_cands = if req.slot_id.is_none() {
                match &store_opt {
                    Some(s) => Some(s.list_all_candidates(include_rejected)?),
                    None => Some(BTreeMap::new()),
                }
            } else {
                None
            };
            let slot_ids_filter: Option<BTreeSet<&str>> = req
                .slot_ids
                .as_ref()
                .filter(|ids| !ids.is_empty())
                .map(|ids| ids.iter().map(String::as_str).collect());
            let slot_needle = req
                .slot_filter
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty());

            let mut slots_json = Vec::new();
            for slot in &plan.slots {
                if let Some(ref target_id) = req.slot_id {
                    if &slot.id != target_id {
                        continue;
                    }
                } else {
                    if let Some(ref set) = slot_ids_filter {
                        if !set.contains(slot.id.as_str()) {
                            continue;
                        }
                    }
                    if let Some(ref needle) = slot_needle {
                        if !slot.id.to_ascii_lowercase().contains(needle) {
                            continue;
                        }
                    }
                }
                let sel = selections
                    .get(&slot.id)
                    .map(|s| s.state.clone())
                    .unwrap_or_default();
                let cands = if let Some(ref mut map) = all_cands {
                    map.remove(&slot.id).unwrap_or_default()
                } else {
                    match &store_opt {
                        Some(s) => s.list_candidates(&slot.id, include_rejected)?,
                        None => Vec::new(),
                    }
                };
                let selected_image_path = match sel.candidate_id() {
                    Some(cid) => cands
                        .iter()
                        .find(|c| c.id == cid)
                        .map(|c| c.file_rel_path.clone())
                        .or_else(|| {
                            store_opt
                                .as_ref()
                                .and_then(|s| s.get_candidate(cid).ok().flatten())
                                .map(|c| c.file_rel_path)
                        })
                        .map(|rel| Value::String(join_clean_path(&rt_clean_path, &rel)))
                        .unwrap_or(Value::Null),
                    None => Value::Null,
                };
                let latest_cand = cands
                    .iter()
                    .rev()
                    .find(|c| !c.rejected)
                    .or_else(|| cands.last());
                let latest_candidate_id = latest_cand
                    .map(|c| Value::String(c.id.clone()))
                    .unwrap_or(Value::Null);
                let latest_candidate_path = latest_cand
                    .map(|c| Value::String(join_clean_path(&rt_clean_path, &c.file_rel_path)))
                    .unwrap_or(Value::Null);
                let last_error = last_errors
                    .get(&slot.id)
                    .map(serde_json::to_value)
                    .transpose()?
                    .unwrap_or(Value::Null);
                slots_json.push(json!({
                    "slot_id": slot.id,
                    "role": slot.role,
                    "depth": slot.depth,
                    "is_anchor": slot.is_anchor,
                    "depends_on": slot.depends_on,
                    "selection": sel,
                    "selected_image_path": selected_image_path,
                    "latest_candidate_id": latest_candidate_id,
                    "latest_candidate_path": latest_candidate_path,
                    "last_error": last_error,
                    "candidate_count": cands.len(),
                    "candidates": cands,
                }));
            }
            Ok(json!({
                "workspace_name": manifest.name,
                "queue_counts": counts,
                "slots": slots_json,
            }))
        }
        "contact_sheet" => {
            let include_rejected = req.include_rejected.unwrap_or(false);
            let sheet_opts = ContactSheetOptions {
                include_rejected,
                inspect_roi: req.inspect_roi.clone(),
            };
            if let Some(slot_id) = req
                .slot_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if req.slot_ids.as_ref().map(|v| v.is_empty()).unwrap_or(true) {
                    let report = build_contact_sheet_with_options(ws, slot_id, &sheet_opts)?;
                    return Ok(serde_json::to_value(report)?);
                }
            }

            let target_ids: Vec<String> = if let Some(ref ids) = req.slot_ids {
                if ids.is_empty() {
                    return Err(UibeniError::Manifest(
                        "slot_ids must not be empty when specified".to_string(),
                    ));
                }
                ids.clone()
            } else {
                let manifest = load_manifest(ws)?;
                let plan = resolve_slot_plan(&manifest)?;
                let store_opt = AtelierStore::open_read_only(ws)?;
                let selections = match &store_opt {
                    Some(s) => s.list_selections()?,
                    None => BTreeMap::new(),
                };
                let counts = match &store_opt {
                    Some(s) => s.candidate_counts_by_slot()?,
                    None => BTreeMap::new(),
                };
                let needle = req
                    .slot_filter
                    .as_deref()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());

                let mut unconfirmed = Vec::new();
                let mut all_with_candidates = Vec::new();
                for slot in &plan.slots {
                    if let Some(ref f) = needle {
                        if !slot.id.to_ascii_lowercase().contains(f) {
                            continue;
                        }
                    }
                    if counts.get(&slot.id).copied().unwrap_or(0) == 0 && !include_rejected {
                        continue;
                    }
                    all_with_candidates.push(slot.id.clone());
                    let is_locked = selections
                        .get(&slot.id)
                        .map(|s| matches!(s.state, SelectionState::Locked { .. }))
                        .unwrap_or(false);
                    if !is_locked {
                        unconfirmed.push(slot.id.clone());
                    }
                }
                if !unconfirmed.is_empty() {
                    unconfirmed
                } else {
                    all_with_candidates
                }
            };

            let max_per_sheet = req.max_slots_per_sheet.unwrap_or(8);
            let report =
                build_mega_contact_sheets_with_options(ws, &target_ids, max_per_sheet, &sheet_opts)?;
            Ok(serde_json::to_value(report)?)
        }
        "decide" => handle_review_decide(ws, req, runtime, launcher),
        "prepare_edit" => {
            let prep = prepare_edit(
                ws,
                &PrepareEditRequest {
                    slot_id: req.slot_id.clone(),
                    slot_ids: req.slot_ids.clone(),
                    candidate_id: req.candidate_id.clone(),
                    stage_dir: req.stage_dir.clone(),
                },
            )?;
            Ok(serde_json::to_value(prep)?)
        }
        "ingest" => {
            let items = if let Some(ref list) = req.ingests {
                list.clone()
            } else {
                let slot_id = req.slot_id.clone().ok_or_else(|| {
                    UibeniError::Manifest(
                        "ingest requires 'ingests' array or single 'slot_id' + 'image_path'"
                            .to_string(),
                    )
                })?;
                let image_path = req.image_path.clone().ok_or_else(|| {
                    UibeniError::Manifest("ingest requires 'image_path'".to_string())
                })?;
                vec![IngestItem {
                    slot_id,
                    image_path,
                    parent_candidate_id: req.parent_candidate_id.clone(),
                    ref_slot_id: req.ref_slot_id.clone(),
                    instruction: req.instruction.clone(),
                    backend: req.backend.clone(),
                    match_anchor_canvas: req.match_anchor_canvas,
                    feather_region: req.feather_region.clone(),
                    feather_ratio: req.feather_ratio,
                    auto_stage: req.auto_stage,
                    allow_multi_hop: req.allow_multi_hop,
                }]
            };
            let (mut report, should_start) = ingest_candidates(ws, &items)?;
            if should_start {
                report.worker_started = launch_worker(ws, runtime, launcher)?;
            }
            Ok(serde_json::to_value(report)?)
        }
        "stage_pick" => {
            let slot_id = req.slot_id.as_deref().ok_or_else(|| {
                UibeniError::Manifest("stage_pick requires 'slot_id'".to_string())
            })?;
            let raw_cid = req.candidate_id.as_deref().ok_or_else(|| {
                UibeniError::Manifest("stage_pick requires 'candidate_id'".to_string())
            })?;
            let mut store = AtelierStore::open(ws)?;
            let resolved_cid = resolve_candidate_id_or_badge(&store, slot_id, raw_cid)?;
            let (selection, promoted) = store.stage_pick(slot_id, &resolved_cid)?;
            let worker_started = if promoted > 0 && !store.is_paused()? {
                launch_worker(ws, runtime, launcher)?
            } else {
                false
            };
            Ok(json!({
                "selection": selection,
                "promoted_waiting_jobs": promoted,
                "worker_started": worker_started,
            }))
        }
        "reject" => {
            let slot_id = req
                .slot_id
                .as_deref()
                .ok_or_else(|| UibeniError::Manifest("reject requires 'slot_id'".to_string()))?;
            let mut ids = Vec::new();
            if let Some(ref single) = req.candidate_id {
                ids.push(single.clone());
            }
            if let Some(ref list) = req.candidate_ids {
                ids.extend(list.iter().cloned());
            }
            if ids.is_empty() {
                return Err(UibeniError::Manifest(
                    "reject requires 'candidate_id' or 'candidate_ids'".to_string(),
                ));
            }
            let mut store = AtelierStore::open(ws)?;
            let prev_studio_rev = store.studio_rev()?;
            let mut resolved = Vec::with_capacity(ids.len());
            for raw in &ids {
                resolved.push(resolve_candidate_id_or_badge(&store, slot_id, raw)?);
            }
            let rejected = store.reject_candidates(slot_id, &resolved, true)?;
            let studio_rev = store.studio_rev()?;
            Ok(json!({
                "slot_id": slot_id,
                "rejected_count": rejected,
                "selection": store.get_selection(slot_id)?,
                "prev_studio_rev": prev_studio_rev,
                "studio_rev": studio_rev,
            }))
        }
        "unreject" => {
            let slot_id = req
                .slot_id
                .as_deref()
                .ok_or_else(|| UibeniError::Manifest("unreject requires 'slot_id'".to_string()))?;
            let mut ids = Vec::new();
            if let Some(ref single) = req.candidate_id {
                ids.push(single.clone());
            }
            if let Some(ref list) = req.candidate_ids {
                ids.extend(list.iter().cloned());
            }
            if ids.is_empty() {
                return Err(UibeniError::Manifest(
                    "unreject requires 'candidate_id' or 'candidate_ids'".to_string(),
                ));
            }
            let mut store = AtelierStore::open(ws)?;
            let restored = store.unreject_candidates(slot_id, &ids, true)?;
            Ok(json!({
                "slot_id": slot_id,
                "restored_count": restored,
                "selection": store.get_selection(slot_id)?,
            }))
        }
        "reroll" => {
            let slot_id = req
                .slot_id
                .as_deref()
                .ok_or_else(|| UibeniError::Manifest("reroll requires 'slot_id'".to_string()))?;
            let batch_req = BatchRequest {
                workspace_dir: req.workspace_dir.clone(),
                action: "enqueue".to_string(),
                profile: req.profile.clone(),
                slot_ids: Some(vec![slot_id.to_string()]),
                samples_per_slot: Some(req.samples_per_slot.unwrap_or(1).max(1)),
                max_anlas: Some(req.max_anlas.unwrap_or(0)),
                max_images: Some(DEFAULT_MAX_IMAGES),
                wait_ms: req.wait_ms,
                batch_id: None,
                acknowledge_discard: None,
                stage: None,
                seed: req.seed,
                slot_seeds: req.slot_seeds.clone(),
                params_override: req.params_override.clone(),
            };
            let mut store = AtelierStore::open(ws)?;
            let selections = store.list_selections()?;
            let Some(prepared) = prepare_batch_jobs(ws, &batch_req, &selections)? else {
                return Ok(json!({
                    "batch_id": Value::Null,
                    "enqueued": 0,
                    "message": "no slot to reroll",
                    "counts": store.queue_counts(None)?,
                }));
            };
            let inserted = store.clear_staged_and_enqueue_batch(
                &[slot_id.to_string()],
                &prepared.jobs,
                true,
            )?;
            finish_enqueued_batch(
                ws,
                &store,
                &prepared,
                &inserted,
                batch_req.wait_ms,
                runtime,
                launcher,
            )
        }
        "lookbook" => {
            let effective_slot_ids = req.slot_ids.clone().or_else(|| {
                req.slot_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![s.to_string()])
            });
            let report = build_lookbook(
                ws,
                &LookbookOptions {
                    slot_ids: effective_slot_ids,
                    slot_filter: req.slot_filter.clone(),
                    columns: req.columns,
                    title: req.title.clone(),
                    output_path: req.output_path.clone(),
                    copy_originals_dir: req.copy_originals_dir.clone(),
                },
            )?;
            Ok(serde_json::to_value(report)?)
        }
        "stage_preview" => {
            let bg_path = req
                .bg_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    UibeniError::Manifest("stage_preview requires 'bg_path'".to_string())
                })?
                .to_string();
            let effective_slot_ids = req.slot_ids.clone().or_else(|| {
                req.slot_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![s.to_string()])
            });
            let report = build_stage_preview(
                ws,
                &StagePreviewOptions {
                    bg_path,
                    slot_ids: effective_slot_ids,
                    sprite_paths: req.sprite_paths.clone(),
                    labels: req.labels.clone(),
                    mode: req.mode.clone(),
                    dialogue_bar: req.dialogue_bar,
                    columns: req.columns,
                    title: req.title.clone(),
                    output_path: req.output_path.clone(),
                },
            )?;
            Ok(serde_json::to_value(report)?)
        }
        other => Err(UibeniError::Manifest(format!(
            "unsupported uibeni_review action '{other}' (expected summary|contact_sheet|lookbook|stage_preview|stage_pick|reject|unreject|reroll|decide|prepare_edit|ingest)"
        ))),
    }
}

fn handle_review_decide(
    ws: &Path,
    req: &ReviewRequest,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<Value> {
    let mut store = AtelierStore::open(ws)?;
    let reroll_list: Vec<String> = req
        .reroll_slots
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let prepared_reroll = if !reroll_list.is_empty() {
        let current_selections = store.list_selections()?;
        let batch_req = BatchRequest {
            workspace_dir: req.workspace_dir.clone(),
            action: "enqueue".to_string(),
            profile: req.profile.clone(),
            slot_ids: Some(reroll_list.clone()),
            samples_per_slot: Some(req.samples_per_slot.unwrap_or(1).max(1)),
            max_anlas: Some(req.max_anlas.unwrap_or(0)),
            max_images: Some(DEFAULT_MAX_IMAGES),
            wait_ms: req.wait_ms,
            batch_id: None,
            acknowledge_discard: None,
            stage: None,
            seed: req.seed,
            slot_seeds: req.slot_seeds.clone(),
            params_override: req.params_override.clone(),
        };
        prepare_batch_jobs(ws, &batch_req, &current_selections)?
    } else {
        None
    };

    let tx_input = ReviewDecisionTxInput {
        rejects: req.rejects.clone().unwrap_or_default(),
        picks: req.picks.clone().unwrap_or_default(),
        crops: req.crops.clone().unwrap_or_default(),
        reroll_slots: reroll_list,
        reroll_jobs: prepared_reroll
            .as_ref()
            .map(|p| p.jobs.clone())
            .unwrap_or_default(),
        by_agent: true,
    };
    let tx_out = store.apply_review_decision(&tx_input)?;

    if let Some(ref prepared) = prepared_reroll {
        let reroll_batch = finish_enqueued_batch(
            ws,
            &store,
            prepared,
            &tx_out.reroll_inserted,
            req.wait_ms,
            runtime,
            launcher,
        )?;
        let reroll_worker_started = reroll_batch
            .get("worker_started")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let worker_started = if reroll_worker_started {
            true
        } else if tx_out.promoted_waiting_jobs > 0 && !store.is_paused()? {
            launch_worker(ws, runtime, launcher)?
        } else {
            false
        };
        return Ok(json!({
            "staged_count": tx_out.staged_count,
            "cropped_count": tx_out.cropped_count,
            "rejected_count": tx_out.rejected_count,
            "promoted_waiting_jobs": tx_out.promoted_waiting_jobs,
            "worker_started": worker_started,
            "reroll_batch": reroll_batch,
            "selections": tx_out.selections,
        }));
    }

    let worker_started = if tx_out.promoted_waiting_jobs > 0 && !store.is_paused()? {
        launch_worker(ws, runtime, launcher)?
    } else {
        false
    };

    Ok(json!({
        "staged_count": tx_out.staged_count,
        "cropped_count": tx_out.cropped_count,
        "rejected_count": tx_out.rejected_count,
        "promoted_waiting_jobs": tx_out.promoted_waiting_jobs,
        "worker_started": worker_started,
        "reroll_batch": Value::Null,
        "selections": tx_out.selections,
    }))
}

pub fn handle_export(req: &ExportRequest) -> Result<ExportReport> {
    export_workspace(
        Path::new(&req.workspace_dir),
        &ExportOptions {
            include_staged: req.include_staged,
            dry_run: req.dry_run,
            slot_ids: req.slot_ids.clone(),
            force: req.force,
            prune_orphans: req.prune_orphans,
        },
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct GcReport {
    pub dry_run: bool,
    pub removed_rejected_files: usize,
    pub removed_orphan_thumbs: usize,
    pub removed_temp_sheets: usize,
    #[cfg_attr(test, ts(type = "number"))]
    pub freed_bytes: u64,
}

pub fn gc_workspace(workspace_dir: &Path, dry_run: bool) -> Result<GcReport> {
    let Some(store) = AtelierStore::open_read_only(workspace_dir)? else {
        return Ok(GcReport {
            dry_run,
            removed_rejected_files: 0,
            removed_orphan_thumbs: 0,
            removed_temp_sheets: 0,
            freed_bytes: 0,
        });
    };

    let rt_dir = store.runtime_dir();
    let mut removed_rejected_files = 0usize;
    let mut freed_bytes = 0u64;

    let mut gc_deleted_cand_ids = Vec::new();
    for cand in store.list_unreferenced_rejected_candidates()? {
        let full = rt_dir.join(&cand.file_rel_path);
        if full.is_file() {
            let size = std::fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
            if !dry_run && std::fs::remove_file(&full).is_ok() {
                gc_deleted_cand_ids.push(cand.id.clone());
            }
            removed_rejected_files += 1;
            freed_bytes = freed_bytes.saturating_add(size);
        } else if !dry_run {
            gc_deleted_cand_ids.push(cand.id.clone());
        }
    }
    if !dry_run && !gc_deleted_cand_ids.is_empty() {
        drop(store);
        if let Some(mut rw_store) = AtelierStore::open_if_exists(workspace_dir)? {
            let _ = rw_store.delete_unreferenced_rejected_candidates(&gc_deleted_cand_ids);
        }
        let Some(reopened) = AtelierStore::open_read_only(workspace_dir)? else {
            return Ok(GcReport {
                dry_run,
                removed_rejected_files,
                removed_orphan_thumbs: 0,
                removed_temp_sheets: 0,
                freed_bytes,
            });
        };
        return finish_gc_thumbs_and_sheets(
            &reopened,
            &rt_dir,
            dry_run,
            removed_rejected_files,
            freed_bytes,
        );
    }

    finish_gc_thumbs_and_sheets(
        &store,
        &rt_dir,
        dry_run,
        removed_rejected_files,
        freed_bytes,
    )
}

fn finish_gc_thumbs_and_sheets(
    store: &AtelierStore,
    rt_dir: &Path,
    dry_run: bool,
    removed_rejected_files: usize,
    mut freed_bytes: u64,
) -> Result<GcReport> {
    let mut removed_orphan_thumbs = 0usize;
    let mut removed_temp_sheets = 0usize;

    let active_thumb_names: BTreeSet<String> = store
        .list_active_candidate_sha256s()?
        .into_iter()
        .filter_map(|sha| {
            Path::new(&thumb_rel_path(&sha))
                .file_name()
                .and_then(|n| n.to_str())
                .map(String::from)
        })
        .collect();
    let thumbs_dir = rt_dir.join(THUMB_DIR_NAME);
    if thumbs_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&thumbs_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let fname = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                if !active_thumb_names.contains(fname) {
                    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    if !dry_run {
                        let _ = std::fs::remove_file(&path);
                    }
                    removed_orphan_thumbs += 1;
                    freed_bytes = freed_bytes.saturating_add(size);
                }
            }
        }
    }

    let sheets_dir = rt_dir.join("sheets");
    if sheets_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&sheets_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    if !dry_run {
                        let _ = std::fs::remove_file(&path);
                    }
                    removed_temp_sheets += 1;
                    freed_bytes = freed_bytes.saturating_add(size);
                }
            }
        }
    }

    Ok(GcReport {
        dry_run,
        removed_rejected_files,
        removed_orphan_thumbs,
        removed_temp_sheets,
        freed_bytes,
    })
}

pub fn handle_danbooru(req: &DanbooruRequest) -> Result<Value> {
    match req.action.as_str() {
        "search" => {
            let query = req.query.as_deref().unwrap_or("");
            let limit = req.limit.unwrap_or(20);
            let hits = search_tags(query, req.category.as_deref(), limit);
            Ok(json!({
                "query": query,
                "count": hits.len(),
                "tags": hits,
            }))
        }
        "validate" => {
            let tags = req.tags.as_deref().unwrap_or(&[]);
            let results = validate_tags(tags);
            Ok(json!({
                "count": results.len(),
                "results": results,
            }))
        }
        other => Err(UibeniError::Manifest(format!(
            "unsupported danbooru_tag action '{other}' (expected 'search' or 'validate')"
        ))),
    }
}

pub fn resolve_candidate_id_or_badge(
    store: &AtelierStore,
    slot_id: &str,
    raw: &str,
) -> Result<String> {
    let trimmed = raw.trim();
    if let Some(num_str) = trimmed.strip_prefix('#') {
        if let Ok(idx) = num_str.parse::<usize>() {
            if idx >= 1 {
                let active = store.list_candidates(slot_id, false)?;
                if let Some(found) = active.get(idx - 1) {
                    return Ok(found.id.clone());
                }
            }
        }
    }
    Ok(trimmed.to_string())
}

fn launch_worker(
    ws: &Path,
    runtime: &RuntimeConfig,
    launcher: &WorkerLauncher,
) -> Result<bool> {
    match launcher {
        WorkerLauncher::SpawnDetached => ensure_worker_spawned(ws),
        WorkerLauncher::RunInline(opts) => {
            let report = run_worker_until_idle(ws, runtime, opts)?;
            Ok(report.acquired)
        }
        WorkerLauncher::None => Ok(false),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct StudioCandidateView {
    pub id: String,
    pub badge: String,
    pub sha256: String,
    pub abs_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb_path: Option<String>,
    pub width: u32,
    pub height: u32,
    #[cfg_attr(test, ts(type = "number"))]
    pub seed: u64,
    pub backend: String,
    pub rejected: bool,
    pub stage: String,
    pub generation_hop: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_candidate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quality_hints: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(type = "Record<string, unknown> | null"))]
    pub recipe: Option<Value>,
    #[cfg_attr(test, ts(type = "number"))]
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct StudioSlotView {
    pub id: String,
    pub role: SlotRole,
    pub profile: Option<String>,
    pub output_rel_path: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub axis_values: BTreeMap<String, String>,
    pub depends_on: Vec<String>,
    pub depth: usize,
    pub is_anchor: bool,
    pub estimated_anlas: u32,
    pub selection: SelectionState,
    pub crop: Option<CropRect>,
    pub has_uncertain_job: bool,
    pub active_job_status: Option<JobStatus>,
    pub ref_image_path: Option<String>,
    pub ref_label: Option<String>,
    pub rejected_count: usize,
    pub candidates: Vec<StudioCandidateView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct StudioQueueSummary {
    pub paused: bool,
    pub lease: Option<WorkerLeaseInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_progress: Option<LiveProgressInfo>,
    pub counts: QueueCounts,
    pub recent_jobs: Vec<JobRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct StudioSnapshot {
    pub workspace_dir: String,
    pub workspace_name: String,
    pub default_profile: Option<String>,
    pub target_bot_dir: Option<String>,
    #[cfg_attr(test, ts(type = "number"))]
    pub studio_rev: i64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub axes: BTreeMap<String, Vec<String>>,
    pub total_slots: usize,
    pub anchor_slots: usize,
    pub empty_slots: usize,
    pub staged_slots: usize,
    pub locked_slots: usize,
    pub uncertain_slots: usize,
    pub estimated_anlas_total: u32,
    pub queue: StudioQueueSummary,
    pub slots: Vec<StudioSlotView>,
}

fn strip_win_verbatim(raw: String) -> String {
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw
    }
}

fn clean_display_path(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_win_verbatim(resolved.to_string_lossy().to_string())
}

fn join_clean_path(base: &Path, rel: &str) -> String {
    let joined = base.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    strip_win_verbatim(joined.to_string_lossy().to_string())
}

fn compute_candidate_quality_hints(
    cand: &CandidateRecord,
    ref_dhash: Option<u64>,
    is_anchor: bool,
) -> Vec<String> {
    let mut hints = Vec::new();
    if !is_anchor {
        if let (Some(rdh), Some(cdh)) = (ref_dhash, cand.dhash) {
            if dhash_distance(rdh, cdh) <= 2 {
                hints.push("SAME?".to_string());
            }
        }
    }
    if cand.width >= 128 && cand.height >= 128 {
        if let Some(sharp) = cand.sharpness {
            if sharp < 8.0 {
                hints.push("BLUR?".to_string());
            }
        }
    }
    hints
}

fn build_candidate_view(
    rt_clean_path: &Path,
    cand: &CandidateRecord,
    badge: String,
    ref_dhash: Option<u64>,
    is_anchor: bool,
    missing_thumbs: &mut Vec<(String, PathBuf)>,
    seen_missing: &mut BTreeSet<String>,
) -> StudioCandidateView {
    let tpath = thumb_abs_path(rt_clean_path, &cand.sha256);
    let abs_path = join_clean_path(rt_clean_path, &cand.file_rel_path);
    let thumb_path = if tpath.is_file() {
        Some(strip_win_verbatim(tpath.to_string_lossy().to_string()))
    } else {
        if seen_missing.insert(cand.sha256.clone()) {
            let src = rt_clean_path.join(
                cand.file_rel_path
                    .replace('/', std::path::MAIN_SEPARATOR_STR),
            );
            if src.is_file() {
                missing_thumbs.push((cand.sha256.clone(), src));
            }
        }
        None
    };

    StudioCandidateView {
        id: cand.id.clone(),
        badge,
        sha256: cand.sha256.clone(),
        abs_path,
        thumb_path,
        width: cand.width,
        height: cand.height,
        seed: cand.seed,
        backend: cand.backend.clone(),
        rejected: cand.rejected,
        stage: cand.stage.clone(),
        generation_hop: cand.generation_hop,
        parent_candidate_id: cand.parent_candidate_id.clone(),
        quality_hints: compute_candidate_quality_hints(cand, ref_dhash, is_anchor),
        recipe: cand.recipe.clone(),
        created_at: cand.created_at,
    }
}

pub fn studio_db_fingerprint(workspace_dir: &Path) -> Result<Option<String>> {
    let Some(store) = AtelierStore::open_read_only(workspace_dir)? else {
        return Ok(None);
    };
    Ok(Some(store.studio_db_fingerprint()?))
}

pub fn studio_db_rev(workspace_dir: &Path) -> Result<Option<i64>> {
    let Some(store) = AtelierStore::open_read_only(workspace_dir)? else {
        return Ok(None);
    };
    Ok(Some(store.studio_rev()?))
}

pub fn handle_list_rejected(workspace_dir: &Path, slot_id: &str) -> Result<Vec<StudioCandidateView>> {
    let ws_display = clean_display_path(workspace_dir);
    let rt_clean_path = PathBuf::from(&ws_display).join(crate::store::UIBENI_RUNTIME_DIR);
    let Some(store) = AtelierStore::open_read_only(workspace_dir)? else {
        return Ok(Vec::new());
    };
    let rejected = store.list_rejected_candidates(slot_id)?;
    let mut missing = Vec::new();
    let mut seen = BTreeSet::new();
    Ok(rejected
        .iter()
        .filter(|cand| {
            rt_clean_path
                .join(
                    cand.file_rel_path
                        .replace('/', std::path::MAIN_SEPARATOR_STR),
                )
                .is_file()
        })
        .enumerate()
        .map(|(idx, cand)| {
            build_candidate_view(
                &rt_clean_path,
                cand,
                format!("X{}", idx + 1),
                None,
                true,
                &mut missing,
                &mut seen,
            )
        })
        .collect())
}

pub fn handle_studio_snapshot_cached(
    workspace_dir: &Path,
    cache: &mut AtelierCache,
) -> Result<(StudioSnapshot, Vec<(String, PathBuf)>)> {
    let ws_display = clean_display_path(workspace_dir);
    let ws_clean_path = PathBuf::from(&ws_display);
    let rt_clean_path = ws_clean_path.join(crate::store::UIBENI_RUNTIME_DIR);

    let entry = cache.entry_mut(workspace_dir);
    let (manifest_ref, plan_ref) = entry.get_or_load_manifest_and_plan(workspace_dir)?;
    let manifest = manifest_ref.clone();
    let plan = plan_ref.clone();

    let (
        studio_rev,
        selections,
        active_and_uncertain,
        recent_jobs,
        queue_counts,
        paused,
        lease,
        all_candidates,
        rejected_counts,
    ) = {
        let store_opt = entry.get_or_open_ro_store(workspace_dir)?;
        match store_opt {
            Some(store) => {
                let b = store.read_snapshot_bundle()?;
                (
                    b.studio_rev,
                    b.selections,
                    b.active_and_uncertain,
                    b.recent_jobs,
                    b.queue_counts,
                    b.paused,
                    b.lease,
                    b.all_candidates,
                    b.rejected_counts,
                )
            }
            None => (
                0,
                BTreeMap::new(),
                Vec::new(),
                Vec::new(),
                QueueCounts::default(),
                false,
                None,
                BTreeMap::new(),
                BTreeMap::new(),
            ),
        }
    };

    let mut uncertain_by_slot: BTreeSet<String> = BTreeSet::new();
    let mut active_job_by_slot: BTreeMap<String, JobStatus> = BTreeMap::new();
    for job in &active_and_uncertain {
        if job.status == JobStatus::Uncertain {
            uncertain_by_slot.insert(job.slot_id.clone());
        }
        if matches!(
            job.status,
            JobStatus::Running | JobStatus::Submitting | JobStatus::Queued | JobStatus::WaitingAnchor
        ) {
            active_job_by_slot
                .entry(job.slot_id.clone())
                .or_insert(job.status);
        }
    }

    let mut winner_info_by_slot: BTreeMap<&str, (String, Option<u64>)> = BTreeMap::new();
    for (slot_id, sel) in &selections {
        if let Some(cid) = sel.state.candidate_id() {
            if let Some(cand) = all_candidates
                .get(slot_id)
                .and_then(|list| list.iter().find(|c| c.id == cid))
            {
                let full = rt_clean_path.join(
                    cand.file_rel_path
                        .replace('/', std::path::MAIN_SEPARATOR_STR),
                );
                if full.is_file() {
                    winner_info_by_slot.insert(
                        slot_id.as_str(),
                        (
                            strip_win_verbatim(full.to_string_lossy().to_string()),
                            cand.dhash,
                        ),
                    );
                }
            }
        }
    }

    let mut slots = Vec::with_capacity(plan.slots.len());
    let mut missing_thumbs: Vec<(String, PathBuf)> = Vec::new();
    let mut seen_missing_thumbs: BTreeSet<String> = BTreeSet::new();
    let mut empty_slots = 0usize;
    let mut staged_slots = 0usize;
    let mut locked_slots = 0usize;
    let mut uncertain_slots = 0usize;
    let mut estimated_anlas_total = 0u32;

    for slot in &plan.slots {
        let sel_rec = selections.get(&slot.id);
        let selection = sel_rec
            .map(|s| s.state.clone())
            .unwrap_or(SelectionState::Empty);
        let crop = sel_rec.and_then(|s| s.crop.clone());

        match selection {
            SelectionState::Empty => empty_slots += 1,
            SelectionState::Staged { .. } => staged_slots += 1,
            SelectionState::Locked { .. } => locked_slots += 1,
        }

        let has_uncertain_job = uncertain_by_slot.contains(&slot.id);
        if has_uncertain_job {
            uncertain_slots += 1;
        }

        let mut profile_path_opt = slot.profile.clone();
        let mut estimated_anlas = 0u32;
        let mut loaded_profile: Option<RenderProfile> = None;

        if let Ok(p_path) = resolve_slot_profile_path(&manifest, slot, None) {
            profile_path_opt = Some(p_path.clone());
            if workspace_dir.join(&p_path).is_file() {
                if let Ok(prof) = entry.get_or_load_profile(workspace_dir, &p_path) {
                    estimated_anlas = estimate_slot_anlas(&prof, slot)?;
                    if matches!(selection, SelectionState::Empty) {
                        estimated_anlas_total =
                            estimated_anlas_total.saturating_add(estimated_anlas);
                    }
                    loaded_profile = Some(prof);
                }
            }
        }

        let mut ref_image_path = None;
        let mut ref_label = None;
        let mut ref_dhash = None;
        for dep in &slot.depends_on {
            if let Some((path, dhash)) = winner_info_by_slot.get(dep.as_str()) {
                ref_image_path = Some(path.clone());
                ref_label = Some(dep.clone());
                ref_dhash = *dhash;
                break;
            }
        }
        if ref_image_path.is_none() {
            if let Some(ref prof) = loaded_profile {
                if let Some(static_ref) = first_profile_static_ref_image(&ws_clean_path, prof, slot)
                {
                    ref_label = static_ref
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(String::from);
                    ref_image_path = Some(strip_win_verbatim(
                        static_ref.to_string_lossy().to_string(),
                    ));
                }
            }
        }

        let candidates = all_candidates
            .get(&slot.id)
            .map(|list| {
                list.iter()
                    .enumerate()
                    .map(|(idx, cand)| {
                        build_candidate_view(
                            &rt_clean_path,
                            cand,
                            format!("#{}", idx + 1),
                            ref_dhash,
                            slot.is_anchor,
                            &mut missing_thumbs,
                            &mut seen_missing_thumbs,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        slots.push(StudioSlotView {
            id: slot.id.clone(),
            role: slot.role,
            profile: profile_path_opt,
            output_rel_path: slot.output_rel_path.clone(),
            axis_values: slot.axis_values.clone(),
            depends_on: slot.depends_on.clone(),
            depth: slot.depth,
            is_anchor: slot.is_anchor,
            estimated_anlas,
            selection,
            crop,
            has_uncertain_job,
            active_job_status: active_job_by_slot.get(&slot.id).copied(),
            ref_image_path,
            ref_label,
            rejected_count: rejected_counts.get(&slot.id).copied().unwrap_or(0),
            candidates,
        });
    }

    let axes: BTreeMap<String, Vec<String>> = manifest
        .axes
        .iter()
        .map(|(k, items)| (k.clone(), items.iter().map(|i| i.id.clone()).collect()))
        .collect();

    let snapshot = StudioSnapshot {
        workspace_dir: ws_display,
        workspace_name: manifest.name,
        default_profile: manifest.default_profile,
        target_bot_dir: manifest.target.map(|t| t.uifumi_bot_dir),
        studio_rev,
        axes,
        total_slots: slots.len(),
        anchor_slots: plan.anchor_slots,
        empty_slots,
        staged_slots,
        locked_slots,
        uncertain_slots,
        estimated_anlas_total,
        queue: StudioQueueSummary {
            paused,
            lease,
            live_progress: read_live_progress(workspace_dir),
            counts: queue_counts,
            recent_jobs,
        },
        slots,
    };

    Ok((snapshot, missing_thumbs))
}

pub fn handle_studio_snapshot(workspace_dir: &Path) -> Result<StudioSnapshot> {
    let mut cache = AtelierCache::default();
    let (mut snapshot, missing_thumbs) = handle_studio_snapshot_cached(workspace_dir, &mut cache)?;
    if !missing_thumbs.is_empty() {
        use rayon::prelude::*;
        let rt_clean_path =
            PathBuf::from(&snapshot.workspace_dir).join(crate::store::UIBENI_RUNTIME_DIR);
        let built: BTreeMap<String, String> = missing_thumbs
            .par_iter()
            .filter_map(|(sha, src)| {
                ensure_thumbnail_from_file(&rt_clean_path, sha, src)
                    .ok()
                    .map(|p| (sha.clone(), strip_win_verbatim(p.to_string_lossy().to_string())))
            })
            .collect();
        if !built.is_empty() {
            for slot in &mut snapshot.slots {
                for cand in &mut slot.candidates {
                    if cand.thumb_path.is_none() {
                        if let Some(tp) = built.get(&cand.sha256) {
                            cand.thumb_path = Some(tp.clone());
                        }
                    }
                }
            }
        }
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        comfyui::sha256_hex,
        init_workspace_with_options,
        store::now_epoch_ms,
        write_atomic, InitPreset,
    };
    use tempfile::tempdir;

    #[test]
    fn review_summary_populates_selected_image_path_for_staged_and_locked_slots() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(dir.path(), "ReviewSummaryTest", None, InitPreset::NaiV5)
            .unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();
        let runtime = RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        );

        let before = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: "summary".into(),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let before_slots = before["slots"].as_array().unwrap();
        assert!(before_slots
            .iter()
            .all(|s| s["selected_image_path"].is_null()));

        let mut store = AtelierStore::open(dir.path()).unwrap();
        let rel = "candidates/Char_Home_default/cand_win.png";
        let full_on_disk = store.runtime_dir().join(rel);
        write_atomic(&full_on_disk, b"winner-png-bytes").unwrap();
        store
            .insert_candidate_standalone(&CandidateRecord {
                id: "cand_win".into(),
                slot_id: "Char_Home_default".into(),
                job_id: None,
                backend: "novelai".into(),
                profile_path: "profiles/nai_v5.yaml".into(),
                file_rel_path: rel.into(),
                sha256: sha256_hex(b"winner-png-bytes"),
                width: 832,
                height: 1216,
                seed: 42,
                rejected: false,
                meta: json!({}),
                created_at: now_epoch_ms(),
                dhash: None,
                sharpness: None,
                stage: "final".into(),
                parent_candidate_id: None,
                generation_hop: 0,
                recipe: None,
            })
            .unwrap();
        drop(store);

        handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: "stage_pick".into(),
                slot_id: Some("Char_Home_default".into()),
                candidate_id: Some("cand_win".into()),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();

        let staged_summary = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: "summary".into(),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let home_slot = staged_summary["slots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["slot_id"] == json!("Char_Home_default"))
            .unwrap();
        let selected_path = home_slot["selected_image_path"]
            .as_str()
            .expect("selected_image_path string");
        assert!(!selected_path.starts_with(r"\\?\"));
        assert!(Path::new(selected_path).is_file());
        assert_eq!(std::fs::read(selected_path).unwrap(), b"winner-png-bytes");

        let mut store = AtelierStore::open(dir.path()).unwrap();
        store.lock_pick("Char_Home_default", "cand_win").unwrap();
        drop(store);

        let locked_single = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str,
                action: "summary".into(),
                slot_id: Some("Char_Home_default".into()),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        assert_eq!(
            locked_single["slots"][0]["selected_image_path"].as_str(),
            Some(selected_path)
        );
        assert_eq!(
            locked_single["slots"][0]["latest_candidate_id"].as_str(),
            Some("cand_win")
        );
        assert_eq!(
            locked_single["slots"][0]["latest_candidate_path"].as_str(),
            Some(selected_path)
        );
        assert!(locked_single["slots"][0]["last_error"].is_null());
    }

    #[test]
    fn env_status_target_filter_skips_other_backend_cleanly() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use tiny_http::{Header, Response, Server};

        let nai_server = Server::http("127.0.0.1:0").unwrap();
        let nai_url = format!("http://{}", nai_server.server_addr());
        let nai_hits = Arc::new(AtomicUsize::new(0));
        let nai_hits_bg = Arc::clone(&nai_hits);
        let nai_thread = thread::spawn(move || {
            if let Ok(Some(req)) = nai_server.recv_timeout(Duration::from_secs(5)) {
                nai_hits_bg.fetch_add(1, Ordering::SeqCst);
                let body = r#"{"tier":3,"active":true,"trainingStepsLeft":{"fixedTrainingStepsLeft":10000,"purchasedTrainingSteps":0}}"#;
                let resp = Response::from_string(body).with_header(
                    Header::from_bytes("Content-Type", "application/json").unwrap(),
                );
                let _ = req.respond(resp);
            }
        });

        let comfy_server = Server::http("127.0.0.1:0").unwrap();
        let comfy_url = format!("http://{}", comfy_server.server_addr());
        let comfy_hits = Arc::new(AtomicUsize::new(0));
        let comfy_hits_bg = Arc::clone(&comfy_hits);
        let comfy_thread = thread::spawn(move || {
            if let Ok(Some(req)) = comfy_server.recv_timeout(Duration::from_secs(5)) {
                comfy_hits_bg.fetch_add(1, Ordering::SeqCst);
                let body = r#"{"system":{"os":"windows","comfyui_version":"0.3.0"},"devices":[]}"#;
                let resp = Response::from_string(body).with_header(
                    Header::from_bytes("Content-Type", "application/json").unwrap(),
                );
                let _ = req.respond(resp);
            }
        });

        let runtime = RuntimeConfig::for_tests(
            nai_url,
            Some("pst-test-token".into()),
            comfy_url,
        );

        let nai_only = handle_env(
            &EnvRequest {
                action: "status".into(),
                target: Some("novelai".into()),
                comfyui_url: None,
                node_classes: None,
            },
            &runtime,
        )
        .unwrap();
        assert_eq!(nai_only["novelai"]["reachable"], json!(true));
        assert_eq!(nai_only["comfyui"], json!({ "skipped": true }));
        assert_eq!(nai_hits.load(Ordering::SeqCst), 1);
        assert_eq!(comfy_hits.load(Ordering::SeqCst), 0);

        let comfy_only = handle_env(
            &EnvRequest {
                action: "status".into(),
                target: Some("comfyui".into()),
                comfyui_url: None,
                node_classes: None,
            },
            &runtime,
        )
        .unwrap();
        assert_eq!(comfy_only["novelai"], json!({ "skipped": true }));
        assert_eq!(comfy_only["comfyui"]["reachable"], json!(true));
        assert_eq!(nai_hits.load(Ordering::SeqCst), 1);
        assert_eq!(comfy_hits.load(Ordering::SeqCst), 1);

        let bad_target = handle_env(
            &EnvRequest {
                action: "status".into(),
                target: Some("unknown".into()),
                comfyui_url: None,
                node_classes: None,
            },
            &runtime,
        )
        .unwrap_err();
        assert!(bad_target.to_string().contains("unsupported uibeni_env target"));

        let _ = nai_thread.join();
        let _ = comfy_thread.join();
    }

    #[test]
    fn batch_and_review_seed_precedence_respects_slot_seeds_request_seed_and_manifest_seed() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("profiles")).unwrap();
        std::fs::write(
            dir.path().join("profiles/nai.yaml"),
            r#"backend: novelai
model: nai-diffusion-5-full
width: 832
height: 1216
steps: 28
base_caption: "1girl, {{scene_tags}}"
negative_prompt: "lowres"
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("uibeni.yaml"),
            r#"version: 1
name: seed-precedence
default_profile: profiles/nai.yaml
default_refine_profile: profiles/nai.yaml
axes:
  scene:
    - id: S1
      seed: 1001
      fields: { tags: "forest" }
    - id: S2
      seed: 2002
      fields: { tags: "city" }
    - id: S3
      fields: { tags: "room" }
rules:
  - id_template: "Bench_{{scene.id}}"
    matrix:
      scene: all
    vars:
      scene_tags: "{{scene.tags}}"
"#,
        )
        .unwrap();

        let ws_str = dir.path().to_string_lossy().to_string();
        let runtime = RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        );

        // 1) No request seed/slot_seeds -> manifest slot.seed applies (and increments + sample_index - 1)
        let res_manifest = handle_batch(
            &BatchRequest {
                workspace_dir: ws_str.clone(),
                action: "enqueue".into(),
                slot_ids: Some(vec!["Bench_S1".into(), "Bench_S2".into()]),
                samples_per_slot: Some(2),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let jobs1 = res_manifest["jobs"].as_array().unwrap();
        let s1_seeds: Vec<u64> = jobs1
            .iter()
            .filter(|j| j["slot_id"] == json!("Bench_S1"))
            .map(|j| j["seed"].as_u64().unwrap())
            .collect();
        let s2_seeds: Vec<u64> = jobs1
            .iter()
            .filter(|j| j["slot_id"] == json!("Bench_S2"))
            .map(|j| j["seed"].as_u64().unwrap())
            .collect();
        assert_eq!(s1_seeds, vec![1001, 1002]);
        assert_eq!(s2_seeds, vec![2002, 2003]);

        // 2) slot_seeds[slot_id] > req.seed > manifest slot.seed
        let res_override = handle_batch(
            &BatchRequest {
                workspace_dir: ws_str.clone(),
                action: "enqueue".into(),
                slot_ids: Some(vec![
                    "Bench_S1".into(),
                    "Bench_S2".into(),
                    "Bench_S3".into(),
                ]),
                samples_per_slot: Some(1),
                seed: Some(5000),
                slot_seeds: Some(BTreeMap::from([("Bench_S1".into(), 9001)])),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let jobs2 = res_override["jobs"].as_array().unwrap();
        let seed_for = |jobs: &[Value], slot: &str| {
            jobs.iter()
                .find(|j| j["slot_id"] == json!(slot))
                .unwrap()["seed"]
                .as_u64()
                .unwrap()
        };
        assert_eq!(seed_for(jobs2, "Bench_S1"), 9001);
        assert_eq!(seed_for(jobs2, "Bench_S2"), 5000);
        assert_eq!(seed_for(jobs2, "Bench_S3"), 5000);

        // 3) review reroll & decide(reroll_slots) respect slot_seeds > seed > manifest slot.seed
        let reroll_res = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: "reroll".into(),
                slot_id: Some("Bench_S2".into()),
                samples_per_slot: Some(2),
                slot_seeds: Some(BTreeMap::from([("Bench_S2".into(), 7770)])),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let reroll_seeds: Vec<u64> = reroll_res["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|j| j["seed"].as_u64().unwrap())
            .collect();
        assert_eq!(reroll_seeds, vec![7770, 7771]);

        let decide_res = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: "decide".into(),
                reroll_slots: Some(vec!["Bench_S1".into(), "Bench_S2".into()]),
                slot_seeds: Some(BTreeMap::from([("Bench_S1".into(), 8888)])),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let decide_jobs = decide_res["reroll_batch"]["jobs"].as_array().unwrap();
        assert_eq!(seed_for(decide_jobs, "Bench_S1"), 8888);
        assert_eq!(seed_for(decide_jobs, "Bench_S2"), 2002);

        // 4) refine respects slot_seeds > req.seed > manifest slot.seed
        let mut store = AtelierStore::open(dir.path()).unwrap();
        for (slot_id, cid) in [("Bench_S1", "c_s1"), ("Bench_S2", "c_s2")] {
            let rel = format!("candidates/{slot_id}/{cid}.png");
            write_atomic(&store.runtime_dir().join(&rel), b"dummy").unwrap();
            store
                .insert_candidate_standalone(&CandidateRecord {
                    id: cid.into(),
                    slot_id: slot_id.into(),
                    job_id: None,
                    backend: "novelai".into(),
                    profile_path: "profiles/nai.yaml".into(),
                    file_rel_path: rel,
                    sha256: sha256_hex(b"dummy"),
                    width: 832,
                    height: 1216,
                    seed: 1,
                    rejected: false,
                    meta: json!({}),
                    created_at: now_epoch_ms(),
                    dhash: None,
                    sharpness: None,
                    stage: "draft".into(),
                    parent_candidate_id: None,
                    generation_hop: 0,
                    recipe: None,
                })
                .unwrap();
            store.stage_pick(slot_id, cid).unwrap();
        }
        drop(store);

        let refine_res = handle_batch(
            &BatchRequest {
                workspace_dir: ws_str,
                action: "refine".into(),
                slot_ids: Some(vec!["Bench_S1".into(), "Bench_S2".into()]),
                slot_seeds: Some(BTreeMap::from([("Bench_S1".into(), 3333)])),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let refine_jobs = refine_res["jobs"].as_array().unwrap();
        assert_eq!(seed_for(refine_jobs, "Bench_S1"), 3333);
        assert_eq!(seed_for(refine_jobs, "Bench_S2"), 2002);
    }

    #[test]
    fn review_summary_reports_latest_candidate_path_and_last_error() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(dir.path(), "SummaryErrTest", None, InitPreset::NaiV5).unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();
        let runtime = RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        );

        let mut store = AtelierStore::open(dir.path()).unwrap();
        let t0 = now_epoch_ms();
        for (cid, rel, ts) in [
            ("cand_old", "candidates/Char_Home_default/cand_old.png", t0),
            (
                "cand_new",
                "candidates/Char_Home_default/cand_new.png",
                t0 + 100,
            ),
        ] {
            write_atomic(&store.runtime_dir().join(rel), cid.as_bytes()).unwrap();
            store
                .insert_candidate_standalone(&CandidateRecord {
                    id: cid.into(),
                    slot_id: "Char_Home_default".into(),
                    job_id: None,
                    backend: "novelai".into(),
                    profile_path: "profiles/nai_v5.yaml".into(),
                    file_rel_path: rel.into(),
                    sha256: sha256_hex(cid.as_bytes()),
                    width: 832,
                    height: 1216,
                    seed: 42,
                    rejected: false,
                    meta: json!({}),
                    created_at: ts,
                    dhash: None,
                    sharpness: None,
                    stage: "final".into(),
                    parent_candidate_id: None,
                    generation_hop: 0,
                    recipe: None,
                })
                .unwrap();
        }
        store
            .enqueue_batch(&[
                NewJobInput {
                    id: "job_fail_1".into(),
                    batch_id: "b1".into(),
                    slot_id: "Char_Home_default".into(),
                    profile_path: "profiles/nai_v5.yaml".into(),
                    backend: "novelai".into(),
                    sample_index: 1,
                    seed: 10,
                    depends_on: vec![],
                    estimated_anlas: 0,
                    batch_size: 1,
                    stage: "final".into(),
                    parent_candidate_id: None,
                    params_override: None,
                },
                NewJobInput {
                    id: "job_uncertain_2".into(),
                    batch_id: "b1".into(),
                    slot_id: "Char_Home_default".into(),
                    profile_path: "profiles/nai_v5.yaml".into(),
                    backend: "novelai".into(),
                    sample_index: 2,
                    seed: 11,
                    depends_on: vec![],
                    estimated_anlas: 0,
                    batch_size: 1,
                    stage: "final".into(),
                    parent_candidate_id: None,
                    params_override: None,
                },
            ])
            .unwrap();
        store
            .fail_job("job_fail_1", "HTTP_429", "rate limited", None)
            .unwrap();
        thread::sleep(Duration::from_millis(5));
        store.mark_job_submitting("job_uncertain_2").unwrap();
        store
            .mark_job_uncertain("job_uncertain_2", "TIMEOUT", "gateway timed out", None)
            .unwrap();
        drop(store);

        let summary = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str,
                action: "summary".into(),
                slot_id: Some("Char_Home_default".into()),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let slot = &summary["slots"][0];
        assert!(slot["selected_image_path"].is_null());
        assert_eq!(slot["latest_candidate_id"], json!("cand_new"));
        let latest_path = slot["latest_candidate_path"].as_str().unwrap();
        assert!(Path::new(latest_path).is_file());
        assert_eq!(std::fs::read(latest_path).unwrap(), b"cand_new");
        assert_eq!(slot["last_error"]["job_id"], json!("job_uncertain_2"));
        assert_eq!(slot["last_error"]["status"], json!("uncertain"));
        assert_eq!(slot["last_error"]["error_code"], json!("TIMEOUT"));
        assert_eq!(
            slot["last_error"]["error_message"],
            json!("gateway timed out")
        );
    }

    fn test_crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    fn make_png_with_text_and_alpha(color: [u8; 4], comment: &str) -> Vec<u8> {
        use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
        use std::io::Cursor;

        let img = RgbaImage::from_pixel(64, 96, Rgba(color));
        let mut base = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut base, ImageFormat::Png)
            .unwrap();
        let base_bytes = base.into_inner();
        let iend_pos = base_bytes
            .windows(4)
            .rposition(|w| w == b"IEND")
            .unwrap()
            - 4;

        let make_chunk = |ctype: &[u8; 4], data: &[u8]| {
            let mut c = Vec::with_capacity(12 + data.len());
            c.extend_from_slice(&(data.len() as u32).to_be_bytes());
            c.extend_from_slice(ctype);
            c.extend_from_slice(data);
            let mut crc_in = Vec::with_capacity(4 + data.len());
            crc_in.extend_from_slice(ctype);
            crc_in.extend_from_slice(data);
            c.extend_from_slice(&test_crc32(&crc_in).to_be_bytes());
            c
        };

        let mut comment_data = b"Comment\0".to_vec();
        comment_data.extend_from_slice(comment.as_bytes());

        let mut out = Vec::new();
        out.extend_from_slice(&base_bytes[..iend_pos]);
        out.extend_from_slice(&make_chunk(b"tEXt", b"Software\0NovelAI"));
        out.extend_from_slice(&make_chunk(b"tEXt", &comment_data));
        out.extend_from_slice(&base_bytes[iend_pos..]);
        out
    }

    #[test]
    fn review_lookbook_renders_png_and_copies_verbatim_originals() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(dir.path(), "LookbookTest", None, InitPreset::NaiV5).unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();
        let runtime = RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        );

        let png_a = make_png_with_text_and_alpha(
            [220, 80, 90, 200],
            r#"{"prompt":"1girl, crimson","seed":111,"steps":28,"scale":5.0}"#,
        );
        let png_b = make_png_with_text_and_alpha(
            [60, 180, 120, 180],
            r#"{"prompt":"1girl, emerald","seed":222,"steps":28,"scale":5.0}"#,
        );

        let mut store = AtelierStore::open(dir.path()).unwrap();
        let rel_a = "candidates/Char_Home_default/cand_a.png";
        let rel_b = "candidates/Char_Home_smile/cand_b.png";
        write_atomic(&store.runtime_dir().join(rel_a), &png_a).unwrap();
        write_atomic(&store.runtime_dir().join(rel_b), &png_b).unwrap();
        for (cid, slot_id, rel, bytes, seed) in [
            ("cand_a", "Char_Home_default", rel_a, &png_a, 111u64),
            ("cand_b", "Char_Home_smile", rel_b, &png_b, 222u64),
        ] {
            store
                .insert_candidate_standalone(&CandidateRecord {
                    id: cid.into(),
                    slot_id: slot_id.into(),
                    job_id: None,
                    backend: "novelai".into(),
                    profile_path: "profiles/nai_v5.yaml".into(),
                    file_rel_path: rel.into(),
                    sha256: sha256_hex(bytes),
                    width: 64,
                    height: 96,
                    seed,
                    rejected: false,
                    meta: json!({}),
                    created_at: now_epoch_ms(),
                    dhash: None,
                    sharpness: None,
                    stage: "final".into(),
                    parent_candidate_id: None,
                    generation_hop: 0,
                    recipe: None,
                })
                .unwrap();
        }
        store.stage_pick("Char_Home_default", "cand_a").unwrap();
        drop(store);

        let copy_dir = dir.path().join("exported_lookbook_originals");
        let lookbook_out = dir.path().join("custom_lookbook.png");

        let res = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str,
                action: "lookbook".into(),
                slot_ids: Some(vec![
                    "Char_Home_default".into(),
                    "Char_Home_smile".into(),
                ]),
                title: Some("Style Lab v1".into()),
                output_path: Some(lookbook_out.to_string_lossy().to_string()),
                copy_originals_dir: Some(copy_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();

        assert_eq!(res["count"], json!(2));
        assert_eq!(res["columns"], json!(2));
        let out_path = PathBuf::from(res["output_path"].as_str().unwrap());
        assert!(out_path.is_file());
        let decoded = image::open(&out_path).unwrap();
        assert_eq!(decoded.width(), res["width"].as_u64().unwrap() as u32);
        assert_eq!(decoded.height(), res["height"].as_u64().unwrap() as u32);

        let copied = res["copied_originals"].as_array().unwrap();
        assert_eq!(copied.len(), 2);

        let copy_a = copy_dir.join("Char_Home_default.png");
        let copy_b = copy_dir.join("Char_Home_smile.png");
        assert_eq!(std::fs::read(&copy_a).unwrap(), png_a);
        assert_eq!(std::fs::read(&copy_b).unwrap(), png_b);

        let meta_a = crate::meta::inspect_image_metadata_path(&copy_a).unwrap();
        assert_eq!(meta_a.generator.as_deref(), Some("novelai"));
        assert_eq!(meta_a.seed, Some(111));
        let rgba_a = image::open(&copy_a).unwrap().to_rgba8();
        assert_eq!(rgba_a.get_pixel(0, 0).0, [220, 80, 90, 200]);
    }

    #[test]
    fn review_stage_preview_composites_alpha_sprites_in_ensemble_and_grid_modes() {
        use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
        use std::io::Cursor;

        let dir = tempdir().unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();
        let runtime = RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        );

        let bg_path = dir.path().join("bg.png");
        let bg = RgbImage::from_pixel(300, 200, Rgb([20, 60, 220]));
        let mut bg_buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(bg)
            .write_to(&mut bg_buf, ImageFormat::Png)
            .unwrap();
        write_atomic(&bg_path, &bg_buf.into_inner()).unwrap();

        let make_sprite = |path: &Path, color: [u8; 4]| {
            // Top half fully transparent, bottom half opaque centered pillar
            let img = RgbaImage::from_fn(80, 170, |x, y| {
                if y >= 50 && (15..65).contains(&x) {
                    Rgba(color)
                } else {
                    Rgba([0, 0, 0, 0])
                }
            });
            let mut buf = Cursor::new(Vec::new());
            DynamicImage::ImageRgba8(img)
                .write_to(&mut buf, ImageFormat::Png)
                .unwrap();
            write_atomic(path, &buf.into_inner()).unwrap();
        };

        let sp_red = dir.path().join("heroine_a.png");
        let sp_green = dir.path().join("heroine_b.png");
        let sp_yellow = dir.path().join("heroine_c.png");
        let sp_cyan = dir.path().join("heroine_d.png");
        make_sprite(&sp_red, [230, 30, 30, 255]);
        make_sprite(&sp_green, [30, 220, 40, 255]);
        make_sprite(&sp_yellow, [235, 220, 30, 255]);
        make_sprite(&sp_cyan, [30, 220, 230, 255]);

        // 1) Ensemble mode: 2 sprites evenly spaced at x = 100 and x = 200 on 300x200 BG
        let ens_out = dir.path().join("ensemble.png");
        let ens = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: "stage_preview".into(),
                bg_path: Some(bg_path.to_string_lossy().to_string()),
                sprite_paths: Some(vec![
                    sp_red.to_string_lossy().to_string(),
                    sp_green.to_string_lossy().to_string(),
                ]),
                mode: Some("ensemble".into()),
                output_path: Some(ens_out.to_string_lossy().to_string()),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        assert_eq!(ens["mode"], json!("ensemble"));
        assert_eq!(ens["count"], json!(2));
        assert_eq!(ens["dialogue_bar"], json!(false));
        assert_eq!(ens["width"], json!(300));
        assert_eq!(ens["height"], json!(200));

        let ens_img = image::open(&ens_out).unwrap().to_rgb8();
        // Top-left transparent region preserves exact blue background
        assert_eq!(ens_img.get_pixel(5, 5).0, [20, 60, 220]);
        // Left sprite center (x=100, y=150) is opaque red
        let left_px = ens_img.get_pixel(100, 150).0;
        assert!(left_px[0] > 200 && left_px[1] < 50 && left_px[2] < 50, "left={left_px:?}");
        // Right sprite center (x=200, y=150) is opaque green
        let right_px = ens_img.get_pixel(200, 150).0;
        assert!(right_px[1] > 190 && right_px[0] < 50 && right_px[2] < 60, "right={right_px:?}");

        // 2) Grid mode (4-Image Moodboard Gate) with default dialogue_bar = true
        let grid_out = dir.path().join("moodboard_grid.png");
        let grid = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: "stage_preview".into(),
                bg_path: Some(bg_path.to_string_lossy().to_string()),
                sprite_paths: Some(vec![
                    sp_red.to_string_lossy().to_string(),
                    sp_green.to_string_lossy().to_string(),
                    sp_yellow.to_string_lossy().to_string(),
                    sp_cyan.to_string_lossy().to_string(),
                ]),
                labels: Some(vec![
                    "STYLE A".into(),
                    "STYLE B".into(),
                    "STYLE C".into(),
                    "STYLE D".into(),
                ]),
                mode: Some("grid".into()),
                title: Some("MOODBOARD GATE".into()),
                output_path: Some(grid_out.to_string_lossy().to_string()),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        assert_eq!(grid["mode"], json!("grid"));
        assert_eq!(grid["count"], json!(4));
        assert_eq!(grid["dialogue_bar"], json!(true));
        let grid_img = image::open(&grid_out).unwrap().to_rgb8();
        assert_eq!(grid_img.width(), grid["width"].as_u64().unwrap() as u32);
        assert_eq!(grid_img.height(), grid["height"].as_u64().unwrap() as u32);
        assert!(grid_img.width() > 600);
        assert!(grid_img.height() > 450);

        // Verify dialogue bar darkened the bottom strip of cell 0 (top-left cell):
        // cell_x = 12, inner_x = 14, inner_y = 40 + 12 + 2 = 54, frame_y = 54 + 34 = 88
        // Background pixel near top-left of frame 0 (y=93) is bright blue [20, 60, 220]
        // Background pixel inside bottom 18% dialogue bar of frame 0 (y=88+190=278, x=20) is darkened!
        let top_bg = grid_img.get_pixel(20, 93).0;
        let bar_bg = grid_img.get_pixel(20, 278).0;
        assert_eq!(top_bg, [20, 60, 220]);
        assert!(
            bar_bg[2] < 100 && bar_bg[0] < 40,
            "expected translucent dark dialogue bar over blue bg, got {bar_bg:?}"
        );

        // 3) Verify slot_ids resolution + default output_path under .uibeni/sheets/
        let mut store = AtelierStore::open(dir.path()).unwrap();
        let sp_bytes = std::fs::read(&sp_red).unwrap();
        let rel_slot = "candidates/Hero_Stand/c_stand.png";
        write_atomic(&store.runtime_dir().join(rel_slot), &sp_bytes).unwrap();
        store
            .insert_candidate_standalone(&CandidateRecord {
                id: "c_stand".into(),
                slot_id: "Hero_Stand".into(),
                job_id: None,
                backend: "novelai".into(),
                profile_path: "profiles/nai_v5.yaml".into(),
                file_rel_path: rel_slot.into(),
                sha256: sha256_hex(&sp_bytes),
                width: 80,
                height: 170,
                seed: 7,
                rejected: false,
                meta: json!({}),
                created_at: now_epoch_ms(),
                dhash: None,
                sharpness: None,
                stage: "final".into(),
                parent_candidate_id: None,
                generation_hop: 0,
                recipe: None,
            })
            .unwrap();
        drop(store);

        let from_slot = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str,
                action: "stage_preview".into(),
                bg_path: Some("bg.png".into()),
                slot_ids: Some(vec!["Hero_Stand".into()]),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        assert_eq!(from_slot["count"], json!(1));
        assert_eq!(from_slot["labels"], json!(["Hero_Stand"]));
        let default_out = PathBuf::from(from_slot["output_path"].as_str().unwrap());
        assert!(default_out.is_file());
        let slot_img = image::open(&default_out).unwrap().to_rgb8();
        let center_px = slot_img.get_pixel(150, 150).0;
        assert!(
            center_px[0] > 200 && center_px[1] < 50 && center_px[2] < 50,
            "expected red slot sprite centered on bg, got {center_px:?}"
        );
    }
}
