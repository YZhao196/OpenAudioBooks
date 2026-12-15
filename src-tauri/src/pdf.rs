use crate::chunk::{js_len, MAX_CHARS};
use crate::extract::{
    clean_heading, size_limit_error, tidy, BibleBookRef, ExtractError, RawBook, RawChapter, Ref,
};
use crate::paths::root_dir;
use pdfium_render::prelude::*;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::env;
use std::path::PathBuf;
use std::sync::OnceLock;

struct PdfItem {
    text: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    has_eol: bool,
}

struct PdfPageResult {
    text: String,
    refs: Vec<Ref>,
}

#[derive(Clone, Debug, Default)]
struct PageText {
    page_no: usize,
    text: String,
    refs: Vec<Ref>,
}

#[derive(Clone, Debug, Default)]
struct PdfChapter {
    title: String,
    text: String,
    page_start: usize,
    page_end: usize,
    refs: Vec<Ref>,
}

#[derive(Clone, Debug)]
struct OutlineEntry {
    title: String,
    page: Option<usize>,
    path: Vec<String>,
}

#[derive(Clone, Debug)]
struct BibleHeader {
    book: BibleBookRef,
    chapter_start: usize,
    chapter_end: usize,
}

#[derive(Clone, Debug)]
struct Heading {
    kind: String,
    number: Option<i64>,
    label: String,
    subtitle: String,
}

/* ----------------------------------------------------------- pdfium bindings */

fn pdfium() -> Result<&'static Pdfium, ExtractError> {
    static PDFIUM: OnceLock<Result<Pdfium, String>> = OnceLock::new();
    let result = PDFIUM.get_or_init(|| {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(value) = env::var("OPEN_AUDIOBOOKS_PDFIUM") {
            if !value.trim().is_empty() {
                candidates.push(PathBuf::from(value.trim()));
            }
        }
        let library_name = Pdfium::pdfium_platform_library_name();
        if let Ok(exe) = env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join(&library_name));
                candidates.push(dir.join("pdfium").join(&library_name));
                candidates.push(dir.join("resources").join("pdfium").join(&library_name));
                if let Some(parent) = dir.parent() {
                    candidates.push(parent.join("Resources").join("pdfium").join(&library_name));
                }
            }
        }
        let root = root_dir();
        candidates.push(root.join("resources").join("pdfium").join(&library_name));
        candidates.push(root.join("src-tauri").join("resources").join("pdfium").join(&library_name));
        let mut last_error = String::from("pdfium library not found");
        for candidate in candidates {
            if !candidate.is_file() {
                continue;
            }
            match Pdfium::bind_to_library(&candidate) {
                Ok(bindings) => return Ok(Pdfium::new(bindings)),
                Err(error) => last_error = format!("{}: {error}", candidate.display()),
            }
        }
        Err(last_error)
    });
    result
        .as_ref()
        .map_err(|error| ExtractError::new(format!("PDF support is unavailable ({error}).")))
}

fn collect_items(text_page: &PdfPageText<'_>) -> Vec<PdfItem> {
    let mut items: Vec<PdfItem> = Vec::new();
    let mut current: Option<PdfItem> = None;
    let mut last_x_end = 0.0f64;

    let finalize = |current: &mut Option<PdfItem>, items: &mut Vec<PdfItem>, eol: bool, x_end: f64| {
        if let Some(mut item) = current.take() {
            if eol {
                item.has_eol = true;
            }
            item.width = (x_end - item.x).max(0.0);
            if !item.text.is_empty() {
                items.push(item);
            }
        }
    };

    for ch in text_page.chars().iter() {
        let unicode = ch.unicode_char();
        let Ok(origin) = ch.origin() else { continue };
        let x = origin.0.value as f64;
        let y = origin.1.value as f64;
        let height = ch.scaled_font_size().value as f64;
        let width = ch.loose_bounds().map(|r| r.width().value as f64).unwrap_or((height * 0.5).max(0.0));
        let generated = ch.is_generated().unwrap_or(false);
        let Some(c) = unicode else { continue };
        let c = if c == '\u{0002}' { '-' } else { c };
        if c == '\r' || c == '\n' {
            // PDFium emits generated line breaks after every glyph in some
            // letter-spaced text runs; real line changes are tracked by y.
            if !generated {
                finalize(&mut current, &mut items, true, last_x_end);
            }
            continue;
        }
        if generated && c.is_whitespace() {
            // Word gaps are reconstructed from glyph positions below.
            continue;
        }
        let start_new = match current.as_ref() {
            None => true,
            Some(item) => {
                let dy = (y - item.y).abs();
                let dh = (height - item.height).abs();
                dy > 2.0 || (item.height > 0.0 && dh > item.height * 0.25 && dh > 0.5)
            }
        };
        if start_new {
            let previous_y = current.as_ref().map(|i| i.y);
            let line_changed = previous_y.map(|py| (y - py).abs() > 2.0).unwrap_or(false);
            finalize(&mut current, &mut items, line_changed, last_x_end);
            current = Some(PdfItem {
                text: String::new(),
                x,
                y,
                width: 0.0,
                height,
                has_eol: false,
            });
        }
        if let Some(item) = current.as_mut() {
            if !item.text.is_empty() {
                let last_char = item.text.chars().last().unwrap_or(' ');
                if !last_char.is_whitespace() && !c.is_whitespace() && x - last_x_end > 1.5 {
                    item.text.push(' ');
                }
            }
            item.text.push(c);
        }
        last_x_end = x + width;
    }
    finalize(&mut current, &mut items, true, last_x_end);
    items
}

/* ------------------------------------------------------------- pdf heuristics */

