//! Automation: CRUD workflow, history eksekusi, toggle.

use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::json;

use crate::error::{AppError, AppResult, Envelope};
use crate::models::{
    new_id, now_rfc3339, AutomationExecution, AutomationWorkflow, Paginated, Pagination,
};
use crate::state::AppState;

pub const TRIGGER_TYPES: &[&str] = &[
    "new_user",
    "keyword",
    "command",
    "message_received",
    "scheduled",
    "user_joined_group",
    "callback",
];

pub const ACTION_TYPES: &[&str] = &[
    "send_message",
    "send_template",
    "add_label",
    "save_note",
    "delay",
    "save_activity",
    "notify_admin",
];

#[derive(Debug, Deserialize)]
pub struct CreateWorkflowRequest {
    pub bot_id: String,
    pub name: String,
    pub description: Option<String>,
    pub trigger_type: String,
    pub trigger_config: Option<serde_json::Value>,
    pub conditions: Option<serde_json::Value>,
    pub actions: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateWorkflowRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub trigger_type: Option<String>,
    pub trigger_config: Option<serde_json::Value>,
    pub conditions: Option<serde_json::Value>,
    pub actions: Option<serde_json::Value>,
    pub is_enabled: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
pub struct ListWorkflowsQuery {
    pub bot_id: Option<String>,
    #[serde(flatten)]
    pub pagination: Pagination,
}

#[derive(Debug, Deserialize, Default)]
pub struct ListExecutionsQuery {
    pub workflow_id: Option<String>,
    pub bot_id: Option<String>,
    pub status: Option<String>,
    #[serde(flatten)]
    pub pagination: Pagination,
}

fn validate_trigger(trigger: &str) -> AppResult<()> {
    if !TRIGGER_TYPES.contains(&trigger) {
        return Err(AppError::Validation(format!(
            "trigger_type tidak dikenal: '{trigger}' (yang didukung: {})",
            TRIGGER_TYPES.join(", ")
        )));
    }
    Ok(())
}

fn required_text<'a>(
    action: &'a serde_json::Value,
    action_type: &str,
    fields: &[&str],
    field_label: &str,
) -> AppResult<&'a str> {
    for field in fields {
        if let Some(value) = action.get(field) {
            return value
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    AppError::Validation(format!(
                        "aksi {action_type}: {field_label} tidak boleh kosong"
                    ))
                });
        }
    }
    Err(AppError::Validation(format!(
        "aksi {action_type}: {field_label} wajib diisi"
    )))
}

/// Validasi daftar aksi workflow: tipe harus dikenal dan field wajib
/// tidak boleh kosong. Aksi lama (send_message, send_template, add_label,
/// save_note, delay) tetap valid dengan bentuk field yang sama seperti
/// sebelumnya.
pub fn validate_actions(actions: &serde_json::Value) -> AppResult<()> {
    normalize_actions(actions).map(|_| ())
}

