use crate::{
    cache::AtelierCache,
    comfyui::{extract_comfy_input_choices, ComfyUiClient},
    config::RuntimeConfig,
    error::{Result, UibeniError},
    manifest::{SelectionState, SlotRole},
    planner::{PreflightIssue, SlotPlanSummary},
    profile::{
        apply_resolved_json_bindings, collect_profile_static_image_refs, estimate_slot_anlas,
        extract_comfy_workflow_preflight_checks, lint_comfyui_spec, lint_novelai_spec,
        novelai_effective_model, novelai_is_medium_effort, resolve_comfyui_spec_with_workflow,
        resolve_novelai_spec, resolve_slot_profile_path, PromptLintWarning, RenderProfile,
        ResolvedComfyValue, ResolvedNovelAiCharacter, ResolvedNovelAiImg2Img, ResolvedNovelAiRef,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

fn default_true() -> bool {
    true
}

type BoundComfyCheckMap = BTreeMap<(String, String), (String, BTreeSet<(String, String)>)>;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub slot_filter: Option<String>,
    #[serde(default)]
    pub preflight: bool,
    #[serde(default)]
    pub refresh_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExplainPlanRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub slot_ids: Option<Vec<String>>,
    #[serde(default)]
    pub slot_filter: Option<String>,
    #[serde(default = "default_true")]
    pub lint_tags: bool,
}

impl Default for ExplainPlanRequest {
    fn default() -> Self {
        Self {
            workspace_dir: String::new(),
            profile: None,
            slot_ids: None,
            slot_filter: None,
            lint_tags: true,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CompiledComfyBinding {
    pub node_id: String,
    pub field: String,
    pub kind: String,
    pub value: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "backend", rename_all = "snake_case")]
pub enum CompiledSlotSpec {
    Novelai {
        model: String,
        effective_model: String,
        width: u32,
        height: u32,
        steps: u32,
        effective_steps: u32,
        scale: f64,
        sampler: String,
        noise_schedule: String,
        cfg_rescale: f64,
        quality_toggle: bool,
        uc_preset: u8,
        variety_plus: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        base_caption: String,
        negative_prompt: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        characters: Vec<ResolvedNovelAiCharacter>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        references: Vec<ResolvedNovelAiRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        img2img: Option<ResolvedNovelAiImg2Img>,
    },
    Comfyui {
        workflow_rel_path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_node: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        batch_size_target: Option<(String, String)>,
        bindings: Vec<CompiledComfyBinding>,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct ExplainedSlotSpec {
    pub slot_id: String,
    pub role: SlotRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub output_rel_path: String,
    pub depends_on: Vec<String>,
    pub depth: usize,
    pub is_anchor: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    pub estimated_anlas: u32,
    pub vars: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiled: Option<CompiledSlotSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lint_warnings: Vec<PromptLintWarning>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExplainPlanReport {
    pub workspace_name: String,
    pub total_slots: usize,
    pub estimated_anlas_total: u32,
    pub lint_warning_count: usize,
    pub slots: Vec<ExplainedSlotSpec>,
}

pub fn handle_plan(req: &PlanRequest) -> Result<SlotPlanSummary> {
    handle_plan_with_runtime(req, None)
}

pub fn handle_plan_with_runtime(
    req: &PlanRequest,
    runtime_override: Option<&RuntimeConfig>,
) -> Result<SlotPlanSummary> {
    let mut cache = AtelierCache::default();
    handle_plan_cached(req, runtime_override, &mut cache)
}

pub fn handle_plan_cached(
    req: &PlanRequest,
    runtime_override: Option<&RuntimeConfig>,
    cache: &mut AtelierCache,
) -> Result<SlotPlanSummary> {
    let ws = Path::new(&req.workspace_dir);
    let entry = cache.entry_mut(ws);
    let (manifest_ref, plan_ref) = entry.get_or_load_manifest_and_plan(ws)?;
    let manifest = manifest_ref.clone();
    let mut plan = plan_ref.clone();

    let (selections, cand_counts) = {
        let store_opt = entry.get_or_open_ro_store(ws)?;
        match store_opt {
            Some(store) => (store.list_selections()?, store.candidate_counts_by_slot()?),
            None => (BTreeMap::new(), BTreeMap::new()),
        }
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

    let mut staged_slots = 0usize;
    let mut locked_slots = 0usize;
    let mut incomplete_slots = 0usize;
    let mut estimated_anlas_total = 0u32;
    let mut preflight_issues: Vec<PreflightIssue> = Vec::new();
    let mut lint_warnings: Vec<PromptLintWarning> = Vec::new();
    let mut checked_static_refs: BTreeSet<String> = BTreeSet::new();
    let mut missing_profiles: BTreeSet<String> = BTreeSet::new();
    let mut invalid_profiles: BTreeSet<String> = BTreeSet::new();
    let mut invalid_workflows: BTreeSet<String> = BTreeSet::new();
    let mut bound_comfy_checks: BoundComfyCheckMap = BTreeMap::new();
    let mut needed_classes: BTreeSet<String> = BTreeSet::new();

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

        if let Ok(profile_path) = resolve_slot_profile_path(&manifest, slot, req.profile.as_deref())
        {
            slot.profile = Some(profile_path.clone());
            let loaded = if ws.join(&profile_path).is_file() {
                match entry.get_or_load_profile(ws, &profile_path) {
                    Ok(profile) => Some(profile),
                    Err(err) if req.preflight => {
                        if invalid_profiles.insert(profile_path.clone()) {
                            preflight_issues.push(PreflightIssue {
                                severity: "error".to_string(),
                                code: "PROFILE_INVALID".to_string(),
                                target: profile_path.clone(),
                                message: err.to_string(),
                            });
                        }
                        None
                    }
                    Err(err) => return Err(err),
                }
            } else {
                if req.preflight && missing_profiles.insert(profile_path.clone()) {
                    preflight_issues.push(PreflightIssue {
                        severity: "error".to_string(),
                        code: "PROFILE_MISSING".to_string(),
                        target: profile_path.clone(),
                        message: format!("profile file '{}' not found", profile_path),
                    });
                }
                None
            };
            if let Some(ref profile) = loaded {
                let anlas = match estimate_slot_anlas(profile, slot) {
                    Ok(v) => v,
                    Err(err) if req.preflight => {
                        preflight_issues.push(PreflightIssue {
                            severity: "error".to_string(),
                            code: "PROFILE_EVAL_FAILED".to_string(),
                            target: format!("{} ({})", slot.id, profile_path),
                            message: err.to_string(),
                        });
                        0
                    }
                    Err(err) => return Err(err),
                };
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
                    match profile {
                        RenderProfile::Novelai(nai) => match resolve_novelai_spec(nai, slot) {
                            Ok(spec) => lint_warnings.extend(lint_novelai_spec(&slot.id, &spec)),
                            Err(err) => {
                                preflight_issues.push(PreflightIssue {
                                    severity: "error".to_string(),
                                    code: "NOVELAI_SPEC_INVALID".to_string(),
                                    target: format!("{} ({})", slot.id, profile_path),
                                    message: err.to_string(),
                                });
                            }
                        },
                        RenderProfile::Comfyui(comfy) => {
                            match entry.get_or_load_comfy_workflow(ws, &comfy.workflow) {
                                Ok(workflow) => {
                                    let effective_wf = match resolve_comfyui_spec_with_workflow(
                                        comfy,
                                        slot,
                                        workflow.clone(),
                                    ) {
                                        Ok(spec) => {
                                            lint_warnings
                                                .extend(lint_comfyui_spec(&slot.id, &spec));
                                            apply_resolved_json_bindings(
                                                &spec.workflow_template,
                                                &spec.bindings,
                                            )
                                        }
                                        Err(err) => {
                                            preflight_issues.push(PreflightIssue {
                                                severity: "error".to_string(),
                                                code: "COMFYUI_BINDING_INVALID".to_string(),
                                                target: format!("{} ({})", slot.id, profile_path),
                                                message: err.to_string(),
                                            });
                                            workflow
                                        }
                                    };
                                    for check in
                                        extract_comfy_workflow_preflight_checks(&effective_wf)
                                    {
                                        needed_classes.insert(check.class_type.clone());
                                        let slot_entry = bound_comfy_checks
                                            .entry((comfy.workflow.clone(), check.node_id))
                                            .or_insert_with(|| (check.class_type, BTreeSet::new()));
                                        for pair in check.combo_inputs {
                                            slot_entry.1.insert(pair);
                                        }
                                    }
                                }
                                Err(err) => {
                                    if invalid_workflows.insert(comfy.workflow.clone()) {
                                        preflight_issues.push(PreflightIssue {
                                            severity: "error".to_string(),
                                            code: "COMFYUI_WORKFLOW_INVALID".to_string(),
                                            target: comfy.workflow.clone(),
                                            message: err.to_string(),
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if req.preflight && !bound_comfy_checks.is_empty() {
        let loaded_rt = if let Some(rt) = runtime_override {
            Ok(rt.clone())
        } else {
            RuntimeConfig::load()
        };
        match loaded_rt {
            Ok(rt) => {
                let client = ComfyUiClient::new_with_connect_timeout(
                    rt.comfyui_url.clone(),
                    rt.comfyui_auth_header.clone(),
                    3_000,
                    15_000,
                );
                let class_list: Vec<String> = needed_classes.into_iter().collect();
                match client
                    .fetch_object_info_for_classes_with_options(&class_list, req.refresh_cache)
                {
                    Ok(object_info) => {
                        for ((wf_path, node_id), (class_type, combo_inputs)) in bound_comfy_checks {
                            if !object_info.contains_key(&class_type) {
                                preflight_issues.push(PreflightIssue {
                                    severity: "error".to_string(),
                                    code: "COMFYUI_NODE_MISSING".to_string(),
                                    target: format!("{wf_path}#{node_id}"),
                                    message: format!(
                                        "ComfyUI node class '{}' (node {}) is not installed on {}",
                                        class_type, node_id, rt.comfyui_url
                                    ),
                                });
                                continue;
                            }
                            for (field, value) in combo_inputs {
                                let choices =
                                    extract_comfy_input_choices(&object_info, &class_type, &field);
                                if !choices.is_empty() && !comfy_choice_matches(&choices, &value) {
                                    preflight_issues.push(PreflightIssue {
                                        severity: "error".to_string(),
                                        code: "COMFYUI_ASSET_MISSING".to_string(),
                                        target: format!("{wf_path}#{node_id}.inputs.{field}"),
                                        message: format!(
                                            "{}.{} = '{}' is not available on ComfyUI server ({})",
                                            class_type, field, value, rt.comfyui_url
                                        ),
                                    });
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
            Err(err) => {
                preflight_issues.push(PreflightIssue {
                    severity: "error".to_string(),
                    code: "RUNTIME_CONFIG_INVALID".to_string(),
                    target: "config.yaml".to_string(),
                    message: format!("failed to load runtime config for ComfyUI preflight: {err}"),
                });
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
    plan.lint_warnings = lint_warnings;

    Ok(plan)
}

pub fn handle_explain_plan(req: &ExplainPlanRequest) -> Result<ExplainPlanReport> {
    let mut cache = AtelierCache::default();
    handle_explain_plan_cached(req, &mut cache)
}

pub fn handle_explain_plan_cached(
    req: &ExplainPlanRequest,
    cache: &mut AtelierCache,
) -> Result<ExplainPlanReport> {
    let ws = Path::new(&req.workspace_dir);
    let entry = cache.entry_mut(ws);
    let (manifest_ref, plan_ref) = entry.get_or_load_manifest_and_plan(ws)?;
    let manifest = manifest_ref.clone();
    let plan = plan_ref.clone();

    let selected_slots: Vec<_> = if let Some(ref requested) = req.slot_ids {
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
            let slot = plan.slots.iter().find(|s| &s.id == id).ok_or_else(|| {
                UibeniError::NotFound(format!("slot '{id}' not found in manifest"))
            })?;
            out.push(slot.clone());
        }
        out
    } else {
        let needle = req
            .slot_filter
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        plan.slots
            .iter()
            .filter(|slot| {
                needle
                    .as_deref()
                    .map(|n| slot.id.to_ascii_lowercase().contains(n))
                    .unwrap_or(true)
            })
            .cloned()
            .collect()
    };

    let mut explained = Vec::with_capacity(selected_slots.len());
    let mut estimated_anlas_total = 0u32;
    let mut lint_warning_count = 0usize;

    for slot in selected_slots {
        let mut profile_path_opt = slot.profile.clone();
        let mut estimated_anlas = 0u32;
        let mut compiled = None;
        let mut lint_warnings = Vec::new();

        if let Ok(profile_path) =
            resolve_slot_profile_path(&manifest, &slot, req.profile.as_deref())
        {
            profile_path_opt = Some(profile_path.clone());
            let profile = entry.get_or_load_profile(ws, &profile_path)?;
            match &profile {
                RenderProfile::Novelai(nai) => {
                    let spec = resolve_novelai_spec(nai, &slot)?;
                    estimated_anlas = spec.estimated_anlas;
                    if req.lint_tags {
                        lint_warnings = lint_novelai_spec(&slot.id, &spec);
                    }
                    let effective_model =
                        novelai_effective_model(&spec.model, spec.effort.as_deref());
                    let effective_steps =
                        if novelai_is_medium_effort(&spec.model, spec.effort.as_deref()) {
                            14
                        } else {
                            spec.steps
                        };
                    compiled = Some(CompiledSlotSpec::Novelai {
                        model: spec.model,
                        effective_model,
                        width: spec.width,
                        height: spec.height,
                        steps: spec.steps,
                        effective_steps,
                        scale: spec.scale,
                        sampler: spec.sampler,
                        noise_schedule: spec.noise_schedule,
                        cfg_rescale: spec.cfg_rescale,
                        quality_toggle: spec.quality_toggle,
                        uc_preset: spec.uc_preset,
                        variety_plus: spec.variety_plus,
                        effort: spec.effort,
                        base_caption: spec.base_caption,
                        negative_prompt: spec.negative_prompt,
                        characters: spec.characters,
                        references: spec.references,
                        img2img: spec.img2img,
                    });
                }
                RenderProfile::Comfyui(comfy) => {
                    let workflow = entry.get_or_load_comfy_workflow(ws, &comfy.workflow)?;
                    let spec = resolve_comfyui_spec_with_workflow(comfy, &slot, workflow)?;
                    if req.lint_tags {
                        lint_warnings = lint_comfyui_spec(&slot.id, &spec);
                    }
                    let mut bindings = Vec::with_capacity(spec.bindings.len());
                    for b in spec.bindings {
                        let (kind, value) = match b.value {
                            ResolvedComfyValue::Json(v) => ("json".to_string(), v),
                            ResolvedComfyValue::Seed { offset } => {
                                ("seed".to_string(), json!({ "offset": offset }))
                            }
                            ResolvedComfyValue::Image(img) => {
                                ("image".to_string(), serde_json::to_value(img)?)
                            }
                        };
                        bindings.push(CompiledComfyBinding {
                            node_id: b.node_id,
                            field: b.field,
                            kind,
                            value,
                        });
                    }
                    compiled = Some(CompiledSlotSpec::Comfyui {
                        workflow_rel_path: spec.workflow_rel_path,
                        output_node: spec.output_node,
                        batch_size_target: spec.batch_size_target,
                        bindings,
                    });
                }
            }
        }

        estimated_anlas_total = estimated_anlas_total.saturating_add(estimated_anlas);
        lint_warning_count += lint_warnings.len();

        explained.push(ExplainedSlotSpec {
            slot_id: slot.id,
            role: slot.role,
            profile: profile_path_opt,
            output_rel_path: slot.output_rel_path,
            depends_on: slot.depends_on,
            depth: slot.depth,
            is_anchor: slot.is_anchor,
            seed: slot.seed,
            estimated_anlas,
            vars: slot.vars,
            compiled,
            lint_warnings,
        });
    }

    Ok(ExplainPlanReport {
        workspace_name: manifest.name,
        total_slots: explained.len(),
        estimated_anlas_total,
        lint_warning_count,
        slots: explained,
    })
}

fn comfy_choice_matches(choices: &[String], wanted: &str) -> bool {
    let norm_wanted = wanted.replace('\\', "/");
    choices
        .iter()
        .any(|c| c == wanted || c.replace('\\', "/") == norm_wanted)
}
