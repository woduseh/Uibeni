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
        handle_batch, handle_env, handle_review, BatchRequest, EnvRequest, ReviewRequest,
        WorkerLauncher,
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
                let resp = Response::from_string(body).with_header(
                    Header::from_bytes("Content-Type", "application/json").unwrap(),
                );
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

    let env_status = handle_env(
        &EnvRequest {
            action: "status".into(),
            comfyui_url: None,
            node_classes: None,
        },
        &runtime,
    )
    .unwrap();
    assert_eq!(env_status["novelai"]["account"]["tier"], json!("Opus"));
    assert_eq!(env_status["comfyui"]["reachable"], json!(false));

    let blocked = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: "enqueue".into(),
            profile: None,
            slot_ids: Some(vec!["Hina_smile".into()]),
            samples_per_slot: Some(1),
            max_anlas: None,
            max_images: None,
            wait_ms: None,
            batch_id: None,
            acknowledge_discard: None,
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
            action: "enqueue".into(),
            profile: None,
            slot_ids: Some(vec!["Hina_default".into(), "Hina_smile".into()]),
            samples_per_slot: Some(1),
            max_anlas: Some(5),
            max_images: None,
            wait_ms: None,
            batch_id: None,
            acknowledge_discard: None,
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
            action: "contact_sheet".into(),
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
            action: "decide".into(),
            picks: Some(std::collections::BTreeMap::from([(
                "Hina_default".into(),
                "#1".into(),
            )])),
            crops: Some(std::collections::BTreeMap::from([(
                "Hina_default".into(),
                uibeni_core::store::CropRect {
                    x: 0.0,
                    y: 0.05,
                    w: 1.0,
                    h: 0.8,
                },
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
            action: "contact_sheet".into(),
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
    assert!(payloads[0]["parameters"].get("director_reference_images").is_none());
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
            action: "enqueue".into(),
            profile: None,
            slot_ids: Some(vec!["Hina_default".into()]),
            samples_per_slot: Some(1),
            max_anlas: Some(0),
            max_images: None,
            wait_ms: None,
            batch_id: None,
            acknowledge_discard: None,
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
            action: "recover".into(),
            profile: None,
            slot_ids: None,
            samples_per_slot: None,
            max_anlas: None,
            max_images: None,
            wait_ms: None,
            batch_id: None,
            acknowledge_discard: Some(false),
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
            action: "recover".into(),
            profile: None,
            slot_ids: None,
            samples_per_slot: None,
            max_anlas: None,
            max_images: None,
            wait_ms: None,
            batch_id: None,
            acknowledge_discard: Some(true),
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(rec_discard["marked_failed"].as_array().unwrap().len(), 1);
    assert_eq!(gen_hits.load(Ordering::SeqCst), 3);

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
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
    fs::write(ws.join("refs/master.png"), make_png_bytes(64, 64, [255, 0, 0, 255])).unwrap();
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
"#,
    )
    .unwrap();

    let runtime = RuntimeConfig::for_tests("http://127.0.0.1:1".into(), None, base_url);

    let inspected = handle_env(
        &EnvRequest {
            action: "inspect_comfyui".into(),
            comfyui_url: None,
            node_classes: Some(vec!["KSampler".into(), "MissingNode".into()]),
        },
        &runtime,
    )
    .unwrap();
    assert_eq!(inspected["checkpoints"], json!(["ilxl.safetensors"]));
    assert_eq!(inspected["unets"], json!(["anima.safetensors"]));
    assert_eq!(inspected["text_encoders"], json!(["qwen_3_06b_base.safetensors"]));
    assert_eq!(inspected["upscale_models"], json!(["2x-AnimeSharpV4.safetensors"]));
    assert_eq!(inspected["loras"], json!(["style.safetensors", "turbo.safetensors"]));
    assert_eq!(inspected["node_schemas"]["KSampler"]["found"], json!(true));
    assert_eq!(inspected["node_schemas"]["MissingNode"]["found"], json!(false));

    let batch = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: "enqueue".into(),
            profile: None,
            slot_ids: Some(vec!["Char_default".into()]),
            samples_per_slot: Some(2),
            max_anlas: Some(0),
            max_images: None,
            wait_ms: None,
            batch_id: None,
            acknowledge_discard: None,
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(batch["counts"]["completed"], json!(2));
    assert_eq!(upload_hits.load(Ordering::SeqCst), 1);
    assert_eq!(prompt_hits.load(Ordering::SeqCst), 2);
    let check_store = AtelierStore::open(ws).unwrap();
    let cands = check_store.list_candidates("Char_default", false).unwrap();
    assert_eq!(cands.len(), 2);
    assert!(cands.iter().all(|c| c.width == 128 && c.height == 192));
    drop(check_store);

    let mut store = AtelierStore::open(ws).unwrap();
    store
        .enqueue_batch(&[
            NewJobInput {
                id: "job-recover".into(),
                batch_id: "b-rec".into(),
                slot_id: "Char_default".into(),
                profile_path: "profiles/comfy.yaml".into(),
                backend: "comfyui".into(),
                sample_index: 3,
                seed: 777,
                depends_on: vec![],
                estimated_anlas: 0,
            },
            NewJobInput {
                id: "job-cancel".into(),
                batch_id: "b-can".into(),
                slot_id: "Char_default".into(),
                profile_path: "profiles/comfy.yaml".into(),
                backend: "comfyui".into(),
                sample_index: 4,
                seed: 888,
                depends_on: vec![],
                estimated_anlas: 0,
            },
        ])
        .unwrap();
    store.mark_job_submitting("job-recover").unwrap();
    store
        .mark_job_running("job-recover", Some("prompt-recover-1"))
        .unwrap();
    store
        .mark_job_uncertain("job-recover", "COMFYUI_TIMEOUT", "lost poll", None)
        .unwrap();

    store.mark_job_submitting("job-cancel").unwrap();
    store
        .mark_job_running("job-cancel", Some("prompt-cancel-1"))
        .unwrap();
    drop(store);

    let recovered = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: "recover".into(),
            profile: None,
            slot_ids: None,
            samples_per_slot: None,
            max_anlas: None,
            max_images: None,
            wait_ms: None,
            batch_id: Some("b-rec".into()),
            acknowledge_discard: None,
        },
        &runtime,
        &fast_worker_launcher(),
    )
    .unwrap();
    assert_eq!(recovered["recovered_completed"], json!(["job-recover"]));
    assert_eq!(prompt_hits.load(Ordering::SeqCst), 2);

    let cancelled = handle_batch(
        &BatchRequest {
            workspace_dir: ws.to_string_lossy().to_string(),
            action: "cancel".into(),
            profile: None,
            slot_ids: None,
            samples_per_slot: None,
            max_anlas: None,
            max_images: None,
            wait_ms: None,
            batch_id: Some("b-can".into()),
            acknowledge_discard: None,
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

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}
