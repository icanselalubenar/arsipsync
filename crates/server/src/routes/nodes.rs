//! Endpoint manajemen node (folder & file) serta change feed.

use crate::audit::{record_audit_tx, resolve_node_path, AuditEvent};
use crate::auth::AuthUser;
use crate::error::AppError;
use crate::AppState;
use arsipsync_common::protocol::{
    ChangeEntry, ChangesResponse, ChildrenResponse, CreateNodeRequest, NodeMetadata,
    PatchNodeRequest, ROOT_NODE_ID,
};
use arsipsync_common::validation::validate_node_name;
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct NodeRow {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub is_dir: i64,
    pub size: i64,
    pub content_hash: Option<String>,
    pub current_version: i64,
    pub rev: i64,
    pub created_by: String,
    pub modified_by: String,
    pub mtime: String,
    pub deleted_at: Option<String>,
}

impl NodeRow {
    pub fn into_metadata(self) -> Result<NodeMetadata, AppError> {
        let parse_uuid = |s: &str| {
            Uuid::parse_str(s)
                .map_err(|e| AppError::Internal(anyhow::anyhow!("uuid korup di db: {e}")))
        };
        let parse_dt = |s: &str| {
            DateTime::parse_from_rfc3339(s)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now())
        };

        Ok(NodeMetadata {
            id: parse_uuid(&self.id)?,
            parent_id: match self.parent_id {
                Some(ref p) => Some(parse_uuid(p)?),
                None => None,
            },
            name: self.name,
            is_dir: self.is_dir != 0,
            size: self.size,
            content_hash: self.content_hash,
            current_version: self.current_version,
            rev: self.rev,
            created_by: parse_uuid(&self.created_by)?,
            modified_by: parse_uuid(&self.modified_by)?,
            mtime: parse_dt(&self.mtime),
            deleted_at: self.deleted_at.as_deref().map(parse_dt),
        })
    }
}

/// `GET /api/v1/nodes/{id}/children`
pub async fn list_children(
    _user: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ChildrenResponse>, AppError> {
    let rows: Vec<NodeRow> = if id == ROOT_NODE_ID {
        sqlx::query_as(
            "SELECT id, parent_id, name, is_dir, size, content_hash, current_version, rev,
                    created_by, modified_by, mtime, deleted_at
             FROM nodes
             WHERE parent_id IS NULL AND deleted_at IS NULL
             ORDER BY is_dir DESC, lower(name) ASC",
        )
        .fetch_all(&state.db)
        .await?
    } else {
        let parent_uuid = Uuid::parse_str(&id)
            .map_err(|_| AppError::BadRequest("id folder tidak valid".into()))?;
        sqlx::query_as(
            "SELECT id, parent_id, name, is_dir, size, content_hash, current_version, rev,
                    created_by, modified_by, mtime, deleted_at
             FROM nodes
             WHERE parent_id = ? AND deleted_at IS NULL
             ORDER BY is_dir DESC, lower(name) ASC",
        )
        .bind(parent_uuid.to_string())
        .fetch_all(&state.db)
        .await?
    };

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(row.into_metadata()?);
    }

    Ok(Json(ChildrenResponse {
        parent_id: id,
        items,
    }))
}

#[derive(Debug, Deserialize)]
pub struct ChangesQuery {
    #[serde(default)]
    pub since: i64,
    #[serde(default = "default_changes_limit")]
    pub limit: i64,
}

fn default_changes_limit() -> i64 {
    500
}

/// `GET /api/v1/changes?since={seq}&limit=500`
pub async fn get_changes(
    _user: AuthUser,
    State(state): State<AppState>,
    Query(query): Query<ChangesQuery>,
) -> Result<Json<ChangesResponse>, AppError> {
    let limit = query.limit.clamp(1, 1000);
    // Ambil limit + 1 untuk mengetahui apakah masih ada halaman berikutnya
    let rows: Vec<(i64, String, String, i64, String)> = sqlx::query_as(
        "SELECT seq, node_id, change_type, rev, created_at
         FROM changes
         WHERE seq > ?
         ORDER BY seq ASC
         LIMIT ?",
    )
    .bind(query.since)
    .bind(limit + 1)
    .fetch_all(&state.db)
    .await?;

    let has_more = (rows.len() as i64) > limit;
    let take_count = if has_more {
        limit as usize
    } else {
        rows.len()
    };

    let mut changes = Vec::with_capacity(take_count);
    let mut next_seq = query.since;

    for (seq, node_id_str, change_type, rev, created_at_str) in rows.into_iter().take(take_count) {
        next_seq = seq;
        let node_id = Uuid::parse_str(&node_id_str)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("node_id tidak valid: {e}")))?;
        let node_row: Option<NodeRow> = sqlx::query_as(
            "SELECT id, parent_id, name, is_dir, size, content_hash, current_version, rev,
                    created_by, modified_by, mtime, deleted_at
             FROM nodes WHERE id = ?",
        )
        .bind(&node_id_str)
        .fetch_optional(&state.db)
        .await?;

        let node = match node_row {
            Some(r) => Some(r.into_metadata()?),
            None => None,
        };
        let created_at = DateTime::parse_from_rfc3339(&created_at_str)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());

        changes.push(ChangeEntry {
            seq,
            node_id,
            change_type,
            rev,
            created_at,
            node,
        });
    }

    Ok(Json(ChangesResponse {
        changes,
        next_seq,
        has_more,
    }))
}