fn pdf_item_text(raw: &str) -> String {
    static DOUBLE_SPACE: OnceLock<Regex> = OnceLock::new();
    static SPACES: OnceLock<Regex> = OnceLock::new();
    let double = DOUBLE_SPACE.get_or_init(|| Regex::new(r"\s{2,}").unwrap());
    let spaces = SPACES.get_or_init(|| Regex::new(r"\s+").unwrap());
    if double.is_match(raw) {
        double
            .split(raw)
            .map(|segment| spaces.replace_all(segment, "").to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        spaces.replace_all(raw, " ").trim().to_string()
    }
}

fn scan_refs(text: &str, letter_only: bool, space_or_end: bool) -> Vec<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let prev_ok = i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '_');
        if prev_ok && chars[i].is_ascii_digit() {
            let mut d1 = i;
            while d1 < chars.len() && chars[d1].is_ascii_digit() && d1 - i < 3 {
                d1 += 1;
            }
            if d1 < chars.len() && chars[d1] == ':' && d1 > i {
                let mut d2 = d1 + 1;
                while d2 < chars.len() && chars[d2].is_ascii_digit() && d2 - d1 <= 3 {
                    d2 += 1;
                }
                if d2 > d1 + 1 {
                    let next = chars.get(d2).copied();
                    let follow_ok = if letter_only {
                        next.map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
                    } else if space_or_end {
                        match next {
                            None => true,
                            Some(c) => c.is_ascii_alphabetic() || c.is_whitespace(),
                        }
                    } else {
                        true
                    };
                    if follow_ok {
                        let chapter: usize = chars[i..d1].iter().collect::<String>().parse().unwrap_or(0);
                        let verse: usize = chars[d1 + 1..d2].iter().collect::<String>().parse().unwrap_or(0);
                        out.push((chapter, verse));
                        i = d2;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    out
}

fn pdf_page_text(items: &[PdfItem]) -> PdfPageResult {
    let mut heights: HashMap<i64, usize> = HashMap::new();
    for item in items {
        if item.height < 30.0 {
            continue;
        }
        let bucket = item.height.round() as i64;
        *heights.entry(bucket).or_insert(0) += 1;
    }
    let body_height = heights
        .iter()
        .max_by_key(|(h, count)| (**count, **h))
        .map(|(h, _)| *h as f64)
        .unwrap_or(0.0);
    let min_height = if body_height > 0.0 { body_height * 0.7 } else { 0.0 };

    let mut text = String::new();
    let mut last_y: Option<f64> = None;
    let mut previous_end: Option<f64> = None;
    let mut refs: Vec<Ref> = Vec::new();
    for item in items {
        if item.text.trim().is_empty() {
            continue;
        }
        if min_height > 0.0 && item.height < min_height {
            for (chapter, verse) in scan_refs(&item.text, false, true) {
                if (1..=150).contains(&chapter) && (1..=200).contains(&verse) {
                    refs.push(Ref { book: None, chapter, verse });
                }
            }
            continue;
        }
        let x = item.x;
        let y = item.y;
        if y < 20.0 {
            continue;
        }
        if let Some(ly) = last_y {
            if (y - ly).abs() > 2.0 {
                text.push('\n');
                previous_end = None;
            }
        }
        let piece = pdf_item_text(&item.text);
        if piece.is_empty() {
            continue;
        }
        if !text.is_empty() && !text.ends_with('\n') {
            if let Some(end) = previous_end {
                let gap = x - end;
                if gap > 0.6 && !text.ends_with(' ') {
                    text.push(' ');
                }
            }
        }
        text.push_str(&piece);
        previous_end = Some(x + item.width);
        if item.has_eol && !text.ends_with('\n') {
            text.push('\n');
        }
        last_y = Some(y);
    }
    static SPACES: OnceLock<Regex> = OnceLock::new();
    static NEWLINES: OnceLock<Regex> = OnceLock::new();
    let spaces = SPACES.get_or_init(|| Regex::new(r"[ \t]+").unwrap());
    let newlines = NEWLINES.get_or_init(|| Regex::new(r"\n{3,}").unwrap());
    let single_spaced = spaces.replace_all(&text, " ");
    let cleaned = newlines.replace_all(&single_spaced, "\n\n");
    PdfPageResult { text: cleaned.trim().to_string(), refs }
}

fn english_words() -> &'static HashSet<String> {
    static WORDS: OnceLock<HashSet<String>> = OnceLock::new();
    WORDS.get_or_init(|| {
        let mut set = HashSet::new();
        for word in include_str!("../resources/words.txt").lines() {
            let value = word.trim().to_lowercase();
            if !value.is_empty() {
                set.insert(value);
            }
        }
        set
    })
}

fn word_fragment(token: &str) -> Option<(String, String)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"^([A-Za-z][A-Za-z'’]*-?)([.,;:!?”\"’)]*)$"#).unwrap());
    re.captures(token).map(|c| (c[1].to_string(), c[2].to_string()))
}

fn split_compounds() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| {
        HashSet::from([
            "became", "because", "before", "behind", "below", "beneath", "beside", "between", "beyond",
            "cannot", "everyone", "everything", "himself", "herself", "into", "itself", "myself",
            "nevertheless", "nothing", "notwithstanding", "onto", "ourselves", "someone", "something",
            "therefore", "throughout", "underneath", "unless", "until", "upon", "whatever", "whenever",
            "wherever", "whoever", "within", "without", "yourself", "yourselves",
        ])
    })
}

fn stopwords() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| {
        HashSet::from([
            "a", "an", "the", "and", "or", "but", "of", "to", "in", "on", "at", "by", "for", "with",
            "from", "as", "is", "are", "was", "were", "be", "been", "being", "it", "its", "he", "him",
            "his", "she", "her", "they", "them", "their", "we", "us", "our", "you", "your", "i", "not",
            "no", "so", "if", "then", "than", "that", "this", "these", "those", "who", "whom", "whose",
            "which", "what", "when", "where", "why", "how", "all", "any", "some", "one",
        ])
    })
}

fn suffix_fragments() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| {
        HashSet::from([
            "ing", "ed", "er", "ers", "est", "ly", "tion", "sion", "ness", "ment", "able", "ible",
            "ous", "ful", "less",
        ])
    })
}

fn rejoin_pdf_line(line: &str) -> String {
    let words = english_words();
    let tokens: Vec<&str> = line.split(' ').collect();
    let mut out: Vec<String> = Vec::new();
    let mut index = 0usize;
    while index < tokens.len() {
        let mut joined = false;
        for take in (2..=4).rev() {
            if index + take > tokens.len() {
                continue;
            }
            let parts: Option<Vec<(String, String)>> =
                tokens[index..index + take].iter().map(|t| word_fragment(t)).collect();
            let Some(parts) = parts else { continue };
            let candidate: String = parts
                .iter()
                .map(|(core, _)| core.trim_end_matches('-'))
                .collect();
            static CANDIDATE_RE: OnceLock<Regex> = OnceLock::new();
            let candidate_re = CANDIDATE_RE.get_or_init(|| Regex::new(r"^[A-Za-z][A-Za-z'’]*$").unwrap());
            if candidate.chars().count() < 3 || !candidate_re.is_match(&candidate) {
                continue;
            }
            let lower = candidate.to_lowercase();
            let known = words.contains(&lower);
            let part_words: Vec<bool> = parts
                .iter()
                .map(|(core, _)| words.contains(&core.trim_end_matches('-').to_lowercase()))
                .collect();
            let all_parts = part_words.iter().all(|b| *b);
            let last_fragment = parts.last().unwrap().0.trim_end_matches('-').to_lowercase();
            let allow_known = !all_parts
                || split_compounds().contains(lower.as_str())
                || suffix_fragments().contains(last_fragment.as_str());
            static PROPER_RE: OnceLock<Regex> = OnceLock::new();
            let proper_re = PROPER_RE.get_or_init(|| Regex::new(r"^[A-Z][a-z]+$").unwrap());
            let proper = (2..=4).contains(&take)
                && proper_re.is_match(&candidate)
                && parts.iter().all(|(core, _)| core.chars().count() <= 4)
                && !parts.iter().any(|(core, _)| stopwords().contains(core.to_lowercase().as_str()))
                && !all_parts;
            if !(known && allow_known) && !proper {
                continue;
            }
            out.push(format!("{}{}", candidate, parts.last().unwrap().1));
            index += take;
            joined = true;
            break;
        }
        if !joined {
            out.push(tokens[index].to_string());
            index += 1;
        }
    }
    out.join(" ")
}

fn normalize_pdf_line(line: &str) -> String {
    static DIGITS: OnceLock<Regex> = OnceLock::new();
    static SPACES: OnceLock<Regex> = OnceLock::new();
    let digits_re = DIGITS.get_or_init(|| Regex::new(r"\d+").unwrap());
    let spaces_re = SPACES.get_or_init(|| Regex::new(r"\s+").unwrap());
    let lower = line.to_lowercase();
    let digits = digits_re.replace_all(&lower, "#");
    spaces_re.replace_all(&digits, " ").trim().to_string()
}

fn is_page_number(line: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(?:\d{1,4}|[ivxlcdm]{1,10})$").unwrap()).is_match(line.trim())
}

