#!/bin/bash
# Builds dist/OpenAudioBooks-<version>-mac.dmg from the Rust/Tauri app in
# src-tauri: a self-contained arm64 OpenAudioBooks.app with bundled Python,
# PDFium and ffmpeg plus an Applications link. Must run on macOS with the Rust
# toolchain and Node (for the pdf.js browser modules); the release workflow
# invokes it.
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
PDFIUM_URL="https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/8206/pdfium-mac-arm64.tgz"
PDFIUM_SHA256="ff8b91a67548f723170700a4b6ca68d4facf40c12996b503f33b7a8b440fbc45"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$ROOT/dist" "$VENDOR"

echo "Building the Rust app (release)…"
CARGO_TARGET="$ROOT/src-tauri/target/release"
if [ "$(uname -m)" = "arm64" ]; then
  cargo build --release --locked --manifest-path "$ROOT/src-tauri/Cargo.toml"
else
  echo "  cross-compiling for aarch64-apple-darwin…"
  rustup target add aarch64-apple-darwin
  cargo build --release --locked --target aarch64-apple-darwin --manifest-path "$ROOT/src-tauri/Cargo.toml"
  CARGO_TARGET="$ROOT/src-tauri/target/aarch64-apple-darwin/release"
fi
BINARY="$CARGO_TARGET/OpenAudioBooks"
[ -f "$BINARY" ] || { echo "OpenAudioBooks binary was not found at $BINARY." >&2; exit 1; }

if [ ! -f "$ROOT/node_modules/pdfjs-dist/build/pdf.mjs" ]; then
  echo "Installing the pdf.js browser modules…"
  npm ci --no-audit --no-fund
fi

echo "Bundling PDFium…"
PDFIUM_CACHE="$VENDOR/libpdfium-macos-arm64.dylib"
if [ ! -f "$PDFIUM_CACHE" ]; then
  curl -fL --retry 3 --connect-timeout 20 -o "$TMP/pdfium.tgz" "$PDFIUM_URL"
  echo "$PDFIUM_SHA256  $TMP/pdfium.tgz" | shasum -a 256 -c -
  tar -xzf "$TMP/pdfium.tgz" -C "$TMP"
  cp "$TMP/lib/libpdfium.dylib" "$PDFIUM_CACHE"
fi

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

echo "Bundling Python ${PY_VERSION}…"
PY_CACHE="$VENDOR/cpython-$PY_VERSION-macos-arm64.tar.gz"
if [ ! -f "$PY_CACHE" ]; then
  curl -fL --retry 3 --connect-timeout 20 -o "$PY_CACHE.part" "$PY_URL"
  mv "$PY_CACHE.part" "$PY_CACHE"
fi
echo "$PY_SHA256  $PY_CACHE" | shasum -a 256 -c -

echo "Assembling the app bundle…"
rm -rf "$STAGE"
mkdir -p "$APP/Contents/MacOS" "$APP_RES/runtime" "$RES/pdfium"
cp "$BINARY" "$APP/Contents/MacOS/OpenAudioBooks"

rsync -a \
  --exclude '/.git' \
  --exclude '/.gitattributes' \
  --exclude '/.gitignore' \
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
  --exclude '/install-mac.command' \
  --exclude '/start.command' \
  --exclude '/start.cmd' \
  --exclude '/server.js' \
  --exclude '/src' \
  --exclude '/electron' \
  --exclude '/src-tauri' \
  --exclude '/node_modules' \
  --exclude '/package.json' \
  --exclude '/package-lock.json' \
  --exclude '/public/vendor' \
  ./ "$APP_RES/"

mkdir -p "$APP_RES/public/vendor"
cp "$ROOT/node_modules/pdfjs-dist/build/pdf.mjs" "$APP_RES/public/vendor/pdf.mjs"
cp "$ROOT/node_modules/pdfjs-dist/build/pdf.worker.mjs" "$APP_RES/public/vendor/pdf.worker.mjs"
cp "$FFMPEG_CACHE" "$APP_RES/runtime/ffmpeg"
chmod +x "$APP_RES/runtime/ffmpeg"
cp "$PY_CACHE" "$APP_RES/runtime/python.tar.gz"
printf '%s\n' "$PY_VERSION" > "$APP_RES/runtime/python-version"
cp "$ROOT/installer/mac/setup-mac.sh" "$APP_RES/runtime/setup-mac.sh"
chmod +x "$APP_RES/runtime/setup-mac.sh"
cp "$PDFIUM_CACHE" "$RES/pdfium/libpdfium.dylib"

echo "Drawing the icon…"
python3 "$ROOT/installer/make_icon.py"
cp "$ROOT/installer/app.icns" "$RES/OpenAudioBooks.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>OpenAudioBooks</string>
  <key>CFBundleDisplayName</key><string>OpenAudioBooks</string>
  <key>CFBundleIdentifier</key><string>com.yzhao.openaudiobooks</string>
  <key>CFBundleExecutable</key><string>OpenAudioBooks</string>
  <key>CFBundleIconFile</key><string>OpenAudioBooks</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.books</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsLocalNetworking</key><true/>
  </dict>
</dict>
</plist>
PLIST

# Ad-hoc signing: arm64 code must carry at least a valid signature when the
# builds are not notarized.
echo "Signing (ad-hoc)…"
xattr -cr "$APP"
codesign --force --sign - "$RES/pdfium/libpdfium.dylib"
codesign --force --sign - "$APP_RES/runtime/ffmpeg"
codesign --force --deep --sign - "$APP"

echo "Building the disk image…"
ln -s /Applications "$STAGE/Applications"
DMG="$ROOT/dist/$NAME.dmg"
rm -f "$DMG"
hdiutil create -volname "OpenAudioBooks $VERSION" -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null
rm -rf "$STAGE"

echo ""
echo "Installer ready: $DMG"
