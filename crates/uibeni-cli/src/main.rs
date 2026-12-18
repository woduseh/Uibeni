#![recursion_limit = "256"]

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
    export::{export_workspace, ExportOptions},
    ingest::{ingest_candidates, IngestItem},
    init_workspace_from_image, init_workspace_with_options,
    meta::inspect_image_metadata_path,
    service::{
        gc_workspace, handle_explain_plan, handle_plan, resolve_candidate_id_or_badge,
        review_summary, CompiledSlotSpec, ExplainPlanRequest, PlanRequest, ReviewRequest,
        WorkerLauncher,
    },
    store::{AtelierStore, CropRect},
    worker::{ensure_worker_spawned, read_live_progress, run_worker_until_idle, WorkerOptions},
    InitPreset,
};

#[derive(Parser)]
#[command(
    name = "uibeni",
    version,
    about = "Uibeni chatbot asset atelier CLI & MCP"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 새 평문 에셋 공방 폴더(uibeni.yaml, profiles/, workflows/, refs/)를 초기화합니다.
    Init {
        /// 생성할 공방 폴더 경로
        dir: PathBuf,
        /// 공방 이름
        #[arg(long, default_value = "uibeni-atelier")]
        name: String,
        /// 배포 대상 uifumi 봇 폴더 경로
        #[arg(long)]
        target: Option<String>,
        /// 시작 프리셋 (기본 nai-v5 [0 Anlas] | nai-v5-spicy | comfy-anima-ilxl | hybrid | nai-v45)
        #[arg(long)]
        preset: Option<String>,
        /// 기존 NovelAI/PNG 레퍼런스 이미지에서 화풍·파라미터를 역추출해 공방을 부트스트랩
        #[arg(long)]
        from_image: Option<PathBuf>,
    },
    /// 이미지의 PNG 청크·EXIF·NovelAI stealth_pngcomp 메타데이터를 역추출합니다.
    InspectMeta {
        /// 검사할 이미지 파일 경로 (PNG / WebP / JPEG)
        image_path: PathBuf,
        /// JSON 형식으로 출력
        #[arg(long)]
        json: bool,
    },
    /// 매니페스트 검증, 슬롯 전개, @winner DAG, 예상 Anlas를 확인합니다.
    Plan {
        /// 에셋 공방 폴더 경로
        dir: PathBuf,
        /// 선택적 렌더 프로필 상대 경로 오버라이드
        #[arg(long)]
        profile: Option<String>,
        /// 선택적 슬롯 ID 부분 문자열 필터
        #[arg(long)]
        filter: Option<String>,
        /// 특정 슬롯 ID만 선택 확인 (반복 지정 가능)
        #[arg(long = "slot")]
        slot_ids: Vec<String>,
        /// 정적 @image 파일과 ComfyUI 노드·모델 실존 여부를 사전 점검
        #[arg(long)]
        preflight: bool,
        /// 각 슬롯의 최종 컴파일된 프롬프트·바인딩·태그 린트 경고를 드라이런 출력
        #[arg(long)]
        explain: bool,
        /// JSON 형식으로 출력
        #[arg(long)]
        json: bool,
    },
    /// 공방의 큐·워커 상태와 슬롯별 선별·후보·최근 오류 현황을 읽기 전용으로 확인합니다.
    Status {
        /// 에셋 공방 폴더 경로
        dir: PathBuf,
        /// 선택적 슬롯 ID 부분 문자열 필터
        #[arg(long)]
        filter: Option<String>,
        /// 특정 슬롯 ID만 선택 조회 (반복 지정 가능)
        #[arg(long = "slot")]
        slot_ids: Vec<String>,
        /// 폐기된 후보도 요약에 포함
        #[arg(long)]
        include_rejected: bool,
        /// JSON 요약에서 원본 경로와 상세 후보 배열 생략
        #[arg(long)]
        compact: bool,
        /// JSON 형식으로 출력
        #[arg(long)]
        json: bool,
    },
    /// 원본·선정·배포 기록과 실제 파일을 변경 없이 대조합니다.
    Doctor {
        dir: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// stdio JSON-RPC MCP 서버를 실행합니다.
    Mcp,
    /// MCP 도구를 CLI에서 직접 1회 호출합니다.
    Call {
        /// 호출할 도구 이름 (uibeni_env | uibeni_plan | uibeni_batch | uibeni_review | uibeni_export | danbooru_tag)
        tool: String,
        /// JSON 인자 문자열 ('-' 지정 시 stdin에서 읽기)
        #[arg(long, visible_alias = "json")]
        args: Option<String>,
        /// JSON 인자 파일 경로
        #[arg(long)]
        args_file: Option<PathBuf>,
    },
    /// 잠긴(locked) 에셋과 우이모리 외형 프로필(illustration-profiles.json; cast.yaml·work.yaml·visuals.yaml·assets.yaml 제외)을 배포하거나 Uimori v0.63 /api/uploads로 스테이징합니다.
    Export {
        /// 에셋 공방 폴더 경로
        dir: PathBuf,
        /// 배포 대상 폴더 경로 오버라이드 (uibeni.yaml target 미설정 시에도 사용 가능)
        #[arg(long)]
        target: Option<String>,
        /// 가승인(staged) 슬롯도 함께 배포
        #[arg(long)]
        include_staged: bool,
        /// 파일 쓰기·원격 업로드 없이 배포 리포트만 확인
        #[arg(long)]
        dry_run: bool,
        /// 전체 재인코딩 (기본적으로 외부에서 수정한 파일은 보호)
        #[arg(long)]
        force: bool,
        /// 외부에서 수정되었거나 레저에 없는 기존 파일도 명시적으로 덮어씀
        #[arg(long)]
        overwrite_external: bool,
        /// 매니페스트에서 제거된 과거 배포 에셋 정리
        #[arg(long)]
        prune_orphans: bool,
        /// 공방 루트 uibeni.lock.yaml 자동 기록 생략
        #[arg(long)]
        no_lockfile: bool,
        /// 인코딩된 에셋을 Uimori v0.63 POST /api/uploads로 직접 스테이징해 uploadId 반환
        #[arg(long)]
        stage_uimori_uploads: bool,
        /// stage-uimori-uploads 전용 Uimori 서버 URL 오버라이드
        #[arg(long)]
        uimori_url: Option<String>,
        /// stage-uimori-uploads 전용 액세스 토큰 환경변수명 (기본 UIMORI_ACCESS_TOKEN)
        #[arg(long)]
        uimori_token_env: Option<String>,
        /// 각 배포 항목에 data:<mime>;base64,... 문자열 포함
        #[arg(long)]
        include_base64: bool,
        /// 특정 슬롯 ID만 선택 배포 (반복 지정 가능)
        #[arg(long = "slot")]
        slot_ids: Vec<String>,
    },
    /// 단일 Lease 워커로 대기 중인 배치 큐를 끝까지 처리한 뒤 종료합니다.
    Worker {
        /// 에셋 공방 폴더 경로
        #[arg(long)]
        workspace: PathBuf,
    },
    /// NovelAI 인증 토큰을 Windows 자격 증명 관리자(WinCred)로 관리합니다.
    Auth {
        #[command(subcommand)]
        action: AuthCommand,
    },
    /// 사용자 최종 잠금(locked)을 확정합니다(단건 또는 --all-staged 일괄 잠금).
    Lock {
        /// 에셋 공방 폴더 경로
        dir: PathBuf,
        /// 가승인(staged) 상태인 모든 슬롯을 일괄 잠금
        #[arg(long)]
        all_staged: bool,
        /// 단건 잠금 대상 슬롯 ID
        slot_id: Option<String>,
        /// 후보 ID 또는 컨택트 시트 배지(#1, #2...)
        candidate_id: Option<String>,
        /// 정규화 프레이밍 크롭('x,y,w,h', 0..1)
        #[arg(long)]
        crop: Option<String>,
    },
    /// 잠긴(locked) 슬롯을 가승인(staged) 상태로 되돌립니다.
    Unlock {
        /// 에셋 공방 폴더 경로
        dir: PathBuf,
        /// 잠긴(locked) 모든 슬롯을 일괄 해제
        #[arg(long)]
        all_locked: bool,
        /// 잠금 해제할 슬롯 ID
        slot_id: Option<String>,
    },
    /// 외부 편집 이미지를 공방 후보로 편입합니다(비율 맞춤·선택적 부분 합성 지원).
    Ingest {
        /// 에셋 공방 폴더 경로
        dir: PathBuf,
        /// 편입할 대상 슬롯 ID
        slot_id: String,
        /// 편입할 외부 이미지 경로
        image_path: PathBuf,
        /// 원본 부모 후보 ID 또는 #배지 (계보 추적용)
        #[arg(long)]
        parent: Option<String>,
        /// 캔버스·부분 합성 기준 앵커 슬롯 ID 오버라이드
        #[arg(long)]
        ref_slot: Option<String>,
        /// 편집 의도 메모 (메타데이터 기록용)
        #[arg(long)]
        instruction: Option<String>,
        /// 후보 출처 라벨
        #[arg(long, default_value = "nanobanana")]
        backend: String,
        /// 기준 앵커 해상도 자동 맞춤을 끔
        #[arg(long)]
        no_match_canvas: bool,
        /// 부분 합성 정규화 영역('x,y,w,h', 0..1; 영역 외부는 원본 픽셀 유지)
        #[arg(long)]
        feather: Option<String>,
        /// 부분 합성 경계 블렌딩 비율 (기본 0.12, 범위 0.02..0.45)
        #[arg(long)]
        feather_ratio: Option<f32>,
        /// 편입 직후 가승인(staged) 적용
        #[arg(long)]
        stage: bool,
        /// 편입 직후 최종 잠금(locked) 적용
        #[arg(long)]
        lock: bool,
        /// 이미 편집된 후보(hop>=1)의 재편입 허용 (기본 활성화, 하위 호환용 플래그)
        #[arg(long)]
        allow_multi_hop: bool,
        /// 이미 편집된 후보(hop>=1)의 다단계 재편입 차단
        #[arg(long)]
        no_multi_hop: bool,
    },
    /// 폐기된 후보 이미지, 고아 썸네일, 임시 컨택트 시트를 정리합니다.
    Gc {
        /// 에셋 공방 폴더 경로
        dir: PathBuf,
        /// 실제 삭제 없이 정리 대상과 절감 용량만 확인
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum AuthCommand {
    /// NovelAI 토큰 설정 여부와 출처(env/wincred)를 확인합니다.
    Status,
    /// stdin으로 전달받은 NovelAI Persistent 토큰을 WinCred에 저장합니다.
    SetNovelaiToken {
        /// 셸 히스토리 노출 방지를 위해 stdin으로 토큰 입력 받기
        #[arg(long)]
        stdin: bool,
    },
    /// WinCred에 저장된 NovelAI 토큰을 삭제합니다.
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
            from_image,
        } => {
            if let Some(image_path) = from_image {
                let parsed_preset = preset
                    .as_deref()
                    .map(InitPreset::parse)
                    .transpose()
                    .map_err(|e| e.to_string())?;
                let report = init_workspace_from_image(
                    &dir,
                    &name,
                    target.as_deref(),
                    parsed_preset,
                    &image_path,
                )
                .map_err(|e| e.to_string())?;
                println!(
                    "initialized uibeni atelier: {}",
                    report.manifest_path.display()
                );
                println!(
                    "  copied reference: {} | profile: {} | metadata source: {} | artists: {}",
                    report.copied_ref_rel_path,
                    report.imported_profile_rel_path,
                    report.metadata.source_kind,
                    report.metadata.artist_tags.len()
                );
            } else {
                let parsed_preset = InitPreset::parse(preset.as_deref().unwrap_or("nai-v5"))
                    .map_err(|e| e.to_string())?;
                let manifest_path =
                    init_workspace_with_options(&dir, &name, target.as_deref(), parsed_preset)
                        .map_err(|e| e.to_string())?;
                println!("initialized uibeni atelier: {}", manifest_path.display());
            }
            Ok(())
        }
        Command::InspectMeta { image_path, json } => {
            let report = inspect_image_metadata_path(&image_path).map_err(|e| e.to_string())?;
            if json {
                let text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
                println!("{text}");
            } else {
                println!(
                    "Format: {} ({}x{}) | Source: {} | Generator: {}",
                    report.format,
                    report.width.map_or_else(|| "?".into(), |v| v.to_string()),
                    report.height.map_or_else(|| "?".into(), |v| v.to_string()),
                    report.source_kind,
                    report.generator.as_deref().unwrap_or("unknown")
                );
                if let Some(ref model) = report.inferred_model {
                    println!(
                        "Model: {model} (source: {})",
                        report.model_source.as_deref().unwrap_or("-")
                    );
                } else if let Some(ref model_src) = report.model_source {
                    println!("Model: {model_src}");
                }
                if report.seed.is_some() || report.steps.is_some() || report.scale.is_some() {
                    println!(
                        "Params: seed={} steps={} scale={} cfg_rescale={} sampler={} schedule={} variety+={}",
                        report.seed.map_or_else(|| "-".into(), |v| v.to_string()),
                        report.steps.map_or_else(|| "-".into(), |v| v.to_string()),
                        report.scale.map_or_else(|| "-".into(), |v| format!("{v:.2}")),
                        report.cfg_rescale.map_or_else(|| "-".into(), |v| format!("{v:.2}")),
                        report.sampler.as_deref().unwrap_or("-"),
                        report.noise_schedule.as_deref().unwrap_or("-"),
                        report.variety_plus.map_or_else(|| "-".into(), |v| v.to_string()),
                    );
                }
                if !report.artist_tags.is_empty() {
                    println!("Artists: {}", report.artist_tags.join(", "));
                }
                if !report.style_tags.is_empty() {
                    println!("Style:   {}", report.style_tags.join(", "));
                }
                if let Some(ref prompt) = report.prompt {
                    println!("Prompt:  {prompt}");
                }
                for (idx, ch) in report.characters.iter().enumerate() {
                    println!("Char #{}: {}", idx + 1, ch.prompt);
                    if !ch.negative_prompt.is_empty() {
                        println!("  Neg:   {}", ch.negative_prompt);
                    }
                }
                if let Some(ref neg) = report.negative_prompt {
                    println!("Neg:     {neg}");
                }
            }
            Ok(())
        }
        Command::Plan {
            dir,
            profile,
            filter,
            slot_ids,
            preflight,
            explain,
            json,
        } => {
            if explain {
                let report = handle_explain_plan(&ExplainPlanRequest {
                    workspace_dir: dir.to_string_lossy().to_string(),
                    profile,
                    slot_ids: (!slot_ids.is_empty()).then_some(slot_ids),
                    slot_filter: filter,
                    lint_tags: true,
                })
                .map_err(|e| e.to_string())?;
                if json {
                    let text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
                    println!("{text}");
                } else {
                    println!(
                        "Atelier Explain: {} (slots: {}, est_anlas: {}, lint_warnings: {})",
                        report.workspace_name,
                        report.total_slots,
                        report.estimated_anlas_total,
                        report.lint_warning_count
                    );
                    for slot in &report.slots {
                        println!(
                            "  {} [{}] ({} Anlas) -> {}",
                            slot.slot_id,
                            slot.profile.as_deref().unwrap_or("-"),
                            slot.estimated_anlas,
                            slot.output_rel_path
                        );
                        match &slot.compiled {
                            Some(CompiledSlotSpec::Novelai {
                                effective_model,
                                base_caption,
                                negative_prompt,
                                characters,
                                ..
                            }) => {
                                println!("    [novelai:{effective_model}] + {base_caption}");
                                if !negative_prompt.is_empty() {
                                    println!("    - {negative_prompt}");
                                }
                                for (idx, ch) in characters.iter().enumerate() {
                                    println!("    char#{} + {}", idx + 1, ch.prompt);
                                    if !ch.negative_prompt.is_empty() {
                                        println!("    char#{} - {}", idx + 1, ch.negative_prompt);
                                    }
                                }
                            }
                            Some(CompiledSlotSpec::Comfyui {
                                workflow_rel_path,
                                bindings,
                                ..
                            }) => {
                                println!(
                                    "    [comfyui:{workflow_rel_path}] {} bindings",
                                    bindings.len()
                                );
                                for b in bindings {
                                    println!(
                                        "    {}.{} ({}) = {}",
                                        b.node_id, b.field, b.kind, b.value
                                    );
                                }
                            }
                            None => {}
                        }
                        for w in &slot.lint_warnings {
                            println!("    [LINT:{}] {}: {}", w.code, w.scope, w.message);
                        }
                    }
                }
                return Ok(());
            }

            let summary = handle_plan(&PlanRequest {
                workspace_dir: dir.to_string_lossy().to_string(),
                profile,
                slot_ids: (!slot_ids.is_empty()).then_some(slot_ids),
                slot_filter: filter,
                preflight,
                refresh_cache: preflight,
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
                    let badge = if slot.is_anchor {
                        "[ANCHOR]"
                    } else {
                        "        "
                    };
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
                if !summary.preflight_issues.is_empty() {
                    println!("Preflight issues ({}):", summary.preflight_issues.len());
                    for issue in &summary.preflight_issues {
                        println!(
                            "  [{}] {}: {} ({})",
                            issue.severity.to_uppercase(),
                            issue.code,
                            issue.message,
                            issue.target
                        );
                    }
                }
                if !summary.lint_warnings.is_empty() {
                    println!("Prompt lint warnings ({}):", summary.lint_warnings.len());
                    for warn in &summary.lint_warnings {
                        println!(
                            "  [{}] {}.{}: {}",
                            warn.code, warn.slot_id, warn.scope, warn.message
                        );
                    }
                }
            }
            Ok(())
        }
        Command::Doctor { dir, json } => {
            let report = uibeni_core::doctor::inspect_workspace(&dir).map_err(|e| e.to_string())?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
                );
            } else {
                println!("슬롯 {} · 후보 {} · 선정 {} · 배포 해시 확인 {} · 이전 출력 해시 미확인 {} · 대상 미확정 기록 {}",
                    report.slots,report.candidates,report.selections,report.verified_outputs,report.unverified_outputs,report.unscoped_ledger_entries);
                for warning in &report.warnings {
                    println!("주의 · {warning}");
                }
                for error in &report.errors {
                    println!("오류 · {error}");
                }
                for file in &report.unregistered_originals {
                    println!("미등록 원본 · .uibeni/{file} · 파일 확인 후 ingest로 편입하세요");
                }
            }
            if !report.errors.is_empty() || !report.unregistered_originals.is_empty() {
                return Err(format!(
                    "오류 {}건 · 미등록 원본 {}개",
                    report.errors.len(),
                    report.unregistered_originals.len()
                ));
            }
            Ok(())
        }
        Command::Status {
            dir,
            filter,
            slot_ids,
            include_rejected,
            compact,
            json,
        } => {
            let summary = review_summary(&ReviewRequest {
                workspace_dir: dir.to_string_lossy().to_string(),
                action: uibeni_core::service::ReviewAction::Summary,
                slot_ids: (!slot_ids.is_empty()).then_some(slot_ids),
                slot_filter: filter,
                include_rejected: Some(include_rejected),
                compact: Some(compact || !json),
                ..Default::default()
            })
            .map_err(|e| e.to_string())?;

            let (paused, lease) =
                match AtelierStore::open_read_only(&dir).map_err(|e| e.to_string())? {
                    Some(store) => (
                        store.is_paused().map_err(|e| e.to_string())?,
                        store.read_lease().map_err(|e| e.to_string())?,
                    ),
                    None => (false, None),
                };
            let live_progress = read_live_progress(&dir);

            let slots_arr = summary["slots"].as_array().cloned().unwrap_or_default();
            let mut empty_slots = 0usize;
            let mut staged_slots = 0usize;
            let mut locked_slots = 0usize;
            for s in &slots_arr {
                match s["selection"]["state"].as_str().unwrap_or("empty") {
                    "locked" => locked_slots += 1,
                    "staged" => staged_slots += 1,
                    _ => empty_slots += 1,
                }
            }

            let payload = serde_json::json!({
                "workspace_name": summary["workspace_name"],
                "paused": paused,
                "lease": lease,
                "live_progress": live_progress,
                "total_slots": slots_arr.len(),
                "locked_slots": locked_slots,
                "staged_slots": staged_slots,
                "empty_slots": empty_slots,
                "queue_counts": summary["queue_counts"],
                "slots": slots_arr,
            });

            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
                );
            } else {
                let name = payload["workspace_name"].as_str().unwrap_or("-");
                let qc = &payload["queue_counts"];
                let worker_label = if payload["lease"]["active"].as_bool().unwrap_or(false) {
                    format!(
                        "active (pid {})",
                        payload["lease"]["pid"].as_u64().unwrap_or(0)
                    )
                } else {
                    "idle".to_string()
                };
                println!(
                    "Atelier: {name} | slots={} (locked={locked_slots}, staged={staged_slots}, empty={empty_slots}) | worker={worker_label}{}",
                    slots_arr.len(),
                    if paused { " [PAUSED]" } else { "" }
                );
                println!(
                    "Queue: queued={} waiting={} submitting={} running={} completed={} failed={} uncertain={} cancelled={}",
                    qc["queued"].as_u64().unwrap_or(0),
                    qc["waiting_anchor"].as_u64().unwrap_or(0),
                    qc["submitting"].as_u64().unwrap_or(0),
                    qc["running"].as_u64().unwrap_or(0),
                    qc["completed"].as_u64().unwrap_or(0),
                    qc["failed"].as_u64().unwrap_or(0),
                    qc["uncertain"].as_u64().unwrap_or(0),
                    qc["cancelled"].as_u64().unwrap_or(0),
                );
                for s in &slots_arr {
                    let sid = s["slot_id"].as_str().unwrap_or("-");
                    let state = s["selection"]["state"].as_str().unwrap_or("empty");
                    let cid = s["selection"]["candidate_id"].as_str().unwrap_or("-");
                    let cands = s["candidate_count"].as_u64().unwrap_or(0);
                    let err_note = s["last_error"]["error_code"]
                        .as_str()
                        .map(|code| format!(" [ERR:{code}]"))
                        .unwrap_or_default();
                    let state_badge = match state {
                        "locked" => format!("LOCKED {cid}"),
                        "staged" => format!("STAGED {cid}"),
                        _ => "EMPTY".to_string(),
                    };
                    println!("  {sid:<32} [{state_badge:<22}] cands={cands}{err_note}");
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
            let result = mcp::dispatch_tool(&tool, args_val, None, &WorkerLauncher::SpawnDetached)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        Command::Export {
            dir,
            target,
            include_staged,
            dry_run,
            force,
            overwrite_external,
            prune_orphans,
            no_lockfile,
            stage_uimori_uploads,
            uimori_url,
            uimori_token_env,
            include_base64,
            slot_ids,
        } => {
            let report = export_workspace(
                &dir,
                &ExportOptions {
                    target_dir: target,
                    include_staged,
                    dry_run,
                    slot_ids: (!slot_ids.is_empty()).then_some(slot_ids),
                    force,
                    overwrite_external,
                    prune_orphans,
                    write_lockfile: !no_lockfile,
                    stage_uimori_uploads,
                    uimori_url,
                    uimori_token_env,
                    include_base64,
                },
            )
            .map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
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
            let slot_id =
                slot_id.ok_or_else(|| "missing <SLOT_ID> (or pass --all-staged)".to_string())?;
            let resolved_cid = if let Some(raw_cid) = candidate_id {
                resolve_candidate_id_or_badge(&store, &slot_id, &raw_cid)
                    .map_err(|e| e.to_string())?
            } else if let Some(cid) = store
                .get_selection(&slot_id)
                .map_err(|e| e.to_string())?
                .state
                .candidate_id()
                .map(str::to_owned)
            {
                cid
            } else {
                store
                    .list_candidates(&slot_id, false)
                    .map_err(|e| e.to_string())?
                    .last()
                    .map(|c| c.id.clone())
                    .ok_or_else(|| format!("slot '{slot_id}' has no active candidate to lock"))?
            };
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
        Command::Unlock {
            dir,
            all_locked,
            slot_id,
        } => {
            let mut store = AtelierStore::open(&dir).map_err(|e| e.to_string())?;
            if all_locked {
                let selections = store.unlock_all_locked(false).map_err(|e| e.to_string())?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "unlocked_count": selections.len(),
                        "selections": selections,
                    }))
                    .unwrap_or_default()
                );
                return Ok(());
            }
            let slot_id =
                slot_id.ok_or_else(|| "missing <SLOT_ID> (or pass --all-locked)".to_string())?;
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
            lock,
            allow_multi_hop,
            no_multi_hop,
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
                auto_stage: Some(stage || lock),
                auto_lock: Some(lock),
                allow_multi_hop: Some(allow_multi_hop || !no_multi_hop),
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
        Command::Gc { dir, dry_run } => {
            let report = gc_workspace(&dir, dry_run).map_err(|e| e.to_string())?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use uibeni_core::init_workspace;

    #[test]
    fn status_and_plan_explain_slot_flags_run_read_only() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "CliStatusSmoke").unwrap();
        let dir_str = dir.path().to_string_lossy().to_string();

        let status_cli = Cli::try_parse_from(["uibeni", "status", &dir_str, "--json"]).unwrap();
        run(status_cli).unwrap();
        assert!(
            !dir.path().join(".uibeni").exists(),
            "uibeni status must remain read-only on untouched ateliers"
        );

        let explain_cli = Cli::try_parse_from([
            "uibeni",
            "plan",
            &dir_str,
            "--explain",
            "--slot",
            "Char_Home_Default",
            "--json",
        ])
        .unwrap();
        run(explain_cli).unwrap();
        assert!(!dir.path().join(".uibeni").exists());
    }
}
