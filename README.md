# Uibeni

**English** · [한국어](README.ko.md)

Uibeni is a Windows studio, CLI and stdio MCP server for creating image sets with NovelAI and ComfyUI. Review candidates in Studio, then export WebP, PNG or JPEG files for RisuAI, Uimori or a showcase folder.

An **atelier** is a folder with a `uibeni.yaml` manifest, backend profiles (`profiles/*.yaml`) and optional ComfyUI workflows (`workflows/*.json`). Each **slot** represents one final asset. Define individual slots or expand a matrix such as outfit × emotion. Studio, the CLI and the MCP server share a SQLite queue and selections in `.uibeni/`.

## Getting started

Extract both `uibeni.exe` and `uibeni-studio.exe` from the [Windows x64 release](https://github.com/woduseh/Uibeni/releases/latest) into the same folder. Studio uses the CLI to start its worker. These PowerShell examples assume that folder is on PATH. To run directly from the folder, use `.\uibeni.exe` in place of `uibeni`.

```powershell
uibeni --version
uibeni schema
uibeni schema uibeni_batch enqueue
uibeni init .\demo --slot Portrait --slot Courtyard --target ../staging --assets-subdir images --json
uibeni plan .\demo --explain --slot Portrait
```

This creates two slots and previews the saved recipe without starting generation. Omit `--slot` for a sample atelier. Choose `--preset comfyui` for ComfyUI or keep the default `nai-v5`. Targets are relative to the atelier and default to `../works/bots/sample-bot`. The example sends ordinary images to `.\staging\images\`. Icons use `icon_path` and individual slots can specify `output_path`.

To try the whole review and export flow without generating an image, put your own `portrait.png` in the current directory and run the following against the new atelier. Open `demo` in Studio to inspect the staged candidate before locking it.

```powershell
$imported = uibeni ingest .\demo Portrait .\portrait.png --backend external --stage | ConvertFrom-Json
uibeni lock .\demo Portrait ($imported.items[0].candidate_id)
uibeni export .\demo --dry-run
$report = uibeni export .\demo --changed-only | ConvertFrom-Json
$report.items | Select-Object slot_id, abs_path, mime, status
uibeni doctor .\demo --json
```

The export writes `.\staging\images\Portrait.webp` and records provenance at `.\demo\uibeni.lock.yaml` by default. The dry run skips file writes and omits `abs_path`.

## CLI and MCP workflow

Register the absolute path of `uibeni.exe` with the argument `mcp` in your stdio client. Run `uibeni schema <tool> [action]` for accepted fields or pipe JSON to `uibeni call <tool> --args -`. The [PowerShell batch example](README.ko.md#에이전트가-작은-공방에서-시작하기) starts from a fresh folder.

| Tool | Typical use |
| --- | --- |
| `uibeni_env` | Inspect account and connection status or available ComfyUI models, LoRAs and nodes. |
| `uibeni_plan` | Create an atelier with `init`, `slot_ids`, `target_dir` and `assets_subdir`. Check a recipe with `plan` or `explain`. Verify originals and exports with `doctor`. |
| `uibeni_batch` | Preview, enqueue or refine a batch, check progress and recover uncertain jobs. |
| `uibeni_review` | Compare, stage and lock candidates or import external edits. |
| `uibeni_export` | Write selected images to local targets and return a report. This tool takes no `action` field. |

### Generation and recovery

NovelAI reads `NOVELAI_API_TOKEN` first, then Windows Credential Manager. In PowerShell 7, use `Read-Host 'NovelAI token' -MaskInput | uibeni auth set-novelai-token --stdin` to save a token. `uibeni auth status` reports its presence and source. ComfyUI defaults to `http://127.0.0.1:8188`. Set `comfyui_url` in `%APPDATA%\uibeni\config.yaml` or override it with `UIBENI_COMFYUI_URL`.

- Uibeni accepts up to 22 character prompts per V5+ profile or 6 for V4.5. V5 supports high and medium effort and Precise Reference. Use `extra_params` for backend parameters, with `null` to remove a default key. ComfyUI supports UI and API workflows with `@title(<Node Title>).inputs.<field>` bindings.
- Preview `enqueue` or `refine` with `dry_run: true`. Check `planned_images`, `planned_jobs`, `estimated_anlas` and each slot's `waiting_for` and `would_unlock`. The compiled inputs include one-off `vars_override`, `bindings_override` and `params_override` changes unless `compact: true` hides them. Keep any `max_images` and `max_anlas` limits on the live request. The latter checks Uibeni's estimate. Actual charges may differ even when the estimate is zero.
- Without slot IDs, `enqueue` selects empty slots and `refine` selects staged slots. Explicitly targeting a locked slot returns it to staged on submission. Use the returned `batch_id` for `status` with `compact: true` and `limit`. Pause and resume apply to the entire atelier.
- If a job is `uncertain`, check `uibeni doctor .\demo --json` for saved but unregistered originals before resubmitting. Use `ingest` to recover a file or `recover` to reconcile a ComfyUI job with its queue and history. To back up an idle atelier, keep the recipes and references, `.uibeni/queue.db` and any remaining WAL, `.uibeni/candidates/` and `uibeni.lock.yaml`.

## Reviewing candidates

Hover over a preview dot, then open the card or press Enter on the focused card. In the lightbox, Left and Right move between slots. By default, Up/Down, candidate clicks, and 1–9 only switch the preview without changing a pick or crop. Compare the displayed candidate with alternatives, originals or edits.

Press `S` (or click **Stage**) to stage the displayed candidate, `U` to step back one level (locked → staged → empty), and Enter to lock it. Use **Import image** in the filmstrip bar to ingest external edits into the slot. Enable **Click to stage immediately** in the lightbox footer to make clicks and 1–9 stage unlocked slots immediately (locked slots always stay preview-only). Ctrl-click toggles individual cards and Shift-click extends a range. Lock, unstage or unlock picks in that selection, or use the global button to lock all staged picks, including filtered-out slots. Studio's **Preflight** modal also includes **Doctor** integrity checks and **Backend status** (NovelAI Anlas balance and ComfyUI reachability), and **Export** supports target selection, folder overrides and overwriting external edits. On the CLI, `uibeni unstage .\demo <slot>` (or `--all-staged`) clears staged picks back to empty without touching locked slots or candidate files.

- Page through `uibeni_review` contact sheets using `limit` and `next_offset` as the next `offset`. Keep the same explicit `slot_ids` if locking between pages. Active badges start at `#1`, recoverable rejects at `X1`. Use the sheet's stable candidate IDs for `inspect` and `decide`. MCP returns inline images by default for `contact_sheet` and `inspect`.
- Pass `require_staged: true` with the `locks` map of slot IDs to candidate IDs in `lock`. If any staged pick changed, the entire batch fails. Use `require_unlocked: true` on `stage_pick` or `unstage` to protect existing locks. Both checks are optional.
- Reference other slots with `@winner(<slot_id>)`. Staging or locking an anchor can start waiting jobs. Slots with `role: reference` are excluded from export by default.
- Use `prepare_edit` to locate source files or copy them to a `stage_dir`. On `ingest`, pass `parent_candidate_id` to preserve lineage. With a reference canvas, `cover` crops to fit by default, `contain` adds padding, `none` keeps the original size and `stretch` may change the aspect ratio.

## Export and downstream tools

| Entry point | Default selection | Change the scope |
| --- | --- | --- |
| Studio | Locked | Check the option to include staged picks |
| `uibeni export` | Locked | `--include-staged` |
| MCP or `uibeni call uibeni_export` | Locked and staged | `include_staged: false` for locked picks only |

Route slots to a single `target` or named `targets`. Select a named target with `--target-name` (MCP `target`), or override the destination folder with `--target` (MCP `target_dir`). External edits and untracked files remain protected even with `--force`. Only use `--overwrite-external` (`overwrite_external: true`) when replacing those files intentionally.

**RisuAI.** Point the target at an unpacked [Uifumi](https://github.com/woduseh/Uifumi) workspace. Use the default `assets/other/image` for inline `.charx` images, `assets` for `.risum` modules, or an empty `assets_subdir` for the target root. Update lorebook, CBS and onboarding references as needed, then use `uifumi pack` and verify in a fresh folder with `uifumi unpack ... --verify`. Publish promotional images for `.risup` presets in a separate showcase folder.

**Uimori.** Use [Uimori MCP](https://github.com/woduseh/Uimori/blob/main/docs/HELPER-TOOLS.md) `resource_save` with `action: "asset_upload"` for one file or `action: "asset_upload_batch"` with 1–64 `items`. Each item needs exactly one of `filePath`, `uploadId` or `base64`.

- `filePath` is resolved **on the Uimori server**. Use the exported `items[].abs_path` only when the server can read the file at that path. For a remote server or container without that path, send the file as `application/octet-stream` to `POST /api/uploads` and pass the returned `uploadId`, or provide the image as `base64`.
- For works, personas or modules, set `assetKind: "work-image"` and `contentId`. Reuse the existing `assetId` for replacements. Use the returned `imageId` for [portraits, opening covers or illustration references](https://github.com/woduseh/Uimori/blob/main/docs/NARRATIVE.md). WebP passes through without re-encoding. For theme assets, set `assetKind: "theme-asset"`, `themeId` and `assetName` and use the returned `cssVar`.

`--changed-only` (`changed_only: true`) omits unchanged files from `items` while preserving counts. The filter tracks local exports. If a remote upload fails, reuse the report or rerun without the filter.

## Development on Windows

The [quality workflow](.github/workflows/quality.yml) uses Node.js 24 and Rust with Clippy and rustfmt. Run `npm.cmd ci` and `npm.cmd run verify`. Use `npm.cmd run verify:release` to include a native release build. `npm.cmd run install:local` verifies, builds, smoke-tests and installs both binaries into `%LOCALAPPDATA%\Uisuite\bin\`.

With Uifumi on PATH, run `cargo build -p uibeni-cli` and `npm.cmd run test:suite`, or use `npm.cmd run test:suite -- (Get-Command uibeni.exe).Source` to test the installed version. The suite exercises a local mock backend, the stdio MCP server and worker, RisuAI pack/unpack verification and Uimori staging in a temporary directory. It does not generate paid images or upload to a live library.
