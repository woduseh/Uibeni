use base64::{engine::general_purpose::STANDARD as B64, Engine};
use image::{DynamicImage, GenericImageView, ImageFormat, Rgba};
use serde_json::{json, Value};
use std::{
    fs,
    io::{Cursor, Write},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread,
};
use tempfile::tempdir;
use tiny_http::{Header, Response, Server};
use uibeni_core::{
    config::RuntimeConfig,
    error::UibeniError,
    service::{
        handle_batch, handle_env, handle_plan_with_runtime, handle_review, BatchRequest,
        EnvCommand, PlanRequest, ReviewRequest, WorkerLauncher,
    },
    store::{AtelierStore, JobStatus, NewJobInput},
    worker::WorkerOptions,
};

fn make_png_bytes(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(w, h, Rgba(rgba));
    let mut cur = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img)
        .write_to(&mut cur, ImageFormat::Png)
        .unwrap();
    cur.into_inner()
}

fn zip_single_png(png: &[u8]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        writer.start_file("image_0.png", opts).unwrap();
        writer.write_all(png).unwrap();
        writer.finish().unwrap();
    }
    buf.into_inner()
}

fn fast_worker_launcher() -> WorkerLauncher {
    WorkerLauncher::RunInline(WorkerOptions {
        lease_ttl_ms: 15_000,
        heartbeat_interval_ms: 200,
        min_jitter_floor_ms: 0,
    })
}

