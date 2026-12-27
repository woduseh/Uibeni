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
        format!("name: safety\ntarget: {{dir: ../bot}}\n{slots}\n"),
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
fn shared_directory_keeps_per_target_encoding_and_never_prunes_a_sibling() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    manifest(
        &ws,
        concat!(
            "targets: {small: {dir: ../bot/., max_dimension: 8, format: {kind: webp_lossless}}}\n",
            "slots: [{id: A, output_path: A.webp}, {id: B, target: small, output_path: B.webp}]",
        ),
    );
    stage(&ws, "A", 50);
    stage(&ws, "B", 90);
    let report = export_workspace(&ws, &opts()).unwrap();
    let a = report.items.iter().find(|i| i.slot_id == "A").unwrap();
    let b = report.items.iter().find(|i| i.slot_id == "B").unwrap();
    assert_eq!((a.width, a.height), (16, 16));
    assert_eq!((b.width, b.height), (8, 8));
    assert_eq!(b.format, "webp_lossless");
    let lock = ws.join(LOCKFILE_FILENAME);
    let before = fs::read(&lock).unwrap();
    for target in ["small", "default"] {
        let partial = export_workspace(
            &ws,
            &ExportOptions {
                target: Some(target.into()),
                prune_orphans: true,
                ..opts()
            },
        )
        .unwrap();
        assert_eq!(partial.exported_count, 1);
        assert_eq!(partial.unchanged_count, 1);
        assert!(partial.orphaned_outputs.is_empty());
        assert!(partial.pruned_orphans.is_empty());
        assert_eq!(fs::read(&lock).unwrap(), before);
    }
    let check = inspect_workspace(&ws).unwrap();
    assert_eq!(check.verified_outputs, 2);
    assert!(check.errors.is_empty());
    assert_eq!(export_workspace(&ws, &opts()).unwrap().unchanged_count, 2);
}

