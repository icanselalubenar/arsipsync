//! Endpoint khusus administrator: kelola akun, kelola perangkat, serta telusuri & ekspor audit log.

use crate::audit::{csv_escape, record_audit_tx, AuditEvent};
use crate::auth::{hash_password, AdminUser};
use crate::error::AppError;
use crate::AppState;
use arsipsync_common::protocol::{
    AuditLogEntry, CreateUserRequest, DeviceInfo, UpdateUserRequest, UserRole, UserSummary,
};
use axum::extract::{Path, Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid;

/// `GET /api/v1/admin/users`
pub async fn list_users(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<UserSummary>>, AppError> {
    let rows: Vec<(String, String, String, String, i64, String)> = sqlx::query_as(
        "SELECT id, username, display_name, role, is_active, created_at
         FROM users ORDER BY username ASC",
    )
    .fetch_all(&state.db)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for (id, username, display_name, role, is_active, created_at) in rows {
        out.push(UserSummary {
            id: Uuid::parse_str(&id).unwrap_or_default(),
            username,
            display_name,
            role: UserRole::parse(&role).unwrap_or(UserRole::Staff),
            is_active: is_active != 0,
            created_at: DateTime::parse_from_rfc3339(&created_at)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now()),
        });
    }
    Ok(Json(out))
}

/// `POST /api/v1/admin/users`
pub async fn create_user(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Json(req): Json<CreateUserRequest>,
) -> Result<Json<UserSummary>, AppError> {
    let username = req.username.trim().to_string();
    if username.len() < 3 || req.password.len() < 8 {
        return Err(AppError::BadRequest(
            "username minimal 3 karakter dan kata sandi minimal 8 karakter".into(),
        ));
    }

    let user_id = Uuid::new_v4();
    let password_hash = hash_password(&req.password)?;
    let now = Utc::now();
    let now_str = now.to_rfc3339();

    let mut tx = state.db.begin().await?;
    let res = sqlx::query(
        "INSERT INTO users (id, username, display_name, password_hash, role, is_active, created_at)
         VALUES (?, ?, ?, ?, ?, 1, ?)",
    )
    .bind(user_id.to_string())
    .bind(&username)
    .bind(req.display_name.trim())
    .bind(&password_hash)
    .bind(req.role.as_str())
    .bind(&now_str)
    .execute(&mut *tx)
    .await;

    if let Err(err) = res {
        if err.to_string().contains("UNIQUE") {
            return Err(AppError::Conflict(format!(
                "username '{username}' sudah digunakan"
            )));
        }
        return Err(err.into());
    }

    let detail = format!("buat user {} ({})", username, req.role.as_str());
    record_audit_tx(
        &mut tx,
        AuditEvent {
            user_id: Some(admin.user_id),
            device_id: Some(admin.device_id),
            ip: admin.client_ip.as_deref(),
            action: "user_created",
            node_id: None,
            path: None,
            version: None,
            size: None,
            result: "success",
            detail: Some(&detail),
        },
    )
    .await?;

    tx.commit().await?;

    Ok(Json(UserSummary {
        id: user_id,
        username,
        display_name: req.display_name.trim().to_string(),
        role: req.role,
        is_active: true,
        created_at: now,
    }))
}

/// `PATCH /api/v1/admin/users/{id}` — nonaktifkan akun (cabut semua token), reset password, ubah role.
pub async fn update_user(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Path(target_id): Path<Uuid>,
    Json(req): Json<UpdateUserRequest>,
) -> Result<Json<UserSummary>, AppError> {
    let existing: Option<(String, String, String, i64, String)> = sqlx::query_as(
        "SELECT username, display_name, role, is_active, created_at FROM users WHERE id = ?",
    )
    .bind(target_id.to_string())
    .fetch_optional(&state.db)
    .await?;

    let Some((username, cur_display, cur_role, cur_active, created_at_str)) = existing else {
        return Err(AppError::NotFound("akun pengguna tidak ditemukan".into()));
    };

    let new_display = req.display_name.unwrap_or(cur_display);
    let new_role = req
        .role
        .map(|r| r.as_str().to_string())
        .unwrap_or(cur_role);
    let new_active = req
        .is_active
        .map(|b| if b { 1 } else { 0 })
        .unwrap_or(cur_active);
    let now_str = Utc::now().to_rfc3339();

    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE users SET display_name = ?, role = ?, is_active = ? WHERE id = ?")
        .bind(&new_display)
        .bind(&new_role)
        .bind(new_active)
        .bind(target_id.to_string())
        .execute(&mut *tx)
        .await?;

    // Jika akun dinonaktifkan -> cabut semua perangkat segera (FR-A4)
    if new_active == 0 && cur_active == 1 {
        sqlx::query("UPDATE devices SET revoked_at = ? WHERE user_id = ? AND revoked_at IS NULL")
            .bind(&now_str)
            .bind(target_id.to_string())
            .execute(&mut *tx)
            .await?;

        let detail = format!("nonaktifkan akun {username}");
        record_audit_tx(
            &mut tx,
            AuditEvent {
                user_id: Some(admin.user_id),
                device_id: Some(admin.device_id),
                ip: admin.client_ip.as_deref(),
                action: "user_disabled",
                node_id: None,
                path: None,
                version: None,
                size: None,
                result: "success",
                detail: Some(&detail),
            },
        )
        .await?;
    }

    // Jika reset password diminta -> update hash Argon2id & cabut semua sesi perangkat lama
    if let Some(ref new_pw) = req.new_password {
        if new_pw.len() < 8 {
            return Err(AppError::BadRequest(
                "kata sandi baru minimal 8 karakter".into(),
            ));
        }
        let pw_hash = hash_password(new_pw)?;
        sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
            .bind(&pw_hash)
            .bind(target_id.to_string())
            .execute(&mut *tx)
            .await?;

        sqlx::query("UPDATE devices SET revoked_at = ? WHERE user_id = ? AND revoked_at IS NULL")
            .bind(&now_str)
            .bind(target_id.to_string())
            .execute(&mut *tx)
            .await?;

        let detail = format!("reset password akun {username}");
        record_audit_tx(
            &mut tx,
            AuditEvent {
                user_id: Some(admin.user_id),
                device_id: Some(admin.device_id),
                ip: admin.client_ip.as_deref(),
                action: "password_reset",
                node_id: None,
                path: None,
                version: None,
                size: None,
                result: "success",
                detail: Some(&detail),
            },
        )
        .await?;
    }

    tx.commit().await?;

    Ok(Json(UserSummary {
        id: target_id,
        username,
        display_name: new_display,
        role: UserRole::parse(&new_role).unwrap_or(UserRole::Staff),
        is_active: new_active != 0,
        created_at: DateTime::parse_from_rfc3339(&created_at_str)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
    }))
}

/// `GET /api/v1/admin/devices`
pub async fn list_devices(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<DeviceInfo>>, AppError> {
    let rows: Vec<(String, String, String, String, String, Option<String>, Option<String>)> =
        sqlx::query_as(
            "SELECT d.id, d.user_id, u.username, d.name, d.last_seen_at, d.last_ip, d.revoked_at
             FROM devices d
             JOIN users u ON u.id = d.user_id
             ORDER BY d.last_seen_at DESC",
        )
        .fetch_all(&state.db)
        .await?;

    let mut out = Vec::with_capacity(rows.len());
    for (id, user_id, username, name, last_seen, last_ip, revoked_at) in rows {
        out.push(DeviceInfo {
            id: Uuid::parse_str(&id).unwrap_or_default(),
            user_id: Uuid::parse_str(&user_id).unwrap_or_default(),
            username,
            name,
            last_seen_at: DateTime::parse_from_rfc3339(&last_seen)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now()),
            last_ip,
            revoked_at: revoked_at.and_then(|s| {
                DateTime::parse_from_rfc3339(&s)
                    .ok()
                    .map(|d| d.with_timezone(&Utc))
            }),
        });
    }
    Ok(Json(out))
}

/// `POST /api/v1/admin/devices/{id}/revoke`
pub async fn revoke_device(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(device_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let res = sqlx::query("UPDATE devices SET revoked_at = ? WHERE id = ?")
        .bind(Utc::now().to_rfc3339())
        .bind(device_id.to_string())
        .execute(&state.db)
        .await?;

    if res.rows_affected() == 0 {
        return Err(AppError::NotFound("perangkat tidak ditemukan".into()));
    }

    Ok(Json(serde_json::json!({
        "status": "revoked",
        "device_id": device_id
    })))
}

#[derive(Debug, Deserialize)]
pub struct AuditQuery {
    pub user: Option<String>,
    pub action: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub path: Option<String>,
    #[serde(default = "default_audit_format")]
    pub format: String,
    #[serde(default = "default_audit_limit")]
    pub limit: i64,
}

fn default_audit_format() -> String {
    "json".to_string()
}
fn default_audit_limit() -> i64 {
    500
}

/// `GET /api/v1/admin/audit?user=&action=&from=&to=&path=&format=json|csv`
pub async fn query_audit(
    _admin: AdminUser,
    State(state): State<AppState>,
    Query(q): Query<AuditQuery>,
) -> Result<Response, AppError> {
    let limit = q.limit.clamp(1, 10_000);
    let path_like = q.path.as_ref().map(|p| format!("%{p}%"));

    let rows: Vec<(
        i64,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<i64>,
        String,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT a.id, a.ts_utc, a.user_id, u.username, a.device_id, a.ip, a.action,
                a.node_id, a.path, a.version, a.size, a.result, a.detail
         FROM audit_log a
         LEFT JOIN users u ON u.id = a.user_id
         WHERE (? IS NULL OR u.username = ?)
           AND (? IS NULL OR a.action = ?)
           AND (? IS NULL OR a.ts_utc >= ?)
           AND (? IS NULL OR a.ts_utc <= ?)
           AND (? IS NULL OR a.path LIKE ?)
         ORDER BY a.id DESC
         LIMIT ?",
    )
    .bind(&q.user)
    .bind(&q.user)
    .bind(&q.action)
    .bind(&q.action)
    .bind(&q.from)
    .bind(&q.from)
    .bind(&q.to)
    .bind(&q.to)
    .bind(&path_like)
    .bind(&path_like)
    .bind(limit)
    .fetch_all(&state.db)
    .await?;

    let mut entries = Vec::with_capacity(rows.len());
    for (
        id,
        ts_utc,
        user_id,
        username,
        device_id,
        ip,
        action,
        node_id,
        path,
        version,
        size,
        result,
        detail,
    ) in rows
    {
        entries.push(AuditLogEntry {
            id,
            ts_utc: DateTime::parse_from_rfc3339(&ts_utc)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now()),
            user_id: user_id.and_then(|s| Uuid::parse_str(&s).ok()),
            username,
            device_id: device_id.and_then(|s| Uuid::parse_str(&s).ok()),
            ip,
            action,
            node_id: node_id.and_then(|s| Uuid::parse_str(&s).ok()),
            path,
            version,
            size,
            result,
            detail,
        });
    }

    if q.format.eq_ignore_ascii_case("csv") {
        let mut csv = String::from(
            "id,ts_utc,username,device_id,ip,action,node_id,path,version,size,result,detail\n",
        );
        for e in &entries {
            csv.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{},{},{}\n",
                e.id,
                e.ts_utc.to_rfc3339(),
                csv_escape(e.username.as_deref().unwrap_or("")),
                e.device_id.map(|u| u.to_string()).unwrap_or_default(),
                csv_escape(e.ip.as_deref().unwrap_or("")),
                csv_escape(&e.action),
                e.node_id.map(|u| u.to_string()).unwrap_or_default(),
                csv_escape(e.path.as_deref().unwrap_or("")),
                e.version.map(|v| v.to_string()).unwrap_or_default(),
                e.size.map(|s| s.to_string()).unwrap_or_default(),
                csv_escape(&e.result),
                csv_escape(e.detail.as_deref().unwrap_or("")),
            ));
        }
        return Ok((
            [
                (CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    CONTENT_DISPOSITION,
                    "attachment; filename=\"arsipsync-audit.csv\"",
                ),
            ],
            csv,
        )
            .into_response());
    }

    Ok(Json(entries).into_response())
}
