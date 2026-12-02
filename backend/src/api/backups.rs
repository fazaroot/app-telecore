//! Backup & restore database SQLite.
//!
//! - Create: snapshot konsisten via `VACUUM INTO`, lalu dienkripsi
//!   AES-256-GCM dengan kunci = SHA-256(passphrase), disimpan sebagai
//!   `backups/telecore-backup-<timestamp>.enc`.
//! - Restore: dekripsi -> cek header SQLite -> `PRAGMA integrity_check` pada
//!   salinan sementara -> bila valid, ditulis ke `<db>.restore-pending` dan
//!   diterapkan saat server restart berikutnya (file DB yang sedang dipakai
//!   pool tidak boleh ditimpa langsung; lihat `db::apply_pending_restore`).

use axum::{
    extract::{Multipart, Path, State},
    Json,
};
use chrono::{Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::path::{Path as FsPath, PathBuf};
use std::str::FromStr;

use crate::bot::telegram::TelegramMessage;
use crate::error::{AppError, AppResult, Envelope};
use crate::models::{de_chat_id, de_opt_chat_id, new_id, now_rfc3339, Backup};
use crate::security::crypto::{decrypt_with_passphrase, encrypt_with_passphrase};
use crate::state::AppState;

const BACKUP_DIR: &str = "backups";
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
/// Batas upload file untuk bot Telegram (sendDocument): 50 MB.
const TELEGRAM_MAX_UPLOAD_BYTES: u64 = 50 * 1024 * 1024;
/// Batas ukuran file backup yang boleh diunggah untuk restore: 100 MB.
const MAX_RESTORE_UPLOAD_BYTES: usize = 100 * 1024 * 1024;

/// Tolak file backup yang melebihi batas upload bot Telegram (fungsi murni).
pub fn check_telegram_upload_size(size_bytes: u64) -> AppResult<()> {
    if size_bytes > TELEGRAM_MAX_UPLOAD_BYTES {
        return Err(AppError::Validation(format!(
            "file backup berukuran {size_bytes} byte melebihi batas upload bot Telegram 50 MB; \
             unduh backup secara manual atau perkecil database terlebih dahulu"
        )));
    }
    Ok(())
}

/// Tolak unggahan restore yang melebihi batas ukuran (fungsi murni).
pub fn check_restore_upload_size(size_bytes: usize) -> AppResult<()> {
    if size_bytes > MAX_RESTORE_UPLOAD_BYTES {
        return Err(AppError::Validation(format!(
            "file backup berukuran {size_bytes} byte melebihi batas unggahan restore 100 MB"
        )));
    }
    Ok(())
}

/// Sanitasi pesan error sebelum disimpan/ditampilkan (error Telegram dari
/// client sudah tersanitasi; redaksi ulang sebagai pertahanan berlapis).
fn sanitize_error_message(message: &str) -> String {
    crate::security::redact::redact_secrets(message)
        .chars()
        .take(500)
        .collect()
}

#[derive(Debug, Deserialize)]
pub struct CreateBackupRequest {
    pub description: Option<String>,
    pub passphrase: String,
}

#[derive(Debug, Deserialize)]
pub struct RestoreBackupRequest {
    pub passphrase: String,
}

fn backup_file_path(filename: &str) -> AppResult<PathBuf> {
    // Cegah path traversal: hanya pakai komponen nama file.
    let base = FsPath::new(filename)
        .file_name()
        .ok_or_else(|| AppError::Validation("nama file backup tidak valid".to_string()))?;
    Ok(FsPath::new(BACKUP_DIR).join(base))
}

async fn fetch_backup(state: &AppState, id: &str) -> AppResult<Backup> {
    sqlx::query_as::<_, Backup>("SELECT * FROM backups WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("backup {id} tidak ditemukan")))
}

// ---------------------------------------------------------------------------
// Kirim backup ke Telegram (v1.7)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct SendBackupToTelegramRequest {
    pub bot_id: String,
    #[serde(deserialize_with = "de_chat_id")]
    pub chat_id: i64,
}

#[derive(Debug, Serialize)]
pub struct SendBackupToTelegramResponse {
    pub sent: bool,
    pub backup_id: String,
    pub filename: String,
    pub size_bytes: i64,
    pub chat_id: i64,
    pub message_id: i64,
}

/// Kirim file backup sebagai dokumen Telegram. Dipakai endpoint manual dan
/// pengiriman auto-backup. Kegagalan Telegram diteruskan sebagai error dan
/// tidak mengubah backup lokal. Mengembalikan pesan Telegram + ukuran file.
async fn deliver_backup_to_telegram(
    state: &AppState,
    backup: &Backup,
    bot_id: &str,
    chat_id: i64,
) -> AppResult<(TelegramMessage, i64)> {
    let bot_id = bot_id.trim();
    if bot_id.is_empty() {
        return Err(AppError::Validation("bot_id wajib diisi".to_string()));
    }
    if chat_id == 0 {
        return Err(AppError::Validation(
            "chat_id harus berupa ID numerik Telegram bukan 0".to_string(),
        ));
    }
    let path = backup_file_path(&backup.filename)?;
    let bytes = std::fs::read(&path).map_err(|_| {
        AppError::NotFound(format!(
            "file backup {} tidak ditemukan di disk",
            backup.filename
        ))
    })?;
    check_telegram_upload_size(bytes.len() as u64)?;
    let size_bytes = bytes.len() as i64;
    let token = crate::bot::get_bot_token(state, bot_id).await?;
    let caption = format!(
        "Backup TeleCore\nFile: {}\nTanggal: {}\nUkuran: {} byte\n\
         File terenkripsi passphrase — passphrase tidak ikut terkirim; \
         simpan passphrase di tempat aman untuk restore.",
        backup.filename, backup.created_at, size_bytes
    );
    let message = state
        .telegram
        .send_media_bytes(
            &token,
            "sendDocument",
            "document",
            chat_id,
            bytes,
            backup.filename.clone(),
            Some(caption),
        )
        .await?;
    Ok((message, size_bytes))
}

pub async fn send_backup_to_telegram(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<SendBackupToTelegramRequest>,
) -> AppResult<Json<Envelope<SendBackupToTelegramResponse>>> {
    let backup = fetch_backup(&state, &id).await?;
    let (message, size_bytes) =
        deliver_backup_to_telegram(&state, &backup, &req.bot_id, req.chat_id).await?;
    crate::services::log_activity(
        &state,
        None,
        "backup_sent_to_telegram",
        Some("backup"),
        Some(&backup.id),
        json!({
            "backup_id": backup.id,
            "filename": backup.filename,
            "chat_id": req.chat_id,
        }),
        "info",
    )
    .await;
    Ok(Envelope::ok(SendBackupToTelegramResponse {
        sent: true,
        backup_id: backup.id,
        filename: backup.filename,
        size_bytes,
        chat_id: req.chat_id,
        message_id: message.message_id,
    }))
}

pub async fn create_backup(
    State(state): State<AppState>,
    Json(req): Json<CreateBackupRequest>,
) -> AppResult<Json<Envelope<Backup>>> {
    if req.passphrase.len() < 8 {
        return Err(AppError::Validation(
            "passphrase minimal 8 karakter".to_string(),
        ));
    }
    let backup = create_backup_internal(&state, &req.passphrase, req.description.as_deref(), false).await?;
    Ok(Envelope::ok(backup))
}

/// Inti pembuatan backup (dipakai endpoint manual DAN auto-backup v1.2).
/// Snapshot konsisten via `VACUUM INTO`, enkripsi AES-256-GCM dengan
/// kunci = SHA-256(passphrase), simpan file + baris DB.
pub async fn create_backup_internal(
    state: &AppState,
    passphrase: &str,
    description: Option<&str>,
    is_automatic: bool,
) -> AppResult<Backup> {
    std::fs::create_dir_all(BACKUP_DIR)
        .map_err(|e| AppError::Internal(format!("gagal membuat direktori backups: {e}")))?;

    // Snapshot konsisten via VACUUM INTO ke file temp (path digenerate sendiri,
    // bukan dari input user — aman dari injeksi SQL).
    let tmp_path = std::env::temp_dir().join(format!("telecore-vacuum-{}.db", new_id()));
    let tmp_str = tmp_path.to_string_lossy().replace('\'', "''");
    let vacuum_sql = format!("VACUUM INTO '{tmp_str}'");
    sqlx::query(&vacuum_sql)
        .execute(&state.pool)
        .await
        .map_err(|e| AppError::Internal(format!("VACUUM INTO gagal: {e}")))?;

    let db_bytes = std::fs::read(&tmp_path)
        .map_err(|e| AppError::Internal(format!("gagal membaca snapshot: {e}")))?;
    let _ = std::fs::remove_file(&tmp_path);

    let encrypted = encrypt_with_passphrase(passphrase, &db_bytes)
        .map_err(|e| AppError::Internal(format!("enkripsi backup gagal: {e}")))?;
    let filename = format!(
        "telecore-backup-{}{}.enc",
        if is_automatic { "auto-" } else { "" },
        Utc::now().format("%Y%m%d-%H%M%S")
    );
    let path = FsPath::new(BACKUP_DIR).join(&filename);
    std::fs::write(&path, &encrypted)
        .map_err(|e| AppError::Internal(format!("gagal menulis file backup: {e}")))?;
    let size = std::fs::metadata(&path)
        .map(|m| m.len() as i64)
        .unwrap_or(0);

    let now = now_rfc3339();
    let id = new_id();
    sqlx::query(
        "INSERT INTO backups (id, filename, size_bytes, description, is_automatic, created_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&filename)
    .bind(size)
    .bind(description)
    .bind(if is_automatic { 1 } else { 0 })
    .bind(&now)
    .execute(&state.pool)
    .await?;
    fetch_backup(state, &id).await
}

// ---------------------------------------------------------------------------
// Auto-backup terjadwal (v1.2)
// ---------------------------------------------------------------------------

/// Apakah auto-backup jatuh tempo (fungsi murni, diuji unit).
/// - daily: jam UTC sekarang == hour DAN belum ada backup hari ini.
/// - weekly: jam UTC sekarang == hour DAN backup terakhir >= 7 hari lalu
///   (atau belum pernah).
pub fn auto_backup_due(
    enabled: bool,
    frequency: &str,
    hour: u32,
    last: Option<chrono::DateTime<Utc>>,
    now: chrono::DateTime<Utc>,
) -> bool {
    if !enabled {
        return false;
    }
    if now.hour() != hour {
        return false;
    }
    let Some(last) = last else { return true };
    match frequency {
        "weekly" => now.signed_duration_since(last).num_days() >= 7,
        _ => last.date_naive() != now.date_naive(), // daily (default)
    }
}

/// ID yang harus dihapus dari daftar terurut terbaru-dulu (fungsi murni).
/// Pertahankan `retention` terbaru, hapus sisanya.
pub fn retention_delete_ids<'a>(ids_newest_first: &'a [String], retention: usize) -> Vec<&'a String> {
    if ids_newest_first.len() <= retention {
        return Vec::new();
    }
    ids_newest_first[retention..].iter().collect()
}

