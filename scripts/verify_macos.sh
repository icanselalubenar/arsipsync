#!/usr/bin/env bash
# Skrip verifikasi & build release ArsipSync untuk macOS 15 (Sequoia — Apple Silicon / Intel).
set -euo pipefail

echo "=== 1. Pemeriksaan format (cargo fmt) ==="
cargo fmt --all -- --check

echo "=== 2. Pemeriksaan lint (cargo clippy -D warnings) ==="
cargo clippy --workspace --all-targets -- -D warnings

echo "=== 3. Menjalankan seluruh unit test & test integrasi server ==="
cargo test --workspace

echo "=== 4. Build release client macOS (arsipsync-client) ==="
cargo build --release -p arsipsync-client

BIN_PATH="target/release/arsipsync-client"
SIZE_MB="$(du -m "${BIN_PATH}" | cut -f1)"
echo "Binary selesai: ${BIN_PATH} (~${SIZE_MB} MB)"
echo ""
echo "Langkah menjalankan di macOS 15:"
echo "  1. Login pertama: ./${BIN_PATH} login --server https://arsip.domainasosiasi.org --username <user>"
echo "  2. Jalankan sync + Menu Bar: ./${BIN_PATH} run"
echo "  Folder sinkronisasi default: ~/ArsipSync (tampil di Finder)"
