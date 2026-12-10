//! Registrasi seluruh rute HTTP server ArsipSync.

pub mod admin;
pub mod auth;
pub mod files;
pub mod nodes;
pub mod uploads;
pub mod web_admin;

use crate::events::sse_events;
use crate::AppState;
use arsipsync_common::protocol::HealthResponse;
use axum::extract::{DefaultBodyLimit, State};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use tower_http::trace::TraceLayer;

/// `GET /api/v1/health`
async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    let db_ok = sqlx::query("SELECT 1").execute(&state.db).await.is_ok();
    Json(HealthResponse {
        status: if db_ok { "ok" } else { "degraded" }.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        db_ok,
    })
}

/// Membangun router Axum lengkap.
pub fn build_router(state: AppState) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        // Autentikasi
        .route("/auth/login", post(auth::login))
        .route("/auth/register", post(auth::register_staff))
        .route("/auth/refresh", post(auth::refresh))
        .route("/auth/logout", post(auth::logout))
        // Node & Change Feed & SSE
        .route("/nodes", post(nodes::create_node))
        .route("/nodes/{id}/children", get(nodes::list_children))
        .route("/nodes/{id}", patch(nodes::patch_node))
        .route("/nodes/{id}", delete(nodes::delete_node))
        .route("/changes", get(nodes::get_changes))
        .route("/events", get(sse_events))
        // Unggah chunk & resume (batas body 16 MiB per chunk)
        .route("/uploads", post(uploads::init_upload))
        .route(
            "/uploads/{id}",
            get(uploads::get_upload_status)
                .put(uploads::upload_chunk)
                .layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route("/uploads/{id}/commit", post(uploads::commit_upload))
        // Unduh Range, versi, dan tempat sampah
        .route("/files/{id}/content", get(files::download_content))
        .route("/files/{id}/versions", get(files::list_versions))
        .route("/files/{id}/restore", post(files::restore_version))
        .route("/trash", get(files::list_trash))
        .route("/trash/{id}/restore", post(files::restore_trash_item))
        // Admin
        .route("/admin/users", get(admin::list_users).post(admin::create_user))
        .route("/admin/users/{id}", patch(admin::update_user))
        .route("/admin/devices", get(admin::list_devices))
        .route("/admin/devices/{id}/revoke", post(admin::revoke_device))
        .route("/admin/audit", get(admin::query_audit));

    Router::new()
        .nest("/api/v1", api)
        .route("/admin-ui", get(web_admin::admin_ui_page))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
