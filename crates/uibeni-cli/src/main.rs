mod mcp;

use clap::{Parser, Subcommand};
use std::{
    fs,
    io::{self, Read},
    path::PathBuf,
    process::ExitCode,
};
use uibeni_core::{
    config::{clear_novelai_token, resolve_novelai_token, set_novelai_token, RuntimeConfig},
    ingest::{ingest_candidates, IngestItem},
    init_workspace_with_options,
    service::{handle_plan, resolve_candidate_id_or_badge, PlanRequest, WorkerLauncher},
    store::{AtelierStore, CropRect},
    worker::{ensure_worker_spawned, run_worker_until_idle, WorkerOptions},
    InitPreset,
};

#[derive(Parser)]
#[command(name = "uibeni", version, about = "Uibeni chatbot asset atelier CLI & MCP")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Init {
        dir: PathBuf,
        #[arg(long, default_value = "uibeni-atelier")]
        name: String,
        #[arg(long)]
        target: Option<String>,
        #[arg(long, default_value = "hybrid")]
        preset: String,
    },
    Plan {
        dir: PathBuf,
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        filter: Option<String>,
        #[arg(long)]
        json: bool,
    },
    Mcp,
    Call {
        tool: String,
        #[arg(long)]
        args: Option<String>,
        #[arg(long)]
        args_file: Option<PathBuf>,
    },
    Worker {
        #[arg(long)]
        workspace: PathBuf,
    },
    Auth {
        #[command(subcommand)]
        action: AuthCommand,
    },
    Lock {
        dir: PathBuf,
        #[arg(long)]
        all_staged: bool,
        slot_id: Option<String>,
        candidate_id: Option<String>,
        #[arg(long)]
        crop: Option<String>,
    },
    Unlock {
        dir: PathBuf,
        slot_id: String,
    },
    Ingest {
        dir: PathBuf,
        slot_id: String,
        image_path: PathBuf,
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        ref_slot: Option<String>,
        #[arg(long)]
        instruction: Option<String>,
        #[arg(long, default_value = "nanobanana")]
        backend: String,
        #[arg(long)]
        no_match_canvas: bool,
        #[arg(long)]
        feather: Option<String>,
        #[arg(long)]
        feather_ratio: Option<f32>,
        #[arg(long)]
        stage: bool,
        #[arg(long)]
        allow_multi_hop: bool,
    },
}

