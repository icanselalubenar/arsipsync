//! Binary Fase 0 — Spike Proof-of-Concept Windows Cloud Files API (`cfapi-spike`).
//!
//! Tujuan (PRD Bagian 13 Fase 0):
//! Mendaftarkan sync root, membuat placeholder statis dari folder sumber lokal,
//! melayani `FETCH_DATA` (streaming 4 KB-aligned, mendukung file besar 1 GB+),
//! dan menguji *Free up space* di Windows 10 & Windows 11.

use anyhow::Result;
use arsipsync_cfapi_layer::{
    CloudFilesHandler, PlaceholderSpec, SyncRootConfig, SyncRootConnection,
    DEFAULT_MAX_PARALLEL_HYDRATIONS,
};
use clap::Parser;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Mutex;
use uuid::Uuid;

#[derive(Parser, Debug)]
#[command(name = "cfapi-spike", about = "Fase 0 Spike PoC Cloud Files API ArsipSync")]
struct Cli {
    /// Folder sync root yang akan muncul di File Explorer (wajib NTFS)
    #[arg(long)]
    sync_root: PathBuf,
    /// Folder berisi file contoh lokal untuk dilayani saat FETCH_DATA
    #[arg(long)]
    source_dir: PathBuf,
}

struct LocalSourceHandler {
    files: Mutex<HashMap<Uuid, PathBuf>>,
}

impl CloudFilesHandler for LocalSourceHandler {
    fn fetch_data(&self, node_id: Uuid, offset: u64, length: u64) -> Result<Vec<u8>> {
        let path = {
            let map = self.files.lock().unwrap();
            map.get(&node_id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("file sumber tidak ditemukan untuk {node_id}"))?
        };
        let mut f = File::open(&path)?;
        f.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; length as usize];
        let n = f.read(&mut buf)?;
        buf.truncate(n);
        tracing::info!(
            "FETCH_DATA {} offset={} len={} (terbaca {} byte)",
            path.display(),
            offset,
            length,
            n
        );
        Ok(buf)
    }

    fn on_delete(&self, relative_path: &str) -> Result<()> {
        tracing::info!("NOTIFY_DELETE: {relative_path}");
        Ok(())
    }

    fn on_rename(&self, old_rel_path: &str, new_rel_path: &str) -> Result<()> {
        tracing::info!("NOTIFY_RENAME: {old_rel_path} -> {new_rel_path}");
        Ok(())
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let cli = Cli::parse();

    let mut file_map = HashMap::new();
    let mut specs = Vec::new();

    for entry in std::fs::read_dir(&cli.source_dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.is_file() {
            let id = Uuid::new_v4();
            let name = entry.file_name().to_string_lossy().to_string();
            file_map.insert(id, entry.path());
            specs.push(PlaceholderSpec {
                node_id: id,
                relative_path: name,
                is_dir: false,
                file_size: meta.len(),
                modified_filetime: 0,
            });
        }
    }

    let cfg = SyncRootConfig {
        sync_root_id: "ArsipSync!Spike".into(),
        display_name: "ArsipSync (Spike)".into(),
        root_path: cli.sync_root.clone(),
        max_parallel_hydrations: DEFAULT_MAX_PARALLEL_HYDRATIONS,
    };

    let handler = LocalSourceHandler {
        files: Mutex::new(file_map),
    };

    let conn = SyncRootConnection::register_and_connect(&cfg, handler)?;
    conn.create_placeholders(&specs)?;

    tracing::info!(
        "Spike aktif dengan {} placeholder di {}. Buka File Explorer untuk menguji, tekan Ctrl+C untuk keluar.",
        specs.len(),
        cli.sync_root.display()
    );

    tokio::signal::ctrl_c().await?;
    drop(conn);
    SyncRootConnection::unregister_sync_root(&cli.sync_root)?;
    tracing::info!("Sync root spike dilepas dengan aman.");
    Ok(())
}
