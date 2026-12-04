use crate::{
    error::{Result, UibeniError},
    write_atomic,
};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

pub const DEFAULT_COMFYUI_URL: &str = "http://127.0.0.1:8188";
pub const DEFAULT_NOVELAI_URL: &str = "https://image.novelai.net";
pub const WINCRED_NOVELAI_TARGET: &str = "uibeni/novelai_api_token";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenSource {
    Override,
    Env,
    Wincred,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfig {
    #[serde(default = "default_comfyui_url")]
    pub comfyui_url: String,
    #[serde(default)]
    pub comfyui_auth_env: Option<String>,
    #[serde(default = "default_novelai_url")]
    pub novelai_url: String,
}

fn default_comfyui_url() -> String {
    DEFAULT_COMFYUI_URL.to_string()
}

fn default_novelai_url() -> String {
    DEFAULT_NOVELAI_URL.to_string()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            comfyui_url: default_comfyui_url(),
            comfyui_auth_env: None,
            novelai_url: default_novelai_url(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub comfyui_url: String,
    pub comfyui_auth_header: Option<String>,
    pub novelai_url: String,
    pub novelai_token: Option<String>,
    pub novelai_token_source: TokenSource,
}

impl RuntimeConfig {
    pub fn load() -> Result<Self> {
        let mut cfg = load_app_config()?;
        if let Ok(url) = env::var("UIBENI_COMFYUI_URL") {
            let trimmed = url.trim();
            if !trimmed.is_empty() {
                cfg.comfyui_url = validate_http_base_url(trimmed)?;
            }
        }
        if let Ok(url) = env::var("UIBENI_NOVELAI_URL") {
            let trimmed = url.trim();
            if !trimmed.is_empty() {
                cfg.novelai_url = validate_http_base_url(trimmed)?;
            }
        }

        let comfyui_auth_header = match &cfg.comfyui_auth_env {
            Some(env_name) if !env_name.trim().is_empty() => {
                validate_env_name(env_name)?;
                env::var(env_name)
                    .ok()
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
            }
            _ => None,
        };

        let (novelai_token, novelai_token_source) = resolve_novelai_token()?;

        Ok(Self {
            comfyui_url: cfg.comfyui_url,
            comfyui_auth_header,
            novelai_url: cfg.novelai_url,
            novelai_token,
            novelai_token_source,
        })
    }

    pub fn for_tests(
        novelai_url: String,
        novelai_token: Option<String>,
        comfyui_url: String,
    ) -> Self {
        let source = if novelai_token.is_some() {
            TokenSource::Override
        } else {
            TokenSource::None
        };
        Self {
            comfyui_url,
            comfyui_auth_header: None,
            novelai_url,
            novelai_token,
            novelai_token_source: source,
        }
    }
}

pub fn default_config_path() -> PathBuf {
    if let Ok(custom) = env::var("UIBENI_CONFIG_PATH") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(appdata) = env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("uibeni").join("config.yaml");
        }
    }
    if let Ok(home) = env::var("USERPROFILE").or_else(|_| env::var("HOME")) {
        return PathBuf::from(home).join(".uibeni").join("config.yaml");
    }
    PathBuf::from("uibeni-config.yaml")
}

pub fn load_app_config() -> Result<AppConfig> {
    load_app_config_from(&default_config_path())
}

pub fn load_app_config_from(path: &Path) -> Result<AppConfig> {
    if !path.is_file() {
        return Ok(AppConfig::default());
    }
    let raw = fs::read_to_string(path)?;
    let mut cfg: AppConfig = crate::from_yaml_str(&raw)?;
    cfg.comfyui_url = validate_http_base_url(&cfg.comfyui_url)?;
    cfg.novelai_url = validate_http_base_url(&cfg.novelai_url)?;
    if let Some(ref env_name) = cfg.comfyui_auth_env {
        if !env_name.trim().is_empty() {
            validate_env_name(env_name)?;
        }
    }
    Ok(cfg)
}

pub fn save_app_config(cfg: &AppConfig) -> Result<PathBuf> {
    let path = default_config_path();
    save_app_config_to(&path, cfg)?;
    Ok(path)
}

pub fn save_app_config_to(path: &Path, cfg: &AppConfig) -> Result<()> {
    let mut normalized = cfg.clone();
    normalized.comfyui_url = validate_http_base_url(&normalized.comfyui_url)?;
    normalized.novelai_url = validate_http_base_url(&normalized.novelai_url)?;
    if let Some(ref env_name) = normalized.comfyui_auth_env {
        if !env_name.trim().is_empty() {
            validate_env_name(env_name)?;
        }
    }
    let yaml = serde_saphyr::to_string(&normalized)?;
    write_atomic(path, yaml.as_bytes())
}

pub fn validate_http_base_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > 2000 || trimmed.chars().any(char::is_whitespace) {
        return Err(UibeniError::Manifest(format!("invalid base URL '{raw}'")));
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(UibeniError::Manifest(format!(
            "base URL must start with http:// or https://: '{raw}'"
        )));
    };
    if scheme != "http" && scheme != "https" {
        return Err(UibeniError::Manifest(format!(
            "unsupported URL scheme '{scheme}' in '{raw}'"
        )));
    }
    if rest.contains('?') || rest.contains('#') {
        return Err(UibeniError::Manifest(format!(
            "base URL must not include query or fragment: '{raw}'"
        )));
    }
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(UibeniError::Manifest(format!(
            "base URL must have a valid host without embedded credentials: '{raw}'"
        )));
    }
    Ok(trimmed.to_string())
}

pub fn validate_env_name(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let valid = match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {
            chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        _ => false,
    };
    if !valid || name.len() > 128 {
        return Err(UibeniError::Secret(format!(
            "invalid environment variable name '{name}'"
        )));
    }
    Ok(())
}

