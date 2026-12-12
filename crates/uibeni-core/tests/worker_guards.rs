use image::{DynamicImage, ImageFormat};
use rusqlite::Connection;
use serde_json::json;
use std::{fs, io::Cursor, path::Path, thread, time::Duration};
use tempfile::tempdir;
use tiny_http::{Response, Server};
use uibeni_core::{
    config::RuntimeConfig,
    doctor::inspect_workspace,
    error::UibeniError,
    ingest::{ingest_candidates, IngestItem},
    service::{handle_batch, handle_review, BatchRequest, ReviewRequest, WorkerLauncher},
    store::{queue_db_path, AtelierStore, JobStatus},
    worker::{run_worker_until_idle, WorkerOptions},
};

const FREE_PROFILE: &str = "backend: novelai
base_caption: portrait
steps: 28
jitter_min_ms: 0
jitter_max_ms: 0
timeout_ms: 2000
";

fn atelier(ws: &Path, profile: &str) -> BatchRequest {
    fs::write(
        ws.join("uibeni.yaml"),
        "name: worker-guards\nslots:\n  - id: Anchor\n  - id: Hero\n    profile: profile.yaml\n",
    )
    .unwrap();
    fs::write(ws.join("profile.yaml"), profile).unwrap();
    BatchRequest {
        workspace_dir: ws.to_string_lossy().into_owned(),
        action: uibeni_core::service::BatchAction::Enqueue,
        slot_ids: Some(vec!["Hero".into()]),
        ..Default::default()
    }
}

