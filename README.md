# Audiobook Reader

Upload a book, get a full audiobook back. Text is extracted locally, read by
[Kokoro-82M](https://huggingface.co/hexgrad/Kokoro-82M) on your own computer,
and returned as one continuous full-book MP3 plus a ZIP of chapter files. The
manuscript is one continuous document; click any word to play from that point.
Nothing is uploaded to a service and there is no API key or quota.

On Windows and macOS it runs as a desktop program built with Rust and Tauri:
the setup installs **OpenAudioBooks** with its own window, custom title bar
(minimise, maximise, close), taskbar/Dock icon and Start-menu shortcut — no
browser and no address to remember. Running from source starts a local server
you open at <http://127.0.0.1:4173>.

The interface is built on the YZ Design System's **Programs · Desktop** tokens
and components (copied into `public/assets/css`).

## Requirements

- To build: Rust (stable, via rustup) and Node 20+ (npm, for the pdf.js browser modules)
- To run from source: Python 3.11 on Windows (the installer bundles 3.11.9); on Apple Silicon macOS 14+, Python 3.11 or 3.12; and ffmpeg on `PATH`

The Windows and macOS installers bundle the Rust runtime, PDFium, Python and
ffmpeg, so nothing else is needed to use the app.

Kokoro runs on CPU. The first synthesis downloads the 82M model (about 330 MB)
and the chosen voice. English books also use a Wav2Vec2 forced aligner (about
360 MB) to place every word precisely; both models are cached after first use.
The optional Piper voices are small ONNX models run through `onnxruntime`.
They are not bundled: selecting **Piper High** or **Piper Medium** offers a
one-click download (about 225–250 MB) the first time, and only downloaded
voices appear in the picker. On Windows, install `onnxruntime-directml` to let
Piper use an AMD/Intel/NVIDIA GPU automatically, with a CPU fallback:

```powershell
.\.venv\Scripts\python -m pip install --require-hashes --no-deps -r requirements-tts-directml.txt
```

## Setup

### Windows installer

Download `OpenAudioBooks-<version>-setup.exe` from the
[releases page](https://github.com/YZhao196/OpenAudioBooks/releases) and run
it. Nothing needs to be installed first: the setup ships its own copies of
the Rust/Tauri app, PDFium, ffmpeg and a private Python runtime, and installs
Python into the app folder rather than system-wide.

Setup adds the app to `%LOCALAPPDATA%\Programs\OpenAudioBooks`, then installs
the speech packages (~1 GB). The Piper voices are downloaded from the app the
first time you select a fast model, and the Kokoro and aligner models (~700 MB)
are only pre-downloaded if you tick that option, so a default install downloads
nothing beyond the packages. It creates Start-menu and optional desktop
shortcuts, verifies that every component imports, and keeps your `data` folder
when you upgrade. Uninstalling asks whether to delete your books.

To build the installer yourself, run
`powershell -ExecutionPolicy Bypass -File installer\build.ps1` with
[Inno Setup](https://jrsoftware.org/isdl.php) on `PATH` (or `npm run build:win`).
The script compiles the Rust app in `src-tauri` with Cargo, vendors PDFium,
ffmpeg and the private Python package into `installer\vendor` (git-ignored),
and writes `dist\OpenAudioBooks-<version>-setup.exe`.

The installer is unsigned unless a CA-issued code-signing certificate is
supplied: set `OPENAUDIOBOOKS_SIGN_PFX` and
`OPENAUDIOBOOKS_SIGN_PFX_PASSWORD` (or pass `-Pfx` and `-PfxPassword`) with
`osslsigncode` on `PATH`. A certificate that does not validate as trusted fails
the build; a self-signed one makes Windows and browser warnings worse, not
better. Because the project is GPL-3.0 open source, it can apply for free code
signing through the SignPath Foundation.

### macOS (Apple Silicon, macOS 14+)

Download `OpenAudioBooks-<version>-mac.dmg` from the releases page, open it,
and drag `OpenAudioBooks` into Applications. Nothing else needs to be
installed first: the app contains its own Rust/Tauri runtime, PDFium, Python
and ffmpeg.

The first launch unpacks that Python and installs the speech packages
(~1.3 GB), showing progress in a setup window. Fast voices download from the
app when you first pick one. Books and generated audio live in
`~/Library/Application Support/OpenAudioBooks` and survive app updates.

The build is not notarized: macOS blocks the first launch, so right-click the
app and choose **Open** (or allow it under System Settings → Privacy &
Security). The pinned torch/torchaudio/onnxruntime releases publish macOS 14+
arm64 wheels, so the app is Apple Silicon only. Kokoro uses the Metal (MPS)
GPU when available; Piper voices run on the CPU (there is no DirectML on
macOS).

`installer/build-mac.sh` builds the DMG on a Mac (or run `npm run build:mac`),
and `.github/workflows/release.yml` builds and attaches it automatically when
a release is published. It builds the Rust app with Cargo and caches PDFium,
ffmpeg and the pinned python-build-standalone archive in `installer/vendor`
(git-ignored).

### From source

```powershell
npm install
python -m venv .venv
.\.venv\Scripts\python -m pip install --upgrade pip
.\.venv\Scripts\python -m pip install --require-hashes -r requirements-tts.txt
.\.venv\Scripts\python -m pip install --require-hashes --no-deps -r requirements-tts-directml.txt
.\.venv\Scripts\python tts_service.py --download-voice en_GB-cori-high en_GB-northern_english_male-medium en_GB-alba-medium en_GB-alan-medium en_US-ryan-high en_US-lessac-medium
cargo run --manifest-path src-tauri/Cargo.toml -- --server-only
```

In server-only mode, open the address it prints (`http://127.0.0.1:4173/?key=…`).
The key changes on every start and stops other programs on the machine from using
the app's API.

The desktop app is the Rust/Tauri binary (`cargo run --manifest-path
src-tauri/Cargo.toml`). The backend (HTTP API, extraction, job pipeline,
updater and window shell) is Rust in `src-tauri`; only `tts_service.py` remains
Python. PDF text extraction uses PDFium (`src-tauri/resources/pdfium/pdfium.dll`
on Windows, or `OPEN_AUDIOBOOKS_PDFIUM`).

`requirements-tts.txt` is a hash lock for Windows x64 and CPython 3.11.
`install.ps1` performs the same dependency steps in one go, which is useful
after pulling a new version. On macOS the equivalent steps use
`python3 -m venv .venv`, `.venv/bin/python -m pip install -r requirements-tts-mac.txt`
(that file is pinned but hash-free because wheel hashes are platform-specific).
`./install-mac.command` still installs a source checkout with Homebrew; the
DMG is the self-contained alternative.

Open <http://127.0.0.1:4173>. The app starts `tts_service.py` with the project
venv automatically. The engine panel shows **Loading model** while it warms up,
then **Ready**. `cargo test --manifest-path src-tauri/Cargo.toml` runs the Rust
unit tests; `OpenAudioBooks.exe --extract <file>` prints the extracted chapter
list for diagnosing a book.

The `espeakng-loader` package installed with Kokoro bundles espeak-ng. The
`mobi` package is only needed for Kindle formats. DRM-protected Kindle files
cannot be read — use a DRM-free copy.

Upload `samples/the-lantern-at-low-tide.txt` to try the flow.

## What it does

- **Books:** EPUB, AZW3/AZW/MOBI/PRC/PDB (Kindle, DRM-free only), PDF, DOCX,
  ODT, RTF, HTML/XHTML, FB2, TXT and Markdown. Files up to 120 MB and books up
  to 20M characters, so a full study Bible fits.
- **Content detection:** a local layout/content pass removes repeated PDF
  running headers, footers and page numbers, and flags front/back matter
  (copyright, contents, index, colophon, imprint). Flagged chapters are shown
  but left unselected by default; select them yourself if you want them read.
- **Smart PDF chapters:** when a PDF has an embedded outline/bookmarks, the
  book is split exactly at those entries and titled by the outline path, such
  as `Part One · Chapter 1` starting on page 51. PDFs without an outline fall
  back to detected headings; Bible PDFs are recognised from running headers
  and reference text.
- **Page previews:** click any PDF chapter row to expand the source pages as
  images, rendered locally with PDF.js. Click a page thumbnail to open it
  enlarged, then use the left/right arrows or arrow keys to move through the
  PDF. Rendered pages are cached and the next/previous pages are preloaded, so
  paging does not flash. Close with the button, the backdrop or Escape.
- **Voices:** a **Model** picker at generation chooses between three groups,
  each labelled with what it is good for: **Kokoro-82M** (best expression,
  about three times slower), **Piper High** (fast and clear) and **Piper
  Medium** (fastest, flattest). The language and voice lists then narrow to
  that model. Kokoro offers all 54 voices with quality grades; the fast groups
  use Piper ONNX voices, which run roughly ten times faster on CPU and use
  DirectML automatically when available. Cori (British) and Ryan (American)
  are the 22 kHz **High** models; Northern, Alba, Alan and Lessac are the
  smaller medium models. Fast voices are downloaded on demand: choosing a fast
  model with nothing installed offers a one-click download instead of
  bundling all six in the installer. Keep speeds near 1.0–1.2× for the most
  natural pacing. **Preview** speaks a short sample in the selected voice;
  samples are preloaded, and the last model and voice are restored on the next
  visit.
- **Settings suite:** engine status/restart/logs, processing chunk size and
  alignment, job retention, reading theme/font/width/auto-scroll/resume,
  storage usage and cleanup, and build/about details. The Library also has
  search and sorting.
- **Multiple jobs:** start another book while one is processing. Jobs are
  accepted immediately and queue through the engine; the Library shows every
  processing book with its current chapter/part and a live progress count.
- **Manuscript:** one continuous document containing only the chapters
  selected in the chapter list. For very large books the first ~200k
  characters render immediately and a **Load more** button appends the rest.
  After generation, click any word to play from that point; the highlight
  follows every word while audio plays. The text uses the full width of its
  panel.
- **Word timing:** Kokoro's predicted durations give a word-level base, then an
  English forced-aligner aligns the actual waveform. Jumps are whole-word only;
  letter selection is disabled while words are jumpable, and seeks wait for the
  audio metadata so the first click after opening a job lands correctly.
- **Time specifications:** the estimate shows the expected reading time and a
  CPU processing estimate. While generating, the job shows processing elapsed,
  ETA and total reading time; finished jobs show the actual processing time
  alongside the audiobook length.
- **Output:** `audiobook.mp3` is encoded once from the continuous PCM stream
  (24 kHz mono, 96 kbps) so chapter boundaries carry no per-file encoder
  offsets. `audiobook.zip` contains per-chapter MP3s and a `chapters.txt`
  manifest.
- **Storage:** generated files and job records live in `data/jobs/<id>/`. Book
  text and word timelines are stored with each job, so the library still works
  after the source file is gone. Uploaded PDFs stay in `data/books/` for page
  previews and persist across restarts until you press **Clear temporary
  audio**, which also removes leftover upload copies (UUID-named PDFs whose
  upload is no longer open). Voice samples are cached in `data/previews/`.

## Engine

`tts_service.py` is a persistent HTTP service. It loads one `KPipeline` per
language lazily, splits at paragraph boundaries, synthesizes at 24 kHz, writes
a WAV per request, and returns Kokoro word timestamps. For English (`lang_code`
`a`/`b`) it also force-aligns the audio with `WAV2VEC2_ASR_BASE_960H` and
returns corrected word times. Other languages use Kokoro's predicted timings.

Environment variables:

| Variable | Default | Purpose |
|---|---|---|
| `KOKORO_URL` | `http://127.0.0.1:8765` | Engine address |
| `KOKORO_PYTHON` | `.venv` Python, else `python` | Interpreter to launch |
| `KOKORO_AUTOSTART` | `1` | `0` to manage the service yourself |
| `TTS_CHUNK_CHARS` | `2000` | Characters per synthesis part |
| `PORT` / `HOST` | `4173` / `127.0.0.1` | Local app |
| `FFMPEG_PATH` | `ffmpeg` | ffmpeg binary |

Kokoro's Japanese and Mandarin voices need their G2P extras:
`.\.venv\Scripts\pip install "misaki[ja]"` or `"misaki[zh]"`. Other languages
use espeak fallbacks bundled with `misaki`.

A 1,120-page PDF Bible has been tested end to end: 4.3M characters, 242
page-group chapters, about 7 seconds to extract. The source's typesetting can
leave a few syllable spaces or broken proper names in the text; the content
pass and PDF layout reconstruction handle the bulk of it.

## Network use and privacy

Book text never leaves your computer. The app contacts the internet only to
check GitHub for a new release (`api.github.com`, on start and every six
hours; turn it off under Settings → **Check for updates**), to download the installer when you
choose **Update now**, and to download speech models and voices from Hugging
Face and the Piper voice host when you first need them. The Hugging Face
client's usage telemetry is disabled.

## Updates

On start, and every six hours, the app asks GitHub for the latest release of
`YZhao196/OpenAudioBooks` (cached for an hour, no account needed). If the tag
is newer than the installed version, a notice appears in the bottom-left
corner. **Update now** downloads the matching installer for the current
platform, verifies its published SHA-256 checksum, installs it silently and
relaunches the app — no further prompts or steps. **View release** opens the
release page, and **Dismiss** remembers that version. Set `UPDATE_REPO` to
point the check at a fork. Offline or rate-limited requests are ignored
silently. On macOS the build is not notarized; the updater still swaps the app
bundle in place, but Gatekeeper may require re-approval.

## Licence

OpenAudioBooks is free software under the **GNU General Public License v3.0 or
later** (see `LICENSE`), because it distributes GPL components: piper-tts,
phonemizer, espeak-ng and a GPL ffmpeg build. Component licenses, sources and
the Piper voice model terms are listed in `THIRD-PARTY-NOTICES.md`.

Kokoro-82M and its voice packs are Apache-2.0. Respect the copyright of the
books you convert.
