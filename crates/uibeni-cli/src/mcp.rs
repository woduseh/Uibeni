use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, BufRead, Write},
};
use uibeni_core::{
    cache::{AtelierCache, RuntimeConfigCache},
    config::RuntimeConfig,
    service::{
        commands::{dispatch_batch_lazy, dispatch_review_lazy},
        dispatch_env_command, dispatch_plan_command, handle_export, BatchCommand, EnvCommand,
        ExportRequest, PlanCommand, ReviewCommand, WorkerLauncher,
    },
};

const PROTOCOL_VERSION: &str = "2024-11-05";

const SERVER_INSTRUCTIONS: &str = "\
Uibeni는 RisuAI·Uimori 작품 에셋을 만드는 평문 공방입니다. uibeni_plan(init)으로 만들고 uibeni.yaml·profiles/*.yaml·workflows/*.json을 직접 편집할 수 있습니다. 예제 대신 필요한 슬롯만 만들려면 init에 slot_ids를 지정하세요.

uibeni_batch의 enqueue·refine은 dry_run=true로 실제 요청의 대상·입력·예상 비용을 쓰기 없이 확인할 수 있습니다. max_anlas·max_images는 지정할 때만 적용됩니다. uncertain은 자동 재전송하지 마세요.

uibeni_review의 contact_sheet·inspect는 기본 인라인 이미지입니다. 비교 후 배지에 대응하는 후보 ID를 decide의 picks·locks에 사용하세요. 큰 공방은 summary·contact_sheet의 limit으로 나눕니다. uibeni_export는 target 또는 targets에 배포하고 내부 role: reference는 제외합니다.";

pub fn run_stdio_server() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    run_stdio_loop(stdin.lock(), &mut out)
}

pub fn run_stdio_loop<R: BufRead, W: Write>(reader: R, out: &mut W) -> io::Result<()> {
    let mut rt_cache = RuntimeConfigCache::default();
    let mut atelier_cache = AtelierCache::default();
    for line in reader.lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(value) => value,
            Err(err) => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("parse error: {err}") }
                });
                writeln!(out, "{resp}")?;
                out.flush()?;
                continue;
            }
        };

        let Some(id) = req.get("id").cloned() else {
            continue;
        };
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        let response =
            handle_rpc_request_with_cache(id, method, &params, &mut rt_cache, &mut atelier_cache);
        writeln!(out, "{response}")?;
        out.flush()?;
    }
    Ok(())
}

#[allow(dead_code)]
pub fn handle_rpc_request(id: Value, method: &str, params: &Value) -> Value {
    let mut rt_cache = RuntimeConfigCache::default();
    let mut atelier_cache = AtelierCache::default();
    handle_rpc_request_with_cache(id, method, params, &mut rt_cache, &mut atelier_cache)
}

fn handle_rpc_request_with_cache(
    id: Value,
    method: &str,
    params: &Value,
    rt_cache: &mut RuntimeConfigCache,
    atelier_cache: &mut AtelierCache,
) -> Value {
    match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "uibeni",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": SERVER_INSTRUCTIONS
            }
        }),
        "ping" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": tool_definitions() }
        }),
        "tools/call" => handle_tool_call(id, params, rt_cache, atelier_cache),
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("method not found: {method}") }
        }),
    }
}

fn image_mime_for_path(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else {
        "image/png"
    }
}

fn handle_tool_call(
    id: Value,
    params: &Value,
    rt_cache: &mut RuntimeConfigCache,
    atelier_cache: &mut AtelierCache,
) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let action = args.get("action").and_then(Value::as_str);
    let compact = args.get("compact").and_then(Value::as_bool) == Some(true);
    let want_inline_image = name == "uibeni_review"
        && match action {
            Some("contact_sheet" | "inspect") => args
                .get("inline_image")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            _ => false,
        };

    let result = dispatch_tool_with_cache(
        name,
        args,
        None,
        Some(rt_cache),
        Some(atelier_cache),
        &WorkerLauncher::SpawnDetached,
    );
    match result {
        Ok(payload) => {
            let mut content = vec![json!({
                "type": "text",
                "text": if compact { payload.to_string() } else { serde_json::to_string_pretty(&payload).unwrap_or_default() }
            })];
            if want_inline_image {
                let mut paths = Vec::new();
                if let Some(p) = payload.get("output_path").and_then(Value::as_str) {
                    paths.push(p.to_string());
                } else if let Some(p) = payload.get("sheet_path").and_then(Value::as_str) {
                    paths.push(p.to_string());
                } else if let Some(sheets) = payload.get("sheets").and_then(Value::as_array) {
                    for s in sheets {
                        if let Some(p) = s.get("sheet_path").and_then(Value::as_str) {
                            paths.push(p.to_string());
                        }
                    }
                } else if let Some(items) = payload.get("items").and_then(Value::as_array) {
                    for item in items {
                        if let Some(p) = item.get("file_path").and_then(Value::as_str) {
                            paths.push(p.to_string());
                        }
                    }
                }
                for path in paths {
                    // A partial list would silently pair later images with the
                    // wrong candidate IDs. Metadata remains available separately.
                    let bytes = match fs::read(&path) {
                        Ok(bytes) if !bytes.is_empty() => bytes,
                        result => {
                            let reason = result
                                .err()
                                .map(|e| e.to_string())
                                .unwrap_or_else(|| "empty file".into());
                            return tool_error(id, format!(
                                "cannot read inline image '{path}': {reason}. Use inline_image=false to inspect metadata."
                            ));
                        }
                    };
                    content.push(json!({
                        "type": "image",
                        "data": B64.encode(bytes),
                        "mimeType": image_mime_for_path(&path)
                    }));
                }
            }
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": content,
                    "isError": false
                }
            })
        }
        Err(message) => tool_error(id, message),
    }
}

fn tool_error(id: Value, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": message }],
            "isError": true
        }
    })
}

pub fn dispatch_tool(
    name: &str,
    args: Value,
    runtime_override: Option<&RuntimeConfig>,
    launcher: &WorkerLauncher,
) -> Result<Value, String> {
    dispatch_tool_with_cache(name, args, runtime_override, None, None, launcher)
}

