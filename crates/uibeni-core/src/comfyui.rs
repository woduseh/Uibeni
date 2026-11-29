use crate::{
    error::{Result, UibeniError},
    novelai::detect_image_ext,
    store::{runtime_dir, AtelierStore},
};
use image::GenericImageView;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    net::TcpStream,
    path::Path,
    thread,
    time::{Duration, Instant},
};
use tungstenite::{
    client::IntoClientRequest, http::header::HeaderValue, stream::MaybeTlsStream, Message,
    WebSocket,
};
use ureq::{
    tls::{RootCerts, TlsConfig, TlsProvider},
    Agent,
};

const MAX_OBJECT_INFO_BYTES: u64 = 64 * 1024 * 1024;
const MAX_JSON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
const UPLOAD_CACHE_FILENAME: &str = "upload-cache.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComfyDeviceInfo {
    pub name: String,
    pub device_type: Option<String>,
    pub vram_total: Option<u64>,
    pub vram_free: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComfySystemStats {
    pub os: Option<String>,
    pub comfyui_version: Option<String>,
    pub python_version: Option<String>,
    pub devices: Vec<ComfyDeviceInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComfyInspectReport {
    pub url: String,
    pub system: ComfySystemStats,
    pub node_count: usize,
    pub checkpoints: Vec<String>,
    pub unets: Vec<String>,
    pub text_encoders: Vec<String>,
    pub loras: Vec<String>,
    pub vaes: Vec<String>,
    pub upscale_models: Vec<String>,
    pub samplers: Vec<String>,
    pub schedulers: Vec<String>,
    pub sample_nodes: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub node_schemas: BTreeMap<String, Value>,
}

#[derive(Debug, Clone)]
pub struct ComfyImageOutput {
    pub filename: String,
    pub ext: String,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub enum ComfyHistoryPoll {
    Pending,
    Error(Vec<String>),
    Completed(Vec<ComfyImageOutput>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComfyCancelResult {
    pub targeted: bool,
    pub removed_from_queue: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComfyProgressEvent {
    pub prompt_id: String,
    pub node: Option<String>,
    pub value: u32,
    pub max: u32,
}

pub struct ComfyWsStream {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
}

enum WsReadOutcome {
    Json(Value),
    Timeout,
    Closed,
}

impl ComfyWsStream {
    fn read_json(&mut self) -> WsReadOutcome {
        loop {
            match self.socket.read() {
                Ok(Message::Text(text)) => {
                    if let Ok(val) = serde_json::from_str::<Value>(text.as_str()) {
                        return WsReadOutcome::Json(val);
                    }
                }
                Ok(Message::Ping(payload)) => {
                    let _ = self.socket.send(Message::Pong(payload));
                }
                Ok(Message::Close(_)) => return WsReadOutcome::Closed,
                Ok(Message::Binary(_) | Message::Pong(_) | Message::Frame(_)) => continue,
                Err(tungstenite::Error::Io(ref err))
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return WsReadOutcome::Timeout;
                }
                Err(_) => return WsReadOutcome::Closed,
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UploadCacheEntry {
    name: String,
    subfolder: String,
}

impl UploadCacheEntry {
    fn remote_ref(&self) -> String {
        if self.subfolder.trim().is_empty() {
            self.name.clone()
        } else {
            format!("{}/{}", self.subfolder.trim_end_matches('/'), self.name)
        }
    }
}

pub struct ComfyUiClient {
    agent: Agent,
    base_url: String,
    auth_header: Option<String>,
}

impl ComfyUiClient {
    pub fn new(base_url: String, auth_header: Option<String>, timeout_ms: u64) -> Self {
        let tls_config = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let config = Agent::config_builder()
            .tls_config(tls_config)
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_millis(timeout_ms.max(1_000))))
            .build();
        Self {
            agent: config.into(),
            base_url: base_url.trim_end_matches('/').to_string(),
            auth_header,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{}", self.base_url, path.trim_start_matches('/'))
    }

    fn get_bytes(&self, path: &str, limit: u64) -> Result<(u16, Vec<u8>)> {
        let url = self.url(path);
        let mut req = self.agent.get(&url);
        if let Some(ref auth) = self.auth_header {
            req = req.header("Authorization", auth);
        }
        let resp = req.call().map_err(|err| UibeniError::Backend {
            backend: "comfyui",
            code: "COMFYUI_UNREACHABLE".to_string(),
            message: err.to_string(),
            uncertain: false,
        })?;
        let status = resp.status().as_u16();
        let body = resp
            .into_body()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|err| UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_RESPONSE_INVALID".to_string(),
                message: err.to_string(),
                uncertain: false,
            })?;
        Ok((status, body))
    }

    pub fn system_stats(&self) -> Result<ComfySystemStats> {
        let (status, body) = self.get_bytes("system_stats", MAX_JSON_BYTES)?;
        if !(200..300).contains(&status) {
            return Err(UibeniError::Backend {
                backend: "comfyui",
                code: if status >= 500 {
                    "COMFYUI_HTTP_5XX".to_string()
                } else {
                    "COMFYUI_HTTP_ERROR".to_string()
                },
                message: format!("GET /system_stats returned HTTP {status}"),
                uncertain: false,
            });
        }
        let parsed: Value = serde_json::from_slice(&body).map_err(|err| UibeniError::Backend {
            backend: "comfyui",
            code: "COMFYUI_RESPONSE_INVALID".to_string(),
            message: err.to_string(),
            uncertain: false,
        })?;
        let Some(sys) = parsed.get("system").and_then(Value::as_object) else {
            return Err(UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_RESPONSE_INVALID".to_string(),
                message: "missing 'system' in /system_stats".to_string(),
                uncertain: false,
            });
        };
        let devices = parsed
            .get("devices")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .take(8)
                    .filter_map(Value::as_object)
                    .map(|dev| ComfyDeviceInfo {
                        name: dev
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("device")
                            .to_string(),
                        device_type: dev.get("type").and_then(Value::as_str).map(String::from),
                        vram_total: dev.get("vram_total").and_then(Value::as_u64),
                        vram_free: dev.get("vram_free").and_then(Value::as_u64),
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(ComfySystemStats {
            os: sys.get("os").and_then(Value::as_str).map(String::from),
            comfyui_version: sys
                .get("comfyui_version")
                .and_then(Value::as_str)
                .map(String::from),
            python_version: sys
                .get("python_version")
                .and_then(Value::as_str)
                .map(String::from),
            devices,
        })
    }

    pub fn fetch_object_info_map(&self) -> Result<serde_json::Map<String, Value>> {
        let (status, body) = self.get_bytes("object_info", MAX_OBJECT_INFO_BYTES)?;
        if !(200..300).contains(&status) {
            return Err(UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_HTTP_ERROR".to_string(),
                message: format!("GET /object_info returned HTTP {status}"),
                uncertain: false,
            });
        }
        let parsed: Value = serde_json::from_slice(&body).map_err(|err| UibeniError::Backend {
            backend: "comfyui",
            code: "COMFYUI_RESPONSE_INVALID".to_string(),
            message: err.to_string(),
            uncertain: false,
        })?;
        match parsed {
            Value::Object(map) => Ok(map),
            _ => Err(UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_RESPONSE_INVALID".to_string(),
                message: "/object_info root is not an object".to_string(),
                uncertain: false,
            }),
        }
    }

    pub fn inspect_environment(
        &self,
        node_classes: Option<&[String]>,
    ) -> Result<ComfyInspectReport> {
        let system = self.system_stats()?;
        let obj = self.fetch_object_info_map()?;

        let mut node_names: Vec<String> = obj.keys().cloned().collect();
        node_names.sort();

        let mut lora_set: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for item in extract_comfy_input_choices(&obj, "LoraLoader", "lora_name") {
            lora_set.insert(item);
        }
        for item in extract_comfy_input_choices(&obj, "LoraLoaderModelOnly", "lora_name") {
            lora_set.insert(item);
        }

        let mut node_schemas = BTreeMap::new();
        if let Some(classes) = node_classes {
            for cls in classes {
                let key = cls.trim();
                if key.is_empty() {
                    continue;
                }
                if let Some(info) = obj.get(key) {
                    node_schemas.insert(
                        key.to_string(),
                        json!({
                            "found": true,
                            "input": info.get("input").cloned().unwrap_or(Value::Null),
                            "output": info.get("output").cloned().unwrap_or(Value::Null),
                            "output_name": info.get("output_name").cloned().unwrap_or(Value::Null),
                        }),
                    );
                } else {
                    node_schemas.insert(key.to_string(), json!({ "found": false }));
                }
            }
        }

        Ok(ComfyInspectReport {
            url: self.base_url.clone(),
            system,
            node_count: node_names.len(),
            checkpoints: extract_comfy_input_choices(&obj, "CheckpointLoaderSimple", "ckpt_name"),
            unets: extract_comfy_input_choices(&obj, "UNETLoader", "unet_name"),
            text_encoders: extract_comfy_input_choices(&obj, "CLIPLoader", "clip_name"),
            loras: lora_set.into_iter().collect(),
            vaes: extract_comfy_input_choices(&obj, "VAELoader", "vae_name"),
            upscale_models: extract_comfy_input_choices(&obj, "UpscaleModelLoader", "model_name"),
            samplers: extract_comfy_input_choices(&obj, "KSampler", "sampler_name"),
            schedulers: extract_comfy_input_choices(&obj, "KSampler", "scheduler"),
            sample_nodes: node_names.into_iter().take(60).collect(),
            node_schemas,
        })
    }

    pub fn connect_ws(&self, client_id: &str) -> Option<ComfyWsStream> {
        let ws_base = if let Some(rest) = self.base_url.strip_prefix("https://") {
            format!("wss://{rest}")
        } else {
            let rest = self.base_url.strip_prefix("http://")?;
            format!("ws://{rest}")
        };
        let ws_url = format!("{ws_base}/ws?clientId={}", percent_encode_segment(client_id));
        let mut req = ws_url.into_client_request().ok()?;
        if let Some(ref auth) = self.auth_header {
            if let Ok(val) = HeaderValue::from_str(auth) {
                req.headers_mut()
                    .insert(tungstenite::http::header::AUTHORIZATION, val);
            }
        }
        let (socket, _) = tungstenite::connect(req).ok()?;
        match socket.get_ref() {
            MaybeTlsStream::Plain(tcp) => {
                let _ = tcp.set_read_timeout(Some(Duration::from_millis(250)));
            }
            MaybeTlsStream::NativeTls(tls) => {
                let _ = tls
                    .get_ref()
                    .set_read_timeout(Some(Duration::from_millis(250)));
            }
            _ => {}
        }
        Some(ComfyWsStream { socket })
    }

    pub fn upload_image_cached(&self, workspace_dir: &Path, local_path: &Path) -> Result<String> {
        let store = AtelierStore::open(workspace_dir)?;
        self.upload_image_cached_with_store(&store, local_path)
    }

    pub fn upload_image_cached_with_store(
        &self,
        store: &AtelierStore,
        local_path: &Path,
    ) -> Result<String> {
        let bytes = fs::read(local_path).map_err(|err| {
            UibeniError::Binding(format!(
                "failed to read local image '{}': {err}",
                local_path.display()
            ))
        })?;
        let hash = sha256_hex(&bytes);
        let cache_key = format!("{}::{}", self.base_url, hash);

        if let Some(hit) = store.get_upload_cache(&cache_key)? {
            let entry = UploadCacheEntry {
                name: hit.name,
                subfolder: hit.subfolder,
            };
            return Ok(entry.remote_ref());
        }

        let legacy_path = runtime_dir(store.workspace_dir()).join(UPLOAD_CACHE_FILENAME);
        if legacy_path.is_file() {
            if let Ok(raw) = fs::read_to_string(&legacy_path) {
                if let Ok(legacy_map) = serde_json::from_str::<BTreeMap<String, UploadCacheEntry>>(&raw) {
                    if let Some(hit) = legacy_map.get(&cache_key) {
                        let _ = store.put_upload_cache(&cache_key, &hit.name, &hit.subfolder);
                        return Ok(hit.remote_ref());
                    }
                }
            }
        }

        let ext = detect_image_ext(&bytes)
            .or_else(|| {
                local_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| match e.to_ascii_lowercase().as_str() {
                        "jpeg" => "jpg",
                        "webp" => "webp",
                        _ => "png",
                    })
            })
            .unwrap_or("png");
        let mime = match ext {
            "webp" => "image/webp",
            "jpg" => "image/jpeg",
            _ => "image/png",
        };
        let remote_filename = format!("uibeni_{}.{ext}", &hash[..16]);
        let boundary = format!("----uibeni{}", uuid::Uuid::new_v4().simple());
        let multipart = build_multipart_image(&boundary, &remote_filename, mime, &bytes);

        let url = self.url("upload/image");
        let mut req = self
            .agent
            .post(&url)
            .header("Content-Type", &format!("multipart/form-data; boundary={boundary}"));
        if let Some(ref auth) = self.auth_header {
            req = req.header("Authorization", auth);
        }
        let resp = req.send(&multipart).map_err(|err| UibeniError::Backend {
            backend: "comfyui",
            code: "COMFYUI_UPLOAD_FAILED".to_string(),
            message: err.to_string(),
            uncertain: false,
        })?;
        let status = resp.status().as_u16();
        let resp_body = resp
            .into_body()
            .with_config()
            .limit(MAX_JSON_BYTES)
            .read_to_vec()
            .map_err(|err| UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_UPLOAD_FAILED".to_string(),
                message: err.to_string(),
                uncertain: false,
            })?;
        if !(200..300).contains(&status) {
            return Err(UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_UPLOAD_FAILED".to_string(),
                message: format!("POST /upload/image returned HTTP {status}"),
                uncertain: false,
            });
        }
        let parsed: Value = serde_json::from_slice(&resp_body).map_err(|err| UibeniError::Backend {
            backend: "comfyui",
            code: "COMFYUI_RESPONSE_INVALID".to_string(),
            message: err.to_string(),
            uncertain: false,
        })?;
        let name = parsed
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_RESPONSE_INVALID".to_string(),
                message: "missing 'name' in /upload/image response".to_string(),
                uncertain: false,
            })?
            .to_string();
        let subfolder = parsed
            .get("subfolder")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let entry = UploadCacheEntry {
            name: name.clone(),
            subfolder: subfolder.clone(),
        };
        let remote_ref = entry.remote_ref();
        store.put_upload_cache(&cache_key, &name, &subfolder)?;
        Ok(remote_ref)
    }

    pub fn invalidate_upload_cache(&self, workspace_dir: &Path) -> Result<()> {
        if let Some(store) = AtelierStore::open_if_exists(workspace_dir)? {
            self.invalidate_upload_cache_with_store(&store)?;
        }
        let legacy_path = runtime_dir(workspace_dir).join(UPLOAD_CACHE_FILENAME);
        if legacy_path.is_file() {
            let _ = fs::remove_file(&legacy_path);
        }
        Ok(())
    }

    pub fn invalidate_upload_cache_with_store(&self, store: &AtelierStore) -> Result<()> {
        let prefix = format!("{}::", self.base_url);
        let _ = store.delete_upload_cache_by_prefix(&prefix)?;
        let legacy_path = runtime_dir(store.workspace_dir()).join(UPLOAD_CACHE_FILENAME);
        if legacy_path.is_file() {
            let _ = fs::remove_file(&legacy_path);
        }
        Ok(())
    }

    pub fn submit_prompt<F>(
        &self,
        workflow: &BTreeMap<String, Value>,
        before_send: F,
    ) -> Result<String>
    where
        F: FnOnce() -> Result<()>,
    {
        let client_id = uuid::Uuid::new_v4().to_string();
        self.submit_prompt_with_client_id(workflow, &client_id, before_send)
    }

    pub fn submit_prompt_with_client_id<F>(
        &self,
        workflow: &BTreeMap<String, Value>,
        client_id: &str,
        before_send: F,
    ) -> Result<String>
    where
        F: FnOnce() -> Result<()>,
    {
        let payload = serde_json::to_vec(&json!({
            "prompt": workflow,
            "client_id": client_id,
        }))?;
        let url = self.url("prompt");

        before_send()?;

        let mut req = self.agent.post(&url).header("Content-Type", "application/json");
        if let Some(ref auth) = self.auth_header {
            req = req.header("Authorization", auth);
        }
        let resp = req.send(&payload).map_err(|err| {
            let preconnect = matches!(
                err,
                ureq::Error::HostNotFound | ureq::Error::ConnectionFailed
            );
            UibeniError::Backend {
                backend: "comfyui",
                code: if preconnect {
                    "COMFYUI_UNREACHABLE".to_string()
                } else {
                    "COMFYUI_SUBMISSION_UNCERTAIN".to_string()
                },
                message: err.to_string(),
                uncertain: !preconnect,
            }
        })?;
        let status = resp.status().as_u16();
        let body = resp
            .into_body()
            .with_config()
            .limit(MAX_JSON_BYTES)
            .read_to_vec()
            .map_err(|err| UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_SUBMISSION_UNCERTAIN".to_string(),
                message: err.to_string(),
                uncertain: true,
            })?;

        if !(200..300).contains(&status) {
            let detail = extract_comfy_error_summary(&body)
                .unwrap_or_else(|| format!("POST /prompt returned HTTP {status}"));
            return Err(UibeniError::Backend {
                backend: "comfyui",
                code: if status >= 500 {
                    "COMFYUI_SUBMISSION_UNCERTAIN".to_string()
                } else {
                    "COMFYUI_PROMPT_REJECTED".to_string()
                },
                message: detail,
                uncertain: status >= 500,
            });
        }

        let parsed: Value = serde_json::from_slice(&body).map_err(|err| UibeniError::Backend {
            backend: "comfyui",
            code: "COMFYUI_SUBMISSION_UNCERTAIN".to_string(),
            message: err.to_string(),
            uncertain: true,
        })?;
        let prompt_id = parsed
            .get("prompt_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 200)
            .ok_or_else(|| UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_SUBMISSION_UNCERTAIN".to_string(),
                message: "missing valid 'prompt_id' in /prompt response".to_string(),
                uncertain: true,
            })?;
        Ok(prompt_id.to_string())
    }

    pub fn fetch_history_once(
        &self,
        prompt_id: &str,
        output_node: Option<&str>,
    ) -> Result<ComfyHistoryPoll> {
        self.fetch_history_once_with_limit(prompt_id, output_node, 16)
    }

    pub fn fetch_history_once_with_limit(
        &self,
        prompt_id: &str,
        output_node: Option<&str>,
        max_images: usize,
    ) -> Result<ComfyHistoryPoll> {
        let encoded_id = percent_encode_segment(prompt_id);
        let (status, body) = self.get_bytes(&format!("history/{encoded_id}"), MAX_JSON_BYTES)?;
        if !(200..300).contains(&status) {
            return Err(UibeniError::Backend {
                backend: "comfyui",
                code: if status >= 500 {
                    "COMFYUI_HTTP_5XX".to_string()
                } else {
                    "COMFYUI_HTTP_ERROR".to_string()
                },
                message: format!("GET /history/{prompt_id} returned HTTP {status}"),
                uncertain: status >= 500,
            });
        }
        let parsed: Value = serde_json::from_slice(&body).map_err(|err| UibeniError::Backend {
            backend: "comfyui",
            code: "COMFYUI_RESPONSE_INVALID".to_string(),
            message: err.to_string(),
            uncertain: false,
        })?;
        let Some(history) = parsed.get(prompt_id).and_then(Value::as_object) else {
            return Ok(ComfyHistoryPoll::Pending);
        };

        if let Some(status_obj) = history.get("status").and_then(Value::as_object) {
            if status_obj.get("status_str").and_then(Value::as_str) == Some("error") {
                return Ok(ComfyHistoryPoll::Error(extract_status_messages(status_obj)));
            }
        }

        let mut files = Vec::new();
        if let Some(outputs) = history.get("outputs").and_then(Value::as_object) {
            if let Some(target_node) = output_node {
                if let Some(output_val) = outputs.get(target_node) {
                    collect_output_files(output_val, &mut files);
                }
            } else {
                let mut keys: Vec<&String> = outputs.keys().collect();
                keys.sort();
                for k in keys {
                    if let Some(output_val) = outputs.get(k) {
                        collect_output_files(output_val, &mut files);
                    }
                }
            }
        }

        let final_outputs: Vec<_> = files.iter().filter(|(_, _, t)| t == "output").cloned().collect();
        let selected = if !final_outputs.is_empty() {
            final_outputs
        } else {
            files
        };
        if selected.is_empty() {
            let detail = match output_node {
                Some(node_id) => format!(
                    "ComfyUI job '{prompt_id}' finished without output images from target output_node '{node_id}'"
                ),
                None => format!("ComfyUI job '{prompt_id}' finished without output images"),
            };
            return Err(UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_NO_IMAGE".to_string(),
                message: detail,
                uncertain: false,
            });
        }

        let limit = max_images.clamp(1, 16);
        let mut images = Vec::new();
        for (filename, subfolder, img_type) in selected.into_iter().take(limit) {
            let query = format!(
                "view?filename={}&subfolder={}&type={}",
                percent_encode_segment(&filename),
                percent_encode_segment(&subfolder),
                percent_encode_segment(&img_type)
            );
            let (v_status, v_bytes) = self.get_bytes(&query, MAX_IMAGE_BYTES)?;
            if !(200..300).contains(&v_status) {
                return Err(UibeniError::Backend {
                    backend: "comfyui",
                    code: "COMFYUI_IMAGE_INVALID".to_string(),
                    message: format!("GET /view for '{filename}' returned HTTP {v_status}"),
                    uncertain: false,
                });
            }
            let ext = detect_image_ext(&v_bytes).ok_or_else(|| UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_IMAGE_INVALID".to_string(),
                message: format!("downloaded file '{filename}' is not a valid image"),
                uncertain: false,
            })?;
            let decoded = image::load_from_memory(&v_bytes).map_err(|err| UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_IMAGE_INVALID".to_string(),
                message: err.to_string(),
                uncertain: false,
            })?;
            let (width, height) = decoded.dimensions();
            images.push(ComfyImageOutput {
                filename,
                ext: ext.to_string(),
                bytes: v_bytes,
                width,
                height,
            });
        }

        Ok(ComfyHistoryPoll::Completed(images))
    }

    pub fn is_prompt_in_queue(&self, prompt_id: &str) -> Result<bool> {
        let (status, body) = self.get_bytes("queue", MAX_JSON_BYTES)?;
        if !(200..300).contains(&status) {
            return Ok(false);
        }
        let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
            return Ok(false);
        };
        for key in ["queue_running", "queue_pending"] {
            if let Some(arr) = parsed.get(key).and_then(Value::as_array) {
                for entry in arr {
                    if let Some(tuple) = entry.as_array() {
                        if tuple.get(1).and_then(Value::as_str) == Some(prompt_id) {
                            return Ok(true);
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    pub fn poll_until_done<F>(
        &self,
        prompt_id: &str,
        output_node: Option<&str>,
        poll_interval_ms: u64,
        timeout_ms: u64,
        should_abort: F,
    ) -> Result<Vec<ComfyImageOutput>>
    where
        F: FnMut() -> bool,
    {
        let mut no_ws = None;
        self.wait_for_prompt_done(
            &mut no_ws,
            prompt_id,
            output_node,
            16,
            poll_interval_ms,
            timeout_ms,
            should_abort,
            |_| {},
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn wait_for_prompt_done<F, P>(
        &self,
        ws: &mut Option<ComfyWsStream>,
        prompt_id: &str,
        output_node: Option<&str>,
        max_images: usize,
        poll_interval_ms: u64,
        timeout_ms: u64,
        mut should_abort: F,
        mut on_progress: P,
    ) -> Result<Vec<ComfyImageOutput>>
    where
        F: FnMut() -> bool,
        P: FnMut(ComfyProgressEvent),
    {
        let start = Instant::now();
        let deadline = Duration::from_millis(timeout_ms.max(1_000));
        let interval = Duration::from_millis(poll_interval_ms.clamp(50, 10_000));
        let mut last_http_check = Instant::now();

        if ws.is_some() {
            match self.fetch_history_once_with_limit(prompt_id, output_node, max_images)? {
                ComfyHistoryPoll::Completed(images) => return Ok(images),
                ComfyHistoryPoll::Error(messages) => {
                    return Err(UibeniError::Backend {
                        backend: "comfyui",
                        code: "COMFYUI_EXECUTION_FAILED".to_string(),
                        message: if messages.is_empty() {
                            "ComfyUI execution failed".to_string()
                        } else {
                            messages.join("; ")
                        },
                        uncertain: false,
                    });
                }
                ComfyHistoryPoll::Pending => {}
            }
        }

        loop {
            if should_abort() {
                let _ = self.cancel_prompt(prompt_id);
                return Err(UibeniError::Backend {
                    backend: "comfyui",
                    code: "COMFYUI_CANCELLED".to_string(),
                    message: format!("job '{prompt_id}' cancelled"),
                    uncertain: false,
                });
            }
            if start.elapsed() >= deadline {
                return Err(UibeniError::Backend {
                    backend: "comfyui",
                    code: "COMFYUI_TIMEOUT".to_string(),
                    message: format!("ComfyUI job '{prompt_id}' timed out after {timeout_ms}ms"),
                    uncertain: true,
                });
            }

            if let Some(stream) = ws.as_mut() {
                let mut check_history_now = false;
                match stream.read_json() {
                    WsReadOutcome::Json(msg) => {
                        let msg_type = msg.get("type").and_then(Value::as_str).unwrap_or("");
                        let data = msg.get("data").and_then(Value::as_object);
                        let msg_pid = data
                            .and_then(|d| d.get("prompt_id"))
                            .and_then(Value::as_str);
                        let matches_prompt = msg_pid.is_none() || msg_pid == Some(prompt_id);

                        if matches_prompt {
                            match msg_type {
                                "progress" => {
                                    if let Some(d) = data {
                                        let value =
                                            d.get("value").and_then(Value::as_u64).unwrap_or(0)
                                                as u32;
                                        let max =
                                            d.get("max").and_then(Value::as_u64).unwrap_or(0)
                                                as u32;
                                        let node = d
                                            .get("node")
                                            .and_then(Value::as_str)
                                            .map(String::from);
                                        on_progress(ComfyProgressEvent {
                                            prompt_id: prompt_id.to_string(),
                                            node,
                                            value,
                                            max,
                                        });
                                    }
                                }
                                "executing" => {
                                    let node_is_null = data
                                        .and_then(|d| d.get("node"))
                                        .map(Value::is_null)
                                        .unwrap_or(false);
                                    if msg_pid == Some(prompt_id) && node_is_null {
                                        check_history_now = true;
                                    }
                                }
                                "executed" => {
                                    if msg_pid == Some(prompt_id) {
                                        check_history_now = true;
                                    }
                                }
                                "execution_error" if msg_pid == Some(prompt_id) => {
                                    let detail = data
                                        .and_then(|d| {
                                            d.get("exception_message").and_then(Value::as_str)
                                        })
                                        .unwrap_or("ComfyUI execution failed")
                                        .to_string();
                                    return Err(UibeniError::Backend {
                                        backend: "comfyui",
                                        code: "COMFYUI_EXECUTION_FAILED".to_string(),
                                        message: detail,
                                        uncertain: false,
                                    });
                                }
                                _ => {}
                            }
                        }
                    }
                    WsReadOutcome::Timeout => {
                        if last_http_check.elapsed() >= Duration::from_secs(3) {
                            check_history_now = true;
                        }
                    }
                    WsReadOutcome::Closed => {
                        *ws = None;
                        check_history_now = true;
                    }
                }

                if check_history_now {
                    last_http_check = Instant::now();
                    match self.fetch_history_once_with_limit(prompt_id, output_node, max_images)? {
                        ComfyHistoryPoll::Completed(images) => return Ok(images),
                        ComfyHistoryPoll::Error(messages) => {
                            return Err(UibeniError::Backend {
                                backend: "comfyui",
                                code: "COMFYUI_EXECUTION_FAILED".to_string(),
                                message: if messages.is_empty() {
                                    "ComfyUI execution failed".to_string()
                                } else {
                                    messages.join("; ")
                                },
                                uncertain: false,
                            });
                        }
                        ComfyHistoryPoll::Pending => {}
                    }
                }
                continue;
            }

            match self.fetch_history_once_with_limit(prompt_id, output_node, max_images)? {
                ComfyHistoryPoll::Completed(images) => return Ok(images),
                ComfyHistoryPoll::Error(messages) => {
                    return Err(UibeniError::Backend {
                        backend: "comfyui",
                        code: "COMFYUI_EXECUTION_FAILED".to_string(),
                        message: if messages.is_empty() {
                            "ComfyUI execution failed".to_string()
                        } else {
                            messages.join("; ")
                        },
                        uncertain: false,
                    });
                }
                ComfyHistoryPoll::Pending => {
                    if start.elapsed() >= deadline {
                        return Err(UibeniError::Backend {
                            backend: "comfyui",
                            code: "COMFYUI_TIMEOUT".to_string(),
                            message: format!(
                                "ComfyUI job '{prompt_id}' timed out after {timeout_ms}ms"
                            ),
                            uncertain: true,
                        });
                    }
                    thread::sleep(interval);
                }
            }
        }
    }

    // https://github.com/comfyanonymous/ComfyUI/blob/v0.46.0/server.py#L1036-L1079 (2026-11-20):
    // POST /api/jobs/{id}/cancel interrupts running or dequeues pending jobs; older builds fall back to POST /queue.
    pub fn cancel_prompt(&self, prompt_id: &str) -> Result<ComfyCancelResult> {
        let mut result = ComfyCancelResult {
            targeted: false,
            removed_from_queue: false,
        };
        let encoded_id = percent_encode_segment(prompt_id);
        let cancel_url = self.url(&format!("api/jobs/{encoded_id}/cancel"));
        let mut req = self
            .agent
            .post(&cancel_url)
            .header("Content-Type", "application/json");
        if let Some(ref auth) = self.auth_header {
            req = req.header("Authorization", auth);
        }
        if let Ok(resp) = req.send(b"{}") {
            let status = resp.status().as_u16();
            if (200..300).contains(&status) {
                if let Ok(body) = resp.into_body().with_config().limit(65_536).read_to_vec() {
                    if let Ok(val) = serde_json::from_slice::<Value>(&body) {
                        result.targeted =
                            val.get("cancelled").and_then(Value::as_bool).unwrap_or(false);
                    }
                }
                return Ok(result);
            }
            if status != 404 && status != 405 {
                return Ok(result);
            }
        } else {
            return Ok(result);
        }

        let queue_url = self.url("queue");
        let payload = serde_json::to_vec(&json!({ "delete": [prompt_id] }))?;
        let mut req = self
            .agent
            .post(&queue_url)
            .header("Content-Type", "application/json");
        if let Some(ref auth) = self.auth_header {
            req = req.header("Authorization", auth);
        }
        if let Ok(resp) = req.send(&payload) {
            result.removed_from_queue = (200..300).contains(&resp.status().as_u16());
        }
        Ok(result)
    }
}

fn collect_output_files(output_val: &Value, files: &mut Vec<(String, String, String)>) {
    for key in ["images", "webp", "gifs"] {
        if let Some(imgs) = output_val.get(key).and_then(Value::as_array) {
            for img in imgs {
                if let Some(filename) = img
                    .get("filename")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    files.push((
                        filename.to_string(),
                        img.get("subfolder")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        img.get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("output")
                            .to_string(),
                    ));
                }
            }
        }
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn build_multipart_image(boundary: &str, filename: &str, mime: &str, bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(bytes.len() + 512);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"overwrite\"\r\n\r\ntrue\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"type\"\r\n\r\ninput\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

// ComfyUI V1 schema returns `[["opt1", ...], {...}]`; V3 schema (v0.46+) returns `["COMBO", {"options": ["opt1", ...]}]`.
pub fn extract_comfy_input_choices(
    object_info: &serde_json::Map<String, Value>,
    node_class: &str,
    field: &str,
) -> Vec<String> {
    let Some(spec) = object_info
        .get(node_class)
        .and_then(|n| n.get("input"))
        .and_then(|i| i.get("required"))
        .and_then(|r| r.get(field))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let arr = spec
        .first()
        .and_then(Value::as_array)
        .or_else(|| {
            spec.get(1)
                .and_then(|meta| meta.get("options"))
                .and_then(Value::as_array)
        });
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect()
}

fn extract_comfy_error_summary(body: &[u8]) -> Option<String> {
    let val = serde_json::from_slice::<Value>(body).ok()?;
    let mut parts = Vec::new();
    if let Some(err) = val.get("error").and_then(Value::as_object) {
        if let Some(msg) = err.get("message").and_then(Value::as_str) {
            parts.push(msg.to_string());
        }
        if let Some(det) = err.get("details").and_then(Value::as_str) {
            if !det.is_empty() {
                parts.push(det.to_string());
            }
        }
    }
    if let Some(node_errors) = val.get("node_errors").and_then(Value::as_object) {
        for (node_id, entry) in node_errors.iter().take(5) {
            let class_type = entry
                .get("class_type")
                .and_then(Value::as_str)
                .unwrap_or("node");
            if let Some(errs) = entry.get("errors").and_then(Value::as_array) {
                for item in errs.iter().take(3) {
                    if let Some(msg) = item.get("message").and_then(Value::as_str) {
                        let details = item
                            .get("details")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if details.is_empty() {
                            parts.push(format!("node {node_id} ({class_type}): {msg}"));
                        } else {
                            parts.push(format!("node {node_id} ({class_type}): {msg} - {details}"));
                        }
                    }
                }
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("; ").chars().take(600).collect())
    }
}

fn extract_status_messages(status_obj: &serde_json::Map<String, Value>) -> Vec<String> {
    let Some(msgs) = status_obj.get("messages").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in msgs.iter().take(20) {
        let Some(pair) = entry.as_array() else {
            continue;
        };
        if pair.len() < 2 {
            continue;
        }
        let kind = pair[0].as_str().unwrap_or("");
        if kind != "execution_error" && kind != "execution_interrupted" {
            continue;
        }
        if let Some(detail) = pair[1].as_object() {
            let mut bits = Vec::new();
            for key in ["node_type", "exception_type", "exception_message"] {
                if let Some(s) = detail.get(key).and_then(Value::as_str) {
                    if !s.trim().is_empty() {
                        bits.push(s.trim().to_string());
                    }
                }
            }
            if !bits.is_empty() {
                out.push(bits.join(": "));
                continue;
            }
        }
        out.push(kind.to_string());
    }
    out
}

fn percent_encode_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}
