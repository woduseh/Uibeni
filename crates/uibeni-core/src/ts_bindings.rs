use crate::{
    export::{
        CatalogInlineAsset, ExportReport, ExportedAssetItem, SlotCatalog, UimoriAppearanceProfile,
        UimoriEntityAssetAlias, UimoriEntityIllustrationProjection, UimoriEntityOutfitProjection,
        UimoriEntityProjectionEntry, UimoriEntityStoryUiProjection, UimoriOutfitParts,
        UimoriOutfitSlot, UimoriVisualAsset,
    },
    live_stream::LivePreviewEvent,
    manifest::{SelectionState, SlotRole, UimoriVisualFraming},
    planner::PreflightIssue,
    profile::PromptLintWarning,
    service::{GcReport, StudioCandidateView, StudioQueueSummary, StudioSlotView, StudioSnapshot},
    store::{CropRect, JobParamsOverride, JobRecord, JobStatus, QueueCounts, WorkerLeaseInfo},
    worker::LiveProgressInfo,
};
use std::{fs, path::PathBuf};
use ts_rs::{Config, TS};

fn render_generated_ts() -> String {
    let cfg = Config::default();
    let decls: Vec<String> = vec![
        SlotRole::decl(&cfg),
        SelectionState::decl(&cfg),
        JobStatus::decl(&cfg),
        CropRect::decl(&cfg),
        JobParamsOverride::decl(&cfg),
        QueueCounts::decl(&cfg),
        WorkerLeaseInfo::decl(&cfg),
        LiveProgressInfo::decl(&cfg),
        LivePreviewEvent::decl(&cfg),
        JobRecord::decl(&cfg),
        StudioCandidateView::decl(&cfg),
        crate::service::PublishState::decl(&cfg),
        StudioSlotView::decl(&cfg),
        StudioQueueSummary::decl(&cfg),
        StudioSnapshot::decl(&cfg),
        ExportedAssetItem::decl(&cfg),
        CatalogInlineAsset::decl(&cfg),
        UimoriVisualFraming::decl(&cfg),
        UimoriVisualAsset::decl(&cfg),
        UimoriOutfitParts::decl(&cfg),
        UimoriOutfitSlot::decl(&cfg),
        UimoriAppearanceProfile::decl(&cfg),
        UimoriEntityOutfitProjection::decl(&cfg),
        UimoriEntityIllustrationProjection::decl(&cfg),
        UimoriEntityAssetAlias::decl(&cfg),
        UimoriEntityStoryUiProjection::decl(&cfg),
        UimoriEntityProjectionEntry::decl(&cfg),
        SlotCatalog::decl(&cfg),
        ExportReport::decl(&cfg),
        GcReport::decl(&cfg),
        PreflightIssue::decl(&cfg),
        PromptLintWarning::decl(&cfg),
    ];

    let mut out = String::from(
        "// Auto-generated from uibeni-core via ts-rs. Run `UIBENI_UPDATE_TS=1 cargo test -p uibeni-core ts_bindings` to regenerate.\n\n",
    );
    for decl in decls {
        let trimmed = decl.trim();
        if trimmed.starts_with("export ") {
            out.push_str(trimmed);
        } else {
            out.push_str("export ");
            out.push_str(trimmed);
        }
        out.push_str("\n\n");
    }
    out
}

#[test]
fn typescript_bindings_stay_in_sync() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target = manifest_dir
        .join("..")
        .join("..")
        .join("web")
        .join("generated")
        .join("types.ts");
    let rendered = render_generated_ts();

    let update_requested = std::env::var("UIBENI_UPDATE_TS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    if update_requested || !target.exists() {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&target, &rendered).unwrap();
        return;
    }

    let existing = fs::read_to_string(&target).unwrap_or_default();
    let norm_existing = existing.replace("\r\n", "\n");
    assert_eq!(
        norm_existing, rendered,
        "web/generated/types.ts is out of sync with Rust types; run `UIBENI_UPDATE_TS=1 cargo test -p uibeni-core ts_bindings`"
    );
}
