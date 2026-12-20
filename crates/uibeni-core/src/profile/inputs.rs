use super::{
    resolve_comfyui_spec_with_workflow, resolve_novelai_spec, resolve_slot_profile_path,
    ImageBindingRef, RenderProfile, ResolvedComfyUiSpec, ResolvedComfyValue, ResolvedNovelAiSpec,
};
use crate::{
    cache::WorkspaceCacheEntry,
    comfyui::sha256_hex,
    error::{Result, UibeniError},
    manifest::{SelectionState, StudioManifest},
    planner::{refresh_slot_graph, ResolvedSlot, SlotPlanSummary},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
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
    let spec = match profile {
        RenderProfile::Novelai(nai) => {
            let mut spec = resolve_novelai_spec(nai, slot)?;
            if let Some(ref params) = slot.params {
                super::apply_novelai_params_override(&mut spec, params)?;
            }
            NativeSpec::Novelai(Box::new(spec))
        }
        RenderProfile::Comfyui(comfy) => {
            let workflow = entry.get_or_load_comfy_workflow(ws, &comfy.workflow)?;
            NativeSpec::Comfyui(resolve_comfyui_spec_with_workflow(comfy, slot, workflow)?)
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
) -> Result<()> {
    if slot.profile.is_some() || manifest.default_profile.is_some() {
        let path = resolve_slot_profile_path(manifest, slot, None)?;
        let profile = entry.get_or_load_profile(ws, &path)?;
        compile_slot(ws, entry, &profile, slot)?;
        slot.profile = Some(path);
    }
    Ok(())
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
        let mut pending: Vec<_> = compiled.iter().map(|&idx| (idx, false)).collect();
        while let Some((idx, needs_profile)) = pending.pop() {
            if needs_profile {
                compile_primary(ws, manifest, &mut slots[idx], entry)?;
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
    let mut slots = plan.slots.clone();
    for slot in &mut slots {
        compile_primary(ws, manifest, slot, entry)?;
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
