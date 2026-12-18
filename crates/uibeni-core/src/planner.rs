use crate::{
    error::{Result, UibeniError},
    manifest::{
        validate_identifier, validate_manifest, AxisItem, AxisSelector, CharacterManifestSpec,
        CustomSlot, ExportFormat, SelectionState, SlotRole, SlotRule, StudioManifest,
        UimoriVisualSpec,
    },
    presets::select_visible_outfit,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(export_to = "generated/types.ts"))]
pub struct PreflightIssue {
    pub severity: String,
    pub code: String,
    pub target: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedSlot {
    pub id: String,
    pub role: SlotRole,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refine_profile: Option<String>,
    pub output_rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_format: Option<ExportFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_dimension: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_to_use: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual: Option<UimoriVisualSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub axis_values: BTreeMap<String, String>,
    pub vars: BTreeMap<String, String>,
    pub depends_on: Vec<String>,
    pub depth: usize,
    pub is_anchor: bool,
    #[serde(default)]
    pub selection: SelectionState,
    #[serde(default)]
    pub candidate_count: usize,
    #[serde(default)]
    pub estimated_anlas: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlotPlanSummary {
    pub workspace_name: String,
    pub default_profile: Option<String>,
    pub total_slots: usize,
    pub anchor_slots: usize,
    pub max_depth: usize,
    #[serde(default)]
    pub incomplete_slots: usize,
    #[serde(default)]
    pub staged_slots: usize,
    #[serde(default)]
    pub locked_slots: usize,
    #[serde(default)]
    pub estimated_anlas_total: u32,
    #[serde(default)]
    pub preflight_issues: Vec<PreflightIssue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lint_warnings: Vec<crate::profile::PromptLintWarning>,
    pub slots: Vec<ResolvedSlot>,
}

pub fn resolve_slot_plan(manifest: &StudioManifest) -> Result<SlotPlanSummary> {
    validate_manifest(manifest)?;

    for (axis_name, items) in &manifest.axes {
        validate_identifier(axis_name)?;
        let mut seen = BTreeSet::new();
        for item in items {
            validate_identifier(&item.id)?;
            if !seen.insert(item.id.as_str()) {
                return Err(UibeniError::Manifest(format!(
                    "duplicate item '{}' in axis '{}'",
                    item.id, axis_name
                )));
            }
        }
    }

    let mut slots_by_id: BTreeMap<String, ResolvedSlot> = BTreeMap::new();
    let mut slot_ids_ci: BTreeMap<String, String> = BTreeMap::new();

    for rule in &manifest.rules {
        validate_rule_conditions(manifest, rule)?;
        let combinations = expand_rule_combinations(manifest, rule)?;
        for combo in combinations {
            if is_combo_excluded(&combo, &rule.exclude_combos) {
                continue;
            }
            let slot_id = render_template(&rule.id_template, &combo, &manifest.characters)?;
            validate_identifier(&slot_id)?;
            if slots_by_id.contains_key(&slot_id) {
                return Err(UibeniError::DuplicateSlot(slot_id));
            }
            let slot_id_lower = slot_id.to_ascii_lowercase();
            if let Some(prev_id) = slot_ids_ci.get(&slot_id_lower) {
                return Err(UibeniError::Manifest(format!(
                    "slot id '{slot_id}' collides case-insensitively with '{prev_id}' on Windows filesystems"
                )));
            }
            slot_ids_ci.insert(slot_id_lower, slot_id.clone());

            let mut slot_profile = rule
                .profile
                .clone()
                .or_else(|| manifest.default_profile.clone());
            let mut slot_refine_profile = rule
                .refine_profile
                .clone()
                .or_else(|| manifest.default_refine_profile.clone());
            let mut effective_output_template = rule.output_template.clone();
            let mut slot_export_format: Option<ExportFormat> = None;
            let mut slot_max_dimension: Option<u32> = None;
            let mut slot_seed: Option<u64> = None;
            for item in combo.values() {
                if let Some(s) = item.seed {
                    slot_seed = Some(s);
                }
            }
            if let Some(s) = rule.seed {
                slot_seed = Some(s);
            }
            let mut raw_vars = rule.vars.clone();
            let mut raw_visual = rule.visual.clone();

            for ov in &rule.overrides {
                if override_matches(&combo, &ov.when) {
                    if let Some(ref p) = ov.profile {
                        slot_profile = Some(p.clone());
                    }
                    if let Some(ref rp) = ov.refine_profile {
                        slot_refine_profile = Some(rp.clone());
                    }
                    if let Some(ref ot) = ov.output_template {
                        effective_output_template = Some(ot.clone());
                    }
                    if let Some(ref fmt) = ov.export_format {
                        slot_export_format = Some(fmt.clone());
                    }
                    if let Some(md) = ov.max_dimension {
                        slot_max_dimension = Some(md);
                    }
                    if let Some(s) = ov.seed {
                        slot_seed = Some(s);
                    }
                    for (k, v) in &ov.vars {
                        raw_vars.insert(k.clone(), v.clone());
                    }
                    if let Some(ref ov_vis) = ov.visual {
                        raw_visual
                            .get_or_insert_with(UimoriVisualSpec::default)
                            .merge_from(ov_vis);
                    }
                }
            }

            let visual = raw_visual
                .as_ref()
                .map(|vis| render_visual_spec(vis, &combo, &manifest.characters))
                .transpose()?;

            let output_rel_path = resolve_output_path(
                manifest,
                rule.role,
                effective_output_template.as_deref(),
                slot_export_format.as_ref(),
                &slot_id,
                &combo,
            )?;
            let when_to_use = if let Some(ref w_tpl) = rule.when_to_use_template {
                let rendered = render_template(w_tpl, &combo, &manifest.characters)?;
                let trimmed = rendered.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            } else {
                infer_combo_when_to_use(&combo)
            };
            let (vars, deps) =
                resolve_vars_and_deps(&slot_id, &raw_vars, &combo, &manifest.characters)?;

            let axis_values: BTreeMap<String, String> = combo
                .iter()
                .map(|(axis_name, item)| (axis_name.clone(), item.id.clone()))
                .collect();

            slots_by_id.insert(
                slot_id.clone(),
                ResolvedSlot {
                    id: slot_id,
                    role: rule.role,
                    profile: slot_profile,
                    refine_profile: slot_refine_profile,
                    output_rel_path,
                    export_format: slot_export_format,
                    max_dimension: slot_max_dimension,
                    when_to_use,
                    seed: slot_seed,
                    visual,
                    axis_values,
                    vars,
                    depends_on: deps,
                    depth: 0,
                    is_anchor: false,
                    selection: SelectionState::Empty,
                    candidate_count: 0,
                    estimated_anlas: 0,
                },
            );
        }
    }

    for custom in &manifest.slots {
        let slot = expand_custom_slot(manifest, custom)?;
        if slots_by_id.contains_key(&slot.id) {
            return Err(UibeniError::DuplicateSlot(slot.id));
        }
        let slot_id_lower = slot.id.to_ascii_lowercase();
        if let Some(prev_id) = slot_ids_ci.get(&slot_id_lower) {
            return Err(UibeniError::Manifest(format!(
                "slot id '{}' collides case-insensitively with '{prev_id}' on Windows filesystems",
                slot.id
            )));
        }
        slot_ids_ci.insert(slot_id_lower, slot.id.clone());
        slots_by_id.insert(slot.id.clone(), slot);
    }

    let mut output_paths_ci: BTreeMap<String, String> = BTreeMap::new();
    for (slot_id, slot) in &slots_by_id {
        if slot.role == SlotRole::Reference {
            continue;
        }
        let norm_out = slot.output_rel_path.replace('\\', "/").to_ascii_lowercase();
        if let Some(prev_id) = output_paths_ci.get(&norm_out) {
            return Err(UibeniError::Manifest(format!(
                "duplicate output_rel_path '{}' shared by slots '{}' and '{}'",
                slot.output_rel_path, prev_id, slot_id
            )));
        }
        output_paths_ci.insert(norm_out, slot_id.clone());
    }

    let mut slots: Vec<ResolvedSlot> = slots_by_id.into_values().collect();
    refresh_slot_graph(&mut slots)?;
    slots.sort_by(|a, b| a.depth.cmp(&b.depth).then_with(|| a.id.cmp(&b.id)));

    let anchor_slots = slots.iter().filter(|slot| slot.is_anchor).count();
    let max_depth = slots.iter().map(|slot| slot.depth).max().unwrap_or(0);

    let total_slots = slots.len();
    Ok(SlotPlanSummary {
        workspace_name: manifest.name.clone(),
        default_profile: manifest.default_profile.clone(),
        total_slots,
        anchor_slots,
        max_depth,
        incomplete_slots: total_slots,
        staged_slots: 0,
        locked_slots: 0,
        estimated_anlas_total: 0,
        preflight_issues: Vec::new(),
        lint_warnings: Vec::new(),
        slots,
    })
}

pub(crate) fn refresh_slot_graph(slots: &mut [ResolvedSlot]) -> Result<()> {
    let by_id: BTreeMap<&str, usize> = slots
        .iter()
        .enumerate()
        .map(|(idx, slot)| (slot.id.as_str(), idx))
        .collect();
    let mut children = vec![Vec::new(); slots.len()];
    let mut pending = vec![0; slots.len()];
    let mut queue = VecDeque::new();
    for (idx, slot) in slots.iter().enumerate() {
        pending[idx] = slot.depends_on.len();
        if pending[idx] == 0 {
            queue.push_back(idx);
        }
        for target in &slot.depends_on {
            let parent =
                by_id
                    .get(target.as_str())
                    .ok_or_else(|| UibeniError::UnknownDependency {
                        slot: slot.id.clone(),
                        target: target.clone(),
                    })?;
            children[*parent].push(idx);
        }
    }
    let mut depth = vec![0; slots.len()];
    while let Some(idx) = queue.pop_front() {
        for &child in &children[idx] {
            depth[child] = depth[child].max(depth[idx] + 1);
            pending[child] -= 1;
            if pending[child] == 0 {
                queue.push_back(child);
            }
        }
    }
    let unresolved: Vec<_> = slots
        .iter()
        .enumerate()
        .filter(|(idx, _)| pending[*idx] != 0)
        .map(|(_, slot)| slot.id.as_str())
        .collect();
    if !unresolved.is_empty() {
        return Err(UibeniError::DependencyCycle(unresolved.join(", ")));
    }
    for (idx, slot) in slots.iter_mut().enumerate() {
        slot.depth = depth[idx];
        slot.is_anchor = !children[idx].is_empty();
    }
    Ok(())
}

pub(crate) fn selected_slot_indices(
    slots: &[ResolvedSlot],
    ids: Option<&[String]>,
    filter: Option<&str>,
) -> Result<Vec<usize>> {
    if let Some(ids) = ids {
        if ids.is_empty() {
            return Err(UibeniError::Manifest(
                "slot_ids must not be empty when specified".to_string(),
            ));
        }
        let by_id: BTreeMap<&str, usize> = slots
            .iter()
            .enumerate()
            .map(|(idx, slot)| (slot.id.as_str(), idx))
            .collect();
        let mut seen = BTreeSet::new();
        ids.iter()
            .filter(|id| seen.insert(id.as_str()))
            .map(|id| {
                by_id.get(id.as_str()).copied().ok_or_else(|| {
                    UibeniError::NotFound(format!("slot '{id}' not found in manifest"))
                })
            })
            .collect()
    } else {
        let needle = filter.unwrap_or_default().trim().to_ascii_lowercase();
        Ok((0..slots.len())
            .filter(|idx| {
                needle.is_empty() || slots[*idx].id.to_ascii_lowercase().contains(&needle)
            })
            .collect())
    }
}

fn validate_rule_conditions(manifest: &StudioManifest, rule: &SlotRule) -> Result<()> {
    for excl in &rule.exclude_combos {
        for (axis_name, item_id) in excl {
            let items = manifest
                .axes
                .get(axis_name)
                .ok_or_else(|| UibeniError::MissingAxis(axis_name.clone()))?;
            if !items.iter().any(|item| &item.id == item_id) {
                return Err(UibeniError::MissingAxisItem {
                    axis: axis_name.clone(),
                    item: item_id.clone(),
                });
            }
        }
    }
    for ov in &rule.overrides {
        for (axis_name, allowed_ids) in &ov.when {
            let items = manifest
                .axes
                .get(axis_name)
                .ok_or_else(|| UibeniError::MissingAxis(axis_name.clone()))?;
            for id in allowed_ids {
                if !items.iter().any(|item| &item.id == id) {
                    return Err(UibeniError::MissingAxisItem {
                        axis: axis_name.clone(),
                        item: id.clone(),
                    });
                }
            }
        }
    }
    Ok(())
}

fn is_combo_excluded(
    combo: &BTreeMap<String, &AxisItem>,
    exclude_combos: &[BTreeMap<String, String>],
) -> bool {
    exclude_combos.iter().any(|excl| {
        !excl.is_empty()
            && excl
                .iter()
                .all(|(axis, val)| combo.get(axis).is_some_and(|item| &item.id == val))
    })
}

fn override_matches(
    combo: &BTreeMap<String, &AxisItem>,
    when: &BTreeMap<String, Vec<String>>,
) -> bool {
    !when.is_empty()
        && when.iter().all(|(axis, allowed)| {
            combo
                .get(axis)
                .is_some_and(|item| allowed.iter().any(|id| id == &item.id))
        })
}

fn expand_rule_combinations<'a>(
    manifest: &'a StudioManifest,
    rule: &SlotRule,
) -> Result<Vec<BTreeMap<String, &'a AxisItem>>> {
    let mut combos: Vec<BTreeMap<String, &'a AxisItem>> = vec![BTreeMap::new()];

