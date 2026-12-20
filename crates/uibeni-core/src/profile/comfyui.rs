use super::{
    parse_image_binding_ref, parse_seed_directive,
    prompt::{
        extract_and_apply_inline_negatives, lint_prompt_pair, merge_negative_prompts,
        render_slot_template, PromptLintWarning,
    },
    ComfyBindingValue, ComfyNodeSelector, ComfyUiProfile, ComfyWorkflowNodeCheck, ImageBindingRef,
    ResolvedComfyBinding, ResolvedComfyUiSpec, ResolvedComfyValue,
};
use crate::{
    error::{Result, UibeniError},
    manifest::sanitize_workspace_rel_path,
    planner::ResolvedSlot,
    store::JobParamsOverride,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

pub(super) fn validate_comfyui_profile_structure(comfy: &ComfyUiProfile) -> Result<()> {
    sanitize_workspace_rel_path(&comfy.workflow)?;
    if let Some(ref out_sel) = comfy.output_node {
        parse_comfy_node_selector(out_sel)?;
    }
    if let Some(ref batch_path) = comfy.batch_size_binding {
        parse_comfy_binding_path(batch_path)?;
    }
    if !(1..=256).contains(&comfy.max_batch_size) {
        return Err(UibeniError::Profile(format!(
            "ComfyUI max_batch_size must be 1..=256, got {}",
            comfy.max_batch_size
        )));
    }
    if !(10..=60_000).contains(&comfy.poll_interval_ms) {
        return Err(UibeniError::Profile(format!(
            "ComfyUI poll_interval_ms must be 10..=60000, got {}",
            comfy.poll_interval_ms
        )));
    }
    for target in comfy.bindings.keys() {
        parse_comfy_binding_path(target)?;
    }
    Ok(())
}

pub(super) fn validate_comfyui_profile_workflow(
    workspace_dir: &Path,
    comfy: &ComfyUiProfile,
) -> Result<()> {
    let workflow = load_comfy_workflow(workspace_dir, &comfy.workflow)?;
    if let Some(ref out_sel) = comfy.output_node {
        let selector = parse_comfy_node_selector(out_sel)?;
        resolve_comfy_node_selector(&workflow, &selector, &comfy.workflow, "output_node")?;
    }
    if let Some(ref batch_path) = comfy.batch_size_binding {
        let (selector, _) = parse_comfy_binding_path(batch_path)?;
        resolve_comfy_node_selector(&workflow, &selector, &comfy.workflow, "batch_size_binding")?;
    }
    for target in comfy.bindings.keys() {
        let (selector, _) = parse_comfy_binding_path(target)?;
        resolve_comfy_node_selector(&workflow, &selector, &comfy.workflow, target)?;
    }
    Ok(())
}

pub fn parse_comfy_node_selector(raw: &str) -> Result<ComfyNodeSelector> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(UibeniError::Binding(
            "ComfyUI node selector must not be empty".to_string(),
        ));
    }
    if let Some(rest) = trimmed.strip_prefix("@title(") {
        let Some(title) = rest.strip_suffix(')') else {
            return Err(UibeniError::Binding(format!(
                "invalid ComfyUI @title selector '{raw}' (missing closing ')')"
            )));
        };
        let title = title.trim();
        if title.is_empty() {
            return Err(UibeniError::Binding(format!(
                "empty ComfyUI @title selector '{raw}'"
            )));
        }
        return Ok(ComfyNodeSelector::Title(title.to_string()));
    }
    Ok(ComfyNodeSelector::Id(trimmed.to_string()))
}

