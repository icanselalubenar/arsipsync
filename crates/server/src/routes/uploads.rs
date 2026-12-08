//! Endpoint unggah per potongan (chunked upload) + resume + verifikasi BLAKE3 + 409 Conflict.

use crate::audit::{record_audit_tx, AuditEvent};
use crate::auth::AuthUser;
use crate::error::AppError;
use crate::routes::nodes::NodeRow;
use crate::storage::BlobStorage;
use crate::AppState;
use arsipsync_common::protocol::{
    CommitUploadRequest, CommitUploadResponse, InitUploadRequest, InitUploadResponse,
    UploadChunkResponse, DEFAULT_CHUNK_SIZE,
};
use arsipsync_common::validation::validate_node_name;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use std::path::Path as StdPath;
use uuid::Uuid;

/// `POST /api/v1/uploads` — mulai sesi unggah baru.
pub async fn init_upload(
    user: AuthUser,
    State(state): State<AppState>,
    Json(req): Json<InitUploadRequest>,
) -> Result<Json<InitUploadResponse>, AppError> {
    validate_node_name(&req.name).map_err(|e| AppError::BadRequest(e.to_string()))?;

    if req.size < 0 || (req.size as u64) > state.config.max_file_size_bytes {
        return Err(AppError::PayloadTooLarge(format!(
            "ukuran file melebihi batas maksimal {} byte",
            state.config.max_file_size_bytes
        )));
    }

    // Batasi jumlah sesi unggah aktif per user (Bagian 11)
    let active_count: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM upload_sessions WHERE user_id = ?")
            .bind(user.user_id.to_string())
            .fetch_one(&state.db)
            .await?;

    if active_count.0 >= state.config.max_active_uploads_per_user {
        return Err(AppError::TooManyRequests(
            "terlalu banyak sesi unggah aktif bersamaan".into(),
        ));
    }

    let upload_id = Uuid::new_v4();
    let temp_path = state
        .storage
        .create_temp_file(upload_id)
        .await
        .map_err(AppError::Internal)?;

    sqlx::query(
        "INSERT INTO upload_sessions
         (id, user_id, parent_id, name, size, received, temp_path, expected_hash, base_version, created_at)
         VALUES (?, ?, ?, ?, ?, 0, ?, ?, ?, ?)",
    )
    .bind(upload_id.to_string())
    .bind(user.user_id.to_string())
    .bind(req.parent_id.map(|u| u.to_string()))
    .bind(&req.name)
    .bind(req.size)
    .bind(temp_path.to_string_lossy().to_string())
    .bind(&req.blake3_hash)
    .bind(req.base_version)
    .bind(Utc::now().to_rfc3339())
    .execute(&state.db)
    .await?;

    Ok(Json(InitUploadResponse {
        upload_id,
        received: 0,
        chunk_size: DEFAULT_CHUNK_SIZE,
    }))
}

/// `GET /api/v1/uploads/{id}` — cek offset terakhir yang diterima server untuk resume pasca putus/crash (FR-S7).
pub async fn get_upload_status(
    user: AuthUser,
    State(state): State<AppState>,
    Path(upload_id): Path<Uuid>,
) -> Result<Json<UploadChunkResponse>, AppError> {
    let row: Option<(String, i64)> =
        sqlx::query_as("SELECT user_id, received FROM upload_sessions WHERE id = ?")
            .bind(upload_id.to_string())
            .fetch_optional(&state.db)
            .await?;

    let Some((owner_id, received)) = row else {
        return Err(AppError::NotFound("sesi unggah tidak ditemukan".into()));
    };

    if owner_id != user.user_id.to_string() {
        return Err(AppError::Forbidden("sesi unggah milik pengguna lain".into()));
    }

    Ok(Json(UploadChunkResponse {
        upload_id,
        received,
    }))
}

#[derive(Debug, Deserialize)]
pub struct ChunkQuery {
    pub offset: u64,
}

