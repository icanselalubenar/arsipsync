//! Test integrasi server ArsipSync (Fase 1 & Fase 3):
//! 1. Login -> upload chunk -> cek status resume -> resume -> download Range -> 409 Conflict ->
//!    rename -> soft delete -> restore -> audit log JSON & CSV.
//! 2. RBAC (staff dilarang akses /admin/*), penonaktifan akun langsung mencabut token (FR-A4),
//!    dan rate limit login (FR-A5).
//! 3. Riwayat versi & pemulihan versi (FR-V1, FR-V3).

use arsipsync_common::protocol::{
    CommitUploadRequest, CreateUserRequest, InitUploadRequest, LoginRequest, LoginResponse,
    PatchNodeRequest, RestoreVersionRequest, UpdateUserRequest, UserRole,
};
use arsipsync_server::auth::hash_password;
use arsipsync_server::build_state;
use arsipsync_server::config::{AuditConfig, RetentionConfig, SecurityConfig, ServerConfig};
use arsipsync_server::routes::build_router;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use http_body_util::BodyExt;
use std::path::PathBuf;
use tower::ServiceExt;
use uuid::Uuid;

async fn setup_test_app() -> (axum::Router, PathBuf) {
    let base = std::env::temp_dir().join(format!("arsipsync-test-{}", Uuid::new_v4()));
    let config = ServerConfig {
        listen_addr: "127.0.0.1:0".into(),
        database_path: base.join("test.db"),
        blob_dir: base.join("blobs"),
        temp_upload_dir: base.join("tmp"),
        log_dir: base.join("logs"),
        max_file_size_bytes: 2 * 1024 * 1024 * 1024,
        max_active_uploads_per_user: 10,
        retention: RetentionConfig::default(),
        audit: AuditConfig::default(),
        security: SecurityConfig {
            access_token_ttl_secs: 900,
            max_login_attempts: 3,
            login_lockout_secs: 300,
        },
    };

    let state = build_state(config, "rahasia-uji-jwt-minimal-32-karakter-panjang".into())
        .await
        .expect("gagal init state");

    let admin_id = Uuid::new_v4();
    let pw_hash = hash_password("PasswordKuat123!").unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, display_name, password_hash, role, is_active, created_at)
         VALUES (?, 'admin', 'Staf IT', ?, 'admin', 1, ?)",
    )
    .bind(admin_id.to_string())
    .bind(pw_hash)
    .bind(Utc::now().to_rfc3339())
    .execute(&state.db)
    .await
    .unwrap();

    (build_router(state), base)
}