fn dispatch_tool_with_cache(
    name: &str,
    mut args: Value,
    runtime_override: Option<&RuntimeConfig>,
    mut rt_cache: Option<&mut RuntimeConfigCache>,
    atelier_cache: Option<&mut AtelierCache>,
    launcher: &WorkerLauncher,
) -> Result<Value, String> {
    // Optional scope and budget fields can affect the entire atelier when
    // omitted. A null from a previous response (e.g. a no-op's batch_id)
    // must not silently turn into an unscoped write.
    if matches!(
        (name, args["action"].as_str()),
        (
            "uibeni_batch",
            Some("enqueue" | "refine" | "cancel" | "recover")
        ) | ("uibeni_review", Some("reroll" | "decide" | "gc"))
            | ("uibeni_plan", Some("init"))
            | ("uibeni_export", _)
    ) {
        for key in [
            "slot_id",
            "slot_ids",
            "batch_id",
            "dry_run",
            "max_anlas",
            "max_images",
            "samples_per_slot",
            "target",
            "target_dir",
        ] {
            if args.get(key).is_some_and(Value::is_null) {
                return Err(format!(
                    "'{key}' cannot be null. Give a value or omit it to use the default"
                ));
            }
        }
    }
    let mut load_runtime = || {
        if let Some(rt) = runtime_override {
            Ok(rt.clone())
        } else if let Some(cache) = rt_cache.as_deref_mut() {
            cache.load()
        } else {
            RuntimeConfig::load()
        }
    };

    match name {
        "uibeni_env" => {
            let cmd: EnvCommand = serde_json::from_value(args).map_err(|e| e.to_string())?;
            let runtime = load_runtime().map_err(|e| e.to_string())?;
            dispatch_env_command(cmd, &runtime).map_err(|e| e.to_string())
        }
        "uibeni_plan" => {
            if let Some(obj) = args.as_object_mut() {
                obj.entry("action".to_string())
                    .or_insert_with(|| Value::String("plan".to_string()));
            }
            let cmd: PlanCommand = serde_json::from_value(args).map_err(|e| e.to_string())?;
            let need_rt = matches!(
                cmd,
                PlanCommand::Plan {
                    preflight: true,
                    ..
                }
            );
            let cached_rt = if need_rt && runtime_override.is_none() {
                load_runtime().ok()
            } else {
                None
            };
            let rt_ref = runtime_override.or(cached_rt.as_ref());
            let mut local_cache;
            let cache_ref = match atelier_cache {
                Some(c) => c,
                None => {
                    local_cache = AtelierCache::default();
                    &mut local_cache
                }
            };
            dispatch_plan_command(cmd, rt_ref, cache_ref).map_err(|e| e.to_string())
        }
        "uibeni_batch" => {
            let cmd: BatchCommand = serde_json::from_value(args).map_err(|e| e.to_string())?;
            dispatch_batch_lazy(cmd, launcher, load_runtime).map_err(|e| e.to_string())
        }
        "uibeni_review" => {
            let cmd: ReviewCommand = serde_json::from_value(args).map_err(|e| e.to_string())?;
            dispatch_review_lazy(cmd, launcher, load_runtime).map_err(|e| e.to_string())
        }
        "uibeni_export" => {
            let req: ExportRequest = serde_json::from_value(args).map_err(|e| e.to_string())?;
            let report = handle_export(&req).map_err(|e| e.to_string())?;
            serde_json::to_value(report).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown tool: {name}")),
    }
}

fn crop_rect_schema(description: Option<&str>) -> Value {
    let mut obj = json!({
        "type": "object",
        "properties": {
            "x": { "type": "number" },
            "y": { "type": "number" },
            "w": { "type": "number" },
            "h": { "type": "number" }
        },
        "required": ["x", "y", "w", "h"],
        "additionalProperties": false
    });
    if let Some(desc) = description {
        obj["description"] = json!(desc);
    }
    obj
}

fn nullable_crop_rect_schema(description: Option<&str>) -> Value {
    let mut obj = json!({
        "type": ["object", "null"],
        "properties": {
            "x": { "type": "number" },
            "y": { "type": "number" },
            "w": { "type": "number" },
            "h": { "type": "number" }
        },
        "required": ["x", "y", "w", "h"],
        "additionalProperties": false
    });
    if let Some(desc) = description {
        obj["description"] = json!(desc);
    }
    obj
}

fn params_override_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            "scale": { "type": "number", "description": "NovelAI prompt guidance scale (0..30)" },
            "cfg": { "type": "number", "description": "ComfyUI KSampler CFG (0..30)" },
            "denoise": { "type": "number", "description": "ComfyUI KSampler denoise (0.01..1.0)" },
            "strength": { "type": "number", "description": "NovelAI img2img strength (0.01..0.99)" },
            "noise": { "type": "number", "description": "NovelAI img2img extra noise (0.0..0.99)" },
            "steps": { "type": "integer", "minimum": 1, "maximum": 150, "description": "NovelAI·ComfyUI 샘플링 스텝 수 오버라이드 (1..150)" },
            "cfg_rescale": { "type": "number", "description": "NovelAI CFG rescale (0.0..1.0)" },
            "sampler": { "type": "string", "description": "NovelAI sampler 또는 ComfyUI sampler_name 오버라이드" },
            "noise_schedule": { "type": "string", "description": "NovelAI noise_schedule 또는 ComfyUI scheduler 오버라이드" },
            "variety_plus": { "type": "boolean", "description": "NovelAI Variety+ (skip_cfg_above_sigma) 오버라이드" },
            "width": { "type": "integer", "minimum": 64, "maximum": 4096, "description": "출력 가로 해상도 오버라이드 (64..4096)" },
            "height": { "type": "integer", "minimum": 64, "maximum": 4096, "description": "출력 세로 해상도 오버라이드 (64..4096)" },
            "model": { "type": "string", "description": "NovelAI 모델 ID 오버라이드 (예: nai-diffusion-5-full, nai-diffusion-5-full-medium, nai-diffusion-5-curated)" },
            "effort": { "type": "string", "description": "NovelAI effort 오버라이드 (예: high, medium)" },
            "vars": {
                "type": "object",
                "additionalProperties": { "type": "string" },
                "description": "선택적 템플릿 변수 오버라이드 맵 (key -> 문자열)"
            },
            "bindings": {
                "type": "object",
                "description": "선택적 ComfyUI 노드 바인딩 오버라이드 맵"
            },
            "extra_params": {
                "type": "object",
                "description": "NovelAI parameters 페이로드에 직접 병합할 열린 키-값 패스스루 맵"
            }
        },
        "additionalProperties": false,
        "description": description
    })
}

pub fn describe(tool: Option<&str>, action: Option<&str>) -> Result<Value, String> {
    let Value::Array(mut tools) = tool_definitions() else {
        unreachable!()
    };
    let Some(name) = tool else {
        for def in &mut tools {
            let actions = def["inputSchema"]["properties"]["action"]["enum"].as_array();
            *def = json!({"name": def["name"], "actions": actions.map(Vec::as_slice).unwrap_or_default()});
        }
        return Ok(Value::Array(tools));
    };
    let mut def = tools
        .into_iter()
        .find(|v| v["name"] == name)
        .ok_or_else(|| {
            format!("unknown tool '{name}'. Run uibeni schema to list available tools")
        })?;
    let Some(action) = action else { return Ok(def) };
    let fields = match name {
        "uibeni_env" => EnvCommand::fields_for_action(action),
        "uibeni_plan" => PlanCommand::fields_for_action(action),
        "uibeni_batch" => BatchCommand::fields_for_action(action),
        "uibeni_review" => ReviewCommand::fields_for_action(action),
        _ => None,
    }
    .ok_or_else(|| format!("unsupported action '{action}' for {name}. Run uibeni schema {name}"))?;
    let schema = &mut def["inputSchema"];
    let props = schema["properties"]
        .as_object_mut()
        .expect("tool properties");
    props.retain(|key, _| fields.contains(&key.as_str()));
    props.insert("action".into(), json!({"type":"string","enum":[action]}));
    let required = schema["required"]
        .as_array_mut()
        .expect("required tool fields");
    if !required.iter().any(|key| key == "action") {
        required.push(json!("action"));
    }
    if matches!(action, "stage_pick" | "reject" | "unreject") {
        required.push(json!("slot_id"));
    }
    if action == "stage_pick" {
        required.push(json!("candidate_id"));
    }
    Ok(def)
}

