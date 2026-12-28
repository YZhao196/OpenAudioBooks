use regex::Regex;
use std::sync::OnceLock;

// Tool output (ffmpeg stderr, Python tracebacks) and filesystem errors often
// contain absolute paths. Keep them in the server log, but never show them to
// API clients.
pub fn scrub_paths(value: &str) -> String {
    static WIN: OnceLock<Regex> = OnceLock::new();
    static POSIX: OnceLock<Regex> = OnceLock::new();
    let win = WIN.get_or_init(|| {
        Regex::new(r#"(^|[^A-Za-z0-9])[A-Za-z]:[\\/](?:[^\\/:*?"<>|\r\n]+[\\/])*[^\\/:*?"<>|\r\n]*"#)
            .unwrap()
    });
    // Path segments may contain spaces, so text following a path on the same line is redacted too.
    // Deliberate: hiding too much is safer than leaking the tail of "My Books\\a.wav".
    static UNC: OnceLock<Regex> = OnceLock::new();
    let unc = UNC.get_or_init(|| Regex::new(r#"\\\\[^\\/\s"'<>|]+(?:\\[^\\\r\n"'<>|]+)+"#).unwrap());
    let text = unc.replace_all(value, "[path]").to_string();
    let text = win.replace_all(&text, "${1}[path]").to_string();
    let posix = POSIX.get_or_init(|| {
        // The first folder has no spaces (/home, /Users); later ones may ("My Books").
        Regex::new(r#"(^|[\s"'(=])/[^/\s"'<>|]+/(?:[^/"'<>|\r\n]+/)*[^/"'<>|\r\n]*"#).unwrap()
    });
    posix.replace_all(&text, "${1}[path]").to_string()
}

#[cfg(test)]
mod tests {
    use super::scrub_paths;

    #[test]
    fn scrubs_windows_and_posix_paths_but_keeps_urls() {
        assert_eq!(
            scrub_paths("ffmpeg failed: C:\\Users\\me\\secret.mp3"),
            "ffmpeg failed: [path]"
        );
        assert_eq!(scrub_paths("error at /home/me/secret.wav"), "error at [path]");
        assert_eq!(scrub_paths("error at /Users/me/My Books/a.wav"), "error at [path]");
        assert_eq!(scrub_paths("open failed: \\\\server\\share\\a.wav"), "open failed: [path]");
        assert_eq!(
            scrub_paths("http://127.0.0.1:8765/health stays"),
            "http://127.0.0.1:8765/health stays"
        );
    }
}
