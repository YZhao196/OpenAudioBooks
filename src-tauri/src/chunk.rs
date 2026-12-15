use regex::Regex;
use std::sync::OnceLock;

pub const MAX_CHARS: usize = 20_000_000;

pub fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn split_by_word(text: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let word_len = js_len(word);
        if word_len > max {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            let chars: Vec<char> = word.chars().collect();
            let mut piece = String::new();
            let mut piece_len = 0;
            for ch in chars {
                let l = ch.len_utf16();
                if piece_len + l > max {
                    out.push(std::mem::take(&mut piece));
                    piece_len = 0;
                }
                piece.push(ch);
                piece_len += l;
            }
            if !piece.is_empty() {
                out.push(piece);
            }
            continue;
        }
        if current.is_empty() {
            current = word.to_string();
        } else if js_len(&current) + 1 + word_len <= max {
            current.push(' ');
            current.push_str(word);
        } else {
            out.push(std::mem::take(&mut current));
            current = word.to_string();
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn split_by_sentence(text: &str, max: usize) -> Vec<String> {
    static SENTENCE: OnceLock<Regex> = OnceLock::new();
    let re = SENTENCE.get_or_init(|| {
        Regex::new(r#"(?s)[^.!?…]+[.!?…]+["')\]]*\s*|[^.!?…]+$"#).unwrap()
    });
    let sentences: Vec<String> = re.find_iter(text).map(|m| m.as_str().to_string()).collect();
    let sentences = if sentences.is_empty() {
        vec![text.to_string()]
    } else {
        sentences
    };
    let mut out = Vec::new();
    let mut current = String::new();
    for raw in sentences {
        let sentence = raw.trim().to_string();
        if sentence.is_empty() {
            continue;
        }
        if js_len(&sentence) > max {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            out.extend(split_by_word(&sentence, max));
            continue;
        }
        let joined = if current.is_empty() {
            sentence.clone()
        } else {
            format!("{current} {sentence}")
        };
        if js_len(&joined) <= max {
            current = joined;
        } else {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            current = sentence;
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

pub fn chunk_text(text: &str, max: usize) -> Vec<String> {
    static PARAS: OnceLock<Regex> = OnceLock::new();
    let re = PARAS.get_or_init(|| Regex::new(r"\n{2,}").unwrap());
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let clean = normalized.trim().to_string();
    if clean.is_empty() {
        return Vec::new();
    }
    let paragraphs: Vec<String> = re
        .split(&clean)
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut flush = |current: &mut String, chunks: &mut Vec<String>| {
        let t = current.trim();
        if !t.is_empty() {
            chunks.push(t.to_string());
        }
        current.clear();
    };
    for paragraph in paragraphs {
        let joined = if current.is_empty() {
            paragraph.clone()
        } else {
            format!("{current}\n\n{paragraph}")
        };
        if js_len(&joined) <= max {
            current = joined;
            continue;
        }
        flush(&mut current, &mut chunks);
        if js_len(&paragraph) <= max {
            current = paragraph;
            continue;
        }
        for piece in split_by_sentence(&paragraph, max) {
            if !piece.is_empty() {
                chunks.push(piece);
            }
        }
    }
    flush(&mut current, &mut chunks);
    chunks
}

pub fn split_into_parts(text: &str, max: usize) -> Vec<String> {
    chunk_text(text, max)
}

fn word_regex() -> &'static Regex {
    static WORD: OnceLock<Regex> = OnceLock::new();
    WORD.get_or_init(|| Regex::new(r"[\p{L}\p{N}][\p{L}\p{N}'’\-]*").unwrap())
}

pub fn tokenize(text: &str) -> Vec<String> {
    word_regex()
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect()
}

pub fn tokenize_indexed(text: &str) -> Vec<(String, usize)> {
    word_regex()
        .find_iter(text)
        .map(|m| {
            let char_index = text[..m.start()].chars().count();
            (m.as_str().to_string(), char_index)
        })
        .collect()
}

pub fn count_words(text: &str) -> usize {
    tokenize(text).len()
}

pub fn estimate_seconds(words: usize) -> usize {
    ((words as f64) / 2.55).round() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_paragraphs_and_long_sentences() {
        let text = "First paragraph.\n\nSecond paragraph.";
        assert_eq!(chunk_text(text, 100), vec!["First paragraph.\n\nSecond paragraph."]);
        let chunks = chunk_text(text, 20);
        assert_eq!(chunks, vec!["First paragraph.", "Second paragraph."]);
        assert_eq!(chunk_text("", 100), Vec::<String>::new());
    }

    #[test]
    fn chunks_long_sentence_by_words() {
        let text = "one two three four five six";
        let chunks = chunk_text(text, 9);
        assert_eq!(chunks, vec!["one two", "three", "four five", "six"]);
    }

    #[test]
    fn tokenizes_unicode_words() {
        assert_eq!(tokenize("Hello, world! It's café-time."), vec!["Hello", "world", "It's", "café-time"]);
        assert_eq!(estimate_seconds(255), 100);
        assert_eq!(tokenize_indexed("Hi there").len(), 2);
    }
}
