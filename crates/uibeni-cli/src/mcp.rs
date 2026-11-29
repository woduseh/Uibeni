use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use uibeni_core::{
    config::RuntimeConfig,
    service::{
        handle_batch, handle_danbooru, handle_env, handle_export, handle_plan, handle_review,
        BatchRequest, DanbooruRequest, EnvRequest, ExportRequest, PlanRequest, ReviewRequest,
        WorkerLauncher,
    },
};

const PROTOCOL_VERSION: &str = "2024-11-05";

pub fn run_stdio_server() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    run_stdio_loop(stdin.lock(), &mut out)
}

pub fn run_stdio_loop<R: BufRead, W: Write>(reader: R, out: &mut W) -> io::Result<()> {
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

        let response = handle_rpc_request(id, method, &params);
        writeln!(out, "{response}")?;
        out.flush()?;
    }
    Ok(())
}

pub fn handle_rpc_request(id: Value, method: &str, params: &Value) -> Value {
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
                }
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
        "tools/call" => handle_tool_call(id, params),
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("method not found: {method}") }
        }),
    }
}

fn handle_tool_call(id: Value, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

    let result = dispatch_tool(name, args, None, &WorkerLauncher::SpawnDetached);
    match result {
        Ok(payload) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&payload).unwrap_or_default()
                }],
                "isError": false
            }
        }),
        Err(message) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "content": [{ "type": "text", "text": message }],
                "isError": true
            }
        }),
    }
}