pub fn parse_comfy_binding_path(path: &str) -> Result<(ComfyNodeSelector, String)> {
    let trimmed = path.trim();
    if let Some(rest) = trimmed.strip_prefix("@title(") {
        let Some(split_idx) = rest.find(").inputs.") else {
            return Err(UibeniError::Binding(format!(
                "invalid ComfyUI binding path '{path}' (expected '@title(<Node Title>).inputs.<field>')"
            )));
        };
        let title = rest[..split_idx].trim();
        let field = rest[split_idx + ").inputs.".len()..].trim();
        if title.is_empty() || field.is_empty() {
            return Err(UibeniError::Binding(format!(
                "invalid ComfyUI binding path '{path}' (expected '@title(<Node Title>).inputs.<field>')"
            )));
        }
        return Ok((
            ComfyNodeSelector::Title(title.to_string()),
            field.to_string(),
        ));
    }

    let mut parts = trimmed.splitn(3, '.');
    let (Some(node_id), Some(inputs_kw), Some(field)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(UibeniError::Binding(format!(
            "invalid ComfyUI binding path '{path}' (expected '<node_id>.inputs.<field>' or '@title(<Node Title>).inputs.<field>')"
        )));
    };
    if node_id.trim().is_empty() || inputs_kw != "inputs" || field.trim().is_empty() {
        return Err(UibeniError::Binding(format!(
            "invalid ComfyUI binding path '{path}' (expected '<node_id>.inputs.<field>' or '@title(<Node Title>).inputs.<field>')"
        )));
    }
    Ok((
        ComfyNodeSelector::Id(node_id.trim().to_string()),
        field.trim().to_string(),
    ))
}

pub fn resolve_comfy_node_selector(
    workflow: &BTreeMap<String, Value>,
    selector: &ComfyNodeSelector,
    workflow_label: &str,
    context: &str,
) -> Result<String> {
    match selector {
        ComfyNodeSelector::Id(node_id) => {
            if workflow.contains_key(node_id) {
                Ok(node_id.clone())
            } else {
                Err(UibeniError::Binding(format!(
                    "'{context}' references unknown ComfyUI node '{node_id}' in '{workflow_label}'"
                )))
            }
        }
        ComfyNodeSelector::Title(title) => {
            let needle = title.trim();
            let mut matches = Vec::new();
            for (node_id, node_val) in workflow {
                let node_title = node_val
                    .get("_meta")
                    .and_then(|m| m.get("title"))
                    .and_then(Value::as_str)
                    .map(str::trim);
                if node_title == Some(needle) {
                    matches.push(node_id.clone());
                }
            }
            match matches.len() {
                0 => Err(UibeniError::Binding(format!(
                    "'{context}' found no ComfyUI node with title '{needle}' in '{workflow_label}'"
                ))),
                1 => Ok(matches.remove(0)),
                _ => Err(UibeniError::Binding(format!(
                    "'{context}' matched multiple ComfyUI nodes with title '{needle}' in '{workflow_label}': [{}]",
                    matches.join(", ")
                ))),
            }
        }
    }
}

pub fn load_comfy_workflow(
    workspace_dir: &Path,
    workflow_rel_path: &str,
) -> Result<BTreeMap<String, Value>> {
    let norm = sanitize_workspace_rel_path(workflow_rel_path)?;
    let full = workspace_dir.join(&norm);
    let raw = fs::read_to_string(&full).map_err(|err| {
        UibeniError::Workflow(format!(
            "failed to read ComfyUI workflow '{}': {err}",
            full.display()
        ))
    })?;
    parse_comfy_workflow_json(&raw)
}

pub fn parse_comfy_workflow_json(raw: &str) -> Result<BTreeMap<String, Value>> {
    let cleaned = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let parsed: Value = serde_json::from_str(cleaned)
        .map_err(|err| UibeniError::Workflow(format!("invalid ComfyUI workflow JSON: {err}")))?;
    let Some(obj) = parsed.as_object() else {
        return Err(UibeniError::Workflow(
            "ComfyUI workflow JSON root must be an object".to_string(),
        ));
    };
    if obj.is_empty() {
        return Err(UibeniError::Workflow(
            "ComfyUI workflow JSON must not be empty".to_string(),
        ));
    }
    if obj.get("nodes").and_then(Value::as_array).is_some()
        && obj.get("links").and_then(Value::as_array).is_some()
    {
        return compile_ui_workflow_to_api(obj);
    }
    if obj.get("nodes").and_then(Value::as_array).is_some()
        || obj.get("links").and_then(Value::as_array).is_some()
    {
        return Err(UibeniError::Workflow(
            "incomplete ComfyUI UI graph JSON (expected both 'nodes' and 'links' arrays)"
                .to_string(),
        ));
    }
    let mut nodes = BTreeMap::new();
    for (node_id, node_val) in obj {
        let Some(node_obj) = node_val.as_object() else {
            return Err(UibeniError::Workflow(format!(
                "ComfyUI node '{node_id}' must be an object"
            )));
        };
        if node_obj.get("class_type").and_then(Value::as_str).is_none()
            || node_obj.get("inputs").and_then(Value::as_object).is_none()
        {
            return Err(UibeniError::Workflow(format!(
                "ComfyUI node '{node_id}' missing string 'class_type' or object 'inputs'"
            )));
        }
        nodes.insert(node_id.clone(), node_val.clone());
    }
    Ok(nodes)
}

