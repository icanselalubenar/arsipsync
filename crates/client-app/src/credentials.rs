//! Penyimpanan refresh token yang aman di Windows Credential Manager via crate `keyring` (FR-A3).
//! Tidak ada token atau password yang pernah ditulis ke file teks maupun log.

use anyhow::{Context, Result};

const SERVICE_NAME: &str = "ArsipSync";

/// Menyimpan refresh token ke Windows Credential Manager untuk akun `username`.
pub fn save_refresh_token(username: &str, refresh_token: &str) -> Result<()> {
    let entry = keyring::Entry::new(SERVICE_NAME, username)
        .context("gagal mengakses Credential Manager")?;
    entry
        .set_password(refresh_token)
        .context("gagal menyimpan refresh token ke Credential Manager")?;
    Ok(())
}

/// Membaca refresh token dari Windows Credential Manager.
pub fn load_refresh_token(username: &str) -> Result<String> {
    let entry = keyring::Entry::new(SERVICE_NAME, username)
        .context("gagal mengakses Credential Manager")?;
    entry
        .get_password()
        .context("refresh token tidak ditemukan di Credential Manager (silakan login ulang)")
}

/// Menghapus refresh token saat logout.
pub fn delete_refresh_token(username: &str) -> Result<()> {
    let entry = keyring::Entry::new(SERVICE_NAME, username)
        .context("gagal mengakses Credential Manager")?;
    let _ = entry.delete_credential();
    Ok(())
}
