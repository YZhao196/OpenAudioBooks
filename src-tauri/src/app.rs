use crate::config;
use crate::engine::Engine;
use crate::extract::Book;
use crate::jobs::{now_ms, Jobs};
use crate::paths::data_dir;
use crate::setup::SetupState;
use crate::update::UpdateInstallStatus;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex as AsyncMutex, OnceCell};

pub trait WindowControl: Send + Sync {
    fn minimize(&self);
    fn toggle_maximize(&self);
    fn close(&self);
    fn is_maximized(&self) -> bool;
    fn start_dragging(&self);
    fn open_external(&self, url: &str);
    fn save_download(&self, source: &std::path::Path, filename: &str) -> Result<PathBuf, String>;
    fn notification(&self, title: &str, body: &str);
}

pub struct NoopWindow;

impl WindowControl for NoopWindow {
    fn minimize(&self) {}
    fn toggle_maximize(&self) {}
    fn close(&self) {}
    fn is_maximized(&self) -> bool {
        false
    }
    fn start_dragging(&self) {}
    fn open_external(&self, url: &str) {
        let _ = open::that(url);
    }
    fn save_download(&self, source: &std::path::Path, filename: &str) -> Result<PathBuf, String> {
        let dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .ok_or_else(|| "Could not locate the Downloads folder.".to_string())?;
        let target = unique_download_path(&dir, filename);
        std::fs::copy(source, &target).map_err(|e| e.to_string())?;
        Ok(target)
    }
    fn notification(&self, _title: &str, _body: &str) {}
}

pub fn unique_download_path(dir: &std::path::Path, filename: &str) -> PathBuf {
    let safe: String = filename
        .chars()
        .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .collect();
    let safe = if safe.trim().is_empty() { "download".to_string() } else { safe };
    let mut candidate = dir.join(&safe);
    if !candidate.exists() {
        return candidate;
    }
    let path = std::path::Path::new(&safe);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("download").to_string();
    let ext = path.extension().and_then(|e| e.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    for n in 1..10000 {
        candidate = dir.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(safe)
}

#[derive(Clone)]
pub struct BookEntry {
    pub book: Book,
    pub created_at: u64,
    pub file: Option<PathBuf>,
}

pub struct AppContext {
    pub engine: Arc<Engine>,
    pub jobs: Arc<Jobs>,
    pub books: Mutex<HashMap<String, BookEntry>>,
    pub preview_jobs: Mutex<HashSet<PathBuf>>,
    pub preview_locks: Mutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>,
    pub voice_cache: Mutex<Option<(Instant, Vec<Value>)>>,
    pub voice_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    pub update_cache: Mutex<Option<(Instant, Value)>>,
    pub update_install: Mutex<UpdateInstallStatus>,
    pub setup: Mutex<SetupState>,
    pub window: Arc<dyn WindowControl>,
    pub upload_active: AtomicUsize,
    pub upload_bytes: AtomicUsize,
    pub ffmpeg_ok: OnceCell<bool>,
    pub http: reqwest::Client,
}

impl AppContext {
    pub fn new(window: Arc<dyn WindowControl>) -> Arc<Self> {
        let data = data_dir();
        let book_dir = data.join("books");
        let preview_dir = data.join("previews");
        let jobs_dir = data.join("jobs");
        let tts_tmp = data.join("tts-tmp");
        let _ = std::fs::create_dir_all(&book_dir);
        let _ = std::fs::create_dir_all(&preview_dir);
        let _ = std::fs::create_dir_all(&jobs_dir);
        let _ = std::fs::create_dir_all(&tts_tmp);
        if let Ok(entries) = std::fs::read_dir(&book_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let _ = std::fs::remove_dir_all(&path);
                } else {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        let jobs = Jobs::new();
        jobs.load_jobs();
        let ctx = Arc::new(AppContext {
            engine: Engine::new(),
            jobs,
            books: Mutex::new(HashMap::new()),
            preview_jobs: Mutex::new(HashSet::new()),
            preview_locks: Mutex::new(HashMap::new()),
            voice_cache: Mutex::new(None),
            voice_locks: Mutex::new(HashMap::new()),
            update_cache: Mutex::new(None),
            update_install: Mutex::new(UpdateInstallStatus::default()),
            setup: Mutex::new(SetupState::default()),
            window,
            upload_active: AtomicUsize::new(0),
            upload_bytes: AtomicUsize::new(0),
            ffmpeg_ok: OnceCell::new(),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
        });
        config::write_token_file();
        ctx
    }

    pub fn start_background_tasks(self: &Arc<Self>) {
        // Expire uploaded books after two hours.
        {
            let ctx = self.clone();
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(15 * 60));
                loop {
                    ticker.tick().await;
                    let cutoff = now_ms().saturating_sub(2 * 60 * 60 * 1000);
                    let expired: Vec<String> = ctx
                        .books
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|(_, b)| b.created_at < cutoff)
                        .map(|(id, _)| id.clone())
                        .collect();
                    for id in expired {
                        drop_book(&ctx, &id);
                    }
                }
            });
        }
        // Optional retention cleanup (opt-in; 0 means keep everything).
        {
            let ctx = self.clone();
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(60 * 60));
                loop {
                    ticker.tick().await;
                    let days = config::get().retention_days;
                    if days <= 0 {
                        continue;
                    }
                    let cutoff = now_ms().saturating_sub(days as u64 * 24 * 60 * 60 * 1000);
                    for job in ctx.jobs.list_jobs() {
                        if job.status == "queued" || job.status == "running" {
                            continue;
                        }
                        if job.finished_at > 0 && job.finished_at < cutoff {
                            let _ = ctx.jobs.remove(&job.id);
                        }
                    }
                }
            });
        }
    }

    pub async fn ffmpeg_available(&self) -> bool {
        *self
            .ffmpeg_ok
            .get_or_init(|| async { crate::audio::ffmpeg_available(&crate::paths::ffmpeg_path()).await })
            .await
    }
}

pub fn drop_book(ctx: &Arc<AppContext>, id: &str) {
    let removed = ctx.books.lock().unwrap().remove(id);
    if let Some(entry) = removed {
        if let Some(file) = entry.file {
            let _ = std::fs::remove_file(file);
        }
    }
}

pub fn directory_usage(dir: &std::path::Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else { continue };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            let path = entry.path();
            if ft.is_dir() {
                stack.push(path);
            } else {
                files += 1;
                if let Ok(meta) = entry.metadata() {
                    bytes += meta.len();
                }
            }
        }
    }
    (bytes, files)
}
