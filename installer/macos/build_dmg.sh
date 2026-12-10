#!/usr/bin/env bash
# Skrip satu perintah untuk membangun ArsipSync.app (Universal: Intel x86_64 + Apple Silicon arm64)
# dan mengemasnya menjadi ArsipSync-1.0.0-macOS-universal.dmg.
# Mendukung MacBook Intel (seperti MacBook Pro 2019) maupun Apple Silicon (M1/M2/M3/M4).

set -euo pipefail

APP_NAME="ArsipSync"
VERSION="1.0.0"
ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
DIST_DIR="${ROOT_DIR}/dist"
STAGING_DIR="${DIST_DIR}/dmg-staging"
APP_BUNDLE="${STAGING_DIR}/${APP_NAME}.app"
DMG_OUT="${DIST_DIR}/${APP_NAME}-${VERSION}-macOS-universal.dmg"

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"

cd "${ROOT_DIR}"

echo "=== 1. Build release arsipsync-client untuk macOS Intel (x86_64) & Apple Silicon (arm64) ==="
cargo build --release -p arsipsync-client --target x86_64-apple-darwin
cargo build --release -p arsipsync-client --target aarch64-apple-darwin

echo "=== 2. Menyusun bundle Universal ${APP_NAME}.app ==="
rm -rf "${STAGING_DIR}" "${DMG_OUT}"
mkdir -p "${APP_BUNDLE}/Contents/MacOS" "${APP_BUNDLE}/Contents/Resources"

lipo -create \
  "${ROOT_DIR}/target/x86_64-apple-darwin/release/arsipsync-client" \
  "${ROOT_DIR}/target/aarch64-apple-darwin/release/arsipsync-client" \
  -output "${APP_BUNDLE}/Contents/MacOS/arsipsync-client"

chmod +x "${APP_BUNDLE}/Contents/MacOS/arsipsync-client"
lipo -info "${APP_BUNDLE}/Contents/MacOS/arsipsync-client"
cp "${ROOT_DIR}/installer/macos/Info.plist" "${APP_BUNDLE}/Contents/Info.plist"

# Buat AppIcon.icns resolusi lengkap dari AppIcon.png memakai utilitas bawaan macOS (sips + iconutil)
ICONSET_DIR="${STAGING_DIR}/AppIcon.iconset"
mkdir -p "${ICONSET_DIR}"
for sz in 16 32 128 256 512; do
  sips -z "${sz}" "${sz}" "${ROOT_DIR}/installer/macos/AppIcon.png" --out "${ICONSET_DIR}/icon_${sz}x${sz}.png" >/dev/null
  sz2=$((sz * 2))
  sips -z "${sz2}" "${sz2}" "${ROOT_DIR}/installer/macos/AppIcon.png" --out "${ICONSET_DIR}/icon_${sz}x${sz}@2x.png" >/dev/null
done
iconutil -c icns "${ICONSET_DIR}" -o "${APP_BUNDLE}/Contents/Resources/AppIcon.icns"
rm -rf "${ICONSET_DIR}"

# Ad-hoc code sign agar macOS mengizinkan eksekusi lokal dengan lancar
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
echo "SELESAI! File DMG Universal (Intel + Apple Silicon) siap dipasang: ${DMG_OUT}"
echo "Cara pasang:"
echo "  1. Klik dua kali ${DMG_OUT} lalu tarik ArsipSync.app ke folder Applications."
echo "  2. Login pertama di Terminal:"
echo "     /Applications/ArsipSync.app/Contents/MacOS/arsipsync-client login --server https://arsip.domainasosiasi.org --username <user>"
echo "  3. Buka ArsipSync dari Applications (ikon muncul di Menu Bar kanan atas)."
