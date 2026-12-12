use serde_json::json;
use std::{fs, path::Path, thread, time::Duration};
use tempfile::tempdir;
use tiny_http::{Response, Server};
use uibeni_core::{
    cache::WorkspaceCacheEntry,
    config::RuntimeConfig,
    error::UibeniError,
    manifest::load_manifest,
    planner::resolve_slot_plan,
    profile::resolve_profile_graph,
    service::{
        handle_batch, handle_explain_plan, handle_plan, BatchRequest, ExplainPlanRequest,
        PlanRequest, WorkerLauncher,
    },
    store::{AtelierStore, JobStatus},
};

fn local_runtime() -> RuntimeConfig {
    RuntimeConfig::for_tests(
        "http://127.0.0.1:1".into(),
        None,
        "http://127.0.0.1:1".into(),
    )
}

fn setup_nai(ws: &Path, anchor: &str) {
    fs::write(
        ws.join("uibeni.yaml"),
        "name: Test\nslots:\n  - id: A\n    profile: a.yaml\n  - id: B\n    profile: b.yaml\n",
    )
    .unwrap();
    let profile = "backend: novelai\nmodel: nai-diffusion-5-full\nbase_caption: 'test'\n";
    fs::write(ws.join("a.yaml"), format!("{profile}{anchor}")).unwrap();
    fs::write(
        ws.join("b.yaml"),
        format!("{profile}reference_images:\n  - source: '@winner(A)'\n    strength: 0.5\n"),
    )
    .unwrap();
}

fn enqueue(ws: &Path, target: &str) -> BatchRequest {
    BatchRequest {
        action: uibeni_core::service::BatchAction::Enqueue,
        workspace_dir: ws.to_string_lossy().into_owned(),
        slot_ids: Some(vec![target.into()]),
        max_anlas: Some(50),
        ..Default::default()
    }
}