/// Validasi + normalisasi daftar aksi. Aksi `send_message` boleh membawa
/// `keyboard` (alias `reply_markup`): divalidasi dan hasil normalisasi
/// disimpan di field kanonis `keyboard` (alias dibuang). Keyboard pada
/// aksi lain ditolak agar tidak diam-diam diabaikan.
pub fn normalize_actions(actions: &serde_json::Value) -> AppResult<serde_json::Value> {
    let Some(items) = actions.as_array() else {
        return Err(AppError::Validation(
            "actions harus berupa array JSON".to_string(),
        ));
    };
    let mut normalized = Vec::with_capacity(items.len());
    for (idx, action) in items.iter().enumerate() {
        if !action.is_object() {
            return Err(AppError::Validation(format!(
                "actions[{idx}] harus berupa objek JSON"
            )));
        }
        let action_type = action
            .get("type")
            .and_then(|t| t.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                AppError::Validation(format!("actions[{idx}]: type aksi wajib diisi"))
            })?;
        if !ACTION_TYPES.contains(&action_type) {
            return Err(AppError::Validation(format!(
                "action tidak dikenal: '{action_type}' (yang didukung: {})",
                ACTION_TYPES.join(", ")
            )));
        }
        if let Some(delay) = action.get("delay_seconds") {
            if delay.as_u64().is_none() {
                return Err(AppError::Validation(format!(
                    "actions[{idx}]: delay_seconds harus berupa angka >= 0"
                )));
            }
        }
        match action_type {
            "send_message" => {
                required_text(action, action_type, &["text"], "teks pesan")?;
            }
            "send_template" => {
                required_text(action, action_type, &["template_id"], "template_id")?;
            }
            "add_label" => {
                required_text(action, action_type, &["label"], "label")?;
            }
            "save_note" => {
                required_text(action, action_type, &["note"], "catatan")?;
            }
            "save_activity" => {
                required_text(action, action_type, &["text", "message"], "teks aktivitas")?;
                if let Some(level) = action.get("level") {
                    let valid = level
                        .as_str()
                        .map(|l| matches!(l, "info" | "warning" | "error"))
                        .unwrap_or(false);
                    if !valid {
                        return Err(AppError::Validation(
                            "aksi save_activity: level harus info, warning, atau error".to_string(),
                        ));
                    }
                }
            }
            "notify_admin" => {
                required_text(action, action_type, &["text", "message"], "teks notifikasi")?;
                crate::automation::engine::parse_admin_chat_id(action)
                    .map_err(AppError::Validation)?;
            }
            "delay" => {
                if let Some(seconds) = action.get("seconds") {
                    if seconds.as_u64().is_none() {
                        return Err(AppError::Validation(
                            "aksi delay: seconds harus berupa angka >= 0".to_string(),
                        ));
                    }
                }
            }
            _ => unreachable!("action_type sudah divalidasi terhadap ACTION_TYPES"),
        }
        // Keyboard: hanya aksi send_message yang mendukungnya.
        let mut action_out = action.clone();
        let keyboard_raw = action
            .get("keyboard")
            .filter(|v| !v.is_null())
            .or_else(|| action.get("reply_markup").filter(|v| !v.is_null()));
        if let Some(raw) = keyboard_raw {
            if action_type != "send_message" {
                return Err(AppError::Validation(format!(
                    "actions[{idx}]: keyboard hanya didukung aksi send_message"
                )));
            }
            let normalized_keyboard = crate::bot::keyboard::normalize_keyboard(raw)?;
            if let Some(obj) = action_out.as_object_mut() {
                obj.remove("reply_markup");
                obj.insert("keyboard".to_string(), normalized_keyboard);
            }
        } else if let Some(obj) = action_out.as_object_mut() {
            // keyboard/reply_markup null = tanpa keyboard; bersihkan
            // agar yang tersimpan kanonis.
            obj.remove("keyboard");
            obj.remove("reply_markup");
        }
        normalized.push(action_out);
    }
    Ok(serde_json::Value::Array(normalized))
}

/// Validasi workflow trigger `callback` (pencocokan callback_data
/// equals wajib ada). Trigger lain tidak kena validasi ini.
fn validate_callback_workflow(
    trigger_type: &str,
    trigger_config: &serde_json::Value,
    conditions: &serde_json::Value,
) -> AppResult<()> {
    if trigger_type != "callback" {
        return Ok(());
    }
    crate::automation::engine::validate_callback_matcher(trigger_config, conditions)
        .map_err(AppError::Validation)
}

