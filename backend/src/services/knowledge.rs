//! AI Knowledge Base (v1.8): ingest dokumen (TXT/MD/JSON/PDF) → chunking →
//! indeks FTS5 (BM25) → retrieval untuk konteks AI Smart Reply.
//!
//! - File asli TIDAK disimpan; hanya teks hasil ekstraksi (chunk + FTS5).
//! - Batas: teks hasil ekstraksi maks 500.000 karakter, maks 500 chunk
//!   per dokumen — lebih dari itu ditolak (400), bukan dipotong diam-diam.
//! - Retrieval hanya dari KB `enabled` milik bot yang bersangkutan.
//! - Query FTS5 disanitasi (karakter sintaks dibuang, kata menjadi frasa
//!   OR); bila FTS5 tetap error, fallback ke LIKE kata kunci.

use serde::Serialize;
use sqlx::SqlitePool;

use crate::error::{AppError, AppResult};
use crate::models::{new_id, now_rfc3339, KnowledgeDocument};

/// Ukuran target satu chunk (karakter).
pub const CHUNK_TARGET_CHARS: usize = 800;
/// Overlap antar-chunk berurutan (karakter, dari ekor chunk sebelumnya).
pub const CHUNK_OVERLAP_CHARS: usize = 100;
/// Batas teks hasil ekstraksi per dokumen (karakter).
pub const MAX_EXTRACTED_CHARS: usize = 500_000;
/// Batas jumlah chunk per dokumen.
pub const MAX_CHUNKS_PER_DOCUMENT: usize = 500;
/// Batas ukuran file unggahan (byte) — ditegakkan di handler API.
pub const MAX_FILE_BYTES: usize = 5 * 1024 * 1024;
/// Jumlah chunk konteks default untuk AI.
pub const AI_CONTEXT_CHUNKS: i64 = 5;

/// Satu chunk hasil retrieval (kontrak API search + konteks AI).
#[derive(Debug, Clone, Serialize)]
pub struct RetrievedChunk {
    pub chunk_id: String,
    pub kb_id: String,
    pub kb_name: String,
    pub document_id: String,
    pub filename: String,
    pub text: String,
    /// Skor BM25 (semakin kecil = semakin relevan). Fallback LIKE: 0.0.
    pub score: f64,
}

// ---------------------------------------------------------------------------
// Ekstraksi teks per format
// ---------------------------------------------------------------------------

/// Ekstrak teks dari byte dokumen sesuai format (`txt`/`md`/`json`/`pdf`).
pub fn extract_text(format: &str, bytes: &[u8]) -> AppResult<String> {
    match format {
        "txt" | "md" => Ok(String::from_utf8_lossy(bytes)
            .trim_start_matches('\u{feff}')
            .to_string()),
        "json" => {
            let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| {
                AppError::Validation(format!("file JSON tidak valid: {e}"))
            })?;
            Ok(flatten_json(&value))
        }
        "pdf" => extract_pdf_text(bytes),
        other => Err(AppError::Validation(format!(
            "format dokumen tidak didukung: '{other}' (gunakan txt, md, json, atau pdf)"
        ))),
    }
}

fn extract_pdf_text(bytes: &[u8]) -> AppResult<String> {
    // pdf-extract bisa panic pada sebagian PDF rusak; tangkap agar tetap
    // menjadi error 400 yang rapi, bukan crash worker.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_extract::extract_text_from_mem(bytes)
    }));
    match result {
        Ok(Ok(text)) if !text.trim().is_empty() => Ok(text),
        Ok(Ok(_)) => Err(AppError::Validation(
            "PDF tidak mengandung teks yang bisa diekstrak".to_string(),
        )),
        _ => Err(AppError::Validation(
            "PDF rusak atau tidak dapat dibaca".to_string(),
        )),
    }
}

/// Ratakan JSON rekursif menjadi baris `kunci: nilai`.
/// Objek bersarang memakai path titik (`alamat.kota`), array memakai
/// indeks (`produk[0].nama`). Skalar di root memakai kunci `nilai`.
pub fn flatten_json(value: &serde_json::Value) -> String {
    let mut lines: Vec<String> = Vec::new();
    flatten_into(value, String::new(), &mut lines);
    lines.join("\n")
}

