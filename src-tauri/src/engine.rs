use crate::config;
use crate::paths::{python_command, root_dir};
use crate::sanitize::scrub_paths;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::env;
use std::path::PathBuf;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex as AsyncMutex;

const LOG_LIMIT: usize = 40;

struct EngineState {
    pid: Option<u32>,
    phase: String,
    message: String,
    logs: VecDeque<String>,
}

pub struct Engine {
    state: Mutex<EngineState>,
    start_lock: AsyncMutex<()>,
}

impl Engine {
    pub fn new() -> Arc<Self> {
        Arc::new(Engine {
            state: Mutex::new(EngineState {
                pid: None,
                phase: "stopped".into(),
                message: String::new(),
                logs: VecDeque::new(),
            }),
            start_lock: AsyncMutex::new(()),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, EngineState> {
        self.state.lock().unwrap()
    }

    fn script_path() -> PathBuf {
        root_dir().join("tts_service.py")
    }

    fn local_build() -> i64 {
        let Ok(meta) = std::fs::metadata(Self::script_path()) else { return 0 };
        let Ok(modified) = meta.modified() else { return 0 };
        modified
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    fn tts_port() -> u16 {
        let url = config::engine_url();
        url::Url::parse(&url)
            .ok()
            .and_then(|u| u.port())
            .unwrap_or(8765)
    }

    fn local_endpoint() -> bool {
        config::is_loopback_url(&config::engine_url())
    }

    fn append_log(&self, chunk: &str) {
        let mut state = self.state();
        for line in chunk.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            state.logs.push_back(line.to_string());
            while state.logs.len() > LOG_LIMIT {
                state.logs.pop_front();
            }
            println!("{line}");
        }
    }

    fn set_phase_message(&self, phase: &str, message: &str) {
        let mut state = self.state();
        state.phase = phase.to_string();
        state.message = message.to_string();
    }

    fn apply_health(&self, health: &Value) {
        let mut state = self.state();
        if let Some(err) = health.get("error").and_then(Value::as_str) {
            if !err.is_empty() {
                state.phase = "error".into();
                state.message = err.to_string();
                return;
            }
        }
        if health.get("ready").and_then(Value::as_bool) == Some(true) {
            state.phase = "ready".into();
            state.message = "Kokoro-82M is ready.".into();
        } else if health.get("loading").and_then(Value::as_bool) == Some(true) {
            state.phase = "loading".into();
            state.message = "Loading Kokoro-82M. The first run downloads the model.".into();
        } else {
            state.phase = "starting".into();
            state.message = "Kokoro engine is starting.".into();
        }
    }

    async fn probe(&self) -> Option<Value> {
        let url = format!("{}/health", config::engine_url().trim_end_matches('/'));
        let client = reqwest::Client::new();
        let mut builder = client.get(&url).timeout(Duration::from_millis(2500));
        if Self::local_endpoint() {
            builder = builder.header("x-tts-token", config::tts_token());
        }
        let res = builder.send().await.ok()?;
        let status = res.status();
        let data: Value = res.json().await.unwrap_or(Value::Null);
        if status.as_u16() == 401 && Self::local_endpoint() {
            return Some(json!({
                "unauthorized": true,
                "pid": data.get("pid").cloned().unwrap_or(Value::Null),
                "build": data.get("build").cloned().unwrap_or(Value::Null),
            }));
        }
        if !status.is_success() {
            return None;
        }
        Some(data)
    }

    async fn kill_pid(pid: u32) {
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("taskkill")
                .args(["/pid", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x08000000)
                .status();
        }
        #[cfg(not(windows))]
        {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }

    fn command_line_of(pid: u32) -> Option<String> {
        #[cfg(windows)]
        {
            let script = format!("(Get-CimInstance Win32_Process -Filter 'ProcessId={pid}').CommandLine");
            let output = std::process::Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x08000000)
                .output()
                .ok()?;
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if text.is_empty() {
                None
            } else {
                Some(text)
            }
        }
        #[cfg(target_os = "linux")]
        {
            std::fs::read(format!("/proc/{pid}/cmdline")).ok().map(|bytes| {
                String::from_utf8_lossy(&bytes).replace('\0', " ")
            })
        }
        #[cfg(target_os = "macos")]
        {
            let output = std::process::Command::new("ps")
                .args(["-p", &pid.to_string(), "-o", "command="])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if text.is_empty() { None } else { Some(text) }
        }
    }

    fn pid_looks_like_engine(pid: u32) -> bool {
        if pid == 0 || pid == std::process::id() {
            return false;
        }
        match Self::command_line_of(pid) {
            Some(cmdline) => cmdline_runs_script(&cmdline, &root_dir().join("tts_service.py").to_string_lossy()),
            None => false,
        }
    }

    async fn kill_trusted_engine(&self, pid: u32) -> bool {
        if !Self::local_endpoint() {
            return false;
        }
        let looks = tokio::task::spawn_blocking(move || Self::pid_looks_like_engine(pid))
            .await
            .unwrap_or(false);
        if !looks {
            return false;
        }
        Self::kill_pid(pid).await;
        true
    }

    async fn wait_for_port_free(&self, attempts: usize) -> bool {
        for _ in 0..attempts {
            if self.probe().await.is_none() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        false
    }

    pub async fn start(self: &Arc<Self>) -> Value {
        let _guard = self.start_lock.lock().await;
        if let Some(existing) = self.probe().await {
            if existing.get("unauthorized").and_then(Value::as_bool) == Some(true) {
                let pid = existing.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32;
                if !self.kill_trusted_engine(pid).await {
                    self.set_phase_message(
                        "error",
                        "An existing speech engine is using the port but could not be authenticated. Stop it and restart the app.",
                    );
                    return self.current();
                }
                if !self.wait_for_port_free(20).await {
                    self.set_phase_message(
                        "error",
                        "An old speech engine is still using the engine port. Restart it from Settings.",
                    );
                    return self.current();
                }
            } else {
                let managed = env::var("KOKORO_AUTOSTART").unwrap_or_default() != "0";
                let same_code = existing.get("build").and_then(Value::as_i64) == Some(Self::local_build())
                    && existing.get("pid").and_then(Value::as_u64).unwrap_or(0) > 0;
                if !managed || same_code {
                    self.apply_health(&existing);
                    return self.current();
                }
                let pid = existing.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32;
                if !self.kill_trusted_engine(pid).await {
                    self.set_phase_message(
                        "error",
                        "An old speech engine is still using the engine port. Restart it from Settings.",
                    );
                    return self.current();
                }
                if !self.wait_for_port_free(20).await {
                    self.set_phase_message(
                        "error",
                        "An old speech engine is still using the engine port. Restart it from Settings.",
                    );
                    return self.current();
                }
            }
        } else if env::var("KOKORO_AUTOSTART").unwrap_or_default() == "0" {
            self.set_phase_message(
                "disabled",
                "Auto-start is off. Run tts_service.py yourself or set KOKORO_AUTOSTART=1.",
            );
            return self.current();
        }

        self.set_phase_message("starting", "Starting the local Kokoro engine…");

        let python = python_command();
        let script = Self::script_path();
        let port = Self::tts_port();
        let mut command = Command::new(&python);
        command
            .arg(&script)
            .arg("--port")
            .arg(port.to_string())
            .current_dir(root_dir())
            // The pipe closes when this app dies for any reason, and the engine exits with it.
            .stdin(Stdio::piped())
            .env("TTS_EXIT_ON_STDIN_EOF", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("PYTHONUNBUFFERED", "1")
            .env("TTS_SERVICE_TOKEN", config::tts_token());
        #[cfg(windows)]
        command.creation_flags(0x08000000);

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let message = format!("Could not start the Kokoro engine: {error}");
                self.append_log(&message);
                self.set_phase_message("error", &message);
                return self.current();
            }
        };

        let pid = child.id().unwrap_or(0);
        if let Some(pid) = child.id() {
            self.state().pid = Some(pid);
        }
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        if let Some(out) = stdout {
            let engine = self.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(out);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => engine.append_log(String::from_utf8_lossy(&buf).trim_end()),
                    }
                }
            });
        }
        if let Some(err) = stderr {
            let engine = self.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(err);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => engine.append_log(String::from_utf8_lossy(&buf).trim_end()),
                    }
                }
            });
        }
        {
            let engine = self.clone();
            tokio::spawn(async move {
                let _stdin = child.stdin.take(); // wait() would otherwise close it at once
                let status = child.wait().await;
                let mut state = engine.state();
                if state.pid == Some(pid) {
                    state.pid = None;
                    if state.phase != "ready" {
                        let code = status.ok().and_then(|s| s.code());
                        let should_error = state.message.is_empty() || state.phase == "error";
                        if state.phase != "disabled" && state.phase != "stopped" {
                            state.phase = if code == Some(0) { "stopped".into() } else { "error".into() };
                            if should_error || state.phase == "error" {
                                state.message = format!(
                                    "Kokoro engine exited with code {}.",
                                    code.map(|c| c.to_string()).unwrap_or_else(|| "unknown".into())
                                );
                            }
                        }
                    }
                }
            });
        }

        for _ in 0..120 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if let Some(health) = self.probe().await {
                self.apply_health(&health);
                return self.current();
            }
            if self.state().pid.is_none() {
                break;
            }
        }
        {
            let state = self.state();
            if state.pid.is_none() && state.phase != "error" {
                drop(state);
                self.set_phase_message(
                    "error",
                    "The Kokoro engine stopped before it was ready. Run `python tts_service.py` to see the error.",
                );
            }
        }
        self.current()
    }

    pub async fn status(&self) -> Value {
        let mut health = self.probe().await;
        if health
            .as_ref()
            .and_then(|h| h.get("unauthorized"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            health = None;
            self.set_phase_message(
                "error",
                "The speech engine rejected this app session. Restart the app to refresh its credentials.",
            );
        }
        if let Some(h) = health.as_ref() {
            self.apply_health(h);
        } else {
            let mut state = self.state();
            if state.phase == "ready" || state.phase == "loading" {
                state.phase = "stopped".into();
                state.message = "The Kokoro engine is not responding.".into();
            }
        }
        let base = self.current();
        let mut out = base;
        if let Some(obj) = out.as_object_mut() {
            obj.insert("online".into(), Value::Bool(health.is_some()));
            obj.insert("ready".into(), Value::Bool(
                health.as_ref().and_then(|h| h.get("ready")).and_then(Value::as_bool) == Some(true),
            ));
            obj.insert("loading".into(), Value::Bool(
                health.as_ref().and_then(|h| h.get("loading")).and_then(Value::as_bool) == Some(true),
            ));
            obj.insert(
                "model".into(),
                health
                    .as_ref()
                    .and_then(|h| h.get("model"))
                    .cloned()
                    .unwrap_or_else(|| json!("Kokoro-82M")),
            );
            obj.insert(
                "voices".into(),
                health
                    .as_ref()
                    .and_then(|h| h.get("voices"))
                    .cloned()
                    .unwrap_or(json!(0)),
            );
            obj.insert(
                "sampleRate".into(),
                health
                    .as_ref()
                    .and_then(|h| h.get("sampleRate"))
                    .cloned()
                    .unwrap_or(json!(24000)),
            );
            obj.insert(
                "torch".into(),
                health
                    .as_ref()
                    .and_then(|h| h.get("torch"))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            obj.insert(
                "cuda".into(),
                Value::Bool(
                    health.as_ref().and_then(|h| h.get("cuda")).and_then(Value::as_bool) == Some(true),
                ),
            );
            obj.insert(
                "mps".into(),
                Value::Bool(
                    health.as_ref().and_then(|h| h.get("mps")).and_then(Value::as_bool) == Some(true),
                ),
            );
            obj.insert(
                "device".into(),
                health
                    .as_ref()
                    .and_then(|h| h.get("device"))
                    .and_then(Value::as_str)
                    .map(|s| json!(s))
                    .unwrap_or_else(|| json!("cpu")),
            );
        }
        out
    }

    pub fn current(&self) -> Value {
        let state = self.state();
        let logs: Vec<String> = state
            .logs
            .iter()
            .rev()
            .take(12)
            .rev()
            .map(|l| scrub_paths(l))
            .collect();
        json!({
            "phase": state.phase,
            "message": state.message,
            "logs": logs,
        })
    }

    pub async fn restart(self: &Arc<Self>) -> Value {
        self.shutdown().await;
        {
            let mut state = self.state();
            state.logs.clear();
            state.phase = "stopped".into();
            state.message.clear();
        }
        self.wait_for_port_free(10).await;
        self.start().await
    }

    pub async fn shutdown(&self) {
        let pid = { self.state().pid.take() };
        if let Some(pid) = pid {
            Self::kill_pid(pid).await;
        }
    }
}

/// True when a process command line runs exactly our script, not any process that merely
/// mentions tts_service.py. Case and slash direction are ignored.
fn cmdline_runs_script(cmdline: &str, script: &str) -> bool {
    let norm = |s: &str| s.to_lowercase().replace('/', "\\");
    norm(cmdline).contains(&norm(script))
}

#[cfg(test)]
mod reclaim_tests {
    use super::cmdline_runs_script;

    #[test]
    fn matches_only_our_script_path() {
        let script = "C:\\Apps\\OpenAudioBooks\\tts_service.py";
        assert!(cmdline_runs_script("\"python.exe\" C:\\Apps\\OpenAudioBooks\\tts_service.py --port 8765", script));
        assert!(cmdline_runs_script("python c:/apps/openaudiobooks/tts_service.py", script));
        assert!(!cmdline_runs_script("python D:\\other\\tts_service.py", script));
        assert!(!cmdline_runs_script("notepad tts_service.py", script));
    }
}
