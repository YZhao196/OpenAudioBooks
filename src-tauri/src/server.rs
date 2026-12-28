use crate::app::{directory_usage, AppContext, BookEntry, NoopWindow};
use crate::config;
use crate::chunk::chunk_text;
use crate::extract::extract_book;
use crate::jobs::{is_safe_chapter_file, now_ms, JobError};
use crate::paths::{data_dir, pdfjs_module, public_dir, root_dir};
use crate::sanitize::scrub_paths;
use crate::tts;
use crate::update;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, Request, State};
use axum::http::header::{self, HeaderValue};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::mpsc;

const PREVIEW_TEXT: &str = "Hello. This is how this voice will read your book.";
const MAX_ACTIVE_UPLOADS: usize = 2;
const MAX_OPEN_BOOKS: usize = 50;
const MAX_OPEN_BOOK_CHARS: usize = 100_000_000; // text kept in memory, all open books
const MAX_UPLOAD_BUFFER_BYTES: usize = 200 * 1024 * 1024;
const MAX_ACTIVE_JOBS: usize = 2;
const MAX_PREVIEW_FILES: usize = 200;
const MAX_UPLOAD_BYTES: usize = 120 * 1024 * 1024;
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; media-src 'self' blob:; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

fn json_response(status: StatusCode, value: Value) -> Response {
    let mut res = (status, Json(value)).into_response();
    res.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json; charset=utf-8"));
    res
}

fn err(status: u16, message: impl Into<String>) -> Response {
    let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_response(code, json!({ "error": message.into() }))
}

fn handle_job_result<T>(result: Result<T, JobError>, ok: impl FnOnce(T) -> Value) -> Response {
    match result {
        Ok(value) => json_response(StatusCode::OK, ok(value)),
        Err(error) => err(error.status, scrub_paths(&error.message)),
    }
}

/* --------------------------------------------------------------- request guard */

fn hostname_of(host_header: &str) -> String {
    // Strict authority parse: host plus an optional all-digit port. Userinfo ("@"),
    // junk after the port or a second colon make it fail closed (empty string).
    let trimmed = host_header.trim();
    let (host, rest) = if let Some(inner) = trimmed.strip_prefix('[') {
        match inner.find(']') {
            Some(end) => (&inner[..end], &inner[end + 1..]),
            None => return String::new(),
        }
    } else {
        match trimmed.split_once(':') {
            Some((h, _)) => (h, &trimmed[h.len()..]),
            None => (trimmed, ""),
        }
    };
    let port_ok = rest.is_empty()
        || (rest.starts_with(':') && rest.len() > 1 && rest.len() <= 6 && rest[1..].bytes().all(|b| b.is_ascii_digit()));
    let host_ok = !host.is_empty()
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b':');
    if port_ok && host_ok {
        host.to_lowercase()
    } else {
        String::new()
    }
}

fn is_loopback_host(host_header: &str) -> bool {
    matches!(hostname_of(host_header).as_str(), "127.0.0.1" | "localhost" | "::1")
}

fn same_origin(origin: &str, host_header: &str) -> bool {
    let Ok(url) = url::Url::parse(origin) else { return false };
    if url.scheme() != "http" && url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else { return false };
    let authority = match url.port() {
        Some(port) => format!("{}:{}", host, port),
        None => host.to_string(),
    };
    authority.to_lowercase() == host_header.trim().to_lowercase()
}

fn is_state_changing(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

fn same_site_request(headers: &HeaderMap, host_header: &str) -> bool {
    if let Some(site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        let site = site.to_lowercase();
        if !site.is_empty() {
            return site == "same-origin" || site == "none";
        }
    }
    if let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) {
        return same_origin(origin, host_header);
    }
    false
}

/// Cookie name carries the port: browsers do not separate 127.0.0.1 cookies by port.
fn key_cookie(host_header: &str) -> String {
    let port = host_header.rsplit_once(':').map(|(_, p)| p).unwrap_or("80");
    format!("oab_key_{port}")
}

fn has_api_key(headers: &HeaderMap, host_header: &str, key: &str) -> bool {
    let wanted = format!("{}={key}", key_cookie(host_header));
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .any(|c| c.trim() == wanted)
}

/// `GET /page?key=<launch key>` stores the key as a cookie and drops it from the address bar.
fn key_login(req: &Request, host_header: &str) -> Option<Response> {
    let key = config::api_key();
    if req.method() != Method::GET || req.uri().query() != Some(&format!("key={key}")) {
        return None;
    }
    let path = req.uri().path();
    let target = if path.starts_with("//") { "/" } else { path };
    let cookie = format!("{}={key}; Path=/; HttpOnly; SameSite=Strict", key_cookie(host_header));
    Some(
        (
            StatusCode::SEE_OTHER,
            [(header::LOCATION, target.to_string()), (header::SET_COOKIE, cookie)],
        )
            .into_response(),
    )
}

async fn guard(State(_ctx): State<Arc<AppContext>>, req: Request, next: Next) -> Response {
    let is_setup_page = req.uri().path() == "/setup.html" || req.uri().path() == "/setup";
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !is_loopback_host(&host) {
        return err(403, "Forbidden.");
    }
    let site = req
        .headers()
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    if !site.is_empty() && site != "same-origin" && site != "none" {
        return err(403, "Cross-site request blocked.");
    }
    if is_state_changing(req.method()) {
        if let Some(origin) = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
            if !same_origin(origin, &host) {
                return err(403, "Cross-origin request blocked.");
            }
        }
    } else {
        let route_path = {
            let p = req.uri().path().to_lowercase();
            let trimmed = p.trim_end_matches('/');
            if trimmed.is_empty() { "/".to_string() } else { trimmed.to_string() }
        };
        if matches!(route_path.as_str(), "/api/storage" | "/api/health" | "/api/settings")
            && !same_site_request(req.headers(), &host)
        {
            return err(403, "This endpoint requires a same-origin request.");
        }
    }
    if let Some(login) = key_login(&req, &host) {
        return login;
    }
    if req.uri().path().starts_with("/api/") && !has_api_key(req.headers(), &host, config::api_key()) {
        return err(401, "Open the app using the address it printed when it started.");
    }
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    let csp = if is_setup_page {
        "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'"
    } else {
        CSP
    };
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(csp));
    headers.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    res
}

