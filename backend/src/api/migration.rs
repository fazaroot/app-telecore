//! Migrasi data antar-instance TeleCore (v1.6): paket `.telecore-migration`
//! terenkripsi passphrase untuk memindahkan seluruh data (Remote ↔
//! on-device) tanpa kehilangan secret.
//!
//! Format paket:
//! `magic "TCMIG1\n" || u32 BE header_len || header JSON || ciphertext`.
//! Ciphertext = AES-256-GCM dengan kunci Argon2id(passphrase, salt) dan
//! AAD = byte header JSON persis seperti tersimpan. Plaintext:
//! `u32 BE manifest_len || manifest JSON || u64 BE snapshot_len ||
//! snapshot SQLite || 32 byte kunci enkripsi sumber`.
//!
//! Kunci sumber dibawa di dalam paket (terenkripsi passphrase) agar saat
//! impor secret (token bot, secret webhook, kunci AI, passphrase
//! auto-backup) bisa didekripsi lalu dienkripsi ulang dengan kunci tujuan.
//! Passphrase/kunci tidak pernah ditulis ke log atau respons API.
//!
//! Impor bersifat atomik: satu koneksi khusus, `ATTACH` snapshot, satu
//! transaksi `DELETE`+`INSERT ... SELECT` per tabel (irisan kolom
//! target∩sumber) plus transformasi secret di transaksi yang sama.
//! Error apa pun -> ROLLBACK penuh. Tabel `backups` tidak diimpor
//! (riwayat backup tujuan dipertahankan) dan tabel internal
//! `_sqlx_migrations` dilewati agar riwayat migrasi skema tujuan utuh.

