#!/bin/bash
# Starts OpenAudioBooks on macOS. Double-click in Finder, or run from Terminal.
cd "$(dirname "$0")" || exit 1

if [ -d runtime/bin ]; then
  export PATH="$PWD/runtime/bin:$PATH"
fi
if [ -x runtime/ffmpeg ]; then
  export FFMPEG_PATH="$PWD/runtime/ffmpeg"
elif command -v ffmpeg >/dev/null 2>&1; then
  export FFMPEG_PATH="$(command -v ffmpeg)"
fi

if ! command -v node >/dev/null 2>&1; then
  echo "Node.js is not installed. Run install-mac.command first (or brew install node)."
  read -r -n 1 -p "Press any key to close."
  exit 1
fi
if [ ! -d node_modules/express ]; then
  echo "Dependencies are missing. Run install-mac.command first."
  read -r -n 1 -p "Press any key to close."
  exit 1
fi
if [ ! -x .venv/bin/python ]; then
  echo "The speech engine is not installed. Run install-mac.command first."
  read -r -n 1 -p "Press any key to close."
  exit 1
fi

( sleep 2; open "http://127.0.0.1:4173" ) &
exec node server.js
