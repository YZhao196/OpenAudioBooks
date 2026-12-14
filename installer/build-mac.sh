#!/bin/bash
# Builds dist/OpenAudioBooks-<version>-mac.dmg: a self-contained arm64
# OpenAudioBooks.app (Electron, Python and ffmpeg) plus an Applications link.
# Must run on macOS with Node and npm; the release workflow invokes it.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$PWD"

if [ "$(uname -s)" != "Darwin" ]; then
  echo "installer/build-mac.sh must run on macOS." >&2
  exit 1
fi

VERSION="$(node -p "require('./package.json').version")"
NAME="OpenAudioBooks-$VERSION-mac"
STAGE="$ROOT/dist/$NAME"
APP="$STAGE/OpenAudioBooks.app"
RES="$APP/Contents/Resources"
APP_RES="$RES/app"
VENDOR="$ROOT/installer/vendor"

PY_VERSION="3.11.18+20261211"
PY_URL="https://github.com/astral-sh/python-build-standalone/releases/download/20261211/cpython-3.11.18%2B20261211-aarch64-apple-darwin-install_only.tar.gz"
PY_SHA256="48080797d7a1e33414cf6f2304012a527b3f342f4ad386e09db4650deec9f5f2"
FFMPEG_VERSION="4.1.5"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$ROOT/dist" "$VENDOR"

echo "Preparing the Electron runtime…"
ELECTRON_APP="$ROOT/node_modules/electron/dist/Electron.app"
if [ ! -d "$ELECTRON_APP" ]; then
  echo "  downloading the Electron binary…"
  if [ ! -f "$ROOT/node_modules/electron/install.js" ]; then
    echo "Electron is not installed. Run npm install first." >&2
    exit 1
  fi
  node "$ROOT/node_modules/electron/install.js"
fi
[ -d "$ELECTRON_APP" ] || { echo "Electron.app was not found in node_modules/electron/dist." >&2; exit 1; }
if ! lipo -archs "$ELECTRON_APP/Contents/MacOS/Electron" | grep -qw arm64; then
  # The pinned wheels and bundled Python are arm64-only, so an Intel host
  # must still fetch the arm64 Electron build.
  echo "  re-downloading the arm64 Electron binary…"
  rm -rf "$ROOT/node_modules/electron/dist"
  npm_config_arch=arm64 node "$ROOT/node_modules/electron/install.js"
  if ! lipo -archs "$ELECTRON_APP/Contents/MacOS/Electron" | grep -qw arm64; then
    echo "Could not obtain an arm64 Electron build. Reinstall with: npm_config_arch=arm64 npm install" >&2
    exit 1
  fi
fi

rm -rf "$STAGE"
mkdir -p "$STAGE"
ditto "$ELECTRON_APP" "$APP"
mv "$APP/Contents/MacOS/Electron" "$APP/Contents/MacOS/OpenAudioBooks"
rm -f "$RES/default_app.asar"
mkdir -p "$APP_RES/runtime"

echo "Copying the app…"
rsync -a \
  --exclude '/.git' \
  --exclude '/.gitattributes' \
  --exclude '/.github' \
  --exclude '/.venv' \
  --exclude '/data' \
  --exclude '/dist' \
  --exclude '/installer' \
  --exclude '/tests' \
  --exclude '/__pycache__' \
  --exclude '/.claude' \
  --exclude '/.env' \
  --exclude '*.log' \
  --exclude '.DS_Store' \
  --exclude '*.map' \
  --exclude '/install-mac.command' \
  --exclude '/start.command' \
  --exclude '/start.cmd' \
  --exclude '/node_modules/.bin' \
  --exclude '/node_modules/electron' \
  --exclude '/node_modules/@electron' \
  --exclude '/node_modules/@napi-rs' \
  --exclude '/node_modules/pdfjs-dist/web' \
  --exclude '/node_modules/pdfjs-dist/types' \
  --exclude '/node_modules/pdfjs-dist/image_decoders' \
  ./ "$APP_RES/"

