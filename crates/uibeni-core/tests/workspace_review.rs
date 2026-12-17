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
            false,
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
            "target: {uifumi_bot_dir: native-work}\n",
            "characters: [{id: hero, name: Hero, appearance: 'silver hair'}]\n",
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
    assert!(report.illustration_profiles_path.is_none());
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
