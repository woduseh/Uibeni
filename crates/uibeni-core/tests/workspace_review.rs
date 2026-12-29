use std::{fs, path::Path};
use tempfile::tempdir;
use uibeni_core::{
    doctor::inspect_workspace,
    export::{export_workspace, ExportOptions},
    ingest::{ingest_candidates, IngestItem},
    service::{handle_studio_snapshot, review_summary, PublishState, ReviewRequest},
    store::{AtelierStore, CropRect},
};

fn select(ws: &Path, slot: &str, shade: u8) -> String {
    let path = ws.join("image.png");
    image::RgbImage::from_pixel(32, 32, image::Rgb([shade, 0, 0]))
        .save(&path)
        .unwrap();
    let (report, _) = ingest_candidates(
        ws,
        &[IngestItem {
            slot_id: slot.to_owned(),
            image_path: path.to_string_lossy().into_owned(),
            auto_stage: Some(true),
            ..Default::default()
        }],
    )
    .unwrap();
    report.items[0].file_path.clone()
}

fn export(ws: &Path) {
    export_workspace(
        ws,
        &ExportOptions {
            include_staged: true,
            ..Default::default()
        },
    )
    .unwrap();
}

#[test]
fn changed_filter_matches_studio_and_does_not_claim_external_assets() {
    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::write(ws.join("uibeni.yaml"),"name: demo\ntarget: {uifumi_bot_dir: bot}\nslots: [{id: Hero, output_path: assets/test.png}]").unwrap();
    let req = ReviewRequest {
        workspace_dir: ws.to_string_lossy().into_owned(),
        compact: Some(true),
        ..Default::default()
    };
    let state = || {
        handle_studio_snapshot(ws).unwrap().slots[0]
            .publish_state
            .unwrap()
    };
    assert_eq!(state(), PublishState::Unpublished);
    assert!(!ws.join(".uibeni").exists());
    let candidate = select(ws, "Hero", 42);
    let only_changes = ReviewRequest {
        changed_only: Some(true),
        ..req.clone()
    };
    assert_eq!(review_summary(&only_changes).unwrap()["matched_slots"], 1);
    export(ws);
    assert_eq!(state(), PublishState::Current);
    assert_eq!(review_summary(&only_changes).unwrap()["matched_slots"], 0);
    let report = inspect_workspace(ws).unwrap();
    assert_eq!(report.verified_outputs, 1);
    assert!(report.errors.is_empty());
    AtelierStore::open(ws)
        .unwrap()
        .set_slot_crop(
            "Hero",
            Some(CropRect {
                x: 0.,
                y: 0.,
                w: 0.5,
                h: 1.,
            }),
        )
        .unwrap();
    assert_eq!(state(), PublishState::Changed);
    let row = &review_summary(&only_changes).unwrap()["slots"][0];
    assert_eq!(row["publish_state"], "changed");
    assert!(row.get("candidates").is_none());
    export(ws);
    assert_eq!(state(), PublishState::Current);
    let dest = ws.join("bot/assets/test.png");
    let mut bytes = fs::read(&dest).unwrap();
    bytes[10] ^= 1;
    fs::write(&dest, &bytes).unwrap();
    fs::write(&candidate, b"changed").unwrap();
    let report = inspect_workspace(ws).unwrap();
    assert_eq!(report.errors.len(), 2);
    assert_eq!(fs::read(&dest).unwrap(), bytes);
    assert_eq!(fs::read(candidate).unwrap(), b"changed");
    fs::create_dir_all(ws.join("second/assets")).unwrap();
    fs::copy(&dest, ws.join("second/assets/test.png")).unwrap();
    fs::write(ws.join("uibeni.yaml"),"name: demo\ntarget: {uifumi_bot_dir: second}\nslots: [{id: Hero, output_path: assets/test.png}]").unwrap();
    assert_eq!(state(), PublishState::Unknown);
}