#[derive(Debug, Clone)]
struct UiLinkRecord {
    origin_id: String,
    origin_slot: usize,
    link_type: String,
}

#[derive(Debug, Clone)]
struct UiNodeRecord<'a> {
    id: String,
    node_type: &'a str,
    mode: u64,
    title: Option<&'a str>,
    inputs: &'a [Value],
    outputs: &'a [Value],
    widgets_values: Option<&'a Value>,
}

fn json_id_to_string(v: &Value) -> Option<String> {
    if let Some(n) = v.as_i64() {
        Some(n.to_string())
    } else if let Some(u) = v.as_u64() {
        Some(u.to_string())
    } else {
        v.as_str()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }
}

fn is_ui_passthrough_reroute(node_type: &str) -> bool {
    matches!(node_type, "Reroute" | "Reroute (rgthree)")
}

fn is_ui_non_execution_node(node: &UiNodeRecord<'_>) -> bool {
    matches!(node.node_type, "Note" | "MarkdownNote")
        || (node.inputs.is_empty() && node.outputs.is_empty())
}

fn comfy_types_compatible(in_type: &str, out_type: &str) -> bool {
    in_type == out_type || in_type == "*" || out_type == "*"
}

fn resolve_ui_link(
    link_id: &str,
    links_by_id: &BTreeMap<String, UiLinkRecord>,
    nodes_by_id: &BTreeMap<String, UiNodeRecord<'_>>,
    visited: &mut BTreeSet<String>,
) -> Result<Option<(String, usize)>> {
    if !visited.insert(link_id.to_string()) {
        return Err(UibeniError::Workflow(format!(
            "cyclic ComfyUI link detected while tracing link '{link_id}'"
        )));
    }
    let Some(link) = links_by_id.get(link_id) else {
        return Ok(None);
    };
    let Some(origin) = nodes_by_id.get(&link.origin_id) else {
        return Ok(None);
    };

    if origin.mode == 2 || is_ui_non_execution_node(origin) {
        return Ok(None);
    }

    if is_ui_passthrough_reroute(origin.node_type) {
        let next_link = origin
            .inputs
            .iter()
            .find_map(|inp| inp.get("link").and_then(json_id_to_string));
        return match next_link {
            Some(next_id) => resolve_ui_link(&next_id, links_by_id, nodes_by_id, visited),
            None => Ok(None),
        };
    }

    if origin.mode == 4 {
        let out_type = origin
            .outputs
            .get(link.origin_slot)
            .and_then(|o| o.get("type"))
            .and_then(Value::as_str)
            .unwrap_or(link.link_type.as_str());

        let direct_same_slot = origin.inputs.get(link.origin_slot).and_then(|inp| {
            let lid = inp.get("link").and_then(json_id_to_string)?;
            let in_type = inp.get("type").and_then(Value::as_str).unwrap_or("*");
            comfy_types_compatible(in_type, out_type).then_some(lid)
        });

        let matched_by_type = direct_same_slot.or_else(|| {
            origin.inputs.iter().find_map(|inp| {
                let lid = inp.get("link").and_then(json_id_to_string)?;
                let in_type = inp.get("type").and_then(Value::as_str).unwrap_or("*");
                comfy_types_compatible(in_type, out_type).then_some(lid)
            })
        });

        let fallback_slot = matched_by_type.or_else(|| {
            origin
                .inputs
                .get(link.origin_slot)
                .and_then(|inp| inp.get("link").and_then(json_id_to_string))
        });

        return match fallback_slot {
            Some(next_id) => resolve_ui_link(&next_id, links_by_id, nodes_by_id, visited),
            None => Ok(None),
        };
    }

    Ok(Some((origin.id.clone(), link.origin_slot)))
}

