//! Endpoint autentikasi: login, refresh token, dan logout.

use crate::audit::{record_audit_pool, record_audit_tx, AuditEvent};
use crate::auth::{
    create_access_token, generate_refresh_token, hash_password, hash_refresh_token,
    verify_password, AuthUser,
};
use crate::error::AppError;
use crate::AppState;
use arsipsync_common::protocol::{
    LoginRequest, LoginResponse, LogoutRequest, RefreshRequest, RefreshResponse,
    RegisterStaffRequest, UserRole,
    UserSummary,
};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Utc};
use uuid::Uuid;

fn ip_from_headers(headers: &HeaderMap) -> Option<String> {
    if let Some(val) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if let Some(first) = val.split(',').next() {
            let trimmed = first.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// `POST /api/v1/auth/login`
pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Result<Json<LoginResponse>, AppError> {
    let ip = ip_from_headers(&headers);
    let user_key = format!("user:{}", req.username.to_ascii_lowercase());
    let ip_key = ip.as_ref().map(|v| format!("ip:{v}"));

    // Periksa rate limit per akun dan per IP (FR-A5)
    state.login_limiter.check_allowed(&user_key)?;
    if let Some(ref k) = ip_key {
        state.login_limiter.check_allowed(k)?;
    }

    let row: Option<(String, String, String, String, String, i64, String)> = sqlx::query_as(
        "SELECT id, username, display_name, password_hash, role, is_active, created_at
         FROM users WHERE username = ?",
    )
    .bind(req.username.trim())
    .fetch_optional(&state.db)
    .await?;

    let Some((id_str, username, display_name, password_hash, role_str, is_active, created_at_str)) =
        row
    else {
        state.login_limiter.record_failure(&user_key);
        if let Some(ref k) = ip_key {
            state.login_limiter.record_failure(k);
        }
        let _ = record_audit_pool(
            &state.db,
            AuditEvent {
                user_id: None,
                device_id: None,
                ip: ip.as_deref(),
                action: "login_failed",
                node_id: None,
                path: None,
                version: None,
                size: None,
                result: "failure",
                detail: Some("username tidak ditemukan"),
            },
        )
        .await;
        return Err(AppError::Unauthorized(
            "username atau kata sandi salah".into(),
        ));
    };

    let user_id = Uuid::parse_str(&id_str)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("user id tidak valid: {e}")))?;

    if is_active != 1 || !verify_password(&req.password, &password_hash) {
        state.login_limiter.record_failure(&user_key);
        if let Some(ref k) = ip_key {
            state.login_limiter.record_failure(k);
        }
        let _ = record_audit_pool(
            &state.db,
            AuditEvent {
                user_id: Some(user_id),
                device_id: None,
                ip: ip.as_deref(),
                action: "login_failed",
                node_id: None,
                path: None,
                version: None,
                size: None,
                result: "failure",
                detail: Some(if is_active != 1 {
                    "akun nonaktif"
                } else {
                    "kata sandi salah"
                }),
            },
        )
        .await;
        return Err(AppError::Unauthorized(
            "username atau kata sandi salah".into(),
        ));
    }

    // Login berhasil — bersihkan catatan gagal
    state.login_limiter.clear(&user_key);
    if let Some(ref k) = ip_key {
        state.login_limiter.clear(k);
    }

    let role = UserRole::parse(&role_str).unwrap_or(UserRole::Staff);
    let device_id = Uuid::new_v4();
    let refresh_token = generate_refresh_token();
    let refresh_hash = hash_refresh_token(&refresh_token);
    let now = Utc::now();

    let device_name = if req.device_name.trim().is_empty() {
        "Perangkat Windows".to_string()
    } else {
        req.device_name.trim().to_string()
    };

    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO devices (id, user_id, name, refresh_token_hash, last_seen_at, last_ip)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(device_id.to_string())
    .bind(user_id.to_string())
    .bind(&device_name)
    .bind(&refresh_hash)
    .bind(now.to_rfc3339())
    .bind(&ip)
    .execute(&mut *tx)
    .await?;

    record_audit_tx(
        &mut tx,
        AuditEvent {
            user_id: Some(user_id),
            device_id: Some(device_id),
            ip: ip.as_deref(),
            action: "login",
            node_id: None,
            path: None,
            version: None,
            size: None,
            result: "success",
            detail: Some(&device_name),
        },
    )
    .await?;
    tx.commit().await?;

    let ttl = state.config.security.access_token_ttl_secs;
    let access_token =
        create_access_token(user_id, device_id, &username, role, &state.jwt_secret, ttl)?;

    let created_at = DateTime::parse_from_rfc3339(&created_at_str)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or(now);

    Ok(Json(LoginResponse {
        access_token,
        refresh_token,
        expires_in_secs: ttl,
        user: UserSummary {
            id: user_id,
            username,
            display_name,
            role,
            is_active: true,
            created_at,
        },
        device_id,
    }))
}

