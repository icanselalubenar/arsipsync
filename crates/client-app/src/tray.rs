//! Antarmuka system tray / menu bar Bahasa Indonesia (FR-U1 s.d. FR-U4).
//! - Windows: `tray-icon` + Win32 message loop.
//! - macOS 15: `tray-icon` + `tao` (`ActivationPolicy::Accessory`, tampil di Menu Bar tanpa ikon Dock)
//!   serta notifikasi Notification Center & buka Finder via `open`.

use arsipsync_sync_engine::engine::SyncStatus;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Riwayat aktivitas terbaru & error untuk menu tray "Lihat aktivitas terbaru" (FR-U3).
#[derive(Clone, Default)]
pub struct ActivityLog {
    entries: Arc<Mutex<VecDeque<String>>>,
}

impl ActivityLog {
    pub fn push(&self, msg: String) {
        let mut q = self.entries.lock().unwrap();
        if q.len() >= 30 {
            q.pop_front();
        }
        q.push_back(msg);
    }

    pub fn format_recent(&self) -> String {
        let q = self.entries.lock().unwrap();
        if q.is_empty() {
            "Belum ada aktivitas sinkronisasi.".to_string()
        } else {
            q.iter().rev().take(12).cloned().collect::<Vec<_>>().join("\n")
        }
    }
}

/// Label tooltip tray dalam Bahasa Indonesia sesuai status sinkronisasi (FR-U1).
pub fn status_tooltip_id(status: SyncStatus) -> &'static str {
    match status {
        SyncStatus::Synced => "ArsipSync — Tersinkron",
        SyncStatus::Syncing => "ArsipSync — Sedang menyinkronkan...",
        SyncStatus::Offline => "ArsipSync — Offline (menunggu koneksi)",
        SyncStatus::Paused => "ArsipSync — Sinkronisasi dijeda",
        SyncStatus::Error => "ArsipSync — Perlu perhatian (terjadi error)",
    }
}

/// Membuka folder ArsipSync di File Explorer (Windows) atau Finder (macOS) (FR-U3).
pub fn open_sync_folder(sync_root: &PathBuf) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer.exe")
            .arg(sync_root)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(sync_root).spawn();
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        tracing::info!("Buka folder: {}", sync_root.display());
    }
}

/// Menampilkan notifikasi peringatan konflik, error, atau ringkasan aktivitas (FR-U3 & FR-U4).
pub fn show_user_notification(title: &str, message: &str) {
    tracing::info!("[Notifikasi] {title}: {message}");
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};

        let title_w: Vec<u16> = OsStr::new(title).encode_wide().chain(Some(0)).collect();
        let msg_w: Vec<u16> = OsStr::new(message).encode_wide().chain(Some(0)).collect();
        // SAFETY: Menampilkan dialog Win32 sederhana yang sangat ringan.
        unsafe {
            let _ = MessageBoxW(
                None,
                PCWSTR(msg_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        // Kirim notifikasi asli macOS Notification Center tanpa dependency tambahan
        let safe_title = title.replace('"', "\\\"");
        let safe_msg = message.replace('"', "\\\"").replace('\n', " | ");
        let script = format!("display notification \"{safe_msg}\" with title \"{safe_title}\"");
        let _ = std::process::Command::new("osascript")
            .args(["-e", &script])
            .spawn();
    }
}

/// Menghapus token login di Keychain/Credential Manager dan konfigurasi lokal (Logout).
#[cfg(any(windows, target_os = "macos"))]
fn perform_logout(username: &str, cfg_path: &PathBuf) {
    let _ = crate::credentials::delete_refresh_token(username);
    let _ = std::fs::remove_file(cfg_path);
    show_user_notification(
        "Keluar Akun ArsipSync",
        "Anda telah keluar akun. Buka kembali ArsipSync untuk masuk dengan akun lain.",
    );
}

/// Menjalankan thread system tray Windows (`tray-icon`) dengan menu Bahasa Indonesia.
#[cfg(windows)]
pub fn spawn_windows_tray(
    sync_root: PathBuf,
    username: String,
    cfg_path: PathBuf,
    paused: Arc<AtomicBool>,
    activity: ActivityLog,
    shutdown_tx: tokio::sync::oneshot::Sender<()>,
) {
    std::thread::spawn(move || {
        use tray_icon::menu::{Menu, MenuEvent, MenuItem};
        use tray_icon::{Icon, TrayIconBuilder};
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, GetMessageW, TranslateMessage, MSG,
        };

        let menu = Menu::new();
        let item_open = MenuItem::new("Buka folder ArsipSync", true, None);
        let item_pause = MenuItem::new("Jeda / Lanjutkan sinkronisasi", true, None);
        let item_activity = MenuItem::new("Lihat aktivitas terbaru & error", true, None);
        let item_logout = MenuItem::new("Keluar Akun (Logout)", true, None);
        let item_quit = MenuItem::new("Keluar", true, None);

        let _ = menu.append(&item_open);
        let _ = menu.append(&item_pause);
        let _ = menu.append(&item_activity);
        let _ = menu.append(&item_logout);
        let _ = menu.append(&item_quit);

        // Ikon putih transparan tanpa background (44x44 RGBA) untuk System Tray Windows
        let rgba = include_bytes!("../assets/tray_windows.rgba").to_vec();
        let Ok(icon) = Icon::from_rgba(rgba, 44, 44) else {
            return;
        };

        let Ok(_tray) = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(status_tooltip_id(SyncStatus::Synced))
            .with_icon(icon)
            .build()
        else {
            return;
        };

        let mut shutdown_opt = Some(shutdown_tx);
        let menu_rx = MenuEvent::receiver();

        let mut msg = MSG::default();
        // SAFETY: Standar message loop Win32 pada thread tray khusus.
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).into() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);

                while let Ok(ev) = menu_rx.try_recv() {
                    if ev.id() == item_open.id() {
                        open_sync_folder(&sync_root);
                    } else if ev.id() == item_pause.id() {
                        let prev = paused.fetch_xor(true, Ordering::SeqCst);
                        let now_paused = !prev;
                        activity.push(if now_paused {
                            "Sinkronisasi dijeda oleh pengguna.".into()
                        } else {
                            "Sinkronisasi dilanjutkan oleh pengguna.".into()
                        });
                    } else if ev.id() == item_activity.id() {
                        show_user_notification(
                            "Aktivitas Terbaru ArsipSync",
                            &activity.format_recent(),
                        );
                    } else if ev.id() == item_logout.id() {
                        perform_logout(&username, &cfg_path);
                        if let Some(tx) = shutdown_opt.take() {
                            let _ = tx.send(());
                        }
                        return;
                    } else if ev.id() == item_quit.id() {
                        if let Some(tx) = shutdown_opt.take() {
                            let _ = tx.send(());
                        }
                        return;
                    }
                }
            }
        }
    });
}