// ComfyUI LiteGraph v0.3+ UI workflow JSON stores node inputs with `widget` markers and
// injects a virtual `control_after_generate` string after `seed`/`noise_seed` inside `widgets_values`.
pub fn compile_ui_workflow_to_api(
    root: &serde_json::Map<String, Value>,
) -> Result<BTreeMap<String, Value>> {
    let nodes_arr = root
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| UibeniError::Workflow("UI workflow missing 'nodes' array".to_string()))?;
    let links_arr = root
        .get("links")
        .and_then(Value::as_array)
        .ok_or_else(|| UibeniError::Workflow("UI workflow missing 'links' array".to_string()))?;

    let mut links_by_id: BTreeMap<String, UiLinkRecord> = BTreeMap::new();
    for entry in links_arr {
        let Some(arr) = entry.as_array() else {
            continue;
        };
        if arr.len() < 5 {
            continue;
        }
        let Some(link_id) = json_id_to_string(&arr[0]) else {
            continue;
        };
        let Some(origin_id) = json_id_to_string(&arr[1]) else {
            continue;
        };
        let Some(origin_slot) = arr[2].as_u64().map(|v| v as usize) else {
            continue;
        };
        let link_type = arr
            .get(5)
            .and_then(Value::as_str)
            .unwrap_or("*")
            .to_string();
        links_by_id.insert(
            link_id,
            UiLinkRecord {
                origin_id,
                origin_slot,
                link_type,
            },
        );
    }

    let mut nodes_by_id: BTreeMap<String, UiNodeRecord<'_>> = BTreeMap::new();
    for node_val in nodes_arr {
        let Some(obj) = node_val.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(json_id_to_string) else {
            return Err(UibeniError::Workflow(
                "UI workflow node missing 'id'".to_string(),
            ));
        };
        let Some(node_type) = obj.get("type").and_then(Value::as_str) else {
            return Err(UibeniError::Workflow(format!(
                "UI workflow node '{id}' missing string 'type'"
            )));
        };
        let mode = obj.get("mode").and_then(Value::as_u64).unwrap_or(0);
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let inputs = obj
            .get("inputs")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let outputs = obj
            .get("outputs")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let widgets_values = obj.get("widgets_values");
        nodes_by_id.insert(
            id.clone(),
            UiNodeRecord {
                id,
                node_type,
                mode,
                title,
                inputs,
                outputs,
                widgets_values,
            },
        );
    }

    let mut api_nodes = BTreeMap::new();
    for (node_id, node) in &nodes_by_id {
        if node.mode == 2
            || node.mode == 4
            || is_ui_non_execution_node(node)
            || is_ui_passthrough_reroute(node.node_type)
        {
            continue;
        }

        let mut api_inputs = serde_json::Map::new();
        let widget_input_count = node
            .inputs
            .iter()
            .filter(|inp| inp.get("widget").is_some())
            .count();

        match node.widgets_values {
            Some(Value::Object(wmap)) => {
                for inp in node.inputs {
                    let Some(name) = inp.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    if let Some(link_id) = inp.get("link").and_then(json_id_to_string) {
                        let mut visited = BTreeSet::new();
                        if let Some((oid, oslot)) =
                            resolve_ui_link(&link_id, &links_by_id, &nodes_by_id, &mut visited)?
                        {
                            api_inputs.insert(name.to_string(), serde_json::json!([oid, oslot]));
                        }
                    } else if inp.get("widget").is_some() {
                        if let Some(val) = wmap.get(name) {
                            if !val.is_null() {
                                api_inputs.insert(name.to_string(), val.clone());
                            }
                        }
                    }
                }
            }
            Some(Value::Array(warr)) => {
                if widget_input_count == 0 && !warr.is_empty() {
                    return Err(UibeniError::Workflow(format!(
                        "UI workflow node '{node_id}' ({}) has widgets_values without v0.3+ input widget metadata; re-save in ComfyUI v0.3+ or export via 'Workflow -> Export (API)'",
                        node.node_type
                    )));
                }
                let mut wi = 0usize;
                let mut remaining_widgets = widget_input_count;
                for inp in node.inputs {
                    let Some(name) = inp.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let has_widget = inp.get("widget").is_some();
                    let widget_val = if has_widget {
                        let val = warr.get(wi).cloned();
                        wi = wi.saturating_add(1);
                        remaining_widgets = remaining_widgets.saturating_sub(1);
                        if matches!(name, "seed" | "noise_seed")
                            && warr.len().saturating_sub(wi) > remaining_widgets
                        {
                            if let Some(ctrl) = warr.get(wi).and_then(Value::as_str) {
                                if matches!(ctrl, "fixed" | "increment" | "decrement" | "randomize")
                                {
                                    wi = wi.saturating_add(1);
                                }
                            }
                        }
                        val
                    } else {
                        None
                    };

                    if let Some(link_id) = inp.get("link").and_then(json_id_to_string) {
                        let mut visited = BTreeSet::new();
                        if let Some((oid, oslot)) =
                            resolve_ui_link(&link_id, &links_by_id, &nodes_by_id, &mut visited)?
                        {
                            api_inputs.insert(name.to_string(), serde_json::json!([oid, oslot]));
                        }
                    } else if let Some(val) = widget_val {
                        if !val.is_null() {
                            api_inputs.insert(name.to_string(), val);
                        }
                    }
                }
            }
            _ => {
                for inp in node.inputs {
                    let Some(name) = inp.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    if let Some(link_id) = inp.get("link").and_then(json_id_to_string) {
                        let mut visited = BTreeSet::new();
                        if let Some((oid, oslot)) =
                            resolve_ui_link(&link_id, &links_by_id, &nodes_by_id, &mut visited)?
                        {
                            api_inputs.insert(name.to_string(), serde_json::json!([oid, oslot]));
                        }
                    }
                }
            }
        }

        let mut api_node = serde_json::Map::new();
        api_node.insert(
            "class_type".to_string(),
            Value::String(node.node_type.to_string()),
        );
        api_node.insert("inputs".to_string(), Value::Object(api_inputs));
        if let Some(title) = node.title {
            api_node.insert("_meta".to_string(), serde_json::json!({ "title": title }));
        }
        api_nodes.insert(node_id.clone(), Value::Object(api_node));
    }

    if api_nodes.is_empty() {
        return Err(UibeniError::Workflow(
            "ComfyUI UI workflow produced zero active execution nodes".to_string(),
        ));
    }
    Ok(api_nodes)
}