fn same_site_from_headers(headers: &HeaderMap) -> bool {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    same_site_request(headers, host)
}

/* ------------------------------------------------------------------ file send */

fn file_response(
    path: &Path,
    content_type: &str,
    download_name: Option<&str>,
    cache_control: Option<&str>,
    range_header: Option<&str>,
) -> Response {
    let Ok(meta) = std::fs::metadata(path) else {
        return err(404, "File missing.");
    };
    let total = meta.len();
    let mut status = StatusCode::OK;
    let mut start = 0u64;
    let mut end = total.saturating_sub(1);
    let mut content_range: Option<String> = None;
    if let Some(range) = range_header {
        if let Some(rest) = range.strip_prefix("bytes=") {
            let first = rest.split(',').next().unwrap_or("");
            let (s, e) = first.split_once('-').unwrap_or(("", ""));
            let parsed_start = s.trim().parse::<u64>().ok();
            let parsed_end = e.trim().parse::<u64>().ok();
            let ok = match (parsed_start, parsed_end) {
                (Some(s), Some(e)) if s <= e && s < total => {
                    start = s;
                    end = e.min(total.saturating_sub(1));
                    true
                }
                (Some(s), None) if s < total => {
                    start = s;
                    end = total - 1;
                    true
                }
                (None, Some(suffix)) if suffix > 0 && total > 0 => {
                    let len = suffix.min(total);
                    start = total - len;
                    end = total - 1;
                    true
                }
                _ => false,
            };
            if ok {
                status = StatusCode::PARTIAL_CONTENT;
                content_range = Some(format!("bytes {start}-{end}/{total}"));
            }
        }
    }
    let len = if total == 0 { 0 } else { end.saturating_sub(start) + 1 };
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return err(404, "File missing."),
    };
    let tokio_file = tokio::fs::File::from_std(file);
    let stream = stream_file_slice(tokio_file, start, len);
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, len.to_string())
        .header(header::ACCEPT_RANGES, "bytes");
    if let Some(cr) = content_range {
        builder = builder.header(header::CONTENT_RANGE, cr);
    }
    if let Some(cache) = cache_control {
        builder = builder.header(header::CACHE_CONTROL, cache);
    }
    if let Some(name) = download_name {
        let ascii: String = name
            .chars()
            .map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '_' })
            .collect();
        let ascii = ascii.replace('"', "_");
        let encoded = percent_encode(name);
        builder = builder.header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}"),
        );
    }
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| err(500, "Something went wrong on the server."))
}

fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn stream_file_slice(
    file: tokio::fs::File,
    start: u64,
    len: u64,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    stream_unfold(file, start, len)
}

fn stream_unfold(
    mut file: tokio::fs::File,
    start: u64,
    len: u64,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    use futures_util::stream::unfold;
    let setup = (file, start, len, false);
    unfold(setup, |(mut file, start, mut remaining, mut positioned)| async move {
        if !positioned {
            positioned = true;
            if start > 0 {
                if let Err(e) = file.seek(std::io::SeekFrom::Start(start)).await {
                    return Some((Err(e), (file, start, 0, positioned)));
                }
            }
        }
        if remaining == 0 {
            return None;
        }
        let want = remaining.min(64 * 1024) as usize;
        let mut buf = vec![0u8; want];
        match file.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                remaining -= n as u64;
                Some((Ok(Bytes::from(buf)), (file, start, remaining, positioned)))
            }
            Err(e) => Some((Err(e), (file, start, 0, positioned))),
        }
    })
}

/* --------------------------------------------------------------------- static */

fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).as_deref() {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("png") => "image/png",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("wasm") => "application/wasm",
        Some("txt") => "text/plain; charset=utf-8",
        Some("pdf") => "application/pdf",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        _ => "application/octet-stream",
    }
}

/// Only plain path segments: no "..", backslashes, or ":" (drive letters like C:, NTFS streams).
/// A drive-prefixed segment would make Path::join replace the public dir on Windows.
fn is_plain_relative_path(relative: &str) -> bool {
    !(relative.split('/').any(|seg| seg == ".." || seg.contains('\\') || seg.contains(':'))
        || std::path::Path::new(relative)
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_))))
}

async fn static_handler(State(_ctx): State<Arc<AppContext>>, req: Request) -> Response {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return err(404, "Not found.");
    }
    let raw_path = percent_decode_str(req.uri().path());
    let relative = raw_path.trim_start_matches('/');
    // Only plain path segments: no "..", backslashes, or ":" (drive letters like C:, NTFS streams).
    // A drive-prefixed segment would make Path::join replace the public dir on Windows.
    if !is_plain_relative_path(relative) {
        return err(404, "Not found.");
    }
    let base = public_dir();
    let mut candidate = base.join(relative);
    if relative.is_empty() || relative.ends_with('/') {
        candidate = candidate.join("index.html");
    } else if !candidate.exists() {
        let html_candidate = candidate.with_extension(format!(
            "{}.html",
            candidate.extension().and_then(|e| e.to_str()).unwrap_or("")
        ));
        let plain_html = PathBuf::from(format!("{}.html", candidate.to_string_lossy()));
        if plain_html.is_file() {
            candidate = plain_html;
        } else if html_candidate.is_file() {
            candidate = html_candidate;
        }
    }
    if !candidate.is_file() {
        return err(404, "Not found.");
    }
    let range = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok()).map(str::to_string);
    let mut res = file_response(&candidate, mime_for(&candidate), None, Some("no-cache"), range.as_deref());
    if req.method() == Method::HEAD {
        *res.body_mut() = Body::empty();
    }
    res
}