    for (axis_name, selector) in &rule.matrix {
        let items = manifest
            .axes
            .get(axis_name)
            .ok_or_else(|| UibeniError::MissingAxis(axis_name.clone()))?;
        let selected = select_axis_items(axis_name, items, selector)?;
        let mut next = Vec::with_capacity(combos.len() * selected.len());
        for existing in &combos {
            for item in &selected {
                let mut merged = existing.clone();
                merged.insert(axis_name.clone(), *item);
                next.push(merged);
            }
        }
        combos = next;
    }

    Ok(combos)
}

fn select_axis_items<'a>(
    axis_name: &str,
    items: &'a [AxisItem],
    selector: &AxisSelector,
) -> Result<Vec<&'a AxisItem>> {
    match selector {
        AxisSelector::All => Ok(items.iter().collect()),
        AxisSelector::Include(wanted) => {
            let mut result = Vec::with_capacity(wanted.len());
            for id in wanted {
                let found = items.iter().find(|item| &item.id == id).ok_or_else(|| {
                    UibeniError::MissingAxisItem {
                        axis: axis_name.to_string(),
                        item: id.clone(),
                    }
                })?;
                result.push(found);
            }
            Ok(result)
        }
        AxisSelector::Exclude(excluded) => {
            for id in excluded {
                if !items.iter().any(|item| &item.id == id) {
                    return Err(UibeniError::MissingAxisItem {
                        axis: axis_name.to_string(),
                        item: id.clone(),
                    });
                }
            }
            let excluded_set: BTreeSet<&str> = excluded.iter().map(String::as_str).collect();
            Ok(items
                .iter()
                .filter(|item| !excluded_set.contains(item.id.as_str()))
                .collect())
        }
    }
}

