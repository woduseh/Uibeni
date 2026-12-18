use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};
use tempfile::tempdir;
use uibeni_core::{
    cache::AtelierCache,
    config::{AppConfig, RuntimeConfig},
    error::UibeniError,
    export::{export_workspace, ExportOptions},
    from_yaml_str, init_workspace, init_workspace_with_options,
    manifest::SelectionState,
    profile::{load_profile, NOVELAI_DEFAULT_JITTER_MAX_MS, NOVELAI_DEFAULT_JITTER_MIN_MS},
    service::{
        dispatch_batch_command, dispatch_review_command, handle_batch, handle_explain_plan_cached,
        handle_plan_cached, handle_review, BatchCommand, BatchRequest, ExplainPlanRequest,
        PlanRequest, ReviewCommand, ReviewRequest, WorkerLauncher, DEFAULT_MAX_IMAGES,
    },
    store::{AtelierStore, CandidateRecord},
    worker::WorkerOptions,
    InitPreset,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn collect_files(dir: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if matches!(
                name,
                "target" | "node_modules" | "dist" | ".git" | ".uibeni"
            ) {
                continue;
            }
            collect_files(&path, exts, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| exts.contains(&e))
        {
            out.push(path);
        }
    }
}

fn strip_cfg_test_items(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let lines: Vec<&str> = src.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() == "#[cfg(test)]" {
            i += 1;
            let mut depth = 0i32;
            let mut saw_brace = false;
            while i < lines.len() {
                let line = lines[i];
                for ch in line.chars() {
                    if ch == '{' {
                        depth += 1;
                        saw_brace = true;
                    } else if ch == '}' {
                        depth -= 1;
                    }
                }
                i += 1;
                if (saw_brace && depth <= 0) || (!saw_brace && line.trim().ends_with(';')) {
                    break;
                }
            }
            continue;
        }
        out.push_str(lines[i]);
        out.push('\n');
        i += 1;
    }
    out
}

fn extract_toml_dep_keys(toml: &str, include_dev: bool) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let mut active = false;
    for raw_line in toml.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let header = &line[1..line.len() - 1].trim();
            active = *header == "dependencies"
                || *header == "workspace.dependencies"
                || header.ends_with(".dependencies")
                || (include_dev
                    && (*header == "dev-dependencies" || header.ends_with(".dev-dependencies")));
            continue;
        }
        if !active {
            continue;
        }
        if let Some((lhs, _)) = line.split_once('=') {
            let key = lhs
                .trim()
                .split('.')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .trim_matches('\'');
            if !key.is_empty() {
                keys.insert(key.to_string());
            }
        }
    }
    keys
}

fn extract_toml_section(toml: &str, header: &str) -> String {
    let mut in_section = false;
    let mut lines = Vec::new();
    for line in toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_section = trimmed == header;
            continue;
        }
        if in_section {
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn make_tiny_png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(w, h, image::Rgba([80, 140, 220, 255]));
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .expect("encode tiny png");
    buf.into_inner()
}

fn make_candidate(
    id: &str,
    slot_id: &str,
    file_rel_path: &str,
    rejected: bool,
    stage: &str,
) -> CandidateRecord {
    CandidateRecord {
        id: id.into(),
        slot_id: slot_id.into(),
        job_id: None,
        backend: "novelai".into(),
        profile_path: "profiles/nai_v5.yaml".into(),
        file_rel_path: file_rel_path.into(),
        sha256: format!("sha_{id}"),
        width: 64,
        height: 64,
        seed: 7,
        rejected,
        meta: json!({}),
        created_at: 1,
        dhash: None,
        sharpness: None,
        stage: stage.into(),
        parent_candidate_id: None,
        generation_hop: 0,
        recipe: None,
    }
}