pub fn tool_definitions() -> Value {
    Value::Array(vec![
        json!({
            "name": "uibeni_env",
            "description": "NovelAI 계정·잔여 Anlas·V5 게이지 및 ComfyUI 연결·설치 모델·LoRA·노드 스키마 상태를 확인합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["status", "inspect_comfyui"],
                        "description": "status: 연결·계정 상태 요약, inspect_comfyui: 설치 모델·LoRA·노드 스키마 조회"
                    },
                    "target": {
                        "type": "string",
                        "enum": ["all", "novelai", "comfyui"],
                        "description": "status 전용 대상 필터 (기본 all; novelai·comfyui 단독 지정 시 다른 백엔드 프로브를 생략)"
                    },
                    "comfyui_url": { "type": "string", "description": "선택적 ComfyUI URL 오버라이드" },
                    "node_classes": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "inspect_comfyui 시 상세 input/output 스키마를 조회할 ComfyUI 노드 클래스 목록"
                    }
                },
                "required": ["action"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "uibeni_plan",
            "description": "공방 초기화(init)·무결성 점검(doctor)·슬롯·DAG·예상 비용 점검(기본 plan)·프롬프트/바인딩 드라이런(explain)을 수행합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["plan", "explain", "init", "doctor"],
                        "description": "plan(기본): 슬롯·예상 비용 점검, explain: 최종 프롬프트·바인딩·린트 드라이런, init: 새 공방 초기화, doctor: 원본·선정·배포 해시 읽기 전용 점검"
                    },
                    "workspace_dir": { "type": "string", "description": "에셋 공방 폴더 절대 경로" },
                    "name": { "type": "string", "description": "action=init 전용: 공방 이름 (생략 시 폴더명 사용)" },
                    "target_dir": { "type": "string", "description": "init의 배포 대상 폴더. 상대 경로는 공방 기준" },
                    "assets_subdir": { "type": "string", "description": "init에서 일반 에셋을 쓸 대상 폴더 내 상대 경로. 기본 assets/other/image, 모듈은 assets, 우이모리 스테이징은 images 등으로 지정. 빈 문자열은 대상 폴더 바로 아래" },
                    "preset": { "type": "string", "description": "action=init 전용: 스타터 프리셋 (nai-v5[기본] | comfyui)" },
                    "profile": { "type": "string", "description": "선택적 렌더 프로필 상대 경로 오버라이드" },
                    "slot_id": { "type": "string", "description": "init에서는 예제 대신 만들 슬롯 ID, plan·explain에서는 점검할 슬롯 ID" },
                    "slot_ids": { "type": "array", "items": { "type": "string" }, "description": "init에서는 예제 매트릭스 대신 이 슬롯들만 생성. plan·explain에서는 이 슬롯들만 점검" },
                    "slot_filter": { "type": "string", "description": "선택적 슬롯 ID 부분 문자열 필터" },
                    "preflight": { "type": "boolean", "description": "action=plan 전용: true 시 정적 @image 파일, 바인딩 반영 후 ComfyUI 노드·모델 실존 여부, 프롬프트 린트를 사전 점검" },
                    "refresh_cache": { "type": "boolean", "description": "action=plan 전용: true 시 인메모리 공방 캐시를 비우고 매니페스트·프로필·ComfyUI 스키마를 다시 읽음" },
                    "lint_tags": { "type": "boolean", "description": "action=explain 전용: 태그 구두점 오타·가중치 블록 닫힘·긍정/부정 충돌 검사 실행 여부 (기본 true)" }
                },
                "required": ["workspace_dir"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "uibeni_batch",
            "description": "슬롯 생성(enqueue)·리파인(refine)·큐 제어·복구. 슬롯 생략 시 enqueue는 미선정, refine은 가승인만 대상입니다. 잠긴 슬롯을 직접 지정하면 가승인으로 전환하고 등록합니다. dry_run으로 먼저 확인할 수 있습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace_dir": { "type": "string", "description": "에셋 공방 폴더 절대 경로" },
                    "action": {
                        "type": "string",
                        "enum": ["enqueue", "refine", "status", "pause", "resume", "cancel", "recover"],
                        "description": "enqueue 생성 등록, refine 선택 후보 리파인, status 큐·진행률 조회, pause/resume 공방 전체 일시정지·재개, cancel 생성 취소, recover 불확실한 작업 회수·정리"
                    },
                    "profile": { "type": "string", "description": "선택적 렌더·리파인 프로필 상대 경로 오버라이드" },
                    "dry_run": { "type": "boolean", "description": "enqueue·refine에서 파일·큐 변경이나 생성 없이 대상, 오버라이드가 반영된 최종 입력, 앵커 대기, 잠금 전환, 장수와 예상 비용을 확인" },
                    "compact": { "type": "boolean", "description": "enqueue·refine·status에서 반복되는 작업 입력을 생략하고 ID·시드·진행·오류·결과를 유지. dry_run에서는 컴파일된 입력 본문 생략" },
                    "slot_id": { "type": "string", "description": "단일 대상 슬롯 ID (slot_ids와 병행 가능)" },
                    "slot_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "대상 슬롯 ID 목록 (생략 시 enqueue는 empty 슬롯 전체, refine은 staged 슬롯 전체를 대상하며 locked는 건너뜀)"
                    },
                    "status": {
                        "type": "string",
                        "enum": ["active", "queued", "waiting_anchor", "submitting", "running", "cancelling", "completed", "failed", "cancelled", "uncertain"],
                        "description": "action=status 전용: 반환할 작업 목록의 상태 필터 (active=대기·실행 중 전체)"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "action=status 전용: 최근 작업 최대 반환 개수 (컨텍스트 절감용; counts는 전체 기준 유지)"
                    },
                    "samples_per_slot": { "type": "integer", "minimum": 1, "description": "슬롯당 생성 샘플 수 (기본 1)" },
                    "max_anlas": { "type": "integer", "minimum": 0, "description": "선택적 최대 유료 Anlas 상한 가드 (지정 시 초과하면 차단, 생략 시 제한 없음)" },
                    "max_images": { "type": "integer", "minimum": 1, "description": "선택적 1회 호출 최대 이미지 수 가드 (지정 시 초과하면 차단, 생략 시 제한 없음)" },
                    "wait_ms": { "type": "integer", "minimum": 0, "maximum": 3600000, "description": "배치 완료를 동기 대기할 최대 밀리초 (최대 3,600,000ms=60분; 생략 시 백그라운드 워커가 비동기 처리)" },
                    "batch_id": { "type": "string", "description": "status·cancel·recover에서 특정 배치로 범위 제한. pause·resume은 항상 공방 전체에 적용되며 batch_id는 응답 집계에만 사용" },
                    "acknowledge_discard": { "type": "boolean", "description": "recover 전용: 회수할 수 없는 uncertain 작업을 자동 재제출 없이 실패로 정리" },
                    "stage": { "type": "string", "description": "생성 단계 라벨 (예: draft, refine, final)" },
                    "seed": { "type": "integer", "minimum": 0, "description": "선택적 공통 고정 시드 (우선순위: slot_seeds[slot_id] > seed > 매니페스트 slot.seed > 랜덤; 샘플마다 +1씩 증가)" },
                    "slot_seeds": {
                        "type": "object",
                        "additionalProperties": { "type": "integer", "minimum": 0 },
                        "description": "슬롯별 고정 시드 맵 (slot_id -> seed; seed·매니페스트 시드보다 최우선)"
                    },
                    "params_override": params_override_schema("선택적 샘플링·모델·해상도·extra_params 오버라이드"),
                    "vars_override": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "파일 수정 없이 슬롯 템플릿 변수({{var}})를 일회성으로 덮어쓰는 맵"
                    },
                    "bindings_override": {
                        "type": "object",
                        "description": "파일 수정 없이 ComfyUI 노드 바인딩을 일회성으로 덮어쓰는 맵 (null 지정 시 해당 바인딩 제거)"
                    },
                    "auto_stage": {
                        "type": "boolean",
                        "description": "enqueue·refine 전용: 완료 시 첫 후보를 자동 가승인(staged)하여 후속 @winner 슬롯을 즉시 승격 (기존 크롭 보존)"
                    },
                    "auto_lock": {
                        "type": "boolean",
                        "description": "enqueue·refine 전용: 완료 시 첫 후보를 자동 최종 잠금(locked) 확정 (기존 크롭 보존)"
                    }
                },
                "required": ["workspace_dir", "action"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "uibeni_review",
            "description": "후보 조회(summary), 원본 직접 확인(inspect, 기본 인라인 이미지), 비교 시트(contact_sheet, 기본 인라인 이미지), 일괄 판정·잠금·해제·선택취소·크롭 설정/해제·폐기·리롤(decide/lock/unlock/unstage/stage_pick/reject/unreject/reroll), 외부 편집 브리지(prepare_edit/ingest), 임시 파일 정리(gc)를 수행합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace_dir": { "type": "string", "description": "에셋 공방 폴더 절대 경로" },
                    "action": {
                        "type": "string",
                        "enum": ["summary", "inspect", "contact_sheet", "stage_pick", "lock", "unlock", "unstage", "reject", "unreject", "reroll", "decide", "prepare_edit", "ingest", "gc"],
                        "description": "summary: 후보 현황, inspect: 선택한 후보 원본 메타·인라인 이미지 직접 확인, contact_sheet: 비교 시트·인라인 이미지 반환, decide: 일괄 가승인·잠금·해제·선택취소·크롭·폐기·리롤, lock/unlock/unstage: 확정·해제·미선정 초기화, prepare_edit/ingest: 외부 편집 브리지, gc: 폐기본·고아 썸네일·임시 시트 정리"
                    },
                    "slot_id": { "type": "string", "description": "단일 슬롯 ID (contact_sheet에서 생략 시 다중 슬롯 메가 시트 모드)" },
                    "slot_ids": { "type": "array", "items": { "type": "string" }, "description": "summary·inspect·contact_sheet·lock·unlock·unstage·reroll·prepare_edit 대상 슬롯 목록" },
                    "slot_filter": { "type": "string", "description": "summary·contact_sheet 대상 슬롯 부분 문자열 필터" },
                    "max_slots_per_sheet": { "type": "integer", "minimum": 1, "maximum": 64, "description": "메가 시트 1장당 최대 슬롯 행 수 (기본 8, 최대 64; WebP 높이 한계 내에서 자동 분할)" },
                    "candidate_id": { "type": "string", "description": "후보 ID 또는 활성 배지(#1, #2…). lock·inspect 생략 시 현재 선정본 또는 최신 후보. inspect·unreject에서 폐기 배지 X1 지원. 여러 작업자가 검수할 때는 후보 ID 권장" },
                    "candidate_ids": { "type": "array", "items": { "type": "string" }, "description": "reject·unreject 전용: 폐기하거나 복원할 후보 ID 또는 배지 목록" },
                    "all_staged": { "type": "boolean", "description": "lock·unstage 전용: true 시 현재 가승인(staged)된 모든 슬롯에 일괄 적용" },
                    "require_staged": { "type": "boolean", "description": "lock에서 지정한 후보가 하나라도 가승인 상태와 다르면 전체 잠금 취소. 기존 선정본을 보호하려면 locks에 후보 ID를 지정하세요." },
                    "require_unlocked": { "type": "boolean", "description": "stage_pick·unstage에서 이미 잠긴 슬롯의 선정을 변경하지 않고 오류로 반환합니다." },
                    "all_locked": { "type": "boolean", "description": "unlock 전용: true 시 현재 잠긴(locked) 모든 슬롯을 일괄 가승인(staged)으로 해제" },
                    "dry_run": { "type": "boolean", "description": "gc 전용: true 시 삭제 없이 정리 대상과 절감 용량만 미리 확인" },
                    "compact": {"type":"boolean", "description":"summary에서 후보 배열과 경로 생략. inspect에서는 긴 레시피 생략"},
                    "changed_only": {"type":"boolean","description":"summary에서 마지막 배포 이후 입력이 바뀐 슬롯, 미배포 선정본 및 실제 앵커 변경만 조회"},
                    "affected_by": {"type":"string","description":"summary에서 지정한 앵커 슬롯에 직간접으로 의존하는 슬롯만 조회"},
                    "offset":{"type":"integer","minimum":0,"description":"summary·contact_sheet에서 필터 적용 후 건너뛸 슬롯 수 (기본 0)"},
                    "limit":{"type":"integer","minimum":1,"description":"summary·contact_sheet 한 요청의 최대 슬롯 수. 다음 조회에는 next_offset 사용. 검수 중 대상을 고정하려면 slot_ids 지정"},
                    "include_rejected": { "type": "boolean", "description": "summary·contact_sheet에 폐기된 후보 포함 여부 (기본 false)" },
                    "samples_per_slot": { "type": "integer", "minimum": 1, "description": "reroll·decide(reroll_slots) 시 슬롯당 재생성 샘플 수 (기본 1)" },
                    "max_anlas": { "type": "integer", "minimum": 0, "description": "reroll·decide(reroll_slots) 시 선택적 최대 유료 Anlas 상한 가드" },
                    "max_images": { "type": "integer", "minimum": 1, "description": "reroll·decide(reroll_slots) 시 선택적 최대 이미지 수 상한 가드" },
                    "wait_ms": { "type": "integer", "minimum": 0, "maximum": 3600000, "description": "reroll·decide(reroll_slots) 완료를 동기 대기할 최대 밀리초 (최대 60분; 생략 시 비동기)" },
                    "profile": { "type": "string", "description": "reroll·decide(reroll_slots) 시 선택적 렌더 프로필 오버라이드" },
                    "picks": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "decide 전용: slot_id -> 후보 ID 또는 #배지 일괄 가승인(staged) 맵"
                    },
                    "locks": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "decide·lock 전용: slot_id -> 후보 ID/#배지(또는 빈 문자열/\"*\"로 현재 선택·최신 후보) 일괄 최종 잠금(locked) 맵"
                    },
                    "unlocks": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "decide 전용: 잠금(locked)을 가승인(staged)으로 해제할 슬롯 ID 목록"
                    },
                    "unstages": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "decide 전용: 선택(staged·locked)을 미선정(empty)으로 되돌릴 슬롯 ID 목록 (후보 파일은 유지)"
                    },
                    "crop": crop_rect_schema(Some("lock 전용: 대상 슬롯에 함께 적용할 정규화 크롭(0..1)")),
                    "clear_crop": { "type": "boolean", "description": "lock 전용: true 시 대상 슬롯의 기존 프레이밍 크롭을 해제" },
                    "crops": {
                        "type": "object",
                        "additionalProperties": nullable_crop_rect_schema(None),
                        "description": "decide·lock 전용: slot_id -> 정규화 크롭(0..1) 또는 null(크롭 해제) 맵"
                    },
                    "rejects": {
                        "type": "object",
                        "additionalProperties": { "type": "array", "items": { "type": "string" } },
                        "description": "decide 전용: slot_id -> 폐기할 후보 ID/#배지 배열 맵"
                    },
                    "reroll_slots": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "decide 전용: 일괄 리롤할 슬롯 ID 목록"
                    },
                    "stage_dir": {
                        "type": "string",
                        "description": "prepare_edit 전용: 기준 앵커·대상 후보 이미지를 복사해 둘 디렉터리 경로"
                    },
                    "image_path": {
                        "type": "string",
                        "description": "ingest 단건 전용: 편입할 외부 편집 이미지 절대 경로"
                    },
                    "parent_candidate_id": {
                        "type": "string",
                        "description": "ingest 전용: 원본 부모 후보 ID 또는 #배지 (계보·generation_hop 추적용)"
                    },
                    "ref_slot_id": {
                        "type": "string",
                        "description": "ingest 전용: 캔버스 크기 기준 앵커 슬롯 ID 오버라이드"
                    },
                    "instruction": {
                        "type": "string",
                        "description": "ingest 전용: 편집 의도 메모 (메타데이터 기록용)"
                    },
                    "backend": {
                        "type": "string",
                        "description": "ingest 전용: 후보 출처 라벨 (기본 nanobanana)"
                    },
                    "match_anchor_canvas": {
                        "type": "boolean",
                        "description": "ingest 전용: 기준 앵커·부모 해상도에 맞춰 자동 정렬(기본 true; false 지정 시 canvas_fit=none과 동일)"
                    },
                    "canvas_fit": {
                        "type": "string",
                        "enum": ["cover", "contain", "none", "stretch"],
                        "description": "ingest 전용: 기준 캔버스 비율 맞춤 정책 (기본 cover: 왜곡 없는 중앙 크롭+리사이즈, contain: 비율 유지 패딩, none: 원본 크기 유지, stretch: 강제 비율 변형)"
                    },
                    "auto_stage": {
                        "type": "boolean",
                        "description": "ingest·reroll·decide(reroll_slots): 완료/편입 직후 자동 가승인(staged) 적용 여부 (기본 false)"
                    },
                    "auto_lock": {
                        "type": "boolean",
                        "description": "ingest·reroll·decide(reroll_slots): 완료/편입 직후 자동 최종 잠금(locked) 적용 여부 (기본 false)"
                    },
                    "ingests": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "slot_id": { "type": "string", "description": "편입할 대상 슬롯 ID" },
                                "image_path": { "type": "string", "description": "편입할 외부 편집 이미지 절대 경로" },
                                "parent_candidate_id": { "type": "string", "description": "원본 부모 후보 ID 또는 #배지" },
                                "ref_slot_id": { "type": "string", "description": "캔버스 크기 기준 앵커 슬롯 ID 오버라이드" },
                                "instruction": { "type": "string", "description": "편집 의도 메모" },
                                "backend": { "type": "string", "description": "후보 출처 라벨 (기본 nanobanana)" },
                                "match_anchor_canvas": { "type": "boolean", "description": "기준 앵커·부모 해상도에 맞춰 자동 정렬(기본 true)" },
                                "canvas_fit": {
                                    "type": "string",
                                    "enum": ["cover", "contain", "none", "stretch"],
                                    "description": "기준 캔버스 맞춤 정책 (기본 cover)"
                                },
                                "auto_stage": { "type": "boolean", "description": "편입 직후 가승인(staged) 적용 여부 (기본 false)" },
                                "auto_lock": { "type": "boolean", "description": "편입 직후 최종 잠금(locked) 적용 여부 (기본 false)" }
                            },
                            "required": ["slot_id", "image_path"],
                            "additionalProperties": false
                        },
                        "description": "ingest 일괄 전용: 편입 항목 객체 배열"
                    },
                    "inline_image": {
                        "type": "boolean",
                        "description": "inspect·contact_sheet(기본 true): true 시 이미지를 MCP image 블록으로 즉시 반환 (false 지정 시 파일 경로만 반환)"
                    },
                    "seed": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "reroll·decide(reroll_slots) 시 선택적 공통 고정 시드"
                    },
                    "slot_seeds": {
                        "type": "object",
                        "additionalProperties": { "type": "integer", "minimum": 0 },
                        "description": "reroll·decide(reroll_slots) 시 슬롯별 고정 시드 맵 (slot_id -> seed; seed·매니페스트 시드보다 최우선)"
                    },
                    "params_override": params_override_schema("reroll·decide(reroll_slots) 시 선택적 샘플링·모델·해상도·extra_params 오버라이드"),
                    "vars_override": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "reroll·decide(reroll_slots) 시 슬롯 템플릿 변수({{var}}) 일회성 오버라이드 맵"
                    },
                    "bindings_override": {
                        "type": "object",
                        "description": "reroll·decide(reroll_slots) 시 ComfyUI 노드 바인딩 일회성 오버라이드 맵"
                    }
                },
                "required": ["workspace_dir", "action"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "uibeni_export",
            "description": "선정한 이미지를 크롭·리사이즈하고 메타데이터를 제거해 로컬 폴더(RisuAI .charx/.risum 공방, Uimori용 에셋 폴더 등)에 WebP·PNG·JPEG로 증분 배포합니다. 기본적으로 잠금본과 가승인을 포함하고 role: reference는 제외합니다. 실제 배포 시 items[].abs_path를 반환하며 dry_run에서는 생략합니다. Uimori resource_save의 asset_upload 또는 asset_upload_batch(최대 64개)에는 서버가 같은 경로에서 파일을 읽을 수 있을 때만 abs_path를 filePath로 넘기세요. 원격 서버가 읽을 수 없다면 uploadId 또는 base64를 사용하세요.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace_dir": { "type": "string", "description": "에셋 공방 폴더 절대 경로" },
                    "target_dir": { "type": "string", "description": "선택적 로컬 배포 대상 폴더 경로 오버라이드" },
                    "target": { "type": "string", "description": "멀티 타겟(targets:) 매니페스트에서 특정 타겟 이름만 선택 배포" },
                    "include_staged": { "type": "boolean", "description": "가승인(staged) 슬롯 함께 배포 여부 (기본 true: locked+staged 배포; false 지정 시 locked만 배포)" },
                    "changed_only": { "type": "boolean", "description": "items에서 변경 없는 파일을 제외해 새로 인계할 파일만 반환. 전체 배포와 집계는 그대로 유지" },
                    "dry_run": { "type": "boolean", "description": "true 시 파일 쓰기 없이 배포 대상과 인코딩 결과만 미리 확인" },
                    "slot_id": { "type": "string", "description": "단일 슬롯만 선택 배포할 때 지정" },
                    "slot_ids": { "type": "array", "items": { "type": "string" }, "description": "일부 슬롯만 선택 배포할 때 지정" },
                    "force": { "type": "boolean", "description": "true 시 증분 캐시를 무시하고 전체 재인코딩 (기본적으로 외부 수정 파일은 보호)" },
                    "overwrite_external": { "type": "boolean", "description": "true 시 외부에서 수정되었거나 레저에 없는 대상 파일도 명시적으로 덮어씀 (기본 false)" },
                    "prune_orphans": { "type": "boolean", "description": "true 시 매니페스트에서 제거된 이전 배포 고아 파일 정리" },
                    "write_lockfile": { "type": "boolean", "description": "공방 루트 uibeni.lock.yaml에 배포된 후보 시드·크롭·레시피 자동 기록 여부 (기본 true, dry_run=true 시 미기록)" }
                },
                "required": ["workspace_dir"],
                "additionalProperties": false
            }
        }),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tempfile::tempdir;
    use uibeni_core::init_workspace;

    #[test]
    fn stdio_mcp_handles_initialize_list_and_tools() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "McpSmoke").unwrap();

        let sample_img_path = dir.path().join("refs/sample.png");
        let tiny_png = [
            137u8, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 2, 0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 8, 215, 99, 248, 207,
            192, 0, 0, 3, 1, 1, 0, 24, 221, 141, 176, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ];
        fs::write(&sample_img_path, tiny_png).unwrap();

        let requests = [
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_plan",
                    "arguments": { "workspace_dir": dir.path().to_string_lossy() }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_export",
                    "arguments": { "workspace_dir": dir.path().to_string_lossy(), "dry_run": true }
                }
            }),
        ];

        let input = requests
            .iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let mut output = Vec::new();
        run_stdio_loop(Cursor::new(input.as_bytes()), &mut output).unwrap();

        let lines: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 4);

        let instructions = lines[0]["result"]["instructions"].as_str().unwrap_or("");
        assert!(instructions.contains("max_anlas"));
        assert!(instructions.contains("uibeni_review"));
        assert!(instructions.contains("targets"));
        assert!(
            instructions.len() <= 1200,
            "SERVER_INSTRUCTIONS grew to {} bytes (> 1200); keep per-tool parameter details in tool_definitions() rather than duplicating them in initialize instructions",
            instructions.len()
        );

        let tools = lines[1]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 5);
        let env_tool = tools
            .iter()
            .find(|t| t["name"] == json!("uibeni_env"))
            .unwrap();
        assert_eq!(
            env_tool["inputSchema"]["properties"]["target"]["enum"],
            json!(["all", "novelai", "comfyui"])
        );
        let batch_tool = tools
            .iter()
            .find(|t| t["name"] == json!("uibeni_batch"))
            .unwrap();
        assert!(batch_tool["inputSchema"]["properties"]["slot_seeds"].is_object());
        assert!(batch_tool["inputSchema"]["properties"]["vars_override"].is_object());
        let review_tool = tools
            .iter()
            .find(|t| t["name"] == json!("uibeni_review"))
            .unwrap();
        assert!(review_tool["inputSchema"]["properties"]["slot_seeds"].is_object());
        assert!(review_tool["inputSchema"]["properties"]["canvas_fit"].is_object());

        assert_eq!(lines[2]["result"]["isError"], json!(false));
        let plan_text = lines[2]["result"]["content"][0]["text"].as_str().unwrap();
        let plan_val: Value = serde_json::from_str(plan_text).unwrap();
        assert_eq!(plan_val["total_slots"], json!(7));
        assert_eq!(plan_val["estimated_anlas_total"], json!(0));

        assert_eq!(lines[3]["result"]["isError"], json!(false));

        let extra_reqs = [
            json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_plan",
                    "arguments": {
                        "action": "explain",
                        "workspace_dir": dir.path().to_string_lossy(),
                        "slot_ids": ["Char_Home_Default"]
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_batch",
                    "arguments": {
                        "workspace_dir": dir.path().to_string_lossy(),
                        "action": "enqueue",
                        "bogus_field": "Char_Home_Default"
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_review",
                    "arguments": {
                        "workspace_dir": dir.path().to_string_lossy(),
                        "action": "summary",
                        "picks": { "Char_Home_Default": "#1" }
                    }
                }
            }),
        ];
        let extra_in = extra_reqs
            .iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let mut extra_out = Vec::new();
        run_stdio_loop(Cursor::new(extra_in.as_bytes()), &mut extra_out).unwrap();
        let extra_lines: Vec<Value> = String::from_utf8(extra_out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(extra_lines.len(), 3);

        assert_eq!(extra_lines[0]["result"]["isError"], json!(false));
        let explain_val: Value = serde_json::from_str(
            extra_lines[0]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(explain_val["total_slots"], json!(1));
        assert_eq!(explain_val["lint_warning_count"], json!(0));
        assert_eq!(
            explain_val["slots"][0]["compiled"]["backend"],
            json!("novelai")
        );

        assert_eq!(extra_lines[1]["result"]["isError"], json!(true));
        assert!(extra_lines[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown field"));

        assert_eq!(extra_lines[2]["result"]["isError"], json!(true));
        assert!(extra_lines[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown field"));

        // Verify trust-first MCP ergonomics:
        // 1) 3-page mega contact sheet returns all 3 inline WebP images (no 2-page truncation)
        // 2) uibeni_export exports staged slots by default (include_staged omitted -> true) + target_dir override
        // 3) uibeni_review lock/unlock roundtrip over MCP
        let out_target = tempdir().unwrap();
        let trust_reqs = [
            json!({
                "jsonrpc": "2.0",
                "id": 20,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_review",
                    "arguments": {
                        "workspace_dir": dir.path().to_string_lossy(),
                        "action": "ingest",
                        "ingests": [
                            { "slot_id": "Char_Home_Default", "image_path": sample_img_path.to_string_lossy(), "auto_stage": true },
                            { "slot_id": "Char_Home_Smile", "image_path": sample_img_path.to_string_lossy(), "auto_stage": true },
                            { "slot_id": "Char_School_Default", "image_path": sample_img_path.to_string_lossy(), "auto_stage": true }
                        ]
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 21,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_review",
                    "arguments": {
                        "workspace_dir": dir.path().to_string_lossy(),
                        "action": "contact_sheet",
                        "slot_ids": ["Char_Home_Default", "Char_Home_Smile", "Char_School_Default"],
                        "max_slots_per_sheet": 1
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 22,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_export",
                    "arguments": {
                        "workspace_dir": dir.path().to_string_lossy(),
                        "target_dir": out_target.path().to_string_lossy()
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 23,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_review",
                    "arguments": {
                        "workspace_dir": dir.path().to_string_lossy(),
                        "action": "lock",
                        "all_staged": true
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 24,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_review",
                    "arguments": {
                        "workspace_dir": dir.path().to_string_lossy(),
                        "action": "unlock",
                        "all_locked": true
                    }
                }
            }),
        ];
        let trust_in = trust_reqs
            .iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let mut trust_out = Vec::new();
        run_stdio_loop(Cursor::new(trust_in.as_bytes()), &mut trust_out).unwrap();
        let trust_lines: Vec<Value> = String::from_utf8(trust_out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(trust_lines.len(), 5);
        for line in &trust_lines {
            assert_eq!(
                line["result"]["isError"],
                json!(false),
                "unexpected MCP error: {line}"
            );
        }
        // 1 text block + 3 inline mega sheet WebP images
        let sheet_content = trust_lines[1]["result"]["content"].as_array().unwrap();
        assert_eq!(sheet_content.len(), 4);
        assert_eq!(sheet_content[3]["type"], json!("image"));
        assert_eq!(sheet_content[3]["mimeType"], json!("image/webp"));

        // Staged slots exported by default without passing include_staged: true
        let export_payload: Value = serde_json::from_str(
            trust_lines[2]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(export_payload["include_staged"], json!(true));
        assert_eq!(export_payload["exported_count"], json!(3));

        let lock_payload: Value = serde_json::from_str(
            trust_lines[3]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(lock_payload["locked_count"], json!(3));

        let unlock_payload: Value = serde_json::from_str(
            trust_lines[4]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(unlock_payload["unlocked_count"], json!(3));

        // Verify autonomy MCP actions: init, doctor, inspect(+inline), decide(clear crop + unstage), unstage, gc, batch status filter/limit.
        let init_dir = tempdir().unwrap();
        let init_ws = init_dir.path().join("fresh_ws");
        let v06_reqs = [
            json!({
                "jsonrpc": "2.0",
                "id": 30,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_plan",
                    "arguments": {
                        "action": "init",
                        "workspace_dir": init_ws.to_string_lossy(),
                        "name": "FreshAtelier"
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 31,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_plan",
                    "arguments": {
                        "action": "doctor",
                        "workspace_dir": dir.path().to_string_lossy()
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 32,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_review",
                    "arguments": {
                        "workspace_dir": dir.path().to_string_lossy(),
                        "action": "inspect",
                        "slot_id": "Char_Home_Default",
                        "inline_image": true
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 33,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_review",
                    "arguments": {
                        "workspace_dir": dir.path().to_string_lossy(),
                        "action": "lock",
                        "slot_id": "Char_Home_Default",
                        "crop": { "x": 0.1, "y": 0.1, "w": 0.8, "h": 0.8 }
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 34,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_review",
                    "arguments": {
                        "workspace_dir": dir.path().to_string_lossy(),
                        "action": "decide",
                        "crops": { "Char_Home_Default": null },
                        "unstages": ["Char_Home_Smile"]
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 35,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_review",
                    "arguments": {
                        "workspace_dir": dir.path().to_string_lossy(),
                        "action": "unstage",
                        "slot_id": "Char_School_Default"
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 36,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_review",
                    "arguments": {
                        "workspace_dir": dir.path().to_string_lossy(),
                        "action": "gc",
                        "dry_run": true
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 37,
                "method": "tools/call",
                "params": {
                    "name": "uibeni_batch",
                    "arguments": {
                        "workspace_dir": dir.path().to_string_lossy(),
                        "action": "status",
                        "status": "active",
                        "limit": 5
                    }
                }
            }),
        ];
        let v06_in = v06_reqs
            .iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let mut v06_out = Vec::new();
        run_stdio_loop(Cursor::new(v06_in.as_bytes()), &mut v06_out).unwrap();
        let v06_lines: Vec<Value> = String::from_utf8(v06_out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(v06_lines.len(), 8);
        for line in &v06_lines {
            assert_eq!(
                line["result"]["isError"],
                json!(false),
                "unexpected v0.6 MCP error: {line}"
            );
        }
        assert!(init_ws.join("uibeni.yaml").is_file());
        // inspect returns text metadata + inline image block.
        let inspect_content = v06_lines[2]["result"]["content"].as_array().unwrap();
        assert_eq!(inspect_content.len(), 2);
        assert_eq!(inspect_content[1]["type"], json!("image"));
        // decide cleared crop to null and unstaged Char_Home_Smile.
        let decide_payload: Value = serde_json::from_str(
            v06_lines[4]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert!(decide_payload["selections"]["Char_Home_Default"]["crop"].is_null());
        assert_eq!(decide_payload["unstaged_count"], json!(1));
        assert_eq!(
            decide_payload["selections"]["Char_Home_Smile"]["state"]["state"],
            json!("empty")
        );
        // unstage reset Char_School_Default.
        let unstage_payload: Value = serde_json::from_str(
            v06_lines[5]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(unstage_payload["unstaged_count"], json!(1));
        // batch status returns filter metadata.
        let batch_status_payload: Value = serde_json::from_str(
            v06_lines[7]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(batch_status_payload["status_filter"], json!("active"));
        assert_eq!(batch_status_payload["truncated"], json!(false));
    }

    fn deserialize_tool_only(tool: &str, mut args: Value) -> Result<(), String> {
        match tool {
            "uibeni_env" => serde_json::from_value::<EnvCommand>(args)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            "uibeni_plan" => {
                if let Some(obj) = args.as_object_mut() {
                    obj.entry("action".to_string())
                        .or_insert_with(|| Value::String("plan".to_string()));
                }
                serde_json::from_value::<PlanCommand>(args)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            }
            "uibeni_batch" => serde_json::from_value::<BatchCommand>(args)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            "uibeni_review" => serde_json::from_value::<ReviewCommand>(args)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            "uibeni_export" => serde_json::from_value::<ExportRequest>(args)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            other => Err(format!("unhandled tool '{other}'")),
        }
    }

    fn dummy_value_for_schema(schema: &Value) -> Value {
        if let Some(first) = schema
            .get("enum")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
        {
            return first.clone();
        }
        let schema_type = match schema.get("type") {
            Some(Value::String(s)) => s.as_str(),
            Some(Value::Array(arr)) => arr
                .iter()
                .filter_map(Value::as_str)
                .find(|s| *s != "null")
                .unwrap_or(""),
            _ => "",
        };
        match schema_type {
            "string" => json!("sample"),
            "integer" => json!(schema.get("minimum").and_then(Value::as_i64).unwrap_or(1)),
            "number" => json!(0.5),
            "boolean" => json!(false),
            "array" => {
                let item = schema
                    .get("items")
                    .map(dummy_value_for_schema)
                    .unwrap_or_else(|| json!("sample"));
                Value::Array(vec![item])
            }
            "object" => {
                let mut map = serde_json::Map::new();
                if let Some(props) = schema.get("properties").and_then(Value::as_object) {
                    for (k, v) in props {
                        map.insert(k.clone(), dummy_value_for_schema(v));
                    }
                } else if let Some(addl) =
                    schema.get("additionalProperties").filter(|v| v.is_object())
                {
                    map.insert("slot_a".to_string(), dummy_value_for_schema(addl));
                }
                Value::Object(map)
            }
            _ => json!("sample"),
        }
    }

    #[test]
    fn mcp_tool_schemas_stay_in_sync_with_strict_commands() {
        use std::collections::BTreeSet;

        let tools = tool_definitions();
        let tool_list = tools.as_array().expect("tool_definitions array");
        assert_eq!(tool_list.len(), 5);

        let minimal_bases: [(&str, Vec<(&str, Value)>); 5] = [
            (
                "uibeni_env",
                vec![
                    ("status", json!({ "action": "status" })),
                    ("inspect_comfyui", json!({ "action": "inspect_comfyui" })),
                ],
            ),
            (
                "uibeni_plan",
                vec![
                    (
                        "init",
                        json!({ "action": "init", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "doctor",
                        json!({ "action": "doctor", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "plan",
                        json!({ "action": "plan", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "explain",
                        json!({ "action": "explain", "workspace_dir": "C:/ws" }),
                    ),
                ],
            ),
            (
                "uibeni_batch",
                vec![
                    (
                        "enqueue",
                        json!({ "action": "enqueue", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "refine",
                        json!({ "action": "refine", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "status",
                        json!({ "action": "status", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "pause",
                        json!({ "action": "pause", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "resume",
                        json!({ "action": "resume", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "cancel",
                        json!({ "action": "cancel", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "recover",
                        json!({ "action": "recover", "workspace_dir": "C:/ws" }),
                    ),
                ],
            ),
            (
                "uibeni_review",
                vec![
                    (
                        "summary",
                        json!({ "action": "summary", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "contact_sheet",
                        json!({ "action": "contact_sheet", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "stage_pick",
                        json!({ "action": "stage_pick", "workspace_dir": "C:/ws", "slot_id": "S1", "candidate_id": "#1" }),
                    ),
                    (
                        "lock",
                        json!({ "action": "lock", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "unlock",
                        json!({ "action": "unlock", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "unstage",
                        json!({ "action": "unstage", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "inspect",
                        json!({ "action": "inspect", "workspace_dir": "C:/ws" }),
                    ),
                    ("gc", json!({ "action": "gc", "workspace_dir": "C:/ws" })),
                    (
                        "reject",
                        json!({ "action": "reject", "workspace_dir": "C:/ws", "slot_id": "S1" }),
                    ),
                    (
                        "unreject",
                        json!({ "action": "unreject", "workspace_dir": "C:/ws", "slot_id": "S1" }),
                    ),
                    (
                        "reroll",
                        json!({ "action": "reroll", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "decide",
                        json!({ "action": "decide", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "prepare_edit",
                        json!({ "action": "prepare_edit", "workspace_dir": "C:/ws" }),
                    ),
                    (
                        "ingest",
                        json!({ "action": "ingest", "workspace_dir": "C:/ws" }),
                    ),
                ],
            ),
            (
                "uibeni_export",
                vec![("<default>", json!({ "workspace_dir": "C:/ws" }))],
            ),
        ];

        deserialize_tool_only("uibeni_plan", json!({ "workspace_dir": "C:/ws" }))
            .expect("uibeni_plan default action=plan must deserialize");

        for tool_def in tool_list {
            let tool_name = tool_def["name"].as_str().expect("tool name");
            let props = tool_def["inputSchema"]["properties"]
                .as_object()
                .expect("inputSchema.properties object");
            let (_, bases) = minimal_bases
                .iter()
                .find(|(n, _)| *n == tool_name)
                .unwrap_or_else(|| {
                    panic!(
                        "tool '{tool_name}' missing from contract test; update crates/uibeni-cli/src/mcp.rs"
                    )
                });

            if let Some(action_enum) = props
                .get("action")
                .and_then(|a| a.get("enum"))
                .and_then(Value::as_array)
            {
                let schema_actions: BTreeSet<&str> =
                    action_enum.iter().filter_map(Value::as_str).collect();
                let tested_actions: BTreeSet<&str> = bases.iter().map(|(a, _)| *a).collect();
                assert_eq!(
                    schema_actions, tested_actions,
                    "action enum drift for '{tool_name}' between crates/uibeni-cli/src/mcp.rs and crates/uibeni-core/src/service/commands.rs"
                );
            }

            for (act, base) in bases {
                deserialize_tool_only(tool_name, base.clone()).unwrap_or_else(|err| {
                    panic!(
                        "minimal payload for {tool_name}(action={act}) failed deserialization: {err}"
                    )
                });
                let mut poisoned = base.clone();
                poisoned
                    .as_object_mut()
                    .unwrap()
                    .insert("__unexpected_schema_probe__".to_string(), json!(true));
                let err = deserialize_tool_only(tool_name, poisoned).expect_err(&format!(
                    "{tool_name}(action={act}) must reject unknown fields via #[serde(deny_unknown_fields)]"
                ));
                assert!(
                    err.contains("unknown field"),
                    "{tool_name}(action={act}) unexpected error for unknown field probe: {err}"
                );
                let Some(action) = base.get("action").and_then(Value::as_str) else {
                    continue;
                };
                let narrowed = describe(Some(tool_name), Some(action)).unwrap();
                let schema = &narrowed["inputSchema"];
                assert_eq!(schema["properties"]["action"]["enum"], json!([action]));
                for (key, prop) in props {
                    if key == "action" {
                        continue;
                    }
                    let mut probe = base.clone();
                    probe[key] = dummy_value_for_schema(prop);
                    assert_eq!(
                        schema["properties"].get(key).is_some(),
                        deserialize_tool_only(tool_name, probe).is_ok(),
                        "action-specific schema drift for {tool_name}.{act}.{key}"
                    );
                }
            }

            for (prop_name, prop_schema) in props {
                if prop_name == "action" {
                    continue;
                }
                let dummy = dummy_value_for_schema(prop_schema);
                let mut accepted = false;
                let mut last_err = String::new();
                for (_, base) in bases {
                    let mut candidate = base.clone();
                    candidate
                        .as_object_mut()
                        .unwrap()
                        .insert(prop_name.clone(), dummy.clone());
                    match deserialize_tool_only(tool_name, candidate) {
                        Ok(()) => {
                            accepted = true;
                            break;
                        }
                        Err(err) => last_err = err,
                    }
                }
                assert!(
                    accepted,
                    "schema property '{tool_name}.{prop_name}' is rejected by every action variant (last error: {last_err}); sync crates/uibeni-cli/src/mcp.rs with crates/uibeni-core/src/service/commands.rs"
                );
            }
        }

        for (label, tool_name, payload) in [
            (
                "IngestItem",
                "uibeni_review",
                json!({
                    "action": "ingest",
                    "workspace_dir": "C:/ws",
                    "ingests": [{
                        "slot_id": "S1",
                        "image_path": "C:/a.png",
                        "__unexpected_schema_probe__": true
                    }]
                }),
            ),
            (
                "CropRect",
                "uibeni_review",
                json!({
                    "action": "lock",
                    "workspace_dir": "C:/ws",
                    "crop": {
                        "x": 0.0,
                        "y": 0.0,
                        "w": 0.5,
                        "h": 0.5,
                        "__unexpected_schema_probe__": true
                    }
                }),
            ),
            (
                "JobParamsOverride",
                "uibeni_batch",
                json!({
                    "action": "enqueue",
                    "workspace_dir": "C:/ws",
                    "params_override": {
                        "scale": 5.0,
                        "__unexpected_schema_probe__": true
                    }
                }),
            ),
        ] {
            let err = deserialize_tool_only(tool_name, payload)
                .expect_err(&format!("{label} must reject unknown fields"));
            assert!(
                err.contains("unknown field"),
                "{label} unexpected error: {err}"
            );
        }

        assert_rust_commands_exposed_in_mcp_schemas(tool_list, &minimal_bases);
    }

    fn assert_rust_commands_exposed_in_mcp_schemas(
        tool_list: &[Value],
        minimal_bases: &[(&str, Vec<(&str, Value)>)],
    ) {
        use std::collections::BTreeSet;
        use uibeni_core::{
            ingest::IngestItem,
            store::{CropRect, JobParamsOverride},
        };

        macro_rules! struct_field_set {
            ($val:expr, $ty:ident { $( $field:ident ),* $(,)? }) => {{
                let $ty { $( $field: _ ),* } = $val;
                BTreeSet::from([ $( stringify!($field) ),* ])
            }};
        }

        let export_fields = struct_field_set!(
            ExportRequest::default(),
            ExportRequest {
                workspace_dir,
                target_dir,
                target,
                include_staged,
                dry_run,
                changed_only,
                slot_id,
                slot_ids,
                force,
                overwrite_external,
                prune_orphans,
                write_lockfile
            }
        );
        let ingest_item_fields = struct_field_set!(
            IngestItem::default(),
            IngestItem {
                slot_id,
                image_path,
                parent_candidate_id,
                ref_slot_id,
                instruction,
                backend,
                match_anchor_canvas,
                canvas_fit,
                auto_stage,
                auto_lock
            }
        );
        let crop_rect_fields = struct_field_set!(
            CropRect {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0
            },
            CropRect { x, y, w, h }
        );
        let params_override_fields = struct_field_set!(
            JobParamsOverride::default(),
            JobParamsOverride {
                model,
                effort,
                scale,
                cfg,
                denoise,
                strength,
                noise,
                steps,
                cfg_rescale,
                sampler,
                noise_schedule,
                variety_plus,
                width,
                height,
                vars,
                bindings,
                extra_params
            }
        );

        let tool_by_name = |name: &str| -> &Value {
            tool_list
                .iter()
                .find(|t| t["name"].as_str() == Some(name))
                .unwrap_or_else(|| panic!("missing tool '{name}' in tool_definitions()"))
        };

        fn prop_keys(obj: &Value) -> BTreeSet<&str> {
            obj["properties"]
                .as_object()
                .expect("object properties")
                .keys()
                .map(String::as_str)
                .filter(|k| *k != "action")
                .collect()
        }

        fn assert_strict_object_schema(path: &str, schema: &Value, expected: &BTreeSet<&str>) {
            assert_eq!(&prop_keys(schema), expected, "property mismatch at {path}");
            assert_eq!(
                schema["additionalProperties"],
                json!(false),
                "{path} must set additionalProperties=false to match #[serde(deny_unknown_fields)]"
            );
        }

        fn collect_enum_fields<T, F>(
            tool_name: &str,
            minimal_bases: &[(&str, Vec<(&str, Value)>)],
            extract: F,
        ) -> BTreeSet<&'static str>
        where
            T: serde::de::DeserializeOwned,
            F: Fn(&T) -> (&'static str, &'static [&'static str]),
        {
            let (_, bases) = minimal_bases
                .iter()
                .find(|(n, _)| *n == tool_name)
                .unwrap_or_else(|| panic!("missing minimal_bases for '{tool_name}'"));
            let mut fields = BTreeSet::new();
            for (expected_action, base) in bases {
                let cmd: T = serde_json::from_value(base.clone()).unwrap_or_else(|err| {
                    panic!("{tool_name}(action={expected_action}) failed to deserialize: {err}")
                });
                let (matched_action, variant_fields) = extract(&cmd);
                assert_eq!(
                    matched_action, *expected_action,
                    "{tool_name} variant action tag mismatch"
                );
                fields.extend(variant_fields.iter().copied());
            }
            fields
        }

        let expected_env_fields = collect_enum_fields::<EnvCommand, _>(
            "uibeni_env",
            minimal_bases,
            EnvCommand::action_and_fields,
        );
        assert_strict_object_schema(
            "uibeni_env.inputSchema",
            &tool_by_name("uibeni_env")["inputSchema"],
            &expected_env_fields,
        );

        let expected_plan_fields = collect_enum_fields::<PlanCommand, _>(
            "uibeni_plan",
            minimal_bases,
            PlanCommand::action_and_fields,
        );
        assert_strict_object_schema(
            "uibeni_plan.inputSchema",
            &tool_by_name("uibeni_plan")["inputSchema"],
            &expected_plan_fields,
        );

        let expected_batch_fields = collect_enum_fields::<BatchCommand, _>(
            "uibeni_batch",
            minimal_bases,
            BatchCommand::action_and_fields,
        );
        let batch_schema = &tool_by_name("uibeni_batch")["inputSchema"];
        assert_strict_object_schema(
            "uibeni_batch.inputSchema",
            batch_schema,
            &expected_batch_fields,
        );
        assert_strict_object_schema(
            "uibeni_batch.properties.params_override",
            &batch_schema["properties"]["params_override"],
            &params_override_fields,
        );

        let expected_review_fields = collect_enum_fields::<ReviewCommand, _>(
            "uibeni_review",
            minimal_bases,
            ReviewCommand::action_and_fields,
        );
        let review_schema = &tool_by_name("uibeni_review")["inputSchema"];
        assert_strict_object_schema(
            "uibeni_review.inputSchema",
            review_schema,
            &expected_review_fields,
        );
        assert_strict_object_schema(
            "uibeni_review.properties.ingests.items",
            &review_schema["properties"]["ingests"]["items"],
            &ingest_item_fields,
        );
        assert_strict_object_schema(
            "uibeni_review.properties.crop",
            &review_schema["properties"]["crop"],
            &crop_rect_fields,
        );
        assert_strict_object_schema(
            "uibeni_review.properties.crops.additionalProperties",
            &review_schema["properties"]["crops"]["additionalProperties"],
            &crop_rect_fields,
        );
        assert_strict_object_schema(
            "uibeni_review.properties.params_override",
            &review_schema["properties"]["params_override"],
            &params_override_fields,
        );

        assert_strict_object_schema(
            "uibeni_export.inputSchema",
            &tool_by_name("uibeni_export")["inputSchema"],
            &export_fields,
        );
    }
}