#[test]
fn novelai_fake_server_budget_zip_contact_sheet_precise_ref_and_uncertain() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", server.server_addr());

    let gen_hits = Arc::new(AtomicUsize::new(0));
    let fail_next = Arc::new(AtomicBool::new(false));
    let captured_payloads: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));

    let gen_hits_bg = Arc::clone(&gen_hits);
    let fail_next_bg = Arc::clone(&fail_next);
    let captured_bg = Arc::clone(&captured_payloads);
    let stop_bg = Arc::clone(&stop);

    let sample_zip = zip_single_png(&make_png_bytes(320, 480, [200, 120, 150, 255]));

    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            let Ok(Some(mut req)) = server.recv_timeout(std::time::Duration::from_millis(50))
            else {
                continue;
            };
            let url = req.url().to_string();
            if url == "/user/subscription" {
                let body = json!({
                    "tier": 3,
                    "active": true,
                    "trainingStepsLeft": {
                        "fixedTrainingStepsLeft": 10000,
                        "purchasedTrainingSteps": 500
                    },
                    "usage": {
                        "percent": 4.5,
                        "isNegative": false,
                        "timeUntilNextPercent": 120
                    }
                })
                .to_string();
                let resp = Response::from_string(body)
                    .with_header(Header::from_bytes("Content-Type", "application/json").unwrap());
                let _ = req.respond(resp);
            } else if url == "/ai/generate-image" {
                gen_hits_bg.fetch_add(1, Ordering::SeqCst);
                let mut raw = String::new();
                let _ = req.as_reader().read_to_string(&mut raw);
                if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                    captured_bg.lock().unwrap().push(val);
                }
                if fail_next_bg.swap(false, Ordering::SeqCst) {
                    let resp = Response::from_string(r#"{"message":"upstream exploded"}"#)
                        .with_status_code(502);
                    let _ = req.respond(resp);
                } else {
                    let resp = Response::from_data(sample_zip.clone()).with_header(
                        Header::from_bytes("Content-Type", "application/zip").unwrap(),
                    );
                    let _ = req.respond(resp);
                }
            } else {
                let _ = req.respond(Response::from_string("not found").with_status_code(404));
            }
        }
    });

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::create_dir_all(ws.join("profiles")).unwrap();
    fs::write(
        ws.join("uibeni.yaml"),
        r#"
version: 1
name: nai-integration
default_profile: profiles/nai-v45-ref.yaml
axes:
  emotion:
    - id: default
      fields: { tags: "neutral" }
    - id: smile
      fields: { tags: "smile" }
rules:
  - id_template: "Hina_{{emotion.id}}"
    matrix: { emotion: all }
    vars:
      emotion_tags: "{{emotion.tags}}"
      anchor: "@winner(Hina_default)"
"#,
    )
    .unwrap();
    fs::write(
        ws.join("profiles/nai-v45-ref.yaml"),
        r#"
backend: novelai
model: nai-diffusion-4-5-full
width: 832
height: 1216
steps: 28
jitter_min_ms: 0
jitter_max_ms: 0
base_caption: "1girl, {{emotion_tags}}"
reference_images:
  - source: "{{anchor}}"
    strength: 0.65
    optional: true
"#,
    )
    .unwrap();

    let runtime = RuntimeConfig::for_tests(
        base_url.clone(),
        Some("pst-fake-token".to_string()),
        "http://127.0.0.1:1".to_string(),
    );

    let env_status = handle_env(&EnvCommand::default(), &runtime).unwrap();
    assert_eq!(env_status["novelai"]["account"]["tier"], json!("Opus"));
    assert_eq!(env_status["comfyui"]["reachable"], json!(false));

    let blocked = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_ids: Some(vec!["Hina_smile".into()]),
            samples_per_slot: Some(1),
            max_anlas: Some(0),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap_err();
    assert!(matches!(
        blocked,
        UibeniError::BudgetExceeded {
            estimated_anlas: 5,
            max_anlas: 0,
            ..
        }
    ));
    assert_eq!(gen_hits.load(Ordering::SeqCst), 0);

    let batch_res = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_ids: Some(vec!["Hina_default".into(), "Hina_smile".into()]),
            samples_per_slot: Some(1),
            max_anlas: Some(5),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(batch_res["counts"]["completed"], json!(1));
    assert_eq!(batch_res["counts"]["waiting_anchor"], json!(1));
    assert_eq!(gen_hits.load(Ordering::SeqCst), 1);

    let sheet = handle_review(
        &ReviewRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::ReviewAction::ContactSheet,
            slot_id: Some("Hina_default".into()),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    let sheet_path = sheet["sheet_path"].as_str().unwrap();
    assert!(fs::metadata(sheet_path).unwrap().len() > 100);

    let staged = handle_review(
        &ReviewRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::ReviewAction::Decide,
            picks: Some(std::collections::BTreeMap::from([(
                "Hina_default".into(),
                "#1".into(),
            )])),
            crops: Some(std::collections::BTreeMap::from([(
                "Hina_default".into(),
                Some(uibeni_core::store::CropRect {
                    x: 0.0,
                    y: 0.05,
                    w: 1.0,
                    h: 0.8,
                }),
            )])),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(staged["staged_count"], json!(1));
    assert_eq!(staged["cropped_count"], json!(1));
    assert_eq!(staged["promoted_waiting_jobs"], json!(1));
    assert_eq!(gen_hits.load(Ordering::SeqCst), 2);

    let mega = handle_review(
        &ReviewRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::ReviewAction::ContactSheet,
            max_slots_per_sheet: Some(4),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(mega["total_slots"], json!(2));
    assert_eq!(mega["page_count"], json!(1));
    let mega_path = mega["sheets"][0]["sheet_path"].as_str().unwrap();
    assert!(fs::metadata(mega_path).unwrap().len() > 100);

    let payloads = captured_payloads.lock().unwrap();
    assert_eq!(payloads.len(), 2);
    assert!(payloads[0]["parameters"]
        .get("director_reference_images")
        .is_none());
    let ref_b64 = payloads[1]["parameters"]["director_reference_images"][0]
        .as_str()
        .unwrap();
    let ref_png = B64.decode(ref_b64).unwrap();
    assert_eq!(
        image::load_from_memory(&ref_png).unwrap().dimensions(),
        (1024, 1536)
    );
    drop(payloads);

    fail_next.store(true, Ordering::SeqCst);
    let uncertain_res = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_ids: Some(vec!["Hina_default".into()]),
            samples_per_slot: Some(1),
            max_anlas: Some(0),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(uncertain_res["counts"]["uncertain"], json!(1));
    assert_eq!(gen_hits.load(Ordering::SeqCst), 3);

    let rec_preview = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Recover,
            acknowledge_discard: Some(false),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(rec_preview["unrecoverable"].as_array().unwrap().len(), 1);
    assert_eq!(gen_hits.load(Ordering::SeqCst), 3);

    let rec_discard = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Recover,
            acknowledge_discard: Some(true),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(rec_discard["marked_failed"].as_array().unwrap().len(), 1);
    assert_eq!(gen_hits.load(Ordering::SeqCst), 3);

    let smile_staged = handle_review(
        &ReviewRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::ReviewAction::StagePick,
            slot_id: Some("Hina_smile".into()),
            candidate_id: Some("#1".into()),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    let smile_cid = smile_staged["selection"]["state"]["candidate_id"]
        .as_str()
        .unwrap()
        .to_string();

    let reroll_blocked = handle_review(
        &ReviewRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::ReviewAction::Reroll,
            slot_id: Some("Hina_smile".into()),
            max_anlas: Some(0),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap_err();
    assert!(matches!(
        reroll_blocked,
        UibeniError::BudgetExceeded {
            estimated_anlas: 5,
            max_anlas: 0,
            ..
        }
    ));
    let check_store = AtelierStore::open(ws).unwrap();
    assert_eq!(
        check_store
            .get_selection("Hina_smile")
            .unwrap()
            .state
            .candidate_id(),
        Some(smile_cid.as_str())
    );
    drop(check_store);

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}

#[test]
fn comfyui_native_batch_size_refine_extends_and_preflight() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", server.server_addr());

    let prompt_payloads: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let upload_hits = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));

    let payloads_bg = Arc::clone(&prompt_payloads);
    let upload_bg = Arc::clone(&upload_hits);
    let stop_bg = Arc::clone(&stop);

    let img_a = make_png_bytes(128, 192, [200, 40, 40, 255]);
    let img_b = make_png_bytes(128, 192, [40, 200, 40, 255]);
    let img_c = make_png_bytes(128, 192, [40, 40, 200, 255]);
    let img_hi = make_png_bytes(256, 384, [240, 220, 80, 255]);

    let handle = thread::spawn(move || {
        let mut batch_sizes: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut seq = 0usize;
        while !stop_bg.load(Ordering::Relaxed) {
            let Ok(Some(mut req)) = server.recv_timeout(std::time::Duration::from_millis(50))
            else {
                continue;
            };
            let url = req.url().to_string();
            if url == "/object_info" {
                let body = json!({
                    "CheckpointLoaderSimple": { "input": { "required": { "ckpt_name": [["ok_model.safetensors"]] } } },
                    "EmptyLatentImage": { "input": { "required": { "batch_size": ["INT", {}] } } },
                    "CLIPTextEncode": { "input": { "required": { "text": ["STRING", {}] } } },
                    "LoadImage": { "input": { "required": { "image": [["a.png"]] } } },
                    "KSampler": { "input": { "required": { "sampler_name": [["euler"]], "scheduler": [["karras"]] } } },
                    "SaveImage": { "input": { "required": {} } }
                })
                .to_string();
                let _ = req.respond(Response::from_string(body));
            } else if url == "/upload/image" {
                let n = upload_bg.fetch_add(1, Ordering::SeqCst) + 1;
                let body =
                    json!({ "name": format!("uploaded_{n}.png"), "subfolder": "" }).to_string();
                let _ = req.respond(Response::from_string(body));
            } else if url == "/prompt" {
                let mut raw = String::new();
                let _ = req.as_reader().read_to_string(&mut raw);
                let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
                let bs = parsed["prompt"]["10"]["inputs"]["batch_size"]
                    .as_u64()
                    .unwrap_or(1) as usize;
                let is_refine = parsed["prompt"].get("20").is_some();
                payloads_bg.lock().unwrap().push(parsed);
                seq += 1;
                let pid = if is_refine {
                    format!("refine-{seq}")
                } else {
                    format!("draft-{seq}")
                };
                batch_sizes.insert(pid.clone(), bs);
                let _ = req.respond(Response::from_string(
                    json!({ "prompt_id": pid }).to_string(),
                ));
            } else if let Some(pid) = url.strip_prefix("/history/") {
                let count = batch_sizes.get(pid).copied().unwrap_or(1);
                let images: Vec<Value> = (0..count)
                    .map(|idx| {
                        json!({
                            "filename": format!("{pid}_{idx}.png"),
                            "subfolder": "",
                            "type": "output"
                        })
                    })
                    .collect();
                let body = json!({
                    pid: {
                        "status": { "status_str": "success", "messages": [] },
                        "outputs": { "9": { "images": images } }
                    }
                })
                .to_string();
                let _ = req.respond(Response::from_string(body));
            } else if url.starts_with("/view?") {
                if url.contains("refine-") {
                    let _ = req.respond(Response::from_data(img_hi.clone()));
                } else if url.contains("_1.png") {
                    let _ = req.respond(Response::from_data(img_b.clone()));
                } else if url.contains("_2.png") {
                    let _ = req.respond(Response::from_data(img_c.clone()));
                } else {
                    let _ = req.respond(Response::from_data(img_a.clone()));
                }
            } else {
                let _ = req.respond(Response::from_string("not found").with_status_code(404));
            }
        }
    });

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::create_dir_all(ws.join("profiles")).unwrap();
    fs::create_dir_all(ws.join("workflows")).unwrap();
    fs::create_dir_all(ws.join("refs")).unwrap();

    fs::write(
        ws.join("workflows/bad_preflight.json"),
        r#"{
          "1": { "class_type": "CheckpointLoaderSimple", "inputs": { "ckpt_name": "missing_ckpt.safetensors" } },
          "2": { "class_type": "UnknownCustomNode", "inputs": {} },
          "9": { "class_type": "SaveImage", "inputs": {} }
        }"#,
    )
    .unwrap();
    fs::write(
        ws.join("workflows/draft.json"),
        r#"{
          "1": { "class_type": "CheckpointLoaderSimple", "inputs": { "ckpt_name": "ok_model.safetensors" } },
          "3": { "class_type": "KSampler", "inputs": { "seed": 0, "steps": 12, "cfg": 5, "sampler_name": "euler", "scheduler": "karras" } },
          "6": { "class_type": "CLIPTextEncode", "inputs": { "text": "" } },
          "9": { "class_type": "SaveImage", "inputs": {} },
          "10": { "class_type": "EmptyLatentImage", "inputs": { "batch_size": 1 } }
        }"#,
    )
    .unwrap();
    fs::write(
        ws.join("workflows/refine.json"),
        r#"{
          "1": { "class_type": "CheckpointLoaderSimple", "inputs": { "ckpt_name": "ok_model.safetensors" } },
          "3": { "class_type": "KSampler", "inputs": { "seed": 0, "sampler_name": "euler", "scheduler": "karras" } },
          "6": { "class_type": "CLIPTextEncode", "inputs": { "text": "" } },
          "9": { "class_type": "SaveImage", "inputs": {} },
          "20": { "class_type": "LoadImage", "inputs": { "image": "" } }
        }"#,
    )
    .unwrap();

    fs::write(
        ws.join("profiles/base.yaml"),
        r#"
backend: comfyui
workflow: workflows/draft.json
output_node: "9"
batch_size_binding: "10.inputs.batch_size"
max_batch_size: 17
poll_interval_ms: 50
bindings:
  "3.inputs.seed": "@seed"
  "6.inputs.text": "base prompt, {{mood}}"
"#,
    )
    .unwrap();
    fs::write(
        ws.join("profiles/draft.yaml"),
        r#"
extends: profiles/base.yaml
refine_profile: profiles/refine.yaml
bindings:
  "6.inputs.text": "draft prompt, {{mood}}"
"#,
    )
    .unwrap();
    fs::write(
        ws.join("profiles/refine.yaml"),
        r#"
extends: profiles/base.yaml
workflow: workflows/refine.json
batch_size_binding: null
bindings:
  "20.inputs.image": "@candidate"
"#,
    )
    .unwrap();
    fs::write(
        ws.join("profiles/bad.yaml"),
        r#"
backend: comfyui
workflow: workflows/bad_preflight.json
bindings:
  "9.inputs.image": "@image(refs/does_not_exist.png)"
"#,
    )
    .unwrap();

    fs::write(
        ws.join("uibeni.yaml"),
        r#"
version: 1
name: track4-batch-refine
default_profile: profiles/draft.yaml
rules:
  - id_template: "Hero_default"
    vars:
      mood: "calm"
"#,
    )
    .unwrap();

    let runtime = RuntimeConfig::for_tests("http://127.0.0.1:1".into(), None, base_url);

    let bad_plan = handle_plan_with_runtime(
        &PlanRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            profile: Some("profiles/bad.yaml".into()),
            preflight: true,
            ..Default::default()
        },
        Some(&runtime),
    )
    .unwrap();
    let codes: Vec<&str> = bad_plan
        .preflight_issues
        .iter()
        .map(|i| i.code.as_str())
        .collect();
    assert!(codes.contains(&"REF_IMAGE_MISSING"));
    assert!(codes.contains(&"COMFYUI_NODE_MISSING"));
    assert!(codes.contains(&"COMFYUI_ASSET_MISSING"));

    let ok_plan = handle_plan_with_runtime(
        &PlanRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            preflight: true,
            ..Default::default()
        },
        Some(&runtime),
    )
    .unwrap();
    assert!(ok_plan.preflight_issues.is_empty());

    let draft = BatchRequest {
        workspace_dir: ws.to_string_lossy().to_string(),
        action: uibeni_core::service::BatchAction::Enqueue,
        slot_ids: Some(vec!["Hero_default".into()]),
        samples_per_slot: Some(17),
        max_anlas: Some(0),
        stage: Some("draft".into()),
        seed: Some(u64::MAX - 100),
        params_override: Some(serde_json::from_value(json!({"steps":22,"cfg":6.5})).unwrap()),
        bindings_override: Some([("3.inputs.steps".into(), json!(11))].into()),
        ..Default::default()
    };
    let preview = handle_batch(
        &BatchRequest {
            dry_run: Some(true),
            ..draft.clone()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(preview["planned_images"], 17);
    assert_eq!(preview["planned_jobs"], 1);
    let bindings = preview["slots"][0]["compiled"]["bindings"]
        .as_array()
        .unwrap();
    let scalar = |key: &str| {
        bindings
            .iter()
            .find(|b| b["node_id"] == "3" && b["field"] == key)
            .unwrap()["value"]
            .clone()
    };
    assert_eq!(scalar("steps"), 22);
    assert_eq!(scalar("cfg"), 6.5);
    assert!(prompt_payloads.lock().unwrap().is_empty());

    let draft_batch = handle_batch(&draft, &runtime, &fast_worker_launcher()).unwrap();
    assert_eq!(draft_batch["enqueued"], json!(1));
    assert_eq!(draft_batch["counts"]["completed"], json!(1));

    {
        let payloads = prompt_payloads.lock().unwrap();
        assert_eq!(payloads.len(), 1);
        assert_eq!(payloads[0]["prompt"]["10"]["inputs"]["batch_size"], 17);
        let sampler = &payloads[0]["prompt"]["3"]["inputs"];
        assert_eq!(sampler["steps"], scalar("steps"));
        assert_eq!(sampler["cfg"], scalar("cfg"));
        assert_eq!(sampler["seed"], preview["slots"][0]["seed"]);
        assert_eq!(
            payloads[0]["prompt"]["6"]["inputs"]["text"],
            json!("draft prompt, calm")
        );
    }

    let store = AtelierStore::open(ws).unwrap();
    let cands = store.list_candidates("Hero_default", false).unwrap();
    assert_eq!(cands.len(), 17);
    assert_eq!(cands[0].meta["stage"], json!("draft"));
    assert_eq!(cands[0].meta["batch_size"], json!(17));
    assert_eq!(cands[0].recipe.as_ref().unwrap()["bindings"]["3.steps"], 22);
    assert_eq!(cands[2].meta["batch_index"], json!(2));
    let picked_id = cands[1].id.clone();
    drop(store);

    handle_review(
        &ReviewRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::ReviewAction::StagePick,
            slot_id: Some("Hero_default".into()),
            candidate_id: Some("#2".into()),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();

    let refine = BatchRequest {
        workspace_dir: ws.to_string_lossy().to_string(),
        action: uibeni_core::service::BatchAction::Refine,
        samples_per_slot: Some(1),
        max_anlas: Some(0),
        ..Default::default()
    };
    let preview = handle_batch(
        &BatchRequest {
            dry_run: Some(true),
            ..refine.clone()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(preview["slots"][0]["parent_candidate_id"], picked_id);
    assert_eq!(preview["slots"][0]["profile_path"], "profiles/refine.yaml");
    assert_eq!(upload_hits.load(Ordering::SeqCst), 0);
    let control = |action, id: &Value| {
        handle_batch(
            &BatchRequest {
                workspace_dir: ws.to_string_lossy().into_owned(),
                action,
                batch_id: id.as_str().map(str::to_owned),
                ..Default::default()
            },
            &runtime,
            &fast_worker_launcher(),
        )
        .unwrap()
    };
    use uibeni_core::service::BatchAction;
    control(BatchAction::Pause, &Value::Null);
    let refine_batch = handle_batch(&refine, &runtime, &fast_worker_launcher()).unwrap();
    assert_eq!(refine_batch["enqueued"], json!(1));
    assert_eq!(refine_batch["counts"]["queued"], 1);
    // Reporting on the finished draft must still resume the whole workspace.
    let resumed = control(BatchAction::Resume, &draft_batch["batch_id"]);
    assert_eq!(resumed["counts"]["queued"], 0);
    assert_eq!(resumed["worker_started"], true);
    assert_eq!(
        control(BatchAction::Status, &refine_batch["batch_id"])["counts"]["completed"],
        1
    );
    assert_eq!(upload_hits.load(Ordering::SeqCst), 1);

    let store = AtelierStore::open(ws).unwrap();
    let all_cands = store.list_candidates("Hero_default", false).unwrap();
    assert_eq!(all_cands.len(), 18);
    let refined = all_cands.last().unwrap();
    assert_eq!(refined.width, 256);
    assert_eq!(refined.height, 384);
    assert_eq!(refined.meta["stage"], json!("refine"));
    assert_eq!(refined.meta["parent_candidate_id"], json!(picked_id));

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}

#[test]
fn hybrid_multi_lane_worker_runs_novelai_and_comfyui_concurrently() {
    let nai_server = Server::http("127.0.0.1:0").unwrap();
    let nai_url = format!("http://{}", nai_server.server_addr());
    let comfy_server = Server::http("127.0.0.1:0").unwrap();
    let comfy_url = format!("http://{}", comfy_server.server_addr());

    let stop = Arc::new(AtomicBool::new(false));
    let sync_gate = Arc::new((Mutex::new((0usize, 0usize)), std::sync::Condvar::new()));

    let wait_for_overlap = |gate: &Arc<(Mutex<(usize, usize)>, std::sync::Condvar)>| {
        let (lock, cvar) = &**gate;
        let mut guard = lock.lock().unwrap();
        guard.0 += 1;
        if guard.0 > guard.1 {
            guard.1 = guard.0;
        }
        cvar.notify_all();
        if guard.1 < 2 {
            let (g2, _) = cvar
                .wait_timeout_while(guard, std::time::Duration::from_secs(3), |st| st.1 < 2)
                .unwrap();
            guard = g2;
        }
        guard.0 -= 1;
    };

    let nai_png = make_png_bytes(64, 64, [250, 90, 90, 255]);
    let nai_zip = zip_single_png(&nai_png);
    let comfy_png = make_png_bytes(64, 64, [90, 90, 250, 255]);

    let stop_nai = Arc::clone(&stop);
    let gate_nai = Arc::clone(&sync_gate);
    let nai_handle = thread::spawn(move || {
        while !stop_nai.load(Ordering::Relaxed) {
            let Ok(Some(req)) = nai_server.recv_timeout(std::time::Duration::from_millis(50))
            else {
                continue;
            };
            if req.url() == "/ai/generate-image" {
                wait_for_overlap(&gate_nai);
                let resp = Response::from_data(nai_zip.clone())
                    .with_header(Header::from_bytes("Content-Type", "application/zip").unwrap());
                let _ = req.respond(resp);
            } else {
                let _ = req.respond(Response::from_string("not found").with_status_code(404));
            }
        }
    });

    let stop_comfy = Arc::clone(&stop);
    let gate_comfy = Arc::clone(&sync_gate);
    let comfy_handle = thread::spawn(move || {
        while !stop_comfy.load(Ordering::Relaxed) {
            let Ok(Some(req)) = comfy_server.recv_timeout(std::time::Duration::from_millis(50))
            else {
                continue;
            };
            let url = req.url().to_string();
            if url == "/prompt" {
                wait_for_overlap(&gate_comfy);
                let _ = req.respond(Response::from_string(r#"{"prompt_id":"pid-hybrid-1"}"#));
            } else if let Some(pid) = url.strip_prefix("/history/") {
                let body = json!({
                    pid: {
                        "status": { "status_str": "success", "messages": [] },
                        "outputs": {
                            "9": { "images": [{ "filename": "out.png", "subfolder": "", "type": "output" }] }
                        }
                    }
                })
                .to_string();
                let _ = req.respond(Response::from_string(body));
            } else if url.starts_with("/view?") {
                let _ = req.respond(Response::from_data(comfy_png.clone()));
            } else {
                let _ = req.respond(Response::from_string("not found").with_status_code(404));
            }
        }
    });

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::create_dir_all(ws.join("profiles")).unwrap();
    fs::create_dir_all(ws.join("workflows")).unwrap();
    fs::write(
        ws.join("workflows/simple.json"),
        r#"{
          "3": { "class_type": "KSampler", "inputs": { "seed": 0 } },
          "9": { "class_type": "SaveImage", "inputs": {} }
        }"#,
    )
    .unwrap();
    fs::write(
        ws.join("profiles/nai.yaml"),
        r#"
backend: novelai
model: nai-diffusion-5-full
width: 832
height: 1216
steps: 24
jitter_min_ms: 0
jitter_max_ms: 0
base_caption: "1girl, smile"
"#,
    )
    .unwrap();
    fs::write(
        ws.join("profiles/comfy.yaml"),
        r#"
backend: comfyui
workflow: workflows/simple.json
output_node: "9"
poll_interval_ms: 50
bindings:
  "3.inputs.seed": "@seed"
"#,
    )
    .unwrap();
    fs::write(
        ws.join("uibeni.yaml"),
        r#"
version: 1
name: hybrid-parallel
rules:
  - id_template: "Slot_NAI"
    profile: profiles/nai.yaml
  - id_template: "Slot_Comfy"
    profile: profiles/comfy.yaml
"#,
    )
    .unwrap();

    let runtime = RuntimeConfig::for_tests(nai_url, Some("tok".into()), comfy_url);
    let res = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_ids: Some(vec!["Slot_NAI".into(), "Slot_Comfy".into()]),
            samples_per_slot: Some(1),
            max_anlas: Some(0),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(res["counts"]["completed"], json!(2));

    let max_concurrent = sync_gate.0.lock().unwrap().1;
    assert_eq!(
        max_concurrent, 2,
        "NovelAI lane and ComfyUI lane must overlap concurrently"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = nai_handle.join();
    let _ = comfy_handle.join();
}

#[test]
fn comfyui_fake_server_upload_cache_recover_and_cancel() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", server.server_addr());

    let upload_hits = Arc::new(AtomicUsize::new(0));
    let prompt_hits = Arc::new(AtomicUsize::new(0));
    let cancel_hits = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));

    let upload_hits_bg = Arc::clone(&upload_hits);
    let prompt_hits_bg = Arc::clone(&prompt_hits);
    let cancel_hits_bg = Arc::clone(&cancel_hits);
    let stop_bg = Arc::clone(&stop);

    let draft_png = make_png_bytes(64, 64, [255, 20, 20, 255]);
    let out_png = make_png_bytes(128, 192, [80, 160, 240, 255]);

    let handle = thread::spawn(move || {
        let mut anchor_finished = false;
        while !stop_bg.load(Ordering::Relaxed) {
            let Ok(Some(req)) = server.recv_timeout(std::time::Duration::from_millis(50)) else {
                continue;
            };
            let url = req.url().to_string();
            if url == "/system_stats" {
                let body = json!({
                    "system": { "os": "nt", "comfyui_version": "0.46.0", "python_version": "3.12" },
                    "devices": [{ "name": "RTX 4090", "type": "cuda", "vram_total": 25769803776u64 }]
                })
                .to_string();
                let _ = req.respond(Response::from_string(body));
            } else if url == "/object_info" {
                let body = json!({
                    "CheckpointLoaderSimple": { "input": { "required": { "ckpt_name": [["ilxl.safetensors"]] } } },
                    "UNETLoader": { "input": { "required": { "unet_name": [["anima.safetensors"]] } } },
                    "CLIPLoader": { "input": { "required": { "clip_name": [["qwen_3_06b_base.safetensors"]] } } },
                    "LoraLoader": { "input": { "required": { "lora_name": [["style.safetensors"]] } } },
                    "LoraLoaderModelOnly": { "input": { "required": { "lora_name": [["turbo.safetensors"]] } } },
                    "VAELoader": { "input": { "required": { "vae_name": [["sdxl_vae.safetensors"]] } } },
                    "UpscaleModelLoader": {
                        "input": {
                            "required": {
                                "model_name": ["COMBO", { "options": ["2x-AnimeSharpV4.safetensors"] }]
                            }
                        }
                    },
                    "KSampler": {
                        "input": { "required": { "sampler_name": [["euler_ancestral"]], "scheduler": [["karras"]] } },
                        "output": ["LATENT"],
                        "output_name": ["LATENT"]
                    }
                })
                .to_string();
                let _ = req.respond(Response::from_string(body));
            } else if url == "/upload/image" {
                upload_hits_bg.fetch_add(1, Ordering::SeqCst);
                let body = json!({ "name": "uibeni_cached.png", "subfolder": "" }).to_string();
                let _ = req.respond(Response::from_string(body));
            } else if url == "/prompt" {
                let n = prompt_hits_bg.fetch_add(1, Ordering::SeqCst) + 1;
                let body = json!({ "prompt_id": format!("pid-{n}") }).to_string();
                let _ = req.respond(Response::from_string(body));
            } else if url == "/history/prompt-ready" && !anchor_finished {
                // The anchor finishes after the history snapshot but before the queue check.
                anchor_finished = true;
                let _ = req.respond(Response::from_string("{}"));
            } else if url == "/queue" {
                let _ = req.respond(Response::from_string(
                    r#"{"queue_running":[],"queue_pending":[]}"#,
                ));
            } else if let Some(pid) = url.strip_prefix("/history/") {
                let body = json!({
                    pid: {
                        "status": { "status_str": "success", "messages": [] },
                        "outputs": {
                            "5": {
                                "images": [{
                                    "filename": format!("draft_{pid}.png"),
                                    "subfolder": "",
                                    "type": "output"
                                }]
                            },
                            "9": {
                                "images": [{
                                    "filename": format!("{pid}.png"),
                                    "subfolder": "",
                                    "type": "output"
                                }]
                            }
                        }
                    }
                })
                .to_string();
                let _ = req.respond(Response::from_string(body));
            } else if url.starts_with("/view?") {
                if url.contains("draft_") {
                    let _ = req.respond(Response::from_data(draft_png.clone()));
                } else {
                    let _ = req.respond(Response::from_data(out_png.clone()));
                }
            } else if url.starts_with("/api/jobs/") && url.ends_with("/cancel") {
                cancel_hits_bg.fetch_add(1, Ordering::SeqCst);
                let _ = req.respond(Response::from_string(r#"{"cancelled":true}"#));
            } else {
                let _ = req.respond(Response::from_string("not found").with_status_code(404));
            }
        }
    });

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::create_dir_all(ws.join("profiles")).unwrap();
    fs::create_dir_all(ws.join("workflows")).unwrap();
    fs::create_dir_all(ws.join("refs")).unwrap();
    fs::write(
        ws.join("refs/master.png"),
        make_png_bytes(64, 64, [255, 0, 0, 255]),
    )
    .unwrap();
    fs::write(
        ws.join("workflows/api.json"),
        r#"{
          "3": { "class_type": "KSampler", "inputs": { "seed": 0 } },
          "5": { "class_type": "SaveImage", "inputs": { "images": ["3", 0] }, "_meta": { "title": "Draft" } },
          "6": { "class_type": "CLIPTextEncode", "inputs": { "text": "" }, "_meta": { "title": "Prompt" } },
          "9": { "class_type": "SaveImage", "inputs": { "images": ["3", 0] }, "_meta": { "title": "Final Save" } },
          "20": { "class_type": "LoadImage", "inputs": { "image": "" } }
        }"#,
    )
    .unwrap();
    fs::write(
        ws.join("profiles/comfy.yaml"),
        r#"
backend: comfyui
workflow: workflows/api.json
output_node: "@title(Final Save)"
poll_interval_ms: 50
bindings:
  "@title(Prompt).inputs.text": "{{natural}}"
  "3.inputs.seed": "@seed"
  "20.inputs.image": "@image(refs/master.png)"
"#,
    )
    .unwrap();
    fs::write(
        ws.join("uibeni.yaml"),
        r#"
version: 1
name: comfy-integration
default_profile: profiles/comfy.yaml
rules:
  - id_template: "Char_default"
    vars:
      natural: "calm neutral expression"
  - id_template: "Char_next"
    vars:
      natural: "smile"
      anchor: "@winner(Char_default)"
"#,
    )
    .unwrap();

    let runtime = RuntimeConfig::for_tests("http://127.0.0.1:1".into(), None, base_url);

    let inspected = handle_env(
        &uibeni_core::service::EnvCommand::InspectComfyui {
            comfyui_url: None,
            node_classes: Some(vec!["KSampler".into(), "MissingNode".into()]),
        },
        &runtime,
    )
    .unwrap();
    assert_eq!(inspected["checkpoints"], json!(["ilxl.safetensors"]));
    assert_eq!(inspected["unets"], json!(["anima.safetensors"]));
    assert_eq!(
        inspected["text_encoders"],
        json!(["qwen_3_06b_base.safetensors"])
    );
    assert_eq!(
        inspected["upscale_models"],
        json!(["2x-AnimeSharpV4.safetensors"])
    );
    assert_eq!(
        inspected["loras"],
        json!(["style.safetensors", "turbo.safetensors"])
    );
    assert_eq!(inspected["node_schemas"]["KSampler"]["found"], json!(true));
    assert_eq!(
        inspected["node_schemas"]["MissingNode"]["found"],
        json!(false)
    );

    let batch = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_ids: Some(vec!["Char_default".into()]),
            samples_per_slot: Some(2),
            max_anlas: Some(0),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(batch["counts"]["completed"], json!(2));
    assert_eq!(upload_hits.load(Ordering::SeqCst), 1);
    assert_eq!(prompt_hits.load(Ordering::SeqCst), 2);
    assert!(!ws.join(".uibeni/upload-cache.json").exists());
    let check_store = AtelierStore::open(ws).unwrap();
    let cands = check_store.list_candidates("Char_default", false).unwrap();
    assert_eq!(cands.len(), 2);
    assert!(cands.iter().all(|c| c.width == 128 && c.height == 192));
    drop(check_store);

    let mut store = AtelierStore::open(ws).unwrap();
    store
        .enqueue_batch(&[
            NewJobInput {
                input_hash: None,
                id: "job-recover".into(),
                batch_id: "b-rec".into(),
                slot_id: "Char_default".into(),
                profile_path: "profiles/comfy.yaml".into(),
                backend: "comfyui".into(),
                sample_index: 3,
                seed: 777,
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
                id: "job-cancel".into(),
                batch_id: "b-can".into(),
                slot_id: "Char_default".into(),
                profile_path: "profiles/comfy.yaml".into(),
                backend: "comfyui".into(),
                sample_index: 4,
                seed: 888,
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
    store.mark_job_submitting("job-recover", None).unwrap();
    store
        .mark_job_running("job-recover", Some("prompt-recover-1"), None)
        .unwrap();
    store
        .mark_job_uncertain("job-recover", "COMFYUI_TIMEOUT", "lost poll", None)
        .unwrap();

    store.mark_job_submitting("job-cancel", None).unwrap();
    store
        .mark_job_running("job-cancel", Some("prompt-cancel-1"), None)
        .unwrap();
    drop(store);

    let recovered = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Recover,
            batch_id: Some("b-rec".into()),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(recovered["recovered_completed"], json!(["job-recover"]));
    assert_eq!(recovered["worker_started"], false);
    assert_eq!(recovered["promoted_waiting_jobs"], 0);
    assert_eq!(prompt_hits.load(Ordering::SeqCst), 2);

    let cancelled = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Cancel,
            batch_id: Some("b-can".into()),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(cancelled["cancelled_running"], json!(1));
    assert_eq!(cancel_hits.load(Ordering::SeqCst), 1);

    let store = AtelierStore::open(ws).unwrap();
    assert_eq!(
        store.get_job("job-recover").unwrap().unwrap().status,
        JobStatus::Completed
    );
    assert_eq!(
        store.get_job("job-cancel").unwrap().unwrap().status,
        JobStatus::Cancelled
    );
    drop(store);

    // A recovered anchor can be the only event that makes a dependent runnable.
    // The worker must submit the child once, without resubmitting the parent.
    let mut store = AtelierStore::open(ws).unwrap();
    let pending = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().into_owned(),
            action: uibeni_core::service::BatchAction::Enqueue,
            auto_stage: Some(true),
            ..Default::default()
        },
        &runtime,
        &WorkerLauncher::None,
    )
    .unwrap();
    assert_eq!(pending["initial_waiting_anchor"], 1);
    let batch_id = pending["batch_id"].as_str().unwrap();
    let parent = store
        .list_jobs(Some(batch_id), Some(JobStatus::Queued))
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(parent.slot_id, "Char_default");
    store.mark_job_submitting(&parent.id, None).unwrap();
    store
        .mark_job_running(&parent.id, Some("prompt-ready"), None)
        .unwrap();
    store
        .mark_job_uncertain(&parent.id, "COMFYUI_TIMEOUT", "lost poll", None)
        .unwrap();
    let recovered = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().into_owned(),
            action: uibeni_core::service::BatchAction::Recover,
            batch_id: Some(batch_id.into()),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(recovered["recovered_completed"], json!([parent.id]));
    assert_eq!(recovered["still_running"], json!([]));
    assert_eq!(recovered["promoted_waiting_jobs"], 1);
    assert_eq!(recovered["worker_started"], true);
    assert_eq!(recovered["counts"]["completed"], 2);
    assert_eq!(prompt_hits.load(Ordering::SeqCst), 3);
    assert_eq!(store.list_candidates("Char_next", false).unwrap().len(), 1);

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}

#[test]
fn dual_lane_worker_wakes_idle_comfyui_lane_while_novelai_is_running() {
    let nai_server = Server::http("127.0.0.1:0").unwrap();
    let nai_url = format!("http://{}", nai_server.server_addr());
    let comfy_server = Server::http("127.0.0.1:0").unwrap();
    let comfy_url = format!("http://{}", comfy_server.server_addr());

    let stop = Arc::new(AtomicBool::new(false));
    let nai_started = Arc::new(AtomicBool::new(false));
    let comfy_completed_during_nai = Arc::new(AtomicBool::new(false));
    let release_nai = Arc::new(AtomicBool::new(false));

    let nai_zip = zip_single_png(&make_png_bytes(64, 64, [240, 80, 80, 255]));
    let comfy_png = make_png_bytes(64, 64, [80, 120, 240, 255]);

    let stop_n = Arc::clone(&stop);
    let nai_started_bg = Arc::clone(&nai_started);
    let release_nai_bg = Arc::clone(&release_nai);
    let nai_handle = thread::spawn(move || {
        while !stop_n.load(Ordering::Relaxed) {
            let Ok(Some(req)) = nai_server.recv_timeout(std::time::Duration::from_millis(50))
            else {
                continue;
            };
            if req.url() == "/ai/generate-image" {
                nai_started_bg.store(true, Ordering::SeqCst);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !release_nai_bg.load(Ordering::SeqCst) && std::time::Instant::now() < deadline
                {
                    thread::sleep(std::time::Duration::from_millis(25));
                }
                let resp = Response::from_data(nai_zip.clone())
                    .with_header(Header::from_bytes("Content-Type", "application/zip").unwrap());
                let _ = req.respond(resp);
            } else {
                let _ = req.respond(Response::from_string("not found").with_status_code(404));
            }
        }
    });

    let stop_c = Arc::clone(&stop);
    let comfy_done_bg = Arc::clone(&comfy_completed_during_nai);
    let release_nai_c = Arc::clone(&release_nai);
    let comfy_handle = thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            let Ok(Some(req)) = comfy_server.recv_timeout(std::time::Duration::from_millis(50))
            else {
                continue;
            };
            let url = req.url().to_string();
            if url == "/prompt" {
                let _ = req.respond(Response::from_string(r#"{"prompt_id":"pid-late-1"}"#));
            } else if let Some(pid) = url.strip_prefix("/history/") {
                let body = json!({
                    pid: {
                        "status": { "status_str": "success", "messages": [] },
                        "outputs": { "9": { "images": [{ "filename": "late.png", "subfolder": "", "type": "output" }] } }
                    }
                })
                .to_string();
                let _ = req.respond(Response::from_string(body));
            } else if url.starts_with("/view?") {
                comfy_done_bg.store(true, Ordering::SeqCst);
                release_nai_c.store(true, Ordering::SeqCst);
                let _ = req.respond(Response::from_data(comfy_png.clone()));
            } else {
                let _ = req.respond(Response::from_string("not found").with_status_code(404));
            }
        }
    });

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::create_dir_all(ws.join("profiles")).unwrap();
    fs::create_dir_all(ws.join("workflows")).unwrap();
    fs::write(
        ws.join("workflows/simple.json"),
        r#"{ "3": { "class_type": "KSampler", "inputs": { "seed": 0 } }, "9": { "class_type": "SaveImage", "inputs": {} } }"#,
    )
    .unwrap();
    fs::write(
        ws.join("profiles/nai.yaml"),
        "backend: novelai\nmodel: nai-diffusion-5-full\nwidth: 832\nheight: 1216\nsteps: 24\njitter_min_ms: 0\njitter_max_ms: 0\nbase_caption: \"1girl\"\n",
    )
    .unwrap();
    fs::write(
        ws.join("profiles/comfy.yaml"),
        "backend: comfyui\nworkflow: workflows/simple.json\noutput_node: \"9\"\npoll_interval_ms: 50\nbindings:\n  \"3.inputs.seed\": \"@seed\"\n",
    )
    .unwrap();
    fs::write(
        ws.join("uibeni.yaml"),
        "version: 1\nname: lane-wake\nrules:\n  - id_template: \"Slot_NAI\"\n    profile: profiles/nai.yaml\n  - id_template: \"Slot_Comfy\"\n    profile: profiles/comfy.yaml\n",
    )
    .unwrap();

    let runtime = RuntimeConfig::for_tests(nai_url, Some("tok".into()), comfy_url);
    handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_ids: Some(vec!["Slot_NAI".into()]),
            samples_per_slot: Some(1),
            max_anlas: Some(0),
            ..Default::default()
        },
        &runtime,
        &WorkerLauncher::None,
    )
    .unwrap();

    let ws_worker = ws.to_path_buf();
    let rt_worker = runtime.clone();
    let worker_handle = thread::spawn(move || {
        uibeni_core::worker::run_worker_until_idle(
            &ws_worker,
            &rt_worker,
            &WorkerOptions {
                lease_ttl_ms: 15_000,
                heartbeat_interval_ms: 200,
                min_jitter_floor_ms: 0,
            },
        )
        .unwrap()
    });

    let wait_start = std::time::Instant::now();
    while !nai_started.load(Ordering::SeqCst)
        && wait_start.elapsed() < std::time::Duration::from_secs(3)
    {
        thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(nai_started.load(Ordering::SeqCst));

    handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_ids: Some(vec!["Slot_Comfy".into()]),
            samples_per_slot: Some(1),
            max_anlas: Some(0),
            ..Default::default()
        },
        &runtime,
        &WorkerLauncher::None,
    )
    .unwrap();

    let report = worker_handle.join().unwrap();
    assert_eq!(report.processed, 2);
    assert!(
        comfy_completed_during_nai.load(Ordering::SeqCst),
        "ComfyUI lane must wake up and complete while NovelAI lane is still in flight"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = nai_handle.join();
    let _ = comfy_handle.join();
}

#[test]
fn seed_params_override_provenance_unreject_and_per_class_preflight() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", server.server_addr());

    let per_class_hits = Arc::new(AtomicUsize::new(0));
    let full_object_info_hits = Arc::new(AtomicUsize::new(0));
    let captured_prompts: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));

    let per_class_bg = Arc::clone(&per_class_hits);
    let full_bg = Arc::clone(&full_object_info_hits);
    let captured_bg = Arc::clone(&captured_prompts);
    let stop_bg = Arc::clone(&stop);
    let out_png = make_png_bytes(160, 160, [100, 180, 220, 255]);

    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            let Ok(Some(mut req)) = server.recv_timeout(std::time::Duration::from_millis(50))
            else {
                continue;
            };
            let url = req.url().to_string();
            if url == "/object_info" {
                full_bg.fetch_add(1, Ordering::SeqCst);
                let _ = req.respond(Response::from_string("{}"));
            } else if let Some(cls) = url.strip_prefix("/object_info/") {
                per_class_bg.fetch_add(1, Ordering::SeqCst);
                let body = match cls {
                    "CheckpointLoaderSimple" => json!({
                        "CheckpointLoaderSimple": { "input": { "required": { "ckpt_name": [["ok.safetensors"]] } } }
                    }),
                    "KSampler" => json!({
                        "KSampler": { "input": { "required": { "sampler_name": [["euler"]], "scheduler": [["karras"]] } } }
                    }),
                    "SaveImage" => json!({
                        "SaveImage": { "input": { "required": {} } }
                    }),
                    _ => json!({}),
                };
                let _ = req.respond(Response::from_string(body.to_string()));
            } else if url == "/prompt" {
                let mut raw = String::new();
                let _ = req.as_reader().read_to_string(&mut raw);
                if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                    captured_bg.lock().unwrap().push(v);
                }
                let _ = req.respond(Response::from_string(r#"{"prompt_id":"pid-prov-1"}"#));
            } else if let Some(pid) = url.strip_prefix("/history/") {
                let body = json!({
                    pid: {
                        "status": { "status_str": "success", "messages": [] },
                        "outputs": { "9": { "images": [{ "filename": "prov.png", "subfolder": "", "type": "output" }] } }
                    }
                })
                .to_string();
                let _ = req.respond(Response::from_string(body));
            } else if url.starts_with("/view?") {
                let _ = req.respond(Response::from_data(out_png.clone()));
            } else {
                let _ = req.respond(Response::from_string("not found").with_status_code(404));
            }
        }
    });

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::create_dir_all(ws.join("profiles")).unwrap();
    fs::create_dir_all(ws.join("workflows")).unwrap();
    fs::write(
        ws.join("workflows/w.json"),
        r#"{
          "1": { "class_type": "CheckpointLoaderSimple", "inputs": { "ckpt_name": "ok.safetensors" } },
          "3": { "class_type": "KSampler", "inputs": { "seed": 0, "cfg": 5.0, "denoise": 1.0, "sampler_name": "euler", "scheduler": "karras" } },
          "9": { "class_type": "SaveImage", "inputs": {} }
        }"#,
    )
    .unwrap();
    fs::write(
        ws.join("profiles/c.yaml"),
        "backend: comfyui\nworkflow: workflows/w.json\noutput_node: \"9\"\npoll_interval_ms: 50\nbindings:\n  \"3.inputs.seed\": \"@seed\"\n",
    )
    .unwrap();
    fs::write(
        ws.join("uibeni.yaml"),
        "version: 1\nname: prov-test\ndefault_profile: profiles/c.yaml\nrules:\n  - id_template: \"Hero_default\"\n",
    )
    .unwrap();

    let runtime = RuntimeConfig::for_tests("http://127.0.0.1:1".into(), None, base_url);
    let plan = handle_plan_with_runtime(
        &PlanRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            preflight: true,
            ..Default::default()
        },
        Some(&runtime),
    )
    .unwrap();
    assert!(plan.preflight_issues.is_empty());
    assert!(per_class_hits.load(Ordering::SeqCst) >= 3);
    assert_eq!(full_object_info_hits.load(Ordering::SeqCst), 0);

    handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_ids: Some(vec!["Hero_default".into()]),
            samples_per_slot: Some(1),
            max_anlas: Some(0),
            seed: Some(424242),
            params_override: Some(uibeni_core::store::JobParamsOverride {
                cfg: Some(6.5),
                denoise: Some(0.55),
                ..Default::default()
            }),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();

    {
        let prompts = captured_prompts.lock().unwrap();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0]["prompt"]["3"]["inputs"]["seed"], json!(424242));
        assert_eq!(prompts[0]["prompt"]["3"]["inputs"]["cfg"], json!(6.5));
        assert_eq!(prompts[0]["prompt"]["3"]["inputs"]["denoise"], json!(0.55));
    }

    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    let cands = store.list_candidates("Hero_default", false).unwrap();
    assert_eq!(cands.len(), 1);
    assert_eq!(cands[0].seed, 424242);
    assert!(cands[0].dhash.is_some());
    assert!(cands[0].sharpness.is_some());
    assert!(cands[0].recipe.is_some());
    let cid = cands[0].id.clone();
    drop(store);

    handle_review(
        &ReviewRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::ReviewAction::Reject,
            slot_id: Some("Hero_default".into()),
            candidate_id: Some(cid.clone()),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    assert!(store
        .list_candidates("Hero_default", false)
        .unwrap()
        .is_empty());
    drop(store);

    let restored = handle_review(
        &ReviewRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::ReviewAction::Unreject,
            slot_id: Some("Hero_default".into()),
            candidate_id: Some(cid),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(restored["restored_count"], json!(1));
    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    assert_eq!(
        store.list_candidates("Hero_default", false).unwrap().len(),
        1
    );

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}

#[test]
fn novelai_v5_precise_reference_sends_multipart_and_bucketed_png() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", server.server_addr());
    let captured_ct: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let captured_body: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));
    let stop = Arc::new(AtomicBool::new(false));

    let ct_bg = Arc::clone(&captured_ct);
    let body_bg = Arc::clone(&captured_body);
    let stop_bg = Arc::clone(&stop);
    let out_zip = zip_single_png(&make_png_bytes(64, 64, [90, 140, 210, 255]));

    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            let Ok(Some(mut req)) = server.recv_timeout(std::time::Duration::from_millis(50))
            else {
                continue;
            };
            let ct = req
                .headers()
                .iter()
                .find(|h| h.field.equiv("Content-Type"))
                .map(|h| h.value.as_str().to_string());
            let mut bytes = Vec::new();
            let _ = req.as_reader().read_to_end(&mut bytes);
            *ct_bg.lock().unwrap() = ct;
            *body_bg.lock().unwrap() = Some(bytes);
            let _ = req.respond(Response::from_data(out_zip.clone()));
        }
    });

    let tmp = tempdir().unwrap();
    let ws = tmp.path();
    fs::create_dir_all(ws.join("profiles")).unwrap();
    fs::create_dir_all(ws.join("refs")).unwrap();
    fs::write(
        ws.join("refs/outfit.png"),
        make_png_bytes(32, 64, [200, 80, 120, 128]),
    )
    .unwrap();
    fs::write(
        ws.join("profiles/nai-v5-ref.yaml"),
        r#"backend: novelai
model: nai-diffusion-5-full
width: 832
height: 1216
steps: 28
jitter_min_ms: 0
jitter_max_ms: 0
base_caption: "1girl, solo"
reference_images:
  - source: "@image(refs/outfit.png)"
    strength: 2.0
    secondary_strength: 0.5
    description: outfit
"#,
    )
    .unwrap();
    fs::write(
        ws.join("uibeni.yaml"),
        r#"version: 1
name: v5-ref-test
default_profile: profiles/nai-v5-ref.yaml
rules:
  - id_template: "Hero_default"
"#,
    )
    .unwrap();

    let runtime = RuntimeConfig::for_tests(
        base_url,
        Some("pst-fake".into()),
        "http://127.0.0.1:1".into(),
    );
    let res = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_ids: Some(vec!["Hero_default".into()]),
            samples_per_slot: Some(1),
            max_anlas: Some(5),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(res["estimated_anlas"], json!(5));

    let ct = captured_ct
        .lock()
        .unwrap()
        .clone()
        .expect("content-type captured");
    assert!(ct.starts_with("multipart/form-data; boundary="), "got {ct}");
    let boundary = ct
        .strip_prefix("multipart/form-data; boundary=")
        .unwrap()
        .to_string();
    let raw = captured_body
        .lock()
        .unwrap()
        .clone()
        .expect("body captured");
    let delimiter = format!("--{boundary}").into_bytes();
    let mut request_json: Option<Value> = None;
    let mut ref_png_bytes: Option<Vec<u8>> = None;

    let mut pos = 0usize;
    while let Some(rel) = raw[pos..]
        .windows(delimiter.len())
        .position(|w| w == delimiter.as_slice())
    {
        let start = pos + rel + delimiter.len();
        if raw.get(start..start + 2) == Some(b"--") {
            break;
        }
        let part_start = if raw.get(start..start + 2) == Some(b"\r\n") {
            start + 2
        } else {
            start
        };
        let next_rel = raw[part_start..]
            .windows(delimiter.len())
            .position(|w| w == delimiter.as_slice())
            .expect("closing boundary");
        let part = &raw[part_start..part_start + next_rel];
        let part = part.strip_suffix(b"\r\n").unwrap_or(part);
        let hdr_end = part.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let headers = std::str::from_utf8(&part[..hdr_end]).unwrap();
        let payload = &part[hdr_end + 4..];
        if headers.contains("name=\"request\"") {
            request_json = Some(serde_json::from_slice(payload).unwrap());
        } else if headers.contains("name=\"director_ref_0\"") {
            ref_png_bytes = Some(payload.to_vec());
        }
        pos = part_start + next_rel;
    }

    let req_json = request_json.expect("request part");
    assert_eq!(req_json["model"], json!("nai-diffusion-5-full"));
    assert!(req_json["parameters"]
        .get("director_reference_images")
        .is_none());
    assert_eq!(
        req_json["parameters"]["director_reference_images_cached"][0]["data"],
        json!("director_ref_0")
    );
    assert_eq!(
        req_json["parameters"]["director_reference_descriptions"][0]["caption"]["base_caption"],
        json!("costume")
    );
    assert_eq!(
        req_json["parameters"]["director_reference_strength_values"],
        json!([2.0])
    );
    assert_eq!(
        req_json["parameters"]["director_reference_secondary_strength_values"],
        json!([0.0])
    );

    let ref_img = image::load_from_memory(&ref_png_bytes.expect("director_ref_0 part")).unwrap();
    assert_eq!(ref_img.dimensions(), (704, 1408));
    assert!(ref_img.color().has_alpha());

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}