async fn get_auto_setting(state: &AppState, key: &str, default: &str) -> String {
    sqlx::query_scalar::<_, String>("SELECT value FROM app_settings WHERE key = ?")
        .bind(key)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| default.to_string())
}

async fn set_auto_setting(state: &AppState, key: &str, value: &str) {
    let _ = sqlx::query(
        "INSERT INTO app_settings (key, value, updated_at) VALUES (?, ?, ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(value)
    .bind(now_rfc3339())
    .execute(&state.pool)
    .await;
}

#[derive(Debug, Deserialize)]
pub struct AutoBackupSettingsRequest {
    pub enabled: Option<bool>,
    pub frequency: Option<String>, // daily | weekly
    pub hour: Option<i64>,        // 0..23 (UTC)
    pub retention: Option<i64>,
    /// v1.7: kirim hasil auto-backup ke Telegram.
    pub telegram_enabled: Option<bool>,
    /// v1.7: bot pengirim; string kosong = hapus bot tersimpan.
    pub telegram_bot_id: Option<String>,
    /// v1.7: chat tujuan (negatif untuk grup/channel).
    #[serde(default, deserialize_with = "de_opt_chat_id")]
    pub telegram_chat_id: Option<i64>,
}

#[derive(Debug, serde::Serialize)]
pub struct AutoBackupSettingsResponse {
    pub enabled: bool,
    pub frequency: String,
    pub hour: i64,
    pub retention: i64,
    pub last_auto_backup_at: Option<String>,
    pub telegram_enabled: bool,
    pub telegram_bot_id: Option<String>,
    pub telegram_chat_id: Option<i64>,
    pub last_telegram_delivery_at: Option<String>,
    pub last_telegram_error: Option<String>,
}

/// Nilai app_settings opsional: kunci tidak ada / nilai kosong = None.
async fn get_optional_setting(state: &AppState, key: &str) -> Option<String> {
    sqlx::query_scalar::<_, String>("SELECT value FROM app_settings WHERE key = ?")
        .bind(key)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten()
        .filter(|v| !v.trim().is_empty())
}

/// Pengaturan pengiriman auto-backup ke Telegram yang tersimpan.
async fn telegram_delivery_settings(state: &AppState) -> (bool, Option<String>, Option<i64>) {
    let enabled = get_auto_setting(state, "auto_backup_telegram_enabled", "0").await == "1";
    let bot_id = get_optional_setting(state, "auto_backup_telegram_bot_id").await;
    let chat_id = get_optional_setting(state, "auto_backup_telegram_chat_id")
        .await
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|c| *c != 0);
    (enabled, bot_id, chat_id)
}

