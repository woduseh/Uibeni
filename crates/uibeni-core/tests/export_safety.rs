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

    // Default refuses external overwrite.
    let err = export_workspace(&ws, &opts()).unwrap_err();
    assert!(err.to_string().contains("overwrite_external=true"));

    // Explicit opt-in replaces the file cleanly and updates ledger.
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
fn targetless_export_stages_uimori_uploads_and_emits_base64_data_uri() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", server.server_addr());
    let upload_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&upload_hits);

    let handle = std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok(mut req) = server.recv() else {
                break;
            };
            let url = req.url().to_string();
            let method = req.method().as_str().to_string();
            match (method.as_str(), url.as_str()) {
                ("GET", "/api/session") => {
                    let resp = tiny_http::Response::from_string(
                        r#"{"authenticated":true,"authRequired":false}"#,
                    )
                    .with_header(
                        tiny_http::Header::from_bytes(b"Content-Type", b"application/json")
                            .unwrap(),
                    );
                    let _ = req.respond(resp);
                }
                ("POST", u) if u.starts_with("/api/uploads") => {
                    hits_clone.fetch_add(1, Ordering::SeqCst);
                    let mut body = Vec::new();
                    req.as_reader().read_to_end(&mut body).unwrap();
                    assert!(
                        !body.is_empty(),
                        "upload body must carry encoded image bytes"
                    );
                    let resp = tiny_http::Response::from_string(format!(
                        r#"{{"uploadId":"up_stage_01","bytes":{},"sha256":"abc"}}"#,
                        body.len()
                    ))
                    .with_header(
                        tiny_http::Header::from_bytes(b"Content-Type", b"application/json")
                            .unwrap(),
                    );
                    let _ = req.respond(resp);
                }
                _ => {
                    let _ = req.respond(
                        tiny_http::Response::from_string("unexpected").with_status_code(404),
                    );
                }
            }
        }
    });

    let dir = atelier();
    let ws = dir.path().join("ws");
    // Manifest intentionally omits `target:` completely.
    fs::write(
        ws.join("uibeni.yaml"),
        r#"version: 1
name: TargetlessNative
slots:
  - id: Hero_Portrait
    role: inline
    output_path: "images/hero_portrait.webp"
    visual:
      role: portrait
      entity_id: hero
      expression: calm
      use: explicit
      theme_asset_name: "Hero Portrait"
      allowed_use: both
      set_as_portrait: true
      framing:
        focalX: 0.5
        focalY: 0.25
        scale: 1.2
      alt: "Hero portrait"
"#,
    )
    .unwrap();
    stage(&ws, "Hero_Portrait", 120);

    let report = export_workspace(
        &ws,
        &ExportOptions {
            include_staged: true,
            stage_uimori_uploads: true,
            uimori_url: Some(base_url.clone()),
            include_base64: true,
            ..Default::default()
        },
    )
    .unwrap();

    handle.join().unwrap();
    assert_eq!(upload_hits.load(Ordering::SeqCst), 1);
    assert_eq!(report.exported_count, 1);
    assert_eq!(report.uimori_staged_count, 1);
    assert_eq!(report.uimori_staged_url.as_deref(), Some(base_url.as_str()));
    let item = &report.items[0];
    assert_eq!(item.status, "staged_upload");
    assert_eq!(item.uimori_upload_id.as_deref(), Some("up_stage_01"));
    assert_eq!(item.mime, "image/webp");
    assert_eq!(item.allowed_use, "both");
    assert!(item.set_as_portrait);
    assert_eq!(item.theme_asset_name.as_deref(), Some("hero-portrait"));
    assert_eq!(
        item.theme_css_var.as_deref(),
        Some("var(--theme-image-hero-portrait)")
    );
    assert!(item
        .base64_data_uri
        .as_deref()
        .is_some_and(|s| s.starts_with("data:image/webp;base64,")));
    let vis = report
        .catalog
        .uimori_visual_assets
        .get("hero_portrait")
        .expect("compiled NativeVisualAsset");
    assert_eq!(vis.role, "portrait");
    assert_eq!(vis.entity_id.as_deref(), Some("hero"));
    assert_eq!(vis.expression.as_deref(), Some("calm"));
    assert_eq!(vis.use_mode.as_deref(), Some("explicit"));
    assert_eq!(vis.framing.as_ref().and_then(|f| f.focal_y), Some(0.25));
}

