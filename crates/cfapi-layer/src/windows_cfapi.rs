//! Implementasi Windows Cloud Files API (`windows::Win32::Storage::CloudFilters`).
//!
//! Catatan untuk pemula Rust:
//! Seluruh pemanggilan Windows API bertipe `unsafe` dikumpulkan di file ini dan diberi
//! komentar penjelasan singkat mengenai kontrak memori / pointer yang harus dipenuhi.

use crate::{align_4kb_range, CloudFilesHandler, PinMode, PlaceholderSpec, SyncRootConfig};
use anyhow::{Context, Result};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use uuid::Uuid;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, STATUS_SUCCESS};
use windows::Win32::Storage::CloudFilters::{
    CfConnectSyncRoot, CfCreatePlaceholders, CfDehydratePlaceholder, CfDisconnectSyncRoot,
    CfExecute, CfHydratePlaceholder, CfRegisterSyncRoot, CfSetPinState, CfUnregisterSyncRoot,
    CfUpdatePlaceholder, CF_CALLBACK_INFO, CF_CALLBACK_PARAMETERS, CF_CALLBACK_REGISTRATION,
    CF_CALLBACK_TYPE_CANCEL_FETCH_DATA, CF_CALLBACK_TYPE_FETCH_DATA,
    CF_CALLBACK_TYPE_FETCH_PLACEHOLDERS, CF_CALLBACK_TYPE_NOTIFY_DELETE,
    CF_CALLBACK_TYPE_NOTIFY_RENAME, CF_CONNECTION_KEY, CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH,
    CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO, CF_CREATE_FLAG_NONE, CF_DEHYDRATE_FLAG_NONE,
    CF_FS_METADATA, CF_HYDRATE_FLAG_NONE, CF_HYDRATION_POLICY,
    CF_HYDRATION_POLICY_MODIFIER_NONE, CF_HYDRATION_POLICY_PRIMARY_FULL, CF_OPERATION_INFO,
    CF_OPERATION_PARAMETERS, CF_OPERATION_PARAMETERS_0, CF_OPERATION_TRANSFER_DATA_FLAG_NONE,
    CF_OPERATION_TYPE_TRANSFER_DATA, CF_PIN_STATE_PINNED, CF_PIN_STATE_UNPINNED,
    CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC, CF_PLACEHOLDER_CREATE_INFO, CF_POPULATION_POLICY,
    CF_POPULATION_POLICY_MODIFIER_NONE, CF_POPULATION_POLICY_PRIMARY_FULL,
    CF_REGISTER_FLAG_UPDATE, CF_SET_PIN_FLAG_RECURSE, CF_SYNC_POLICIES, CF_SYNC_REGISTRATION,
    CF_UPDATE_FLAG_DEHYDRATE, CF_UPDATE_FLAG_MARK_IN_SYNC,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_BASIC_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};

/// Mengonversi `&str` / `&OsStr` menjadi UTF-16 null-terminated (`Vec<u16>`) untuk Win32 API.
fn to_wide_null(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// Membuka handle Win32 yang kompatibel dengan file maupun folder (via `FILE_FLAG_BACKUP_SEMANTICS`).
fn open_placeholder_handle(path: &Path) -> Result<HANDLE> {
    let wide = to_wide_null(path);
    // SAFETY: `wide` adalah UTF-16 null-terminated valid; pemanggil wajib menutup handle via `CloseHandle`.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
        .with_context(|| format!("gagal membuka handle Win32 untuk {}", path.display()))?
    };
    Ok(handle)
}

/// Konteks yang diteruskan ke callback C-ABI Windows melalui `callbackcontext`.
struct CallbackContext {
    handler: Arc<dyn CloudFilesHandler>,
    hydration_limiter: Arc<tokio::sync::Semaphore>,
}