fn infer_combo_when_to_use(combo: &BTreeMap<String, &AxisItem>) -> Option<String> {
    let mut parts = Vec::new();
    for item in combo.values() {
        if let Some(w) = item.fields.get("when_to_use") {
            let trimmed = w.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join(" / "))
}

fn resolve_vars_and_deps(
    slot_id: &str,
    raw_vars: &BTreeMap<String, String>,
    combo: &BTreeMap<String, &AxisItem>,
    characters: &[CharacterManifestSpec],
) -> Result<(BTreeMap<String, String>, Vec<String>)> {
    let mut vars = BTreeMap::new();
    let mut deps = BTreeSet::new();

    for (key, raw_template) in raw_vars {
        let rendered = render_template(raw_template, combo, characters)?;
        let mut winners = extract_winner_refs(&rendered);
        let mut cleaned = rendered.clone();

        for target_id in winners.drain(..) {
            if target_id == slot_id {
                let self_token = format!("@winner({target_id})");
                cleaned = cleaned.replace(&self_token, "").trim().to_string();
            } else {
                validate_identifier(&target_id)?;
                deps.insert(target_id);
            }
        }

        if !cleaned.is_empty() {
            vars.insert(key.clone(), cleaned);
        }
    }

    Ok((vars, deps.into_iter().collect()))
}

fn expand_custom_slot(manifest: &StudioManifest, custom: &CustomSlot) -> Result<ResolvedSlot> {
    let slot_id = custom.id.trim().to_string();
    validate_identifier(&slot_id)?;

    let empty_combo = BTreeMap::new();
    let output_rel_path = resolve_output_path(
        manifest,
        custom.role,
        custom.output_path.as_deref(),
        custom.export_format.as_ref(),
        &slot_id,
        &empty_combo,
    )?;
    let (vars, depends_on) =
        resolve_vars_and_deps(&slot_id, &custom.vars, &empty_combo, &manifest.characters)?;
    let when_to_use = custom
        .when_to_use
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let visual = custom
        .visual
        .as_ref()
        .map(|vis| render_visual_spec(vis, &empty_combo, &manifest.characters))
        .transpose()?;

    Ok(ResolvedSlot {
        id: slot_id,
        role: custom.role,
        profile: custom
            .profile
            .clone()
            .or_else(|| manifest.default_profile.clone()),
        refine_profile: custom
            .refine_profile
            .clone()
            .or_else(|| manifest.default_refine_profile.clone()),
        output_rel_path,
        export_format: custom.export_format.clone(),
        max_dimension: custom.max_dimension,
        when_to_use,
        seed: custom.seed,
        visual,
        axis_values: BTreeMap::new(),
        vars,
        depends_on,
        depth: 0,
        is_anchor: false,
        selection: SelectionState::Empty,
        candidate_count: 0,
        estimated_anlas: 0,
    })
}

fn resolve_output_path(
    manifest: &StudioManifest,
    role: SlotRole,
    output_template_override: Option<&str>,
    export_format_override: Option<&ExportFormat>,
    slot_id: &str,
    combo: &BTreeMap<String, &AxisItem>,
) -> Result<String> {
    if let Some(template) = output_template_override {
        return render_template(template, combo, &manifest.characters);
    }
    let default_fmt = ExportFormat::WebpLossy { quality: 88 };
    let format = export_format_override
        .or_else(|| manifest.target.as_ref().map(|target| &target.format))
        .unwrap_or(&default_fmt);
    match role {
        SlotRole::Icon => Ok(manifest
            .target
            .as_ref()
            .and_then(|target| target.icon_path.clone())
            .unwrap_or_else(|| format!("assets/icon/image/{slot_id}.png"))),
        SlotRole::Inline => {
            let subdir = manifest
                .target
                .as_ref()
                .map(|target| target.assets_subdir.trim_end_matches('/'))
                .unwrap_or("assets/other/image");
            Ok(format!("{subdir}/{slot_id}.{}", format.extension()))
        }
        SlotRole::Reference => Ok(format!("refs/{slot_id}.png")),
    }
}

fn lookup_manifest_character_prop<'a>(
    characters: &'a [CharacterManifestSpec],
    field_expr: &str,
) -> Option<&'a str> {
    let (char_id, prop) = field_expr.split_once('.')?;
    let ch = characters.iter().find(|c| c.id == char_id.trim())?;
    match prop.trim() {
        "id" => Some(ch.id.as_str()),
        "name" => Some(ch.name.as_str()),
        "appearance" => Some(ch.appearance.as_str()),
        "gender" => ch.gender.as_deref(),
        _ => None,
    }
}