#[test]
fn novelai_429_busy_retries_with_backoff_and_succeeds() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", server.server_addr());

    let gen_hits = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let gen_hits_bg = Arc::clone(&gen_hits);
    let stop_bg = Arc::clone(&stop);

    let sample_zip = zip_single_png(&make_png_bytes(320, 480, [140, 180, 220, 255]));

    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            let Ok(Some(req)) = server.recv_timeout(std::time::Duration::from_millis(50)) else {
                continue;
            };
            if req.url() == "/ai/generate-image" {
                let attempt = gen_hits_bg.fetch_add(1, Ordering::SeqCst);
                if attempt < 2 {
                    let resp = Response::from_string(
                        r#"{"statusCode":429,"message":"Concurrent generation is locked"}"#,
                    )
                    .with_status_code(429)
                    .with_header(Header::from_bytes("Content-Type", "application/json").unwrap());
                    let _ = req.respond(resp);
                } else {
                    let resp = Response::from_data(sample_zip.clone()).with_header(
                        Header::from_bytes("Content-Type", "application/zip").unwrap(),
                    );
                    let _ = req.respond(resp);
                }
            } else {
                let _ = req.respond(Response::from_string("not found").with_status_code(404));
            }
        }
    });

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::create_dir_all(ws.join("profiles")).unwrap();
    fs::write(
        ws.join("uibeni.yaml"),
        r#"
version: 1
name: nai-busy-retry
default_profile: profiles/nai.yaml
rules:
  - id_template: "Hero_default"
"#,
    )
    .unwrap();
    fs::write(
        ws.join("profiles/nai.yaml"),
        r#"
backend: novelai
model: nai-diffusion-5-full
width: 832
height: 1216
steps: 28
jitter_min_ms: 0
jitter_max_ms: 0
base_caption: "1girl, solo"
"#,
    )
    .unwrap();

    let runtime = RuntimeConfig::for_tests(
        base_url,
        Some("pst-fake".into()),
        "http://127.0.0.1:1".into(),
    );
    let res = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_ids: Some(vec!["Hero_default".into()]),
            samples_per_slot: Some(1),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();

    assert_eq!(gen_hits.load(Ordering::SeqCst), 3);
    assert_eq!(res["counts"]["completed"], json!(1));
    assert_eq!(res["counts"]["failed"], json!(0));
    assert_eq!(res["counts"]["uncertain"], json!(0));

    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    let cands = store.list_candidates("Hero_default", false).unwrap();
    assert_eq!(cands.len(), 1);

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}