pub fn resolve_comfyui_output_node(
    workspace_dir: &Path,
    comfy: &ComfyUiProfile,
) -> Result<Option<String>> {
    let Some(ref out_sel) = comfy.output_node else {
        return Ok(None);
    };
    let workflow_template = load_comfy_workflow(workspace_dir, &comfy.workflow)?;
    let selector = parse_comfy_node_selector(out_sel)?;
    resolve_comfy_node_selector(
        &workflow_template,
        &selector,
        &comfy.workflow,
        "output_node",
    )
    .map(Some)
}

fn is_comfy_prompt_binding(
    workflow_template: &BTreeMap<String, Value>,
    node_id: &str,
    field: &str,
) -> bool {
    if field == "text"
        || field.ends_with("prompt")
        || field.ends_with("_g")
        || field.ends_with("_l")
    {
        return true;
    }
    workflow_template
        .get(node_id)
        .and_then(|n| n.get("class_type"))
        .and_then(Value::as_str)
        .is_some_and(|ct| ct.contains("TextEncode") || ct.contains("Prompt"))
}

fn extract_linked_node_id(val: &Value) -> Option<String> {
    let arr = val.as_array()?;
    json_id_to_string(arr.first()?)
}

fn build_sampler_pos_to_neg_map(
    workflow_template: &BTreeMap<String, Value>,
) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for node_val in workflow_template.values() {
        let Some(inputs) = node_val.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        let (Some(pos_ref), Some(neg_ref)) = (inputs.get("positive"), inputs.get("negative"))
        else {
            continue;
        };
        let (Some(pos_id), Some(neg_id)) = (
            extract_linked_node_id(pos_ref),
            extract_linked_node_id(neg_ref),
        ) else {
            continue;
        };
        if pos_id == neg_id {
            continue;
        }
        let neg_has_text = workflow_template
            .get(&neg_id)
            .and_then(|n| n.get("inputs"))
            .and_then(Value::as_object)
            .and_then(|i| i.get("text"))
            .is_some_and(Value::is_string);
        if neg_has_text {
            let entry = map.entry(pos_id).or_default();
            if !entry.contains(&neg_id) {
                entry.push(neg_id);
            }
        }
    }
    map
}

