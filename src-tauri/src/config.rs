use crate::paths::{data_dir, root_dir};
use rand::RngCore;
use serde_json::Value;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::PathBuf;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use url::Url;

pub const GIB: u64 = 1024 * 1024 * 1024;
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug)]
pub struct Settings {
    pub tts_url: String,
    pub chunk_chars: usize,
    pub check_updates: bool,
    pub align: bool,
    pub retention_days: i64,
    pub storage_budget_gb: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            tts_url: "http://127.0.0.1:8765".into(),
            chunk_chars: 2000,
            check_updates: true,
            align: true,
            retention_days: 0,
            storage_budget_gb: 20,
        }
    }
}

fn config_file() -> PathBuf {
    data_dir().join("config.json")
}

pub fn is_loopback_url(value: &str) -> bool {
    let Ok(url) = Url::parse(value) else { return false };
    if url.scheme() != "http" && url.scheme() != "https" {
        return false;
    }
    let host = url.host_str().unwrap_or("").trim_matches(['[', ']']).to_lowercase();
    host == "127.0.0.1" || host == "localhost" || host == "::1"
}

pub fn load_env_file() {
    if let Ok(text) = fs::read_to_string(root_dir().join(".env")) {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((key, value)) = trimmed.split_once('=') {
                let key = key.trim();
                if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    continue;
                }
                let mut val = value.trim().to_string();
                if val.len() >= 2
                    && ((val.starts_with('"') && val.ends_with('"'))
                        || (val.starts_with('\'') && val.ends_with('\'')))
                {
                    val = val[1..val.len() - 1].to_string();
                }
                if env::var(key).is_err() {
                    env::set_var(key, val);
                }
            }
        }
    }
}

pub fn tts_token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| {
        if let Ok(value) = env::var("TTS_SERVICE_TOKEN") {
            let trimmed = value.trim().to_string();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
        random_hex()
    })
}

/// Per-launch key the web page needs for the API, so other local programs cannot use it.
pub fn api_key() -> &'static str {
    static KEY: OnceLock<String> = OnceLock::new();
    KEY.get_or_init(random_hex)
}

fn random_hex() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The speech engine address. A managed engine on the default address gets a random free
/// port each launch, so nothing can squat a well-known one.
pub fn engine_url() -> String {
    let configured = get().tts_url.clone();
    if configured != Settings::default().tts_url || env::var("KOKORO_AUTOSTART").unwrap_or_default() == "0" {
        return configured;
    }
    static MANAGED: OnceLock<String> = OnceLock::new();
    MANAGED
        .get_or_init(|| {
            std::net::TcpListener::bind("127.0.0.1:0")
                .and_then(|l| l.local_addr())
                .map(|a| format!("http://127.0.0.1:{}", a.port()))
                .unwrap_or(configured)
        })
        .clone()
}