fn render_placeholders(
    template: &str,
    combo: &BTreeMap<String, &AxisItem>,
    characters: &[CharacterManifestSpec],
) -> Result<String> {
    let mut output = String::with_capacity(template.len());
    let mut rest = template;

    while let Some(start) = rest.find("{{") {
        output.push_str(&rest[..start]);
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find("}}") else {
            return Err(UibeniError::Manifest(format!(
                "unclosed template placeholder in '{template}'"
            )));
        };
        let raw_expr = after_open[..end].trim();
        let (expr, optional) = match raw_expr.strip_suffix('?') {
            Some(stripped) => (stripped.trim(), true),
            None => (raw_expr, false),
        };
        let Some((axis_name, field_name)) = expr.split_once('.') else {
            return Err(UibeniError::Manifest(format!(
                "invalid template placeholder '{{{{{raw_expr}}}}}' (expected axis.field or axis.field?)"
            )));
        };
        let Some(item) = combo.get(axis_name) else {
            if matches!(axis_name, "char" | "character") {
                if let Some(val) = lookup_manifest_character_prop(characters, field_name) {
                    output.push_str(val);
                    rest = &after_open[end + 2..];
                    continue;
                }
            }
            if optional {
                rest = &after_open[end + 2..];
                continue;
            }
            return Err(UibeniError::Manifest(format!(
                "template placeholder '{{{{{raw_expr}}}}}' references axis '{axis_name}' not bound by rule"
            )));
        };
        let value = if field_name == "id" {
            Some(item.id.as_str())
        } else {
            item.fields.get(field_name).map(String::as_str)
        };
        match value {
            Some(val) => output.push_str(val),
            None if optional => {}
            None => {
                return Err(UibeniError::Manifest(format!(
                    "axis '{axis_name}' item '{}' has no field '{field_name}'",
                    item.id
                )));
            }
        }
        rest = &after_open[end + 2..];
    }

    output.push_str(rest);
    Ok(output)
}

