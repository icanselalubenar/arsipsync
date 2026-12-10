//! Entrypoint aplikasi `arsipsync-client` untuk **Windows 10/11** (Cloud Files API + System Tray)
//! dan **macOS 15 Sequoia** (Folder Sync dua arah 100% Rust + Menu Bar + Keychain + LaunchAgent).
//!
//! Perintah:
//! - `arsipsync-client login --server https://arsip.contoh.org --username budi`
//! - `arsipsync-client run` (mode default)
//! - `arsipsync-client unregister-sync-root` (khusus uninstaller Windows)

use anyhow::Result;
use arsipsync_cfapi_layer::{
    CloudFilesHandler, PlaceholderSpec, SyncRootConfig, SyncRootConnection,
};
use arsipsync_client::config::ClientConfig;
use arsipsync_client::credentials::{load_refresh_token, save_refresh_token};
use arsipsync_client::gui_login::run_interactive_gui_login;
use arsipsync_client::startup::{acquire_single_instance_lock, set_auto_start};
use arsipsync_client::tray::{show_user_notification, status_tooltip_id, ActivityLog};
use arsipsync_client::watcher::{start_watcher, LocalFsEvent, SelfChangeTracker};
use arsipsync_common::protocol::NodeMetadata;
use arsipsync_sync_engine::api_client::{ApiClient, TokenPair};
use arsipsync_sync_engine::engine::{SyncEngine, SyncPlatform, SyncStatus};
use arsipsync_sync_engine::queue::LocalDebouncer;
use arsipsync_sync_engine::state_db::StateDb;
use clap::{Parser, Subcommand};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

#[derive(Parser, Debug)]
#[command(name = "arsipsync-client", about = "Client sinkronisasi ArsipSync (Windows & macOS)")]
struct Cli {
    #[command(subcommand)]
    command: Option<ClientCommand>,
}

#[derive(Subcommand, Debug)]
enum ClientCommand {
    /// Login pertama kali dan simpan refresh token di Windows Credential Manager / macOS Keychain
    Login {
        #[arg(long)]
        server: String,
        #[arg(long)]
        username: String,
        #[arg(long)]
        sync_root: Option<PathBuf>,
    },
    /// Jalankan layanan sinkronisasi di latar belakang (default)
    Run,
    /// Lepas pendaftaran sync root dengan aman saat uninstall Windows (tidak menghapus file lokal)
    UnregisterSyncRoot,
}

/// Memindai folder lokal saat startup agar file/folder yang ditaruh sebelum aplikasi dibuka ikut diunggah.
async fn enqueue_existing_local_files(sync_root: &Path, state_db: &StateDb) {
    let mut stack = vec![sync_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let fname = entry.file_name().to_string_lossy().to_string();
            if arsipsync_common::validation::is_ignored_temp_file(&fname)
                || fname.ends_with(".arsipsync.part")
            {
                continue;
            }
            let Ok(rel) = path.strip_prefix(sync_root) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if rel_str.is_empty() {
                continue;
            }
            if path.is_dir() {
                if matches!(state_db.find_by_rel_path(&rel_str).await, Ok(None)) {
                    let _ = state_db.enqueue_op("mkdir", &rel_str, None, None).await;
                }
                stack.push(path);
            } else if path.is_file() {
                if matches!(state_db.find_by_rel_path(&rel_str).await, Ok(None)) {
                    let _ = state_db.enqueue_op("upload", &rel_str, None, None).await;
                }
            }
        }
    }
}

/// Menghitung hash BLAKE3 file lokal untuk menghindari unduhan ulang jika isi sudah sama.
fn hash_local_file(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hasher.finalize().to_hex().to_string())
}

/// Penghubung `SyncEngine` ke Windows Cloud Files API (placeholder) atau Folder Sync macOS/Linux.
struct DesktopPlatform {
    sync_root: PathBuf,
    conn: Option<Arc<SyncRootConnection>>,
    api: ApiClient,
    runtime: tokio::runtime::Handle,
    self_tracker: SelfChangeTracker,
    activity: ActivityLog,
}

