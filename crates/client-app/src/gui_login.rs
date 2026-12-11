//! Dialog login & pendaftaran mandiri bawaan OS (plug-and-play tanpa Terminal):
//! - macOS: dialog native AppKit via `osascript` (tanpa dependency GUI berat).
//! - Windows: form native `System.Windows.Forms` via PowerShell bawaan Windows 10/11.
//!
//! Jika karyawan mengisi **Kode Undangan Kantor**, aplikasi otomatis mendaftarkan akun baru
//! sebagai `staff` (`POST /api/v1/auth/register`) dan langsung menyinkronkan folder.
//! Jika Kode Undangan dikosongkan, aplikasi masuk ke akun yang sudah ada (`POST /api/v1/auth/login`).

use crate::config::ClientConfig;
use crate::credentials::save_refresh_token;
use crate::startup::set_auto_start;
use anyhow::Result;
use arsipsync_sync_engine::api_client::ApiClient;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct GuiLoginInput {
    pub server_url: String,
    pub username: String,
    pub password: String,
    pub invite_code: String,
}

fn default_device_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| {
            if cfg!(target_os = "macos") {
                "Mac-macOS".to_string()
            } else {
                "PC-Windows".to_string()
            }
        })
}

/// Menampilkan popup peringatan error bawaan OS.
/// Mengembalikan `true` jika pengguna memilih "Coba Lagi", atau `false` jika memilih "Batal".
pub fn show_error_dialog(title: &str, message: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        let safe_t = title.replace('\\', "\\\\").replace('"', "\\\"");
        let safe_m = message
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', " ");
        let script = format!(
            "display dialog \"{safe_m}\" with title \"{safe_t}\" buttons {{\"Batal\", \"Coba Lagi\"}} default button \"Coba Lagi\" cancel button \"Batal\" with icon caution"
        );
        return std::process::Command::new("osascript")
            .args(["-e", &script])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
    }
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::{
            MessageBoxW, IDRETRY, MB_ICONWARNING, MB_RETRYCANCEL,
        };

        let title_w: Vec<u16> = OsStr::new(title).encode_wide().chain(Some(0)).collect();
        let msg_w: Vec<u16> = OsStr::new(message).encode_wide().chain(Some(0)).collect();
        // SAFETY: Dialog Win32 standar dengan buffer UTF-16 null-terminated valid.
        unsafe {
            return MessageBoxW(
                None,
                PCWSTR(msg_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                MB_RETRYCANCEL | MB_ICONWARNING,
            ) == IDRETRY;
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        tracing::error!("[{title}] {message}");
        false
    }
}

#[cfg(target_os = "macos")]
fn macos_prompt(prompt: &str, default_val: &str, hidden: bool) -> Option<String> {
    let safe_p = prompt.replace('\\', "\\\\").replace('"', "\\\"");
    let safe_d = default_val.replace('\\', "\\\\").replace('"', "\\\"");
    let hidden_clause = if hidden { " with hidden answer" } else { "" };
    let script = format!(
        "text returned of (display dialog \"{safe_p}\" default answer \"{safe_d}\"{hidden_clause} with title \"Masuk ArsipSync\" buttons {{\"Batal\", \"Lanjut\"}} default button \"Lanjut\" cancel button \"Batal\")"
    );
    let out = std::process::Command::new("osascript")
        .args(["-e", &script])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(target_os = "macos")]
fn prompt_credentials_os(default_server: &str, default_user: &str) -> Option<GuiLoginInput> {
    let server_url = macos_prompt(
        "Masukkan Alamat Server ArsipSync (contoh: https://arsip.kantor.org):",
        default_server,
        false,
    )?;
    let username = macos_prompt("Masukkan Username Anda:", default_user, false)?;
    let password = macos_prompt("Masukkan Kata Sandi (minimal 8 karakter):", "", true)?;
    let invite_code = macos_prompt(
        "Kode Undangan Kantor (KOSONGKAN jika akun sudah terdaftar; isi jika ingin daftar otomatis sebagai Staff):",
        "",
        false,
    )?;
    Some(GuiLoginInput {
        server_url,
        username,
        password,
        invite_code,
    })
}