use aes_gcm::{
    aead::{Aead, OsRng, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use argon2::{Algorithm, Argon2, Params, Version};
use axum::{
    extract::{Multipart, State},
    http::{header, StatusCode},
    response::Response,
    Json,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use chrono::Utc;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Connection, Row, SqliteConnection, SqlitePool};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::error::{AppError, AppResult, Envelope};
use crate::models::{de_chat_id, new_id, now_rfc3339};
use crate::security::Crypto;
use crate::state::AppState;

const FRAMING_MAGIC: &[u8] = b"TCMIG1\n";
const HEADER_MAGIC: &str = "telecore-migration";
const FORMAT_VERSION: u32 = 1;
const KDF_M_COST: u32 = 19456;
const KDF_T_COST: u32 = 2;
const KDF_P_COST: u32 = 1;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;
const MAX_HEADER_LEN: usize = 64 * 1024;
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
const REQUIRED_TABLES: &[&str] = &["bots", "bot_users", "messages", "automation_workflows"];
/// Tabel yang tidak pernah diimpor dari snapshot.
const SKIPPED_TABLES: &[&str] = &["backups"];

fn validation(msg: impl Into<String>) -> AppError {
    AppError::Validation(msg.into())
}

// ---------------------------------------------------------------------------
// Struktur paket
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KdfParams {
    name: String,
    m_cost: u32,
    t_cost: u32,
    p_cost: u32,
    salt: String, // base64 16 byte
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackageHeader {
    magic: String,
    format_version: u32,
    created_at: String,
    source_version: String,
    kdf: KdfParams,
    nonce: String, // base64 12 byte
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Manifest {
    created_at: String,
    source_version: String,
    counts: BTreeMap<String, i64>,
    tables: Vec<String>,
}

/// Hasil unpack paket. `source_key` adalah secret: Debug manual di bawah
/// meredaksinya agar kunci tidak pernah bocor lewat log/panic.
struct UnpackedPackage {
    header: PackageHeader,
    manifest: Manifest,
    snapshot: Vec<u8>,
    source_key: [u8; KEY_LEN],
}

impl std::fmt::Debug for UnpackedPackage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UnpackedPackage")
            .field("header", &self.header)
            .field("manifest", &self.manifest)
            .field("snapshot_len", &self.snapshot.len())
            .field("source_key", &"****")
            .finish()
    }
}

fn derive_key(
    passphrase: &str,
    salt: &[u8],
    m_cost: u32,
    t_cost: u32,
    p_cost: u32,
) -> AppResult<[u8; KEY_LEN]> {
    let params = Params::new(m_cost, t_cost, p_cost, Some(KEY_LEN))
        .map_err(|_| validation("parameter KDF pada paket migrasi tidak valid"))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = [0u8; KEY_LEN];
    argon
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(|_| validation("gagal menurunkan kunci dari passphrase"))?;
    Ok(key)
}

/// Bungkus snapshot + kunci sumber menjadi paket terenkripsi (fungsi murni).
fn pack_package(
    passphrase: &str,
    manifest: &Manifest,
    snapshot: &[u8],
    source_key: [u8; KEY_LEN],
) -> AppResult<Vec<u8>> {
    let manifest_bytes = serde_json::to_vec(manifest)
        .map_err(|e| AppError::Internal(format!("gagal membuat manifest migrasi: {e}")))?;
    let mut plaintext = Vec::with_capacity(4 + manifest_bytes.len() + 8 + snapshot.len() + KEY_LEN);
    plaintext.extend_from_slice(&(manifest_bytes.len() as u32).to_be_bytes());
    plaintext.extend_from_slice(&manifest_bytes);
    plaintext.extend_from_slice(&(snapshot.len() as u64).to_be_bytes());
    plaintext.extend_from_slice(snapshot);
    plaintext.extend_from_slice(&source_key);

    let mut salt = [0u8; SALT_LEN];
    OsRng.fill_bytes(&mut salt);
    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let header = PackageHeader {
        magic: HEADER_MAGIC.to_string(),
        format_version: FORMAT_VERSION,
        created_at: manifest.created_at.clone(),
        source_version: manifest.source_version.clone(),
        kdf: KdfParams {
            name: "argon2id".to_string(),
            m_cost: KDF_M_COST,
            t_cost: KDF_T_COST,
            p_cost: KDF_P_COST,
            salt: BASE64.encode(salt),
        },
        nonce: BASE64.encode(nonce_bytes),
    };
    let header_bytes = serde_json::to_vec(&header)
        .map_err(|e| AppError::Internal(format!("gagal membuat header migrasi: {e}")))?;

    let key = derive_key(passphrase, &salt, KDF_M_COST, KDF_T_COST, KDF_P_COST)?;
    let cipher = Aes256Gcm::new((&key).into());
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: &plaintext,
                aad: &header_bytes,
            },
        )
        .map_err(|_| AppError::Internal("enkripsi paket migrasi gagal".to_string()))?;

    let mut out = Vec::with_capacity(FRAMING_MAGIC.len() + 4 + header_bytes.len() + ciphertext.len());
    out.extend_from_slice(FRAMING_MAGIC);
    out.extend_from_slice(&(header_bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Buka paket migrasi (fungsi murni). Passphrase salah, paket dirusak, atau
/// header tidak valid -> Validation berbahasa Indonesia, tanpa efek samping.
fn unpack_package(package: &[u8], passphrase: &str) -> AppResult<UnpackedPackage> {
    let invalid = || validation("paket migrasi tidak valid atau rusak");
    if package.len() < FRAMING_MAGIC.len() + 4 || &package[..FRAMING_MAGIC.len()] != FRAMING_MAGIC {
        return Err(validation(
            "file bukan paket migrasi TeleCore (.telecore-migration)",
        ));
    }
    let mut offset = FRAMING_MAGIC.len();
    let header_len = u32::from_be_bytes(
        package[offset..offset + 4]
            .try_into()
            .map_err(|_| invalid())?,
    ) as usize;
    offset += 4;
    if header_len == 0 || header_len > MAX_HEADER_LEN || package.len() < offset + header_len {
        return Err(invalid());
    }
    let header_bytes = &package[offset..offset + header_len];
    offset += header_len;
    let header: PackageHeader = serde_json::from_slice(header_bytes)
        .map_err(|_| validation("header paket migrasi tidak valid"))?;
    if header.magic != HEADER_MAGIC {
        return Err(validation("header paket migrasi tidak valid"));
    }
    if header.format_version != FORMAT_VERSION {
        return Err(validation(format!(
            "versi format paket migrasi {} tidak didukung (didukung: {})",
            header.format_version, FORMAT_VERSION
        )));
    }
    if header.kdf.name != "argon2id" {
        return Err(validation("metode KDF paket migrasi tidak didukung"));
    }
    // Batasi parameter KDF dari header agar paket jahat tidak memicu
    // alokasi memori/CPU berlebihan saat dekripsi.
    if !(8..=262_144).contains(&header.kdf.m_cost)
        || !(1..=10).contains(&header.kdf.t_cost)
        || !(1..=8).contains(&header.kdf.p_cost)
    {
        return Err(validation("parameter KDF pada paket migrasi tidak valid"));
    }
    let salt = BASE64
        .decode(&header.kdf.salt)
        .map_err(|_| validation("salt pada header paket migrasi tidak valid"))?;
    if salt.len() != SALT_LEN {
        return Err(validation("salt pada header paket migrasi tidak valid"));
    }
    let nonce_bytes = BASE64
        .decode(&header.nonce)
        .map_err(|_| validation("nonce pada header paket migrasi tidak valid"))?;
    if nonce_bytes.len() != NONCE_LEN {
        return Err(validation("nonce pada header paket migrasi tidak valid"));
    }
    let ciphertext = &package[offset..];
    if ciphertext.is_empty() {
        return Err(invalid());
    }
    let key = derive_key(
        passphrase,
        &salt,
        header.kdf.m_cost,
        header.kdf.t_cost,
        header.kdf.p_cost,
    )?;
    let cipher = Aes256Gcm::new((&key).into());
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: ciphertext,
                aad: header_bytes,
            },
        )
        .map_err(|_| validation("passphrase salah atau paket migrasi rusak"))?;

    // Plaintext: u32 manifest_len || manifest || u64 snapshot_len ||
    // snapshot || 32 byte kunci sumber.
    if plaintext.len() < 4 + 8 + KEY_LEN {
        return Err(invalid());
    }
    let manifest_len =
        u32::from_be_bytes(plaintext[0..4].try_into().map_err(|_| invalid())?) as usize;
    let mut pos = 4usize;
    if plaintext.len() < pos + manifest_len + 8 + KEY_LEN {
        return Err(invalid());
    }
    let manifest: Manifest = serde_json::from_slice(&plaintext[pos..pos + manifest_len])
        .map_err(|_| validation("manifest paket migrasi tidak valid"))?;
    pos += manifest_len;
    let snapshot_len =
        u64::from_be_bytes(plaintext[pos..pos + 8].try_into().map_err(|_| invalid())?) as usize;
    pos += 8;
    if plaintext.len() != pos + snapshot_len + KEY_LEN {
        return Err(invalid());
    }
    let snapshot = plaintext[pos..pos + snapshot_len].to_vec();
    pos += snapshot_len;
    let mut source_key = [0u8; KEY_LEN];
    source_key.copy_from_slice(&plaintext[pos..pos + KEY_LEN]);
    Ok(UnpackedPackage {
        header,
        manifest,
        snapshot,
        source_key,
    })
}

// ---------------------------------------------------------------------------
// Snapshot: pembuatan, validasi, inspeksi
// ---------------------------------------------------------------------------

/// File temp snapshot yang dibersihkan otomatis saat Drop.
struct TempSnapshot {
    path: PathBuf,
}

impl Drop for TempSnapshot {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(format!("{}-wal", self.path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", self.path.display()));
        let _ = std::fs::remove_file(format!("{}-journal", self.path.display()));
    }
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn is_user_table(name: &str) -> bool {
    // v1.8: tabel bayangan FTS5 (knowledge_fts_data/_idx/_content/
    // _docsize/_config) tidak boleh disalin langsung — indeks dibangun
    // ulang oleh INSERT ke knowledge_fts itu sendiri.
    !name.starts_with("sqlite_")
        && name != "_sqlx_migrations"
        && !name.starts_with("knowledge_fts_")
}

#[derive(Debug, Clone)]
struct SnapshotInfo {
    tables: Vec<String>,
    counts: BTreeMap<String, i64>,
}

/// Snapshot konsisten dari pool aktif via VACUUM INTO (pola backups.rs).
async fn snapshot_bytes(pool: &SqlitePool) -> AppResult<Vec<u8>> {
    let tmp = TempSnapshot {
        path: std::env::temp_dir().join(format!("telecore-migration-{}.db", new_id())),
    };
    let tmp_str = tmp.path.to_string_lossy().replace('\'', "''");
    sqlx::query(&format!("VACUUM INTO '{tmp_str}'"))
        .execute(pool)
        .await
        .map_err(|e| AppError::Internal(format!("VACUUM INTO gagal: {e}")))?;
    std::fs::read(&tmp.path)
        .map_err(|e| AppError::Internal(format!("gagal membaca snapshot: {e}")))
}

async fn open_snapshot_pool(path: &Path) -> AppResult<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(false)
        .read_only(true)
        .foreign_keys(false);
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .map_err(|_| validation("snapshot di dalam paket migrasi tidak bisa dibuka"))
}

/// Validasi snapshot: header SQLite, integrity_check ok, tabel wajib ada.
/// Mengembalikan daftar tabel + jumlah baris yang dihitung dari snapshot.
async fn inspect_snapshot(path: &Path) -> AppResult<SnapshotInfo> {
    let pool = open_snapshot_pool(path).await?;
    let result = inspect_snapshot_pool(&pool).await;
    pool.close().await;
    result
}

async fn inspect_snapshot_pool(pool: &SqlitePool) -> AppResult<SnapshotInfo> {
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(pool)
        .await
        .map_err(|_| validation("integrity_check snapshot migrasi tidak bisa dijalankan"))?;
    if integrity.trim() != "ok" {
        return Err(validation(format!(
            "snapshot migrasi rusak (integrity_check: {})",
            integrity.trim()
        )));
    }
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .map_err(|_| validation("snapshot migrasi tidak bisa dibaca"))?;
    let tables: Vec<String> = rows
        .into_iter()
        .map(|(name,)| name)
        .filter(|name| is_user_table(name))
        .collect();
    let missing: Vec<&str> = REQUIRED_TABLES
        .iter()
        .copied()
        .filter(|required| !tables.iter().any(|t| t == required))
        .collect();
    if !missing.is_empty() {
        return Err(validation(format!(
            "snapshot migrasi tidak lengkap: tabel wajib tidak ditemukan ({})",
            missing.join(", ")
        )));
    }
    let mut counts = BTreeMap::new();
    for table in &tables {
        let count: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM {}",
            quote_ident(table)
        ))
        .fetch_one(pool)
        .await
        .map_err(|_| validation("snapshot migrasi tidak bisa dibaca"))?;
        counts.insert(table.clone(), count);
    }
    Ok(SnapshotInfo { tables, counts })
}

