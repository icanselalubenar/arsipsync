# Daftar Periksa QA & Kriteria Penerimaan (Bagian 13 & 14 PRD)

Gunakan daftar ini untuk memverifikasi setiap fase sebelum merilis ArsipSync ke seluruh karyawan.

## A. Pemeriksaan Otomatis (Linux & Windows)

- [ ] `cargo fmt --all -- --check` lulus tanpa diff.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` lulus tanpa warning.
- [ ] `cargo test --workspace` lulus (unit test `common`, `sync-engine`, `cfapi-layer`, dan test integrasi `server`).

## B. Fase 0 — Spike cfapi (Windows 10 1809+ & Windows 11, NTFS)

- [ ] Jalankan `cfapi-spike` dan pastikan folder tampil di panel kiri File Explorer dengan ikon awan.
- [ ] Klik dua kali file kecil dan file uji **1 GB**: file terbuka dengan streaming tanpa mengunduh penuh sekaligus.
- [ ] Klik kanan → **Free up space**: status kembali menjadi ikon awan dan ruang disk dibebaskan.

## C. Fase 1 — Server MVP (VPS Ubuntu)

- [ ] Login berhasil, token akses berlaku 15 menit, refresh token berotasi.
- [ ] Unggah file besar (500 MB) → putus jaringan di tengah → sambung ulang → unggah lanjut (*resume*) dari offset terakhir.
- [ ] Unduh dengan header `Range` mengembalikan `206 Partial Content`.
- [ ] Unggah dengan `base_version` usang mengembalikan `409 Conflict`.
- [ ] Soft delete masuk tempat sampah dan seluruh aksi tercatat di `audit_log` + bisa diekspor ke CSV.
- [ ] Nonaktifkan akun user via `arsipsync-admin user disable` langsung menolak token aktif.

## D. Fase 2 & 3 — Client End-to-End & Ketahanan (2 PC Windows)

- [ ] Skenario kantor → rumah: file yang diunggah di PC A muncul di PC B ≤ 5 detik (SSE) dan terbuka otomatis saat diklik.
- [ ] Salin folder berisi **1.000 file kecil** (copy-paste & drag-and-drop): semua terunggah dan tercatat atas nama user yang benar.
- [ ] Rename folder tidak memicu unggah ulang isi folder.
- [ ] Simpan dokumen dari **Word, Excel, PowerPoint** (pola temp → rename): tidak ada file duplikat atau konflik palsu.
- [ ] Cabut jaringan **10 menit** saat mengedit file yang sudah terunduh, lalu sambungkan kembali: perubahan otomatis terunggah tanpa kehilangan data.
- [ ] Edit file yang sama bersamaan di 2 PC: muncul salinan `Nama (konflik NamaUser YYYY-MM-DD).ext` + notifikasi Windows.
- [ ] Cek Windows Defender & pratinjau Explorer: tidak terjadi *hydration storm* (maks 3 unduhan paralel).

## E. Fase 4 — Rilis & Operasional

- [ ] Instalasi bersih via `ArsipSync-Setup-1.0.0.exe` di Windows 10 & 11.
- [ ] Uninstaller memanggil `unregister-sync-root` dan tidak menghapus file lokal pengguna.
- [ ] Pengukuran RAM idle client di PC Windows 10 lama **≤ 40 MB**, ukuran installer **≤ 15 MB**.
- [ ] Uji backup harian (`deploy/backup.sh`) dan uji restore (`deploy/restore.sh`) berhasil.
