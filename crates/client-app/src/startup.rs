//! Pengaturan mulai otomatis saat login:
//! - Windows: registry `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
//! - macOS 15: LaunchAgent `~/Library/LaunchAgents/org.arsipsync.client.plist`
//! serta penjagaan single-instance (FR-U5).

use anyhow::Result;
use std::path::Path;

/// Mendaftarkan atau menghapus ArsipSync dari daftar auto-start saat login OS.
pub fn set_auto_start(enabled: bool, exe_path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::System::Registry::{
            RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
            KEY_SET_VALUE, REG_SZ,
        };

        let to_wide = |s: &OsStr| -> Vec<u16> {
            s.encode_wide().chain(std::iter::once(0)).collect()
        };

        let subkey = to_wide(OsStr::new(
            r"Software\Microsoft\Windows\CurrentVersion\Run",
        ));
        let value_name = to_wide(OsStr::new("ArsipSync"));
        let mut hkey = HKEY::default();

        // SAFETY: Membuka registry HKCU milik user sendiri (tidak perlu hak admin).
        unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            )
            .ok()?;

            if enabled {
                let cmd = format!("\"{}\" run", exe_path.display());
                let data = to_wide(OsStr::new(&cmd));
                let bytes = std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2);
                let _ = RegSetValueExW(hkey, PCWSTR(value_name.as_ptr()), 0, REG_SZ, Some(bytes));
            } else {
                let _ = RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr()));
            }
            let _ = RegCloseKey(hkey);
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME")
            .map_err(|_| anyhow::anyhow!("variabel HOME tidak ditemukan di macOS"))?;
        let agents_dir = std::path::PathBuf::from(home)
            .join("Library")
            .join("LaunchAgents");
        let plist_path = agents_dir.join("org.arsipsync.client.plist");

        if enabled {
            std::fs::create_dir_all(&agents_dir)?;
            let plist = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>org.arsipsync.client</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
        <string>run</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
</dict>
</plist>
"#,
                exe_path.display()
            );
            std::fs::write(&plist_path, plist)?;
        } else if plist_path.exists() {
            let _ = std::fs::remove_file(&plist_path);
        }
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (enabled, exe_path);
        Ok(())
    }
}

/// Memastikan hanya satu instance ArsipSync yang berjalan per user (FR-U5).
/// Mengembalikan `true` jika ini adalah instance tunggal yang sah.
pub fn acquire_single_instance_lock() -> bool {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;

        let name: Vec<u16> = OsStr::new("Local\\ArsipSyncClientSingleInstanceMutex")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: Membuat named mutex lokal per sesi login Windows.
        unsafe {
            let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr()));
            if handle.is_err() {
                return false;
            }
            GetLastError() != ERROR_ALREADY_EXISTS
        }
    }
    #[cfg(target_os = "macos")]
    {
        // Periksa file PID sederhana di folder Application Support ArsipSync
        let lock_path = crate::config::ClientConfig::app_data_dir().join("client.pid");
        if let Some(parent) = lock_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(existing) = std::fs::read_to_string(&lock_path) {
            if let Ok(pid) = existing.trim().parse::<u32>() {
                // Cek apakah proses dengan PID tersebut masih hidup di macOS (`kill -0 <pid>`)
                let alive = std::process::Command::new("kill")
                    .args(["-0", &pid.to_string()])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if alive {
                    return false;
                }
            }
        }
        let _ = std::fs::write(&lock_path, std::process::id().to_string());
        true
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        true
    }
}
