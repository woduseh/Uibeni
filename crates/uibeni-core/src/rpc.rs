use crate::{
    config::RuntimeConfig,
    error::Result,
    init_workspace_with_options,
    service::{
        gc_workspace, handle_batch, handle_danbooru, handle_env, handle_explain_plan,
        handle_export, handle_list_rejected, handle_plan, handle_review, handle_studio_snapshot,
        resolve_candidate_id_or_badge, resolve_rejected_id_or_badge, BatchRequest, DanbooruRequest,
        EnvRequest, ExplainPlanRequest, ExportRequest, PlanRequest, ReviewRequest, WorkerLauncher,
    },
    store::{AtelierStore, CropRect},
    worker::ensure_worker_spawned,
    InitPreset,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

fn default_lint_tags_true() -> bool {
    true
}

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
        #[serde(default)]
        refresh_cache: bool,
    },
    ExplainPlan {
        workspace_dir: String,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        slot_ids: Option<Vec<String>>,
        #[serde(default)]
        slot_filter: Option<String>,
        #[serde(default = "default_lint_tags_true")]
        lint_tags: bool,
    },
    LoadStudioSnapshot {
        workspace_dir: String,
    },
    Env(EnvRequest),
    Batch(Box<BatchRequest>),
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
    RejectCandidate {
        workspace_dir: String,
        slot_id: String,
        candidate_id: String,
    },
    UnrejectCandidate {
        workspace_dir: String,
        slot_id: String,
        candidate_id: String,
    },
    ListRejected {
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
        #[serde(default)]
        from_image: Option<String>,
    },
}

