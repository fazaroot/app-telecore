//! AI Knowledge Base (v1.8): CRUD basis pengetahuan, unggah dokumen
//! (TXT/MD/JSON/PDF, maks 5 MB), pencarian BM25, dan daftar leads.
//!
//! Semua endpoint berada di router `/api` yang sama sehingga wajib
//! autentikasi standar (`X-API-Key`). File asli tidak disimpan — hanya
//! teks hasil ekstraksi (lihat `services::knowledge`).

use axum::{
    extract::{Multipart, Path, Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::json;

use crate::error::{AppError, AppResult, Envelope};
use crate::models::{new_id, now_rfc3339, KnowledgeBase, KnowledgeDocument, Lead};
use crate::services::knowledge::{
    ingest_document, search_knowledge, MAX_FILE_BYTES,
};
use crate::state::AppState;

const SUPPORTED_FORMATS: &[&str] = &["txt", "md", "json", "pdf"];

// ---------------------------------------------------------------------------
// DTO
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Default)]
pub struct ListBasesQuery {
    pub bot_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateBaseRequest {
    pub bot_id: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateBaseRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct SearchRequest {
    pub bot_id: String,
    pub query: String,
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
pub struct ListLeadsQuery {
    pub bot_id: Option<String>,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

async fn ensure_bot_exists(state: &AppState, bot_id: &str) -> AppResult<()> {
    let exists: Option<(String,)> = sqlx::query_as("SELECT id FROM bots WHERE id = ?")
        .bind(bot_id)
        .fetch_optional(&state.pool)
        .await?;
    if exists.is_none() {
        return Err(AppError::NotFound(format!("bot {bot_id} tidak ditemukan")));
    }
    Ok(())
}

async fn fetch_base(state: &AppState, id: &str) -> AppResult<KnowledgeBase> {
    sqlx::query_as::<_, KnowledgeBase>("SELECT * FROM knowledge_bases WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| {
            AppError::NotFound(format!("knowledge base {id} tidak ditemukan"))
        })
}

async fn fetch_document(state: &AppState, id: &str) -> AppResult<KnowledgeDocument> {
    sqlx::query_as::<_, KnowledgeDocument>("SELECT * FROM knowledge_documents WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("dokumen {id} tidak ditemukan")))
}

fn require_bot_id(bot_id: &Option<String>) -> AppResult<String> {
    match bot_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => Ok(id.to_string()),
        None => Err(AppError::Validation("bot_id wajib diisi".to_string())),
    }
}

/// Format dokumen dari ekstensi nama file (huruf kecil).
fn format_from_filename(filename: &str) -> AppResult<String> {
    let ext = filename
        .rsplit('.')
        .next()
        .filter(|e| !e.is_empty() && *e != filename)
        .map(|e| e.to_lowercase());
    match ext {
        Some(e) if SUPPORTED_FORMATS.contains(&e.as_str()) => Ok(e),
        _ => Err(AppError::Validation(format!(
            "format file tidak didukung (gunakan {})",
            SUPPORTED_FORMATS.join(", ")
        ))),
    }
}

/// Nama file aman: hanya basename, tanpa komponen path.
fn sanitize_filename(raw: &str) -> String {
    raw.rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

// ---------------------------------------------------------------------------
// Knowledge bases
// ---------------------------------------------------------------------------

pub async fn list_bases(
    State(state): State<AppState>,
    Query(q): Query<ListBasesQuery>,
) -> AppResult<Json<Envelope<Vec<KnowledgeBase>>>> {
    let bot_id = require_bot_id(&q.bot_id)?;
    ensure_bot_exists(&state, &bot_id).await?;
    let bases = sqlx::query_as::<_, KnowledgeBase>(
        "SELECT * FROM knowledge_bases WHERE bot_id = ? ORDER BY created_at DESC, rowid DESC",
    )
    .bind(&bot_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Envelope::ok(bases))
}

pub async fn create_base(
    State(state): State<AppState>,
    Json(req): Json<CreateBaseRequest>,
) -> AppResult<Json<Envelope<KnowledgeBase>>> {
    if req.name.trim().is_empty() {
        return Err(AppError::Validation(
            "nama knowledge base tidak boleh kosong".to_string(),
        ));
    }
    ensure_bot_exists(&state, &req.bot_id).await?;
    let now = now_rfc3339();
    let base = KnowledgeBase {
        id: new_id(),
        bot_id: req.bot_id.clone(),
        name: req.name.trim().to_string(),
        description: req
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string()),
        enabled: 1,
        created_at: now.clone(),
        updated_at: now,
    };
    sqlx::query(
        "INSERT INTO knowledge_bases (id, bot_id, name, description, enabled, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&base.id)
    .bind(&base.bot_id)
    .bind(&base.name)
    .bind(&base.description)
    .bind(base.enabled)
    .bind(&base.created_at)
    .bind(&base.updated_at)
    .execute(&state.pool)
    .await?;
    Ok(Envelope::ok(base))
}

pub async fn update_base(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateBaseRequest>,
) -> AppResult<Json<Envelope<KnowledgeBase>>> {
    let mut base = fetch_base(&state, &id).await?;
    if let Some(name) = req.name {
        if name.trim().is_empty() {
            return Err(AppError::Validation(
                "nama knowledge base tidak boleh kosong".to_string(),
            ));
        }
        base.name = name.trim().to_string();
    }
    if let Some(description) = req.description {
        let trimmed = description.trim();
        base.description = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }
    if let Some(enabled) = req.enabled {
        base.enabled = if enabled { 1 } else { 0 };
    }
    base.updated_at = now_rfc3339();
    sqlx::query(
        "UPDATE knowledge_bases SET name = ?, description = ?, enabled = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&base.name)
    .bind(&base.description)
    .bind(base.enabled)
    .bind(&base.updated_at)
    .bind(&base.id)
    .execute(&state.pool)
    .await?;
    Ok(Envelope::ok(base))
}

pub async fn delete_base(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Envelope<serde_json::Value>>> {
    fetch_base(&state, &id).await?;
    crate::services::knowledge::delete_knowledge_base(&state.pool, &id).await?;
    Ok(Envelope::ok(json!({"deleted": true, "id": id})))
}

// ---------------------------------------------------------------------------
// Dokumen
// ---------------------------------------------------------------------------

pub async fn upload_document(
    State(state): State<AppState>,
    Path(kb_id): Path<String>,
    mut multipart: Multipart,
) -> AppResult<Json<Envelope<KnowledgeDocument>>> {
    fetch_base(&state, &kb_id).await?;
    let mut file: Option<(String, Vec<u8>)> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| AppError::Validation("form multipart tidak valid".to_string()))?
    {
        if field.name() == Some("file") {
            let filename = field.file_name().unwrap_or("").to_string();
            let bytes = field
                .bytes()
                .await
                .map_err(|_| AppError::Validation("gagal membaca file dokumen".to_string()))?;
            file = Some((filename, bytes.to_vec()));
        } else {
            // Field lain diabaikan, tetap dikonsumsi agar multipart lanjut.
            let _ = field.bytes().await;
        }
    }
    let (raw_filename, bytes) = file.ok_or_else(|| {
        AppError::Validation("file dokumen wajib diunggah (field 'file')".to_string())
    })?;
    let filename = sanitize_filename(&raw_filename);
    if filename.is_empty() {
        return Err(AppError::Validation("nama file tidak valid".to_string()));
    }
    let format = format_from_filename(&filename)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(AppError::Validation(
            "ukuran file melebihi batas 5 MB".to_string(),
        ));
    }
    let document = ingest_document(&state.pool, &kb_id, &filename, &format, &bytes).await?;
    Ok(Envelope::ok(document))
}

pub async fn list_documents(
    State(state): State<AppState>,
    Path(kb_id): Path<String>,
) -> AppResult<Json<Envelope<Vec<KnowledgeDocument>>>> {
    fetch_base(&state, &kb_id).await?;
    let documents = sqlx::query_as::<_, KnowledgeDocument>(
        "SELECT * FROM knowledge_documents WHERE kb_id = ? ORDER BY created_at DESC, rowid DESC",
    )
    .bind(&kb_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Envelope::ok(documents))
}

pub async fn delete_document(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Envelope<serde_json::Value>>> {
    fetch_document(&state, &id).await?;
    crate::services::knowledge::delete_document(&state.pool, &id).await?;
    Ok(Envelope::ok(json!({"deleted": true, "id": id})))
}

// ---------------------------------------------------------------------------
// Search + leads
// ---------------------------------------------------------------------------

pub async fn search(
    State(state): State<AppState>,
    Json(req): Json<SearchRequest>,
) -> AppResult<Json<Envelope<serde_json::Value>>> {
    ensure_bot_exists(&state, &req.bot_id).await?;
    if req.query.trim().is_empty() {
        return Err(AppError::Validation("query tidak boleh kosong".to_string()));
    }
    let results = search_knowledge(
        &state.pool,
        &req.bot_id,
        &req.query,
        req.limit.unwrap_or(5),
    )
    .await?;
    Ok(Envelope::ok(json!({"results": results})))
}

pub async fn list_leads(
    State(state): State<AppState>,
    Query(q): Query<ListLeadsQuery>,
) -> AppResult<Json<Envelope<Vec<Lead>>>> {
    let bot_id = require_bot_id(&q.bot_id)?;
    ensure_bot_exists(&state, &bot_id).await?;
    let leads = sqlx::query_as::<_, Lead>(
        "SELECT * FROM leads WHERE bot_id = ? ORDER BY created_at DESC, rowid DESC LIMIT 200",
    )
    .bind(&bot_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Envelope::ok(leads))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::extract::FromRequest;
    use axum::http::Request;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    async fn test_state() -> AppState {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(":memory:")
                    .create_if_missing(true),
            )
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        let config = crate::config::Config {
            host: "127.0.0.1".to_string(),
            port: 8080,
            database_url: "sqlite::memory:".to_string(),
            api_key: "test-key".to_string(),
            rust_log: "info".to_string(),
            data_dir: None,
            encryption_key: None,
        };
        let crypto = std::sync::Arc::new(crate::security::Crypto::from_key_bytes([9u8; 32]));
        let now = now_rfc3339();
        sqlx::query(
            "INSERT INTO bots (id, name, token_encrypted, token_masked, status, created_at, updated_at) \
             VALUES ('bot-1', 'Bot Test', 'enc', '****', 'disconnected', ?, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        let telegram = crate::bot::telegram::TelegramClient::new().unwrap();
        AppState::new(pool, config, crypto, telegram)
    }

    async fn multipart_file(state: &AppState, filename: &str, content: &[u8]) -> Multipart {
        let boundary = "telecore-test-boundary";
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(content);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let req = Request::builder()
            .method("POST")
            .uri("/api/knowledge/bases/kb/documents")
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(body))
            .unwrap();
        Multipart::from_request(req, state).await.unwrap()
    }

    #[tokio::test]
    async fn crud_bases_documents_search_and_leads() {
        let state = test_state().await;

        // Nama kosong -> 400; bot tidak ada -> 404.
        assert!(create_base(
            State(state.clone()),
            Json(CreateBaseRequest {
                bot_id: "bot-1".to_string(),
                name: "  ".to_string(),
                description: None,
            }),
        )
        .await
        .is_err());
        assert!(create_base(
            State(state.clone()),
            Json(CreateBaseRequest {
                bot_id: "bot-tidak-ada".to_string(),
                name: "KB".to_string(),
                description: None,
            }),
        )
        .await
        .is_err());

        let Json(env) = create_base(
            State(state.clone()),
            Json(CreateBaseRequest {
                bot_id: "bot-1".to_string(),
                name: "FAQ Harga".to_string(),
                description: Some("Daftar harga".to_string()),
            }),
        )
        .await
        .unwrap();
        let base = env.data.unwrap();
        assert_eq!(base.enabled, 1);

        let Json(env) = list_bases(
            State(state.clone()),
            Query(ListBasesQuery {
                bot_id: Some("bot-1".to_string()),
            }),
        )
        .await
        .unwrap();
        assert_eq!(env.data.unwrap().len(), 1);

        // Unggah dokumen TXT lewat multipart.
        let multipart = multipart_file(
            &state,
            "harga.txt",
            "Harga paket premium adalah 50000 per bulan.".as_bytes(),
        )
        .await;
        let Json(env) = upload_document(State(state.clone()), Path(base.id.clone()), multipart)
            .await
            .unwrap();
        let doc = env.data.unwrap();
        assert_eq!(doc.filename, "harga.txt");
        assert_eq!(doc.format, "txt");
        assert_eq!(doc.chunk_count, 1);

        let Json(env) = list_documents(State(state.clone()), Path(base.id.clone()))
            .await
            .unwrap();
        assert_eq!(env.data.unwrap().len(), 1);

        // Search endpoint mengembalikan chunk relevan + sumbernya.
        let Json(env) = search(
            State(state.clone()),
            Json(SearchRequest {
                bot_id: "bot-1".to_string(),
                query: "harga premium".to_string(),
                limit: None,
            }),
        )
        .await
        .unwrap();
        let data = env.data.unwrap();
        let results = data["results"].as_array().unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["filename"], "harga.txt");
        assert_eq!(results[0]["kb_name"], "FAQ Harga");
        assert!(results[0]["text"].as_str().unwrap().contains("50000"));
        assert!(results[0]["score"].is_number());

        // Update: nonaktifkan KB -> search tidak lagi menemukan chunk.
        let Json(env) = update_base(
            State(state.clone()),
            Path(base.id.clone()),
            Json(UpdateBaseRequest {
                name: None,
                description: None,
                enabled: Some(false),
            }),
        )
        .await
        .unwrap();
        assert_eq!(env.data.unwrap().enabled, 0);
        let Json(env) = search(
            State(state.clone()),
            Json(SearchRequest {
                bot_id: "bot-1".to_string(),
                query: "harga premium".to_string(),
                limit: Some(5),
            }),
        )
        .await
        .unwrap();
        assert!(env.data.unwrap()["results"].as_array().unwrap().is_empty());

        // Leads: kosong, lalu satu baris manual tampil.
        let Json(env) = list_leads(
            State(state.clone()),
            Query(ListLeadsQuery {
                bot_id: Some("bot-1".to_string()),
            }),
        )
        .await
        .unwrap();
        assert!(env.data.unwrap().is_empty());
        sqlx::query(
            "INSERT INTO leads (id, bot_id, telegram_user_id, name, contact, note, status, created_at) \
             VALUES ('lead-1', 'bot-1', 777, 'Budi', '0812', 'minat premium', 'baru', ?)",
        )
        .bind(now_rfc3339())
        .execute(&state.pool)
        .await
        .unwrap();
        let Json(env) = list_leads(
            State(state.clone()),
            Query(ListLeadsQuery {
                bot_id: Some("bot-1".to_string()),
            }),
        )
        .await
        .unwrap();
        let leads = env.data.unwrap();
        assert_eq!(leads.len(), 1);
        assert_eq!(leads[0].status, "baru");

        // Hapus dokumen lalu KB (cascade).
        let Json(env) = delete_document(State(state.clone()), Path(doc.id.clone()))
            .await
            .unwrap();
        assert_eq!(env.data.unwrap()["deleted"], true);
        let Json(env) = delete_base(State(state.clone()), Path(base.id.clone()))
            .await
            .unwrap();
        assert_eq!(env.data.unwrap()["deleted"], true);
        assert!(delete_base(State(state.clone()), Path(base.id.clone()))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn upload_rejects_bad_format_oversize_and_missing_kb() {
        let state = test_state().await;
        let Json(env) = create_base(
            State(state.clone()),
            Json(CreateBaseRequest {
                bot_id: "bot-1".to_string(),
                name: "KB".to_string(),
                description: None,
            }),
        )
        .await
        .unwrap();
        let base = env.data.unwrap();

        // Ekstensi tidak didukung -> 400.
        let multipart = multipart_file(&state, "dokumen.docx", b"isi").await;
        assert!(
            upload_document(State(state.clone()), Path(base.id.clone()), multipart)
                .await
                .is_err()
        );

        // File > 5 MB -> 400.
        let big = vec![b'a'; MAX_FILE_BYTES + 1];
        let multipart = multipart_file(&state, "besar.txt", &big).await;
        assert!(
            upload_document(State(state.clone()), Path(base.id.clone()), multipart)
                .await
                .is_err()
        );

        // KB tidak ada -> 404.
        let multipart = multipart_file(&state, "a.txt", b"isi").await;
        assert!(
            upload_document(State(state.clone()), Path("kb-tidak-ada".to_string()), multipart)
                .await
                .is_err()
        );

        // Search: bot tidak ada -> 404; query kosong -> 400.
        assert!(search(
            State(state.clone()),
            Json(SearchRequest {
                bot_id: "bot-tidak-ada".to_string(),
                query: "harga".to_string(),
                limit: None,
            }),
        )
        .await
        .is_err());
        assert!(search(
            State(state.clone()),
            Json(SearchRequest {
                bot_id: "bot-1".to_string(),
                query: "   ".to_string(),
                limit: None,
            }),
        )
        .await
        .is_err());
    }
}