/// `POST /api/v1/auth/refresh`
pub async fn refresh(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RefreshRequest>,
) -> Result<Json<RefreshResponse>, AppError> {
    let ip = ip_from_headers(&headers);
    let old_hash = hash_refresh_token(&req.refresh_token);

    let row: Option<(String, String, String, String, i64, Option<String>)> = sqlx::query_as(
        "SELECT d.id, u.id, u.username, u.role, u.is_active, d.revoked_at
         FROM devices d
         JOIN users u ON u.id = d.user_id
         WHERE d.refresh_token_hash = ?",
    )
    .bind(&old_hash)
    .fetch_optional(&state.db)
    .await?;

    let Some((device_id_str, user_id_str, username, role_str, is_active, revoked_at)) = row else {
        return Err(AppError::Unauthorized("refresh token tidak valid".into()));
    };

    if is_active != 1 || revoked_at.is_some() {
        return Err(AppError::Unauthorized(
            "akun nonaktif atau perangkat telah dicabut".into(),
        ));
    }

    let device_id = Uuid::parse_str(&device_id_str)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("device id tidak valid: {e}")))?;
    let user_id = Uuid::parse_str(&user_id_str)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("user id tidak valid: {e}")))?;
    let role = UserRole::parse(&role_str).unwrap_or(UserRole::Staff);

    // Rotasi refresh token agar token lama tidak bisa dipakai ulang
    let new_refresh = generate_refresh_token();
    let new_hash = hash_refresh_token(&new_refresh);
    sqlx::query(
        "UPDATE devices SET refresh_token_hash = ?, last_seen_at = ?, last_ip = ? WHERE id = ?",
    )
    .bind(&new_hash)
    .bind(Utc::now().to_rfc3339())
    .bind(&ip)
    .bind(&device_id_str)
    .execute(&state.db)
    .await?;

    let ttl = state.config.security.access_token_ttl_secs;
    let access_token =
        create_access_token(user_id, device_id, &username, role, &state.jwt_secret, ttl)?;

    Ok(Json(RefreshResponse {
        access_token,
        refresh_token: new_refresh,
        expires_in_secs: ttl,
    }))
}

/// `POST /api/v1/auth/logout`
pub async fn logout(
    user: AuthUser,
    State(state): State<AppState>,
    Json(req): Json<LogoutRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let hash = hash_refresh_token(&req.refresh_token);
    let now = Utc::now().to_rfc3339();

    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE devices SET revoked_at = ? WHERE id = ? OR refresh_token_hash = ?",
    )
    .bind(&now)
    .bind(user.device_id.to_string())
    .bind(&hash)
    .execute(&mut *tx)
    .await?;

    record_audit_tx(
        &mut tx,
        AuditEvent {
            user_id: Some(user.user_id),
            device_id: Some(user.device_id),
            ip: user.client_ip.as_deref(),
            action: "logout",
            node_id: None,
            path: None,
            version: None,
            size: None,
            result: "success",
            detail: None,
        },
    )
    .await?;
    tx.commit().await?;

    Ok(Json(serde_json::json!({ "status": "logged_out" })))
}


