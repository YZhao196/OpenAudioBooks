#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod app;
mod audio;
mod chunk;
mod config;
mod engine;
mod extract;
mod jobs;
mod paths;
mod pdf;
mod sanitize;
mod server;
mod setup;
mod shell;
mod tts;
mod update;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--extract") {
        let Some(path) = args.get(2) else {
            eprintln!("usage: openaudiobooks --extract <file>");
            std::process::exit(2);
        };
        config::load_env_file();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let buffer = std::fs::read(path).unwrap_or_else(|e| {
            eprintln!("could not read {path}: {e}");
            std::process::exit(1);
        });
        let filename = std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("book");
        match runtime.block_on(extract::extract_book(&buffer, filename)) {
            Ok(book) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "title": book.title,
                        "format": book.format,
                        "totalChars": book.total_chars,
                        "totalWords": book.total_words,
                        "seconds": book.seconds,
                        "warnings": book.warnings,
                        "chapters": book.chapters.iter().map(|c| serde_json::json!({
                            "index": c.index,
                            "title": c.title,
                            "chars": c.chars,
                            "words": c.words,
                            "frontMatter": c.front_matter,
                            "pageStart": c.page_start,
                            "pageEnd": c.page_end,
                            "text": c.text,
                        })).collect::<Vec<_>>(),
                    }))
                    .unwrap()
                );
            }
            Err(error) => {
                eprintln!("extract failed (status {:?}): {}", error.status, error.message);
                std::process::exit(1);
            }
        }
        return;
    }
    let server_only = args.iter().any(|a| a == "--server-only")
        || std::env::var("OPEN_AUDIOBOOKS_SERVER_ONLY").map(|v| v == "1").unwrap_or(false);
    if server_only {
        config::load_env_file();
        let arg_value = |flag: &str| -> Option<String> {
            args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
        };
        if let Some(dir) = arg_value("--data-dir") {
            std::env::set_var("OPEN_AUDIOBOOKS_DATA", dir);
        }
        let mut host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
        // The API has no login; the Host check is not a network control. Never listen beyond loopback.
        if !matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]") {
            eprintln!("Ignoring HOST={host}: the app only listens on loopback (127.0.0.1).");
            host = "127.0.0.1".into();
        }
        let port = arg_value("--port")
            .and_then(|v| v.parse::<u16>().ok())
            .or_else(|| std::env::var("PORT").ok().and_then(|v| v.parse::<u16>().ok()))
            .unwrap_or(4173);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let ctx = runtime.block_on(async {
            let ctx = server::noop_context();
            ctx.start_background_tasks();
            ctx
        });
        runtime.block_on(async move {
            if let Err(error) = server::run_server(ctx.clone(), host, port).await {
                eprintln!("{error}");
                std::process::exit(1);
            }
        });
        return;
    }
    shell::run();
}
