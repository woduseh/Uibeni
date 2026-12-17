use rusqlite::Connection;
use std::{fs, path::Path};
use tempfile::{tempdir, TempDir};
use uibeni_core::{
    comfyui::sha256_hex,
    doctor::inspect_workspace,
    export::{export_workspace, AtelierLockfile, ExportOptions, LOCKFILE_FILENAME},
    from_yaml_str,
    ingest::{ingest_candidates, IngestItem},
    store::queue_db_path,
};

fn atelier() -> TempDir {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("ws")).unwrap();
    dir
}

fn manifest(ws: &Path, slots: &str) {
    fs::write(
        ws.join("uibeni.yaml"),
        format!("name: safety\ntarget: {{uifumi_bot_dir: ../bot}}\n{slots}\n"),
    )
    .unwrap();
}

fn stage(ws: &Path, slot: &str, color: u8) -> String {
    let src = ws.join("test.png");
    image::RgbaImage::from_pixel(16, 16, image::Rgba([color, 0, 0, 255]))
        .save(&src)
        .unwrap();
    let (result, _) = ingest_candidates(
        ws,
        &[IngestItem {
            slot_id: slot.into(),
            image_path: src.to_string_lossy().into_owned(),
            auto_stage: Some(true),
            ..Default::default()
        }],
    )
    .unwrap();
    result.items[0].file_path.clone()
}

fn opts() -> ExportOptions {
    ExportOptions {
        include_staged: true,
        ..Default::default()
    }
}

const ONE: &str = "slots: [{id: A, output_path: assets/A.png}]";
const TWO: &str = "slots: [{id: A, output_path: assets/A.png}, {id: B, output_path: assets/B.png}]";

#[test]
fn new_relative_target_keeps_its_key_and_external_edits_survive_force_and_prune() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    let asset = dir.path().join("bot/assets/A.png");
    manifest(&ws, ONE);
    stage(&ws, "A", 50);
    export_workspace(&ws, &opts()).unwrap();
    assert_eq!(export_workspace(&ws, &opts()).unwrap().unchanged_count, 1);
    let db = Connection::open(queue_db_path(&ws)).unwrap();
    let count: i64 = db
        .query_row("SELECT count(*) FROM export_ledger", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
    let mut edited = fs::read(&asset).unwrap();
    edited[0] ^= 1;
    fs::write(&asset, &edited).unwrap();
    for force in [false, true] {
        let err = export_workspace(&ws, &ExportOptions { force, ..opts() }).unwrap_err();
        assert!(err.to_string().contains("A.png"));
        assert_eq!(fs::read(&asset).unwrap(), edited);
    }
    manifest(&ws, "slots: []");
    let report = export_workspace(
        &ws,
        &ExportOptions {
            prune_orphans: true,
            ..opts()
        },
    )
    .unwrap();
    assert_eq!(report.orphaned_outputs, ["assets/A.png"]);
    assert!(report.pruned_orphans.is_empty());
    assert!(report.warnings.iter().any(|w| w.contains("A.png")));
    assert_eq!(fs::read(&asset).unwrap(), edited);
    assert_eq!(
        export_workspace(&ws, &opts()).unwrap().orphaned_outputs,
        ["assets/A.png"]
    );
}