/// `POST /api/v1/nodes` — buat folder (atau file kosong).
pub async fn create_node(
    user: AuthUser,
    State(state): State<AppState>,
    Json(req): Json<CreateNodeRequest>,
) -> Result<Json<NodeMetadata>, AppError> {
    validate_node_name(&req.name).map_err(|e| AppError::BadRequest(e.to_string()))?;

    // Validasi parent_id bila bukan root
    if let Some(parent_id) = req.parent_id {
        let parent: Option<(i64, Option<String>)> =
            sqlx::query_as("SELECT is_dir, deleted_at FROM nodes WHERE id = ?")
                .bind(parent_id.to_string())
                .fetch_optional(&state.db)
                .await?;
        match parent {
            Some((1, None)) => {}
            _ => {
                return Err(AppError::NotFound(
                    "folder induk tidak ditemukan atau bukan folder".into(),
                ));
            }
        }
    }

    let node_id = Uuid::new_v4();
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let parent_str = req.parent_id.map(|u| u.to_string());

    let mut tx = state.db.begin().await?;
    let insert_res = sqlx::query(
        "INSERT INTO nodes
         (id, parent_id, name, is_dir, size, current_version, rev, created_by, modified_by, mtime)
         VALUES (?, ?, ?, ?, 0, 0, 1, ?, ?, ?)",
    )
    .bind(node_id.to_string())
    .bind(&parent_str)
    .bind(&req.name)
    .bind(if req.is_dir { 1 } else { 0 })
    .bind(user.user_id.to_string())
    .bind(user.user_id.to_string())
    .bind(&now_str)
    .execute(&mut *tx)
    .await;

    if let Err(err) = insert_res {
        if err.to_string().contains("UNIQUE") {
            return Err(AppError::Conflict(format!(
                "nama '{}' sudah ada di folder ini",
                req.name
            )));
        }
        return Err(err.into());
    }

    let change_res = sqlx::query(
        "INSERT INTO changes (node_id, change_type, rev, created_at) VALUES (?, 'create', 1, ?)",
    )
    .bind(node_id.to_string())
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;
    let seq = change_res.last_insert_rowid();

    let audit_path = format!("/{}", req.name);
    record_audit_tx(
        &mut tx,
        AuditEvent {
            user_id: Some(user.user_id),
            device_id: Some(user.device_id),
            ip: user.client_ip.as_deref(),
            action: "create",
            node_id: Some(node_id),
            path: Some(&audit_path),
            version: Some(0),
            size: Some(0),
            result: "success",
            detail: Some(if req.is_dir { "folder" } else { "file" }),
        },
    )
    .await?;

    tx.commit().await?;
    let _ = state.change_tx.send(seq);

    Ok(Json(NodeMetadata {
        id: node_id,
        parent_id: req.parent_id,
        name: req.name,
        is_dir: req.is_dir,
        size: 0,
        content_hash: None,
        current_version: 0,
        rev: 1,
        created_by: user.user_id,
        modified_by: user.user_id,
        mtime: now,
        deleted_at: None,
    }))
}