pub async fn get_auto_settings(
    State(state): State<AppState>,
) -> AppResult<Json<Envelope<AutoBackupSettingsResponse>>> {
    let (telegram_enabled, telegram_bot_id, telegram_chat_id) =
        telegram_delivery_settings(&state).await;
    Ok(Envelope::ok(AutoBackupSettingsResponse {
        enabled: get_auto_setting(&state, "auto_backup_enabled", "0").await == "1",
        frequency: get_auto_setting(&state, "auto_backup_frequency", "daily").await,
        hour: get_auto_setting(&state, "auto_backup_hour", "3")
            .await
            .parse()
            .unwrap_or(3),
        retention: get_auto_setting(&state, "auto_backup_retention", "7")
            .await
            .parse()
            .unwrap_or(7),
        last_auto_backup_at: get_optional_setting(&state, "last_auto_backup_at").await,
        telegram_enabled,
        telegram_bot_id,
        telegram_chat_id,
        last_telegram_delivery_at: get_optional_setting(&state, "last_telegram_delivery_at")
            .await,
        last_telegram_error: get_optional_setting(&state, "last_telegram_error")
            .await
            .map(|v| sanitize_error_message(&v)),
    }))
}

pub async fn update_auto_settings(
    State(state): State<AppState>,
    Json(req): Json<AutoBackupSettingsRequest>,
) -> AppResult<Json<Envelope<AutoBackupSettingsResponse>>> {
    // Validasi semua field dulu agar request yang ditolak tidak
    // meninggalkan perubahan sebagian.
    if let Some(f) = &req.frequency {
        if f != "daily" && f != "weekly" {
            return Err(AppError::Validation(
                "frequency harus 'daily' atau 'weekly'".to_string(),
            ));
        }
    }
    if let Some(h) = req.hour {
        if !(0..=23).contains(&h) {
            return Err(AppError::Validation("hour harus 0..23".to_string()));
        }
    }
    if let Some(r) = req.retention {
        if r < 1 {
            return Err(AppError::Validation("retention minimal 1".to_string()));
        }
    }
    // Nilai Telegram efektif: dari request bila diberikan, selain itu dari
    // yang tersimpan. String bot kosong berarti menghapus bot tersimpan.
    let (stored_enabled, stored_bot_id, stored_chat_id) =
        telegram_delivery_settings(&state).await;
    let mut effective_bot_id = stored_bot_id;
    if let Some(bot_id) = &req.telegram_bot_id {
        let bot_id = bot_id.trim();
        if bot_id.is_empty() {
            effective_bot_id = None;
        } else {
            let exists: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM bots WHERE id = ?")
                    .bind(bot_id)
                    .fetch_one(&state.pool)
                    .await?;
            if exists == 0 {
                return Err(AppError::Validation(format!(
                    "bot {bot_id} tidak ditemukan"
                )));
            }
            effective_bot_id = Some(bot_id.to_string());
        }
    }
    let mut effective_chat_id = stored_chat_id;
    if let Some(chat_id) = req.telegram_chat_id {
        if chat_id == 0 {
            return Err(AppError::Validation(
                "chat_id harus berupa ID numerik Telegram bukan 0".to_string(),
            ));
        }
        effective_chat_id = Some(chat_id);
    }
    let effective_enabled = req.telegram_enabled.unwrap_or(stored_enabled);
    if effective_enabled && (effective_bot_id.is_none() || effective_chat_id.is_none()) {
        return Err(AppError::Validation(
            "pengiriman backup ke Telegram membutuhkan bot_id dan chat_id yang valid"
                .to_string(),
        ));
    }

    if let Some(f) = &req.frequency {
        set_auto_setting(&state, "auto_backup_frequency", f).await;
    }
    if let Some(h) = req.hour {
        set_auto_setting(&state, "auto_backup_hour", &h.to_string()).await;
    }
    if let Some(r) = req.retention {
        set_auto_setting(&state, "auto_backup_retention", &r.to_string()).await;
    }
    if let Some(e) = req.enabled {
        set_auto_setting(&state, "auto_backup_enabled", if e { "1" } else { "0" }).await;
    }
    if req.telegram_bot_id.is_some() {
        set_auto_setting(
            &state,
            "auto_backup_telegram_bot_id",
            effective_bot_id.as_deref().unwrap_or(""),
        )
        .await;
    }
    if let Some(chat_id) = req.telegram_chat_id {
        set_auto_setting(
            &state,
            "auto_backup_telegram_chat_id",
            &chat_id.to_string(),
        )
        .await;
    }
    if let Some(e) = req.telegram_enabled {
        set_auto_setting(
            &state,
            "auto_backup_telegram_enabled",
            if e { "1" } else { "0" },
        )
        .await;
    }
    get_auto_settings(State(state)).await
}