async fn fetch_workflow(state: &AppState, id: &str) -> AppResult<AutomationWorkflow> {
    sqlx::query_as::<_, AutomationWorkflow>("SELECT * FROM automation_workflows WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("workflow {id} tidak ditemukan")))
}

pub async fn list_workflows(
    State(state): State<AppState>,
    Query(q): Query<ListWorkflowsQuery>,
) -> AppResult<Json<Envelope<Paginated<AutomationWorkflow>>>> {
    let (page, per_page) = q.pagination.normalized();
    let offset = q.pagination.offset();
    let (items, total) = match &q.bot_id {
        Some(bot_id) => (
            sqlx::query_as::<_, AutomationWorkflow>(
                "SELECT * FROM automation_workflows WHERE bot_id = ? ORDER BY created_at DESC LIMIT ? OFFSET ?",
            )
            .bind(bot_id)
            .bind(per_page)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?,
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM automation_workflows WHERE bot_id = ?",
            )
            .bind(bot_id)
            .fetch_one(&state.pool)
            .await?,
        ),
        None => (
            sqlx::query_as::<_, AutomationWorkflow>(
                "SELECT * FROM automation_workflows ORDER BY created_at DESC LIMIT ? OFFSET ?",
            )
            .bind(per_page)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?,
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM automation_workflows")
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

pub async fn create_workflow(
    State(state): State<AppState>,
    Json(req): Json<CreateWorkflowRequest>,
) -> AppResult<Json<Envelope<AutomationWorkflow>>> {
    if req.bot_id.trim().is_empty() {
        return Err(AppError::Validation("bot_id tidak boleh kosong".to_string()));
    }
    if req.name.trim().is_empty() {
        return Err(AppError::Validation("nama workflow tidak boleh kosong".to_string()));
    }
    validate_trigger(&req.trigger_type)?;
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
    let actions = normalize_actions(&req.actions.clone().unwrap_or(json!([])))?;
    let trigger_config = req.trigger_config.clone().unwrap_or(json!({}));
    let conditions = req.conditions.clone().unwrap_or(json!([]));
    validate_callback_workflow(&req.trigger_type, &trigger_config, &conditions)?;
    let now = now_rfc3339();
    let id = new_id();
    sqlx::query(
        "INSERT INTO automation_workflows (id, bot_id, name, description, trigger_type, trigger_config, conditions, actions, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&req.bot_id)
    .bind(req.name.trim())
    .bind(req.description.as_deref())
    .bind(&req.trigger_type)
    .bind(trigger_config.to_string())
    .bind(conditions.to_string())
    .bind(actions.to_string())
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await?;
    Ok(Envelope::ok(fetch_workflow(&state, &id).await?))
}

pub async fn get_workflow(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Envelope<AutomationWorkflow>>> {
    Ok(Envelope::ok(fetch_workflow(&state, &id).await?))
}

pub async fn update_workflow(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateWorkflowRequest>,
) -> AppResult<Json<Envelope<AutomationWorkflow>>> {
    let mut wf = fetch_workflow(&state, &id).await?;
    if let Some(name) = req.name {
        if name.trim().is_empty() {
            return Err(AppError::Validation(
                "nama workflow tidak boleh kosong".to_string(),
            ));
        }
        wf.name = name.trim().to_string();
    }
    if let Some(d) = req.description {
        wf.description = Some(d);
    }
    if let Some(t) = req.trigger_type {
        validate_trigger(&t)?;
        wf.trigger_type = t;
    }
    if let Some(c) = req.trigger_config {
        wf.trigger_config = c.to_string();
    }
    if let Some(c) = req.conditions {
        wf.conditions = c.to_string();
    }
    if let Some(a) = req.actions {
        wf.actions = normalize_actions(&a)?.to_string();
    }
    if let Some(e) = req.is_enabled {
        wf.is_enabled = if e { 1 } else { 0 };
    }
    // Validasi callback memakai nilai efektif sesudah merge update.
    {
        let trigger_config: serde_json::Value =
            serde_json::from_str(&wf.trigger_config).unwrap_or(json!({}));
        let conditions: serde_json::Value =
            serde_json::from_str(&wf.conditions).unwrap_or(json!([]));
        validate_callback_workflow(&wf.trigger_type, &trigger_config, &conditions)?;
    }
    wf.updated_at = now_rfc3339();
    sqlx::query(
        "UPDATE automation_workflows SET name = ?, description = ?, trigger_type = ?, \
         trigger_config = ?, conditions = ?, actions = ?, is_enabled = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&wf.name)
    .bind(&wf.description)
    .bind(&wf.trigger_type)
    .bind(&wf.trigger_config)
    .bind(&wf.conditions)
    .bind(&wf.actions)
    .bind(wf.is_enabled)
    .bind(&wf.updated_at)
    .bind(&wf.id)
    .execute(&state.pool)
    .await?;
    Ok(Envelope::ok(wf))
}

pub async fn delete_workflow(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Envelope<serde_json::Value>>> {
    fetch_workflow(&state, &id).await?;
    sqlx::query("DELETE FROM automation_workflows WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    Ok(Envelope::ok(json!({"deleted": true, "id": id})))
}

pub async fn toggle_workflow(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Envelope<AutomationWorkflow>>> {
    let wf = fetch_workflow(&state, &id).await?;
    let new_value = if wf.is_enabled == 1 { 0 } else { 1 };
    sqlx::query("UPDATE automation_workflows SET is_enabled = ?, updated_at = ? WHERE id = ?")
        .bind(new_value)
        .bind(now_rfc3339())
        .bind(&id)
        .execute(&state.pool)
        .await?;
    Ok(Envelope::ok(fetch_workflow(&state, &id).await?))
}

/// Riwayat eksekusi untuk SATU workflow: GET /automation/:id/executions.
pub async fn list_workflow_executions(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(mut q): Query<ListExecutionsQuery>,
) -> AppResult<Json<Envelope<Paginated<AutomationExecution>>>> {
    // Pastikan workflow ada (404 bila tidak).
    fetch_workflow(&state, &id).await?;
    q.workflow_id = Some(id);
    list_executions(State(state), Query(q)).await
}

pub async fn list_executions(
    State(state): State<AppState>,
    Query(q): Query<ListExecutionsQuery>,
) -> AppResult<Json<Envelope<Paginated<AutomationExecution>>>> {
    let (page, per_page) = q.pagination.normalized();
    let offset = q.pagination.offset();
    let mut qb =
        sqlx::QueryBuilder::new("SELECT * FROM automation_executions WHERE 1=1");
    if let Some(w) = &q.workflow_id {
        qb.push(" AND workflow_id = ").push_bind(w);
    }
    if let Some(b) = &q.bot_id {
        qb.push(" AND bot_id = ").push_bind(b);
    }
    if let Some(s) = &q.status {
        qb.push(" AND status = ").push_bind(s);
    }
    qb.push(" ORDER BY created_at DESC LIMIT ")
        .push_bind(per_page)
        .push(" OFFSET ")
        .push_bind(offset);
    let items = qb
        .build_query_as::<AutomationExecution>()
        .fetch_all(&state.pool)
        .await?;

    let mut count_qb =
        sqlx::QueryBuilder::new("SELECT COUNT(*) FROM automation_executions WHERE 1=1");
    if let Some(w) = &q.workflow_id {
        count_qb.push(" AND workflow_id = ").push_bind(w);
    }
    if let Some(b) = &q.bot_id {
        count_qb.push(" AND bot_id = ").push_bind(b);
    }
    if let Some(s) = &q.status {
        count_qb.push(" AND status = ").push_bind(s);
    }
    let total = count_qb
        .build_query_scalar::<i64>()
        .fetch_one(&state.pool)
        .await?;

    Ok(Envelope::ok(Paginated {
        items,
        total,
        page,
        per_page,
    }))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_actions_accepts_legacy_and_new_actions() {
        let actions = json!([
            {"type": "send_message", "text": "Halo", "delay_seconds": 0},
            {"type": "send_template", "template_id": "tpl-1"},
            {"type": "add_label", "label": "VIP"},
            {"type": "save_note", "note": "pelanggan lama"},
            {"type": "delay", "seconds": 2},
            {"type": "save_activity", "text": "User bertanya harga", "label": "harga"},
            {"type": "notify_admin", "text": "Ada pertanyaan harga", "admin_chat_id": "999"},
            {"type": "notify_admin", "text": "Tanpa chat admin"}
        ]);
        assert!(validate_actions(&actions).is_ok());
        // Array kosong tetap valid (perilaku lama dipertahankan).
        assert!(validate_actions(&json!([])).is_ok());
    }

    #[test]
    fn validate_actions_rejects_unknown_action() {
        let err = validate_actions(&json!([{"type": "terbang", "text": "x"}])).unwrap_err();
        assert!(err.to_string().contains("action tidak dikenal"));
    }

    #[test]
    fn validate_actions_rejects_empty_required_fields() {
        assert!(validate_actions(&json!([{"type": "save_activity", "text": "  "}])).is_err());
        assert!(validate_actions(&json!([{"type": "save_activity"}])).is_err());
        assert!(validate_actions(&json!([{"type": "notify_admin", "text": ""}])).is_err());
        assert!(validate_actions(&json!([{"type": "send_message", "text": ""}])).is_err());
        assert!(validate_actions(&json!([{"type": "add_label"}])).is_err());
        assert!(validate_actions(&json!([{"type": "send_template", "template_id": ""}])).is_err());
        assert!(validate_actions(&json!([{"type": "send_message", "text": "x", "delay_seconds": "lama"}])).is_err());
    }

    #[test]
    fn normalize_actions_normalizes_send_message_keyboard_and_alias() {
        // url + callback_data: hasil tersimpan url saja, field kanonis
        // `keyboard` (alias reply_markup dibuang).
        let out = normalize_actions(&json!([{
            "type": "send_message",
            "text": "Pilih",
            "reply_markup": {"inline_keyboard": [[{"text": "Situs", "url": "https://example.com", "callback_data": "x"}]]}
        }]))
        .unwrap();
        let action = &out[0];
        assert!(action.get("reply_markup").is_none());
        assert_eq!(action["keyboard"]["inline_keyboard"][0][0]["url"], "https://example.com");
        assert!(action["keyboard"]["inline_keyboard"][0][0].get("callback_data").is_none());
        // Keyboard invalid ditolak; keyboard pada aksi lain ditolak.
        assert!(normalize_actions(&json!([{
            "type": "send_message", "text": "x",
            "keyboard": {"inline_keyboard": [[{"text": "", "callback_data": "x"}]]}
        }]))
        .is_err());
        assert!(normalize_actions(&json!([{
            "type": "add_label", "label": "VIP",
            "keyboard": {"keyboard": [["A"]]}
        }]))
        .is_err());
        // keyboard null = tanpa keyboard, dibersihkan dari hasil.
        let out = normalize_actions(&json!([{
            "type": "send_message", "text": "x", "keyboard": null
        }]))
        .unwrap();
        assert!(out[0].get("keyboard").is_none());
    }

    #[test]
    fn callback_workflow_requires_valid_callback_data_matcher() {
        // Lewat trigger_config.
        assert!(validate_callback_workflow(
            "callback",
            &json!({"callback_data": "menu:open"}),
            &json!([])
        )
        .is_ok());
        // Lewat condition equals.
        assert!(validate_callback_workflow(
            "callback",
            &json!({}),
            &json!([{"field": "callback_data", "operator": "equals", "value": "menu:open"}])
        )
        .is_ok());
        // Tanpa pencocokan -> ditolak.
        assert!(validate_callback_workflow("callback", &json!({}), &json!([])).is_err());
        // callback_data >64 byte -> ditolak.
        assert!(validate_callback_workflow(
            "callback",
            &json!({"callback_data": "x".repeat(65)}),
            &json!([])
        )
        .is_err());
        // Trigger lain tidak kena validasi callback.
        assert!(validate_callback_workflow("keyword", &json!({}), &json!([])).is_ok());
        assert!(validate_trigger("callback").is_ok());
    }

    #[test]
    fn validate_actions_rejects_bad_admin_chat_id() {
        let err = validate_actions(&json!([
            {"type": "notify_admin", "text": "halo", "admin_chat_id": "bukan-angka"}
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("admin_chat_id"));
        // admin_chat_id kosong = tidak diisi, tetap valid.
        assert!(validate_actions(&json!([
            {"type": "notify_admin", "text": "halo", "admin_chat_id": ""}
        ]))
        .is_ok());
    }
}