#[test]
fn profile_only_dependencies_have_the_same_depth_and_budget_from_plan_to_queue() {
    let dir = tempdir().unwrap();
    let ws = dir.path();
    setup_nai(ws, "");
    let req = enqueue(ws, "B");
    let plan = handle_plan(&PlanRequest {
        workspace_dir: req.workspace_dir.clone(),
        preflight: true,
        ..Default::default()
    })
    .unwrap();
    assert!(plan.preflight_issues.is_empty());
    assert_eq!(plan.anchor_slots, 1);
    assert_eq!(plan.max_depth, 1);
    assert!(plan.slots[0].is_anchor);
    assert_eq!(plan.slots[1].depends_on, ["A"]);
    let explanation = handle_explain_plan(&ExplainPlanRequest {
        workspace_dir: req.workspace_dir.clone(),
        slot_ids: req.slot_ids.clone(),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(explanation.slots[0].depth, 1);
    assert_eq!(explanation.slots[0].depends_on, ["A"]);
    assert_eq!(explanation.estimated_anlas_total, 5);
    let result = handle_batch(&req, &local_runtime(), &WorkerLauncher::None).unwrap();
    assert_eq!(result["initial_waiting_anchor"], 1);
    assert_eq!(result["jobs"][0]["depends_on"], json!(["A"]));
    assert_eq!(result["estimated_anlas"], 5);
    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    let jobs = store.list_jobs(None, None).unwrap();
    assert_eq!(jobs[0].input_hash.as_ref().unwrap().len(), 64);
}

#[test]
fn filtered_requests_cannot_hide_missing_or_cyclic_profile_anchors() {
    for (target, expected_code) in [("Missing", "UNKNOWN_DEPENDENCY"), ("B", "DEPENDENCY_CYCLE")] {
        let dir = tempdir().unwrap();
        let ws = dir.path();
        setup_nai(
            ws,
            &format!("img2img:\n  source: '@winner({target})'\n  strength: 0.5\n"),
        );
        let req = enqueue(ws, "B");
        let plan = handle_plan(&PlanRequest {
            workspace_dir: req.workspace_dir.clone(),
            slot_filter: Some("B".to_string()),
            preflight: true,
            ..Default::default()
        })
        .unwrap();
        assert!(
            plan.preflight_issues
                .iter()
                .any(|issue| issue.code == expected_code),
            "{:?}",
            plan.preflight_issues
        );
        let explain = handle_explain_plan(&ExplainPlanRequest {
            workspace_dir: req.workspace_dir.clone(),
            slot_ids: req.slot_ids.clone(),
            ..Default::default()
        })
        .unwrap_err();
        let enqueue_err = handle_batch(&req, &local_runtime(), &WorkerLauncher::None).unwrap_err();
        for err in [explain, enqueue_err] {
            match target {
                "Missing" => assert!(matches!(err, UibeniError::UnknownDependency { .. })),
                _ => assert!(matches!(err, UibeniError::DependencyCycle(_))),
            }
        }
        assert!(AtelierStore::open(ws)
            .unwrap()
            .list_jobs(None, None)
            .unwrap()
            .is_empty());
        let manifest = load_manifest(ws).unwrap();
        let mut graph = resolve_slot_plan(&manifest).unwrap();
        let original = graph.clone();
        assert!(resolve_profile_graph(
            ws,
            &manifest,
            &mut graph,
            &mut WorkspaceCacheEntry::default()
        )
        .is_err());
        assert_eq!(graph, original);
    }
}

fn setup_comfy(ws: &Path) {
    fs::write(
        ws.join("uibeni.yaml"),
        "name: Test\ndefault_profile: comfy.yaml\nslots:\n  - id: Test\n",
    )
    .unwrap();
    fs::write(
        ws.join("comfy.yaml"),
        "backend: comfyui\nworkflow: graph.json\nbindings:\n  '1.inputs.image': '@image(base.png)'\n",
    )
    .unwrap();
    fs::write(
        ws.join("graph.json"),
        r#"{"1":{"class_type":"LoadImage","inputs":{"image":"default.png"}}}"#,
    )
    .unwrap();
    fs::write(ws.join("base.png"), b"first input").unwrap();
}

#[test]
fn input_hash_tracks_native_workflow_and_static_bytes_but_not_transient_job_ids() {
    let dir = tempdir().unwrap();
    let ws = dir.path();
    setup_comfy(ws);
    let mut req = enqueue(ws, "Test");
    req.seed = Some(17);
    let get_hash = || {
        let result = handle_batch(&req, &local_runtime(), &WorkerLauncher::None).unwrap();
        let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
        store
            .get_job(result["jobs"][0]["id"].as_str().unwrap())
            .unwrap()
            .unwrap()
            .input_hash
            .unwrap()
    };
    let original = get_hash();
    fs::write(
        ws.join("graph.json"),
        r#"{"1":{"inputs":{"image":"default.png"},"class_type":"LoadImage"}}"#,
    )
    .unwrap();
    assert_eq!(get_hash(), original);
    fs::write(ws.join("base.png"), b"second input").unwrap();
    let changed = get_hash();
    assert_ne!(changed, original);
    fs::write(
        ws.join("graph.json"),
        r#"{"1":{"inputs":{"image":"default.png"},"class_type":"OtherNode"}}"#,
    )
    .unwrap();
    assert_ne!(get_hash(), changed);
}

#[test]
fn uncertain_comfy_job_is_preserved_on_queue_transport_or_schema_errors() {
    let dir = tempdir().unwrap();
    let ws = dir.path();
    setup_comfy(ws);
    let mut req = enqueue(ws, "Test");
    let result = handle_batch(&req, &local_runtime(), &WorkerLauncher::None).unwrap();
    let id = result["jobs"][0]["id"].as_str().unwrap();
    let mut store = AtelierStore::open(ws).unwrap();
    store.mark_job_submitting(id, None).unwrap();
    store.mark_job_running(id, Some("prompt"), None).unwrap();
    store
        .mark_job_uncertain(id, "UNCERTAIN", "test", None)
        .unwrap();
    let server = Server::http("127.0.0.1:0").unwrap();
    let rt = RuntimeConfig::for_tests(
        "http://127.0.0.1:1".into(),
        None,
        format!("http://{}", server.server_addr()),
    );
    let errors = [
        (503, "{}"),
        (200, "invalid JSON"),
        (200, "{}"),
        (200, r#"{"queue_running":[],"queue_pending":[[]]}"#),
    ];
    let mock = thread::spawn(move || {
        for (status, body) in errors {
            for (path, code, data) in [("/history/prompt", 200, "{}"), ("/queue", status, body)] {
                let request = server
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                assert_eq!(request.url(), path);
                request
                    .respond(Response::from_string(data).with_status_code(code))
                    .unwrap();
            }
        }
    });
    req.action = uibeni_core::service::BatchAction::Recover;
    for _ in errors {
        let report = handle_batch(&req, &rt, &WorkerLauncher::None).unwrap();
        assert_eq!(report["unrecoverable"][0]["job_id"], id);
        assert_eq!(report["marked_failed"], json!([]));
        assert_eq!(
            store.get_job(id).unwrap().unwrap().status,
            JobStatus::Uncertain
        );
    }
    mock.join().unwrap();
}
