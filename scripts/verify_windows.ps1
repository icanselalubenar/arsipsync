# Skrip verifikasi & build release client ArsipSync di Windows 10/11 (PowerShell).
$ErrorActionPreference = "Stop"

Write-Host "=== 1. Pemeriksaan format (cargo fmt) ==="
cargo fmt --all -- --check

Write-Host "=== 2. Pemeriksaan lint (cargo clippy -D warnings) ==="
cargo clippy --workspace --all-targets -- -D warnings

Write-Host "=== 3. Menjalankan seluruh test workspace ==="
cargo test --workspace

Write-Host "=== 4. Build release client & cfapi-spike ==="
cargo build --release -p arsipsync-client -p arsipsync-cfapi-layer

$exe = Get-Item "target\release\arsipsync-client.exe"
$sizeMb = [math]::Round($exe.Length / 1MB, 2)
Write-Host "Ukuran arsipsync-client.exe: $sizeMb MB (target installer <= 15 MB)"
Write-Host "SELESAI: Siap diuji dengan cfapi-spike atau dikemas lewat installer\arsipsync.iss!"
