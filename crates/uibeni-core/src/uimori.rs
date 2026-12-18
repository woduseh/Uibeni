use crate::{
    config::{validate_env_name, validate_http_base_url},
    error::{Result, UibeniError},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, env, time::Duration};
use ureq::{
    tls::{RootCerts, TlsConfig, TlsProvider},
    Agent,
};

pub const DEFAULT_UIMORI_URL: &str = "http://127.0.0.1:4310";
pub const DEFAULT_UIMORI_TOKEN_ENV: &str = "UIMORI_ACCESS_TOKEN";
const MAX_UIMORI_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UimoriUploadReceipt {
    pub upload_id: String,
    pub bytes: usize,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UimoriSessionStatus {
    pub url: String,
    pub reachable: bool,
    pub auth_required: bool,
    pub authenticated: bool,
    pub token_env: String,
    pub token_configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn env_or_winreg(name: &str) -> Option<String> {
    let key = name.trim();
    if key.is_empty() || key.contains('\0') {
        return None;
    }
    if let Ok(val) = env::var(key) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    winreg_env_var(key)
}

pub fn resolve_uimori_url(explicit_url: Option<&str>) -> Result<String> {
    let raw = explicit_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| env_or_winreg("UIMORI_URL"))
        .or_else(|| env_or_winreg("UIMORI_PUBLIC_ORIGIN"))
        .unwrap_or_else(|| DEFAULT_UIMORI_URL.to_string());
    validate_http_base_url(&raw)
}

pub fn resolve_uimori_token(token_env_name: Option<&str>) -> Result<(Option<String>, String)> {
    let env_name = token_env_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_UIMORI_TOKEN_ENV);
    validate_env_name(env_name)?;
    Ok((env_or_winreg(env_name), env_name.to_string()))
}

fn extract_origin(base_url: &str) -> Result<String> {
    let trimmed = validate_http_base_url(base_url)?;
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(UibeniError::Export(format!(
            "invalid Uimori URL: '{base_url}'"
        )));
    };
    let host = rest.split('/').next().unwrap_or("");
    Ok(format!("{scheme}://{host}"))
}

struct HttpBytesResponse {
    status: u16,
    body: Vec<u8>,
}

pub struct UimoriUploadClient {
    agent: Agent,
    base: String,
    origin: String,
    cookies: BTreeMap<String, String>,
    owns_session: bool,
}

