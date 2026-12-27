use crate::{
    error::{Result, UibeniError},
    novelai::detect_image_ext,
    store::{runtime_dir, AtelierStore},
};
use image::{DynamicImage, GenericImageView};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    net::{TcpStream, ToSocketAddrs},
    path::Path,
    sync::{OnceLock, RwLock},
    thread,
    time::{Duration, Instant},
};
use tungstenite::{
    client::IntoClientRequest,
    http::{header::HeaderValue, Uri},
    stream::MaybeTlsStream,
    Message, WebSocket,
};
use ureq::{
    tls::{RootCerts, TlsConfig, TlsProvider},
    Agent,
};

const MAX_OBJECT_INFO_BYTES: u64 = 64 * 1024 * 1024;
const MAX_JSON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
const UPLOAD_CACHE_FILENAME: &str = "upload-cache.json";
const OBJECT_INFO_CACHE_TTL: Duration = Duration::from_secs(300);

#[derive(Default)]
struct ObjectInfoCacheEntry {
    full_map: Option<(Instant, serde_json::Map<String, Value>)>,
    per_class: HashMap<String, (Instant, Option<Value>)>,
}

fn object_info_cache() -> &'static RwLock<HashMap<String, ObjectInfoCacheEntry>> {
    static CACHE: OnceLock<RwLock<HashMap<String, ObjectInfoCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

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
    pub decoded: Option<DynamicImage>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComfyWaitAbort {
    None,
    Cancelled,
    LeaseLost,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComfyProgressEvent {
    pub prompt_id: String,
    pub node: Option<String>,
    pub value: u32,
    pub max: u32,
}

#[derive(Debug, Clone)]
pub struct ComfyPreviewFrame {
    pub mime: String,
    pub bytes: Vec<u8>,
}

pub struct ComfyWsStream {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
}

enum WsReadOutcome {
    Json(Value),
    Preview(ComfyPreviewFrame),
    Timeout,
    Closed,
}

// ComfyUI WS binary preview framing (server.py BinaryEventTypes):
// type 1 (PREVIEW_IMAGE): [u32 BE type=1][u32 BE fmt (1=JPEG,2=PNG)][image bytes]
// type 4 (PREVIEW_IMAGE_WITH_METADATA): [u32 BE type=4][u32 BE meta_len][meta json][image bytes]
pub fn parse_comfy_binary_preview(data: &[u8]) -> Option<ComfyPreviewFrame> {
    if data.len() < 12 {
        return None;
    }
    let event_type = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    match event_type {
        1 => {
            let fmt = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
            let payload = &data[8..];
            if payload.is_empty() {
                return None;
            }
            let mime = match fmt {
                1 => "image/jpeg",
                2 => "image/png",
                _ => match detect_image_ext(payload) {
                    Some("png") => "image/png",
                    Some("webp") => "image/webp",
                    Some("jpg") => "image/jpeg",
                    _ => return None,
                },
            };
            Some(ComfyPreviewFrame {
                mime: mime.to_string(),
                bytes: payload.to_vec(),
            })
        }
        4 => {
            let meta_len = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
            let payload_start = 8usize.checked_add(meta_len)?;
            if payload_start >= data.len() {
                return None;
            }
            let payload = &data[payload_start..];
            let mime = match detect_image_ext(payload) {
                Some("png") => "image/png",
                Some("webp") => "image/webp",
                Some("jpg") => "image/jpeg",
                _ => return None,
            };
            Some(ComfyPreviewFrame {
                mime: mime.to_string(),
                bytes: payload.to_vec(),
            })
        }
        _ => None,
    }
}

impl ComfyWsStream {
    fn read_next(&mut self) -> WsReadOutcome {
        loop {
            match self.socket.read() {
                Ok(Message::Text(text)) => {
                    if let Ok(val) = serde_json::from_str::<Value>(text.as_str()) {
                        return WsReadOutcome::Json(val);
                    }
                }
                Ok(Message::Binary(bin)) => {
                    if let Some(frame) = parse_comfy_binary_preview(bin.as_ref()) {
                        return WsReadOutcome::Preview(frame);
                    }
                }
                Ok(Message::Ping(payload)) => {
                    let _ = self.socket.send(Message::Pong(payload));
                }
                Ok(Message::Close(_)) => return WsReadOutcome::Closed,
                Ok(Message::Pong(_) | Message::Frame(_)) => continue,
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
    default_timeout_ms: u64,
}

impl ComfyUiClient {
    pub fn new(base_url: String, auth_header: Option<String>, timeout_ms: u64) -> Self {
        Self::new_with_connect_timeout(base_url, auth_header, 10_000, timeout_ms)
    }

    pub fn new_with_connect_timeout(
        base_url: String,
        auth_header: Option<String>,
        connect_timeout_ms: u64,
        timeout_ms: u64,
    ) -> Self {
        let tls_config = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let config = Agent::config_builder()
            .tls_config(tls_config)
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_millis(connect_timeout_ms.max(500))))
            .timeout_global(Some(Duration::from_millis(timeout_ms.max(1_000))))
            .build();
        Self {
            agent: config.into(),
            base_url: base_url.trim_end_matches('/').to_string(),
            auth_header,
            default_timeout_ms: timeout_ms.max(1_000),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{}", self.base_url, path.trim_start_matches('/'))
    }

    fn get_bytes(&self, path: &str, limit: u64) -> Result<(u16, Vec<u8>)> {
        self.get_bytes_with_timeout(path, limit, self.default_timeout_ms)
    }

    fn get_bytes_with_timeout(
        &self,
        path: &str,
        limit: u64,
        timeout_ms: u64,
    ) -> Result<(u16, Vec<u8>)> {
        let url = self.url(path);
        let mut req = self
            .agent
            .get(&url)
            .config()
            .timeout_global(Some(Duration::from_millis(timeout_ms.max(1_000))))
            .build();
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

    pub fn invalidate_object_info_cache(&self) {
        if let Ok(mut guard) = object_info_cache().write() {
            guard.remove(&self.base_url);
        }
    }

    pub fn fetch_object_info_map(&self) -> Result<serde_json::Map<String, Value>> {
        self.fetch_object_info_map_with_options(false)
    }

    pub fn fetch_object_info_map_with_options(
        &self,
        bypass_cache: bool,
    ) -> Result<serde_json::Map<String, Value>> {
        if bypass_cache {
            self.invalidate_object_info_cache();
        } else if let Ok(guard) = object_info_cache().read() {
            if let Some(entry) = guard.get(&self.base_url) {
                if let Some((at, ref map)) = entry.full_map {
                    if at.elapsed() < OBJECT_INFO_CACHE_TTL {
                        return Ok(map.clone());
                    }
                }
            }
        }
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
            Value::Object(map) => {
                if let Ok(mut guard) = object_info_cache().write() {
                    let entry = guard.entry(self.base_url.clone()).or_default();
                    entry.full_map = Some((Instant::now(), map.clone()));
                }
                Ok(map)
            }
            _ => Err(UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_RESPONSE_INVALID".to_string(),
                message: "/object_info root is not an object".to_string(),
                uncertain: false,
            }),
        }
    }

    /// Targeted `/object_info/{node_class}` fetcher with TTL cache and automatic
    /// fallback to full `/object_info` when a server does not expose per-node endpoints.
    pub fn fetch_object_info_for_classes(
        &self,
        classes: &[String],
    ) -> Result<serde_json::Map<String, Value>> {
        self.fetch_object_info_for_classes_with_options(classes, false)
    }

    pub fn fetch_object_info_for_classes_with_options(
        &self,
        classes: &[String],
        bypass_cache: bool,
    ) -> Result<serde_json::Map<String, Value>> {
        if classes.is_empty() {
            return Ok(serde_json::Map::new());
        }

        let mut unique: Vec<String> = Vec::new();
        for c in classes {
            let trimmed = c.trim();
            if !trimmed.is_empty() && !unique.iter().any(|u| u == trimmed) {
                unique.push(trimmed.to_string());
            }
        }

        let mut result = serde_json::Map::new();
        let mut missing = Vec::new();
        if bypass_cache {
            self.invalidate_object_info_cache();
            missing = unique.clone();
        } else if let Ok(guard) = object_info_cache().read() {
            if let Some(entry) = guard.get(&self.base_url) {
                if let Some((at, ref full)) = entry.full_map {
                    if at.elapsed() < OBJECT_INFO_CACHE_TTL {
                        for cls in &unique {
                            if let Some(v) = full.get(cls) {
                                result.insert(cls.clone(), v.clone());
                            }
                        }
                        return Ok(result);
                    }
                }
                for cls in &unique {
                    if let Some((at, ref val_opt)) = entry.per_class.get(cls) {
                        if at.elapsed() < OBJECT_INFO_CACHE_TTL {
                            if let Some(v) = val_opt {
                                result.insert(cls.clone(), v.clone());
                            }
                            continue;
                        }
                    }
                    missing.push(cls.clone());
                }
            } else {
                missing = unique.clone();
            }
        } else {
            missing = unique.clone();
        }

        if missing.is_empty() {
            return Ok(result);
        }

        // Probe per-node endpoints in parallel; fall back to full /object_info on 404/405.
        enum SingleFetch {
            Found(String, Option<Value>),
            UnsupportedEndpoint,
        }

        let fetched: Vec<Result<SingleFetch>> = missing
            .par_iter()
            .map(|cls| {
                let encoded = percent_encode_segment(cls);
                let (status, body) =
                    self.get_bytes(&format!("object_info/{encoded}"), MAX_JSON_BYTES)?;
                if status == 404 || status == 405 {
                    return Ok(SingleFetch::UnsupportedEndpoint);
                }
                if !(200..300).contains(&status) {
                    return Err(UibeniError::Backend {
                        backend: "comfyui",
                        code: "COMFYUI_HTTP_ERROR".to_string(),
                        message: format!("GET /object_info/{cls} returned HTTP {status}"),
                        uncertain: false,
                    });
                }
                let parsed: Value =
                    serde_json::from_slice(&body).map_err(|err| UibeniError::Backend {
                        backend: "comfyui",
                        code: "COMFYUI_RESPONSE_INVALID".to_string(),
                        message: err.to_string(),
                        uncertain: false,
                    })?;
                let node_val = parsed.get(cls).cloned();
                Ok(SingleFetch::Found(cls.clone(), node_val))
            })
            .collect();

        let mut need_full_fallback = false;
        let mut updates: Vec<(String, Option<Value>)> = Vec::new();
        for item in fetched {
            match item? {
                SingleFetch::Found(cls, val_opt) => {
                    if let Some(ref v) = val_opt {
                        result.insert(cls.clone(), v.clone());
                    }
                    updates.push((cls, val_opt));
                }
                SingleFetch::UnsupportedEndpoint => {
                    need_full_fallback = true;
                    break;
                }
            }
        }

        if need_full_fallback {
            let full = self.fetch_object_info_map_with_options(bypass_cache)?;
            for cls in &unique {
                if let Some(v) = full.get(cls) {
                    result.insert(cls.clone(), v.clone());
                }
            }
            return Ok(result);
        }

        if let Ok(mut guard) = object_info_cache().write() {
            let entry = guard.entry(self.base_url.clone()).or_default();
            let now = Instant::now();
            for (cls, val_opt) in updates {
                entry.per_class.insert(cls, (now, val_opt));
            }
        }

        Ok(result)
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
        let is_wss = self.base_url.starts_with("https://");
        let ws_base = if is_wss {
            let rest = self.base_url.strip_prefix("https://")?;
            format!("wss://{rest}")
        } else {
            let rest = self.base_url.strip_prefix("http://")?;
            format!("ws://{rest}")
        };
        let ws_url = format!(
            "{ws_base}/ws?clientId={}",
            percent_encode_segment(client_id)
        );
        let uri: Uri = ws_url.parse().ok()?;
        let host = uri.host()?;
        let port = uri.port_u16().unwrap_or(if is_wss { 443 } else { 80 });
        let connect_timeout = Duration::from_secs(3);
        let mut tcp_opt = None;
        for addr in (host, port).to_socket_addrs().ok()? {
            if let Ok(stream) = TcpStream::connect_timeout(&addr, connect_timeout) {
                tcp_opt = Some(stream);
                break;
            }
        }
        let tcp = tcp_opt?;
        let _ = tcp.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(5)));
        let mut req = ws_url.into_client_request().ok()?;
        if let Some(ref auth) = self.auth_header {
            if let Ok(val) = HeaderValue::from_str(auth) {
                req.headers_mut()
                    .insert(tungstenite::http::header::AUTHORIZATION, val);
            }
        }
        let (socket, _) = tungstenite::client_tls_with_config(req, tcp, None, None).ok()?;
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
        self.upload_image_bytes_cached(store, local_path, &bytes)
    }

    pub(crate) fn upload_image_bytes_cached(
        &self,
        store: &AtelierStore,
        local_path: &Path,
        bytes: &[u8],
    ) -> Result<String> {
        let hash = sha256_hex(bytes);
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
                if let Ok(legacy_map) =
                    serde_json::from_str::<BTreeMap<String, UploadCacheEntry>>(&raw)
                {
                    if let Some(hit) = legacy_map.get(&cache_key) {
                        let _ = store.put_upload_cache(&cache_key, &hit.name, &hit.subfolder);
                        return Ok(hit.remote_ref());
                    }
                }
            }
        }

        let ext = detect_image_ext(bytes)
            .or_else(|| {
                local_path.extension().and_then(|e| e.to_str()).map(|e| {
                    match e.to_ascii_lowercase().as_str() {
                        "jpeg" => "jpg",
                        "webp" => "webp",
                        _ => "png",
                    }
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
        let multipart = build_multipart_image(&boundary, &remote_filename, mime, bytes);

        let url = self.url("upload/image");
        let mut req = self.agent.post(&url).header(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        );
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
        let parsed: Value =
            serde_json::from_slice(&resp_body).map_err(|err| UibeniError::Backend {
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

        let mut req = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json");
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

        let final_outputs: Vec<_> = files
            .iter()
            .filter(|(_, _, t)| t == "output")
            .cloned()
            .collect();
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

        let limit = max_images.clamp(1, crate::profile::comfyui::MAX_BATCH_SIZE as usize);
        let to_fetch: Vec<(String, String, String)> = selected.into_iter().take(limit).collect();

        let download_one = |(filename, subfolder, img_type): (String, String, String)| -> Result<ComfyImageOutput> {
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
            Ok(ComfyImageOutput {
                filename,
                ext: ext.to_string(),
                bytes: v_bytes,
                width,
                height,
                decoded: Some(decoded),
            })
        };

        let images: Vec<ComfyImageOutput> = if to_fetch.len() > 1 {
            to_fetch
                .into_par_iter()
                .map(download_one)
                .collect::<Result<Vec<_>>>()?
        } else {
            to_fetch
                .into_iter()
                .map(download_one)
                .collect::<Result<Vec<_>>>()?
        };

        Ok(ComfyHistoryPoll::Completed(images))
    }

    pub fn is_prompt_in_queue(&self, prompt_id: &str) -> Result<bool> {
        let (status, body) = self.get_bytes("queue", MAX_JSON_BYTES)?;
        if !(200..300).contains(&status) {
            return Err(UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_HTTP_ERROR".to_string(),
                message: format!("GET /queue returned HTTP {status}"),
                uncertain: true,
            });
        }
        let parsed: Value = serde_json::from_slice(&body)?;
        for key in ["queue_running", "queue_pending"] {
            let invalid = || UibeniError::Backend {
                backend: "comfyui",
                code: "COMFYUI_RESPONSE_INVALID".to_string(),
                message: format!("GET /queue returned invalid or missing {key}"),
                uncertain: true,
            };
            let entries = parsed
                .get(key)
                .and_then(Value::as_array)
                .ok_or_else(invalid)?;
            for entry in entries {
                if entry.get(1).and_then(Value::as_str).ok_or_else(invalid)? == prompt_id {
                    return Ok(true);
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
        mut should_abort: F,
    ) -> Result<Vec<ComfyImageOutput>>
    where
        F: FnMut() -> bool,
    {
        let mut no_ws = None;
        self.wait_for_prompt_done_with_preview(
            &mut no_ws,
            prompt_id,
            output_node,
            16,
            poll_interval_ms,
            timeout_ms,
            || {
                if should_abort() {
                    ComfyWaitAbort::Cancelled
                } else {
                    ComfyWaitAbort::None
                }
            },
            |_| {},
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
        on_progress: P,
    ) -> Result<Vec<ComfyImageOutput>>
    where
        F: FnMut() -> bool,
        P: FnMut(ComfyProgressEvent),
    {
        self.wait_for_prompt_done_with_preview(
            ws,
            prompt_id,
            output_node,
            max_images,
            poll_interval_ms,
            timeout_ms,
            || {
                if should_abort() {
                    ComfyWaitAbort::Cancelled
                } else {
                    ComfyWaitAbort::None
                }
            },
            on_progress,
            |_| {},
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn wait_for_prompt_done_with_preview<F, P, V>(
        &self,
        ws: &mut Option<ComfyWsStream>,
        prompt_id: &str,
        output_node: Option<&str>,
        max_images: usize,
        poll_interval_ms: u64,
        timeout_ms: u64,
        mut check_abort: F,
        mut on_progress: P,
        mut on_preview: V,
    ) -> Result<Vec<ComfyImageOutput>>
    where
        F: FnMut() -> ComfyWaitAbort,
        P: FnMut(ComfyProgressEvent),
        V: FnMut(ComfyPreviewFrame),
    {
        let start = Instant::now();
        let deadline = Duration::from_millis(timeout_ms.max(1_000));
        let interval = Duration::from_millis(poll_interval_ms.clamp(50, 10_000));
        let mut last_http_check = Instant::now();
        let mut last_abort_check = Instant::now() - Duration::from_secs(1);

        let handle_abort = |reason: ComfyWaitAbort| -> Result<()> {
            match reason {
                ComfyWaitAbort::None => Ok(()),
                ComfyWaitAbort::Cancelled => {
                    let _ = self.cancel_prompt(prompt_id);
                    Err(UibeniError::Backend {
                        backend: "comfyui",
                        code: "COMFYUI_CANCELLED".to_string(),
                        message: format!("job '{prompt_id}' cancelled"),
                        uncertain: false,
                    })
                }
                ComfyWaitAbort::LeaseLost => Err(UibeniError::Backend {
                    backend: "comfyui",
                    code: "WORKER_LEASE_LOST".to_string(),
                    message: format!("worker lease lost while awaiting '{prompt_id}'"),
                    uncertain: true,
                }),
            }
        };

        handle_abort(check_abort())?;

        if ws.is_some() {
            match self.fetch_history_once_with_limit(prompt_id, output_node, max_images)? {
                ComfyHistoryPoll::Completed(images) => return Ok(images),
                ComfyHistoryPoll::Error(messages) => {
                    handle_abort(check_abort())?;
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
            if last_abort_check.elapsed() >= Duration::from_millis(250) {
                last_abort_check = Instant::now();
                handle_abort(check_abort())?;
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
                match stream.read_next() {
                    WsReadOutcome::Preview(frame) => {
                        on_preview(frame);
                    }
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
                                        let max = d.get("max").and_then(Value::as_u64).unwrap_or(0)
                                            as u32;
                                        let node =
                                            d.get("node").and_then(Value::as_str).map(String::from);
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
                                    handle_abort(check_abort())?;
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
                            handle_abort(check_abort())?;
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
                    handle_abort(check_abort())?;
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
                        result.targeted = val
                            .get("cancelled")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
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
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"type\"\r\n\r\ninput\r\n")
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
    let arr = spec.first().and_then(Value::as_array).or_else(|| {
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
                        let details = item.get("details").and_then(Value::as_str).unwrap_or("");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comfy_ws_binary_preview_v1_and_v4() {
        let mut frame1 = Vec::new();
        frame1.extend_from_slice(&1u32.to_be_bytes());
        frame1.extend_from_slice(&1u32.to_be_bytes());
        frame1.extend_from_slice(b"\xFF\xD8\xFF\xE0jpeg-data");
        let parsed1 = parse_comfy_binary_preview(&frame1).unwrap();
        assert_eq!(parsed1.mime, "image/jpeg");
        assert!(parsed1.bytes.starts_with(b"\xFF\xD8\xFF"));

        let meta = br#"{"image_type":"image/png"}"#;
        let mut frame4 = Vec::new();
        frame4.extend_from_slice(&4u32.to_be_bytes());
        frame4.extend_from_slice(&(meta.len() as u32).to_be_bytes());
        frame4.extend_from_slice(meta);
        frame4.extend_from_slice(b"\x89PNG\r\n\x1a\npng-data");
        let parsed4 = parse_comfy_binary_preview(&frame4).unwrap();
        assert_eq!(parsed4.mime, "image/png");
        assert!(parsed4.bytes.starts_with(b"\x89PNG"));
    }
}