/// `PUT /api/v1/uploads/{id}?offset=N` — kirim chunk data dan dukung resume.
pub async fn upload_chunk(
    user: AuthUser,
    State(state): State<AppState>,
    Path(upload_id): Path<Uuid>,
    Query(query): Query<ChunkQuery>,
    body: Bytes,
) -> Result<Json<UploadChunkResponse>, AppError> {
    let row: Option<(String, i64, i64, String)> = sqlx::query_as(
        "SELECT user_id, size, received, temp_path FROM upload_sessions WHERE id = ?",
    )
    .bind(upload_id.to_string())
    .fetch_optional(&state.db)
    .await?;

    let Some((owner_id, total_size, received, temp_path)) = row else {
        return Err(AppError::NotFound("sesi unggah tidak ditemukan".into()));
    };

    if owner_id != user.user_id.to_string() {
        return Err(AppError::Forbidden("sesi unggah milik pengguna lain".into()));
    }

    if query.offset > received as u64 {
        return Err(AppError::BadRequest(format!(
            "offset tidak berurutan: diharapkan <= {received}, diterima {}",
            query.offset
        )));
    }

    let end_offset = query.offset + body.len() as u64;
    if end_offset > total_size as u64 {
        return Err(AppError::PayloadTooLarge(
            "data melebihi ukuran file yang dideklarasikan".into(),
        ));
    }

    let new_received = state
        .storage
        .write_chunk(StdPath::new(&temp_path), query.offset, &body)
        .await
        .map_err(AppError::Internal)? as i64;

    sqlx::query("UPDATE upload_sessions SET received = ? WHERE id = ?")
        .bind(new_received)
        .bind(upload_id.to_string())
        .execute(&state.db)
        .await?;

    Ok(Json(UploadChunkResponse {
        upload_id,
        received: new_received,
    }))
}