/// `PATCH /api/v1/nodes/{id}` — rename atau pindah folder dengan optimistic concurrency (`base_rev`).
pub async fn patch_node(
    user: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<PatchNodeRequest>,
) -> Result<Json<NodeMetadata>, AppError> {
    if let Some(ref new_name) = req.new_name {
        validate_node_name(new_name).map_err(|e| AppError::BadRequest(e.to_string()))?;
    }

    let existing: Option<NodeRow> = sqlx::query_as(
        "SELECT id, parent_id, name, is_dir, size, content_hash, current_version, rev,
                created_by, modified_by, mtime, deleted_at
         FROM nodes WHERE id = ? AND deleted_at IS NULL",
    )
    .bind(id.to_string())
    .fetch_optional(&state.db)
    .await?;

    let Some(row) = existing else {
        return Err(AppError::NotFound("node tidak ditemukan".into()));
    };

    if row.rev != req.base_rev {
        return Err(AppError::Conflict(format!(
            "revisi tidak cocok: server rev {}, client base_rev {}",
            row.rev, req.base_rev
        )));
    }

    let is_move = req.new_parent_id.is_some();
    let is_rename = req.new_name.is_some();
    let new_parent = match req.new_parent_id {
        Some(p) => {
            if p == id {
                return Err(AppError::BadRequest(
                    "tidak bisa memindahkan folder ke dalam dirinya sendiri".into(),
                ));
            }
            Some(p.to_string())
        }
        None => row.parent_id.clone(),
    };
    let new_name = req.new_name.unwrap_or_else(|| row.name.clone());
    let new_rev = row.rev + 1;
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let action = if is_move && !is_rename {
        "move"
    } else {
        "rename"
    };

    let mut tx = state.db.begin().await?;
    let update_res = sqlx::query(
        "UPDATE nodes
         SET parent_id = ?, name = ?, rev = ?, modified_by = ?, mtime = ?
         WHERE id = ? AND rev = ?",
    )
    .bind(&new_parent)
    .bind(&new_name)
    .bind(new_rev)
    .bind(user.user_id.to_string())
    .bind(&now_str)
    .bind(id.to_string())
    .bind(req.base_rev)
    .execute(&mut *tx)
    .await;

    match update_res {
        Ok(res) if res.rows_affected() == 0 => {
            return Err(AppError::Conflict("node telah diubah oleh pengguna lain".into()));
        }
        Err(err) if err.to_string().contains("UNIQUE") => {
            return Err(AppError::Conflict(format!(
                "nama '{new_name}' sudah ada di folder tujuan"
            )));
        }
        Err(err) => return Err(err.into()),
        Ok(_) => {}
    }

    let change_res = sqlx::query(
        "INSERT INTO changes (node_id, change_type, rev, created_at) VALUES (?, ?, ?, ?)",
    )
    .bind(id.to_string())
    .bind(action)
    .bind(new_rev)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;
    let seq = change_res.last_insert_rowid();

    let detail = format!("{} -> {}", row.name, new_name);
    let path_str = format!("/{new_name}");
    record_audit_tx(
        &mut tx,
        AuditEvent {
            user_id: Some(user.user_id),
            device_id: Some(user.device_id),
            ip: user.client_ip.as_deref(),
            action,
            node_id: Some(id),
            path: Some(&path_str),
            version: Some(row.current_version),
            size: Some(row.size),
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

/// `DELETE /api/v1/nodes/{id}` — soft delete ke tempat sampah (FR-V2).
pub async fn delete_node(
    user: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let existing: Option<(i64, i64, i64)> = sqlx::query_as(
        "SELECT rev, current_version, size FROM nodes WHERE id = ? AND deleted_at IS NULL",
    )
    .bind(id.to_string())
    .fetch_optional(&state.db)
    .await?;

    let Some((rev, current_version, size)) = existing else {
        return Err(AppError::NotFound("node tidak ditemukan".into()));
    };

    let full_path = resolve_node_path(&state.db, id).await;
    let new_rev = rev + 1;
    let now_str = Utc::now().to_rfc3339();

    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE nodes
         SET deleted_at = ?, deleted_by = ?, rev = ?, modified_by = ?, mtime = ?
         WHERE id = ?",
    )
    .bind(&now_str)
    .bind(user.user_id.to_string())
    .bind(new_rev)
    .bind(user.user_id.to_string())
    .bind(&now_str)
    .bind(id.to_string())
    .execute(&mut *tx)
    .await?;

    let change_res = sqlx::query(
        "INSERT INTO changes (node_id, change_type, rev, created_at) VALUES (?, 'delete', ?, ?)",
    )
    .bind(id.to_string())
    .bind(new_rev)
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
            action: "delete",
            node_id: Some(id),
            path: Some(&full_path),
            version: Some(current_version),
            size: Some(size),
            result: "success",
            detail: Some("soft delete ke tempat sampah"),
        },
    )
    .await?;

    tx.commit().await?;
    let _ = state.change_tx.send(seq);

    Ok(Json(serde_json::json!({
        "status": "deleted",
        "id": id,
        "rev": new_rev
    })))
}