fn render_optional_visual_field(
    raw: Option<&str>,
    combo: &BTreeMap<String, &AxisItem>,
    characters: &[CharacterManifestSpec],
) -> Result<Option<String>> {
    let Some(tpl) = raw else {
        return Ok(None);
    };
    let rendered = render_template(tpl, combo, characters)?;
    let trimmed = rendered.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
}

fn render_visual_spec(
    vis: &UimoriVisualSpec,
    combo: &BTreeMap<String, &AxisItem>,
    characters: &[CharacterManifestSpec],
) -> Result<UimoriVisualSpec> {
    let mut aliases = Vec::with_capacity(vis.aliases.len());
    for raw in &vis.aliases {
        let rendered = render_template(raw, combo, characters)?;
        let trimmed = rendered.trim();
        if !trimmed.is_empty() && !aliases.iter().any(|a| a == trimmed) {
            aliases.push(trimmed.to_string());
        }
    }
    let mut tags = Vec::with_capacity(vis.tags.len());
    for raw in &vis.tags {
        let rendered = render_template(raw, combo, characters)?;
        let trimmed = rendered.trim();
        if !trimmed.is_empty() && !tags.iter().any(|t| t == trimmed) {
            tags.push(trimmed.to_string());
        }
    }
    Ok(UimoriVisualSpec {
        role: render_optional_visual_field(vis.role.as_deref(), combo, characters)?,
        entity_id: render_optional_visual_field(vis.entity_id.as_deref(), combo, characters)?,
        location_id: render_optional_visual_field(vis.location_id.as_deref(), combo, characters)?,
        outfit_id: render_optional_visual_field(vis.outfit_id.as_deref(), combo, characters)?,
        expression: render_optional_visual_field(vis.expression.as_deref(), combo, characters)?,
        event: render_optional_visual_field(vis.event.as_deref(), combo, characters)?,
        aliases,
        tags,
        use_mode: render_optional_visual_field(vis.use_mode.as_deref(), combo, characters)?,
        framing: vis.framing.clone(),
        alt: render_optional_visual_field(vis.alt.as_deref(), combo, characters)?,
        allowed_use: render_optional_visual_field(vis.allowed_use.as_deref(), combo, characters)?,
        set_as_portrait: vis.set_as_portrait,
        theme_asset_name: render_optional_visual_field(
            vis.theme_asset_name.as_deref(),
            combo,
            characters,
        )?,
    })
}

fn render_template(
    template: &str,
    combo: &BTreeMap<String, &AxisItem>,
    characters: &[CharacterManifestSpec],
) -> Result<String> {
    let expanded = render_placeholders(template, combo, characters)?;
    render_visible_outfit_calls(&expanded, combo)
}

