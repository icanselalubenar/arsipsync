//! Database SQLite lokal client (`%LOCALAPPDATA%\ArsipSync\state.db`).
//! Menyimpan pemetaan path lokal <-> ID server, kursor change feed (`seq`),
//! sesi unggah yang bisa dilanjutkan (resume), dan antrean operasi persisten (FR-S7, FR-S12).

use anyhow::Result;
use chrono::Utc;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::path::Path;
use std::str::FromStr;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct LocalNodeRecord {
    pub node_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub rel_path: String,
    pub is_dir: bool,
    pub size: i64,
    pub version: i64,
    pub rev: i64,
    pub content_hash: Option<String>,
}

#[derive(Debug, Clone)]
pub struct QueuedOperation {
    pub id: i64,
    pub op_type: String, // "upload", "mkdir", "rename", "delete"
    pub rel_path: String,
    pub target_rel_path: Option<String>,
    pub node_id: Option<Uuid>,
    pub attempts: i64,
    pub last_error: Option<String>,
}

/// Menyimpan sesi unggah chunk yang sedang berjalan agar bisa di-resume setelah aplikasi ditutup/putus.
#[derive(Debug, Clone)]
pub struct ResumableUploadRecord {
    pub rel_path: String,
    pub upload_id: Uuid,
    pub blake3_hash: String,
    pub total_size: i64,
    pub uploaded_offset: i64,
}

#[derive(Clone)]
pub struct StateDb {
    pool: SqlitePool,
}