fn png() -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(64, 64)
        .write_to(&mut bytes, ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn stage(ws: &Path, slot: &str) -> String {
    let path = ws.join("input.png");
    fs::write(&path, png()).unwrap();
    let item = IngestItem {
        slot_id: slot.into(),
        image_path: path.to_string_lossy().into_owned(),
        auto_stage: Some(true),
        ..Default::default()
    };
    let (report, _) = ingest_candidates(ws, &[item]).unwrap();
    report.items[0].candidate_id.clone()
}

fn offline() -> RuntimeConfig {
    RuntimeConfig::for_tests(
        "http://127.0.0.1:1".into(),
        Some("pst-test".into()),
        "http://127.0.0.1:1".into(),
    )
}

fn worker_opts() -> WorkerOptions {
    WorkerOptions {
        min_jitter_floor_ms: 0,
        enable_event_stream: false,
        ..Default::default()
    }
}

fn run_with_response(ws: &Path, on_request: impl FnOnce()) {
    let server = Server::http("127.0.0.1:0").unwrap();
    let runtime = RuntimeConfig::for_tests(
        format!("http://{}", server.server_addr()),
        Some("pst-test".into()),
        "http://127.0.0.1:1".into(),
    );
    thread::scope(|scope| {
        let worker = scope.spawn(|| run_worker_until_idle(ws, &runtime, &worker_opts()).unwrap());
        let req = server
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .expect("expected one generation");
        assert_eq!(req.url(), "/ai/generate-image");
        on_request();
        req.respond(Response::from_data(png())).unwrap();
        worker.join().unwrap();
        assert!(
            server.try_recv().unwrap().is_none(),
            "unexpected second submission"
        );
    });
}

#[test]
fn editing_a_profile_after_the_first_request_cannot_increase_the_approved_cost() {
    let tmp = tempdir().unwrap();
    let ws = tmp.path();
    let mut req = atelier(ws, FREE_PROFILE);
    req.samples_per_slot = Some(2);
    req.max_anlas = Some(0);
    let admitted = handle_batch(&req, &offline(), &WorkerLauncher::None).unwrap();
    assert_eq!(admitted["estimated_anlas"], 0);
    run_with_response(ws, || {
        fs::write(ws.join("profile.yaml"), FREE_PROFILE.replace("28", "40")).unwrap();
    });
    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    let jobs = store.list_jobs(None, None).unwrap();
    assert_eq!(jobs[0].status, JobStatus::Completed);
    assert_eq!(jobs[1].status, JobStatus::Failed);
    assert_eq!(jobs[1].error_code.as_deref(), Some("JOB_BUDGET_CHANGED"));
    assert_eq!(store.list_candidates("Hero", false).unwrap().len(), 1);
}

#[test]
fn legacy_jobs_recheck_cost_and_new_jobs_also_guard_prompt_and_static_image() {
    for (scenario, expected) in [
        ("legacy", "JOB_BUDGET_CHANGED"),
        ("prompt", "JOB_INPUT_CHANGED"),
        ("image", "JOB_INPUT_CHANGED"),
    ] {
        let tmp = tempdir().unwrap();
        let ws = tmp.path();
        let profile = format!("{FREE_PROFILE}img2img:\n  source: \"@image(ref.png)\"\n");
        fs::write(ws.join("ref.png"), png()).unwrap();
        let req = atelier(ws, &profile);
        handle_batch(&req, &offline(), &WorkerLauncher::None).unwrap();
        match scenario {
            "legacy" => {
                Connection::open(queue_db_path(ws))
                    .unwrap()
                    .execute("UPDATE jobs SET input_hash = NULL", [])
                    .unwrap();
                fs::write(ws.join("profile.yaml"), profile.replace("28", "40")).unwrap();
            }
            "prompt" => fs::write(
                ws.join("profile.yaml"),
                profile.replace("portrait", "new pose"),
            )
            .unwrap(),
            _ => fs::write(ws.join("ref.png"), b"replaced").unwrap(),
        }
        let report = run_worker_until_idle(ws, &offline(), &worker_opts()).unwrap();
        assert_eq!(report.failed, 1);
        let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
        let jobs = store.list_jobs(None, None).unwrap();
        assert_eq!(
            jobs[0].error_code.as_deref(),
            Some(expected),
            "{scenario}: {:?}",
            jobs[0]
        );
    }
}

#[test]
fn pause_survives_enqueue_and_review_and_is_rechecked_at_the_send_boundary() {
    let tmp = tempdir().unwrap();
    let ws = tmp.path();
    let req = atelier(ws, FREE_PROFILE);
    let mut store = AtelierStore::open(ws).unwrap();
    store.set_paused(true).unwrap();
    let launch = WorkerLauncher::RunInline(worker_opts());
    let res = handle_batch(&req, &offline(), &launch).unwrap();
    assert_eq!(res["worker_started"], false);
    let review = ReviewRequest {
        workspace_dir: req.workspace_dir.clone(),
        action: uibeni_core::service::ReviewAction::Decide,
        reroll_slots: Some(vec!["Hero".into()]),
        ..Default::default()
    };
    handle_review(&review, &offline(), &launch).unwrap();
    assert!(store.is_paused().unwrap());
    assert_eq!(store.queue_counts(None).unwrap().queued, 2);
    store.set_paused(false).unwrap();
    let job = store.claim_next_queued_job(None, None).unwrap().unwrap();
    store.set_paused(true).unwrap();
    for result in [
        store.mark_job_submitting(&job.id, None),
        store.mark_novelai_job_sending(&job.id, None),
    ] {
        assert!(matches!(result, Err(UibeniError::Backend { code, .. }) if code == "QUEUE_PAUSED"));
    }
    assert_eq!(
        store.get_job(&job.id).unwrap().unwrap().status,
        JobStatus::Queued
    );
    store.set_paused(false).unwrap();
    let candidate = stage(ws, "Hero");
    store.lock_pick("Hero", &candidate).unwrap();
    assert!(matches!(
        store.mark_novelai_job_sending(&job.id, None),
        Err(UibeniError::SlotLocked(_))
    ));
}

#[test]
fn a_failed_candidate_insert_keeps_the_received_original_and_its_job_id() {
    let tmp = tempdir().unwrap();
    let ws = tmp.path();
    let req = atelier(ws, FREE_PROFILE);
    handle_batch(&req, &offline(), &WorkerLauncher::None).unwrap();
    Connection::open(queue_db_path(ws)).unwrap().execute_batch(
        "CREATE TRIGGER fail_insert BEFORE INSERT ON candidates BEGIN SELECT RAISE(ABORT,'test write failure'); END;"
    ).unwrap();
    run_with_response(ws, || {});
    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    let job = store.list_jobs(None, None).unwrap().pop().unwrap();
    assert_eq!(job.status, JobStatus::Uncertain);
    assert_eq!(job.error_code.as_deref(), Some("RESULT_UNREGISTERED"));
    assert!(store.list_candidates("Hero", false).unwrap().is_empty());
    let report = inspect_workspace(ws).unwrap();
    assert_eq!(report.unregistered_originals.len(), 1);
    let rel = &report.unregistered_originals[0];
    assert!(rel.starts_with("candidates/Hero/"));
    assert!(rel.contains(&job.id));
    assert_eq!(fs::read(store.runtime_dir().join(rel)).unwrap(), png());
}

#[test]
fn recipe_tracks_the_winner_used_for_the_request_even_if_replaced_in_flight() {
    let tmp = tempdir().unwrap();
    let ws = tmp.path();
    let req = atelier(
        ws,
        &format!("{FREE_PROFILE}img2img:\n  source: \"@winner(Anchor)\"\n"),
    );
    let admitted = handle_batch(&req, &offline(), &WorkerLauncher::None).unwrap();
    assert_eq!(admitted["initial_waiting_anchor"], 1);
    let anchor = stage(ws, "Anchor");
    run_with_response(ws, || {
        stage(ws, "Anchor");
    });
    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    let sha = store.get_candidate(&anchor).unwrap().unwrap().sha256;
    let output = store.list_candidates("Hero", false).unwrap().pop().unwrap();
    assert_eq!(
        output.recipe.unwrap()["anchor_inputs"],
        json!([{"slot_id":"Anchor","candidate_id":anchor,"sha256":sha}])
    );
    let mut edit = AtelierStore::open(ws).unwrap();
    edit.stage_pick("Hero", &output.id).unwrap();
    let summary = || {
        uibeni_core::service::review_summary(&ReviewRequest {
            workspace_dir: ws.to_string_lossy().into_owned(),
            slot_id: Some("Hero".into()),
            compact: Some(true),
            ..Default::default()
        })
        .unwrap()
    };
    assert_eq!(summary()["slots"][0]["anchor_changed"], false);
    let source = ws.join("changed.png");
    DynamicImage::new_rgb8(128, 64).save(&source).unwrap();
    ingest_candidates(
        ws,
        &[IngestItem {
            slot_id: "Anchor".into(),
            image_path: source.to_string_lossy().into_owned(),
            auto_stage: Some(true),
            ..Default::default()
        }],
    )
    .unwrap();
    assert_eq!(summary()["slots"][0]["anchor_changed"], true);
}

#[test]
fn changed_comfy_workflows_do_not_submit_or_upload_anything() {
    let tmp = tempdir().unwrap();
    let ws = tmp.path();
    let req = atelier(
        ws,
        "backend: comfyui\nworkflow: graph.json\nbindings:\n  '1.inputs.image': '@image(base.png)'\n",
    );
    fs::write(ws.join("base.png"), png()).unwrap();
    let graph = r#"{"1":{"class_type":"LoadImage","inputs":{"image":"default.png"}}}"#;
    fs::write(ws.join("graph.json"), graph).unwrap();
    handle_batch(&req, &offline(), &WorkerLauncher::None).unwrap();
    fs::write(
        ws.join("graph.json"),
        graph.replace("LoadImage", "ChangedNode"),
    )
    .unwrap();
    let report = run_worker_until_idle(ws, &offline(), &worker_opts()).unwrap();
    assert_eq!(report.failed, 1);
    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    let job = store.list_jobs(None, None).unwrap().pop().unwrap();
    assert_eq!(job.error_code.as_deref(), Some("JOB_INPUT_CHANGED"));
    assert!(job.remote_job_id.is_none());
}

#[test]
fn a_failed_status_write_surfaces_the_error_and_releases_the_worker() {
    let tmp = tempdir().unwrap();
    let ws = tmp.path();
    let req = atelier(ws, FREE_PROFILE);
    handle_batch(&req, &offline(), &WorkerLauncher::None).unwrap();
    fs::write(
        ws.join("profile.yaml"),
        FREE_PROFILE.replace("portrait", "different"),
    )
    .unwrap();
    Connection::open(queue_db_path(ws))
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_status BEFORE UPDATE OF status ON jobs
         WHEN NEW.status='failed' BEGIN SELECT RAISE(ABORT,'status write failure'); END;",
        )
        .unwrap();
    let err = run_worker_until_idle(ws, &offline(), &worker_opts()).unwrap_err();
    assert!(err.to_string().contains("status write failure"), "{err}");
    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    assert!(!store.has_active_lease().unwrap());
    assert_eq!(store.queue_counts(None).unwrap().queued, 1);
}

#[test]
fn a_local_write_failure_after_the_response_is_not_a_failed_generation() {
    let tmp = tempdir().unwrap();
    let ws = tmp.path();
    let req = atelier(ws, FREE_PROFILE);
    handle_batch(&req, &offline(), &WorkerLauncher::None).unwrap();
    run_with_response(ws, || {
        fs::write(ws.join(".uibeni/candidates/Hero"), b"occupied").unwrap();
    });
    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    let job = store.list_jobs(None, None).unwrap().pop().unwrap();
    assert_eq!(job.status, JobStatus::Uncertain);
    assert_eq!(job.error_code.as_deref(), Some("RESULT_WRITE_FAILED"));
    assert_eq!(
        fs::read(ws.join(".uibeni/candidates/Hero")).unwrap(),
        b"occupied"
    );
}
