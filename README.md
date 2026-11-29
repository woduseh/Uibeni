# Uibeni

**English** · [한국어](README.ko.md)

A Windows-native Rust + Tauri v2 asset atelier and lightweight 6-tool stdio MCP server for automating, reviewing, and exporting character emotion/situation asset sets for Uimori and Uifumi chatbots via NovelAI (V4.5/V5) and ComfyUI.

- **Unpacked-First Slot Atelier**: Plain-text `uibeni.yaml` and backend-native profiles as the single source of truth; runtime SQLite WAL queue and candidate raw images isolated in `.uibeni/`.
- **Multi-Rule Slot Planner (DAG)**: Expands multi-rule asset matrices (including per-outfit exceptions and icons) with `@winner(<slot_id>)` anchor dependency resolution and cycle detection.
- **3-Stage Funnel & Vision Contact Sheets**: Anchor lock → variation batch → `REF + #1..#N` contact sheet synthesis for low-token agent visual QA (`staged`) and user final locking (`locked`).
- **Mechanical Safety Guardrails**: No confirmation-token ceremony; protected by `max_anlas = 0` default cap, batch image ceiling, NovelAI concurrency-1 jitter pacing, and `submitting`/`uncertain` journaling.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and [README.ko.md](README.ko.md) for full specifications, MCP contracts, and Windows build steps.
