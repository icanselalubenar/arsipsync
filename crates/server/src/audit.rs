//! Audit log append-only (FR-L1, FR-L2, FR-L3).
//! Setiap perubahan data wajib menulis audit log dalam transaksi SQLite yang sama.

use chrono::Utc;
use sqlx::{Sqlite, Transaction};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct AuditEvent<'a> {
    pub user_id: Option<Uuid>,
    pub device_id: Option<Uuid>,
    pub ip: Option<&'a str>,
    pub action: &'a str,
    pub node_id: Option<Uuid>,
    pub path: Option<&'a str>,
    pub version: Option<i64>,
    pub size: Option<i64>,
    pub result: &'a str, // "success" atau "failure"
    pub detail: Option<&'a str>,
}

/// Menulis satu baris audit log di dalam transaksi yang sedang berjalan.
pub async fn record_audit_tx(
    tx: &mut Transaction<'_, Sqlite>,
    event: AuditEvent<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO audit_log
         (ts_utc, user_id, device_id, ip, action, node_id, path, version, size, result, detail)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(Utc::now().to_rfc3339())
    .bind(event.user_id.map(|u| u.to_string()))
    .bind(event.device_id.map(|d| d.to_string()))
    .bind(event.ip)
    .bind(event.action)
    .bind(event.node_id.map(|n| n.to_string()))
    .bind(event.path)
    .bind(event.version)
    .bind(event.size)
    .bind(event.result)
    .bind(event.detail)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Menulis satu baris audit log langsung ke pool (untuk aksi non-transaksional seperti login gagal atau read).
pub async fn record_audit_pool(
    pool: &sqlx::SqlitePool,
    event: AuditEvent<'_>,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    record_audit_tx(&mut tx, event).await?;
    tx.commit().await?;
    Ok(())
}

/// Membangun path lengkap sebuah node (mis. "/Laporan/2026/Q4.pptx") untuk keperluan audit log.
pub async fn resolve_node_path(pool: &sqlx::SqlitePool, node_id: Uuid) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut current = Some(node_id.to_string());

    // Batasi 64 level untuk mencegah loop tak berhingga jika ada data korup
    for _ in 0..64 {
        let Some(id) = current else { break };
        let row: Option<(String, Option<String>)> =
            sqlx::query_as("SELECT name, parent_id FROM nodes WHERE id = ?")
                .bind(&id)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten();

        match row {
            Some((name, parent_id)) => {
                parts.push(name);
                current = parent_id;
            }
            None => break,
        }
    }

    parts.reverse();
    format!("/{}", parts.join("/"))
}

/// Mengubah teks menjadi nilai kolom CSV yang aman (RFC 4180).
pub fn csv_escape(val: &str) -> String {
    if val.contains(',') || val.contains('"') || val.contains('\n') || val.contains('\r') {
        format!("\"{}\"", val.replace('"', "\"\""))
    } else {
        val.to_string()
    }
}