#[test]
fn impact_follows_profile_anchors_transitively_and_pages_after_filtering() {
    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::write(ws.join("uibeni.yaml"),"name: demo\nslots:\n  - id: Face\n    profile: face.yaml\n  - id: Portrait\n    vars:\n      source: '@winner(Face)'\n  - id: Master\n  - id: Other\n").unwrap();
    fs::write(
        ws.join("face.yaml"),
        "backend: novelai\nbase_caption: portrait\nimg2img:\n  source: '@winner(Master)'\n",
    )
    .unwrap();
    let mut req = ReviewRequest {
        workspace_dir: ws.to_string_lossy().into_owned(),
        affected_by: Some("Master".into()),
        limit: Some(1),
        ..Default::default()
    };
    let page = review_summary(&req).unwrap();
    assert_eq!(page["matched_slots"], 2);
    assert_eq!(page["next_offset"], 1);
    assert_eq!(page["slots"][0]["slot_id"], "Face");
    assert_eq!(page["slots"][0]["depends_on"][0], "Master");
    req.offset = Some(1);
    let last = review_summary(&req).unwrap();
    assert_eq!(last["slots"][0]["slot_id"], "Portrait");
    assert!(last["next_offset"].is_null());
    req.limit = Some(0);
    assert!(review_summary(&req).is_err());
    assert_eq!(inspect_workspace(ws).unwrap().slots, 4);
    assert!(!ws.join(".uibeni").exists());
}

#[test]
fn summary_pages_follow_external_parents_and_filter_changes_before_counting() {
    use serde_json::json;

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::write(
        ws.join("uibeni.yaml"),
        concat!(
            "name: demo\ntarget: {dir: bot}\ntargets: {alias: {dir: ./bot}}\nslots:\n",
            "  - {id: Anchor, export: false}\n",
            "  - {id: Child, export: false}\n",
            "  - {id: Parent, export: false}\n",
            "  - {id: Side, target: alias}\n",
        ),
    )
    .unwrap();
    select(ws, "Anchor", 1);
    select(ws, "Side", 2);
    let mut store = AtelierStore::open(ws).unwrap();
    let mut parent = store
        .list_candidates("Anchor", false)
        .unwrap()
        .pop()
        .unwrap();
    parent.slot_id = "Parent".into();
    parent.id = "parent".into();
    parent.recipe =
        Some(json!({"anchor_inputs": [{"slot_id": "Anchor", "sha256": parent.sha256}]}));
    store.insert_candidate_standalone(&parent).unwrap();
    let mut child = parent.clone();
    child.slot_id = "Child".into();
    child.id = "child".into();
    child.recipe = None;
    // Older records keep the parent in meta_json rather than the dedicated column.
    child.meta = json!({"parent_candidate_id": parent.id, "generation_hop": 1});
    store.insert_candidate_standalone(&child).unwrap();
    store.stage_pick("Child", &child.id).unwrap();

    let req = ReviewRequest {
        workspace_dir: ws.to_string_lossy().into_owned(),
        limit: Some(1),
        offset: Some(1),
        ..Default::default()
    };
    let page = review_summary(&req).unwrap();
    assert_eq!(page["matched_slots"], 4);
    assert_eq!(page["next_offset"], 2);
    assert_eq!(page["slots"][0]["slot_id"], "Child");
    assert_eq!(page["slots"][0]["anchor_changed"], false);
    assert_eq!(page["slots"][0]["candidate_count"], 1);
    assert_eq!(page["slots"][0]["candidates"][0]["generation_hop"], 1);
    assert_eq!(
        page["slots"][0]["candidates"][0]["parent_candidate_id"],
        parent.id
    );

    select(ws, "Anchor", 3);
    let changed = review_summary(&ReviewRequest {
        compact: Some(true),
        changed_only: Some(true),
        ..req.clone()
    })
    .unwrap();
    assert_eq!(changed["matched_slots"], 2);
    assert!(changed["next_offset"].is_null());
    assert_eq!(changed["slots"][0]["slot_id"], "Side");
    assert_eq!(changed["slots"][0]["publish_state"], "unpublished");
    assert_eq!(
        review_summary(&req).unwrap()["slots"][0]["anchor_changed"],
        true
    );

    store.reject_candidates("Parent", &[parent.id]).unwrap();
    assert!(review_summary(&req).unwrap()["slots"][0]["anchor_changed"].is_null());
    let with_rejected = ReviewRequest {
        include_rejected: Some(true),
        ..req
    };
    // An unrelated, unreadable recipe must not force a full-table read on this page.
    rusqlite::Connection::open(uibeni_core::store::queue_db_path(ws))
        .unwrap()
        .execute(
            "UPDATE candidates SET recipe_json = X'FF' WHERE slot_id = 'Side'",
            [],
        )
        .unwrap();
    let page = review_summary(&with_rejected).unwrap();
    assert_eq!(page["slots"][0]["anchor_changed"], true);
    rusqlite::Connection::open(uibeni_core::store::queue_db_path(ws))
        .unwrap()
        .execute(
            "UPDATE candidates SET recipe_json = X'FF' WHERE slot_id = 'Parent'",
            [],
        )
        .unwrap();
    let without_rejected = review_summary(&ReviewRequest {
        include_rejected: Some(false),
        ..with_rejected.clone()
    })
    .unwrap();
    assert!(without_rejected["slots"][0]["anchor_changed"].is_null());
    let past_end = review_summary(&ReviewRequest {
        offset: Some(usize::MAX),
        ..with_rejected
    })
    .unwrap();
    assert_eq!(past_end["matched_slots"], 4);
    assert_eq!(past_end["slots"], json!([]));
    assert!(past_end["next_offset"].is_null());
}

