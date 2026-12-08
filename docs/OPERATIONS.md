# Panduan Operasional Staf IT (OPERATIONS.md)

Panduan ini mencakup instalasi, pemeliharaan, backup, restore, dan penanganan insiden ArsipSync di VPS Ubuntu.

## 1. Deploy Awal di VPS Ubuntu

1. Buat user service khusus tanpa shell login dan siapkan direktori data dengan izin ketat (`chmod 700`):
   ```bash
   sudo useradd --system --no-create-home --shell /usr/sbin/nologin arsipsync
   sudo mkdir -p /var/lib/arsipsync/{blobs,tmp,logs} /etc/arsipsync
   sudo chown -R arsipsync:arsipsync /var/lib/arsipsync
   sudo chmod 700 /var/lib/arsipsync
   ```
2. Salin binary `arsipsync-server` dan `arsipsync-admin` ke `/usr/local/bin/`.
3. Salin `deploy/server.example.toml` ke `/etc/arsipsync/server.toml` dan sesuaikan path/retensi.
4. Buat file rahasia `/etc/arsipsync/env` (izin `chmod 600`, pemilik `root:arsipsync`):
   ```bash
   echo "ARSIPSYNC_JWT_SECRET=$(openssl rand -hex 32)" | sudo tee /etc/arsipsync/env > /dev/null
   sudo chmod 600 /etc/arsipsync/env
   ```
5. Pasang systemd unit `deploy/arsipsync-server.service`:
   ```bash
   sudo cp deploy/arsipsync-server.service /etc/systemd/system/
   sudo systemctl daemon-reload
   sudo systemctl enable --now arsipsync-server
   sudo systemctl status arsipsync-server
   ```
6. Pasang reverse proxy HTTPS menggunakan `deploy/Caddyfile.example` (disarankan, sertifikat Let's Encrypt otomatis) atau `deploy/nginx.conf.example`.
7. Verifikasi kesehatan server:
   ```bash
   curl -s https://arsip.domainasosiasi.org/api/v1/health
   ```

## 2. Kelola Akun Karyawan

- **Tambah akun baru:**
  ```bash
  sudo -u arsipsync arsipsync-admin --db /var/lib/arsipsync/arsipsync.db user add \
    --username budi --display-name "Budi Santoso" --role staff
  ```
- **Nonaktifkan akun (karyawan keluar — semua token langsung dicabut):**
  ```bash
  sudo -u arsipsync arsipsync-admin --db /var/lib/arsipsync/arsipsync.db user disable --username budi
  ```
- **Reset kata sandi:**
  ```bash
  sudo -u arsipsync arsipsync-admin --db /var/lib/arsipsync/arsipsync.db user reset-password --username budi
  ```
- **Ekspor audit log ke CSV:**
  ```bash
  sudo -u arsipsync arsipsync-admin --db /var/lib/arsipsync/arsipsync.db audit export --output /tmp/audit.csv
  ```
- **Panel web admin:** buka `https://arsip.domainasosiasi.org/admin-ui` di browser dan login memakai akun `admin`.

## 3. Backup Harian & Uji Restore

- Jadwalkan `deploy/backup.sh` via cron (setiap pukul 02:00 WIB):
  ```cron
  0 2 * * * /usr/local/bin/arsipsync-backup.sh >> /var/log/arsipsync-backup.log 2>&1
  ```
- Skrip memakai `arsipsync-admin backup` (`VACUUM INTO`) agar snapshot SQLite selalu konsisten meski server sedang aktif, lalu menyalin folder `blobs` ke penyimpanan di luar VPS (mis. `restic` / `rsync`).
- **Uji restore (minimal setiap 3 bulan):** gunakan `deploy/restore.sh` pada folder sementara atau server staging untuk memastikan backup benar-benar bisa dipulihkan.

## 4. Pemantauan & Update

- Pantau kapasitas disk VPS setiap minggu (`df -h /var/lib/arsipsync`). Beri peringatan jika penggunaan > 80%.
- Cek statistik arsip: `arsipsync-admin --db /var/lib/arsipsync/arsipsync.db stats`.
- Update server: hentikan service → ganti binary `/usr/local/bin/arsipsync-server` → jalankan kembali (`systemctl restart arsipsync-server`). Migrasi SQLite berjalan otomatis saat start.
