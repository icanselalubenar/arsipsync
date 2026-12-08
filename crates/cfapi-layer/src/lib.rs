//! Pembungkus aman di atas Windows Cloud Files API (`cfapi`).
//! Kode pemanggilan Windows API (`unsafe`) diisolasi di `windows_cfapi.rs` dengan `#[cfg(windows)]`.
//! Di Linux/macOS, modul ini menyediakan stub aman agar workspace tetap bisa di-build dan dites.

use anyhow::Result;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[cfg(windows)]
pub mod windows_cfapi;

/// Ukuran blok penyelarasan wajib `CfExecute` (`TRANSFER_DATA`): 4 KiB.
pub const CFAPI_ALIGNMENT: u64 = 4096;

/// Batas default unduhan hydration paralel untuk mencegah *hydration storm* (Bagian 9).
pub const DEFAULT_MAX_PARALLEL_HYDRATIONS: usize = 3;

/// Status pin file/folder sesuai menu klik kanan Windows Explorer (FR-S9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinMode {
    /// *Always keep on this device* — simpan lokal secara permanen.
    AlwaysKeepLocal,
    /// *Free up space* — kembalikan menjadi placeholder ringan (dehydrate).
    FreeUpSpace,
}

/// Informasi satu placeholder yang akan dibuat atau diperbarui di Explorer.
#[derive(Debug, Clone)]
pub struct PlaceholderSpec {
    pub node_id: Uuid,
    pub relative_path: String,
    pub is_dir: bool,
    pub file_size: u64,
    /// Waktu modifikasi dalam Windows FILETIME (100-nanosecond intervals sejak 1601-01-01).
    pub modified_filetime: i64,
}

/// Callback yang dipanggil oleh `cfapi-layer` ketika Explorer meminta data atau melaporkan aksi user.
pub trait CloudFilesHandler: Send + Sync + 'static {
    /// Dipanggil saat `FETCH_DATA`: unduh/baca rentang byte `[offset .. offset + length)`.
    fn fetch_data(&self, node_id: Uuid, offset: u64, length: u64) -> Result<Vec<u8>>;
    /// Dipanggil saat user menghapus placeholder di Explorer (`NOTIFY_DELETE`).
    fn on_delete(&self, relative_path: &str) -> Result<()>;
    /// Dipanggil saat user me-rename/memindahkan placeholder di Explorer (`NOTIFY_RENAME`).
    fn on_rename(&self, old_rel_path: &str, new_rel_path: &str) -> Result<()>;
}

/// Menyelaraskan `(offset, length)` ke kelipatan 4 KiB sesuai aturan Cloud Files API,
/// kecuali bila mencapai akhir file (`file_size`).
pub fn align_4kb_range(offset: u64, length: u64, file_size: u64) -> (u64, u64) {
    if file_size == 0 || offset >= file_size {
        return (offset, 0);
    }
    let aligned_start = (offset / CFAPI_ALIGNMENT) * CFAPI_ALIGNMENT;
    let raw_end = offset.saturating_add(length).min(file_size);
    let aligned_end = if raw_end == file_size {
        file_size
    } else {
        raw_end.div_ceil(CFAPI_ALIGNMENT) * CFAPI_ALIGNMENT
    }
    .min(file_size);

    (aligned_start, aligned_end.saturating_sub(aligned_start))
}

/// Konfigurasi koneksi sync root Cloud Files.
#[derive(Debug, Clone)]
pub struct SyncRootConfig {
    pub sync_root_id: String,
    pub display_name: String,
    pub root_path: PathBuf,
    pub max_parallel_hydrations: usize,
}

/// Handle aktif koneksi sync root. Saat di-drop, koneksi diputus dengan aman.
pub struct SyncRootConnection {
    pub root_path: PathBuf,
    #[cfg(windows)]
    inner: windows_cfapi::WindowsSyncRootHandle,
}

impl SyncRootConnection {
    /// Mendaftarkan folder sebagai sync root dan menghubungkan callback cfapi.
    pub fn register_and_connect<H: CloudFilesHandler>(
        cfg: &SyncRootConfig,
        handler: H,
    ) -> Result<Self> {
        #[cfg(windows)]
        {
            let inner = windows_cfapi::register_and_connect(cfg, handler)?;
            Ok(Self {
                root_path: cfg.root_path.clone(),
                inner,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (cfg, handler);
            anyhow::bail!("Cloud Files API hanya tersedia di Windows 10 (1809+) dan Windows 11")
        }
    }

    /// Membuat placeholder baru atau memperbarui metadata placeholder yang sudah ada (`CfUpdatePlaceholder`).
    pub fn upsert_placeholder(&self, spec: &PlaceholderSpec) -> Result<()> {
        #[cfg(windows)]
        {
            let full = self.root_path.join(spec.relative_path.replace('/', "\\"));
            if full.exists() {
                self.inner.update_placeholder(&full, spec)
            } else {
                self.inner.create_placeholders(std::slice::from_ref(spec))
            }
        }
        #[cfg(not(windows))]
        {
            let _ = spec;
            Ok(())
        }
    }

    /// Membuat banyak placeholder sekaligus (efisien untuk sinkronisasi awal 5.000+ file).
    pub fn create_placeholders(&self, specs: &[PlaceholderSpec]) -> Result<()> {
        #[cfg(windows)]
        {
            self.inner.create_placeholders(specs)
        }
        #[cfg(not(windows))]
        {
            let _ = specs;
            Ok(())
        }
    }

    /// Mengatur status *Always keep on this device* atau *Free up space* pada file/folder (FR-S9).
    pub fn set_pin_mode(&self, relative_path: &str, mode: PinMode) -> Result<()> {
        #[cfg(windows)]
        {
            let full = self.root_path.join(relative_path.replace('/', "\\"));
            windows_cfapi::set_pin_mode(&full, mode)
        }
        #[cfg(not(windows))]
        {
            let _ = (relative_path, mode);
            Ok(())
        }
    }

    /// Membatalkan pendaftaran sync root dengan aman tanpa menghapus file lokal pengguna.
    pub fn unregister_sync_root(root_path: &Path) -> Result<()> {
        #[cfg(windows)]
        {
            windows_cfapi::unregister_sync_root(root_path)
        }
        #[cfg(not(windows))]
        {
            let _ = root_path;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_middle_range_to_4kb() {
        let (start, len) = align_4kb_range(100, 5000, 100_000);
        assert_eq!(start, 0);
        assert_eq!(len, 8192);
    }

    #[test]
    fn allows_unaligned_end_at_eof() {
        let (start, len) = align_4kb_range(4096, 1000, 5000);
        assert_eq!(start, 4096);
        assert_eq!(len, 904);
    }

    #[test]
    fn handles_empty_or_past_eof() {
        assert_eq!(align_4kb_range(0, 4096, 0), (0, 0));
        assert_eq!(align_4kb_range(10_000, 4096, 5000), (10_000, 0));
    }
}
