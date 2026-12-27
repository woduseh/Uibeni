pub mod batch;
pub(crate) mod changes;
pub use changes::PublishState;
pub mod commands;
pub mod plan;
pub mod review;
pub mod studio;

pub use batch::{handle_batch, BatchRequest};
pub use commands::{
    dispatch_batch_command, dispatch_env_command, dispatch_plan_command, dispatch_review_command,
    BatchAction, BatchCommand, EnvCommand, ExportRequest, PlanCommand, ReviewAction, ReviewCommand,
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
    studio_db_fingerprint, studio_db_rev, studio_revision_and_fingerprint, GcReport,
    StudioCandidateView, StudioQueueSummary, StudioSlotView, StudioSnapshot,
};

use crate::{
    comfyui::ComfyUiClient,
    config::{validate_http_base_url, RuntimeConfig, TokenSource},
    error::{Result, UibeniError},
    export::{export_workspace, ExportOptions, ExportReport},
    novelai::NovelAiClient,
    worker::WorkerOptions,
};
use serde_json::{json, Value};
use std::{path::Path, thread};

pub const MAX_WAIT_MS: u64 = 3_600_000;

pub(crate) fn merge_slot_ids(
    slot_id: Option<&str>,
    slot_ids: Option<&[String]>,
) -> Option<Vec<String>> {
    // Only omission selects the default scope. An empty template substitution
    // must not turn a single-slot operation into a sweep of the whole atelier.
    if slot_id.is_none() && slot_ids.is_none() {
        return None;
    }
    let mut out = Vec::new();
    if let Some(id) = slot_id.map(str::trim).filter(|s| !s.is_empty()) {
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

pub fn handle_env(cmd: &EnvCommand, runtime: &RuntimeConfig) -> Result<Value> {
    let raw_url = match cmd {
        EnvCommand::Status { comfyui_url, .. } | EnvCommand::InspectComfyui { comfyui_url, .. } => {
            comfyui_url.as_deref()
        }
    };
    let comfy_url = match raw_url {
        Some(raw) if !raw.trim().is_empty() => validate_http_base_url(raw)?,
        _ => runtime.comfyui_url.clone(),
    };

    match cmd {
        EnvCommand::Status { target, .. } => {
            let target = target
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase)
                .unwrap_or_else(|| "all".to_string());
            let (probe_nai, probe_comfy) = match target.as_str() {
                "all" => (true, true),
                "novelai" => (true, false),
                "comfyui" => (false, true),
                other => {
                    return Err(UibeniError::Manifest(format!(
                        "unsupported uibeni_env target '{other}' (expected 'all', 'novelai', or 'comfyui')"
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

            Ok(json!({
                "novelai": nai_json,
                "comfyui": comfy_json,
            }))
        }
        EnvCommand::InspectComfyui { node_classes, .. } => {
            let comfy_client =
                ComfyUiClient::new(comfy_url, runtime.comfyui_auth_header.clone(), 30_000);
            let report = comfy_client.inspect_environment(node_classes.as_deref())?;
            Ok(serde_json::to_value(report)?)
        }
    }
}

pub fn handle_export(req: &ExportRequest) -> Result<ExportReport> {
    let slot_ids = merge_slot_ids(req.slot_id.as_deref(), req.slot_ids.as_deref());
    let mut report = export_workspace(
        Path::new(&req.workspace_dir),
        &ExportOptions {
            target_dir: req.target_dir.clone(),
            target: req.target.clone(),
            include_staged: req.include_staged,
            dry_run: req.dry_run,
            slot_ids,
            force: req.force,
            overwrite_external: req.overwrite_external,
            prune_orphans: req.prune_orphans,
            write_lockfile: req.write_lockfile,
        },
    )?;
    // The filter applies only to the handoff. Never drop unchanged files from
    // the ledger, the lockfile or the checks for edits at the destination.
    if req.changed_only {
        report.items.retain(|item| item.status != "unchanged");
    }
    Ok(report)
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
    use std::{collections::BTreeMap, time::Duration};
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
            &EnvCommand::Status {
                target: Some("novelai".into()),
                comfyui_url: None,
            },
            &runtime,
        )
        .unwrap();
        assert_eq!(nai_only["novelai"]["reachable"], json!(true));
        assert_eq!(nai_only["comfyui"], json!({ "skipped": true }));
        assert_eq!(nai_hits.load(Ordering::SeqCst), 1);
        assert_eq!(comfy_hits.load(Ordering::SeqCst), 0);

        let comfy_only = handle_env(
            &EnvCommand::Status {
                target: Some("comfyui".into()),
                comfyui_url: None,
            },
            &runtime,
        )
        .unwrap();
        assert_eq!(comfy_only["novelai"], json!({ "skipped": true }));
        assert_eq!(comfy_only["comfyui"]["reachable"], json!(true));
        assert_eq!(nai_hits.load(Ordering::SeqCst), 1);
        assert_eq!(comfy_hits.load(Ordering::SeqCst), 1);

        let bad_target = handle_env(
            &EnvCommand::Status {
                target: Some("unknown".into()),
                comfyui_url: None,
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
                profile: Some("profiles/nai.yaml".into()),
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

    #[test]
    fn explain_plan_zero_false_positives_across_all_starter_presets() {
        for preset in [InitPreset::NaiV5, InitPreset::Comfyui] {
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
base_caption: "1girl, longhair, smile, -smile, totally_nonexistent_booru_xyz, 1.3::soft lighting"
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
        assert!(!codes.contains(&"UNKNOWN_DANBOORU_TAG"), "got {codes:?}");
        assert!(codes.contains(&"UNCLOSED_WEIGHT_BLOCK"), "got {codes:?}");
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

        let rpc_out = dispatch_rpc(RpcRequest::Review(Box::new(ReviewCommand::Unreject {
            workspace_dir: ws_str,
            slot_id: "Char_Home_Default".into(),
            candidate_id: Some("#X1".into()),
            candidate_ids: None,
        })))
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
    fn batch_admission_rechecks_sweeps_refine_parents_and_explicit_locks_in_one_commit() {
        use crate::{
            ingest::{ingest_candidates, IngestItem},
            manifest::SelectionState,
            store::CropRect,
        };

        let dir = tempdir().unwrap();
        let ws = dir.path();
        init_workspace_with_options(ws, "Batch", None, InitPreset::NaiV5).unwrap();
        let first = "Char_Home_Default";
        let last = "Char_Home_Smile";
        let image = ws.join("sample.png");
        image::RgbImage::new(16, 16).save(&image).unwrap();
        let items = [first, last, last].map(|slot| IngestItem {
            slot_id: slot.into(),
            image_path: image.to_string_lossy().into_owned(),
            ..Default::default()
        });
        let (report, _) = ingest_candidates(ws, &items).unwrap();
        let ids: Vec<_> = report
            .items
            .iter()
            .map(|i| i.candidate_id.as_str())
            .collect();
        let mut store = AtelierStore::open(ws).unwrap();
        let mut reviewer = AtelierStore::open(ws).unwrap();
        let mut req = BatchRequest {
            workspace_dir: ws.to_string_lossy().into_owned(),
            action: BatchAction::Enqueue,
            ..Default::default()
        };
        let prepare = |store: &AtelierStore, req: &BatchRequest| {
            let picks = store.list_selections().unwrap();
            let prepared = batch::prepare_batch_jobs(ws, req, &picks).unwrap().unwrap();
            (prepared.jobs, picks)
        };

        let (jobs, picks) = prepare(&store, &req);
        reviewer.lock_pick(first, ids[0]).unwrap();
        let rev = store.studio_rev().unwrap();
        assert!(store
            .enqueue_prepared_batch(&[], &jobs, Some(&picks))
            .is_err());
        assert_eq!(store.studio_rev().unwrap(), rev);

        req.slot_ids = Some(vec![first.into(), last.into()]);
        let (jobs, picks) = prepare(&store, &req);
        reviewer.lock_pick(last, ids[1]).unwrap();
        assert!(store
            .enqueue_prepared_batch(&[], &jobs, Some(&picks))
            .is_err());
        let rev = store.studio_rev().unwrap();
        for decision in [
            crate::store::ReviewDecisionTxInput {
                reroll_slots: req.slot_ids.clone().unwrap(),
                reroll_jobs: jobs,
                ..Default::default()
            },
            crate::store::ReviewDecisionTxInput {
                unstages: vec![first.into(), last.into()],
                ..Default::default()
            },
        ] {
            assert!(store
                .apply_prepared_review_decision(&decision, Some(&picks))
                .is_err());
        }
        assert_eq!(store.studio_rev().unwrap(), rev);
        assert!(store.list_jobs(None, None).unwrap().is_empty());
        assert!(matches!(
            store.get_selection(first).unwrap().state,
            SelectionState::Locked { .. }
        ));
        assert!(matches!(
            store.get_selection(last).unwrap().state,
            SelectionState::Locked { .. }
        ));

        reviewer.unlock_slot(last).unwrap();
        req.slot_ids = None;
        req.action = BatchAction::Refine;
        req.profile = Some("profiles/nai_v5.yaml".into());
        let (jobs, picks) = prepare(&store, &req);
        assert_eq!(jobs[0].parent_candidate_id.as_deref(), Some(ids[1]));
        reviewer.stage_pick(last, ids[2]).unwrap();
        assert!(store
            .enqueue_prepared_batch(&[], &jobs, Some(&picks))
            .is_err());
        assert!(store.list_jobs(None, None).unwrap().is_empty());

        // An intentional rerender of an existing lock is still allowed. A
        // concurrent crop-only change must not be overwritten or block it.
        req.action = BatchAction::Enqueue;
        req.slot_ids = Some(vec![first.into()]);
        let (jobs, picks) = prepare(&store, &req);
        let crop = CropRect {
            x: 0.,
            y: 0.,
            w: 0.75,
            h: 1.,
        };
        reviewer.set_slot_crop(first, Some(crop.clone())).unwrap();
        store
            .enqueue_prepared_batch(&[], &jobs, Some(&picks))
            .unwrap();
        let now = store.get_selection(first).unwrap();
        assert_eq!(now.crop, Some(crop));
        assert_eq!(
            now.state,
            SelectionState::Staged {
                candidate_id: ids[0].into()
            }
        );
        assert_eq!(
            store.get_selection(last).unwrap().state.candidate_id(),
            Some(ids[2])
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

        let bad_doctor = serde_json::from_value::<PlanCommand>(json!({
            "action": "doctor",
            "workspace_dir": "C:/tmp",
            "unexpected": true
        }));
        assert!(bad_doctor.is_err());
    }

    #[test]
    fn inline_slot_params_and_ephemeral_vars_bindings_overrides_compile_and_enqueue() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("profiles")).unwrap();
        std::fs::create_dir_all(dir.path().join("workflows")).unwrap();
        std::fs::create_dir_all(dir.path().join("refs")).unwrap();
        let tiny_png = [
            137u8, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 2, 0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 8, 215, 99, 248, 207,
            192, 0, 0, 3, 1, 1, 0, 24, 221, 141, 176, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ];
        std::fs::write(dir.path().join("refs/alt.png"), tiny_png).unwrap();
        std::fs::write(
            dir.path().join("profiles/nai.yaml"),
            r#"backend: novelai
model: nai-diffusion-5-full
width: 768
height: 1152
steps: 24
base_caption: "1girl, {{mood}}, {{scene}}"
reference_images:
  - source: "{{anchor}}"
    optional: true
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("workflows/t2i.json"),
            r#"{
  "3": { "class_type": "KSampler", "inputs": { "positive": ["6", 0], "negative": ["7", 0], "seed": 1, "steps": 20 } },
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
  "6.inputs.text": "1girl, {{mood}}"
  "3.inputs.seed": "@seed"
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("uibeni.yaml"),
            r#"version: 1
name: override-test
default_profile: profiles/nai.yaml
slots:
  - id: Anchor_Ref
    role: reference
    vars:
      mood: calm
      scene: studio
  - id: Child_Nai
    role: inline
    vars:
      mood: smile
      scene: classroom
      anchor: "@winner(Anchor_Ref)"
    params:
      steps: 28
      extra_params:
        dynamic_thresholding: true
  - id: Child_Comfy
    role: inline
    profile: profiles/comfy.yaml
    vars:
      mood: neutral
"#,
        )
        .unwrap();

        let explain = handle_explain_plan(&ExplainPlanRequest {
            workspace_dir: dir.path().to_string_lossy().to_string(),
            slot_ids: Some(vec!["Child_Nai".into()]),
            lint_tags: false,
            ..Default::default()
        })
        .unwrap();
        match explain.slots[0].compiled.as_ref().unwrap() {
            CompiledSlotSpec::Novelai {
                steps,
                extra_params,
                ..
            } => {
                assert_eq!(*steps, 28);
                assert_eq!(extra_params.get("dynamic_thresholding"), Some(&json!(true)));
            }
            _ => panic!("expected NovelAI spec"),
        }
        assert_eq!(explain.slots[0].depends_on, vec!["Anchor_Ref".to_string()]);

        let runtime = RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        );

        // Ephemeral vars_override swaps @winner(Anchor_Ref) -> @image(refs/alt.png),
        // so Child_Nai enqueues immediately as Queued instead of WaitingAnchor!
        let enq_nai = handle_batch(
            &BatchRequest {
                workspace_dir: dir.path().to_string_lossy().to_string(),
                action: BatchAction::Enqueue,
                slot_id: Some("Child_Nai".into()),
                vars_override: Some(BTreeMap::from([
                    ("anchor".into(), "@image(refs/alt.png)".into()),
                    ("mood".into(), "excited".into()),
                ])),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        assert_eq!(enq_nai["initial_queued"], json!(1));
        assert_eq!(enq_nai["initial_waiting_anchor"], json!(0));
        assert_eq!(enq_nai["jobs"][0]["depends_on"], json!([]));

        // Ephemeral bindings_override patches ComfyUI workflow prompt without editing profiles/comfy.yaml
        let enq_comfy = handle_batch(
            &BatchRequest {
                workspace_dir: dir.path().to_string_lossy().to_string(),
                action: BatchAction::Enqueue,
                slot_id: Some("Child_Comfy".into()),
                bindings_override: Some(BTreeMap::from([(
                    "6.inputs.text".into(),
                    json!("1girl, moonlight, serene"),
                )])),
                ..Default::default()
            },
            &runtime,
            &WorkerLauncher::None,
        )
        .unwrap();
        assert_eq!(enq_comfy["initial_queued"], json!(1));
        assert_eq!(
            enq_comfy["jobs"][0]["params_override"]["bindings"]["6.inputs.text"],
            json!("1girl, moonlight, serene")
        );
    }
}