/// Tulis byte snapshot ke file temp setelah cek header SQLite, lalu
/// validasi + inspeksi. File temp hidup selama TempSnapshot belum Drop.
async fn stage_snapshot(snapshot: &[u8]) -> AppResult<(TempSnapshot, SnapshotInfo)> {
    if snapshot.len() < SQLITE_HEADER.len() || &snapshot[..SQLITE_HEADER.len()] != SQLITE_HEADER {
        return Err(validation(
            "snapshot di dalam paket migrasi bukan file SQLite yang valid",
        ));
    }
    let tmp = TempSnapshot {
        path: std::env::temp_dir().join(format!("telecore-migration-import-{}.db", new_id())),
    };
    std::fs::write(&tmp.path, snapshot)
        .map_err(|e| AppError::Internal(format!("gagal menulis snapshot sementara: {e}")))?;
    let info = inspect_snapshot(&tmp.path).await?;
    Ok((tmp, info))
}

async fn target_tables(pool: &SqlitePool) -> AppResult<Vec<String>> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name,)| name)
        .filter(|name| is_user_table(name))
        .collect())
}

// ---------------------------------------------------------------------------
// Secret: hitung preview + transformasi
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct SecretsPreview {
    pub bots: i64,
    pub webhooks: i64,
    pub ai_providers: i64,
    pub undecryptable: i64,
}

/// Hitung secret pada snapshot dan berapa yang gagal didekripsi kunci
/// sumber. Kategori = jumlah secret yang ada; undecryptable = total yang
/// gagal (termasuk passphrase auto-backup bila rusak).
async fn count_snapshot_secrets(
    pool: &SqlitePool,
    tables: &[String],
    source: &Crypto,
) -> SecretsPreview {
    let mut preview = SecretsPreview {
        bots: 0,
        webhooks: 0,
        ai_providers: 0,
        undecryptable: 0,
    };
    if tables.iter().any(|t| t == "bots") {
        if let Ok(rows) =
            sqlx::query_scalar::<_, String>("SELECT token_encrypted FROM bots")
                .fetch_all(pool)
                .await
        {
            preview.bots = rows.len() as i64;
            preview.undecryptable +=
                rows.iter().filter(|enc| source.decrypt(enc).is_err()).count() as i64;
        }
    }
    if tables.iter().any(|t| t == "outgoing_webhooks") {
        if let Ok(rows) = sqlx::query_scalar::<_, String>(
            "SELECT secret_encrypted FROM outgoing_webhooks WHERE secret_encrypted IS NOT NULL",
        )
        .fetch_all(pool)
        .await
        {
            preview.webhooks = rows.len() as i64;
            preview.undecryptable +=
                rows.iter().filter(|enc| source.decrypt(enc).is_err()).count() as i64;
        }
    }
    if tables.iter().any(|t| t == "ai_providers") {
        if let Ok(rows) = sqlx::query_scalar::<_, String>(
            "SELECT api_key_encrypted FROM ai_providers WHERE api_key_encrypted IS NOT NULL",
        )
        .fetch_all(pool)
        .await
        {
            preview.ai_providers = rows.len() as i64;
            preview.undecryptable +=
                rows.iter().filter(|enc| source.decrypt(enc).is_err()).count() as i64;
        }
    }
    if tables.iter().any(|t| t == "app_settings") {
        if let Ok(Some(enc)) = sqlx::query_scalar::<_, String>(
            "SELECT value FROM app_settings WHERE key = 'auto_backup_passphrase_enc'",
        )
        .fetch_optional(pool)
        .await
        {
            if !enc.is_empty() && source.decrypt(&enc).is_err() {
                preview.undecryptable += 1;
            }
        }
    }
    preview
}

fn build_warnings(
    info: &SnapshotInfo,
    target: &[String],
    source_version: &str,
    undecryptable: i64,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for table in &info.tables {
        if SKIPPED_TABLES.contains(&table.as_str()) {
            warnings.push(format!(
                "tabel '{table}' tidak diimpor (riwayat backup tujuan dipertahankan)"
            ));
        } else if !target.iter().any(|t| t == table) {
            warnings.push(format!(
                "tabel '{table}' tidak ada di database tujuan dan akan dilewati"
            ));
        }
    }
    if source_version != env!("CARGO_PKG_VERSION") {
        warnings.push(format!(
            "versi sumber {source_version} berbeda dengan versi tujuan {}; kolom yang tidak cocok akan dilewati",
            env!("CARGO_PKG_VERSION")
        ));
    }
    if undecryptable > 0 {
        warnings.push(format!(
            "{undecryptable} secret tidak bisa didekripsi dengan kunci sumber dan akan dikosongkan saat impor"
        ));
    }
    warnings
}

// ---------------------------------------------------------------------------
// Ekspor
// ---------------------------------------------------------------------------

fn migration_filename() -> String {
    format!(
        "telecore-migration-{}.telecore-migration",
        Utc::now().format("%Y%m%d-%H%M%S")
    )
}

fn check_passphrase_len(passphrase: &str) -> AppResult<()> {
    if passphrase.chars().count() < 8 {
        return Err(validation("passphrase minimal 8 karakter"));
    }
    Ok(())
}

/// Buat paket migrasi dari database aktif. Paket tidak disimpan sebagai
/// baris backup; byte paket dikembalikan ke pemanggil.
pub(crate) async fn build_export_package(
    state: &AppState,
    passphrase: &str,
) -> AppResult<(Vec<u8>, String)> {
    check_passphrase_len(passphrase)?;
    let snapshot = snapshot_bytes(&state.pool).await?;
    let (_tmp, info) = stage_snapshot(&snapshot).await?;
    let manifest = Manifest {
        created_at: now_rfc3339(),
        source_version: env!("CARGO_PKG_VERSION").to_string(),
        counts: info.counts,
        tables: info.tables,
    };
    let package = pack_package(passphrase, &manifest, &snapshot, state.crypto.key_bytes())?;
    Ok((package, migration_filename()))
}

#[derive(Debug, Deserialize)]
pub struct ExportMigrationRequest {
    pub passphrase: String,
}

pub async fn export_migration(
    State(state): State<AppState>,
    Json(req): Json<ExportMigrationRequest>,
) -> AppResult<Response> {
    let (package, filename) = build_export_package(&state, &req.passphrase).await?;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{filename}\""),
        )
        .body(axum::body::Body::from(package))
        .map_err(|e| AppError::Internal(format!("gagal membuat respons unduhan: {e}")))
}

// ---------------------------------------------------------------------------
// Preview (tidak mengubah database tujuan)
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct PreviewResponse {
    pub source_version: String,
    pub created_at: String,
    pub counts: BTreeMap<String, i64>,
    pub warnings: Vec<String>,
    pub secrets: SecretsPreview,
}

pub(crate) async fn preview_package(
    state: &AppState,
    package: &[u8],
    passphrase: &str,
) -> AppResult<PreviewResponse> {
    let unpacked = unpack_package(package, passphrase)?;
    let (tmp, info) = stage_snapshot(&unpacked.snapshot).await?;
    let source = Crypto::from_key_bytes(unpacked.source_key);
    let pool = open_snapshot_pool(&tmp.path).await?;
    let secrets = count_snapshot_secrets(&pool, &info.tables, &source).await;
    pool.close().await;
    let target = target_tables(&state.pool).await?;
    let warnings = build_warnings(
        &info,
        &target,
        &unpacked.header.source_version,
        secrets.undecryptable,
    );
    Ok(PreviewResponse {
        source_version: unpacked.header.source_version,
        created_at: unpacked.header.created_at,
        counts: info.counts,
        warnings,
        secrets,
    })
}

// ---------------------------------------------------------------------------
// Impor atomik
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct ImportResponse {
    pub pre_import_backup_id: String,
    pub counts: BTreeMap<String, i64>,
    pub warnings: Vec<String>,
    pub secrets_transformed: i64,
    pub secrets_cleared: i64,
    pub polling_restarted: bool,
}

