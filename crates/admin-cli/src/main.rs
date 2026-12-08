//! CLI administrator `arsipsync-admin` yang berjalan langsung di VPS (Bagian 8.3).
//! Mendukung: user add|disable|reset-password|list, audit export, restore, stats, backup.

use anyhow::{Context, Result};
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHasher, SaltString};
use argon2::Argon2;
use arsipsync_common::protocol::UserRole;
use chrono::Utc;
use clap::{Parser, Subcommand};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::io::{self, Write};
use std::path::PathBuf;
use std::str::FromStr;
use uuid::Uuid;

#[derive(Parser, Debug)]
#[command(name = "arsipsync-admin", about = "CLI administrasi server ArsipSync")]
struct Cli {
    /// Lokasi file database SQLite server
    #[arg(long, default_value = "/var/lib/arsipsync/arsipsync.db")]
    db: PathBuf,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Kelola akun pengguna
    User {
        #[command(subcommand)]
        action: UserCommands,
    },
    /// Ekspor audit log ke CSV
    Audit {
        #[command(subcommand)]
        action: AuditCommands,
    },
    /// Pulihkan node dari tempat sampah
    Restore {
        /// UUID node yang akan dipulihkan
        #[arg(long)]
        node_id: Uuid,
    },
    /// Tampilkan statistik penggunaan disk dan jumlah data
    Stats,
    /// Backup online SQLite yang konsisten (menggunakan VACUUM INTO)
    Backup {
        /// Path file output backup (.db)
        #[arg(long)]
        output: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
enum UserCommands {
    /// Tambah akun pengguna baru
    Add {
        #[arg(long)]
        username: String,
        #[arg(long)]
        display_name: String,
        #[arg(long, default_value = "staff")]
        role: String,
    },
    /// Nonaktifkan akun dan cabut seluruh perangkatnya
    Disable {
        #[arg(long)]
        username: String,
    },
    /// Reset kata sandi akun dan cabut perangkat lama
    ResetPassword {
        #[arg(long)]
        username: String,
    },
    /// Tampilkan semua akun pengguna
    List,
}

#[derive(Subcommand, Debug)]
enum AuditCommands {
    /// Ekspor audit log ke file CSV
    Export {
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        user: Option<String>,
        #[arg(long)]
        action: Option<String>,
    },
}

fn hash_password_argon2(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("gagal hash kata sandi: {e}"))?;
    Ok(hash.to_string())
}

/// Membaca kata sandi dari stdin secara interaktif agar tidak tercatat di riwayat shell.
fn prompt_password(prompt: &str) -> Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    let pw = input.trim().to_string();
    if pw.len() < 8 {
        anyhow::bail!("kata sandi minimal 8 karakter");
    }
    Ok(pw)
}