impl SyncPlatform for DesktopPlatform {
    fn create_or_update_placeholder(&self, rel_path: &str, node: &NodeMetadata) -> Result<()> {
        self.self_tracker.mark_self_write(rel_path);

        // Mode Windows Cloud Files API (placeholder on-demand)
        if let Some(ref conn) = self.conn {
            conn.upsert_placeholder(&PlaceholderSpec {
                node_id: node.id,
                relative_path: rel_path.to_string(),
                is_dir: node.is_dir,
                file_size: node.size.max(0) as u64,
                modified_filetime: 0,
            })?;
            self.activity
                .push(format!("Diperbarui dari server: {rel_path}"));
            return Ok(());
        }

        // Mode macOS 15 / Linux Folder Sync dua arah penuh (100% Rust)
        let full = self.sync_root.join(rel_path);
        if node.is_dir {
            std::fs::create_dir_all(&full)?;
        } else {
            // Lewati unduh jika file lokal sudah punya hash BLAKE3 identik
            if let Some(ref remote_hash) = node.content_hash {
                if full.exists() && hash_local_file(&full).as_deref() == Some(remote_hash.as_str())
                {
                    return Ok(());
                }
            }
            let api = self.api.clone();
            let node_id = node.id;
            let dest = full.clone();
            self.runtime
                .block_on(async move { api.download_file_to_path(node_id, &dest).await })?;
        }
        self.activity
            .push(format!("Disinkronkan dari server: {rel_path}"));
        Ok(())
    }

    fn delete_placeholder(&self, rel_path: &str) -> Result<()> {
        self.self_tracker.mark_self_write(rel_path);
        let full = self.sync_root.join(rel_path);
        if full.is_dir() {
            let _ = std::fs::remove_dir_all(&full);
        } else if full.exists() {
            let _ = std::fs::remove_file(&full);
        }
        self.activity.push(format!("Dihapus dari server: {rel_path}"));
        Ok(())
    }

    fn notify_conflict(&self, original_path: &str, conflict_path: &str) {
        let msg = format!(
            "File '{original_path}' juga diubah dari perangkat lain. Perubahan Anda disimpan sebagai '{conflict_path}'."
        );
        self.activity.push(format!("KONFLIK: {msg}"));
        show_user_notification("Konflik File ArsipSync", &msg);
    }
}

struct ApiCloudHandler {
    api: ApiClient,
    runtime: tokio::runtime::Handle,
    state_db: StateDb,
}

impl CloudFilesHandler for ApiCloudHandler {
    fn fetch_data(&self, node_id: Uuid, offset: u64, length: u64) -> Result<Vec<u8>> {
        let api = self.api.clone();
        let bytes = self
            .runtime
            .block_on(async move { api.download_range(node_id, offset, length).await })?;
        Ok(bytes.to_vec())
    }

    fn on_delete(&self, relative_path: &str) -> Result<()> {
        let db = self.state_db.clone();
        let rel = relative_path.to_string();
        self.runtime.block_on(async move {
            if let Some(rec) = db.find_by_rel_path(&rel).await? {
                db.enqueue_op("delete", &rel, None, Some(rec.node_id)).await?;
            }
            Ok(())
        })
    }

    fn on_rename(&self, old_rel_path: &str, new_rel_path: &str) -> Result<()> {
        let db = self.state_db.clone();
        let old_p = old_rel_path.to_string();
        let new_p = new_rel_path.to_string();
        self.runtime.block_on(async move {
            if let Some(rec) = db.find_by_rel_path(&old_p).await? {
                db.enqueue_op("rename", &old_p, Some(&new_p), Some(rec.node_id))
                    .await?;
            }
            Ok(())
        })
    }
}