struct ImportTxOutcome {
    imported_tables: Vec<String>,
    warnings: Vec<String>,
    secrets_transformed: i64,
    secrets_cleared: i64,
}

async fn table_columns(
    conn: &mut SqliteConnection,
    schema: &str,
    table: &str,
) -> AppResult<Vec<String>> {
    let escaped = table.replace('\'', "''");
    let rows = sqlx::query(&format!("PRAGMA {schema}.table_info('{escaped}')"))
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
    let mut cols = Vec::new();
    for row in rows {
        let name: String = row
            .try_get("name")
            .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
        cols.push(name);
    }
    Ok(cols)
}

async fn exec_tx(conn: &mut SqliteConnection, sql: &str) -> AppResult<()> {
    sqlx::query(sql)
        .execute(&mut *conn)
        .await
        .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
    Ok(())
}

/// Transformasi secret di dalam transaksi impor yang sama: dekripsi kunci
/// sumber -> enkripsi kunci tujuan. Gagal dekripsi -> secret dikosongkan
/// sesuai aturan per kolom (impor tetap berlanjut).
async fn transform_secrets(
    conn: &mut SqliteConnection,
    imported: &[String],
    source: &Crypto,
    target: &Crypto,
) -> AppResult<(i64, i64)> {
    let mut transformed: i64 = 0;
    let mut cleared: i64 = 0;
    let has = |table: &str| imported.iter().any(|t| t == table);

    if has("bots") {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT id, token_encrypted FROM bots")
                .fetch_all(&mut *conn)
                .await
                .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
        for (id, encrypted) in rows {
            match source.decrypt(&encrypted) {
                Ok(plain) => {
                    let new_encrypted = target
                        .encrypt(&plain)
                        .map_err(|_| validation("impor gagal dan dibatalkan: enkripsi token bot gagal"))?;
                    let masked = Crypto::mask_token(&plain);
                    sqlx::query("UPDATE bots SET token_encrypted = ?, token_masked = ? WHERE id = ?")
                        .bind(&new_encrypted)
                        .bind(&masked)
                        .bind(&id)
                        .execute(&mut *conn)
                        .await
                        .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
                    transformed += 1;
                }
                Err(_) => {
                    let empty_encrypted = target
                        .encrypt("")
                        .map_err(|_| validation("impor gagal dan dibatalkan: enkripsi token bot gagal"))?;
                    sqlx::query(
                        "UPDATE bots SET token_encrypted = ?, token_masked = '****', is_active = 0 WHERE id = ?",
                    )
                    .bind(&empty_encrypted)
                    .bind(&id)
                    .execute(&mut *conn)
                    .await
                    .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
                    cleared += 1;
                }
            }
        }
    }

    if has("outgoing_webhooks") {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT id, secret_encrypted FROM outgoing_webhooks WHERE secret_encrypted IS NOT NULL",
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
        for (id, encrypted) in rows {
            match source.decrypt(&encrypted) {
                Ok(plain) => {
                    let new_encrypted = target
                        .encrypt(&plain)
                        .map_err(|_| validation("impor gagal dan dibatalkan: enkripsi secret webhook gagal"))?;
                    sqlx::query("UPDATE outgoing_webhooks SET secret_encrypted = ? WHERE id = ?")
                        .bind(&new_encrypted)
                        .bind(&id)
                        .execute(&mut *conn)
                        .await
                        .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
                    transformed += 1;
                }
                Err(_) => {
                    sqlx::query("UPDATE outgoing_webhooks SET secret_encrypted = NULL WHERE id = ?")
                        .bind(&id)
                        .execute(&mut *conn)
                        .await
                        .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
                    cleared += 1;
                }
            }
        }
    }

    if has("ai_providers") {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT id, api_key_encrypted FROM ai_providers WHERE api_key_encrypted IS NOT NULL",
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
        for (id, encrypted) in rows {
            match source.decrypt(&encrypted) {
                Ok(plain) => {
                    let new_encrypted = target
                        .encrypt(&plain)
                        .map_err(|_| validation("impor gagal dan dibatalkan: enkripsi kunci AI gagal"))?;
                    // Format api_key_last4 sama dengan helper ai_providers
                    // (Crypto::mask_token: "****" + 4 karakter terakhir).
                    let last4 = Crypto::mask_token(&plain);
                    sqlx::query(
                        "UPDATE ai_providers SET api_key_encrypted = ?, api_key_last4 = ? WHERE id = ?",
                    )
                    .bind(&new_encrypted)
                    .bind(&last4)
                    .bind(&id)
                    .execute(&mut *conn)
                    .await
                    .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
                    transformed += 1;
                }
                Err(_) => {
                    sqlx::query(
                        "UPDATE ai_providers SET api_key_encrypted = NULL, api_key_last4 = NULL WHERE id = ?",
                    )
                    .bind(&id)
                    .execute(&mut *conn)
                    .await
                    .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
                    cleared += 1;
                }
            }
        }
    }

    if has("app_settings") {
        let current: Option<String> = sqlx::query_scalar(
            "SELECT value FROM app_settings WHERE key = 'auto_backup_passphrase_enc'",
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
        if let Some(encrypted) = current.filter(|value| !value.is_empty()) {
            match source.decrypt(&encrypted) {
                Ok(plain) => {
                    let new_encrypted = target
                        .encrypt(&plain)
                        .map_err(|_| validation("impor gagal dan dibatalkan: enkripsi passphrase auto-backup gagal"))?;
                    sqlx::query(
                        "UPDATE app_settings SET value = ? WHERE key = 'auto_backup_passphrase_enc'",
                    )
                    .bind(&new_encrypted)
                    .execute(&mut *conn)
                    .await
                    .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
                    transformed += 1;
                }
                Err(_) => {
                    sqlx::query(
                        "UPDATE app_settings SET value = '' WHERE key = 'auto_backup_passphrase_enc'",
                    )
                    .execute(&mut *conn)
                    .await
                    .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
                    cleared += 1;
                }
            }
        }
    }

    Ok((transformed, cleared))
}

async fn import_tx_inner(
    conn: &mut SqliteConnection,
    info: &SnapshotInfo,
    source: &Crypto,
    target: &Crypto,
) -> AppResult<ImportTxOutcome> {
    exec_tx(conn, "BEGIN").await?;
    let target_rows: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM main.sqlite_master WHERE type = 'table' ORDER BY name",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
    let target_tables: Vec<String> = target_rows
        .into_iter()
        .map(|(name,)| name)
        .filter(|name| is_user_table(name))
        .collect();

    let mut imported_tables: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    for table in &info.tables {
        if SKIPPED_TABLES.contains(&table.as_str()) {
            warnings.push(format!(
                "tabel '{table}' tidak diimpor (riwayat backup tujuan dipertahankan)"
            ));
            continue;
        }
        if !target_tables.iter().any(|t| t == table) {
            warnings.push(format!(
                "tabel '{table}' tidak ada di database tujuan dan dilewati"
            ));
            continue;
        }
        let target_cols = table_columns(conn, "main", table).await?;
        let source_cols = table_columns(conn, "mig", table).await?;
        let columns: Vec<&String> = target_cols
            .iter()
            .filter(|col| source_cols.iter().any(|s| s == *col))
            .collect();
        if columns.is_empty() {
            warnings.push(format!(
                "tabel '{table}' dilewati karena tidak ada kolom yang cocok"
            ));
            continue;
        }
        let col_list = columns
            .iter()
            .map(|col| quote_ident(col))
            .collect::<Vec<_>>()
            .join(", ");
        exec_tx(conn, &format!("DELETE FROM {}", quote_ident(table))).await?;
        exec_tx(
            conn,
            &format!(
                "INSERT INTO {table} ({col_list}) SELECT {col_list} FROM mig.{table}",
                table = quote_ident(table)
            ),
        )
        .await?;
        imported_tables.push(table.clone());
    }

    let (secrets_transformed, secrets_cleared) =
        transform_secrets(conn, &imported_tables, source, target).await?;
    Ok(ImportTxOutcome {
        imported_tables,
        warnings,
        secrets_transformed,
        secrets_cleared,
    })
}

/// Jalankan impor pada satu koneksi khusus: ATTACH snapshot sebagai `mig`,
/// satu transaksi, COMMIT/ROLLBACK penuh, DETACH.
async fn run_import_tx(
    state: &AppState,
    snapshot_path: &Path,
    info: &SnapshotInfo,
    source_key: [u8; KEY_LEN],
) -> AppResult<ImportTxOutcome> {
    // Koneksi khusus dari config.database_url; untuk database in-memory
    // (hanya test) pakai satu koneksi pool agar database yang sama terlihat.
    let mut dedicated: Option<SqliteConnection> = None;
    let mut pooled: Option<sqlx::pool::PoolConnection<sqlx::Sqlite>> = None;
    if state.config.db_path() == ":memory:" {
        pooled = Some(state.pool.acquire().await?);
    } else {
        let options = SqliteConnectOptions::from_str(&state.config.database_url)
            .map_err(|e| AppError::Internal(format!("database_url tidak valid: {e}")))?
            .foreign_keys(false)
            .busy_timeout(std::time::Duration::from_secs(5));
        dedicated = Some(
            SqliteConnection::connect_with(&options)
                .await
                .map_err(|e| AppError::Internal(format!("gagal membuka koneksi impor: {e}")))?,
        );
    }
    let conn: &mut SqliteConnection = match (&mut dedicated, &mut pooled) {
        (Some(conn), _) => conn,
        (_, Some(conn)) => conn,
        _ => unreachable!("koneksi impor harus tersedia"),
    };

    let _ = sqlx::query("PRAGMA foreign_keys = OFF")
        .execute(&mut *conn)
        .await;
    let _ = sqlx::query("PRAGMA busy_timeout = 5000")
        .execute(&mut *conn)
        .await;
    let attach_path = snapshot_path.to_string_lossy().replace('\'', "''");
    sqlx::query(&format!("ATTACH DATABASE '{attach_path}' AS mig"))
        .execute(&mut *conn)
        .await
        .map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;

    let source = Crypto::from_key_bytes(source_key);
    let result = import_tx_inner(conn, info, &source, &state.crypto).await;
    match result {
        Ok(outcome) => {
            let commit = sqlx::query("COMMIT").execute(&mut *conn).await;
            let _ = sqlx::query("DETACH DATABASE mig").execute(&mut *conn).await;
            commit.map_err(|e| validation(format!("impor gagal dan dibatalkan: {e}")))?;
            Ok(outcome)
        }
        Err(err) => {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            let _ = sqlx::query("DETACH DATABASE mig").execute(&mut *conn).await;
            Err(err)
        }
    }
}

/// Impor paket: validasi -> backup pra-impor -> impor atomik -> restart
/// polling -> activity log. Konfirmasi dicek pemanggil handler.
pub(crate) async fn import_package(
    state: &AppState,
    package: &[u8],
    passphrase: &str,
) -> AppResult<ImportResponse> {
    let unpacked = unpack_package(package, passphrase)?;
    let (tmp, info) = stage_snapshot(&unpacked.snapshot).await?;

    let backup = crate::api::backups::create_backup_internal(
        state,
        passphrase,
        Some("Backup pra-impor migrasi data"),
        false,
    )
    .await?;

    let outcome = run_import_tx(state, &tmp.path, &info, unpacked.source_key).await?;

    let mut counts = BTreeMap::new();
    for table in &outcome.imported_tables {
        if let Some(count) = info.counts.get(table) {
            counts.insert(table.clone(), *count);
        }
    }
    let mut warnings = outcome.warnings;
    if unpacked.header.source_version != env!("CARGO_PKG_VERSION") {
        warnings.push(format!(
            "versi sumber {} berbeda dengan versi tujuan {}; kolom yang tidak cocok dilewati",
            unpacked.header.source_version,
            env!("CARGO_PKG_VERSION")
        ));
    }
    if outcome.secrets_cleared > 0 {
        warnings.push(format!(
            "{} secret tidak bisa didekripsi dan telah dikosongkan; isi ulang secret tersebut setelah impor",
            outcome.secrets_cleared
        ));
    }

    state.polling.stop_tasks().await;
    crate::bot::start_polling_for_active_bots(state).await;

    crate::services::log_activity(
        state,
        None,
        "migration_import",
        Some("migration"),
        None,
        serde_json::json!({
            "source_version": unpacked.header.source_version,
            "pre_import_backup_id": backup.id,
            "counts": counts,
            "secrets_transformed": outcome.secrets_transformed,
            "secrets_cleared": outcome.secrets_cleared,
        }),
        "info",
    )
    .await;

    Ok(ImportResponse {
        pre_import_backup_id: backup.id,
        counts,
        warnings,
        secrets_transformed: outcome.secrets_transformed,
        secrets_cleared: outcome.secrets_cleared,
        polling_restarted: true,
    })
}

async fn import_with_confirm(
    state: &AppState,
    package: &[u8],
    passphrase: &str,
    confirm: Option<&str>,
) -> AppResult<ImportResponse> {
    if confirm != Some("true") {
        return Err(validation(
            "impor migrasi membutuhkan konfirmasi eksplisit (confirm=true) karena data tujuan akan diganti",
        ));
    }
    import_package(state, package, passphrase).await
}

// ---------------------------------------------------------------------------
// Handler multipart + ekspor ke Telegram
// ---------------------------------------------------------------------------

struct MultipartFields {
    file: Option<Vec<u8>>,
    passphrase: Option<String>,
    confirm: Option<String>,
}

async fn read_multipart(mut multipart: Multipart) -> AppResult<MultipartFields> {
    let mut fields = MultipartFields {
        file: None,
        passphrase: None,
        confirm: None,
    };
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| validation("form multipart tidak valid"))?
    {
        match field.name() {
            Some("file") => {
                fields.file = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|_| validation("gagal membaca file paket migrasi"))?
                        .to_vec(),
                );
            }
            Some("passphrase") => {
                fields.passphrase = Some(
                    field
                        .text()
                        .await
                        .map_err(|_| validation("gagal membaca passphrase"))?,
                );
            }
            Some("confirm") => {
                fields.confirm = Some(
                    field
                        .text()
                        .await
                        .map_err(|_| validation("gagal membaca konfirmasi"))?,
                );
            }
            _ => {
                // Field lain diabaikan, tapi tetap dikonsumsi agar multipart
                // bisa lanjut ke field berikutnya.
                let _ = field.bytes().await;
            }
        }
    }
    Ok(fields)
}

