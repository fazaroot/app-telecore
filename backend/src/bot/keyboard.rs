//! Validasi + normalisasi keyboard Telegram (inline & reply) terpusat.
//!
//! Dipakai oleh custom command, aksi automation `send_message`, dan
//! pengiriman pesan (`POST /api/messages/send`) agar ketiganya menolak
//! struktur yang sama dan mengirim payload ternormalisasi yang sama —
//! bukan JSON mentah dari klien.
//!
//! Aturan:
//! - Objek harus berisi tepat satu dari `inline_keyboard` / `keyboard`.
//! - Keduanya array baris non-kosong; tiap baris array tombol non-kosong.
//! - Teks tombol string non-kosong (setelah trim; hasil disimpan ter-trim).
//! - Inline: tepat satu aksi `url` / `callback_data`. Bila keduanya ada,
//!   `url` menang dan `callback_data` dibuang. `callback_data` 1–64 byte
//!   UTF-8. `url` harus http/https valid tanpa spasi, host non-kosong.
//!   Field aksi lain (mis. `web_app`, `pay`) tidak didukung → error.
//! - Reply: tombol dinormalisasi menjadi tombol teks (`{"text": ...}`;
//!   input string `"Label"` diterima). Opsi reply yang valid dipertahankan:
//!   `resize_keyboard`, `one_time_keyboard`, `selective` (boolean) dan
//!   `input_field_placeholder` (string).
//! - Struktur invalid → [`AppError::Validation`] dengan pesan jelas.

use serde_json::{json, Map, Value};

use crate::error::{AppError, AppResult};

fn validation(message: String) -> AppError {
    AppError::Validation(message)
}

/// Validasi `callback_data`: 1–64 byte UTF-8 (batas Bot API).
pub fn validate_callback_data(value: &str) -> AppResult<()> {
    let bytes = value.len();
    if bytes == 0 || bytes > 64 {
        return Err(validation(
            "callback_data harus 1–64 byte UTF-8".to_string(),
        ));
    }
    Ok(())
}

/// `true` bila `value` adalah callback_data yang valid (1–64 byte).
pub fn is_valid_callback_data(value: &str) -> bool {
    validate_callback_data(value).is_ok()
}

/// Validasi URL tombol inline: skema http/https, tanpa spasi/whitespace,
/// host non-kosong.
fn validate_button_url(url: &str) -> AppResult<()> {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(validation(
            "keyboard: url tombol tidak boleh mengandung spasi".to_string(),
        ));
    }
    let lower = url.to_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        // Ambil sisa dari string asli dengan panjang skema yang sama.
        &url[url.len() - r.len()..]
    } else if let Some(r) = lower.strip_prefix("http://") {
        &url[url.len() - r.len()..]
    } else {
        return Err(validation(
            "keyboard: url tombol harus diawali http:// atau https://".to_string(),
        ));
    };
    // Authority = sampai '/', '?', atau '#'; host = authority tanpa
    // userinfo dan tanpa port.
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("");
    if host.is_empty() {
        return Err(validation(
            "keyboard: url tombol harus punya host yang tidak kosong".to_string(),
        ));
    }
    Ok(())
}

/// Teks tombol: wajib string non-kosong setelah trim. Hasil ter-trim.
fn normalized_button_text(value: Option<&Value>, where_: &str) -> AppResult<String> {
    let Some(value) = value else {
        return Err(validation(format!("keyboard: {where_}: teks tombol wajib diisi")));
    };
    let Some(text) = value.as_str() else {
        return Err(validation(format!(
            "keyboard: {where_}: teks tombol harus berupa string"
        )));
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(validation(format!(
            "keyboard: {where_}: teks tombol tidak boleh kosong"
        )));
    }
    Ok(trimmed.to_string())
}

fn rows_array<'a>(value: &'a Value, field: &str) -> AppResult<&'a Vec<Value>> {
    let Some(rows) = value.as_array() else {
        return Err(validation(format!(
            "keyboard: {field} harus berupa array baris tombol"
        )));
    };
    if rows.is_empty() {
        return Err(validation(format!(
            "keyboard: {field} tidak boleh kosong"
        )));
    }
    Ok(rows)
}

fn row_buttons<'a>(row: &'a Value, field: &str, row_idx: usize) -> AppResult<&'a Vec<Value>> {
    let Some(buttons) = row.as_array() else {
        return Err(validation(format!(
            "keyboard: {field} baris {} harus berupa array tombol",
            row_idx + 1
        )));
    };
    if buttons.is_empty() {
        return Err(validation(format!(
            "keyboard: {field} baris {} tidak boleh kosong",
            row_idx + 1
        )));
    }
    Ok(buttons)
}

