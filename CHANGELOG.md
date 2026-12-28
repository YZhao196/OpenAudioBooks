# Changelog

## 0.6.0 (not yet released)

First release since 0.4.1.

**Changed**

- The desktop app and server are rewritten in Rust (Tauri). Electron and Node are gone.
- Updates can be installed from inside the app. **Check for updates** can be turned off in Settings.
- In server-only mode, open the address the app prints: it contains a key that changes on every start.
- The speech engine uses a random local port and exits when the app does.
- Fast voices download from a fixed version and are checked before use.
- Windows bundles ffmpeg 9.1.

**Fixed**

- Starting a second book while one was generating failed with "speech engine is busy".
- A startup cleanup could delete uploaded book files.
- Some books with nested headings crashed the app; some RTF files froze it.
- Other local programs could read files and use the app's API. See `SECURITY.md`.

**Known issues**

- The installers are unsigned, so Windows and macOS warn before running them.
- Updates are not signature-checked yet, only hash-checked against the GitHub release.
- The macOS build is untested for this release and still bundles ffmpeg 4.1.5.
- Japanese and Chinese voices are hidden: their language packages are not included.
- The voice preview always reads an English sentence, also for other languages.
- Your library stays in the roaming app-data folder.