echo "Bundling ffmpeg…"
FFMPEG_CACHE="$VENDOR/ffmpeg-macos-arm64"
if [ ! -x "$FFMPEG_CACHE" ]; then
  npm install --prefix "$TMP/ffmpeg" "@ffmpeg-installer/darwin-arm64@$FFMPEG_VERSION" \
    --no-audit --no-fund --silent
  FFMPEG_SRC="$TMP/ffmpeg/node_modules/@ffmpeg-installer/darwin-arm64/ffmpeg"
  [ -f "$FFMPEG_SRC" ] || { echo "ffmpeg was not found in @ffmpeg-installer/darwin-arm64." >&2; exit 1; }
  cp "$FFMPEG_SRC" "$FFMPEG_CACHE"
  chmod +x "$FFMPEG_CACHE"
fi
cp "$FFMPEG_CACHE" "$APP_RES/runtime/ffmpeg"
chmod +x "$APP_RES/runtime/ffmpeg"
codesign --force --sign - "$APP_RES/runtime/ffmpeg"

echo "Bundling Python ${PY_VERSION}..."
PY_CACHE="$VENDOR/cpython-$PY_VERSION-macos-arm64.tar.gz"
if [ ! -f "$PY_CACHE" ]; then
  curl -fL --retry 3 --connect-timeout 20 -o "$PY_CACHE.part" "$PY_URL"
  mv "$PY_CACHE.part" "$PY_CACHE"
fi
echo "$PY_SHA256  $PY_CACHE" | shasum -a 256 -c -
cp "$PY_CACHE" "$APP_RES/runtime/python.tar.gz"
printf '%s\n' "$PY_VERSION" > "$APP_RES/runtime/python-version"
cp "$ROOT/installer/mac/setup-mac.sh" "$APP_RES/runtime/setup-mac.sh"
chmod +x "$APP_RES/runtime/setup-mac.sh"

echo "Drawing the icon…"
python3 "$ROOT/installer/make_icon.py"
cp "$ROOT/installer/app.icns" "$RES/OpenAudioBooks.icns"

echo "Configuring the bundle…"
PLIST="$APP/Contents/Info.plist"
PLISTBUDDY=/usr/libexec/PlistBuddy
plist_str() {
  "$PLISTBUDDY" -c "Set :$1 $2" "$PLIST" >/dev/null 2>&1 ||
    "$PLISTBUDDY" -c "Add :$1 string $2" "$PLIST" >/dev/null
}
plist_str CFBundleName OpenAudioBooks
plist_str CFBundleDisplayName OpenAudioBooks
plist_str CFBundleIdentifier com.yzhao.openaudiobooks
plist_str CFBundleExecutable OpenAudioBooks
plist_str CFBundleIconFile OpenAudioBooks
plist_str CFBundleShortVersionString "$VERSION"
plist_str CFBundleVersion "$VERSION"
plist_str LSMinimumSystemVersion 14.0
plist_str LSApplicationCategoryType public.app-category.books
"$PLISTBUDDY" -c "Delete :ElectronTeamID" "$PLIST" >/dev/null 2>&1 || true
"$PLISTBUDDY" -c "Set :NSHighResolutionCapable true" "$PLIST" >/dev/null 2>&1 ||
  "$PLISTBUDDY" -c "Add :NSHighResolutionCapable bool true" "$PLIST" >/dev/null

# The build is unsigned for distribution, but arm64 code must carry at least
# an ad-hoc signature. Replacing the executable and Info.plist invalidates the
# one Electron ships, so re-sign the whole bundle.
echo "Signing (ad-hoc)…"
xattr -cr "$APP"
codesign --force --deep --sign - "$APP"

echo "Building the disk image…"
ln -s /Applications "$STAGE/Applications"
DMG="$ROOT/dist/$NAME.dmg"
rm -f "$DMG"
hdiutil create -volname "OpenAudioBooks $VERSION" -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null
rm -rf "$STAGE"

echo ""
echo "Installer ready: $DMG"