#[cfg(windows)]
fn prompt_credentials_os(default_server: &str, default_user: &str) -> Option<GuiLoginInput> {
    let safe_srv = default_server.replace('\'', "''");
    let safe_usr = default_user.replace('\'', "''");
    let ps_script = format!(
        r#"
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$form = New-Object System.Windows.Forms.Form
$form.Text = 'Masuk ArsipSync'
$form.Size = New-Object System.Drawing.Size(430, 315)
$form.StartPosition = 'CenterScreen'
$form.FormBorderStyle = 'FixedDialog'
$form.MaximizeBox = $false
$form.TopMost = $true

$lblS = New-Object System.Windows.Forms.Label; $lblS.Text = 'Alamat Server (HTTPS):'; $lblS.Location = New-Object System.Drawing.Point(20, 15); $lblS.AutoSize = $true
$txtS = New-Object System.Windows.Forms.TextBox; $txtS.Text = '{safe_srv}'; $txtS.Location = New-Object System.Drawing.Point(20, 35); $txtS.Size = New-Object System.Drawing.Size(375, 24)

$lblU = New-Object System.Windows.Forms.Label; $lblU.Text = 'Username:'; $lblU.Location = New-Object System.Drawing.Point(20, 70); $lblU.AutoSize = $true
$txtU = New-Object System.Windows.Forms.TextBox; $txtU.Text = '{safe_usr}'; $txtU.Location = New-Object System.Drawing.Point(20, 90); $txtU.Size = New-Object System.Drawing.Size(375, 24)

$lblP = New-Object System.Windows.Forms.Label; $lblP.Text = 'Kata Sandi (minimal 8 karakter):'; $lblP.Location = New-Object System.Drawing.Point(20, 125); $lblP.AutoSize = $true
$txtP = New-Object System.Windows.Forms.TextBox; $txtP.UseSystemPasswordChar = $true; $txtP.Location = New-Object System.Drawing.Point(20, 145); $txtP.Size = New-Object System.Drawing.Size(375, 24)

$lblC = New-Object System.Windows.Forms.Label; $lblC.Text = 'Kode Undangan Kantor (kosongkan jika sudah punya akun):'; $lblC.Location = New-Object System.Drawing.Point(20, 180); $lblC.AutoSize = $true
$txtC = New-Object System.Windows.Forms.TextBox; $txtC.Location = New-Object System.Drawing.Point(20, 200); $txtC.Size = New-Object System.Drawing.Size(375, 24)

$btnOk = New-Object System.Windows.Forms.Button; $btnOk.Text = 'Masuk / Daftar'; $btnOk.Location = New-Object System.Drawing.Point(205, 238); $btnOk.Size = New-Object System.Drawing.Size(110, 30); $btnOk.DialogResult = [System.Windows.Forms.DialogResult]::OK
$btnCancel = New-Object System.Windows.Forms.Button; $btnCancel.Text = 'Batal'; $btnCancel.Location = New-Object System.Drawing.Point(325, 238); $btnCancel.Size = New-Object System.Drawing.Size(70, 30); $btnCancel.DialogResult = [System.Windows.Forms.DialogResult]::Cancel

$form.AcceptButton = $btnOk
$form.CancelButton = $btnCancel
$form.Controls.AddRange(@($lblS,$txtS,$lblU,$txtU,$lblP,$txtP,$lblC,$txtC,$btnOk,$btnCancel))

if ($form.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{
    Write-Output ($txtS.Text.Trim())
    Write-Output ($txtU.Text.Trim())
    Write-Output ($txtP.Text)
    Write-Output ($txtC.Text.Trim())
}} else {{
    exit 1
}}
"#
    );

    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-STA", "-Command", &ps_script])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let server_url = lines.next().unwrap_or("").trim().to_string();
    let username = lines.next().unwrap_or("").trim().to_string();
    let password = lines.next().unwrap_or("").to_string();
    let invite_code = lines.next().unwrap_or("").trim().to_string();
    Some(GuiLoginInput {
        server_url,
        username,
        password,
        invite_code,
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
fn prompt_credentials_os(_default_server: &str, _default_user: &str) -> Option<GuiLoginInput> {
    None
}

/// Menjalankan alur popup login/daftar mandiri sampai berhasil atau dibatalkan pengguna.
/// Mengembalikan `Ok(Some(ClientConfig))` jika berhasil login/daftar, atau `Ok(None)` jika dibatalkan.
pub fn run_interactive_gui_login(
    cfg_path: &Path,
    initial_server: Option<&str>,
    initial_user: Option<&str>,
) -> Result<Option<ClientConfig>> {
    let mut last_server = initial_server.unwrap_or("https://arsip.icannn.my.id").to_string();
    let mut last_user = initial_user.unwrap_or("").to_string();
    let rt = tokio::runtime::Runtime::new()?;

    loop {
        let Some(input) = prompt_credentials_os(&last_server, &last_user) else {
            return Ok(None);
        };
        last_server = input.server_url.clone();
        last_user = input.username.clone();

        if !input.server_url.starts_with("https://") {
            if !show_error_dialog(
                "Alamat Server Tidak Valid",
                "Alamat server wajib diawali dengan https:// (contoh: https://arsip.icannn.my.id).",
            ) {
                return Ok(None);
            }
            continue;
        }
        if input.username.trim().is_empty() || input.password.is_empty() {
            if !show_error_dialog("Data Belum Lengkap", "Username dan kata sandi wajib diisi.") {
                return Ok(None);
            }
            continue;
        }

        let device_name = default_device_name();
        let api = match ApiClient::new(&input.server_url) {
            Ok(a) => a,
            Err(e) => {
                if !show_error_dialog("Alamat Server Bermasalah", &e.to_string()) {
                    return Ok(None);
                }
                continue;
            }
        };

        let auth_result = rt.block_on(async {
            if input.invite_code.trim().is_empty() {
                api.login(input.username.trim(), &input.password, &device_name)
                    .await
            } else {
                api.register_staff(
                    input.username.trim(),
                    input.username.trim(),
                    &input.password,
                    input.invite_code.trim(),
                    &device_name,
                )
                .await
            }
        });

        match auth_result {
            Ok(login_resp) => {
                save_refresh_token(&login_resp.user.username, &login_resp.refresh_token)?;
                let cfg = ClientConfig {
                    server_url: input.server_url.trim().trim_end_matches('/').to_string(),
                    username: login_resp.user.username,
                    display_name: login_resp.user.display_name,
                    device_name,
                    sync_root_path: ClientConfig::default_sync_root(),
                    auto_start: true,
                    poll_interval_secs: 25,
                    max_parallel_hydrations: 3,
                };
                cfg.save(cfg_path)?;
                if let Ok(exe) = std::env::current_exe() {
                    let _ = set_auto_start(cfg.auto_start, &exe);
                }
                return Ok(Some(cfg));
            }
            Err(err) => {
                if !show_error_dialog("Gagal Masuk ArsipSync", &err.to_string()) {
                    return Ok(None);
                }
            }
        }
    }
}
