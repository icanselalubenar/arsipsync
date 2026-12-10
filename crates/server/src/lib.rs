//! Library inti `arsipsync-server` agar bisa dipanggil oleh binary utama maupun test integrasi.

pub mod audit;
pub mod auth;
pub mod cleanup;
pub mod config;
pub mod error;
pub mod events;
pub mod routes;
pub mod storage;

use crate::auth::LoginRateLimiter;
use crate::config::ServerConfig;
use crate::storage::BlobStorage;
use anyhow::Result;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::SqlitePool;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub storage: BlobStorage,
    pub config: Arc<ServerConfig>,
    pub jwt_secret: Arc<String>,
    pub invite_code: Option<Arc<String>>,
    pub login_limiter: Arc<LoginRateLimiter>,
    /// Broadcast channel kursor `seq` baru untuk push SSE (`/api/v1/events`).
    pub change_tx: broadcast::Sender<i64>,
}

/// Membuka koneksi SQLite dalam mode WAL (D5) dan menjalankan migrasi skema.
pub async fn init_database(db_path: &Path) -> Result<SqlitePool> {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let url = format!("sqlite://{}", db_path.display());
    let opts = SqliteConnectOptions::from_str(&url)?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(10)
        .connect_with(opts)
        .await?;

    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

/// Membangun `AppState` lengkap dari konfigurasi dan JWT secret.
pub async fn build_state(config: ServerConfig, jwt_secret: String) -> Result<AppState> {
    let db = init_database(&config.database_path).await?;
    let storage = BlobStorage::new(config.blob_dir.clone(), config.temp_upload_dir.clone()).await?;
    let login_limiter = LoginRateLimiter::new(
        config.security.max_login_attempts,
        config.security.login_lockout_secs,
    );
    let (change_tx, _) = broadcast::channel(1024);
    let invite_code = std::env::var("ARSIPSYNC_INVITE_CODE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(Arc::new);

    Ok(AppState {
        db,
        storage,
        config: Arc::new(config),
        jwt_secret: Arc::new(jwt_secret),
        invite_code,
        login_limiter: Arc::new(login_limiter),
        change_tx,
    })
}