/// Dipanggil scheduler tiap tick: bila jatuh tempo, jalankan backup
/// otomatis + prune retensi. Guard in-flight (static AtomicBool) mencegah
/// dobel saat backup berjalan lebih lama dari interval tick 10 detik.
pub async fn maybe_run_auto_backup(state: &AppState) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let result = maybe_run_auto_backup_inner(state).await;
    RUNNING.store(false, Ordering::SeqCst);
    if let Err(e) = result {
        tracing::warn!("Auto-backup gagal: {e}");
    }
}

async fn maybe_run_auto_backup_inner(state: &AppState) -> anyhow::Result<()> {
    let enabled = get_auto_setting(state, "auto_backup_enabled", "0").await == "1";
    if !enabled {
        return Ok(());
    }
    let frequency = get_auto_setting(state, "auto_backup_frequency", "daily").await;
    let hour: u32 = get_auto_setting(state, "auto_backup_hour", "3")
        .await
        .parse()
        .unwrap_or(3);
    let retention: usize = get_auto_setting(state, "auto_backup_retention", "7")
        .await
        .parse()
        .unwrap_or(7);
    let last: Option<String> = sqlx::query_scalar::<_, String>(
        "SELECT value FROM app_settings WHERE key = 'last_auto_backup_at'",
    )
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten();
    let last_dt = last
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    let now = Utc::now();
    if !auto_backup_due(enabled, &frequency, hour, last_dt, now) {
        return Ok(());
    }
    // Passphrase: pakai yang tersimpan (terenkripsi master key); bila belum
    // ada, generate sekali dan simpan terenkripsi.
    let passphrase = match get_auto_setting(state, "auto_backup_passphrase_enc", "").await {
        enc if !enc.is_empty() => state.crypto.decrypt(&enc)?,
        _ => {
            use rand::RngCore;
            let mut bytes = [0u8; 16];
            rand::rngs::OsRng.fill_bytes(&mut bytes);
            let plain = hex::encode(bytes);
            let enc = state.crypto.encrypt(&plain)?;
            set_auto_setting(state, "auto_backup_passphrase_enc", &enc).await;
            plain
        }
    };
    // Tandai waktu SEBELUM menjalankan backup agar tick berikutnya dalam
    // jam yang sama tidak memicu dobel (backup jalan >10 detik).
    set_auto_setting(state, "last_auto_backup_at", &now.to_rfc3339()).await;
    let backup = create_backup_internal(state, &passphrase, Some("Auto-backup terjadwal"), true)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    tracing::info!("Auto-backup selesai: {}", backup.filename);
    crate::services::log_activity(
        state,
        None,
        "auto_backup_completed",
        Some("backup"),
        Some(&backup.id),
        serde_json::json!({"filename": backup.filename, "frequency": frequency}),
        "info",
    )
    .await;
    // Pengiriman ke Telegram (v1.7) sebelum prune retensi. Kegagalan
    // pengiriman tidak menggagalkan auto-backup: backup lokal tetap ada.
    let (telegram_enabled, telegram_bot_id, telegram_chat_id) =
        telegram_delivery_settings(state).await;
    if telegram_enabled {
        let delivery = match (telegram_bot_id, telegram_chat_id) {
            (Some(bot_id), Some(chat_id)) => {
                deliver_backup_to_telegram(state, &backup, &bot_id, chat_id)
                    .await
                    .map(|_| chat_id)
            }
            _ => Err(AppError::Validation(
                "pengiriman backup ke Telegram aktif tetapi bot_id/chat_id belum diatur"
                    .to_string(),
            )),
        };
        match delivery {
            Ok(chat_id) => {
                set_auto_setting(state, "last_telegram_delivery_at", &now_rfc3339()).await;
                set_auto_setting(state, "last_telegram_error", "").await;
                crate::services::log_activity(
                    state,
                    None,
                    "backup_sent_to_telegram",
                    Some("backup"),
                    Some(&backup.id),
                    serde_json::json!({
                        "backup_id": backup.id,
                        "filename": backup.filename,
                        "chat_id": chat_id,
                    }),
                    "info",
                )
                .await;
            }
            Err(e) => {
                let sanitized = sanitize_error_message(&e.to_string());
                set_auto_setting(state, "last_telegram_error", &sanitized).await;
                crate::services::log_activity(
                    state,
                    None,
                    "auto_backup_telegram_failed",
                    Some("backup"),
                    Some(&backup.id),
                    serde_json::json!({
                        "backup_id": backup.id,
                        "filename": backup.filename,
                        "error": sanitized,
                    }),
                    "error",
                )
                .await;
                crate::api::notifications::create_notification(
                    state,
                    "auto_backup_telegram_failed",
                    "Pengiriman backup ke Telegram gagal",
                    &format!(
                        "Backup {} gagal dikirim ke Telegram: {}",
                        backup.filename, sanitized
                    ),
                    serde_json::json!({
                        "backup_id": backup.id,
                        "filename": backup.filename,
                        "error": sanitized,
                    }),
                )
                .await;
            }
        }
    }
    // Prune retensi: hanya generasi otomatis, terbaru dulu.
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, filename FROM backups WHERE is_automatic = 1 ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    let ids: Vec<String> = rows.iter().map(|(id, _)| id.clone()).collect();
    let to_delete = retention_delete_ids(&ids, retention);
    for id in to_delete {
        if let Some((_, filename)) = rows.iter().find(|(i, _)| i == id) {
            let _ = std::fs::remove_file(FsPath::new(BACKUP_DIR).join(filename));
        }
        let _ = sqlx::query("DELETE FROM backups WHERE id = ?")
            .bind(id)
            .execute(&state.pool)
            .await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn t(y: i32, mo: u32, d: u32, h: u32) -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, 0, 0).unwrap()
    }

    #[test]
    fn auto_backup_due_daily() {
        // Jam cocok, belum pernah backup => due.
        assert!(auto_backup_due(true, "daily", 3, None, t(2026, 11, 25, 3)));
        // Jam tidak cocok => tidak due.
        assert!(!auto_backup_due(true, "daily", 3, None, t(2026, 11, 25, 4)));
        // Sudah backup hari ini pada jam yang sama => tidak due.
        assert!(!auto_backup_due(
            true,
            "daily",
            3,
            Some(t(2026, 11, 25, 3)),
            t(2026, 11, 25, 3)
        ));
        // Backup kemarin => due.
        assert!(auto_backup_due(
            true,
            "daily",
            3,
            Some(t(2026, 11, 24, 3)),
            t(2026, 11, 25, 3)
        ));
        // Disabled => tidak pernah due.
        assert!(!auto_backup_due(false, "daily", 3, None, t(2026, 11, 25, 3)));
    }

    #[test]
    fn auto_backup_due_weekly() {
        // Terakhir 6 hari lalu => belum due.
        assert!(!auto_backup_due(
            true,
            "weekly",
            3,
            Some(t(2026, 11, 19, 3)),
            t(2026, 11, 25, 3)
        ));
        // Terakhir 7 hari lalu => due.
        assert!(auto_backup_due(
            true,
            "weekly",
            3,
            Some(t(2026, 11, 18, 3)),
            t(2026, 11, 25, 3)
        ));
    }

    #[test]
    fn retention_keeps_n_newest_and_deletes_rest() {
        let ids: Vec<String> = (0..5).map(|i| format!("b{i}")).collect();
        // ids sudah urut terbaru dulu: b0 terbaru.
        let del = retention_delete_ids(&ids, 2);
        assert_eq!(del, vec![&"b2".to_string(), &"b3".to_string(), &"b4".to_string()]);
        assert!(retention_delete_ids(&ids, 7).is_empty());
        assert!(retention_delete_ids(&ids, 5).is_empty());
        assert_eq!(retention_delete_ids(&ids, 0).len(), 5);
    }

    // -------------------------------------------------------------------
    // Test v1.7: kirim backup ke Telegram, auto-settings Telegram,
    // pengiriman auto-backup, restore dari file unggahan.
    // -------------------------------------------------------------------

    use crate::bot::telegram::test_support::fake_telegram_server;
    use crate::bot::telegram::TelegramClient;
    use crate::security::Crypto;
    use axum::extract::{Path as AxumPath, State as AxumState};
    use std::sync::Arc;

    /// Serialisasi test yang menulis ke direktori backups/ bersama.
    static BACKUP_FS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn test_passphrase() -> String {
        // Passphrase uji yang jelas palsu, dibangun saat runtime.
        format!("passphrase-uji-{}", "backup".repeat(2))
    }

    fn fake_bot_token() -> String {
        format!("111111111:{}", "FAKE".repeat(9))
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "telecore-backups-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn make_state(tag: &str, telegram: TelegramClient) -> (AppState, PathBuf) {
        let dir = temp_dir(tag);
        let db_path = dir.join("telecore.db");
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&db_path)
                    .create_if_missing(true)
                    .foreign_keys(true),
            )
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        let config = crate::config::Config {
            host: "127.0.0.1".to_string(),
            port: 8080,
            database_url: format!("sqlite:{}", db_path.display()),
            api_key: "api-key-uji".to_string(),
            rust_log: "info".to_string(),
            data_dir: None,
            encryption_key: None,
        };
        let crypto = Arc::new(Crypto::from_key_bytes([7u8; 32]));
        (AppState::new(pool, config, crypto, telegram), db_path)
    }

    async fn seed_bot(state: &AppState, bot_id: &str) {
        let now = now_rfc3339();
        let token = fake_bot_token();
        sqlx::query(
            "INSERT INTO bots (id, name, username, telegram_id, token_encrypted, token_masked, status, is_active, created_at, updated_at) \
             VALUES (?, 'Bot Uji', 'uji_bot', 111111111, ?, ?, 'connected', 1, ?, ?)",
        )
        .bind(bot_id)
        .bind(state.crypto.encrypt(&token).unwrap())
        .bind(Crypto::mask_token(&token))
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    fn canned_message() -> String {
        r#"{"ok":true,"result":{"message_id":42,"chat":{"id":123,"type":"private"},"date":1793412000}}"#
            .to_string()
    }

    fn canned_forbidden() -> String {
        r#"{"ok":false,"error_code":403,"description":"Forbidden: bot was blocked"}"#.to_string()
    }

    fn cleanup_backup_file(filename: &str) {
        let _ = std::fs::remove_file(FsPath::new(BACKUP_DIR).join(filename));
    }

    async fn insert_backup_row(state: &AppState, filename: &str) -> String {
        std::fs::create_dir_all(BACKUP_DIR).unwrap();
        std::fs::write(
            FsPath::new(BACKUP_DIR).join(filename),
            "isi-backup-terenkripsi-uji",
        )
        .unwrap();
        let id = new_id();
        sqlx::query(
            "INSERT INTO backups (id, filename, size_bytes, description, is_automatic, created_at) VALUES (?, ?, ?, 'uji', 0, ?)",
        )
        .bind(&id)
        .bind(filename)
        .bind(27i64)
        .bind(now_rfc3339())
        .execute(&state.pool)
        .await
        .unwrap();
        id
    }

    fn settings_req() -> AutoBackupSettingsRequest {
        AutoBackupSettingsRequest {
            enabled: None,
            frequency: None,
            hour: None,
            retention: None,
            telegram_enabled: None,
            telegram_bot_id: None,
            telegram_chat_id: None,
        }
    }

    #[test]
    fn telegram_and_restore_upload_size_limits() {
        assert!(check_telegram_upload_size(TELEGRAM_MAX_UPLOAD_BYTES).is_ok());
        let err = check_telegram_upload_size(TELEGRAM_MAX_UPLOAD_BYTES + 1).unwrap_err();
        assert!(matches!(err, AppError::Validation(_)));
        assert!(err.to_string().contains("50 MB"));
        assert!(check_restore_upload_size(MAX_RESTORE_UPLOAD_BYTES).is_ok());
        let err = check_restore_upload_size(MAX_RESTORE_UPLOAD_BYTES + 1).unwrap_err();
        assert!(matches!(err, AppError::Validation(_)));
        assert!(err.to_string().contains("100 MB"));
    }

    #[tokio::test]
    async fn send_backup_to_telegram_success_via_mock() {
        let (base, rx) = fake_telegram_server(&canned_message());
        let (state, _db) =
            make_state("send-ok", TelegramClient::with_base_url(base).unwrap()).await;
        seed_bot(&state, "bot-1").await;
        let filename = format!("telecore-backup-test-{}.enc", new_id());
        let backup_id = insert_backup_row(&state, &filename).await;

        let Json(envelope) = send_backup_to_telegram(
            AxumState(state.clone()),
            AxumPath(backup_id.clone()),
            Json(SendBackupToTelegramRequest {
                bot_id: "bot-1".to_string(),
                chat_id: 123,
            }),
        )
        .await
        .unwrap();
        let data = envelope.data.unwrap();
        assert!(data.sent);
        assert_eq!(data.backup_id, backup_id);
        assert_eq!(data.filename, filename);
        assert_eq!(data.chat_id, 123);
        assert_eq!(data.message_id, 42);
        assert!(data.size_bytes > 0);

        let req = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert!(req.contains("sendDocument"), "request: {req}");
        assert!(req.contains(&filename), "request: {req}");

        let logged: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM activity_logs WHERE action = 'backup_sent_to_telegram'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(logged, 1);
        cleanup_backup_file(&filename);
    }

    #[tokio::test]
    async fn send_backup_to_telegram_failure_keeps_local_backup() {
        let (base, _rx) = fake_telegram_server(&canned_forbidden());
        let (state, _db) =
            make_state("send-fail", TelegramClient::with_base_url(base).unwrap()).await;
        seed_bot(&state, "bot-1").await;
        let filename = format!("telecore-backup-test-{}.enc", new_id());
        let backup_id = insert_backup_row(&state, &filename).await;

        let err = send_backup_to_telegram(
            AxumState(state.clone()),
            AxumPath(backup_id.clone()),
            Json(SendBackupToTelegramRequest {
                bot_id: "bot-1".to_string(),
                chat_id: 123,
            }),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("403"), "error: {err}");
        // Backup lokal tidak dihapus/diubah.
        assert!(FsPath::new(BACKUP_DIR).join(&filename).exists());
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM backups WHERE id = ?")
            .bind(&backup_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(rows, 1);
        cleanup_backup_file(&filename);
    }

    #[tokio::test]
    async fn auto_settings_telegram_roundtrip_and_validation() {
        let (state, _db) = make_state("settings", TelegramClient::new().unwrap()).await;
        seed_bot(&state, "bot-1").await;

        // Klien lama: request tanpa field Telegram tetap diterima.
        let mut req = settings_req();
        req.enabled = Some(true);
        let Json(envelope) = update_auto_settings(AxumState(state.clone()), Json(req))
            .await
            .unwrap();
        let data = envelope.data.unwrap();
        assert!(data.enabled);
        assert!(!data.telegram_enabled);
        assert_eq!(data.telegram_bot_id, None);
        assert_eq!(data.telegram_chat_id, None);

        // Aktifkan pengiriman Telegram.
        let mut req = settings_req();
        req.telegram_enabled = Some(true);
        req.telegram_bot_id = Some("bot-1".to_string());
        req.telegram_chat_id = Some(-100123);
        let Json(envelope) = update_auto_settings(AxumState(state.clone()), Json(req))
            .await
            .unwrap();
        let data = envelope.data.unwrap();
        assert!(data.telegram_enabled);
        assert_eq!(data.telegram_bot_id.as_deref(), Some("bot-1"));
        assert_eq!(data.telegram_chat_id, Some(-100123));
        assert_eq!(data.last_telegram_delivery_at, None);
        assert_eq!(data.last_telegram_error, None);

        // Roundtrip lewat GET.
        let Json(envelope) = get_auto_settings(AxumState(state.clone())).await.unwrap();
        let data = envelope.data.unwrap();
        assert!(data.telegram_enabled);
        assert_eq!(data.telegram_bot_id.as_deref(), Some("bot-1"));
        assert_eq!(data.telegram_chat_id, Some(-100123));

        // Bot tidak valid ditolak.
        let mut req = settings_req();
        req.telegram_bot_id = Some("bot-tidak-ada".to_string());
        let err = update_auto_settings(AxumState(state.clone()), Json(req))
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::Validation(_)), "error: {err}");

        // chat_id 0 ditolak.
        let mut req = settings_req();
        req.telegram_chat_id = Some(0);
        let err = update_auto_settings(AxumState(state.clone()), Json(req))
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::Validation(_)), "error: {err}");

        // Hapus bot (string kosong) + matikan pengiriman.
        let mut req = settings_req();
        req.telegram_enabled = Some(false);
        req.telegram_bot_id = Some(String::new());
        let Json(envelope) = update_auto_settings(AxumState(state.clone()), Json(req))
            .await
            .unwrap();
        let data = envelope.data.unwrap();
        assert!(!data.telegram_enabled);
        assert_eq!(data.telegram_bot_id, None);

        // Mengaktifkan tanpa bot efektif ditolak.
        let mut req = settings_req();
        req.telegram_enabled = Some(true);
        let err = update_auto_settings(AxumState(state.clone()), Json(req))
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::Validation(_)), "error: {err}");
    }

    #[tokio::test]
    async fn auto_backup_telegram_delivery_records_success() {
        let _guard = BACKUP_FS_LOCK.lock().await;
        let (base, rx) = fake_telegram_server(&canned_message());
        let (state, _db) =
            make_state("auto-send", TelegramClient::with_base_url(base).unwrap()).await;
        seed_bot(&state, "bot-1").await;
        let mut req = settings_req();
        req.enabled = Some(true);
        req.hour = Some(Utc::now().hour() as i64);
        req.telegram_enabled = Some(true);
        req.telegram_bot_id = Some("bot-1".to_string());
        req.telegram_chat_id = Some(123);
        update_auto_settings(AxumState(state.clone()), Json(req))
            .await
            .unwrap();

        maybe_run_auto_backup_inner(&state).await.unwrap();

        let filename: String =
            sqlx::query_scalar("SELECT filename FROM backups WHERE is_automatic = 1")
                .fetch_one(&state.pool)
                .await
                .unwrap();
        let req = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert!(req.contains("sendDocument"), "request: {req}");
        assert!(req.contains(&filename), "request: {req}");

        let Json(envelope) = get_auto_settings(AxumState(state.clone())).await.unwrap();
        let data = envelope.data.unwrap();
        assert!(data.last_telegram_delivery_at.is_some());
        assert_eq!(data.last_telegram_error, None);
        cleanup_backup_file(&filename);
    }

    #[tokio::test]
    async fn auto_backup_telegram_failure_records_error_and_notification() {
        let _guard = BACKUP_FS_LOCK.lock().await;
        let (base, _rx) = fake_telegram_server(&canned_forbidden());
        let (state, _db) =
            make_state("auto-fail", TelegramClient::with_base_url(base).unwrap()).await;
        seed_bot(&state, "bot-1").await;
        let mut req = settings_req();
        req.enabled = Some(true);
        req.hour = Some(Utc::now().hour() as i64);
        req.telegram_enabled = Some(true);
        req.telegram_bot_id = Some("bot-1".to_string());
        req.telegram_chat_id = Some(123);
        update_auto_settings(AxumState(state.clone()), Json(req))
            .await
            .unwrap();

        maybe_run_auto_backup_inner(&state).await.unwrap();

        // Backup lokal tetap ada.
        let filename: String =
            sqlx::query_scalar("SELECT filename FROM backups WHERE is_automatic = 1")
                .fetch_one(&state.pool)
                .await
                .unwrap();
        assert!(FsPath::new(BACKUP_DIR).join(&filename).exists());

        let Json(envelope) = get_auto_settings(AxumState(state.clone())).await.unwrap();
        let data = envelope.data.unwrap();
        assert_eq!(data.last_telegram_delivery_at, None);
        let error = data.last_telegram_error.expect("error harus tercatat");
        assert!(error.contains("403"), "error: {error}");

        let notifications: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM notifications WHERE type = 'auto_backup_telegram_failed'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(notifications, 1);
        let logged: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM activity_logs WHERE action = 'auto_backup_telegram_failed'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(logged, 1);
        cleanup_backup_file(&filename);
    }

    #[tokio::test]
    async fn restore_upload_roundtrip_and_wrong_passphrase() {
        let _guard = BACKUP_FS_LOCK.lock().await;
        let (state, db_path) =
            make_state("restore-upload", TelegramClient::new().unwrap()).await;
        seed_bot(&state, "marker-bot").await;
        let passphrase = test_passphrase();
        let backup = create_backup_internal(&state, &passphrase, Some("sumber uji"), false)
            .await
            .unwrap();
        let bytes = std::fs::read(backup_file_path(&backup.filename).unwrap()).unwrap();
        let pending = format!("{}.restore-pending", db_path.display());

        // Passphrase salah: error, tanpa staging, tanpa backup pra-restore.
        let count_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM backups")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let err = restore_uploaded_backup(&state, &bytes, "passphrase-salah-uji")
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::Validation(_)), "error: {err}");
        assert!(!FsPath::new(&pending).exists());
        let count_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM backups")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(count_after, count_before);

        // Hapus marker agar terbukti restore mengembalikannya.
        sqlx::query("DELETE FROM bots WHERE id = 'marker-bot'")
            .execute(&state.pool)
            .await
            .unwrap();

        let outcome = restore_uploaded_backup(&state, &bytes, &passphrase)
            .await
            .unwrap();
        assert!(outcome.restored);
        assert!(outcome.restart_required);
        assert!(outcome.requires_restart);
        assert!(FsPath::new(&pending).exists());
        let pre_filename: String =
            sqlx::query_scalar("SELECT filename FROM backups WHERE id = ?")
                .bind(&outcome.pre_restore_backup_id)
                .fetch_one(&state.pool)
                .await
                .unwrap();

        state.pool.close().await;
        crate::db::apply_pending_restore(&db_path.to_string_lossy()).unwrap();
        assert!(!FsPath::new(&pending).exists());

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&db_path)
                    .create_if_missing(false),
            )
            .await
            .unwrap();
        let markers: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM bots WHERE id = 'marker-bot'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(markers, 1);
        pool.close().await;

        cleanup_backup_file(&backup.filename);
        cleanup_backup_file(&pre_filename);
    }
}

