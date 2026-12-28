use crate::app::AppContext;
use crate::config::APP_VERSION;
use crate::paths::data_dir;
use crate::sanitize::scrub_paths;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

pub const UPDATE_REPO_DEFAULT: &str = "YZhao196/OpenAudioBooks";

/// Raw Ed25519 public key (64 hex characters) of the release signing key. While empty,
/// installers are only checked against the hash GitHub publishes. Once set, a release
/// installs only if SHA256SUMS.txt carries a valid SHA256SUMS.txt.sig.
const UPDATE_PUBLIC_KEY: &str = "";

fn signature_ok(public_key_hex: &str, message: &[u8], signature: &[u8]) -> bool {
    let key: Option<Vec<u8>> = (0..public_key_hex.len())
        .step_by(2)
        .map(|i| public_key_hex.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()))
        .collect();
    key.is_some_and(|k| {
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, k)
            .verify(message, signature)
            .is_ok()
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInstallStatus {
    pub phase: String,
    pub progress: f64,
    pub received: u64,
    pub total: u64,
    pub message: String,
    pub error: String,
}

impl Default for UpdateInstallStatus {
    fn default() -> Self {
        UpdateInstallStatus {
            phase: "idle".into(),
            progress: 0.0,
            received: 0,
            total: 0,
            message: String::new(),
            error: String::new(),
        }
    }
}

pub fn update_repo() -> String {
    std::env::var("UPDATE_REPO")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| UPDATE_REPO_DEFAULT.to_string())
}

fn version_parts(value: &str) -> Vec<i64> {
    let trimmed = value.trim().trim_start_matches(['v', 'V']);
    trimmed
        .split(|c: char| c == '.' || c == '-' || c == '+')
        .map(|part| part.parse::<i64>().unwrap_or(0))
        .collect()
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    let a = version_parts(latest);
    let b = version_parts(current);
    for i in 0..a.len().max(b.len()) {
        let left = a.get(i).copied().unwrap_or(0);
        let right = b.get(i).copied().unwrap_or(0);
        if left != right {
            return left > right;
        }
    }
    false
}

fn pick_asset(assets: &[Value], latest: &str) -> Option<UpdateAsset> {
    let simplified: Vec<(String, String, u64, Option<String>)> = assets
        .iter()
        .filter_map(|a| {
            let name = a.get("name")?.as_str()?.to_string();
            let url = a.get("browser_download_url")?.as_str()?.to_string();
            let size = a.get("size").and_then(Value::as_u64).unwrap_or(0);
            let sha = a
                .get("digest")
                .and_then(Value::as_str)
                .map(|d| d.trim_start_matches("sha256:").to_lowercase())
                .filter(|d| d.len() == 64);
            Some((name, url, size, sha))
        })
        .collect();
    let versioned = |name: &str| name.contains(&format!("-{latest}-")) || name.contains(latest);
    let chosen = if cfg!(windows) {
        let exes: Vec<_> = simplified
            .iter()
            .filter(|(n, _, _, _)| n.to_lowercase().ends_with(".exe"))
            .collect();
        exes.iter()
            .find(|(n, _, _, _)| n.to_lowercase().contains("setup") && versioned(n))
            .or_else(|| exes.iter().find(|(n, _, _, _)| n.to_lowercase().contains("setup")))
            .or_else(|| exes.first())
            .copied()
    } else if cfg!(target_os = "macos") {
        let dmgs: Vec<_> = simplified
            .iter()
            .filter(|(n, _, _, _)| n.to_lowercase().ends_with(".dmg"))
            .collect();
        dmgs.iter()
            .find(|(n, _, _, _)| (n.to_lowercase().contains("arm64") || n.to_lowercase().contains("mac")) && versioned(n))
            .or_else(|| dmgs.iter().find(|(n, _, _, _)| n.to_lowercase().contains("arm64") || n.to_lowercase().contains("mac")))
            .or_else(|| dmgs.first())
            .copied()
    } else {
        None
    }?;
    Some(UpdateAsset {
        name: chosen.0.clone(),
        url: chosen.1.clone(),
        size: chosen.2,
        sha256: chosen.3.clone(),
    })
}

async fn release_file(client: &reqwest::Client, assets: &[Value], filename: &str) -> Option<Vec<u8>> {
    let url = assets.iter().find_map(|a| {
        let name = a.get("name")?.as_str()?;
        if name.eq_ignore_ascii_case(filename) {
            a.get("browser_download_url")?.as_str().map(str::to_string)
        } else {
            None
        }
    })?;
    let res = client
        .get(&url)
        .timeout(Duration::from_secs(5))
        .header("user-agent", "OpenAudioBooks")
        .send()
        .await
        .ok()?;
    Some(res.error_for_status().ok()?.bytes().await.ok()?.to_vec())
}