#[test]
fn nested_targets_keep_the_same_file_when_ownership_moves_between_directories() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    manifest(&ws, TWO);
    stage(&ws, "A", 50);
    stage(&ws, "B", 90);
    export_workspace(&ws, &opts()).unwrap();
    let file = dir.path().join("bot/assets/A.png");
    let original = fs::read(&file).unwrap();
    let db = Connection::open(queue_db_path(&ws)).unwrap();
    let ledger = || {
        db.query_row(
            "SELECT group_concat(output_rel_path) FROM export_ledger",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let targets = "targets: {images: {dir: ../bot/assets}}";
    let nested = "slots: [{id: A, target: images, output_path: A.png}]";
    manifest(&ws, &format!("{targets}\n{nested}"));
    let prune = ExportOptions {
        prune_orphans: true,
        ..opts()
    };
    // Only the old target is in scope. Keep A's previous ownership record until
    // the nested target actually publishes it, but still prune the removed B.
    let partial = export_workspace(
        &ws,
        &ExportOptions {
            target: Some("default".into()),
            ..prune.clone()
        },
    )
    .unwrap();
    assert_eq!(partial.pruned_orphans, ["assets/B.png"]);
    assert_eq!(fs::read(&file).unwrap(), original);
    assert_eq!(ledger(), "assets/A.png");

    for (slot, path) in [(nested, "A.png"), (ONE, "assets/A.png")] {
        manifest(&ws, &format!("{targets}\n{slot}"));
        let report = export_workspace(&ws, &prune).unwrap();
        assert!(report.orphaned_outputs.is_empty());
        assert!(report.pruned_orphans.is_empty());
        assert_eq!(report.unchanged_count, 1);
        assert_eq!(fs::read(&file).unwrap(), original);
        assert_eq!(ledger(), path);
        let check = inspect_workspace(&ws).unwrap();
        assert_eq!(check.verified_outputs, 1);
        assert!(check.errors.is_empty());
    }
}

#[test]
fn nested_targets_cannot_publish_different_slots_to_one_physical_file() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    manifest(&ws, ONE);
    stage(&ws, "A", 50);
    export_workspace(&ws, &opts()).unwrap();
    let file = dir.path().join("bot/assets/A.png");
    let original = fs::read(&file).unwrap();
    manifest(
        &ws,
        concat!(
            "targets: {images: {dir: ../bot/assets/.}}\n",
            "slots: [{id: A, output_path: assets/A.png}, {id: B, target: images, output_path: A.png}]"
        ),
    );
    stage(&ws, "B", 90);
    for target in [None, Some("images".into()), Some("default".into())] {
        let error = export_workspace(
            &ws,
            &ExportOptions {
                target,
                overwrite_external: true,
                ..opts()
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("duplicate output path"));
        assert_eq!(fs::read(&file).unwrap(), original);
    }
}

#[test]
fn pruning_one_directory_removes_its_stale_lock_and_preserves_other_targets() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    let spec = concat!(
        "targets: {small: {dir: ../showcase, max_dimension: 8}}\n",
        "slots: [{id: A, output_path: A.webp}, {id: B, target: small, output_path: B.webp}]",
    );
    manifest(&ws, spec);
    stage(&ws, "A", 50);
    stage(&ws, "B", 90);
    export_workspace(&ws, &opts()).unwrap();
    let combined = export_workspace(
        &ws,
        &ExportOptions {
            target_dir: Some("../combined".into()),
            write_lockfile: false,
            ..opts()
        },
    )
    .unwrap();
    let b = combined.items.iter().find(|i| i.slot_id == "B").unwrap();
    assert_eq!(b.width, 8);
    manifest(&ws, &spec.replace("B.webp", "new.webp"));
    let report = export_workspace(
        &ws,
        &ExportOptions {
            target: Some("small".into()),
            prune_orphans: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(report.pruned_orphans, ["B.webp"]);
    assert!(!dir.path().join("showcase/B.webp").exists());
    assert!(dir.path().join("bot/A.webp").is_file());
    let lock: AtelierLockfile =
        from_yaml_str(&fs::read_to_string(ws.join(LOCKFILE_FILENAME)).unwrap()).unwrap();
    assert!(lock.slots.contains_key("A"));
    assert!(!lock.slots.contains_key("B"));
}

#[test]
fn explicit_empty_or_unknown_export_scope_fails_before_any_write() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    manifest(&ws, TWO);
    for invalid in [
        ExportOptions {
            slot_ids: Some(vec![]),
            ..opts()
        },
        ExportOptions {
            slot_ids: Some(vec!["A".into(), "Typo".into()]),
            ..opts()
        },
        ExportOptions {
            target: Some("  ".into()),
            ..opts()
        },
        ExportOptions {
            target_dir: Some(String::new()),
            ..opts()
        },
    ] {
        assert!(export_workspace(&ws, &invalid).is_err());
    }
    assert!(!ws.join(".uibeni").exists());
    assert!(!dir.path().join("bot").exists());
    stage(&ws, "A", 50);
    stage(&ws, "B", 90);
    let partial = export_workspace(
        &ws,
        &ExportOptions {
            slot_ids: Some(vec!["A".into()]),
            ..opts()
        },
    )
    .unwrap();
    assert_eq!(partial.exported_count, 1);
    assert!(dir.path().join("bot/assets/A.png").is_file());
    assert!(!dir.path().join("bot/assets/B.png").exists());
}

#[test]
fn locking_a_staged_subset_updates_provenance_without_reencoding_cropped_outputs() {
    use uibeni_core::store::{AtelierStore, CropRect, ReviewDecisionTxInput};

    let dir = atelier();
    let ws = dir.path().join("ws");
    manifest(&ws, TWO);
    stage(&ws, "A", 50);
    stage(&ws, "B", 90);
    let mut store = AtelierStore::open(&ws).unwrap();
    let crop = CropRect {
        x: 0.25,
        y: 0.,
        w: 0.5,
        h: 1.,
    };
    store.set_slot_crop("A", Some(crop.clone())).unwrap();
    let first = export_workspace(&ws, &opts()).unwrap();
    let a = first.items.iter().find(|i| i.slot_id == "A").unwrap();
    store
        .apply_review_decision(&ReviewDecisionTxInput {
            locks: [("A".into(), a.candidate_id.clone())].into(),
            require_staged: true,
            ..Default::default()
        })
        .unwrap();
    let locked = export_workspace(&ws, &ExportOptions::default()).unwrap();
    assert_eq!(locked.skipped_staged_count, 1);
    assert_eq!(locked.unchanged_count, 1);
    assert_eq!(locked.items[0].candidate_id, a.candidate_id);
    assert_eq!(locked.items[0].selection_state, "locked");
    assert_eq!(export_workspace(&ws, &opts()).unwrap().unchanged_count, 2);
    let lock: AtelierLockfile =
        from_yaml_str(&fs::read_to_string(ws.join(LOCKFILE_FILENAME)).unwrap()).unwrap();
    assert_eq!(lock.slots["A"].selection_state, "locked");
    assert_eq!(lock.slots["A"].crop, Some(crop));
    assert_eq!(lock.slots["B"].selection_state, "staged");
    assert_eq!(inspect_workspace(&ws).unwrap().verified_outputs, 2);
}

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
fn dry_run_creates_no_runtime_dir_and_doctor_verifies_published_outputs() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    let bot = dir.path().join("bot");
    manifest(&ws, ONE);

    let dry_before_db = export_workspace(
        &ws,
        &ExportOptions {
            dry_run: true,
            ..opts()
        },
    )
    .unwrap();
    assert!(dry_before_db.dry_run);
    assert!(dry_before_db.lockfile_path.is_none());
    assert!(!ws.join(".uibeni").exists());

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
    assert!(!bot.join("assets/A.png").exists());

    export_workspace(&ws, &opts()).unwrap();
    let healthy = inspect_workspace(&ws).unwrap();
    assert_eq!(healthy.verified_outputs, 1);
    assert!(healthy.errors.is_empty());
}