fn percent_decode_str(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(value) = u8::from_str_radix(&String::from_utf8_lossy(&bytes[i + 1..i + 3]), 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

async fn vendor_pdf(State(_ctx): State<Arc<AppContext>>, AxumPath(name): AxumPath<String>) -> Response {
    if name != "pdf.mjs" && name != "pdf.worker.mjs" {
        return err(404, "Not found.");
    }
    let Some(path) = pdfjs_module(&name) else {
        return err(404, "Not found.");
    };
    file_response(&path, "text/javascript; charset=utf-8", None, Some("no-cache"), None)
}

/* ------------------------------------------------------------------ handlers */

async fn api_update(
    State(ctx): State<Arc<AppContext>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let force = query.get("force").map(String::as_str) == Some("1") && same_site_from_headers(&headers);
    if !force && !config::get().check_updates {
        return json_response(StatusCode::OK, json!({ "available": false, "disabled": true }));
    }
    json_response(StatusCode::OK, update::update_info(&ctx, force).await)
}

async fn api_update_install(State(ctx): State<Arc<AppContext>>) -> Response {
    match update::start_install(&ctx) {
        Ok(()) => json_response(StatusCode::ACCEPTED, json!({ "ok": true })),
        Err(message) => err(409, message),
    }
}

async fn api_update_status(State(ctx): State<Arc<AppContext>>) -> Response {
    let status = update::status(&ctx);
    json_response(StatusCode::OK, serde_json::to_value(status).unwrap_or_else(|_| json!({})))
}

async fn api_health(State(ctx): State<Arc<AppContext>>) -> Response {
    let mut value = config::public_settings();
    if let Some(obj) = value.as_object_mut() {
        obj.insert("ok".into(), Value::Bool(true));
        obj.insert("engine".into(), ctx.engine.status().await);
        obj.insert("ffmpeg".into(), Value::Bool(ctx.ffmpeg_available().await));
    }
    json_response(StatusCode::OK, value)
}

async fn api_get_settings(State(ctx): State<Arc<AppContext>>) -> Response {
    let mut value = config::public_settings();
    if let Some(obj) = value.as_object_mut() {
        obj.insert("engine".into(), ctx.engine.status().await);
        obj.insert("ffmpeg".into(), Value::Bool(ctx.ffmpeg_available().await));
    }
    json_response(StatusCode::OK, value)
}

async fn api_post_settings(
    State(ctx): State<Arc<AppContext>>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(body) = match body {
        Ok(v) => v,
        Err(rejection) => {
            if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
                return err(413, "That file is too large. The limit is 120 MB.");
            }
            return err(400, "Malformed JSON request.");
        }
    };
    config::update(&body);
    let mut value = config::public_settings();
    if let Some(obj) = value.as_object_mut() {
        obj.insert("engine".into(), ctx.engine.status().await);
        obj.insert("ffmpeg".into(), Value::Bool(ctx.ffmpeg_available().await));
    }
    json_response(StatusCode::OK, value)
}

async fn api_engine_restart(State(ctx): State<Arc<AppContext>>) -> Response {
    ctx.engine.restart().await;
    *ctx.voice_cache.lock().unwrap() = None;
    json_response(
        StatusCode::OK,
        json!({
            "engine": ctx.engine.status().await,
            "ffmpeg": ctx.ffmpeg_available().await,
        }),
    )
}

fn storage_usage() -> (u64, u64, u64, u64, u64, u64) {
    let data = data_dir();
    let (jobs_bytes, _) = directory_usage(&data.join("jobs"));
    let (previews_bytes, previews_files) = directory_usage(&data.join("previews"));
    let (books_bytes, _) = directory_usage(&data.join("books"));
    let (tmp_bytes, _) = directory_usage(&data.join("tts-tmp"));
    let total = jobs_bytes + previews_bytes + books_bytes + tmp_bytes;
    (jobs_bytes, previews_bytes, previews_files, books_bytes, tmp_bytes, total)
}

async fn api_storage(State(ctx): State<Arc<AppContext>>) -> Response {
    let (jobs_bytes, previews_bytes, previews_files, books_bytes, tmp_bytes, total_bytes) = storage_usage();
    let list = ctx.jobs.list_jobs();
    let budget_bytes = config::storage_budget_bytes();
    let active = list.iter().filter(|j| j.status == "queued" || j.status == "running").count();
    json_response(
        StatusCode::OK,
        json!({
            "dataDir": "data",
            "jobs": list.len(),
            "activeJobs": active,
            "finishedJobs": list.len() - active,
            "jobsBytes": jobs_bytes,
            "previewsBytes": previews_bytes,
            "previewsFiles": previews_files,
            "booksBytes": books_bytes,
            "tmpBytes": tmp_bytes,
            "totalBytes": total_bytes,
            "budgetGb": config::get().storage_budget_gb,
            "budgetBytes": budget_bytes,
            "overBudget": total_bytes >= budget_bytes,
        }),
    )
}

async fn api_storage_previews(State(_ctx): State<Arc<AppContext>>) -> Response {
    let mut removed = 0;
    let dir = data_dir().join("previews");
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let ok = if path.is_dir() {
                std::fs::remove_dir_all(&path).is_ok()
            } else {
                std::fs::remove_file(&path).is_ok()
            };
            if ok {
                removed += 1;
            }
        }
    }
    json_response(StatusCode::OK, json!({ "ok": true, "removed": removed }))
}

/// A `<uuid>.pdf` upload copy that no open book uses. A copy written moments ago may belong to an
/// upload that isn't registered yet, so it is kept (as is anything whose age is unknown).
fn is_stale_upload_copy(path: &std::path::Path, age: Option<std::time::Duration>, open: &HashSet<String>) -> bool {
    let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    path.extension().and_then(|e| e.to_str()) == Some("pdf")
        && uuid::Uuid::parse_str(id).is_ok()
        && age.is_some_and(|a| a >= std::time::Duration::from_secs(120))
        && !open.contains(id)
}

