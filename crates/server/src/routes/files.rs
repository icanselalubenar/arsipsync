//! Endpoint unduh isi file (wajib mendukung HTTP Range & ETag), riwayat versi,
//! pemulihan versi, serta tempat sampah (trash).

use crate::audit::{record_audit_pool, record_audit_tx, resolve_node_path, AuditEvent};
use crate::auth::AuthUser;
use crate::error::AppError;
use crate::routes::nodes::NodeRow;
use crate::AppState;
use arsipsync_common::protocol::{
    FileVersionInfo, NodeMetadata, RestoreVersionRequest, UserRole,
};
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, RANGE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct DownloadQuery {
    pub version: Option<i64>,
}

/// Mem-parsing header `Range: bytes=start-end` (mendukung `bytes=0-4095`, `bytes=1024-`, `bytes=-500`).
fn parse_byte_range(header_val: &str, total_size: u64) -> Option<(u64, u64)> {
    let spec = header_val.trim().strip_prefix("bytes=")?;
    let (start_s, end_s) = spec.split_once('-')?;

    if total_size == 0 {
        return None;
    }

    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total_size.saturating_sub(suffix);
        return Some((start, total_size - 1));
    }

    let start: u64 = start_s.parse().ok()?;
    if start >= total_size {
        return None;
    }

    let end = if end_s.is_empty() {
        total_size - 1
    } else {
        end_s.parse::<u64>().ok()?.min(total_size - 1)
    };

    if start > end {
        return None;
    }

    Some((start, end))
}

/// `GET /api/v1/files/{id}/content?version=N`
/// Wajib mendukung header `Range` (untuk hydration on-demand cfapi) dan `ETag`.
pub async fn download_content(
    user: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Query(query): Query<DownloadQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let row: Option<(String, i64, String, i64)> = if let Some(ver_no) = query.version {
        sqlx::query_as(
            "SELECT blob_path, size, hash, version_no
             FROM versions WHERE node_id = ? AND version_no = ?",
        )
        .bind(id.to_string())
        .bind(ver_no)
        .fetch_optional(&state.db)
        .await?
    } else {
        sqlx::query_as(
            "SELECT v.blob_path, v.size, v.hash, v.version_no
             FROM nodes n
             JOIN versions v ON v.node_id = n.id AND v.version_no = n.current_version
             WHERE n.id = ?",
        )
        .bind(id.to_string())
        .fetch_optional(&state.db)
        .await?
    };

    let Some((blob_path, size, hash, version_no)) = row else {
        return Err(AppError::NotFound("isi file atau versi tidak ditemukan".into()));
    };

    let total_size = size as u64;
    let etag = format!("\"{hash}\"");

    // Catat log `read` hanya jika audit.log_reads = true (D10)
    if state.config.audit.log_reads {
        let full_path = resolve_node_path(&state.db, id).await;
        let _ = record_audit_pool(
            &state.db,
            AuditEvent {
                user_id: Some(user.user_id),
                device_id: Some(user.device_id),
                ip: user.client_ip.as_deref(),
                action: "read",
                node_id: Some(id),
                path: Some(&full_path),
                version: Some(version_no),
                size: Some(size),
                result: "success",
                detail: None,
            },
        )
        .await;
    }

    let mut file = File::open(&blob_path)
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("blob tidak dapat dibuka: {e}")))?;

    if let Some(range_hdr) = headers.get(RANGE).and_then(|v| v.to_str().ok()) {
        let Some((start, end)) = parse_byte_range(range_hdr, total_size) else {
            return Ok(Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(CONTENT_RANGE, format!("bytes */{total_size}"))
                .body(Body::empty())
                .unwrap());
        };

        let chunk_len = end - start + 1;
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
        let limited = file.take(chunk_len);
        let stream = ReaderStream::new(limited);

        return Ok(Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(CONTENT_TYPE, "application/octet-stream")
            .header(ACCEPT_RANGES, "bytes")
            .header(CONTENT_LENGTH, chunk_len.to_string())
            .header(CONTENT_RANGE, format!("bytes {start}-{end}/{total_size}"))
            .header(ETAG, etag)
            .body(Body::from_stream(stream))
            .unwrap());
    }

    let stream = ReaderStream::new(file);
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/octet-stream")
        .header(ACCEPT_RANGES, "bytes")
        .header(CONTENT_LENGTH, total_size.to_string())
        .header(ETAG, etag)
        .body(Body::from_stream(stream))
        .unwrap())
}

