#!/bin/bash
# Builds dist/OpenAudioBooks-<version>-mac.dmg. Must run on macOS with Node
# and npm available; the GitHub release workflow does this automatically.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$PWD"
VERSION="$(node -p "require('./package.json').version")"
NAME="OpenAudioBooks-$VERSION-mac"
STAGE="$ROOT/dist/$NAME"
APP="$STAGE/OpenAudioBooks"

echo "Building $NAME.dmg"
rm -rf "$STAGE"
mkdir -p "$APP"

# Copy the app without local state or build output. node_modules is included
# so the download runs without an npm step.
rsync -a \
  --exclude '.git' \
  --exclude '.github' \
  --exclude '.venv' \
  --exclude 'data' \
  --exclude 'dist' \
  --exclude 'installer/vendor' \
  --exclude '__pycache__' \
  --exclude 'install.log' \
  ./ "$APP/"

chmod +x "$APP/start.command" "$APP/install-mac.command" "$APP/installer/build-mac.sh"

cat > "$STAGE/README.txt" <<'TEXT'
OpenAudioBooks for macOS

1. Drag OpenAudioBooks to your Applications folder (or anywhere you like).
2. Open the folder and double-click install-mac.command.
   Gatekeeper: if macOS blocks it, right-click it and choose Open.
3. The setup uses Homebrew to install Node, ffmpeg and Python if they are
   missing, then downloads the speech packages (about 1 GB) and voices.
4. Start the app with the OpenAudioBooks shortcut it creates, or with
   start.command.

Books and generated audio stay inside the app folder under data/.
TEXT

ln -s /Applications "$STAGE/Applications" 2>/dev/null || true

hdiutil create -volname "OpenAudioBooks $VERSION" -srcfolder "$STAGE" -ov -format UDZO "$ROOT/dist/$NAME.dmg"
rm -rf "$STAGE"
echo "Ready: dist/$NAME.dmg"