async fn checksum_from_sums(client: &reqwest::Client, assets: &[Value], filename: &str) -> Option<String> {
    let text = release_file(client, assets, "SHA256SUMS.txt").await?;
    if !UPDATE_PUBLIC_KEY.is_empty() {
        let signature = release_file(client, assets, "SHA256SUMS.txt.sig").await?;
        if !signature_ok(UPDATE_PUBLIC_KEY, &text, &signature) {
            eprintln!("The release checksum file has a bad signature; not offering the installer.");
            return None;
        }
    }
    let text = String::from_utf8(text).ok()?;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let hash = parts.next().unwrap_or("");
        let name = parts.next().unwrap_or("").trim_start_matches('*');
        if name == filename && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_lowercase());
        }
    }
    None
}

async fn fetch_latest(client: &reqwest::Client, repo: &str) -> Option<Value> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let mut version: Option<String> = None;
    let mut html_url: Option<String> = None;
    let mut asset: Option<UpdateAsset> = None;
    if let Ok(res) = client
        .get(&url)
        .header("user-agent", "OpenAudioBooks")
        .header("accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(5))
        .send()
        .await
    {
        if res.status().is_success() {
            if let Ok(release) = res.json::<Value>().await {
                let tag = release.get("tag_name").and_then(Value::as_str).unwrap_or("").to_string();
                let html = release.get("html_url").and_then(Value::as_str).unwrap_or("").to_string();
                let assets = release.get("assets").and_then(Value::as_array).cloned().unwrap_or_default();
                let latest = tag.trim_start_matches(['v', 'V']);
                let mut chosen = pick_asset(&assets, latest);
                if let Some(asset) = chosen.as_mut() {
                    // With a key set, only the signed list is trusted, never GitHub's own digest.
                    if asset.sha256.is_none() || !UPDATE_PUBLIC_KEY.is_empty() {
                        asset.sha256 = checksum_from_sums(client, &assets, &asset.name).await;
                    }
                }
                if !tag.is_empty() {
                    version = Some(tag);
                    html_url = Some(html);
                    asset = chosen;
                }
            }
        }
    }
    if version.is_none() {
        let tags_url = format!("https://api.github.com/repos/{repo}/tags?per_page=1");
        if let Ok(res) = client
            .get(&tags_url)
            .header("user-agent", "OpenAudioBooks")
            .header("accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(5))
            .send()
            .await
        {
            if res.status().is_success() {
                if let Ok(tags) = res.json::<Value>().await {
                    if let Some(name) = tags.get(0).and_then(|t| t.get("name")).and_then(Value::as_str) {
                        version = Some(name.to_string());
                        html_url = Some(format!("https://github.com/{repo}/releases/tag/{name}"));
                    }
                }
            }
        }
    }
    let version = version?;
    let latest = version.trim_start_matches(['v', 'V']).to_string();
    let available = is_newer(&latest, APP_VERSION);
    let url = html_url.unwrap_or_else(|| format!("https://github.com/{repo}/releases"));
    Some(json!({
        "current": APP_VERSION,
        "latest": latest,
        "url": url,
        "repo": repo,
        "available": available,
        "canUpdate": available && asset.is_some() && (cfg!(windows) || cfg!(target_os = "macos")),
        "asset": asset,
    }))
}

pub async fn update_info(ctx: &Arc<AppContext>, force: bool) -> Value {
    if !force {
        let cached = ctx.update_cache.lock().unwrap().clone();
        if let Some((at, data)) = cached {
            if at.elapsed() < Duration::from_secs(3600) {
                return data;
            }
        }
    }
    let repo = update_repo();
    let data = match fetch_latest(&ctx.http, &repo).await {
        Some(data) => data,
        None => json!({
            "current": APP_VERSION,
            "latest": null,
            "url": format!("https://github.com/{repo}/releases"),
            "repo": repo,
            "available": false,
            "canUpdate": false,
            "asset": null,
        }),
    };
    *ctx.update_cache.lock().unwrap() = Some((std::time::Instant::now(), data.clone()));
    data
}

pub fn status(ctx: &AppContext) -> UpdateInstallStatus {
    ctx.update_install.lock().unwrap().clone()
}

fn set_status(ctx: &AppContext, phase: &str, progress: f64, received: u64, total: u64, message: &str) {
    let mut state = ctx.update_install.lock().unwrap();
    state.phase = phase.to_string();
    state.progress = progress;
    state.received = received;
    state.total = total;
    state.message = message.to_string();
    if phase != "error" {
        state.error.clear();
    }
}

fn fail(ctx: &AppContext, message: String) {
    let mut state = ctx.update_install.lock().unwrap();
    state.phase = "error".into();
    state.message = "Update failed.".into();
    state.error = scrub_paths(&message);
}

pub fn start_install(ctx: &Arc<AppContext>) -> Result<(), String> {
    {
        let state = ctx.update_install.lock().unwrap();
        if matches!(state.phase.as_str(), "downloading" | "verifying" | "installing") {
            return Err("An update is already in progress.".into());
        }
    }
    {
        let mut state = ctx.update_install.lock().unwrap();
        *state = UpdateInstallStatus {
            phase: "downloading".into(),
            message: "Preparing the update…".into(),
            ..Default::default()
        };
    }
    let ctx = ctx.clone();
    tokio::spawn(async move {
        if let Err(error) = install_task(ctx.clone()).await {
            fail(&ctx, error);
        }
    });
    Ok(())
}

async fn install_task(ctx: Arc<AppContext>) -> Result<(), String> {
    let info = update_info(&ctx, false).await;
    if info.get("available").and_then(Value::as_bool) != Some(true) {
        return Err("There is no newer version to install.".into());
    }
    let asset: UpdateAsset = serde_json::from_value(info.get("asset").cloned().unwrap_or(Value::Null))
        .map_err(|_| "This release has no installer for this platform.".to_string())?;
    if asset.url.is_empty() {
        return Err("This release has no installer for this platform.".into());
    }

    let dir = data_dir().join("updates");
    let target = download_and_verify(&ctx.http, &asset, &dir, |phase, progress, received, total| {
        let message = if phase == "verifying" { "Verifying the update…" } else { "Downloading the update…" };
        set_status(&ctx, phase, progress, received, total, message);
    })
    .await?;

    set_status(&ctx, "installing", 1.0, 1, 1, "Installing the update — the app will restart.");
    #[cfg(windows)]
    {
        let status = std::process::Command::new(&target)
            .args([
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/CLOSEAPPLICATIONS",
                "/FORCECLOSEAPPLICATIONS",
                "/MERGETASKS=!models,!desktopicon",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match status {
            Ok(_) => {
                ctx.engine.shutdown().await;
                tokio::time::sleep(Duration::from_millis(600)).await;
                std::process::exit(0);
            }
            Err(error) => return Err(format!("Could not start the installer: {error}")),
        }
    }
    #[cfg(target_os = "macos")]
    {
        install_macos(&target)?;
        ctx.engine.shutdown().await;
        std::process::exit(0);
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = ctx;
        return Err("Automatic updates are not supported on this platform.".into());
    }
    #[allow(unreachable_code)]
    Ok(())
}

async fn download_and_verify(
    client: &reqwest::Client,
    asset: &UpdateAsset,
    dir: &std::path::Path,
    on_status: impl Fn(&str, f64, u64, u64),
) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let safe_name: String = asset
        .name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    let target = dir.join(if safe_name.is_empty() { "update.bin".to_string() } else { safe_name });
    let part = target.with_extension("part");
    let _ = std::fs::remove_file(&part);

    on_status("downloading", 0.0, 0, asset.size);
    let res = client
        .get(&asset.url)
        .header("user-agent", "OpenAudioBooks")
        .timeout(Duration::from_secs(30 * 60))
        .send()
        .await
        .map_err(|e| format!("Could not download the update: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("The update download failed (HTTP {}).", res.status().as_u16()));
    }
    let total = res.content_length().filter(|n| *n > 0).unwrap_or(asset.size);
    let mut file = tokio::fs::File::create(&part).await.map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut received: u64 = 0;
    let mut stream = res.bytes_stream();
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("The update download was interrupted: {e}"))?;
        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        hasher.update(&chunk);
        received += chunk.len() as u64;
        let progress = if total > 0 { (received as f64 / total as f64).min(1.0) } else { 0.0 };
        on_status("downloading", progress, received, total);
    }
    file.flush().await.map_err(|e| e.to_string())?;
    drop(file);

    on_status("verifying", 1.0, received, total);
    let digest = hasher.finalize();
    let actual: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    match asset.sha256.as_deref() {
        Some(expected) => {
            if !expected.eq_ignore_ascii_case(&actual) {
                let _ = tokio::fs::remove_file(&part).await;
                return Err("The downloaded update did not match its checksum.".into());
            }
        }
        None => {
            let _ = tokio::fs::remove_file(&part).await;
            return Err("This release does not publish a checksum, so it cannot be installed automatically.".into());
        }
    }
    tokio::fs::rename(&part, &target).await.map_err(|e| e.to_string())?;
    Ok(target)
}

#[cfg(target_os = "macos")]
fn install_macos(dmg: &std::path::Path) -> Result<(), String> {
    use std::process::Command;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut bundle = exe.clone();
    while !bundle.to_string_lossy().ends_with(".app") {
        if !bundle.pop() {
            return Err("Could not locate the app bundle.".into());
        }
    }
    let mount = std::env::temp_dir().join(format!("openaudiobooks-update-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&mount);
    let output = Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount)
        .arg(dmg)
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        let _ = std::fs::remove_dir_all(&mount);
        let _ = Command::new("open").arg(dmg).spawn();
        return Err("Could not mount the update disk image.".into());
    }
    let staged = std::env::temp_dir().join(format!("openaudiobooks-new-{}.app", std::process::id()));
    let src_app = std::fs::read_dir(&mount)
        .ok()
        .and_then(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .find(|p| p.extension().map(|e| e == "app").unwrap_or(false))
        });
    let Some(src_app) = src_app else {
        let _ = Command::new("hdiutil").args(["detach"]).arg(&mount).status();
        let _ = Command::new("open").arg(dmg).spawn();
        return Err("The update disk image did not contain the app.".into());
    };
    let ditto = Command::new("ditto").arg(&src_app).arg(&staged).status().map_err(|e| e.to_string())?;
    let _ = Command::new("hdiutil").args(["detach"]).arg(&mount).status();
    let _ = std::fs::remove_dir_all(&mount);
    if !ditto.success() {
        let _ = std::fs::remove_dir_all(&staged);
        return Err("Could not copy the updated app.".into());
    }
    let backup = bundle.with_extension("app.old");
    let _ = std::fs::remove_dir_all(&backup);
    if std::fs::rename(&bundle, &backup).is_err() {
        let _ = std::fs::remove_dir_all(&staged);
        let _ = Command::new("open").arg(dmg).spawn();
        return Err("Could not replace the installed app. Open the downloaded disk image to update manually.".into());
    }
    if std::fs::rename(&staged, &bundle).is_err() {
        let _ = std::fs::rename(&backup, &bundle);
        let _ = Command::new("open").arg(dmg).spawn();
        return Err("Could not replace the installed app. Open the downloaded disk image to update manually.".into());
    }
    let _ = std::fs::remove_dir_all(&backup);
    let _ = Command::new("open").arg("-n").arg(&bundle).spawn();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_signature_is_checked() {
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let key: String = pair.public_key().as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let sig = pair.sign(b"abc  setup.exe");
        assert!(signature_ok(&key, b"abc  setup.exe", sig.as_ref()));
        assert!(!signature_ok(&key, b"abd  setup.exe", sig.as_ref()));
        assert!(!signature_ok("zz", b"abc  setup.exe", sig.as_ref()));
    }

    #[test]
    fn version_comparison() {
        assert!(is_newer("0.6.0", "0.5.0"));
        assert!(is_newer("v0.5.1", "0.5.0"));
        assert!(!is_newer("0.5.0", "0.5.0"));
        assert!(!is_newer("0.4.9", "0.5.0"));
    }

    async fn serve_once(body: Vec<u8>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(header.as_bytes()).await;
            let _ = socket.write_all(&body).await;
        });
        format!("http://127.0.0.1:{port}/update.bin")
    }

    #[tokio::test]
    async fn downloads_and_verifies_checksum() {
        let payload = b"fake installer bytes".to_vec();
        let digest: String = Sha256::digest(&payload).iter().map(|b| format!("{b:02x}")).collect();
        let url = serve_once(payload.clone()).await;
        let dir = std::env::temp_dir().join(format!("ab-update-test-{}", uuid::Uuid::new_v4()));
        let client = reqwest::Client::new();
        let asset = UpdateAsset { name: "update.bin".into(), url, size: payload.len() as u64, sha256: Some(digest.clone()) };
        let path = download_and_verify(&client, &asset, &dir, |_, _, _, _| {}).await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rejects_bad_or_missing_checksum() {
        let payload = b"tampered".to_vec();
        let url = serve_once(payload.clone()).await;
        let dir = std::env::temp_dir().join(format!("ab-update-test-{}", uuid::Uuid::new_v4()));
        let client = reqwest::Client::new();
        let asset = UpdateAsset {
            name: "update.bin".into(),
            url,
            size: payload.len() as u64,
            sha256: Some("0".repeat(64)),
        };
        let error = download_and_verify(&client, &asset, &dir, |_, _, _, _| {}).await.unwrap_err();
        assert!(error.contains("checksum"));
        assert!(!dir.join("update.bin").exists());

        let url = serve_once(payload.clone()).await;
        let asset = UpdateAsset { name: "update.bin".into(), url, size: payload.len() as u64, sha256: None };
        let error = download_and_verify(&client, &asset, &dir, |_, _, _, _| {}).await.unwrap_err();
        assert!(error.contains("checksum"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