#[derive(Subcommand)]
enum AuthCommand {
    Status,
    SetNovelaiToken {
        #[arg(long)]
        stdin: bool,
    },
    ClearNovelaiToken,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::Init {
            dir,
            name,
            target,
            preset,
        } => {
            let parsed_preset = InitPreset::parse(&preset).map_err(|e| e.to_string())?;
            let manifest_path =
                init_workspace_with_options(&dir, &name, target.as_deref(), parsed_preset)
                    .map_err(|e| e.to_string())?;
            println!("initialized uibeni atelier: {}", manifest_path.display());
            Ok(())
        }
        Command::Plan {
            dir,
            profile,
            filter,
            json,
        } => {
            let summary = handle_plan(&PlanRequest {
                workspace_dir: dir.to_string_lossy().to_string(),
                profile,
                slot_filter: filter,
            })
            .map_err(|e| e.to_string())?;
            if json {
                let text = serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?;
                println!("{text}");
            } else {
                println!(
                    "Atelier: {} (slots: {}, anchors: {}, max_depth: {}, incomplete: {}, est_anlas: {})",
                    summary.workspace_name,
                    summary.total_slots,
                    summary.anchor_slots,
                    summary.max_depth,
                    summary.incomplete_slots,
                    summary.estimated_anlas_total
                );
                for slot in &summary.slots {
                    let badge = if slot.is_anchor { "[ANCHOR]" } else { "        " };
                    let deps = if slot.depends_on.is_empty() {
                        String::new()
                    } else {
                        format!(" <- {}", slot.depends_on.join(", "))
                    };
                    println!(
                        "  d{} {} {} ({} Anlas) -> {}{}",
                        slot.depth,
                        badge,
                        slot.id,
                        slot.estimated_anlas,
                        slot.output_rel_path,
                        deps
                    );
                }
            }
            Ok(())
        }
        Command::Mcp => mcp::run_stdio_server().map_err(|e| e.to_string()),
        Command::Call {
            tool,
            args,
            args_file,
        } => {
            let raw_json = if let Some(path) = args_file {
                fs::read_to_string(&path)
                    .map_err(|e| format!("failed to read args file '{}': {e}", path.display()))?
            } else if let Some(raw) = args {
                if raw.trim() == "-" {
                    let mut buf = String::new();
                    io::stdin()
                        .read_to_string(&mut buf)
                        .map_err(|e| e.to_string())?;
                    buf
                } else {
                    raw
                }
            } else {
                "{}".to_string()
            };
            let args_val: serde_json::Value =
                serde_json::from_str(raw_json.strip_prefix('\u{feff}').unwrap_or(&raw_json))
                    .map_err(|e| format!("invalid JSON arguments: {e}"))?;
            let result =
                mcp::dispatch_tool(&tool, args_val, None, &WorkerLauncher::SpawnDetached)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        Command::Worker { workspace } => {
            let runtime = RuntimeConfig::load().map_err(|e| e.to_string())?;
            let report = run_worker_until_idle(&workspace, &runtime, &WorkerOptions::default())
                .map_err(|e| e.to_string())?;
            let text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
            println!("{text}");
            Ok(())
        }
        Command::Auth { action } => match action {
            AuthCommand::Status => {
                let (token, source) = resolve_novelai_token().map_err(|e| e.to_string())?;
                let payload = serde_json::json!({
                    "novelai_token_configured": token.is_some(),
                    "source": source,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload).unwrap_or_default()
                );
                Ok(())
            }
            AuthCommand::SetNovelaiToken { stdin } => {
                if !stdin {
                    return Err(
                        "pass --stdin and pipe the token to avoid leaking secrets in shell history"
                            .to_string(),
                    );
                }
                let mut raw = String::new();
                io::stdin()
                    .read_to_string(&mut raw)
                    .map_err(|e| e.to_string())?;
                set_novelai_token(&raw).map_err(|e| e.to_string())?;
                println!("saved NovelAI token to Windows Credential Manager");
                Ok(())
            }
            AuthCommand::ClearNovelaiToken => {
                let removed = clear_novelai_token().map_err(|e| e.to_string())?;
                if removed {
                    println!("removed NovelAI token from Windows Credential Manager");
                } else {
                    println!("no stored NovelAI token found in Windows Credential Manager");
                }
                Ok(())
            }
        },
        Command::Lock {
            dir,
            all_staged,
            slot_id,
            candidate_id,
            crop,
        } => {
            let mut store = AtelierStore::open(&dir).map_err(|e| e.to_string())?;
            if all_staged {
                let (selections, promoted) = store.lock_all_staged().map_err(|e| e.to_string())?;
                let worker_started =
                    if promoted > 0 && !store.is_paused().map_err(|e| e.to_string())? {
                        ensure_worker_spawned(&dir).map_err(|e| e.to_string())?
                    } else {
                        false
                    };
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "locked_count": selections.len(),
                        "selections": selections,
                        "promoted_waiting_jobs": promoted,
                        "worker_started": worker_started,
                    }))
                    .unwrap_or_default()
                );
                return Ok(());
            }
            let slot_id = slot_id
                .ok_or_else(|| "missing <SLOT_ID> (or pass --all-staged)".to_string())?;
            let candidate_id = candidate_id
                .ok_or_else(|| "missing <CANDIDATE_ID> (or pass --all-staged)".to_string())?;
            let resolved_cid = resolve_candidate_id_or_badge(&store, &slot_id, &candidate_id)
                .map_err(|e| e.to_string())?;
            let (mut selection, promoted) = store
                .lock_pick(&slot_id, &resolved_cid)
                .map_err(|e| e.to_string())?;
            if let Some(raw_crop) = crop {
                let rect = parse_crop_arg(&raw_crop)?;
                selection = store
                    .set_slot_crop(&slot_id, Some(rect), false)
                    .map_err(|e| e.to_string())?;
            }
            let worker_started = if promoted > 0 && !store.is_paused().map_err(|e| e.to_string())? {
                ensure_worker_spawned(&dir).map_err(|e| e.to_string())?
            } else {
                false
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "selection": selection,
                    "promoted_waiting_jobs": promoted,
                    "worker_started": worker_started,
                }))
                .unwrap_or_default()
            );
            Ok(())
        }
        Command::Unlock { dir, slot_id } => {
            let mut store = AtelierStore::open(&dir).map_err(|e| e.to_string())?;
            let selection = store.unlock_slot(&slot_id).map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({ "selection": selection }))
                    .unwrap_or_default()
            );
            Ok(())
        }
        Command::Ingest {
            dir,
            slot_id,
            image_path,
            parent,
            ref_slot,
            instruction,
            backend,
            no_match_canvas,
            feather,
            feather_ratio,
            stage,
            allow_multi_hop,
        } => {
            let feather_region = feather.as_deref().map(parse_crop_arg).transpose()?;
            let item = IngestItem {
                slot_id,
                image_path: image_path.to_string_lossy().to_string(),
                parent_candidate_id: parent,
                ref_slot_id: ref_slot,
                instruction,
                backend: Some(backend),
                match_anchor_canvas: Some(!no_match_canvas),
                feather_region,
                feather_ratio,
                auto_stage: Some(stage),
                allow_multi_hop: Some(allow_multi_hop),
            };
            let (mut report, should_start) =
                ingest_candidates(&dir, &[item]).map_err(|e| e.to_string())?;
            if should_start {
                report.worker_started = ensure_worker_spawned(&dir).map_err(|e| e.to_string())?;
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
            Ok(())
        }
    }
}

fn parse_crop_arg(raw: &str) -> Result<CropRect, String> {
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return Err(format!(
            "invalid --crop '{raw}' (expected 'x,y,w,h' normalized in 0..1)"
        ));
    }
    let vals: Vec<f64> = parts
        .iter()
        .map(|p| {
            p.parse::<f64>()
                .map_err(|e| format!("invalid crop number '{p}': {e}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let rect = CropRect {
        x: vals[0],
        y: vals[1],
        w: vals[2],
        h: vals[3],
    };
    rect.validate().map_err(|e| e.to_string())?;
    Ok(rect)
}