#[test]
fn crate_dependency_boundaries() {
    let root = repo_root();
    let ws_toml = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let core_toml = fs::read_to_string(root.join("crates/uibeni-core/Cargo.toml")).unwrap();
    let cli_toml = fs::read_to_string(root.join("crates/uibeni-cli/Cargo.toml")).unwrap();
    let tauri_toml = fs::read_to_string(root.join("src-tauri/Cargo.toml")).unwrap();

    for (name, toml) in [
        ("Cargo.toml", &ws_toml),
        ("crates/uibeni-core/Cargo.toml", &core_toml),
        ("crates/uibeni-cli/Cargo.toml", &cli_toml),
        ("src-tauri/Cargo.toml", &tauri_toml),
    ] {
        let deps = extract_toml_dep_keys(toml, true);
        assert!(
            !deps.contains("serde_yaml"),
            "{name} must not depend on YAML 1.1 crate `serde_yaml`; use YAML 1.2 `serde-saphyr` so unquoted y/on/off/no stay strings"
        );
    }

    let core_deps = extract_toml_dep_keys(&core_toml, false);
    for forbidden in ["tauri", "clap"] {
        assert!(
            !core_deps.contains(forbidden),
            "uibeni-core must remain headless and not depend on `{forbidden}`"
        );
    }

    let core_only = [
        "rusqlite",
        "ureq",
        "tungstenite",
        "image",
        "webp",
        "serde-saphyr",
    ];
    for (crate_name, toml) in [
        ("crates/uibeni-cli/Cargo.toml", &cli_toml),
        ("src-tauri/Cargo.toml", &tauri_toml),
    ] {
        let deps = extract_toml_dep_keys(toml, false);
        for forbidden in core_only {
            assert!(
                !deps.contains(forbidden),
                "{crate_name} must delegate domain/IO work to uibeni-core instead of depending directly on `{forbidden}`"
            );
        }
    }
}

#[test]
fn workspace_versions_and_verify_gates_stay_in_sync() {
    let root = repo_root();
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let ws_pkg = extract_toml_section(&cargo_toml, "[workspace.package]");
    let cargo_ver = ws_pkg
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            trimmed
                .strip_prefix("version")
                .and_then(|rest| rest.split_once('='))
                .map(|(_, val)| val.trim().trim_matches('"').to_string())
        })
        .expect("[workspace.package] version in Cargo.toml");

    let pkg_json: Value =
        serde_json::from_str(&fs::read_to_string(root.join("package.json")).unwrap()).unwrap();
    assert_eq!(
        pkg_json["version"].as_str(),
        Some(cargo_ver.as_str()),
        "package.json version must match Cargo.toml [workspace.package].version"
    );

    let lock_json: Value =
        serde_json::from_str(&fs::read_to_string(root.join("package-lock.json")).unwrap()).unwrap();
    assert_eq!(
        lock_json["version"].as_str(),
        Some(cargo_ver.as_str()),
        "package-lock.json version must match Cargo.toml [workspace.package].version"
    );
    assert_eq!(
        lock_json["packages"][""]["version"].as_str(),
        Some(cargo_ver.as_str()),
        "package-lock.json root package version must match Cargo.toml [workspace.package].version"
    );

    let ci_yml = fs::read_to_string(root.join(".github/workflows/quality.yml")).unwrap();
    let verify_ps1 = fs::read_to_string(root.join("scripts/verify.ps1")).unwrap();
    for step in [
        "run check",
        "run test:web",
        "run build:web",
        "cargo fmt --all -- --check",
        "cargo clippy --workspace --all-targets -- -D warnings",
        "cargo test --workspace",
    ] {
        assert!(
            ci_yml.contains(step),
            ".github/workflows/quality.yml is missing required gate `{step}`"
        );
        assert!(
            verify_ps1.contains(step),
            "scripts/verify.ps1 is missing required gate `{step}`"
        );
    }
}

