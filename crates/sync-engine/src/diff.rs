//! Logika diff antara change feed server dan state lokal, serta resolusi konflik (D7)
//! dan deteksi pola simpan Microsoft Office (temp -> rename).

use arsipsync_common::conflict::build_conflict_filename;
use arsipsync_common::protocol::{ChangeEntry, NodeMetadata};
use arsipsync_common::validation::is_ignored_temp_file;
use chrono::Utc;

/// Keputusan aksi lokal yang perlu diterapkan ke sistem file / cfapi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncAction {
    /// Buat atau perbarui placeholder dari metadata server.
    UpsertPlaceholder(NodeMetadata),
    /// Hapus placeholder lokal karena dihapus di server.
    RemoveLocal { node_id: uuid::Uuid },
    /// Abaikan perubahan karena sudah sinkron (rev sama atau lebih lama).
    Skip,
}

/// Menentukan aksi yang harus diambil client untuk satu entri change feed dari server.
pub fn plan_remote_change(
    entry: &ChangeEntry,
    local_rev: Option<i64>,
) -> SyncAction {
    if let Some(rev) = local_rev {
        if rev >= entry.rev {
            return SyncAction::Skip;
        }
    }

    match &entry.node {
        Some(node) if node.deleted_at.is_some() => SyncAction::RemoveLocal { node_id: node.id },
        Some(node) => SyncAction::UpsertPlaceholder(node.clone()),
        None => SyncAction::RemoveLocal {
            node_id: entry.node_id,
        },
    }
}

/// Menentukan nama file salinan konflik saat unggahan mendapat `409 Conflict` (D7).
pub fn resolve_conflict_copy_name(original_name: &str, user_display_name: &str) -> String {
    let today = Utc::now().date_naive();
    build_conflict_filename(original_name, user_display_name, today)
}

/// Mendeteksi apakah event rename lokal merupakan pola simpan atomik Microsoft Office
/// (mis. `~$temp.tmp` -> `Laporan.docx`). Jika sumber adalah file sementara yang diabaikan
/// dan target adalah file normal, maka ini diperlakukan sebagai `upload` (bukan `rename` server).
pub fn is_office_atomic_save_rename(old_name: &str, new_name: &str) -> bool {
    is_ignored_temp_file(old_name) && !is_ignored_temp_file(new_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn sample_node(rev: i64, deleted: bool) -> NodeMetadata {
        NodeMetadata {
            id: Uuid::new_v4(),
            parent_id: None,
            name: "Laporan.pptx".into(),
            is_dir: false,
            size: 1024,
            content_hash: Some("abc".into()),
            current_version: 1,
            rev,
            created_by: Uuid::new_v4(),
            modified_by: Uuid::new_v4(),
            mtime: Utc::now(),
            deleted_at: if deleted { Some(Utc::now()) } else { None },
        }
    }

    #[test]
    fn skips_already_applied_rev() {
        let node = sample_node(3, false);
        let entry = ChangeEntry {
            seq: 10,
            node_id: node.id,
            change_type: "upload".into(),
            rev: 3,
            created_at: Utc::now(),
            node: Some(node),
        };
        assert_eq!(plan_remote_change(&entry, Some(3)), SyncAction::Skip);
    }

    #[test]
    fn removes_soft_deleted_node() {
        let node = sample_node(4, true);
        let nid = node.id;
        let entry = ChangeEntry {
            seq: 11,
            node_id: nid,
            change_type: "delete".into(),
            rev: 4,
            created_at: Utc::now(),
            node: Some(node),
        };
        assert_eq!(
            plan_remote_change(&entry, Some(3)),
            SyncAction::RemoveLocal { node_id: nid }
        );
    }

    #[test]
    fn detects_office_save_pattern() {
        assert!(is_office_atomic_save_rename("ABCD1234.tmp", "Laporan.docx"));
        assert!(is_office_atomic_save_rename("~$Laporan.pptx", "Laporan.pptx"));
        assert!(!is_office_atomic_save_rename("Lama.docx", "Baru.docx"));
    }
}