/// `GET /api/v1/files/{id}/versions`
pub async fn list_versions(
    _user: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<FileVersionInfo>>, AppError> {
    let rows: Vec<(String, String, i64, i64, String, String, String)> = sqlx::query_as(
        "SELECT id, node_id, version_no, size, hash, created_by, created_at
         FROM versions
         WHERE node_id = ?
         ORDER BY version_no DESC",
    )
    .bind(id.to_string())
    .fetch_all(&state.db)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for (vid, nid, version_no, size, hash, created_by, created_at) in rows {
        out.push(FileVersionInfo {
            id: Uuid::parse_str(&vid).unwrap_or_default(),
            node_id: Uuid::parse_str(&nid).unwrap_or_default(),
            version_no,
            size,
            hash,
            created_by: Uuid::parse_str(&created_by).unwrap_or_default(),
            created_at: DateTime::parse_from_rfc3339(&created_at)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now()),
        });
    }

    Ok(Json(out))
}

/// `POST /api/v1/files/{id}/restore` — pulihkan isi file ke versi sebelumnya sebagai versi baru.
pub async fn restore_version(
    user: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<RestoreVersionRequest>,
) -> Result<Json<NodeMetadata>, AppError> {
    let target: Option<(String, i64, String)> = sqlx::query_as(
        "SELECT blob_path, size, hash FROM versions WHERE node_id = ? AND version_no = ?",
    )
    .bind(id.to_string())
    .bind(req.version_no)
    .fetch_optional(&state.db)
    .await?;

    let Some((blob_path, size, hash)) = target else {
        return Err(AppError::NotFound("versi target tidak ditemukan".into()));
    };

    let current: Option<(i64, i64, String)> =
        sqlx::query_as("SELECT current_version, rev, created_by FROM nodes WHERE id = ?")
            .bind(id.to_string())
            .fetch_optional(&state.db)
            .await?;

    let Some((cur_ver, cur_rev, created_by)) = current else {
        return Err(AppError::NotFound("file tidak ditemukan".into()));
    };

    // Staff hanya bisa memulihkan file miliknya, Admin bisa memulihkan siapa pun (Bagian 4)
    if user.role != UserRole::Admin && created_by != user.user_id.to_string() {
        return Err(AppError::Forbidden(
            "hanya pemilik file atau admin yang dapat memulihkan versi ini".into(),
        ));
    }

    let next_ver = cur_ver + 1;
    let next_rev = cur_rev + 1;
    let now_str = Utc::now().to_rfc3339();
    let full_path = resolve_node_path(&state.db, id).await;

    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO versions (id, node_id, version_no, blob_path, size, hash, created_by, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(id.to_string())
    .bind(next_ver)
    .bind(&blob_path)
    .bind(size)
    .bind(&hash)
    .bind(user.user_id.to_string())
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE nodes
         SET size = ?, content_hash = ?, current_version = ?, rev = ?, modified_by = ?, mtime = ?, deleted_at = NULL, deleted_by = NULL
         WHERE id = ?",
    )
    .bind(size)
    .bind(&hash)
    .bind(next_ver)
    .bind(next_rev)
    .bind(user.user_id.to_string())
    .bind(&now_str)
    .bind(id.to_string())
    .execute(&mut *tx)
    .await?;

    let change_res = sqlx::query(
        "INSERT INTO changes (node_id, change_type, rev, created_at) VALUES (?, 'restore', ?, ?)",
    )
    .bind(id.to_string())
    .bind(next_rev)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;
    let seq = change_res.last_insert_rowid();

    let detail = format!("dipulihkan dari versi {}", req.version_no);
    record_audit_tx(
        &mut tx,
        AuditEvent {
            user_id: Some(user.user_id),
            device_id: Some(user.device_id),
            ip: user.client_ip.as_deref(),
            action: "restore",
            node_id: Some(id),
            path: Some(&full_path),
            version: Some(next_ver),
            size: Some(size),
            result: "success",
            detail: Some(&detail),
        },
    )
    .await?;

    tx.commit().await?;
    let _ = state.change_tx.send(seq);

    let updated: NodeRow = sqlx::query_as(
        "SELECT id, parent_id, name, is_dir, size, content_hash, current_version, rev,
                created_by, modified_by, mtime, deleted_at
         FROM nodes WHERE id = ?",
    )
    .bind(id.to_string())
    .fetch_one(&state.db)
    .await?;

    Ok(Json(updated.into_metadata()?))
}

