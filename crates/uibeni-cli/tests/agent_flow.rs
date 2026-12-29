use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
};
use tempfile::tempdir;
use uibeni_core::store::{queue_db_path, AtelierStore};

fn cli(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_uibeni"));
    command
        .current_dir(root)
        .env("UIBENI_CLI_BIN", env!("CARGO_BIN_EXE_uibeni"))
        .env("UIBENI_CONFIG_PATH", root.join("mock-config.yaml"))
        .env("UIBENI_DISABLE_WINCRED", "1")
        .env("NOVELAI_API_TOKEN", "pst-local-fixture")
        .env("UIBENI_NOVELAI_URL", "http://127.0.0.1:1")
        .env("UIBENI_COMFYUI_URL", "http://127.0.0.1:1");
    command
}

fn run(root: &Path, args: &[&str]) -> Value {
    let out = cli(root).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn ingest(root: &Path, slot: &str) -> String {
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/icons/128x128.png");
    let report = run(
        root,
        &["ingest", "작업", slot, sample.to_str().unwrap(), "--stage"],
    );
    report["items"][0]["candidate_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn cli_discovers_inputs_and_paginates_a_minimal_workspace_without_starting_a_worker() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let schema = run(root, &["schema", "uibeni_review", "contact_sheet"]);
    let fields = &schema["inputSchema"]["properties"];
    assert_eq!(fields["action"]["enum"], json!(["contact_sheet"]));
    assert!(fields.get("limit").is_some());
    assert!(fields.get("max_slots_per_sheet").is_some());
    assert!(fields.get("candidate_id").is_none());
    let schema = run(root, &["schema", "uibeni_review", "stage_pick"]);
    assert!(schema["inputSchema"]["required"]
        .as_array()
        .unwrap()
        .contains(&json!("candidate_id")));
    let unstage_schema = run(root, &["schema", "uibeni_review", "unstage"]);
    assert!(unstage_schema["inputSchema"]["properties"]
        .get("require_unlocked")
        .is_some());
    let init = run(
        root,
        &[
            "init", "작업", "--slot", "Hero", "--slot", "Day", "--preset", "comfyui", "--json",
        ],
    );
    let manifest = Path::new(init["manifest_path"].as_str().unwrap());
    assert!(manifest.is_absolute() && manifest.is_file());
    let page = |offset| {
        run(
            root,
            &[
                "status",
                "작업",
                "--json",
                "--compact",
                "--offset",
                offset,
                "--limit",
                "1",
            ],
        )
    };
    let first = page("0");
    let last = page("1");
    assert_eq!(first["matched_slots"], 2);
    assert_eq!(first["total_slots"], 1);
    assert_eq!(first["next_offset"], 1);
    assert_eq!(last["next_offset"], Value::Null);
    assert_ne!(first["slots"][0]["slot_id"], last["slots"][0]["slot_id"]);
    assert_eq!(first["paused"], false);
    assert_eq!(first["queue_counts"]["cancelling"], 0);
    let args = json!({"workspace_dir":"작업","action":"enqueue","dry_run":true,"compact":true});
    let preview = run(root, &["call", "uibeni_batch", "--args", &args.to_string()]);
    assert_eq!(preview["planned_images"], 2);
    assert_eq!(preview["initial_waiting_anchor"], 0);
    assert!(!root.join("작업/.uibeni").exists());
}

#[test]
fn init_paths_and_export_defaults_round_trip_through_the_cli_and_tool() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let invalid = cli(root)
        .args(["init", "작업", "--assets-subdir", "../other"])
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(!root.join("작업").exists());
    run(
        root,
        &[
            "init",
            "작업",
            "--slot",
            "Hero",
            "--target",
            "../모듈",
            "--assets-subdir",
            "assets",
            "--json",
        ],
    );
    let id = ingest(root, "Hero");
    let locked_only = run(root, &["export", "작업", "--dry-run"]);
    assert_eq!(locked_only["exported_count"], 0);
    assert_eq!(locked_only["skipped_staged_count"], 1);
    let export = |changed| {
        run(
            root,
            &[
                "call",
                "uibeni_export",
                "--args",
                &json!({"workspace_dir":"작업","changed_only":changed}).to_string(),
            ],
        )
    };
    let staged = export(true);
    assert_eq!(staged["items"][0]["candidate_id"], id);
    assert_eq!(staged["items"][0]["output_rel_path"], "assets/Hero.webp");
    let file = Path::new(staged["items"][0]["abs_path"].as_str().unwrap());
    assert_eq!(
        file.canonicalize().unwrap(),
        root.join("모듈/assets/Hero.webp").canonicalize().unwrap()
    );
    let second = export(true);
    assert_eq!(second["unchanged_count"], 1);
    assert_eq!(second["items"], json!([]));
    assert_eq!(
        export(false)["items"][0]["abs_path"],
        staged["items"][0]["abs_path"]
    );
}

#[test]
fn cli_lock_and_crop_are_one_decision_even_on_failure() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "작업", "--slot", "Hero", "--json"]);
    let id = ingest(root, "Hero");
    let store = AtelierStore::open_read_only(&root.join("작업"))
        .unwrap()
        .unwrap();
    let before = store.studio_rev().unwrap();
    let staged = store.get_selection("Hero").unwrap();
    for args in [
        &["lock", "작업", "Hero", "#1", "--crop", "0,0,2,1"][..],
        &["lock", "작업", "Hero", "#9", "--crop", "0,0,0.5,1"],
        &["lock", "작업", "Hero", " "],
        &["lock", "작업", "Hero", "--all-staged"],
        &["lock", "작업", "--all-staged", "--crop", "0,0,0.5,1"],
        &["unlock", "작업", "Hero", "--all-locked"],
    ] {
        assert!(
            !cli(root).args(args).output().unwrap().status.success(),
            "{args:?}"
        );
        assert_eq!(store.studio_rev().unwrap(), before);
        let after = store.get_selection("Hero").unwrap();
        assert_eq!(after.state, staged.state);
        assert_eq!(after.crop, staged.crop);
    }
    let locked = run(root, &["lock", "작업", "Hero", "#1", "--crop", "0,0,0.5,1"]);
    assert_eq!(locked["selection"]["state"]["candidate_id"], id);
    assert_eq!(locked["selection"]["state"]["state"], "locked");
    assert_eq!(locked["selection"]["crop"]["w"], 0.5);
    assert_eq!(store.studio_rev().unwrap(), before + 1);
    let changed = run(
        root,
        &["status", "작업", "--json", "--compact", "--changed-only"],
    );
    assert_eq!(changed["locked_slots"], 1);
}