pub async fn list_backups(
    State(state): State<AppState>,
) -> AppResult<Json<Envelope<Vec<Backup>>>> {
    let backups = sqlx::query_as::<_, Backup>("SELECT * FROM backups ORDER BY created_at DESC")
        .fetch_all(&state.pool)
        .await?;
    Ok(Envelope::ok(backups))
}

/// Dekripsi + validasi backup terenkripsi: header SQLite dan
/// `PRAGMA integrity_check` pada salinan sementara. Mengembalikan path
/// file sementara berisi database tervalidasi (pemanggil men-stage atau
/// menghapusnya). Passphrase salah / file rusak -> Validation tanpa efek
/// samping.
async fn validate_encrypted_backup(encrypted: &str, passphrase: &str) -> AppResult<PathBuf> {
    // 1. Dekripsi (gagal bila passphrase salah / file rusak).
    let db_bytes = decrypt_with_passphrase(passphrase, encrypted.trim())
        .map_err(|e| AppError::Validation(format!("restore gagal: {e}")))?;

    // 2. Cek header SQLite.
    if db_bytes.len() < 16 || &db_bytes[..16] != SQLITE_HEADER {
        return Err(AppError::Validation(
            "restore gagal: data hasil dekripsi bukan file SQLite yang valid".to_string(),
        ));
    }

    // 3. integrity_check pada salinan sementara.
    let tmp_path = std::env::temp_dir().join(format!("telecore-restore-{}.db", new_id()));
    std::fs::write(&tmp_path, &db_bytes)
        .map_err(|e| AppError::Internal(format!("gagal menulis file restore sementara: {e}")))?;
    let check_result = async {
        let options = SqliteConnectOptions::from_str(&format!(
            "sqlite:{}",
            tmp_path.to_string_lossy()
        ))?
        .create_if_missing(false);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        let result = sqlx::query_scalar::<_, String>("PRAGMA integrity_check")
            .fetch_one(&pool)
            .await?;
        pool.close().await;
        Ok::<String, anyhow::Error>(result)
    }
    .await;
    let integrity = match check_result {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(AppError::Validation(format!(
                "restore gagal: integrity_check tidak bisa dijalankan: {e}"
            )));
        }
    };
    if integrity.trim() != "ok" {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(AppError::Validation(format!(
            "restore gagal: database backup rusak (integrity_check: {integrity})"
        )));
    }
    Ok(tmp_path)
}