async fn login_helper(app: &axum::Router, username: &str, password: &str) -> LoginResponse {
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&LoginRequest {
                username: username.into(),
                password: password.into(),
                device_name: "PC-Uji".into(),
            })
            .unwrap(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn end_to_end_upload_resume_range_conflict_delete_restore_audit() {
    let (app, temp_dir) = setup_test_app().await;
    let login = login_helper(&app, "admin", "PasswordKuat123!").await;
    let auth_hdr = format!("Bearer {}", login.access_token);

    // 1. Upload v1 dalam 2 chunk + verifikasi status resume GET /uploads/{id}
    let payload_v1 = b"Halo ArsipSync! Ini isi dokumen versi 1 untuk uji Range dan resume.";
    let hash_v1 = blake3::hash(payload_v1).to_hex().to_string();

    let init_req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/uploads")
        .header(header::AUTHORIZATION, &auth_hdr)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&InitUploadRequest {
                parent_id: None,
                name: "Laporan.txt".into(),
                size: payload_v1.len() as i64,
                blake3_hash: Some(hash_v1.clone()),
                base_version: 0,
            })
            .unwrap(),
        ))
        .unwrap();

    let resp = app.clone().oneshot(init_req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let upload_id = serde_json::from_slice::<serde_json::Value>(
        &resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap()["upload_id"]
        .as_str()
        .unwrap()
        .to_string();

    let split = 20;
    let put1 = Request::builder()
        .method(Method::PUT)
        .uri(format!("/api/v1/uploads/{upload_id}?offset=0"))
        .header(header::AUTHORIZATION, &auth_hdr)
        .body(Body::from(payload_v1[..split].to_vec()))
        .unwrap();
    assert_eq!(app.clone().oneshot(put1).await.unwrap().status(), StatusCode::OK);

    // Cek endpoint status resume
    let status_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/v1/uploads/{upload_id}"))
        .header(header::AUTHORIZATION, &auth_hdr)
        .body(Body::empty())
        .unwrap();
    let status_resp = app.clone().oneshot(status_req).await.unwrap();
    assert_eq!(status_resp.status(), StatusCode::OK);
    let status_json: serde_json::Value =
        serde_json::from_slice(&status_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(status_json["received"].as_i64().unwrap(), split as i64);

    // Lanjut chunk 2
    let put2 = Request::builder()
        .method(Method::PUT)
        .uri(format!("/api/v1/uploads/{upload_id}?offset={split}"))
        .header(header::AUTHORIZATION, &auth_hdr)
        .body(Body::from(payload_v1[split..].to_vec()))
        .unwrap();
    assert_eq!(app.clone().oneshot(put2).await.unwrap().status(), StatusCode::OK);

    let commit_req = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/uploads/{upload_id}/commit"))
        .header(header::AUTHORIZATION, &auth_hdr)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&CommitUploadRequest {
                blake3_hash: hash_v1.clone(),
            })
            .unwrap(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(commit_req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let node_id = serde_json::from_slice::<serde_json::Value>(
        &resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap()["node"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 2. Unduh HTTP Range
    let range_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/v1/files/{node_id}/content"))
        .header(header::AUTHORIZATION, &auth_hdr)
        .header(header::RANGE, "bytes=5-13")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(range_req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
    let partial = resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&partial[..], b"ArsipSync");

    // 3. Upload versi 2 lalu pulihkan kembali ke versi 1 (FR-V1 & FR-V3)
    let payload_v2 = b"Ini isi dokumen versi 2 yang lebih baru.";
    let hash_v2 = blake3::hash(payload_v2).to_hex().to_string();
    let init_v2 = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/uploads")
        .header(header::AUTHORIZATION, &auth_hdr)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&InitUploadRequest {
                parent_id: None,
                name: "Laporan.txt".into(),
                size: payload_v2.len() as i64,
                blake3_hash: Some(hash_v2.clone()),
                base_version: 1,
            })
            .unwrap(),
        ))
        .unwrap();
    let v2_id = serde_json::from_slice::<serde_json::Value>(
        &app.clone()
            .oneshot(init_v2)
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap()["upload_id"]
        .as_str()
        .unwrap()
        .to_string();

    let put_v2 = Request::builder()
        .method(Method::PUT)
        .uri(format!("/api/v1/uploads/{v2_id}?offset=0"))
        .header(header::AUTHORIZATION, &auth_hdr)
        .body(Body::from(payload_v2.to_vec()))
        .unwrap();
    assert_eq!(app.clone().oneshot(put_v2).await.unwrap().status(), StatusCode::OK);

    let commit_v2 = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/uploads/{v2_id}/commit"))
        .header(header::AUTHORIZATION, &auth_hdr)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&CommitUploadRequest {
                blake3_hash: hash_v2,
            })
            .unwrap(),
        ))
        .unwrap();
    assert_eq!(app.clone().oneshot(commit_v2).await.unwrap().status(), StatusCode::OK);

    // Pulihkan versi 1 -> menjadi versi 3
    let restore_v1 = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/files/{node_id}/restore"))
        .header(header::AUTHORIZATION, &auth_hdr)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&RestoreVersionRequest { version_no: 1 }).unwrap(),
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(restore_v1).await.unwrap().status(),
        StatusCode::OK
    );

    // 4. Uji 409 Conflict saat base_version usang (1 padahal server sekarang versi 3)
    let stale_init = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/uploads")
        .header(header::AUTHORIZATION, &auth_hdr)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&InitUploadRequest {
                parent_id: None,
                name: "Laporan.txt".into(),
                size: payload_v1.len() as i64,
                blake3_hash: Some(hash_v1.clone()),
                base_version: 1,
            })
            .unwrap(),
        ))
        .unwrap();
    let stale_id = serde_json::from_slice::<serde_json::Value>(
        &app.clone()
            .oneshot(stale_init)
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap()["upload_id"]
        .as_str()
        .unwrap()
        .to_string();

    let put_stale = Request::builder()
        .method(Method::PUT)
        .uri(format!("/api/v1/uploads/{stale_id}?offset=0"))
        .header(header::AUTHORIZATION, &auth_hdr)
        .body(Body::from(payload_v1.to_vec()))
        .unwrap();
    assert_eq!(app.clone().oneshot(put_stale).await.unwrap().status(), StatusCode::OK);

    let commit_stale = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/uploads/{stale_id}/commit"))
        .header(header::AUTHORIZATION, &auth_hdr)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&CommitUploadRequest {
                blake3_hash: hash_v1,
            })
            .unwrap(),
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(commit_stale).await.unwrap().status(),
        StatusCode::CONFLICT
    );

    // 5. Rename, soft delete, lalu pulihkan dari tempat sampah
    let patch_req = Request::builder()
        .method(Method::PATCH)
        .uri(format!("/api/v1/nodes/{node_id}"))
        .header(header::AUTHORIZATION, &auth_hdr)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&PatchNodeRequest {
                new_parent_id: None,
                new_name: Some("Laporan_Final.txt".into()),
                base_rev: 3,
            })
            .unwrap(),
        ))
        .unwrap();
    assert_eq!(app.clone().oneshot(patch_req).await.unwrap().status(), StatusCode::OK);

    let del_req = Request::builder()
        .method(Method::DELETE)
        .uri(format!("/api/v1/nodes/{node_id}"))
        .header(header::AUTHORIZATION, &auth_hdr)
        .body(Body::empty())
        .unwrap();
    assert_eq!(app.clone().oneshot(del_req).await.unwrap().status(), StatusCode::OK);

    let restore_trash = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/trash/{node_id}/restore"))
        .header(header::AUTHORIZATION, &auth_hdr)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(restore_trash).await.unwrap().status(),
        StatusCode::OK
    );

    // 6. Ekspor audit log format CSV (FR-L3)
    let csv_req = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/admin/audit?format=csv")
        .header(header::AUTHORIZATION, &auth_hdr)
        .body(Body::empty())
        .unwrap();
    let csv_resp = app.clone().oneshot(csv_req).await.unwrap();
    assert_eq!(csv_resp.status(), StatusCode::OK);
    let csv_text = String::from_utf8(
        csv_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(csv_text.starts_with("id,ts_utc,username,"));
    assert!(csv_text.contains("restore"));

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[tokio::test]
async fn rbac_disable_user_revokes_token_and_rate_limit_works() {
    let (app, temp_dir) = setup_test_app().await;
    let admin_login = login_helper(&app, "admin", "PasswordKuat123!").await;
    let admin_hdr = format!("Bearer {}", admin_login.access_token);

    // Admin membuat akun staff "budi"
    let create_staff = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/admin/users")
        .header(header::AUTHORIZATION, &admin_hdr)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&CreateUserRequest {
                username: "budi".into(),
                display_name: "Budi Santoso".into(),
                password: "PasswordStaff123!".into(),
                role: UserRole::Staff,
            })
            .unwrap(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(create_staff).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let budi_id = serde_json::from_slice::<serde_json::Value>(
        &resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Staff login
    let staff_login = login_helper(&app, "budi", "PasswordStaff123!").await;
    let staff_hdr = format!("Bearer {}", staff_login.access_token);

    // Staff dilarang mengakses endpoint admin (403 Forbidden)
    let forbidden_req = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/admin/users")
        .header(header::AUTHORIZATION, &staff_hdr)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(forbidden_req).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    // Admin menonaktifkan akun staff -> token lama langsung ditolak (401 Unauthorized, FR-A4)
    let disable_req = Request::builder()
        .method(Method::PATCH)
        .uri(format!("/api/v1/admin/users/{budi_id}"))
        .header(header::AUTHORIZATION, &admin_hdr)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&UpdateUserRequest {
                display_name: None,
                is_active: Some(false),
                new_password: None,
                role: None,
            })
            .unwrap(),
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(disable_req).await.unwrap().status(),
        StatusCode::OK
    );

    let after_disable = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/nodes/root/children")
        .header(header::AUTHORIZATION, &staff_hdr)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(after_disable).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );

    // Uji rate limit login setelah 3 kali gagal (FR-A5)
    for _ in 0..3 {
        let bad_login = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/auth/login")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&LoginRequest {
                    username: "admin".into(),
                    password: "salah".into(),
                    device_name: "Penyerang".into(),
                })
                .unwrap(),
            ))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(bad_login).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }

    let locked_login = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&LoginRequest {
                username: "admin".into(),
                password: "PasswordKuat123!".into(),
                device_name: "Penyerang".into(),
            })
            .unwrap(),
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(locked_login).await.unwrap().status(),
        StatusCode::TOO_MANY_REQUESTS
    );

    let _ = std::fs::remove_dir_all(temp_dir);
}