fn flatten_into(value: &serde_json::Value, path: String, lines: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                if !path.is_empty() {
                    lines.push(format!("{path}: {{}}"));
                }
                return;
            }
            for (key, val) in map {
                let child = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                flatten_into(val, child, lines);
            }
        }
        serde_json::Value::Array(arr) => {
            if arr.is_empty() {
                if !path.is_empty() {
                    lines.push(format!("{path}: []"));
                }
                return;
            }
            for (i, val) in arr.iter().enumerate() {
                flatten_into(val, format!("{path}[{i}]"), lines);
            }
        }
        serde_json::Value::String(s) => {
            lines.push(format!("{}: {}", display_path(&path), s));
        }
        serde_json::Value::Null => {
            lines.push(format!("{}: null", display_path(&path)));
        }
        other => {
            lines.push(format!("{}: {}", display_path(&path), other));
        }
    }
}

fn display_path(path: &str) -> &str {
    if path.is_empty() {
        "nilai"
    } else {
        path
    }
}

// ---------------------------------------------------------------------------
// Chunking: per paragraf ±800 karakter, overlap ±100
// ---------------------------------------------------------------------------

/// Pecah teks menjadi chunk: paragraf digabung sampai ±800 karakter;
/// paragraf yang lebih panjang dari target dipotong di batas kata.
/// Setiap chunk setelah yang pertama diawali ekor ±100 karakter dari
/// chunk sebelumnya (overlap) agar konteks tidak terputus di batas chunk.
pub fn chunk_text(text: &str) -> Vec<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let paragraphs: Vec<String> = normalized
        .split("\n\n")
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();

    // Chunk dasar (tanpa overlap).
    let mut base: Vec<String> = Vec::new();
    let mut current = String::new();
    for para in paragraphs {
        if char_count(&para) > CHUNK_TARGET_CHARS {
            if !current.is_empty() {
                base.push(std::mem::take(&mut current));
            }
            base.extend(split_long_paragraph(&para));
            continue;
        }
        if current.is_empty() {
            current = para;
        } else if char_count(&current) + 2 + char_count(&para) <= CHUNK_TARGET_CHARS {
            current.push_str("\n\n");
            current.push_str(&para);
        } else {
            base.push(std::mem::take(&mut current));
            current = para;
        }
    }
    if !current.is_empty() {
        base.push(current);
    }

    // Tambahkan overlap dari chunk dasar sebelumnya.
    let mut out: Vec<String> = Vec::with_capacity(base.len());
    for (i, chunk) in base.iter().enumerate() {
        if i == 0 {
            out.push(chunk.clone());
            continue;
        }
        let tail = overlap_tail(&base[i - 1]);
        if tail.is_empty() {
            out.push(chunk.clone());
        } else {
            out.push(format!("{tail}\n\n{chunk}"));
        }
    }
    out
}

fn char_count(s: &str) -> usize {
    s.chars().count()
}

/// Potong paragraf panjang menjadi potongan ≤ target karakter, sebisa
/// mungkin di batas kata (mundur ke spasi terakhir bila ada).
fn split_long_paragraph(para: &str) -> Vec<String> {
    let chars: Vec<char> = para.chars().collect();
    let mut pieces: Vec<String> = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        // Lewati whitespace di awal potongan.
        while start < chars.len() && chars[start].is_whitespace() {
            start += 1;
        }
        if start >= chars.len() {
            break;
        }
        let mut end = (start + CHUNK_TARGET_CHARS).min(chars.len());
        if end < chars.len() {
            // Mundur ke batas kata terakhir di dalam jendela bila ada.
            let mut probe = end;
            while probe > start && !chars[probe - 1].is_whitespace() {
                probe -= 1;
            }
            if probe > start {
                end = probe;
            }
        }
        let piece: String = chars[start..end].iter().collect();
        let piece = piece.trim().to_string();
        if !piece.is_empty() {
            pieces.push(piece);
        }
        start = end;
    }
    pieces
}