fn require_file_and_passphrase(fields: MultipartFields) -> AppResult<(Vec<u8>, String, Option<String>)> {
    let file = fields
        .file
        .filter(|bytes| !bytes.is_empty())
        .ok_or_else(|| validation("file paket migrasi wajib diunggah (field 'file')"))?;
    let passphrase = fields
        .passphrase
        .filter(|value| !value.is_empty())
        .ok_or_else(|| validation("passphrase wajib diisi (field 'passphrase')"))?;
    Ok((file, passphrase, fields.confirm))
}

pub async fn preview_migration(
    State(state): State<AppState>,
    multipart: Multipart,
) -> AppResult<Json<Envelope<PreviewResponse>>> {
    let fields = read_multipart(multipart).await?;
    let (file, passphrase, _confirm) = require_file_and_passphrase(fields)?;
    Ok(Envelope::ok(preview_package(&state, &file, &passphrase).await?))
}

pub async fn import_migration(
    State(state): State<AppState>,
    multipart: Multipart,
) -> AppResult<Json<Envelope<ImportResponse>>> {
    let fields = read_multipart(multipart).await?;
    let (file, passphrase, confirm) = require_file_and_passphrase(fields)?;
    Ok(Envelope::ok(
        import_with_confirm(&state, &file, &passphrase, confirm.as_deref()).await?,
    ))
}

