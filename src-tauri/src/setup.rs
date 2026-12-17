use crate::app::AppContext;
use crate::paths::{root_dir, user_runtime_dir};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};

#[derive(Default)]
pub struct SetupState {
    pub phase: String,
    pub logs: VecDeque<String>,
    pub error: String,
    pub pid: Option<u32>,
    pub running: bool,
}

fn setup_script(root: &Path) -> PathBuf {
    root.join("runtime").join("setup-mac.sh")
}

pub fn runtime_dir() -> PathBuf {
    user_runtime_dir().join("runtime")
}

fn bundled_python_version(root: &Path) -> String {
    fs::read_to_string(root.join("runtime").join("python-version"))
        .map(|v| v.trim().to_string())
        .unwrap_or_default()
}

pub fn runtime_stamp(root: &Path) -> String {
    let mut hasher = Sha256::new();
    for file in [root.join("requirements-tts-mac.txt"), root.join("runtime").join("python-version")] {
        let bytes = fs::read(&file).unwrap_or_default();
        hasher.update(&bytes);
        hasher.update([0u8]);
    }
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn needs_runtime_setup() -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    let root = root_dir();
    if !setup_script(root).is_file() {
        return false;
    }
    let runtime = runtime_dir();
    let python = runtime.join("venv").join("bin").join("python");
    if !python.is_file() {
        return true;
    }
    let stamp = fs::read_to_string(runtime.join("setup-stamp")).unwrap_or_default();
    stamp.trim() != runtime_stamp(root)
}

pub fn status(ctx: &Arc<AppContext>) -> Value {
    let state = ctx.setup.lock().unwrap();
    json!({
        "needsSetup": needs_runtime_setup(),
        "phase": if state.phase.is_empty() { "idle" } else { &state.phase },
        "logs": state.logs.iter().map(|l| crate::sanitize::scrub_paths(l)).collect::<Vec<_>>(),
        "error": crate::sanitize::scrub_paths(&state.error),
    })
}

pub fn start_setup(ctx: &Arc<AppContext>) {
    {
        let mut state = ctx.setup.lock().unwrap();
        if state.running {
            return;
        }
        state.running = true;
        state.phase = "running".into();
        state.logs.clear();
        state.error.clear();
    }
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let root = root_dir().to_path_buf();
        let runtime = runtime_dir();
        let _ = fs::create_dir_all(&runtime);
        let script = setup_script(&root);
        let args = vec![
            root.to_string_lossy().to_string(),
            runtime.to_string_lossy().to_string(),
            root.join("runtime").join("python.tar.gz").to_string_lossy().to_string(),
            runtime_stamp(&root),
            bundled_python_version(&root),
        ];
        let mut command = tokio::process::Command::new("/bin/bash");
        command
            .arg(&script)
            .args(&args)
            .current_dir(user_runtime_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("PIP_DISABLE_PIP_VERSION_CHECK", "1")
            .env("PIP_NO_INPUT", "1");
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let mut state = ctx.setup.lock().unwrap();
                state.running = false;
                state.phase = "failed".into();
                state.error = format!("Could not start setup: {error}");
                return;
            }
        };
        ctx.setup.lock().unwrap().pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let log_ctx = ctx.clone();
        let push_line = move |line: String| {
            let mut state = log_ctx.setup.lock().unwrap();
            if !line.trim().is_empty() {
                state.logs.push_back(line.trim_end().to_string());
                while state.logs.len() > 600 {
                    state.logs.pop_front();
                }
            }
        };
        if let Some(out) = stdout {
            let push = push_line.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(out);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => push(String::from_utf8_lossy(&buf).to_string()),
                    }
                }
            });
        }
        if let Some(err) = stderr {
            let push = push_line;
            tokio::spawn(async move {
                let mut reader = BufReader::new(err);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => push(String::from_utf8_lossy(&buf).to_string()),
                    }
                }
            });
        }
        let status = child.wait().await;
        let ok = status.as_ref().map(|s| s.success()).unwrap_or(false) && !needs_runtime_setup();
        {
            let mut state = ctx.setup.lock().unwrap();
            state.running = false;
            state.pid = None;
            if ok {
                state.phase = "done".into();
                state.logs.push_back("Setup complete.".into());
            } else {
                state.phase = "failed".into();
                let code = status.ok().and_then(|s| s.code());
                state.error = if ok {
                    String::new()
                } else if code == Some(0) || code.is_none() {
                    "Setup did not finish.".into()
                } else {
                    format!("Setup stopped with exit code {}.", code.unwrap_or(-1))
                };
            }
        }
        if ok {
            let python = runtime.join("venv").join("bin").join("python");
            if python.is_file() {
                std::env::set_var("KOKORO_PYTHON", &python);
            }
            ctx.engine.start().await;
        }
    });
}
