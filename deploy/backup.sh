#!/usr/bin/env bash
# Skrip backup harian konsisten untuk ArsipSync (SQLite VACUUM INTO + folder blob).
# Jalankan via cron harian dan arahkan REMOTE_TARGET ke lokasi di luar VPS (mis. rsync/restic).

set -euo pipefail

DB_PATH="/var/lib/arsipsync/arsipsync.db"
BLOB_DIR="/var/lib/arsipsync/blobs"
BACKUP_ROOT="/var/backups/arsipsync"
DATE_STAMP="$(date -u +%Y%m%d-%H%M%S)"
SNAP_DB="${BACKUP_ROOT}/arsipsync-${DATE_STAMP}.db"

mkdir -p "${BACKUP_ROOT}"

echo "[$(date -u)] Memulai backup online database SQLite..."
arsipsync-admin --db "${DB_PATH}" backup --output "${SNAP_DB}"
gzip -f "${SNAP_DB}"

# Peringatan sederhana jika disk > 80% (Bagian 15)
DISK_PCT="$(df /var/lib/arsipsync --output=pcent | tail -n 1 | tr -dc '0-9')"
if [ "${DISK_PCT}" -gt 80 ]; then
  echo "PERINGATAN: Penggunaan disk /var/lib/arsipsync mencapai ${DISK_PCT}%!" >&2
fi

# Hapus snapshot DB lokal lebih lama dari 14 hari
find "${BACKUP_ROOT}" -name "arsipsync-*.db.gz" -mtime +14 -delete

# Contoh sinkronisasi ke luar VPS (aktifkan setelah mengisi target):
# rsync -az --delete "${BACKUP_ROOT}/" "${BLOB_DIR}/" backupuser@offsite.example.org:/backups/arsipsync/

echo "[$(date -u)] Backup selesai: ${SNAP_DB}.gz"