async fn api_storage_temp(State(ctx): State<Arc<AppContext>>) -> Response {
    if ctx.jobs.active_count() > 0 {
        return err(409, "Wait for the active job to finish before clearing temporary audio.");
    }
    let mut removed = 0;
    let dir = data_dir().join("tts-tmp");
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let ok = if path.is_dir() {
                std::fs::remove_dir_all(&path).is_ok()
            } else {
                std::fs::remove_file(&path).is_ok()
            };
            if ok {
                removed += 1;
            }
        }
    }
    // Uploaded-book copies whose upload is no longer open (e.g. left from a previous run).
    if let Ok(entries) = std::fs::read_dir(data_dir().join("books")) {
        let open: HashSet<String> = ctx.books.lock().unwrap().keys().cloned().collect();
        for entry in entries.flatten() {
            let path = entry.path();
            let age = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            if path.is_file() && is_stale_upload_copy(&path, age, &open) && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    json_response(StatusCode::OK, json!({ "ok": true, "removed": removed }))
}

async fn api_storage_finished_jobs(State(ctx): State<Arc<AppContext>>) -> Response {
    let removed = ctx.jobs.remove_finished();
    json_response(StatusCode::OK, json!({ "ok": true, "removed": removed }))
}

async fn api_voices(
    State(ctx): State<Arc<AppContext>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let force = query.get("force").map(String::as_str) == Some("1") && same_site_from_headers(&headers);
    {
        let cached = ctx.voice_cache.lock().unwrap().clone();
        if !force {
            if let Some((at, list)) = cached {
                if at.elapsed() < Duration::from_secs(10 * 60) {
                    return json_response(StatusCode::OK, json!({ "voices": list, "cached": true }));
                }
            }
        }
    }
    match tts::voices(false).await {
        Ok(list) => {
            *ctx.voice_cache.lock().unwrap() = Some((std::time::Instant::now(), list.clone()));
            json_response(StatusCode::OK, json!({ "voices": list, "cached": false }))
        }
        Err(error) => {
            eprintln!("{}", error.message);
            err(500, "Something went wrong on the server.")
        }
    }
}

async fn api_voices_download(
    State(ctx): State<Arc<AppContext>>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(body) = match body {
        Ok(v) => v,
        Err(_) => return err(400, "Malformed JSON request."),
    };
    let group = body.get("group").and_then(Value::as_str).unwrap_or("").to_string();
    if group != "piper-high" && group != "piper-medium" {
        return err(400, "Choose which fast voices to download.");
    }
    let lock = {
        let mut locks = ctx.voice_locks.lock().unwrap();
        locks
            .entry(group.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    };
    let _guard = lock.lock().await;
    let catalog = match tts::voices(true).await {
        Ok(list) => list,
        Err(_) => return err(500, "Something went wrong on the server."),
    };
    let want_high = group == "piper-high";
    let wanted: Vec<Value> = catalog
        .into_iter()
        .filter(|v| {
            v.get("engine").and_then(Value::as_str) == Some("piper")
                && (v.get("grade").and_then(Value::as_str) == Some("High")) == want_high
        })
        .collect();
    let missing: Vec<Value> = wanted
        .into_iter()
        .filter(|v| v.get("downloaded").and_then(Value::as_bool) != Some(true))
        .collect();
    let mut models: Vec<String> = Vec::new();
    for voice in &missing {
        let model = voice.get("model").and_then(Value::as_str).unwrap_or("").to_string();
        if model.is_empty() {
            continue;
        }
        let name = voice
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&model)
            .to_string();
        let mut command = tokio::process::Command::new(crate::paths::python_command());
        command
            .arg(root_dir().join("tts_service.py"))
            .arg("--download-voice")
            .arg(&model)
            .env("OPEN_AUDIOBOOKS_DATA", crate::paths::data_dir())
            .current_dir(root_dir())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        let result = tokio::time::timeout(Duration::from_secs(20 * 60), command.output()).await;
        let ok = matches!(&result, Ok(Ok(output)) if output.status.success());
        if !ok {
            return err(
                502,
                format!("Could not download the {name} voice. Check the connection and try again."),
            );
        }
        models.push(model);
    }
    *ctx.voice_cache.lock().unwrap() = None;
    json_response(StatusCode::OK, json!({ "ok": true, "group": group, "models": models }))
}

fn preview_file(voice: &str, speed: f64) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(format!("{voice}\n{}\n{PREVIEW_TEXT}", js_number(speed)).as_bytes());
    let digest: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let key = &digest[..12];
    let safe_voice: String = voice
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    let speed_text = js_number(speed).replace('.', "_");
    data_dir().join("previews").join(format!("{safe_voice}-{speed_text}-{key}.wav"))
}

fn js_number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        let s = format!("{value}");
        s
    }
}

fn prune_previews() {
    let dir = data_dir().join("previews");
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    let names: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    if names.len() < MAX_PREVIEW_FILES {
        return;
    }
    let mut files: Vec<(PathBuf, std::time::SystemTime)> = names
        .into_iter()
        .map(|p| {
            let mtime = std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            (p, mtime)
        })
        .collect();
    files.sort_by_key(|(_, mtime)| *mtime);
    let excess = files.len() - MAX_PREVIEW_FILES + 1;
    for (path, _) in files.into_iter().take(excess) {
        let _ = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
    }
}

async fn api_voice_preview(
    State(ctx): State<Arc<AppContext>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(body) = match body {
        Ok(v) => v,
        Err(_) => return err(400, "Malformed JSON request."),
    };
    let voice = body.get("voice").and_then(Value::as_str).unwrap_or("");
    if voice.is_empty() {
        return err(400, "Choose a voice.");
    }
    let voice_id: String = voice.chars().take(64).collect();
    let speed_raw = body.get("speed").and_then(Value::as_f64).unwrap_or(0.0);
    let speed = if speed_raw == 0.0 { 1.0 } else { speed_raw }.clamp(0.5, 2.0);
    let file = preview_file(&voice_id, speed);
    if !file.exists() {
        prune_previews();
        let lock = {
            let mut locks = ctx.preview_locks.lock().unwrap();
            locks
                .entry(file.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let _guard = lock.lock().await;
        if !file.exists() {
            ctx.preview_jobs.lock().unwrap().insert(file.clone());
            let result = tts::synthesize(PREVIEW_TEXT, &voice_id, speed, false).await;
            ctx.preview_jobs.lock().unwrap().remove(&file);
            match result {
                Ok(synth) => {
                    if let Some(parent) = file.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if std::fs::write(&file, &synth.wav).is_err() {
                        return err(500, "Something went wrong on the server.");
                    }
                }
                // The engine's 4xx messages are user-facing ("Unknown voice", "not available in this install").
                Err(e) if (400..500).contains(&e.status) => return err(e.status, scrub_paths(&e.message)),
                Err(_) => return err(500, "Something went wrong on the server."),
            }
        }
    }
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).map(str::to_string);
    file_response(&file, "audio/wav", None, Some("private, max-age=86400"), range.as_deref())
}

/* ------------------------------------------------------------------ books */

const UPLOAD_CONTENT_TYPES: &[&str] = &[
    "application/pdf",
    "application/epub+zip",
    "application/zip",
    "application/x-zip-compressed",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/vnd.oasis.opendocument.text",
    "application/msword",
    "application/rtf",
    "text/rtf",
    "application/x-mobipocket-ebook",
    "application/vnd.amazon.ebook",
    "application/x-mobi8-ebook",
    "application/x-fictionbook+xml",
    "application/xml",
    "text/xml",
    "application/xhtml+xml",
    "application/octet-stream",
    "text/plain",
    "text/markdown",
    "text/x-markdown",
    "text/html",
];

fn is_allowed_upload_type(headers: &HeaderMap) -> bool {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    UPLOAD_CONTENT_TYPES.contains(&content_type.as_str())
}

/// Releases the upload slot even when the client disconnects and the handler future is dropped.
struct UploadSlot {
    ctx: Arc<AppContext>,
    declared: usize,
}

impl Drop for UploadSlot {
    fn drop(&mut self) {
        self.ctx.upload_active.fetch_sub(1, Ordering::SeqCst);
        let _ = self.ctx.upload_bytes.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
            Some(v.saturating_sub(self.declared))
        });
    }
}

