use image::{Rgb, RgbImage};
use serde_json::{json, Value};
use std::{fs, path::Path};
use tempfile::{tempdir, TempDir};
use uibeni_core::{
    comfyui::sha256_hex,
    config::RuntimeConfig,
    error::Result,
    service::{dispatch_review_command, gc_workspace, WorkerLauncher},
    store::{AtelierStore, CandidateRecord},
};

const RED: [u8; 3] = [224, 30, 40];
const GREEN: [u8; 3] = [24, 210, 40];
const BLUE: [u8; 3] = [25, 55, 231];
const GOLD: [u8; 3] = [240, 190, 18];

fn atelier() -> TempDir {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("uibeni.yaml"),
        "name: review\nslots: [{id: Hero}, {id: Other}, {id: Empty}]\n",
    )
    .unwrap();
    dir
}

fn add(store: &mut AtelierStore, slot: &str, id: &str, time: i64, color: [u8; 3], rejected: bool) {
    let rel = format!("candidates/{id}.png");
    let file = store.runtime_dir().join(&rel);
    RgbImage::from_pixel(256, 192, Rgb(color))
        .save(&file)
        .unwrap();
    store
        .insert_candidate_standalone(&CandidateRecord {
            id: id.into(),
            slot_id: slot.into(),
            job_id: None,
            backend: "novelai".into(),
            profile_path: "demo.yaml".into(),
            file_rel_path: rel,
            sha256: sha256_hex(&fs::read(file).unwrap()),
            width: 256,
            height: 192,
            seed: 1,
            rejected,
            meta: json!({}),
            created_at: time,
            dhash: None,
            sharpness: Some(40.),
            stage: "final".into(),
            parent_candidate_id: None,
            generation_hop: 0,
            recipe: None,
        })
        .unwrap();
}

fn review(ws: &Path, mut args: Value) -> Result<Value> {
    args["workspace_dir"] = json!(ws);
    dispatch_review_command(
        serde_json::from_value(args).unwrap(),
        &RuntimeConfig::for_tests(
            "http://127.0.0.1:1".into(),
            None,
            "http://127.0.0.1:1".into(),
        ),
        &WorkerLauncher::None,
    )
}

fn assert_color(img: &RgbImage, x: u32, y: u32, expected: [u8; 3]) {
    let actual = img.get_pixel(x, y).0;
    assert!(
        actual
            .into_iter()
            .zip(expected)
            .all(|(a, b)| a.abs_diff(b) < 15),
        "expected {expected:?} at ({x}, {y}) in lossy WebP, got {actual:?}"
    );
}

#[test]
fn inspect_and_prepare_edit_reject_another_slots_candidate() {
    let dir = atelier();
    let ws = dir.path();
    let mut store = AtelierStore::open(ws).unwrap();
    add(&mut store, "Hero", "hero_a", 1, GREEN, false);
    add(&mut store, "Other", "other_b", 1, BLUE, false);
    let revision = store.studio_rev().unwrap();
    let stage = ws.join("stage");
    for args in [
        json!({"action":"inspect","slot_id":"Hero","candidate_id":"other_b"}),
        json!({"action":"inspect","slot_ids":["Other","Hero"],"candidate_id":"other_b"}),
        json!({"action":"prepare_edit","slot_id":"Hero","candidate_id":"other_b","stage_dir":stage}),
        json!({"action":"prepare_edit","slot_ids":["Other","Hero"],"candidate_id":"other_b","stage_dir":stage}),
    ] {
        let error = review(ws, args).unwrap_err().to_string();
        assert!(
            error.contains("Hero") && error.contains("other_b"),
            "{error}"
        );
    }
    assert!(!stage.exists() || fs::read_dir(stage).unwrap().next().is_none());
    let both = review(
        ws,
        json!({"action":"inspect","slot_ids":["Other","Hero"],"candidate_id":"#1"}),
    )
    .unwrap();
    assert_eq!(both["items"][0]["candidate_id"], "other_b");
    assert_eq!(both["items"][1]["candidate_id"], "hero_a");
    assert_eq!(store.studio_rev().unwrap(), revision);
}