#[derive(Debug, Deserialize)]
pub struct ExportToTelegramRequest {
    pub passphrase: String,
    pub bot_id: String,
    #[serde(deserialize_with = "de_chat_id")]
    pub chat_id: i64,
}

#[derive(Debug, Serialize)]
pub struct ExportToTelegramResponse {
    pub sent: bool,
    pub filename: String,
    pub size_bytes: i64,
}

pub async fn export_to_telegram(
    State(state): State<AppState>,
    Json(req): Json<ExportToTelegramRequest>,
) -> AppResult<Json<Envelope<ExportToTelegramResponse>>> {
    if req.bot_id.trim().is_empty() {
        return Err(validation("bot_id wajib diisi"));
    }
    let (package, filename) = build_export_package(&state, &req.passphrase).await?;
    let size_bytes = package.len() as i64;
    let token = crate::bot::get_bot_token(&state, req.bot_id.trim()).await?;
    state
        .telegram
        .send_media_bytes(
            &token,
            "sendDocument",
            "document",
            req.chat_id,
            package,
            filename.clone(),
            Some(
                "Paket migrasi TeleCore terenkripsi (.telecore-migration). \
                 Simpan passphrase di tempat aman; paket tidak bisa dibuka tanpa passphrase."
                    .to_string(),
            ),
        )
        .await?;
    Ok(Envelope::ok(ExportToTelegramResponse {
        sent: true,
        filename,
        size_bytes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::sync::Arc;

    fn test_passphrase() -> String {
        // Passphrase uji yang jelas palsu, dibangun saat runtime.
        format!("passphrase-uji-{}", "migrasi".repeat(2))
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
            "telecore-migration-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn make_state(tag: &str, key_byte: u8) -> AppState {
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
        let config = Config {
            host: "127.0.0.1".to_string(),
            port: 8080,
            database_url: format!("sqlite:{}", db_path.display()),
            api_key: "api-key-uji".to_string(),
            rust_log: "info".to_string(),
            data_dir: None,
            encryption_key: None,
        };
        let crypto = Arc::new(Crypto::from_key_bytes([key_byte; 32]));
        let telegram = crate::bot::telegram::TelegramClient::new().unwrap();
        AppState::new(pool, config, crypto, telegram)
    }

    async fn count_rows(pool: &SqlitePool, table: &str) -> i64 {
        sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {}", quote_ident(table)))
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// Seed database sumber A: 1 bot aktif, 2 user, 2 pesan, 1 workflow,
    /// webhook + provider AI bersecret, passphrase auto-backup, 1 backup.
    async fn seed_source(state: &AppState) {
        let now = now_rfc3339();
        let token = fake_bot_token();
        let token_enc = state.crypto.encrypt(&token).unwrap();
        sqlx::query(
            "INSERT INTO bots (id, name, username, telegram_id, token_encrypted, token_masked, status, is_active, created_at, updated_at) \
             VALUES ('bot-1', 'Bot Sumber', 'sumber_bot', 111111111, ?, ?, 'connected', 1, ?, ?)",
        )
        .bind(&token_enc)
        .bind(Crypto::mask_token(&token))
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        // Polling dimatikan agar restart polling di test tidak spawn task.
        sqlx::query(
            "INSERT INTO bot_configurations (id, bot_id, polling_enabled, created_at, updated_at) \
             VALUES ('cfg-1', 'bot-1', 0, ?, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        for i in 1..=2 {
            sqlx::query(
                "INSERT INTO bot_users (id, bot_id, telegram_user_id, first_name, created_at, updated_at) \
                 VALUES (?, 'bot-1', ?, ?, ?, ?)",
            )
            .bind(format!("user-{i}"))
            .bind(1000 + i)
            .bind(format!("User {i}"))
            .bind(&now)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO messages (id, bot_id, chat_id, direction, message_type, content, status, created_at, updated_at) \
                 VALUES (?, 'bot-1', ?, 'inbound', 'text', ?, 'received', ?, ?)",
            )
            .bind(format!("msg-{i}"))
            .bind(1000 + i)
            .bind(format!("halo {i}"))
            .bind(&now)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO automation_workflows (id, bot_id, name, trigger_type, created_at, updated_at) \
             VALUES ('wf-1', 'bot-1', 'Sambutan', 'keyword', ?, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        let webhook_secret = format!("webhook-secret-{}", "uji".repeat(4));
        sqlx::query(
            "INSERT INTO outgoing_webhooks (id, name, url, events, secret_encrypted, enabled, created_at, updated_at) \
             VALUES ('wh-1', 'Hook Uji', 'https://example.invalid/hook', '[]', ?, 1, ?, ?)",
        )
        .bind(state.crypto.encrypt(&webhook_secret).unwrap())
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        let ai_key = format!("sk-uji-{}", "1234567890".repeat(2));
        sqlx::query(
            "INSERT INTO ai_providers (id, name, provider_type, model, api_key_encrypted, api_key_last4, enabled, created_at) \
             VALUES ('ai-1', 'Provider Uji', 'gemini', 'model-uji', ?, ?, 1, ?)",
        )
        .bind(state.crypto.encrypt(&ai_key).unwrap())
        .bind(Crypto::mask_token(&ai_key))
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        let auto_pass = format!("auto-pass-{}", "uji".repeat(3));
        sqlx::query(
            "INSERT INTO app_settings (key, value, updated_at) VALUES ('auto_backup_passphrase_enc', ?, ?)",
        )
        .bind(state.crypto.encrypt(&auto_pass).unwrap())
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO backups (id, filename, size_bytes, description, created_at) \
             VALUES ('a-backup', 'telecore-backup-sumber.enc', 123, 'backup sumber', ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    /// Seed database tujuan B dengan data lama berbeda + backup sendiri.
    async fn seed_target(state: &AppState) {
        let now = now_rfc3339();
        let token = format!("222222222:{}", "FAKE".repeat(9));
        sqlx::query(
            "INSERT INTO bots (id, name, username, telegram_id, token_encrypted, token_masked, status, is_active, created_at, updated_at) \
             VALUES ('bot-b', 'Bot Lama', 'lama_bot', 222222222, ?, ?, 'disconnected', 1, ?, ?)",
        )
        .bind(state.crypto.encrypt(&token).unwrap())
        .bind(Crypto::mask_token(&token))
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO bot_configurations (id, bot_id, polling_enabled, created_at, updated_at) \
             VALUES ('cfg-b', 'bot-b', 0, ?, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO bot_users (id, bot_id, telegram_user_id, first_name, created_at, updated_at) \
             VALUES ('user-b', 'bot-b', 2001, 'User Lama', ?, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO backups (id, filename, size_bytes, description, created_at) \
             VALUES ('b-backup', 'telecore-backup-tujuan.enc', 456, 'backup tujuan', ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    #[test]
    fn pack_unpack_round_trip_and_rejects_wrong_passphrase_and_tampering() {
        let passphrase = test_passphrase();
        let manifest = Manifest {
            created_at: now_rfc3339(),
            source_version: env!("CARGO_PKG_VERSION").to_string(),
            counts: BTreeMap::from([("bots".to_string(), 1)]),
            tables: vec!["bots".to_string()],
        };
        let snapshot = b"SQLite format 3\0-- snapshot uji".to_vec();
        let package = pack_package(&passphrase, &manifest, &snapshot, [3u8; 32]).unwrap();
        assert!(package.starts_with(FRAMING_MAGIC));

        let unpacked = unpack_package(&package, &passphrase).unwrap();
        assert_eq!(unpacked.snapshot, snapshot);
        assert_eq!(unpacked.source_key, [3u8; 32]);
        assert_eq!(unpacked.manifest.counts.get("bots"), Some(&1));
        assert_eq!(unpacked.header.kdf.name, "argon2id");

        // Passphrase salah ditolak.
        let err = unpack_package(&package, "passphrase-lain-yang-salah").unwrap_err();
        assert!(err.to_string().contains("passphrase salah"));

        // Satu byte ciphertext dirusak -> ditolak.
        let mut tampered = package.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xFF;
        assert!(unpack_package(&tampered, &passphrase).is_err());

        // Magic framing rusak -> ditolak.
        let mut bad_magic = package.clone();
        bad_magic[0] = b'X';
        assert!(unpack_package(&bad_magic, &passphrase).is_err());
    }

    #[tokio::test]
    async fn export_import_transforms_secrets_and_preserves_target_backups() {
        let source = make_state("src-ok", 1).await;
        seed_source(&source).await;
        let target = make_state("dst-ok", 2).await;
        seed_target(&target).await;

        let passphrase = test_passphrase();
        let (package, filename) = build_export_package(&source, &passphrase).await.unwrap();
        assert!(filename.ends_with(".telecore-migration"));
        // Ekspor tidak membuat baris backup di sumber.
        assert_eq!(count_rows(&source.pool, "backups").await, 1);

        let resp = import_with_confirm(&target, &package, &passphrase, Some("true"))
            .await
            .unwrap();
        assert!(resp.polling_restarted);
        assert_eq!(resp.counts.get("bots"), Some(&1));
        assert_eq!(resp.counts.get("bot_users"), Some(&2));
        assert_eq!(resp.counts.get("automation_workflows"), Some(&1));
        assert_eq!(resp.counts.get("messages"), Some(&2));
        assert_eq!(resp.secrets_cleared, 0);
        assert!(resp.secrets_transformed >= 4);

        // Jumlah baris tujuan sama dengan sumber; bot lama terganti.
        assert_eq!(count_rows(&target.pool, "bots").await, 1);
        assert_eq!(count_rows(&target.pool, "bot_users").await, 2);
        assert_eq!(count_rows(&target.pool, "messages").await, 2);
        assert_eq!(count_rows(&target.pool, "automation_workflows").await, 1);

        // Token bot bisa didekripsi kunci tujuan dan plaintext sama.
        let (token_enc, token_masked): (String, String) = sqlx::query_as(
            "SELECT token_encrypted, token_masked FROM bots WHERE id = 'bot-1'",
        )
        .fetch_one(&target.pool)
        .await
        .unwrap();
        assert_eq!(target.crypto.decrypt(&token_enc).unwrap(), fake_bot_token());
        assert_eq!(token_masked, Crypto::mask_token(&fake_bot_token()));
        // Kunci sumber tidak bisa lagi mendekripsi token hasil impor.
        assert!(source.crypto.decrypt(&token_enc).is_err());

        // Secret webhook + kunci AI tertransformasi.
        let webhook_enc: String = sqlx::query_scalar(
            "SELECT secret_encrypted FROM outgoing_webhooks WHERE id = 'wh-1'",
        )
        .fetch_one(&target.pool)
        .await
        .unwrap();
        assert_eq!(
            target.crypto.decrypt(&webhook_enc).unwrap(),
            format!("webhook-secret-{}", "uji".repeat(4))
        );
        let (ai_enc, ai_last4): (String, String) = sqlx::query_as(
            "SELECT api_key_encrypted, api_key_last4 FROM ai_providers WHERE id = 'ai-1'",
        )
        .fetch_one(&target.pool)
        .await
        .unwrap();
        let ai_plain = format!("sk-uji-{}", "1234567890".repeat(2));
        assert_eq!(target.crypto.decrypt(&ai_enc).unwrap(), ai_plain);
        assert_eq!(ai_last4, Crypto::mask_token(&ai_plain));

        // Passphrase auto-backup tertransformasi.
        let auto_enc: String = sqlx::query_scalar(
            "SELECT value FROM app_settings WHERE key = 'auto_backup_passphrase_enc'",
        )
        .fetch_one(&target.pool)
        .await
        .unwrap();
        assert_eq!(
            target.crypto.decrypt(&auto_enc).unwrap(),
            format!("auto-pass-{}", "uji".repeat(3))
        );

        // Backups tujuan tidak diganti snapshot: backup lama tetap ada,
        // backup pra-impor tercipta, backup sumber tidak ikut.
        let backup_ids: Vec<String> =
            sqlx::query_scalar("SELECT id FROM backups ORDER BY id")
                .fetch_all(&target.pool)
                .await
                .unwrap();
        assert!(backup_ids.iter().any(|id| id == "b-backup"));
        assert!(backup_ids.iter().any(|id| id == &resp.pre_import_backup_id));
        assert!(!backup_ids.iter().any(|id| id == "a-backup"));
        assert_eq!(backup_ids.len(), 2);

        // Activity log migrasi tercatat.
        let logged: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM activity_logs WHERE action = 'migration_import'",
        )
        .fetch_one(&target.pool)
        .await
        .unwrap();
        assert_eq!(logged, 1);
        target.polling.stop_all().await;
    }

    #[tokio::test]
    async fn preview_does_not_change_target() {
        let source = make_state("src-preview", 1).await;
        seed_source(&source).await;
        let target = make_state("dst-preview", 2).await;
        seed_target(&target).await;

        let passphrase = test_passphrase();
        let (package, _) = build_export_package(&source, &passphrase).await.unwrap();
        let preview = preview_package(&target, &package, &passphrase).await.unwrap();
        assert_eq!(preview.counts.get("bots"), Some(&1));
        assert_eq!(preview.counts.get("bot_users"), Some(&2));
        assert_eq!(preview.secrets.bots, 1);
        assert_eq!(preview.secrets.webhooks, 1);
        assert_eq!(preview.secrets.ai_providers, 1);
        assert_eq!(preview.secrets.undecryptable, 0);
        assert_eq!(preview.source_version, env!("CARGO_PKG_VERSION"));

        // Database tujuan tidak berubah sama sekali.
        assert_eq!(count_rows(&target.pool, "bots").await, 1);
        assert_eq!(count_rows(&target.pool, "bot_users").await, 1);
        assert_eq!(count_rows(&target.pool, "messages").await, 0);
        assert_eq!(count_rows(&target.pool, "backups").await, 1);
        let bot_id: String = sqlx::query_scalar("SELECT id FROM bots")
            .fetch_one(&target.pool)
            .await
            .unwrap();
        assert_eq!(bot_id, "bot-b");
    }

    #[tokio::test]
    async fn wrong_passphrase_and_tampered_package_rejected_without_changes() {
        let source = make_state("src-reject", 1).await;
        seed_source(&source).await;
        let target = make_state("dst-reject", 2).await;
        seed_target(&target).await;

        let passphrase = test_passphrase();
        let (package, _) = build_export_package(&source, &passphrase).await.unwrap();

        let err = import_package(&target, &package, "passphrase-yang-salah-total")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("passphrase salah"));

        let mut tampered = package.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xFF;
        assert!(import_package(&target, &tampered, &passphrase).await.is_err());
        assert!(preview_package(&target, &tampered, &passphrase).await.is_err());

        // Tujuan utuh, termasuk tanpa backup pra-impor (validasi gagal dulu).
        assert_eq!(count_rows(&target.pool, "bots").await, 1);
        assert_eq!(count_rows(&target.pool, "bot_users").await, 1);
        assert_eq!(count_rows(&target.pool, "backups").await, 1);
        let bot_id: String = sqlx::query_scalar("SELECT id FROM bots")
            .fetch_one(&target.pool)
            .await
            .unwrap();
        assert_eq!(bot_id, "bot-b");
    }

    #[tokio::test]
    async fn import_requires_explicit_confirm() {
        let source = make_state("src-confirm", 1).await;
        seed_source(&source).await;
        let target = make_state("dst-confirm", 2).await;
        seed_target(&target).await;

        let passphrase = test_passphrase();
        let (package, _) = build_export_package(&source, &passphrase).await.unwrap();
        assert!(import_with_confirm(&target, &package, &passphrase, None).await.is_err());
        assert!(
            import_with_confirm(&target, &package, &passphrase, Some("false"))
                .await
                .is_err()
        );
        assert_eq!(count_rows(&target.pool, "backups").await, 1);
        let bot_id: String = sqlx::query_scalar("SELECT id FROM bots")
            .fetch_one(&target.pool)
            .await
            .unwrap();
        assert_eq!(bot_id, "bot-b");
    }

    #[tokio::test]
    async fn export_rejects_short_passphrase() {
        let source = make_state("src-short", 1).await;
        seed_source(&source).await;
        let err = build_export_package(&source, "pendek").await.unwrap_err();
        assert!(err.to_string().contains("minimal 8 karakter"));
    }

    /// Buat snapshot SQLite manual dari DDL + baris, lalu bungkus jadi paket.
    async fn craft_package(tag: &str, ddl_and_rows: &[&str]) -> Vec<u8> {
        let dir = temp_dir(tag);
        let db_path = dir.join("snapshot.db");
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&db_path)
                    .create_if_missing(true),
            )
            .await
            .unwrap();
        for sql in ddl_and_rows {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        pool.close().await;
        let snapshot = std::fs::read(&db_path).unwrap();
        let manifest = Manifest {
            created_at: now_rfc3339(),
            source_version: env!("CARGO_PKG_VERSION").to_string(),
            counts: BTreeMap::new(),
            tables: Vec::new(),
        };
        pack_package(&test_passphrase(), &manifest, &snapshot, [1u8; 32]).unwrap()
    }

    #[tokio::test]
    async fn mid_import_failure_rolls_back_target() {
        let target = make_state("dst-rollback", 2).await;
        seed_target(&target).await;

        // Snapshot valid (tabel wajib ada) tetapi tabel bots tidak punya
        // kolom token_masked (NOT NULL tanpa default di tujuan), sehingga
        // INSERT gagal di tengah transaksi setelah tabel lain terimpor.
        let package = craft_package(
            "craft-rollback",
            &[
                "CREATE TABLE bot_users (id TEXT PRIMARY KEY, bot_id TEXT, telegram_user_id INTEGER, created_at TEXT, updated_at TEXT)",
                "INSERT INTO bot_users VALUES ('user-x', 'bot-x', 3001, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                "CREATE TABLE messages (id TEXT PRIMARY KEY, bot_id TEXT, chat_id INTEGER, created_at TEXT, updated_at TEXT)",
                "CREATE TABLE automation_workflows (id TEXT PRIMARY KEY, bot_id TEXT, name TEXT, trigger_type TEXT, created_at TEXT, updated_at TEXT)",
                "CREATE TABLE bots (id TEXT PRIMARY KEY, name TEXT, token_encrypted TEXT, created_at TEXT, updated_at TEXT)",
                "INSERT INTO bots VALUES ('bot-x', 'Bot X', 'ciphertext-x', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            ],
        )
        .await;

        let err = import_package(&target, &package, &test_passphrase())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("dibatalkan"));

        // ROLLBACK penuh: data tujuan tetap seperti sebelum impor.
        assert_eq!(count_rows(&target.pool, "bots").await, 1);
        assert_eq!(count_rows(&target.pool, "bot_users").await, 1);
        let bot_id: String = sqlx::query_scalar("SELECT id FROM bots")
            .fetch_one(&target.pool)
            .await
            .unwrap();
        assert_eq!(bot_id, "bot-b");
        let user_id: String = sqlx::query_scalar("SELECT id FROM bot_users")
            .fetch_one(&target.pool)
            .await
            .unwrap();
        assert_eq!(user_id, "user-b");
    }

    #[tokio::test]
    async fn snapshot_without_required_tables_rejected_before_backup() {
        let target = make_state("dst-required", 2).await;
        seed_target(&target).await;

        let package = craft_package(
            "craft-required",
            &["CREATE TABLE bots (id TEXT PRIMARY KEY, name TEXT)"],
        )
        .await;
        let err = import_package(&target, &package, &test_passphrase())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("tabel wajib"));
        // Validasi gagal sebelum backup pra-impor dibuat.
        assert_eq!(count_rows(&target.pool, "backups").await, 1);
        assert_eq!(count_rows(&target.pool, "bots").await, 1);
    }

    #[tokio::test]
    async fn corrupted_secrets_cleared_and_import_succeeds() {
        let source = make_state("src-corrupt", 1).await;
        seed_source(&source).await;
        // Rusak token bot + secret webhook di sumber (bukan ciphertext valid).
        sqlx::query("UPDATE bots SET token_encrypted = 'bukan-ciphertext-valid!!' WHERE id = 'bot-1'")
            .execute(&source.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE outgoing_webhooks SET secret_encrypted = 'sampah!!' WHERE id = 'wh-1'")
            .execute(&source.pool)
            .await
            .unwrap();

        let target = make_state("dst-corrupt", 2).await;
        seed_target(&target).await;

        let passphrase = test_passphrase();
        let (package, _) = build_export_package(&source, &passphrase).await.unwrap();

        // Preview menghitung secret yang tidak bisa didekripsi.
        let preview = preview_package(&target, &package, &passphrase).await.unwrap();
        assert!(preview.secrets.undecryptable >= 2);

        let resp = import_package(&target, &package, &passphrase).await.unwrap();
        assert!(resp.secrets_cleared >= 1);
        assert_eq!(count_rows(&target.pool, "bots").await, 1);

        let (token_enc, token_masked, is_active): (String, String, i64) = sqlx::query_as(
            "SELECT token_encrypted, token_masked, is_active FROM bots WHERE id = 'bot-1'",
        )
        .fetch_one(&target.pool)
        .await
        .unwrap();
        assert_eq!(is_active, 0);
        assert_eq!(token_masked, "****");
        assert_eq!(target.crypto.decrypt(&token_enc).unwrap(), "");

        let webhook_secret: Option<String> = sqlx::query_scalar(
            "SELECT secret_encrypted FROM outgoing_webhooks WHERE id = 'wh-1'",
        )
        .fetch_one(&target.pool)
        .await
        .unwrap();
        assert_eq!(webhook_secret, None);

        // Secret yang valid (kunci AI) tetap tertransformasi normal.
        let ai_enc: String = sqlx::query_scalar(
            "SELECT api_key_encrypted FROM ai_providers WHERE id = 'ai-1'",
        )
        .fetch_one(&target.pool)
        .await
        .unwrap();
        assert_eq!(
            target.crypto.decrypt(&ai_enc).unwrap(),
            format!("sk-uji-{}", "1234567890".repeat(2))
        );
        target.polling.stop_all().await;
    }
}
