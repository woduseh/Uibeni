use crate::{
    config::{default_config_path, RuntimeConfig},
    error::Result,
    manifest::{load_manifest, StudioManifest, MANIFEST_FILENAME},
    planner::{resolve_slot_plan, SlotPlanSummary},
    profile::{load_comfy_workflow, load_profile_with_deps, RenderProfile},
    store::AtelierStore,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, UNIX_EPOCH},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileStamp {
    pub modified_ns: u128,
    pub len: u64,
}

pub fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some(FileStamp {
        modified_ns,
        len: meta.len(),
    })
}

type CachedProfileEntry = (Vec<(PathBuf, Option<FileStamp>)>, RenderProfile);

#[derive(Default)]
pub struct WorkspaceCacheEntry {
    manifest_plan: Option<(Option<FileStamp>, StudioManifest, SlotPlanSummary)>,
    profiles: HashMap<String, CachedProfileEntry>,
    comfy_workflows: HashMap<String, (Option<FileStamp>, BTreeMap<String, Value>)>,
    ro_store: Option<AtelierStore>,
}

impl WorkspaceCacheEntry {
    pub fn get_or_load_manifest_and_plan(
        &mut self,
        workspace_dir: &Path,
    ) -> Result<(&StudioManifest, &SlotPlanSummary)> {
        let stamp = file_stamp(&workspace_dir.join(MANIFEST_FILENAME));
        let stale = match &self.manifest_plan {
            Some((prev, _, _)) => *prev != stamp,
            None => true,
        };
        if stale {
            let manifest = load_manifest(workspace_dir)?;
            let plan = resolve_slot_plan(&manifest)?;
            self.manifest_plan = Some((stamp, manifest, plan));
        }
        let (_, manifest, plan) = self.manifest_plan.as_ref().expect("populated");
        Ok((manifest, plan))
    }

    pub fn get_or_load_plan(&mut self, workspace_dir: &Path) -> Result<&SlotPlanSummary> {
        let (_, plan) = self.get_or_load_manifest_and_plan(workspace_dir)?;
        Ok(plan)
    }

    pub fn get_or_load_profile(
        &mut self,
        workspace_dir: &Path,
        profile_path: &str,
    ) -> Result<RenderProfile> {
        if let Some((dep_stamps, profile)) = self.profiles.get(profile_path) {
            let fresh = dep_stamps
                .iter()
                .all(|(path, prev)| file_stamp(path) == *prev);
            if fresh {
                return Ok(profile.clone());
            }
        }
        let (loaded, deps) = load_profile_with_deps(workspace_dir, profile_path)?;
        let dep_stamps: Vec<(PathBuf, Option<FileStamp>)> = deps
            .into_iter()
            .map(|p| {
                let st = file_stamp(&p);
                (p, st)
            })
            .collect();
        self.profiles
            .insert(profile_path.to_string(), (dep_stamps, loaded.clone()));
        Ok(loaded)
    }

    pub fn get_or_load_comfy_workflow(
        &mut self,
        workspace_dir: &Path,
        workflow_path: &str,
    ) -> Result<BTreeMap<String, Value>> {
        let full = workspace_dir.join(workflow_path);
        let stamp = file_stamp(&full);
        if let Some((cached_stamp, workflow)) = self.comfy_workflows.get(workflow_path) {
            if *cached_stamp == stamp {
                return Ok(workflow.clone());
            }
        }
        let loaded = load_comfy_workflow(workspace_dir, workflow_path)?;
        self.comfy_workflows
            .insert(workflow_path.to_string(), (stamp, loaded.clone()));
        Ok(loaded)
    }

    pub fn get_or_open_ro_store(&mut self, workspace_dir: &Path) -> Result<Option<&AtelierStore>> {
        if !crate::store::queue_db_path(workspace_dir).is_file() {
            self.ro_store = None;
            return Ok(None);
        }
        if let Some(ref existing) = self.ro_store {
            if existing.studio_rev().is_err() {
                self.ro_store = None;
            }
        }
        if self.ro_store.is_none() {
            self.ro_store = AtelierStore::open_read_only(workspace_dir)?;
        }
        Ok(self.ro_store.as_ref())
    }

    pub fn drop_ro_store(&mut self) {
        self.ro_store = None;
    }
}

#[derive(Default)]
pub struct AtelierCache {
    workspaces: HashMap<PathBuf, WorkspaceCacheEntry>,
}

impl AtelierCache {
    pub fn entry_mut(&mut self, workspace_dir: &Path) -> &mut WorkspaceCacheEntry {
        let key = fs::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());
        self.workspaces.entry(key).or_default()
    }

    pub fn clear_workspace(&mut self, workspace_dir: &Path) {
        let key = fs::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());
        self.workspaces.remove(&key);
    }
}

pub struct RuntimeConfigCache {
    cached: Option<(Option<FileStamp>, Instant, RuntimeConfig)>,
    ttl: Duration,
}

impl Default for RuntimeConfigCache {
    fn default() -> Self {
        Self {
            cached: None,
            ttl: Duration::from_secs(30),
        }
    }
}

impl RuntimeConfigCache {
    pub fn load(&mut self) -> Result<RuntimeConfig> {
        let cfg_stamp = file_stamp(&default_config_path());
        if let Some((prev_stamp, loaded_at, ref cfg)) = self.cached {
            if prev_stamp == cfg_stamp && loaded_at.elapsed() < self.ttl {
                return Ok(cfg.clone());
            }
        }
        let loaded = RuntimeConfig::load()?;
        self.cached = Some((cfg_stamp, Instant::now(), loaded.clone()));
        Ok(loaded)
    }
}
