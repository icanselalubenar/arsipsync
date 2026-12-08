//! Server-Sent Events (SSE) untuk pemberitahuan real-time ada perubahan baru (FR-S6 Fase 3).
//! Saat ada perubahan node, server mengirim kursor `seq` terbaru agar client langsung menarik change feed.

use crate::auth::AuthUser;
use crate::AppState;
use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::stream::Stream;
use std::convert::Infallible;
use std::time::Duration;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

/// Endpoint `GET /api/v1/events`
pub async fn sse_events(
    _user: AuthUser,
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.change_tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(seq) => Some(Ok(Event::default()
            .event("change")
            .data(format!("{{\"seq\":{seq}}}")))),
        Err(_) => None,
    });

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(20))
            .text("ping"),
    )
}
