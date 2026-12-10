//! Tipe request dan response JSON untuk API `/api/v1`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// ID khusus yang mewakili folder akar (root) arsip bersama.
pub const ROOT_NODE_ID: &str = "root";

/// Ukuran potongan (chunk) unggahan standar: 8 MiB (FR-S7).
pub const DEFAULT_CHUNK_SIZE: usize = 8 * 1024 * 1024;

/// Peran pengguna sesuai D3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UserRole {
    Admin,
    Staff,
}

impl UserRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            UserRole::Admin => "admin",
            UserRole::Staff => "staff",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "admin" => Some(UserRole::Admin),
            "staff" => Some(UserRole::Staff),
            _ => None,
        }
    }
}

// ============================================================================
// Autentikasi
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
    pub device_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterStaffRequest {
    pub username: String,
    pub display_name: String,
    pub password: String,
    pub invite_code: String,
    pub device_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in_secs: i64,
    pub user: UserSummary,
    pub device_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshRequest {
    pub refresh_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in_secs: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogoutRequest {
    pub refresh_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserSummary {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub role: UserRole,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
}

// ============================================================================
// Node (Folder & File) serta Change Feed
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeMetadata {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub is_dir: bool,
    pub size: i64,
    pub content_hash: Option<String>,
    pub current_version: i64,
    pub rev: i64,
    pub created_by: Uuid,
    pub modified_by: Uuid,
    pub mtime: DateTime<Utc>,
    pub deleted_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChildrenResponse {
    pub parent_id: String,
    pub items: Vec<NodeMetadata>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateNodeRequest {
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatchNodeRequest {
    pub new_parent_id: Option<Uuid>,
    pub new_name: Option<String>,
    /// Wajib disertakan untuk optimistic concurrency.
    pub base_rev: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeEntry {
    pub seq: i64,
    pub node_id: Uuid,
    pub change_type: String,
    pub rev: i64,
    pub created_at: DateTime<Utc>,
    pub node: Option<NodeMetadata>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangesResponse {
    pub changes: Vec<ChangeEntry>,
    pub next_seq: i64,
    pub has_more: bool,
}

// ============================================================================
// Unggah Chunk & Resume
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitUploadRequest {
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub size: i64,
    pub blake3_hash: Option<String>,
    /// Versi dasar file jika memperbarui file yang sudah ada (0 untuk file baru).
    pub base_version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitUploadResponse {
    pub upload_id: Uuid,
    pub received: i64,
    pub chunk_size: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadChunkResponse {
    pub upload_id: Uuid,
    pub received: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitUploadRequest {
    pub blake3_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitUploadResponse {
    pub node: NodeMetadata,
}

// ============================================================================
// Versi & Tempat Sampah
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileVersionInfo {
    pub id: Uuid,
    pub node_id: Uuid,
    pub version_no: i64,
    pub size: i64,
    pub hash: String,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreVersionRequest {
    pub version_no: i64,
}

// ============================================================================
// Admin & Audit
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateUserRequest {
    pub username: String,
    pub display_name: String,
    pub password: String,
    pub role: UserRole,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateUserRequest {
    pub display_name: Option<String>,
    pub is_active: Option<bool>,
    pub new_password: Option<String>,
    pub role: Option<UserRole>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub name: String,
    pub last_seen_at: DateTime<Utc>,
    pub last_ip: Option<String>,
    pub revoked_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditLogEntry {
    pub id: i64,
    pub ts_utc: DateTime<Utc>,
    pub user_id: Option<Uuid>,
    pub username: Option<String>,
    pub device_id: Option<Uuid>,
    pub ip: Option<String>,
    pub action: String,
    pub node_id: Option<Uuid>,
    pub path: Option<String>,
    pub version: Option<i64>,
    pub size: Option<i64>,
    pub result: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub db_ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub error: String,
    pub code: String,
}
