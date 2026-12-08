#!/usr/bin/env bash
# Skrip satu perintah untuk membangun ArsipSync.app dan mengemasnya menjadi ArsipSync-1.0.0-macOS.dmg
# Jalankan di macOS 15 (Apple Silicon maupun Intel) — hanya butuh Rust dan utilitas bawaan macOS (hdiutil).

set -euo pipefail

APP_NAME="ArsipSync"
VERSION="1.0.0"
ARCH="$(uname -m)"
ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
DIST_DIR="${ROOT_DIR}/dist"
STAGING_DIR="${DIST_DIR}/dmg-staging"
APP_BUNDLE="${STAGING_DIR}/${APP_NAME}.app"
DMG_OUT="${DIST_DIR}/${APP_NAME}-${VERSION}-macOS-${ARCH}.dmg"

cd "${ROOT_DIR}"

echo "=== 1. Build release arsipsync-client untuk macOS (${ARCH}) ==="
cargo build --release -p arsipsync-client

echo "=== 2. Menyusun bundle ${APP_NAME}.app ==="
rm -rf "${STAGING_DIR}" "${DMG_OUT}"
mkdir -p "${APP_BUNDLE}/Contents/MacOS" "${APP_BUNDLE}/Contents/Resources"

cp "${ROOT_DIR}/target/release/arsipsync-client" "${APP_BUNDLE}/Contents/MacOS/arsipsync-client"
chmod +x "${APP_BUNDLE}/Contents/MacOS/arsipsync-client"
cp "${ROOT_DIR}/installer/macos/Info.plist" "${APP_BUNDLE}/Contents/Info.plist"

# Ad-hoc code sign agar macOS 15 mengizinkan eksekusi lokal dengan lancar
codesign --force --deep --sign - "${APP_BUNDLE}"

# Buat shortcut folder /Applications di dalam DMG (drag-and-drop installer standar macOS)
ln -s /Applications "${STAGING_DIR}/Applications"

echo "=== 3. Membuat file installer ${DMG_OUT} ==="
hdiutil create \
  -volname "${APP_NAME} ${VERSION}" \
  -srcfolder "${STAGING_DIR}" \
  -ov \
  -format UDZO \
  "${DMG_OUT}"

rm -rf "${STAGING_DIR}"
echo ""
echo "SELESAI! File DMG siap dipasang: ${DMG_OUT}"
echo "Cara pasang:"
echo "  1. Klik dua kali ${DMG_OUT} lalu tarik ArsipSync.app ke folder Applications."
echo "  2. Login pertama di Terminal:"
echo "     /Applications/ArsipSync.app/Contents/MacOS/arsipsync-client login --server https://arsip.domainasosiasi.org --username <user>"
echo "  3. Buka ArsipSync dari Applications (ikon muncul di Menu Bar kanan atas)."