#[test]
fn store_deferred_transactions_confined_to_read_snapshot() {
    let store_dir = repo_root().join("crates/uibeni-core/src/store");
    let mut files = Vec::new();
    collect_files(&store_dir, &["rs"], &mut files);
    assert!(!files.is_empty());

    let mut deferred_occurrences = 0usize;
    for file in files {
        let raw = fs::read_to_string(&file).unwrap();
        let prod = strip_cfg_test_items(&raw);
        assert!(
            !prod.contains("TransactionBehavior::Deferred"),
            "{} uses TransactionBehavior::Deferred; use AtelierStore::write_tx() (IMMEDIATE) for writes",
            file.display()
        );
        let mut current_fn = String::new();
        for (idx, line) in prod.lines().enumerate() {
            let trimmed = line.trim();
            if let Some(after_fn) = trimmed.split("fn ").nth(1) {
                if let Some(name) = after_fn.split(['(', '<']).next() {
                    current_fn = name.trim().to_string();
                }
            }
            if trimmed.contains("BEGIN DEFERRED") {
                deferred_occurrences += 1;
                assert!(
                    file.ends_with("mod.rs") && current_fn == "read_snapshot_bundle",
                    "{}:{} uses BEGIN DEFERRED inside `{current_fn}`; only `read_snapshot_bundle` in store/mod.rs may open a deferred read snapshot",
                    file.display(),
                    idx + 1
                );
            }
        }
    }
    assert_eq!(
        deferred_occurrences, 1,
        "expected exactly one BEGIN DEFERRED in store/mod.rs::read_snapshot_bundle"
    );
}

