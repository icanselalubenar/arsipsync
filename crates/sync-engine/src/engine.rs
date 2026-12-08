//! Orkestrator `SyncEngine` yang platform-independen.
//! Berkomunikasi dengan lapisan Explorer melalui trait `SyncPlatform`.

use crate::api_client::ApiClient;
use crate::diff::{plan_remote_change, resolve_conflict_copy_name, SyncAction};
use crate::queue::is_file_readable;
use crate::state_db::{LocalNodeRecord, StateDb};
use anyhow::Result;
use arsipsync_common::protocol::NodeMetadata;
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

/// Status sinkronisasi yang ditampilkan di ikon system tray (FR-U1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStatus {
    Synced,
    Syncing,
    Offline,
    Paused,
    Error,
}

/// Kontrak antara `sync-engine` dan lapisan sistem file/Explorer (`cfapi-layer` di Windows).
pub trait SyncPlatform: Send + Sync {
    fn create_or_update_placeholder(&self, rel_path: &str, node: &NodeMetadata) -> Result<()>;
    fn delete_placeholder(&self, rel_path: &str) -> Result<()>;
    fn notify_conflict(&self, original_path: &str, conflict_path: &str);
}

pub struct SyncEngine {
    pub sync_root: PathBuf,
    pub user_display_name: String,
    pub api: ApiClient,
    pub state_db: StateDb,
    pub platform: Arc<dyn SyncPlatform>,
}

impl SyncEngine {
    pub fn new(
        sync_root: PathBuf,
        user_display_name: String,
        api: ApiClient,
        state_db: StateDb,
        platform: Arc<dyn SyncPlatform>,
    ) -> Self {
        Self {
            sync_root,
            user_display_name,
            api,
            state_db,
            platform,
        }
    }

    /// Menarik change feed dari server dan menerapkannya menjadi placeholder lokal.
    pub async fn pull_changes(&self) -> Result<usize> {
        let mut cursor = self.state_db.get_cursor().await?;
        let mut applied = 0usize;

        loop {
            let feed = self.api.get_changes(cursor, 500).await?;
            for entry in &feed.changes {
                let existing = self.state_db.find_by_id(entry.node_id).await?;
                let local_rev = existing.as_ref().map(|r| r.rev);

                match plan_remote_change(entry, local_rev) {
                    SyncAction::Skip => {}
                    SyncAction::RemoveLocal { node_id } => {
                        if let Some(rec) = existing {
                            let _ = self.platform.delete_placeholder(&rec.rel_path);
                            self.state_db.remove_node(node_id).await?;
                            applied += 1;
                        }
                    }
                    SyncAction::UpsertPlaceholder(node) => {
                        let rel_path = self.compute_rel_path(&node).await?;
                        // Jika node sebelumnya ada di path berbeda (rename/move dari perangkat lain),
                        // bersihkan placeholder lama terlebih dahulu.
                        if let Some(ref prev) = existing {
                            if !prev.rel_path.eq_ignore_ascii_case(&rel_path) {
                                let _ = self.platform.delete_placeholder(&prev.rel_path);
                            }
                        }
                        self.platform.create_or_update_placeholder(&rel_path, &node)?;
                        self.state_db
                            .upsert_node(&LocalNodeRecord {
                                node_id: node.id,
                                parent_id: node.parent_id,
                                rel_path,
                                is_dir: node.is_dir,
                                size: node.size,
                                version: node.current_version,
                                rev: node.rev,
                                content_hash: node.content_hash.clone(),
                            })
                            .await?;
                        applied += 1;
                    }
                }
            }

            if feed.next_seq > cursor {
                cursor = feed.next_seq;
                self.state_db.set_cursor(cursor).await?;
            }
            if !feed.has_more {
                break;
            }
        }

        Ok(applied)
    }

