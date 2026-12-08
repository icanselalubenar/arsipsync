//! Logika sinkronisasi lintas-platform ArsipSync.
//! Dipisahkan dari Windows Cloud Files API (`cfapi-layer`) agar bisa dites di Linux maupun Windows.

pub mod api_client;
pub mod diff;
pub mod engine;
pub mod queue;
pub mod state_db;