fn running_job(store: &mut AtelierStore, id: &str, backend: &str) {
    store
        .enqueue_batch(&[NewJobInput {
            id: id.into(),
            batch_id: "mixed".into(),
            slot_id: id.into(),
            profile_path: "profile.yaml".into(),
            backend: backend.into(),
            sample_index: 1,
            seed: 1,
            depends_on: vec![],
            estimated_anlas: 0,
            input_hash: None,
            batch_size: 1,
            stage: "final".into(),
            parent_candidate_id: None,
            params_override: None,
            auto_stage: true,
            auto_lock: true,
        }])
        .unwrap();
    if backend == "novelai" {
        store.mark_novelai_job_sending(id, None).unwrap();
    } else {
        store.mark_job_submitting(id, None).unwrap();
        store.mark_job_running(id, Some(id), None).unwrap();
    }
}

fn receive_request(server: &Server, path: &str) -> tiny_http::Request {
    let request = server
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert_eq!(request.url(), path);
    request
}

#[test]
fn mixed_cancel_fences_retry_and_selection_before_remote_io() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let runtime = RuntimeConfig::for_tests(
        "http://127.0.0.1:1".into(),
        None,
        format!("http://{}", server.server_addr()),
    );
    let dir = tempdir().unwrap();
    let mut store = AtelierStore::open(dir.path()).unwrap();
    running_job(&mut store, "nai", "novelai");
    running_job(&mut store, "comfy", "comfyui");
    running_job(&mut store, "other", "novelai");
    let rev = store.studio_rev().unwrap();
    let cancel = BatchRequest {
        workspace_dir: dir.path().to_string_lossy().into_owned(),
        action: uibeni_core::service::BatchAction::Cancel,
        slot_ids: Some(vec!["nai".into(), "comfy".into()]),
        ..Default::default()
    };
    let result = thread::scope(|scope| {
        let caller = scope.spawn(|| handle_batch(&cancel, &runtime, &WorkerLauncher::None));
        let request = receive_request(&server, "/api/jobs/comfy/cancel");
        // A 429 or a paid response can arrive while ComfyUI is still handling its cancel.
        assert!(!store.requeue_running_job_for_retry("nai", None).unwrap());
        assert_eq!(
            store.get_job("nai").unwrap().unwrap().status,
            JobStatus::Cancelling
        );
        assert_eq!(
            store.get_job("comfy").unwrap().unwrap().status,
            JobStatus::Cancelled
        );
        assert_eq!(
            store.get_job("other").unwrap().unwrap().status,
            JobStatus::Running
        );
        assert_eq!(store.studio_rev().unwrap(), rev + 1);
        request
            .respond(Response::from_string(r#"{"cancelled":true}"#))
            .unwrap();
        caller.join().unwrap().unwrap()
    });
    assert_eq!(result["draining_running"], 1);
    assert_eq!(result["cancelled_running"], 1);
    assert_eq!(result["cancelled_pending"], 0);
    assert!(!store
        .fail_active_job("nai", "NOVELAI_BUSY", "busy", None)
        .unwrap());
    assert_eq!(
        store.get_job("nai").unwrap().unwrap().status,
        JobStatus::Cancelled
    );
}

#[test]
fn stale_recover_cannot_fail_a_reattached_prompt() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let runtime = RuntimeConfig::for_tests(
        "http://127.0.0.1:1".into(),
        None,
        format!("http://{}", server.server_addr()),
    );
    let dir = tempdir().unwrap();
    let mut store = AtelierStore::open(dir.path()).unwrap();
    running_job(&mut store, "remote", "comfyui");
    store
        .mark_job_uncertain("remote", "COMFYUI_TIMEOUT", "lost poll", None)
        .unwrap();
    let recover = BatchRequest {
        workspace_dir: dir.path().to_string_lossy().into_owned(),
        action: uibeni_core::service::BatchAction::Recover,
        ..Default::default()
    };
    let result = thread::scope(|scope| {
        let caller = scope.spawn(|| handle_batch(&recover, &runtime, &WorkerLauncher::None));
        let request = receive_request(&server, "/history/remote");
        assert!(store
            .requeue_comfy_job_for_reattach("remote", "remote")
            .unwrap());
        store
            .mark_comfy_job_reattached_running("remote", "remote", None)
            .unwrap();
        request
            .respond(Response::from_string(
                r#"{"remote":{"status":{"status_str":"error","messages":[]}}}"#,
            ))
            .unwrap();
        caller.join().unwrap().unwrap()
    });
    assert_eq!(result["marked_failed"], json!([]));
    assert_eq!(result["worker_started"], false);
    assert_eq!(
        store.get_job("remote").unwrap().unwrap().status,
        JobStatus::Running
    );
}

