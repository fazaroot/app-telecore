//! Custom command per bot: CRUD + uji kirim.

use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::json;

use crate::automation::render_template;
use crate::bot::get_bot_token;
use crate::bot::keyboard::{normalize_keyboard, normalize_optional_keyboard, parse_stored_keyboard};
use crate::bot::telegram::SendMessageParams;
use crate::error::{AppError, AppResult, Envelope};
use crate::models::{new_id, now_rfc3339, BotCommand, Paginated, Pagination};
use crate::state::AppState;

/// Deserializer double-option: membedakan field absen (default `None`
/// luar) dari field eksplisit `null` (`Some(None)`) dan objek
/// (`Some(Some(v))`). Dipakai update command untuk keyboard: absen =
/// tidak berubah, null = hapus keyboard, objek = ganti keyboard.
fn double_option_value<'de, D>(
    deserializer: D,
) -> Result<Option<Option<serde_json::Value>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<serde_json::Value>::deserialize(deserializer)?))
}

#[derive(Debug, Deserialize)]
pub struct CreateCommandRequest {
    pub bot_id: String,
    pub name: String,
    pub description: Option<String>,
    pub response_template: Option<String>,
    pub aliases: Option<Vec<String>>,
    pub permissions: Option<Vec<String>>,
    /// Keyboard opsional (inline/reply); alias `reply_markup` diterima.
    #[serde(default, alias = "reply_markup")]
    pub keyboard: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateCommandRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub response_template: Option<String>,
    pub aliases: Option<Vec<String>>,
    pub permissions: Option<Vec<String>>,
    pub is_enabled: Option<bool>,
    /// Absen = tidak berubah, `null` = hapus keyboard, objek =
    /// validasi + normalisasi lalu simpan. Alias `reply_markup`.
    #[serde(default, alias = "reply_markup", deserialize_with = "double_option_value")]
    pub keyboard: Option<Option<serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
pub struct TestCommandRequest {
    #[serde(deserialize_with = "crate::models::de_chat_id")]
    pub chat_id: i64,
}

#[derive(Debug, Deserialize, Default)]
pub struct ListCommandsQuery {
    pub bot_id: Option<String>,
    #[serde(flatten)]
    pub pagination: Pagination,
}

fn validate_command_name(name: &str) -> AppResult<String> {
    let normalized = name.trim().trim_start_matches('/').to_lowercase();
    if normalized.is_empty() || normalized.len() > 32 {
        return Err(AppError::Validation(
            "nama command harus 1–32 karakter".to_string(),
        ));
    }
    if !normalized
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(AppError::Validation(
            "nama command hanya boleh huruf kecil, angka, dan underscore".to_string(),
        ));
    }
    Ok(normalized)
}