#[test]
fn legacy_output_only_gets_a_hash_when_it_matches_the_current_encoding() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    manifest(&ws, ONE);
    stage(&ws, "A", 50);
    export_workspace(&ws, &opts()).unwrap();
    let asset = dir.path().join("bot/assets/A.png");
    let original = fs::read(&asset).unwrap();
    let db = Connection::open(queue_db_path(&ws)).unwrap();
    db.execute("UPDATE export_ledger SET output_sha256=NULL", [])
        .unwrap();
    let hash = || {
        db.query_row("SELECT output_sha256 FROM export_ledger", [], |r| {
            r.get::<_, Option<String>>(0)
        })
        .unwrap()
    };
    fs::write(&asset, b"changed externally").unwrap();
    export_workspace(&ws, &opts()).unwrap_err();
    assert_eq!(fs::read(&asset).unwrap(), b"changed externally");
    assert!(hash().is_none());
    fs::write(&asset, &original).unwrap();
    let before = fs::metadata(&asset).unwrap().modified().unwrap();
    export_workspace(
        &ws,
        &ExportOptions {
            dry_run: true,
            ..opts()
        },
    )
    .unwrap();
    assert!(hash().is_none());
    let report = export_workspace(&ws, &opts()).unwrap();
    assert_eq!(report.unchanged_count, 1);
    assert_eq!(hash(), Some(sha256_hex(&original)));
    assert_eq!(fs::metadata(&asset).unwrap().modified().unwrap(), before);
}

