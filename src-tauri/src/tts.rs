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
    // Also compare real paths so a link planted inside tts-tmp cannot point outside it.
    if let (Ok(real_root), Ok(real_file)) = (std::fs::canonicalize(&root), std::fs::canonicalize(&resolved)) {
        if !real_file.starts_with(&real_root) {
            return Err(TtsError::new("The speech engine returned an unexpected audio path."));
        }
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

/// Longest a request waits for the engine's single synth slot before giving up.
const MAX_BUSY_WAIT: Duration = Duration::from_secs(10 * 60);

pub async fn synthesize(
    text: &str,
    voice: &str,
    speed: f64,
    align: bool,
) -> Result<SynthesizeResult, TtsError> {
    synthesize_at(&service_url(), text, voice, speed, align, MAX_BUSY_WAIT).await
}

async fn synthesize_at(
    base_url: &str,
    text: &str,
    voice: &str,
    speed: f64,
    align: bool,
    max_busy_wait: Duration,
) -> Result<SynthesizeResult, TtsError> {
    let url = format!("{base_url}/synthesize");
    let waiting_since = std::time::Instant::now();
    let client = reqwest::Client::new();
    let body = json!({ "text": text, "voice": voice, "speed": speed, "align": align });
    // The engine has one synth slot and answers 429 while busy (jobs, previews, or an abandoned request
    // still finishing), so wait for it instead of failing. Callers cancel by dropping this future.
    let (status, data) = loop {
        let res = auth_headers(
            client
                .post(&url)
                .header("content-type", "application/json")
                .timeout(Duration::from_secs(15 * 60)),
        )
        .json(&body)
        .send()
        .await
        .map_err(|_| TtsError::new("Lost contact with the Kokoro engine. Restart the app and try again."))?;
        let status = res.status();
        if status.as_u16() == 429 {
            if waiting_since.elapsed() >= max_busy_wait {
                return Err(TtsError::with_status(
                    "The speech engine stayed busy. Try again shortly.",
                    429,
                ));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            continue;
        }
        break (status, res.json::<Value>().await.unwrap_or_else(|_| json!({})));
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // A fake engine that always answers 429 must make synthesize give up, not hang.
    #[tokio::test]
    async fn busy_engine_times_out_instead_of_hanging() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let body = r#"{"error":"busy"}"#;
                    let reply = format!(
                        "HTTP/1.1 429 Too Many Requests\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });
        let started = std::time::Instant::now();
        let result = synthesize_at(&format!("http://{addr}"), "hi", "af_heart", 1.0, false, Duration::from_millis(1200)).await;
        let err = result.err().expect("should fail");
        assert_eq!(err.status, 429);
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