#[test]
fn cached_studio_uses_fresh_profile_inputs_and_prefers_the_anchor_over_static_refs() {
    use uibeni_core::{cache::AtelierCache, service::handle_studio_snapshot_cached};
    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::write(
        ws.join("uibeni.yaml"),
        concat!(
            "name: demo\nslots:\n",
            "  - id: Anchor\n",
            "  - {id: Child, profile: child.yaml}\n",
            "  - {id: Peer, profile: child.yaml}\n",
        ),
    )
    .unwrap();
    fs::write(
        ws.join("child.yaml"),
        "extends: base.yaml\nbase_caption: child\n",
    )
    .unwrap();
    let profile = |name: &str| {
        fs::write(ws.join(name), b"reference").unwrap();
        fs::write(ws.join("base.yaml"), format!(
            "backend: novelai\nmodel: nai-diffusion-5-full\nbase_caption: original\nreference_images:\n  - source: '@image({name})'\n  - source: '@winner(Anchor)'\n"
        )).unwrap();
    };
    let mut cache = AtelierCache::default();
    let mut read = || handle_studio_snapshot_cached(ws, &mut cache).unwrap().0;
    profile("a.png");
    let first = read();
    assert_eq!(first.anchor_slots, 1);
    assert_eq!(first.estimated_anlas_total, 20);
    for slot in &first.slots[1..] {
        assert_eq!(slot.ref_label.as_deref(), Some("a.png"));
        assert_eq!(slot.depends_on, ["Anchor"]);
        assert_eq!(slot.estimated_anlas, 10);
    }
    profile("replacement.png");
    let updated = read();
    assert_eq!(
        updated.slots[1].ref_label.as_deref(),
        Some("replacement.png")
    );
    select(ws, "Anchor", 17);
    let anchored = read();
    assert_eq!(anchored.slots[1].ref_label.as_deref(), Some("Anchor"));
    assert_eq!(
        anchored.slots[2].ref_image_path.as_deref(),
        Some(anchored.slots[0].candidates[0].abs_path.as_str())
    );
    fs::write(ws.join("child.yaml"), "backend: invalid\n").unwrap();
    let broken = read();
    assert_eq!(broken.slots[0].candidates.len(), 1);
    assert_eq!(broken.staged_slots, 1);
}