impl UimoriUploadClient {
    pub fn new(base_url: &str, connect_timeout_ms: u64, timeout_ms: u64) -> Result<Self> {
        let base = validate_http_base_url(base_url)?;
        let origin = extract_origin(&base)?;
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
        Ok(Self {
            agent: config.into(),
            base,
            origin,
            cookies: BTreeMap::new(),
            owns_session: false,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    fn capture_cookie(&mut self, resp: &ureq::http::Response<ureq::Body>) {
        for val in resp.headers().get_all("set-cookie") {
            if let Ok(s) = val.to_str() {
                if let Some(pair) = s.split(';').next() {
                    if let Some((k, v)) = pair.trim().split_once('=') {
                        let key = k.trim();
                        if !key.is_empty() {
                            self.cookies.insert(key.to_string(), v.trim().to_string());
                        }
                    }
                }
            }
        }
    }

    fn cookie_header(&self) -> Option<String> {
        if self.cookies.is_empty() {
            return None;
        }
        Some(
            self.cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }

    fn get_bytes(&mut self, path: &str) -> Result<HttpBytesResponse> {
        let url = format!("{}{path}", self.base);
        let mut req = self.agent.get(&url).header("Origin", &self.origin);
        if let Some(cookie) = self.cookie_header() {
            req = req.header("Cookie", &cookie);
        }
        let resp = req.call().map_err(|err| UibeniError::Backend {
            backend: "uimori",
            code: "UIMORI_UNREACHABLE".to_string(),
            message: format!("failed to reach Uimori at '{url}': {err}"),
            uncertain: false,
        })?;
        self.capture_cookie(&resp);
        let status = resp.status().as_u16();
        let body = resp
            .into_body()
            .with_config()
            .limit(MAX_UIMORI_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(|err| UibeniError::Backend {
                backend: "uimori",
                code: "UIMORI_READ_FAILED".to_string(),
                message: format!("failed to read Uimori response from '{url}': {err}"),
                uncertain: false,
            })?;
        Ok(HttpBytesResponse { status, body })
    }

    fn post_bytes(
        &mut self,
        path: &str,
        content_type: &str,
        payload: &[u8],
    ) -> Result<HttpBytesResponse> {
        let url = format!("{}{path}", self.base);
        let mut req = self
            .agent
            .post(&url)
            .header("Origin", &self.origin)
            .header("Content-Type", content_type);
        if let Some(cookie) = self.cookie_header() {
            req = req.header("Cookie", &cookie);
        }
        let resp = req.send(payload).map_err(|err| UibeniError::Backend {
            backend: "uimori",
            code: "UIMORI_UNREACHABLE".to_string(),
            message: format!("failed to reach Uimori at '{url}': {err}"),
            uncertain: false,
        })?;
        self.capture_cookie(&resp);
        let status = resp.status().as_u16();
        let body = resp
            .into_body()
            .with_config()
            .limit(MAX_UIMORI_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(|err| UibeniError::Backend {
                backend: "uimori",
                code: "UIMORI_READ_FAILED".to_string(),
                message: format!("failed to read Uimori response from '{url}': {err}"),
                uncertain: false,
            })?;
        Ok(HttpBytesResponse { status, body })
    }

    fn post_json(&mut self, path: &str, payload: &Value) -> Result<HttpBytesResponse> {
        let bytes = serde_json::to_vec(payload)?;
        self.post_bytes(path, "application/json", &bytes)
    }

    pub fn ensure_authenticated(
        &mut self,
        access_token: Option<&str>,
        token_env: &str,
    ) -> Result<()> {
        let session_resp = self.get_bytes("/api/session")?;
        let session_json = parse_json_or_err(&session_resp, "session check")?;
        let required = session_json
            .get("required")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let authenticated = session_json
            .get("authenticated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if required && !authenticated {
            let token = access_token
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| UibeniError::Secret(format!(
                    "Uimori at '{}' requires authentication; set environment variable '{token_env}'",
                    self.base
                )))?;
            let login_resp = self.post_json("/api/session", &json!({ "token": token }))?;
            parse_json_or_err(&login_resp, "session login")?;
            self.owns_session = true;
        }
        Ok(())
    }

    pub fn probe_status(
        &mut self,
        access_token: Option<&str>,
        token_env: &str,
    ) -> UimoriSessionStatus {
        let token_configured = access_token.is_some_and(|t| !t.trim().is_empty());
        let session_resp = match self.get_bytes("/api/session") {
            Ok(resp) => resp,
            Err(err) => {
                return UimoriSessionStatus {
                    url: self.base.clone(),
                    reachable: false,
                    auth_required: false,
                    authenticated: false,
                    token_env: token_env.to_string(),
                    token_configured,
                    error: Some(err.to_string()),
                };
            }
        };
        let session_json = match parse_json_or_err(&session_resp, "session check") {
            Ok(val) => val,
            Err(err) => {
                return UimoriSessionStatus {
                    url: self.base.clone(),
                    reachable: false,
                    auth_required: false,
                    authenticated: false,
                    token_env: token_env.to_string(),
                    token_configured,
                    error: Some(err.to_string()),
                };
            }
        };
        let auth_required = session_json
            .get("required")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut authenticated = session_json
            .get("authenticated")
            .and_then(Value::as_bool)
            .unwrap_or(!auth_required);
        let mut error = None;
        if auth_required && !authenticated {
            if let Some(token) = access_token.map(str::trim).filter(|s| !s.is_empty()) {
                match self
                    .post_json("/api/session", &json!({ "token": token }))
                    .and_then(|resp| parse_json_or_err(&resp, "session login"))
                {
                    Ok(_) => {
                        self.owns_session = true;
                        authenticated = true;
                    }
                    Err(err) => {
                        error = Some(err.to_string());
                    }
                }
            }
        }
        UimoriSessionStatus {
            url: self.base.clone(),
            reachable: true,
            auth_required,
            authenticated,
            token_env: token_env.to_string(),
            token_configured,
            error,
        }
    }

    pub fn stage_upload(&mut self, payload: &[u8]) -> Result<UimoriUploadReceipt> {
        let resp = self.post_bytes("/api/uploads", "application/octet-stream", payload)?;
        let parsed = parse_json_or_err(&resp, "POST /api/uploads")?;
        let upload_id = parsed
            .get("uploadId")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                UibeniError::Export("Uimori /api/uploads response missing 'uploadId'".to_string())
            })?
            .to_string();
        let bytes = parsed
            .get("bytes")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(payload.len());
        let sha256 = parsed
            .get("sha256")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Ok(UimoriUploadReceipt {
            upload_id,
            bytes,
            sha256,
        })
    }

    fn logout_session(&mut self) {
        if !self.owns_session {
            return;
        }
        self.owns_session = false;
        let Some(cookie) = self.cookie_header() else {
            return;
        };
        let url = format!("{}/api/session", self.base);
        let _ = self
            .agent
            .delete(&url)
            .config()
            .timeout_global(Some(Duration::from_secs(5)))
            .build()
            .header("Origin", &self.origin)
            .header("Cookie", &cookie)
            .call();
        self.cookies.clear();
    }
}

impl Drop for UimoriUploadClient {
    fn drop(&mut self) {
        self.logout_session();
    }
}

fn parse_json_or_err(resp: &HttpBytesResponse, step: &str) -> Result<Value> {
    if resp.status == 401 {
        return Err(UibeniError::Backend {
            backend: "uimori",
            code: "HTTP_401".to_string(),
            message: format!("Uimori {step} unauthorized (HTTP 401); check access token"),
            uncertain: false,
        });
    }
    if !(200..300).contains(&resp.status) {
        let body_str = String::from_utf8_lossy(&resp.body);
        let detail = serde_json::from_str::<Value>(&body_str)
            .ok()
            .and_then(|v| {
                v.get("message")
                    .or_else(|| v.get("error"))
                    .or_else(|| v.get("code"))
                    .and_then(Value::as_str)
                    .map(String::from)
            })
            .unwrap_or_else(|| body_str.chars().take(240).collect());
        return Err(UibeniError::Backend {
            backend: "uimori",
            code: format!("HTTP_{}", resp.status),
            message: format!("Uimori {step} failed (HTTP {}): {detail}", resp.status),
            uncertain: false,
        });
    }
    Ok(serde_json::from_slice(&resp.body)?)
}

#[cfg(windows)]
fn winreg_env_var(name: &str) -> Option<String> {
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr};

    const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
    const HKEY_LOCAL_MACHINE: isize = 0x8000_0002u32 as i32 as isize;
    const REG_EXPAND_SZ: u32 = 2;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    const RRF_RT_REG_EXPAND_SZ: u32 = 0x0000_0004;
    const RRF_NOEXPAND: u32 = 0x1000_0000;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_MORE_DATA: i32 = 234;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: isize,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut core::ffi::c_void,
            pcb_data: *mut u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn ExpandEnvironmentStringsW(lp_src: *const u16, lp_dst: *mut u16, n_size: u32) -> u32;
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn expand_env_strings(raw: &str) -> String {
        let src_w = to_wide_null(raw);
        let needed = unsafe { ExpandEnvironmentStringsW(src_w.as_ptr(), ptr::null_mut(), 0) };
        if needed == 0 {
            return raw.to_string();
        }
        let mut dst = vec![0u16; needed as usize];
        let written =
            unsafe { ExpandEnvironmentStringsW(src_w.as_ptr(), dst.as_mut_ptr(), needed) };
        if written == 0 || (written as usize) > dst.len() {
            return raw.to_string();
        }
        let slice = &dst[..written as usize];
        let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        let expanded = String::from_utf16_lossy(&slice[..end]);
        let trimmed = expanded.trim();
        if trimmed.is_empty() {
            raw.to_string()
        } else {
            trimmed.to_string()
        }
    }

    fn query_value(
        hkey: isize,
        subkey_w: &[u16],
        name_w: &[u16],
        flags: u32,
    ) -> Option<(u32, String)> {
        let mut reg_type: u32 = 0;
        let mut byte_len: u32 = 0;
        let status = unsafe {
            RegGetValueW(
                hkey,
                subkey_w.as_ptr(),
                name_w.as_ptr(),
                flags,
                &mut reg_type,
                ptr::null_mut(),
                &mut byte_len,
            )
        };
        if status != ERROR_SUCCESS || byte_len == 0 {
            return None;
        }
        let mut buf = vec![0u16; (byte_len as usize).div_ceil(2) + 1];
        let mut cap_bytes = (buf.len() * 2) as u32;
        let mut read_status = unsafe {
            RegGetValueW(
                hkey,
                subkey_w.as_ptr(),
                name_w.as_ptr(),
                flags,
                &mut reg_type,
                buf.as_mut_ptr().cast(),
                &mut cap_bytes,
            )
        };
        if read_status == ERROR_MORE_DATA && cap_bytes > 0 {
            buf.resize((cap_bytes as usize).div_ceil(2) + 1, 0);
            cap_bytes = (buf.len() * 2) as u32;
            read_status = unsafe {
                RegGetValueW(
                    hkey,
                    subkey_w.as_ptr(),
                    name_w.as_ptr(),
                    flags,
                    &mut reg_type,
                    buf.as_mut_ptr().cast(),
                    &mut cap_bytes,
                )
            };
        }
        if read_status != ERROR_SUCCESS {
            return None;
        }
        let used_u16 = (cap_bytes as usize) / 2;
        let slice = &buf[..used_u16.min(buf.len())];
        let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        let decoded = String::from_utf16_lossy(&slice[..end]);
        let trimmed = decoded.trim();
        (!trimmed.is_empty()).then(|| (reg_type, trimmed.to_string()))
    }

    let name_w = to_wide_null(name);
    for (hkey, subkey) in [
        (HKEY_CURRENT_USER, "Environment"),
        (
            HKEY_LOCAL_MACHINE,
            "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment",
        ),
    ] {
        let subkey_w = to_wide_null(subkey);
        if let Some((reg_type, raw_val)) = query_value(
            hkey,
            &subkey_w,
            &name_w,
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
        ) {
            if reg_type == REG_EXPAND_SZ {
                return Some(expand_env_strings(&raw_val));
            }
            return Some(raw_val);
        }
    }
    None
}

#[cfg(not(windows))]
fn winreg_env_var(_name: &str) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
        thread,
    };
    use tiny_http::{Header, Method, Response, Server};