impl RpcRequest {
    pub fn workspace_dir(&self) -> Option<&str> {
        match self {
            Self::LoadPlan { workspace_dir, .. }
            | Self::ExplainPlan { workspace_dir, .. }
            | Self::LoadStudioSnapshot { workspace_dir }
            | Self::StagePick { workspace_dir, .. }
            | Self::LockPick { workspace_dir, .. }
            | Self::LockAllStaged { workspace_dir }
            | Self::UnlockSlot { workspace_dir, .. }
            | Self::RejectCandidate { workspace_dir, .. }
            | Self::UnrejectCandidate { workspace_dir, .. }
            | Self::ListRejected { workspace_dir, .. }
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
            refresh_cache,
        } => {
            let plan = handle_plan(&PlanRequest {
                workspace_dir,
                profile,
                slot_ids: None,
                slot_filter,
                preflight,
                refresh_cache,
            })?;
            Ok(serde_json::to_value(plan)?)
        }
        RpcRequest::ExplainPlan {
            workspace_dir,
            profile,
            slot_ids,
            slot_filter,
            lint_tags,
        } => {
            let report = handle_explain_plan(&ExplainPlanRequest {
                workspace_dir,
                profile,
                slot_ids,
                slot_filter,
                lint_tags,
            })?;
            Ok(serde_json::to_value(report)?)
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
            let prev_studio_rev = store.studio_rev()?;
            let (selection, promoted) = store.stage_pick(&slot_id, &candidate_id)?;
            let studio_rev = store.studio_rev()?;
            let worker_started = if promoted > 0 && !store.is_paused()? {
                ensure_worker_spawned(ws).unwrap_or(false)
            } else {
                false
            };
            Ok(json!({
                "selection": selection,
                "promoted_waiting_jobs": promoted,
                "worker_started": worker_started,
                "prev_studio_rev": prev_studio_rev,
                "studio_rev": studio_rev,
            }))
        }
        RpcRequest::LockPick {
            workspace_dir,
            slot_id,
            candidate_id,
        } => {
            let ws = Path::new(&workspace_dir);
            let mut store = AtelierStore::open(ws)?;
            let prev_studio_rev = store.studio_rev()?;
            let (selection, promoted) = store.lock_pick(&slot_id, &candidate_id)?;
            let studio_rev = store.studio_rev()?;
            let worker_started = if promoted > 0 && !store.is_paused()? {
                ensure_worker_spawned(ws).unwrap_or(false)
            } else {
                false
            };
            Ok(json!({
                "selection": selection,
                "promoted_waiting_jobs": promoted,
                "worker_started": worker_started,
                "prev_studio_rev": prev_studio_rev,
                "studio_rev": studio_rev,
            }))
        }
        RpcRequest::LockAllStaged { workspace_dir } => {
            let ws = Path::new(&workspace_dir);
            let mut store = AtelierStore::open(ws)?;
            let prev_studio_rev = store.studio_rev()?;
            let (selections, promoted) = store.lock_all_staged()?;
            let studio_rev = store.studio_rev()?;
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
                "prev_studio_rev": prev_studio_rev,
                "studio_rev": studio_rev,
            }))
        }
        RpcRequest::UnlockSlot {
            workspace_dir,
            slot_id,
        } => {
            let mut store = AtelierStore::open(Path::new(&workspace_dir))?;
            let prev_studio_rev = store.studio_rev()?;
            let selection = store.unlock_slot(&slot_id)?;
            let studio_rev = store.studio_rev()?;
            Ok(json!({
                "selection": selection,
                "prev_studio_rev": prev_studio_rev,
                "studio_rev": studio_rev,
            }))
        }
        RpcRequest::RejectCandidate {
            workspace_dir,
            slot_id,
            candidate_id,
        } => {
            let mut store = AtelierStore::open(Path::new(&workspace_dir))?;
            let prev_studio_rev = store.studio_rev()?;
            let resolved = resolve_candidate_id_or_badge(&store, &slot_id, &candidate_id)?;
            let rejected = store.reject_candidates(&slot_id, &[resolved], false)?;
            let studio_rev = store.studio_rev()?;
            Ok(json!({
                "slot_id": slot_id,
                "rejected_count": rejected,
                "selection": store.get_selection(&slot_id)?,
                "prev_studio_rev": prev_studio_rev,
                "studio_rev": studio_rev,
            }))
        }
        RpcRequest::UnrejectCandidate {
            workspace_dir,
            slot_id,
            candidate_id,
        } => {
            let mut store = AtelierStore::open(Path::new(&workspace_dir))?;
            let prev_studio_rev = store.studio_rev()?;
            let resolved = resolve_rejected_id_or_badge(&store, &slot_id, &candidate_id)?;
            let restored = store.unreject_candidates(&slot_id, &[resolved], false)?;
            let studio_rev = store.studio_rev()?;
            Ok(json!({
                "slot_id": slot_id,
                "restored_count": restored,
                "prev_studio_rev": prev_studio_rev,
                "studio_rev": studio_rev,
            }))
        }
        RpcRequest::ListRejected {
            workspace_dir,
            slot_id,
        } => {
            let list = handle_list_rejected(Path::new(&workspace_dir), &slot_id)?;
            Ok(serde_json::to_value(list)?)
        }
        RpcRequest::SetCrop {
            workspace_dir,
            slot_id,
            crop,
        } => {
            let mut store = AtelierStore::open(Path::new(&workspace_dir))?;
            let prev_studio_rev = store.studio_rev()?;
            let selection = store.set_slot_crop(&slot_id, crop, false)?;
            let studio_rev = store.studio_rev()?;
            Ok(json!({
                "selection": selection,
                "prev_studio_rev": prev_studio_rev,
                "studio_rev": studio_rev,
            }))
        }
        RpcRequest::SetCropBatch {
            workspace_dir,
            slot_ids,
            crop,
        } => {
            let mut store = AtelierStore::open(Path::new(&workspace_dir))?;
            let prev_studio_rev = store.studio_rev()?;
            let updated = store.set_slot_crop_batch(&slot_ids, crop, false)?;
            let studio_rev = store.studio_rev()?;
            Ok(json!({
                "updated_count": updated.len(),
                "selections": updated,
                "prev_studio_rev": prev_studio_rev,
                "studio_rev": studio_rev,
            }))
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
            from_image,
        } => {
            let parsed_preset = InitPreset::parse(preset.as_deref().unwrap_or("nai-v5"))?;
            if let Some(img_raw) = from_image
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let report = crate::init_workspace_from_image(
                    Path::new(&dir),
                    &name,
                    target_bot_dir.as_deref(),
                    Some(parsed_preset),
                    Path::new(img_raw),
                )?;
                Ok(json!({
                    "workspace_dir": dir,
                    "manifest_path": crate::paths::path_to_clean_string(&report.manifest_path),
                    "copied_ref_rel_path": report.copied_ref_rel_path,
                    "imported_profile_rel_path": report.imported_profile_rel_path,
                }))
            } else {
                let manifest_path = init_workspace_with_options(
                    Path::new(&dir),
                    &name,
                    target_bot_dir.as_deref(),
                    parsed_preset,
                )?;
                Ok(json!({
                    "workspace_dir": dir,
                    "manifest_path": crate::paths::path_to_clean_string(&manifest_path),
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        comfyui::sha256_hex,
        error::UibeniError,
        store::{now_epoch_ms, CandidateRecord},
        write_atomic,
    };
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn studio_snapshot_and_selection_crop_rpc_roundtrip() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(dir.path(), "StudioRpcTest", None, InitPreset::Comfyui)
            .unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();

        let initial = dispatch_rpc(RpcRequest::LoadStudioSnapshot {
            workspace_dir: ws_str.clone(),
        })
        .unwrap();
        assert_eq!(initial["total_slots"], json!(9));
        assert_eq!(initial["empty_slots"], json!(9));
        assert!(!dir.path().join(".uibeni").exists());

        let mut store = AtelierStore::open(dir.path()).unwrap();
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
                dhash: Some(0x1234_5678_9abc_def0),
                sharpness: Some(18.5),
                stage: "final".into(),
                parent_candidate_id: None,
                generation_hop: 0,
                recipe: Some(json!({ "model": "nai-diffusion-4-5-full", "seed": 7 })),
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
        let smile = slots.iter().find(|s| s["id"] == "Char_Home_smile").unwrap();
        assert_eq!(smile["ref_label"], json!("Char_Home_default"));
        assert!(smile["ref_image_path"]
            .as_str()
            .unwrap()
            .ends_with("cand_a.png"));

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
            workspace_dir: ws_str.clone(),
        })
        .unwrap();
        assert_eq!(lock_all["locked_count"], json!(1));
        assert!(lock_all["studio_rev"].as_i64().unwrap_or(0) > 0);
        let store = AtelierStore::open(dir.path()).unwrap();
        assert!(matches!(
            store.get_selection("Char_Home_default").unwrap().state,
            crate::manifest::SelectionState::Locked { .. }
        ));
        drop(store);

        let batch_crop = dispatch_rpc(RpcRequest::SetCropBatch {
            workspace_dir: ws_str.clone(),
            slot_ids: vec!["Char_Home_default".into(), "Char_Home_smile".into()],
            crop: Some(CropRect {
                x: 0.05,
                y: 0.05,
                w: 0.9,
                h: 0.9,
            }),
        })
        .unwrap();
        assert_eq!(batch_crop["updated_count"], json!(2));

        dispatch_rpc(RpcRequest::UnlockSlot {
            workspace_dir: ws_str.clone(),
            slot_id: "Char_Home_default".into(),
        })
        .unwrap();
        dispatch_rpc(RpcRequest::Review(Box::new(ReviewRequest {
            workspace_dir: ws_str.clone(),
            action: crate::service::ReviewAction::Reject,
            slot_id: Some("Char_Home_default".into()),
            candidate_id: Some("cand_a".into()),
            ..Default::default()
        })))
        .unwrap();
        let rejected = dispatch_rpc(RpcRequest::ListRejected {
            workspace_dir: ws_str.clone(),
            slot_id: "Char_Home_default".into(),
        })
        .unwrap();
        assert_eq!(rejected.as_array().unwrap().len(), 1);
        assert_eq!(rejected[0]["id"], json!("cand_a"));

        let restored = dispatch_rpc(RpcRequest::UnrejectCandidate {
            workspace_dir: ws_str.clone(),
            slot_id: "Char_Home_default".into(),
            candidate_id: "cand_a".into(),
        })
        .unwrap();
        assert_eq!(restored["restored_count"], json!(1));
        let rejected_after = dispatch_rpc(RpcRequest::ListRejected {
            workspace_dir: ws_str,
            slot_id: "Char_Home_default".into(),
        })
        .unwrap();
        assert!(rejected_after.as_array().unwrap().is_empty());
    }

    #[test]
    fn init_workspace_rpc_defaults_to_zero_anlas_nai_v5_and_supports_from_image() {
        let dir = tempdir().unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();
        let init_res = dispatch_rpc(RpcRequest::InitWorkspace {
            dir: ws_str.clone(),
            name: "ZeroAnlasDefault".into(),
            target_bot_dir: None,
            preset: None,
            from_image: None,
        })
        .unwrap();
        assert!(init_res["manifest_path"]
            .as_str()
            .unwrap()
            .ends_with("uibeni.yaml"));
        let plan = dispatch_rpc(RpcRequest::LoadPlan {
            workspace_dir: ws_str,
            profile: None,
            slot_filter: None,
            preflight: true,
            refresh_cache: false,
        })
        .unwrap();
        assert_eq!(plan["total_slots"], json!(7));
        assert_eq!(plan["estimated_anlas_total"], json!(0));
    }

    #[test]
    fn reject_candidate_rpc_allows_human_non_winner_cleanup_on_locked_slot_but_blocks_winner() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("uibeni.yaml"),
            "version: 1\nname: locked-reject-policy\nslots:\n  - id: Hero_Default\n",
        )
        .unwrap();

        let mut store = AtelierStore::open(dir.path()).unwrap();
        for cid in ["cand_win", "cand_alt"] {
            let rel = format!("candidates/Hero_Default/{cid}.png");
            let full = store.runtime_dir().join(&rel);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(&full, b"png-stub").unwrap();
            store
                .insert_candidate_standalone(&CandidateRecord {
                    id: cid.into(),
                    slot_id: "Hero_Default".into(),
                    job_id: None,
                    backend: "novelai".into(),
                    profile_path: "profiles/nai.yaml".into(),
                    file_rel_path: rel,
                    sha256: format!("sha-{cid}"),
                    width: 512,
                    height: 512,
                    seed: 1,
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
        store.lock_pick("Hero_Default", "cand_win").unwrap();
        drop(store);

        let ws_str = dir.path().to_string_lossy().to_string();

        // Rejecting the locked winner itself must be blocked for both agent and human RPC paths.
        let agent_winner_err = dispatch_rpc(RpcRequest::Review(Box::new(ReviewRequest {
            workspace_dir: ws_str.clone(),
            action: crate::service::ReviewAction::Reject,
            slot_id: Some("Hero_Default".into()),
            candidate_id: Some("cand_win".into()),
            ..Default::default()
        })))
        .unwrap_err();
        assert!(matches!(agent_winner_err, UibeniError::SlotLocked(_)));

        let winner_err = dispatch_rpc(RpcRequest::RejectCandidate {
            workspace_dir: ws_str.clone(),
            slot_id: "Hero_Default".into(),
            candidate_id: "cand_win".into(),
        })
        .unwrap_err();
        assert!(matches!(winner_err, UibeniError::SlotLocked(_)));

        // Both agent and human paths allow cleaning up a non-winner candidate on a locked slot.
        let ok = dispatch_rpc(RpcRequest::Review(Box::new(ReviewRequest {
            workspace_dir: ws_str,
            action: crate::service::ReviewAction::Reject,
            slot_id: Some("Hero_Default".into()),
            candidate_id: Some("cand_alt".into()),
            ..Default::default()
        })))
        .unwrap();
        assert_eq!(ok["rejected_count"], json!(1));

        let store = AtelierStore::open_read_only(dir.path()).unwrap().unwrap();
        assert_eq!(
            store.get_selection("Hero_Default").unwrap().state,
            crate::manifest::SelectionState::Locked {
                candidate_id: "cand_win".into()
            }
        );
        let active = store.list_candidates("Hero_Default", false).unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, "cand_win");
    }
}
