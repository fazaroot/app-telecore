//! AI Smart Reply (v1.2).
//!
//! - Provider: `openai_compatible` (endpoint OpenAI-compatible apa pun),
//!   `anthropic`, `gemini`. API key disimpan terenkripsi (AES-256-GCM,
//!   helper yang sama dengan token bot) dan TIDAK PERNAH dikembalikan via API.
//! - Konstruksi request & parsing respons dipisah sebagai fungsi murni agar
//!   bisa diuji tanpa network / tanpa key sungguhan.
//! - Guardrail (lihat [`should_ai_reply`]): hanya chat privat kecuali
//!   `ai_allow_groups`, abaikan pesan dari bot, rate limit 10 balasan
//!   per (bot, user) per jam, maks 1 balasan per pesan masuk, anti-loop.
//! - Bila provider error: JANGAN kirim pesan error ke user; hanya catat
//!   ke activity log.
//! - v1.8: bila `kb_enabled`, chunk relevan dari Knowledge Base (BM25)
//!   disisipkan ke system prompt berlabel sumber. Bila
//!   `ai_actions_enabled`, definisi 4 tool terallowlist dikirim ke
//!   provider; tool call yang valid dieksekusi satu putaran (tanpa loop
//!   tool-result) dan tercatat di activity log. Provider yang menolak
//!   tools diulangi sekali tanpa tools.

use std::time::Duration;

use chrono::Utc;
use sqlx::SqlitePool;

use crate::api::notifications::create_notification;
use crate::error::{AppError, AppResult};
use crate::models::{new_id, now_rfc3339, BotConfiguration};
use crate::services::knowledge::{search_knowledge, RetrievedChunk, AI_CONTEXT_CHUNKS};
use crate::services::log_activity;
use crate::state::AppState;

pub const AI_MAX_REPLIES_PER_HOUR: i64 = 10;
pub const AI_CHAT_TIMEOUT_SECS: u64 = 30;

/// Bucket jam UTC format `YYYY-MM-DD-HH`.
pub fn hour_bucket(now: chrono::DateTime<Utc>) -> String {
    now.format("%Y-%m-%d-%H").to_string()
}

/// Konfigurasi AI yang dibutuhkan untuk satu balasan.
#[derive(Debug, Clone)]
pub struct AiReplyConfig {
    pub provider_type: String,
    pub base_url: Option<String>,
    pub model: String,
    /// API key plaintext — hanya hidup di memori selama satu panggilan.
    pub api_key: Option<String>,
    pub system_prompt: Option<String>,
    pub max_tokens: i64,
    pub temperature: f64,
}

// ---------------------------------------------------------------------------
// AI Actions (v1.8): definisi tool terallowlist + hasil parsing
// ---------------------------------------------------------------------------

/// Definisi satu tool yang boleh diminta model (allowlist tetap).
#[derive(Debug, Clone)]
pub struct AiToolDef {
    pub name: String,
    pub description: String,
    /// JSON Schema parameter (objek).
    pub parameters: serde_json::Value,
}

/// Satu tool call dari model: nama + argumen JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct AiToolCall {
    pub name: String,
    pub arguments: serde_json::Value,
}

/// Hasil satu panggilan chat: teks (bila ada) + tool call (bila ada).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiChatResult {
    pub text: Option<String>,
    pub tool_calls: Vec<AiToolCall>,
}

/// Empat AI Actions yang diizinkan (allowlist v1.8). Aksi di luar daftar
/// ini tidak pernah dieksekusi.
pub fn ai_tool_definitions() -> Vec<AiToolDef> {
    vec![
        AiToolDef {
            name: "tag_user".to_string(),
            description: "Beri tag pada pengguna yang sedang berbicara, misalnya untuk menandai minat atau kategori pengguna.".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "tag_name": {"type": "string", "description": "Nama tag, misalnya 'minat-premium'"}
                },
                "required": ["tag_name"],
                "additionalProperties": false,
            }),
        },
        AiToolDef {
            name: "save_lead".to_string(),
            description: "Simpan pengguna sebagai lead prospek bila ia menunjukkan minat membeli atau meninggalkan kontak.".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Nama pengguna bila diketahui"},
                    "contact": {"type": "string", "description": "Kontak pengguna (nomor HP/email) bila diberikan"},
                    "note": {"type": "string", "description": "Catatan minat atau kebutuhan pengguna"}
                },
                "required": ["note"],
                "additionalProperties": false,
            }),
        },
        AiToolDef {
            name: "notify_admin".to_string(),
            description: "Teruskan pesan penting ke admin, misalnya permintaan bantuan manusia atau keluhan.".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "message": {"type": "string", "description": "Pesan untuk admin"}
                },
                "required": ["message"],
                "additionalProperties": false,
            }),
        },
        AiToolDef {
            name: "save_note".to_string(),
            description: "Simpan catatan tentang pengguna yang sedang berbicara untuk referensi admin.".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "note": {"type": "string", "description": "Isi catatan"}
                },
                "required": ["note"],
                "additionalProperties": false,
            }),
        },
    ]
}

// ---------------------------------------------------------------------------
// Konstruksi request (fungsi murni — diuji unit tanpa network)
// ---------------------------------------------------------------------------

/// URL + body JSON untuk chat completion OpenAI-compatible.
/// Mengembalikan (url, body). Header Authorization ditambahkan pemanggil.
pub fn build_openai_chat_request(
    base_url: &str,
    model: &str,
    system_prompt: Option<&str>,
    user_text: &str,
    max_tokens: i64,
    temperature: f64,
    tools: Option<&[AiToolDef]>,
) -> (String, serde_json::Value) {
    let base = base_url.trim_end_matches('/');
    let mut messages = Vec::new();
    if let Some(sys) = system_prompt.filter(|s| !s.trim().is_empty()) {
        messages.push(serde_json::json!({"role": "system", "content": sys}));
    }
    messages.push(serde_json::json!({"role": "user", "content": user_text}));
    let mut body = serde_json::json!({
        "model": model,
        "messages": messages,
        "max_tokens": max_tokens,
        "temperature": temperature,
    });
    if let Some(tools) = tools.filter(|t| !t.is_empty()) {
        body["tools"] = serde_json::Value::Array(
            tools
                .iter()
                .map(|t| {
                    serde_json::json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        },
                    })
                })
                .collect(),
        );
    }
    (format!("{base}/chat/completions"), body)
}

/// URL + body JSON untuk Anthropic Messages API.
pub fn build_anthropic_chat_request(
    model: &str,
    system_prompt: Option<&str>,
    user_text: &str,
    max_tokens: i64,
    temperature: f64,
    tools: Option<&[AiToolDef]>,
) -> (String, serde_json::Value) {
    let mut body = serde_json::json!({
        "model": model,
        "max_tokens": max_tokens,
        "temperature": temperature,
        "messages": [{"role": "user", "content": user_text}],
    });
    if let Some(sys) = system_prompt.filter(|s| !s.trim().is_empty()) {
        body["system"] = serde_json::Value::String(sys.to_string());
    }
    if let Some(tools) = tools.filter(|t| !t.is_empty()) {
        body["tools"] = serde_json::Value::Array(
            tools
                .iter()
                .map(|t| {
                    serde_json::json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.parameters,
                    })
                })
                .collect(),
        );
    }
    ("https://api.anthropic.com/v1/messages".to_string(), body)
}