pub fn dispatch_tool(
    name: &str,
    args: Value,
    runtime_override: Option<&RuntimeConfig>,
    launcher: &WorkerLauncher,
) -> Result<Value, String> {
    let load_runtime = || -> Result<RuntimeConfig, String> {
        if let Some(rt) = runtime_override {
            Ok(rt.clone())
        } else {
            RuntimeConfig::load().map_err(|e| e.to_string())
        }
    };

    match name {
        "uibeni_env" => {
            let req: EnvRequest = serde_json::from_value(args).map_err(|e| e.to_string())?;
            let runtime = load_runtime()?;
            handle_env(&req, &runtime).map_err(|e| e.to_string())
        }
        "uibeni_plan" => {
            let req: PlanRequest = serde_json::from_value(args).map_err(|e| e.to_string())?;
            let plan = handle_plan(&req).map_err(|e| e.to_string())?;
            serde_json::to_value(plan).map_err(|e| e.to_string())
        }
        "uibeni_batch" => {
            let req: BatchRequest = serde_json::from_value(args).map_err(|e| e.to_string())?;
            let runtime = load_runtime()?;
            handle_batch(&req, &runtime, launcher).map_err(|e| e.to_string())
        }
        "uibeni_review" => {
            let req: ReviewRequest = serde_json::from_value(args).map_err(|e| e.to_string())?;
            let runtime = load_runtime()?;
            handle_review(&req, &runtime, launcher).map_err(|e| e.to_string())
        }
        "uibeni_export" => {
            let req: ExportRequest = serde_json::from_value(args).map_err(|e| e.to_string())?;
            let report = handle_export(&req).map_err(|e| e.to_string())?;
            serde_json::to_value(report).map_err(|e| e.to_string())
        }
        "danbooru_tag" => {
            let req: DanbooruRequest = serde_json::from_value(args).map_err(|e| e.to_string())?;
            handle_danbooru(&req).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown tool: {name}")),
    }
}

pub fn tool_definitions() -> Value {
    json!([
        {
            "name": "uibeni_env",
            "description": "NovelAI 구독 등급·잔여 Anlas·V5 게이지와 ComfyUI 연결 상태·설치 모델·LoRA·노드 스키마를 점검합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["status", "inspect_comfyui"] },
                    "comfyui_url": { "type": "string", "description": "선택적 ComfyUI URL 오버라이드" },
                    "node_classes": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "inspect_comfyui 시 상세 input/output 스키마를 조회할 ComfyUI 노드 클래스 목록"
                    }
                },
                "required": ["action"]
            }
        },
        {
            "name": "uibeni_plan",
            "description": "uibeni.yaml 매니페스트 정적 검증, 다중 규칙 슬롯 전개, @winner 앵커 DAG 차수, 선별 현황 및 예상 유료 Anlas를 계산합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace_dir": { "type": "string", "description": "에셋 공방 폴더 절대 경로" },
                    "profile": { "type": "string", "description": "선택적 렌더 프로필 상대 경로 오버라이드" },
                    "slot_filter": { "type": "string", "description": "선택적 슬롯 ID 부분 문자열 필터" }
                },
                "required": ["workspace_dir"]
            }
        },
        {
            "name": "uibeni_batch",
            "description": "슬롯 배치 생성을 큐에 등록·제어·복구합니다. max_anlas 기본값은 0, samples_per_slot 기본값은 1, max_images 기본값은 64이며 wait_ms로 소량 샘플을 즉시 대기할 수 있습니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace_dir": { "type": "string" },
                    "action": { "type": "string", "enum": ["enqueue", "status", "pause", "resume", "cancel", "recover"] },
                    "profile": { "type": "string" },
                    "slot_ids": { "type": "array", "items": { "type": "string" } },
                    "samples_per_slot": { "type": "integer", "minimum": 1 },
                    "max_anlas": { "type": "integer", "minimum": 0 },
                    "max_images": { "type": "integer", "minimum": 1 },
                    "wait_ms": { "type": "integer", "minimum": 0, "maximum": 120000 },
                    "batch_id": { "type": "string" },
                    "acknowledge_discard": { "type": "boolean" }
                },
                "required": ["workspace_dir", "action"]
            }
        },
        {
            "name": "uibeni_review",
            "description": "슬롯별 후보 현황 조회, 단건/다중 슬롯 메가 컨택트 시트 WebP 합성, 일괄 판정(decide: 가승인·크롭·폐기·리롤 1회 호출 처리)을 수행합니다(locked 슬롯 보호).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace_dir": { "type": "string" },
                    "action": { "type": "string", "enum": ["summary", "contact_sheet", "stage_pick", "reject", "reroll", "decide"] },
                    "slot_id": { "type": "string", "description": "단일 슬롯 ID (contact_sheet에서 생략 시 메가 시트 모드)" },
                    "slot_ids": { "type": "array", "items": { "type": "string" }, "description": "메가 컨택트 시트 대상 슬롯 목록" },
                    "slot_filter": { "type": "string", "description": "메가 컨택트 시트 대상 슬롯 부분 문자열 필터" },
                    "max_slots_per_sheet": { "type": "integer", "minimum": 1, "maximum": 16, "description": "메가 시트 1장당 최대 슬롯 행 수(기본 8)" },
                    "candidate_id": { "type": "string", "description": "후보 ID 또는 컨택트 시트 배지(#1, #2...)" },
                    "candidate_ids": { "type": "array", "items": { "type": "string" } },
                    "include_rejected": { "type": "boolean" },
                    "samples_per_slot": { "type": "integer", "minimum": 1 },
                    "max_anlas": { "type": "integer", "minimum": 0 },
                    "wait_ms": { "type": "integer", "minimum": 0, "maximum": 120000 },
                    "profile": { "type": "string" },
                    "picks": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "decide 전용: slot_id -> 후보 ID 또는 #배지 일괄 가승인 맵"
                    },
                    "crops": {
                        "type": "object",
                        "additionalProperties": {
                            "type": "object",
                            "properties": {
                                "x": { "type": "number" },
                                "y": { "type": "number" },
                                "w": { "type": "number" },
                                "h": { "type": "number" }
                            },
                            "required": ["x", "y", "w", "h"]
                        },
                        "description": "decide 전용: slot_id -> 정규화 크롭(0..1) 맵"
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
                    }
                },
                "required": ["workspace_dir", "action"]
            }
        },
        {
            "name": "uibeni_export",
            "description": "확정 슬롯을 크롭·리사이즈·메타데이터 제거·손실/무손실 WebP(또는 PNG)로 인코딩해 연결된 uifumi 봇 assets/로 배포하고 슬롯 카탈로그를 반환합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace_dir": { "type": "string" },
                    "include_staged": { "type": "boolean" },
                    "dry_run": { "type": "boolean" },
                    "slot_ids": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["workspace_dir"]
            }
        },
        {
            "name": "danbooru_tag",
            "description": "내장 Danbooru 태그 사전으로 태그를 검색하거나 일괄 유효성을 검증합니다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["search", "validate"] },
                    "query": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "category": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                },
                "required": ["action"]
            }
        }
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
                    "name": "danbooru_tag",
                    "arguments": { "action": "search", "query": "long_hair", "limit": 3 }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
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
        assert_eq!(lines.len(), 5);

        let tools = lines[1]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 6);

        assert_eq!(lines[2]["result"]["isError"], json!(false));
        let plan_text = lines[2]["result"]["content"][0]["text"].as_str().unwrap();
        let plan_val: Value = serde_json::from_str(plan_text).unwrap();
        assert_eq!(plan_val["total_slots"], json!(9));
        assert_eq!(plan_val["estimated_anlas_total"], json!(30));

        assert_eq!(lines[3]["result"]["isError"], json!(false));
        let tag_text = lines[3]["result"]["content"][0]["text"].as_str().unwrap();
        let tag_val: Value = serde_json::from_str(tag_text).unwrap();
        assert_eq!(tag_val["tags"][0]["name"], json!("long_hair"));

        assert_eq!(lines[4]["result"]["isError"], json!(false));
    }
}