#[test]
fn prepare_edit_validates_a_common_badge_before_copying_any_files() {
    let dir = atelier();
    let ws = dir.path();
    let mut store = AtelierStore::open(ws).unwrap();
    add(&mut store, "Hero", "first", 1, GREEN, false);
    add(&mut store, "Hero", "latest", 2, BLUE, false);
    add(&mut store, "Other", "only", 1, RED, false);
    let stage = ws.join("stage");
    let mut request = json!({"action":"prepare_edit","slot_ids":["Hero","Other"],"candidate_id":"#2","stage_dir":stage});
    assert!(review(ws, request.clone()).is_err());
    assert!(!stage.exists());
    request["candidate_id"] = json!("#1");
    let prepared = review(ws, request).unwrap();
    let items = &prepared["items"];
    assert_eq!(items[0]["target_candidate_id"], "first");
    assert_eq!(items[1]["target_candidate_id"], "only");
    let copy = image::open(items[0]["target_image_path"].as_str().unwrap())
        .unwrap()
        .to_rgb8();
    assert_color(&copy, 80, 80, GREEN);
}

fn profile_atelier() -> TempDir {
    let dir = atelier();
    let ws = dir.path();
    fs::write(
        ws.join("uibeni.yaml"),
        concat!(
            "name: review\nslots:\n",
            "  - {id: Anchor, role: reference}\n",
            "  - {id: Hero, profile: portrait.yaml}\n",
            "  - id: Other\n    profile: broken.yaml\n    vars: {ref: '@winner(Anchor)'}\n",
        ),
    )
    .unwrap();
    fs::write(
        ws.join("portrait.yaml"),
        concat!(
            "backend: novelai\nmodel: nai-diffusion-5-full\nbase_caption: portrait\n",
            "reference_images:\n  - source: '@image(static.png)'\n  - source: '@winner(Anchor)'\n"
        ),
    )
    .unwrap();
    fs::write(ws.join("broken.yaml"), "backend: invalid\n").unwrap();
    RgbImage::from_pixel(256, 192, Rgb(GOLD))
        .save(ws.join("static.png"))
        .unwrap();
    dir
}

#[test]
fn sheet_and_edit_prefer_profile_winners_and_still_review_broken_profiles() {
    let dir = profile_atelier();
    let ws = dir.path();
    let mut store = AtelierStore::open(ws).unwrap();
    add(&mut store, "Anchor", "person", 1, RED, false);
    add(&mut store, "Hero", "hero", 2, BLUE, false);
    add(&mut store, "Other", "other", 3, GREEN, false);
    let single = json!({"action":"contact_sheet","slot_id":"Hero"});
    let edit = json!({"action":"prepare_edit","slot_ids":["Hero","Other"]});
    assert_eq!(
        review(ws, single.clone()).unwrap()["ref_source"],
        "static.png"
    );
    let fallback = review(ws, edit.clone()).unwrap();
    assert_eq!(fallback["items"][0]["anchor_width"], 256);
    assert!(fallback["items"][0]["anchor_image_path"]
        .as_str()
        .unwrap()
        .ends_with("static.png"));

    store.stage_pick("Anchor", "person").unwrap();
    let prepared = review(ws, edit).unwrap();
    let multi = review(
        ws,
        json!({"action":"contact_sheet","slot_ids":["Hero","Other"]}),
    )
    .unwrap();
    for i in 0..2 {
        assert_eq!(prepared["items"][i]["anchor_slot_id"], "Anchor");
        assert_eq!(prepared["items"][i]["anchor_candidate_id"], "person");
        assert_eq!(
            multi["sheets"][0]["rows"][i]["ref_source"],
            "Anchor (person)"
        );
    }
    let sheet = review(ws, single.clone()).unwrap();
    let image = image::open(sheet["sheet_path"].as_str().unwrap())
        .unwrap()
        .to_rgb8();
    assert_color(&image, 144, 152, RED);
    assert_color(&image, 420, 152, BLUE);

    fs::write(store.runtime_dir().join("candidates/person.png"), b"broken").unwrap();
    let warning = review(ws, single).unwrap();
    assert!(warning["ref_source"]
        .as_str()
        .unwrap()
        .contains("UNREADABLE"));
    assert_eq!(warning["candidates"][0]["candidate_id"], "hero");
}

