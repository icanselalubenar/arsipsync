#!/usr/bin/env bash
# Skrip verifikasi standar kualitas ArsipSync di Linux (PRD Bagian 0).
set -euo pipefail

echo "=== 1. Pemeriksaan format (cargo fmt) ==="
cargo fmt --all -- --check

echo "=== 2. Pemeriksaan lint (cargo clippy -D warnings) ==="
cargo clippy --workspace --all-targets -- -D warnings

echo "=== 3. Menjalankan seluruh unit test & test integrasi server ==="
cargo test --workspace

echo "=== 4. Build release server dan CLI admin ==="
cargo build --release -p arsipsync-server -p arsipsync-admin

echo "SELESAI: Semua pemeriksaan Linux lulus!"
