use crate::config;
use crate::paths::data_dir;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct TtsError {
    pub message: String,
    pub status: u16,
}

impl TtsError {
    pub fn new(message: impl Into<String>) -> Self {
        TtsError { message: message.into(), status: 0 }
    }
    pub fn with_status(message: impl Into<String>, status: u16) -> Self {
        TtsError { message: message.into(), status }
    }
}

impl std::fmt::Display for TtsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub struct SynthesizeResult {
    pub wav: Vec<u8>,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_sec: f64,
    pub segments: Vec<Value>,
    pub words: Vec<Value>,
}

fn service_url() -> String {
    config::get().tts_url.trim_end_matches('/').to_string()
}

fn is_loopback() -> bool {
    config::is_loopback_url(&service_url())
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn contained_tts_file(value: &str) -> Result<PathBuf, TtsError> {
    let resolved = if Path::new(value).is_absolute() {
        normalize_lexical(Path::new(value))
    } else {
        let cwd = std::env::current_dir().unwrap_or_default();
        normalize_lexical(&cwd.join(value))
    };
    let root = normalize_lexical(&data_dir().join("tts-tmp"));
    let root_cmp = if cfg!(windows) { root.to_string_lossy().to_lowercase() } else { root.to_string_lossy().to_string() };
    let target_cmp = if cfg!(windows) {
        resolved.to_string_lossy().to_lowercase()
    } else {
        resolved.to_string_lossy().to_string()
    };
    let mut prefix = root_cmp.clone();
    if !prefix.ends_with(std::path::MAIN_SEPARATOR) && !prefix.ends_with('/') && !prefix.ends_with('\\') {
        prefix.push(std::path::MAIN_SEPARATOR);
    }
    if target_cmp == root_cmp || !target_cmp.starts_with(&prefix) {
        return Err(TtsError::new("The speech engine returned an unexpected audio path."));
    }
    Ok(resolved)
}

fn auth_headers(builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    if is_loopback() {
        builder.header("x-tts-token", config::tts_token())
    } else {
        builder
    }
}

pub async fn voices(all: bool) -> Result<Vec<Value>, TtsError> {
    let url = format!("{}/voices{}", service_url(), if all { "?all=1" } else { "" });
    let client = reqwest::Client::new();
    let request = auth_headers(client.get(&url)).timeout(Duration::from_secs(10));
    let res = request.send().await.map_err(|_| {
        TtsError::new("The Kokoro engine is not running yet. Wait for it to load, or check Settings.")
    })?;
    let status = res.status();
    let data: Value = res.json().await.unwrap_or_else(|_| json!({}));
    if !status.is_success() {
        let message = data
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("Kokoro returned HTTP {}.", status.as_u16()));
        return Err(TtsError::new(message));
    }
    match data.get("voices").and_then(Value::as_array) {
        Some(list) => Ok(list.clone()),
        None => Err(TtsError::new("Kokoro returned no voices.")),
    }
}

pub async fn synthesize(
    text: &str,
    voice: &str,
    speed: f64,
    align: bool,
) -> Result<SynthesizeResult, TtsError> {
    let url = format!("{}/synthesize", service_url());
    let client = reqwest::Client::new();
    let body = json!({ "text": text, "voice": voice, "speed": speed, "align": align });
    let request = auth_headers(
        client
            .post(&url)
            .header("content-type", "application/json")
            .timeout(Duration::from_secs(15 * 60)),
    )
    .json(&body);
    let res = request
        .send()
        .await
        .map_err(|_| TtsError::new("Lost contact with the Kokoro engine. Restart the app and try again."))?;
    let status = res.status();
    let data: Value = res.json().await.unwrap_or_else(|_| json!({}));
    if !status.is_success() {
        let message = data
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("Kokoro returned HTTP {}.", status.as_u16()));
        return Err(TtsError::with_status(message, status.as_u16()));
    }
    let file = data
        .get("file")
        .and_then(Value::as_str)
        .ok_or_else(|| TtsError::new("Kokoro did not return an audio file."))?;
    let path = contained_tts_file(file)?;
    let wav = tokio::fs::read(&path)
        .await
        .map_err(|_| TtsError::new("Kokoro wrote an audio file that could not be read."))?;
    let _ = tokio::fs::remove_file(&path).await;
    Ok(SynthesizeResult {
        wav,
        sample_rate: data
            .get("sampleRate")
            .and_then(Value::as_f64)
            .map(|v| v as u32)
            .unwrap_or(24000),
        channels: data
            .get("channels")
            .and_then(Value::as_f64)
            .map(|v| v as u16)
            .unwrap_or(1),
        duration_sec: data.get("durationSec").and_then(Value::as_f64).unwrap_or(0.0),
        segments: data
            .get("segments")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        words: data
            .get("words")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    })
}
