# Catatan Keputusan Teknis (DECISIONS.md)

Dokumen ini mencatat seluruh keputusan arsitektur, default PRD yang diterapkan, dan alasan pemilihan setiap dependency sesuai Bagian 0 dan Bagian 3 PRD.

## 1. Keputusan Arsitektur

| ID | Keputusan | Alasan |
| --- | --- | --- |
| D1 | Integrasi Explorer memakai Windows Cloud Files API (`cfapi`) lewat crate `windows` (`windows-rs`) | Tidak memerlukan driver pihak ketiga (seperti WinFsp), ikon status ☁️/✔️ bawaan Windows, dan menu klik kanan *Always keep on this device* / *Free up space* langsung tersedia. |
| D2 | Satu ruang arsip bersama (tanpa izin per-folder di v1) | Menjaga kompleksitas tetap rendah untuk organisasi ±10 karyawan. |
| D3 | Dua peran: `admin` dan `staff` | Memisahkan kewenangan pengelolaan akun, audit, dan pemulihan penuh dari pekerjaan harian staff. |
| D4 | Akun hanya dibuat oleh admin (via API admin atau `arsipsync-admin`) | Mencegah registrasi tidak sah pada arsip internal. |
| D5 | Database server SQLite mode WAL (`sqlx`) | Sangat ringan untuk VPS bersama web company profile, mudah di-backup konsisten dengan `VACUUM INTO`. |
| D6 | Penyimpanan blob lokal berbasis hash BLAKE3 | Tanpa ketergantungan S3/MinIO, mendukung deduplikasi otomatis antar versi/file identik, dan penulisan atomik dari folder `tmp` ke `blobs`. |
| D7 | Resolusi konflik membuat salinan `Nama (konflik NamaUser YYYY-MM-DD).ext` | Tidak ada data yang tertimpa diam-diam saat dua perangkat mengedit file yang sama. |
| D8 | Retensi: tempat sampah 30 hari, versi lama maks 10 versi / 90 hari | Melindungi dari salah hapus sambil menjaga kapasitas disk VPS tetap terkendali. |
| D9 | Batas ukuran file default 2 GiB (konfigurabel di `server.toml`) | Mendukung file presentasi/video dokumentasi ringan tanpa memicu OOM. |
| D10 | `audit.log_reads` default `false` | Menghindari banjir log akibat pembacaan otomatis oleh Windows Explorer/Defender. |
| D13 | UI client ringan memakai `tray-icon` + Win32 native dialog (`MessageBoxW`) + CLI login | Menghindari Electron dan WebView agar konsumsi RAM idle ≤ 40 MB dan ukuran installer ≤ 15 MB di PC Windows 10 lama. |
| D14 | Profil release menggunakan `opt-level = "s"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true` | Mengutamakan ukuran biner & installer kecil (< 15 MB) dan jejak memori rendah. Throughput transfer file tetap dibatasi jaringan/disk, bukan CPU. |
| D15 | Installer Windows menggunakan Inno Setup (`installer/arsipsync.iss`) | Paling sederhana untuk staf IT solo, menghasilkan satu file `.exe` ringan, dan mendukung perintah uninstaller `--unregister-sync-root` tanpa menghapus file lokal. |

## 2. Alasan Pemilihan Dependency

- **`axum` (0.8), `tokio`, `tower-http`**: Stack web async standar Rust yang stabil, ergonomis, dan hemat RAM.
- **`sqlx` (0.8, sqlite)**: Driver SQLite async murni dengan dukungan migrasi bawaan (`sqlx::migrate!`).
- **`argon2` (0.5)**: Hash password Argon2id sesuai standar OWASP (FR-A1).
- **`jsonwebtoken` (9)**: Penerbitan & validasi access token JWT berumur pendek (15 menit, FR-A2).
- **`blake3` (1)**: Hashing konten file yang sangat cepat (mendukung file 1–2 GB dengan beban CPU minimal) untuk verifikasi integritas chunk & deduplikasi blob.
- **`reqwest` (0.12, `rustls-tls`)**: HTTP client tanpa ketergantungan OpenSSL sistem di Windows.
- **`windows` (0.58)**: Binding resmi Microsoft untuk Cloud Files API (`Win32::Storage::CloudFilters`), registry auto-start, dan single-instance mutex.
- **`keyring` (3)**: Abstraksi aman ke Windows Credential Manager untuk menyimpan refresh token (FR-A3).
- **`notify` (6)**: Pemantau perubahan folder lokal lintas-platform.
- **`tray-icon` (0.19)**: Ikon system tray ringan tanpa runtime browser.
- **`tracing`, `tracing-subscriber`, `tracing-appender`**: Logging terstruktur dengan rotasi file harian.
- **`clap` (4)**: Parsing argumen CLI untuk `arsipsync-server`, `arsipsync-admin`, `cfapi-spike`, dan `arsipsync-client`.
