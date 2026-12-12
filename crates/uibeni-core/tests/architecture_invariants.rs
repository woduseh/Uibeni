use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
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
    store::{AtelierStore, CandidateRecord, CropRect},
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
            profile: None,
            slot_filter: None,
            preflight: false,
            refresh_cache: false,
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
            workspace_dir: ws,
            action: uibeni_core::service::ReviewAction::PrepareEdit,
            slot_id: Some("Char_Home_Default".into()),
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    );

    export_workspace(
        dir.path(),
        &ExportOptions {
            include_staged: true,
            dry_run: true,
            slot_ids: None,
            force: false,
            prune_orphans: false,
            write_lockfile: false,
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

    let batch_err = handle_batch(
        &BatchRequest {
            workspace_dir: ws.clone(),
            action: uibeni_core::service::BatchAction::Enqueue,
            slot_ids: Some(vec!["Char_Home_Default".into()]),
            samples_per_slot: Some(DEFAULT_MAX_IMAGES + 1),
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    )
    .expect_err("enqueue above DEFAULT_MAX_IMAGES must fail");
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

    let budget_err = handle_batch(
        &BatchRequest {
            workspace_dir: ws.clone(),
            action: uibeni_core::service::BatchAction::Enqueue,
            profile: Some("profiles/paid.yaml".into()),
            slot_ids: Some(vec!["Char_Home_Default".into()]),
            samples_per_slot: Some(1),
            max_anlas: None,
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    )
    .expect_err("default max_anlas must block paid enqueue");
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
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    )
    .expect_err("refine above DEFAULT_MAX_IMAGES must fail");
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
            max_anlas: None,
            ..Default::default()
        },
        &rt,
        &WorkerLauncher::None,
    )
    .expect_err("default max_anlas must block paid refine");
    assert!(matches!(
        refine_budget_err,
        UibeniError::BudgetExceeded { max_anlas: 0, .. }
    ));
}

fn batch_command_blocks_locked_slot(cmd: &BatchCommand) -> bool {
    match cmd {
        BatchCommand::Enqueue { .. } | BatchCommand::Refine { .. } => true,
        BatchCommand::Status { .. }
        | BatchCommand::Pause { .. }
        | BatchCommand::Resume { .. }
        | BatchCommand::Cancel { .. }
        | BatchCommand::Recover { .. } => false,
    }
}

fn review_command_blocks_locked_slot(cmd: &ReviewCommand) -> bool {
    match cmd {
        ReviewCommand::StagePick { .. }
        | ReviewCommand::Reject { .. }
        | ReviewCommand::Unreject { .. }
        | ReviewCommand::Reroll { .. }
        | ReviewCommand::Decide { .. }
        | ReviewCommand::Ingest { .. } => true,
        ReviewCommand::Summary { .. }
        | ReviewCommand::ContactSheet { .. }
        | ReviewCommand::Lookbook { .. }
        | ReviewCommand::StagePreview { .. }
        | ReviewCommand::PrepareEdit { .. } => false,
    }
}

#[test]
fn locked_slot_blocks_all_agent_mutation_paths() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "LockGuardMatrix").unwrap();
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
        ("c1", ".uibeni/candidates/Char_Home_Default/c1.png", false),
        ("c2", ".uibeni/candidates/Char_Home_Default/c2.png", true),
    ] {
        store
            .insert_candidate_standalone(&make_candidate(id, slot, rel, rejected, "final"))
            .unwrap();
    }
    store.lock_pick(slot, "c1").unwrap();
    drop(store);

    let batch_commands: Vec<BatchCommand> = vec![
        serde_json::from_value(json!({
            "action": "enqueue",
            "workspace_dir": ws,
            "slot_ids": [slot],
            "samples_per_slot": 1
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "action": "refine",
            "workspace_dir": ws,
            "profile": "profiles/nai_v5.yaml",
            "slot_ids": [slot],
            "samples_per_slot": 1
        }))
        .unwrap(),
    ];
    for cmd in batch_commands {
        assert!(batch_command_blocks_locked_slot(&cmd));
        let err = dispatch_batch_command(cmd, &rt, &WorkerLauncher::None)
            .expect_err("mutating BatchCommand must reject locked slot");
        assert!(
            matches!(err, UibeniError::SlotLocked(ref s) if s == slot),
            "unexpected BatchCommand error: {err}"
        );
    }

    let ext_edit_str = ext_edit.to_string_lossy().to_string();
    let mut picks = BTreeMap::new();
    picks.insert(slot.to_string(), "c1".to_string());
    let mut rejects = BTreeMap::new();
    rejects.insert(slot.to_string(), vec!["c1".to_string()]);
    let mut crops = BTreeMap::new();
    crops.insert(
        slot.to_string(),
        CropRect {
            x: 0.0,
            y: 0.0,
            w: 0.5,
            h: 0.5,
        },
    );

    let review_commands: Vec<ReviewCommand> = vec![
        serde_json::from_value(json!({
            "action": "stage_pick",
            "workspace_dir": ws,
            "slot_id": slot,
            "candidate_id": "c1"
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "action": "reject",
            "workspace_dir": ws,
            "slot_id": slot,
            "candidate_id": "c1"
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "action": "unreject",
            "workspace_dir": ws,
            "slot_id": slot,
            "candidate_id": "c2"
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "action": "reroll",
            "workspace_dir": ws,
            "slot_id": slot,
            "samples_per_slot": 1
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "action": "decide",
            "workspace_dir": ws,
            "picks": picks
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "action": "decide",
            "workspace_dir": ws,
            "rejects": rejects
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "action": "decide",
            "workspace_dir": ws,
            "crops": crops
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "action": "decide",
            "workspace_dir": ws,
            "reroll_slots": [slot]
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "action": "ingest",
            "workspace_dir": ws,
            "slot_id": slot,
            "image_path": ext_edit_str,
            "auto_stage": true
        }))
        .unwrap(),
    ];
    for cmd in review_commands {
        assert!(review_command_blocks_locked_slot(&cmd));
        let err = dispatch_review_command(cmd, &rt, &WorkerLauncher::None)
            .expect_err("mutating ReviewCommand must reject locked slot");
        assert!(
            matches!(err, UibeniError::SlotLocked(ref s) if s == slot),
            "unexpected ReviewCommand error: {err}"
        );
    }

    let ingest_only: ReviewCommand = serde_json::from_value(json!({
        "action": "ingest",
        "workspace_dir": ws,
        "slot_id": slot,
        "image_path": ext_edit_str,
        "auto_stage": false
    }))
    .unwrap();
    dispatch_review_command(ingest_only, &rt, &WorkerLauncher::None)
        .expect("ingest with auto_stage=false may archive a candidate without altering lock");
    let ro = AtelierStore::open_read_only(dir.path()).unwrap().unwrap();
    assert_eq!(
        ro.get_selection(slot).unwrap().state,
        SelectionState::Locked {
            candidate_id: "c1".into()
        },
        "ingest(auto_stage=false) must preserve Locked selection untouched"
    );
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
fn export_refuses_uifumi_files_and_paths_outside_assets_or_refs() {
    let dir = tempdir().unwrap();
    let bot_dir = dir.path().join("bot");
    fs::create_dir_all(&bot_dir).unwrap();
    let charx_path = bot_dir.join("character.charx");
    fs::write(&charx_path, b"untouched-charx").unwrap();

    for bad_output in [
        "character.charx",
        "lorebook.json",
        "../escape.webp",
        "custom/sprite.webp",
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