impl StateDb {
    pub async fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let url = format!("sqlite://{}", path.display());
        let opts = SqliteConnectOptions::from_str(&url)?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal);

        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(opts)
            .await?;

        Self::init_schema(&pool).await?;
        Ok(Self { pool })
    }

    async fn init_schema(pool: &SqlitePool) -> Result<()> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS sync_meta (
                key TEXT PRIMARY KEY NOT NULL,
                value TEXT NOT NULL
            );",
        )
        .execute(pool)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS local_nodes (
                node_id TEXT PRIMARY KEY NOT NULL,
                parent_id TEXT,
                rel_path TEXT NOT NULL UNIQUE COLLATE NOCASE,
                is_dir INTEGER NOT NULL,
                size INTEGER NOT NULL DEFAULT 0,
                version INTEGER NOT NULL DEFAULT 0,
                rev INTEGER NOT NULL DEFAULT 0,
                content_hash TEXT
            );",
        )
        .execute(pool)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS pending_ops (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                op_type TEXT NOT NULL,
                rel_path TEXT NOT NULL,
                target_rel_path TEXT,
                node_id TEXT,
                attempts INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                created_at TEXT NOT NULL
            );",
        )
        .execute(pool)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS active_uploads (
                rel_path TEXT PRIMARY KEY NOT NULL COLLATE NOCASE,
                upload_id TEXT NOT NULL,
                blake3_hash TEXT NOT NULL,
                total_size INTEGER NOT NULL,
                uploaded_offset INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL
            );",
        )
        .execute(pool)
        .await?;

        Ok(())
    }

    pub async fn get_cursor(&self) -> Result<i64> {
        let row: Option<(String,)> =
            sqlx::query_as("SELECT value FROM sync_meta WHERE key = 'last_seq'")
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.and_then(|(v,)| v.parse::<i64>().ok()).unwrap_or(0))
    }

    pub async fn set_cursor(&self, seq: i64) -> Result<()> {
        sqlx::query(
            "INSERT INTO sync_meta (key, value) VALUES ('last_seq', ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(seq.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn upsert_node(&self, rec: &LocalNodeRecord) -> Result<()> {
        sqlx::query(
            "INSERT INTO local_nodes (node_id, parent_id, rel_path, is_dir, size, version, rev, content_hash)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(node_id) DO UPDATE SET
               parent_id = excluded.parent_id,
               rel_path = excluded.rel_path,
               is_dir = excluded.is_dir,
               size = excluded.size,
               version = excluded.version,
               rev = excluded.rev,
               content_hash = excluded.content_hash",
        )
        .bind(rec.node_id.to_string())
        .bind(rec.parent_id.map(|u| u.to_string()))
        .bind(&rec.rel_path)
        .bind(if rec.is_dir { 1 } else { 0 })
        .bind(rec.size)
        .bind(rec.version)
        .bind(rec.rev)
        .bind(&rec.content_hash)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn find_by_rel_path(&self, rel_path: &str) -> Result<Option<LocalNodeRecord>> {
        let row: Option<(String, Option<String>, String, i64, i64, i64, i64, Option<String>)> =
            sqlx::query_as(
                "SELECT node_id, parent_id, rel_path, is_dir, size, version, rev, content_hash
                 FROM local_nodes WHERE rel_path = ?",
            )
            .bind(rel_path)
            .fetch_optional(&self.pool)
            .await?;

        Ok(row.map(
            |(nid, pid, rp, is_dir, size, version, rev, hash)| LocalNodeRecord {
                node_id: Uuid::parse_str(&nid).unwrap_or_default(),
                parent_id: pid.and_then(|s| Uuid::parse_str(&s).ok()),
                rel_path: rp,
                is_dir: is_dir != 0,
                size,
                version,
                rev,
                content_hash: hash,
            },
        ))
    }

    pub async fn find_by_id(&self, node_id: Uuid) -> Result<Option<LocalNodeRecord>> {
        let row: Option<(String, Option<String>, String, i64, i64, i64, i64, Option<String>)> =
            sqlx::query_as(
                "SELECT node_id, parent_id, rel_path, is_dir, size, version, rev, content_hash
                 FROM local_nodes WHERE node_id = ?",
            )
            .bind(node_id.to_string())
            .fetch_optional(&self.pool)
            .await?;

        Ok(row.map(
            |(nid, pid, rp, is_dir, size, version, rev, hash)| LocalNodeRecord {
                node_id: Uuid::parse_str(&nid).unwrap_or_default(),
                parent_id: pid.and_then(|s| Uuid::parse_str(&s).ok()),
                rel_path: rp,
                is_dir: is_dir != 0,
                size,
                version,
                rev,
                content_hash: hash,
            },
        ))
    }

    pub async fn remove_node(&self, node_id: Uuid) -> Result<()> {
        sqlx::query("DELETE FROM local_nodes WHERE node_id = ?")
            .bind(node_id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn enqueue_op(
        &self,
        op_type: &str,
        rel_path: &str,
        target_rel_path: Option<&str>,
        node_id: Option<Uuid>,
    ) -> Result<i64> {
        let res = sqlx::query(
            "INSERT INTO pending_ops (op_type, rel_path, target_rel_path, node_id, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(op_type)
        .bind(rel_path)
        .bind(target_rel_path)
        .bind(node_id.map(|u| u.to_string()))
        .bind(Utc::now().to_rfc3339())
        .execute(&self.pool)
        .await?;
        Ok(res.last_insert_rowid())
    }

    pub async fn next_pending_op(&self) -> Result<Option<QueuedOperation>> {
        let row: Option<(i64, String, String, Option<String>, Option<String>, i64, Option<String>)> =
            sqlx::query_as(
                "SELECT id, op_type, rel_path, target_rel_path, node_id, attempts, last_error
                 FROM pending_ops ORDER BY id ASC LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await?;

        Ok(row.map(
            |(id, op_type, rel_path, target_rel_path, node_id, attempts, last_error)| {
                QueuedOperation {
                    id,
                    op_type,
                    rel_path,
                    target_rel_path,
                    node_id: node_id.and_then(|s| Uuid::parse_str(&s).ok()),
                    attempts,
                    last_error,
                }
            },
        ))
    }

    pub async fn complete_op(&self, op_id: i64) -> Result<()> {
        sqlx::query("DELETE FROM pending_ops WHERE id = ?")
            .bind(op_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn mark_op_failed(&self, op_id: i64, err_msg: &str) -> Result<()> {
        sqlx::query("UPDATE pending_ops SET attempts = attempts + 1, last_error = ? WHERE id = ?")
            .bind(err_msg)
            .bind(op_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn save_active_upload(&self, rec: &ResumableUploadRecord) -> Result<()> {
        sqlx::query(
            "INSERT INTO active_uploads (rel_path, upload_id, blake3_hash, total_size, uploaded_offset, updated_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(rel_path) DO UPDATE SET
               upload_id = excluded.upload_id,
               blake3_hash = excluded.blake3_hash,
               total_size = excluded.total_size,
               uploaded_offset = excluded.uploaded_offset,
               updated_at = excluded.updated_at",
        )
        .bind(&rec.rel_path)
        .bind(rec.upload_id.to_string())
        .bind(&rec.blake3_hash)
        .bind(rec.total_size)
        .bind(rec.uploaded_offset)
        .bind(Utc::now().to_rfc3339())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_active_upload(&self, rel_path: &str) -> Result<Option<ResumableUploadRecord>> {
        let row: Option<(String, String, String, i64, i64)> = sqlx::query_as(
            "SELECT rel_path, upload_id, blake3_hash, total_size, uploaded_offset
             FROM active_uploads WHERE rel_path = ?",
        )
        .bind(rel_path)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(|(rp, uid, hash, total, off)| ResumableUploadRecord {
            rel_path: rp,
            upload_id: Uuid::parse_str(&uid).unwrap_or_default(),
            blake3_hash: hash,
            total_size: total,
            uploaded_offset: off,
        }))
    }

    pub async fn clear_active_upload(&self, rel_path: &str) -> Result<()> {
        sqlx::query("DELETE FROM active_uploads WHERE rel_path = ?")
            .bind(rel_path)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn persists_cursor_nodes_queue_and_resumable_upload() {
        let path = std::env::temp_dir().join(format!("arsipsync-state-{}.db", Uuid::new_v4()));
        let db = StateDb::open(&path).await.unwrap();

        assert_eq!(db.get_cursor().await.unwrap(), 0);
        db.set_cursor(42).await.unwrap();
        assert_eq!(db.get_cursor().await.unwrap(), 42);

        let nid = Uuid::new_v4();
        db.upsert_node(&LocalNodeRecord {
            node_id: nid,
            parent_id: None,
            rel_path: "Laporan.pptx".into(),
            is_dir: false,
            size: 2048,
            version: 1,
            rev: 1,
            content_hash: Some("deadbeef".into()),
        })
        .await
        .unwrap();
        assert!(db.find_by_rel_path("laporan.pptx").await.unwrap().is_some());

        let uid = Uuid::new_v4();
        db.save_active_upload(&ResumableUploadRecord {
            rel_path: "Besar.zip".into(),
            upload_id: uid,
            blake3_hash: "abc123".into(),
            total_size: 50_000_000,
            uploaded_offset: 8_388_608,
        })
        .await
        .unwrap();
        let resumed = db.get_active_upload("Besar.zip").await.unwrap().unwrap();
        assert_eq!(resumed.upload_id, uid);
        assert_eq!(resumed.uploaded_offset, 8_388_608);

        let op_id = db.enqueue_op("upload", "Besar.zip", None, None).await.unwrap();
        let next = db.next_pending_op().await.unwrap().unwrap();
        assert_eq!(next.id, op_id);
        db.complete_op(op_id).await.unwrap();
        assert!(db.next_pending_op().await.unwrap().is_none());

        let _ = std::fs::remove_file(path);
    }
}
