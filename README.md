# Uibeni

**English** · [한국어](README.ko.md)

A Windows-native Rust + Tauri v2 asset atelier and lightweight 6-tool stdio MCP server for automating, reviewing, and exporting character emotion/situation asset sets for Uimori and Uifumi chatbots via NovelAI (V4.5/V5) and ComfyUI.

- **Unpacked-First Slot Atelier**: Plain-text `uibeni.yaml` and backend-native profiles as the single source of truth; runtime SQLite WAL queue and candidate raw images isolated in `.uibeni/`.
- **Multi-Rule Slot Planner (DAG) & Native ComfyUI/NAI Bindings**: Expands multi-rule asset matrices with `@winner(<slot_id>)` dependency resolution, directly compiles ComfyUI v0.3+ UI workflows (`nodes`/`links`), and supports `@title(<Node Title>).inputs.<field>` and `output_node` targeting.
- **3-Stage Funnel, Mega Contact Sheets, Bulk Review & External Retouch Bridge**: Anchor lock → variation batch → paginated multi-slot Mega Contact Sheets (`REF + #1..#N` rows, `#N NB` badges) + atomic `uibeni_review(action="decide")` + zero-API-billing external/Nano Banana retouch bridge (`prepare_edit` / `ingest` with 1-hop lineage guard and pure-Rust `Region Feather Lock`), plus 1-click Studio `Lock All Staged` and `uibeni lock --all-staged`.
- **Mechanical Safety Guardrails**: No confirmation-token ceremony; protected by `max_anlas = 0` default cap, batch image ceiling, NovelAI concurrency-1 jitter pacing, and `submitting`/`uncertain` journaling.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and [README.ko.md](README.ko.md) for full specifications, MCP contracts, and Windows build steps.
