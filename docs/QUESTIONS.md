# Pertanyaan Terbuka untuk Pemilik Proyek (QUESTIONS.md)

Daftar pertanyaan dari Bagian 17 PRD. Seluruh poin di bawah **tidak memblokir** karena aplikasi sudah dibangun memakai nilai default Bagian 3, namun sebaiknya dikonfirmasi sebelum rilis penuh ke seluruh kantor:

1. **Izin per-divisi / pribadi:** Apakah semua karyawan boleh melihat semua folder (default v1: satu ruang bersama), atau perlu pemisahan folder per-divisi di versi berikutnya?
2. **Kapasitas disk VPS:** Berapa perkiraan total data awal, pertumbuhan per tahun, dan sisa disk VPS saat ini? (Terkait penyetelan `retention.trash_days` dan `max_versions_per_file` di `server.toml`.)
3. **Log akses baca (`audit.log_reads`):** Apakah aksi *membuka/mengunduh* file perlu dicatat di audit log? (Default saat ini `false` sesuai D10 agar log tidak dipenuhi pembacaan otomatis Windows.)
4. **Domain & spesifikasi VPS:** Apa subdomain pasti (mis. `arsip.domainasosiasi.org`) dan spesifikasi RAM/CPU/disk VPS untuk menyetel `MemoryMax` pada systemd?
5. **Fitur berbagi ke pihak luar:** Apakah diperlukan link berbagi berbatas waktu di versi 2?
6. **Distribusi installer:** Apakah installer `ArsipSync-Setup-1.0.0.exe` akan dipasang manual oleh staf IT di setiap PC, atau dibagikan ke karyawan untuk dipasang mandiri? (Jika dibagikan mandiri, pertimbangkan *code signing certificate* Windows agar tidak muncul peringatan SmartScreen.)
