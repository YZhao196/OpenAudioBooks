use crate::app::{unique_download_path, WindowControl};
use crate::config;
use crate::paths::{root_dir, user_runtime_dir};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::Manager;

pub struct TauriWindow {
    pub app: tauri::AppHandle,
}

fn with_window(app: &tauri::AppHandle, f: impl FnOnce(tauri::WebviewWindow)) {
    if let Some(window) = app.get_webview_window("main") {
        f(window);
    }
}

impl WindowControl for TauriWindow {
    fn minimize(&self) {
        with_window(&self.app, |w| {
            let _ = w.minimize();
        });
    }
    fn toggle_maximize(&self) {
        with_window(&self.app, |w| {
            if w.is_maximized().unwrap_or(false) {
                let _ = w.unmaximize();
            } else {
                let _ = w.maximize();
            }
        });
    }
    fn close(&self) {
        with_window(&self.app, |w| {
            let _ = w.close();
        });
    }
    fn is_maximized(&self) -> bool {
        self.app
            .get_webview_window("main")
            .and_then(|w| w.is_maximized().ok())
            .unwrap_or(false)
    }
    fn start_dragging(&self) {
        with_window(&self.app, |w| {
            let _ = w.start_dragging();
        });
    }
    fn open_external(&self, url: &str) {
        let _ = open::that(url);
    }
    fn save_download(&self, source: &Path, filename: &str) -> Result<PathBuf, String> {
        let dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .ok_or_else(|| "Could not locate the Downloads folder.".to_string())?;
        let _ = std::fs::create_dir_all(&dir);
        let target = unique_download_path(&dir, filename);
        std::fs::copy(source, &target).map_err(|e| e.to_string())?;
        Ok(target)
    }
    fn notification(&self, _title: &str, _body: &str) {}
}

pub fn desktop_shim(platform: &str) -> String {
    format!(
        r#"(function () {{
  if (window.desktop) return;
  const platform = {platform:?};
  const maximizeCallbacks = [];
  let lastMaximized = false;
  async function post(path, body) {{
    try {{
      const res = await fetch(path, {{
        method: 'POST',
        headers: body ? {{ 'content-type': 'application/json' }} : undefined,
        body: body ? JSON.stringify(body) : undefined
      }});
      return await res.json().catch(() => ({{}}));
    }} catch (e) {{ return {{}}; }}
  }}
  window.desktop = {{
    platform,
    minimize: () => post('/api/window/minimize'),
    toggleMaximize: () => post('/api/window/toggle-maximize'),
    close: () => post('/api/window/close'),
    onMaximizeChange: (callback) => {{
      maximizeCallbacks.push(callback);
      callback(lastMaximized);
    }}
  }};
  setInterval(async () => {{
    try {{
      const res = await fetch('/api/window/state');
      const data = await res.json();
      if (Boolean(data.maximized) !== lastMaximized) {{
        lastMaximized = Boolean(data.maximized);
        maximizeCallbacks.forEach((cb) => {{ try {{ cb(lastMaximized); }} catch (e) {{}} }});
      }}
    }} catch (e) {{}}
  }}, 500);

  // Frameless titlebar dragging.
  document.addEventListener('mousedown', (event) => {{
    if (platform === 'darwin') return;
    if (event.button !== 0 || event.detail > 1) return;
    const target = event.target;
    if (!target || !target.closest) return;
    if (!target.closest('.topbar')) return;
    if (target.closest('button, a, input, select, textarea, [role="button"]')) return;
    post('/api/window/drag');
  }}, true);

  // Open external links in the system browser.
  window.open = (url) => {{
    if (typeof url === 'string' && /^https?:/i.test(url)) post('/api/window/open', {{ url }});
    return null;
  }};
  document.addEventListener('click', (event) => {{
    const anchor = event.target && event.target.closest ? event.target.closest('a[target="_blank"]') : null;
    if (!anchor) return;
    const href = anchor.getAttribute('href') || '';
    if (/^https?:/i.test(href)) {{
      event.preventDefault();
      post('/api/window/open', {{ url: href }});
    }}
  }}, true);

  // Save generated audio straight into the Downloads folder.
  function showSaved(path) {{
    const note = document.createElement('div');
    note.textContent = 'Saved to ' + (path || 'Downloads');
    note.style.cssText = 'position:fixed;right:18px;bottom:18px;z-index:99999;padding:10px 14px;border-radius:10px;background:#1c1c1f;color:#f1efe9;border:1px solid #2a2a2e;font:13px/1.4 -apple-system,Segoe UI,Arial,sans-serif;box-shadow:0 12px 32px rgba(0,0,0,.35)';
    document.body.appendChild(note);
    setTimeout(() => note.remove(), 4200);
  }}
  document.addEventListener('click', (event) => {{
    const anchor = event.target && event.target.closest ? event.target.closest('a[download][href^="/api/jobs/"]') : null;
    if (!anchor) return;
    const href = anchor.getAttribute('href') || '';
    event.preventDefault();
    post('/api/window/save', {{ href }}).then((result) => {{
      if (result && result.ok) showSaved(result.path);
      else if (result && result.error) showSaved(result.error);
    }});
  }}, true);
}})();"#
    )
}