/// `POST /api/v1/auth/register` — Pendaftaran mandiri akun `staff` memakai Kode Undangan Kantor.
pub async fn register_staff(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RegisterStaffRequest>,
) -> Result<Json<LoginResponse>, AppError> {
    let ip = ip_from_headers(&headers);
    let ip_key = ip.as_ref().map(|v| format!("reg_ip:{v}"));
    if let Some(ref k) = ip_key {
        state.login_limiter.check_allowed(k)?;
    }

    let Some(expected_code) = state.invite_code.as_deref() else {
        return Err(AppError::Forbidden(
            "pendaftaran mandiri belum diaktifkan di server (setel ARSIPSYNC_INVITE_CODE)".into(),
        ));
    };

    if req.invite_code.trim() != expected_code.as_str() {
        if let Some(ref k) = ip_key {
            state.login_limiter.record_failure(k);
        }
        return Err(AppError::Unauthorized(
            "kode undangan kantor salah".into(),
        ));
    }

    let username = req.username.trim().to_string();
    if username.len() < 3
        || username.len() > 32
        || !username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(AppError::BadRequest(
            "username harus 3-32 karakter (huruf, angka, titik, garis bawah, atau tanda hubung)"
                .into(),
        ));
    }
    if req.password.len() < 8 {
        return Err(AppError::BadRequest(
            "kata sandi minimal 8 karakter".into(),
        ));
    }

    let existing: Option<(String,)> =
        sqlx::query_as("SELECT id FROM users WHERE LOWER(username) = LOWER(?)")
            .bind(&username)
            .fetch_optional(&state.db)
            .await?;
    if existing.is_some() {
        return Err(AppError::Conflict(
            "username sudah terdaftar; kosongkan Kode Undangan untuk masuk dengan akun Anda".into(),
        ));
    }

    if let Some(ref k) = ip_key {
        state.login_limiter.clear(k);
    }

    let display_name = if req.display_name.trim().is_empty() {
        username.clone()
    } else {
        req.display_name.trim().to_string()
    };
    let password_hash = hash_password(&req.password)?;
    let user_id = Uuid::new_v4();
    let device_id = Uuid::new_v4();
    let refresh_token = generate_refresh_token();
    let refresh_hash = hash_refresh_token(&refresh_token);
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let device_name = if req.device_name.trim().is_empty() {
        "Perangkat Staff".to_string()
    } else {
        req.device_name.trim().to_string()
    };

    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO users (id, username, display_name, password_hash, role, is_active, created_at)
         VALUES (?, ?, ?, ?, 'staff', 1, ?)",
    )
    .bind(user_id.to_string())
    .bind(&username)
    .bind(&display_name)
    .bind(&password_hash)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO devices (id, user_id, name, refresh_token_hash, last_seen_at, last_ip)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(device_id.to_string())
    .bind(user_id.to_string())
    .bind(&device_name)
    .bind(&refresh_hash)
    .bind(&now_str)
    .bind(&ip)
    .execute(&mut *tx)
    .await?;

    record_audit_tx(
        &mut tx,
        AuditEvent {
            user_id: Some(user_id),
            device_id: Some(device_id),
            ip: ip.as_deref(),
            action: "register_staff",
            node_id: None,
            path: None,
            version: None,
            size: None,
            result: "success",
            detail: Some(&device_name),
        },
    )
    .await?;
    tx.commit().await?;

    let ttl = state.config.security.access_token_ttl_secs;
    let access_token = create_access_token(
        user_id,
        device_id,
        &username,
        UserRole::Staff,
        &state.jwt_secret,
        ttl,
    )?;

    Ok(Json(LoginResponse {
        access_token,
        refresh_token,
        expires_in_secs: ttl,
        user: UserSummary {
            id: user_id,
            username,
            display_name,
            role: UserRole::Staff,
            is_active: true,
            created_at: now,
        },
        device_id,
    }))
}
