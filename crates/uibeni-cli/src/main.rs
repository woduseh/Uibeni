mod mcp;

use clap::{Parser, Subcommand};
use std::{
    io::{self, Read},
    path::PathBuf,
    process::ExitCode,
};
use uibeni_core::{
    config::{clear_novelai_token, resolve_novelai_token, set_novelai_token, RuntimeConfig},
    init_workspace,
    service::{handle_plan, PlanRequest},
    store::AtelierStore,
    worker::{run_worker_until_idle, WorkerOptions},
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
        slot_id: String,
        candidate_id: String,
    },
    Unlock {
        dir: PathBuf,
        slot_id: String,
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
        Command::Init { dir, name } => {
            let manifest_path = init_workspace(&dir, &name).map_err(|e| e.to_string())?;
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
            slot_id,
            candidate_id,
        } => {
            let mut store = AtelierStore::open(&dir).map_err(|e| e.to_string())?;
            let (selection, promoted) = store
                .lock_pick(&slot_id, &candidate_id)
                .map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "selection": selection,
                    "promoted_waiting_jobs": promoted,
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
    }
}