pub struct WindowsSyncRootHandle {
    root_path: std::path::PathBuf,
    connection_key: CF_CONNECTION_KEY,
    /// Menyimpan pointer mentah `Box<CallbackContext>` agar tetap hidup selama sync root terhubung.
    ctx_ptr: *mut CallbackContext,
}

// SAFETY: `CF_CONNECTION_KEY` adalah handle numerik dari Windows kernel yang aman dipindahkan antar thread.
unsafe impl Send for WindowsSyncRootHandle {}
unsafe impl Sync for WindowsSyncRootHandle {}

impl Drop for WindowsSyncRootHandle {
    fn drop(&mut self) {
        // SAFETY: Memutus koneksi cfapi terlebih dahulu sebelum membebaskan `CallbackContext`
        // agar tidak ada callback Windows yang masih mengakses pointer setelah dibebaskan.
        unsafe {
            let _ = CfDisconnectSyncRoot(self.connection_key);
            if !self.ctx_ptr.is_null() {
                drop(Box::from_raw(self.ctx_ptr));
                self.ctx_ptr = std::ptr::null_mut();
            }
        }
    }
}

pub fn register_and_connect<H: CloudFilesHandler>(
    cfg: &SyncRootConfig,
    handler: H,
) -> Result<WindowsSyncRootHandle> {
    std::fs::create_dir_all(&cfg.root_path).with_context(|| {
        format!(
            "gagal membuat folder sync root: {}",
            cfg.root_path.display()
        )
    })?;

    let root_wide = to_wide_null(&cfg.root_path);
    let provider_wide = to_wide_null(&cfg.display_name);
    let version_wide = to_wide_null("1.0.0");

    let registration = CF_SYNC_REGISTRATION {
        StructSize: std::mem::size_of::<CF_SYNC_REGISTRATION>() as u32,
        ProviderName: PCWSTR(provider_wide.as_ptr()),
        ProviderVersion: PCWSTR(version_wide.as_ptr()),
        SyncRootIdentity: cfg.sync_root_id.as_ptr() as *const _,
        SyncRootIdentityLength: cfg.sync_root_id.len() as u32,
        ..Default::default()
    };

    let policies = CF_SYNC_POLICIES {
        StructSize: std::mem::size_of::<CF_SYNC_POLICIES>() as u32,
        Hydration: CF_HYDRATION_POLICY {
            Primary: CF_HYDRATION_POLICY_PRIMARY_FULL,
            Modifier: CF_HYDRATION_POLICY_MODIFIER_NONE,
        },
        Population: CF_POPULATION_POLICY {
            Primary: CF_POPULATION_POLICY_PRIMARY_FULL,
            Modifier: CF_POPULATION_POLICY_MODIFIER_NONE,
        },
        ..Default::default()
    };

    // SAFETY: Semua pointer `PCWSTR` dan `SyncRootIdentity` valid selama panggilan `CfRegisterSyncRoot`.
    unsafe {
        CfRegisterSyncRoot(
            PCWSTR(root_wide.as_ptr()),
            &registration,
            &policies,
            CF_REGISTER_FLAG_UPDATE,
        )
        .context("CfRegisterSyncRoot gagal (pastikan drive NTFS dan Windows 10 1809+)")?;
    }

    let ctx = Box::new(CallbackContext {
        handler: Arc::new(handler),
        hydration_limiter: Arc::new(tokio::sync::Semaphore::new(
            cfg.max_parallel_hydrations.max(1),
        )),
    });
    let ctx_ptr = Box::into_raw(ctx);

    let callbacks = [
        CF_CALLBACK_REGISTRATION {
            Type: CF_CALLBACK_TYPE_FETCH_DATA,
            Callback: Some(on_fetch_data),
        },
        CF_CALLBACK_REGISTRATION {
            Type: CF_CALLBACK_TYPE_CANCEL_FETCH_DATA,
            Callback: Some(on_cancel_fetch_data),
        },
        CF_CALLBACK_REGISTRATION {
            Type: CF_CALLBACK_TYPE_FETCH_PLACEHOLDERS,
            Callback: Some(on_fetch_placeholders),
        },
        CF_CALLBACK_REGISTRATION {
            Type: CF_CALLBACK_TYPE_NOTIFY_DELETE,
            Callback: Some(on_notify_delete),
        },
        CF_CALLBACK_REGISTRATION {
            Type: CF_CALLBACK_TYPE_NOTIFY_RENAME,
            Callback: Some(on_notify_rename),
        },
        CF_CALLBACK_REGISTRATION::default(),
    ];

    // SAFETY: `callbacks` diakhiri sentinel kosong dan `ctx_ptr` valid hingga `Drop`.
    let connection_key = unsafe {
        CfConnectSyncRoot(
            PCWSTR(root_wide.as_ptr()),
            callbacks.as_ptr(),
            Some(ctx_ptr as *const _),
            CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO | CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH,
        )
        .map_err(|e| {
            drop(Box::from_raw(ctx_ptr));
            anyhow::anyhow!("CfConnectSyncRoot gagal: {e}")
        })?
    };

    tracing::info!("sync root cfapi terhubung di {}", cfg.root_path.display());

    Ok(WindowsSyncRootHandle {
        root_path: cfg.root_path.clone(),
        connection_key,
        ctx_ptr,
    })
}