#[test]
fn moving_output_and_skipping_staged_does_not_leave_a_pruned_path_in_the_lock() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    manifest(&ws, ONE);
    stage(&ws, "A", 50);
    export_workspace(&ws, &opts()).unwrap();
    manifest(&ws, &ONE.replace("A.png", "new.png"));
    let report = export_workspace(
        &ws,
        &ExportOptions {
            prune_orphans: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(report.skipped_staged_count, 1);
    assert_eq!(report.pruned_orphans, ["assets/A.png"]);
    assert!(!dir.path().join("bot/assets/A.png").exists());
    let lock: AtelierLockfile =
        from_yaml_str(&fs::read_to_string(ws.join(LOCKFILE_FILENAME)).unwrap()).unwrap();
    assert!(lock.slots.is_empty());
}

#[cfg(windows)]
#[test]
fn case_only_rename_does_not_prune_the_new_output_or_leave_a_duplicate_ledger_row() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    manifest(&ws, ONE);
    stage(&ws, "A", 55);
    export_workspace(&ws, &opts()).unwrap();
    manifest(&ws, &ONE.replace("A.png", "a.png"));
    let report = export_workspace(
        &ws,
        &ExportOptions {
            prune_orphans: true,
            ..opts()
        },
    )
    .unwrap();
    assert!(report.orphaned_outputs.is_empty());
    assert!(dir.path().join("bot/assets/a.png").is_file());
    let actual = fs::read_dir(dir.path().join("bot/assets"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(actual.file_name(), "a.png");
    let db = Connection::open(queue_db_path(&ws)).unwrap();
    let count: i64 = db
        .query_row("SELECT count(*) FROM export_ledger", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(export_workspace(&ws, &opts()).unwrap().unchanged_count, 1);
}

#[test]
fn broken_candidate_and_broken_lock_never_partially_publish() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    manifest(&ws, TWO);
    stage(&ws, "A", 10);
    stage(&ws, "B", 20);
    export_workspace(&ws, &opts()).unwrap();
    let first = dir.path().join("bot/assets/A.png");
    let before = fs::read(&first).unwrap();
    let lock = ws.join(LOCKFILE_FILENAME);
    let before_lock = fs::read(&lock).unwrap();
    stage(&ws, "A", 230);
    let bad = stage(&ws, "B", 240);
    let raw = fs::read(&bad).unwrap();
    fs::write(&bad, b"broken").unwrap();
    export_workspace(&ws, &opts()).unwrap_err();
    assert_eq!(before, fs::read(&first).unwrap());
    assert_eq!(before_lock, fs::read(&lock).unwrap());
    fs::write(&bad, raw).unwrap();
    for invalid in ["broken: [", "version: 2\nworkspace_name: future\nslots: {}"] {
        fs::write(&lock, invalid).unwrap();
        let err = export_workspace(&ws, &opts()).unwrap_err();
        assert!(err.to_string().contains(LOCKFILE_FILENAME));
        assert_eq!(before, fs::read(&first).unwrap());
        assert_eq!(invalid, fs::read_to_string(&lock).unwrap());
    }
}

#[test]
fn ledger_commit_failure_restores_previous_outputs_and_lockfile() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    manifest(&ws, TWO);
    stage(&ws, "A", 10);
    stage(&ws, "B", 20);
    export_workspace(&ws, &opts()).unwrap();
    let a = dir.path().join("bot/assets/A.png");
    let b = dir.path().join("bot/assets/B.png");
    let lock = ws.join(LOCKFILE_FILENAME);
    let before = [
        fs::read(&a).unwrap(),
        fs::read(&b).unwrap(),
        fs::read(&lock).unwrap(),
    ];
    manifest(&ws, ONE);
    stage(&ws, "A", 230);
    let db = Connection::open(queue_db_path(&ws)).unwrap();
    db.execute_batch("CREATE TRIGGER reject_export BEFORE INSERT ON export_ledger BEGIN SELECT RAISE(ABORT, 'simulated failure'); END;").unwrap();
    let err = export_workspace(
        &ws,
        &ExportOptions {
            prune_orphans: true,
            ..opts()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("simulated failure"));
    assert_eq!(
        before,
        [
            fs::read(a).unwrap(),
            fs::read(b).unwrap(),
            fs::read(lock).unwrap()
        ]
    );
    let count: i64 = db
        .query_row("SELECT count(*) FROM export_ledger", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn protects_manual_and_cast_owned_profiles_and_avoids_partial_or_empty_overwrites() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    let bot = dir.path().join("bot");
    let profiles = bot.join("illustration-profiles.json");
    let character =
        |name: &str| format!("{ONE}\ncharacters: [{{id: A, name: {name}, appearance: initial}}]");
    manifest(&ws, &character("First"));
    stage(&ws, "A", 50);
    export_workspace(&ws, &opts()).unwrap();
    let first = fs::read(&profiles).unwrap();
    manifest(&ws, &character("Second"));
    export_workspace(&ws, &ExportOptions::default()).unwrap();
    assert_eq!(fs::read(&profiles).unwrap(), first);
    export_workspace(
        &ws,
        &ExportOptions {
            slot_ids: Some(vec!["A".into()]),
            ..opts()
        },
    )
    .unwrap();
    assert_eq!(fs::read(&profiles).unwrap(), first);
    fs::write(bot.join("cast.yaml"), "name: custom").unwrap();
    export_workspace(&ws, &opts()).unwrap();
    assert_eq!(fs::read(&profiles).unwrap(), first);
    fs::remove_file(bot.join("cast.yaml")).unwrap();
    fs::write(bot.join("work.yaml"), "version: 1\nslug: custom-work\n").unwrap();
    let work_report = export_workspace(&ws, &opts()).unwrap();
    assert_eq!(fs::read(&profiles).unwrap(), first);
    assert!(work_report.illustration_profiles_path.is_none());
    assert!(work_report
        .warnings
        .iter()
        .any(|w| w.contains("work.yaml") && w.contains("illustration-profiles.json")));
    fs::remove_file(bot.join("work.yaml")).unwrap();
    export_workspace(&ws, &opts()).unwrap();
    assert!(fs::read_to_string(&profiles).unwrap().contains("Second"));
    fs::write(&profiles, "[]").unwrap();
    export_workspace(
        &ws,
        &ExportOptions {
            force: true,
            ..opts()
        },
    )
    .unwrap();
    assert_eq!(fs::read_to_string(&profiles).unwrap(), "[]");
}

#[test]
fn character_axis_does_not_silently_truncate_at_32() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    let chars = (1..=33)
        .map(|i| format!("    - id: c{i}\n      fields: {{appearance: test}}\n"))
        .collect::<String>();
    manifest(&ws, &format!("{ONE}\naxes:\n  character:\n{chars}"));
    stage(&ws, "A", 80);
    let report = export_workspace(&ws, &opts()).unwrap();
    assert_eq!(report.catalog.illustration_profiles.len(), 33);
    let data = fs::read(dir.path().join("bot/illustration-profiles.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(parsed[32]["id"], "c33");
}

#[test]
fn native_work_dry_run_and_migrated_doctor_skip_legacy_profiles_cleanly() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    let bot = dir.path().join("bot");
    fs::create_dir_all(&bot).unwrap();
    let profiles = bot.join("illustration-profiles.json");
    let work_yaml = bot.join("work.yaml");
    let cast_yaml = bot.join("cast.yaml");

    manifest(
        &ws,
        &format!("{ONE}\ncharacters: [{{id: A, name: First, appearance: initial}}]"),
    );

    // 1. Fresh Native Work dry-run: read-only, skips legacy profiles consistently, writes nothing.
    fs::write(&work_yaml, "version: 1\nslug: native-work\n").unwrap();
    let dry_before_db = export_workspace(
        &ws,
        &ExportOptions {
            dry_run: true,
            ..opts()
        },
    )
    .unwrap();
    assert!(dry_before_db.dry_run);
    assert!(dry_before_db.illustration_profiles_path.is_none());
    assert!(dry_before_db.lockfile_path.is_none());
    assert!(dry_before_db
        .warnings
        .iter()
        .any(|w| w.contains("work.yaml") && w.contains("illustration-profiles.json")));
    assert!(!profiles.exists());
    assert!(!ws.join(".uibeni").exists());

    // Stage candidate and verify dry-run with staged slot still skips profiles and writes nothing.
    stage(&ws, "A", 60);
    let dry_with_slot = export_workspace(
        &ws,
        &ExportOptions {
            dry_run: true,
            ..opts()
        },
    )
    .unwrap();
    assert_eq!(dry_with_slot.exported_count, 1);
    assert!(dry_with_slot.illustration_profiles_path.is_none());
    assert!(dry_with_slot
        .warnings
        .iter()
        .any(|w| w.contains("work.yaml") && w.contains("illustration-profiles.json")));
    assert!(!bot.join("assets/A.png").exists());
    assert!(!profiles.exists());

    // 2. Legacy export records export_profile_sha256, then workspace migrates to work.yaml / cast.yaml.
    fs::remove_file(&work_yaml).unwrap();
    export_workspace(&ws, &opts()).unwrap();
    assert!(profiles.is_file());
    let healthy = inspect_workspace(&ws).unwrap();
    assert_eq!(healthy.verified_outputs, 1);
    assert!(healthy.errors.is_empty());

    // Migrate to Native Work and delete legacy illustration-profiles.json: doctor must pass.
    fs::write(&work_yaml, "version: 1\nslug: native-work\n").unwrap();
    fs::remove_file(&profiles).unwrap();
    let after_work_delete = inspect_workspace(&ws).unwrap();
    assert_eq!(after_work_delete.verified_outputs, 1);
    assert!(
        after_work_delete.errors.is_empty(),
        "unexpected doctor errors after migrating to work.yaml: {:?}",
        after_work_delete.errors
    );

    // External edits to illustration-profiles.json under work.yaml or cast.yaml also do not fail doctor.
    fs::write(&profiles, "[{\"external\":true}]\n").unwrap();
    assert!(inspect_workspace(&ws).unwrap().errors.is_empty());
    fs::remove_file(&work_yaml).unwrap();
    fs::write(&cast_yaml, "name: custom\n").unwrap();
    assert!(inspect_workspace(&ws).unwrap().errors.is_empty());

    // Removing cast.yaml/work.yaml restores doctor's profile hash integrity check.
    fs::remove_file(&cast_yaml).unwrap();
    let restored_check = inspect_workspace(&ws).unwrap();
    assert!(
        restored_check
            .errors
            .iter()
            .any(|e| e.contains("illustration-profiles.json")),
        "expected doctor to flag modified profile once external owner marker is removed: {:?}",
        restored_check.errors
    );
}