fn render_visible_outfit_calls(input: &str, combo: &BTreeMap<String, &AxisItem>) -> Result<String> {
    const PREFIX: &str = "@visible_outfit(";
    if !input.contains(PREFIX) {
        return Ok(input.to_string());
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(PREFIX) {
        out.push_str(&rest[..start]);
        let after = &rest[start + PREFIX.len()..];
        let Some(end) = after.find(')') else {
            return Err(UibeniError::Manifest(format!(
                "unclosed @visible_outfit(...) in '{input}'"
            )));
        };
        let inner = after[..end].trim();
        let (axis_name, framing_hint) = match inner.split_once(',') {
            Some((a, f)) => (a.trim(), f.trim()),
            None => (inner, "upper body"),
        };
        let item = combo.get(axis_name).ok_or_else(|| {
            UibeniError::Manifest(format!(
                "@visible_outfit references axis '{axis_name}' not bound by rule"
            ))
        })?;
        out.push_str(select_visible_outfit(item, framing_hint));
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

pub(crate) fn extract_winner_refs(value: &str) -> Vec<String> {
    let mut refs = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find("@winner(") {
        let after = &rest[start + "@winner(".len()..];
        if let Some(end) = after.find(')') {
            let target = after[..end].trim();
            if !target.is_empty() {
                refs.push(target.to_string());
            }
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    refs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{parse_manifest, SelectionState};

    #[test]
    fn resolves_multi_rule_matrix_with_exception_and_anchors() {
        let yaml = r#"
version: 1
name: fujimiya-hinano
default_profile: profiles/nai-v45-ref.yaml
target:
  uifumi_bot_dir: ../works/bots/fujimiya-hinano
  assets_subdir: assets/other/image
  icon_path: assets/icon/image/main.png
  format:
    kind: webp_lossy
    quality: 88
axes:
  outfit:
    - id: Home
      fields: { tags: "homewear" }
    - id: School
      fields: { tags: "school uniform" }
    - id: Out
      fields: { tags: "coat" }
    - id: Sleep
      fields: { tags: "pajamas" }
    - id: Kitchen
      fields: { tags: "apron" }
  emotion:
    - id: default
      fields: { tags: "neutral" }
    - id: smile
      fields: { tags: "smile" }
    - id: angry
      fields: { tags: "angry" }
    - id: sad
      fields: { tags: "sad" }
    - id: flustered
      fields: { tags: "blush" }
rules:
  - name: main-emotions
    role: inline
    id_template: "Hinano_{{outfit.id}}_{{emotion.id}}"
    matrix:
      outfit:
        include: [Home, School, Out, Sleep]
      emotion: all
    vars:
      outfit_tags: "{{outfit.tags}}"
      emotion_tags: "{{emotion.tags}}"
      anchor: "@winner(Hinano_{{outfit.id}}_default)"
  - name: kitchen-single
    role: inline
    id_template: "Hinano_Kitchen_default"
    matrix:
      outfit:
        include: [Kitchen]
      emotion:
        include: [default]
    vars:
      outfit_tags: "{{outfit.tags}}"
      emotion_tags: "{{emotion.tags}}"
      anchor: "@winner(Hinano_Home_default)"
  - name: bot-icon
    role: icon
    id_template: "Hinano_Main_Icon"
    vars:
      emotion_tags: "gentle smile"
"#;

        let manifest = parse_manifest(yaml).expect("manifest parses");
        let plan = resolve_slot_plan(&manifest).expect("plan resolves");

        assert_eq!(plan.total_slots, 22);
        assert_eq!(plan.anchor_slots, 4);
        assert_eq!(plan.max_depth, 1);

        let home_default = plan
            .slots
            .iter()
            .find(|s| s.id == "Hinano_Home_default")
            .unwrap();
        assert_eq!(home_default.depth, 0);
        assert!(home_default.is_anchor);
        assert!(home_default.depends_on.is_empty());
        assert!(!home_default.vars.contains_key("anchor"));

        let home_angry = plan
            .slots
            .iter()
            .find(|s| s.id == "Hinano_Home_angry")
            .unwrap();
        assert_eq!(home_angry.depth, 1);
        assert_eq!(home_angry.depends_on, vec!["Hinano_Home_default"]);
        assert_eq!(
            home_angry.output_rel_path,
            "assets/other/image/Hinano_Home_angry.webp"
        );

        let kitchen = plan
            .slots
            .iter()
            .find(|s| s.id == "Hinano_Kitchen_default")
            .unwrap();
        assert_eq!(kitchen.depth, 1);
        assert_eq!(kitchen.depends_on, vec!["Hinano_Home_default"]);

        let icon = plan
            .slots
            .iter()
            .find(|s| s.id == "Hinano_Main_Icon")
            .unwrap();
        assert_eq!(icon.output_rel_path, "assets/icon/image/main.png");
    }

    #[test]
    fn rejects_unknown_winner_dependency() {
        let yaml = r#"
version: 1
name: ghost-check
rules:
  - id_template: "Char_angry"
    vars:
      anchor: "@winner(Ghost_slot)"
"#;
        let manifest = parse_manifest(yaml).unwrap();
        let err = resolve_slot_plan(&manifest).unwrap_err();
        assert!(matches!(
            err,
            UibeniError::UnknownDependency { ref slot, ref target }
                if slot == "Char_angry" && target == "Ghost_slot"
        ));
    }

    #[test]
    fn rejects_dependency_cycle() {
        let yaml = r#"
version: 1
name: cycle-check
rules:
  - id_template: "Slot_A"
    vars:
      anchor: "@winner(Slot_B)"
  - id_template: "Slot_B"
    vars:
      anchor: "@winner(Slot_A)"
"#;
        let manifest = parse_manifest(yaml).unwrap();
        let err = resolve_slot_plan(&manifest).unwrap_err();
        assert!(matches!(err, UibeniError::DependencyCycle(_)));
    }

    #[test]
    fn locked_selection_blocks_agent_overwrite() {
        let empty = SelectionState::Empty;
        let staged = SelectionState::Staged {
            candidate_id: "cand-1".to_string(),
        };
        let locked = SelectionState::Locked {
            candidate_id: "cand-2".to_string(),
        };

        assert!(empty.can_agent_update());
        assert!(staged.can_agent_update());
        assert!(!locked.can_agent_update());
        assert_eq!(locked.candidate_id(), Some("cand-2"));
    }

    #[test]
    fn exclude_combos_and_conditional_overrides_apply_cleanly() {
        let yaml = r#"
version: 1
name: override-test
default_profile: profiles/default.yaml
target:
  uifumi_bot_dir: ../bot
  format:
    kind: webp_lossy
    quality: 88
axes:
  outfit:
    - id: Home
      fields: { tags: "homewear" }
    - id: Sleep
      fields: { tags: "pajamas" }
  emotion:
    - id: default
      fields: { tags: "neutral" }
    - id: angry
      fields: { tags: "angry" }
rules:
  - id_template: "Char_{{outfit.id}}_{{emotion.id}}"
    matrix:
      outfit: all
      emotion: all
    exclude_combos:
      - outfit: Sleep
        emotion: angry
    vars:
      outfit_tags: "{{outfit.tags}}"
      emotion_tags: "{{emotion.tags}}"
      anchor: "@winner(Char_{{outfit.id}}_default)"
    overrides:
      - when:
          outfit: [Sleep]
          emotion: [default]
        profile: profiles/sleep.yaml
        refine_profile: profiles/sleep-refine.yaml
        export_format:
          kind: png
        max_dimension: 768
        vars:
          emotion_tags: "sleepy drowsy"
"#;
        let manifest = parse_manifest(yaml).unwrap();
        let plan = resolve_slot_plan(&manifest).unwrap();

        assert_eq!(plan.total_slots, 3);
        assert!(!plan.slots.iter().any(|s| s.id == "Char_Sleep_angry"));

        let sleep_def = plan
            .slots
            .iter()
            .find(|s| s.id == "Char_Sleep_default")
            .unwrap();
        assert_eq!(sleep_def.profile.as_deref(), Some("profiles/sleep.yaml"));
        assert_eq!(
            sleep_def.refine_profile.as_deref(),
            Some("profiles/sleep-refine.yaml")
        );
        assert_eq!(sleep_def.export_format, Some(ExportFormat::Png));
        assert_eq!(sleep_def.max_dimension, Some(768));
        assert_eq!(
            sleep_def.output_rel_path,
            "assets/other/image/Char_Sleep_default.png"
        );
        assert_eq!(
            sleep_def.vars.get("emotion_tags").map(String::as_str),
            Some("sleepy drowsy")
        );
    }

    #[test]
    fn presets_five_part_visible_outfit_optional_fields_and_freeform_slots_work_together() {
        let yaml = r#"
version: 1
name: preset-and-bespoke-test
default_profile: profiles/nai_v5_spicy.yaml
target:
  uifumi_bot_dir: ../bot
axes:
  outfit:
    - id: KnightUniform
      fields:
        head: "hair ribbon"
        outer: "white capelet"
        top: "navy tunic, gold trim"
        bottom: "pleated skirt"
        legs: "black thighhighs"
        feet: "armored boots"
  emotion:
    presets: [core6, spicy]
    exclude: [Surprised]
    items:
      - id: Default
        fields:
          tags: "calm expression, noble poise"
      - id: CustomBlush
        fields:
          framing: "full body"
          tags: "shy smile, blush"
          when_to_use: "전신 수줍음 연출"
rules:
  - name: knight-cuts
    role: inline
    id_template: "Char_{{outfit.id}}_{{emotion.id}}"
    matrix:
      outfit: [KnightUniform]
      emotion: [Default, Blush, WetCling, CustomBlush]
    vars:
      framing_tags: "{{emotion.framing}}"
      outfit_vis: "@visible_outfit(outfit, {{emotion.framing}})"
      extra_opt: "{{outfit.nonexistent?}}{{unbound_axis.foo?}}"
slots:
  - id: Duo_Campfire_Event
    role: inline
    profile: profiles/nai_v5_duo.yaml
    when_to_use: "모닥불 야영 중 두 검의 정령이 나란히 기대어 쉬는 특별 이벤트"
    vars:
      anchor_ref: "@winner(Char_KnightUniform_Default)"
      scene_prose: "Warm campfire sparks under starry night sky."
"#;
        let manifest = parse_manifest(yaml).unwrap();
        let emotion_ids: Vec<&str> = manifest.axes["emotion"]
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert!(emotion_ids.contains(&"Default"));
        assert!(emotion_ids.contains(&"AllureTease"));
        assert!(emotion_ids.contains(&"WetCling"));
        assert!(emotion_ids.contains(&"CustomBlush"));
        assert!(!emotion_ids.contains(&"Surprised"));

        let plan = resolve_slot_plan(&manifest).unwrap();
        assert_eq!(plan.total_slots, 5);
        assert_eq!(plan.anchor_slots, 1);
        assert_eq!(plan.max_depth, 1);

        let default_slot = plan
            .slots
            .iter()
            .find(|s| s.id == "Char_KnightUniform_Default")
            .unwrap();
        assert!(default_slot.is_anchor);
        assert_eq!(
            default_slot.vars.get("outfit_vis").map(String::as_str),
            Some("hair ribbon, white capelet, navy tunic, gold trim")
        );
        assert!(!default_slot.vars.contains_key("extra_opt"));
        assert_eq!(
            default_slot.when_to_use.as_deref(),
            Some("평시 기본 대화 및 자연스러운 대면")
        );

        let blush_slot = plan
            .slots
            .iter()
            .find(|s| s.id == "Char_KnightUniform_Blush")
            .unwrap();
        let blush_vis = blush_slot.vars.get("outfit_vis").unwrap();
        assert!(blush_vis.contains("hair ribbon"));
        assert!(blush_vis.contains("navy tunic"));
        assert!(!blush_vis.contains("white capelet"));
        assert!(!blush_vis.contains("pleated skirt"));
        assert!(!blush_vis.contains("armored boots"));

        let wet_slot = plan
            .slots
            .iter()
            .find(|s| s.id == "Char_KnightUniform_WetCling")
            .unwrap();
        let wet_vis = wet_slot.vars.get("outfit_vis").unwrap();
        assert!(wet_vis.contains("pleated skirt"));
        assert!(wet_vis.contains("black thighhighs"));
        assert!(!wet_vis.contains("armored boots"));

        let full_slot = plan
            .slots
            .iter()
            .find(|s| s.id == "Char_KnightUniform_CustomBlush")
            .unwrap();
        assert!(full_slot
            .vars
            .get("outfit_vis")
            .unwrap()
            .contains("armored boots"));

        let bespoke = plan
            .slots
            .iter()
            .find(|s| s.id == "Duo_Campfire_Event")
            .unwrap();
        assert_eq!(bespoke.depth, 1);
        assert_eq!(bespoke.depends_on, vec!["Char_KnightUniform_Default"]);
        assert_eq!(bespoke.profile.as_deref(), Some("profiles/nai_v5_duo.yaml"));
        assert!(bespoke
            .when_to_use
            .as_deref()
            .unwrap()
            .contains("모닥불 야영"));
    }

    #[test]
    fn resolves_per_slot_fixed_seeds_from_axes_rules_overrides_and_bespoke_slots() {
        let yaml = r#"
version: 1
name: style-lab-seeds
default_profile: profiles/nai_v5.yaml
axes:
  char:
    - id: A
      seed: 100
      fields: { tags: "char a" }
    - id: B
      fields: { tags: "char b" }
  scene:
    - id: S1
      seed: 111111
      fields: { tags: "forest" }
    - id: S2
      seed: 222222
      fields: { tags: "night city" }
    - id: S3
      fields: { tags: "classroom" }
rules:
  - name: benchmark
    id_template: "{{char.id}}_{{scene.id}}"
    matrix:
      char: all
      scene: all
    overrides:
      - when:
          char: [A]
          scene: [S2]
        seed: 999999
  - name: rule-default-seed
    id_template: "FixedRule_{{scene.id}}"
    seed: 555555
    matrix:
      scene: [S1, S3]
    overrides:
      - when:
          scene: [S3]
        seed: 777777
slots:
  - id: Bespoke_Hero
    seed: 424242
  - id: Bespoke_Random
"#;
        let manifest = parse_manifest(yaml).expect("manifest parses");
        let plan = resolve_slot_plan(&manifest).expect("plan resolves");
        let seed_of = |id: &str| {
            plan.slots
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("missing slot {id}"))
                .seed
        };

        // Later axis (`scene`) overrides earlier axis (`char`).
        assert_eq!(seed_of("A_S1"), Some(111111));
        assert_eq!(seed_of("B_S1"), Some(111111));
        // Override beats axis seed.
        assert_eq!(seed_of("A_S2"), Some(999999));
        assert_eq!(seed_of("B_S2"), Some(222222));
        // Earlier axis (`char`) seed applies when later axis (`scene`) has no seed.
        assert_eq!(seed_of("A_S3"), Some(100));
        assert_eq!(seed_of("B_S3"), None);
        // Rule-level seed beats axis seed; rule override beats rule-level seed.
        assert_eq!(seed_of("FixedRule_S1"), Some(555555));
        assert_eq!(seed_of("FixedRule_S3"), Some(777777));
        // Bespoke slots carry optional fixed seed.
        assert_eq!(seed_of("Bespoke_Hero"), Some(424242));
        assert_eq!(seed_of("Bespoke_Random"), None);
    }

    #[test]
    fn rejects_case_insensitive_slot_id_and_duplicate_output_path_collisions() {
        let case_collision_yaml = r#"
version: 1
name: case-collision
slots:
  - id: Hero_Default
  - id: hero_default
"#;
        let case_manifest = parse_manifest(case_collision_yaml).unwrap();
        let case_err = resolve_slot_plan(&case_manifest).unwrap_err().to_string();
        assert!(
            case_err.to_ascii_lowercase().contains("case-insensitive"),
            "err={case_err}"
        );

        let dup_output_yaml = r#"
version: 1
name: dup-output
slots:
  - id: Hero_A
    role: inline
    output_path: assets/other/image/shared.webp
  - id: Hero_B
    role: inline
    output_path: assets/other/image/SHARED.webp
"#;
        let dup_manifest = parse_manifest(dup_output_yaml).unwrap();
        let dup_err = resolve_slot_plan(&dup_manifest).unwrap_err().to_string();
        assert!(
            dup_err.contains("duplicate output_rel_path"),
            "err={dup_err}"
        );

        let dup_icon_yaml = r#"
version: 1
name: dup-icon
target:
  uifumi_bot_dir: ../bot
  icon_path: assets/icon/image/main.png
slots:
  - id: Icon_One
    role: icon
  - id: Icon_Two
    role: icon
"#;
        let icon_manifest = parse_manifest(dup_icon_yaml).unwrap();
        let icon_err = resolve_slot_plan(&icon_manifest).unwrap_err().to_string();
        assert!(
            icon_err.contains("duplicate output_rel_path"),
            "err={icon_err}"
        );
    }
}
