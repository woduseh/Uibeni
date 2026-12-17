# Uibeni

**English** · [한국어](README.ko.md)

A Windows-native Rust + Tauri v2 asset atelier and lightweight 6-tool stdio MCP server for automating, reviewing, and exporting character emotion/situation asset sets for Uimori and Uifumi chatbots via NovelAI (V4.5/V5) and ComfyUI.

- **Unpacked-First Slot Atelier**: Plain-text `uibeni.yaml`, backend-native profiles, and export-generated deterministic `uibeni.lock.yaml` provenance as the Git-tracked source of truth; runtime SQLite WAL queue and candidate raw images isolated in `.uibeni/` (default 0-Anlas `nai-v5` starter preset).
- **Multi-Rule Slot Planner (DAG), Dry-Run Explain & Native ComfyUI/NAI Bindings**: Expands multi-rule asset matrices with `@winner(<slot_id>)` dependency resolution, dry-run prompt/binding compilation + Danbooru/conflict lint (`uibeni plan --explain` / `uibeni_plan(action="explain")`), directly compiles ComfyUI v0.3+ UI workflows (`nodes`/`links`), and supports `@title(<Node Title>).inputs.<field>` and `output_node` targeting.
- **3-Stage Funnel, Mega Contact Sheets, Bulk Review & External Retouch Bridge**: Anchor lock → variation batch → paginated multi-slot Mega Contact Sheets (`REF + #1..#N` rows, `#N NB` badges) + atomic `uibeni_review(action="decide")` + zero-API-billing external/Nano Banana retouch bridge (`prepare_edit` / `ingest` with 1-hop lineage guard and pure-Rust `Region Feather Lock`), plus 1-click Studio `Lock All Staged` and `uibeni lock --all-staged`.
- **Mechanical Safety Guardrails**: No confirmation-token ceremony; protected by `max_anlas = 0` default cap, batch image ceiling, NovelAI concurrency-1 jitter pacing, and `submitting`/`uncertain` journaling.

Back up the atelier including `.uibeni/queue.db`, its WAL, `.uibeni/candidates/`, and `uibeni.lock.yaml`. Run `uibeni doctor <directory>` to verify originals and exports before regenerating missing results. Studio compares the export ledger against current selections, crops, and output settings, and external edits in the target workspace are protected even under `--force`. Workspaces containing `cast.yaml` or Uimori Native Work `work.yaml` skip generating or overwriting legacy `illustration-profiles.json` (and skip its legacy hash check in `doctor`) while exporting WebP/PNG image assets normally. For large boards, `uibeni_review` supports a compact, paginated summary and filters for changed slots and anchor dependencies.

See [README.ko.md](README.ko.md) for CLI usage, MCP setup, and Windows build steps.
