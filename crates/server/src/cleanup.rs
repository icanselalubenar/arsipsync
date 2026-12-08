//! Job pembersihan terjadwal sesuai PRD Bagian 8.2 & D8:
//! 1. Hapus permanen item tempat sampah yang lebih lama dari `trash_days` (default 30 hari).
//! 2. Pangkas versi lama di atas `max_versions_per_file` (10) atau lebih tua dari `max_version_days` (90 hari).
//! 3. Bersihkan sesi unggah yatim (> 24 jam).

use crate::config::RetentionConfig;
use crate::storage::BlobStorage;
use chrono::{Duration, Utc};
use sqlx::SqlitePool;
use std::path::Path;
use tokio::time::{interval, Duration as TokioDuration};

/// Menjalankan loop pembersihan setiap 1 jam di latar belakang.
pub fn spawn_cleanup_job(db: SqlxPool, retention: RetentionConfig) {
    tokio::spawn(async move {
        let mut ticker = interval(TokioDuration::from_secs(3600));
        loop {
            ticker.tick().await;
            if let Err(err) = run_cleanup_once(&db, &retention).await {
                tracing::error!("job pembersihan gagal: {err:?}");
            }
        }
    });
}

type SqlxPool = SqlitePool;

/// Menjalankan satu siklus pembersihan (juga bisa dipanggil dari test).
pub async fn run_cleanup_once(db: &SqlitePool, retention: &RetentionConfig) -> anyhow::Result<()> {
    let now = Utc::now();

    // 1. Bersihkan sesi unggah yatim (> 24 jam)
    let upload_cutoff = (now - Duration::hours(retention.orphan_upload_hours)).to_rfc3339();
    let orphan_uploads: Vec<(String, String)> =
        sqlx::query_as("SELECT id, temp_path FROM upload_sessions WHERE created_at < ?")
            .bind(&upload_cutoff)
            .fetch_all(db)
            .await?;

    for (id, temp_path) in orphan_uploads {
        BlobStorage::remove_file_if_exists(Path::new(&temp_path)).await;
        sqlx::query("DELETE FROM upload_sessions WHERE id = ?")
            .bind(&id)
            .execute(db)
            .await?;
        tracing::info!("membersihkan sesi unggah yatim: {id}");
    }

    // 2. Pangkas versi lama (pertahankan minimal versi terbaru)
    let version_cutoff = (now - Duration::days(retention.max_version_days)).to_rfc3339();
    let node_ids: Vec<(String,)> = sqlx::query_as("SELECT DISTINCT node_id FROM versions")
        .fetch_all(db)
        .await?;

    for (node_id,) in node_ids {
        let versions: Vec<(String, i64, String, String)> = sqlx::query_as(
            "SELECT id, version_no, blob_path, created_at
             FROM versions
             WHERE node_id = ?
             ORDER BY version_no DESC",
        )
        .bind(&node_id)
        .fetch_all(db)
        .await?;

        for (idx, (ver_id, _ver_no, blob_path, created_at)) in versions.into_iter().enumerate() {
            // Jangan pernah hapus versi paling baru (idx == 0)
            if idx == 0 {
                continue;
            }
            let over_count = (idx as i64) >= retention.max_versions_per_file;
            let over_age = created_at < version_cutoff;
            if over_count || over_age {
                sqlx::query("DELETE FROM versions WHERE id = ?")
                    .bind(&ver_id)
                    .execute(db)
                    .await?;
                maybe_delete_unreferenced_blob(db, &blob_path).await;
            }
        }
    }

    // 3. Kosongkan tempat sampah > trash_days hari
    let trash_cutoff = (now - Duration::days(retention.trash_days)).to_rfc3339();
    let expired_nodes: Vec<(String,)> =
        sqlx::query_as("SELECT id FROM nodes WHERE deleted_at IS NOT NULL AND deleted_at < ?")
            .bind(&trash_cutoff)
            .fetch_all(db)
            .await?;

    for (node_id,) in expired_nodes {
        let blobs: Vec<(String,)> =
            sqlx::query_as("SELECT blob_path FROM versions WHERE node_id = ?")
                .bind(&node_id)
                .fetch_all(db)
                .await?;

        sqlx::query("DELETE FROM versions WHERE node_id = ?")
            .bind(&node_id)
            .execute(db)
            .await?;
        sqlx::query("DELETE FROM changes WHERE node_id = ?")
            .bind(&node_id)
            .execute(db)
            .await?;
        // Biarkan audit_log tetap utuh (append-only, node_id bisa di-set NULL bila FK menghalangi)
        sqlx::query("UPDATE audit_log SET node_id = NULL WHERE node_id = ?")
            .bind(&node_id)
            .execute(db)
            .await?;
        sqlx::query("DELETE FROM nodes WHERE id = ?")
            .bind(&node_id)
            .execute(db)
            .await?;

        for (blob_path,) in blobs {
            maybe_delete_unreferenced_blob(db, &blob_path).await;
        }
        tracing::info!("menghapus permanen node kedaluwarsa dari tempat sampah: {node_id}");
    }

    Ok(())
}

/// Menghapus file blob di disk hanya jika tidak ada lagi baris `versions` yang memakainya.
async fn maybe_delete_unreferenced_blob(db: &SqlitePool, blob_path: &str) {
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM versions WHERE blob_path = ?")
        .bind(blob_path)
        .fetch_one(db)
        .await
        .unwrap_or((1,));

    if count.0 == 0 {
        BlobStorage::remove_file_if_exists(Path::new(blob_path)).await;
    }
}