impl WindowsSyncRootHandle {
    pub fn create_placeholders(&self, specs: &[PlaceholderSpec]) -> Result<()> {
        if specs.is_empty() {
            return Ok(());
        }

        let root_wide = to_wide_null(&self.root_path);
        let mut wide_names: Vec<Vec<u16>> = Vec::with_capacity(specs.len());
        let mut id_bytes: Vec<[u8; 16]> = Vec::with_capacity(specs.len());
        let mut entries: Vec<CF_PLACEHOLDER_CREATE_INFO> = Vec::with_capacity(specs.len());

        for spec in specs {
            wide_names.push(to_wide_null(spec.relative_path.replace('/', "\\")));
            id_bytes.push(*spec.node_id.as_bytes());
        }

        for (idx, spec) in specs.iter().enumerate() {
            let mut basic_info = FILE_BASIC_INFO::default();
            basic_info.FileAttributes = if spec.is_dir {
                FILE_ATTRIBUTE_DIRECTORY.0
            } else {
                FILE_ATTRIBUTE_NORMAL.0
            };
            basic_info.LastWriteTime = spec.modified_filetime;

            entries.push(CF_PLACEHOLDER_CREATE_INFO {
                RelativeFileName: PCWSTR(wide_names[idx].as_ptr()),
                FsMetadata: CF_FS_METADATA {
                    BasicInfo: basic_info,
                    FileSize: spec.file_size as i64,
                },
                FileIdentity: id_bytes[idx].as_ptr() as *const _,
                FileIdentityLength: 16,
                Flags: CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC,
                ..Default::default()
            });
        }

        let mut processed = 0u32;
        // SAFETY: Seluruh slice `entries`, `wide_names`, dan `id_bytes` masih hidup selama panggilan.
        unsafe {
            CfCreatePlaceholders(
                PCWSTR(root_wide.as_ptr()),
                entries.as_mut_ptr(),
                entries.len() as u32,
                CF_CREATE_FLAG_NONE,
                Some(&mut processed),
            )
            .context("CfCreatePlaceholders gagal")?;
        }
        Ok(())
    }

