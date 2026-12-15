use crate::audio::{
    build_zip, encode_mp3, encode_pcm_to_mp3, parse_wav, pcm_to_wav, slug,
};
use crate::chunk::{chunk_text, js_len, tokenize, tokenize_indexed};
use crate::config;
use crate::extract::Book;
use crate::paths::{data_dir, ffmpeg_path};
use crate::sanitize::scrub_paths;
use crate::tts;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, watch};

pub const MAX_JOBS: usize = 200;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct JobError {
    pub message: String,
    pub status: u16,
}

impl JobError {
    pub fn new(message: impl Into<String>, status: u16) -> Self {
        JobError { message: message.into(), status }
    }
}

pub fn is_safe_chapter_file(name: &str) -> bool {
    if name.is_empty() || name.len() > 200 {
        return false;
    }
    let path = Path::new(name);
    if path.is_absolute() {
        return false;
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return false;
    }
    if path.file_name().and_then(|n| n.to_str()) != Some(name) {
        return false;
    }
    name.to_lowercase().ends_with(".mp3")
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ChapterState {
    pub index: usize,
    pub title: String,
    pub chars: usize,
    pub words: usize,
    pub requests: usize,
    pub completed: usize,
    pub status: String,
    pub error: String,
    pub duration_sec: f64,
    pub bytes: u64,
    pub file: String,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TimelineEntry {
    pub index: usize,
    pub start_sec: f64,
    pub duration_sec: f64,
    pub word_times: Vec<f64>,
}

#[derive(Clone, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct PublicChapter {
    pub index: usize,
    pub title: String,
    pub chars: usize,
    pub words: usize,
    pub requests: usize,
    pub completed: usize,
    pub status: String,
    pub error: String,
    pub duration_sec: f64,
    pub bytes: u64,
    pub file: String,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PublicJob {
    pub id: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub title: String,
    pub format: String,
    pub voice: String,
    pub speed: f64,
    pub status: String,
    pub chars: usize,
    pub words: usize,
    pub total_requests: usize,
    pub completed_requests: usize,
    pub chars_used: usize,
    pub message: String,
    pub error: String,
    pub started_at: u64,
    pub finished_at: u64,
    pub audio: bool,
    pub zip: bool,
    pub engine: String,
    pub chapters: Vec<PublicChapter>,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub title: String,
    pub format: String,
    pub voice: String,
    pub speed: f64,
    pub status: String,
    pub chars: usize,
    pub words: usize,
    pub total_requests: usize,
    pub completed_requests: usize,
    pub chars_used: usize,
    pub message: String,
    pub error: String,
    pub started_at: u64,
    pub finished_at: u64,
    pub audio: bool,
    pub zip: bool,
    pub engine: String,
    pub chapters: Vec<ChapterState>,
    #[serde(default)]
    pub timeline: Vec<TimelineEntry>,
    #[serde(default)]
    pub cancel_requested: bool,
}

impl Job {
    pub fn public(&self) -> PublicJob {
        PublicJob {
            id: self.id.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            title: self.title.clone(),
            format: self.format.clone(),
            voice: self.voice.clone(),
            speed: self.speed,
            status: self.status.clone(),
            chars: self.chars,
            words: self.words,
            total_requests: self.total_requests,
            completed_requests: self.completed_requests,
            chars_used: self.chars_used,
            message: scrub_paths(&self.message),
            error: scrub_paths(&self.error),
            started_at: self.started_at,
            finished_at: self.finished_at,
            audio: self.audio,
            zip: self.zip,
            engine: self.engine.clone(),
            chapters: self
                .chapters
                .iter()
                .filter(|c| c.status != "skipped")
                .map(|c| PublicChapter {
                    index: c.index,
                    title: c.title.clone(),
                    chars: c.chars,
                    words: c.words,
                    requests: c.requests,
                    completed: c.completed,
                    status: c.status.clone(),
                    error: scrub_paths(&c.error),
                    duration_sec: c.duration_sec,
                    bytes: c.bytes,
                    file: c.file.clone(),
                })
                .collect(),
        }
    }
}

pub struct JobEntry {
    pub job: Mutex<Job>,
    pub sender: broadcast::Sender<PublicJob>,
    pub cancel: watch::Sender<bool>,
    pub chunks: Mutex<Option<HashMap<usize, Vec<String>>>>,
}

pub struct Jobs {
    entries: Mutex<HashMap<String, Arc<JobEntry>>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredBook {
    pub title: String,
    pub chapters: Vec<StoredChapter>,
    #[serde(default)]
    pub format: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredChapter {
    pub index: usize,
    pub title: String,
    pub text: String,
}

pub fn jobs_dir() -> PathBuf {
    data_dir().join("jobs")
}

pub fn job_dir(id: &str) -> PathBuf {
    jobs_dir().join(id)
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

impl Jobs {
    pub fn new() -> Arc<Self> {
        Arc::new(Jobs { entries: Mutex::new(HashMap::new()) })
    }

    fn entry(&self, id: &str) -> Option<Arc<JobEntry>> {
        self.entries.lock().unwrap().get(id).cloned()
    }

    fn persist(entry: &JobEntry) {
        let public = {
            let mut job = entry.job.lock().unwrap();
            job.updated_at = now_ms();
            job.public()
        };
        let dir = job_dir(&public.id);
        if let Ok(text) = serde_json::to_string_pretty(&public) {
            let _ = fs::write(dir.join("job.json"), text);
        }
    }

    fn persist_timeline(entry: &JobEntry) {
        let (id, timeline) = {
            let job = entry.job.lock().unwrap();
            (job.id.clone(), job.timeline.clone())
        };
        let payload = json!({ "chapters": timeline });
        let _ = fs::write(
            job_dir(&id).join("timeline.json"),
            serde_json::to_string(&payload).unwrap_or_default(),
        );
    }

    fn emit(entry: &JobEntry) {
        let public = entry.job.lock().unwrap().public();
        let _ = entry.sender.send(public);
    }

    pub fn list_jobs(&self) -> Vec<PublicJob> {
        let mut list: Vec<PublicJob> = self
            .entries
            .lock()
            .unwrap()
            .values()
            .map(|e| e.job.lock().unwrap().public())
            .collect();
        list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        list
    }

    pub fn count(&self) -> usize {
        self.entries.lock().unwrap().len()
    }

    pub fn active_count(&self) -> usize {
        self.entries
            .lock()
            .unwrap()
            .values()
            .filter(|e| {
                let j = e.job.lock().unwrap();
                j.status == "queued" || j.status == "running"
            })
            .count()
    }

    pub fn get_job(&self, id: &str) -> Option<Job> {
        self.entry(id).map(|e| e.job.lock().unwrap().clone())
    }

    pub fn get_public_job(&self, id: &str) -> Option<PublicJob> {
        self.entry(id).map(|e| e.job.lock().unwrap().public())
    }

    pub fn job_capacity_error(&self) -> Option<JobError> {
        if self.count() < MAX_JOBS {
            return None;
        }
        Some(JobError::new(
            format!(
                "The job limit ({MAX_JOBS}) has been reached. Delete finished jobs in Settings → Storage before starting another audiobook."
            ),
            507,
        ))
    }

    pub fn create_job(
        self: &Arc<Self>,
        book: &Book,
        chapters: &[usize],
        voice: &str,
        speed: f64,
    ) -> Result<PublicJob, JobError> {
        let mut seen = HashSet::new();
        let indexes: Vec<usize> = chapters
            .iter()
            .copied()
            .filter(|i| seen.insert(*i))
            .collect();
        let selected: Vec<&crate::extract::BookChapter> = indexes
            .iter()
            .filter_map(|i| book.chapters.get(*i))
            .collect();
        if selected.is_empty() {
            return Err(JobError::new("Select at least one chapter.", 400));
        }
        if voice.is_empty() {
            return Err(JobError::new("Choose a voice.", 400));
        }
        if let Some(error) = self.job_capacity_error() {
            return Err(error);
        }

        let cfg = config::get();
        let id = uuid::Uuid::new_v4().to_string();
        let dir = job_dir(&id);
        fs::create_dir_all(&dir).map_err(|e| JobError::new(e.to_string(), 500))?;
        let stored = StoredBook {
            title: book.title.clone(),
            format: book.format.clone(),
            chapters: book
                .chapters
                .iter()
                .map(|c| StoredChapter { index: c.index, title: c.title.clone(), text: c.text.clone() })
                .collect(),
        };
        let _ = fs::write(
            dir.join("book.json"),
            serde_json::to_string(&stored).unwrap_or_default(),
        );

        let mut chapter_states: Vec<ChapterState> = book
            .chapters
            .iter()
            .map(|chapter| ChapterState {
                index: chapter.index,
                title: chapter.title.clone(),
                chars: chapter.chars,
                words: chapter.words,
                requests: 0,
                completed: 0,
                status: "skipped".into(),
                error: String::new(),
                file: String::new(),
                duration_sec: chapter.seconds as f64,
                bytes: 0,
            })
            .collect();

        let mut total_requests = 0usize;
        let mut chars = 0usize;
        let mut words = 0usize;
        let mut plans: HashMap<usize, Vec<String>> = HashMap::new();
        for chapter in &selected {
            let chunks = chunk_text(&chapter.text, cfg.chunk_chars);
            if let Some(record) = chapter_states.get_mut(chapter.index) {
                record.requests = chunks.len();
                record.status = "queued".into();
            }
            total_requests += chunks.len();
            chars += chapter.chars;
            words += chapter.words;
            plans.insert(chapter.index, chunks);
        }

        let now = now_ms();
        let plural = if total_requests == 1 { "" } else { "s" };
        let job = Job {
            id: id.clone(),
            created_at: now,
            updated_at: now,
            title: book.title.clone(),
            format: book.format.clone(),
            voice: voice.to_string(),
            speed: if speed > 0.0 { speed } else { 1.0 },
            status: "queued".into(),
            chars,
            words,
            total_requests,
            completed_requests: 0,
            chars_used: 0,
            message: format!("Queued {total_requests} part{plural}."),
            error: String::new(),
            started_at: 0,
            finished_at: 0,
            audio: false,
            zip: false,
            engine: if voice.starts_with("piper_") { "Piper (fast)".into() } else { "Kokoro-82M".into() },
            chapters: chapter_states,
            timeline: Vec::new(),
            cancel_requested: false,
        };
        let (sender, _) = broadcast::channel(64);
        let (cancel, _) = watch::channel(false);
        let entry = Arc::new(JobEntry {
            job: Mutex::new(job),
            sender,
            cancel,
            chunks: Mutex::new(Some(plans)),
        });
        self.entries.lock().unwrap().insert(id.clone(), entry.clone());
        Self::persist(&entry);
        let public = entry.job.lock().unwrap().public();
        let jobs = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            jobs.run(&id).await;
        });
        Ok(public)
    }

    pub fn subscribe(&self, id: &str) -> Option<(PublicJob, broadcast::Receiver<PublicJob>)> {
        let entry = self.entry(id)?;
        let public = entry.job.lock().unwrap().public();
        let receiver = entry.sender.subscribe();
        Some((public, receiver))
    }

    pub fn cancel(&self, id: &str) -> Result<PublicJob, JobError> {
        let entry = self.entry(id).ok_or_else(|| JobError::new("Job not found.", 404))?;
        let mut job = entry.job.lock().unwrap();
        if job.status == "queued" || job.status == "running" {
            job.cancel_requested = true;
            job.message = "Cancelling…".into();
            let _ = entry.cancel.send(true);
            if job.status == "queued" {
                job.status = "cancelled".into();
                job.finished_at = now_ms();
                job.message = "Cancelled.".into();
                for chapter in job.chapters.iter_mut() {
                    if chapter.status == "queued" {
                        chapter.status = "skipped".into();
                    }
                }
            }
            drop(job);
            Self::persist(&entry);
            Self::emit(&entry);
        }
        let public = entry.job.lock().unwrap().public();
        Ok(public)
    }

    pub fn remove(&self, id: &str) -> Result<(), JobError> {
        let entry = self.entry(id).ok_or_else(|| JobError::new("Job not found.", 404))?;
        {
            let job = entry.job.lock().unwrap();
            if job.status == "running" || job.status == "queued" {
                return Err(JobError::new("Cancel this job before removing it.", 409));
            }
        }
        self.entries.lock().unwrap().remove(id);
        let _ = fs::remove_dir_all(job_dir(id));
        Ok(())
    }

    pub fn remove_finished(&self) -> usize {
        let ids: Vec<String> = self
            .entries
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, e)| {
                let job = e.job.lock().unwrap();
                if job.status == "queued" || job.status == "running" {
                    None
                } else {
                    Some(id.clone())
                }
            })
            .collect();
        let mut removed = 0;
        for id in ids {
            if self.remove(&id).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    pub fn get_chapter_text(&self, id: &str, index: usize) -> Option<Value> {
        let entry = self.entry(id)?;
        let state_ok = {
            let job = entry.job.lock().unwrap();
            match job.chapters.iter().find(|c| c.index == index) {
                Some(state) if state.status != "skipped" => true,
                _ => false,
            }
        };
        if !state_ok {
            return None;
        }
        let book = read_job_book(id)?;
        book.chapters
            .iter()
            .find(|c| c.index == index)
            .map(|c| json!({ "index": c.index, "title": c.title, "text": c.text }))
    }

    pub fn get_timeline(&self, id: &str, index: usize) -> Option<TimelineEntry> {
        let entry = self.entry(id)?;
        let job = entry.job.lock().unwrap();
        job.timeline.iter().find(|t| t.index == index).cloned()
    }

    pub fn get_manuscript(&self, id: &str) -> Option<Value> {
        let entry = self.entry(id)?;
        let book = read_job_book(id)?;
        let job = entry.job.lock().unwrap();
        let states: HashMap<usize, String> = job
            .chapters
            .iter()
            .map(|c| (c.index, c.status.clone()))
            .collect();
        let chapters: Vec<Value> = book
            .chapters
            .iter()
            .filter(|c| states.get(&c.index).map(|s| s != "skipped").unwrap_or(true))
            .map(|c| {
                let timing = job.timeline.iter().find(|t| t.index == c.index);
                json!({
                    "index": c.index,
                    "title": c.title,
                    "text": c.text,
                    "timing": timing,
                    "status": states.get(&c.index).cloned().unwrap_or_else(|| "queued".into()),
                })
            })
            .collect();
        Some(json!({
            "title": book.title,
            "audio": job.audio,
            "chapters": chapters,
        }))
    }

    async fn run(self: &Arc<Self>, id: &str) {
        let Some(entry) = self.entry(id) else { return };
        {
            let job = entry.job.lock().unwrap();
            if job.cancel_requested || job.status == "cancelled" {
                return;
            }
        }
        {
            let mut job = entry.job.lock().unwrap();
            job.status = "running".into();
            job.started_at = now_ms();
            job.message = "Starting the local engine…".into();
        }
        Self::persist(&entry);
        Self::emit(&entry);

        let plans = entry.chunks.lock().unwrap().take().unwrap_or_default();
        let mut cancel_rx = entry.cancel.subscribe();
        let dir = job_dir(id);
        let book_pcm_path = dir.join("book.pcm");
        let _ = fs::write(&book_pcm_path, b"");
        let result = self
            .run_inner(&entry, &plans, &mut cancel_rx, &book_pcm_path)
            .await;
        let _ = fs::remove_file(&book_pcm_path);
        if let Err(message) = result {
            let cancelled = message == "__cancelled__" || entry.job.lock().unwrap().cancel_requested;
            {
                let mut job = entry.job.lock().unwrap();
                job.status = if cancelled { "cancelled".into() } else { "error".into() };
                job.finished_at = now_ms();
                job.message = if cancelled { "Cancelled.".into() } else { "Generation failed.".into() };
                job.error = if cancelled { String::new() } else if message.is_empty() { "Unknown error.".into() } else { message };
                for chapter in job.chapters.iter_mut() {
                    if chapter.status == "running" {
                        chapter.status = if cancelled { "skipped".into() } else { "error".into() };
                    }
                    if chapter.status == "queued" {
                        chapter.status = "skipped".into();
                    }
                }
            }
            if let Ok(entries) = fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with(".chapter-") && name.ends_with(".wav") {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
            Self::persist(&entry);
            Self::emit(&entry);
        }
        entry.chunks.lock().unwrap().take();
    }

    async fn run_inner(
        self: &Arc<Self>,
        entry: &Arc<JobEntry>,
        plans: &HashMap<usize, Vec<String>>,
        cancel_rx: &mut watch::Receiver<bool>,
        book_pcm_path: &Path,
    ) -> Result<(), String> {
        let id = entry.job.lock().unwrap().id.clone();
        let dir = job_dir(&id);
        let mut timeline: Vec<TimelineEntry> = Vec::new();
        let mut book_format: Option<(u32, u16, u16)> = None;
        let mut chapter_start = 0.0f64;

        let chapter_count = entry.job.lock().unwrap().chapters.len();
        for position in 0..chapter_count {
            let (status, chapter_index, chapter_title) = {
                let job = entry.job.lock().unwrap();
                let c = &job.chapters[position];
                (c.status.clone(), c.index, c.title.clone())
            };
            if status != "queued" {
                continue;
            }
            if entry.job.lock().unwrap().cancel_requested || *cancel_rx.borrow() {
                return Err("__cancelled__".into());
            }
            {
                let mut job = entry.job.lock().unwrap();
                if let Some(c) = job.chapters.get_mut(position) {
                    c.status = "running".into();
                }
                job.message = format!("Chapter {}: {}", chapter_index + 1, chapter_title);
            }
            Self::persist(entry);
            Self::emit(entry);

            let chunks = plans.get(&chapter_index).cloned().unwrap_or_default();
            let mut pcm_parts: Vec<Vec<u8>> = Vec::new();
            let mut word_times: Vec<f64> = Vec::new();
            let mut chapter_duration = 0.0f64;
            let mut format: Option<(u32, u16, u16)> = None;

            for (i, chunk) in chunks.iter().enumerate() {
                if entry.job.lock().unwrap().cancel_requested || *cancel_rx.borrow() {
                    return Err("__cancelled__".into());
                }
                {
                    let mut job = entry.job.lock().unwrap();
                    job.message = format!(
                        "Synthesising “{}” · part {} of {}",
                        chapter_title,
                        i + 1,
                        chunks.len()
                    );
                }
                Self::emit(entry);

                let align = config::get().align;
                let voice = entry.job.lock().unwrap().voice.clone();
                let speed = entry.job.lock().unwrap().speed;
                let first = synthesize_cancelable(chunk, &voice, speed, align, cancel_rx).await;
                let result = match first {
                    Ok(res) => res,
                    Err(_) => {
                        if entry.job.lock().unwrap().cancel_requested || *cancel_rx.borrow() {
                            return Err("__cancelled__".into());
                        }
                        {
                            let mut job = entry.job.lock().unwrap();
                            job.message = "Retrying after an engine error…".into();
                        }
                        Self::emit(entry);
                        if sleep_cancelable(Duration::from_secs(2), cancel_rx).await {
                            return Err("__cancelled__".into());
                        }
                        if entry.job.lock().unwrap().cancel_requested || *cancel_rx.borrow() {
                            return Err("__cancelled__".into());
                        }
                        synthesize_cancelable(chunk, &voice, speed, align, cancel_rx)
                            .await
                            .map_err(|e| e.message)?
                    }
                };

                let parsed = parse_wav(&result.wav)?;
                if parsed.bits != 16 {
                    return Err("Kokoro returned an unsupported audio depth.".into());
                }
                let bytes_per_frame = parsed.sample_rate as f64
                    * parsed.channels as f64
                    * (parsed.bits as f64 / 8.0);
                let duration = parsed.pcm.len() as f64 / bytes_per_frame;
                let times = times_from_words(chunk, &result.words)
                    .or_else(|| times_from_segments(chunk, &result.segments))
                    .unwrap_or_else(|| proportional_times(chunk, duration));
                for time in times {
                    word_times.push(chapter_duration + time.min(duration));
                }
                pcm_parts.push(parsed.pcm.to_vec());
                chapter_duration += duration;
                format = Some((parsed.sample_rate, parsed.channels, parsed.bits));
                {
                    let mut job = entry.job.lock().unwrap();
                    job.chars_used += js_len(chunk);
                    job.completed_requests += 1;
                    if let Some(c) = job.chapters.get_mut(position) {
                        c.completed += 1;
                    }
                }
                Self::persist(entry);
                Self::emit(entry);
            }

            if pcm_parts.is_empty() {
                return Err("Kokoro produced no audio for this chapter.".into());
            }

            {
                let mut job = entry.job.lock().unwrap();
                job.message = format!("Encoding “{}” to MP3…", chapter_title);
            }
            Self::emit(entry);

            let (sample_rate, channels, bits) = format.ok_or("Kokoro produced no audio for this chapter.")?;
            let mut pcm = Vec::new();
            for part in &pcm_parts {
                pcm.extend_from_slice(part);
            }
            {
                use std::io::Write;
                let mut f = fs::OpenOptions::new().append(true).open(book_pcm_path).map_err(|e| e.to_string())?;
                f.write_all(&pcm).map_err(|e| e.to_string())?;
            }
            if book_format.is_none() {
                book_format = Some((sample_rate, channels, bits));
            }
            let pcm_duration = pcm.len() as f64 / (sample_rate as f64 * channels as f64 * (bits as f64 / 8.0));
            let tmp_wav = dir.join(format!(".chapter-{chapter_index}.wav"));
            fs::write(&tmp_wav, pcm_to_wav(&pcm, sample_rate, channels, bits)).map_err(|e| e.to_string())?;
            let file = format!("{:03}-{}.mp3", chapter_index + 1, slug(&chapter_title));
            let mp3_path = dir.join(&file);
            encode_mp3(&ffmpeg_path(), &tmp_wav, &mp3_path).await?;
            let _ = fs::remove_file(&tmp_wav);

            let bytes = fs::metadata(&mp3_path).map(|m| m.len()).unwrap_or(0);
            {
                let mut job = entry.job.lock().unwrap();
                if let Some(c) = job.chapters.get_mut(position) {
                    c.file = file;
                    c.bytes = bytes;
                    c.duration_sec = (pcm_duration.round() as f64).max(1.0);
                    c.status = "done".into();
                }
                timeline.push(TimelineEntry {
                    index: chapter_index,
                    start_sec: round2(chapter_start),
                    duration_sec: round2(pcm_duration),
                    word_times: word_times.into_iter().map(round2).collect(),
                });
                chapter_start += pcm_duration;
                job.timeline = timeline.clone();
            }
            Self::persist_timeline(entry);
            {
                let mut job = entry.job.lock().unwrap();
                job.message = format!("Finished “{}”.", chapter_title);
            }
            Self::persist(entry);
            Self::emit(entry);
        }

        {
            let mut job = entry.job.lock().unwrap();
            job.message = "Encoding the full book MP3…".into();
        }
        Self::emit(entry);
        self.assemble(entry, book_format).await?;
        {
            let mut job = entry.job.lock().unwrap();
            job.status = "done".into();
            job.finished_at = now_ms();
            let plural = if job.completed_requests == 1 { "" } else { "s" };
            job.message = format!(
                "Audiobook ready — {} part{} synthesized.",
                job.completed_requests, plural
            );
        }
        Self::persist(entry);
        Self::emit(entry);
        Ok(())
    }

    async fn assemble(&self, entry: &Arc<JobEntry>, book_format: Option<(u32, u16, u16)>) -> Result<(), String> {
        let (id, title, voice) = {
            let job = entry.job.lock().unwrap();
            (job.id.clone(), job.title.clone(), job.voice.clone())
        };
        let dir = job_dir(&id);
        let done: Vec<ChapterState> = {
            let job = entry.job.lock().unwrap();
            job.chapters
                .iter()
                .filter(|c| c.status == "done" && is_safe_chapter_file(&c.file))
                .cloned()
                .collect()
        };
        let combined = dir.join("audiobook.mp3");
        let book_pcm = dir.join("book.pcm");
        let mut audio_ok = false;
        if !done.is_empty() {
            if let Some((sample_rate, channels, _bits)) = book_format {
                if encode_pcm_to_mp3(&ffmpeg_path(), &book_pcm, &combined, sample_rate, channels).await.is_ok() {
                    audio_ok = fs::metadata(&combined).map(|m| m.len() > 0).unwrap_or(false);
                }
            }
        }
        {
            let mut job = entry.job.lock().unwrap();
            job.audio = audio_ok;
        }
        let _ = fs::remove_file(&book_pcm);

        let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
        for chapter in &done {
            let bytes = fs::read(dir.join(&chapter.file)).map_err(|e| e.to_string())?;
            entries.push((
                format!("{:03} - {}.mp3", chapter.index + 1, slug(&chapter.title)),
                bytes,
            ));
        }
        let total_secs: f64 = done.iter().map(|c| c.duration_sec).sum();
        let minutes = (total_secs / 60.0).round() as i64;
        let mut manifest = vec![
            title,
            String::new(),
            format!("Voice: {voice}"),
            format!("Chapters: {}", done.len()),
            format!("Approx. length: {minutes} min"),
            format!("Generated: {}", Utc::now().format("%Y-%m-%d")),
            String::new(),
        ];
        for (i, chapter) in done.iter().enumerate() {
            let mins = ((chapter.duration_sec / 60.0).round() as i64).max(1);
            manifest.push(format!(
                "{:03}  {}  ({} min)",
                i + 1,
                chapter.title,
                mins
            ));
        }
        entries.push(("chapters.txt".into(), manifest.join("\n").into_bytes()));
        let zip_bytes = build_zip(&entries);
        fs::write(dir.join("audiobook.zip"), zip_bytes).map_err(|e| e.to_string())?;
        entry.job.lock().unwrap().zip = true;
        Ok(())
    }

    pub fn load_jobs(self: &Arc<Self>) {
        let base = jobs_dir();
        let _ = fs::create_dir_all(&base);
        let Ok(entries) = fs::read_dir(&base) else { return };
        for dir_entry in entries.flatten() {
            let name = dir_entry.file_name().to_string_lossy().to_string();
            let dir = dir_entry.path();
            let Ok(text) = fs::read_to_string(dir.join("job.json")) else { continue };
            let Ok(mut job) = serde_json::from_str::<Job>(&text) else { continue };
            let valid_uuid = uuid::Uuid::parse_str(&job.id)
                .map(|u| u.hyphenated().to_string() == job.id.to_lowercase())
                .unwrap_or(false);
            if job.id != name || !valid_uuid {
                continue;
            }
            if job.status == "running" || job.status == "queued" {
                job.status = "interrupted".into();
                job.message = "The app restarted before this job finished.".into();
                for chapter in job.chapters.iter_mut() {
                    if chapter.status == "running" {
                        chapter.status = "error".into();
                        chapter.error = "Interrupted when the app restarted.".into();
                    } else if chapter.status == "queued" {
                        chapter.status = "skipped".into();
                    }
                }
            }
            job.cancel_requested = false;
            for chapter in job.chapters.iter_mut() {
                if !chapter.file.is_empty() && !is_safe_chapter_file(&chapter.file) {
                    chapter.file.clear();
                }
                if !chapter.file.is_empty() {
                    continue;
                }
                let prefix = format!("{:03}-", chapter.index + 1);
                if let Ok(list) = fs::read_dir(&dir) {
                    for item in list.flatten() {
                        let entry_name = item.file_name().to_string_lossy().to_string();
                        if entry_name.starts_with(&prefix) && entry_name.to_lowercase().ends_with(".mp3") {
                            chapter.file = entry_name;
                            break;
                        }
                    }
                }
            }
            if dir.join("audiobook.mp3").exists() {
                job.audio = true;
            }
            if dir.join("audiobook.zip").exists() {
                job.zip = true;
            }
            job.timeline = fs::read_to_string(dir.join("timeline.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| {
                    v.get("chapters")
                        .cloned()
                        .and_then(|c| serde_json::from_value::<Vec<TimelineEntry>>(c).ok())
                })
                .unwrap_or_default();
            let (sender, _) = broadcast::channel(64);
            let (cancel, _) = watch::channel(false);
            let entry = Arc::new(JobEntry {
                job: Mutex::new(job),
                sender,
                cancel,
                chunks: Mutex::new(None),
            });
            self.entries.lock().unwrap().insert(name, entry);
        }
    }
}

pub fn read_job_book(id: &str) -> Option<StoredBook> {
    let text = fs::read_to_string(job_dir(id).join("book.json")).ok()?;
    serde_json::from_str(&text).ok()
}

async fn synthesize_cancelable(
    chunk: &str,
    voice: &str,
    speed: f64,
    align: bool,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<tts::SynthesizeResult, tts::TtsError> {
    if *cancel_rx.borrow() {
        return Err(tts::TtsError::new("__cancelled__"));
    }
    let future = tts::synthesize(chunk, voice, speed, align);
    tokio::pin!(future);
    tokio::select! {
        result = &mut future => result,
        _ = cancel_rx.changed() => Err(tts::TtsError::new("__cancelled__")),
    }
}

async fn sleep_cancelable(duration: Duration, cancel_rx: &mut watch::Receiver<bool>) -> bool {
    let sleep = tokio::time::sleep(duration);
    tokio::pin!(sleep);
    tokio::select! {
        _ = &mut sleep => false,
        _ = cancel_rx.changed() => true,
    }
}

pub fn proportional_times(text: &str, duration: f64) -> Vec<f64> {
    let indexed = tokenize_indexed(text);
    let total_chars = js_len(text).max(1) as f64;
    indexed
        .into_iter()
        .map(|(_, index)| (index as f64 / total_chars) * duration.max(0.0))
        .collect()
}

fn heard_from_segments(segments: &[Value]) -> Vec<(String, f64)> {
    let mut heard = Vec::new();
    for segment in segments {
        let segment_start = segment.get("startSec").and_then(Value::as_f64).unwrap_or(0.0);
        let Some(words) = segment.get("words").and_then(Value::as_array) else { continue };
        for word in words {
            let text = word.get("text").and_then(Value::as_str).unwrap_or("");
            let tokens = tokenize(text);
            if tokens.is_empty() {
                continue;
            }
            let start = word
                .get("startSec")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .unwrap_or(segment_start);
            let end = word
                .get("endSec")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .unwrap_or(start + 0.12);
            if tokens.len() == 1 {
                heard.push((tokens[0].clone(), start));
            } else {
                let span = (end - start).max(0.06);
                let len = tokens.len() as f64;
                for (index, token) in tokens.into_iter().enumerate() {
                    heard.push((token, start + (index as f64 / len) * span));
                }
            }
        }
    }
    heard
}

fn heard_from_words(words: &[Value]) -> Vec<(String, f64)> {
    let mut heard = Vec::new();
    for word in words {
        let text = word.get("text").and_then(Value::as_str).unwrap_or("");
        let tokens = tokenize(text);
        if tokens.is_empty() {
            continue;
        }
        let start = word
            .get("startSec")
            .and_then(Value::as_f64)
            .filter(|v| *v != 0.0)
            .unwrap_or(0.0);
        let end = word
            .get("endSec")
            .and_then(Value::as_f64)
            .filter(|v| *v != 0.0)
            .unwrap_or(start + 0.12);
        if tokens.len() == 1 {
            heard.push((tokens[0].clone(), start));
        } else {
            let span = (end - start).max(0.06);
            let len = tokens.len() as f64;
            for (index, token) in tokens.into_iter().enumerate() {
                heard.push((token, start + (index as f64 / len) * span));
            }
        }
    }
    heard
}

pub fn align_heard_times(text: &str, heard: &[(String, f64)]) -> Option<Vec<f64>> {
    let source = tokenize(text);
    if source.is_empty() {
        return Some(Vec::new());
    }
    if heard.is_empty() {
        return None;
    }
    let norm = |v: &str| v.to_lowercase();
    if heard.len() == source.len()
        && source
            .iter()
            .enumerate()
            .all(|(i, token)| norm(token) == norm(&heard[i].0))
    {
        return Some(heard.iter().map(|(_, start)| *start).collect());
    }
    let n = source.len();
    let m = heard.len();
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if norm(&source[i]) == norm(&heard[j].0) {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < n && j < m {
        if norm(&source[i]) == norm(&heard[j].0) {
            pairs.push((i, j));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    if pairs.is_empty() || (pairs.len() as f64) < (n as f64 * 0.2).min(3.0) {
        return None;
    }
    let mut times: Vec<Option<f64>> = vec![None; n];
    for (source_index, heard_index) in &pairs {
        times[*source_index] = Some(heard[*heard_index].1);
    }
    let pace = if pairs.len() > 1 {
        let first = pairs[0];
        let last = pairs[pairs.len() - 1];
        (heard[last.1].1 - heard[first.1].1) / ((last.0 - first.0).max(1) as f64)
    } else {
        0.15
    };
    let step = pace.max(0.05);
    let first = pairs[0];
    let first_time = times[first.0].unwrap_or(0.0);
    for k in 0..first.0 {
        times[k] = Some((first_time - (first.0 - k) as f64 * step).max(0.0));
    }
    for p in 0..pairs.len().saturating_sub(1) {
        let (i1, j1) = pairs[p];
        let (i2, j2) = pairs[p + 1];
        let t1 = heard[j1].1;
        let t2 = heard[j2].1;
        for k in (i1 + 1)..i2 {
            times[k] = Some(t1 + ((t2 - t1) * (k - i1) as f64) / (i2 - i1) as f64);
        }
    }
    let last = pairs[pairs.len() - 1];
    let last_time = times[last.0].unwrap_or(0.0);
    for k in (last.0 + 1)..n {
        times[k] = Some(last_time + (k - last.0) as f64 * step);
    }
    Some(times.into_iter().map(|t| t.unwrap_or(0.0)).collect())
}

pub fn times_from_segments(text: &str, segments: &[Value]) -> Option<Vec<f64>> {
    align_heard_times(text, &heard_from_segments(segments))
}

pub fn times_from_words(text: &str, words: &[Value]) -> Option<Vec<f64>> {
    align_heard_times(text, &heard_from_words(words))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_word_times_pass_through() {
        let words = vec![
            json!({"text": "Hello", "startSec": 0.1, "endSec": 0.3}),
            json!({"text": "world", "startSec": 0.4, "endSec": 0.7}),
        ];
        let times = times_from_words("Hello world", &words).unwrap();
        assert_eq!(times, vec![0.1, 0.4]);
    }

    #[test]
    fn lcs_aligns_drifting_tokens() {
        let words = vec![
            json!({"text": "One", "startSec": 0.0, "endSec": 0.2}),
            json!({"text": "two,", "startSec": 0.3, "endSec": 0.5}),
            json!({"text": "three", "startSec": 0.6, "endSec": 0.9}),
        ];
        let times = times_from_words("One 2 two three", &words).unwrap();
        assert_eq!(times.len(), 4);
        assert_eq!(times[0], 0.0);
        assert!((times[3] - 0.6).abs() < 1e-9);
    }

    #[test]
    fn safe_chapter_files_reject_traversal() {
        assert!(is_safe_chapter_file("001-hello.mp3"));
        assert!(!is_safe_chapter_file("../001.mp3"));
        assert!(!is_safe_chapter_file("a/b.mp3"));
        assert!(!is_safe_chapter_file("notes.txt"));
    }
}
