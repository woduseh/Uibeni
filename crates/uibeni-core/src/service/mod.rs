pub mod batch;
pub(crate) mod changes;
pub use changes::PublishState;
pub mod commands;
pub mod plan;
pub mod review;
pub mod studio;

pub use batch::{handle_batch, BatchRequest};
pub use commands::{
    dispatch_batch_command, dispatch_danbooru_command, dispatch_env_command, dispatch_plan_command,
    dispatch_review_command, BatchAction, BatchCommand, DanbooruAction, DanbooruCommand,
    DanbooruRequest, EnvAction, EnvCommand, EnvRequest, ExportRequest, PlanCommand, ReviewAction,
    ReviewCommand,
};
pub use plan::{
    handle_explain_plan, handle_explain_plan_cached, handle_plan, handle_plan_cached,
    handle_plan_with_runtime, CompiledComfyBinding, CompiledSlotSpec, ExplainPlanReport,
    ExplainPlanRequest, ExplainedSlotSpec, PlanRequest,
};
pub use review::{
    handle_review, resolve_candidate_id_or_badge, resolve_rejected_id_or_badge, review_inspect,
    review_summary, ReviewRequest,
};
pub use studio::{
    gc_workspace, handle_list_rejected, handle_studio_snapshot, handle_studio_snapshot_cached,
    studio_db_fingerprint, studio_db_rev, GcReport, StudioCandidateView, StudioQueueSummary,
    StudioSlotView, StudioSnapshot,
};

use crate::{
    comfyui::ComfyUiClient,
    config::{validate_http_base_url, RuntimeConfig, TokenSource},
    danbooru::{search_tags, validate_tags},
    error::{Result, UibeniError},
    export::{export_workspace, ExportOptions, ExportReport},
    novelai::NovelAiClient,
    uimori::{resolve_uimori_token, resolve_uimori_url, UimoriUploadClient},
    worker::WorkerOptions,
};
use serde_json::{json, Value};
use std::{path::Path, thread};

pub const DEFAULT_MAX_IMAGES: usize = 64;
pub const MAX_WAIT_MS: u64 = 3_600_000;

pub(crate) fn merge_slot_ids(
    slot_id: Option<&str>,
    slot_ids: Option<&[String]>,
) -> Option<Vec<String>> {
    let single = slot_id.map(str::trim).filter(|s| !s.is_empty());
    if single.is_none() && slot_ids.is_none() {
        return None;
    }
    let mut out = Vec::new();
    if let Some(id) = single {
        out.push(id.to_string());
    }
    if let Some(list) = slot_ids {
        for raw in list {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
    Some(out)
}

#[derive(Debug, Clone)]
pub enum WorkerLauncher {
    SpawnDetached,
    RunInline(WorkerOptions),
    None,
}

fn probe_novelai_status(runtime: &RuntimeConfig) -> Value {
    if let Some(ref token) = runtime.novelai_token {
        let client = NovelAiClient::new_with_connect_timeout(
            runtime.novelai_url.clone(),
            token.clone(),
            2_500,
            15_000,
        );
        match client.fetch_subscription() {
            Ok(account) => json!({
                "configured": true,
                "source": runtime.novelai_token_source,
                "reachable": true,
                "account": account,
                "error": Value::Null,
            }),
            Err(err) => json!({
                "configured": true,
                "source": runtime.novelai_token_source,
                "reachable": false,
                "account": Value::Null,
                "error": err.to_string(),
            }),
        }
    } else {
        json!({
            "configured": false,
            "source": TokenSource::None,
            "reachable": false,
            "account": Value::Null,
            "error": Value::Null,
        })
    }
}

fn probe_comfyui_status(comfy_url: &str, runtime: &RuntimeConfig) -> Value {
    let comfy_client = ComfyUiClient::new_with_connect_timeout(
        comfy_url.to_string(),
        runtime.comfyui_auth_header.clone(),
        2_500,
        10_000,
    );
    match comfy_client.system_stats() {
        Ok(stats) => json!({
            "url": comfy_url,
            "reachable": true,
            "system": stats,
            "error": Value::Null,
        }),
        Err(err) => json!({
            "url": comfy_url,
            "reachable": false,
            "system": Value::Null,
            "error": err.to_string(),
        }),
    }
}

fn probe_uimori_status(uimori_url: Option<&str>, token_env: Option<&str>) -> Result<Value> {
    let url = resolve_uimori_url(uimori_url)?;
    let (token, resolved_env) = resolve_uimori_token(token_env)?;
    let mut client = UimoriUploadClient::new(&url, 2_500, 10_000)?;
    let status = client.probe_status(token.as_deref(), &resolved_env);
    Ok(serde_json::to_value(status)?)
}

pub fn handle_env(req: &EnvRequest, runtime: &RuntimeConfig) -> Result<Value> {
    let comfy_url = match req.comfyui_url.as_deref() {
        Some(raw) if !raw.trim().is_empty() => validate_http_base_url(raw)?,
        _ => runtime.comfyui_url.clone(),
    };

    match req.action {
        EnvAction::Status => {
            let target = req
                .target
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase)
                .unwrap_or_else(|| "all".to_string());
            let (probe_nai, probe_comfy, probe_uimori) = match target.as_str() {
                "all" => (
                    true,
                    true,
                    req.uimori_url
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty()),
                ),
                "novelai" => (true, false, false),
                "comfyui" => (false, true, false),
                "uimori" => (false, false, true),
                other => {
                    return Err(UibeniError::Manifest(format!(
                        "unsupported uibeni_env target '{other}' (expected 'all', 'novelai', 'comfyui', or 'uimori')"
                    )));
                }
            };

            let (nai_json, comfy_json) = match (probe_nai, probe_comfy) {
                (true, true) => thread::scope(|scope| {
                    let nai_handle = scope.spawn(|| probe_novelai_status(runtime));
                    let comfy_handle = scope.spawn(|| probe_comfyui_status(&comfy_url, runtime));

                    let nai = nai_handle.join().unwrap_or_else(|_| {
                        json!({
                            "configured": runtime.novelai_token.is_some(),
                            "source": runtime.novelai_token_source,
                            "reachable": false,
                            "account": Value::Null,
                            "error": "novelai probe thread panicked",
                        })
                    });
                    let comfy = comfy_handle.join().unwrap_or_else(|_| {
                        json!({
                            "url": comfy_url,
                            "reachable": false,
                            "system": Value::Null,
                            "error": "comfyui probe thread panicked",
                        })
                    });
                    (nai, comfy)
                }),
                (true, false) => (probe_novelai_status(runtime), json!({ "skipped": true })),
                (false, true) => (
                    json!({ "skipped": true }),
                    probe_comfyui_status(&comfy_url, runtime),
                ),
                (false, false) => (json!({ "skipped": true }), json!({ "skipped": true })),
            };

            let mut out = json!({
                "novelai": nai_json,
                "comfyui": comfy_json,
            });
            if probe_uimori {
                out["uimori"] = probe_uimori_status(
                    req.uimori_url.as_deref(),
                    req.uimori_token_env.as_deref(),
                )?;
            }
            Ok(out)
        }
        EnvAction::InspectComfyui => {
            let comfy_client =
                ComfyUiClient::new(comfy_url, runtime.comfyui_auth_header.clone(), 30_000);
            let report = comfy_client.inspect_environment(req.node_classes.as_deref())?;
            Ok(serde_json::to_value(report)?)
        }
    }
}

