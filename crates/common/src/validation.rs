//! Validasi nama file & folder sesuai aturan Windows NTFS dan pencegahan path traversal,
//! serta filter file sementara (FR-S10).

use thiserror::Error;

/// Batas panjang path aman di Windows klasik (MAX_PATH = 260).
pub const MAX_WINDOWS_PATH_LEN: usize = 260;

/// Karakter yang dilarang pada nama file Windows.
const INVALID_WINDOWS_CHARS: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// Nama perangkat yang dipesan (reserved) oleh Windows.
const RESERVED_WINDOWS_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

#[derive(Debug, Error, PartialEq, Eq)]
pub enum NameValidationError {
    #[error("nama file atau folder tidak boleh kosong")]
    Empty,
    #[error("nama tidak boleh berupa '.' atau '..'")]
    PathTraversal,
    #[error("nama mengandung karakter terlarang di Windows: '{0}'")]
    InvalidChar(char),
    #[error("nama mengandung karakter kontrol ASCII")]
    ControlChar,
    #[error("nama tidak boleh diakhiri spasi atau titik di Windows")]
    TrailingSpaceOrDot,
    #[error("nama '{0}' adalah nama khusus (reserved) di Windows")]
    ReservedName(String),
    #[error("panjang nama melebihi 255 karakter")]
    TooLong,
}

/// Memvalidasi satu segmen nama file atau folder agar aman di server dan Windows.
pub fn validate_node_name(name: &str) -> Result<(), NameValidationError> {
    if name.is_empty() {
        return Err(NameValidationError::Empty);
    }
    if name == "." || name == ".." {
        return Err(NameValidationError::PathTraversal);
    }
    if name.chars().count() > 255 {
        return Err(NameValidationError::TooLong);
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return Err(NameValidationError::TrailingSpaceOrDot);
    }

    for ch in name.chars() {
        if (ch as u32) < 32 {
            return Err(NameValidationError::ControlChar);
        }
        if INVALID_WINDOWS_CHARS.contains(&ch) {
            return Err(NameValidationError::InvalidChar(ch));
        }
    }

    // Cek nama reserved Windows (baik tanpa ekstensi maupun dengan ekstensi, mis. "CON.txt")
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    if RESERVED_WINDOWS_NAMES.contains(&stem.as_str()) {
        return Err(NameValidationError::ReservedName(name.to_string()));
    }

    Ok(())
}

/// Mengembalikan `true` jika nama file adalah file sementara/sistem yang harus diabaikan (FR-S10).
/// Contoh: `~$Laporan.docx`, `abc.tmp`, `Thumbs.db`, `desktop.ini`.
pub fn is_ignored_temp_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("~$") {
        return true;
    }
    if lower.ends_with(".tmp") || lower.ends_with(".crdownload") || lower.ends_with(".part") {
        return true;
    }
    matches!(lower.as_str(), "thumbs.db" | "desktop.ini" | ".ds_store")
}

/// Mengecek apakah path lengkap lokal masih di bawah batas aman Windows (260 karakter).
pub fn is_windows_path_len_safe(full_path: &str) -> bool {
    full_path.chars().count() <= MAX_WINDOWS_PATH_LEN
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_names_pass() {
        assert!(validate_node_name("Laporan Q4 2026.pptx").is_ok());
        assert!(validate_node_name("Notulen Rapat (Final).docx").is_ok());
        assert!(validate_node_name("Dokumen_Keuangan_日本語.pdf").is_ok());
    }

    #[test]
    fn invalid_names_rejected() {
        assert_eq!(validate_node_name(""), Err(NameValidationError::Empty));
        assert_eq!(
            validate_node_name(".."),
            Err(NameValidationError::PathTraversal)
        );
        assert_eq!(
            validate_node_name("a/b"),
            Err(NameValidationError::InvalidChar('/'))
        );
        assert_eq!(
            validate_node_name("a\\b"),
            Err(NameValidationError::InvalidChar('\\'))
        );
        assert_eq!(
            validate_node_name("laporan. "),
            Err(NameValidationError::TrailingSpaceOrDot)
        );
        assert!(matches!(
            validate_node_name("CON.txt"),
            Err(NameValidationError::ReservedName(_))
        ));
        assert!(matches!(
            validate_node_name("nul"),
            Err(NameValidationError::ReservedName(_))
        ));
    }

    #[test]
    fn temp_files_ignored() {
        assert!(is_ignored_temp_file("~$Presentasi.pptx"));
        assert!(is_ignored_temp_file("word1234.TMP"));
        assert!(is_ignored_temp_file("Thumbs.db"));
        assert!(is_ignored_temp_file("desktop.ini"));
        assert!(!is_ignored_temp_file("Presentasi.pptx"));
    }
}
