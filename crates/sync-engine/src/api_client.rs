//! HTTP client ArsipSync dengan TLS wajib (rustls), auto-refresh token,
//! retry exponential backoff + jitter, chunked upload 8 MiB + resume persisten (FR-S7),
//! unduhan HTTP Range (FR-S3), unduhan file penuh atomik (untuk macOS folder sync),
//! dan SSE push listener (FR-S6 Fase 3).

use crate::state_db::{ResumableUploadRecord, StateDb};
use anyhow::{bail, Context, Result};
use arsipsync_common::protocol::{
    ChangesResponse, CommitUploadRequest, CommitUploadResponse, CreateNodeRequest,
    InitUploadRequest, InitUploadResponse, LoginRequest, RegisterStaffRequest, LoginResponse, NodeMetadata,
    PatchNodeRequest, RefreshRequest, RefreshResponse, UploadChunkResponse, DEFAULT_CHUNK_SIZE,
};
use bytes::Bytes;
use futures_util::StreamExt;
use rand::Rng;
use reqwest::{Client, StatusCode};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::sync::{mpsc, RwLock};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct TokenPair {
    pub access_token: String,
    pub refresh_token: String,
}

#[derive(Clone)]
pub struct ApiClient {
    base_url: String,
    http: Client,
    sse_http: Client,
    tokens: Arc<RwLock<Option<TokenPair>>>,
}

impl ApiClient {
    /// Membuat `ApiClient`. Menolak URL HTTP biasa demi keamanan (PRD Bagian 11),
    /// kecuali `http://127.0.0.1` / `http://localhost` untuk pengujian lokal.
    pub fn new(base_url: &str) -> Result<Self> {
        let trimmed = base_url.trim_end_matches('/').to_string();
        let is_https = trimmed.starts_with("https://");
        let is_local_dev =
            trimmed.starts_with("http://127.0.0.1") || trimmed.starts_with("http://localhost");
        if !is_https && !is_local_dev {
            bail!("koneksi tidak aman ditolak: alamat server wajib menggunakan HTTPS");
        }

        let http = Client::builder()
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(15))
            .user_agent("ArsipSync-Client/1.0")
            .build()?;

        let sse_http = Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .user_agent("ArsipSync-Client/1.0")
            .build()?;

