//! Konfigurasi server ArsipSync dari file TOML dan variabel lingkungan.
//! Rahasia (seperti JWT secret) selalu dibaca dari env agar tidak masuk ke repo.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
pub struct ServerConfig {
    #[serde(default = "default_listen_addr")]
    pub listen_addr: String,
    pub database_path: PathBuf,
    pub blob_dir: PathBuf,
    pub temp_upload_dir: PathBuf,
    #[serde(default = "default_log_dir")]
    pub log_dir: PathBuf,
    /// Batas ukuran file maksimal dalam byte (default D9: 2 GiB).
    #[serde(default = "default_max_file_size")]
    pub max_file_size_bytes: u64,
    /// Jumlah maksimal sesi upload aktif per user.
    #[serde(default = "default_max_uploads_per_user")]
    pub max_active_uploads_per_user: i64,
    #[serde(default)]
    pub retention: RetentionConfig,
    #[serde(default)]
    pub audit: AuditConfig,
    #[serde(default)]
    pub security: SecurityConfig,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RetentionConfig {
    /// Retensi tempat sampah dalam hari (default D8: 30 hari).
    #[serde(default = "default_trash_days")]
    pub trash_days: i64,
    /// Jumlah versi maksimal per file (default D8: 10 versi).
    #[serde(default = "default_max_versions")]
    pub max_versions_per_file: i64,
    /// Umur versi maksimal dalam hari (default D8: 90 hari).
    #[serde(default = "default_version_days")]
    pub max_version_days: i64,
    /// Umur sesi unggah yatim sebelum dibersihkan (default: 24 jam).
    #[serde(default = "default_orphan_upload_hours")]
    pub orphan_upload_hours: i64,
}

impl Default for RetentionConfig {
    fn default() -> Self {
        Self {
            trash_days: default_trash_days(),
            max_versions_per_file: default_max_versions(),
            max_version_days: default_version_days(),
            orphan_upload_hours: default_orphan_upload_hours(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct AuditConfig {
    /// Catat akses baca/unduh file ke audit log (default D10: false).
    #[serde(default)]
    pub log_reads: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SecurityConfig {
    /// Masa berlaku access token dalam detik (default FR-A2: 900 detik = 15 menit).
    #[serde(default = "default_access_token_ttl")]
    pub access_token_ttl_secs: i64,
    /// Batas gagal login sebelum dikunci sementara (FR-A5).
    #[serde(default = "default_max_login_attempts")]
    pub max_login_attempts: u32,
    /// Durasi jendela rate limit / penguncian sementara dalam detik.
    #[serde(default = "default_login_lockout_secs")]
    pub login_lockout_secs: u64,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            access_token_ttl_secs: default_access_token_ttl(),
            max_login_attempts: default_max_login_attempts(),
            login_lockout_secs: default_login_lockout_secs(),
        }
    }
}

fn default_listen_addr() -> String {
    "127.0.0.1:8080".to_string()
}
fn default_log_dir() -> PathBuf {
    PathBuf::from("./logs")
}
fn default_max_file_size() -> u64 {
    2 * 1024 * 1024 * 1024 // 2 GiB
}
fn default_max_uploads_per_user() -> i64 {
    16
}
fn default_trash_days() -> i64 {
    30
}
fn default_max_versions() -> i64 {
    10
}
fn default_version_days() -> i64 {
    90
}
fn default_orphan_upload_hours() -> i64 {
    24
}
fn default_access_token_ttl() -> i64 {
    900
}
fn default_max_login_attempts() -> u32 {
    5
}
fn default_login_lockout_secs() -> u64 {
    300
}

impl ServerConfig {
    pub fn load_from_file(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("gagal membaca file konfigurasi: {}", path.display()))?;
        let cfg: ServerConfig =
            toml::from_str(&raw).context("format file konfigurasi TOML tidak valid")?;
        Ok(cfg)
    }
}

/// Membaca JWT secret dari variabel lingkungan `ARSIPSYNC_JWT_SECRET`.
pub fn load_jwt_secret_from_env() -> Result<String> {
    let secret = std::env::var("ARSIPSYNC_JWT_SECRET")
        .context("variabel lingkungan ARSIPSYNC_JWT_SECRET wajib disetel")?;
    if secret.len() < 32 {
        anyhow::bail!("ARSIPSYNC_JWT_SECRET minimal 32 karakter demi keamanan");
    }
    Ok(secret)
}
