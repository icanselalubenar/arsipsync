//! Autentikasi Argon2id, JWT access token, refresh token hash, rate limiter login,
//! serta extractor Axum untuk endpoint terproteksi.

use crate::error::AppError;
use crate::AppState;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use arsipsync_common::protocol::UserRole;
use axum::extract::FromRequestParts;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use chrono::{Duration, Utc};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// Hash password baru memakai Argon2id (FR-A1).
pub fn hash_password(password: &str) -> Result<String, AppError> {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    let hash = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("gagal hash password: {e}")))?;
    Ok(hash.to_string())
}

/// Verifikasi password terhadap hash Argon2id tersimpan.
pub fn verify_password(password: &str, password_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(password_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Membuat refresh token acak 32 byte dalam format hex.
pub fn generate_refresh_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Hash refresh token memakai BLAKE3 sebelum disimpan di database.
pub fn hash_refresh_token(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessClaims {
    pub sub: String,       // user_id
    pub device_id: String, // device_id
    pub username: String,
    pub role: String,
    pub exp: usize,
    pub iat: usize,
}

/// Membuat JWT access token berumur pendek (default 15 menit).
pub fn create_access_token(
    user_id: Uuid,
    device_id: Uuid,
    username: &str,
    role: UserRole,
    secret: &str,
    ttl_secs: i64,
) -> Result<String, AppError> {
    let now = Utc::now();
    let exp = (now + Duration::seconds(ttl_secs)).timestamp() as usize;
    let claims = AccessClaims {
        sub: user_id.to_string(),
        device_id: device_id.to_string(),
        username: username.to_string(),
        role: role.as_str().to_string(),
        exp,
        iat: now.timestamp() as usize,
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| AppError::Internal(anyhow::anyhow!("gagal membuat JWT: {e}")))
}

/// Identitas pengguna yang sudah terautentikasi pada setiap request API.
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user_id: Uuid,
    pub device_id: Uuid,
    pub username: String,
    pub role: UserRole,
    pub client_ip: Option<String>,
}

/// Extractor khusus endpoint `/admin/*` yang mewajibkan peran `admin`.
#[derive(Debug, Clone)]
pub struct AdminUser(pub AuthUser);

/// Mengambil IP client dari header reverse proxy (`X-Forwarded-For` / `X-Real-IP`).
pub fn extract_client_ip(parts: &Parts) -> Option<String> {
    if let Some(xff) = parts.headers.get("x-forwarded-for") {
        if let Ok(val) = xff.to_str() {
            if let Some(first) = val.split(',').next() {
                let trimmed = first.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    if let Some(real_ip) = parts.headers.get("x-real-ip") {
        if let Ok(val) = real_ip.to_str() {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let auth_header = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| AppError::Unauthorized("header Authorization tidak ditemukan".into()))?;

        let token = auth_header
            .strip_prefix("Bearer ")
            .ok_or_else(|| AppError::Unauthorized("format Bearer token tidak valid".into()))?;

        let decoded = decode::<AccessClaims>(
            token,
            &DecodingKey::from_secret(state.jwt_secret.as_bytes()),
            &Validation::default(),
        )
        .map_err(|_| AppError::Unauthorized("token tidak valid atau sudah kedaluwarsa".into()))?;

        let user_id = Uuid::parse_str(&decoded.claims.sub)
            .map_err(|_| AppError::Unauthorized("sub token tidak valid".into()))?;
        let device_id = Uuid::parse_str(&decoded.claims.device_id)
            .map_err(|_| AppError::Unauthorized("device_id token tidak valid".into()))?;
        let role = UserRole::parse(&decoded.claims.role)
            .ok_or_else(|| AppError::Unauthorized("peran pengguna tidak valid".into()))?;

        // Pastikan akun masih aktif dan perangkat belum dicabut (FR-A4 & FR-A6).
        // Query ringan ini memastikan penonaktifan akun berlaku SEGERA.
        let active_check: Option<(i64, Option<String>)> = sqlx::query_as(
            "SELECT u.is_active, d.revoked_at
             FROM users u
             JOIN devices d ON d.user_id = u.id
             WHERE u.id = ? AND d.id = ?",
        )
        .bind(user_id.to_string())
        .bind(device_id.to_string())
        .fetch_optional(&state.db)
        .await?;

        match active_check {
            Some((1, None)) => {}
            _ => {
                return Err(AppError::Unauthorized(
                    "akun nonaktif atau perangkat telah dicabut".into(),
                ));
            }
        }

        Ok(AuthUser {
            user_id,
            device_id,
            username: decoded.claims.username,
            role,
            client_ip: extract_client_ip(parts),
        })
    }
}

impl FromRequestParts<AppState> for AdminUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let user = AuthUser::from_request_parts(parts, state).await?;
        if user.role != UserRole::Admin {
            return Err(AppError::Forbidden(
                "akses khusus administrator diperlukan".into(),
            ));
        }
        Ok(AdminUser(user))
    }
}

/// Pembatas percobaan login sederhana di memori (per IP dan per username, FR-A5).
#[derive(Debug)]
pub struct LoginRateLimiter {
    max_attempts: u32,
    window: StdDuration,
    attempts: Mutex<HashMap<String, Vec<Instant>>>,
}

impl LoginRateLimiter {
    pub fn new(max_attempts: u32, window_secs: u64) -> Self {
        Self {
            max_attempts,
            window: StdDuration::from_secs(window_secs),
            attempts: Mutex::new(HashMap::new()),
        }
    }

    /// Mengecek apakah kunci (misal "ip:1.2.3.4" atau "user:budi") sedang diblokir.
    pub fn check_allowed(&self, key: &str) -> Result<(), AppError> {
        let mut map = self.attempts.lock().expect("rate limiter mutex poisoned");
        let now = Instant::now();
        if let Some(list) = map.get_mut(key) {
            list.retain(|t| now.duration_since(*t) < self.window);
            if list.len() as u32 >= self.max_attempts {
                return Err(AppError::TooManyRequests(
                    "terlalu banyak percobaan login gagal; coba lagi beberapa menit lagi".into(),
                ));
            }
        }
        Ok(())
    }

    /// Mencatat satu percobaan login gagal.
    pub fn record_failure(&self, key: &str) {
        let mut map = self.attempts.lock().expect("rate limiter mutex poisoned");
        let now = Instant::now();
        let entry = map.entry(key.to_string()).or_default();
        entry.retain(|t| now.duration_since(*t) < self.window);
        entry.push(now);
    }

    /// Menghapus catatan gagal saat login berhasil.
    pub fn clear(&self, key: &str) {
        let mut map = self.attempts.lock().expect("rate limiter mutex poisoned");
        map.remove(key);
    }
}