async fn upload_gate(State(ctx): State<Arc<AppContext>>, req: Request, next: Next) -> Response {
    let declared = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0)
        .min(MAX_UPLOAD_BUFFER_BYTES + 1); // a huge declared length must not overflow the counter
    // Reserve atomically, then roll back if over the limits (no check-then-act gap).
    let prev = ctx.upload_active.fetch_add(1, Ordering::SeqCst);
    let prev_bytes = ctx.upload_bytes.fetch_add(declared, Ordering::SeqCst);
    let slot = UploadSlot { ctx: ctx.clone(), declared };
    if prev >= MAX_ACTIVE_UPLOADS {
        drop(slot);
        return err(429, "Too many uploads in progress. Try again shortly.");
    }
    if declared > 0 && prev_bytes + declared > MAX_UPLOAD_BUFFER_BYTES {
        drop(slot);
        return err(429, "Too much upload data is being processed at once. Try again shortly.");
    }
    let res = next.run(req).await;
    drop(slot);
    res
}

async fn api_upload_book(
    State(ctx): State<Arc<AppContext>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Result<Bytes, axum::extract::rejection::BytesRejection>,
) -> Response {
    let bytes = match body {
        Ok(b) => b,
        Err(rejection) => {
            if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
                return err(413, "That file is too large. The limit is 120 MB.");
            }
            return err(413, "That file is too large. The limit is 120 MB.");
        }
    };
    if !is_allowed_upload_type(&headers) {
        return err(400, "No file was received.");
    }
    let raw_name = query.get("name").cloned().unwrap_or_else(|| "book".into());
    let filename: String = raw_name
        .chars()
        .take(240)
        .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { ' ' } else { c })
        .collect();
    if bytes.is_empty() {
        return err(400, "No file was received.");
    }
    let book = match extract_book(&bytes, &filename).await {
        Ok(book) => book,
        Err(error) => {
            if let Some(status) = error.status {
                return err(status, scrub_paths(&error.message));
            }
            eprintln!("{}", error.message);
            return err(422, "Could not read this file. Check that it is a supported, valid ebook.");
        }
    };
    if ctx.books.lock().unwrap().len() >= MAX_OPEN_BOOKS {
        return err(429, "Too many books are open. Generate or wait for older uploads to expire (about 2 hours).");
    }
    let id = uuid::Uuid::new_v4().to_string();
    let mut file: Option<PathBuf> = None;
    if book.format == "PDF" {
        let path = data_dir().join("books").join(format!("{id}.pdf"));
        if std::fs::write(&path, &bytes).is_ok() {
            file = Some(path);
        }
    }
    let chapters: Vec<Value> = book
        .chapters
        .iter()
        .map(|c| {
            json!({
                "index": c.index,
                "title": c.title,
                "chars": c.chars,
                "words": c.words,
                "seconds": c.seconds,
                "frontMatter": c.front_matter,
                "pageStart": c.page_start,
                "pageEnd": c.page_end,
                "text": c.text,
            })
        })
        .collect();
    let response = json!({
        "bookId": id,
        "title": book.title,
        "format": book.format,
        "totalChars": book.total_chars,
        "totalWords": book.total_words,
        "seconds": book.seconds,
        "warnings": book.warnings,
        "chapters": chapters,
    });
    {
        let mut books = ctx.books.lock().unwrap();
        let open: usize = books.values().map(|b| b.book.total_chars).sum();
        if open + book.total_chars > MAX_OPEN_BOOK_CHARS {
            if let Some(path) = &file {
                let _ = std::fs::remove_file(path);
            }
            return err(429, "Too many large books are open. Wait for older uploads to expire (about 2 hours).");
        }
        books.insert(id.clone(), BookEntry { book, created_at: now_ms(), file });
    }
    json_response(StatusCode::OK, response)
}

async fn api_book_file(
    State(ctx): State<Arc<AppContext>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let file = {
        let books = ctx.books.lock().unwrap();
        let Some(book) = books.get(&id) else {
            return err(404, "The uploaded book has expired. Upload it again.");
        };
        match book.file.clone() {
            Some(path) if path.is_file() => path,
            _ => return err(404, "Page previews are only available for PDF books."),
        }
    };
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).map(str::to_string);
    let mut res = file_response(&file, "application/pdf", None, Some("no-cache"), range.as_deref());
    res.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("inline; filename=\"book.pdf\""),
    );
    res
}

async fn api_book_text(
    State(ctx): State<Arc<AppContext>>,
    AxumPath((id, n)): AxumPath<(String, usize)>,
) -> Response {
    let books = ctx.books.lock().unwrap();
    let Some(entry) = books.get(&id) else {
        return err(404, "Book not found. Upload it again.");
    };
    let Some(chapter) = entry.book.chapters.iter().find(|c| c.index == n) else {
        return err(404, "Chapter not found.");
    };
    json_response(
        StatusCode::OK,
        json!({ "index": chapter.index, "title": chapter.title, "text": chapter.text }),
    )
}

