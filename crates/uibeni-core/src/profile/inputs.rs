use super::{
    resolve_comfyui_spec_with_workflow, resolve_novelai_spec, resolve_slot_profile_path,
    ImageBindingRef, RenderProfile, ResolvedComfyUiSpec, ResolvedComfyValue, ResolvedNovelAiSpec,
};
use crate::{
    cache::WorkspaceCacheEntry,
    comfyui::sha256_hex,
    error::{Result, UibeniError},
    manifest::{validate_identifier, SelectionState, StudioManifest},
    planner::{extract_winner_refs, refresh_slot_graph, ResolvedSlot, SlotPlanSummary},
    store::JobParamsOverride,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

fn static_image_hash(ws: &Path, rel: &str) -> Result<String> {
    let bytes = fs::read(ws.join(rel)).map_err(|err| {
        UibeniError::Binding(format!("failed to read static image '{rel}': {err}"))
    })?;
    Ok(sha256_hex(&bytes))
}

fn hash_inputs<'a>(
    spec: &impl Serialize,
    sources: impl Iterator<Item = &'a ImageBindingRef>,
    mut image_sha256: impl FnMut(&str) -> Result<String>,
) -> Result<String> {
    let mut hashes = BTreeMap::new();
    for source in sources {
        if let ImageBindingRef::ImageFile(rel) = source {
            if !hashes.contains_key(rel) {
                hashes.insert(rel, image_sha256(rel)?);
            }
        }
    }
    // serde_json's map order can differ between the standalone CLI and the Tauri build.
    let mut payload = serde_json::to_value((spec, hashes))?;
    payload.sort_all_objects();
    Ok(sha256_hex(&serde_json::to_vec(&payload)?))
}

impl ResolvedNovelAiSpec {
    fn image_sources(&self) -> impl Iterator<Item = &ImageBindingRef> {
        self.references
            .iter()
            .map(|r| &r.source)
            .chain(self.img2img.iter().map(|i| &i.source))
    }

    pub fn input_hash(&self, ws: &Path) -> Result<String> {
        self.input_hash_with(|rel| static_image_hash(ws, rel))
    }

    pub fn input_hash_with(
        &self,
        image_sha256: impl FnMut(&str) -> Result<String>,
    ) -> Result<String> {
        hash_inputs(self, self.image_sources(), image_sha256)
    }
}

impl ResolvedComfyUiSpec {
    fn image_sources(&self) -> impl Iterator<Item = &ImageBindingRef> {
        self.bindings.iter().filter_map(|b| match &b.value {
            ResolvedComfyValue::Image(source) => Some(source),
            _ => None,
        })
    }

    pub fn input_hash(&self, ws: &Path) -> Result<String> {
        self.input_hash_with(|rel| static_image_hash(ws, rel))
    }

    pub fn input_hash_with(
        &self,
        image_sha256: impl FnMut(&str) -> Result<String>,
    ) -> Result<String> {
        hash_inputs(self, self.image_sources(), image_sha256)
    }
}

pub(crate) enum NativeSpec {
    Novelai(Box<ResolvedNovelAiSpec>),
    Comfyui(ResolvedComfyUiSpec),
}

impl NativeSpec {
    pub(crate) fn image_sources(&self) -> Vec<&ImageBindingRef> {
        match self {
            Self::Novelai(nai) => nai.image_sources().collect(),
            Self::Comfyui(comfy) => comfy.image_sources().collect(),
        }
    }

    pub(crate) fn input_hash(&self, ws: &Path) -> Result<String> {
        match self {
            Self::Novelai(nai) => nai.input_hash(ws),
            Self::Comfyui(comfy) => comfy.input_hash(ws),
        }
    }
}

pub(crate) fn compile_slot(
    ws: &Path,
    entry: &mut WorkspaceCacheEntry,
    profile: &RenderProfile,
    slot: &mut ResolvedSlot,
) -> Result<NativeSpec> {
    compile_slot_with_override(ws, entry, profile, slot, None)
}