fn normalize_inline_button(button: &Value, where_: &str) -> AppResult<Value> {
    let Some(obj) = button.as_object() else {
        return Err(validation(format!(
            "keyboard: {where_}: tombol inline harus berupa objek JSON"
        )));
    };
    // Field selain text/url/callback_data adalah aksi yang tidak
    // didukung v1.9 (web_app, login_url, pay, dst.) → error jelas.
    for key in obj.keys() {
        if !matches!(key.as_str(), "text" | "url" | "callback_data") {
            return Err(validation(format!(
                "keyboard: {where_}: field tombol '{key}' tidak didukung (hanya text, url, callback_data)"
            )));
        }
    }
    let text = normalized_button_text(obj.get("text"), where_)?;
    let has_url = obj.contains_key("url");
    let has_callback = obj.contains_key("callback_data");
    if !has_url && !has_callback {
        return Err(validation(format!(
            "keyboard: {where_}: tombol inline harus punya tepat satu aksi url atau callback_data"
        )));
    }
    if has_url {
        // url menang atas callback_data: callback_data dibuang dan
        // tidak divalidasi.
        let Some(url) = obj.get("url").and_then(|v| v.as_str()) else {
            return Err(validation(format!(
                "keyboard: {where_}: url tombol harus berupa string"
            )));
        };
        validate_button_url(url)
            .map_err(|e| validation(format!("{e} ({where_})")))?;
        return Ok(json!({"text": text, "url": url}));
    }
    let Some(callback_data) = obj.get("callback_data").and_then(|v| v.as_str()) else {
        return Err(validation(format!(
            "keyboard: {where_}: callback_data harus berupa string"
        )));
    };
    validate_callback_data(callback_data)
        .map_err(|e| validation(format!("keyboard: {where_}: {e}")))?;
    Ok(json!({"text": text, "callback_data": callback_data}))
}

fn normalize_inline_keyboard(value: &Value) -> AppResult<Value> {
    let rows = rows_array(value, "inline_keyboard")?;
    let mut out_rows = Vec::with_capacity(rows.len());
    for (r, row) in rows.iter().enumerate() {
        let buttons = row_buttons(row, "inline_keyboard", r)?;
        let mut out_buttons = Vec::with_capacity(buttons.len());
        for (b, button) in buttons.iter().enumerate() {
            let where_ = format!("inline_keyboard baris {} tombol {}", r + 1, b + 1);
            out_buttons.push(normalize_inline_button(button, &where_)?);
        }
        out_rows.push(Value::Array(out_buttons));
    }
    Ok(json!({"inline_keyboard": out_rows}))
}

fn normalize_reply_button(button: &Value, where_: &str) -> AppResult<Value> {
    // Input string "Label" diterima dan dinormalisasi ke tombol teks.
    if let Some(text) = button.as_str() {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(validation(format!(
                "keyboard: {where_}: teks tombol tidak boleh kosong"
            )));
        }
        return Ok(json!({"text": trimmed}));
    }
    let Some(obj) = button.as_object() else {
        return Err(validation(format!(
            "keyboard: {where_}: tombol reply harus berupa string atau objek JSON"
        )));
    };
    for key in obj.keys() {
        if key != "text" {
            return Err(validation(format!(
                "keyboard: {where_}: field tombol '{key}' tidak didukung (tombol reply hanya teks)"
            )));
        }
    }
    let text = normalized_button_text(obj.get("text"), where_)?;
    Ok(json!({"text": text}))
}

