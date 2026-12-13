#!/bin/bash
# Installs OpenAudioBooks on macOS. Double-click in Finder.
set -u
cd "$(dirname "$0")" || exit 1

echo "OpenAudioBooks — macOS setup"
echo "Folder: $PWD"
echo

missing=()

if command -v brew >/dev/null 2>&1; then
  BREW="$(command -v brew)"
else
  BREW=""
fi

have_node=0
command -v node >/dev/null 2>&1 && have_node=1
[ "$have_node" -eq 0 ] && missing+=("node")

have_ffmpeg=0
command -v ffmpeg >/dev/null 2>&1 && have_ffmpeg=1
[ "$have_ffmpeg" -eq 0 ] && missing+=("ffmpeg")

PYTHON=""
for candidate in python3.12 python3.11 python3.10 python3; do
  if command -v "$candidate" >/dev/null 2>&1; then
    version="$("$candidate" -c 'import sys; print("%d.%d" % sys.version_info[:2])' 2>/dev/null)"
    case "$version" in
      3.10|3.11|3.12) PYTHON="$candidate"; break ;;
    esac
  fi
done
[ -z "$PYTHON" ] && missing+=("python@3.11")

if [ ${#missing[@]} -gt 0 ]; then
  echo "Missing: ${missing[*]}"
  if [ -n "$BREW" ]; then
    read -r -p "Install the missing pieces with Homebrew now? [y/N] " answer
    case "$answer" in
      [yY]*)
        brew install node ffmpeg python@3.11 || { echo "Homebrew install failed."; exit 1; }
        PATH="$("$BREW" --prefix)/bin:$PATH"
        command -v python3.11 >/dev/null 2>&1 && PYTHON="python3.11"
        ;;
      *)
        echo "Install them with: brew install node ffmpeg python@3.11"
        exit 1
        ;;
    esac
  else
    echo "Install Homebrew from https://brew.sh, or install Node, ffmpeg and Python 3.10–3.12 yourself."
    exit 1
  fi
fi

if [ -z "$PYTHON" ]; then
  echo "Python 3.10–3.12 is required."
  exit 1
fi

echo
echo "== Installing Node packages"
npm install --omit=dev --no-audit --no-fund || { echo "npm install failed."; exit 1; }

echo
echo "== Creating the Python environment (this downloads about 1 GB)"
if [ ! -x .venv/bin/python ]; then
  "$PYTHON" -m venv .venv || { echo "Could not create .venv"; exit 1; }
fi
.venv/bin/python -m pip install --upgrade pip --quiet

REQUIREMENTS="$PWD/requirements-tts-mac.txt"
if [ ! -f "$REQUIREMENTS" ]; then
  echo "The pinned requirements file is missing ($REQUIREMENTS)."
  exit 1
fi

# The pinned torch/torchaudio/onnxruntime releases publish macOS 14+ arm64
# wheels only. Warn early on configurations they cannot satisfy.
if [ "$(uname -m)" != "arm64" ] || [ "$("$PYTHON" -c 'import sys; print("%d.%d" % sys.version_info[:2])')" = "3.10" ]; then
  echo "Warning: the pinned speech wheels require Apple Silicon and Python 3.11+ (macOS 14+)."
  echo "If installation fails, use python@3.11 on an Apple Silicon Mac."
fi

.venv/bin/python -m pip install --retries 5 --timeout 60 -r "$REQUIREMENTS" \
  || { echo "Installing the speech packages failed."; exit 1; }

echo
echo "== Downloading the Piper voices (about 300 MB)"
mkdir -p data/piper
.venv/bin/python -m piper.download_voices \
  en_GB-cori-high en_GB-northern_english_male-medium en_GB-alba-medium \
  en_GB-alan-medium en_US-ryan-high en_US-lessac-medium \
  --data-dir data/piper \
  || echo "Voice download failed; the app will retry when you pick a voice."

echo
echo "== Creating the app shortcut"
chmod +x start.command
APP="$HOME/Applications/OpenAudioBooks.app"
mkdir -p "$APP/Contents/MacOS"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>OpenAudioBooks</string>
  <key>CFBundleIdentifier</key><string>com.yzhao.openaudiobooks</string>
  <key>CFBundleVersion</key><string>1.0</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleExecutable</key><string>OpenAudioBooks</string>
</dict>
</plist>
PLIST
APP_DIR="$PWD"
cat > "$APP/Contents/MacOS/OpenAudioBooks" <<LAUNCHER
#!/bin/bash
cd "$APP_DIR" || exit 1
exec ./start.command
LAUNCHER
chmod +x "$APP/Contents/MacOS/OpenAudioBooks"

echo
echo "Done. Open OpenAudioBooks from ~/Applications, or double-click start.command."
echo "The first run downloads the Kokoro model (about 330 MB)."