#[test]
fn persistent_mcp_releases_the_queue_and_never_shifts_inline_images_to_another_slot() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let ws = root.join("작업");
    run(
        root,
        &[
            "init", "작업", "--slot", "Hero", "--slot", "Scene", "--json",
        ],
    );
    let ids = [ingest(root, "Hero"), ingest(root, "Scene")];
    // A broken backend configuration should not disable local review or pause.
    fs::write(root.join("mock-config.yaml"), "invalid: [").unwrap();
    let mut child = cli(root)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut send = |tool: &str, mut args: Value| {
        args["workspace_dir"] = json!(ws);
        let rpc = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":tool,"arguments":args}});
        writeln!(child.stdin.as_mut().unwrap(), "{rpc}").unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        response["result"].clone()
    };
    let plan = send("uibeni_plan", json!({"action":"plan"}));
    assert_eq!(plan["isError"], false);
    assert!(queue_db_path(&ws).is_file());
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Request DELETE access only. No rename or deletion takes place.
        fs::OpenOptions::new()
            .access_mode(0x10000)
            .open(queue_db_path(&ws))
            .expect("idle plan cache held queue.db open");
    }
    assert_eq!(
        send("uibeni_batch", json!({"action":"pause"}))["isError"],
        false
    );
    assert_eq!(
        send("uibeni_review", json!({"action":"lock","all_staged":true}))["isError"],
        false
    );
    let inspect = |inline| json!({"action":"inspect","slot_ids":["Hero","Scene"],"compact":true,"inline_image":inline});
    let metadata = send("uibeni_review", inspect(false));
    let body: Value =
        serde_json::from_str(metadata["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["count"], 2);
    for (row, id) in body["items"].as_array().unwrap().iter().zip(ids) {
        assert_eq!(row["candidate_id"], id);
        assert!(row.get("recipe").is_none());
    }
    let path = Path::new(body["items"][0]["file_path"].as_str().unwrap());
    assert!(path
        .canonicalize()
        .unwrap()
        .starts_with(ws.canonicalize().unwrap()));
    fs::write(path, []).unwrap();
    for missing in [false, true] {
        if missing {
            fs::remove_file(path).unwrap();
        }
        let failed = send("uibeni_review", inspect(true));
        assert_eq!(failed["isError"], true);
        assert_eq!(failed["content"].as_array().unwrap().len(), 1);
        assert_eq!(failed["content"][0]["type"], "text");
        assert_eq!(send("uibeni_review", inspect(false)), metadata);
    }
    for args in [
        json!({"action":"cancel","batch_id":null}),
        json!({"action":"enqueue","dry_run":null}),
        json!({"action":"enqueue","slot_ids":null}),
    ] {
        let response = send("uibeni_batch", args);
        assert_eq!(response["isError"], true);
        assert!(response["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("cannot be null"));
    }
    assert!(child.wait().unwrap().success());
}

#[test]
fn cli_unstage_clears_staged_slots_without_touching_locks_or_files() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    run(
        root,
        &[
            "init", "작업", "--slot", "Hero", "--slot", "Side", "--slot", "Locked", "--json",
        ],
    );
    let hero_id = ingest(root, "Hero");
    let _side_id = ingest(root, "Side");
    let locked_id = ingest(root, "Locked");
    run(root, &["lock", "작업", "Locked", "#1"]);

    // Reject conflicting flags and protect locked slots.
    for args in [
        &["unstage", "작업", "Hero", "--all-staged"][..],
        &["unstage", "작업", "Locked"],
    ] {
        assert!(
            !cli(root).args(args).output().unwrap().status.success(),
            "{args:?}"
        );
    }

    // Single slot unstage returns empty selection while keeping candidate file intact.
    let single = run(root, &["unstage", "작업", "Hero"]);
    assert_eq!(single["selection"]["state"]["state"], "empty");

    // --all-staged clears remaining staged slots without disturbing locked slots.
    let batch = run(root, &["unstage", "작업", "--all-staged"]);
    assert_eq!(batch["unstaged_count"], 1);
    assert_eq!(batch["selections"][0]["slot_id"], "Side");
    assert_eq!(batch["selections"][0]["state"]["state"], "empty");

    let status = run(root, &["status", "작업", "--json"]);
    assert_eq!(status["empty_slots"], 2);
    assert_eq!(status["staged_slots"], 0);
    assert_eq!(status["locked_slots"], 1);
    let hero_slot = status["slots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["slot_id"] == "Hero")
        .unwrap();
    assert_eq!(hero_slot["candidate_count"], 1);
    assert_eq!(hero_slot["latest_candidate_id"], hero_id);
    let locked_slot = status["slots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["slot_id"] == "Locked")
        .unwrap();
    assert_eq!(locked_slot["selection"]["state"], "locked");
    assert_eq!(locked_slot["selection"]["candidate_id"], locked_id);
}