pub fn handle_export(req: &ExportRequest) -> Result<ExportReport> {
    let slot_ids = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref());
    export_workspace(
        Path::new(&req.workspace_dir),
        &ExportOptions {
            target_dir: req.target_dir.clone(),
            include_staged: req.include_staged,
            dry_run: req.dry_run,
            slot_ids,
            force: req.force,
            overwrite_external: req.overwrite_external,
            prune_orphans: req.prune_orphans,
            write_lockfile: req.write_lockfile,
            stage_uimori_uploads: req.stage_uimori_uploads,
            uimori_url: req.uimori_url.clone(),
            uimori_token_env: req.uimori_token_env.clone(),
            include_base64: req.include_base64,
        },
    )
}

pub fn handle_danbooru(req: &DanbooruRequest) -> Result<Value> {
    match req.action {
        DanbooruAction::Search => {
            let query = req.query.as_deref().unwrap_or("");
            let limit = req.limit.unwrap_or(20);
            let hits = search_tags(query, req.category.as_deref(), limit);
            Ok(json!({
                "query": query,
                "count": hits.len(),
                "tags": hits,
            }))
        }
        DanbooruAction::Validate => {
            let tags = req.tags.as_deref().unwrap_or(&[]);
            let results = validate_tags(tags);
            Ok(json!({
                "count": results.len(),
                "results": results,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        comfyui::sha256_hex,
        init_workspace_with_options,
        rpc::{dispatch_rpc, RpcRequest},
        store::{now_epoch_ms, AtelierStore, CandidateRecord, NewJobInput},
        write_atomic, InitPreset,
    };
    use std::{collections::BTreeMap, path::PathBuf, time::Duration};
    use tempfile::tempdir;

    #[test]
    fn review_summary_populates_selected_image_path_for_staged_and_locked_slots() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(dir.path(), "ReviewSummaryTest", None, InitPreset::NaiV5)
            .unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();
        let runtime = RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        );

        let before = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: ReviewAction::Summary,
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let before_slots = before["slots"].as_array().unwrap();
        assert!(before_slots
            .iter()
            .all(|s| s["selected_image_path"].is_null()));

        let mut store = AtelierStore::open(dir.path()).unwrap();
        let rel = "candidates/Char_Home_Default/cand_win.png";
        let full_on_disk = store.runtime_dir().join(rel);
        write_atomic(&full_on_disk, b"winner-png-bytes").unwrap();
        store
            .insert_candidate_standalone(&CandidateRecord {
                id: "cand_win".into(),
                slot_id: "Char_Home_Default".into(),
                job_id: None,
                backend: "novelai".into(),
                profile_path: "profiles/nai_v5.yaml".into(),
                file_rel_path: rel.into(),
                sha256: sha256_hex(b"winner-png-bytes"),
                width: 832,
                height: 1216,
                seed: 42,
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
        drop(store);

        handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: ReviewAction::StagePick,
                slot_id: Some("Char_Home_Default".into()),
                candidate_id: Some("cand_win".into()),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();

        let staged_summary = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: ReviewAction::Summary,
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let home_slot = staged_summary["slots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["slot_id"] == json!("Char_Home_Default"))
            .unwrap();
        let selected_path = home_slot["selected_image_path"]
            .as_str()
            .expect("selected_image_path string");
        assert!(!selected_path.starts_with(r"\\?\"));
        assert!(Path::new(selected_path).is_file());
        assert_eq!(std::fs::read(selected_path).unwrap(), b"winner-png-bytes");

        let mut store = AtelierStore::open(dir.path()).unwrap();
        store.lock_pick("Char_Home_Default", "cand_win").unwrap();
        drop(store);

        let locked_single = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str,
                action: ReviewAction::Summary,
                slot_id: Some("Char_Home_Default".into()),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        assert_eq!(
            locked_single["slots"][0]["selected_image_path"].as_str(),
            Some(selected_path)
        );
        assert_eq!(
            locked_single["slots"][0]["latest_candidate_id"].as_str(),
            Some("cand_win")
        );
        assert_eq!(
            locked_single["slots"][0]["latest_candidate_path"].as_str(),
            Some(selected_path)
        );
        assert!(locked_single["slots"][0]["last_error"].is_null());
    }

    #[test]
    fn env_status_target_filter_skips_other_backend_cleanly() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use tiny_http::{Header, Response, Server};

        let nai_server = Server::http("127.0.0.1:0").unwrap();
        let nai_url = format!("http://{}", nai_server.server_addr());
        let nai_hits = Arc::new(AtomicUsize::new(0));
        let nai_hits_bg = Arc::clone(&nai_hits);
        let nai_thread = thread::spawn(move || {
            if let Ok(Some(req)) = nai_server.recv_timeout(Duration::from_secs(5)) {
                nai_hits_bg.fetch_add(1, Ordering::SeqCst);
                let body = r#"{"tier":3,"active":true,"trainingStepsLeft":{"fixedTrainingStepsLeft":10000,"purchasedTrainingSteps":0}}"#;
                let resp = Response::from_string(body)
                    .with_header(Header::from_bytes("Content-Type", "application/json").unwrap());
                let _ = req.respond(resp);
            }
        });

        let comfy_server = Server::http("127.0.0.1:0").unwrap();
        let comfy_url = format!("http://{}", comfy_server.server_addr());
        let comfy_hits = Arc::new(AtomicUsize::new(0));
        let comfy_hits_bg = Arc::clone(&comfy_hits);
        let comfy_thread = thread::spawn(move || {
            if let Ok(Some(req)) = comfy_server.recv_timeout(Duration::from_secs(5)) {
                comfy_hits_bg.fetch_add(1, Ordering::SeqCst);
                let body = r#"{"system":{"os":"windows","comfyui_version":"0.3.0"},"devices":[]}"#;
                let resp = Response::from_string(body)
                    .with_header(Header::from_bytes("Content-Type", "application/json").unwrap());
                let _ = req.respond(resp);
            }
        });

        let runtime = RuntimeConfig::for_tests(nai_url, Some("pst-test-token".into()), comfy_url);

        let nai_only = handle_env(
            &EnvRequest {
                action: EnvAction::Status,
                target: Some("novelai".into()),
                ..Default::default()
            },
            &runtime,
        )
        .unwrap();
        assert_eq!(nai_only["novelai"]["reachable"], json!(true));
        assert_eq!(nai_only["comfyui"], json!({ "skipped": true }));
        assert_eq!(nai_hits.load(Ordering::SeqCst), 1);
        assert_eq!(comfy_hits.load(Ordering::SeqCst), 0);

        let comfy_only = handle_env(
            &EnvRequest {
                action: EnvAction::Status,
                target: Some("comfyui".into()),
                ..Default::default()
            },
            &runtime,
        )
        .unwrap();
        assert_eq!(comfy_only["novelai"], json!({ "skipped": true }));
        assert_eq!(comfy_only["comfyui"]["reachable"], json!(true));
        assert_eq!(nai_hits.load(Ordering::SeqCst), 1);
        assert_eq!(comfy_hits.load(Ordering::SeqCst), 1);

        let bad_target = handle_env(
            &EnvRequest {
                action: EnvAction::Status,
                target: Some("unknown".into()),
                ..Default::default()
            },
            &runtime,
        )
        .unwrap_err();
        assert!(bad_target
            .to_string()
            .contains("unsupported uibeni_env target"));

        let _ = nai_thread.join();
        let _ = comfy_thread.join();
    }

    #[test]
    fn batch_and_review_seed_precedence_respects_slot_seeds_request_seed_and_manifest_seed() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("profiles")).unwrap();
        std::fs::write(
            dir.path().join("profiles/nai.yaml"),
            r#"backend: novelai
model: nai-diffusion-5-full
width: 832
height: 1216
steps: 28
base_caption: "1girl, {{scene_tags}}"
negative_prompt: "lowres"
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("uibeni.yaml"),
            r#"version: 1
name: seed-precedence
default_profile: profiles/nai.yaml
default_refine_profile: profiles/nai.yaml
axes:
  scene:
    - id: S1
      seed: 1001
      fields: { tags: "forest" }
    - id: S2
      seed: 2002
      fields: { tags: "city" }
    - id: S3
      fields: { tags: "room" }
rules:
  - id_template: "Bench_{{scene.id}}"
    matrix:
      scene: all
    vars:
      scene_tags: "{{scene.tags}}"
"#,
        )
        .unwrap();

        let ws_str = dir.path().to_string_lossy().to_string();
        let runtime = RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        );

        let res_manifest = handle_batch(
            &BatchRequest {
                workspace_dir: ws_str.clone(),
                action: BatchAction::Enqueue,
                slot_ids: Some(vec!["Bench_S1".into(), "Bench_S2".into()]),
                samples_per_slot: Some(2),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let jobs1 = res_manifest["jobs"].as_array().unwrap();
        let s1_seeds: Vec<u64> = jobs1
            .iter()
            .filter(|j| j["slot_id"] == json!("Bench_S1"))
            .map(|j| j["seed"].as_u64().unwrap())
            .collect();
        let s2_seeds: Vec<u64> = jobs1
            .iter()
            .filter(|j| j["slot_id"] == json!("Bench_S2"))
            .map(|j| j["seed"].as_u64().unwrap())
            .collect();
        assert_eq!(s1_seeds, vec![1001, 1002]);
        assert_eq!(s2_seeds, vec![2002, 2003]);

        let res_override = handle_batch(
            &BatchRequest {
                workspace_dir: ws_str.clone(),
                action: BatchAction::Enqueue,
                slot_ids: Some(vec![
                    "Bench_S1".into(),
                    "Bench_S2".into(),
                    "Bench_S3".into(),
                ]),
                samples_per_slot: Some(1),
                seed: Some(5000),
                slot_seeds: Some(BTreeMap::from([("Bench_S1".into(), 9001)])),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let jobs2 = res_override["jobs"].as_array().unwrap();
        let seed_for = |jobs: &[Value], slot: &str| {
            jobs.iter().find(|j| j["slot_id"] == json!(slot)).unwrap()["seed"]
                .as_u64()
                .unwrap()
        };
        assert_eq!(seed_for(jobs2, "Bench_S1"), 9001);
        assert_eq!(seed_for(jobs2, "Bench_S2"), 5000);
        assert_eq!(seed_for(jobs2, "Bench_S3"), 5000);

        let reroll_res = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: ReviewAction::Reroll,
                slot_id: Some("Bench_S2".into()),
                samples_per_slot: Some(2),
                slot_seeds: Some(BTreeMap::from([("Bench_S2".into(), 7770)])),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let reroll_seeds: Vec<u64> = reroll_res["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|j| j["seed"].as_u64().unwrap())
            .collect();
        assert_eq!(reroll_seeds, vec![7770, 7771]);

        let decide_res = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: ReviewAction::Decide,
                reroll_slots: Some(vec!["Bench_S1".into(), "Bench_S2".into()]),
                slot_seeds: Some(BTreeMap::from([("Bench_S1".into(), 8888)])),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let decide_jobs = decide_res["reroll_batch"]["jobs"].as_array().unwrap();
        assert_eq!(seed_for(decide_jobs, "Bench_S1"), 8888);
        assert_eq!(seed_for(decide_jobs, "Bench_S2"), 2002);

        let mut store = AtelierStore::open(dir.path()).unwrap();
        for (slot_id, cid) in [("Bench_S1", "c_s1"), ("Bench_S2", "c_s2")] {
            let rel = format!("candidates/{slot_id}/{cid}.png");
            write_atomic(&store.runtime_dir().join(&rel), b"dummy").unwrap();
            store
                .insert_candidate_standalone(&CandidateRecord {
                    id: cid.into(),
                    slot_id: slot_id.into(),
                    job_id: None,
                    backend: "novelai".into(),
                    profile_path: "profiles/nai.yaml".into(),
                    file_rel_path: rel,
                    sha256: sha256_hex(b"dummy"),
                    width: 832,
                    height: 1216,
                    seed: 1,
                    rejected: false,
                    meta: json!({}),
                    created_at: now_epoch_ms(),
                    dhash: None,
                    sharpness: None,
                    stage: "draft".into(),
                    parent_candidate_id: None,
                    generation_hop: 0,
                    recipe: None,
                })
                .unwrap();
            store.stage_pick(slot_id, cid).unwrap();
        }
        drop(store);

        let refine_res = handle_batch(
            &BatchRequest {
                workspace_dir: ws_str,
                action: BatchAction::Refine,
                slot_ids: Some(vec!["Bench_S1".into(), "Bench_S2".into()]),
                slot_seeds: Some(BTreeMap::from([("Bench_S1".into(), 3333)])),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let refine_jobs = refine_res["jobs"].as_array().unwrap();
        assert_eq!(seed_for(refine_jobs, "Bench_S1"), 3333);
        assert_eq!(seed_for(refine_jobs, "Bench_S2"), 2002);
    }

    #[test]
    fn review_summary_reports_latest_candidate_path_and_last_error() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(dir.path(), "SummaryErrTest", None, InitPreset::NaiV5).unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();
        let runtime = RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        );

        let mut store = AtelierStore::open(dir.path()).unwrap();
        let t0 = now_epoch_ms();
        for (cid, rel, ts) in [
            ("cand_old", "candidates/Char_Home_Default/cand_old.png", t0),
            (
                "cand_new",
                "candidates/Char_Home_Default/cand_new.png",
                t0 + 100,
            ),
        ] {
            write_atomic(&store.runtime_dir().join(rel), cid.as_bytes()).unwrap();
            store
                .insert_candidate_standalone(&CandidateRecord {
                    id: cid.into(),
                    slot_id: "Char_Home_Default".into(),
                    job_id: None,
                    backend: "novelai".into(),
                    profile_path: "profiles/nai_v5.yaml".into(),
                    file_rel_path: rel.into(),
                    sha256: sha256_hex(cid.as_bytes()),
                    width: 832,
                    height: 1216,
                    seed: 42,
                    rejected: false,
                    meta: json!({}),
                    created_at: ts,
                    dhash: None,
                    sharpness: None,
                    stage: "final".into(),
                    parent_candidate_id: None,
                    generation_hop: 0,
                    recipe: None,
                })
                .unwrap();
        }
        store
            .enqueue_batch(&[
                NewJobInput {
                    input_hash: None,
                    id: "job_fail_1".into(),
                    batch_id: "b1".into(),
                    slot_id: "Char_Home_Default".into(),
                    profile_path: "profiles/nai_v5.yaml".into(),
                    backend: "novelai".into(),
                    sample_index: 1,
                    seed: 10,
                    depends_on: vec![],
                    estimated_anlas: 0,
                    batch_size: 1,
                    stage: "final".into(),
                    parent_candidate_id: None,
                    params_override: None,
                    auto_stage: false,
                    auto_lock: false,
                },
                NewJobInput {
                    input_hash: None,
                    id: "job_uncertain_2".into(),
                    batch_id: "b1".into(),
                    slot_id: "Char_Home_Default".into(),
                    profile_path: "profiles/nai_v5.yaml".into(),
                    backend: "novelai".into(),
                    sample_index: 2,
                    seed: 11,
                    depends_on: vec![],
                    estimated_anlas: 0,
                    batch_size: 1,
                    stage: "final".into(),
                    parent_candidate_id: None,
                    params_override: None,
                    auto_stage: false,
                    auto_lock: false,
                },
            ])
            .unwrap();
        store
            .fail_job("job_fail_1", "HTTP_429", "rate limited", None)
            .unwrap();
        thread::sleep(Duration::from_millis(5));
        store.mark_job_submitting("job_uncertain_2", None).unwrap();
        store
            .mark_job_uncertain("job_uncertain_2", "TIMEOUT", "gateway timed out", None)
            .unwrap();
        drop(store);

        let summary = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str,
                action: ReviewAction::Summary,
                slot_id: Some("Char_Home_Default".into()),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        let slot = &summary["slots"][0];
        assert!(slot["selected_image_path"].is_null());
        assert_eq!(slot["latest_candidate_id"], json!("cand_new"));
        let latest_path = slot["latest_candidate_path"].as_str().unwrap();
        assert!(Path::new(latest_path).is_file());
        assert_eq!(std::fs::read(latest_path).unwrap(), b"cand_new");
        assert_eq!(slot["last_error"]["job_id"], json!("job_uncertain_2"));
        assert_eq!(slot["last_error"]["status"], json!("uncertain"));
        assert_eq!(slot["last_error"]["error_code"], json!("TIMEOUT"));
        assert_eq!(
            slot["last_error"]["error_message"],
            json!("gateway timed out")
        );
    }

    fn test_crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    fn make_png_with_text_and_alpha(color: [u8; 4], comment: &str) -> Vec<u8> {
        use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
        use std::io::Cursor;

        let img = RgbaImage::from_pixel(64, 96, Rgba(color));
        let mut base = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut base, ImageFormat::Png)
            .unwrap();
        let base_bytes = base.into_inner();
        let iend_pos = base_bytes.windows(4).rposition(|w| w == b"IEND").unwrap() - 4;

        let make_chunk = |ctype: &[u8; 4], data: &[u8]| {
            let mut c = Vec::with_capacity(12 + data.len());
            c.extend_from_slice(&(data.len() as u32).to_be_bytes());
            c.extend_from_slice(ctype);
            c.extend_from_slice(data);
            let mut crc_in = Vec::with_capacity(4 + data.len());
            crc_in.extend_from_slice(ctype);
            crc_in.extend_from_slice(data);
            c.extend_from_slice(&test_crc32(&crc_in).to_be_bytes());
            c
        };

        let mut comment_data = b"Comment\0".to_vec();
        comment_data.extend_from_slice(comment.as_bytes());

        let mut out = Vec::new();
        out.extend_from_slice(&base_bytes[..iend_pos]);
        out.extend_from_slice(&make_chunk(b"tEXt", b"Software\0NovelAI"));
        out.extend_from_slice(&make_chunk(b"tEXt", &comment_data));
        out.extend_from_slice(&base_bytes[iend_pos..]);
        out
    }

    #[test]
    fn review_lookbook_renders_png_and_copies_verbatim_originals() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(dir.path(), "LookbookTest", None, InitPreset::NaiV5).unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();
        let runtime = RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        );

        let png_a = make_png_with_text_and_alpha(
            [220, 80, 90, 200],
            r#"{"prompt":"1girl, crimson","seed":111,"steps":28,"scale":5.0}"#,
        );
        let png_b = make_png_with_text_and_alpha(
            [60, 180, 120, 180],
            r#"{"prompt":"1girl, emerald","seed":222,"steps":28,"scale":5.0}"#,
        );

        let mut store = AtelierStore::open(dir.path()).unwrap();
        let rel_a = "candidates/Char_Home_Default/cand_a.png";
        let rel_b = "candidates/Char_Home_Smile/cand_b.png";
        write_atomic(&store.runtime_dir().join(rel_a), &png_a).unwrap();
        write_atomic(&store.runtime_dir().join(rel_b), &png_b).unwrap();
        for (cid, slot_id, rel, bytes, seed) in [
            ("cand_a", "Char_Home_Default", rel_a, &png_a, 111u64),
            ("cand_b", "Char_Home_Smile", rel_b, &png_b, 222u64),
        ] {
            store
                .insert_candidate_standalone(&CandidateRecord {
                    id: cid.into(),
                    slot_id: slot_id.into(),
                    job_id: None,
                    backend: "novelai".into(),
                    profile_path: "profiles/nai_v5.yaml".into(),
                    file_rel_path: rel.into(),
                    sha256: sha256_hex(bytes),
                    width: 64,
                    height: 96,
                    seed,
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
        store.stage_pick("Char_Home_Default", "cand_a").unwrap();
        drop(store);

        let copy_dir = dir.path().join("exported_lookbook_originals");
        let lookbook_out = dir.path().join("custom_lookbook.png");

        let res = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str,
                action: ReviewAction::Lookbook,
                slot_ids: Some(vec!["Char_Home_Default".into(), "Char_Home_Smile".into()]),
                title: Some("Style Lab v1".into()),
                output_path: Some(lookbook_out.to_string_lossy().to_string()),
                copy_originals_dir: Some(copy_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();

        assert_eq!(res["count"], json!(2));
        assert_eq!(res["columns"], json!(2));
        let out_path = PathBuf::from(res["output_path"].as_str().unwrap());
        assert!(out_path.is_file());
        let decoded = image::open(&out_path).unwrap();
        assert_eq!(decoded.width(), res["width"].as_u64().unwrap() as u32);
        assert_eq!(decoded.height(), res["height"].as_u64().unwrap() as u32);

        let copied = res["copied_originals"].as_array().unwrap();
        assert_eq!(copied.len(), 2);

        let copy_a = copy_dir.join("Char_Home_Default.png");
        let copy_b = copy_dir.join("Char_Home_Smile.png");
        assert_eq!(std::fs::read(&copy_a).unwrap(), png_a);
        assert_eq!(std::fs::read(&copy_b).unwrap(), png_b);

        let meta_a = crate::meta::inspect_image_metadata_path(&copy_a).unwrap();
        assert_eq!(meta_a.generator.as_deref(), Some("novelai"));
        assert_eq!(meta_a.seed, Some(111));
        let rgba_a = image::open(&copy_a).unwrap().to_rgba8();
        assert_eq!(rgba_a.get_pixel(0, 0).0, [220, 80, 90, 200]);
    }

    #[test]
    fn review_stage_preview_composites_alpha_sprites_in_ensemble_and_grid_modes() {
        use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
        use std::io::Cursor;

        let dir = tempdir().unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();
        let runtime = RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        );

        let bg_path = dir.path().join("bg.png");
        let bg = RgbImage::from_pixel(300, 200, Rgb([20, 60, 220]));
        let mut bg_buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(bg)
            .write_to(&mut bg_buf, ImageFormat::Png)
            .unwrap();
        write_atomic(&bg_path, &bg_buf.into_inner()).unwrap();

        let make_sprite = |path: &Path, color: [u8; 4]| {
            let img = RgbaImage::from_fn(80, 170, |x, y| {
                if y >= 50 && (15..65).contains(&x) {
                    Rgba(color)
                } else {
                    Rgba([0, 0, 0, 0])
                }
            });
            let mut buf = Cursor::new(Vec::new());
            DynamicImage::ImageRgba8(img)
                .write_to(&mut buf, ImageFormat::Png)
                .unwrap();
            write_atomic(path, &buf.into_inner()).unwrap();
        };

        let sp_red = dir.path().join("heroine_a.png");
        let sp_green = dir.path().join("heroine_b.png");
        let sp_yellow = dir.path().join("heroine_c.png");
        let sp_cyan = dir.path().join("heroine_d.png");
        make_sprite(&sp_red, [230, 30, 30, 255]);
        make_sprite(&sp_green, [30, 220, 40, 255]);
        make_sprite(&sp_yellow, [235, 220, 30, 255]);
        make_sprite(&sp_cyan, [30, 220, 230, 255]);

        let ens_out = dir.path().join("ensemble.png");
        let ens = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: ReviewAction::StagePreview,
                bg_path: Some(bg_path.to_string_lossy().to_string()),
                sprite_paths: Some(vec![
                    sp_red.to_string_lossy().to_string(),
                    sp_green.to_string_lossy().to_string(),
                ]),
                mode: Some("ensemble".into()),
                output_path: Some(ens_out.to_string_lossy().to_string()),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        assert_eq!(ens["mode"], json!("ensemble"));
        assert_eq!(ens["count"], json!(2));
        assert_eq!(ens["dialogue_bar"], json!(false));
        assert_eq!(ens["width"], json!(300));
        assert_eq!(ens["height"], json!(200));

        let ens_img = image::open(&ens_out).unwrap().to_rgb8();
        assert_eq!(ens_img.get_pixel(5, 5).0, [20, 60, 220]);
        let left_px = ens_img.get_pixel(100, 150).0;
        assert!(
            left_px[0] > 200 && left_px[1] < 50 && left_px[2] < 50,
            "left={left_px:?}"
        );
        let right_px = ens_img.get_pixel(200, 150).0;
        assert!(
            right_px[1] > 190 && right_px[0] < 50 && right_px[2] < 60,
            "right={right_px:?}"
        );

        let grid_out = dir.path().join("moodboard_grid.png");
        let grid = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: ReviewAction::StagePreview,
                bg_path: Some(bg_path.to_string_lossy().to_string()),
                sprite_paths: Some(vec![
                    sp_red.to_string_lossy().to_string(),
                    sp_green.to_string_lossy().to_string(),
                    sp_yellow.to_string_lossy().to_string(),
                    sp_cyan.to_string_lossy().to_string(),
                ]),
                labels: Some(vec![
                    "STYLE A".into(),
                    "STYLE B".into(),
                    "STYLE C".into(),
                    "STYLE D".into(),
                ]),
                mode: Some("grid".into()),
                title: Some("MOODBOARD GATE".into()),
                output_path: Some(grid_out.to_string_lossy().to_string()),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        assert_eq!(grid["mode"], json!("grid"));
        assert_eq!(grid["count"], json!(4));
        assert_eq!(grid["dialogue_bar"], json!(true));
        let grid_img = image::open(&grid_out).unwrap().to_rgb8();
        assert_eq!(grid_img.width(), grid["width"].as_u64().unwrap() as u32);
        assert_eq!(grid_img.height(), grid["height"].as_u64().unwrap() as u32);
        assert!(grid_img.width() > 600);
        assert!(grid_img.height() > 450);

        let top_bg = grid_img.get_pixel(20, 93).0;
        let bar_bg = grid_img.get_pixel(20, 278).0;
        assert_eq!(top_bg, [20, 60, 220]);
        assert!(
            bar_bg[2] < 100 && bar_bg[0] < 40,
            "expected translucent dark dialogue bar over blue bg, got {bar_bg:?}"
        );

        let mut store = AtelierStore::open(dir.path()).unwrap();
        let sp_bytes = std::fs::read(&sp_red).unwrap();
        let rel_slot = "candidates/Hero_Stand/c_stand.png";
        write_atomic(&store.runtime_dir().join(rel_slot), &sp_bytes).unwrap();
        store
            .insert_candidate_standalone(&CandidateRecord {
                id: "c_stand".into(),
                slot_id: "Hero_Stand".into(),
                job_id: None,
                backend: "novelai".into(),
                profile_path: "profiles/nai_v5.yaml".into(),
                file_rel_path: rel_slot.into(),
                sha256: sha256_hex(&sp_bytes),
                width: 80,
                height: 170,
                seed: 7,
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
        drop(store);

        let from_slot = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str,
                action: ReviewAction::StagePreview,
                bg_path: Some("bg.png".into()),
                slot_ids: Some(vec!["Hero_Stand".into()]),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        assert_eq!(from_slot["count"], json!(1));
        assert_eq!(from_slot["labels"], json!(["Hero_Stand"]));
        let default_out = PathBuf::from(from_slot["output_path"].as_str().unwrap());
        assert!(default_out.is_file());
        let slot_img = image::open(&default_out).unwrap().to_rgb8();
        let center_px = slot_img.get_pixel(150, 150).0;
        assert!(
            center_px[0] > 200 && center_px[1] < 50 && center_px[2] < 50,
            "expected red slot sprite centered on bg, got {center_px:?}"
        );
    }

    #[test]
    fn explain_plan_zero_false_positives_across_all_starter_presets() {
        for preset in [
            InitPreset::NaiV5,
            InitPreset::NaiV5Spicy,
            InitPreset::ComfyAnimaIlxl,
            InitPreset::Hybrid,
            InitPreset::NaiV45,
        ] {
            let dir = tempdir().unwrap();
            init_workspace_with_options(dir.path(), "StarterLintCheck", None, preset).unwrap();
            let report = handle_explain_plan(&ExplainPlanRequest {
                workspace_dir: dir.path().to_string_lossy().to_string(),
                lint_tags: true,
                ..Default::default()
            })
            .unwrap();
            assert!(report.total_slots > 0, "preset {preset:?} has slots");
            assert_eq!(
                report.lint_warning_count,
                0,
                "preset {preset:?} produced unexpected lint warnings: {:?}",
                report
                    .slots
                    .iter()
                    .flat_map(|s| s.lint_warnings.iter())
                    .collect::<Vec<_>>()
            );
            assert!(
                report.slots.iter().all(|s| s.compiled.is_some()),
                "preset {preset:?} compiled every slot"
            );
        }
    }

    #[test]
    fn explain_plan_compiles_inline_negatives_and_flags_prompt_lint_warnings() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("profiles")).unwrap();
        std::fs::create_dir_all(dir.path().join("workflows")).unwrap();
        std::fs::write(
            dir.path().join("profiles/nai.yaml"),
            r#"backend: novelai
model: nai-diffusion-5-full
width: 832
height: 1216
steps: 28
base_caption: "1girl, longhair, smile, -smile, totally_nonexistent_booru_xyz"
negative_prompt: "lowres, blue eyes"
characters:
  - prompt: "blue eyes, happy"
    negative_prompt: "blue eyes"
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("workflows/t2i.json"),
            r#"{
  "3": { "class_type": "KSampler", "inputs": { "positive": ["6", 0], "negative": ["7", 0], "seed": 1 } },
  "6": { "class_type": "CLIPTextEncode", "inputs": { "text": "" } },
  "7": { "class_type": "CLIPTextEncode", "inputs": { "text": "lowres" } }
}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("profiles/comfy.yaml"),
            r#"backend: comfyui
workflow: workflows/t2i.json
bindings:
  "6.inputs.text": "1girl, smile, -smile, angry"
  "3.inputs.seed": "@seed"
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("uibeni.yaml"),
            r#"version: 1
name: explain-test
default_profile: profiles/nai.yaml
slots:
  - id: Slot_Nai
    role: inline
  - id: Slot_Comfy
    role: inline
    profile: profiles/comfy.yaml
"#,
        )
        .unwrap();

        let report = handle_explain_plan(&ExplainPlanRequest {
            workspace_dir: dir.path().to_string_lossy().to_string(),
            lint_tags: true,
            ..Default::default()
        })
        .unwrap();

        let nai = report
            .slots
            .iter()
            .find(|s| s.slot_id == "Slot_Nai")
            .unwrap();
        match nai.compiled.as_ref().unwrap() {
            CompiledSlotSpec::Novelai {
                base_caption,
                negative_prompt,
                ..
            } => {
                assert!(!base_caption.contains("smile"));
                assert!(negative_prompt.contains("smile"));
            }
            _ => panic!("expected NovelAI compiled spec"),
        }
        let codes: Vec<&str> = nai.lint_warnings.iter().map(|w| w.code.as_str()).collect();
        assert!(codes.contains(&"DANBOORU_TAG_FORMAT"), "got {codes:?}");
        assert!(codes.contains(&"UNKNOWN_DANBOORU_TAG"), "got {codes:?}");
        assert!(codes.contains(&"CONFLICTING_PROMPT_TAG"), "got {codes:?}");

        let comfy = report
            .slots
            .iter()
            .find(|s| s.slot_id == "Slot_Comfy")
            .unwrap();
        match comfy.compiled.as_ref().unwrap() {
            CompiledSlotSpec::Comfyui { bindings, .. } => {
                let pos = bindings
                    .iter()
                    .find(|b| b.node_id == "6" && b.field == "text")
                    .unwrap();
                assert_eq!(pos.value, json!("1girl, angry"));
                let neg = bindings
                    .iter()
                    .find(|b| b.node_id == "7" && b.field == "text")
                    .unwrap();
                assert_eq!(neg.value, json!("lowres, smile"));
            }
            _ => panic!("expected ComfyUI compiled spec"),
        }
    }

    #[test]
    fn comfyui_preflight_checks_workflow_after_applying_profile_bindings() {
        use tiny_http::{Header, Response, Server};

        let server = Server::http("127.0.0.1:0").unwrap();
        let comfy_url = format!("http://{}", server.server_addr());
        let handle = thread::spawn(move || {
            if let Ok(Some(req)) = server.recv_timeout(Duration::from_secs(5)) {
                let body = r#"{
                    "CheckpointLoaderSimple": {
                        "input": { "required": { "ckpt_name": [["real_installed.safetensors"]] } }
                    }
                }"#;
                let resp = Response::from_string(body)
                    .with_header(Header::from_bytes("Content-Type", "application/json").unwrap());
                let _ = req.respond(resp);
            }
        });

        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("profiles")).unwrap();
        std::fs::create_dir_all(dir.path().join("workflows")).unwrap();
        std::fs::write(
            dir.path().join("workflows/t2i.json"),
            r#"{
  "4": { "class_type": "CheckpointLoaderSimple", "inputs": { "ckpt_name": "BROKEN_PLACEHOLDER.safetensors" } }
}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("profiles/comfy.yaml"),
            r#"backend: comfyui
workflow: workflows/t2i.json
bindings:
  "4.inputs.ckpt_name": "real_installed.safetensors"
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("uibeni.yaml"),
            r#"version: 1
name: bound-preflight
default_profile: profiles/comfy.yaml
slots:
  - id: Slot_A
    role: inline
"#,
        )
        .unwrap();

        let runtime = RuntimeConfig::for_tests("http://127.0.0.1:1".into(), None, comfy_url);
        let plan = handle_plan_with_runtime(
            &PlanRequest {
                workspace_dir: dir.path().to_string_lossy().to_string(),
                profile: None,
                slot_ids: None,
                slot_filter: None,
                preflight: true,
                refresh_cache: false,
            },
            Some(&runtime),
        )
        .unwrap();
        assert!(
            plan.preflight_issues.is_empty(),
            "expected bound checkpoint override to pass preflight, got {:?}",
            plan.preflight_issues
        );
        let _ = handle.join();
    }

    #[test]
    fn unreject_resolves_x_and_hash_badges_in_review_and_rpc() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(dir.path(), "UnrejectBadge", None, InitPreset::NaiV5).unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();
        let runtime = RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        );

        let mut store = AtelierStore::open(dir.path()).unwrap();
        for (cid, ts) in [("cand_r1", 100i64), ("cand_r2", 200i64)] {
            let rel = format!("candidates/Char_Home_Default/{cid}.png");
            write_atomic(&store.runtime_dir().join(&rel), cid.as_bytes()).unwrap();
            store
                .insert_candidate_standalone(&CandidateRecord {
                    id: cid.into(),
                    slot_id: "Char_Home_Default".into(),
                    job_id: None,
                    backend: "novelai".into(),
                    profile_path: "profiles/nai_v5.yaml".into(),
                    file_rel_path: rel,
                    sha256: sha256_hex(cid.as_bytes()),
                    width: 64,
                    height: 64,
                    seed: 1,
                    rejected: true,
                    meta: json!({}),
                    created_at: ts,
                    dhash: None,
                    sharpness: None,
                    stage: "final".into(),
                    parent_candidate_id: None,
                    generation_hop: 0,
                    recipe: None,
                })
                .unwrap();
        }
        drop(store);

        let rev_out = handle_review(
            &ReviewRequest {
                workspace_dir: ws_str.clone(),
                action: ReviewAction::Unreject,
                slot_id: Some("Char_Home_Default".into()),
                candidate_id: Some("X1".into()),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        assert_eq!(rev_out["restored_count"], json!(1));

        let rpc_out = dispatch_rpc(RpcRequest::UnrejectCandidate {
            workspace_dir: ws_str,
            slot_id: "Char_Home_Default".into(),
            candidate_id: "#X1".into(),
        })
        .unwrap();
        assert_eq!(rpc_out["restored_count"], json!(1));

        let store = AtelierStore::open_read_only(dir.path()).unwrap().unwrap();
        assert!(store
            .list_rejected_candidates("Char_Home_Default")
            .unwrap()
            .is_empty());
        assert_eq!(
            store
                .list_candidates("Char_Home_Default", false)
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn batch_auto_stage_validates_samples_per_slot_and_sets_flag() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(dir.path(), "AutoStageBatch", None, InitPreset::NaiV5).unwrap();
        let ws_str = dir.path().to_string_lossy().to_string();
        let runtime = RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        );

        let multi = handle_batch(
            &BatchRequest {
                workspace_dir: ws_str.clone(),
                action: BatchAction::Enqueue,
                slot_ids: Some(vec!["Char_Home_Default".into()]),
                samples_per_slot: Some(2),
                auto_stage: Some(true),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        assert_eq!(multi["enqueued"], json!(2));
        assert_eq!(multi["jobs"][0]["auto_stage"], json!(true));
        assert_eq!(multi["jobs"][0]["auto_lock"], json!(false));

        let ok = handle_batch(
            &BatchRequest {
                workspace_dir: ws_str,
                action: BatchAction::Enqueue,
                slot_id: Some("Char_Home_Default".into()),
                samples_per_slot: Some(1),
                auto_lock: Some(true),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        assert_eq!(ok["enqueued"], json!(1));
        assert_eq!(ok["jobs"][0]["auto_stage"], json!(true));
        assert_eq!(ok["jobs"][0]["auto_lock"], json!(true));
    }

    #[test]
    fn studio_snapshot_marks_has_unreviewed_refine_until_promoted_or_rejected() {
        let dir = tempdir().unwrap();
        init_workspace_with_options(dir.path(), "RefineCueTest", None, InitPreset::NaiV5).unwrap();
        let mut store = AtelierStore::open(dir.path()).unwrap();

        for (cid, parent, stage) in [
            ("c_draft", None, "draft"),
            ("c_refined", Some("c_draft"), "refine"),
        ] {
            let rel = format!("candidates/Char_Home_Default/{cid}.png");
            write_atomic(&store.runtime_dir().join(&rel), cid.as_bytes()).unwrap();
            store
                .insert_candidate_standalone(&CandidateRecord {
                    id: cid.into(),
                    slot_id: "Char_Home_Default".into(),
                    job_id: None,
                    backend: "novelai".into(),
                    profile_path: "profiles/nai_v5.yaml".into(),
                    file_rel_path: rel,
                    sha256: sha256_hex(cid.as_bytes()),
                    width: 64,
                    height: 64,
                    seed: 1,
                    rejected: false,
                    meta: json!({}),
                    created_at: now_epoch_ms(),
                    dhash: None,
                    sharpness: None,
                    stage: stage.into(),
                    parent_candidate_id: parent.map(String::from),
                    generation_hop: if parent.is_some() { 1 } else { 0 },
                    recipe: None,
                })
                .unwrap();
        }
        store.stage_pick("Char_Home_Default", "c_draft").unwrap();
        drop(store);

        let snap1 = handle_studio_snapshot(dir.path()).unwrap();
        let slot1 = snap1
            .slots
            .iter()
            .find(|s| s.id == "Char_Home_Default")
            .unwrap();
        assert!(slot1.has_unreviewed_refine);

        let mut store = AtelierStore::open(dir.path()).unwrap();
        store.stage_pick("Char_Home_Default", "c_refined").unwrap();
        drop(store);

        let snap2 = handle_studio_snapshot(dir.path()).unwrap();
        let slot2 = snap2
            .slots
            .iter()
            .find(|s| s.id == "Char_Home_Default")
            .unwrap();
        assert!(!slot2.has_unreviewed_refine);
    }

    #[test]
    fn tagged_commands_reject_unknown_and_wrong_action_fields() {
        let ok_batch = serde_json::from_value::<BatchCommand>(json!({
            "action": "enqueue",
            "workspace_dir": "C:/tmp",
            "slot_id": "Char_Home_Default"
        }));
        assert!(ok_batch.is_ok());

        let bad_batch = serde_json::from_value::<BatchCommand>(json!({
            "action": "pause",
            "workspace_dir": "C:/tmp",
            "slot_id": "Char_Home_Default"
        }));
        assert!(bad_batch.is_err());

        let bad_review = serde_json::from_value::<ReviewCommand>(json!({
            "action": "summary",
            "workspace_dir": "C:/tmp",
            "picks": { "Char_Home_Default": "#1" }
        }));
        assert!(bad_review.is_err());

        let bad_presets = serde_json::from_value::<PlanCommand>(json!({
            "action": "list_presets",
            "unexpected": true
        }));
        assert!(bad_presets.is_err());
    }
}