pub fn resolve_comfyui_spec(
    workspace_dir: &Path,
    comfy: &ComfyUiProfile,
    slot: &ResolvedSlot,
) -> Result<ResolvedComfyUiSpec> {
    let workflow_template = load_comfy_workflow(workspace_dir, &comfy.workflow)?;
    resolve_comfyui_spec_with_workflow(comfy, slot, workflow_template)
}

pub fn resolve_comfyui_spec_with_workflow(
    comfy: &ComfyUiProfile,
    slot: &ResolvedSlot,
    workflow_template: BTreeMap<String, Value>,
) -> Result<ResolvedComfyUiSpec> {
    let output_node = match comfy.output_node {
        Some(ref out_sel) => {
            let selector = parse_comfy_node_selector(out_sel)?;
            Some(resolve_comfy_node_selector(
                &workflow_template,
                &selector,
                &comfy.workflow,
                "output_node",
            )?)
        }
        None => None,
    };
    let batch_size_target = match comfy.batch_size_binding {
        Some(ref batch_path) => {
            let (selector, field) = parse_comfy_binding_path(batch_path)?;
            let node_id = resolve_comfy_node_selector(
                &workflow_template,
                &selector,
                &comfy.workflow,
                "batch_size_binding",
            )?;
            Some((node_id, field))
        }
        None => None,
    };

    let pos_to_neg = build_sampler_pos_to_neg_map(&workflow_template);
    let mut bindings = Vec::with_capacity(comfy.bindings.len());
    let mut inline_neg_transfers: Vec<(String, String)> = Vec::new();

    for (target, value) in &comfy.bindings {
        let (selector, field) = parse_comfy_binding_path(target)?;
        let node_id =
            resolve_comfy_node_selector(&workflow_template, &selector, &comfy.workflow, target)?;

        let is_prompt = is_comfy_prompt_binding(&workflow_template, &node_id, &field);
        if let Some((val, extracted_neg)) =
            resolve_comfy_binding_value_detailed(target, value, slot, is_prompt)?
        {
            if let Some(neg) = extracted_neg {
                inline_neg_transfers.push((node_id.clone(), neg));
            }
            bindings.push(ResolvedComfyBinding {
                node_id,
                field,
                value: val,
            });
        }
    }

    for (pos_node_id, extracted_neg) in inline_neg_transfers {
        if let Some(neg_ids) = pos_to_neg.get(&pos_node_id) {
            for neg_id in neg_ids {
                if let Some(existing) = bindings
                    .iter_mut()
                    .find(|b| b.node_id == *neg_id && b.field == "text")
                {
                    if let ResolvedComfyValue::Json(Value::String(ref mut text)) = existing.value {
                        *text = merge_negative_prompts(text, &extracted_neg);
                    }
                } else {
                    let base_neg = workflow_template
                        .get(neg_id)
                        .and_then(|n| n.get("inputs"))
                        .and_then(|i| i.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let merged = merge_negative_prompts(base_neg, &extracted_neg);
                    bindings.push(ResolvedComfyBinding {
                        node_id: neg_id.clone(),
                        field: "text".to_string(),
                        value: ResolvedComfyValue::Json(Value::String(merged)),
                    });
                }
            }
        }
    }

    Ok(ResolvedComfyUiSpec {
        workflow_rel_path: sanitize_workspace_rel_path(&comfy.workflow)?,
        output_node,
        batch_size_target,
        timeout_ms: comfy.timeout_ms,
        poll_interval_ms: comfy.poll_interval_ms,
        workflow_template,
        bindings,
        params_override: None,
    })
}

pub(super) fn resolve_comfy_binding_value(
    target: &str,
    value: &ComfyBindingValue,
    slot: &ResolvedSlot,
) -> Result<Option<ResolvedComfyValue>> {
    Ok(resolve_comfy_binding_value_detailed(target, value, slot, false)?.map(|(v, _)| v))
}

fn resolve_comfy_binding_value_detailed(
    target: &str,
    value: &ComfyBindingValue,
    slot: &ResolvedSlot,
    is_prompt: bool,
) -> Result<Option<(ResolvedComfyValue, Option<String>)>> {
    match value {
        ComfyBindingValue::Bool(b) => Ok(Some((ResolvedComfyValue::Json(Value::Bool(*b)), None))),
        ComfyBindingValue::Int(i) => Ok(Some((ResolvedComfyValue::Json(Value::from(*i)), None))),
        ComfyBindingValue::Float(f) => Ok(Some((ResolvedComfyValue::Json(Value::from(*f)), None))),
        ComfyBindingValue::ImageSpec {
            image,
            fallback,
            optional,
        } => {
            let primary = render_slot_template(image, slot)?;
            let chosen = if !primary.trim().is_empty() {
                Some(primary.trim().to_string())
            } else if let Some(fb) = fallback {
                let fb_rendered = render_slot_template(fb, slot)?;
                if !fb_rendered.trim().is_empty() {
                    Some(fb_rendered.trim().to_string())
                } else {
                    None
                }
            } else {
                None
            };
            match chosen {
                Some(raw_ref) => {
                    let parsed = parse_image_binding_ref(&raw_ref)?;
                    if matches!(&parsed, ImageBindingRef::WinnerSlot(t) if t == &slot.id) {
                        if let Some(fb) = fallback {
                            let fb_rendered = render_slot_template(fb, slot)?;
                            if fb_rendered.trim().is_empty() {
                                Ok(None)
                            } else {
                                Ok(Some((
                                    ResolvedComfyValue::Image(parse_image_binding_ref(
                                        &fb_rendered,
                                    )?),
                                    None,
                                )))
                            }
                        } else if *optional {
                            Ok(None)
                        } else {
                            Err(UibeniError::Binding(format!(
                                "ComfyUI image binding '{target}' self-references '{}'",
                                slot.id
                            )))
                        }
                    } else {
                        Ok(Some((ResolvedComfyValue::Image(parsed), None)))
                    }
                }
                None if *optional => Ok(None),
                None => Err(UibeniError::Binding(format!(
                    "ComfyUI image binding '{target}' resolved to empty for slot '{}'",
                    slot.id
                ))),
            }
        }
        ComfyBindingValue::Template(tpl) => {
            let rendered = render_slot_template(tpl, slot)?;
            let trimmed = rendered.trim();
            if let Some(offset) = parse_seed_directive(trimmed) {
                Ok(Some((ResolvedComfyValue::Seed { offset }, None)))
            } else if trimmed == "@candidate"
                || trimmed == "@parent"
                || trimmed.starts_with("@image(")
                || trimmed.starts_with("@winner(")
            {
                let parsed = parse_image_binding_ref(trimmed)?;
                Ok(Some((ResolvedComfyValue::Image(parsed), None)))
            } else if is_prompt {
                let (clean_pos, extracted_neg) = extract_and_apply_inline_negatives(&rendered, "");
                let extra = (!extracted_neg.is_empty()).then_some(extracted_neg);
                Ok(Some((
                    ResolvedComfyValue::Json(Value::String(clean_pos)),
                    extra,
                )))
            } else {
                Ok(Some((
                    ResolvedComfyValue::Json(Value::String(trimmed.to_string())),
                    None,
                )))
            }
        }
    }
}

pub fn apply_comfy_params_override(workflow: &mut BTreeMap<String, Value>, ov: &JobParamsOverride) {
    if ov.is_empty() {
        return;
    }
    let effective_cfg = ov.cfg.or(ov.scale);
    let effective_denoise = ov.denoise.or(ov.strength);
    for node_val in workflow.values_mut() {
        let Some(obj) = node_val.as_object_mut() else {
            continue;
        };
        let class_type = obj.get("class_type").and_then(Value::as_str).unwrap_or("");
        let is_sampler = class_type.contains("Sampler") || class_type.contains("KSampler");
        let is_latent = class_type.contains("EmptyLatent") || class_type.contains("LatentImage");
        let Some(inputs) = obj.get_mut("inputs").and_then(Value::as_object_mut) else {
            continue;
        };
        if is_sampler {
            if let Some(cfg) = effective_cfg {
                if inputs.get("cfg").is_some_and(|v| !v.is_array()) {
                    inputs.insert("cfg".to_string(), json!(cfg));
                }
            }
            if let Some(denoise) = effective_denoise {
                if inputs.get("denoise").is_some_and(|v| !v.is_array()) {
                    inputs.insert("denoise".to_string(), json!(denoise));
                }
            }
            if let Some(steps) = ov.steps {
                if inputs.get("steps").is_some_and(|v| !v.is_array()) {
                    inputs.insert("steps".to_string(), json!(steps));
                }
            }
            if let Some(ref sampler) = ov.sampler {
                let trimmed = sampler.trim();
                if !trimmed.is_empty() && inputs.get("sampler_name").is_some_and(|v| !v.is_array())
                {
                    inputs.insert("sampler_name".to_string(), json!(trimmed));
                }
            }
            if let Some(ref scheduler) = ov.noise_schedule {
                let trimmed = scheduler.trim();
                if !trimmed.is_empty() && inputs.get("scheduler").is_some_and(|v| !v.is_array()) {
                    inputs.insert("scheduler".to_string(), json!(trimmed));
                }
            }
        }
        if is_latent {
            if let Some(w) = ov.width {
                if inputs.get("width").is_some_and(|v| !v.is_array()) {
                    inputs.insert("width".to_string(), json!(w));
                }
            }
            if let Some(h) = ov.height {
                if inputs.get("height").is_some_and(|v| !v.is_array()) {
                    inputs.insert("height".to_string(), json!(h));
                }
            }
        }
    }
}

pub fn apply_resolved_json_bindings(
    workflow_template: &BTreeMap<String, Value>,
    bindings: &[ResolvedComfyBinding],
) -> BTreeMap<String, Value> {
    let mut bound = workflow_template.clone();
    for binding in bindings {
        if let ResolvedComfyValue::Json(ref val) = binding.value {
            if let Some(inputs) = bound
                .get_mut(&binding.node_id)
                .and_then(Value::as_object_mut)
                .and_then(|n| n.get_mut("inputs"))
                .and_then(Value::as_object_mut)
            {
                inputs.insert(binding.field.clone(), val.clone());
            }
        }
    }
    bound
}

pub fn extract_comfy_workflow_preflight_checks(
    workflow: &BTreeMap<String, Value>,
) -> Vec<ComfyWorkflowNodeCheck> {
    let mut out = Vec::new();
    for (node_id, node_val) in workflow {
        let Some(class_type) = node_val.get("class_type").and_then(Value::as_str) else {
            continue;
        };
        let mut combo_inputs = Vec::new();
        if let Some(inputs) = node_val.get("inputs").and_then(Value::as_object) {
            let fields: &[&str] = match class_type {
                "CheckpointLoaderSimple" | "CheckpointLoader" => &["ckpt_name"],
                "UNETLoader" => &["unet_name"],
                "CLIPLoader" => &["clip_name"],
                "DualCLIPLoader" => &["clip_name1", "clip_name2"],
                "LoraLoader" | "LoraLoaderModelOnly" => &["lora_name"],
                "VAELoader" => &["vae_name"],
                "UpscaleModelLoader" => &["model_name"],
                "KSampler" | "KSamplerAdvanced" => &["sampler_name", "scheduler"],
                _ => &[],
            };
            for field in fields {
                if let Some(val) = inputs.get(*field).and_then(Value::as_str) {
                    if !val.trim().is_empty() {
                        combo_inputs.push(((*field).to_string(), val.to_string()));
                    }
                }
            }
        }
        out.push(ComfyWorkflowNodeCheck {
            node_id: node_id.clone(),
            class_type: class_type.to_string(),
            combo_inputs,
        });
    }
    out
}

pub fn lint_comfyui_spec(slot_id: &str, spec: &ResolvedComfyUiSpec) -> Vec<PromptLintWarning> {
    let bound = apply_resolved_json_bindings(&spec.workflow_template, &spec.bindings);
    let pos_to_neg = build_sampler_pos_to_neg_map(&bound);
    let mut out = Vec::new();
    let mut checked_nodes = BTreeSet::new();

    for binding in &spec.bindings {
        if !is_comfy_prompt_binding(&bound, &binding.node_id, &binding.field) {
            continue;
        }
        let ResolvedComfyValue::Json(Value::String(ref pos_text)) = binding.value else {
            continue;
        };
        if !checked_nodes.insert((binding.node_id.clone(), binding.field.clone())) {
            continue;
        }
        let neg_text = pos_to_neg
            .get(&binding.node_id)
            .and_then(|ids| ids.first())
            .and_then(|neg_id| bound.get(neg_id))
            .and_then(|n| n.get("inputs"))
            .and_then(|i| i.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let scope = format!("node:{}.{}", binding.node_id, binding.field);
        out.extend(lint_prompt_pair(slot_id, &scope, pos_text, neg_text));
    }
    out
}
