use std::env;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub fn root_dir() -> &'static PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        if let Ok(value) = env::var("OPEN_AUDIOBOOKS_ROOT") {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        if let Ok(exe) = env::current_exe() {
            if let Some(exe_dir) = exe.parent() {
                if exe_dir.join("public").is_dir() && exe_dir.join("tts_service.py").is_file() {
                    return exe_dir.to_path_buf();
                }
                if let Some(resources) = exe_dir.parent().map(|p| p.join("Resources")) {
                    let app = resources.join("app");
                    if app.join("tts_service.py").is_file() {
                        return app;
                    }
                    if resources.join("tts_service.py").is_file() {
                        return resources;
                    }
                }
            }
        }
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    })
}

pub fn data_dir() -> PathBuf {
    if let Ok(value) = env::var("OPEN_AUDIOBOOKS_DATA") {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    root_dir().join("data")
}

pub fn user_runtime_dir() -> PathBuf {
    dirs::data_dir()
        .map(|p| p.join("OpenAudioBooks"))
        .unwrap_or_else(|| root_dir().to_path_buf())
}

pub fn python_command() -> String {
    if let Ok(value) = env::var("KOKORO_PYTHON") {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let root = root_dir();
    let candidates = [
        root.join(".venv").join("Scripts").join("python.exe"),
        root.join(".venv").join("bin").join("python"),
    ];
    for candidate in candidates {
        if candidate.is_file() {
            return candidate.to_string_lossy().to_string();
        }
    }
    if cfg!(windows) {
        "python".to_string()
    } else {
        "python3".to_string()
    }
}

pub fn ffmpeg_path() -> String {
    if let Ok(value) = env::var("FFMPEG_PATH") {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let root = root_dir();
    let mut candidates = vec![
        root.join("runtime").join("ffmpeg").join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }),
        root.join("runtime").join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }),
        root.join("installer").join("vendor").join("ffmpeg.exe"),
    ];
    candidates.retain(|p| p.is_file());
    if let Some(found) = candidates.into_iter().next() {
        return found.to_string_lossy().to_string();
    }
    "ffmpeg".to_string()
}

pub fn public_dir() -> PathBuf {
    root_dir().join("public")
}

pub fn pdfjs_module(name: &str) -> Option<PathBuf> {
    let root = root_dir();
    let candidates = [
        public_dir().join("vendor").join(name),
        root.join("node_modules").join("pdfjs-dist").join("build").join(name),
    ];
    candidates.into_iter().find(|p| p.is_file())
}