fn remove_repeated_pdf_lines(pages: &mut [String]) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for page in pages.iter() {
        let lines: Vec<String> = page
            .split('\n')
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        for line in [&lines[0], lines.last().unwrap()] {
            let len = line.chars().count();
            if len < 3 || len > 120 {
                continue;
            }
            *counts.entry(normalize_pdf_line(line)).or_insert(0) += 1;
        }
    }
    let threshold = ((pages.len() as f64 * 0.02).ceil() as usize).max(3);
    let repeated: HashSet<String> = counts
        .into_iter()
        .filter(|(_, count)| *count >= threshold)
        .map(|(key, _)| key)
        .collect();
    let footer_re = Regex::new(r"(?i)indb|\d{1,2}/\d{1,2}/\d{2}\s+\d{1,2}:\d{2}\s*(?:AM|PM)").unwrap();
    for page in pages.iter_mut() {
        let lines: Vec<String> = page
            .split('\n')
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        let len = lines.len();
        let kept: Vec<String> = lines
            .into_iter()
            .enumerate()
            .filter(|(idx, line)| {
                if *idx != 0 && *idx != len - 1 {
                    return true;
                }
                if repeated.contains(&normalize_pdf_line(line)) {
                    return false;
                }
                if is_page_number(line) {
                    return false;
                }
                if footer_re.is_match(line) {
                    return false;
                }
                true
            })
            .map(|(_, line)| line)
            .collect();
        *page = kept.join("\n");
    }
}

/* -------------------------------------------------------------------- bible */

const BIBLE_BOOKS: [&str; 66] = [
    "Genesis", "Exodus", "Leviticus", "Numbers", "Deuteronomy", "Joshua", "Judges", "Ruth",
    "1 Samuel", "2 Samuel", "1 Kings", "2 Kings", "1 Chronicles", "2 Chronicles",
    "Ezra", "Nehemiah", "Esther", "Job", "Psalms", "Proverbs", "Ecclesiastes", "Song of Songs",
    "Isaiah", "Jeremiah", "Lamentations", "Ezekiel", "Daniel", "Hosea", "Joel", "Amos",
    "Obadiah", "Jonah", "Micah", "Nahum", "Habakkuk", "Zephaniah", "Haggai", "Zechariah",
    "Malachi", "Matthew", "Mark", "Luke", "John", "Acts", "Romans", "1 Corinthians",
    "2 Corinthians", "Galatians", "Ephesians", "Philippians", "Colossians", "1 Thessalonians",
    "2 Thessalonians", "1 Timothy", "2 Timothy", "Titus", "Philemon", "Hebrews", "James",
    "1 Peter", "2 Peter", "1 John", "2 John", "3 John", "Jude", "Revelation",
];

const BIBLE_CHAPTER_COUNTS: [usize; 66] = [
    50, 40, 27, 36, 34, 24, 21, 4, 31, 24, 22, 25, 29, 36, 10, 13, 10, 42, 150, 31, 12, 8,
    66, 52, 5, 48, 12, 14, 3, 9, 1, 4, 7, 3, 3, 3, 2, 14, 4, 28, 16, 24, 21, 28, 16, 16,
    13, 6, 6, 4, 4, 5, 3, 6, 4, 3, 1, 13, 5, 5, 3, 5, 1, 1, 1, 22,
];

struct BibleKey {
    key: String,
    name: &'static str,
    order: usize,
}

fn bible_keys() -> &'static Vec<BibleKey> {
    static KEYS: OnceLock<Vec<BibleKey>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let mut list: Vec<BibleKey> = BIBLE_BOOKS
            .iter()
            .enumerate()
            .map(|(order, name)| BibleKey {
                key: name.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect(),
                name,
                order,
            })
            .collect();
        let psalms_order = BIBLE_BOOKS.iter().position(|b| *b == "Psalms").unwrap();
        list.push(BibleKey { key: "psalm".into(), name: "Psalms", order: psalms_order });
        let song_order = BIBLE_BOOKS.iter().position(|b| *b == "Song of Songs").unwrap();
        list.push(BibleKey { key: "songofsolomon".into(), name: "Song of Songs", order: song_order });
        list.sort_by(|a, b| b.key.len().cmp(&a.key.len()));
        list
    })
}

fn bible_book(name: &str) -> Option<BibleBookRef> {
    let key: String = name
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    bible_keys()
        .iter()
        .find(|k| k.key == key)
        .map(|k| BibleBookRef { name: k.name.to_string(), order: k.order })
}

#[derive(Clone, Copy)]
struct ChapterPageCandidate {
    chapter: usize,
    page: Option<usize>,
}

fn split_chapter_page(digits: &str, minimum: usize, prefer_page: bool) -> Option<ChapterPageCandidate> {
    let chars: Vec<char> = digits.chars().collect();
    let mut candidates: Vec<ChapterPageCandidate> = Vec::new();
    for length in 1..=chars.len().min(3) {
        let chapter_text: String = chars[..length].iter().collect();
        let page_text: String = chars[length..].iter().collect();
        let Some(chapter) = chapter_text.parse::<usize>().ok() else { continue };
        let page = if page_text.is_empty() { None } else { page_text.parse::<usize>().ok() };
        if page_text.is_empty() {
            // No page digits.
        } else if page.is_none() {
            continue;
        }
        if chapter < minimum || chapter > 150 || chapter.saturating_sub(minimum) > 60 {
            continue;
        }
        if let Some(p) = page {
            if !(1..=3000).contains(&p) {
                continue;
            }
        }
        candidates.push(ChapterPageCandidate { chapter, page });
    }
    let with_pages: Vec<ChapterPageCandidate> = candidates.iter().copied().filter(|c| c.page.is_some()).collect();
    let pool = if prefer_page && !with_pages.is_empty() { with_pages } else { candidates };
    pool.into_iter().max_by_key(|c| c.chapter)
}

struct ParsedTail {
    chapter_start: usize,
    chapter_end: usize,
    page: Option<usize>,
}

fn parse_chapter_tail(tail: &str, minimum: usize) -> Option<ParsedTail> {
    let parts: Vec<&str> = tail.split('-').collect();
    let first = split_chapter_page(parts[0], minimum, false)?;
    if parts.len() == 1 {
        return Some(ParsedTail { chapter_start: first.chapter, chapter_end: first.chapter, page: first.page });
    }
    let second = split_chapter_page(parts[1], first.chapter, true);
    match second {
        Some(second) => Some(ParsedTail {
            chapter_start: first.chapter,
            chapter_end: second.chapter,
            page: second.page,
        }),
        None => Some(ParsedTail { chapter_start: first.chapter, chapter_end: first.chapter, page: first.page }),
    }
}

fn digit_run_ok(value: &str) -> bool {
    (1..=4).contains(&value.chars().count()) && value.chars().all(|c| c.is_ascii_digit())
}