#[test]
fn windows_verbatim_stripping_confined_to_paths_module() {
    let root = repo_root();
    let mut files = Vec::new();
    collect_files(&root.join("crates"), &["rs"], &mut files);
    collect_files(&root.join("src-tauri/src"), &["rs"], &mut files);

    for file in files {
        if file.ends_with(Path::new("crates/uibeni-core/src/paths.rs"))
            || file.ends_with(Path::new("architecture_invariants.rs"))
        {
            continue;
        }
        let raw = fs::read_to_string(&file).unwrap();
        let prod = strip_cfg_test_items(&raw);
        assert!(
            !prod.contains(r#"strip_prefix(r"\\?\"#) && !prod.contains(r#"strip_prefix("\\\\?\\"#),
            "{} duplicates Windows verbatim prefix stripping; delegate to `uibeni_core::paths`",
            file.display()
        );
    }
}

#[test]
fn secret_isolation_and_plain_text_atelier_defaults() {
    for poisoned in [
        "comfyui_url: http://127.0.0.1:8188\nnovelai_token: pst-secret\n",
        "novelai_url: https://image.novelai.net\napi_key: secret\n",
    ] {
        let err = from_yaml_str::<AppConfig>(poisoned)
            .expect_err("AppConfig must reject unknown secret fields");
        assert!(
            err.to_string().contains("unknown field"),
            "expected unknown field rejection, got: {err}"
        );
    }

    let serialized = serde_saphyr::to_string(&AppConfig::default()).unwrap();
    for forbidden in ["token", "secret", "password", "api_key"] {
        assert!(
            !serialized.to_ascii_lowercase().contains(forbidden),
            "AppConfig serialized YAML must never contain `{forbidden}`: {serialized}"
        );
    }

    for preset in [
        InitPreset::NaiV5,
        InitPreset::NaiV5Spicy,
        InitPreset::Hybrid,
        InitPreset::NaiV45,
        InitPreset::ComfyAnimaIlxl,
    ] {
        let dir = tempdir().unwrap();
        init_workspace_with_options(dir.path(), "BoundaryCheck", None, preset).unwrap();
        let gitignore = fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert!(
            gitignore.lines().any(|l| l.trim() == ".uibeni/"),
            "preset {preset:?} must ignore .uibeni/ in .gitignore"
        );
        assert!(
            !dir.path().join(".uibeni").exists(),
            "preset {preset:?} init must not create runtime .uibeni/ directory"
        );
        let manifest = fs::read_to_string(dir.path().join("uibeni.yaml")).unwrap();
        assert!(
            !manifest.contains("pst-") && !manifest.contains("novelai_token"),
            "preset {preset:?} manifest must never embed credentials"
        );
    }
}

#[test]
fn read_only_service_commands_create_no_runtime_dir() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "ReadOnlyAudit").unwrap();
    let ws = dir.path().to_string_lossy().to_string();
    let rt = RuntimeConfig::for_tests(
        "https://image.novelai.net".into(),
        None,
        "http://127.0.0.1:8188".into(),
    );
    let mut cache = AtelierCache::default();

    handle_plan_cached(
        &PlanRequest {
            workspace_dir: ws.clone(),
            ..Default::default()
        },
        None,
        &mut cache,
    )
    .unwrap();

    handle_explain_plan_cached(
        &ExplainPlanRequest {
            workspace_dir: ws.clone(),
            profile: None,
            slot_ids: Some(vec!["Char_Home_Default".into()]),
            slot_filter: None,
            lint_tags: true,
        },
        &mut cache,
    )
    .unwrap();

    handle_batch(
        &BatchRequest {
            workspace_dir: ws.clone(),
            action: uibeni_core::service::BatchAction::Status,
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    )
    .unwrap();

    handle_review(
        &ReviewRequest {
            workspace_dir: ws.clone(),
            action: uibeni_core::service::ReviewAction::Summary,
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    )
    .unwrap();

    let _ = handle_review(
        &ReviewRequest {
            workspace_dir: ws.clone(),
            action: uibeni_core::service::ReviewAction::PrepareEdit,
            slot_id: Some("Char_Home_Default".into()),
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    );

    let _ = handle_review(
        &ReviewRequest {
            workspace_dir: ws.clone(),
            action: uibeni_core::service::ReviewAction::Inspect,
            slot_id: Some("Char_Home_Default".into()),
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    );

    handle_review(
        &ReviewRequest {
            workspace_dir: ws.clone(),
            action: uibeni_core::service::ReviewAction::Gc,
            dry_run: Some(true),
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    )
    .unwrap();

    uibeni_core::service::dispatch_plan_command(
        uibeni_core::service::PlanCommand::Doctor {
            workspace_dir: ws.clone(),
        },
        None,
        &mut cache,
    )
    .unwrap();

    export_workspace(
        dir.path(),
        &ExportOptions {
            include_staged: true,
            dry_run: true,
            write_lockfile: false,
            ..Default::default()
        },
    )
    .unwrap();

    assert!(
        !dir.path().join(".uibeni").exists(),
        "read-only service commands must never create .uibeni/ on an untouched workspace"
    );
}

#[test]
fn safety_guardrails_defaults_and_batch_limits() {
    const {
        assert!(DEFAULT_MAX_IMAGES == 64);
        assert!(NOVELAI_DEFAULT_JITTER_MIN_MS >= 1500);
        assert!(NOVELAI_DEFAULT_JITTER_MIN_MS <= NOVELAI_DEFAULT_JITTER_MAX_MS);
    }
    assert_eq!(
        WorkerOptions::default().min_jitter_floor_ms,
        NOVELAI_DEFAULT_JITTER_MIN_MS
    );

    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "SafetyGuardrails").unwrap();
    let ws = dir.path().to_string_lossy().to_string();
    let rt = RuntimeConfig::for_tests(
        "https://image.novelai.net".into(),
        Some("pst-test".into()),
        "http://127.0.0.1:8188".into(),
    );

    // Omitted max_images trusts the agent and does not cap large batches.
    let large_ok = handle_batch(
        &BatchRequest {
            workspace_dir: ws.clone(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_id: Some("Char_Home_Default".into()),
            samples_per_slot: Some(DEFAULT_MAX_IMAGES + 1),
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    )
    .expect("omitted max_images must allow >64 images cleanly");
    assert_eq!(large_ok["enqueued"], json!(65));
    assert!(large_ok["max_anlas"].is_null());

    // Explicit max_images is strictly enforced.
    let batch_err = handle_batch(
        &BatchRequest {
            workspace_dir: ws.clone(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_ids: Some(vec!["Char_Home_Default".into()]),
            samples_per_slot: Some(DEFAULT_MAX_IMAGES + 1),
            max_images: Some(DEFAULT_MAX_IMAGES),
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    )
    .expect_err("enqueue above explicit max_images must fail");
    assert!(
        matches!(
            batch_err,
            UibeniError::BatchLimitExceeded {
                requested: 65,
                max_images: 64
            }
        ),
        "unexpected batch limit error: {batch_err}"
    );

    fs::write(
        dir.path().join("profiles/paid.yaml"),
        "backend: novelai\nmodel: nai-diffusion-5-full\nwidth: 832\nheight: 1216\nsteps: 32\nscale: 5.0\nbase_caption: \"1girl\"\n",
    )
    .unwrap();

    // Omitted max_anlas allows paid runs transparently while reporting estimated_anlas.
    let paid_ok = handle_batch(
        &BatchRequest {
            workspace_dir: ws.clone(),
            action: uibeni_core::service::BatchAction::Enqueue,
            profile: Some("profiles/paid.yaml".into()),
            slot_id: Some("Char_Home_Default".into()),
            samples_per_slot: Some(1),
            max_anlas: None,
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    )
    .expect("omitted max_anlas must trust agent while reporting estimated_anlas");
    assert!(paid_ok["estimated_anlas"].as_u64().unwrap() > 0);

    // Explicit max_anlas: Some(0) strictly blocks paid enqueue.
    let budget_err = handle_batch(
        &BatchRequest {
            workspace_dir: ws.clone(),
            action: uibeni_core::service::BatchAction::Enqueue,
            profile: Some("profiles/paid.yaml".into()),
            slot_ids: Some(vec!["Char_Home_Default".into()]),
            samples_per_slot: Some(1),
            max_anlas: Some(0),
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    )
    .expect_err("explicit max_anlas=0 must block paid enqueue");
    assert!(
        matches!(budget_err, UibeniError::BudgetExceeded { max_anlas: 0, .. }),
        "unexpected enqueue budget error: {budget_err}"
    );

    let mut store = AtelierStore::open(dir.path()).unwrap();
    let cand_path = dir
        .path()
        .join(".uibeni/candidates/Char_Home_Default/c1.png");
    fs::create_dir_all(cand_path.parent().unwrap()).unwrap();
    fs::write(&cand_path, make_tiny_png(64, 64)).unwrap();
    store
        .insert_candidate_standalone(&make_candidate(
            "c1",
            "Char_Home_Default",
            ".uibeni/candidates/Char_Home_Default/c1.png",
            false,
            "draft",
        ))
        .unwrap();
    store.stage_pick("Char_Home_Default", "c1").unwrap();

    let refine_limit_err = handle_batch(
        &BatchRequest {
            workspace_dir: ws.clone(),
            action: uibeni_core::service::BatchAction::Refine,
            profile: Some("profiles/nai_v5.yaml".into()),
            slot_ids: Some(vec!["Char_Home_Default".into()]),
            samples_per_slot: Some(DEFAULT_MAX_IMAGES + 1),
            max_images: Some(DEFAULT_MAX_IMAGES),
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    )
    .expect_err("refine above explicit max_images must fail");
    assert!(matches!(
        refine_limit_err,
        UibeniError::BatchLimitExceeded {
            requested: 65,
            max_images: 64
        }
    ));

    let refine_budget_err = handle_batch(
        &BatchRequest {
            workspace_dir: ws,
            action: uibeni_core::service::BatchAction::Refine,
            profile: Some("profiles/paid.yaml".into()),
            slot_ids: Some(vec!["Char_Home_Default".into()]),
            samples_per_slot: Some(1),
            max_anlas: Some(0),
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    )
    .expect_err("explicit max_anlas=0 must block paid refine");
    assert!(matches!(
        refine_budget_err,
        UibeniError::BudgetExceeded { max_anlas: 0, .. }
    ));
}

#[test]
fn locked_slot_protects_implicit_sweeps_and_winner_while_trusting_explicit_agent_actions() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "LockTrustMatrix").unwrap();
    let ws = dir.path().to_string_lossy().to_string();
    let rt = RuntimeConfig::for_tests(
        "https://image.novelai.net".into(),
        Some("pst-test".into()),
        "http://127.0.0.1:8188".into(),
    );

    let slot = "Char_Home_Default";
    let png = make_tiny_png(64, 64);
    let cand1 = dir
        .path()
        .join(".uibeni/candidates/Char_Home_Default/c1.png");
    let cand2 = dir
        .path()
        .join(".uibeni/candidates/Char_Home_Default/c2.png");
    let ext_edit = dir.path().join("edited.png");
    fs::create_dir_all(cand1.parent().unwrap()).unwrap();
    fs::write(&cand1, &png).unwrap();
    fs::write(&cand2, &png).unwrap();
    fs::write(&ext_edit, &png).unwrap();

    let mut store = AtelierStore::open(dir.path()).unwrap();
    for (id, rel, rejected) in [
        ("c1", "candidates/Char_Home_Default/c1.png", false),
        ("c2", "candidates/Char_Home_Default/c2.png", true),
    ] {
        store
            .insert_candidate_standalone(&make_candidate(id, slot, rel, rejected, "final"))
            .unwrap();
    }
    store.lock_pick(slot, "c1").unwrap();
    drop(store);

    // 1. Implicit bulk enqueue (slot_ids omitted) must skip locked slots.
    let implicit_enq: BatchCommand = serde_json::from_value(json!({
        "action": "enqueue",
        "workspace_dir": ws,
        "samples_per_slot": 1
    }))
    .unwrap();
    let implicit_res = dispatch_batch_command(implicit_enq, &rt, &WorkerLauncher::None).unwrap();
    assert!(
        !implicit_res["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|j| j["slot_id"] == json!(slot)),
        "implicit bulk enqueue must skip locked slots"
    );

    // 2. Implicit bulk refine (slot_ids omitted) must also skip locked slots.
    let implicit_ref: BatchCommand = serde_json::from_value(json!({
        "action": "refine",
        "workspace_dir": ws,
        "profile": "profiles/nai_v5.yaml",
        "samples_per_slot": 1
    }))
    .unwrap();
    let implicit_ref_res =
        dispatch_batch_command(implicit_ref, &rt, &WorkerLauncher::None).unwrap();
    assert_eq!(implicit_ref_res["enqueued"], json!(0));

    // 3. Rejecting the currently locked winner candidate directly is still blocked.
    for cmd in [
        serde_json::from_value::<ReviewCommand>(json!({
            "action": "reject",
            "workspace_dir": ws,
            "slot_id": slot,
            "candidate_id": "c1"
        }))
        .unwrap(),
        serde_json::from_value::<ReviewCommand>(json!({
            "action": "decide",
            "workspace_dir": ws,
            "rejects": { slot: ["c1"] }
        }))
        .unwrap(),
    ] {
        let err = dispatch_review_command(cmd, &rt, &WorkerLauncher::None)
            .expect_err("rejecting locked winner without unlock/replacement must fail");
        assert!(matches!(err, UibeniError::SlotLocked(ref s) if s == slot));
    }

    // 4. Non-winner cleanup, unreject, crop, lock, unlock, ingest, and explicit enqueue/reroll work seamlessly.
    let unreject_cmd: ReviewCommand = serde_json::from_value(json!({
        "action": "unreject",
        "workspace_dir": ws,
        "slot_id": slot,
        "candidate_id": "c2"
    }))
    .unwrap();
    let unrej_res = dispatch_review_command(unreject_cmd, &rt, &WorkerLauncher::None).unwrap();
    assert_eq!(unrej_res["restored_count"], json!(1));

    let crop_cmd: ReviewCommand = serde_json::from_value(json!({
        "action": "decide",
        "workspace_dir": ws,
        "crops": { slot: { "x": 0.1, "y": 0.1, "w": 0.8, "h": 0.8 } }
    }))
    .unwrap();
    let crop_res = dispatch_review_command(crop_cmd, &rt, &WorkerLauncher::None).unwrap();
    assert_eq!(crop_res["cropped_count"], json!(1));
    assert_eq!(
        crop_res["selections"][slot]["state"]["state"],
        json!("locked")
    );

    let unlock_cmd: ReviewCommand = serde_json::from_value(json!({
        "action": "unlock",
        "workspace_dir": ws,
        "slot_id": slot
    }))
    .unwrap();
    let unlock_res = dispatch_review_command(unlock_cmd, &rt, &WorkerLauncher::None).unwrap();
    assert_eq!(unlock_res["unlocked_count"], json!(1));
    assert_eq!(
        unlock_res["selections"][slot]["state"]["state"],
        json!("staged")
    );

    let relock_cmd: ReviewCommand = serde_json::from_value(json!({
        "action": "lock",
        "workspace_dir": ws,
        "slot_id": slot,
        "candidate_id": "c2"
    }))
    .unwrap();
    let relock_res = dispatch_review_command(relock_cmd, &rt, &WorkerLauncher::None).unwrap();
    assert_eq!(relock_res["locked_count"], json!(1));
    assert_eq!(
        relock_res["selections"][slot]["state"]["candidate_id"],
        json!("c2")
    );

    let ext_edit_str = ext_edit.to_string_lossy().to_string();
    let ingest_lock: ReviewCommand = serde_json::from_value(json!({
        "action": "ingest",
        "workspace_dir": ws,
        "slot_id": slot,
        "image_path": ext_edit_str,
        "auto_lock": true
    }))
    .unwrap();
    let ing_res = dispatch_review_command(ingest_lock, &rt, &WorkerLauncher::None).unwrap();
    assert_eq!(ing_res["items"][0]["locked"], json!(true));
    assert_eq!(ing_res["items"][0]["selection"]["state"], json!("locked"));

    let explicit_reroll: ReviewCommand = serde_json::from_value(json!({
        "action": "reroll",
        "workspace_dir": ws,
        "slot_id": slot,
        "samples_per_slot": 1
    }))
    .unwrap();
    let reroll_res = dispatch_review_command(explicit_reroll, &rt, &WorkerLauncher::None).unwrap();
    assert_eq!(reroll_res["enqueued"], json!(1));
    let ro = AtelierStore::open_read_only(dir.path()).unwrap().unwrap();
    assert_eq!(ro.get_selection(slot).unwrap().state, SelectionState::Empty);
}

#[test]
fn profiles_reject_unknown_yaml_fields() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("profiles")).unwrap();
    fs::write(
        dir.path().join("profiles/bad_nai.yaml"),
        "backend: novelai\nmodel: nai-diffusion-5-full\nbase_caption: \"1girl\"\nextra_unknown: 1\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("profiles/bad_comfy.yaml"),
        "backend: comfyui\nworkflow: workflows/a.json\nextra_unknown: 1\n",
    )
    .unwrap();

    for rel in ["profiles/bad_nai.yaml", "profiles/bad_comfy.yaml"] {
        let err =
            load_profile(dir.path(), rel).expect_err(&format!("{rel} must reject unknown fields"));
        assert!(
            err.to_string().contains("unknown field"),
            "{rel} unexpected error: {err}"
        );
    }
}

#[test]
fn export_refuses_uifumi_files_and_unsafe_paths_while_allowing_custom_image_dirs() {
    let dir = tempdir().unwrap();
    let bot_dir = dir.path().join("bot");
    fs::create_dir_all(&bot_dir).unwrap();
    let charx_path = bot_dir.join("character.charx");
    fs::write(&charx_path, b"untouched-charx").unwrap();

    for bad_output in [
        "character.charx",
        "lorebook.json",
        "../escape.webp",
        ".git/hook.webp",
        ".uibeni/escape.webp",
        "assets/other/image/slot.cbs",
    ] {
        let ws = tempdir().unwrap();
        let target_str = bot_dir.to_string_lossy().replace('\\', "/");
        fs::write(
            ws.path().join("uibeni.yaml"),
            format!(
                r#"version: 1
name: "ExportBoundary"
target:
  uifumi_bot_dir: "{target_str}"
slots:
  - id: BadSlot
    role: inline
    output_template: "{bad_output}"
"#
            ),
        )
        .unwrap();

        let cand_path = ws.path().join(".uibeni/candidates/BadSlot/c1.png");
        fs::create_dir_all(cand_path.parent().unwrap()).unwrap();
        fs::write(&cand_path, make_tiny_png(32, 32)).unwrap();
        let mut store = AtelierStore::open(ws.path()).unwrap();
        store
            .insert_candidate_standalone(&make_candidate(
                "c1",
                "BadSlot",
                ".uibeni/candidates/BadSlot/c1.png",
                false,
                "final",
            ))
            .unwrap();
        store.lock_pick("BadSlot", "c1").unwrap();
        drop(store);

        let err = export_workspace(ws.path(), &ExportOptions::default())
            .expect_err(&format!("export must refuse `{bad_output}`"));
        assert!(
            !err.to_string().is_empty(),
            "expected error for `{bad_output}`"
        );
    }

    // Custom clean relative image paths inside target_dir (e.g., Native Work images/) are allowed.
    let ws_ok = tempdir().unwrap();
    let target_str = bot_dir.to_string_lossy().replace('\\', "/");
    fs::write(
        ws_ok.path().join("uibeni.yaml"),
        format!(
            r#"version: 1
name: "CustomImageDir"
target:
  work_dir: "{target_str}"
slots:
  - id: HeroBg
    role: inline
    output_path: "images/hero_bg.webp"
"#
        ),
    )
    .unwrap();
    let png = make_tiny_png(32, 32);
    let cand_path = ws_ok.path().join(".uibeni/candidates/HeroBg/c1.png");
    fs::create_dir_all(cand_path.parent().unwrap()).unwrap();
    fs::write(&cand_path, &png).unwrap();
    let mut cand = make_candidate("c1", "HeroBg", "candidates/HeroBg/c1.png", false, "final");
    cand.sha256 = uibeni_core::comfyui::sha256_hex(&png);
    let mut store = AtelierStore::open(ws_ok.path()).unwrap();
    store.insert_candidate_standalone(&cand).unwrap();
    store.lock_pick("HeroBg", "c1").unwrap();
    drop(store);
    let report = export_workspace(ws_ok.path(), &ExportOptions::default()).unwrap();
    assert_eq!(report.exported_count, 1);
    assert!(bot_dir.join("images/hero_bg.webp").is_file());

    assert_eq!(fs::read(&charx_path).unwrap(), b"untouched-charx");
}

fn strip_inline_code(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_code = false;
    for ch in line.chars() {
        if ch == '`' {
            in_code = !in_code;
        } else if !in_code {
            out.push(ch);
        }
    }
    out
}

#[test]
fn markdown_local_links_resolve() {
    let root = repo_root();
    let mut md_files = Vec::new();
    collect_files(&root, &["md"], &mut md_files);

    for md in md_files {
        let base_dir = md.parent().unwrap_or(&root);
        let raw = fs::read_to_string(&md).unwrap();
        let mut in_fence = false;
        for line in raw.lines() {
            if line.trim_start().starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if in_fence {
                continue;
            }
            let cleaned = strip_inline_code(line);
            let mut cursor = cleaned.as_str();
            while let Some(open) = cursor.find("](") {
                cursor = &cursor[open + 2..];
                let Some(close) = cursor.find(')') else {
                    break;
                };
                let target = cursor[..close].trim();
                cursor = &cursor[close + 1..];
                if target.is_empty()
                    || target.starts_with("http://")
                    || target.starts_with("https://")
                    || target.starts_with("mailto:")
                    || target.starts_with('#')
                {
                    continue;
                }
                let rel = target.split('#').next().unwrap_or("").trim();
                if rel.is_empty() {
                    continue;
                }
                let resolved = base_dir.join(rel);
                assert!(
                    resolved.exists(),
                    "{} contains broken local markdown link `{target}` (resolved to {})",
                    md.display(),
                    resolved.display()
                );
            }
        }
    }
}