pub fn write_token_file() {
    let dir = data_dir();
    let _ = fs::create_dir_all(&dir);
    let file = dir.join("tts-token");
    // Create the file owner-only (unix) or empty-then-ACL'd (Windows) before the secret is written.
    // If hardening fails on Windows a warning is logged and the token is still written.
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let handle = opts.open(&file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&file, fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    {
        if let Ok(user) = env::var("USERNAME") {
            let user = user.trim().to_string();
            if !user.is_empty() {
                let status = std::process::Command::new("icacls")
                    .args([
                        file.to_string_lossy().as_ref(),
                        "/inheritance:r",
                        "/grant:r",
                        &format!("{user}:F"),
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(0x08000000)
                    .status();
                if status.map(|s| !s.success()).unwrap_or(true) {
                    eprintln!(
                        "Could not restrict permissions on {}. Other local users may be able to read the TTS token.",
                        file.display()
                    );
                }
            }
        }
    }
    if let Ok(mut f) = handle {
        use std::io::Write;
        let _ = f.write_all(tts_token().as_bytes());
    }
}

fn clamp_int(value: Option<&Value>, min: i64, max: i64, fallback: i64) -> i64 {
    let Some(value) = value else { return fallback };
    let num = match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => s.trim().parse::<f64>().unwrap_or(f64::NAN),
        Value::Bool(b) => if *b { 1.0 } else { 0.0 },
        _ => f64::NAN,
    };
    if !num.is_finite() {
        return fallback;
    }
    num.round().clamp(min as f64, max as f64) as i64
}

fn cached() -> &'static Mutex<Option<Settings>> {
    static CACHE: OnceLock<Mutex<Option<Settings>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

pub fn get() -> Settings {
    let mut guard = cached().lock().unwrap();
    if let Some(cfg) = guard.as_ref() {
        return cfg.clone();
    }
    let saved: HashMap<String, Value> = fs::read_to_string(config_file())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let mut cfg = Settings::default();
    if let Some(Value::String(url)) = saved.get("ttsUrl") {
        cfg.tts_url = url.clone();
    }
    if let Some(v) = saved.get("chunkChars") {
        cfg.chunk_chars = clamp_int(Some(v), 500, 8000, cfg.chunk_chars as i64) as usize;
    }
    if let Some(Value::Bool(a)) = saved.get("align") {
        cfg.align = *a;
    }
    if let Some(Value::Bool(v)) = saved.get("checkUpdates") {
        cfg.check_updates = *v;
    }
    if let Some(v) = saved.get("retentionDays") {
        cfg.retention_days = clamp_int(Some(v), 0, 365, cfg.retention_days);
    }
    if let Some(v) = saved.get("storageBudgetGb") {
        cfg.storage_budget_gb = clamp_int(Some(v), 1, 2000, cfg.storage_budget_gb);
    }
    if let Ok(url) = env::var("KOKORO_URL") {
        if !url.trim().is_empty() {
            cfg.tts_url = url;
        }
    }
    if let Ok(chars) = env::var("TTS_CHUNK_CHARS") {
        if let Ok(parsed) = chars.trim().parse::<f64>() {
            cfg.chunk_chars = clamp_int(
                Some(&Value::from(parsed)),
                500,
                8000,
                cfg.chunk_chars as i64,
            ) as usize;
        }
    }
    cfg.tts_url = cfg.tts_url.trim_end_matches('/').to_string();
    if !is_loopback_url(&cfg.tts_url) && env::var("ALLOW_REMOTE_TTS").unwrap_or_default() != "1" {
        cfg.tts_url = Settings::default().tts_url;
    }
    cfg.chunk_chars = cfg.chunk_chars.clamp(500, 8000);
    cfg.retention_days = cfg.retention_days.clamp(0, 365);
    cfg.storage_budget_gb = cfg.storage_budget_gb.clamp(1, 2000);
    *guard = Some(cfg.clone());
    cfg
}

pub fn update(body: &Value) {
    let current = get();
    let mut next = current.clone();
    if let Some(v) = body.get("chunkChars") {
        if !v.is_null() && v.as_str() != Some("") {
            next.chunk_chars = clamp_int(Some(v), 500, 8000, current.chunk_chars as i64) as usize;
        }
    }
    if let Some(v) = body.get("align") {
        if !v.is_null() {
            next.align = match v {
                Value::Bool(b) => *b,
                Value::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
                Value::String(s) => !s.is_empty() && s != "false" && s != "0",
                _ => true,
            };
        }
    }
    if let Some(Value::Bool(v)) = body.get("checkUpdates") {
        next.check_updates = *v;
    }
    if let Some(v) = body.get("retentionDays") {
        if !v.is_null() && v.as_str() != Some("") {
            next.retention_days = clamp_int(Some(v), 0, 365, current.retention_days);
        }
    }
    if let Some(v) = body.get("storageBudgetGb") {
        if !v.is_null() && v.as_str() != Some("") {
            next.storage_budget_gb = clamp_int(Some(v), 1, 2000, current.storage_budget_gb);
        }
    }
    let dir = data_dir();
    let _ = fs::create_dir_all(&dir);
    let payload = serde_json::json!({
        "chunkChars": next.chunk_chars,
        "align": next.align,
        "checkUpdates": next.check_updates,
        "retentionDays": next.retention_days,
        "storageBudgetGb": next.storage_budget_gb,
    });
    let _ = fs::write(
        config_file(),
        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into()),
    );
    *cached().lock().unwrap() = Some(next);
}

pub fn storage_budget_bytes() -> u64 {
    get().storage_budget_gb as u64 * GIB
}

pub fn storage_budget_error(used_bytes: u64) -> Option<String> {
    let budget = storage_budget_bytes();
    if used_bytes < budget {
        return None;
    }
    let used_gb = format!("{:.1}", used_bytes as f64 / GIB as f64);
    Some(format!(
        "The {} GB storage budget is full ({} GB used). Delete finished jobs in Settings → Storage, or raise the budget, before starting another audiobook.",
        get().storage_budget_gb,
        used_gb
    ))
}

pub fn public_settings() -> Value {
    let cfg = get();
    serde_json::json!({
        "version": APP_VERSION,
        "provider": "kokoro",
        "model": "Kokoro-82M",
        "modelUrl": "https://huggingface.co/hexgrad/Kokoro-82M",
        "license": "Apache-2.0",
        "sampleRate": 24000,
        "chunkChars": cfg.chunk_chars,
        "align": cfg.align,
        "checkUpdates": cfg.check_updates,
        "retentionDays": cfg.retention_days,
        "storageBudgetGb": cfg.storage_budget_gb,
        "storageBudgetBytes": cfg.storage_budget_gb as u64 * GIB,
        "ttsUrl": cfg.tts_url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_detection() {
        assert!(is_loopback_url("http://127.0.0.1:8765"));
        assert!(is_loopback_url("http://localhost:8765"));
        assert!(is_loopback_url("http://[::1]:8765"));
        assert!(!is_loopback_url("http://example.com:8765"));
        assert!(!is_loopback_url("ftp://127.0.0.1"));
        assert!(!is_loopback_url("not a url"));
    }
}
