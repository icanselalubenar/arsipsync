//! Watcher perubahan lokal pada folder sync root memakai crate `notify` (FSEvents di macOS,
//! ReadDirectoryChangesW di Windows).
//! - Mengabaikan file sementara (FR-S10) dan `.arsipsync.part`.
//! - Mengabaikan perubahan yang dipicu oleh ArsipSync sendiri (`SelfChangeTracker`).
//! - Mendeteksi pola simpan atomik Office (temp -> rename) agar diperlakukan sebagai `Modified`.
//! - Di macOS/Linux juga menangkap event `Deleted` dan `Renamed` agar sinkronisasi dua arah penuh.

use anyhow::Result;
use arsipsync_common::validation::is_ignored_temp_file;
use arsipsync_sync_engine::diff::is_office_atomic_save_rename;
use notify::event::{ModifyKind, RenameMode};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum LocalFsEvent {
    Modified(String),
    CreatedDir(String),
    Deleted(String),
    Renamed { old_rel: String, new_rel: String },
}

/// Melacak path yang baru saja ditulis/dihapus oleh ArsipSync sendiri (selama 5 detik)
/// agar watcher tidak memicu loop unggah ulang yang tidak perlu (Bagian 9).
#[derive(Clone, Default)]
pub struct SelfChangeTracker {
    entries: Arc<Mutex<HashMap<String, Instant>>>,
}

impl SelfChangeTracker {
    pub fn mark_self_write(&self, rel_path: &str) {
        let mut map = self.entries.lock().unwrap();
        map.insert(rel_path.to_ascii_lowercase(), Instant::now());
    }

    pub fn is_self_triggered(&self, rel_path: &str) -> bool {
        let mut map = self.entries.lock().unwrap();
        let now = Instant::now();
        map.retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(5));
        map.contains_key(&rel_path.to_ascii_lowercase())
    }
}

fn is_internal_or_temp(fname: &str) -> bool {
    is_ignored_temp_file(fname) || fname.ends_with(".arsipsync.part")
}

/// Memulai pemantauan folder lokal `sync_root` dan mengirim event terfilter ke channel Tokio.
pub fn start_watcher(
    sync_root: PathBuf,
    self_tracker: SelfChangeTracker,
    tx: mpsc::UnboundedSender<LocalFsEvent>,
) -> Result<RecommendedWatcher> {
    let root_for_cb = std::fs::canonicalize(&sync_root).unwrap_or_else(|_| sync_root.clone());
    let mut watcher = RecommendedWatcher::new(
        move |res: notify::Result<Event>| {
            let Ok(event) = res else { return };

            // Tangani event rename (baik pola simpan Office maupun rename biasa di macOS/Linux)
            if matches!(event.kind, EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
                && event.paths.len() == 2
            {
                let old_name = event.paths[0]
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                let new_name = event.paths[1]
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");

                if is_office_atomic_save_rename(old_name, new_name) {
                    if let Some(rel) = relative_clean(&root_for_cb, &event.paths[1]) {
                        if !self_tracker.is_self_triggered(&rel) {
                            let _ = tx.send(LocalFsEvent::Modified(rel));
                        }
                    }
                    return;
                }

                if !is_internal_or_temp(old_name) && !is_internal_or_temp(new_name) {
                    if let (Some(old_rel), Some(new_rel)) = (
                        relative_clean(&root_for_cb, &event.paths[0]),
                        relative_clean(&root_for_cb, &event.paths[1]),
                    ) {
                        if !self_tracker.is_self_triggered(&new_rel) {
                            let _ = tx.send(LocalFsEvent::Renamed { old_rel, new_rel });
                        }
                    }
                    return;
                }
            }

            // Tangani penghapusan file/folder lokal (penting untuk folder sync di macOS)
            if matches!(event.kind, EventKind::Remove(_)) {
                for path in event.paths {
                    let Some(rel) = relative_clean(&root_for_cb, &path) else {
                        continue;
                    };
                    if self_tracker.is_self_triggered(&rel) {
                        continue;
                    }
                    if let Some(fname) = path.file_name().and_then(|s| s.to_str()) {
                        if is_internal_or_temp(fname) {
                            continue;
                        }
                    }
                    let _ = tx.send(LocalFsEvent::Deleted(rel));
                }
                return;
            }

            for path in event.paths {
                let Some(rel) = relative_clean(&root_for_cb, &path) else {
                    continue;
                };
                if self_tracker.is_self_triggered(&rel) {
                    continue;
                }
                if let Some(fname) = path.file_name().and_then(|s| s.to_str()) {
                    if is_internal_or_temp(fname) {
                        continue;
                    }
                }
                if path.is_dir() {
                    let _ = tx.send(LocalFsEvent::CreatedDir(rel));
                } else if path.is_file() {
                    let _ = tx.send(LocalFsEvent::Modified(rel));
                }
            }
        },
        Config::default(),
    )?;

    watcher.watch(&sync_root, RecursiveMode::Recursive)?;
    Ok(watcher)
}

fn relative_clean(root: &Path, full: &Path) -> Option<String> {
    let rel_buf = if let Ok(r) = full.strip_prefix(root) {
        r.to_path_buf()
    } else if let Ok(canon) = std::fs::canonicalize(full) {
        canon.strip_prefix(root).ok()?.to_path_buf()
    } else {
        return None;
    };
    let rel = rel_buf.as_path();
    let s = rel.to_string_lossy().replace('\\', "/");
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}