fn assert_ingested_canvas(item: &Value, width: u32, height: u32, fit: &str) {
    assert_eq!(item["canvas_fit"], fit);
    assert_eq!(item["width"], width);
    assert_eq!(item["height"], height);
    assert_eq!(
        image::image_dimensions(item["file_path"].as_str().unwrap()).unwrap(),
        (width, height)
    );
}

fn ingest_recipe(store: &AtelierStore, item: &Value) -> Value {
    store
        .get_candidate(item["candidate_id"].as_str().unwrap())
        .unwrap()
        .unwrap()
        .recipe
        .unwrap()
}

#[test]
fn ingest_matches_the_prepared_profile_winner_but_never_a_static_style_image() {
    let dir = profile_atelier();
    let ws = dir.path();
    let mut store = AtelierStore::open(ws).unwrap();
    add(&mut store, "Anchor", "person", 1, RED, false);
    let edit = ws.join("edit.png");
    RgbImage::from_pixel(96, 160, Rgb(BLUE))
        .save(&edit)
        .unwrap();
    let ingest = json!({"action":"ingest","slot_id":"Hero","image_path":edit,"canvas_fit":"cover"});
    let before = review(ws, ingest.clone()).unwrap();
    assert_ingested_canvas(&before["items"][0], 96, 160, "original");
    assert!(ingest_recipe(&store, &before["items"][0])["ref_slot_id"].is_null());

    store.stage_pick("Anchor", "person").unwrap();
    let prepared = review(ws, json!({"action":"prepare_edit","slot_id":"Hero"})).unwrap();
    let anchor = &prepared["items"][0];
    assert_eq!(anchor["anchor_candidate_id"], "person");
    let ingested = review(ws, ingest).unwrap();
    let item = &ingested["items"][0];
    assert_ingested_canvas(item, 256, 192, "cover");
    assert_eq!(item["width"], anchor["anchor_width"]);
    assert_eq!(item["height"], anchor["anchor_height"]);
    assert_eq!(ingest_recipe(&store, item)["ref_slot_id"], "Anchor");
}

#[test]
fn external_ingest_uses_the_first_selected_dependency_unless_overridden() {
    let dir = atelier();
    let ws = dir.path();
    fs::write(
        ws.join("uibeni.yaml"),
        concat!(
            "name: external\nslots:\n",
            "  - {id: First}\n  - {id: Second}\n  - {id: Extra}\n",
            "  - id: Hero\n    vars: {a: '@winner(First)', b: '@winner(Second)'}\n",
        ),
    )
    .unwrap();
    let mut store = AtelierStore::open(ws).unwrap();
    add(&mut store, "Second", "second", 1, RED, false);
    store.stage_pick("Second", "second").unwrap();
    let prep = review(ws, json!({"action":"prepare_edit","slot_id":"Hero"})).unwrap();
    assert_eq!(prep["items"][0]["anchor_slot_id"], "Second");

    let extra = ws.join("extra.png");
    RgbImage::from_pixel(80, 120, Rgb(GREEN))
        .save(&extra)
        .unwrap();
    let staged = review(
        ws,
        json!({"action":"ingest","slot_id":"Extra","image_path":extra,"auto_stage":true}),
    )
    .unwrap();
    assert_ingested_canvas(&staged["items"][0], 80, 120, "original");
    let parent = &staged["items"][0]["candidate_id"];
    let edit = ws.join("edit.png");
    RgbImage::from_pixel(96, 160, Rgb(BLUE))
        .save(&edit)
        .unwrap();
    let report = review(ws, json!({"action":"ingest","ingests":[
        {"slot_id":"Hero","image_path":edit},
        {"slot_id":"Hero","image_path":edit,"ref_slot_id":"First"},
        {"slot_id":"Hero","image_path":edit,"ref_slot_id":"Extra"},
        {"slot_id":"Hero","image_path":edit,"ref_slot_id":"Second","parent_candidate_id":parent},
        {"slot_id":"Hero","image_path":edit,"match_anchor_canvas":false}
    ]})).unwrap();
    let items = &report["items"];
    assert_ingested_canvas(&items[0], 256, 192, "cover");
    assert_eq!(ingest_recipe(&store, &items[0])["ref_slot_id"], "Second");
    assert_ingested_canvas(&items[1], 96, 160, "original");
    assert_eq!(ingest_recipe(&store, &items[1])["ref_slot_id"], "First");
    assert_ingested_canvas(&items[2], 80, 120, "cover");
    assert_ingested_canvas(&items[3], 80, 120, "cover");
    assert_eq!(items[3]["generation_hop"], 2);
    assert_ingested_canvas(&items[4], 96, 160, "original");
}