fn init_logging() -> Result<tracing_appender::non_blocking::WorkerGuard> {
    let log_dir = ClientConfig::app_data_dir().join("logs");
    std::fs::create_dir_all(&log_dir)?;
    let appender = tracing_appender::rolling::daily(&log_dir, "arsipsync-client.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(appender);
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(tracing_subscriber::fmt::layer())
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(non_blocking),
        )
        .init();
    Ok(guard)
}

async fn run_sync_loop(
    cfg: ClientConfig,
    paused: Arc<AtomicBool>,
    activity: ActivityLog,
    mut shutdown_rx: tokio::sync::oneshot::Receiver<()>,
) -> Result<()> {
    std::fs::create_dir_all(&cfg.sync_root_path)?;
    let refresh_token = load_refresh_token(&cfg.username)?;

    let api = ApiClient::new(&cfg.server_url)?;
    api.set_tokens(TokenPair {
        access_token: String::new(),
        refresh_token,
    })
    .await;

    match api.refresh_tokens().await {
        Ok(new_pair) => {
            let _ = save_refresh_token(&cfg.username, &new_pair.refresh_token);
        }
        Err(err) => {
            tracing::warn!("Memulai dalam mode offline (refresh token tertunda): {err}");
        }
    }

    let state_db = StateDb::open(&ClientConfig::app_data_dir().join("state.db")).await?;
    let self_tracker = SelfChangeTracker::default();

    // Hubungkan Cloud Files API jika berjalan di Windows; di macOS otomatis None -> Folder Sync
    let cf_cfg = SyncRootConfig {
        sync_root_id: format!("ArsipSync!{}", cfg.username),
        display_name: "ArsipSync".into(),
        root_path: cfg.sync_root_path.clone(),
        max_parallel_hydrations: cfg.max_parallel_hydrations,
    };
    let cf_handler = ApiCloudHandler {
        api: api.clone(),
        runtime: tokio::runtime::Handle::current(),
        state_db: state_db.clone(),
    };
    let cf_conn = SyncRootConnection::register_and_connect(&cf_cfg, cf_handler)
        .ok()
        .map(Arc::new);

    let platform = Arc::new(DesktopPlatform {
        sync_root: cfg.sync_root_path.clone(),
        conn: cf_conn,
        api: api.clone(),
        runtime: tokio::runtime::Handle::current(),
        self_tracker: self_tracker.clone(),
        activity: activity.clone(),
    });
    let engine = Arc::new(SyncEngine::new(
        cfg.sync_root_path.clone(),
        cfg.display_name.clone(),
        api.clone(),
        state_db.clone(),
        platform,
    ));

    // Mulai SSE push listener untuk update cepat <= 5 detik (FR-S6 Fase 3)
    let (sse_tx, mut sse_rx) = mpsc::unbounded_channel();
    api.spawn_sse_listener(sse_tx);

    // Mulai watcher perubahan lokal (FSEvents di macOS, ReadDirectoryChangesW di Windows)
    let (fs_tx, mut fs_rx) = mpsc::unbounded_channel();
    let _watcher = start_watcher(cfg.sync_root_path.clone(), self_tracker, fs_tx)?;

    // Tarik perubahan awal dari server, lalu antrekan file lokal yang belum tercatat di server
    if let Err(err) = engine.pull_changes().await {
        tracing::warn!("sinkronisasi awal tertunda: {err}");
    }
    enqueue_existing_local_files(&cfg.sync_root_path, &state_db).await;

    tracing::info!("{}", status_tooltip_id(SyncStatus::Synced));
    activity.push("ArsipSync aktif dan siap menyinkronkan.".into());

    let mut debouncer = LocalDebouncer::new(3);
    let mut poll_tick = tokio::time::interval(Duration::from_secs(cfg.poll_interval_secs));
    let mut queue_tick = tokio::time::interval(Duration::from_secs(1));

    loop {
        tokio::select! {
            Some(ev) = fs_rx.recv() => {
                match ev {
                    LocalFsEvent::CreatedDir(rel) => {
                        let _ = state_db.enqueue_op("mkdir", &rel, None, None).await;
                    }
                    LocalFsEvent::Modified(rel) => {
                        debouncer.mark_dirty(rel);
                    }
                    LocalFsEvent::Deleted(rel) => {
                        if let Ok(Some(rec)) = state_db.find_by_rel_path(&rel).await {
                            let _ = state_db.enqueue_op("delete", &rel, None, Some(rec.node_id)).await;
                        }
                    }
                    LocalFsEvent::Renamed { old_rel, new_rel } => {
                        if let Ok(Some(rec)) = state_db.find_by_rel_path(&old_rel).await {
                            let _ = state_db
                                .enqueue_op("rename", &old_rel, Some(&new_rel), Some(rec.node_id))
                                .await;
                        } else {
                            debouncer.mark_dirty(new_rel);
                        }
                    }
                }
            }
            Some(()) = sse_rx.recv() => {
                if !paused.load(Ordering::SeqCst) {
                    if let Ok(n) = engine.pull_changes().await {
                        if n > 0 {
                            tracing::info!("SSE: menerapkan {n} perubahan baru");
                        }
                    }
                }
            }
            _ = queue_tick.tick() => {
                for rel in debouncer.drain_ready() {
                    let _ = state_db.enqueue_op("upload", &rel, None, None).await;
                }
                if !paused.load(Ordering::SeqCst) {
                    match engine.process_next_queued_op().await {
                        Ok(true) => {
                            let msg = "Perubahan lokal berhasil diunggah ke server.";
                            tracing::info!("{msg}");
                            activity.push(msg.into());
                        }
                        Ok(false) => {}
                        Err(err) => {
                            tracing::warn!("antrean sync tertunda (akan dicoba ulang): {err}");
                            activity.push(format!("Tertunda: {err}"));
                        }
                    }
                }
            }
            _ = poll_tick.tick() => {
                if !paused.load(Ordering::SeqCst) {
                    match engine.pull_changes().await {
                        Ok(n) if n > 0 => tracing::info!("polling: menerapkan {n} perubahan"),
                        Ok(_) => {}
                        Err(err) => {
                            tracing::warn!("gagal menarik change feed (offline?): {err}");
                        }
                    }
                }
            }
            _ = &mut shutdown_rx => {
                tracing::info!("ArsipSync berhenti atas permintaan menu tray.");
                break;
            }
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("ArsipSync client berhenti dengan aman.");
                break;
            }
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let _log_guard = init_logging()?;
    // Abaikan argumen internal `-psn_*` yang kadang diteruskan Finder macOS saat klik dua kali .app
    let filtered_args = std::env::args().filter(|a| !a.starts_with("-psn_"));
    let cli = Cli::parse_from(filtered_args);
    let cfg_path = ClientConfig::default_config_path();

    match cli.command.unwrap_or(ClientCommand::Run) {
        ClientCommand::Login {
            server,
            username,
            sync_root,
        } => {
            let rt = tokio::runtime::Runtime::new()?;
            rt.block_on(async move {
                print!("Kata sandi untuk {username}: ");
                io::stdout().flush()?;
                let mut password = String::new();
                io::stdin().read_line(&mut password)?;
                let password = password.trim();

                let device_name = std::env::var("COMPUTERNAME")
                    .or_else(|_| std::env::var("HOSTNAME"))
                    .unwrap_or_else(|_| {
                        if cfg!(target_os = "macos") {
                            "Mac-macOS15".to_string()
                        } else {
                            "PC-Windows".to_string()
                        }
                    });

                let api = ApiClient::new(&server)?;
                let login_resp = api.login(&username, password, &device_name).await?;

                save_refresh_token(&username, &login_resp.refresh_token)?;

                let cfg = ClientConfig {
                    server_url: server,
                    username: login_resp.user.username,
                    display_name: login_resp.user.display_name,
                    device_name,
                    sync_root_path: sync_root.unwrap_or_else(ClientConfig::default_sync_root),
                    auto_start: true,
                    poll_interval_secs: 25,
                    max_parallel_hydrations: 3,
                };
                cfg.save(&cfg_path)?;

                if let Ok(exe) = std::env::current_exe() {
                    let _ = set_auto_start(cfg.auto_start, &exe);
                }

                println!(
                    "Login berhasil! Folder sinkronisasi: {}",
                    cfg.sync_root_path.display()
                );
                Ok(())
            })
        }
        ClientCommand::UnregisterSyncRoot => {
            let root = ClientConfig::load(&cfg_path)
                .map(|c| c.sync_root_path)
                .unwrap_or_else(|_| ClientConfig::default_sync_root());
            SyncRootConnection::unregister_sync_root(&root)?;
            println!(
                "Sync root {} berhasil dilepas. File lokal Anda tetap aman.",
                root.display()
            );
            Ok(())
        }
        ClientCommand::Run => {
            if !acquire_single_instance_lock() {
                tracing::warn!("ArsipSync sudah berjalan (single instance).");
                return Ok(());
            }

            // Plug-and-play: jika belum ada config.toml ATAU token belum tersimpan di Keychain/Credential Manager,
            // tampilkan popup login / pendaftaran otomatis (Kode Undangan Kantor) tanpa perlu Terminal.
            let cfg = match ClientConfig::load(&cfg_path) {
                Ok(existing) if load_refresh_token(&existing.username).is_ok() => existing,
                Ok(existing) => {
                    let Some(new_cfg) = run_interactive_gui_login(
                        &cfg_path,
                        Some(&existing.server_url),
                        Some(&existing.username),
                    )? else {
                        return Ok(());
                    };
                    new_cfg
                }
                Err(_) => {
                    let Some(new_cfg) = run_interactive_gui_login(&cfg_path, None, None)? else {
                        return Ok(());
                    };
                    new_cfg
                }
            };

            let paused = Arc::new(AtomicBool::new(false));
            let activity = ActivityLog::default();
            let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

            // Di macOS, AppKit mewajibkan event loop Menu Bar berjalan di main thread,
            // sehingga Tokio sync runtime dijalankan di background thread.
            #[cfg(target_os = "macos")]
            {
                let sync_root = cfg.sync_root_path.clone();
                let username = cfg.username.clone();
                let cfg_path_tray = cfg_path.clone();
                let paused_bg = paused.clone();
                let activity_bg = activity.clone();
                std::thread::spawn(move || {
                    let rt = tokio::runtime::Runtime::new().expect("gagal init tokio runtime");
                    if let Err(err) = rt.block_on(run_sync_loop(cfg, paused_bg, activity_bg.clone(), shutdown_rx)) {
                        let msg = format!("Sinkronisasi berhenti: {err}");
                        tracing::error!("sync loop macOS berhenti dengan error: {err:?}");
                        activity_bg.push(msg.clone());
                        show_user_notification("ArsipSync Perlu Login Ulang", &msg);
                    }
                });
                arsipsync_client::tray::run_macos_menubar_loop(
                    sync_root,
                    username,
                    cfg_path_tray,
                    paused,
                    activity,
                    shutdown_tx,
                );
                Ok(())
            }

            // Di Windows & Linux, Tokio runtime berjalan di main thread; tray Windows di thread terpisah.
            #[cfg(not(target_os = "macos"))]
            {
                #[cfg(windows)]
                arsipsync_client::tray::spawn_windows_tray(
                    cfg.sync_root_path.clone(),
                    cfg.username.clone(),
                    cfg_path.clone(),
                    paused.clone(),
                    activity.clone(),
                    shutdown_tx,
                );
                #[cfg(not(windows))]
                let _ = shutdown_tx;

                let rt = tokio::runtime::Runtime::new()?;
                rt.block_on(run_sync_loop(cfg, paused, activity, shutdown_rx))
            }
        }
    }
}