/// Ekor ±100 karakter dari chunk sebelumnya, dirapikan ke batas kata.
/// Chunk sebelumnya yang pendek (≤120 karakter) tidak di-overlap agar
/// tidak menduplikasi seluruh isi chunk.
fn overlap_tail(prev: &str) -> String {
    let chars: Vec<char> = prev.chars().collect();
    if chars.len() <= CHUNK_OVERLAP_CHARS + 20 {
        return String::new();
    }
    let tail: String = chars[chars.len() - CHUNK_OVERLAP_CHARS..].iter().collect();
    // Mulai dari batas kata pertama agar tidak memotong kata di tengah.
    match tail.find(|c: char| c.is_whitespace()) {
        Some(idx) => tail[idx..].trim_start().to_string(),
        None => tail,
    }
}

// ---------------------------------------------------------------------------
// Ingest: ekstrak → chunk → simpan chunk + indeks FTS5 (satu transaksi)
// ---------------------------------------------------------------------------

/// Ingest satu dokumen ke KB. File asli tidak disimpan.
pub async fn ingest_document(
    pool: &SqlitePool,
    kb_id: &str,
    filename: &str,
    format: &str,
    bytes: &[u8],
) -> AppResult<KnowledgeDocument> {
    let text = extract_text(format, bytes)?;
    let extracted_chars = char_count(&text);
    if extracted_chars > MAX_EXTRACTED_CHARS {
        return Err(AppError::Validation(format!(
            "teks hasil ekstraksi melebihi batas {MAX_EXTRACTED_CHARS} karakter"
        )));
    }
    let chunks = chunk_text(&text);
    if chunks.is_empty() {
        return Err(AppError::Validation(
            "dokumen tidak mengandung teks".to_string(),
        ));
    }
    if chunks.len() > MAX_CHUNKS_PER_DOCUMENT {
        return Err(AppError::Validation(format!(
            "dokumen menghasilkan lebih dari {MAX_CHUNKS_PER_DOCUMENT} chunk; pecah dokumen menjadi file yang lebih kecil"
        )));
    }

    let document = KnowledgeDocument {
        id: new_id(),
        kb_id: kb_id.to_string(),
        filename: filename.to_string(),
        format: format.to_string(),
        size_bytes: bytes.len() as i64,
        char_count: extracted_chars as i64,
        chunk_count: chunks.len() as i64,
        created_at: now_rfc3339(),
    };

    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO knowledge_documents (id, kb_id, filename, format, size_bytes, char_count, chunk_count, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&document.id)
    .bind(&document.kb_id)
    .bind(&document.filename)
    .bind(&document.format)
    .bind(document.size_bytes)
    .bind(document.char_count)
    .bind(document.chunk_count)
    .bind(&document.created_at)
    .execute(&mut *tx)
    .await?;
    for (index, chunk) in chunks.iter().enumerate() {
        let chunk_id = new_id();
        sqlx::query(
            "INSERT INTO knowledge_chunks (id, kb_id, document_id, chunk_index, text) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&chunk_id)
        .bind(kb_id)
        .bind(&document.id)
        .bind(index as i64)
        .bind(chunk)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO knowledge_fts (text, chunk_id, kb_id) VALUES (?, ?, ?)")
            .bind(chunk)
            .bind(&chunk_id)
            .bind(kb_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(document)
}

// ---------------------------------------------------------------------------
// Hapus (cascade eksplisit termasuk baris FTS5)
// ---------------------------------------------------------------------------

/// Hapus satu dokumen beserta chunk + baris FTS-nya (satu transaksi).
pub async fn delete_document(pool: &SqlitePool, document_id: &str) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "DELETE FROM knowledge_fts WHERE chunk_id IN (SELECT id FROM knowledge_chunks WHERE document_id = ?)",
    )
    .bind(document_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM knowledge_chunks WHERE document_id = ?")
        .bind(document_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM knowledge_documents WHERE id = ?")
        .bind(document_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Hapus satu KB beserta dokumen, chunk, dan baris FTS-nya (satu transaksi).
pub async fn delete_knowledge_base(pool: &SqlitePool, kb_id: &str) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM knowledge_fts WHERE kb_id = ?")
        .bind(kb_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM knowledge_chunks WHERE kb_id = ?")
        .bind(kb_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM knowledge_documents WHERE kb_id = ?")
        .bind(kb_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM knowledge_bases WHERE id = ?")
        .bind(kb_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Retrieval FTS5 (BM25) + fallback LIKE
// ---------------------------------------------------------------------------

/// Kata-kata query yang aman untuk FTS5: hanya alfanumerik, unik,
/// maks 32 kata. Karakter sintaks FTS5 (`"`, `*`, `:`, `^`, kurung, dll)
/// dibuang lewat pemisahan kata ini.
fn query_words(query: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for word in query.split(|c: char| !c.is_alphanumeric()) {
        if word.is_empty() {
            continue;
        }
        let lower = word.to_lowercase();
        if !words.contains(&lower) {
            words.push(lower);
        }
        if words.len() >= 32 {
            break;
        }
    }
    words
}

/// Bangun query FTS5 aman: setiap kata menjadi frasa `"kata"`, digabung OR.
/// Mengembalikan `None` bila query tidak mengandung kata apa pun.
pub fn sanitize_fts_query(query: &str) -> Option<String> {
    let words = query_words(query);
    if words.is_empty() {
        return None;
    }
    Some(
        words
            .iter()
            .map(|w| format!("\"{w}\""))
            .collect::<Vec<_>>()
            .join(" OR "),
    )
}

#[derive(sqlx::FromRow)]
struct SearchRow {
    chunk_id: String,
    kb_id: String,
    kb_name: String,
    document_id: String,
    filename: String,
    text: String,
    score: f64,
}

impl From<SearchRow> for RetrievedChunk {
    fn from(r: SearchRow) -> Self {
        RetrievedChunk {
            chunk_id: r.chunk_id,
            kb_id: r.kb_id,
            kb_name: r.kb_name,
            document_id: r.document_id,
            filename: r.filename,
            text: r.text,
            score: r.score,
        }
    }
}

async fn search_fts(
    pool: &SqlitePool,
    bot_id: &str,
    fts_query: &str,
    limit: i64,
) -> AppResult<Vec<RetrievedChunk>> {
    let rows = sqlx::query_as::<_, SearchRow>(
        "SELECT c.id AS chunk_id, c.kb_id AS kb_id, kb.name AS kb_name, \
         c.document_id AS document_id, d.filename AS filename, c.text AS text, \
         bm25(knowledge_fts) AS score \
         FROM knowledge_fts \
         JOIN knowledge_chunks c ON c.id = knowledge_fts.chunk_id \
         JOIN knowledge_bases kb ON kb.id = c.kb_id \
         JOIN knowledge_documents d ON d.id = c.document_id \
         WHERE knowledge_fts MATCH ? AND kb.bot_id = ? AND kb.enabled = 1 \
         ORDER BY score ASC LIMIT ?",
    )
    .bind(fts_query)
    .bind(bot_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(RetrievedChunk::from).collect())
}

fn escape_like(word: &str) -> String {
    word.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Fallback bila FTS5 error: cocokkan kata kunci via LIKE (skor 0.0).
async fn search_like(
    pool: &SqlitePool,
    bot_id: &str,
    query: &str,
    limit: i64,
) -> AppResult<Vec<RetrievedChunk>> {
    let words = query_words(query);
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let conditions = words
        .iter()
        .map(|_| "c.text LIKE ? ESCAPE '\\'")
        .collect::<Vec<_>>()
        .join(" OR ");
    let sql = format!(
        "SELECT c.id AS chunk_id, c.kb_id AS kb_id, kb.name AS kb_name, \
         c.document_id AS document_id, d.filename AS filename, c.text AS text, \
         0.0 AS score \
         FROM knowledge_chunks c \
         JOIN knowledge_bases kb ON kb.id = c.kb_id \
         JOIN knowledge_documents d ON d.id = c.document_id \
         WHERE kb.bot_id = ? AND kb.enabled = 1 AND ({conditions}) \
         ORDER BY d.created_at DESC, c.chunk_index ASC LIMIT ?"
    );
    let mut q = sqlx::query_as::<_, SearchRow>(&sql).bind(bot_id);
    for word in &words {
        q = q.bind(format!("%{}%", escape_like(word)));
    }
    let rows = q.bind(limit).fetch_all(pool).await?;
    Ok(rows.into_iter().map(RetrievedChunk::from).collect())
}

/// Cari chunk relevan dari KB enabled milik bot (BM25 menaik, `limit`
/// teratas). Query tanpa kata → hasil kosong. FTS5 error → fallback LIKE.
pub async fn search_knowledge(
    pool: &SqlitePool,
    bot_id: &str,
    query: &str,
    limit: i64,
) -> AppResult<Vec<RetrievedChunk>> {
    let limit = limit.clamp(1, 20);
    let Some(fts_query) = sanitize_fts_query(query) else {
        return Ok(Vec::new());
    };
    match search_fts(pool, bot_id, &fts_query, limit).await {
        Ok(rows) => Ok(rows),
        Err(e) => {
            tracing::warn!("pencarian FTS5 gagal, fallback LIKE: {e}");
            search_like(pool, bot_id, query, limit).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    async fn test_pool() -> SqlitePool {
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
        pool
    }

    async fn seed_bot_and_kb(pool: &SqlitePool, bot_id: &str, kb_id: &str, enabled: i64) {
        let now = now_rfc3339();
        sqlx::query(
            "INSERT OR IGNORE INTO bots (id, name, token_encrypted, token_masked, status, created_at, updated_at) \
             VALUES (?, 'Bot Test', 'enc', '****', 'disconnected', ?, ?)",
        )
        .bind(bot_id)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO knowledge_bases (id, bot_id, name, description, enabled, created_at, updated_at) \
             VALUES (?, ?, ?, NULL, ?, ?, ?)",
        )
        .bind(kb_id)
        .bind(bot_id)
        .bind(format!("KB {kb_id}"))
        .bind(enabled)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
    }

    /// PDF teks minimal satu halaman (xref dihitung programatis).
    fn minimal_pdf(text: &str) -> Vec<u8> {
        let escaped = text.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)");
        let content = format!("BT /F1 24 Tf 100 700 Td ({escaped}) Tj ET");
        let objects: Vec<String> = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets: Vec<usize> = Vec::new();
        for (i, obj) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{obj}\nendobj\n", i + 1));
        }
        let xref_start = pdf.len();
        pdf.push_str(&format!("xref\n0 {}\n", objects.len() + 1));
        pdf.push_str("0000000000 65535 f \n");
        for offset in &offsets {
            pdf.push_str(&format!("{offset:010} 00000 n \n"));
        }
        pdf.push_str(&format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_start}\n%%EOF\n",
            objects.len() + 1
        ));
        pdf.into_bytes()
    }

    #[tokio::test]
    async fn fts5_table_exists_and_match_works() {
        let pool = test_pool().await;
        seed_bot_and_kb(&pool, "bot-1", "kb-1", 1).await;
        ingest_document(
            &pool,
            "kb-1",
            "harga.txt",
            "txt",
            b"Harga paket premium adalah 50000 per bulan.",
        )
        .await
        .unwrap();
        // MATCH langsung ke tabel FTS5 hasil migrasi.
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM knowledge_fts WHERE knowledge_fts MATCH '\"premium\"'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn ingest_txt_md_json_pdf() {
        let pool = test_pool().await;
        seed_bot_and_kb(&pool, "bot-1", "kb-1", 1).await;

        let txt = ingest_document(&pool, "kb-1", "a.txt", "txt", "Isi teks biasa.".as_bytes())
            .await
            .unwrap();
        assert_eq!(txt.format, "txt");
        assert_eq!(txt.chunk_count, 1);
        assert_eq!(txt.size_bytes, 15);

        let md = ingest_document(&pool, "kb-1", "b.md", "md", "# Judul\n\nIsi markdown.".as_bytes())
            .await
            .unwrap();
        assert_eq!(md.chunk_count, 1);

        let json = ingest_document(
            &pool,
            "kb-1",
            "c.json",
            "json",
            br#"{"produk":{"nama":"Premium","harga":50000},"aktif":true}"#,
        )
        .await
        .unwrap();
        assert_eq!(json.chunk_count, 1);
        let chunk_text: String = sqlx::query_scalar(
            "SELECT text FROM knowledge_chunks WHERE document_id = ?",
        )
        .bind(&json.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(chunk_text.contains("produk.nama: Premium"));
        assert!(chunk_text.contains("produk.harga: 50000"));

        let pdf_bytes = minimal_pdf("Dokumen PDF TeleCore");
        let pdf = ingest_document(&pool, "kb-1", "d.pdf", "pdf", &pdf_bytes)
            .await
            .unwrap();
        assert_eq!(pdf.format, "pdf");
        assert!(pdf.chunk_count >= 1);
        let pdf_chunk: String = sqlx::query_scalar(
            "SELECT text FROM knowledge_chunks WHERE document_id = ? ORDER BY chunk_index LIMIT 1",
        )
        .bind(&pdf.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(pdf_chunk.contains("Dokumen PDF TeleCore"), "chunk PDF: {pdf_chunk}");
    }

    #[test]
    fn extract_rejects_broken_pdf_and_bad_json_and_unknown_format() {
        assert!(extract_text("pdf", b"bukan pdf sama sekali").is_err());
        assert!(extract_text("json", b"{rusak").is_err());
        assert!(extract_text("docx", b"apa pun").is_err());
        // PDF valid tetapi tanpa teks -> ditolak.
        let empty_pdf = minimal_pdf("");
        assert!(extract_text("pdf", &empty_pdf).is_err());
    }

    #[test]
    fn flatten_json_nested_paths() {
        let value: serde_json::Value = serde_json::from_str(
            r#"{"toko":{"nama":"Faza","alamat":{"kota":"Jakarta"}},"produk":[{"nama":"A","harga":10},{"nama":"B"}],"stok":null}"#,
        )
        .unwrap();
        let flat = flatten_json(&value);
        assert!(flat.contains("toko.nama: Faza"));
        assert!(flat.contains("toko.alamat.kota: Jakarta"));
        assert!(flat.contains("produk[0].nama: A"));
        assert!(flat.contains("produk[0].harga: 10"));
        assert!(flat.contains("produk[1].nama: B"));
        assert!(flat.contains("stok: null"));
    }

    #[test]
    fn chunking_respects_size_and_overlap() {
        // 6 paragraf ±500 karakter -> beberapa chunk.
        let para = "kata ".repeat(100); // 500 karakter
        let text = (0..6)
            .map(|i| format!("Paragraf{i} {}", para.trim()))
            .collect::<Vec<_>>()
            .join("\n\n");
        let chunks = chunk_text(&text);
        assert!(chunks.len() >= 3, "chunk: {}", chunks.len());
        for chunk in &chunks {
            assert!(
                chunk.chars().count() <= CHUNK_TARGET_CHARS + CHUNK_OVERLAP_CHARS + 2,
                "chunk terlalu besar: {}",
                chunk.chars().count()
            );
        }
        // Overlap: awal chunk kedua memuat ekor chunk pertama.
        let first_tail: String = chunks[0]
            .chars()
            .rev()
            .take(40)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        assert!(
            chunks[1].starts_with(first_tail.trim_start_matches(|c: char| !c.is_alphanumeric()).trim_start())
                || chunks[1].contains(&first_tail[10..]),
            "chunk kedua harus diawali overlap ekor chunk pertama"
        );
        // Paragraf tunggal sangat panjang dipotong di batas kata.
        let long_para = "panjang ".repeat(400); // ±3200 karakter satu paragraf
        let long_chunks = chunk_text(&long_para);
        assert!(long_chunks.len() >= 4);
        for chunk in &long_chunks {
            assert!(chunk.chars().count() <= CHUNK_TARGET_CHARS + CHUNK_OVERLAP_CHARS + 2);
        }
        // Teks kosong -> tidak ada chunk.
        assert!(chunk_text("   \n\n  ").is_empty());
    }

    #[tokio::test]
    async fn ingest_rejects_oversized_text_and_too_many_chunks() {
        let pool = test_pool().await;
        seed_bot_and_kb(&pool, "bot-1", "kb-1", 1).await;
        // > 500.000 karakter hasil ekstraksi.
        let big = "a".repeat(MAX_EXTRACTED_CHARS + 1);
        let err = ingest_document(&pool, "kb-1", "big.txt", "txt", big.as_bytes())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("500000"), "error: {err}");
        // ±400 ribu karakter dalam paragraf ±700 -> > 500 chunk.
        let para = "kata ".repeat(140); // 700 karakter
        let many = vec![para.trim().to_string(); 580].join("\n\n");
        assert!(many.chars().count() < MAX_EXTRACTED_CHARS);
        let err = ingest_document(&pool, "kb-1", "many.txt", "txt", many.as_bytes())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("500"), "error: {err}");
        // Dokumen kosong ditolak.
        assert!(
            ingest_document(&pool, "kb-1", "empty.txt", "txt", b"  \n\n ")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn retrieval_returns_most_relevant_chunk_first() {
        let pool = test_pool().await;
        seed_bot_and_kb(&pool, "bot-1", "kb-1", 1).await;
        seed_bot_and_kb(&pool, "bot-1", "kb-off", 0).await;
        seed_bot_and_kb(&pool, "bot-2", "kb-other", 1).await;
        ingest_document(
            &pool,
            "kb-1",
            "harga.txt",
            "txt",
            "Harga paket premium adalah 50000 per bulan. Paket dasar gratis.".as_bytes(),
        )
        .await
        .unwrap();
        ingest_document(
            &pool,
            "kb-1",
            "pengiriman.txt",
            "txt",
            "Pengiriman barang dilakukan setiap hari kerja dengan kurir kilat.".as_bytes(),
        )
        .await
        .unwrap();
        // KB nonaktif dan KB bot lain tidak boleh ikut terambil.
        ingest_document(
            &pool,
            "kb-off",
            "rahasia.txt",
            "txt",
            "Harga premium rahasia dari KB nonaktif.".as_bytes(),
        )
        .await
        .unwrap();
        ingest_document(
            &pool,
            "kb-other",
            "lain.txt",
            "txt",
            "Harga premium milik bot lain.".as_bytes(),
        )
        .await
        .unwrap();

        let results = search_knowledge(&pool, "bot-1", "berapa harga premium?", 5)
            .await
            .unwrap();
        assert!(!results.is_empty());
        assert_eq!(results[0].filename, "harga.txt");
        assert_eq!(results[0].kb_name, "KB kb-1");
        assert!(results[0].text.contains("50000"));
        assert!(results.iter().all(|r| r.kb_id == "kb-1"));
        // Query tanpa kata -> kosong, bukan error.
        assert!(search_knowledge(&pool, "bot-1", "?!*", 5).await.unwrap().is_empty());
    }

    #[test]
    fn sanitize_fts_query_strips_syntax() {
        assert_eq!(
            sanitize_fts_query("harga \"premium\" OR (diskon)*"),
            Some("\"harga\" OR \"premium\" OR \"or\" OR \"diskon\"".to_string())
        );
        assert_eq!(sanitize_fts_query("?!*^:()"), None);
        assert_eq!(sanitize_fts_query(""), None);
        // Kata duplikat digabung sekali.
        assert_eq!(
            sanitize_fts_query("harga harga HARGA"),
            Some("\"harga\"".to_string())
        );
    }

    #[tokio::test]
    async fn like_fallback_finds_chunks() {
        let pool = test_pool().await;
        seed_bot_and_kb(&pool, "bot-1", "kb-1", 1).await;
        ingest_document(
            &pool,
            "kb-1",
            "faq.txt",
            "txt",
            "Garansi produk berlaku selama 12 bulan sejak pembelian.".as_bytes(),
        )
        .await
        .unwrap();
        let results = search_like(&pool, "bot-1", "garansi bulan", 5).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].filename, "faq.txt");
        assert_eq!(results[0].score, 0.0);
    }

    #[tokio::test]
    async fn delete_document_and_base_cascade_fts() {
        let pool = test_pool().await;
        seed_bot_and_kb(&pool, "bot-1", "kb-1", 1).await;
        let doc = ingest_document(
            &pool,
            "kb-1",
            "a.txt",
            "txt",
            "Konten unik zanzibar untuk dihapus.".as_bytes(),
        )
        .await
        .unwrap();
        delete_document(&pool, &doc.id).await.unwrap();
        let fts_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM knowledge_fts WHERE knowledge_fts MATCH '\"zanzibar\"'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(fts_count, 0);
        let chunk_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM knowledge_chunks")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(chunk_count, 0);

        ingest_document(&pool, "kb-1", "b.txt", "txt", "Konten kedua quokka.".as_bytes())
            .await
            .unwrap();
        delete_knowledge_base(&pool, "kb-1").await.unwrap();
        let kb_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM knowledge_bases")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(kb_count, 0);
        let fts_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM knowledge_fts")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(fts_count, 0);
        let doc_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM knowledge_documents")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(doc_count, 0);
    }
}