#[test]
fn recover_requires_a_confirmed_history_miss_after_an_empty_queue() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let runtime = RuntimeConfig::for_tests(
        "http://127.0.0.1:1".into(),
        None,
        format!("http://{}", server.server_addr()),
    );
    let dir = tempdir().unwrap();
    let mut store = AtelierStore::open(dir.path()).unwrap();
    running_job(&mut store, "remote", "comfyui");
    store
        .mark_job_uncertain("remote", "COMFYUI_TIMEOUT", "lost poll", None)
        .unwrap();
    let recover = BatchRequest {
        workspace_dir: dir.path().to_string_lossy().into_owned(),
        action: uibeni_core::service::BatchAction::Recover,
        ..Default::default()
    };
    for status in [503u16, 200] {
        let result = thread::scope(|scope| {
            let caller = scope.spawn(|| handle_batch(&recover, &runtime, &WorkerLauncher::None));
            receive_request(&server, "/history/remote")
                .respond(Response::from_string("{}"))
                .unwrap();
            receive_request(&server, "/queue")
                .respond(Response::from_string(
                    r#"{"queue_running":[],"queue_pending":[]}"#,
                ))
                .unwrap();
            receive_request(&server, "/history/remote")
                .respond(Response::from_string("{}").with_status_code(status))
                .unwrap();
            caller.join().unwrap().unwrap()
        });
        assert_eq!(result["worker_started"], false);
        let job = store.get_job("remote").unwrap().unwrap();
        if status == 503 {
            assert_eq!(result["marked_failed"], json!([]));
            assert_eq!(job.status, JobStatus::Uncertain);
            assert_eq!(job.error_code.as_deref(), Some("COMFYUI_TIMEOUT"));
        } else {
            assert_eq!(result["marked_failed"], json!(["remote"]));
            assert_eq!(job.status, JobStatus::Failed);
            assert_eq!(
                job.error_code.as_deref(),
                Some("COMFYUI_NOT_FOUND_ON_SERVER")
            );
        }
    }
}