async fn api_create_job(
    State(ctx): State<Arc<AppContext>>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(body) = match body {
        Ok(v) => v,
        Err(rejection) => {
            if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
                return err(413, "That file is too large. The limit is 120 MB.");
            }
            return err(400, "Malformed JSON request.");
        }
    };
    let book_id = body.get("bookId").and_then(Value::as_str).unwrap_or("").to_string();
    let entry = {
        let books = ctx.books.lock().unwrap();
        match books.get(&book_id) {
            Some(entry) => entry.clone(),
            None => return err(410, "The uploaded book has expired. Upload it again."),
        }
    };
    let voice = body.get("voice").and_then(Value::as_str).unwrap_or("").to_string();
    if voice.is_empty() {
        return err(400, "Choose a voice.");
    }
    let status = ctx.engine.status().await;
    let phase = status.get("phase").and_then(Value::as_str).unwrap_or("");
    let online = status.get("online").and_then(Value::as_bool).unwrap_or(false);
    if phase == "error" || (!online && phase != "loading" && phase != "starting") {
        let message = status
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .unwrap_or("The Kokoro engine is not ready.");
        return err(503, scrub_paths(message));
    }
    if !ctx.ffmpeg_available().await {
        return err(503, "ffmpeg is required to encode chapters to MP3. Install ffmpeg and restart the app.");
    }
    // Held until the job is registered (no await below), so two requests can't both pass the caps.
    static ADMISSION: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _admission = ADMISSION.lock().unwrap_or_else(|e| e.into_inner());
    if ctx.jobs.active_count() >= MAX_ACTIVE_JOBS {
        return err(429, "Two generations are already running. Wait for one to finish.");
    }
    let (_, _, _, _, _, total) = storage_usage();
    if let Some(message) = config::storage_budget_error(total) {
        return err(507, message);
    }
    let chapters: Vec<usize> = body
        .get("chapters")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| match v {
                    Value::Number(n) => n.as_u64().map(|n| n as usize),
                    Value::String(s) => s.trim().parse::<usize>().ok(),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    let cfg = config::get();
    let mut requests = 0usize;
    let mut chars = 0usize;
    let mut seconds = 0usize;
    for index in &chapters {
        if let Some(chapter) = entry.book.chapters.get(*index) {
            requests += chunk_text(&chapter.text, cfg.chunk_chars).len();
            chars += chapter.chars;
            seconds += chapter.seconds;
        }
    }
    // Same range the engine and the voice preview enforce, so the stored job shows the speed actually used.
    let speed = body.get("speed").and_then(Value::as_f64).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0).clamp(0.5, 2.0);
    let job = match ctx.jobs.create_job(&entry.book, &chapters, &voice, speed) {
        Ok(job) => job,
        Err(error) => return err(error.status, scrub_paths(&error.message)),
    };
    json_response(
        StatusCode::CREATED,
        json!({
            "job": job,
            "estimate": { "requests": requests, "chars": chars, "seconds": seconds },
        }),
    )
}

async fn api_list_jobs(State(ctx): State<Arc<AppContext>>) -> Response {
    json_response(StatusCode::OK, json!({ "jobs": ctx.jobs.list_jobs() }))
}

async fn api_get_job(State(ctx): State<Arc<AppContext>>, AxumPath(id): AxumPath<String>) -> Response {
    match ctx.jobs.get_public_job(&id) {
        Some(job) => json_response(StatusCode::OK, json!({ "job": job })),
        None => err(404, "Job not found."),
    }
}

async fn api_job_text(
    State(ctx): State<Arc<AppContext>>,
    AxumPath((id, n)): AxumPath<(String, usize)>,
) -> Response {
    match ctx.jobs.get_chapter_text(&id, n) {
        Some(chapter) => json_response(StatusCode::OK, chapter),
        None => err(404, "Chapter text not found."),
    }
}

async fn api_job_timeline(
    State(ctx): State<Arc<AppContext>>,
    AxumPath((id, n)): AxumPath<(String, usize)>,
) -> Response {
    match ctx.jobs.get_timeline(&id, n) {
        Some(entry) => json_response(
            StatusCode::OK,
            serde_json::to_value(entry).unwrap_or_else(|_| json!({})),
        ),
        None => err(404, "Timeline not found for this chapter."),
    }
}

async fn api_job_manuscript(State(ctx): State<Arc<AppContext>>, AxumPath(id): AxumPath<String>) -> Response {
    match ctx.jobs.get_manuscript(&id) {
        Some(manuscript) => json_response(StatusCode::OK, manuscript),
        None => err(404, "Manuscript not found for this job."),
    }
}

