use rusqlite::Connection;
use serde_json::{json, Value};
use std::{fs, path::Path};
use tempfile::{tempdir, TempDir};
use uibeni_core::{
    config::RuntimeConfig,
    error::{Result, UibeniError},
    service::{dispatch_batch_command, WorkerLauncher},
    store::{
        queue_db_path, AtelierStore, CandidateRecord, CropRect, JobStatus, ReviewDecisionTxInput,
    },
};

fn atelier() -> TempDir {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("uibeni.yaml"),
        "name: Batch\ndefault_profile: profile.yaml\nslots: [{id: A}, {id: B}]\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("profile.yaml"),
        "backend: novelai\nbase_caption: portrait\n",
    )
    .unwrap();
    dir
}

fn batch(ws: &Path, mut args: Value) -> Result<Value> {
    args["workspace_dir"] = json!(ws);
    dispatch_batch_command(
        serde_json::from_value(args)?,
        &RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        ),
        &WorkerLauncher::None,
    )
}

#[test]
fn dry_run_previews_real_overrides_anchor_waits_and_limits_without_creating_a_queue() {
    let dir = atelier();
    let ws = dir.path();
    fs::write(
        ws.join("profile.yaml"),
        r#"backend: novelai
model: nai-diffusion-5-full
base_caption: "portrait, {{mood}}"
reference_images:
  - source: "{{anchor}}"
    optional: true
"#,
    )
    .unwrap();
    let request = json!({
        "action":"enqueue", "slot_id":"B", "dry_run":true,
        "seed":10, "slot_seeds":{"B":21}, "samples_per_slot":2, "max_images":2,
        "vars_override":{"mood":"relaxed","anchor":"@winner(A)"},
        "params_override":{"scale":5.5}, "auto_lock":true
    });
    let preview = batch(ws, request.clone()).unwrap();
    assert_eq!(preview["planned_images"], 2);
    assert_eq!(preview["planned_jobs"], 2);
    assert_eq!(preview["initial_waiting_anchor"], 2);
    assert_eq!(preview["auto_stage"], true);
    assert_eq!(preview["slots"][0]["seed"], 21);
    assert_eq!(preview["slots"][0]["waiting_for"], json!(["A"]));
    let compiled = &preview["slots"][0]["compiled"];
    assert_eq!(compiled["base_caption"], "portrait, relaxed");
    assert_eq!(compiled["scale"], 5.5);
    assert_eq!(preview["worker_started"], false);
    let mut limited = request.clone();
    limited["max_images"] = json!(1);
    assert!(matches!(
        batch(ws, limited),
        Err(UibeniError::BatchLimitExceeded { .. })
    ));
    let mut paid = request.clone();
    paid["params_override"]["width"] = json!(1536);
    paid["params_override"]["height"] = json!(1536);
    paid["max_anlas"] = json!(0);
    assert!(matches!(
        batch(ws, paid),
        Err(UibeniError::BudgetExceeded { .. })
    ));
    assert!(!ws.join(".uibeni").exists());

    let mut request = request;
    request["compact"] = json!(true);
    let compact = batch(ws, request.clone()).unwrap();
    assert!(compact["slots"][0].get("compiled").is_none());
    assert_eq!(compact["estimated_anlas"], preview["estimated_anlas"]);
    request["dry_run"] = json!(false);
    let actual = batch(ws, request).unwrap();
    assert_eq!(actual["enqueued"], preview["planned_jobs"]);
    assert_eq!(
        actual["initial_waiting_anchor"],
        preview["initial_waiting_anchor"]
    );
    assert_eq!(actual["estimated_anlas"], preview["estimated_anlas"]);
    for (idx, job) in actual["jobs"].as_array().unwrap().iter().enumerate() {
        assert_eq!(job["seed"], 21 + idx);
        assert_eq!(job["depends_on"], preview["slots"][0]["waiting_for"]);
        assert!(job.get("params_override").is_none());
    }
}