pub fn validate_api_token(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 4096
        || !trimmed.bytes().all(|b| (0x21..=0x7e).contains(&b))
    {
        return Err(UibeniError::Secret(
            "invalid API token format (expected printable non-whitespace ASCII)".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

pub fn resolve_novelai_token() -> Result<(Option<String>, TokenSource)> {
    if let Ok(val) = env::var("NOVELAI_API_TOKEN") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Ok((Some(validate_api_token(trimmed)?), TokenSource::Env));
        }
    }
    if env::var("UIBENI_DISABLE_WINCRED")
        .map(|v| v.trim() == "1")
        .unwrap_or(false)
    {
        return Ok((None, TokenSource::None));
    }
    if let Some(secret) = wincred_read(WINCRED_NOVELAI_TARGET)? {
        return Ok((Some(validate_api_token(&secret)?), TokenSource::Wincred));
    }
    Ok((None, TokenSource::None))
}

pub fn set_novelai_token(token: &str) -> Result<()> {
    let valid = validate_api_token(token)?;
    wincred_write(WINCRED_NOVELAI_TARGET, &valid)
}

pub fn clear_novelai_token() -> Result<bool> {
    wincred_delete(WINCRED_NOVELAI_TARGET)
}

#[cfg(windows)]
pub fn wincred_read(target: &str) -> Result<Option<String>> {
    use std::ptr;
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_NOT_FOUND},
        Security::Credentials::{CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC},
    };

    let wide_target: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let mut cred_ptr: *mut CREDENTIALW = ptr::null_mut();
    let ok = unsafe { CredReadW(wide_target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_NOT_FOUND {
            return Ok(None);
        }
        return Err(UibeniError::Secret(format!(
            "CredReadW failed for '{target}' with Win32 error {code}"
        )));
    }

    let result = unsafe {
        let cred = &*cred_ptr;
        if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
            Ok(None)
        } else {
            let slice =
                std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize);
            String::from_utf8(slice.to_vec())
                .map(Some)
                .map_err(|err| UibeniError::Secret(format!("invalid UTF-8 in WinCred: {err}")))
        }
    };
    unsafe { CredFree(cred_ptr.cast()) };
    result
}

#[cfg(windows)]
pub fn wincred_write(target: &str, secret: &str) -> Result<()> {
    use windows_sys::Win32::{
        Foundation::GetLastError,
        Security::Credentials::{
            CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
        },
    };

    let mut wide_target: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let mut wide_user: Vec<u16> = "uibeni".encode_utf16().chain(std::iter::once(0)).collect();
    let mut blob = secret.as_bytes().to_vec();

    let cred = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: wide_target.as_mut_ptr(),
        CredentialBlobSize: u32::try_from(blob.len())
            .map_err(|_| UibeniError::Secret("credential blob too large".to_string()))?,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: wide_user.as_mut_ptr(),
        ..Default::default()
    };

    let ok = unsafe { CredWriteW(&cred, 0) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        return Err(UibeniError::Secret(format!(
            "CredWriteW failed for '{target}' with Win32 error {code}"
        )));
    }
    Ok(())
}

#[cfg(windows)]
pub fn wincred_delete(target: &str) -> Result<bool> {
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_NOT_FOUND},
        Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC},
    };

    let wide_target: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let ok = unsafe { CredDeleteW(wide_target.as_ptr(), CRED_TYPE_GENERIC, 0) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_NOT_FOUND {
            return Ok(false);
        }
        return Err(UibeniError::Secret(format!(
            "CredDeleteW failed for '{target}' with Win32 error {code}"
        )));
    }
    Ok(true)
}

#[cfg(not(windows))]
pub fn wincred_read(_target: &str) -> Result<Option<String>> {
    Ok(None)
}

#[cfg(not(windows))]
pub fn wincred_write(_target: &str, _secret: &str) -> Result<()> {
    Err(UibeniError::Secret(
        "Windows Credential Manager is only available on Windows".to_string(),
    ))
}

#[cfg(not(windows))]
pub fn wincred_delete(_target: &str) -> Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn validates_urls_and_persists_app_config() {
        assert_eq!(
            validate_http_base_url("http://127.0.0.1:8188/").unwrap(),
            "http://127.0.0.1:8188"
        );
        assert!(validate_http_base_url("ftp://127.0.0.1:8188").is_err());
        assert!(validate_http_base_url("http://user:pass@127.0.0.1:8188").is_err());
        assert!(validate_http_base_url("http://127.0.0.1:8188?a=1").is_err());

        let dir = tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        let cfg = AppConfig {
            comfyui_url: "http://127.0.0.1:8189".to_string(),
            comfyui_auth_env: Some("MY_COMFY_AUTH".to_string()),
            novelai_url: DEFAULT_NOVELAI_URL.to_string(),
        };
        save_app_config_to(&path, &cfg).unwrap();
        let loaded = load_app_config_from(&path).unwrap();
        assert_eq!(loaded, cfg);
    }

    #[cfg(windows)]
    #[test]
    fn wincred_roundtrip_with_isolated_target() {
        let target = format!("uibeni/test/{}", uuid::Uuid::new_v4());
        struct Guard(String);
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = wincred_delete(&self.0);
            }
        }
        let _guard = Guard(target.clone());

        assert_eq!(wincred_read(&target).unwrap(), None);
        wincred_write(&target, "pst-test-secret-123").unwrap();
        assert_eq!(
            wincred_read(&target).unwrap().as_deref(),
            Some("pst-test-secret-123")
        );
        assert!(wincred_delete(&target).unwrap());
        assert_eq!(wincred_read(&target).unwrap(), None);
    }
}
