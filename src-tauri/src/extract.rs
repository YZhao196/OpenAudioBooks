use crate::chunk::{count_words, estimate_seconds, js_len, split_into_parts, MAX_CHARS};
use crate::paths::{python_command, root_dir};
use crate::pdf;
use encoding_rs::UTF_16LE;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub struct ExtractError {
    pub message: String,
    pub status: Option<u16>,
}

impl ExtractError {
    pub fn new(message: impl Into<String>) -> Self {
        ExtractError { message: message.into(), status: None }
    }
    pub fn with_status(message: impl Into<String>, status: u16) -> Self {
        ExtractError { message: message.into(), status: Some(status) }
    }
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookChapter {
    pub index: usize,
    pub title: String,
    pub chars: usize,
    pub words: usize,
    pub seconds: usize,
    pub front_matter: bool,
    pub page_start: Option<usize>,
    pub page_end: Option<usize>,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Book {
    pub title: String,
    pub format: String,
    pub chapters: Vec<BookChapter>,
    pub total_chars: usize,
    pub total_words: usize,
    pub seconds: usize,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BibleBookRef {
    pub name: String,
    pub order: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Ref {
    pub book: Option<BibleBookRef>,
    pub chapter: usize,
    pub verse: usize,
}

#[derive(Clone, Debug, Default)]
pub struct RawChapter {
    pub title: String,
    pub text: String,
    pub page_start: Option<usize>,
    pub page_end: Option<usize>,
    pub refs: Vec<Ref>,
}

#[derive(Clone, Debug)]
pub struct RawBook {
    pub title: String,
    pub format: String,
    pub chapters: Vec<RawChapter>,
}

pub(crate) fn size_limit_error() -> ExtractError {
    ExtractError::with_status(
        format!(
            "This book is too large. The limit is {}k characters.",
            MAX_CHARS / 1000
        ),
        413,
    )
}

fn zip_bomb_error() -> ExtractError {
    ExtractError::with_status("This archive is too large or expands too much to be read safely.", 413)
}

fn assert_chapter_chars(chapters: &[RawChapter]) -> Result<(), ExtractError> {
    let mut total = 0usize;
    for chapter in chapters {
        total += js_len(&chapter.text);
        if total > MAX_CHARS {
            return Err(size_limit_error());
        }
    }
    Ok(())
}

/* --------------------------------------------------------------- text utils */

fn entities() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| {
        HashMap::from([
            ("amp", "&"), ("lt", "<"), ("gt", ">"), ("quot", "\""), ("apos", "'"), ("nbsp", " "),
            ("ndash", "–"), ("mdash", "—"), ("hellip", "…"), ("lsquo", "‘"), ("rsquo", "’"),
            ("ldquo", "“"), ("rdquo", "”"), ("copy", "©"), ("reg", "®"), ("trade", "™"),
            ("eacute", "é"), ("egrave", "è"), ("agrave", "à"), ("uuml", "ü"), ("ouml", "ö"),
            ("auml", "ä"), ("ntilde", "ñ"), ("ccedil", "ç"), ("szlig", "ß"), ("middot", "·"),
            ("bull", "•"), ("deg", "°"),
        ])
    })
}

fn safe_char(code: u32) -> char {
    char::from_u32(code).unwrap_or(' ')
}

pub fn decode_entities(input: &str) -> String {
    static HEX: OnceLock<Regex> = OnceLock::new();
    static DEC: OnceLock<Regex> = OnceLock::new();
    static NAMED: OnceLock<Regex> = OnceLock::new();
    let hex = HEX.get_or_init(|| Regex::new(r"(?i)&#x([0-9a-f]+);").unwrap());
    let dec = DEC.get_or_init(|| Regex::new(r"&#(\d+);").unwrap());
    let named = NAMED.get_or_init(|| Regex::new(r"&([a-zA-Z][a-zA-Z0-9]+);").unwrap());
    let map = entities();
    let step1 = hex.replace_all(input, |caps: &regex::Captures| {
        let code = u32::from_str_radix(&caps[1], 16).unwrap_or(0);
        safe_char(code).to_string()
    });
    let step2 = dec.replace_all(&step1, |caps: &regex::Captures| {
        let code = caps[1].parse::<u32>().unwrap_or(0);
        safe_char(code).to_string()
    });
    named
        .replace_all(&step2, |caps: &regex::Captures| {
            let name = caps[1].to_lowercase();
            map.get(name.as_str()).map(|v| v.to_string()).unwrap_or_else(|| caps[0].to_string())
        })
        .to_string()
}

pub fn tidy(text: &str) -> String {
    static TAG_RULES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let rules = TAG_RULES.get_or_init(|| {
        vec![
            (Regex::new(r"\r\n?").unwrap(), "\n"),
            (Regex::new(r"\u{00ad}").unwrap(), ""),
            (Regex::new(r"[\u{200b}-\u{200d}\u{2060}\u{feff}]").unwrap(), ""),
            (Regex::new(r"\u{2011}").unwrap(), "-"),
            (Regex::new(r"(\p{Ll})-\n(\p{Ll})").unwrap(), "$1$2"),
            (Regex::new(r"[\u{00a0}\u{2007}\u{202f}]").unwrap(), " "),
            (Regex::new(r"[ \t]{2,}").unwrap(), " "),
            (Regex::new(r"[ \t]+\n").unwrap(), "\n"),
            (Regex::new(r"\n[ \t]+").unwrap(), "\n"),
            (Regex::new(r"\n{3,}").unwrap(), "\n\n"),
        ]
    });
    let mut out = text.to_string();
    for (re, rep) in rules {
        out = re.replace_all(&out, *rep).to_string();
    }
    out.trim().to_string()
}

pub fn html_to_text(html: &str) -> String {
    static COMMENT: OnceLock<Regex> = OnceLock::new();
    static BR: OnceLock<Regex> = OnceLock::new();
    static CLOSE_BLOCK: OnceLock<Regex> = OnceLock::new();
    static OPEN_H: OnceLock<Regex> = OnceLock::new();
    static ANY_TAG: OnceLock<Regex> = OnceLock::new();
    let comment = COMMENT.get_or_init(|| Regex::new(r"(?s)<!--.*?-->").unwrap());
    let br = BR.get_or_init(|| Regex::new(r"(?i)<br\s*/?>").unwrap());
    let close_block = CLOSE_BLOCK
        .get_or_init(|| Regex::new(r"(?i)</(p|div|h[1-6]|li|tr|section|article|blockquote|figcaption|table|ul|ol)>").unwrap());
    let open_h = OPEN_H.get_or_init(|| Regex::new(r"(?i)<h([1-6])\b[^>]*>").unwrap());
    let any_tag = ANY_TAG.get_or_init(|| Regex::new(r"<[^>]+>").unwrap());
    let mut out = html.to_string();
    out = comment.replace_all(&out, " ").to_string();
    for tag in ["script", "style", "head", "svg", "nav"] {
        let re = Regex::new(&format!(r"(?is)<{tag}\b.*?</{tag}>")).unwrap();
        out = re.replace_all(&out, " ").to_string();
    }
    out = br.replace_all(&out, "\n").to_string();
    out = close_block.replace_all(&out, "\n").to_string();
    out = open_h.replace_all(&out, "\n\n").to_string();
    out = any_tag.replace_all(&out, " ").to_string();
    tidy(&decode_entities(&out))
}

pub fn decode_text_file(buffer: &[u8]) -> String {
    if buffer.len() > 1 && buffer[0] == 0xff && buffer[1] == 0xfe {
        let text = decode_utf16le(&buffer[2..]);
        return text.trim_start_matches('\u{feff}').to_string();
    }
    if buffer.len() > 1 && buffer[0] == 0xfe && buffer[1] == 0xff {
        let mut swapped = buffer[2..].to_vec();
        for i in (0..swapped.len().saturating_sub(1)).step_by(2) {
            swapped.swap(i, i + 1);
        }
        let text = decode_utf16le(&swapped);
        return text.trim_start_matches('\u{feff}').to_string();
    }
    String::from_utf8_lossy(buffer).trim_start_matches('\u{feff}').to_string()
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let (text, _, _) = UTF_16LE.decode(bytes);
    text.into_owned()
}

pub fn clean_heading(text: &str) -> String {
    static LEAD: OnceLock<Regex> = OnceLock::new();
    static TRAIL: OnceLock<Regex> = OnceLock::new();
    static SPACES: OnceLock<Regex> = OnceLock::new();
    let lead = LEAD.get_or_init(|| Regex::new(r"^#{1,6}\s*").unwrap());
    let trail = TRAIL.get_or_init(|| Regex::new(r"\s*#+\s*$").unwrap());
    let spaces = SPACES.get_or_init(|| Regex::new(r"\s+").unwrap());
    let out = lead.replace(text, "");
    let out = trail.replace(&out, "");
    spaces.replace_all(&out, " ").trim().to_string()
}

pub struct HtmlHeading {
    pub start: usize,
    pub end: usize,
    pub title: String,
}

pub fn html_headings(html: &str) -> Vec<HtmlHeading> {
    let mut found: Vec<(usize, usize, usize, String)> = Vec::new();
    for level in 1..=2 {
        let re = Regex::new(&format!(r"(?is)<h{level}\b[^>]*>(.*?)</h{level}>")).unwrap();
        for caps in re.captures_iter(html) {
            let whole = caps.get(0).unwrap();
            let inner = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            found.push((whole.start(), whole.end(), level, inner.to_string()));
        }
    }
    found.sort_by_key(|f| f.0);
    // Drop headings nested inside or overlapping an earlier one (e.g. <h1>a<h2>b</h2></h1>);
    // callers slice html[end..next.start], which would panic on overlap.
    let mut last_end = 0usize;
    found.retain(|f| {
        if f.0 < last_end {
            return false;
        }
        last_end = f.1;
        true
    });
    found
        .into_iter()
        .enumerate()
        .map(|(i, (start, end, _level, inner))| {
            let title = clean_heading(&html_to_text(&inner));
            HtmlHeading {
                start,
                end,
                title: if title.is_empty() { format!("Section {}", i + 1) } else { title },
            }
        })
        .collect()
}

pub fn split_html_by_headings(html: &str) -> Option<Vec<RawChapter>> {
    let headings = html_headings(html);
    if headings.is_empty() {
        return None;
    }
    let mut out: Vec<RawChapter> = Vec::new();
    if headings[0].start > 300 {
        let front = html_to_text(&html[..headings[0].start]);
        if !front.is_empty() {
            out.push(RawChapter { title: "Front matter".into(), text: front, ..Default::default() });
        }
    }
    for (i, heading) in headings.iter().enumerate() {
        let stop = if i + 1 < headings.len() { headings[i + 1].start } else { html.len() };
        let text = html_to_text(&html[heading.end..stop]);
        if text.is_empty() {
            continue;
        }
        if js_len(&text) > 45000 {
            for (n, piece) in split_into_parts(&text, 22000).into_iter().enumerate() {
                let title = if n == 0 {
                    heading.title.clone()
                } else {
                    format!("{} (cont. {})", heading.title, n + 1)
                };
                out.push(RawChapter { title, text: piece, ..Default::default() });
            }
        } else {
            out.push(RawChapter { title: heading.title.clone(), text, ..Default::default() });
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

/* -------------------------------------------------------------- zip guarding */

const MAX_ENTRIES: usize = 5000;
const MAX_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RATIO: f64 = 500.0;

struct ZipEntryMeta {
    name: String,
    is_dir: bool,
    size: u64,
    compressed: u64,
    method: zip::CompressionMethod,
}

struct GuardedZip {
    archive: zip::ZipArchive<std::io::Cursor<Vec<u8>>>,
    metas: Vec<ZipEntryMeta>,
}

impl GuardedZip {
    fn open(buffer: &[u8]) -> Result<Self, ExtractError> {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(buffer.to_vec()))
            .map_err(|_| zip_bomb_error())?;
        let mut metas = Vec::new();
        let mut declared: u64 = 0;
        let mut compressed_total: u64 = 0;
        if archive.len() > MAX_ENTRIES {
            return Err(zip_bomb_error());
        }
        for i in 0..archive.len() {
            let file = archive.by_index(i).map_err(|_| zip_bomb_error())?;
            let name = file.name().map_err(|_| zip_bomb_error())?.to_string();
            let is_dir = file.is_dir();
            let size = file.size();
            let compressed = file.compressed_size();
            let method = file.compression();
            drop(file);
            if !is_dir {
                if size > MAX_ENTRY_BYTES {
                    return Err(zip_bomb_error());
                }
                declared += size;
                compressed_total += compressed;
                if declared > MAX_TOTAL_BYTES {
                    return Err(zip_bomb_error());
                }
            }
            metas.push(ZipEntryMeta { name, is_dir, size, compressed, method });
        }
        if declared > 0 && (compressed_total == 0 || declared as f64 / compressed_total as f64 > MAX_RATIO) {
            return Err(zip_bomb_error());
        }
        Ok(GuardedZip { archive, metas })
    }

    fn find_entry(&self, name: &str) -> Option<usize> {
        let wanted = name.to_lowercase();
        self.metas
            .iter()
            .position(|m| !m.is_dir && m.name.to_lowercase() == wanted)
    }

    fn read_entry(&mut self, index: usize, remaining: &mut u64) -> Result<Vec<u8>, ExtractError> {
        let meta = &self.metas[index];
        if meta.is_dir {
            return Err(zip_bomb_error());
        }
        match meta.method {
            zip::CompressionMethod::Stored | zip::CompressionMethod::Deflated => {}
            _ => return Err(zip_bomb_error()),
        }
        let cap = MAX_ENTRY_BYTES.min((*remaining).max(1));
        let mut file = self.archive.by_index(index).map_err(|_| zip_bomb_error())?;
        let mut data = Vec::new();
        {
            let mut limited = (&mut file).take(cap + 1);
            limited.read_to_end(&mut data).map_err(|_| zip_bomb_error())?;
        }
        if data.len() as u64 > MAX_ENTRY_BYTES || data.len() as u64 > *remaining {
            return Err(zip_bomb_error());
        }
        *remaining -= data.len() as u64;
        Ok(data)
    }

    fn read_text_by_name(&mut self, name: &str, remaining: &mut u64) -> Option<String> {
        let index = self.find_entry(name)?;
        match self.read_entry(index, remaining) {
            Ok(data) => Some(String::from_utf8_lossy(&data).to_string()),
            Err(error) => {
                if error.status.is_some() {
                    // Propagate archive-limit errors; callers convert them via `map_err`.
                    return None;
                }
                None
            }
        }
    }

    fn validate_all(&mut self) -> Result<(), ExtractError> {
        let mut scratch = MAX_TOTAL_BYTES;
        for i in 0..self.metas.len() {
            if self.metas[i].is_dir {
                continue;
            }
            self.read_entry(i, &mut scratch)?;
        }
        Ok(())
    }
}

/* --------------------------------------------------------------------- epub */

fn attr_map(tag: &str) -> HashMap<String, String> {
    static ATTR: OnceLock<Regex> = OnceLock::new();
    let re = ATTR.get_or_init(|| {
        Regex::new(r#"([a-zA-Z_:][-a-zA-Z0-9_:.]*)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap()
    });
    let mut map = HashMap::new();
    for caps in re.captures_iter(tag) {
        let key = caps[1].to_lowercase();
        let value = caps.get(2).or_else(|| caps.get(3)).map(|m| m.as_str()).unwrap_or("").to_string();
        map.insert(key, value);
    }
    map
}

fn posix_dirname(path: &str) -> String {
    match path.rfind('/') {
        Some(0) => "/".to_string(),
        Some(idx) => path[..idx].to_string(),
        None => ".".to_string(),
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(value) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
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

fn resolve_zip_path(base_dir: &str, href: &str) -> String {
    let clean = href.split('#').next().unwrap_or("").to_string();
    let decoded = percent_decode(&clean);
    let joined = if base_dir.is_empty() || base_dir == "." {
        decoded
    } else {
        format!("{}/{}", base_dir.trim_end_matches('/'), decoded)
    };
    let absolute = joined.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if !parts.is_empty() {
                    parts.pop();
                }
            }
            other => parts.push(other),
        }
    }
    let mut out = parts.join("/");
    if absolute && out.is_empty() {
        out = String::new();
    }
    out
}

fn extract_epub(buffer: &[u8], fallback_title: &str) -> Result<RawBook, ExtractError> {
    let mut reader = GuardedZip::open(buffer)?;
    let mut budget = MAX_TOTAL_BYTES;
    let read = |reader: &mut GuardedZip, budget: &mut u64, name: &str| -> Result<Option<String>, ExtractError> {
        if name.is_empty() {
            return Ok(None);
        }
        let some_index = reader.find_entry(name);
        let Some(index) = some_index else {
            // Fall back to suffix match "/name" like the original zipText helper.
            let wanted = format!("/{}", name.to_lowercase());
            let found = reader
                .metas
                .iter()
                .position(|m| !m.is_dir && m.name.to_lowercase().ends_with(&wanted));
            return match found {
                Some(idx) => reader.read_entry(idx, budget).map(|d| Some(String::from_utf8_lossy(&d).to_string())),
                None => Ok(None),
            };
        };
        reader.read_entry(index, budget).map(|d| Some(String::from_utf8_lossy(&d).to_string()))
    };

    let container = read(&mut reader, &mut budget, "META-INF/container.xml")?;
    let mut opf_path: Option<String> = None;
    if let Some(container) = container {
        let re = Regex::new(r#"(?is)<rootfile\b[^>]*full-path\s*=\s*["']([^"']+)["']"#).unwrap();
        if let Some(caps) = re.captures(&container) {
            opf_path = Some(caps[1].to_string());
        }
    }
    if opf_path.is_none() {
        let re = Regex::new(r"(?i)\.opf$").unwrap();
        if let Some(meta) = reader.metas.iter().find(|m| !m.is_dir && re.is_match(&m.name)) {
            opf_path = Some(meta.name.clone());
        }
    }
    let opf_path = opf_path.ok_or_else(|| ExtractError::new("This EPUB is missing its package document (OPF)."))?;
    let opf = read(&mut reader, &mut budget, &opf_path)?
        .ok_or_else(|| ExtractError::new("Could not read the EPUB package document."))?;

    let title_re = Regex::new(r"(?is)<dc:title\b[^>]*>(.*?)</dc:title>").unwrap();
    let meta_title_re = Regex::new(
        r#"(?is)<meta\b[^>]*name\s*=\s*["']title["'][^>]*content\s*=\s*["']([^"']*)["']"#,
    )
    .unwrap();
    let book_title = if let Some(caps) = title_re.captures(&opf) {
        clean_heading(&html_to_text(&caps[1]))
    } else if let Some(caps) = meta_title_re.captures(&opf) {
        clean_heading(&html_to_text(&caps[1]))
    } else {
        String::new()
    };
    let dir = posix_dirname(&opf_path);
    let base_dir = if dir == "." { String::new() } else { dir };

    let mut items: HashMap<String, HashMap<String, String>> = HashMap::new();
    let item_re = Regex::new(r"(?i)<item\b[^>]*/?>").unwrap();
    for m in item_re.find_iter(&opf) {
        let attrs = attr_map(m.as_str());
        if let Some(id) = attrs.get("id") {
            items.insert(id.clone(), attrs);
        }
    }

    let mut spine: Vec<(HashMap<String, String>, String)> = Vec::new();
    let itemref_re = Regex::new(r"(?i)<itemref\b[^>]*/?>").unwrap();
    for m in itemref_re.find_iter(&opf) {
        let attrs = attr_map(m.as_str());
        let Some(idref) = attrs.get("idref") else { continue };
        let Some(item) = items.get(idref) else { continue };
        if attrs.get("linear").map(|v| v.to_lowercase() == "no").unwrap_or(false) {
            continue;
        }
        if item.get("properties").map(|p| p.to_lowercase().contains("nav")).unwrap_or(false) {
            continue;
        }
        let href = item.get("href").cloned().unwrap_or_default();
        let zip_path = resolve_zip_path(&base_dir, &href);
        spine.push((item.clone(), zip_path));
    }
    if spine.is_empty() {
        return Err(ExtractError::new("This EPUB has no readable spine."));
    }

    let mut toc: HashMap<String, String> = HashMap::new();
    if let Some(nav_item) = items.values().find(|i| {
        i.get("properties").map(|p| p.to_lowercase().contains("nav")).unwrap_or(false)
            && i.get("media-type")
                .map(|m| m.to_lowercase().contains("htm"))
                .unwrap_or(false)
    }) {
        let nav_path = resolve_zip_path(&base_dir, nav_item.get("href").map(String::as_str).unwrap_or(""));
        if let Some(nav_html) = read(&mut reader, &mut budget, &nav_path)? {
            let nav_dir = posix_dirname(&nav_path);
            let nav_dir = if nav_dir == "." { String::new() } else { nav_dir };
            let link_re = Regex::new(r#"(?is)<a\b[^>]*href\s*=\s*["']([^"']+)["'][^>]*>(.*?)</a>"#).unwrap();
            for caps in link_re.captures_iter(&nav_html) {
                let label = clean_heading(&html_to_text(&caps[2]));
                if !label.is_empty() {
                    let key = resolve_zip_path(&nav_dir, &caps[1]).to_lowercase();
                    toc.insert(key, label);
                }
            }
        }
    }

    if let Some(ncx_item) = items.values().find(|i| {
        i.get("media-type").map(|m| m.to_lowercase().contains("dtbncx")).unwrap_or(false)
    }) {
        let ncx_path = resolve_zip_path(&base_dir, ncx_item.get("href").map(String::as_str).unwrap_or(""));
        if let Some(ncx) = read(&mut reader, &mut budget, &ncx_path)? {
            let ncx_dir = posix_dirname(&ncx_path);
            let ncx_dir = if ncx_dir == "." { String::new() } else { ncx_dir };
            let point_re = Regex::new(r"(?is)<navPoint\b.*?</navPoint>").unwrap();
            let text_re = Regex::new(r"(?is)<text\b[^>]*>(.*?)</text>").unwrap();
            let src_re = Regex::new(r#"(?i)<content\b[^>]*src\s*=\s*["']([^"']+)["']"#).unwrap();
            for m in point_re.find_iter(&ncx) {
                if let (Some(label), Some(src)) = (text_re.captures(m.as_str()), src_re.captures(m.as_str())) {
                    let key = resolve_zip_path(&ncx_dir, &src[1]).to_lowercase();
                    if !toc.contains_key(&key) {
                        toc.insert(key, clean_heading(&decode_entities(&label[1])));
                    }
                }
            }
        }
    }

    let skip_re = Regex::new(r"(?i)(^|/)(nav|toc|cover|titlepage)\.[^/]+$").unwrap();
    let title_tag_re = Regex::new(r"(?is)<title\b[^>]*>(.*?)</title>").unwrap();
    let mut chapters: Vec<RawChapter> = Vec::new();
    let mut extracted_chars = 0usize;
    for (index, (_, zip_path)) in spine.iter().enumerate() {
        if skip_re.is_match(zip_path) {
            continue;
        }
        let Some(html) = read(&mut reader, &mut budget, zip_path)? else { continue };
        if js_len(&html) > MAX_CHARS * 4 {
            return Err(size_limit_error());
        }
        let full_text = html_to_text(&html);
        if full_text.is_empty() || js_len(&full_text) < 20 {
            continue;
        }
        extracted_chars += js_len(&full_text);
        if extracted_chars > MAX_CHARS {
            return Err(size_limit_error());
        }
        let toc_title = toc.get(&zip_path.to_lowercase()).cloned();
        let mut doc_title = String::new();
        if let Some(caps) = title_tag_re.captures(&html) {
            doc_title = clean_heading(&html_to_text(&caps[1]));
        }
        if !doc_title.is_empty() && !book_title.is_empty() && doc_title.to_lowercase() == book_title.to_lowercase() {
            doc_title.clear();
        }
        let first_heading = html_headings(&html).into_iter().next().map(|h| h.title);
        let fallback = toc_title
            .filter(|t| !t.is_empty())
            .or_else(|| if doc_title.is_empty() { None } else { Some(doc_title) })
            .or(first_heading)
            .unwrap_or_else(|| format!("Chapter {}", index + 1));
        if js_len(&full_text) > 40000 {
            if let Some(parts) = split_html_by_headings(&html) {
                chapters.extend(parts);
                continue;
            }
        }
        chapters.push(RawChapter { title: fallback, text: full_text, ..Default::default() });
    }
    Ok(RawBook {
        title: if book_title.is_empty() { fallback_title.to_string() } else { book_title },
        format: "EPUB".into(),
        chapters,
    })
}

/* --------------------------------------------------------------------- docx */

fn docx_to_html(document_xml: &str) -> String {
    static PARA: OnceLock<Regex> = OnceLock::new();
    static PSTYLE: OnceLock<Regex> = OnceLock::new();
    static OUTLINE: OnceLock<Regex> = OnceLock::new();
    static TEXT_RUN: OnceLock<Regex> = OnceLock::new();
    let para = PARA.get_or_init(|| Regex::new(r"(?is)<w:p\b[^>]*>(.*?)</w:p>").unwrap());
    let pstyle = PSTYLE
        .get_or_init(|| Regex::new(r#"(?i)<w:pStyle\b[^>]*w:val\s*=\s*["']([^"']+)["']"#).unwrap());
    let outline = OUTLINE
        .get_or_init(|| Regex::new(r#"(?i)<w:outlineLvl\b[^>]*w:val\s*=\s*["'](\d+)["']"#).unwrap());
    let text_run = TEXT_RUN.get_or_init(|| Regex::new(r"(?is)<w:t\b[^>]*>(.*?)</w:t>").unwrap());
    let mut out = String::new();
    for caps in para.captures_iter(document_xml) {
        let inner = &caps[1];
        let mut level = 0u8;
        if let Some(style) = pstyle.captures(inner) {
            let name = style[1].to_lowercase();
            if name.contains("heading1") || name == "heading 1" || name == "title" {
                level = 1;
            } else if name.contains("heading2") || name == "heading 2" || name == "subtitle" {
                level = 2;
            }
        }
        if level == 0 {
            if let Some(ol) = outline.captures(inner) {
                let value: u8 = ol[1].parse().unwrap_or(9);
                if value == 0 {
                    level = 1;
                } else if value == 1 {
                    level = 2;
                }
            }
        }
        let mut text = String::new();
        let mut cursor = 0usize;
        // Preserve tabs and line breaks in order alongside text runs.
        let special = Regex::new(r"(?is)<w:t\b[^>]*>(.*?)</w:t>|<w:(br|cr|tab)\b[^>]*/?>").unwrap();
        for m in special.captures_iter(inner) {
            let whole = m.get(0).unwrap();
            if whole.start() < cursor {
                continue;
            }
            cursor = whole.end();
            if let Some(t) = m.get(1) {
                text.push_str(&decode_entities(t.as_str()));
            } else if let Some(kind) = m.get(2) {
                match &kind.as_str().to_lowercase()[..] {
                    "tab" => text.push(' '),
                    _ => text.push('\n'),
                }
            }
        }
        let _ = text_run;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        match level {
            1 => out.push_str(&format!("<h1>{}</h1>", escape_xml(trimmed))),
            2 => out.push_str(&format!("<h2>{}</h2>", escape_xml(trimmed))),
            _ => out.push_str(&format!("<p>{}</p>", escape_xml(trimmed))),
        }
    }
    out
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn extract_docx(buffer: &[u8], fallback_title: &str) -> Result<RawBook, ExtractError> {
    let mut reader = GuardedZip::open(buffer)?;
    reader.validate_all()?;
    let mut budget = MAX_TOTAL_BYTES;
    let document = reader
        .read_text_by_name("word/document.xml", &mut budget)
        .ok_or_else(|| ExtractError::new("No readable text was found in this DOCX file."))?;
    let _ = budget;
    let html = docx_to_html(&document);
    if html_to_text(&html).is_empty() {
        return Err(ExtractError::new("No readable text was found in this DOCX file."));
    }
    let mut chapters = split_html_by_headings(&html)
        .unwrap_or_else(|| vec![RawChapter { title: fallback_title.to_string(), text: html_to_text(&html), ..Default::default() }]);
    assert_chapter_chars(&chapters)?;
    let mut title = String::new();
    let mut budget2 = MAX_TOTAL_BYTES;
    if let Some(core) = reader.read_text_by_name("docProps/core.xml", &mut budget2) {
        let re = Regex::new(r"(?is)<dc:title\b[^>]*>(.*?)</dc:title>").unwrap();
        if let Some(caps) = re.captures(&core) {
            title = clean_heading(&html_to_text(&caps[1]));
        }
    }
    let title = if title.is_empty() { fallback_title.to_string() } else { title };
    chapters.shrink_to_fit();
    Ok(RawBook { title, format: "DOCX".into(), chapters })
}

/* --------------------------------------------------------------- plain/markdown */

fn guess_document_title(text: &str) -> String {
    let non_empty: Vec<String> = text
        .lines()
        .take(10)
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    let Some(first_raw) = non_empty.first() else { return String::new() };
    let first = clean_heading(first_raw);
    if first.is_empty() || js_len(&first) > 100 || first.ends_with('.') || first.ends_with('!') || first.ends_with('?') {
        return String::new();
    }
    let second = non_empty.get(1).map(String::as_str).unwrap_or("");
    if Regex::new(r"(?i)^by\s+\S").unwrap().is_match(second) {
        return first;
    }
    if js_len(&first) <= 60 && Regex::new(r"(?i)^(chapter|part|book|section)\b").unwrap().is_match(second) {
        return first;
    }
    String::new()
}

fn split_plain_text(text: &str, _fallback_title: &str) -> Option<Vec<RawChapter>> {
    static MD_RE: OnceLock<Regex> = OnceLock::new();
    static CHAPTER_RE: OnceLock<Regex> = OnceLock::new();
    let md_re = MD_RE.get_or_init(|| Regex::new(r"^\s{0,3}#{1,3}\s+(.+?)\s*#*\s*$").unwrap());
    let chapter_re = CHAPTER_RE.get_or_init(|| {
        Regex::new(r"(?i)^\s*(chapter|part|section|book)\s+(?:[0-9]{1,4}|[ivxlcdm]{1,8}|one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve|thirteen|fourteen|fifteen|sixteen|seventeen|eighteen|nineteen|twenty)\b[^\n]{0,60}$").unwrap()
    });
    let lines: Vec<&str> = text.lines().collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for line in &lines {
        let key = line.trim();
        if !key.is_empty() {
            *counts.entry(key.to_string()).or_insert(0) += 1;
        }
    }
    let mut marks: Vec<(usize, String)> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || js_len(trimmed) > 90 {
            continue;
        }
        let is_md = md_re.is_match(trimmed);
        let is_chapter = !is_md && chapter_re.is_match(trimmed);
        if !is_md && !is_chapter {
            continue;
        }
        if counts.get(trimmed).copied().unwrap_or(0) > 4 {
            continue;
        }
        let title = clean_heading(trimmed);
        marks.push((
            index,
            if title.is_empty() { format!("Chapter {}", marks.len() + 1) } else { title },
        ));
    }
    if marks.len() < 2 {
        return None;
    }
    let mut chapters: Vec<RawChapter> = Vec::new();
    let before = tidy(&lines[..marks[0].0].join("\n"));
    if js_len(&before) > 300 {
        chapters.push(RawChapter { title: "Front matter".into(), text: before, ..Default::default() });
    }
    for i in 0..marks.len() {
        let start = marks[i].0 + 1;
        let stop = if i + 1 < marks.len() { marks[i + 1].0 } else { lines.len() };
        let body = tidy(&lines[start..stop].join("\n"));
        if js_len(&body) < 20 {
            continue;
        }
        chapters.push(RawChapter { title: marks[i].1.clone(), text: body, ..Default::default() });
    }
    if chapters.len() > 1 { Some(chapters) } else { None }
}

fn strip_markdown(text: &str) -> String {
    let mut out = text.to_string();
    let code = Regex::new(r"(?s)```.*?```").unwrap();
    out = code.replace_all(&out, " ").to_string();
    let img = Regex::new(r"!\[[^\]]*\]\([^)]*\)").unwrap();
    out = img.replace_all(&out, " ").to_string();
    let link = Regex::new(r"\[([^\]]+)\]\([^)]*\)").unwrap();
    out = link.replace_all(&out, "$1").to_string();
    let quote = Regex::new(r"(?m)^\s{0,3}>\s?").unwrap();
    out = quote.replace_all(&out, "").to_string();
    let emphasis = Regex::new(r"[*_]{1,2}([^*_]+)[*_]{1,2}").unwrap();
    out = emphasis.replace_all(&out, "$1").to_string();
    let inline_code = Regex::new(r"`([^`]+)`").unwrap();
    out = inline_code.replace_all(&out, "$1").to_string();
    let bullet = Regex::new(r"(?m)^\s*[-+*]\s+").unwrap();
    out = bullet.replace_all(&out, "").to_string();
    tidy(&out)
}

fn extract_plain(buffer: &[u8], fallback_title: &str, is_markdown: bool) -> RawBook {
    let mut text = decode_text_file(buffer);
    if is_markdown {
        let front = Regex::new(r"(?s)^---\n.*?\n---\n").unwrap();
        text = front.replace(&text, "").to_string();
    }
    let chapters = split_plain_text(&text, fallback_title).unwrap_or_default();
    let apply_strip = |t: &str| if is_markdown { strip_markdown(t) } else { t.to_string() };
    let title = guess_document_title(&text);
    let title = if title.is_empty() { fallback_title.to_string() } else { title };
    let format = if is_markdown { "Markdown" } else { "Text" };
    if !chapters.is_empty() {
        return RawBook {
            title,
            format: format.into(),
            chapters: chapters
                .into_iter()
                .map(|c| RawChapter { title: c.title, text: apply_strip(&c.text), ..Default::default() })
                .collect(),
        };
    }
    let whole = apply_strip(&text);
    RawBook {
        title: title.clone(),
        format: format.into(),
        chapters: split_into_parts(&whole, 22000)
            .into_iter()
            .enumerate()
            .map(|(i, piece)| RawChapter {
                title: if i > 0 { format!("{title} · Part {}", i + 1) } else { title.clone() },
                text: piece,
                ..Default::default()
            })
            .collect(),
    }
}

fn extract_html(buffer: &[u8], fallback_title: &str) -> RawBook {
    let html = decode_text_file(buffer);
    let title_tag = Regex::new(r"(?is)<title\b[^>]*>(.*?)</title>").unwrap();
    let title = title_tag
        .captures(&html)
        .map(|c| clean_heading(&html_to_text(&c[1])))
        .unwrap_or_default();
    let chapters = split_html_by_headings(&html)
        .unwrap_or_else(|| vec![RawChapter {
            title: if title.is_empty() { fallback_title.to_string() } else { title.clone() },
            text: html_to_text(&html),
            ..Default::default()
        }]);
    RawBook {
        title: if title.is_empty() { fallback_title.to_string() } else { title },
        format: "HTML".into(),
        chapters,
    }
}

/* --------------------------------------------------------------------- odt */

fn extract_odt(buffer: &[u8], fallback_title: &str) -> Result<RawBook, ExtractError> {
    let mut reader = GuardedZip::open(buffer)?;
    let mut budget = MAX_TOTAL_BYTES;
    let content = reader
        .read_text_by_name("content.xml", &mut budget)
        .ok_or_else(|| ExtractError::new("This ODT file is missing its content.xml."))?;
    let meta = reader.read_text_by_name("meta.xml", &mut budget).unwrap_or_default();
    let meta_title = Regex::new(r"(?is)<dc:title\b[^>]*>(.*?)</dc:title>").unwrap();
    let title = meta_title
        .captures(&meta)
        .map(|c| clean_heading(&html_to_text(&c[1])))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| fallback_title.to_string());
    let heading_re = Regex::new(r"(?is)<text:h\b([^>]*)>(.*?)</text:h>").unwrap();
    let level_attr = Regex::new(r#"(?i)outline-level\s*=\s*["'](\d+)["']"#).unwrap();
    let mut xml = content;
    xml = heading_re
        .replace_all(&xml, |caps: &regex::Captures| {
            let level = level_attr
                .captures(&caps[1])
                .and_then(|c| c[1].parse::<i32>().ok())
                .map(|n| n.clamp(1, 2))
                .unwrap_or(1);
            format!("<h{level}>{}</h{level}>", &caps[2])
        })
        .to_string();
    xml = Regex::new(r"(?i)<text:p\b[^>]*>").unwrap().replace_all(&xml, "<p>").to_string();
    xml = Regex::new(r"(?i)</text:p>").unwrap().replace_all(&xml, "</p>").to_string();
    xml = Regex::new(r"(?i)<text:line-break\s*/>").unwrap().replace_all(&xml, "<br>").to_string();
    xml = Regex::new(r"(?i)<text:tab\s*/>").unwrap().replace_all(&xml, " ").to_string();
    xml = Regex::new(r"(?i)<text:s\b[^>]*/>").unwrap().replace_all(&xml, " ").to_string();
    let chapters = split_html_by_headings(&xml)
        .unwrap_or_else(|| vec![RawChapter { title: title.clone(), text: html_to_text(&xml), ..Default::default() }]);
    assert_chapter_chars(&chapters)?;
    Ok(RawBook { title, format: "ODT".into(), chapters })
}

/* --------------------------------------------------------------------- rtf */

fn remove_rtf_groups(rtf: &str) -> String {
    static DEST: OnceLock<Regex> = OnceLock::new();
    let dest = DEST.get_or_init(|| {
        Regex::new(r"(?i)^\\(?:fonttbl|colortbl|stylesheet|info|pict|header|footer|headerl|headerr|footerl|footerr|object|listtable|listoverridetable|rsidtbl|generator|xmlnstbl|themedata|colorschememapping|latentstyles|datastore|fldinst)\b").unwrap()
    });
    let chars: Vec<char> = rtf.chars().collect();
    let mut out = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] == '{' {
            // Decide from the first few characters only; scanning to the matching brace for every
            // '{' was quadratic on input like "{{{{{...". A skipped group is scanned once.
            let head: String = chars[index + 1..].iter().take(64).collect();
            let head = head.trim_start();
            if head.starts_with("\\*") || dest.is_match(head) {
                let mut depth = 0i32;
                let mut end = index;
                while end < chars.len() {
                    if chars[end] == '{' {
                        depth += 1;
                    } else if chars[end] == '}' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    } else if chars[end] == '\\' {
                        end += 1;
                    }
                    end += 1;
                }
                index = end.min(chars.len().saturating_sub(1)) + 1;
                continue;
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

fn rtf_text(rtf: &str) -> String {
    let cp1252 = |code: u32| -> char {
        match code {
            0x80 => '€', 0x82 => '‚', 0x83 => 'ƒ', 0x84 => '„', 0x85 => '…', 0x86 => '†', 0x87 => '‡',
            0x88 => 'ˆ', 0x89 => '‰', 0x8a => 'Š', 0x8b => '‹', 0x8c => 'Œ', 0x8e => 'Ž',
            0x91 => '‘', 0x92 => '’', 0x93 => '“', 0x94 => '”', 0x95 => '•', 0x96 => '–', 0x97 => '—',
            0x98 => '˜', 0x99 => '™', 0x9a => 'š', 0x9b => '›', 0x9c => 'œ', 0x9e => 'ž', 0x9f => 'Ÿ',
            _ => {
                if code >= 0xa0 {
                    char::from_u32(code).unwrap_or(' ')
                } else {
                    ' '
                }
            }
        }
    };
    let mut text = rtf.to_string();
    text = Regex::new(r"\\'([0-9a-f]{2})")
        .unwrap()
        .replace_all(&text, |caps: &regex::Captures| {
            let code = u32::from_str_radix(&caps[1], 16).unwrap_or(0);
            cp1252(code).to_string()
        })
        .to_string();
    text = Regex::new(r"\\u(-?\d+)\s?\??")
        .unwrap()
        .replace_all(&text, |caps: &regex::Captures| {
            let mut code: i64 = caps[1].parse().unwrap_or(0);
            if code < 0 {
                code += 65536;
            }
            safe_char(code as u32).to_string()
        })
        .to_string();
    for (pattern, replacement) in [
        (r"\\emdash\b ?", "—"),
        (r"\\endash\b ?", "–"),
        (r"\\lquote\b ?", "‘"),
        (r"\\rquote\b ?", "’"),
        (r"\\ldblquote\b ?", "“"),
        (r"\\rdblquote\b ?", "”"),
        (r"\\bullet\b ?", "•"),
        (r"\\~ ?", " "),
        (r"\\_ ?", "-"),
        (r"\\(par|line)\b ?", "\n"),
        (r"\\tab\b ?", "\t"),
        (r"\\([\\{}])", "$1"),
        (r"\\[a-zA-Z]+-?\d* ?", ""),
        (r"[{}]", ""),
    ] {
        text = Regex::new(pattern).unwrap().replace_all(&text, replacement).to_string();
    }
    text
}

fn extract_rtf(buffer: &[u8], fallback_title: &str) -> RawBook {
    let rtf = decode_text_file(buffer);
    let title_match = Regex::new(r"(?i)\\title\s+((?:\\.|[^\\}])*)").unwrap();
    let title = title_match
        .captures(&rtf)
        .map(|c| clean_heading(&rtf_text(&remove_rtf_groups(&format!("{{{}}}", &c[1])))))
        .unwrap_or_default();
    let text = tidy(&rtf_text(&remove_rtf_groups(&rtf)));
    let chapters = split_plain_text(&text, if title.is_empty() { fallback_title } else { &title }).unwrap_or_default();
    let final_title = if title.is_empty() { fallback_title.to_string() } else { title };
    RawBook {
        title: final_title.clone(),
        format: "RTF".into(),
        chapters: if chapters.is_empty() {
            vec![RawChapter { title: final_title, text, ..Default::default() }]
        } else {
            chapters
        },
    }
}

/* --------------------------------------------------------------------- fb2 */

fn extract_fb2(buffer: &[u8], fallback_title: &str) -> Result<RawBook, ExtractError> {
    let decoded = decode_text_file(buffer);
    if js_len(&decoded) > MAX_CHARS * 4 {
        return Err(size_limit_error());
    }
    let xml = Regex::new(r"(?is)<binary\b.*?</binary>").unwrap().replace_all(&decoded, " ").to_string();
    let title_match = Regex::new(r"(?is)<book-title\b[^>]*>(.*?)</book-title>").unwrap();
    let book_title = title_match
        .captures(&xml)
        .map(|c| clean_heading(&html_to_text(&c[1])))
        .unwrap_or_default();
    let body_match = Regex::new(r"(?is)<body\b[^>]*>(.*?)</body>").unwrap();
    let body = body_match
        .captures(&xml)
        .map(|c| c[1].to_string())
        .unwrap_or_else(|| xml.clone());

    let mut chapters: Vec<RawChapter> = Vec::new();
    let mut extracted_chars = 0usize;
    let mut stack: Vec<(String, String)> = vec![(String::new(), String::new())];
    let mut in_title = false;
    let mut title_text = String::new();
    let mut in_paragraph = false;
    let mut para_text = String::new();
    let token_re = Regex::new(r"(?s)<[^>]+>|[^<]+").unwrap();
    for m in token_re.find_iter(&body) {
        let token = m.as_str();
        if token.starts_with("<!--") {
            continue;
        }
        if token.starts_with("</") {
            let name = token[2..].split_whitespace().next().unwrap_or("").to_lowercase();
            if name.starts_with("section") {
                if stack.len() > 1 {
                    let (section_text, section_title) = stack.pop().unwrap();
                    let text = tidy(&section_text);
                    if js_len(&text) > 19 {
                        extracted_chars += js_len(&text);
                        if extracted_chars > MAX_CHARS {
                            return Err(size_limit_error());
                        }
                        chapters.push(RawChapter {
                            title: if section_title.is_empty() {
                                format!("Section {}", chapters.len() + 1)
                            } else {
                                section_title
                            },
                            text,
                            ..Default::default()
                        });
                    }
                }
            } else if name.starts_with("title") {
                in_title = false;
                if let Some(top) = stack.last_mut() {
                    top.1 = clean_heading(&decode_entities(&title_text));
                }
            } else if name.starts_with('p') || name.starts_with('v') {
                if !in_title {
                    in_paragraph = false;
                    let text = tidy(&decode_entities(&para_text));
                    if !text.is_empty() {
                        if let Some(top) = stack.last_mut() {
                            top.0.push_str(&text);
                            top.0.push_str("\n\n");
                        }
                    }
                }
            }
        } else if token.starts_with('<') {
            let name = token[1..]
                .split(|c: char| c.is_whitespace() || c == '>' || c == '/')
                .next()
                .unwrap_or("")
                .to_lowercase();
            if name == "section" && !token.ends_with("/>") {
                stack.push((String::new(), String::new()));
            } else if name == "title" && !token.ends_with("/>") {
                in_title = true;
                title_text.clear();
            } else if (name == "p" || name == "v") && !token.ends_with("/>") {
                if !in_title {
                    in_paragraph = true;
                    para_text.clear();
                }
            } else if name == "empty-line" {
                if let Some(top) = stack.last_mut() {
                    top.0.push_str("\n\n");
                }
            }
        } else if in_title {
            title_text.push_str(token);
        } else if in_paragraph {
            para_text.push_str(token);
        }
    }
    if chapters.is_empty() {
        let text = tidy(&html_to_text(&body));
        if !text.is_empty() {
            if js_len(&text) > MAX_CHARS {
                return Err(size_limit_error());
            }
            chapters.push(RawChapter {
                title: if book_title.is_empty() { fallback_title.to_string() } else { book_title.clone() },
                text,
                ..Default::default()
            });
        }
    }
    Ok(RawBook {
        title: if book_title.is_empty() { fallback_title.to_string() } else { book_title },
        format: "FB2".into(),
        chapters,
    })
}

/* ------------------------------------------------------------------ kindle */

async fn extract_kindle(buffer: &[u8], filename: &str, fallback_title: &str) -> Result<RawBook, ExtractError> {
    let ext = match filename.rsplit_once('.') {
        Some((_, e)) if !e.is_empty() => e.to_lowercase(),
        _ => "azw3".into(),
    };
    let temp_dir = std::env::temp_dir().join(format!("audiobook-kindle-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&temp_dir).map_err(|e| ExtractError::new(e.to_string()))?;
    let input = temp_dir.join(format!("book.{ext}"));
    fs::write(&input, buffer).map_err(|e| ExtractError::new(e.to_string()))?;
    let script = root_dir().join("mobi_extract.py");
    let result = async {
        let mut command = tokio::process::Command::new(python_command());
        command
            .arg(&script)
            .arg(&input)
            .arg(&temp_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        let output = tokio::time::timeout(std::time::Duration::from_secs(180), command.output())
            .await
            .map_err(|_| ExtractError::new("The Kindle file took too long to convert."))?
            .map_err(|e| ExtractError::new(e.to_string()))?;
        if !output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let last_line = stdout.lines().last().unwrap_or("");
            let message = serde_json::from_str::<Value>(last_line)
                .ok()
                .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
                .unwrap_or(stderr);
            return Err(ExtractError::new(if message.is_empty() { "The Kindle file could not be converted.".into() } else { message }));
        }
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let last_line = stdout.lines().last().unwrap_or("");
        let payload: Value = serde_json::from_str(last_line).unwrap_or(Value::Null);
        let converted = payload
            .get("file")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .ok_or_else(|| ExtractError::new("The Kindle file could not be converted to a readable book."))?;
        let converted_ext = converted
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_default();
        let data = fs::read(&converted).map_err(|e| ExtractError::new(e.to_string()))?;
        let mut raw = if converted_ext == "html" || converted_ext == "htm" {
            extract_html(&data, fallback_title)
        } else if converted_ext == "pdf" {
            pdf::extract_pdf(&data, fallback_title).await?
        } else {
            extract_epub(&data, fallback_title)?
        };
        raw.format = match ext.as_str() {
            "azw3" => "AZW3",
            "azw" => "AZW",
            "prc" => "PRC",
            "pdb" => "PDB",
            _ => "MOBI",
        }
        .into();
        Ok(raw)
    }
    .await;
    let _ = fs::remove_dir_all(&temp_dir);
    result
}

/* -------------------------------------------------------------------- build */

fn normalise_chapters(chapters: Vec<RawChapter>) -> Vec<RawChapter> {
    let mut cleaned: Vec<RawChapter> = chapters
        .into_iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let title: String = if c.title.is_empty() {
                format!("Chapter {}", i + 1)
            } else {
                c.title
            }
            .chars()
            .take(160)
            .collect();
            let text = tidy(&c.text);
            if text.is_empty() {
                None
            } else {
                Some(RawChapter {
                    title,
                    text,
                    page_start: c.page_start,
                    page_end: c.page_end,
                    refs: Vec::new(),
                })
            }
        })
        .collect();
    let mut merged: Vec<RawChapter> = Vec::new();
    for chapter in cleaned.drain(..) {
        if js_len(&chapter.text) < 20 && !merged.is_empty() {
            let previous = merged.last_mut().unwrap();
            previous.text.push_str("\n\n");
            previous.text.push_str(&chapter.text);
            if chapter.page_end.is_some() {
                previous.page_end = chapter.page_end;
            }
        } else {
            merged.push(chapter);
        }
    }
    if merged.len() == 1 && js_len(&merged[0].text) > 40000 {
        let base = merged[0].title.clone();
        return split_into_parts(&merged[0].text, 22000)
            .into_iter()
            .enumerate()
            .map(|(i, text)| RawChapter {
                title: format!("{base} · Part {}", i + 1),
                text,
                page_start: None,
                page_end: None,
                refs: Vec::new(),
            })
            .collect();
    }
    merged
}

fn is_front_matter_chapter(chapter: &RawChapter, index: usize, total: usize) -> bool {
    static FRONT_TITLE: OnceLock<Regex> = OnceLock::new();
    static BOILERPLATE: OnceLock<Regex> = OnceLock::new();
    let front = FRONT_TITLE.get_or_init(|| {
        Regex::new(r"(?i)^(copyright|title page|contents|table of contents|index|colophon|cover|imprint|also by|praise for|about the author|uncopyright|front matter|back matter|half title|title)$").unwrap()
    });
    let boiler = BOILERPLATE.get_or_init(|| {
        Regex::new(r"(?i)copyright|all rights reserved|isbn|library of congress|printed in|permission|publisher|terms of use|this ebook|project gutenberg|colophon|uncopyright").unwrap()
    });
    if front.is_match(chapter.title.trim()) {
        return true;
    }
    if total > 0 && (index < 2 || index + 2 >= total) {
        let sample: String = chapter.text.chars().take(4000).collect();
        let matches = boiler.find_iter(&sample).count();
        let per_k = matches as f64 / (js_len(&sample) as f64 / 1000.0).max(1.0);
        if matches >= 3 && per_k >= 1.0 {
            return true;
        }
    }
    false
}

fn build_book(raw: RawBook, filename: &str) -> Result<Book, ExtractError> {
    let fallback_title = {
        let base = filename.rsplit_once('.').map(|(b, _)| b).unwrap_or(filename);
        let cleaned = Regex::new(r"[-_]+")
            .unwrap()
            .replace_all(base, " ")
            .to_string();
        let spaced = Regex::new(r"\s+").unwrap().replace_all(&cleaned, " ").trim().to_string();
        if spaced.is_empty() { "Untitled book".to_string() } else { spaced }
    };
    let chapters = normalise_chapters(raw.chapters);
    if chapters.is_empty() {
        return Err(ExtractError::new("No readable text was found in this file."));
    }
    let total = chapters.len();
    let mut total_chars = 0usize;
    let mut total_words = 0usize;
    let mut warnings: Vec<String> = Vec::new();
    let built: Vec<BookChapter> = chapters
        .iter()
        .enumerate()
        .map(|(index, chapter)| {
            let words = count_words(&chapter.text);
            let chars = js_len(&chapter.text);
            total_chars += chars;
            total_words += words;
            BookChapter {
                index,
                title: chapter.title.clone(),
                chars,
                words,
                seconds: estimate_seconds(words),
                front_matter: is_front_matter_chapter(chapter, index, total),
                page_start: chapter.page_start,
                page_end: chapter.page_end,
                text: chapter.text.clone(),
            }
        })
        .collect();
    if total_chars > MAX_CHARS {
        return Err(ExtractError::with_status(
            format!(
                "This book is too large ({}k characters). The limit is {}k.",
                (total_chars as f64 / 1000.0).round() as usize,
                MAX_CHARS / 1000
            ),
            413,
        ));
    }
    if built.len() == 1 {
        warnings.push("Only one chapter was detected, so the whole book will be read as a single chapter.".into());
    }
    if raw.format == "PDF" {
        warnings.push("PDF text is extracted page by page. Check the chapter list before generating.".into());
    }
    let front_count = built.iter().filter(|c| c.front_matter).count();
    if front_count > 0 {
        warnings.push(format!(
            "{front_count} front/back-matter chapter{} detected and left unselected.",
            if front_count == 1 { "" } else { "s" }
        ));
    }
    Ok(Book {
        title: if raw.title.is_empty() { fallback_title } else { raw.title },
        format: raw.format,
        chapters: built,
        total_chars,
        total_words,
        seconds: estimate_seconds(total_words),
        warnings,
    })
}

fn assert_book_signature(buffer: &[u8], ext: &str) -> Result<(), ExtractError> {
    let bad = || {
        ExtractError::with_status(
            "The file contents do not match its extension. Upload a valid EPUB, AZW3/MOBI, PDF, DOCX, ODT, RTF, HTML, FB2, TXT or Markdown file.",
            400,
        )
    };
    let head = &buffer[..buffer.len().min(1024)];
    let starts = |sig: &[u8]| buffer.len() >= sig.len() && &buffer[..sig.len()] == sig;
    let zip_magic = starts(b"PK\x03\x04") || starts(b"PK\x05\x06") || starts(b"PK\x07\x08");
    match ext {
        "pdf" => {
            if !head.windows(5).any(|w| w == b"%PDF-") {
                return Err(bad());
            }
        }
        "epub" | "docx" | "odt" => {
            if !zip_magic {
                return Err(bad());
            }
        }
        "azw3" | "azw" | "mobi" | "prc" | "pdb" => {
            if buffer.len() < 68 {
                return Err(bad());
            }
            let kind = String::from_utf8_lossy(&buffer[60..68]).to_string();
            if !kind.starts_with("BOOKMOBI") && !kind.starts_with("TEXtREAd") {
                return Err(bad());
            }
        }
        "fb2" => {
            let mut text = String::from_utf8_lossy(head).trim_start_matches('\u{feff}').to_string();
            text = text.trim_start().to_string();
            let lower = text.to_lowercase();
            if !lower.starts_with("<?xml") && !lower.starts_with("<fictionbook") {
                return Err(bad());
            }
        }
        "rtf" => {
            let text = String::from_utf8_lossy(head);
            let trimmed = text.trim_start();
            if !trimmed.starts_with("{\\rtf") {
                return Err(bad());
            }
        }
        "txt" | "text" | "md" | "markdown" | "html" | "htm" | "xhtml" => {
            let utf16 = buffer.len() > 1
                && ((buffer[0] == 0xff && buffer[1] == 0xfe) || (buffer[0] == 0xfe && buffer[1] == 0xff));
            if !utf16 && buffer[..buffer.len().min(4096)].contains(&0) {
                return Err(bad());
            }
        }
        _ => {}
    }
    Ok(())
}

pub async fn extract_book(buffer: &[u8], filename: &str) -> Result<Book, ExtractError> {
    if buffer.is_empty() {
        return Err(ExtractError::with_status("No file was received.", 400));
    }
    let ext = filename
        .rsplit_once('.')
        .map(|(_, e)| e.to_lowercase())
        .unwrap_or_default();
    assert_book_signature(buffer, &ext)?;
    let fallback_base = filename.rsplit_once('.').map(|(b, _)| b).unwrap_or(filename);
    let cleaned = Regex::new(r"[-_]+").unwrap().replace_all(fallback_base, " ").to_string();
    let fallback = Regex::new(r"\s+").unwrap().replace_all(&cleaned, " ").trim().to_string();
    let fallback_title = if fallback.is_empty() { "Untitled book".to_string() } else { fallback };

    let raw = match ext.as_str() {
        "epub" => extract_epub(buffer, &fallback_title)?,
        "azw3" | "azw" | "mobi" | "prc" | "pdb" => extract_kindle(buffer, filename, &fallback_title).await?,
        "pdf" => pdf::extract_pdf(buffer, &fallback_title).await?,
        "docx" => extract_docx(buffer, &fallback_title)?,
        "odt" => extract_odt(buffer, &fallback_title)?,
        "rtf" => extract_rtf(buffer, &fallback_title),
        "html" | "htm" | "xhtml" => extract_html(buffer, &fallback_title),
        "fb2" => extract_fb2(buffer, &fallback_title)?,
        "md" | "markdown" => extract_plain(buffer, &fallback_title, true),
        "txt" | "text" => extract_plain(buffer, &fallback_title, false),
        _ => {
            return Err(ExtractError::new(format!(
                "Unsupported file type{}. Upload EPUB, AZW3/MOBI, PDF, DOCX, ODT, RTF, HTML, FB2, TXT or Markdown.",
                if ext.is_empty() { String::new() } else { format!(" “.{ext}”") }
            )));
        }
    };
    build_book(raw, filename)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_headings_do_not_panic() {
        let html = "<h1>a<h2>b</h2>c</h1><p>body text here</p><h2>two</h2><p>more</p>";
        let _ = split_html_by_headings(html);
        let heads = html_headings(html);
        assert!(heads.windows(2).all(|w| w[0].end <= w[1].start));
    }

    #[test]
    fn rtf_with_many_open_braces_is_linear() {
        let rtf = format!("{{\\rtf1 {}hello", "{".repeat(200_000));
        let started = std::time::Instant::now();
        let _ = remove_rtf_groups(&rtf);
        assert!(started.elapsed().as_secs() < 5, "remove_rtf_groups is quadratic again");
    }

    #[test]
    fn html_text_and_entities() {
        let html = "<h1>Chapter One</h1><p>Tom &amp; Jerry&#8217;s <b>adventure</b>.</p>";
        let text = html_to_text(html);
        assert!(text.contains("Chapter One"));
        assert!(text.contains("Tom & Jerry’s"));
        assert!(text.contains("adventure"));
        assert_eq!(decode_entities("&#8217; &amp; &mdash;"), "’ & —");
    }

    #[test]
    fn tidies_soft_hyphens_and_hyphenation() {
        assert_eq!(tidy("inter\u{00ad}national"), "international");
        assert_eq!(tidy("exam-\nple"), "example");
        assert_eq!(tidy("a  b\n\n\n\nc"), "a b\n\nc");
    }

    #[test]
    fn extracts_plain_text_chapters() {
        let text = b"Chapter 1\n\nFirst chapter body text here is long enough.\n\nChapter 2\n\nSecond chapter body text here is long enough.";
        let book = extract_plain(text, "Book", false);
        assert_eq!(book.chapters.len(), 2);
        assert_eq!(book.chapters[0].title, "Chapter 1");
    }

    #[test]
    fn rejects_mismatched_extensions() {
        let result = assert_book_signature(b"not a pdf", "pdf");
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().status, Some(400));
    }
}