#[test]
fn novelai_in_flight_cancel_drains_and_preserves_paid_candidate_without_auto_stage() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", server.server_addr());

    let request_arrived = Arc::new(AtomicBool::new(false));
    let allow_response = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));

    let arrived_bg = Arc::clone(&request_arrived);
    let allow_bg = Arc::clone(&allow_response);
    let stop_bg = Arc::clone(&stop);
    let sample_zip = zip_single_png(&make_png_bytes(320, 480, [110, 170, 230, 255]));

    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            let Ok(Some(req)) = server.recv_timeout(std::time::Duration::from_millis(40)) else {
                continue;
            };
            if req.url() == "/ai/generate-image" {
                arrived_bg.store(true, Ordering::SeqCst);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !allow_bg.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                    thread::sleep(std::time::Duration::from_millis(20));
                }
                let resp = Response::from_data(sample_zip.clone())
                    .with_header(Header::from_bytes("Content-Type", "application/zip").unwrap());
                let _ = req.respond(resp);
            } else {
                let _ = req.respond(Response::from_string("not found").with_status_code(404));
            }
        }
    });

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::create_dir_all(ws.join("profiles")).unwrap();
    fs::write(
        ws.join("uibeni.yaml"),
        "version: 1\nname: nai-drain-cancel\ndefault_profile: profiles/nai.yaml\nrules:\n  - id_template: \"Hero_default\"\n",
    )
    .unwrap();
    fs::write(
        ws.join("profiles/nai.yaml"),
        "backend: novelai\nmodel: nai-diffusion-5-full\nwidth: 832\nheight: 1216\nsteps: 24\njitter_min_ms: 0\njitter_max_ms: 0\nbase_caption: \"1girl, solo\"\n",
    )
    .unwrap();

    let runtime = RuntimeConfig::for_tests(
        base_url,
        Some("pst-fake".into()),
        "http://127.0.0.1:1".into(),
    );

    handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_ids: Some(vec!["Hero_default".into()]),
            samples_per_slot: Some(1),
            auto_stage: Some(true),
            max_anlas: Some(0),
            ..Default::default()
        },
        &runtime,
        &WorkerLauncher::None,
    )
    .unwrap();

    let ws_worker = ws.to_path_buf();
    let rt_worker = runtime.clone();
    let worker = thread::spawn(move || {
        uibeni_core::worker::run_worker_until_idle(
            &ws_worker,
            &rt_worker,
            &WorkerOptions {
                lease_ttl_ms: 15_000,
                heartbeat_interval_ms: 200,
                min_jitter_floor_ms: 0,
            },
        )
        .unwrap()
    });

    let wait_start = std::time::Instant::now();
    while !request_arrived.load(Ordering::SeqCst)
        && wait_start.elapsed() < std::time::Duration::from_secs(3)
    {
        thread::sleep(std::time::Duration::from_millis(15));
    }
    assert!(request_arrived.load(Ordering::SeqCst));

    let cancel_res = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Cancel,
            ..Default::default()
        },
        &runtime,
        &WorkerLauncher::None,
    )
    .unwrap();
    assert_eq!(cancel_res["draining_running"], json!(1));
    assert_eq!(cancel_res["counts"]["cancelling"], json!(1));

    allow_response.store(true, Ordering::SeqCst);
    let report = worker.join().unwrap();
    assert_eq!(report.completed, 1);

    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    let cands = store.list_candidates("Hero_default", false).unwrap();
    assert_eq!(
        cands.len(),
        1,
        "already-paid NovelAI response must be preserved as candidate"
    );
    assert_eq!(
        store.get_selection("Hero_default").unwrap().state,
        uibeni_core::manifest::SelectionState::Empty,
        "cancelling job must not auto_stage over user selection"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}