#[test]
fn uimori_v063_assets_yaml_story_ui_aliases_freeform_gender_and_axis_crop() {
    let dir = atelier();
    let ws = dir.path().join("ws");
    let work = dir.path().join("bot");
    fs::create_dir_all(&work).unwrap();
    // assets.yaml alone marks a Uimori v0.63 Native Work directory.
    fs::write(work.join("assets.yaml"), "images: []\n").unwrap();

    let extra_chars = (1..=260)
        .map(|i| {
            format!(
                "  - id: npc_{i}\n    name: NPC {i}\n    gender: \"non-binary construct\"\n    appearance: \"construct {i}\"\n    asset_aliases:\n      smile: \"Hero_Smile\"\n"
            )
        })
        .collect::<String>();
    fs::write(
        ws.join("uibeni.yaml"),
        format!(
            r#"version: 1
name: NativeV063
target:
  work_dir: "../bot"
axes:
  character:
    - id: aria
      fields:
        name: "Aria"
        appearance: "silver hair"
        reference_crop: "0.1,0.05,0.8,0.7"
  outfit:
    - id: casual
      fields:
        label: "Casual"
        prompt: "white hoodie"
        reference_crop: "[0.05, 0.1, 0.9, 0.8]"
  emotion:
    - id: smile
      fields:
        prompt: "gentle smile"
characters:
{extra_chars}
rules:
  - id_template: "{{{{character.id}}}}_{{{{outfit.id}}}}_{{{{emotion.id}}}}"
    role: inline
    matrix:
      character: all
      outfit: all
      emotion: all
    output_template: "images/{{{{character.id}}}}_{{{{outfit.id}}}}_{{{{emotion.id}}}}.webp"
    visual:
      role: cutout
      entity_id: "{{{{character.id}}}}"
      outfit_id: "{{{{outfit.id}}}}"
      expression: "{{{{emotion.id}}}}"
      aliases: ["{{{{character.id}}}} {{{{emotion.id}}}}"]
      tags: ["{{{{outfit.id}}}}", "sprite"]
      use: cue
      alt: "{{{{character.name}}}} {{{{emotion.id}}}}"
"#
        ),
    )
    .unwrap();
    stage(&ws, "aria_casual_smile", 90);

    let report = export_workspace(&ws, &opts()).unwrap();
    assert_eq!(report.exported_count, 1);
    assert!(report.illustration_profiles_path.is_none());
    assert!(!work.join("illustration-profiles.json").exists());
    // Native Work accepts >256 characters + freeform gender + storyUi.assetAliases.
    assert_eq!(report.catalog.uimori_entity_projections.len(), 260);
    assert_eq!(
        report.catalog.uimori_entity_projections[0]
            .illustration
            .gender
            .as_deref(),
        Some("non-binary construct")
    );
    let story_ui = report.catalog.uimori_entity_projections[0]
        .story_ui
        .as_ref()
        .expect("storyUi projection");
    assert_eq!(story_ui.asset_aliases.len(), 1);
    assert_eq!(story_ui.asset_aliases[0].alias, "smile");
    assert_eq!(story_ui.asset_aliases[0].image_id, "Hero_Smile");
    // Template-interpolated visual asset.
    let vis = report
        .catalog
        .uimori_visual_assets
        .get("aria_casual_smile")
        .expect("visual asset");
    assert_eq!(vis.role, "cutout");
    assert_eq!(vis.entity_id.as_deref(), Some("aria"));
    assert_eq!(vis.outfit_id.as_deref(), Some("casual"));
    assert_eq!(vis.expression.as_deref(), Some("smile"));
    assert_eq!(vis.aliases, vec!["aria smile"]);
    assert_eq!(vis.tags, vec!["casual", "sprite"]);
    assert_eq!(vis.alt.as_deref(), Some("Aria smile"));

    // Legacy fallback mode (axis-based characters without manifest.characters) parses reference_crop from axis fields.
    fs::write(
        ws.join("uibeni.yaml"),
        r#"version: 1
name: AxisCropCheck
target:
  work_dir: "../bot"
axes:
  character:
    - id: aria
      fields:
        name: "Aria"
        appearance: "silver hair"
        reference_image_id: "aria_casual_smile"
        reference_crop: "0.1,0.05,0.8,0.7"
  outfit:
    - id: casual
      fields:
        label: "Casual"
        prompt: "white hoodie"
        reference_image_id: "aria_casual_smile"
        reference_crop: "[0.05, 0.1, 0.9, 0.8]"
slots:
  - id: aria_casual_smile
    role: inline
    output_path: "images/aria_casual_smile.webp"
"#,
    )
    .unwrap();
    let axis_report = export_workspace(&ws, &opts()).unwrap();
    let proj = &axis_report.catalog.uimori_entity_projections[0];
    assert!(proj.reference_crop.is_some());
    assert!(proj.illustration.outfits[0].reference_crop.is_some());
}