#[test]
fn rendered_tiles_inspect_and_decide_use_the_same_active_and_rejected_badges() {
    let dir = atelier();
    let ws = dir.path();
    let mut store = AtelierStore::open(ws).unwrap();
    add(&mut store, "Hero", "old", 1, RED, true);
    add(&mut store, "Hero", "a", 2, GREEN, false);
    add(&mut store, "Hero", "b", 3, BLUE, false);
    add(&mut store, "Hero", "new", 4, GOLD, true);

    let request = json!({"action":"contact_sheet","slot_id":"Hero","include_rejected":true});
    let first = review(ws, request.clone()).unwrap();
    let path = first["sheet_path"].as_str().unwrap();
    let before = fs::read(path).unwrap();
    let image = image::load_from_memory(&before).unwrap().to_rgb8();
    assert_eq!(first["candidates"].as_array().unwrap().len(), 4);
    // Sample each tile away from its captions, including the second row.
    for (i, (badge, id, color, x, y)) in [
        ("#1", "a", GREEN, 144, 152),
        ("#2", "b", BLUE, 420, 152),
        ("X1", "new", GOLD, 696, 152),
        ("X2", "old", RED, 144, 364),
    ]
    .into_iter()
    .enumerate()
    {
        let entry = &first["candidates"][i];
        assert_eq!(entry["badge"], badge);
        assert_eq!(entry["candidate_id"], id);
        assert_color(&image, x, y, color);
        let inspected = review(
            ws,
            json!({"action":"inspect","slot_id":"Hero","candidate_id":badge}),
        )
        .unwrap();
        assert_eq!(inspected["items"][0]["candidate_id"], id);
        assert_eq!(inspected["items"][0]["badge"], badge);
    }
    assert_eq!(review(ws, request.clone()).unwrap()["sheet_path"], path);
    review(ws, json!({"action":"decide","picks":{"Hero":"#2"}})).unwrap();
    let selected = review(ws, json!({"action":"inspect","slot_id":"Hero"})).unwrap();
    assert_eq!(selected["items"][0]["candidate_id"], "b");
    review(
        ws,
        json!({"action":"lock","locks":{"Hero":"#2"},"require_staged":true}),
    )
    .unwrap();
    assert_eq!(
        store.get_selection("Hero").unwrap().state.candidate_id(),
        Some("b")
    );
    let locked = review(ws, request).unwrap();
    assert_eq!(locked["candidates"][1]["selected_state"], "locked");
    assert_ne!(locked["sheet_path"], path);
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(gc_workspace(ws, true).unwrap().removed_temp_sheets, 2);
    // Unselected empty slots must not hide the only reviewable (locked) row.
    let all = review(
        ws,
        json!({"action":"contact_sheet","include_rejected":true}),
    )
    .unwrap();
    assert_eq!(all["total_slots"], 1);
    assert_eq!(all["sheets"][0]["rows"][0]["slot_id"], "Hero");
}