fn bible_running_header(line: &str, prefer_order: Option<usize>) -> Option<BibleHeader> {
    let text = line.trim();
    let len = text.chars().count();
    if !(4..=40).contains(&len) {
        return None;
    }
    let compact: String = text
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    if compact.is_empty() {
        return None;
    }
    let mut candidates: Vec<(BibleHeader, usize, usize)> = Vec::new();
    for entry in bible_keys() {
        let Some(index) = compact.find(&entry.key) else { continue };
        if index > 4 {
            continue;
        }
        let prefix = &compact[..index];
        if !prefix.is_empty() && !digit_run_ok(prefix) {
            continue;
        }
        let tail = &compact[index + entry.key.len()..];
        if !tail.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            continue;
        }
        let Some(parsed) = parse_chapter_tail(tail, 1) else { continue };
        let limit = BIBLE_CHAPTER_COUNTS.get(entry.order).copied().unwrap_or(150);
        if parsed.chapter_start > limit || parsed.chapter_end > limit {
            continue;
        }
        let page = if index > 0 {
            prefix.parse::<usize>().unwrap_or(0)
        } else {
            parsed.page.unwrap_or(0)
        };
        if page != 0 && !(1..=3000).contains(&page) {
            continue;
        }
        candidates.push((
            BibleHeader {
                book: BibleBookRef { name: entry.name.to_string(), order: entry.order },
                chapter_start: parsed.chapter_start,
                chapter_end: parsed.chapter_end,
            },
            index,
            entry.key.len(),
        ));
    }
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by(|a, b| {
        if let Some(prefer) = prefer_order {
            let da = (a.0.book.order as i64 - prefer as i64).unsigned_abs();
            let db = (b.0.book.order as i64 - prefer as i64).unsigned_abs();
            if da != db {
                return da.cmp(&db);
            }
        }
        if a.1 != b.1 {
            return a.1.cmp(&b.1);
        }
        b.2.cmp(&a.2)
    });
    Some(candidates.into_iter().next().unwrap().0)
}

fn is_caps_heading(line: &str) -> bool {
    let text = line.trim();
    let len = text.chars().count();
    if !(3..=100).contains(&len) {
        return false;
    }
    let has_two_upper = {
        let mut prev_upper = false;
        let mut found = false;
        for c in text.chars() {
            if c.is_ascii_uppercase() {
                if prev_upper {
                    found = true;
                    break;
                }
                prev_upper = true;
            } else {
                prev_upper = false;
            }
        }
        found
    };
    has_two_upper && !text.chars().any(|c| c.is_ascii_lowercase()) && text.chars().any(|c| c.is_ascii_uppercase())
}

fn bible_book_heading(lines: &[&str], index: usize) -> Option<BibleBookRef> {
    let line = lines.get(index)?.trim();
    if line.is_empty() || line.chars().count() > 26 {
        return None;
    }
    static TWO_DIGITS: OnceLock<Regex> = OnceLock::new();
    let two_digits = TWO_DIGITS.get_or_init(|| Regex::new(r"\d{2,}").unwrap());
    if two_digits.is_match(line) {
        return None;
    }
    let book = bible_book(line)?;
    let mut following: Vec<&str> = Vec::new();
    let mut i = index + 1;
    while i < lines.len() && following.len() < 5 {
        if !lines[i].trim().is_empty() {
            following.push(lines[i]);
        }
        i += 1;
    }
    if following.iter().any(|l| !scan_refs(l, true, false).is_empty() && has_attached_colon(l)) {
        return None;
    }
    for l in &following {
        if let Some(header) = bible_running_header(l, None) {
            if header.book.order != book.order {
                return None;
            }
        }
    }
    if following.iter().any(|l| is_caps_heading(l)) {
        Some(book)
    } else {
        None
    }
}

fn has_attached_colon(line: &str) -> bool {
    // Matches \b\d{1,3}:\d{1,3}(?=[A-Za-z]) as used by the Bible heading check.
    !scan_refs(line, true, false).is_empty()
}

fn heading_word_number(text: &str) -> Option<i64> {
    match text.to_lowercase().as_str() {
        "one" => Some(1), "two" => Some(2), "three" => Some(3), "four" => Some(4),
        "five" => Some(5), "six" => Some(6), "seven" => Some(7), "eight" => Some(8),
        "nine" => Some(9), "ten" => Some(10), "eleven" => Some(11), "twelve" => Some(12),
        "thirteen" => Some(13), "fourteen" => Some(14), "fifteen" => Some(15),
        "sixteen" => Some(16), "seventeen" => Some(17), "eighteen" => Some(18),
        "nineteen" => Some(19), "twenty" => Some(20), "thirty" => Some(30),
        "forty" => Some(40), "fifty" => Some(50), "sixty" => Some(60), "seventy" => Some(70),
        "eighty" => Some(80), "ninety" => Some(90), "hundred" => Some(100),
        _ => None,
    }
}

fn roman_value(value: &str) -> Option<i64> {
    let text = value.to_uppercase();
    if text.is_empty() || !text.chars().all(|c| "IVXLCDM".contains(c)) {
        return None;
    }
    let mut total = 0i64;
    let mut previous = 0i64;
    for c in text.chars().rev() {
        let digit = match c {
            'I' => 1, 'V' => 5, 'X' => 10, 'L' => 50, 'C' => 100, 'D' => 500, 'M' => 1000,
            _ => 0,
        };
        if digit < previous {
            total -= digit;
        } else {
            total += digit;
            previous = digit;
        }
    }
    if total == 0 { None } else { Some(total) }
}

fn heading_number(value: &str) -> Option<i64> {
    let text = value.trim();
    if !text.is_empty() && text.chars().count() <= 3 && text.chars().all(|c| c.is_ascii_digit()) {
        return text.parse().ok();
    }
    if let Some(word) = heading_word_number(text) {
        return Some(word);
    }
    roman_value(text)
}

fn smart_case_heading(text: &str) -> String {
    let value = text.trim();
    if !value.is_empty() && value == value.to_uppercase() {
        let lower = value.to_lowercase();
        let re = Regex::new(r"(^|[\s\-–—:/(])([a-z])").unwrap();
        return re
            .replace_all(&lower, |caps: &regex::Captures| {
                format!("{}{}", &caps[1], caps[2].to_uppercase())
            })
            .to_string();
    }
    value.to_string()
}

fn chapter_heading(line: &str) -> Option<Heading> {
    static NUMBERED: OnceLock<Regex> = OnceLock::new();
    static NAMED: OnceLock<Regex> = OnceLock::new();
    static SPACES: OnceLock<Regex> = OnceLock::new();
    let text = SPACES.get_or_init(|| Regex::new(r"\s+").unwrap()).replace_all(line.trim(), " ").trim().to_string();
    let text_len = text.chars().count();
    if text.is_empty() || text_len > 90 {
        return None;
    }
    let last = text.chars().last().unwrap();
    if matches!(last, '.' | '!' | '?' | ';') {
        return None;
    }
    let numbered = NUMBERED.get_or_init(|| {
        Regex::new(r"(?i)^(chapter|part|book)\s+([0-9]{1,3}|[ivxlcdm]{1,7}|[a-z]+)\b\s*[.:\-–—]?\s*(.*)$").unwrap()
    });
    if let Some(caps) = numbered.captures(&text) {
        let kind = caps[1].to_lowercase();
        let number = heading_number(&caps[2]);
        let rest = caps[3].trim().to_string();
        if !rest.is_empty() {
            let first = rest.chars().next().unwrap();
            if !(first.is_ascii_uppercase() || first.is_ascii_digit() || "\"'‘“(".contains(first)) {
                return None;
            }
        }
        let token = &caps[2];
        let token_label = if token == token.to_uppercase() && token.chars().filter(|c| c.is_ascii_uppercase()).count() >= 2 {
            smart_case_heading(token)
        } else {
            token.to_string()
        };
        let label = format!("{}{} {}", kind[..1].to_uppercase(), &kind[1..], token_label);
        return Some(Heading { kind, number, label, subtitle: rest });
    }
    let named = NAMED.get_or_init(|| {
        Regex::new(r"(?i)^(prologue|epilogue|introduction|preface|foreword|afterword|appendix)\b\s*[.:\-–—]?\s*(.*)$").unwrap()
    });
    if let Some(caps) = named.captures(&text) {
        let rest = caps[2].trim().to_string();
        if rest.is_empty() {
            let label = smart_case_heading(&caps[1]);
            return Some(Heading { kind: "named".into(), number: None, label, subtitle: rest });
        }
        let first = rest.chars().next().unwrap();
        if first.is_ascii_uppercase() || first.is_ascii_digit() || "\"'‘“(".contains(first) {
            let label = smart_case_heading(&caps[1]);
            return Some(Heading { kind: "named".into(), number: None, label, subtitle: rest });
        }
    }
    None
}

