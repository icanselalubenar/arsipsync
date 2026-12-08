#!/usr/bin/env bash
# Prosedur uji & restore backup ArsipSync.
# Penggunaan: ./restore.sh /path/ke/arsipsync-YYYYMMDD.db.gz /folder/tujuan/restore

set -euo pipefail

if [ "$#" -lt 2 ]; then
  echo "Penggunaan: $0 <file-backup.db.gz> <direktori-tujuan>"
  exit 1
fi

BACKUP_GZ="$1"
TARGET_DIR="$2"

mkdir -p "${TARGET_DIR}"
gunzip -c "${BACKUP_GZ}" > "${TARGET_DIR}/arsipsync.db"

echo "Memeriksa integritas SQLite hasil restore..."
sqlite3 "${TARGET_DIR}/arsipsync.db" "PRAGMA integrity_check;"

echo "Statistik database hasil restore:"
arsipsync-admin --db "${TARGET_DIR}/arsipsync.db" stats

echo "Uji restore berhasil di ${TARGET_DIR}/arsipsync.db"