fn setup_paths() {
    // Preserve the Application Support / AppData layout used by earlier releases.
    if std::env::var("OPEN_AUDIOBOOKS_DATA").map(|v| v.trim().is_empty()).unwrap_or(true) {
        let data = user_runtime_dir().join("data");
        let _ = std::fs::create_dir_all(&data);
        std::env::set_var("OPEN_AUDIOBOOKS_DATA", data);
    }
    if cfg!(target_os = "macos") && std::env::var("KOKORO_PYTHON").map(|v| v.trim().is_empty()).unwrap_or(true) {
        let runtime = user_runtime_dir().join("runtime");
        let python = runtime.join("venv").join("bin").join("python");
        if python.is_file() {
            std::env::set_var("KOKORO_PYTHON", python);
        }
    }
    if std::env::var("FFMPEG_PATH").map(|v| v.trim().is_empty()).unwrap_or(true) {
        let root = root_dir();
        let candidate = root.join("runtime").join("ffmpeg").join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
        if candidate.is_file() {
            std::env::set_var("FFMPEG_PATH", candidate);
        }
    }
}

pub fn run() {
    config::load_env_file();
    setup_paths();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .setup(|app| {
            let handle = app.handle().clone();
            let window_control: Arc<dyn WindowControl> = Arc::new(TauriWindow { app: handle.clone() });
            let ctx = tauri::async_runtime::block_on(async {
                let ctx = crate::app::AppContext::new(window_control);
                ctx.start_background_tasks();
                ctx
            });
            app.manage(ctx.clone());

            // Reserve a loopback port synchronously so the window can load immediately.
            let needs_setup = crate::setup::needs_runtime_setup();
            if needs_setup {
                crate::setup::start_setup(&ctx);
            }
            let std_listener = std::net::TcpListener::bind(("127.0.0.1", 0))
                .map_err(|e| Box::<dyn std::error::Error>::from(e.to_string()))?;
            let port = std_listener.local_addr()?.port();
            let server_ctx = ctx.clone();
            tauri::async_runtime::spawn(async move {
                let _ = std_listener.set_nonblocking(true);
                let listener = match tokio::net::TcpListener::from_std(std_listener) {
                    Ok(listener) => listener,
                    Err(error) => {
                        eprintln!("Could not start the local server: {error}");
                        return;
                    }
                };
                println!("Audiobook Reader — http://127.0.0.1:{port}");
                println!("Kokoro engine: {}", config::get().tts_url);
                if !server_ctx.ffmpeg_available().await {
                    eprintln!("ffmpeg was not found — install it to encode chapters to MP3.");
                }
                if !needs_setup {
                    let engine = server_ctx.engine.clone();
                    tokio::spawn(async move {
                        engine.start().await;
                    });
                }
                let router = crate::server::build_router(server_ctx);
                if let Err(error) = axum::serve(listener, router).await {
                    eprintln!("Server error: {error}");
                }
            });

            let url = if needs_setup {
                format!("http://127.0.0.1:{port}/setup.html")
            } else {
                format!("http://127.0.0.1:{port}/")
            };
            let platform = if cfg!(windows) { "win32" } else if cfg!(target_os = "macos") { "darwin" } else { "linux" };
            let shim = desktop_shim(platform);
            let mut builder = tauri::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::External(url.parse()?),
            )
            .title("OpenAudioBooks")
            .inner_size(1280.0, 880.0)
            .min_inner_size(980.0, 640.0)
            .background_color(tauri::window::Color(16, 16, 18, 255))
            .initialization_script(&shim);
            if cfg!(windows) {
                builder = builder.decorations(false);
            }
            #[cfg(target_os = "macos")]
            {
                builder = builder
                    .title_bar_style(tauri::TitleBarStyle::Overlay)
                    .hidden_title(true);
            }
            let builder = builder.on_navigation(move |url| {
                let text = url.as_str();
                // Exact origin match: a string prefix would accept http://127.0.0.1:{port}9 or
                // http://127.0.0.1:{port}@evil.com/.
                if url.scheme() == "http"
                    && url.host_str() == Some("127.0.0.1")
                    && url.port() == Some(port)
                    && url.username().is_empty()
                    && url.password().is_none()
                {
                    return true;
                }
                if url.scheme() == "http" || url.scheme() == "https" {
                    let _ = open::that(text);
                }
                false
            });
            let _window = builder.build()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building OpenAudioBooks");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            if let Some(ctx) = app_handle.try_state::<Arc<crate::app::AppContext>>() {
                tauri::async_runtime::block_on(ctx.engine.shutdown());
            }
        }
    });
}