/// URL + body JSON untuk Gemini generateContent.
pub fn build_gemini_chat_request(
    model: &str,
    system_prompt: Option<&str>,
    user_text: &str,
    max_tokens: i64,
    temperature: f64,
    tools: Option<&[AiToolDef]>,
) -> (String, serde_json::Value) {
    let prompt = match system_prompt.filter(|s| !s.trim().is_empty()) {
        Some(sys) => format!("{sys}\n\n{user_text}"),
        None => user_text.to_string(),
    };
    let mut body = serde_json::json!({
        "contents": [{"parts": [{"text": prompt}]}],
        "generationConfig": {"maxOutputTokens": max_tokens, "temperature": temperature},
    });
    if let Some(tools) = tools.filter(|t| !t.is_empty()) {
        body["tools"] = serde_json::json!([{
            "functionDeclarations": tools
                .iter()
                .map(|t| {
                    // Skema Gemini (subset OpenAPI) tidak menerima
                    // additionalProperties; buang kunci itu untuk Gemini.
                    let mut params = t.parameters.clone();
                    if let Some(obj) = params.as_object_mut() {
                        obj.remove("additionalProperties");
                    }
                    serde_json::json!({
                        "name": t.name,
                        "description": t.description,
                        "parameters": params,
                    })
                })
                .collect::<Vec<_>>(),
        }]);
    }
    (
        format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"),
        body,
    )
}

/// URL untuk tes koneksi per provider (tanpa key di URL kecuali Gemini,
/// yang memakai `?key=` sesuai API Google — key tidak pernah di-log).
pub fn build_test_url(provider_type: &str, base_url: Option<&str>) -> AppResult<String> {
    match provider_type {
        "openai_compatible" => {
            let base = base_url.unwrap_or("").trim_end_matches('/');
            if base.is_empty() {
                return Err(AppError::Validation(
                    "openai_compatible membutuhkan base_url".to_string(),
                ));
            }
            Ok(format!("{base}/models"))
        }
        "anthropic" => Ok("https://api.anthropic.com/v1/models".to_string()),
        "gemini" => Ok("https://generativelanguage.googleapis.com/v1beta/models".to_string()),
        other => Err(AppError::Validation(format!(
            "provider_type tidak dikenal: '{other}'"
        ))),
    }
}

// ---------------------------------------------------------------------------
// Parsing respons (fungsi murni — diuji unit dengan JSON contoh)
// ---------------------------------------------------------------------------

/// Parse argumen tool call OpenAI-compatible: umumnya string JSON,
/// sebagian provider mengirim objek langsung. String yang tidak valid
/// menjadi `Null` agar validasi eksekusi menolaknya.
fn parse_tool_arguments(raw: Option<&serde_json::Value>) -> serde_json::Value {
    match raw {
        Some(serde_json::Value::String(s)) => {
            serde_json::from_str(s).unwrap_or(serde_json::Value::Null)
        }
        Some(v) => v.clone(),
        None => serde_json::Value::Null,
    }
}

/// Parse respons OpenAI-compatible menjadi teks + tool call
/// (`choices[0].message.tool_calls`).
pub fn parse_openai_chat_response_full(body: &serde_json::Value) -> AiChatResult {
    let mut result = AiChatResult::default();
    let Some(message) = body
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .and_then(|c| c.get("message"))
    else {
        return result;
    };
    if let Some(text) = message.get("content").and_then(|c| c.as_str()) {
        if !text.is_empty() {
            result.text = Some(text.to_string());
        }
    }
    if let Some(calls) = message.get("tool_calls").and_then(|t| t.as_array()) {
        for call in calls {
            let function = call.get("function");
            let name = function
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_string();
            let arguments = parse_tool_arguments(function.and_then(|f| f.get("arguments")));
            result.tool_calls.push(AiToolCall { name, arguments });
        }
    }
    result
}

/// Parse respons Anthropic menjadi teks + tool call (blok `tool_use`).
pub fn parse_anthropic_chat_response_full(body: &serde_json::Value) -> AiChatResult {
    let mut result = AiChatResult::default();
    let Some(blocks) = body.get("content").and_then(|c| c.as_array()) else {
        return result;
    };
    let mut text = String::new();
    for block in blocks {
        match block.get("type").and_then(|t| t.as_str()) {
            Some("text") => {
                if let Some(t) = block.get("text").and_then(|t| t.as_str()) {
                    text.push_str(t);
                }
            }
            Some("tool_use") => {
                let name = block
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string();
                let arguments = block
                    .get("input")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                result.tool_calls.push(AiToolCall { name, arguments });
            }
            _ => {}
        }
    }
    if !text.is_empty() {
        result.text = Some(text);
    }
    result
}

/// Parse respons Gemini menjadi teks + tool call (`parts[].functionCall`).
pub fn parse_gemini_chat_response_full(body: &serde_json::Value) -> AiChatResult {
    let mut result = AiChatResult::default();
    let Some(parts) = body
        .get("candidates")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(|p| p.as_array())
    else {
        return result;
    };
    let mut text = String::new();
    for part in parts {
        if let Some(t) = part.get("text").and_then(|t| t.as_str()) {
            text.push_str(t);
        }
        if let Some(call) = part.get("functionCall") {
            let name = call
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_string();
            let arguments = call
                .get("args")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            result.tool_calls.push(AiToolCall { name, arguments });
        }
    }
    if !text.is_empty() {
        result.text = Some(text);
    }
    result
}

pub fn parse_openai_chat_response(body: &serde_json::Value) -> Option<String> {
    parse_openai_chat_response_full(body).text
}

pub fn parse_anthropic_chat_response(body: &serde_json::Value) -> Option<String> {
    parse_anthropic_chat_response_full(body).text
}

pub fn parse_gemini_chat_response(body: &serde_json::Value) -> Option<String> {
    parse_gemini_chat_response_full(body).text
}