#[test]
fn overwrite_external_opt_in_replaces_externally_modified_file() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    let asset = dir.path().join("bot/assets/A.png");
    manifest(&ws, ONE);
    stage(&ws, "A", 40);
    export_workspace(&ws, &opts()).unwrap();

    let mut edited = fs::read(&asset).unwrap();
    edited[0] ^= 1;
    fs::write(&asset, &edited).unwrap();

    let err = export_workspace(&ws, &opts()).unwrap_err();
    assert!(err.to_string().contains("overwrite_external=true"));

    let report = export_workspace(
        &ws,
        &ExportOptions {
            overwrite_external: true,
            ..opts()
        },
    )
    .unwrap();
    assert_eq!(report.exported_count, 1);
    assert_eq!(report.items[0].status, "updated");
    assert_ne!(fs::read(&asset).unwrap(), edited);
    assert!(report.items[0].abs_path.is_some());
}

#[test]
fn export_emits_clean_absolute_paths_suitable_for_uimori_filepath_upload() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    manifest(&ws, "slots: [{id: Hero, output_path: images/Hero.webp}]");
    stage(&ws, "Hero", 90);

    let report = export_workspace(&ws, &opts()).unwrap();
    assert_eq!(report.exported_count, 1);
    assert!(!report.target_bot_dir.contains(".."));
    assert!(!report.target_bot_dir.starts_with(r"\\?\"));
    assert!(Path::new(&report.target_bot_dir).is_absolute());

    let abs = report.items[0]
        .abs_path
        .as_deref()
        .expect("abs_path present on non-dry export");
    assert!(
        Path::new(abs).is_absolute(),
        "expected absolute path: {abs}"
    );
    assert!(!abs.contains(".."), "expected no '..' segments: {abs}");
    assert!(
        !abs.starts_with(r"\\?\"),
        "expected no verbatim prefix: {abs}"
    );
    assert!(!abs.starts_with(r"\\"), "expected no UNC prefix: {abs}");
    assert!(Path::new(abs).is_file(), "expected file on disk: {abs}");
    assert_eq!(report.items[0].mime, "image/webp");
}