#[test]
fn comfyui_batch_recover_reattaches_pending_prompt_without_resubmitting() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", server.server_addr());

    let prompt_hits = Arc::new(AtomicUsize::new(0));
    let upload_hits = Arc::new(AtomicUsize::new(0));
    let queue_checked = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));

    let prompt_bg = Arc::clone(&prompt_hits);
    let upload_bg = Arc::clone(&upload_hits);
    let queue_bg = Arc::clone(&queue_checked);
    let stop_bg = Arc::clone(&stop);
    let out_png = make_png_bytes(128, 128, [60, 210, 140, 255]);

    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            let Ok(Some(req)) = server.recv_timeout(std::time::Duration::from_millis(40)) else {
                continue;
            };
            let url = req.url().to_string();
            if url == "/prompt" {
                prompt_bg.fetch_add(1, Ordering::SeqCst);
                let _ = req.respond(Response::from_string(r#"{"prompt_id":"pid-unexpected"}"#));
            } else if url == "/upload/image" {
                upload_bg.fetch_add(1, Ordering::SeqCst);
                let _ = req.respond(Response::from_string(r#"{"name":"x.png","subfolder":""}"#));
            } else if url == "/queue" {
                queue_bg.store(true, Ordering::SeqCst);
                let body = json!({
                    "queue_running": [[0, "pid-reattach-1"]],
                    "queue_pending": []
                })
                .to_string();
                let _ = req.respond(Response::from_string(body));
            } else if url == "/history/pid-reattach-1" {
                if !queue_bg.load(Ordering::SeqCst) {
                    // First poll during batch_recover sees pending; queue check confirms it is active.
                    let _ = req.respond(Response::from_string("{}"));
                } else {
                    let body = json!({
                        "pid-reattach-1": {
                            "status": { "status_str": "success", "messages": [] },
                            "outputs": {
                                "9": { "images": [{ "filename": "reattached.png", "subfolder": "", "type": "output" }] }
                            }
                        }
                    })
                    .to_string();
                    let _ = req.respond(Response::from_string(body));
                }
            } else if url.starts_with("/view?") {
                let _ = req.respond(Response::from_data(out_png.clone()));
            } else {
                let _ = req.respond(Response::from_string("not found").with_status_code(404));
            }
        }
    });

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::create_dir_all(ws.join("profiles")).unwrap();
    fs::create_dir_all(ws.join("workflows")).unwrap();
    fs::write(
        ws.join("workflows/simple.json"),
        r#"{ "3": { "class_type": "KSampler", "inputs": { "seed": 0 } }, "9": { "class_type": "SaveImage", "inputs": {} } }"#,
    )
    .unwrap();
    fs::write(
        ws.join("profiles/comfy.yaml"),
        "backend: comfyui\nworkflow: workflows/simple.json\noutput_node: \"9\"\npoll_interval_ms: 50\nbindings:\n  \"3.inputs.seed\": \"@seed\"\n",
    )
    .unwrap();
    fs::write(
        ws.join("uibeni.yaml"),
        "version: 1\nname: comfy-reattach\ndefault_profile: profiles/comfy.yaml\nrules:\n  - id_template: \"Hero_default\"\n",
    )
    .unwrap();

    let mut store = AtelierStore::open(ws).unwrap();
    store
        .enqueue_batch(&[NewJobInput {
            input_hash: None,
            id: "job-reattach".into(),
            batch_id: "b-reattach".into(),
            slot_id: "Hero_default".into(),
            profile_path: "profiles/comfy.yaml".into(),
            backend: "comfyui".into(),
            sample_index: 1,
            seed: 555,
            depends_on: vec![],
            estimated_anlas: 0,
            batch_size: 1,
            stage: "final".into(),
            parent_candidate_id: None,
            params_override: None,
            auto_stage: false,
            auto_lock: false,
        }])
        .unwrap();
    store.mark_job_submitting("job-reattach", None).unwrap();
    store
        .mark_job_running("job-reattach", Some("pid-reattach-1"), None)
        .unwrap();
    store
        .mark_job_uncertain("job-reattach", "WORKER_LEASE_EXPIRED", "crash", None)
        .unwrap();
    drop(store);

    let runtime = RuntimeConfig::for_tests("http://127.0.0.1:1".into(), None, base_url);
    let rec = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Recover,
            batch_id: Some("b-reattach".into()),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();

    assert_eq!(rec["still_running"], json!(["job-reattach"]));
    assert_eq!(rec["worker_started"], json!(true));
    assert_eq!(
        prompt_hits.load(Ordering::SeqCst),
        0,
        "re-attach must never call /prompt a second time"
    );
    assert_eq!(upload_hits.load(Ordering::SeqCst), 0);

    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    let final_job = store.get_job("job-reattach").unwrap().unwrap();
    assert_eq!(
        final_job.status,
        JobStatus::Completed,
        "error_code={:?} error_message={:?}",
        final_job.error_code,
        final_job.error_message
    );
    let cands = store.list_candidates("Hero_default", false).unwrap();
    assert_eq!(cands.len(), 1);

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}