async fn fetch_command(state: &AppState, id: &str) -> AppResult<BotCommand> {
    sqlx::query_as::<_, BotCommand>("SELECT * FROM bot_commands WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("command {id} tidak ditemukan")))
}

pub async fn list_commands(
    State(state): State<AppState>,
    Query(q): Query<ListCommandsQuery>,
) -> AppResult<Json<Envelope<Paginated<BotCommand>>>> {
    let (page, per_page) = q.pagination.normalized();
    let offset = q.pagination.offset();
    let (items, total) = match &q.bot_id {
        Some(bot_id) => (
            sqlx::query_as::<_, BotCommand>(
                "SELECT * FROM bot_commands WHERE bot_id = ? ORDER BY name LIMIT ? OFFSET ?",
            )
            .bind(bot_id)
            .bind(per_page)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?,
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM bot_commands WHERE bot_id = ?")
                .bind(bot_id)
                .fetch_one(&state.pool)
                .await?,
        ),
        None => (
            sqlx::query_as::<_, BotCommand>(
                "SELECT * FROM bot_commands ORDER BY name LIMIT ? OFFSET ?",
            )
            .bind(per_page)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?,
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM bot_commands")
                .fetch_one(&state.pool)
                .await?,
        ),
    };
    Ok(Envelope::ok(Paginated {
        items,
        total,
        page,
        per_page,
    }))
}

pub async fn create_command(
    State(state): State<AppState>,
    Json(req): Json<CreateCommandRequest>,
) -> AppResult<Json<Envelope<BotCommand>>> {
    if req.bot_id.trim().is_empty() {
        return Err(AppError::Validation("bot_id tidak boleh kosong".to_string()));
    }
    let bot_exists: Option<(String,)> = sqlx::query_as("SELECT id FROM bots WHERE id = ?")
        .bind(&req.bot_id)
        .fetch_optional(&state.pool)
        .await?;
    if bot_exists.is_none() {
        return Err(AppError::NotFound(format!(
            "bot {} tidak ditemukan",
            req.bot_id
        )));
    }
    let name = validate_command_name(&req.name)?;
    let keyboard_json = normalize_optional_keyboard(req.keyboard.as_ref())?
        .map(|v| serde_json::to_string(&v).unwrap());
    let now = now_rfc3339();
    let id = new_id();
    let result = sqlx::query(
        "INSERT INTO bot_commands (id, bot_id, name, description, response_template, aliases, permissions, keyboard_json, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&req.bot_id)
    .bind(&name)
    .bind(req.description.as_deref().unwrap_or(""))
    .bind(req.response_template.as_deref().unwrap_or(""))
    .bind(serde_json::to_string(&req.aliases.unwrap_or_default()).unwrap())
    .bind(serde_json::to_string(&req.permissions.unwrap_or_default()).unwrap())
    .bind(keyboard_json.as_deref())
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await;
    if let Err(e) = result {
        if e.to_string().contains("UNIQUE") {
            return Err(AppError::Conflict(format!(
                "command '/{name}' sudah ada untuk bot ini"
            )));
        }
        return Err(e.into());
    }
    Ok(Envelope::ok(fetch_command(&state, &id).await?))
}

pub async fn get_command(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Envelope<BotCommand>>> {
    Ok(Envelope::ok(fetch_command(&state, &id).await?))
}

pub async fn update_command(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateCommandRequest>,
) -> AppResult<Json<Envelope<BotCommand>>> {
    let mut cmd = fetch_command(&state, &id).await?;
    if let Some(name) = req.name {
        cmd.name = validate_command_name(&name)?;
    }
    if let Some(d) = req.description {
        cmd.description = d;
    }
    if let Some(t) = req.response_template {
        cmd.response_template = t;
    }
    if let Some(a) = req.aliases {
        cmd.aliases = serde_json::to_string(&a).unwrap();
    }
    if let Some(p) = req.permissions {
        cmd.permissions = serde_json::to_string(&p).unwrap();
    }
    if let Some(e) = req.is_enabled {
        cmd.is_enabled = if e { 1 } else { 0 };
    }
    if let Some(keyboard) = req.keyboard {
        cmd.keyboard_json = match keyboard {
            // null eksplisit: hapus keyboard.
            None => None,
            Some(v) => Some(serde_json::to_string(&normalize_keyboard(&v)?).unwrap()),
        };
    }
    cmd.updated_at = now_rfc3339();
    let result = sqlx::query(
        "UPDATE bot_commands SET name = ?, description = ?, response_template = ?, \
         aliases = ?, permissions = ?, keyboard_json = ?, is_enabled = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&cmd.name)
    .bind(&cmd.description)
    .bind(&cmd.response_template)
    .bind(&cmd.aliases)
    .bind(&cmd.permissions)
    .bind(cmd.keyboard_json.as_deref())
    .bind(cmd.is_enabled)
    .bind(&cmd.updated_at)
    .bind(&cmd.id)
    .execute(&state.pool)
    .await;
    if let Err(e) = result {
        if e.to_string().contains("UNIQUE") {
            return Err(AppError::Conflict(format!(
                "command '/{}' sudah ada untuk bot ini",
                cmd.name
            )));
        }
        return Err(e.into());
    }
    Ok(Envelope::ok(cmd))
}

pub async fn delete_command(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Envelope<serde_json::Value>>> {
    fetch_command(&state, &id).await?;
    sqlx::query("DELETE FROM bot_commands WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    Ok(Envelope::ok(json!({"deleted": true, "id": id})))
}

/// Uji command: kirim response_template ke chat_id yang dipilih.
pub async fn test_command(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<TestCommandRequest>,
) -> AppResult<Json<Envelope<serde_json::Value>>> {
    if req.chat_id == 0 {
        return Err(AppError::Validation("chat_id tidak boleh kosong".to_string()));
    }
    let cmd = fetch_command(&state, &id).await?;
    if cmd.response_template.trim().is_empty() {
        return Err(AppError::Validation(
            "command ini tidak punya response_template untuk diuji".to_string(),
        ));
    }
    let context = json!({
        "first_name": "Test",
        "username": "test_user",
        "chat_id": req.chat_id,
        "text": format!("/{}", cmd.name),
    });
    let text = render_template(&cmd.response_template, &context);
    let token = get_bot_token(&state, &cmd.bot_id).await?;
    let sent = state
        .telegram
        .send_message(&token, &SendMessageParams {
            chat_id: req.chat_id,
            text,
            reply_markup: parse_stored_keyboard(cmd.keyboard_json.as_deref()),
            ..Default::default()
        })
        .await?;
    let _ = sqlx::query(
        "UPDATE bot_commands SET usage_count = usage_count + 1, updated_at = ? WHERE id = ?",
    )
    .bind(now_rfc3339())
    .bind(&cmd.id)
    .execute(&state.pool)
    .await;
    Ok(Envelope::ok(json!({
        "sent": true,
        "telegram_message_id": sent.message_id,
        "command": cmd.name,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot::telegram::test_support::fake_telegram_server;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    async fn test_state() -> (AppState, std::sync::mpsc::Receiver<String>) {
        let (base, rx) = fake_telegram_server(
            r#"{"ok":true,"result":{"message_id":42,"from":{"id":111111111,"is_bot":true,"first_name":"Test"},"chat":{"id":777,"type":"private"},"date":1793412000,"text":"ok"}}"#,
        );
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
        let token = format!("111111111:{}", "FAKE".repeat(9));
        let encrypted = crypto.encrypt(&token).unwrap();
        let now = now_rfc3339();
        sqlx::query(
            "INSERT INTO bots (id, name, telegram_id, token_encrypted, token_masked, status, created_at, updated_at) \
             VALUES ('bot-1', 'Bot Test', 111111111, ?, '****', 'connected', ?, ?)",
        )
        .bind(&encrypted)
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        let telegram = crate::bot::telegram::TelegramClient::with_base_url(base).unwrap();
        (AppState::new(pool, config, crypto, telegram), rx)
    }

    fn create_req(keyboard: Option<serde_json::Value>) -> CreateCommandRequest {
        CreateCommandRequest {
            bot_id: "bot-1".to_string(),
            name: "menu".to_string(),
            description: None,
            response_template: Some("Halo {{first_name}}, pilih menu:".to_string()),
            aliases: None,
            permissions: None,
            keyboard,
        }
    }

    #[tokio::test]
    async fn command_with_keyboard_is_stored_normalized_and_test_sends_reply_markup() {
        let (state, rx) = test_state().await;
        // url + callback_data bersama: url menang, callback dibuang.
        let Json(envelope) = create_command(
            State(state.clone()),
            Json(create_req(Some(json!({
                "inline_keyboard": [[
                    {"text": "Situs", "url": "https://example.com", "callback_data": "cmd:menu"},
                    {"text": "Menu", "callback_data": "cmd:menu"}
                ]]
            })))),
        )
        .await
        .unwrap();
        let cmd = envelope.data.unwrap();
        let stored: serde_json::Value =
            serde_json::from_str(cmd.keyboard_json.as_deref().unwrap()).unwrap();
        assert_eq!(stored["inline_keyboard"][0][0]["url"], "https://example.com");
        assert!(stored["inline_keyboard"][0][0].get("callback_data").is_none());
        assert_eq!(stored["inline_keyboard"][0][1]["callback_data"], "cmd:menu");
        // Serialisasi API: field `keyboard` berupa objek.
        let serialized = serde_json::to_value(&cmd).unwrap();
        assert_eq!(serialized["keyboard"]["inline_keyboard"][0][1]["text"], "Menu");

        // test_command mengirim reply_markup ternormalisasi ke Telegram.
        let Json(envelope) = test_command(
            State(state.clone()),
            Path(cmd.id.clone()),
            Json(TestCommandRequest { chat_id: 777 }),
        )
        .await
        .unwrap();
        assert_eq!(envelope.data.unwrap()["sent"], true);
        let req = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert!(req.contains("sendMessage"));
        assert!(req.contains("reply_markup"));
        assert!(req.contains("https://example.com"));
        assert!(req.contains("cmd:menu"));
        // Payload ternormalisasi: tombol pertama tanpa callback_data —
        // callback_data hanya muncul sekali (tombol kedua).
        assert_eq!(req.matches("callback_data").count(), 1);
    }

    #[tokio::test]
    async fn update_command_distinguishes_absent_null_and_object_keyboard() {
        let (state, _rx) = test_state().await;
        let Json(envelope) = create_command(
            State(state.clone()),
            Json(create_req(Some(json!({"keyboard": [["Menu"]]})))),
        )
        .await
        .unwrap();
        let cmd = envelope.data.unwrap();
        assert!(cmd.keyboard_json.is_some());

        // Absen: keyboard tidak berubah.
        let req: UpdateCommandRequest =
            serde_json::from_str(r#"{"description": "baru"}"#).unwrap();
        assert!(req.keyboard.is_none());
        let Json(envelope) =
            update_command(State(state.clone()), Path(cmd.id.clone()), Json(req))
                .await
                .unwrap();
        assert!(envelope.data.unwrap().keyboard_json.is_some());

        // Objek: diganti (dan dinormalisasi).
        let req: UpdateCommandRequest = serde_json::from_str(
            r#"{"reply_markup": {"inline_keyboard": [[{"text": "X", "callback_data": "cmd:menu"}]]}}"#,
        )
        .unwrap();
        assert!(matches!(req.keyboard, Some(Some(_))));
        let Json(envelope) =
            update_command(State(state.clone()), Path(cmd.id.clone()), Json(req))
                .await
                .unwrap();
        let stored = envelope.data.unwrap().keyboard_json.unwrap();
        assert!(stored.contains("inline_keyboard"));

        // null eksplisit: keyboard dihapus.
        let req: UpdateCommandRequest =
            serde_json::from_str(r#"{"keyboard": null}"#).unwrap();
        assert!(matches!(req.keyboard, Some(None)));
        let Json(envelope) =
            update_command(State(state.clone()), Path(cmd.id.clone()), Json(req))
                .await
                .unwrap();
        let cmd = envelope.data.unwrap();
        assert!(cmd.keyboard_json.is_none());
        assert!(serde_json::to_value(&cmd).unwrap()["keyboard"].is_null());

        // Keyboard invalid pada update ditolak.
        let req: UpdateCommandRequest = serde_json::from_str(
            r#"{"keyboard": {"inline_keyboard": [[{"text": "X", "url": "ftp://x"}]]}}"#,
        )
        .unwrap();
        assert!(
            update_command(State(state.clone()), Path(cmd.id.clone()), Json(req))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn create_command_rejects_invalid_keyboard() {
        let (state, _rx) = test_state().await;
        let err = create_command(
            State(state.clone()),
            Json(create_req(Some(json!({"inline_keyboard": []})))),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("keyboard"));
    }
}