    /// Memproses satu item dari antrean operasi lokal persisten (`pending_ops`).
    pub async fn process_next_queued_op(&self) -> Result<bool> {
        let Some(op) = self.state_db.next_pending_op().await? else {
            return Ok(false);
        };

        let result: Result<()> = match op.op_type.as_str() {
            "mkdir" => {
                let (parent_id, name) = self.split_parent_and_name(&op.rel_path).await?;
                let node = self.api.create_dir(parent_id, &name).await?;
                self.state_db
                    .upsert_node(&LocalNodeRecord {
                        node_id: node.id,
                        parent_id: node.parent_id,
                        rel_path: op.rel_path.clone(),
                        is_dir: true,
                        size: 0,
                        version: 0,
                        rev: node.rev,
                        content_hash: None,
                    })
                    .await?;
                Ok(())
            }
            "upload" => {
                let full_path = self.sync_root.join(&op.rel_path);
                if !full_path.exists() {
                    return self.state_db.complete_op(op.id).await.map(|_| true);
                }
                if !is_file_readable(&full_path) {
                    anyhow::bail!("file masih terkunci aplikasi lain, akan dicoba ulang");
                }

                let existing = self.state_db.find_by_rel_path(&op.rel_path).await?;
                let base_version = existing.as_ref().map(|r| r.version).unwrap_or(0);
                let (parent_id, name) = self.split_parent_and_name(&op.rel_path).await?;

                match self
                    .api
                    .upload_file_chunked(
                        &self.state_db,
                        &op.rel_path,
                        parent_id,
                        &name,
                        &full_path,
                        base_version,
                    )
                    .await?
                {
                    Some(node) => {
                        self.state_db
                            .upsert_node(&LocalNodeRecord {
                                node_id: node.id,
                                parent_id: node.parent_id,
                                rel_path: op.rel_path.clone(),
                                is_dir: false,
                                size: node.size,
                                version: node.current_version,
                                rev: node.rev,
                                content_hash: node.content_hash.clone(),
                            })
                            .await?;
                        Ok(())
                    }
                    None => {
                        // 409 Conflict -> unggah sebagai salinan konflik sesuai D7!
                        let conflict_name =
                            resolve_conflict_copy_name(&name, &self.user_display_name);
                        let conflict_rel = match op.rel_path.rfind('/') {
                            Some(idx) => format!("{}/{}", &op.rel_path[..idx], conflict_name),
                            None => conflict_name.clone(),
                        };
                        if let Some(conflict_node) = self
                            .api
                            .upload_file_chunked(
                                &self.state_db,
                                &conflict_rel,
                                parent_id,
                                &conflict_name,
                                &full_path,
                                0,
                            )
                            .await?
                        {
                            self.state_db
                                .upsert_node(&LocalNodeRecord {
                                    node_id: conflict_node.id,
                                    parent_id: conflict_node.parent_id,
                                    rel_path: conflict_rel.clone(),
                                    is_dir: false,
                                    size: conflict_node.size,
                                    version: conflict_node.current_version,
                                    rev: conflict_node.rev,
                                    content_hash: conflict_node.content_hash.clone(),
                                })
                                .await?;
                            self.platform.notify_conflict(&op.rel_path, &conflict_rel);
                        }
                        Ok(())
                    }
                }
            }
            "rename" => {
                if let (Some(node_id), Some(target)) = (op.node_id, op.target_rel_path.as_deref()) {
                    if let Some(existing) = self.state_db.find_by_id(node_id).await? {
                        let (new_parent, new_name) = self.split_parent_and_name(target).await?;
                        let updated = self
                            .api
                            .patch_node(node_id, new_parent, Some(new_name), existing.rev)
                            .await?;
                        self.state_db
                            .upsert_node(&LocalNodeRecord {
                                node_id: updated.id,
                                parent_id: updated.parent_id,
                                rel_path: target.to_string(),
                                is_dir: updated.is_dir,
                                size: updated.size,
                                version: updated.current_version,
                                rev: updated.rev,
                                content_hash: updated.content_hash.clone(),
                            })
                            .await?;
                    }
                }
                Ok(())
            }
            "delete" => {
                if let Some(node_id) = op.node_id {
                    self.api.delete_node(node_id).await?;
                    self.state_db.remove_node(node_id).await?;
                }
                Ok(())
            }
            other => {
                tracing::warn!("operasi tidak dikenal di antrean: {other}");
                Ok(())
            }
        };

        match result {
            Ok(()) => {
                self.state_db.complete_op(op.id).await?;
                Ok(true)
            }
            Err(err) => {
                self.state_db.mark_op_failed(op.id, &err.to_string()).await?;
                Err(err)
            }
        }
    }

    async fn compute_rel_path(&self, node: &NodeMetadata) -> Result<String> {
        if let Some(pid) = node.parent_id {
            if let Some(parent_rec) = self.state_db.find_by_id(pid).await? {
                return Ok(format!("{}/{}", parent_rec.rel_path, node.name));
            }
        }
        Ok(node.name.clone())
    }

    async fn split_parent_and_name(&self, rel_path: &str) -> Result<(Option<Uuid>, String)> {
        let normalized = rel_path.replace('\\', "/");
        if let Some(idx) = normalized.rfind('/') {
            let parent_path = &normalized[..idx];
            let name = normalized[idx + 1..].to_string();
            let parent_id = self
                .state_db
                .find_by_rel_path(parent_path)
                .await?
                .map(|r| r.node_id);
            Ok((parent_id, name))
        } else {
            Ok((None, normalized))
        }
    }
}