pub(crate) fn compile_slot_with_override(
    ws: &Path,
    entry: &mut WorkspaceCacheEntry,
    profile: &RenderProfile,
    slot: &mut ResolvedSlot,
    job_override: Option<&JobParamsOverride>,
) -> Result<NativeSpec> {
    let mut effective = slot.params.clone().unwrap_or_default();
    if let Some(ov) = job_override {
        effective.merge_from(ov);
    }
    let effective = (!effective.is_empty()).then_some(effective);

    if let Some(ref ov) = effective {
        if !ov.vars.is_empty() {
            for (k, v) in &ov.vars {
                let mut cleaned = v.clone();
                let self_token = format!("@winner({})", slot.id);
                if cleaned.contains(&self_token) {
                    cleaned = cleaned.replace(&self_token, "").trim().to_string();
                }
                if cleaned.is_empty() {
                    slot.vars.remove(k);
                } else {
                    slot.vars.insert(k.clone(), cleaned);
                }
            }
            slot.depends_on.clear();
            for val in slot.vars.values() {
                for target_id in extract_winner_refs(val) {
                    if target_id != slot.id {
                        validate_identifier(&target_id)?;
                        slot.depends_on.push(target_id);
                    }
                }
            }
        }
    }

    let spec = match profile {
        RenderProfile::Novelai(nai) => {
            let mut spec = resolve_novelai_spec(nai, slot)?;
            if let Some(ref ov) = effective {
                super::apply_novelai_params_override(&mut spec, ov)?;
            }
            NativeSpec::Novelai(Box::new(spec))
        }
        RenderProfile::Comfyui(comfy) => {
            let workflow = entry.get_or_load_comfy_workflow(ws, &comfy.workflow)?;
            let mut resolved =
                if let Some(ov) = effective.as_ref().filter(|o| !o.bindings.is_empty()) {
                    let mut patched = comfy.clone();
                    for (target, raw_val) in &ov.bindings {
                        super::parse_comfy_binding_path(target)?;
                        if raw_val.is_null() {
                            patched.bindings.remove(target);
                        } else {
                            let binding: super::ComfyBindingValue =
                                serde_json::from_value(raw_val.clone()).map_err(|err| {
                                    UibeniError::Binding(format!(
                                        "invalid ComfyUI binding override '{target}': {err}"
                                    ))
                                })?;
                            patched.bindings.insert(target.clone(), binding);
                        }
                    }
                    resolve_comfyui_spec_with_workflow(&patched, slot, workflow)?
                } else {
                    resolve_comfyui_spec_with_workflow(comfy, slot, workflow)?
                };
            resolved.params_override = effective.map(Box::new);
            NativeSpec::Comfyui(resolved)
        }
    };
    slot.estimated_anlas = match &spec {
        NativeSpec::Novelai(nai) => nai.estimated_anlas,
        NativeSpec::Comfyui(_) => 0,
    };
    for source in spec.image_sources() {
        if let ImageBindingRef::WinnerSlot(target) = source {
            slot.depends_on.push(target.clone());
        }
    }
    slot.depends_on.sort_unstable();
    slot.depends_on.dedup();
    Ok(spec)
}

fn compile_primary(
    ws: &Path,
    manifest: &StudioManifest,
    slot: &mut ResolvedSlot,
    entry: &mut WorkspaceCacheEntry,
    profiles: &mut BTreeMap<String, RenderProfile>,
) -> Result<Option<NativeSpec>> {
    if slot.profile.is_some() || manifest.default_profile.is_some() {
        let path = resolve_slot_profile_path(manifest, slot, None)?;
        // Revalidate each profile's dependencies once per graph walk. The next
        // snapshot will consult the workspace cache again, including imports.
        let profile = match profiles.entry(path.clone()) {
            std::collections::btree_map::Entry::Occupied(p) => p.into_mut(),
            std::collections::btree_map::Entry::Vacant(p) => {
                p.insert(entry.get_or_load_profile(ws, &path)?)
            }
        };
        let spec = compile_slot(ws, entry, profile, slot)?;
        slot.profile = Some(path);
        return Ok(Some(spec));
    }
    Ok(None)
}