/// Menjalankan menu bar macOS 15 di main thread (syarat wajib AppKit) dengan `ActivationPolicy::Accessory`
/// sehingga ArsipSync hanya tampil di Menu Bar kanan atas tanpa muncul di Dock.
#[cfg(target_os = "macos")]
pub fn run_macos_menubar_loop(
    sync_root: PathBuf,
    username: String,
    cfg_path: PathBuf,
    paused: Arc<AtomicBool>,
    activity: ActivityLog,
    shutdown_tx: tokio::sync::oneshot::Sender<()>,
) {
    use tao::event_loop::{ControlFlow, EventLoop};
    use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem};
    use tray_icon::{Icon, TrayIconBuilder};

    let mut event_loop = EventLoop::new();
    event_loop.set_activation_policy(ActivationPolicy::Accessory);

    let menu = Menu::new();
    let item_open = MenuItem::new("Buka folder ArsipSync di Finder", true, None);
    let item_pause = MenuItem::new("Jeda / Lanjutkan sinkronisasi", true, None);
    let item_activity = MenuItem::new("Lihat aktivitas terbaru & error", true, None);
    let item_logout = MenuItem::new("Keluar Akun (Logout)", true, None);
    let item_quit = MenuItem::new("Keluar", true, None);

    let _ = menu.append(&item_open);
    let _ = menu.append(&item_pause);
    let _ = menu.append(&item_activity);
    let _ = menu.append(&item_logout);
    let _ = menu.append(&item_quit);

    // Ikon hitam transparan tanpa background (44x44 RGBA) + template mode agar serasi di Menu Bar macOS
    let rgba = include_bytes!("../assets/tray_macos.rgba").to_vec();
    let icon = Icon::from_rgba(rgba, 44, 44).expect("gagal membuat ikon menu bar");

    let _tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(status_tooltip_id(SyncStatus::Synced))
        .with_icon(icon)
        .with_icon_as_template(true)
        .build()
        .expect("gagal membuat ikon menu bar macOS");

    let mut shutdown_opt = Some(shutdown_tx);
    let menu_rx = MenuEvent::receiver();

    event_loop.run(move |_event, _, control_flow| {
        *control_flow = ControlFlow::WaitUntil(
            std::time::Instant::now() + std::time::Duration::from_millis(200),
        );

        while let Ok(ev) = menu_rx.try_recv() {
            if ev.id() == item_open.id() {
                open_sync_folder(&sync_root);
            } else if ev.id() == item_pause.id() {
                let prev = paused.fetch_xor(true, Ordering::SeqCst);
                let now_paused = !prev;
                let msg = if now_paused {
                    "Sinkronisasi dijeda oleh pengguna."
                } else {
                    "Sinkronisasi dilanjutkan oleh pengguna."
                };
                activity.push(msg.into());
                show_user_notification("ArsipSync", msg);
            } else if ev.id() == item_activity.id() {
                show_user_notification("Aktivitas Terbaru ArsipSync", &activity.format_recent());
            } else if ev.id() == item_logout.id() {
                perform_logout(&username, &cfg_path);
                if let Some(tx) = shutdown_opt.take() {
                    let _ = tx.send(());
                }
                *control_flow = ControlFlow::Exit;
            } else if ev.id() == item_quit.id() {
                if let Some(tx) = shutdown_opt.take() {
                    let _ = tx.send(());
                }
                *control_flow = ControlFlow::Exit;
            }
        }
    });
}
