use crate::{
    cache::AtelierCache,
    config::RuntimeConfig,
    error::Result,
    service::{
        commands::{dispatch_batch_lazy, dispatch_review_lazy},
        dispatch_env_command, dispatch_plan_command, handle_export, handle_list_rejected,
        handle_studio_snapshot, BatchCommand, EnvCommand, ExportRequest, PlanCommand,
        ReviewCommand, WorkerLauncher,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum RpcRequest {
    Ping,
    LoadStudioSnapshot {
        workspace_dir: String,
    },
    ListRejected {
        workspace_dir: String,
        slot_id: String,
    },
    Plan(PlanCommand),
    Env(EnvCommand),
    Batch(Box<BatchCommand>),
    Review(Box<ReviewCommand>),
    Export(ExportRequest),
}

impl RpcRequest {
    pub fn workspace_dir(&self) -> Option<&str> {
        match self {
            Self::LoadStudioSnapshot { workspace_dir }
            | Self::ListRejected { workspace_dir, .. } => Some(workspace_dir.as_str()),
            Self::Plan(cmd) => Some(cmd.workspace_dir()),
            Self::Batch(cmd) => Some(cmd.workspace_dir()),
            Self::Review(cmd) => Some(cmd.workspace_dir()),
            Self::Export(req) => Some(req.workspace_dir.as_str()),
            Self::Ping | Self::Env(_) => None,
        }
    }

    pub fn is_optimistic_self_edit(&self) -> bool {
        matches!(self, Self::Review(cmd) if cmd.is_optimistic_self_edit())
    }
}

pub fn dispatch_rpc(request: RpcRequest) -> Result<Value> {
    let mut cache = AtelierCache::default();
    dispatch_rpc_cached(request, &mut cache)
}

pub fn dispatch_rpc_cached(request: RpcRequest, cache: &mut AtelierCache) -> Result<Value> {
    match request {
        RpcRequest::Ping => Ok(json!({
            "service": "uibeni",
            "version": env!("CARGO_PKG_VERSION"),
            "status": "ok"
        })),
        RpcRequest::LoadStudioSnapshot { workspace_dir } => {
            let snapshot = handle_studio_snapshot(Path::new(&workspace_dir))?;
            Ok(serde_json::to_value(snapshot)?)
        }
        RpcRequest::ListRejected {
            workspace_dir,
            slot_id,
        } => {
            let list = handle_list_rejected(Path::new(&workspace_dir), &slot_id)?;
            Ok(serde_json::to_value(list)?)
        }
        RpcRequest::Plan(cmd) => dispatch_plan_command(cmd, None, cache),
        RpcRequest::Env(cmd) => {
            let runtime = RuntimeConfig::load()?;
            dispatch_env_command(cmd, &runtime)
        }
        RpcRequest::Batch(cmd) => {
            dispatch_batch_lazy(*cmd, &WorkerLauncher::SpawnDetached, RuntimeConfig::load)
        }
        RpcRequest::Review(cmd) => {
            dispatch_review_lazy(*cmd, &WorkerLauncher::SpawnDetached, RuntimeConfig::load)
        }
        RpcRequest::Export(req) => Ok(serde_json::to_value(handle_export(&req)?)?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        comfyui::sha256_hex,
        error::UibeniError,
        init_workspace_with_options,
        store::{now_epoch_ms, AtelierStore, CandidateRecord, CropRect},
        write_atomic, InitPreset,
    };
    use std::{collections::BTreeMap, fs};
    use tempfile::tempdir;

    #[test]
    fn studio_snapshot_and_canonical_review_rpc_roundtrip() {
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
                profile_path: "profiles/comfy-anchor.yaml".into(),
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
                recipe: Some(json!({ "model": "nai-diffusion-5-full", "seed": 7 })),
            })
            .unwrap();
        drop(store);

        let review = |payload: Value| -> Result<Value> {
            let cmd: ReviewCommand = serde_json::from_value(payload)?;
            dispatch_rpc(RpcRequest::Review(Box::new(cmd)))
        };

        let staged = review(json!({
            "action": "stage_pick",
            "workspace_dir": ws_str,
            "slot_id": "Char_Home_default",
            "candidate_id": "cand_a"
        }))
        .unwrap();
        assert!(
            staged["studio_rev"].as_i64().unwrap() > staged["prev_studio_rev"].as_i64().unwrap()
        );

        review(json!({
            "action": "lock",
            "workspace_dir": ws_str,
            "slot_id": "Char_Home_default",
            "candidate_id": "cand_a"
        }))
        .unwrap();

        review(json!({
            "action": "decide",
            "workspace_dir": ws_str,
            "crops": {
                "Char_Home_default": { "x": 0.1, "y": 0.05, "w": 0.8, "h": 0.8 }
            }
        }))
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

        review(json!({
            "action": "unlock",
            "workspace_dir": ws_str,
            "slot_id": "Char_Home_default"
        }))
        .unwrap();
        let lock_all = review(json!({
            "action": "lock",
            "workspace_dir": ws_str,
            "all_staged": true
        }))
        .unwrap();
        assert_eq!(lock_all["locked_count"], json!(1));

        let batch_crop = review(json!({
            "action": "decide",
            "workspace_dir": ws_str,
            "crops": {
                "Char_Home_default": { "x": 0.05, "y": 0.05, "w": 0.9, "h": 0.9 },
                "Char_Home_smile": { "x": 0.05, "y": 0.05, "w": 0.9, "h": 0.9 }
            }
        }))
        .unwrap();
        assert_eq!(batch_crop["cropped_count"], json!(2));

        review(json!({
            "action": "unlock",
            "workspace_dir": ws_str,
            "slot_id": "Char_Home_default"
        }))
        .unwrap();
        review(json!({
            "action": "reject",
            "workspace_dir": ws_str,
            "slot_id": "Char_Home_default",
            "candidate_id": "cand_a"
        }))
        .unwrap();

        let rejected = dispatch_rpc(RpcRequest::ListRejected {
            workspace_dir: ws_str.clone(),
            slot_id: "Char_Home_default".into(),
        })
        .unwrap();
        assert_eq!(rejected.as_array().unwrap().len(), 1);
        assert_eq!(rejected[0]["id"], json!("cand_a"));

        let restored = review(json!({
            "action": "unreject",
            "workspace_dir": ws_str,
            "slot_id": "Char_Home_default",
            "candidate_id": "cand_a"
        }))
        .unwrap();
        assert_eq!(restored["restored_count"], json!(1));
    }

    #[test]
    fn plan_init_and_load_rpc_default_to_zero_anlas_nai_v5() {
        let dir = tempdir().unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();
        let init_res = dispatch_rpc(RpcRequest::Plan(PlanCommand::Init {
            workspace_dir: ws_str.clone(),
            name: Some("ZeroAnlasDefault".into()),
            target_dir: None,
            assets_subdir: None,
            preset: None,
            slot_id: None,
            slot_ids: None,
        }))
        .unwrap();
        assert!(init_res["manifest_path"]
            .as_str()
            .unwrap()
            .ends_with("uibeni.yaml"));
        let plan = dispatch_rpc(RpcRequest::Plan(PlanCommand::Plan {
            workspace_dir: ws_str,
            profile: None,
            slot_id: None,
            slot_ids: None,
            slot_filter: None,
            preflight: true,
            refresh_cache: false,
        }))
        .unwrap();
        assert_eq!(plan["total_slots"], json!(7));
        assert_eq!(plan["estimated_anlas_total"], json!(0));
    }

    #[test]
    fn reject_candidate_rpc_allows_non_winner_cleanup_on_locked_slot_but_blocks_winner() {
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
        let alt_res = dispatch_rpc(RpcRequest::Review(Box::new(ReviewCommand::Reject {
            workspace_dir: ws_str.clone(),
            slot_id: "Hero_Default".into(),
            candidate_id: Some("cand_alt".into()),
            candidate_ids: None,
        })))
        .unwrap();
        assert_eq!(alt_res["rejected_count"], json!(1));

        let win_err = dispatch_rpc(RpcRequest::Review(Box::new(ReviewCommand::Reject {
            workspace_dir: ws_str,
            slot_id: "Hero_Default".into(),
            candidate_id: Some("cand_win".into()),
            candidate_ids: None,
        })))
        .unwrap_err();
        assert!(matches!(
            win_err,
            UibeniError::SlotLocked(ref s) if s == "Hero_Default"
        ));
        let _ = BTreeMap::<String, CropRect>::new();
    }
}