/// Stage database tervalidasi untuk diterapkan saat restart berikutnya
/// (DB aktif tidak boleh ditimpa langsung).
fn stage_validated_restore(state: &AppState, tmp_path: &FsPath) -> AppResult<()> {
    let db_path = state.config.db_path();
    if db_path == ":memory:" {
        let _ = std::fs::remove_file(tmp_path);
        return Err(AppError::Validation(
            "restore tidak didukung untuk database in-memory".to_string(),
        ));
    }
    let pending = format!("{db_path}.restore-pending");
    std::fs::rename(tmp_path, &pending)
        .map_err(|e| AppError::Internal(format!("gagal men-stage restore: {e}")))?;
    Ok(())
}

pub async fn restore_backup(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<RestoreBackupRequest>,
) -> AppResult<Json<Envelope<serde_json::Value>>> {
    let backup = fetch_backup(&state, &id).await?;
    let path = backup_file_path(&backup.filename)?;
    let encrypted = std::fs::read_to_string(&path).map_err(|_| {
        AppError::NotFound(format!("file backup {} tidak ditemukan di disk", backup.filename))
    })?;

    let tmp_path = validate_encrypted_backup(&encrypted, &req.passphrase).await?;
    stage_validated_restore(&state, &tmp_path)?;

    Ok(Envelope::ok(json!({
        "restored": true,
        "requires_restart": true,
        "backup_id": backup.id,
        "message": "Backup tervalidasi (dekripsi + header SQLite + integrity_check OK) dan dijadwalkan untuk diterapkan. Restart server agar database dipulihkan.",
    })))
}