fn title_from_pdf_headings(headings: &[Heading]) -> Option<String> {
    if headings.is_empty() {
        return None;
    }
    let chapters: Vec<&Heading> = headings
        .iter()
        .filter(|h| h.kind == "chapter" && h.number.is_some())
        .collect();
    if !chapters.is_empty() {
        let mut numbers: Vec<i64> = Vec::new();
        for h in &chapters {
            let n = h.number.unwrap();
            if !numbers.contains(&n) {
                numbers.push(n);
            }
        }
        if numbers.len() == 1 {
            let heading = chapters[0];
            let suffix = if heading.subtitle.is_empty() {
                String::new()
            } else {
                format!(": {}", smart_case_heading(&heading.subtitle))
            };
            return Some(format!("Chapter {}{}", numbers[0], suffix));
        }
        let consecutive = numbers.iter().enumerate().all(|(i, n)| i == 0 || *n == numbers[i - 1] + 1);
        if consecutive {
            return Some(format!("Chapters {}–{}", numbers[0], numbers[numbers.len() - 1]));
        }
        return Some(format!(
            "Chapters {}",
            numbers.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", ")
        ));
    }
    let first = &headings[0];
    let suffix = if first.subtitle.is_empty() {
        String::new()
    } else {
        format!(": {}", smart_case_heading(&first.subtitle))
    };
    Some(format!("{}{}", first.label, suffix))
}

fn bible_body_tail(text: &str) -> String {
    let mut body: Vec<&str> = Vec::new();
    let numbered_space = Regex::new(r"^\d{1,4}\s").unwrap();
    let named_re = Regex::new(r"^([A-Za-z][A-Za-z .'’-]*?)\s+\d").unwrap();
    let ref_line = Regex::new(r"^\d{1,3}:\d{1,3}[A-Za-z]").unwrap();
    for raw_line in text.split('\n') {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.chars().count() <= 4 && line.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if bible_running_header(line, None).is_some() {
            continue;
        }
        if ref_line.is_match(line) {
            continue;
        }
        if line.chars().count() == 1 && line.chars().all(|c| c.is_ascii_lowercase()) {
            continue;
        }
        if numbered_space.is_match(line) {
            let rest = numbered_space.replace(line, "");
            if let Some(caps) = named_re.captures(&rest) {
                if bible_book(&caps[1]).is_some() {
                    continue;
                }
            }
        }
        body.push(line);
    }
    let joined = body.join("\n");
    let chars: Vec<char> = joined.chars().collect();
    let start = chars.len().saturating_sub(6000);
    chars[start..].iter().collect()
}

