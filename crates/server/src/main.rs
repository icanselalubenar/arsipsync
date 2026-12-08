//! Entrypoint binary `arsipsync-server`.

use anyhow::Result;
use arsipsync_server::cleanup::spawn_cleanup_job;
use arsipsync_server::config::{load_jwt_secret_from_env, ServerConfig};
use arsipsync_server::routes::build_router;
use arsipsync_server::build_state;
use clap::Parser;
use std::path::PathBuf;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(name = "arsipsync-server", about = "Server arsip cloud ArsipSync")]
struct Cli {
    /// Path file konfigurasi TOML
    #[arg(short, long, default_value = "server.toml")]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let config = ServerConfig::load_from_file(&cli.config)?;
    let jwt_secret = load_jwt_secret_from_env()?;

    // Inisialisasi log terstruktur (stdout + file dengan rotasi harian)
    std::fs::create_dir_all(&config.log_dir)?;
    let file_appender = tracing_appender::rolling::daily(&config.log_dir, "arsipsync-server.log");
    let (non_blocking, _guard) = tracing_appender::non_blocking(file_appender);

    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(tracing_subscriber::fmt::layer())
        .with(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(non_blocking))
        .init();

    let listen_addr = config.listen_addr.clone();
    let retention = config.retention.clone();

    let state = build_state(config, jwt_secret).await?;
    spawn_cleanup_job(state.db.clone(), retention);

    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind(&listen_addr).await?;
    tracing::info!("arsipsync-server aktif di http://{listen_addr} (gunakan HTTPS di reverse proxy)");

    axum::serve(listener, app).await?;
    Ok(())
}