/// `POST /api/v1/uploads/{id}/commit` — verifikasi ukuran & hash BLAKE3, buat versi baru.
/// Mengembalikan `409 Conflict` bila `base_version` sudah usang.
pub async fn commit_upload(
    user: AuthUser,
    State(state): State<AppState>,
    Path(upload_id): Path<Uuid>,
    Json(req): Json<CommitUploadRequest>,
) -> Result<Json<CommitUploadResponse>, AppError> {
    let session: Option<(String, Option<String>, String, i64, String, i64)> = sqlx::query_as(
        "SELECT user_id, parent_id, name, size, temp_path, base_version
         FROM upload_sessions WHERE id = ?",
    )
    .bind(upload_id.to_string())
    .fetch_optional(&state.db)
    .await?;

    let Some((owner_id, parent_id_str, name, expected_size, temp_path, base_version)) = session
    else {
        return Err(AppError::NotFound("sesi unggah tidak ditemukan".into()));
    };

    if owner_id != user.user_id.to_string() {
        return Err(AppError::Forbidden("sesi unggah milik pengguna lain".into()));
    }

    let (actual_hash, actual_size) = BlobStorage::compute_blake3_and_size(StdPath::new(&temp_path))
        .await
        .map_err(AppError::Internal)?;

    if actual_size as i64 != expected_size {
        return Err(AppError::BadRequest(format!(
            "ukuran file tidak lengkap: diterima {actual_size} byte, diharapkan {expected_size} byte"
        )));
    }

    if !actual_hash.eq_ignore_ascii_case(req.blake3_hash.trim()) {
        return Err(AppError::BadRequest(format!(
            "hash BLAKE3 tidak cocok: server={actual_hash}, client={}",
            req.blake3_hash
        )));
    }

    let existing: Option<(String, i64, i64, i64)> = match &parent_id_str {
        Some(pid) => {
            sqlx::query_as(
                "SELECT id, is_dir, current_version, rev
                 FROM nodes
                 WHERE parent_id = ? AND lower(name) = lower(?) AND deleted_at IS NULL",
            )
            .bind(pid)
            .bind(&name)
            .fetch_optional(&state.db)
            .await?
        }
        None => {
            sqlx::query_as(
                "SELECT id, is_dir, current_version, rev
                 FROM nodes
                 WHERE parent_id IS NULL AND lower(name) = lower(?) AND deleted_at IS NULL",
            )
            .bind(&name)
            .fetch_optional(&state.db)
            .await?
        }
    };

    if let Some((_eid, is_dir, cur_ver, _rev)) = &existing {
        if *is_dir != 0 {
            return Err(AppError::Conflict(
                "nama tersebut sudah dipakai oleh sebuah folder".into(),
            ));
        }
        if *cur_ver != base_version {
            return Err(AppError::Conflict(format!(
                "konflik versi: versi di server saat ini {cur_ver}, sedangkan base_version client {base_version}"
            )));
        }
    } else if base_version != 0 {
        return Err(AppError::Conflict(
            "file target sudah dihapus atau dipindahkan di server".into(),
        ));
    }

    let blob_path = state
        .storage
        .finalize_temp_to_blob(StdPath::new(&temp_path), &actual_hash)
        .await
        .map_err(AppError::Internal)?;
    let blob_path_str = blob_path.to_string_lossy().to_string();

    let now_str = Utc::now().to_rfc3339();
    let mut tx = state.db.begin().await?;

    let (node_id, new_version, new_rev, action) = if let Some((eid, _, cur_ver, cur_rev)) = existing
    {
        let nid = Uuid::parse_str(&eid)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("uuid korup: {e}")))?;
        let next_ver = cur_ver + 1;
        let next_rev = cur_rev + 1;
        sqlx::query(
            "UPDATE nodes
             SET size = ?, content_hash = ?, current_version = ?, rev = ?, modified_by = ?, mtime = ?
             WHERE id = ?",
        )
        .bind(expected_size)
        .bind(&actual_hash)
        .bind(next_ver)
        .bind(next_rev)
        .bind(user.user_id.to_string())
        .bind(&now_str)
        .bind(&eid)
        .execute(&mut *tx)
        .await?;
        (nid, next_ver, next_rev, "upload")
    } else {
        let nid = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO nodes
             (id, parent_id, name, is_dir, size, content_hash, current_version, rev, created_by, modified_by, mtime)
             VALUES (?, ?, ?, 0, ?, ?, 1, 1, ?, ?, ?)",
        )
        .bind(nid.to_string())
        .bind(&parent_id_str)
        .bind(&name)
        .bind(expected_size)
        .bind(&actual_hash)
        .bind(user.user_id.to_string())
        .bind(user.user_id.to_string())
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        (nid, 1, 1, "create")
    };

    let version_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO versions (id, node_id, version_no, blob_path, size, hash, created_by, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(version_id.to_string())
    .bind(node_id.to_string())
    .bind(new_version)
    .bind(&blob_path_str)
    .bind(expected_size)
    .bind(&actual_hash)
    .bind(user.user_id.to_string())
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;

    let change_res = sqlx::query(
        "INSERT INTO changes (node_id, change_type, rev, created_at) VALUES (?, ?, ?, ?)",
    )
    .bind(node_id.to_string())
    .bind(action)
    .bind(new_rev)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;
    let seq = change_res.last_insert_rowid();

    sqlx::query("DELETE FROM upload_sessions WHERE id = ?")
        .bind(upload_id.to_string())
        .execute(&mut *tx)
        .await?;

    let audit_path = format!("/{name}");
    record_audit_tx(
        &mut tx,
        AuditEvent {
            user_id: Some(user.user_id),
            device_id: Some(user.device_id),
            ip: user.client_ip.as_deref(),
            action,
            node_id: Some(node_id),
            path: Some(&audit_path),
            version: Some(new_version),
            size: Some(expected_size),
            result: "success",
            detail: None,
        },
    )
    .await?;

    tx.commit().await?;
    let _ = state.change_tx.send(seq);

    let node_row: NodeRow = sqlx::query_as(
        "SELECT id, parent_id, name, is_dir, size, content_hash, current_version, rev,
                created_by, modified_by, mtime, deleted_at
         FROM nodes WHERE id = ?",
    )
    .bind(node_id.to_string())
    .fetch_one(&state.db)
    .await?;

    Ok(Json(CommitUploadResponse {
        node: node_row.into_metadata()?,
    }))
}
