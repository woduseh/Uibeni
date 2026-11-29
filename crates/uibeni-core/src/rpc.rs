use crate::{
    config::RuntimeConfig,
    error::Result,
    init_workspace_with_options,
    service::{
        gc_workspace, handle_batch, handle_danbooru, handle_env, handle_export, handle_plan,
        handle_review, handle_studio_snapshot, BatchRequest, DanbooruRequest, EnvRequest,
        ExportRequest, PlanRequest, ReviewRequest, WorkerLauncher,
    },
    store::{AtelierStore, CropRect},
    worker::ensure_worker_spawned,
    InitPreset,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum RpcRequest {
    Ping,
    LoadPlan {
        workspace_dir: String,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        slot_filter: Option<String>,
        #[serde(default)]
        preflight: bool,
    },
    LoadStudioSnapshot {
        workspace_dir: String,
    },
    Env(EnvRequest),
    Batch(BatchRequest),
    Review(Box<ReviewRequest>),
    Export(ExportRequest),
    Danbooru(DanbooruRequest),
    StagePick {
        workspace_dir: String,
        slot_id: String,
        candidate_id: String,
    },
    LockPick {
        workspace_dir: String,
        slot_id: String,
        candidate_id: String,
    },
    LockAllStaged {
        workspace_dir: String,
    },
    UnlockSlot {
        workspace_dir: String,
        slot_id: String,
    },
    SetCrop {
        workspace_dir: String,
        slot_id: String,
        crop: Option<CropRect>,
    },
    SetCropBatch {
        workspace_dir: String,
        slot_ids: Vec<String>,
        crop: Option<CropRect>,
    },
    Gc {
        workspace_dir: String,
        #[serde(default)]
        dry_run: bool,
    },
    InitWorkspace {
        dir: String,
        name: String,
        #[serde(default)]
        target_bot_dir: Option<String>,
        #[serde(default)]
        preset: Option<String>,
    },
}

impl RpcRequest {
    pub fn workspace_dir(&self) -> Option<&str> {
        match self {
            Self::LoadPlan { workspace_dir, .. }
            | Self::LoadStudioSnapshot { workspace_dir }
            | Self::StagePick { workspace_dir, .. }
            | Self::LockPick { workspace_dir, .. }
            | Self::LockAllStaged { workspace_dir }
            | Self::UnlockSlot { workspace_dir, .. }
            | Self::SetCrop { workspace_dir, .. }
            | Self::SetCropBatch { workspace_dir, .. }
            | Self::Gc { workspace_dir, .. } => Some(workspace_dir.as_str()),
            Self::InitWorkspace { dir, .. } => Some(dir.as_str()),
            Self::Batch(req) => Some(req.workspace_dir.as_str()),
            Self::Review(req) => Some(req.workspace_dir.as_str()),
            Self::Export(req) => Some(req.workspace_dir.as_str()),
            Self::Ping | Self::Env(_) | Self::Danbooru(_) => None,
        }
    }
}

pub fn dispatch_rpc(request: RpcRequest) -> Result<Value> {
    match request {
        RpcRequest::Ping => Ok(json!({
            "service": "uibeni",
            "version": env!("CARGO_PKG_VERSION"),
            "status": "ok"
        })),
        RpcRequest::LoadPlan {
            workspace_dir,
            profile,
            slot_filter,
            preflight,
        } => {
            let plan = handle_plan(&PlanRequest {
                workspace_dir,
                profile,
                slot_filter,
                preflight,
            })?;
            Ok(serde_json::to_value(plan)?)
        }
        RpcRequest::LoadStudioSnapshot { workspace_dir } => {
            let snapshot = handle_studio_snapshot(Path::new(&workspace_dir))?;
            Ok(serde_json::to_value(snapshot)?)
        }
        RpcRequest::Env(req) => {
            let runtime = RuntimeConfig::load()?;
            handle_env(&req, &runtime)
        }
        RpcRequest::Batch(req) => {
            let runtime = RuntimeConfig::load()?;
            handle_batch(&req, &runtime, &WorkerLauncher::SpawnDetached)
        }
        RpcRequest::Review(req) => {
            let runtime = RuntimeConfig::load()?;
            handle_review(&req, &runtime, &WorkerLauncher::SpawnDetached)
        }
        RpcRequest::Export(req) => Ok(serde_json::to_value(handle_export(&req)?)?),
        RpcRequest::Danbooru(req) => handle_danbooru(&req),
        RpcRequest::StagePick {
            workspace_dir,
            slot_id,
            candidate_id,
        } => {
            let ws = Path::new(&workspace_dir);
            let mut store = AtelierStore::open(ws)?;
            let (selection, promoted) = store.stage_pick(&slot_id, &candidate_id)?;
            let worker_started = if promoted > 0 && !store.is_paused()? {
                ensure_worker_spawned(ws).unwrap_or(false)
            } else {
                false
            };
            Ok(json!({
                "selection": selection,
                "promoted_waiting_jobs": promoted,
                "worker_started": worker_started,
            }))
        }
        RpcRequest::LockPick {
            workspace_dir,
            slot_id,
            candidate_id,
        } => {
            let ws = Path::new(&workspace_dir);
            let mut store = AtelierStore::open(ws)?;
            let (selection, promoted) = store.lock_pick(&slot_id, &candidate_id)?;
            let worker_started = if promoted > 0 && !store.is_paused()? {
                ensure_worker_spawned(ws).unwrap_or(false)
            } else {
                false
            };
            Ok(json!({
                "selection": selection,
                "promoted_waiting_jobs": promoted,
                "worker_started": worker_started,
            }))
        }
        RpcRequest::LockAllStaged { workspace_dir } => {
            let ws = Path::new(&workspace_dir);
            let mut store = AtelierStore::open(ws)?;
            let (selections, promoted) = store.lock_all_staged()?;
            let worker_started = if promoted > 0 && !store.is_paused()? {
                ensure_worker_spawned(ws).unwrap_or(false)
            } else {
                false
            };
            Ok(json!({
                "locked_count": selections.len(),
                "selections": selections,
                "promoted_waiting_jobs": promoted,
                "worker_started": worker_started,
            }))
        }
        RpcRequest::UnlockSlot {
            workspace_dir,
            slot_id,
        } => {
            let mut store = AtelierStore::open(Path::new(&workspace_dir))?;
            let selection = store.unlock_slot(&slot_id)?;
            Ok(json!({ "selection": selection }))
        }
        RpcRequest::SetCrop {
            workspace_dir,
            slot_id,
            crop,
        } => {
            let mut store = AtelierStore::open(Path::new(&workspace_dir))?;
            let selection = store.set_slot_crop(&slot_id, crop, false)?;
            Ok(json!({ "selection": selection }))
        }
        RpcRequest::SetCropBatch {
            workspace_dir,
            slot_ids,
            crop,
        } => {
            let mut store = AtelierStore::open(Path::new(&workspace_dir))?;
            let mut updated = Vec::with_capacity(slot_ids.len());
            for sid in &slot_ids {
                updated.push(store.set_slot_crop(sid, crop.clone(), false)?);
            }
            Ok(json!({ "updated_count": updated.len(), "selections": updated }))
        }
        RpcRequest::Gc {
            workspace_dir,
            dry_run,
        } => {
            let report = gc_workspace(Path::new(&workspace_dir), dry_run)?;
            Ok(serde_json::to_value(report)?)
        }
        RpcRequest::InitWorkspace {
            dir,
            name,
            target_bot_dir,
            preset,
        } => {
            let parsed_preset = InitPreset::parse(preset.as_deref().unwrap_or("hybrid"))?;
            let manifest_path = init_workspace_with_options(
                Path::new(&dir),
                &name,
                target_bot_dir.as_deref(),
                parsed_preset,
            )?;
            Ok(json!({
                "workspace_dir": dir,
                "manifest_path": manifest_path.to_string_lossy().to_string(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        comfyui::sha256_hex,
        init_workspace,
        store::{now_epoch_ms, CandidateRecord},
        write_atomic,
    };
    use tempfile::tempdir;

    #[test]
    fn studio_snapshot_and_selection_crop_rpc_roundtrip() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "StudioRpcTest").unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();

        let initial = dispatch_rpc(RpcRequest::LoadStudioSnapshot {
            workspace_dir: ws_str.clone(),
        })
        .unwrap();
        assert_eq!(initial["total_slots"], json!(9));
        assert_eq!(initial["empty_slots"], json!(9));
        assert!(!dir.path().join(".uibeni").exists());

        let store = AtelierStore::open(dir.path()).unwrap();
        let rel = "candidates/Char_Home_default/cand_a.png";
        write_atomic(&store.runtime_dir().join(rel), b"png-placeholder").unwrap();
        store
            .insert_candidate_standalone(&CandidateRecord {
                id: "cand_a".into(),
                slot_id: "Char_Home_default".into(),
                job_id: None,
                backend: "novelai".into(),
                profile_path: "profiles/nai-v45-ref.yaml".into(),
                file_rel_path: rel.into(),
                sha256: sha256_hex(b"png-placeholder"),
                width: 832,
                height: 1216,
                seed: 7,
                rejected: false,
                meta: json!({}),
                created_at: now_epoch_ms(),
            })
            .unwrap();
        drop(store);

        dispatch_rpc(RpcRequest::StagePick {
            workspace_dir: ws_str.clone(),
            slot_id: "Char_Home_default".into(),
            candidate_id: "cand_a".into(),
        })
        .unwrap();

        dispatch_rpc(RpcRequest::LockPick {
            workspace_dir: ws_str.clone(),
            slot_id: "Char_Home_default".into(),
            candidate_id: "cand_a".into(),
        })
        .unwrap();

        dispatch_rpc(RpcRequest::SetCrop {
            workspace_dir: ws_str.clone(),
            slot_id: "Char_Home_default".into(),
            crop: Some(CropRect {
                x: 0.1,
                y: 0.05,
                w: 0.8,
                h: 0.8,
            }),
        })
        .unwrap();

        let snap = dispatch_rpc(RpcRequest::LoadStudioSnapshot {
            workspace_dir: ws_str.clone(),
        })
        .unwrap();
        assert_eq!(snap["locked_slots"], json!(1));
        let slots = snap["slots"].as_array().unwrap();
        let smile = slots
            .iter()
            .find(|s| s["id"] == "Char_Home_smile")
            .unwrap();
        assert_eq!(smile["ref_label"], json!("Char_Home_default"));
        assert!(smile["ref_image_path"].as_str().unwrap().ends_with("cand_a.png"));

        dispatch_rpc(RpcRequest::UnlockSlot {
            workspace_dir: ws_str.clone(),
            slot_id: "Char_Home_default".into(),
        })
        .unwrap();
        let store = AtelierStore::open(dir.path()).unwrap();
        assert!(matches!(
            store.get_selection("Char_Home_default").unwrap().state,
            crate::manifest::SelectionState::Staged { .. }
        ));
        drop(store);

        let lock_all = dispatch_rpc(RpcRequest::LockAllStaged {
            workspace_dir: ws_str,
        })
        .unwrap();
        assert_eq!(lock_all["locked_count"], json!(1));
        let store = AtelierStore::open(dir.path()).unwrap();
        assert!(matches!(
            store.get_selection("Char_Home_default").unwrap().state,
            crate::manifest::SelectionState::Locked { .. }
        ));
    }
}