#[test]
fn paged_contact_sheet_can_continue_past_empty_slots_without_widening_the_scope() {
    let dir = atelier();
    let ws = dir.path();
    let mut store = AtelierStore::open(ws).unwrap();
    add(&mut store, "Hero", "wanted", 1, BLUE, false);
    add(&mut store, "Other", "unrelated", 1, RED, false);
    let mut request = json!({"action":"contact_sheet","slot_ids":["Empty","Hero"],"limit":1});
    let first = review(ws, request.clone()).unwrap();
    assert_eq!(first["matched_slots"], 2);
    assert_eq!(first["skipped_empty_slots"], json!(["Empty"]));
    assert_eq!(first["page_count"], 0);
    assert_eq!(first["sheets"], json!([]));
    assert_eq!(first["next_offset"], 1);
    assert_eq!(gc_workspace(ws, true).unwrap().removed_temp_sheets, 0);

    request["offset"] = first["next_offset"].clone();
    let last = review(ws, request.clone()).unwrap();
    assert_eq!(last["total_slots"], 1);
    assert!(last["next_offset"].is_null());
    assert_eq!(last["sheets"][0]["rows"][0]["slot_id"], "Hero");
    assert_eq!(
        last["sheets"][0]["rows"][0]["candidates"][0]["candidate_id"],
        "wanted"
    );

    request["offset"] = json!(10);
    let past = review(ws, request).unwrap();
    assert_eq!(past["matched_slots"], 2);
    assert_eq!(past["skipped_empty_slots"], json!([]));
    assert_eq!(past["sheets"], json!([]));
    assert!(past["next_offset"].is_null());
    assert!(review(
        ws,
        json!({"action":"contact_sheet","slot_id":"   ","limit":1})
    )
    .is_err());
    assert!(review(ws, json!({"action":"contact_sheet","slot_ids":["Empty"]})).is_err());
    assert!(review(ws, json!({"action":"contact_sheet","slot_id":"Empty"})).is_err());
    assert!(review(
        ws,
        json!({"action":"contact_sheet","slot_ids":[],"limit":1})
    )
    .is_err());
}

#[test]
fn missing_originals_keep_their_tiles_even_with_a_warm_cache() {
    let dir = atelier();
    let ws = dir.path();
    let mut store = AtelierStore::open(ws).unwrap();
    add(&mut store, "Hero", "gone", 1, RED, false);
    add(&mut store, "Hero", "present", 2, BLUE, false);
    add(&mut store, "Hero", "reject_b", 3, GOLD, true);
    add(&mut store, "Hero", "reject_a", 3, GREEN, true);
    add(&mut store, "Other", "another", 4, GREEN, false);
    let req = json!({"action":"contact_sheet","slot_id":"Hero","slot_ids":["Other","Hero"],"include_rejected":true});
    let warm = review(ws, req.clone()).unwrap();
    let initial = &warm["sheets"][0]["rows"][0]["candidates"];
    assert_eq!(initial[2]["candidate_id"], "reject_a");
    assert_eq!(initial[2]["badge"], "X1");
    for id in ["gone", "reject_a"] {
        fs::remove_file(store.runtime_dir().join(format!("candidates/{id}.png"))).unwrap();
    }

    let report = review(ws, req).unwrap();
    assert_eq!(report["total_slots"], 2);
    let page = &report["sheets"][0];
    assert_ne!(page["sheet_path"], warm["sheets"][0]["sheet_path"]);
    let image = image::open(page["sheet_path"].as_str().unwrap())
        .unwrap()
        .to_rgb8();
    assert_eq!(page["rows"][1]["slot_id"], "Other");
    let candidates = &page["rows"][0]["candidates"];
    assert_eq!(candidates[0]["badge"], "#1");
    assert_eq!(candidates[0]["quality_hints"], json!(["MISSING"]));
    assert_eq!(candidates[1]["badge"], "#2");
    assert_eq!(candidates[1]["candidate_id"], "present");
    assert_color(&image, 420, 196, BLUE);
    assert_eq!(candidates[2]["badge"], "X-");
    assert_eq!(candidates[2]["quality_hints"], json!(["MISSING"]));
    assert_eq!(candidates[3]["badge"], "X1");
    assert_eq!(candidates[3]["candidate_id"], "reject_b");
    assert_color(&image, 972, 196, GOLD);
    let shown = review(
        ws,
        json!({"action":"inspect","slot_id":"Hero","candidate_id":"#X1"}),
    )
    .unwrap();
    assert_eq!(shown["items"][0]["candidate_id"], "reject_b");
    assert!(review(
        ws,
        json!({"action":"unreject","slot_id":"Hero","candidate_id":"X2"})
    )
    .is_err());
    review(
        ws,
        json!({"action":"unreject","slot_id":"Hero","candidate_id":"X1"}),
    )
    .unwrap();
    assert!(!store.get_candidate("reject_b").unwrap().unwrap().rejected);
    assert!(store.get_candidate("reject_a").unwrap().unwrap().rejected);
}