    /// Memperbarui metadata placeholder yang sudah ada saat file berubah di server (`CfUpdatePlaceholder`).
    pub fn update_placeholder(&self, full_path: &Path, spec: &PlaceholderSpec) -> Result<()> {
        let handle = open_placeholder_handle(full_path)?;
        let mut basic_info = FILE_BASIC_INFO::default();
        basic_info.FileAttributes = if spec.is_dir {
            FILE_ATTRIBUTE_DIRECTORY.0
        } else {
            FILE_ATTRIBUTE_NORMAL.0
        };
        basic_info.LastWriteTime = spec.modified_filetime;

        let fs_meta = CF_FS_METADATA {
            BasicInfo: basic_info,
            FileSize: spec.file_size as i64,
        };
        let id_bytes = *spec.node_id.as_bytes();
        let mut update_usn = 0i64;

        // SAFETY: `handle` valid dan ditutup tepat setelah panggilan `CfUpdatePlaceholder`.
        let res = unsafe {
            CfUpdatePlaceholder(
                handle,
                Some(&fs_meta),
                Some(id_bytes.as_ptr() as *const _),
                16,
                None,
                CF_UPDATE_FLAG_MARK_IN_SYNC | CF_UPDATE_FLAG_DEHYDRATE,
                Some(&mut update_usn),
                None,
            )
            .context("CfUpdatePlaceholder gagal")
        };
        unsafe {
            let _ = CloseHandle(handle);
        }
        res
    }
}

/// Mengatur *Always keep on this device* (`CfSetPinState` + `CfHydratePlaceholder`)
/// atau *Free up space* (`CfSetPinState` + `CfDehydratePlaceholder`) sesuai FR-S9.
pub fn set_pin_mode(full_path: &Path, mode: PinMode) -> Result<()> {
    let handle = open_placeholder_handle(full_path)?;
    // SAFETY: `handle` valid dan ditutup di akhir fungsi.
    let res = unsafe {
        match mode {
            PinMode::AlwaysKeepLocal => {
                CfSetPinState(handle, CF_PIN_STATE_PINNED, CF_SET_PIN_FLAG_RECURSE, None)
                    .context("CfSetPinState(PINNED) gagal")?;
                if full_path.is_file() {
                    CfHydratePlaceholder(handle, 0, -1, CF_HYDRATE_FLAG_NONE, None)
                        .context("CfHydratePlaceholder gagal")?;
                }
                Ok(())
            }
            PinMode::FreeUpSpace => {
                CfSetPinState(handle, CF_PIN_STATE_UNPINNED, CF_SET_PIN_FLAG_RECURSE, None)
                    .context("CfSetPinState(UNPINNED) gagal")?;
                if full_path.is_file() {
                    CfDehydratePlaceholder(handle, 0, -1, CF_DEHYDRATE_FLAG_NONE, None)
                        .context("CfDehydratePlaceholder gagal")?;
                }
                Ok(())
            }
        }
    };
    unsafe {
        let _ = CloseHandle(handle);
    }
    res
}

pub fn unregister_sync_root(root_path: &Path) -> Result<()> {
    let root_wide = to_wide_null(root_path);
    // SAFETY: `root_wide` adalah UTF-16 null-terminated yang valid.
    unsafe {
        CfUnregisterSyncRoot(PCWSTR(root_wide.as_ptr()))
            .context("CfUnregisterSyncRoot gagal")?;
    }
    Ok(())
}

// ============================================================================
// Callback C-ABI dari Windows Cloud Filter Driver
// ============================================================================