fn normalize_reply_keyboard(obj: &Map<String, Value>, value: &Value) -> AppResult<Value> {
    let rows = rows_array(value, "keyboard")?;
    let mut out_rows = Vec::with_capacity(rows.len());
    for (r, row) in rows.iter().enumerate() {
        let buttons = row_buttons(row, "keyboard", r)?;
        let mut out_buttons = Vec::with_capacity(buttons.len());
        for (b, button) in buttons.iter().enumerate() {
            let where_ = format!("keyboard baris {} tombol {}", r + 1, b + 1);
            out_buttons.push(normalize_reply_button(button, &where_)?);
        }
        out_rows.push(Value::Array(out_buttons));
    }
    let mut out = Map::new();
    out.insert("keyboard".to_string(), Value::Array(out_rows));
    // Pertahankan opsi reply yang valid; tipe salah → error jelas.
    for key in ["resize_keyboard", "one_time_keyboard", "selective"] {
        if let Some(v) = obj.get(key) {
            let Some(b) = v.as_bool() else {
                return Err(validation(format!(
                    "keyboard: opsi {key} harus berupa boolean"
                )));
            };
            out.insert(key.to_string(), Value::Bool(b));
        }
    }
    if let Some(v) = obj.get("input_field_placeholder") {
        let Some(s) = v.as_str() else {
            return Err(validation(
                "keyboard: opsi input_field_placeholder harus berupa string".to_string(),
            ));
        };
        out.insert(
            "input_field_placeholder".to_string(),
            Value::String(s.to_string()),
        );
    }
    Ok(Value::Object(out))
}

/// Validasi + normalisasi satu keyboard. Mengembalikan JSON keyboard
/// ternormalisasi yang aman disimpan dan dikirim sebagai `reply_markup`.
pub fn normalize_keyboard(value: &Value) -> AppResult<Value> {
    let Some(obj) = value.as_object() else {
        return Err(validation(
            "keyboard harus berupa objek JSON dengan inline_keyboard atau keyboard".to_string(),
        ));
    };
    let has_inline = obj.contains_key("inline_keyboard");
    let has_reply = obj.contains_key("keyboard");
    if has_inline && has_reply {
        return Err(validation(
            "keyboard: hanya boleh salah satu dari inline_keyboard atau keyboard".to_string(),
        ));
    }
    if !has_inline && !has_reply {
        return Err(validation(
            "keyboard: harus berisi inline_keyboard atau keyboard".to_string(),
        ));
    }
    if has_inline {
        for key in obj.keys() {
            if key != "inline_keyboard" {
                return Err(validation(format!(
                    "keyboard: field '{key}' tidak didukung untuk inline_keyboard"
                )));
            }
        }
        return normalize_inline_keyboard(&obj["inline_keyboard"]);
    }
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "keyboard"
                | "resize_keyboard"
                | "one_time_keyboard"
                | "selective"
                | "input_field_placeholder"
        ) {
            return Err(validation(format!(
                "keyboard: field '{key}' tidak didukung untuk keyboard reply"
            )));
        }
    }
    normalize_reply_keyboard(obj, &obj["keyboard"])
}

/// Versi opsional: `None`/`null` berarti tanpa keyboard; nilai lain
/// divalidasi + dinormalisasi.
pub fn normalize_optional_keyboard(value: Option<&Value>) -> AppResult<Option<Value>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) => Ok(Some(normalize_keyboard(v)?)),
    }
}

