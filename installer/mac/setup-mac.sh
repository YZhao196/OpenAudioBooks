#!/bin/bash
# First-run setup for the packaged macOS app. Runs from inside
# OpenAudioBooks.app and only writes to the app's Application Support folder.
#
# Args: app resources dir, runtime dir, bundled python tarball, setup stamp,
# bundled python version.
set -euo pipefail

APP="${1:?app resources directory}"
RUNTIME="${2:?runtime directory}"
TARBALL="${3:?python tarball}"
STAMP="${4:-}"
PY_VERSION="${5:-}"

mkdir -p "$RUNTIME"

PYDIR="$RUNTIME/python"
VENV="$RUNTIME/venv"
PY_MARKER="$RUNTIME/python-version"
if [ ! -x "$PYDIR/bin/python3" ] ||
   { [ -n "$PY_VERSION" ] && [ "$(cat "$PY_MARKER" 2>/dev/null)" != "$PY_VERSION" ]; }; then
  echo "Unpacking the bundled Python runtime…"
  # A new bundled Python needs a fresh venv, which is tied to its prefix.
  rm -rf "$PYDIR" "$VENV" "$PY_MARKER" "$RUNTIME/.python-extract"
  mkdir -p "$RUNTIME/.python-extract"
  tar -xzf "$TARBALL" -C "$RUNTIME/.python-extract"
  mv "$RUNTIME/.python-extract/python" "$PYDIR"
  rm -rf "$RUNTIME/.python-extract"
  printf '%s\n' "$PY_VERSION" > "$PY_MARKER"
fi

if [ ! -x "$VENV/bin/python" ]; then
  echo "Creating the Python environment…"
  "$PYDIR/bin/python3" -m venv "$VENV"
fi

echo "Upgrading pip…"
"$VENV/bin/python" -m pip install --upgrade pip --quiet \
  --disable-pip-version-check --no-warn-script-location

echo "Installing the speech packages (about 1 GB)…"
"$VENV/bin/python" -m pip install \
  --retries 5 --timeout 60 --progress-bar off \
  --disable-pip-version-check --no-warn-script-location \
  --require-hashes --no-deps -r "$APP/requirements-tts-mac.txt"

echo "Checking the speech engine…"
"$VENV/bin/python" - <<'PY'
import kokoro
import soundfile
import torch

print(f"torch {torch.__version__} on {torch.device('mps' if torch.backends.mps.is_available() else 'cpu')}")
print("kokoro ready")
PY

printf '%s\n' "$STAMP" > "$RUNTIME/setup-stamp"
echo "Setup complete."
