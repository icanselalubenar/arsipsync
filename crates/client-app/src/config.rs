//! Konfigurasi client ArsipSync (Windows: `%LOCALAPPDATA%\ArsipSync\config.toml`,
//! macOS: `~/Library/Application Support/ArsipSync/config.toml`).
//! Refresh token TIDAK disimpan di sini, melainkan di Windows Credential Manager / macOS Keychain (FR-A3).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientConfig {
    pub server_url: String,
    pub username: String,
    pub display_name: String,
    pub device_name: String,
    pub sync_root_path: PathBuf,
    #[serde(default = "default_auto_start")]
    pub auto_start: bool,
    #[serde(default = "default_poll_interval")]
    pub poll_interval_secs: u64,
    #[serde(default = "default_max_parallel_hydrations")]
    pub max_parallel_hydrations: usize,
}

fn default_auto_start() -> bool {
    true
}
fn default_poll_interval() -> u64 {
    25
}
fn default_max_parallel_hydrations() -> usize {
    3
}

impl ClientConfig {
    /// Lokasi folder data lokal client sesuai konvensi OS.
    pub fn app_data_dir() -> PathBuf {
        #[cfg(windows)]
        {
            if let Ok(local) = std::env::var("LOCALAPPDATA") {
                return PathBuf::from(local).join("ArsipSync");
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Ok(home) = std::env::var("HOME") {
                return PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("ArsipSync");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".local").join("share").join("arsipsync");
        }
        std::env::temp_dir().join("ArsipSync")
    }

    /// Folder default sinkronisasi (`%USERPROFILE%\ArsipSync` di Windows, `~/ArsipSync` di macOS).
    pub fn default_sync_root() -> PathBuf {
        #[cfg(windows)]
        {
            if let Ok(profile) = std::env::var("USERPROFILE") {
                return PathBuf::from(profile).join("ArsipSync");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join("ArsipSync");
        }
        Self::app_data_dir().join("ArsipSync")
    }

    pub fn default_config_path() -> PathBuf {
        Self::app_data_dir().join("config.toml")
    }

    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("konfigurasi client belum ada di {}", path.display()))?;
        Ok(toml::from_str(&raw)?)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = toml::to_string_pretty(self)?;
        std::fs::write(path, content)?;
        Ok(())
    }
}