/// Callback `FETCH_DATA`: dipanggil Windows saat aplikasi membuka/membaca file placeholder.
unsafe extern "system" fn on_fetch_data(
    callback_info: *const CF_CALLBACK_INFO,
    callback_params: *const CF_CALLBACK_PARAMETERS,
) {
    let info = &*callback_info;
    let params = &*callback_params;
    let ctx = &*(info.CallbackContext as *const CallbackContext);

    if info.FileIdentity.is_null() || info.FileIdentityLength != 16 {
        tracing::error!("FETCH_DATA: FileIdentity tidak valid");
        return;
    }
    let id_slice = std::slice::from_raw_parts(info.FileIdentity as *const u8, 16);
    let Ok(node_id) = Uuid::from_slice(id_slice) else {
        return;
    };

    let fetch = params.Anonymous.FetchData;
    let req_offset = fetch.RequiredFileOffset as u64;
    let req_len = fetch.RequiredLength as u64;
    let file_size = info.FileSize as u64;

    let (offset, length) = align_4kb_range(req_offset, req_len, file_size);

    // Log pemicu hydration besar untuk mendeteksi hydration storm oleh Explorer/Defender (Bagian 9)
    if length >= 16 * 1024 * 1024 {
        tracing::debug!("hydration besar dipicu: node={node_id} offset={offset} len={length}");
    }

    let _permit = ctx.hydration_limiter.try_acquire();

    match ctx.handler.fetch_data(node_id, offset, length) {
        Ok(data) => {
            let op_info = CF_OPERATION_INFO {
                StructSize: std::mem::size_of::<CF_OPERATION_INFO>() as u32,
                Type: CF_OPERATION_TYPE_TRANSFER_DATA,
                ConnectionKey: info.ConnectionKey,
                TransferKey: info.TransferKey,
                ..Default::default()
            };
            let mut op_params = CF_OPERATION_PARAMETERS {
                ParamSize: std::mem::size_of::<CF_OPERATION_PARAMETERS>() as u32,
                Anonymous: CF_OPERATION_PARAMETERS_0 {
                    TransferData:
                        windows::Win32::Storage::CloudFilters::CF_OPERATION_PARAMETERS_0_0 {
                            Flags: CF_OPERATION_TRANSFER_DATA_FLAG_NONE,
                            CompletionStatus: STATUS_SUCCESS,
                            Buffer: data.as_ptr() as *const _,
                            Offset: offset as i64,
                            Length: data.len() as i64,
                        },
                },
            };
            if let Err(err) = CfExecute(&op_info, &mut op_params) {
                tracing::error!("CfExecute TRANSFER_DATA gagal: {err:?}");
            }
        }
        Err(err) => {
            tracing::error!("FETCH_DATA gagal untuk node {node_id}: {err:?}");
        }
    }
}

unsafe extern "system" fn on_cancel_fetch_data(
    callback_info: *const CF_CALLBACK_INFO,
    _callback_params: *const CF_CALLBACK_PARAMETERS,
) {
    let info = &*callback_info;
    tracing::debug!(
        "CANCEL_FETCH_DATA diterima untuk transfer {:?}",
        info.TransferKey
    );
}

unsafe extern "system" fn on_fetch_placeholders(
    _callback_info: *const CF_CALLBACK_INFO,
    _callback_params: *const CF_CALLBACK_PARAMETERS,
) {
    tracing::debug!("FETCH_PLACEHOLDERS dipanggil");
}

unsafe extern "system" fn on_notify_delete(
    callback_info: *const CF_CALLBACK_INFO,
    _callback_params: *const CF_CALLBACK_PARAMETERS,
) {
    let info = &*callback_info;
    let ctx = &*(info.CallbackContext as *const CallbackContext);
    if !info.NormalizedPath.is_null() {
        let path_str = pwstr_to_string(info.NormalizedPath);
        if let Err(err) = ctx.handler.on_delete(&path_str) {
            tracing::error!("NOTIFY_DELETE handler gagal untuk {path_str}: {err:?}");
        }
    }
}

unsafe extern "system" fn on_notify_rename(
    callback_info: *const CF_CALLBACK_INFO,
    callback_params: *const CF_CALLBACK_PARAMETERS,
) {
    let info = &*callback_info;
    let params = &*callback_params;
    let ctx = &*(info.CallbackContext as *const CallbackContext);
    let old_path = pwstr_to_string(info.NormalizedPath);
    let new_path = pwstr_to_string(params.Anonymous.Rename.TargetPath);
    if let Err(err) = ctx.handler.on_rename(&old_path, &new_path) {
        tracing::error!("NOTIFY_RENAME handler gagal ({old_path} -> {new_path}): {err:?}");
    }
}

unsafe fn pwstr_to_string(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    ptr.to_string().unwrap_or_default()
}