#[test]
fn empty_selectors_and_zero_images_never_expand_to_work_or_bulk_cancellation() {
    let dir = atelier();
    let run = |args| batch(dir.path(), args);
    let admitted = run(json!({"action": "enqueue"})).unwrap();
    assert_eq!(admitted["enqueued"], 2);
    let id = admitted["jobs"][0]["id"].as_str().unwrap();
    let mut store = AtelierStore::open(dir.path()).unwrap();
    store.mark_job_submitting(id, None).unwrap();
    store
        .mark_job_uncertain(id, "TIMEOUT", "unknown", None)
        .unwrap();
    let rev = store.studio_rev().unwrap();
    for action in ["enqueue", "refine", "cancel", "recover"] {
        for mut args in [
            json!({"slot_id":"  "}),
            json!({"slot_ids":[]}),
            json!({"slot_ids":[" \t "]}),
        ] {
            args["action"] = json!(action);
            if action == "recover" {
                args["acknowledge_discard"] = json!(true);
            }
            let error = run(args).unwrap_err();
            assert!(error.to_string().contains("slot_id"), "{error}");
        }
    }
    assert!(matches!(
        run(json!({"action":"enqueue", "slot_id":"A", "max_images":0})),
        Err(UibeniError::BatchLimitExceeded {
            requested: 1,
            max_images: 0
        })
    ));
    assert!(
        run(json!({"action":"enqueue", "slot_id":"B", "samples_per_slot":0}))
            .unwrap_err()
            .to_string()
            .contains("samples_per_slot")
    );
    assert_eq!(store.studio_rev().unwrap(), rev);
    let counts = store.queue_counts(None).unwrap();
    assert_eq!(counts.queued, 1);
    assert_eq!(counts.uncertain, 1);
    let cancelled = run(json!({"action":"cancel"})).unwrap();
    assert_eq!(cancelled["cancelled_pending"], 1);
    assert_eq!(cancelled["counts"]["uncertain"], 1);
}