// ---------------------------------------------------------------------------
// Restore dari file unggahan (v1.7)
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct RestoreUploadResponse {
    pub restored: bool,
    pub restart_required: bool,
    pub requires_restart: bool,
    pub pre_restore_backup_id: String,
    pub message: String,
}

/// Inti restore dari file unggahan: validasi dulu (tanpa staging dan tanpa
/// backup pra-restore bila passphrase salah / file rusak), lalu buat
/// backup pra-restore dengan passphrase yang sama, lalu stage.
pub(crate) async fn restore_uploaded_backup(
    state: &AppState,
    file_bytes: &[u8],
    passphrase: &str,
) -> AppResult<RestoreUploadResponse> {
    if file_bytes.is_empty() {
        return Err(AppError::Validation(
            "file backup wajib diunggah (field 'file')".to_string(),
        ));
    }
    check_restore_upload_size(file_bytes.len())?;
    if passphrase.is_empty() {
        return Err(AppError::Validation(
            "passphrase wajib diisi (field 'passphrase')".to_string(),
        ));
    }
    if state.config.db_path() == ":memory:" {
        return Err(AppError::Validation(
            "restore tidak didukung untuk database in-memory".to_string(),
        ));
    }
    let encrypted = std::str::from_utf8(file_bytes).map_err(|_| {
        AppError::Validation(
            "restore gagal: file bukan backup TeleCore terenkripsi (.enc) yang valid"
                .to_string(),
        )
    })?;
    let tmp_path = validate_encrypted_backup(encrypted, passphrase).await?;
    let pre_restore = match create_backup_internal(
        state,
        passphrase,
        Some("Sebelum restore dari file"),
        false,
    )
    .await
    {
        Ok(backup) => backup,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e);
        }
    };
    stage_validated_restore(state, &tmp_path)?;
    Ok(RestoreUploadResponse {
        restored: true,
        restart_required: true,
        requires_restart: true,
        pre_restore_backup_id: pre_restore.id,
        message: "File backup tervalidasi (dekripsi + header SQLite + integrity_check OK), \
                  backup pra-restore dibuat, dan restore dijadwalkan untuk diterapkan. \
                  Restart server agar database dipulihkan."
            .to_string(),
    })
}

