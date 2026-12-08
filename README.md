# ArsipSync

Penyimpanan arsip cloud internal yang terintegrasi dengan **File Explorer Windows** (Cloud Files API / `cfapi`) serta mendukung **macOS 15 Sequoia** (Folder Sync dua arah 100% Rust + Menu Bar + macOS Keychain + LaunchAgent), dibangun dengan Rust agar sangat ringan dan mudah dipelihara oleh satu staf IT di VPS Ubuntu.

## Struktur Repositori

```text
arsipsync/
├─ crates/
│  ├─ common/          # Tipe protokol (/api/v1), validasi nama Windows, penamaan konflik
│  ├─ server/          # Server HTTPS API (axum + SQLite WAL + blob storage + audit + SSE)
│  ├─ admin-cli/       # CLI admin (arsipsync-admin) untuk kelola user, audit, restore, backup
│  ├─ sync-engine/     # Logika sinkronisasi lintas-platform (diff, antrean, konflik, HTTP/SSE client)
│  ├─ cfapi-layer/     # Pembungkus aman Windows Cloud Files API (#[cfg(windows)]) + spike Fase 0
│  └─ client-app/      # Client Windows (cfapi + tray) & macOS 15 (Folder Sync + Menu Bar)
├─ docs/               # DECISIONS.md, QUESTIONS.md, PROTOCOL.md, OPERATIONS.md, PANDUAN_KARYAWAN.md, QA_CHECKLIST.md
├─ deploy/             # systemd unit, Caddyfile, Nginx, skrip backup & restore
├─ scripts/            # verify_all.sh (Linux), verify_macos.sh (macOS 15), verify_windows.ps1 (Windows)
└─ installer/          # Skrip Inno Setup (Windows 10/11)
```

## Prasyarat Build

- **Server (Ubuntu 22.04/24.04):** Rust stable (`rustup`, `cargo`, `rustfmt`, `clippy`), `build-essential`, `pkg-config`, `sqlite3`.
- **Client macOS 15 (Sequoia — Apple Silicon / Intel):** Rust stable (`rustup`) dan Xcode Command Line Tools (`xcode-select --install`).
- **Client Windows (Windows 10 1809+ / Windows 11 64-bit, NTFS):** Rust stable (`x86_64-pc-windows-msvc`), Visual Studio Build Tools (C++), opsional Inno Setup 6.

## Langkah Build & Menjalankan

### 1. Verifikasi Otomatis

- **Linux VPS:** `./scripts/verify_all.sh`
- **macOS 15:** `./scripts/verify_macos.sh`
- **Windows 10/11:** `.\scripts\verify_windows.ps1`

### 2. Client macOS 15 (Sequoia — Folder Sync + Menu Bar)

```bash
# Build & verifikasi
./scripts/verify_macos.sh

# Login pertama (token tersimpan aman di macOS Keychain & LaunchAgent auto-start dipasang otomatis)
./target/release/arsipsync-client login --server https://arsip.domainasosiasi.org --username budi

# Jalankan sinkronisasi dua arah di ~/ArsipSync + ikon Menu Bar kanan atas
./target/release/arsipsync-client run
```

Fitur di macOS 15:
- Sinkronisasi dua arah otomatis untuk folder `~/ArsipSync` (buat, edit, rename, pindah, hapus, pola simpan Office, deteksi konflik D7, SSE real-time).
- Ikon Menu Bar tanpa muncul di Dock (`ActivationPolicy::Accessory`): **Buka folder ArsipSync di Finder**, **Jeda / Lanjutkan**, **Lihat aktivitas terbaru & error**, dan **Keluar**.
- Notifikasi konflik muncul di **macOS Notification Center**.

### 3. Fase 0 — Uji Spike Cloud Files API (Khusus Windows)

```powershell
cargo run -p arsipsync-cfapi-layer --bin cfapi-spike -- --sync-root "%USERPROFILE%\ArsipSyncSpike" --source-dir "C:\Temp\cfapi-source"
```

### 4. Server & CLI Admin (Linux VPS)

```bash
cargo build --release -p arsipsync-server -p arsipsync-admin
cp deploy/server.example.toml server.toml
export ARSIPSYNC_JWT_SECRET="$(openssl rand -hex 32)"
./target/release/arsipsync-server --config server.toml
```

Buat akun admin pertama:

```bash
./target/release/arsipsync-admin --db /var/lib/arsipsync/arsipsync.db user add \
  --username admin --display-name "Staf IT" --role admin
```

### 5. Installer Windows

Buka `installer/arsipsync.iss` di Inno Setup Compiler lalu klik **Compile** untuk menghasilkan `ArsipSync-Setup-1.0.0.exe`.

## Dokumentasi

- `docs/DECISIONS.md` — Keputusan arsitektur & alasan dependency.
- `docs/QUESTIONS.md` — Pertanyaan terbuka untuk pemilik proyek.
- `docs/PROTOCOL.md` — Spesifikasi lengkap API `/api/v1`.
- `docs/OPERATIONS.md` — Panduan deploy VPS, reverse proxy, backup, dan restore.
- `docs/PANDUAN_KARYAWAN.md` — Panduan ringkas untuk karyawan.
- `docs/QA_CHECKLIST.md` — Daftar periksa pengujian penerimaan akhir.
