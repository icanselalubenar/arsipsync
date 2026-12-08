//! Utilitas debounce 3 detik (FR-S4) dan pengecekan apakah file masih terkunci oleh aplikasi lain.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// Penahan (debouncer) perubahan file lokal selama `delay` (default 3 detik)
/// agar file yang sedang ditulis berulang tidak langsung diunggah berkali-kali.
#[derive(Debug)]
pub struct LocalDebouncer {
    delay: Duration,
    pending: HashMap<String, Instant>,
}

impl LocalDebouncer {
    pub fn new(delay_secs: u64) -> Self {
        Self {
            delay: Duration::from_secs(delay_secs),
            pending: HashMap::new(),
        }
    }

    /// Catat bahwa `rel_path` baru saja berubah.
    pub fn mark_dirty(&mut self, rel_path: String) {
        self.pending.insert(rel_path, Instant::now());
    }

    /// Mengambil semua path yang sudah tenang minimal selama `delay`.
    pub fn drain_ready(&mut self) -> Vec<String> {
        let now = Instant::now();
        let ready: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, ts)| now.duration_since(**ts) >= self.delay)
            .map(|(k, _)| k.clone())
            .collect();

        for k in &ready {
            self.pending.remove(k);
        }
        ready
    }
}

/// Mengecek secara ringan apakah file dapat dibuka untuk dibaca (tidak sedang dikunci eksklusif).
pub fn is_file_readable(path: &Path) -> bool {
    std::fs::OpenOptions::new().read(true).open(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debouncer_holds_until_ready() {
        let mut db = LocalDebouncer::new(0);
        db.mark_dirty("Laporan.pptx".into());
        let ready = db.drain_ready();
        assert_eq!(ready, vec!["Laporan.pptx".to_string()]);
        assert!(db.drain_ready().is_empty());
    }
}