#[test]
fn thumbnail_uses_an_available_original_when_same_image_is_missing_in_another_slot() {
    use uibeni_core::{
        cache::AtelierCache, imgops::thumb_abs_path, service::handle_studio_snapshot_cached,
    };

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::write(
        ws.join("uibeni.yaml"),
        "name: demo\nslots: [{id: First}, {id: Second}]\n",
    )
    .unwrap();
    let first = select(ws, "First", 42);
    let second = select(ws, "Second", 42);
    let store = AtelierStore::open(ws).unwrap();
    let sha = store
        .list_candidates("First", false)
        .unwrap()
        .pop()
        .unwrap()
        .sha256;
    fs::remove_file(first).unwrap();
    let thumb = thumb_abs_path(&store.runtime_dir(), &sha);
    if thumb.is_file() {
        fs::remove_file(thumb).unwrap();
    }
    let (_, missing) = handle_studio_snapshot_cached(ws, &mut AtelierCache::default()).unwrap();
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].0, sha);
    assert_eq!(
        fs::canonicalize(&missing[0].1).unwrap(),
        fs::canonicalize(second).unwrap()
    );
}

#[test]
fn native_work_workspace_export_stays_current_in_studio_and_review() {
    let dir = tempdir().unwrap();
    let ws = dir.path();
    let work = ws.join("native-work");
    fs::create_dir_all(&work).unwrap();
    fs::write(work.join("work.yaml"), "version: 1\nslug: native-sample\n").unwrap();
    fs::write(
        ws.join("uibeni.yaml"),
        concat!(
            "name: native-demo\n",
            "target: {dir: native-work}\n",
            "slots: [{id: Hero, output_path: assets/Hero.png}]\n",
        ),
    )
    .unwrap();

    select(ws, "Hero", 77);
    let report = export_workspace(
        ws,
        &ExportOptions {
            include_staged: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(report.exported_count, 1);
    assert!(!work.join("illustration-profiles.json").exists());

    let snapshot = handle_studio_snapshot(ws).unwrap();
    assert_eq!(snapshot.slots[0].publish_state, Some(PublishState::Current));

    let changed = review_summary(&ReviewRequest {
        workspace_dir: ws.to_string_lossy().into_owned(),
        compact: Some(true),
        changed_only: Some(true),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(changed["matched_slots"], 0);

    let doctor = inspect_workspace(ws).unwrap();
    assert_eq!(doctor.verified_outputs, 1);
    assert!(doctor.errors.is_empty());
}

#[test]
fn selected_staged_locks_commit_once_preserve_crops_and_roll_back_on_conflict_or_write_failure() {
    use rusqlite::Connection;
    use serde_json::{json, Value};
    use uibeni_core::{
        config::RuntimeConfig,
        manifest::SelectionState,
        service::{dispatch_review_command, WorkerLauncher},
        store::queue_db_path,
    };

    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::write(
        ws.join("uibeni.yaml"),
        "name: demo\nslots: [{id: First}, {id: Last}, {id: Excluded}, {id: Locked}]\n",
    )
    .unwrap();
    let mut store = AtelierStore::open(ws).unwrap();
    for (shade, slot) in [(1, "First"), (2, "Last"), (3, "Excluded"), (4, "Locked")] {
        select(ws, slot, shade);
        store
            .set_slot_crop(
                slot,
                Some(CropRect {
                    x: f64::from(shade) / 10.,
                    y: 0.,
                    w: 0.5,
                    h: 1.,
                }),
            )
            .unwrap();
    }
    let initial = store.list_selections().unwrap();
    let selected = |slot: &str| initial[slot].state.candidate_id().unwrap();
    store.lock_pick("Locked", selected("Locked")).unwrap();
    let runtime = RuntimeConfig::for_tests(
        "http://127.0.0.1:1".into(),
        None,
        "http://127.0.0.1:1".into(),
    );
    let review = |args: Value| {
        dispatch_review_command(
            serde_json::from_value(args).unwrap(),
            &runtime,
            &WorkerLauncher::None,
        )
    };
    let request = json!({
        "action": "lock", "workspace_dir": ws,
        "locks": { "First": selected("First"), "Last": selected("Last") },
        "require_staged": true
    });
    let snapshot = || {
        json!([
            store.studio_rev().unwrap(),
            store.list_selections().unwrap()
        ])
    };
    let before = snapshot();
    let db = Connection::open(queue_db_path(ws)).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_last BEFORE UPDATE ON selections WHEN NEW.slot_id = 'Last'
         BEGIN SELECT RAISE(ABORT, 'second lock failed'); END;",
    )
    .unwrap();
    assert!(review(request.clone())
        .unwrap_err()
        .to_string()
        .contains("second lock failed"));
    assert_eq!(snapshot(), before);
    db.execute_batch("DROP TRIGGER fail_last").unwrap();

    // A second client replaces the staged candidate while the board still shows the first.
    select(ws, "Last", 99);
    let replaced = snapshot();
    assert!(review(request.clone())
        .unwrap_err()
        .to_string()
        .contains("Last"));
    assert_eq!(snapshot(), replaced);
    let replacement = store.get_selection("Last").unwrap().state;
    let mut other = AtelierStore::open(ws).unwrap();
    other.lock_pick("Last", selected("Last")).unwrap();
    let already_locked = snapshot();
    assert!(review(request.clone()).is_err());
    assert!(review(json!({
        "action": "stage_pick", "workspace_dir": ws, "slot_id": "Last",
        "candidate_id": replacement.candidate_id(), "require_unlocked": true,
    }))
    .is_err());
    assert_eq!(snapshot(), already_locked);

    review(json!({
        "action": "stage_pick", "workspace_dir": ws, "slot_id": "Last",
        "candidate_id": selected("Last"),
    }))
    .unwrap();
    let before = store.list_selections().unwrap();
    let rev = store.studio_rev().unwrap();
    let response = review(request).unwrap();
    assert_eq!(response["locked_count"], 2);
    assert_eq!(response["cropped_count"], 0);
    assert_eq!(store.studio_rev().unwrap(), rev + 1);
    let after = store.list_selections().unwrap();
    for slot in ["First", "Last"] {
        assert_eq!(
            after[slot].state,
            SelectionState::Locked {
                candidate_id: selected(slot).to_owned()
            }
        );
        assert_eq!(after[slot].crop, initial[slot].crop);
    }
    for slot in ["Excluded", "Locked"] {
        assert_eq!(json!(after[slot]), json!(before[slot]));
    }

    // Existing callers can still explicitly replace a lock without the opt-in guard.
    review(json!({
        "action": "lock", "workspace_dir": ws, "locks": { "Last": replacement.candidate_id() }
    }))
    .unwrap();
    assert_eq!(
        store.get_selection("Last").unwrap().state.candidate_id(),
        replacement.candidate_id()
    );

    // Guarded unstage protects locked slots atomically while unstaging staged slots and preserving crops.
    review(json!({
        "action": "unlock", "workspace_dir": ws, "slot_id": "First"
    }))
    .unwrap();
    let before_guarded_unstage = snapshot();
    assert!(review(json!({
        "action": "unstage",
        "workspace_dir": ws,
        "slot_ids": ["First", "Last"],
        "require_unlocked": true,
    }))
    .is_err());
    assert_eq!(snapshot(), before_guarded_unstage);

    let rev = store.studio_rev().unwrap();
    let unstaged = review(json!({
        "action": "unstage",
        "workspace_dir": ws,
        "slot_ids": ["First", "Excluded"],
        "require_unlocked": true,
    }))
    .unwrap();
    assert_eq!(unstaged["unstaged_count"], 2);
    assert_eq!(store.studio_rev().unwrap(), rev + 1);
    for slot in ["First", "Excluded"] {
        let sel = store.get_selection(slot).unwrap();
        assert_eq!(sel.state, SelectionState::Empty);
        assert_eq!(sel.crop, initial[slot].crop);
    }
    assert!(matches!(
        store.get_selection("Last").unwrap().state,
        SelectionState::Locked { .. }
    ));

    // Unstage without require_unlocked preserves backwards-compatible forced reset.
    let forced = review(json!({
        "action": "unstage",
        "workspace_dir": ws,
        "slot_id": "Last",
    }))
    .unwrap();
    assert_eq!(forced["unstaged_count"], 1);
    assert_eq!(
        store.get_selection("Last").unwrap().state,
        SelectionState::Empty
    );
}