        Ok(Self {
            base_url: trimmed,
            http,
            sse_http,
            tokens: Arc::new(RwLock::new(None)),
        })
    }

    pub async fn set_tokens(&self, pair: TokenPair) {
        *self.tokens.write().await = Some(pair);
    }

    pub async fn current_refresh_token(&self) -> Option<String> {
        self.tokens
            .read()
            .await
            .as_ref()
            .map(|t| t.refresh_token.clone())
    }

    async fn access_token(&self) -> Result<String> {
        self.tokens
            .read()
            .await
            .as_ref()
            .map(|t| t.access_token.clone())
            .ok_or_else(|| anyhow::anyhow!("belum login"))
    }

    pub async fn login(
        &self,
        username: &str,
        password: &str,
        device_name: &str,
    ) -> Result<LoginResponse> {
        let url = format!("{}/api/v1/auth/login", self.base_url);
        let resp = self
            .http
            .post(&url)
            .json(&LoginRequest {
                username: username.to_string(),
                password: password.to_string(),
                device_name: device_name.to_string(),
            })
            .send()
            .await
            .context("gagal menghubungi server saat login")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!("login gagal ({status}): {body}");
        }

        let data: LoginResponse = resp.json().await?;
        self.set_tokens(TokenPair {
            access_token: data.access_token.clone(),
            refresh_token: data.refresh_token.clone(),
        })
        .await;
        Ok(data)
    }

    /// Mendaftar otomatis sebagai `staff` menggunakan Kode Undangan Kantor dan langsung masuk.
    pub async fn register_staff(
        &self,
        username: &str,
        display_name: &str,
        password: &str,
        invite_code: &str,
        device_name: &str,
    ) -> Result<LoginResponse> {
        let url = format!("{}/api/v1/auth/register", self.base_url);
        let resp = self
            .http
            .post(&url)
            .json(&RegisterStaffRequest {
                username: username.to_string(),
                display_name: display_name.to_string(),
                password: password.to_string(),
                invite_code: invite_code.to_string(),
                device_name: device_name.to_string(),
            })
            .send()
            .await
            .context("gagal menghubungi server saat mendaftar")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!("pendaftaran gagal ({status}): {body}");
        }

        let data: LoginResponse = resp.json().await?;
        self.set_tokens(TokenPair {
            access_token: data.access_token.clone(),
            refresh_token: data.refresh_token.clone(),
        })
        .await;
        Ok(data)
    }

    /// Memperbarui access token secara otomatis memakai refresh token.
    pub async fn refresh_tokens(&self) -> Result<TokenPair> {
        let refresh_token = self
            .current_refresh_token()
            .await
            .ok_or_else(|| anyhow::anyhow!("refresh token tidak tersedia"))?;

        let url = format!("{}/api/v1/auth/refresh", self.base_url);
        let resp = self
            .http
            .post(&url)
            .json(&RefreshRequest { refresh_token })
            .send()
            .await?;

        if !resp.status().is_success() {
            bail!("gagal memperbarui token ({})", resp.status());
        }

        let data: RefreshResponse = resp.json().await?;
        let pair = TokenPair {
            access_token: data.access_token,
            refresh_token: data.refresh_token,
        };
        self.set_tokens(pair.clone()).await;
        Ok(pair)
    }

    /// Mengambil daftar perubahan sejak kursor `seq`.
    pub async fn get_changes(&self, since: i64, limit: i64) -> Result<ChangesResponse> {
        let url = format!("{}/api/v1/changes?since={since}&limit={limit}", self.base_url);
        self.with_auth_retry(|| async {
            let token = self.access_token().await?;
            let resp = self.http.get(&url).bearer_auth(&token).send().await?;
            Ok(resp)
        })
        .await?
        .json()
        .await
        .map_err(Into::into)
    }

    /// Berlangganan stream SSE `GET /api/v1/events` (FR-S6 Fase 3).
    pub fn spawn_sse_listener(&self, notify_tx: mpsc::UnboundedSender<()>) {
        let api = self.clone();
        tokio::spawn(async move {
            let mut backoff_secs = 2u64;
            loop {
                let Ok(token) = api.access_token().await else {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                };
                let url = format!("{}/api/v1/events", api.base_url);
                match api
                    .sse_http
                    .get(&url)
                    .bearer_auth(&token)
                    .header("Accept", "text/event-stream")
                    .send()
                    .await
                {
                    Ok(resp) if resp.status() == StatusCode::UNAUTHORIZED => {
                        let _ = api.refresh_tokens().await;
                        continue;
                    }
                    Ok(resp) if resp.status().is_success() => {
                        backoff_secs = 2;
                        let mut stream = resp.bytes_stream();
                        while let Some(chunk_res) = stream.next().await {
                            match chunk_res {
                                Ok(chunk) => {
                                    if let Ok(text) = std::str::from_utf8(&chunk) {
                                        if text.contains("event: change") || text.contains("\"seq\"")
                                        {
                                            let _ = notify_tx.send(());
                                        }
                                    }
                                }
                                Err(err) => {
                                    tracing::debug!("stream SSE terputus: {err}");
                                    break;
                                }
                            }
                        }
                    }
                    Ok(resp) => {
                        tracing::debug!("SSE ditolak server: HTTP {}", resp.status());
                    }
                    Err(err) => {
                        tracing::debug!("gagal tersambung ke SSE: {err}");
                    }
                }
                tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                backoff_secs = (backoff_secs * 2).min(30);
            }
        });
    }

    /// Membuat folder baru di server.
    pub async fn create_dir(&self, parent_id: Option<Uuid>, name: &str) -> Result<NodeMetadata> {
        let url = format!("{}/api/v1/nodes", self.base_url);
        let req_body = CreateNodeRequest {
            parent_id,
            name: name.to_string(),
            is_dir: true,
        };
        self.with_auth_retry(|| async {
            let token = self.access_token().await?;
            let resp = self
                .http
                .post(&url)
                .bearer_auth(&token)
                .json(&req_body)
                .send()
                .await?;
            Ok(resp)
        })
        .await?
        .json()
        .await
        .map_err(Into::into)
    }

    /// Rename atau pindah node di server (FR-S5).
    pub async fn patch_node(
        &self,
        node_id: Uuid,
        new_parent_id: Option<Uuid>,
        new_name: Option<String>,
        base_rev: i64,
    ) -> Result<NodeMetadata> {
        let url = format!("{}/api/v1/nodes/{node_id}", self.base_url);
        let req_body = PatchNodeRequest {
            new_parent_id,
            new_name,
            base_rev,
        };
        self.with_auth_retry(|| async {
            let token = self.access_token().await?;
            let resp = self
                .http
                .patch(&url)
                .bearer_auth(&token)
                .json(&req_body)
                .send()
                .await?;
            Ok(resp)
        })
        .await?
        .json()
        .await
        .map_err(Into::into)
    }

    /// Soft delete node di server.
    pub async fn delete_node(&self, node_id: Uuid) -> Result<()> {
        let url = format!("{}/api/v1/nodes/{node_id}", self.base_url);
        self.with_auth_retry(|| async {
            let token = self.access_token().await?;
            let resp = self.http.delete(&url).bearer_auth(&token).send().await?;
            Ok(resp)
        })
        .await?;
        Ok(())
    }

    /// Mengunduh rentang byte tertentu untuk hydration on-demand cfapi (FR-S3).
    pub async fn download_range(&self, node_id: Uuid, offset: u64, length: u64) -> Result<Bytes> {
        let end = offset + length.saturating_sub(1);
        let range_hdr = format!("bytes={offset}-{end}");
        let url = format!("{}/api/v1/files/{node_id}/content", self.base_url);

        let resp = self
            .with_auth_retry(|| async {
                let token = self.access_token().await?;
                let resp = self
                    .http
                    .get(&url)
                    .bearer_auth(&token)
                    .header("Range", &range_hdr)
                    .send()
                    .await?;
                Ok(resp)
            })
            .await?;

        Ok(resp.bytes().await?)
    }

    /// Mengunduh file penuh secara streaming ke file sementara `.arsipsync.part` lalu rename atomik
    /// ke `dest_path`. Digunakan oleh client macOS (folder sync dua arah).
    pub async fn download_file_to_path(&self, node_id: Uuid, dest_path: &Path) -> Result<()> {
        if let Some(parent) = dest_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }

        let url = format!("{}/api/v1/files/{node_id}/content", self.base_url);
        let resp = self
            .with_auth_retry(|| async {
                let token = self.access_token().await?;
                let resp = self.http.get(&url).bearer_auth(&token).send().await?;
                Ok(resp)
            })
            .await?;

        let tmp_name = format!(
            "{}.arsipsync.part",
            dest_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("file")
        );
        let tmp_path = dest_path.with_file_name(tmp_name);
        let mut out = File::create(&tmp_path).await?;
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let data = chunk?;
            out.write_all(&data).await?;
        }
        out.flush().await?;
        drop(out);

        tokio::fs::rename(&tmp_path, dest_path).await?;
        Ok(())
    }

    /// Mengecek offset terakhir sesi unggah di server untuk resume pasca putus/crash.
    async fn query_upload_offset(&self, upload_id: Uuid) -> Option<u64> {
        let url = format!("{}/api/v1/uploads/{upload_id}", self.base_url);
        let token = self.access_token().await.ok()?;
        let resp = self.http.get(&url).bearer_auth(&token).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let status: UploadChunkResponse = resp.json().await.ok()?;
        Some(status.received.max(0) as u64)
    }

    /// Mengunggah file secara chunked (8 MiB) dengan resume persisten di `state_db` dan verifikasi BLAKE3.
    pub async fn upload_file_chunked(
        &self,
        state_db: &StateDb,
        rel_path: &str,
        parent_id: Option<Uuid>,
        name: &str,
        local_path: &Path,
        base_version: i64,
    ) -> Result<Option<NodeMetadata>> {
        let mut file = File::open(local_path).await?;
        let mut hasher = blake3::Hasher::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut total_size = 0u64;
        loop {
            let n = file.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            total_size += n as u64;
        }
        let blake3_hash = hasher.finalize().to_hex().to_string();

        let (upload_id, mut offset, chunk_size) =
            if let Some(prev) = state_db.get_active_upload(rel_path).await? {
                if prev.blake3_hash == blake3_hash && prev.total_size == total_size as i64 {
                    if let Some(server_offset) = self.query_upload_offset(prev.upload_id).await {
                        tracing::info!(
                            "melanjutkan unggahan (resume) '{rel_path}' dari offset {server_offset} byte"
                        );
                        (prev.upload_id, server_offset, DEFAULT_CHUNK_SIZE)
                    } else {
                        self.start_new_upload_session(
                            state_db,
                            rel_path,
                            parent_id,
                            name,
                            total_size,
                            &blake3_hash,
                            base_version,
                        )
                        .await?
                    }
                } else {
                    self.start_new_upload_session(
                        state_db,
                        rel_path,
                        parent_id,
                        name,
                        total_size,
                        &blake3_hash,
                        base_version,
                    )
                    .await?
                }
            } else {
                self.start_new_upload_session(
                    state_db,
                    rel_path,
                    parent_id,
                    name,
                    total_size,
                    &blake3_hash,
                    base_version,
                )
                .await?
            };

        file.seek(SeekFrom::Start(offset)).await?;
        let mut chunk_buf = vec![0u8; chunk_size];

        while offset < total_size {
            let n = file.read(&mut chunk_buf).await?;
            if n == 0 {
                break;
            }
            let slice = Bytes::copy_from_slice(&chunk_buf[..n]);
            let put_url = format!("{}/api/v1/uploads/{upload_id}?offset={offset}", self.base_url);

            let chunk_resp: UploadChunkResponse = self
                .with_auth_retry(|| async {
                    let token = self.access_token().await?;
                    let resp = self
                        .http
                        .put(&put_url)
                        .bearer_auth(&token)
                        .body(slice.clone())
                        .send()
                        .await?;
                    Ok(resp)
                })
                .await?
                .json()
                .await?;

            offset = chunk_resp.received as u64;
            let _ = state_db
                .save_active_upload(&ResumableUploadRecord {
                    rel_path: rel_path.to_string(),
                    upload_id,
                    blake3_hash: blake3_hash.clone(),
                    total_size: total_size as i64,
                    uploaded_offset: offset as i64,
                })
                .await;
        }

        let commit_url = format!("{}/api/v1/uploads/{upload_id}/commit", self.base_url);
        let commit_req = CommitUploadRequest { blake3_hash };
        let token = self.access_token().await?;
        let resp = self
            .http
            .post(&commit_url)
            .bearer_auth(&token)
            .json(&commit_req)
            .send()
            .await?;

        let _ = state_db.clear_active_upload(rel_path).await;

        if resp.status() == StatusCode::CONFLICT {
            return Ok(None);
        }
        if !resp.status().is_success() {
            bail!("commit unggahan gagal ({})", resp.status());
        }

        let committed: CommitUploadResponse = resp.json().await?;
        Ok(Some(committed.node))
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_new_upload_session(
        &self,
        state_db: &StateDb,
        rel_path: &str,
        parent_id: Option<Uuid>,
        name: &str,
        total_size: u64,
        blake3_hash: &str,
        base_version: i64,
    ) -> Result<(Uuid, u64, usize)> {
        let init_url = format!("{}/api/v1/uploads", self.base_url);
        let init_req = InitUploadRequest {
            parent_id,
            name: name.to_string(),
            size: total_size as i64,
            blake3_hash: Some(blake3_hash.to_string()),
            base_version,
        };
        let init_resp: InitUploadResponse = self
            .with_auth_retry(|| async {
                let token = self.access_token().await?;
                let resp = self
                    .http
                    .post(&init_url)
                    .bearer_auth(&token)
                    .json(&init_req)
                    .send()
                    .await?;
                Ok(resp)
            })
            .await?
            .json()
            .await?;

        let _ = state_db
            .save_active_upload(&ResumableUploadRecord {
                rel_path: rel_path.to_string(),
                upload_id: init_resp.upload_id,
                blake3_hash: blake3_hash.to_string(),
                total_size: total_size as i64,
                uploaded_offset: init_resp.received,
            })
            .await;

        Ok((
            init_resp.upload_id,
            init_resp.received as u64,
            init_resp.chunk_size.max(DEFAULT_CHUNK_SIZE),
        ))
    }

    /// Menjalankan request dengan auto-refresh 401 serta retry exponential backoff + jitter.
    async fn with_auth_retry<F, Fut>(&self, make_req: F) -> Result<reqwest::Response>
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = Result<reqwest::Response>>,
    {
        let mut delay_ms = 500u64;
        for attempt in 0..4 {
            match make_req().await {
                Ok(resp) if resp.status() == StatusCode::UNAUTHORIZED && attempt == 0 => {
                    self.refresh_tokens().await?;
                    continue;
                }
                Ok(resp) if resp.status().is_server_error() && attempt < 3 => {
                    let jitter: u64 = rand::thread_rng().gen_range(0..250);
                    tokio::time::sleep(Duration::from_millis(delay_ms + jitter)).await;
                    delay_ms *= 2;
                    continue;
                }
                Ok(resp) if resp.status().is_success() => return Ok(resp),
                Ok(resp) => bail!("permintaan ditolak server: HTTP {}", resp.status()),
                Err(err) if attempt < 3 => {
                    tracing::warn!("kesalahan jaringan (percobaan {}): {err}", attempt + 1);
                    let jitter: u64 = rand::thread_rng().gen_range(0..250);
                    tokio::time::sleep(Duration::from_millis(delay_ms + jitter)).await;
                    delay_ms *= 2;
                }
                Err(err) => return Err(err),
            }
        }
        bail!("permintaan gagal setelah beberapa kali percobaan")
    }
}