fn last_body_verse(text: &str) -> Option<usize> {
    let tail = bible_body_tail(text);
    let chars: Vec<char> = tail.chars().collect();
    let mut last: Option<usize> = None;
    let mut i = 0usize;
    while i < chars.len() {
        let boundary = i == 0 || chars[i - 1].is_whitespace();
        if boundary && chars[i].is_ascii_digit() {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() && j - i < 3 {
                j += 1;
            }
            if j > i {
                let followed = if j >= chars.len() {
                    false
                } else {
                    let c = chars[j];
                    let base = c.is_ascii_alphabetic() || "“‘\"'(".contains(c) || c.is_whitespace();
                    if base {
                        true
                    } else {
                        false
                    }
                };
                // JS lookahead: [A-Za-z“‘"'(]|\s+[A-Z]; whitespace alone followed by uppercase letter
                let followed = if followed && chars.get(j).map(|c| c.is_whitespace()).unwrap_or(false) {
                    let mut k = j;
                    while k < chars.len() && chars[k].is_whitespace() {
                        k += 1;
                    }
                    chars.get(k).map(|c| c.is_ascii_uppercase()).unwrap_or(false)
                } else {
                    followed
                };
                if followed {
                    let verse: usize = chars[i..j].iter().collect::<String>().parse().unwrap_or(0);
                    if (1..=200).contains(&verse) {
                        last = Some(verse);
                    }
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    last
}

fn bible_reference_title(refs: &[Ref], headers: &[BibleHeader], text: &str) -> Option<String> {
    if let Some(first) = refs.first() {
        let last = refs.last().unwrap();
        let end_header = headers.last();
        let mut end_book = last.book.clone().unwrap_or_default();
        let mut end_chapter = last.chapter;
        if let Some(header) = end_header {
            let last_order = last.book.as_ref().map(|b| b.order).unwrap_or(0);
            if header.book.order > last_order
                || (header.book.order == last_order
                    && header.chapter_end >= last.chapter
                    && header.chapter_end - last.chapter <= 1)
            {
                end_book = header.book.clone();
                end_chapter = header.chapter_end;
            }
        }
        let end_verse = last_body_verse(text).unwrap_or(last.verse);
        let first_book = first.book.clone().unwrap_or_default();
        if first_book.order != end_book.order {
            return Some(format!(
                "{} {} – {} {}:{}",
                first_book.name, first.chapter, end_book.name, end_chapter, end_verse
            ));
        }
        if first.chapter == end_chapter {
            return Some(format!(
                "{} {}:{}–{}",
                first_book.name, first.chapter, first.verse, end_verse
            ));
        }
        return Some(format!(
            "{} {} – {} {}:{}",
            first_book.name, first.chapter, end_book.name, end_chapter, end_verse
        ));
    }
    if let (Some(first), Some(last)) = (headers.first(), headers.last()) {
        let end_verse = last_body_verse(text);
        let end = end_verse.map(|v| format!(":{v}")).unwrap_or_default();
        if first.book.order == last.book.order {
            return Some(if first.chapter_start == last.chapter_end {
                format!(
                    "{} {}:1–{}",
                    first.book.name,
                    first.chapter_start,
                    end_verse.unwrap_or(1)
                )
            } else {
                format!(
                    "{} {} – {} {}{}",
                    first.book.name, first.chapter_start, first.book.name, last.chapter_end, end
                )
            });
        }
        let end_suffix = if end.is_empty() { ":1".to_string() } else { end };
        return Some(format!(
            "{} {} – {} {}{}",
            first.book.name, first.chapter_start, last.book.name, last.chapter_end, end_suffix
        ));
    }
    None
}

fn bible_mode_for_chapters(chapters: &[PdfChapter]) -> bool {
    let mut header_count = 0usize;
    let mut heading_count = 0usize;
    let mut reference_count = 0usize;
    for chapter in chapters {
        let lines: Vec<&str> = chapter.text.split('\n').collect();
        for (index, raw) in lines.iter().enumerate() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if bible_running_header(line, None).is_some() {
                header_count += 1;
            }
            if bible_book_heading(&lines, index).is_some() {
                heading_count += 1;
            }
            reference_count += scan_refs(line, true, false).len();
        }
    }
    header_count >= 3 || (heading_count >= 4 && reference_count >= 100)
}

fn split_pdf_at_headings(pages: &[PageText]) -> Option<Vec<PdfChapter>> {
    struct Start {
        page: usize,
        heading: Heading,
        label: String,
        number: Option<i64>,
    }
    let mut starts: Vec<Start> = Vec::new();
    for page in pages {
        let lines: Vec<&str> = page.text.split('\n').collect();
        let Some(first) = lines.iter().find(|l| !l.trim().is_empty()) else { continue };
        let Some(heading) = chapter_heading(first.trim()) else { continue };
        if let Some(last) = starts.last() {
            if last.label == heading.label && last.number == heading.number && last.page + 1 == page.page_no {
                continue;
            }
        }
        starts.push(Start { page: page.page_no, heading: heading.clone(), label: heading.label.clone(), number: heading.number });
    }
    if starts.len() < 2 {
        return None;
    }
    let mut chapters: Vec<PdfChapter> = Vec::new();
    let last_page = pages.last().map(|p| p.page_no).unwrap_or(0);
    if starts[0].page > pages[0].page_no {
        let joined: Vec<&str> = pages
            .iter()
            .filter(|p| p.page_no < starts[0].page)
            .map(|p| p.text.as_str())
            .collect();
        let text = tidy(&joined.join("\n\n"));
        if js_len(&text) > 20 {
            chapters.push(PdfChapter {
                title: "Front matter".into(),
                text,
                page_start: pages[0].page_no,
                page_end: starts[0].page - 1,
                refs: Vec::new(),
            });
        }
    }
    for (index, start) in starts.iter().enumerate() {
        let end = if index + 1 < starts.len() { starts[index + 1].page - 1 } else { last_page };
        let included: Vec<&PageText> = pages
            .iter()
            .filter(|p| p.page_no >= start.page && p.page_no <= end)
            .collect();
        let joined: Vec<&str> = included.iter().map(|p| p.text.as_str()).collect();
        let text = tidy(&joined.join("\n\n"));
        if text.is_empty() {
            continue;
        }
        let heading = &start.heading;
        let suffix = if heading.subtitle.is_empty() {
            String::new()
        } else {
            format!(": {}", smart_case_heading(&heading.subtitle))
        };
        let refs: Vec<Ref> = included.iter().flat_map(|p| p.refs.clone()).collect();
        chapters.push(PdfChapter {
            title: format!("{}{}", heading.label, suffix),
            text,
            page_start: start.page,
            page_end: end,
            refs,
        });
    }
    if chapters.len() >= 2 { Some(chapters) } else { None }
}

fn title_pdf_chapters(chapters: Vec<PdfChapter>) -> Vec<PdfChapter> {
    let bible_mode = bible_mode_for_chapters(&chapters);
    let mut current_book: Option<BibleBookRef> = None;
    let mut current_order: i32 = -1;
    let page_count_re = Regex::new(r"\.{4,}").unwrap();
    let contents_like_re = Regex::new(r"(?i)^(table of contents|contents|books of the bible.*)$").unwrap();
    let contents_exact_re = Regex::new(r"(?i)^(table of contents|contents)$").unwrap();
    let ref_re = Regex::new(r"\b(\d{1,3}):(\d{1,3})").unwrap();
    let mut out: Vec<PdfChapter> = Vec::new();
    for chapter in chapters {
        let lines: Vec<&str> = chapter.text.split('\n').collect();
        let dotted_leaders = page_count_re.find_iter(&chapter.text).count();
        let contents_like = dotted_leaders >= 6
            || lines
                .iter()
                .take(300)
                .any(|l| contents_like_re.is_match(l.trim()));
        if bible_mode && contents_like {
            let title = if chapter.page_start == chapter.page_end {
                format!("Page {}", chapter.page_start)
            } else {
                format!("Pages {}–{}", chapter.page_start, chapter.page_end)
            };
            out.push(PdfChapter { title, ..chapter });
            continue;
        }

        let precomputed_refs = chapter.refs.clone();
        let mut refs: Vec<Ref> = Vec::new();
        let mut ref_book_order: i32 = -1;
        let mut ref_chapter = 0usize;
        let mut ref_verse = 0usize;
        for r in &precomputed_refs {
            let Some(book) = r.book.clone() else { continue };
            if (book.order as i32) < ref_book_order {
                continue;
            }
            if (book.order as i32) > ref_book_order {
                ref_book_order = book.order as i32;
                ref_chapter = 0;
                ref_verse = 0;
            }
            if r.chapter < ref_chapter {
                continue;
            }
            if r.chapter == ref_chapter && r.verse < ref_verse {
                continue;
            }
            refs.push(r.clone());
            ref_chapter = r.chapter;
            ref_verse = ref_verse.max(r.verse);
        }
        let mut headers: Vec<BibleHeader> = Vec::new();
        let mut book = current_book.clone();
        let mut order = current_order;
        for (index, raw) in lines.iter().enumerate() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(header) = bible_running_header(line, if order >= 0 { Some(order as usize) } else { None }) {
                if header.book.order as i32 >= order {
                    book = Some(header.book.clone());
                    order = header.book.order as i32;
                }
                if let Some(current) = book.clone() {
                    headers.push(BibleHeader {
                        book: current,
                        chapter_start: header.chapter_start,
                        chapter_end: header.chapter_end,
                    });
                }
            } else if let Some(heading) = bible_book_heading(&lines, index) {
                if heading.order as i32 > order {
                    book = Some(heading.clone());
                    order = heading.order as i32;
                    headers.push(BibleHeader { book: heading, chapter_start: 1, chapter_end: 1 });
                }
            }
            if book.is_none() || !precomputed_refs.is_empty() {
                continue;
            }
            for caps in ref_re.captures_iter(line) {
                let chapter_no: usize = caps[1].parse().unwrap_or(0);
                let verse: usize = caps[2].parse().unwrap_or(0);
                if (1..=150).contains(&chapter_no) && (1..=200).contains(&verse) {
                    refs.push(Ref { book: book.clone(), chapter: chapter_no, verse });
                }
            }
        }
        current_book = book;
        current_order = order;
        let page_title = if chapter.page_start == chapter.page_end {
            format!("Page {}", chapter.page_start)
        } else {
            format!("Pages {}–{}", chapter.page_start, chapter.page_end)
        };
        if bible_mode {
            let title = bible_reference_title(&refs, &headers, &chapter.text).unwrap_or(page_title);
            out.push(PdfChapter { title, ..chapter });
            continue;
        }
        if lines.iter().take(300).any(|l| contents_exact_re.is_match(l.trim())) {
            out.push(PdfChapter { title: "Contents".into(), ..chapter });
            continue;
        }
        let headings: Vec<Heading> = lines.iter().filter_map(|l| chapter_heading(l)).collect();
        let title = title_from_pdf_headings(&headings).unwrap_or(page_title);
        out.push(PdfChapter { title, ..chapter });
    }
    out
}

fn is_bible_header_line(line: &str) -> bool {
    if bible_running_header(line, None).is_some() {
        return true;
    }
    static PAGE_FIRST: OnceLock<Regex> = OnceLock::new();
    static NAMED: OnceLock<Regex> = OnceLock::new();
    let page_first = PAGE_FIRST.get_or_init(|| Regex::new(r"^(\d{1,4})\s+(.+)$").unwrap());
    let Some(caps) = page_first.captures(line) else { return false };
    let named = NAMED.get_or_init(|| Regex::new(r"^((?:[1-3]\s*)?[A-Za-z][A-Za-z .'’-]*?)\s+(\d{1,3})(?:\s*[-–]\s*(\d{1,3}))?$").unwrap());
    if let Some(named_caps) = named.captures(&caps[2]) {
        return bible_book(&named_caps[1]).is_some();
    }
    false
}

fn flow_pdf_text(text: &str) -> String {
    let blocks = Regex::new(r"\n{2,}").unwrap();
    let mut out: Vec<String> = Vec::new();
    for block in blocks.split(text) {
        let lines: Vec<&str> = block
            .split('\n')
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        let mut current = String::new();
        for line in lines {
            let heading = chapter_heading(line).is_some() || (is_caps_heading(line) && line.chars().count() < 70);
            if heading {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
                out.push(line.to_string());
                continue;
            }
            if current.is_empty() {
                current = line.to_string();
            } else {
                current.push(' ');
                current.push_str(line);
            }
        }
        if !current.is_empty() {
            out.push(current);
        }
    }
    out.join("\n\n")
}

fn clean_pdf_chapters(chapters: Vec<PdfChapter>) -> Vec<PdfChapter> {
    let footnote_re = Regex::new(r"^\d{1,3}:\d{1,3}(?:[-–]\d{1,3})?\b").unwrap();
    let digits_re = Regex::new(r"^\d{1,4}$").unwrap();
    let extra_newlines = Regex::new(r"\n{3,}").unwrap();
    chapters
        .into_iter()
        .map(|chapter| {
            let lines: Vec<&str> = chapter.text.split('\n').collect();
            let footnote_refs = lines
                .iter()
                .filter(|l| footnote_re.is_match(l.trim()))
                .count();
            let kept: Vec<&str> = lines
                .iter()
                .filter(|raw| {
                    let value = raw.trim();
                    if value.is_empty() {
                        return true;
                    }
                    if is_bible_header_line(value) {
                        return false;
                    }
                    if footnote_refs >= 3 && footnote_re.is_match(value) {
                        return false;
                    }
                    if digits_re.is_match(value) {
                        return false;
                    }
                    true
                })
                .copied()
                .collect();
            let joined = extra_newlines.replace_all(&kept.join("\n"), "\n\n").trim().to_string();
            PdfChapter { text: flow_pdf_text(&joined), ..chapter }
        })
        .collect()
}

fn chapters_from_outline(
    entries: &[OutlineEntry],
    pages: &[PageText],
    total_pages: usize,
) -> Option<Vec<PdfChapter>> {
    let usable: Vec<&OutlineEntry> = entries
        .iter()
        .filter(|e| e.page.map(|p| p >= 1 && p <= total_pages).unwrap_or(false))
        .collect();
    if usable.len() < 2 || usable.len() > 600 {
        return None;
    }
    let mut chapters: Vec<PdfChapter> = Vec::new();
    let first = usable[0].page.unwrap();
    if first > 1 {
        let joined: Vec<&str> = pages
            .iter()
            .filter(|p| p.page_no < first)
            .map(|p| p.text.as_str())
            .collect();
        let text = tidy(&joined.join("\n\n"));
        if js_len(&text) > 20 {
            chapters.push(PdfChapter {
                title: "Front matter".into(),
                text,
                page_start: 1,
                page_end: first - 1,
                refs: Vec::new(),
            });
        }
    }
    for (index, entry) in usable.iter().enumerate() {
        let start = entry.page.unwrap();
        let end = if index + 1 < usable.len() {
            usable[index + 1].page.unwrap().saturating_sub(1)
        } else {
            total_pages
        };
        if end < start {
            continue;
        }
        let included: Vec<&PageText> = pages
            .iter()
            .filter(|p| p.page_no >= start && p.page_no <= end)
            .collect();
        let joined: Vec<&str> = included.iter().map(|p| p.text.as_str()).collect();
        let text = tidy(&joined.join("\n\n"));
        if js_len(&text) <= 20 {
            continue;
        }
        let title = entry
            .path
            .iter()
            .map(|p| smart_case_heading(p))
            .collect::<Vec<_>>()
            .join(" · ");
        let refs: Vec<Ref> = included.iter().flat_map(|p| p.refs.clone()).collect();
        chapters.push(PdfChapter { title, text, page_start: start, page_end: end, refs });
    }
    if chapters.len() >= 2 { Some(chapters) } else { None }
}

/* ---------------------------------------------------------------- extraction */

fn extract_pdf_sync(buffer: &[u8], fallback_title: &str) -> Result<RawBook, ExtractError> {
    let pdf = pdfium()?;
    let document = pdf.load_pdf_from_byte_vec(buffer.to_vec(), None).map_err(|error| {
        let text = format!("{error:?} {error}").to_lowercase();
        if text.contains("password") {
            ExtractError::new("This PDF is password-protected. Remove the password and upload it again.")
        } else {
            ExtractError::new("This PDF could not be read. It may be damaged or in an unsupported format.")
        }
    })?;

    let total_pages = document.pages().len() as usize;
    let mut raw_pages: Vec<PdfPageResult> = Vec::new();
    let mut extracted_chars = 0usize;
    for index in 0..total_pages {
        let page = document
            .pages()
            .get(index as i32)
            .map_err(|_| ExtractError::new("This PDF could not be read. It may be damaged or in an unsupported format."))?;
        let text_page = page
            .text()
            .map_err(|_| ExtractError::new("This PDF could not be read. It may be damaged or in an unsupported format."))?;
        let items = collect_items(&text_page);
        let result = pdf_page_text(&items);
        extracted_chars += js_len(&result.text);
        if extracted_chars > MAX_CHARS {
            return Err(size_limit_error());
        }
        raw_pages.push(result);
    }

    let meta_title = document
        .metadata()
        .get(PdfDocumentMetadataTagType::Title)
        .map(|tag| tidy(tag.value()).replace('\n', " "))
        .map(|t| Regex::new(r"\s+").unwrap().replace_all(&t, " ").trim().to_string())
        .unwrap_or_default();

    let mut outline: Vec<OutlineEntry> = Vec::new();
    if let Some(root) = document.bookmarks().root() {
        collect_bookmark_siblings(&root, &[], &mut outline);
    }

    let mut page_texts: Vec<PageText> = raw_pages
        .iter()
        .enumerate()
        .map(|(i, p)| PageText { page_no: i + 1, text: p.text.clone(), refs: p.refs.clone() })
        .collect();
    let mut page_strings: Vec<String> = page_texts.iter().map(|p| p.text.clone()).collect();
    remove_repeated_pdf_lines(&mut page_strings);
    for (i, text) in page_strings.into_iter().enumerate() {
        page_texts[i].text = text;
    }

    let hyphen_re = Regex::new(r"([a-z])-\n([a-z])").unwrap();
    let page_number_re = Regex::new(r"(?m)^\s*\d{1,4}\s*$").unwrap();
    let cleaned: Vec<PageText> = page_texts
        .into_iter()
        .filter_map(|page| {
            let tidied = tidy(&page.text);
            let joined = hyphen_re.replace_all(&tidied, "$1$2");
            let without_numbers = page_number_re.replace_all(&joined, "");
            let rejoined: Vec<String> = without_numbers.split('\n').map(rejoin_pdf_line).collect();
            let text = rejoined.join("\n").trim().to_string();
            if text.is_empty() {
                None
            } else {
                Some(PageText { page_no: page.page_no, text, refs: page.refs })
            }
        })
        .collect();

    if cleaned.is_empty() {
        return Err(ExtractError::new("No selectable text was found in this PDF."));
    }

    let title = if meta_title.chars().count() > 1 { meta_title } else { fallback_title.to_string() };
    let total_pages = if total_pages > 0 {
        total_pages
    } else {
        cleaned.last().map(|p| p.page_no).unwrap_or(0)
    };

    if let Some(outline_chapters) = chapters_from_outline(&outline, &cleaned, total_pages) {
        return Ok(RawBook {
            title,
            format: "PDF".into(),
            chapters: clean_pdf_chapters(outline_chapters).into_iter().map(to_raw).collect(),
        });
    }

    let bible = bible_mode_for_chapters(&cleaned.iter().map(page_as_chapter).collect::<Vec<_>>());
    if !bible {
        if let Some(heading_chapters) = split_pdf_at_headings(&cleaned) {
            return Ok(RawBook {
                title,
                format: "PDF".into(),
                chapters: clean_pdf_chapters(heading_chapters).into_iter().map(to_raw).collect(),
            });
        }
    }

    // Bible-mode page reference tagging.
    let mut tagged: Vec<PageText> = cleaned;
    let contents_like_re = Regex::new(r"(?i)^(table of contents|contents|books of the bible.*)$").unwrap();
    let dotted_re = Regex::new(r"\.{4,}").unwrap();
    let mut page_book: Option<BibleBookRef> = None;
    for page in tagged.iter_mut() {
        let lines: Vec<&str> = page.text.split('\n').collect();
        let dotted_leaders = dotted_re.find_iter(&page.text).count();
        let contents_like = dotted_leaders >= 6
            || lines.iter().take(300).any(|l| contents_like_re.is_match(l.trim()));
        if contents_like {
            page.refs.clear();
            page_book = None;
            continue;
        }
        let mut ranges: Vec<BibleHeader> = Vec::new();
        for (index, raw) in lines.iter().enumerate() {
            let line = raw.trim();
            if let Some(header) = bible_running_header(line, page_book.as_ref().map(|b| b.order)) {
                page_book = Some(header.book.clone());
                ranges.push(header);
                continue;
            }
            if let Some(heading) = bible_book_heading(&lines, index) {
                page_book = Some(heading.clone());
                ranges.push(BibleHeader { book: heading, chapter_start: 1, chapter_end: 1 });
            }
        }
        let Some(book) = page_book.clone() else {
            page.refs.clear();
            continue;
        };
        if page.refs.is_empty() {
            continue;
        }
        let mut refs = page.refs.clone();
        if !ranges.is_empty() {
            let low = ranges.iter().map(|r| r.chapter_start).min().unwrap_or(1);
            let high = ranges.iter().map(|r| r.chapter_end).max().unwrap_or(150);
            refs.retain(|r| r.chapter >= low && r.chapter <= high);
        }
        let limit = BIBLE_CHAPTER_COUNTS.get(book.order).copied().unwrap_or(150);
        page.refs = refs
            .into_iter()
            .filter(|r| r.chapter <= limit)
            .map(|r| Ref { book: Some(book.clone()), chapter: r.chapter, verse: r.verse })
            .collect();
    }

    let mut chapters: Vec<PdfChapter> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut current_refs: Vec<Ref> = Vec::new();
    let mut start_page = tagged[0].page_no;
    let mut chars = 0usize;
    let flush = |current: &mut Vec<String>,
                 current_refs: &mut Vec<Ref>,
                 start_page: usize,
                 end_page: usize,
                 chapters: &mut Vec<PdfChapter>,
                 chars: &mut usize| {
        let text = tidy(&current.join("\n\n"));
        if !text.is_empty() {
            chapters.push(PdfChapter {
                title: if start_page == end_page {
                    format!("Page {start_page}")
                } else {
                    format!("Pages {start_page}–{end_page}")
                },
                text,
                page_start: start_page,
                page_end: end_page,
                refs: current_refs.clone(),
            });
        }
        current.clear();
        current_refs.clear();
        *chars = 0;
    };
    for page in &tagged {
        if current.is_empty() {
            start_page = page.page_no;
        }
        current.push(page.text.clone());
        current_refs.extend(page.refs.clone());
        chars += js_len(&page.text);
        if chars >= 16000 || current.len() >= 12 {
            flush(&mut current, &mut current_refs, start_page, page.page_no, &mut chapters, &mut chars);
        }
    }
    if !current.is_empty() {
        let end_page = tagged.last().map(|p| p.page_no).unwrap_or(start_page);
        flush(&mut current, &mut current_refs, start_page, end_page, &mut chapters, &mut chars);
    }
    let titled = title_pdf_chapters(chapters);
    Ok(RawBook {
        title,
        format: "PDF".into(),
        chapters: clean_pdf_chapters(titled).into_iter().map(to_raw).collect(),
    })
}

fn page_as_chapter(page: &PageText) -> PdfChapter {
    PdfChapter {
        title: String::new(),
        text: page.text.clone(),
        page_start: page.page_no,
        page_end: page.page_no,
        refs: page.refs.clone(),
    }
}

fn to_raw(chapter: PdfChapter) -> RawChapter {
    RawChapter {
        title: chapter.title,
        text: chapter.text,
        page_start: Some(chapter.page_start),
        page_end: Some(chapter.page_end),
        refs: chapter.refs,
    }
}

fn bookmark_dest_page(bookmark: &PdfBookmark<'_>) -> Option<usize> {
    if let Some(dest) = bookmark.destination() {
        if let Ok(index) = dest.page_index() {
            return Some(index as usize + 1);
        }
    }
    if let Some(action) = bookmark.action() {
        if let Some(local) = action.as_local_destination_action() {
            if let Ok(dest) = local.destination() {
                if let Ok(index) = dest.page_index() {
                    return Some(index as usize + 1);
                }
            }
        }
    }
    None
}

fn collect_bookmark_siblings(
    first: &PdfBookmark<'_>,
    ancestors: &[String],
    out: &mut Vec<OutlineEntry>,
) {
    let mut current = Some(first.clone());
    while let Some(bookmark) = current {
        let title = clean_heading(&bookmark.title().unwrap_or_default().replace('\0', ""));
        let path = if title.is_empty() {
            ancestors.to_vec()
        } else {
            let mut path = ancestors.to_vec();
            path.push(title.clone());
            path
        };
        if !title.is_empty() {
            out.push(OutlineEntry {
                title,
                page: bookmark_dest_page(&bookmark),
                path: path.clone(),
            });
        }
        if let Some(child) = bookmark.first_child() {
            collect_bookmark_siblings(&child, &path, out);
        }
        current = bookmark.next_sibling();
    }
}

pub async fn extract_pdf(buffer: &[u8], fallback_title: &str) -> Result<RawBook, ExtractError> {
    let data = buffer.to_vec();
    let fallback = fallback_title.to_string();
    tokio::task::spawn_blocking(move || extract_pdf_sync(&data, &fallback))
        .await
        .map_err(|error| ExtractError::new(error.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading_detection_basics() {
        let h = chapter_heading("Chapter 1: The Beginning").unwrap();
        assert_eq!(h.kind, "chapter");
        assert_eq!(h.number, Some(1));
        assert_eq!(h.subtitle, "The Beginning");
        let h2 = chapter_heading("CHAPTER IV").unwrap();
        assert_eq!(h2.number, Some(4));
        assert_eq!(h2.label, "Chapter Iv");
        assert!(chapter_heading("This is a sentence.").is_none());
    }

    #[test]
    fn bible_running_header_parses() {
        let h = bible_running_header("Genesis 1:1", None).unwrap();
        assert_eq!(h.book.name, "Genesis");
        assert_eq!(h.book.order, 0);
    }

    #[test]
    fn rejoins_split_words_using_dictionary() {
        assert_eq!(rejoin_pdf_line("be cause"), "because");
        assert_eq!(rejoin_pdf_line("the quick fox"), "the quick fox");
    }

    #[test]
    fn pdf_item_double_space_syllables() {
        assert_eq!(pdf_item_text("be gin ning  God  created"), "beginning God created");
        assert_eq!(pdf_item_text("two words"), "two words");
    }
}
