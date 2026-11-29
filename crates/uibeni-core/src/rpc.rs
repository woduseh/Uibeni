use crate::{
    config::RuntimeConfig,
    error::Result,
    service::{
        handle_batch, handle_danbooru, handle_env, handle_export, handle_plan, handle_review,
        BatchRequest, DanbooruRequest, EnvRequest, ExportRequest, PlanRequest, ReviewRequest,
        WorkerLauncher,
    },
    store::{AtelierStore, CropRect},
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
    },
    Env(EnvRequest),
    Batch(BatchRequest),
    Review(ReviewRequest),
    Export(ExportRequest),
    Danbooru(DanbooruRequest),
    LockPick {
        workspace_dir: String,
        slot_id: String,
        candidate_id: String,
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
        } => {
            let plan = handle_plan(&PlanRequest {
                workspace_dir,
                profile,
                slot_filter,
            })?;
            Ok(serde_json::to_value(plan)?)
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
        RpcRequest::LockPick {
            workspace_dir,
            slot_id,
            candidate_id,
        } => {
            let mut store = AtelierStore::open(Path::new(&workspace_dir))?;
            let (selection, promoted) = store.lock_pick(&slot_id, &candidate_id)?;
            Ok(json!({
                "selection": selection,
                "promoted_waiting_jobs": promoted,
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
    }
}