    #[test]
    fn uimori_client_authenticates_stages_upload_and_logs_out() {
        let server = Server::http("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", server.server_addr());
        let logout_hits = Arc::new(AtomicUsize::new(0));
        let logout_bg = Arc::clone(&logout_hits);

        let handle = thread::spawn(move || {
            for step in 0..4 {
                let Some(mut req) = server.recv_timeout(Duration::from_secs(5)).unwrap() else {
                    panic!("missing request at step {step}");
                };
                match (req.method(), req.url()) {
                    (&Method::Get, "/api/session") => {
                        let resp =
                            Response::from_string(r#"{"required":true,"authenticated":false}"#)
                                .with_header(
                                    Header::from_bytes("Content-Type", "application/json").unwrap(),
                                );
                        req.respond(resp).unwrap();
                    }
                    (&Method::Post, "/api/session") => {
                        let mut body = String::new();
                        req.as_reader().read_to_string(&mut body).unwrap();
                        assert!(body.contains("secret-token-32-chars-minimum-1234"));
                        let resp = Response::from_string(r#"{"authenticated":true}"#)
                            .with_header(
                                Header::from_bytes("Content-Type", "application/json").unwrap(),
                            )
                            .with_header(
                                Header::from_bytes(
                                    "Set-Cookie",
                                    "uimori_session=abc123; HttpOnly; Path=/",
                                )
                                .unwrap(),
                            );
                        req.respond(resp).unwrap();
                    }
                    (&Method::Post, "/api/uploads") => {
                        let has_cookie = req.headers().iter().any(|h| {
                            h.field.equiv("Cookie")
                                && h.value.as_str().contains("uimori_session=abc123")
                        });
                        assert!(has_cookie, "upload request must carry session cookie");
                        let mut buf = Vec::new();
                        req.as_reader().read_to_end(&mut buf).unwrap();
                        assert_eq!(buf, b"webp-binary-bytes");
                        let resp = Response::from_string(
                            r#"{"uploadId":"0123456789abcdef0123456789abcdef","bytes":17,"sha256":"deadbeef"}"#,
                        )
                        .with_header(
                            Header::from_bytes("Content-Type", "application/json").unwrap(),
                        );
                        req.respond(resp).unwrap();
                    }
                    (&Method::Delete, "/api/session") => {
                        logout_bg.fetch_add(1, Ordering::SeqCst);
                        let resp = Response::from_string(r#"{"ok":true}"#);
                        req.respond(resp).unwrap();
                    }
                    (m, u) => panic!("unexpected request: {m} {u}"),
                }
            }
        });

        {
            let mut client = UimoriUploadClient::new(&base_url, 2_000, 5_000).unwrap();
            client
                .ensure_authenticated(
                    Some("secret-token-32-chars-minimum-1234"),
                    DEFAULT_UIMORI_TOKEN_ENV,
                )
                .unwrap();
            let receipt = client.stage_upload(b"webp-binary-bytes").unwrap();
            assert_eq!(receipt.upload_id, "0123456789abcdef0123456789abcdef");
            assert_eq!(receipt.bytes, 17);
            assert_eq!(receipt.sha256, "deadbeef");
        }
        handle.join().unwrap();
        assert_eq!(logout_hits.load(Ordering::SeqCst), 1);
    }
}