#[test]
fn status_filters_the_batch_and_slots_before_selecting_the_newest_matching_jobs() {
    let dir = atelier();
    let run = |args| batch(dir.path(), args);
    let admitted = run(json!({"action":"enqueue","samples_per_slot":9})).unwrap();
    let bid = &admitted["batch_id"];
    run(json!({"action":"enqueue","slot_id":"A"})).unwrap();
    let db = Connection::open(queue_db_path(dir.path())).unwrap();
    db.execute(
        "UPDATE jobs SET status = CASE sample_index
             WHEN 1 THEN 'queued' WHEN 2 THEN 'failed' WHEN 3 THEN 'waiting_anchor'
             WHEN 4 THEN 'submitting' WHEN 5 THEN 'running' WHEN 6 THEN 'cancelling'
             WHEN 7 THEN 'completed' WHEN 8 THEN 'uncertain' ELSE 'cancelled' END
         WHERE slot_id='A' AND batch_id=?1",
        [bid.as_str().unwrap()],
    )
    .unwrap();

    // Bad diagnostic bytes outside the requested page should never be decoded.
    db.execute(
        "UPDATE jobs SET diagnostic_json = X'FF' WHERE slot_id='B' OR sample_index = 1",
        [],
    )
    .unwrap();
    let page = run(json!({
        "action":"status","batch_id":bid,"slot_id":" A ","slot_ids":["A"],
        "status":" Active ","limit":2
    }))
    .unwrap();
    assert_eq!(page["total_jobs"], 5);
    assert_eq!(page["status_filter"], "active");
    assert_eq!(page["truncated"], true);
    assert_eq!(page["counts"]["uncertain"], 1);
    assert_eq!(page["counts"]["queued"], 1);
    assert_eq!(page["counts"]["waiting_anchor"], 1);
    assert_eq!(page["counts"]["cancelled"], 1);
    let jobs = page["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0]["sample_index"], 5);
    assert_eq!(jobs[1]["sample_index"], 6);
    let failed = run(json!({
        "action":"status","batch_id":bid,"slot_id":"A","status":"failed","limit":3
    }))
    .unwrap();
    assert_eq!(failed["total_jobs"], 1);
    assert_eq!(failed["truncated"], false);
    assert_eq!(failed["jobs"][0]["sample_index"], 2);
    assert_eq!(failed["counts"], page["counts"]);
    let empty = run(json!({"action":"status","slot_id":"  "})).unwrap();
    assert_eq!(empty["total_jobs"], 0);
    assert_eq!(empty["jobs"], json!([]));
}

#[test]
fn auto_lock_only_allows_its_own_later_samples_until_a_manual_lock() {
    let dir = atelier();
    let mut store = AtelierStore::open(dir.path()).unwrap();
    let request = json!({
        "action":"enqueue", "slot_id":"A", "auto_lock":true, "samples_per_slot":3
    });
    let first = batch(dir.path(), request.clone()).unwrap();
    let other = batch(dir.path(), request).unwrap();
    let jobs = store.list_jobs(first["batch_id"].as_str(), None).unwrap();
    let other_jobs = store.list_jobs(other["batch_id"].as_str(), None).unwrap();
    let complete = |store: &mut AtelierStore, sample: usize, id: &str| {
        let job = &jobs[sample];
        store.mark_novelai_job_sending(&job.id, None).unwrap();
        store
            .complete_job_with_candidate(
                &job.id,
                &CandidateRecord {
                    id: id.into(),
                    slot_id: job.slot_id.clone(),
                    job_id: Some(job.id.clone()),
                    backend: job.backend.clone(),
                    profile_path: job.profile_path.clone(),
                    file_rel_path: format!("candidates/A/{id}.png"),
                    sha256: id.into(),
                    width: 64,
                    height: 64,
                    seed: job.seed,
                    rejected: false,
                    meta: json!({}),
                    created_at: job.created_at,
                    dhash: None,
                    sharpness: None,
                    stage: job.stage.clone(),
                    parent_candidate_id: None,
                    generation_hop: 0,
                    recipe: None,
                },
            )
            .unwrap();
    };

    complete(&mut store, 0, "winner");
    let rev = store.studio_rev().unwrap();
    let preview = batch(
        dir.path(),
        json!({"action":"enqueue","slot_id":"A","dry_run":true}),
    )
    .unwrap();
    assert_eq!(preview["slots"][0]["would_unlock"], true);
    assert_eq!(preview["slots"][0]["selection"]["candidate_id"], "winner");
    assert_eq!(store.studio_rev().unwrap(), rev);
    let crop = CropRect {
        x: 0.,
        y: 0.,
        w: 0.75,
        h: 1.,
    };
    store.set_slot_crop("A", Some(crop.clone())).unwrap();
    store
        .apply_review_decision(&ReviewDecisionTxInput {
            crops: [("A".into(), Some(crop.clone()))].into(),
            ..Default::default()
        })
        .unwrap();
    assert!(matches!(
        store.mark_novelai_job_sending(&other_jobs[1].id, None),
        Err(UibeniError::SlotLocked(_))
    ));
    complete(&mut store, 1, "alternate");
    assert_eq!(store.get_selection("A").unwrap().crop, Some(crop));
    assert_eq!(
        store.get_selection("A").unwrap().state.candidate_id(),
        Some("winner")
    );
    for chosen in ["winner", "alternate"] {
        store.lock_pick("A", chosen).unwrap();
        for job in [&jobs[2], &other_jobs[2]] {
            assert!(matches!(
                store.mark_novelai_job_sending(&job.id, None),
                Err(UibeniError::SlotLocked(_))
            ));
            assert_eq!(
                store.get_job(&job.id).unwrap().unwrap().status,
                JobStatus::Queued
            );
        }
        assert_eq!(
            store.get_selection("A").unwrap().state.candidate_id(),
            Some(chosen)
        );
    }
}