pub async fn restore_backup_upload(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> AppResult<Json<Envelope<RestoreUploadResponse>>> {
    let mut file: Option<Vec<u8>> = None;
    let mut passphrase: Option<String> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| AppError::Validation("form multipart tidak valid".to_string()))?
    {
        match field.name() {
            Some("file") => {
                file = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|_| {
                            AppError::Validation("gagal membaca file backup".to_string())
                        })?
                        .to_vec(),
                );
            }
            Some("passphrase") => {
                passphrase = Some(field.text().await.map_err(|_| {
                    AppError::Validation("gagal membaca passphrase".to_string())
                })?);
            }
            _ => {
                // Field lain diabaikan, tapi tetap dikonsumsi agar
                // multipart bisa lanjut ke field berikutnya.
                let _ = field.bytes().await;
            }
        }
    }
    let file = file.filter(|bytes| !bytes.is_empty()).ok_or_else(|| {
        AppError::Validation("file backup wajib diunggah (field 'file')".to_string())
    })?;
    let passphrase = passphrase.filter(|value| !value.is_empty()).ok_or_else(|| {
        AppError::Validation("passphrase wajib diisi (field 'passphrase')".to_string())
    })?;
    Ok(Envelope::ok(
        restore_uploaded_backup(&state, &file, &passphrase).await?,
    ))
}

pub async fn delete_backup(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Envelope<serde_json::Value>>> {
    let backup = fetch_backup(&state, &id).await?;
    if let Ok(path) = backup_file_path(&backup.filename) {
        let _ = std::fs::remove_file(path);
    }
    sqlx::query("DELETE FROM backups WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    Ok(Envelope::ok(json!({"deleted": true, "id": id})))
}
