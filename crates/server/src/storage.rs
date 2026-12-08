//! Penyimpanan file blob di disk lokal VPS (D6).
//! File diunggah ke berkas sementara, diverifikasi hash BLAKE3-nya,
//! lalu dipindah atomik ke direktori blob final berbasis hash.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use tokio::fs::{self, File, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct BlobStorage {
    blob_dir: PathBuf,
    temp_dir: PathBuf,
}

impl BlobStorage {
    pub async fn new(blob_dir: PathBuf, temp_dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&blob_dir)
            .await
            .with_context(|| format!("gagal membuat direktori blob: {}", blob_dir.display()))?;
        fs::create_dir_all(&temp_dir)
            .await
            .with_context(|| format!("gagal membuat direktori temp: {}", temp_dir.display()))?;
        Ok(Self { blob_dir, temp_dir })
    }

    /// Menghasilkan path file sementara untuk sesi unggah baru.
    pub fn temp_path_for_upload(&self, upload_id: Uuid) -> PathBuf {
        self.temp_dir.join(format!("{upload_id}.part"))
    }

    /// Menghasilkan path blob final berbasis 2 karakter awal hash agar tidak menumpuk di satu folder.
    pub fn blob_path_for_hash(&self, blake3_hash: &str) -> PathBuf {
        let prefix = &blake3_hash[..2.min(blake3_hash.len())];
        self.blob_dir.join(prefix).join(blake3_hash)
    }

    /// Membuat file sementara kosong saat sesi unggah dimulai.
    pub async fn create_temp_file(&self, upload_id: Uuid) -> Result<PathBuf> {
        let path = self.temp_path_for_upload(upload_id);
        File::create(&path)
            .await
            .with_context(|| format!("gagal membuat file sementara: {}", path.display()))?;
        Ok(path)
    }

    /// Menulis chunk pada offset tertentu dan mengembalikan ukuran terbaru yang diterima.
    pub async fn write_chunk(&self, temp_path: &Path, offset: u64, data: &[u8]) -> Result<u64> {
        let mut file = OpenOptions::new()
            .write(true)
            .open(temp_path)
            .await
            .with_context(|| format!("gagal membuka file temp: {}", temp_path.display()))?;

        file.seek(SeekFrom::Start(offset)).await?;
        file.write_all(data).await?;
        file.flush().await?;

        let meta = file.metadata().await?;
        Ok(meta.len())
    }

    /// Menghitung hash BLAKE3 dan ukuran file sementara.
    pub async fn compute_blake3_and_size(path: &Path) -> Result<(String, u64)> {
        let mut file = File::open(path).await?;
        let mut hasher = blake3::Hasher::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;

        loop {
            let n = file.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            total += n as u64;
        }

        Ok((hasher.finalize().to_hex().to_string(), total))
    }

    /// Memindahkan file sementara secara atomik ke lokasi blob final.
    /// Jika blob dengan hash yang sama sudah ada (deduplikasi), file sementara langsung dihapus.
    pub async fn finalize_temp_to_blob(&self, temp_path: &Path, blake3_hash: &str) -> Result<PathBuf> {
        let final_path = self.blob_path_for_hash(blake3_hash);
        if let Some(parent) = final_path.parent() {
            fs::create_dir_all(parent).await?;
        }

        if fs::try_exists(&final_path).await.unwrap_or(false) {
            let _ = fs::remove_file(temp_path).await;
            return Ok(final_path);
        }

        // Coba rename atomik terlebih dahulu; fallback copy+delete jika beda mount point.
        if let Err(_rename_err) = fs::rename(temp_path, &final_path).await {
            fs::copy(temp_path, &final_path).await?;
            let _ = fs::remove_file(temp_path).await;
        }
        Ok(final_path)
    }

    /// Menghapus file sementara (saat gagal/kedaluwarsa).
    pub async fn remove_file_if_exists(path: &Path) {
        let _ = fs::remove_file(path).await;
    }
}