async fn api_job_events(
    State(ctx): State<Arc<AppContext>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((initial, mut receiver)) = ctx.jobs.subscribe(&id) else {
        return err(404, "Job not found.");
    };
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
    let initial_payload = format!(
        "retry: 3000\n\ndata: {}\n\n",
        serde_json::to_string(&initial).unwrap_or_else(|_| "{}".into())
    );
    tokio::spawn(async move {
        if tx.send(Ok(Bytes::from(initial_payload))).await.is_err() {
            return;
        }
        let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
        heartbeat.tick().await;
        loop {
            tokio::select! {
                message = receiver.recv() => {
                    match message {
                        Ok(job) => {
                            let payload = format!("data: {}\n\n", serde_json::to_string(&job).unwrap_or_else(|_| "{}".into()));
                            if tx.send(Ok(Bytes::from(payload))).await.is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
                _ = heartbeat.tick() => {
                    if tx.send(Ok(Bytes::from_static(b": keep-alive\n\n"))).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache, no-transform")
        .header(header::CONNECTION, "keep-alive")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| err(500, "Something went wrong on the server."))
}

async fn api_cancel_job(State(ctx): State<Arc<AppContext>>, AxumPath(id): AxumPath<String>) -> Response {
    handle_job_result(ctx.jobs.cancel(&id), |job| json!({ "job": job }))
}

async fn api_remove_job(State(ctx): State<Arc<AppContext>>, AxumPath(id): AxumPath<String>) -> Response {
    handle_job_result(ctx.jobs.remove(&id), |_| json!({ "ok": true }))
}

fn safe_download_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | ' ' | '.' | '-' | '(' | ')') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn resolve_job_file(ctx: &Arc<AppContext>, id: &str, kind: &str, chapter: Option<usize>) -> Result<(PathBuf, String), Response> {
    let Some(job) = ctx.jobs.get_job(id) else {
        return Err(err(404, "Job not found."));
    };
    let dir = crate::jobs::job_dir(&job.id);
    if kind == "audio" {
        if !job.audio {
            return Err(err(409, "Audio is not ready."));
        }
        return Ok((dir.join("audiobook.mp3"), format!("{} - audiobook.mp3", job.title)));
    }
    if kind == "zip" {
        if !job.zip {
            return Err(err(409, "The ZIP is not ready."));
        }
        return Ok((dir.join("audiobook.zip"), format!("{} - chapters.zip", job.title)));
    }
    let n = chapter.unwrap_or(usize::MAX);
    let Some(chapter) = job.chapters.iter().find(|c| c.index == n) else {
        return Err(err(404, "Chapter audio not found."));
    };
    if !is_safe_chapter_file(&chapter.file) {
        return Err(err(404, "Chapter audio not found."));
    }
    Ok((
        dir.join(&chapter.file),
        format!("{:03} - {}.mp3", chapter.index + 1, chapter.title),
    ))
}

fn serve_job_kind(ctx: &Arc<AppContext>, id: String, kind: &str, headers: HeaderMap) -> Response {
    match resolve_job_file(ctx, &id, kind, None) {
        Ok((file, name)) => {
            if !file.is_file() {
                return err(404, "File missing.");
            }
            let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).map(str::to_string);
            let content_type = if kind == "audio" { "audio/mpeg" } else { "application/zip" };
            file_response(&file, content_type, Some(&safe_download_name(&name)), None, range.as_deref())
        }
        Err(response) => response,
    }
}

async fn api_job_audio(
    State(ctx): State<Arc<AppContext>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    serve_job_kind(&ctx, id, "audio", headers)
}

async fn api_job_zip(
    State(ctx): State<Arc<AppContext>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    serve_job_kind(&ctx, id, "zip", headers)
}

async fn api_job_chapter_file(
    State(ctx): State<Arc<AppContext>>,
    AxumPath((id, n)): AxumPath<(String, usize)>,
    headers: HeaderMap,
) -> Response {
    match resolve_job_file(&ctx, &id, "chapter", Some(n)) {
        Ok((file, name)) => {
            if !file.is_file() {
                return err(404, "File missing.");
            }
            let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).map(str::to_string);
            file_response(&file, "audio/mpeg", Some(&safe_download_name(&name)), None, range.as_deref())
        }
        Err(response) => response,
    }
}

async fn api_not_found() -> Response {
    err(404, "Not found.")
}

/* ---------------------------------------------------------------- window ops */

async fn api_window_minimize(State(ctx): State<Arc<AppContext>>) -> Response {
    ctx.window.minimize();
    json_response(StatusCode::OK, json!({ "ok": true }))
}

async fn api_window_toggle_maximize(State(ctx): State<Arc<AppContext>>) -> Response {
    ctx.window.toggle_maximize();
    json_response(StatusCode::OK, json!({ "ok": true, "maximized": ctx.window.is_maximized() }))
}

async fn api_window_close(State(ctx): State<Arc<AppContext>>) -> Response {
    ctx.window.close();
    json_response(StatusCode::OK, json!({ "ok": true }))
}

async fn api_window_drag(State(ctx): State<Arc<AppContext>>) -> Response {
    ctx.window.start_dragging();
    json_response(StatusCode::OK, json!({ "ok": true }))
}

async fn api_window_state(State(ctx): State<Arc<AppContext>>) -> Response {
    if std::env::var("OPEN_AUDIOBOOKS_DEBUG").ok().as_deref() == Some("1") {
        eprintln!("[debug] window state polled");
    }
    json_response(StatusCode::OK, json!({ "maximized": ctx.window.is_maximized() }))
}

async fn api_window_open(
    State(ctx): State<Arc<AppContext>>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else { return err(400, "Malformed JSON request.") };
    let url = body.get("url").and_then(Value::as_str).unwrap_or("");
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return err(400, "Only web links can be opened.");
    }
    ctx.window.open_external(url);
    json_response(StatusCode::OK, json!({ "ok": true }))
}

async fn api_window_save(
    State(ctx): State<Arc<AppContext>>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else { return err(400, "Malformed JSON request.") };
    let href = body.get("href").and_then(Value::as_str).unwrap_or("");
    let Some(rest) = href.strip_prefix("/api/jobs/") else {
        return err(400, "Unsupported download.");
    };
    let parts: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 {
        return err(400, "Unsupported download.");
    }
    let id = parts[0];
    let kind = parts[1];
    let chapter = if kind == "chapter" { parts.get(2).and_then(|n| n.parse::<usize>().ok()) } else { None };
    match resolve_job_file(&ctx, id, kind, chapter) {
        Ok((file, name)) => {
            if !file.is_file() {
                return err(404, "File missing.");
            }
            match ctx.window.save_download(&file, &safe_download_name(&name)) {
                Ok(path) => json_response(StatusCode::OK, json!({ "ok": true, "path": path.to_string_lossy() })),
                Err(message) => err(500, scrub_paths(&message)),
            }
        }
        Err(response) => response,
    }
}

async fn api_setup_status(State(ctx): State<Arc<AppContext>>) -> Response {
    json_response(StatusCode::OK, crate::setup::status(&ctx))
}

async fn api_setup_start(State(ctx): State<Arc<AppContext>>) -> Response {
    crate::setup::start_setup(&ctx);
    json_response(StatusCode::OK, json!({ "ok": true }))
}

async fn api_setup_quit(State(ctx): State<Arc<AppContext>>) -> Response {
    ctx.window.close();
    json_response(StatusCode::OK, json!({ "ok": true }))
}

/* ------------------------------------------------------------------- router */

pub fn build_router(ctx: Arc<AppContext>) -> Router {
    Router::new()
        .route("/api/update", get(api_update))
        .route("/api/update/install", post(api_update_install))
        .route("/api/update/status", get(api_update_status))
        .route("/api/setup/status", get(api_setup_status))
        .route("/api/setup/start", post(api_setup_start))
        .route("/api/setup/retry", post(api_setup_start))
        .route("/api/setup/quit", post(api_setup_quit))
        .route("/api/health", get(api_health))
        .route("/api/settings", get(api_get_settings).post(api_post_settings))
        .route("/api/engine/restart", post(api_engine_restart))
        .route("/api/storage", get(api_storage))
        .route("/api/storage/previews", post(api_storage_previews))
        .route("/api/storage/temp", post(api_storage_temp))
        .route("/api/storage/finished-jobs", post(api_storage_finished_jobs))
        .route("/api/voices", get(api_voices))
        .route("/api/voices/download", post(api_voices_download))
        .route("/api/voices/preview", post(api_voice_preview))
        .route(
            "/api/books",
            post(api_upload_book).layer(middleware::from_fn_with_state(ctx.clone(), upload_gate)),
        )
        .route("/api/books/{id}/file", get(api_book_file))
        .route("/api/books/{id}/text/{n}", get(api_book_text))
        .route("/api/jobs", get(api_list_jobs).post(api_create_job))
        .route("/api/jobs/{id}", get(api_get_job).delete(api_remove_job))
        .route("/api/jobs/{id}/text/{n}", get(api_job_text))
        .route("/api/jobs/{id}/timeline/{n}", get(api_job_timeline))
        .route("/api/jobs/{id}/manuscript", get(api_job_manuscript))
        .route("/api/jobs/{id}/events", get(api_job_events))
        .route("/api/jobs/{id}/cancel", post(api_cancel_job))
        .route("/api/jobs/{id}/audio", get(api_job_audio))
        .route("/api/jobs/{id}/zip", get(api_job_zip))
        .route("/api/jobs/{id}/chapter/{n}", get(api_job_chapter_file))
        .route("/api/window/minimize", post(api_window_minimize))
        .route("/api/window/toggle-maximize", post(api_window_toggle_maximize))
        .route("/api/window/close", post(api_window_close))
        .route("/api/window/drag", post(api_window_drag))
        .route("/api/window/state", get(api_window_state))
        .route("/api/window/open", post(api_window_open))
        .route("/api/window/save", post(api_window_save))
        .route("/vendor/{name}", get(vendor_pdf))
        .route("/api/{*rest}", get(api_not_found).post(api_not_found).delete(api_not_found).put(api_not_found))
        .fallback(static_handler)
        .layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES))
        .layer(middleware::from_fn_with_state(ctx.clone(), guard))
        .with_state(ctx)
}

pub async fn run_server(ctx: Arc<AppContext>, host: String, port: u16) -> Result<(), String> {
    let listener = tokio::net::TcpListener::bind((host.as_str(), port))
        .await
        .map_err(|e| format!("Port {port} is already in use. Set PORT to another number. ({e})"))?;
    let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    println!("Audiobook Reader — open http://{host}:{actual_port}/?key={}", config::api_key());
    println!("Kokoro engine: {}", config::engine_url());
    if !ctx.ffmpeg_available().await {
        eprintln!("ffmpeg was not found — install it to encode chapters to MP3.");
    }
    let engine = ctx.engine.clone();
    tokio::spawn(async move {
        engine.start().await;
    });
    let app = build_router(ctx);
    axum::serve(listener, app)
        .await
        .map_err(|e| format!("Server error: {e}"))
}

pub fn noop_context() -> Arc<AppContext> {
    AppContext::new(Arc::new(NoopWindow))
}



#[cfg(test)]
mod guard_tests {
    use super::*;

    #[test]
    fn api_needs_the_cookie_for_this_port() {
        let with = |cookie: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::COOKIE, HeaderValue::from_str(cookie).unwrap());
            has_api_key(&h, "127.0.0.1:4173", "abc")
        };
        assert!(with("a=1; oab_key_4173=abc"));
        assert!(!with("oab_key_4173=abcd"));
        assert!(!with("oab_key_4174=abc"));
        assert!(!has_api_key(&HeaderMap::new(), "127.0.0.1:4173", "abc"));
    }

    #[test]
    fn static_paths_cannot_escape_public_dir() {
        for bad in ["C:/Windows/win.ini", "c:\\x", "a/../b", "../x", "/etc/passwd", "a\\b", "x:stream", "./a"] {
            assert!(!is_plain_relative_path(bad), "{bad:?} should be rejected");
        }
        for ok in ["", "app.js", "assets/fonts/inter-latin.woff2", "vendor/pdf.mjs"] {
            assert!(is_plain_relative_path(ok), "{ok:?} should pass");
        }
    }

    #[test]
    fn upload_slot_is_released_on_drop_even_with_huge_declared_length() {
        let ctx = noop_context();
        ctx.upload_active.fetch_add(1, Ordering::SeqCst);
        ctx.upload_bytes.fetch_add(1000, Ordering::SeqCst);
        drop(UploadSlot { ctx: ctx.clone(), declared: 1000 });
        assert_eq!(ctx.upload_active.load(Ordering::SeqCst), 0);
        assert_eq!(ctx.upload_bytes.load(Ordering::SeqCst), 0);
        // Saturating release: an over-large release must not wrap below zero.
        ctx.upload_active.fetch_add(1, Ordering::SeqCst);
        drop(UploadSlot { ctx: ctx.clone(), declared: usize::MAX });
        assert_eq!(ctx.upload_bytes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn clear_temp_only_removes_stale_unused_upload_copies() {
        let id = "7ea22eb8-d5a8-4433-978c-6f91cc2cadee";
        let pdf = std::path::PathBuf::from(format!("{id}.pdf"));
        let old = Some(std::time::Duration::from_secs(3600));
        let none = HashSet::new();
        assert!(is_stale_upload_copy(&pdf, old, &none));
        assert!(!is_stale_upload_copy(&pdf, Some(std::time::Duration::from_secs(5)), &none), "fresh");
        assert!(!is_stale_upload_copy(&pdf, None, &none), "unknown age");
        assert!(!is_stale_upload_copy(&pdf, old, &HashSet::from([id.to_string()])), "open book");
        assert!(!is_stale_upload_copy("My Novel.pdf".as_ref(), old, &none), "user's own file");
        assert!(!is_stale_upload_copy(format!("{id}.epub").as_ref(), old, &none), "not a pdf");
    }

    #[test]
    fn loopback_host_is_parsed_strictly() {
        for ok in ["127.0.0.1:4173", "localhost:4173", "LOCALHOST", "[::1]:80", "127.0.0.1"] {
            assert!(is_loopback_host(ok), "{ok} should pass");
        }
        for bad in [
            "127.0.0.1:4173@evil.com", "evil.com", "127.0.0.1.evil.com", "localhost:80x", "127.0.0.1:",
            "user@127.0.0.1", "", "[::1", "localhost/", "0.0.0.0", "127.0.0.1:4173 evil.com",
        ] {
            assert!(!is_loopback_host(bad), "{bad:?} should be rejected");
        }
    }
}