// Review can run while a profile is being edited. Resolve only the requested
// slots and keep the manifest dependencies for a slot that fails to compile.
pub(crate) fn resolve_review_inputs<'a>(
    ws: &Path,
    manifest: &StudioManifest,
    plan: &mut SlotPlanSummary,
    slot_ids: impl IntoIterator<Item = &'a String>,
) -> BTreeMap<String, PathBuf> {
    let selected: BTreeSet<_> = slot_ids.into_iter().collect();
    if selected.is_empty() {
        return BTreeMap::new();
    }
    let mut cache = WorkspaceCacheEntry::default();
    let mut profiles = BTreeMap::new();
    let mut static_refs = BTreeMap::new();
    for slot in &mut plan.slots {
        if !selected.contains(&slot.id)
            || (slot.profile.is_none() && manifest.default_profile.is_none())
        {
            continue;
        }
        let mut compiled = slot.clone();
        let image = match compile_primary(ws, manifest, &mut compiled, &mut cache, &mut profiles) {
            Ok(Some(spec)) => {
                slot.depends_on = compiled.depends_on;
                spec.image_sources().into_iter().find_map(|source| {
                    let ImageBindingRef::ImageFile(rel) = source else {
                        return None;
                    };
                    let path = ws.join(rel);
                    path.is_file().then_some(path)
                })
            }
            Ok(None) => None,
            Err(_) => resolve_slot_profile_path(manifest, slot, None)
                .ok()
                .and_then(|path| profiles.get(&path))
                .and_then(|profile| super::first_profile_static_ref_image(ws, profile, slot)),
        };
        if let Some(image) = image {
            static_refs.insert(slot.id.clone(), image);
        }
    }
    static_refs
}

// A filtered plan must still catch cycles through unrequested ancestors.
pub(crate) fn finish_selected_graph(
    ws: &Path,
    manifest: &StudioManifest,
    slots: &mut [ResolvedSlot],
    entry: &mut WorkspaceCacheEntry,
    compiled: &[usize],
) -> Result<()> {
    if compiled.len() < slots.len() {
        let by_id: BTreeMap<_, _> = slots
            .iter()
            .enumerate()
            .map(|(idx, slot)| (slot.id.clone(), idx))
            .collect();
        let mut seen: BTreeSet<_> = compiled.iter().copied().collect();
        let mut profiles = BTreeMap::new();
        let mut pending: Vec<_> = compiled.iter().map(|&idx| (idx, false)).collect();
        while let Some((idx, needs_profile)) = pending.pop() {
            if needs_profile {
                compile_primary(ws, manifest, &mut slots[idx], entry, &mut profiles)?;
            }
            for target in &slots[idx].depends_on {
                if let Some(&parent) = by_id.get(target) {
                    if seen.insert(parent) {
                        pending.push((parent, true));
                    }
                }
            }
        }
    }
    refresh_slot_graph(slots)
}

pub fn resolve_profile_graph(
    ws: &Path,
    manifest: &StudioManifest,
    plan: &mut SlotPlanSummary,
    entry: &mut WorkspaceCacheEntry,
) -> Result<()> {
    resolve_profile_graph_with(ws, manifest, plan, entry, |_, _| {})
}

pub(crate) fn resolve_profile_graph_with(
    ws: &Path,
    manifest: &StudioManifest,
    plan: &mut SlotPlanSummary,
    entry: &mut WorkspaceCacheEntry,
    mut visit: impl FnMut(&ResolvedSlot, &NativeSpec),
) -> Result<()> {
    let mut slots = plan.slots.clone();
    let mut profiles = BTreeMap::new();
    for slot in &mut slots {
        if let Some(spec) = compile_primary(ws, manifest, slot, entry, &mut profiles)? {
            visit(slot, &spec);
        }
    }
    refresh_slot_graph(&mut slots)?;
    plan.anchor_slots = slots.iter().filter(|slot| slot.is_anchor).count();
    plan.max_depth = slots.iter().map(|slot| slot.depth).max().unwrap_or(0);
    plan.estimated_anlas_total = slots
        .iter()
        .filter(|slot| matches!(slot.selection, SelectionState::Empty))
        .fold(0u32, |sum, slot| sum.saturating_add(slot.estimated_anlas));
    plan.slots = slots;
    Ok(())
}