/// Parse keyboard tersimpan (`keyboard_json` TEXT) menjadi JSON
/// ternormalisasi. `None` bila tidak ada, kosong, atau tidak valid —
/// data lama yang rusak tidak boleh menggagalkan pengiriman pesan.
pub fn parse_stored_keyboard(stored: Option<&str>) -> Option<Value> {
    let stored = stored?.trim();
    if stored.is_empty() {
        return None;
    }
    let parsed: Value = serde_json::from_str(stored).ok()?;
    normalize_keyboard(&parsed).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_wins_over_callback_data() {
        let out = normalize_keyboard(&json!({
            "inline_keyboard": [[{"text": "Buka", "url": "https://example.com/x", "callback_data": "cmd:menu"}]]
        }))
        .unwrap();
        let button = &out["inline_keyboard"][0][0];
        assert_eq!(button["url"], "https://example.com/x");
        assert!(button.get("callback_data").is_none());
    }

    #[test]
    fn callback_data_over_64_bytes_rejected() {
        let too_long = "a".repeat(65);
        let err = normalize_keyboard(&json!({
            "inline_keyboard": [[{"text": "X", "callback_data": too_long}]]
        }))
        .unwrap_err();
        assert!(err.to_string().contains("64"));
        // Tepat 64 byte diterima; karakter multi-byte dihitung per byte.
        let exact = "é".repeat(32); // 64 byte UTF-8
        assert!(normalize_keyboard(&json!({
            "inline_keyboard": [[{"text": "X", "callback_data": exact}]]
        }))
        .is_ok());
        let over = "é".repeat(33); // 66 byte
        assert!(normalize_keyboard(&json!({
            "inline_keyboard": [[{"text": "X", "callback_data": over}]]
        }))
        .is_err());
    }

    #[test]
    fn empty_button_text_rejected() {
        assert!(normalize_keyboard(&json!({
            "inline_keyboard": [[{"text": "   ", "callback_data": "x"}]]
        }))
        .is_err());
        assert!(normalize_keyboard(&json!({
            "keyboard": [["  "]]
        }))
        .is_err());
        assert!(normalize_keyboard(&json!({
            "inline_keyboard": [[{"callback_data": "x"}]]
        }))
        .is_err());
    }

    #[test]
    fn non_http_url_rejected() {
        for url in [
            "ftp://example.com",
            "example.com",
            "https://",
            "https:///path",
            "https://exa mple.com",
            "javascript:alert(1)",
        ] {
            assert!(
                normalize_keyboard(&json!({
                    "inline_keyboard": [[{"text": "X", "url": url}]]
                }))
                .is_err(),
                "url {url} harus ditolak"
            );
        }
        assert!(normalize_keyboard(&json!({
            "inline_keyboard": [[{"text": "X", "url": "http://localhost:8080/a?b=c"}]]
        }))
        .is_ok());
    }

    #[test]
    fn invalid_structure_rejected() {
        // Bukan objek.
        assert!(normalize_keyboard(&json!([])).is_err());
        assert!(normalize_keyboard(&json!("inline")).is_err());
        // Keduanya ada / tidak ada satupun.
        assert!(normalize_keyboard(&json!({
            "inline_keyboard": [[{"text": "A", "callback_data": "a"}]],
            "keyboard": [["A"]]
        }))
        .is_err());
        assert!(normalize_keyboard(&json!({"remove_keyboard": true})).is_err());
        // Baris kosong / tombol kosong / bukan array.
        assert!(normalize_keyboard(&json!({"inline_keyboard": []})).is_err());
        assert!(normalize_keyboard(&json!({"inline_keyboard": [[]]})).is_err());
        assert!(normalize_keyboard(&json!({"inline_keyboard": {"text": "A"}})).is_err());
        // Tombol inline tanpa aksi dan dengan aksi tak didukung.
        assert!(normalize_keyboard(&json!({
            "inline_keyboard": [[{"text": "A"}]]
        }))
        .is_err());
        let err = normalize_keyboard(&json!({
            "inline_keyboard": [[{"text": "A", "web_app": {"url": "https://example.com"}}]]
        }))
        .unwrap_err();
        assert!(err.to_string().contains("web_app"));
    }

    #[test]
    fn reply_keyboard_normalizes_buttons_and_keeps_options() {
        let out = normalize_keyboard(&json!({
            "keyboard": [[" Menu ", {"text": "Bantuan"}], [{"text": "Tutup"}]],
            "resize_keyboard": true,
            "one_time_keyboard": false,
            "input_field_placeholder": "Pilih menu"
        }))
        .unwrap();
        assert_eq!(out["keyboard"][0][0], json!({"text": "Menu"}));
        assert_eq!(out["keyboard"][0][1], json!({"text": "Bantuan"}));
        assert_eq!(out["resize_keyboard"], true);
        assert_eq!(out["one_time_keyboard"], false);
        assert_eq!(out["input_field_placeholder"], "Pilih menu");
        // Opsi bertipe salah ditolak.
        assert!(normalize_keyboard(&json!({
            "keyboard": [["A"]], "resize_keyboard": "ya"
        }))
        .is_err());
        // Field tombol reply selain text ditolak.
        assert!(normalize_keyboard(&json!({
            "keyboard": [[{"text": "A", "request_contact": true}]]
        }))
        .is_err());
    }

    #[test]
    fn optional_and_stored_helpers() {
        assert_eq!(normalize_optional_keyboard(None).unwrap(), None);
        assert_eq!(
            normalize_optional_keyboard(Some(&Value::Null)).unwrap(),
            None
        );
        assert!(normalize_optional_keyboard(Some(&json!({"keyboard": []}))).is_err());
        let stored = parse_stored_keyboard(Some(
            r#"{"inline_keyboard":[[{"text":"A","url":"https://example.com","callback_data":"x"}]]}"#,
        ))
        .unwrap();
        // Stored lama pun dinormalisasi (url menang).
        assert!(stored["inline_keyboard"][0][0].get("callback_data").is_none());
        assert_eq!(parse_stored_keyboard(None), None);
        assert_eq!(parse_stored_keyboard(Some("{rusak")), None);
        assert_eq!(parse_stored_keyboard(Some("  ")), None);
    }
}