#[test]
fn preflight_refresh_cache_bypasses_stale_object_info_and_surfaces_profile_errors() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", server.server_addr());

    let info_hits = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let hits_bg = Arc::clone(&info_hits);
    let stop_bg = Arc::clone(&stop);

    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            let Ok(Some(req)) = server.recv_timeout(std::time::Duration::from_millis(40)) else {
                continue;
            };
            let url = req.url().to_string();
            if url == "/object_info/KSampler" || url == "/object_info" {
                let n = hits_bg.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    let _ = req.respond(Response::from_string("{}"));
                } else {
                    let body = json!({
                        "KSampler": { "input": { "required": {} } }
                    })
                    .to_string();
                    let _ = req.respond(Response::from_string(body));
                }
            } else if url == "/object_info/SaveImage" {
                let body = json!({
                    "SaveImage": { "input": { "required": {} } }
                })
                .to_string();
                let _ = req.respond(Response::from_string(body));
            } else {
                let _ = req.respond(Response::from_string("not found").with_status_code(404));
            }
        }
    });

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::create_dir_all(ws.join("profiles")).unwrap();
    fs::create_dir_all(ws.join("workflows")).unwrap();
    fs::write(
        ws.join("workflows/simple.json"),
        r#"{ "3": { "class_type": "KSampler", "inputs": { "seed": 0 } }, "9": { "class_type": "SaveImage", "inputs": {} } }"#,
    )
    .unwrap();
    fs::write(
        ws.join("profiles/comfy.yaml"),
        "backend: comfyui\nworkflow: workflows/simple.json\noutput_node: \"9\"\n",
    )
    .unwrap();
    fs::write(
        ws.join("profiles/broken.yaml"),
        "backend: novelai\nmodel: [not_a_string]\n",
    )
    .unwrap();
    fs::write(
        ws.join("uibeni.yaml"),
        "version: 1\nname: preflight-cache-test\ndefault_profile: profiles/comfy.yaml\nslots:\n  - id: Slot_Comfy\n  - id: Slot_Broken\n    profile: profiles/broken.yaml\n",
    )
    .unwrap();

    let runtime = RuntimeConfig::for_tests("http://127.0.0.1:1".into(), None, base_url);

    let first = handle_plan_with_runtime(
        &PlanRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            preflight: true,
            ..Default::default()
        },
        Some(&runtime),
    )
    .unwrap();
    let first_codes: Vec<&str> = first
        .preflight_issues
        .iter()
        .map(|i| i.code.as_str())
        .collect();
    assert!(first_codes.contains(&"COMFYUI_NODE_MISSING"));
    assert!(
        first_codes.contains(&"PROFILE_INVALID"),
        "broken profile must surface as PROFILE_INVALID issue, got={first_codes:?}"
    );
    let hits_after_first = info_hits.load(Ordering::SeqCst);
    assert_eq!(hits_after_first, 1);

    // Without refresh_cache, cached stale object_info is reused.
    let cached = handle_plan_with_runtime(
        &PlanRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            preflight: true,
            ..Default::default()
        },
        Some(&runtime),
    )
    .unwrap();
    assert_eq!(info_hits.load(Ordering::SeqCst), 1);
    assert!(cached
        .preflight_issues
        .iter()
        .any(|i| i.code == "COMFYUI_NODE_MISSING"));

    // With refresh_cache=true, stale object_info cache is bypassed and node resolves cleanly.
    let refreshed = handle_plan_with_runtime(
        &PlanRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            preflight: true,
            refresh_cache: true,
            ..Default::default()
        },
        Some(&runtime),
    )
    .unwrap();
    assert_eq!(info_hits.load(Ordering::SeqCst), 2);
    assert!(!refreshed
        .preflight_issues
        .iter()
        .any(|i| i.code == "COMFYUI_NODE_MISSING"));
    assert!(refreshed
        .preflight_issues
        .iter()
        .any(|i| i.code == "PROFILE_INVALID"));

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}

#[test]
fn novelai_positive_negative_aliases_expanded_params_override_and_auto_lock_work_end_to_end() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", server.server_addr());

    let captured_payloads: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let cap_bg = Arc::clone(&captured_payloads);
    let stop_bg = Arc::clone(&stop);

    let handle = thread::spawn(move || {
        let zip_bytes = zip_single_png(&make_png_bytes(64, 96, [90, 140, 210, 255]));
        while !stop_bg.load(Ordering::Relaxed) {
            let Ok(Some(mut req)) = server.recv_timeout(std::time::Duration::from_millis(40))
            else {
                continue;
            };
            let mut body = String::new();
            let _ = req.as_reader().read_to_string(&mut body);
            if let Ok(parsed) = serde_json::from_str::<Value>(&body) {
                cap_bg.lock().unwrap().push(parsed);
            }
            let resp = Response::from_data(zip_bytes.clone()).with_header(
                Header::from_bytes(&b"Content-Type"[..], &b"application/x-zip-compressed"[..])
                    .unwrap(),
            );
            let _ = req.respond(resp);
        }
    });

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::create_dir_all(ws.join("profiles")).unwrap();
    // Uses `positive:` / `negative:` aliases (uikobo style) and `uc_preset: 3`
    fs::write(
        ws.join("profiles/uikobo_v45.yaml"),
        r#"backend: novelai
model: nai-diffusion-4-5-full
width: 832
height: 1216
steps: 28
scale: 5.0
uc_preset: 3
positive: "1girl, silver hair, {{pose}}"
negative: "lowres, blurry"
jitter_min_ms: 0
jitter_max_ms: 0
"#,
    )
    .unwrap();
    // Uses `target_dir:` alias
    fs::write(
        ws.join("uibeni.yaml"),
        r#"version: 1
name: uikobo-alias-override
default_profile: profiles/uikobo_v45.yaml
target:
  target_dir: "../out"
slots:
  - id: Hero_Standing
    vars:
      pose: "standing"
"#,
    )
    .unwrap();

    let runtime = RuntimeConfig::for_tests(
        base_url,
        Some("pst-test".into()),
        "http://127.0.0.1:1".into(),
    );
    let res = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_id: Some("Hero_Standing".into()),
            samples_per_slot: Some(3),
            auto_lock: Some(true),
            params_override: Some(uibeni_core::store::JobParamsOverride {
                width: Some(1024),
                height: Some(1536),
                steps: Some(36),
                scale: Some(6.2),
                cfg_rescale: Some(0.35),
                sampler: Some("k_dpmpp_2m_sde".into()),
                noise_schedule: Some("karras".into()),
                variety_plus: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();

    // Paid resolution/steps override updates estimated_anlas BEFORE worker verify (no JOB_INPUT_CHANGED / JOB_BUDGET_CHANGED)
    assert!(res["estimated_anlas"].as_u64().unwrap() > 0);
    assert_eq!(res["counts"]["completed"], json!(3));
    assert_eq!(res["counts"]["failed"], json!(0));

    {
        let payloads = captured_payloads.lock().unwrap();
        assert_eq!(payloads.len(), 3);
        let p = &payloads[0]["parameters"];
        assert_eq!(p["width"], json!(1024));
        assert_eq!(p["height"], json!(1536));
        assert_eq!(p["steps"], json!(36));
        assert_eq!(p["scale"], json!(6.2));
        assert_eq!(p["cfg_rescale"], json!(0.35));
        assert_eq!(p["sampler"], json!("k_dpmpp_2m_sde"));
        assert_eq!(p["ucPreset"], json!(3));
        assert!(p.get("skip_cfg_above_sigma").is_none());
    }

    let store = AtelierStore::open_read_only(ws).unwrap().unwrap();
    let sel = store.get_selection("Hero_Standing").unwrap();
    assert_eq!(
        store.list_candidates("Hero_Standing", false).unwrap().len(),
        3
    );
    assert_eq!(
        sel.state.candidate_id(),
        res["jobs"][0]["candidate_id"].as_str()
    );
    assert!(
        matches!(
            sel.state,
            uibeni_core::manifest::SelectionState::Locked { .. }
        ),
        "auto_lock=true must lock the completed candidate automatically, got {:?}",
        sel.state
    );

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}