async fn connect_db(path: &PathBuf) -> Result<SqlitePool> {
    let url = format!("sqlite://{}", path.display());
    let opts = SqliteConnectOptions::from_str(&url)?.foreign_keys(true);
    SqlitePoolOptions::new()
        .max_connections(2)
        .connect_with(opts)
        .await
        .with_context(|| format!("gagal membuka database: {}", path.display()))
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let db = connect_db(&cli.db).await?;

    match cli.command {
        Commands::User { action } => match action {
            UserCommands::Add {
                username,
                display_name,
                role,
            } => {
                let parsed_role = UserRole::parse(&role)
                    .ok_or_else(|| anyhow::anyhow!("role harus 'admin' atau 'staff'"))?;
                let password = prompt_password("Masukkan kata sandi baru (min 8 karakter): ")?;
                let pw_hash = hash_password_argon2(&password)?;
                let user_id = Uuid::new_v4();
                let now = Utc::now().to_rfc3339();

                let mut tx = db.begin().await?;
                sqlx::query(
                    "INSERT INTO users (id, username, display_name, password_hash, role, is_active, created_at)
                     VALUES (?, ?, ?, ?, ?, 1, ?)",
                )
                .bind(user_id.to_string())
                .bind(username.trim())
                .bind(display_name.trim())
                .bind(&pw_hash)
                .bind(parsed_role.as_str())
                .bind(&now)
                .execute(&mut *tx)
                .await?;

                sqlx::query(
                    "INSERT INTO audit_log (ts_utc, action, result, detail)
                     VALUES (?, 'user_created', 'success', ?)",
                )
                .bind(&now)
                .bind(format!("CLI tambah user {} ({})", username.trim(), parsed_role.as_str()))
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;

                println!("Akun '{}' ({}) berhasil dibuat (ID: {user_id}).", username.trim(), parsed_role.as_str());
            }
            UserCommands::Disable { username } => {
                let now = Utc::now().to_rfc3339();
                let row: Option<(String,)> =
                    sqlx::query_as("SELECT id FROM users WHERE username = ?")
                        .bind(username.trim())
                        .fetch_optional(&db)
                        .await?;
                let Some((uid,)) = row else {
                    anyhow::bail!("user '{}' tidak ditemukan", username.trim());
                };

                let mut tx = db.begin().await?;
                sqlx::query("UPDATE users SET is_active = 0 WHERE id = ?")
                    .bind(&uid)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("UPDATE devices SET revoked_at = ? WHERE user_id = ? AND revoked_at IS NULL")
                    .bind(&now)
                    .bind(&uid)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query(
                    "INSERT INTO audit_log (ts_utc, action, result, detail)
                     VALUES (?, 'user_disabled', 'success', ?)",
                )
                .bind(&now)
                .bind(format!("CLI nonaktifkan user {}", username.trim()))
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;

                println!("Akun '{}' dinonaktifkan dan semua perangkat dicabut.", username.trim());
            }
            UserCommands::ResetPassword { username } => {
                let password = prompt_password("Masukkan kata sandi baru (min 8 karakter): ")?;
                let pw_hash = hash_password_argon2(&password)?;
                let now = Utc::now().to_rfc3339();

                let row: Option<(String,)> =
                    sqlx::query_as("SELECT id FROM users WHERE username = ?")
                        .bind(username.trim())
                        .fetch_optional(&db)
                        .await?;
                let Some((uid,)) = row else {
                    anyhow::bail!("user '{}' tidak ditemukan", username.trim());
                };

                let mut tx = db.begin().await?;
                sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
                    .bind(&pw_hash)
                    .bind(&uid)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("UPDATE devices SET revoked_at = ? WHERE user_id = ? AND revoked_at IS NULL")
                    .bind(&now)
                    .bind(&uid)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query(
                    "INSERT INTO audit_log (ts_utc, action, result, detail)
                     VALUES (?, 'password_reset', 'success', ?)",
                )
                .bind(&now)
                .bind(format!("CLI reset password user {}", username.trim()))
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;

                println!("Kata sandi '{}' diperbarui dan sesi lama dicabut.", username.trim());
            }
            UserCommands::List => {
                let rows: Vec<(String, String, String, String, i64)> = sqlx::query_as(
                    "SELECT id, username, display_name, role, is_active FROM users ORDER BY username ASC",
                )
                .fetch_all(&db)
                .await?;
                println!("{:<36}  {:<16}  {:<20}  {:<6}  STATUS", "ID", "USERNAME", "NAMA", "ROLE");
                for (id, uname, dname, role, active) in rows {
                    println!(
                        "{:<36}  {:<16}  {:<20}  {:<6}  {}",
                        id,
                        uname,
                        dname,
                        role,
                        if active == 1 { "aktif" } else { "nonaktif" }
                    );
                }
            }
        },
        Commands::Audit { action } => match action {
            AuditCommands::Export {
                output,
                user,
                action: act,
            } => {
                let rows: Vec<(i64, String, Option<String>, String, Option<String>, String, Option<String>)> =
                    sqlx::query_as(
                        "SELECT a.id, a.ts_utc, u.username, a.action, a.path, a.result, a.detail
                         FROM audit_log a
                         LEFT JOIN users u ON u.id = a.user_id
                         WHERE (? IS NULL OR u.username = ?)
                           AND (? IS NULL OR a.action = ?)
                         ORDER BY a.id ASC",
                    )
                    .bind(&user)
                    .bind(&user)
                    .bind(&act)
                    .bind(&act)
                    .fetch_all(&db)
                    .await?;

                let mut out = String::from("id,ts_utc,username,action,path,result,detail\n");
                for (id, ts, uname, act_s, path, result, detail) in &rows {
                    out.push_str(&format!(
                        "{},{},{},{},{},{},{}\n",
                        id,
                        ts,
                        uname.as_deref().unwrap_or(""),
                        act_s,
                        path.as_deref().unwrap_or(""),
                        result,
                        detail.as_deref().unwrap_or("").replace(',', ";")
                    ));
                }
                std::fs::write(&output, out)?;
                println!("Berhasil mengekspor {} baris audit ke {}", rows.len(), output.display());
            }
        },
        Commands::Restore { node_id } => {
            let now = Utc::now().to_rfc3339();
            let mut tx = db.begin().await?;
            let res = sqlx::query(
                "UPDATE nodes SET deleted_at = NULL, deleted_by = NULL, rev = rev + 1, mtime = ?
                 WHERE id = ? AND deleted_at IS NOT NULL",
            )
            .bind(&now)
            .bind(node_id.to_string())
            .execute(&mut *tx)
            .await?;

            if res.rows_affected() == 0 {
                anyhow::bail!("node {node_id} tidak ditemukan di tempat sampah");
            }
            sqlx::query(
                "INSERT INTO audit_log (ts_utc, action, node_id, result, detail)
                 VALUES (?, 'restore', ?, 'success', 'CLI restore dari tempat sampah')",
            )
            .bind(&now)
            .bind(node_id.to_string())
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            println!("Node {node_id} berhasil dipulihkan dari tempat sampah.");
        }
        Commands::Stats => {
            let (users,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users WHERE is_active = 1")
                .fetch_one(&db)
                .await?;
            let (files, total_bytes): (i64, i64) = sqlx::query_as(
                "SELECT COUNT(*), COALESCE(SUM(size), 0) FROM nodes WHERE is_dir = 0 AND deleted_at IS NULL",
            )
            .fetch_one(&db)
            .await?;
            let (trash_count,): (i64,) =
                sqlx::query_as("SELECT COUNT(*) FROM nodes WHERE deleted_at IS NOT NULL")
                    .fetch_one(&db)
                    .await?;
            let (versions_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM versions")
                .fetch_one(&db)
                .await?;

            println!("=== Statistik ArsipSync ===");
            println!("Pengguna aktif  : {users}");
            println!("File aktif      : {files}");
            println!("Total ukuran    : {:.2} MiB ({total_bytes} byte)", total_bytes as f64 / (1024.0 * 1024.0));
            println!("Item di sampah  : {trash_count}");
            println!("Total versi     : {versions_count}");
        }
        Commands::Backup { output } => {
            if output.exists() {
                anyhow::bail!("file tujuan backup sudah ada: {}", output.display());
            }
            if let Some(parent) = output.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // VACUUM INTO membuat salinan SQLite yang konsisten meski server sedang berjalan (WAL).
            sqlx::query("VACUUM INTO ?")
                .bind(output.to_string_lossy().to_string())
                .execute(&db)
                .await?;
            println!("Backup konsisten database selesai: {}", output.display());
        }
    }

    Ok(())
}