/// `GET /api/v1/trash` — daftar item di tempat sampah.
pub async fn list_trash(
    user: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<NodeMetadata>>, AppError> {
    let rows: Vec<NodeRow> = if user.role == UserRole::Admin {
        sqlx::query_as(
            "SELECT id, parent_id, name, is_dir, size, content_hash, current_version, rev,
                    created_by, modified_by, mtime, deleted_at
             FROM nodes
             WHERE deleted_at IS NOT NULL
             ORDER BY deleted_at DESC",
        )
        .fetch_all(&state.db)
        .await?
    } else {
        sqlx::query_as(
            "SELECT id, parent_id, name, is_dir, size, content_hash, current_version, rev,
                    created_by, modified_by, mtime, deleted_at
             FROM nodes
             WHERE deleted_at IS NOT NULL AND (deleted_by = ? OR created_by = ?)
             ORDER BY deleted_at DESC",
        )
        .bind(user.user_id.to_string())
        .bind(user.user_id.to_string())
        .fetch_all(&state.db)
        .await?
    };

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(r.into_metadata()?);
    }
    Ok(Json(out))
}

/// `POST /api/v1/trash/{id}/restore` — pulihkan item dari tempat sampah.
pub async fn restore_trash_item(
    user: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<NodeMetadata>, AppError> {
    let existing: Option<(i64, i64, i64, String, Option<String>)> = sqlx::query_as(
        "SELECT rev, current_version, size, created_by, deleted_by
         FROM nodes WHERE id = ? AND deleted_at IS NOT NULL",
    )
    .bind(id.to_string())
    .fetch_optional(&state.db)
    .await?;

    let Some((rev, current_version, size, created_by, deleted_by)) = existing else {
        return Err(AppError::NotFound(
            "item tidak ditemukan di tempat sampah".into(),
        ));
    };

    let uid_str = user.user_id.to_string();
    if user.role != UserRole::Admin
        && created_by != uid_str
        && deleted_by.as_deref() != Some(&uid_str)
    {
        return Err(AppError::Forbidden(
            "Anda tidak memiliki izin memulihkan item ini".into(),
        ));
    }

    let next_rev = rev + 1;
    let now_str = Utc::now().to_rfc3339();
    let full_path = resolve_node_path(&state.db, id).await;

    let mut tx = state.db.begin().await?;
    let res = sqlx::query(
        "UPDATE nodes
         SET deleted_at = NULL, deleted_by = NULL, rev = ?, modified_by = ?, mtime = ?
         WHERE id = ?",
    )
    .bind(next_rev)
    .bind(&uid_str)
    .bind(&now_str)
    .bind(id.to_string())
    .execute(&mut *tx)
    .await;

    if let Err(err) = res {
        if err.to_string().contains("UNIQUE") {
            return Err(AppError::Conflict(
                "file/folder dengan nama sama sudah ada di lokasi asal".into(),
            ));
        }
        return Err(err.into());
    }

    let change_res = sqlx::query(
        "INSERT INTO changes (node_id, change_type, rev, created_at) VALUES (?, 'restore', ?, ?)",
    )
    .bind(id.to_string())
    .bind(next_rev)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;
    let seq = change_res.last_insert_rowid();

    record_audit_tx(
        &mut tx,
        AuditEvent {
            user_id: Some(user.user_id),
            device_id: Some(user.device_id),
            ip: user.client_ip.as_deref(),
            action: "restore",
            node_id: Some(id),
            path: Some(&full_path),
            version: Some(current_version),
            size: Some(size),
            result: "success",
            detail: Some("dipulihkan dari tempat sampah"),
        },
    )
    .await?;

    tx.commit().await?;
    let _ = state.change_tx.send(seq);

    let updated: NodeRow = sqlx::query_as(
        "SELECT id, parent_id, name, is_dir, size, content_hash, current_version, rev,
                created_by, modified_by, mtime, deleted_at
         FROM nodes WHERE id = ?",
    )
    .bind(id.to_string())
    .fetch_one(&state.db)
    .await?;

    Ok(Json(updated.into_metadata()?))
}