/// Hitung jumlah model dari respons list-models per provider.
pub fn count_models(provider_type: &str, body: &serde_json::Value) -> Option<usize> {
    match provider_type {
        "openai_compatible" | "anthropic" => {
            body.get("data")?.as_array().map(|a| a.len())
        }
        "gemini" => body.get("models")?.as_array().map(|a| a.len()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Guardrail (fungsi murni — diuji unit)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct AiGuardInput {
    pub chat_type: String,
    pub allow_groups: bool,
    pub from_is_bot: bool,
    /// Jumlah balasan AI untuk (bot, user) pada jam berjalan.
    pub usage_count_this_hour: i64,
    /// AI sudah pernah membalas pesan masuk ini (reply_to_message_id sama)
    /// — mis. update di-deliver ulang / pesan diedit.
    pub already_replied_to_this_message: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiBlockReason {
    GroupNotAllowed,
    FromBot,
    RateLimited,
    AlreadyReplied,
}

pub fn should_ai_reply(input: &AiGuardInput) -> Result<(), AiBlockReason> {
    if input.from_is_bot {
        return Err(AiBlockReason::FromBot);
    }
    if input.chat_type != "private" && !input.allow_groups {
        return Err(AiBlockReason::GroupNotAllowed);
    }
    if input.already_replied_to_this_message {
        return Err(AiBlockReason::AlreadyReplied);
    }
    if input.usage_count_this_hour >= AI_MAX_REPLIES_PER_HOUR {
        return Err(AiBlockReason::RateLimited);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Rate limit di DB (atomik: satu statement INSERT ... ON CONFLICT ... RETURNING)
// ---------------------------------------------------------------------------

/// Cek + increment pemakaian AI untuk (bot, user) pada jam berjalan.
/// Mengembalikan `Ok(true)` bila masih di bawah batas (kuota terpakai),
/// `Ok(false)` bila sudah mencapai 10/jam (kuota TIDAK bertambah lagi
/// setelah batas? — counter tetap naik agar terlihat di DB, tapi balasan
/// ditolak; lihat `should_ai_reply`).
pub async fn try_consume_ai_reply(
    pool: &SqlitePool,
    bot_id: &str,
    user_id: i64,
) -> AppResult<bool> {
    let bucket = hour_bucket(Utc::now());
    let count: i64 = sqlx::query_scalar(
        "INSERT INTO ai_usage (bot_id, user_id, hour_bucket, count) VALUES (?, ?, ?, 1) \
         ON CONFLICT(bot_id, user_id, hour_bucket) DO UPDATE SET count = count + 1 \
         RETURNING count",
    )
    .bind(bot_id)
    .bind(user_id.to_string())
    .bind(&bucket)
    .fetch_one(pool)
    .await?;
    Ok(count <= AI_MAX_REPLIES_PER_HOUR)
}

pub async fn ai_usage_count(pool: &SqlitePool, bot_id: &str, user_id: i64) -> i64 {
    let bucket = hour_bucket(Utc::now());
    sqlx::query_scalar::<_, i64>(
        "SELECT count FROM ai_usage WHERE bot_id = ? AND user_id = ? AND hour_bucket = ?",
    )
    .bind(bot_id)
    .bind(user_id.to_string())
    .bind(&bucket)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Panggilan chat ke provider
// ---------------------------------------------------------------------------

/// Kegagalan satu panggilan provider. `provider_responded` membedakan
/// error HTTP dari provider (mis. menolak tools) vs kegagalan transport.
struct ChatFailure {
    message: String,
    provider_responded: bool,
}

async fn call_provider(
    cfg: &AiReplyConfig,
    user_text: &str,
    tools: Option<&[AiToolDef]>,
) -> Result<AiChatResult, ChatFailure> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(AI_CHAT_TIMEOUT_SECS))
        .build()
        .map_err(|e| ChatFailure {
            message: format!("gagal membuat HTTP client AI: {e}"),
            provider_responded: false,
        })?;
    let (url, body) = match cfg.provider_type.as_str() {
        "openai_compatible" => build_openai_chat_request(
            cfg.base_url.as_deref().unwrap_or_default(),
            &cfg.model,
            cfg.system_prompt.as_deref(),
            user_text,
            cfg.max_tokens,
            cfg.temperature,
            tools,
        ),
        "anthropic" => build_anthropic_chat_request(
            &cfg.model,
            cfg.system_prompt.as_deref(),
            user_text,
            cfg.max_tokens,
            cfg.temperature,
            tools,
        ),
        "gemini" => {
            let (url, body) = build_gemini_chat_request(
                &cfg.model,
                cfg.system_prompt.as_deref(),
                user_text,
                cfg.max_tokens,
                cfg.temperature,
                tools,
            );
            let key = cfg.api_key.clone().unwrap_or_default();
            (format!("{url}?key={key}"), body)
        }
        other => {
            return Err(ChatFailure {
                message: format!("provider_type tidak dikenal: '{other}'"),
                provider_responded: false,
            })
        }
    };
    let mut request = client.post(&url).json(&body);
    match cfg.provider_type.as_str() {
        "openai_compatible" => {
            request = request.bearer_auth(cfg.api_key.clone().unwrap_or_default());
        }
        "anthropic" => {
            request = request
                .header("x-api-key", cfg.api_key.clone().unwrap_or_default())
                .header("anthropic-version", "2023-06-01");
        }
        _ => {}
    }
    let resp = request.send().await.map_err(|e| ChatFailure {
        message: format!("panggilan AI gagal: {e}"),
        provider_responded: false,
    })?;
    let status = resp.status();
    let json: serde_json::Value = resp.json().await.map_err(|e| ChatFailure {
        message: format!("respons AI tidak valid: {e}"),
        provider_responded: true,
    })?;
    if !status.is_success() {
        return Err(ChatFailure {
            message: format!(
                "provider AI error {}: {}",
                status,
                json.get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(|m| m.as_str())
                    .unwrap_or("unknown error")
            ),
            provider_responded: true,
        });
    }
    Ok(match cfg.provider_type.as_str() {
        "openai_compatible" => parse_openai_chat_response_full(&json),
        "anthropic" => parse_anthropic_chat_response_full(&json),
        _ => parse_gemini_chat_response_full(&json),
    })
}

/// Panggilan chat dengan tools opsional. Bila provider membalas error
/// pada request ber-tools, ulangi SEKALI tanpa tools (sebagian provider/
/// model tidak mendukung tools). Hasil kosong (tanpa teks & tool call)
/// dikembalikan apa adanya; pemanggil yang memutuskan.
pub async fn chat_reply_with_tools(
    cfg: &AiReplyConfig,
    user_text: &str,
    tools: Option<&[AiToolDef]>,
) -> AppResult<AiChatResult> {
    match call_provider(cfg, user_text, tools).await {
        Ok(result) => Ok(result),
        Err(failure) if tools.is_some() && failure.provider_responded => {
            tracing::warn!(
                "provider AI menolak request ber-tools ({}); mengulang tanpa tools",
                failure.message
            );
            call_provider(cfg, user_text, None)
                .await
                .map_err(|f| AppError::Internal(f.message))
        }
        Err(failure) => Err(AppError::Internal(failure.message)),
    }
}

pub async fn chat_reply(cfg: &AiReplyConfig, user_text: &str) -> AppResult<String> {
    let result = chat_reply_with_tools(cfg, user_text, None).await?;
    result
        .text
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::Internal("provider AI mengembalikan jawaban kosong".to_string()))
}

// ---------------------------------------------------------------------------
// Konteks Knowledge Base (v1.8)
// ---------------------------------------------------------------------------

/// Susun system prompt dengan konteks KB: system prompt bot + instruksi
/// konteks + chunk terpilih berlabel sumber (KB / file).
pub fn compose_kb_system_prompt(
    base_system_prompt: Option<&str>,
    chunks: &[RetrievedChunk],
) -> String {
    let mut out = String::new();
    if let Some(base) = base_system_prompt.filter(|s| !s.trim().is_empty()) {
        out.push_str(base.trim());
        out.push_str("\n\n");
    }
    out.push_str(
        "Konteks dokumen berikut berasal dari basis pengetahuan bot ini. \
         Jawab pertanyaan pengguna berdasarkan konteks ini. Bila mengutip \
         informasi dari konteks, sebutkan sumbernya (nama basis pengetahuan / \
         nama file). Bila konteks tidak memuat jawaban, katakan bahwa kamu \
         tidak tahu dan tawarkan bantuan admin.\n\nKonteks:\n",
    );
    for (i, chunk) in chunks.iter().enumerate() {
        out.push_str(&format!(
            "[{}] (Sumber: {} / {})\n{}\n\n",
            i + 1,
            chunk.kb_name,
            chunk.filename,
            chunk.text
        ));
    }
    out.trim_end().to_string()
}

// ---------------------------------------------------------------------------
// Eksekusi AI Actions (v1.8) — allowlist, satu putaran, tercatat di log
// ---------------------------------------------------------------------------

const MAX_TAG_NAME_CHARS: usize = 50;
const MAX_LEAD_NAME_CHARS: usize = 100;
const MAX_LEAD_CONTACT_CHARS: usize = 200;
const MAX_NOTE_CHARS: usize = 1000;
const MAX_NOTIFY_MESSAGE_CHARS: usize = 1000;

/// Ambil argumen string yang tervalidasi: harus string JSON, di-trim,
/// tidak kosong (bila wajib), dan tidak melebihi panjang maks.
fn arg_string(
    args: &serde_json::Value,
    key: &str,
    max_chars: usize,
    required: bool,
) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(serde_json::Value::Null) => {
            if required {
                Err(format!("argumen '{key}' wajib diisi"))
            } else {
                Ok(None)
            }
        }
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                if required {
                    Err(format!("argumen '{key}' tidak boleh kosong"))
                } else {
                    Ok(None)
                }
            } else if trimmed.chars().count() > max_chars {
                Err(format!(
                    "argumen '{key}' melebihi batas {max_chars} karakter"
                ))
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        Some(_) => Err(format!("argumen '{key}' harus berupa string")),
    }
}

async fn lookup_bot_user_id(
    state: &AppState,
    bot_id: &str,
    telegram_user_id: i64,
) -> Option<String> {
    sqlx::query_as::<_, (String,)>(
        "SELECT id FROM bot_users WHERE bot_id = ? AND telegram_user_id = ?",
    )
    .bind(bot_id)
    .bind(telegram_user_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()
    .map(|(id,)| id)
}

/// Eksekusi satu tool call. `Ok((konfirmasi, details))` bila berhasil,
/// `Err(alasan)` bila aksi tidak dikenal / argumen invalid / DB gagal.
async fn execute_one_ai_action(
    state: &AppState,
    bot_id: &str,
    telegram_user_id: i64,
    call: &AiToolCall,
) -> Result<(String, serde_json::Value), String> {
    if !call.arguments.is_object() {
        return Err("argumen tool call harus berupa objek JSON".to_string());
    }
    let args = &call.arguments;
    match call.name.as_str() {
        "tag_user" => {
            let tag_name = arg_string(args, "tag_name", MAX_TAG_NAME_CHARS, true)?
                .ok_or_else(|| "argumen 'tag_name' wajib diisi".to_string())?;
            let bot_user_id = lookup_bot_user_id(state, bot_id, telegram_user_id)
                .await
                .ok_or_else(|| "pengguna pengirim tidak ditemukan".to_string())?;
            // Pakai tag yang ada (case-insensitive) atau buat baru.
            let existing: Option<(String,)> = sqlx::query_as(
                "SELECT id FROM user_tags WHERE name = ? COLLATE NOCASE LIMIT 1",
            )
            .bind(&tag_name)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| format!("gagal mencari tag: {e}"))?;
            let tag_id = match existing {
                Some((id,)) => id,
                None => {
                    let id = new_id();
                    sqlx::query(
                        "INSERT INTO user_tags (id, name, color, created_at) VALUES (?, ?, '#526FE5', ?)",
                    )
                    .bind(&id)
                    .bind(&tag_name)
                    .bind(now_rfc3339())
                    .execute(&state.pool)
                    .await
                    .map_err(|e| format!("gagal membuat tag: {e}"))?;
                    id
                }
            };
            sqlx::query(
                "INSERT OR IGNORE INTO user_tag_assignments (user_id, tag_id, assigned_at) VALUES (?, ?, ?)",
            )
            .bind(&bot_user_id)
            .bind(&tag_id)
            .bind(now_rfc3339())
            .execute(&state.pool)
            .await
            .map_err(|e| format!("gagal memasang tag: {e}"))?;
            Ok((
                "Sudah saya tandai untuk tindak lanjut.".to_string(),
                serde_json::json!({"tag_name": tag_name, "tag_id": tag_id}),
            ))
        }
        "save_lead" => {
            let note = arg_string(args, "note", MAX_NOTE_CHARS, true)?
                .ok_or_else(|| "argumen 'note' wajib diisi".to_string())?;
            let name = arg_string(args, "name", MAX_LEAD_NAME_CHARS, false)?;
            let contact = arg_string(args, "contact", MAX_LEAD_CONTACT_CHARS, false)?;
            let lead_id = new_id();
            sqlx::query(
                "INSERT INTO leads (id, bot_id, telegram_user_id, name, contact, note, status, created_at) \
                 VALUES (?, ?, ?, ?, ?, ?, 'baru', ?)",
            )
            .bind(&lead_id)
            .bind(bot_id)
            .bind(telegram_user_id)
            .bind(name.as_deref())
            .bind(contact.as_deref())
            .bind(&note)
            .bind(now_rfc3339())
            .execute(&state.pool)
            .await
            .map_err(|e| format!("gagal menyimpan lead: {e}"))?;
            Ok((
                "Terima kasih, data Anda sudah saya catat dan akan diteruskan ke admin."
                    .to_string(),
                serde_json::json!({"lead_id": lead_id}),
            ))
        }
        "notify_admin" => {
            let message = arg_string(args, "message", MAX_NOTIFY_MESSAGE_CHARS, true)?
                .ok_or_else(|| "argumen 'message' wajib diisi".to_string())?;
            create_notification(
                state,
                "ai_action",
                "Notifikasi dari AI",
                &message,
                serde_json::json!({"bot_id": bot_id, "telegram_user_id": telegram_user_id}),
            )
            .await;
            Ok((
                "Baik, pesan Anda sudah saya teruskan ke admin.".to_string(),
                serde_json::json!({"message": message}),
            ))
        }
        "save_note" => {
            let note = arg_string(args, "note", MAX_NOTE_CHARS, true)?
                .ok_or_else(|| "argumen 'note' wajib diisi".to_string())?;
            let bot_user_id = lookup_bot_user_id(state, bot_id, telegram_user_id)
                .await
                .ok_or_else(|| "pengguna pengirim tidak ditemukan".to_string())?;
            let note_id = new_id();
            sqlx::query(
                "INSERT INTO user_notes (id, user_id, note, created_at) VALUES (?, ?, ?, ?)",
            )
            .bind(&note_id)
            .bind(&bot_user_id)
            .bind(&note)
            .bind(now_rfc3339())
            .execute(&state.pool)
            .await
            .map_err(|e| format!("gagal menyimpan catatan: {e}"))?;
            Ok((
                "Baik, sudah saya catat.".to_string(),
                serde_json::json!({"note_id": note_id}),
            ))
        }
        other => Err(format!("aksi tidak dikenal: '{other}'")),
    }
}

/// Eksekusi semua tool call yang valid (allowlist). Aksi tidak dikenal /
/// argumen invalid diabaikan + dicatat di activity log. Mengembalikan
/// fragmen konfirmasi (Bahasa Indonesia) untuk aksi yang berhasil.
pub async fn execute_ai_tool_calls(
    state: &AppState,
    bot_id: &str,
    telegram_user_id: i64,
    calls: &[AiToolCall],
) -> Vec<String> {
    let mut confirmations: Vec<String> = Vec::new();
    for call in calls {
        match execute_one_ai_action(state, bot_id, telegram_user_id, call).await {
            Ok((confirmation, details)) => {
                log_activity(
                    state,
                    Some(bot_id),
                    &format!("ai_action_{}", call.name),
                    Some("bot_user"),
                    Some(&telegram_user_id.to_string()),
                    details,
                    "info",
                )
                .await;
                confirmations.push(confirmation);
            }
            Err(reason) => {
                log_activity(
                    state,
                    Some(bot_id),
                    "ai_action_ignored",
                    Some("bot_user"),
                    Some(&telegram_user_id.to_string()),
                    serde_json::json!({"tool": call.name, "reason": reason}),
                    "warning",
                )
                .await;
            }
        }
    }
    confirmations
}

/// Gerbang AI Actions: bila `ai_actions_enabled` mati, tidak ada aksi
/// yang dieksekusi (tool call apa pun dicatat sebagai diabaikan).
pub async fn maybe_execute_ai_actions(
    state: &AppState,
    bot_id: &str,
    telegram_user_id: i64,
    actions_enabled: bool,
    calls: &[AiToolCall],
) -> Vec<String> {
    if !actions_enabled {
        if !calls.is_empty() {
            log_activity(
                state,
                Some(bot_id),
                "ai_action_ignored",
                Some("bot_user"),
                Some(&telegram_user_id.to_string()),
                serde_json::json!({
                    "reason": "ai_actions_enabled=0",
                    "tools": calls.iter().map(|c| c.name.clone()).collect::<Vec<_>>(),
                }),
                "warning",
            )
            .await;
        }
        return Vec::new();
    }
    execute_ai_tool_calls(state, bot_id, telegram_user_id, calls).await
}

// ---------------------------------------------------------------------------
// Alur lengkap dari update_processor
// ---------------------------------------------------------------------------

/// Apakah automation (command kustom / keyword workflow) sudah menangani
/// pesan ini? Dipakai agar AI hanya menjawab bila tidak ada yang cocok.
/// Ini pendekatan best-effort berbasis DB (command aktif + keyword workflow
/// aktif); `run_workflows` sendiri tidak mengembalikan status cocok.
pub async fn automation_handled(state: &AppState, bot_id: &str, text: &str) -> bool {
    if text.starts_with('/') {
        let first = text.split_whitespace().next().unwrap_or("");
        let name = first.trim_start_matches('/').split('@').next().unwrap_or("");
        if !name.is_empty() {
            let hit: Option<(String,)> = sqlx::query_as(
                "SELECT id FROM bot_commands WHERE bot_id = ? AND name = ? AND is_enabled = 1",
            )
            .bind(bot_id)
            .bind(name)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();
            if hit.is_some() {
                return true;
            }
        }
    }
    // Keyword workflow aktif: cocokkan substring (case-insensitive).
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT trigger_config FROM automation_workflows \
         WHERE bot_id = ? AND trigger_type = 'keyword' AND is_enabled = 1",
    )
    .bind(bot_id)
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();
    let lower = text.to_lowercase();
    for (cfg, ) in rows {
        if let Ok(v) = cfg.parse::<serde_json::Value>() {
            if let Some(kws) = v.get("keywords").and_then(|k| k.as_array()) {
                for kw in kws {
                    if let Some(k) = kw.as_str() {
                        if !k.is_empty() && lower.contains(&k.to_lowercase()) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// Coba balas pesan masuk dengan AI. Mengembalikan `true` bila AI membalas.
/// Dipanggil update_processor setelah command/automation. Semua kegagalan
/// provider dicatat ke activity log saja — TIDAK ada pesan error ke user.
pub async fn maybe_ai_reply(
    state: &AppState,
    bot_id: &str,
    chat_id: i64,
    chat_type: &str,
    user_id: Option<i64>,
    telegram_message_id: i64,
    text: &str,
) -> bool {
    let Some(user_id) = user_id else { return false };
    if text.trim().is_empty() {
        return false;
    }
    let cfg = match sqlx::query_as::<_, BotConfiguration>(
        "SELECT * FROM bot_configurations WHERE bot_id = ?",
    )
    .bind(bot_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()
    {
        Some(c) => c,
        None => return false,
    };
    if cfg.ai_enabled != 1 {
        return false;
    }
    let Some(provider_id) = cfg.ai_provider_id.clone() else {
        return false;
    };
    // Anti-loop: AI sudah membalas pesan ini (update di-deliver ulang / edit).
    let already_replied: Option<(String,)> = sqlx::query_as(
        "SELECT id FROM messages WHERE bot_id = ? AND chat_id = ? \
         AND direction = 'outbound' AND reply_to_message_id = ? LIMIT 1",
    )
    .bind(bot_id)
    .bind(chat_id)
    .bind(telegram_message_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten();
    let usage = ai_usage_count(&state.pool, bot_id, user_id).await;
    let guard = AiGuardInput {
        chat_type: chat_type.to_string(),
        allow_groups: cfg.ai_allow_groups == 1,
        from_is_bot: false, // pengirim bot sudah disaring update_processor
        usage_count_this_hour: usage,
        already_replied_to_this_message: already_replied.is_some(),
    };
    if let Err(reason) = should_ai_reply(&guard) {
        tracing::debug!("AI Smart Reply ditolak untuk bot {bot_id}: {reason:?}");
        return false;
    }
    // Rate limit: cek + increment atomik.
    match try_consume_ai_reply(&state.pool, bot_id, user_id).await {
        Ok(true) => {}
        Ok(false) => {
            log_activity(
                state,
                Some(bot_id),
                "ai_reply_rate_limited",
                Some("bot_user"),
                Some(&user_id.to_string()),
                serde_json::json!({"chat_id": chat_id}),
                "warning",
            )
            .await;
            return false;
        }
        Err(e) => {
            tracing::warn!("AI rate limit gagal dicek: {e}");
            return false;
        }
    }
    // Muat provider + dekripsi key.
    let provider = match sqlx::query_as::<_, crate::models::AiProvider>(
        "SELECT * FROM ai_providers WHERE id = ? AND enabled = 1",
    )
    .bind(&provider_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()
    {
        Some(p) => p,
        None => return false,
    };
    let api_key = match &provider.api_key_encrypted {
        Some(enc) => match state.crypto.decrypt(enc) {
            Ok(k) => Some(k),
            Err(e) => {
                log_activity(
                    state,
                    Some(bot_id),
                    "ai_reply",
                    Some("ai_provider"),
                    Some(&provider.id),
                    serde_json::json!({"error": format!("gagal mendekripsi api_key: {e}")}),
                    "error",
                )
                .await;
                return false;
            }
        },
        None => None,
    };
    // v1.8: konteks Knowledge Base — hanya bila kb_enabled dan ada chunk
    // relevan dari KB enabled milik bot ini.
    let mut system_prompt = cfg.ai_system_prompt.clone();
    let mut kb_chunk_count = 0usize;
    if cfg.kb_enabled == 1 {
        let chunks = search_knowledge(&state.pool, bot_id, text, AI_CONTEXT_CHUNKS)
            .await
            .unwrap_or_default();
        if !chunks.is_empty() {
            kb_chunk_count = chunks.len();
            system_prompt = Some(compose_kb_system_prompt(
                cfg.ai_system_prompt.as_deref(),
                &chunks,
            ));
        }
    }
    // v1.8: AI Actions — definisi tool hanya dikirim bila diizinkan.
    let tools = if cfg.ai_actions_enabled == 1 {
        Some(ai_tool_definitions())
    } else {
        None
    };
    let reply_cfg = AiReplyConfig {
        provider_type: provider.provider_type.clone(),
        base_url: provider.base_url.clone(),
        model: provider.model.clone(),
        api_key,
        system_prompt,
        max_tokens: cfg.ai_max_tokens,
        temperature: cfg.ai_temperature,
    };
    let outcome = match chat_reply_with_tools(&reply_cfg, text, tools.as_deref()).await {
        Ok(o) => o,
        Err(e) => {
            log_activity(
                state,
                Some(bot_id),
                "ai_reply",
                Some("ai_provider"),
                Some(&provider.id),
                serde_json::json!({"error": e.to_string(), "chat_id": chat_id}),
                "error",
            )
            .await;
            return false;
        }
    };
    // Eksekusi tool call valid (satu putaran; tanpa loop tool-result).
    let confirmations = maybe_execute_ai_actions(
        state,
        bot_id,
        user_id,
        cfg.ai_actions_enabled == 1,
        &outcome.tool_calls,
    )
    .await;
    let answer = match outcome.text.filter(|s| !s.trim().is_empty()) {
        Some(t) => t,
        // Model hanya tool call tanpa teks: konfirmasi singkat hasil aksi.
        None if !confirmations.is_empty() => confirmations.join(" "),
        None => {
            log_activity(
                state,
                Some(bot_id),
                "ai_reply",
                Some("ai_provider"),
                Some(&provider.id),
                serde_json::json!({
                    "error": "provider AI mengembalikan jawaban kosong",
                    "chat_id": chat_id,
                }),
                "error",
            )
            .await;
            return false;
        }
    };
    // Kirim jawaban via Telegram.
    let token = match crate::bot::get_bot_token(state, bot_id).await {
        Ok(t) => t,
        Err(_) => return false,
    };
    let sent = state
        .telegram
        .send_message(
            &token,
            &crate::bot::telegram::SendMessageParams {
                chat_id,
                text: answer.clone(),
                reply_to_message_id: Some(telegram_message_id),
                ..Default::default()
            },
        )
        .await;
    match sent {
        Ok(tg) => {
            let now = now_rfc3339();
            let _ = sqlx::query(
                "INSERT INTO messages (id, bot_id, chat_id, telegram_message_id, direction, \
                 message_type, content, status, from_user_id, reply_to_message_id, is_read, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, 'outbound', 'text', ?, 'sent', ?, ?, 1, ?, ?)",
            )
            .bind(crate::models::new_id())
            .bind(bot_id)
            .bind(chat_id)
            .bind(tg.message_id)
            .bind(&answer)
            .bind(user_id)
            .bind(telegram_message_id)
            .bind(&now)
            .bind(&now)
            .execute(&state.pool)
            .await;
            log_activity(
                state,
                Some(bot_id),
                "ai_reply",
                Some("ai_provider"),
                Some(&provider.id),
                serde_json::json!({
                    "chat_id": chat_id, "user_id": user_id,
                    "provider": provider.provider_type, "model": provider.model,
                    "kb_chunks": kb_chunk_count,
                    "ai_actions_executed": confirmations.len(),
                }),
                "info",
            )
            .await;
            true
        }
        Err(e) => {
            log_activity(
                state,
                Some(bot_id),
                "ai_reply",
                Some("ai_provider"),
                Some(&provider.id),
                serde_json::json!({"error": format!("gagal mengirim jawaban AI: {e}")}),
                "error",
            )
            .await;
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_request_builds_url_body_headers_shape() {
        let (url, body) = build_openai_chat_request(
            "https://api.example.com/v1/",
            "gpt-test",
            Some("Kamu asisten."),
            "halo",
            500,
            0.7,
            None,
        );
        assert_eq!(url, "https://api.example.com/v1/chat/completions");
        assert_eq!(body["model"], "gpt-test");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"], "halo");
        assert_eq!(body["max_tokens"], 500);
        assert_eq!(body["temperature"], 0.7);
        // Tanpa system prompt: hanya 1 message.
        let (_, body) = build_openai_chat_request(
            "https://api.example.com/v1",
            "m",
            None,
            "hai",
            100,
            0.5,
            None,
        );
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn anthropic_request_builds_url_and_body() {
        let (url, body) =
            build_anthropic_chat_request("claude-test", Some("Sistem."), "halo", 300, 0.2, None);
        assert_eq!(url, "https://api.anthropic.com/v1/messages");
        assert_eq!(body["system"], "Sistem.");
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["max_tokens"], 300);
    }

    #[test]
    fn gemini_request_builds_url_and_body() {
        let (url, body) =
            build_gemini_chat_request("gemini-test", Some("Sistem."), "halo", 200, 0.9, None);
        assert!(url.contains("gemini-test:generateContent"));
        let text = body["contents"][0]["parts"][0]["text"].as_str().unwrap();
        assert!(text.contains("Sistem."));
        assert!(text.contains("halo"));
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 200);
    }

    #[test]
    fn parse_responses_from_sample_json() {
        let openai: serde_json::Value = serde_json::from_str(
            r#"{"choices":[{"message":{"role":"assistant","content":"Halo juga!"}}]}"#,
        )
        .unwrap();
        assert_eq!(
            parse_openai_chat_response(&openai).as_deref(),
            Some("Halo juga!")
        );
        let anthropic: serde_json::Value = serde_json::from_str(
            r#"{"content":[{"type":"text","text":"Hai "},{"type":"text","text":"Astr"}]}"#,
        )
        .unwrap();
        assert_eq!(
            parse_anthropic_chat_response(&anthropic).as_deref(),
            Some("Hai Astr")
        );
        let gemini: serde_json::Value = serde_json::from_str(
            r#"{"candidates":[{"content":{"parts":[{"text":"Selamat datang"}]}}]}"#,
        )
        .unwrap();
        assert_eq!(
            parse_gemini_chat_response(&gemini).as_deref(),
            Some("Selamat datang")
        );
        // Respons kosong / malformed => None, bukan panic.
        assert!(parse_openai_chat_response(&serde_json::json!({})).is_none());
        assert!(parse_gemini_chat_response(&serde_json::json!({"candidates": []})).is_none());
    }

    #[test]
    fn test_url_building_per_provider() {
        assert_eq!(
            build_test_url("openai_compatible", Some("https://x.example/v1")).unwrap(),
            "https://x.example/v1/models"
        );
        assert!(build_test_url("openai_compatible", None).is_err());
        assert_eq!(
            build_test_url("anthropic", None).unwrap(),
            "https://api.anthropic.com/v1/models"
        );
        assert!(build_test_url("gemini", None)
            .unwrap()
            .contains("generativelanguage.googleapis.com"));
        assert!(build_test_url("unknown", None).is_err());
    }

    #[test]
    fn count_models_parses_sample_lists() {
        let openai: serde_json::Value =
            serde_json::from_str(r#"{"data":[{"id":"a"},{"id":"b"}]}"#).unwrap();
        assert_eq!(count_models("openai_compatible", &openai), Some(2));
        let gemini: serde_json::Value =
            serde_json::from_str(r#"{"models":[{"name":"m1"}]}"#).unwrap();
        assert_eq!(count_models("gemini", &gemini), Some(1));
        assert_eq!(count_models("gemini", &openai), None);
    }

    #[test]
    fn guardrail_allows_private_chat_under_limit() {
        let input = AiGuardInput {
            chat_type: "private".to_string(),
            ..Default::default()
        };
        assert!(should_ai_reply(&input).is_ok());
    }

    #[test]
    fn guardrail_rejects_group_when_not_allowed() {
        let input = AiGuardInput {
            chat_type: "group".to_string(),
            allow_groups: false,
            ..Default::default()
        };
        assert_eq!(
            should_ai_reply(&input),
            Err(AiBlockReason::GroupNotAllowed)
        );
        let mut ok = input.clone();
        ok.allow_groups = true;
        assert!(should_ai_reply(&ok).is_ok());
        // Supergroup sama aturannya dengan group.
        let mut sg = input.clone();
        sg.chat_type = "supergroup".to_string();
        sg.allow_groups = true;
        assert!(should_ai_reply(&sg).is_ok());
    }

    #[test]
    fn guardrail_rejects_bot_sender() {
        let input = AiGuardInput {
            chat_type: "private".to_string(),
            from_is_bot: true,
            ..Default::default()
        };
        assert_eq!(should_ai_reply(&input), Err(AiBlockReason::FromBot));
    }

    #[test]
    fn guardrail_rate_limit_10_per_hour() {
        let mut input = AiGuardInput {
            chat_type: "private".to_string(),
            usage_count_this_hour: 9,
            ..Default::default()
        };
        assert!(should_ai_reply(&input).is_ok());
        input.usage_count_this_hour = 10;
        assert_eq!(should_ai_reply(&input), Err(AiBlockReason::RateLimited));
        input.usage_count_this_hour = 25;
        assert_eq!(should_ai_reply(&input), Err(AiBlockReason::RateLimited));
    }

    #[test]
    fn guardrail_anti_loop_blocks_already_replied_message() {
        let input = AiGuardInput {
            chat_type: "private".to_string(),
            already_replied_to_this_message: true,
            ..Default::default()
        };
        assert_eq!(
            should_ai_reply(&input),
            Err(AiBlockReason::AlreadyReplied)
        );
    }

    #[test]
    fn hour_bucket_format() {
        let dt = chrono::DateTime::parse_from_rfc3339("2026-11-25T10:05:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(hour_bucket(dt), "2026-11-25-10");
    }

    // -------------------------------------------------------------------
    // v1.8: tools, konteks KB, eksekusi aksi, fallback
    // -------------------------------------------------------------------

    #[test]
    fn tool_definitions_are_the_four_allowlisted_actions() {
        let defs = ai_tool_definitions();
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["tag_user", "save_lead", "notify_admin", "save_note"]);
        for def in &defs {
            assert_eq!(def.parameters["type"], "object");
        }
    }

    #[test]
    fn builders_include_tools_per_provider_shape() {
        let tools = ai_tool_definitions();

        let (_, body) = build_openai_chat_request(
            "https://api.example.com/v1",
            "m",
            None,
            "halo",
            100,
            0.5,
            Some(&tools),
        );
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["name"], "tag_user");
        assert_eq!(
            body["tools"][1]["function"]["parameters"]["required"][0],
            "note"
        );
        // Tanpa tools: kunci tools tidak ada.
        let (_, body) = build_openai_chat_request(
            "https://api.example.com/v1",
            "m",
            None,
            "halo",
            100,
            0.5,
            None,
        );
        assert!(body.get("tools").is_none());

        let (_, body) =
            build_anthropic_chat_request("m", None, "halo", 100, 0.5, Some(&tools));
        assert_eq!(body["tools"][2]["name"], "notify_admin");
        assert_eq!(body["tools"][2]["input_schema"]["type"], "object");

        let (_, body) = build_gemini_chat_request("m", None, "halo", 100, 0.5, Some(&tools));
        let decls = &body["tools"][0]["functionDeclarations"];
        assert_eq!(decls[3]["name"], "save_note");
        // additionalProperties dibuang untuk skema Gemini.
        assert!(decls[3]["parameters"].get("additionalProperties").is_none());
    }

    #[test]
    fn parse_tool_calls_from_three_provider_formats() {
        let openai: serde_json::Value = serde_json::from_str(
            r#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"save_lead","arguments":"{\"name\":\"Budi\",\"note\":\"minat\"}"}}]}}]}"#,
        )
        .unwrap();
        let parsed = parse_openai_chat_response_full(&openai);
        assert!(parsed.text.is_none());
        assert_eq!(parsed.tool_calls.len(), 1);
        assert_eq!(parsed.tool_calls[0].name, "save_lead");
        assert_eq!(parsed.tool_calls[0].arguments["name"], "Budi");

        let anthropic: serde_json::Value = serde_json::from_str(
            r#"{"content":[{"type":"text","text":"Baik."},{"type":"tool_use","id":"t1","name":"tag_user","input":{"tag_name":"vip"}}]}"#,
        )
        .unwrap();
        let parsed = parse_anthropic_chat_response_full(&anthropic);
        assert_eq!(parsed.text.as_deref(), Some("Baik."));
        assert_eq!(parsed.tool_calls[0].name, "tag_user");
        assert_eq!(parsed.tool_calls[0].arguments["tag_name"], "vip");

        let gemini: serde_json::Value = serde_json::from_str(
            r#"{"candidates":[{"content":{"parts":[{"functionCall":{"name":"notify_admin","args":{"message":"tolong cek"}}}]}}]}"#,
        )
        .unwrap();
        let parsed = parse_gemini_chat_response_full(&gemini);
        assert!(parsed.text.is_none());
        assert_eq!(parsed.tool_calls[0].name, "notify_admin");
        assert_eq!(parsed.tool_calls[0].arguments["message"], "tolong cek");

        // Argumen OpenAI yang bukan JSON valid -> Null (ditolak validasi).
        let broken: serde_json::Value = serde_json::from_str(
            r#"{"choices":[{"message":{"tool_calls":[{"function":{"name":"save_lead","arguments":"bukan json"}}]}}]}"#,
        )
        .unwrap();
        let parsed = parse_openai_chat_response_full(&broken);
        assert!(parsed.tool_calls[0].arguments.is_null());
    }

    #[test]
    fn kb_context_enters_provider_request_body() {
        let chunks = vec![RetrievedChunk {
            chunk_id: "c1".to_string(),
            kb_id: "kb-1".to_string(),
            kb_name: "FAQ Harga".to_string(),
            document_id: "d1".to_string(),
            filename: "harga.txt".to_string(),
            text: "Harga paket premium adalah 50000 per bulan.".to_string(),
            score: -1.5,
        }];
        let system = compose_kb_system_prompt(Some("Kamu asisten toko."), &chunks);
        assert!(system.starts_with("Kamu asisten toko."));
        assert!(system.contains("tidak tahu"));
        assert!(system.contains("bantuan admin"));
        let (_, body) = build_openai_chat_request(
            "https://api.example.com/v1",
            "m",
            Some(&system),
            "berapa harga premium?",
            500,
            0.7,
            None,
        );
        let sent_system = body["messages"][0]["content"].as_str().unwrap();
        assert!(sent_system.contains("Harga paket premium adalah 50000"));
        assert!(sent_system.contains("FAQ Harga / harga.txt"));
        assert_eq!(body["messages"][1]["content"], "berapa harga premium?");
    }

    /// Server LLM palsu lokal: handler mengembalikan (status, body JSON)
    /// berdasarkan request mentah; semua request direkam ke channel.
    fn mock_llm_server<F>(handler: F) -> (String, std::sync::mpsc::Receiver<String>)
    where
        F: Fn(&str) -> (u16, String) + Send + 'static,
    {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            head.push_str(&line);
                            if line == "\r\n" {
                                break;
                            }
                        }
                    }
                }
                let content_len = head
                    .lines()
                    .find_map(|l| {
                        l.strip_prefix("Content-Length:")
                            .or_else(|| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; content_len];
                if content_len > 0 {
                    let _ = reader.read_exact(&mut body);
                }
                let raw = format!("{head}{}", String::from_utf8_lossy(&body));
                let (status, canned) = handler(&raw);
                let _ = tx.send(raw);
                let reason = if status == 200 { "OK" } else { "Bad Request" };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    canned.len(),
                    canned
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        (format!("http://{addr}/v1"), rx)
    }

    fn mock_cfg(base_url: String) -> AiReplyConfig {
        AiReplyConfig {
            provider_type: "openai_compatible".to_string(),
            base_url: Some(base_url),
            model: "model-test".to_string(),
            api_key: Some("sk-test".to_string()),
            system_prompt: Some("Kamu asisten.".to_string()),
            max_tokens: 500,
            temperature: 0.7,
        }
    }

    #[tokio::test]
    async fn provider_rejecting_tools_falls_back_without_tools() {
        let (base, rx) = mock_llm_server(|req: &str| {
            if req.contains("\"tools\"") {
                (
                    400,
                    r#"{"error":{"message":"tools not supported"}}"#.to_string(),
                )
            } else {
                (
                    200,
                    r#"{"choices":[{"message":{"content":"Jawaban tanpa tools"}}]}"#.to_string(),
                )
            }
        });
        let cfg = mock_cfg(base);
        let tools = ai_tool_definitions();
        let result = chat_reply_with_tools(&cfg, "halo", Some(&tools))
            .await
            .unwrap();
        assert_eq!(result.text.as_deref(), Some("Jawaban tanpa tools"));
        assert!(result.tool_calls.is_empty());
        // Dua request: pertama ber-tools (400), kedua tanpa tools (200).
        let first = rx.recv().unwrap();
        assert!(first.contains("\"tools\""));
        let second = rx.recv().unwrap();
        assert!(!second.contains("\"tools\""));
    }

    async fn test_state() -> AppState {
        use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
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
        sqlx::query(
            "INSERT INTO bot_users (id, bot_id, telegram_user_id, first_name, created_at, updated_at) \
             VALUES ('user-1', 'bot-1', 777, 'Budi', ?, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        let telegram = crate::bot::telegram::TelegramClient::new().unwrap();
        AppState::new(pool, config, crypto, telegram)
    }

    #[tokio::test]
    async fn execute_all_four_actions_against_db() {
        let state = test_state().await;
        let calls = vec![
            AiToolCall {
                name: "tag_user".to_string(),
                arguments: serde_json::json!({"tag_name": "minat-premium"}),
            },
            AiToolCall {
                name: "save_lead".to_string(),
                arguments: serde_json::json!({"name": "Budi", "contact": "0812", "note": "minat premium"}),
            },
            AiToolCall {
                name: "notify_admin".to_string(),
                arguments: serde_json::json!({"message": "Budi minta dihubungi"}),
            },
            AiToolCall {
                name: "save_note".to_string(),
                arguments: serde_json::json!({"note": "Suka promo"}),
            },
        ];
        let confirmations = execute_ai_tool_calls(&state, "bot-1", 777, &calls).await;
        assert_eq!(confirmations.len(), 4);

        // Tag dibuat + terpasang ke user pengirim.
        let tag_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_tag_assignments a JOIN user_tags t ON t.id = a.tag_id \
             WHERE a.user_id = 'user-1' AND t.name = 'minat-premium'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(tag_count, 1);
        // Lead tersimpan dengan status baru.
        let (lead_name, lead_status): (String, String) =
            sqlx::query_as("SELECT name, status FROM leads WHERE bot_id = 'bot-1'")
                .fetch_one(&state.pool)
                .await
                .unwrap();
        assert_eq!(lead_name, "Budi");
        assert_eq!(lead_status, "baru");
        // Notifikasi admin dibuat.
        let notif: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM notifications WHERE type = 'ai_action'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(notif, 1);
        // Catatan user tersimpan.
        let note_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM user_notes WHERE user_id = 'user-1'")
                .fetch_one(&state.pool)
                .await
                .unwrap();
        assert_eq!(note_count, 1);
        // Keempat eksekusi tercatat di activity log.
        for action in [
            "ai_action_tag_user",
            "ai_action_save_lead",
            "ai_action_notify_admin",
            "ai_action_save_note",
        ] {
            let count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM activity_logs WHERE action = ?")
                    .bind(action)
                    .fetch_one(&state.pool)
                    .await
                    .unwrap();
            assert_eq!(count, 1, "activity log untuk {action}");
        }
    }

    #[tokio::test]
    async fn unknown_and_invalid_actions_are_ignored_and_logged() {
        let state = test_state().await;
        let calls = vec![
            AiToolCall {
                name: "hapus_semua".to_string(),
                arguments: serde_json::json!({}),
            },
            AiToolCall {
                name: "save_lead".to_string(),
                arguments: serde_json::json!({"note": 123}),
            },
            AiToolCall {
                name: "tag_user".to_string(),
                arguments: serde_json::Value::Null,
            },
            AiToolCall {
                name: "save_note".to_string(),
                arguments: serde_json::json!({"note": "x".repeat(2000)}),
            },
        ];
        let confirmations = execute_ai_tool_calls(&state, "bot-1", 777, &calls).await;
        assert!(confirmations.is_empty());
        let ignored: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM activity_logs WHERE action = 'ai_action_ignored'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(ignored, 4);
        let leads: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM leads")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(leads, 0);
    }

    #[tokio::test]
    async fn actions_not_executed_when_disabled() {
        let state = test_state().await;
        let calls = vec![AiToolCall {
            name: "save_lead".to_string(),
            arguments: serde_json::json!({"note": "minat"}),
        }];
        let confirmations =
            maybe_execute_ai_actions(&state, "bot-1", 777, false, &calls).await;
        assert!(confirmations.is_empty());
        let leads: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM leads")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(leads, 0);
        let ignored: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM activity_logs WHERE action = 'ai_action_ignored'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(ignored, 1);
    }

    /// State e2e maybe_ai_reply: Telegram palsu + LLM palsu + KB terisi.
    async fn e2e_state(
        actions_enabled: bool,
    ) -> (
        AppState,
        std::sync::mpsc::Receiver<String>,
        std::sync::mpsc::Receiver<String>,
    ) {
        use crate::bot::telegram::test_support::fake_telegram_server_with_handler;
        use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

        let (tg_base, tg_rx) = fake_telegram_server_with_handler(|req: &str| {
            if req.contains("/sendMessage") {
                r#"{"ok":true,"result":{"message_id":99,"chat":{"id":777,"type":"private"},"date":1793412000,"text":"terkirim"}}"#.to_string()
            } else {
                r#"{"ok":true,"result":true}"#.to_string()
            }
        });
        let (llm_base, llm_rx) = mock_llm_server(|_req: &str| {
            (
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"save_lead","arguments":"{\"name\":\"Budi\",\"contact\":\"0812\",\"note\":\"minat premium\"}"}}]}}]}"#.to_string(),
            )
        });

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
        let token_enc = crypto.encrypt("123456:FAKE-TOKEN").unwrap();
        sqlx::query(
            "INSERT INTO bots (id, name, token_encrypted, token_masked, status, created_at, updated_at) \
             VALUES ('bot-1', 'Bot Test', ?, '****', 'connected', ?, ?)",
        )
        .bind(&token_enc)
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO bot_users (id, bot_id, telegram_user_id, first_name, created_at, updated_at) \
             VALUES ('user-1', 'bot-1', 777, 'Budi', ?, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        let key_enc = crypto.encrypt("sk-test").unwrap();
        sqlx::query(
            "INSERT INTO ai_providers (id, name, provider_type, base_url, model, api_key_encrypted, enabled, created_at) \
             VALUES ('prov-1', 'Mock', 'openai_compatible', ?, 'model-test', ?, 1, ?)",
        )
        .bind(&llm_base)
        .bind(&key_enc)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO bot_configurations (id, bot_id, polling_enabled, ai_provider_id, ai_enabled, \
             ai_system_prompt, kb_enabled, ai_actions_enabled, created_at, updated_at) \
             VALUES ('cfg-1', 'bot-1', 0, 'prov-1', 1, 'Kamu asisten toko.', 1, ?, ?, ?)",
        )
        .bind(if actions_enabled { 1 } else { 0 })
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO knowledge_bases (id, bot_id, name, enabled, created_at, updated_at) \
             VALUES ('kb-1', 'bot-1', 'FAQ Harga', 1, ?, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        crate::services::knowledge::ingest_document(
            &pool,
            "kb-1",
            "harga.txt",
            "txt",
            "Harga paket premium adalah 50000 per bulan.".as_bytes(),
        )
        .await
        .unwrap();
        let telegram = crate::bot::telegram::TelegramClient::with_base_url(tg_base).unwrap();
        (AppState::new(pool, config, crypto, telegram), tg_rx, llm_rx)
    }

    #[tokio::test]
    async fn maybe_ai_reply_uses_kb_context_and_executes_lead_action() {
        let (state, tg_rx, llm_rx) = e2e_state(true).await;
        let replied = maybe_ai_reply(
            &state,
            "bot-1",
            777,
            "private",
            Some(777),
            42,
            "Saya mau daftar premium, nama Budi kontak 0812",
        )
        .await;
        assert!(replied);
        // Request ke LLM memuat konteks KB + definisi tools.
        let llm_req = llm_rx.recv().unwrap();
        assert!(llm_req.contains("Harga paket premium adalah 50000"), "konteks KB harus masuk body request");
        assert!(llm_req.contains("\"tools\""));
        // Model hanya tool call -> user menerima konfirmasi Bahasa Indonesia.
        let tg_req = tg_rx.recv().unwrap();
        assert!(tg_req.contains("/sendMessage"));
        assert!(tg_req.contains("sudah saya catat"));
        // Lead benar-benar tersimpan.
        let leads: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM leads WHERE bot_id = 'bot-1'")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(leads, 1);
    }

    #[tokio::test]
    async fn maybe_ai_reply_does_not_execute_actions_when_disabled() {
        let (state, tg_rx, llm_rx) = e2e_state(false).await;
        let replied = maybe_ai_reply(
            &state,
            "bot-1",
            777,
            "private",
            Some(777),
            42,
            "Saya mau daftar premium, nama Budi kontak 0812",
        )
        .await;
        // Tools tidak dikirim; mock tetap membalas tool call tanpa teks,
        // tetapi aksi tidak dieksekusi dan tidak ada balasan ke user.
        assert!(!replied);
        let llm_req = llm_rx.recv().unwrap();
        assert!(!llm_req.contains("\"tools\""));
        assert!(tg_rx.try_recv().is_err());
        let leads: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM leads")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(leads, 0);
    }
}
