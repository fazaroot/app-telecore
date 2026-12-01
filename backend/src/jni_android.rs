//! JNI Android untuk mode on-device (v1.5).
//!
//! Kelas Java: `com.telecore.app.TeleCoreBackendNative` dengan method
//! native instance:
//! - `nativeStart(String dataDir, int port, String apiKey, String encryptionKey) -> boolean`
//! - `nativeStop() -> void`
//! - `nativeIsRunning() -> boolean`
//! - `nativeLastError() -> String` (string kosong bila tidak ada error)
//!
//! Server berjalan di thread khusus dengan runtime Tokio sendiri.
//! Start/stop thread-safe lewat satu `Mutex` global; start kedua saat
//! server berjalan ditolak (return false + lastError). Semua pesan error
//! yang menyeberang ke Java disanitasi dengan redaksi yang sama seperti
//! log/API (`security::redact`), termasuk redaksi persis apiKey dan
//! encryptionKey yang diteruskan pemanggil — tidak ada secret yang bocor.
//!
//! Modul ini hanya dikompilasi untuk `target_os = "android"`.

use std::net::SocketAddr;
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;

use jni::objects::{JObject, JString};
use jni::sys::{jboolean, jint};
use jni::JNIEnv;
use tokio::sync::oneshot;

use crate::config::{Config, ON_DEVICE_PORT};
use crate::security::redact::{redact_known_secret, redact_secrets};

struct RunningServer {
    stop_tx: oneshot::Sender<()>,
    thread: JoinHandle<()>,
    #[allow(dead_code)]
    local_addr: SocketAddr,
}

#[derive(Default)]
struct JniState {
    running: Option<RunningServer>,
    last_error: Option<String>,
}

fn state() -> &'static Mutex<JniState> {
    static STATE: OnceLock<Mutex<JniState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(JniState::default()))
}

/// Sanitasi pesan error sebelum disimpan/dikembalikan ke Java.
fn sanitize_error(message: &str, api_key: &str, encryption_key: &str) -> String {
    let mut out = redact_known_secret(message, api_key);
    out = redact_known_secret(&out, encryption_key);
    redact_secrets(&out)
}

fn set_error(st: &mut JniState, message: String) {
    st.last_error = Some(message);
}

/// Buang server yang thread-nya sudah selesai sendiri (mis. panic) agar
/// status tidak menggantung sebagai "berjalan".
fn reap_finished(st: &mut JniState) {
    let finished = st
        .running
        .as_ref()
        .map(|r| r.thread.is_finished())
        .unwrap_or(false);
    if finished {
        if let Some(running) = st.running.take() {
            let _ = running.thread.join();
        }
        if st.last_error.is_none() {
            set_error(st, "server berhenti tak terduga".to_string());
        }
    }
}

fn start_impl(
    data_dir: String,
    port: jint,
    api_key: String,
    encryption_key: String,
) -> bool {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    reap_finished(&mut st);
    if st.running.is_some() {
        set_error(&mut st, "TeleCore backend sudah berjalan".to_string());
        return false;
    }
    if data_dir.trim().is_empty() {
        set_error(&mut st, "dataDir kosong".to_string());
        return false;
    }
    let port_u16 = if port <= 0 {
        ON_DEVICE_PORT
    } else if port > u16::MAX as jint {
        set_error(&mut st, format!("port tidak valid: {port}"));
        return false;
    } else {
        port as u16
    };

    let config = Config::on_device(
        data_dir,
        port_u16,
        api_key.clone(),
        Some(encryption_key.clone()),
    );
    let (ready_tx, ready_rx) = mpsc::channel::<Result<SocketAddr, String>>();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let err_api_key = api_key.clone();
    let err_encryption_key = encryption_key.clone();

    let thread = std::thread::Builder::new()
        .name("telecore-backend".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = ready_tx.send(Err(sanitize_error(
                        &format!("gagal membuat runtime: {e}"),
                        &err_api_key,
                        &err_encryption_key,
                    )));
                    return;
                }
            };
            runtime.block_on(async move {
                match crate::start_server(config).await {
                    Ok(handle) => {
                        let _ = ready_tx.send(Ok(handle.local_addr()));
                        let _ = stop_rx.await;
                        let _ = handle.stop().await;
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(sanitize_error(
                            &format!("{e:#}"),
                            &err_api_key,
                            &err_encryption_key,
                        )));
                    }
                }
            });
        });

    let thread = match thread {
        Ok(t) => t,
        Err(e) => {
            set_error(
                &mut st,
                sanitize_error(&format!("gagal memulai thread server: {e}"), &api_key, &encryption_key),
            );
            return false;
        }
    };

    match ready_rx.recv() {
        Ok(Ok(local_addr)) => {
            st.running = Some(RunningServer {
                stop_tx,
                thread,
                local_addr,
            });
            st.last_error = None;
            true
        }
        Ok(Err(message)) => {
            let _ = thread.join();
            set_error(&mut st, message);
            false
        }
        Err(_) => {
            let _ = thread.join();
            set_error(&mut st, "server gagal start tanpa pesan error".to_string());
            false
        }
    }
}

fn stop_impl() -> bool {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    reap_finished(&mut st);
    let Some(running) = st.running.take() else {
        return false;
    };
    let _ = running.stop_tx.send(());
    // Lock ditahan selama join agar start tidak balapan dengan stop;
    // thread server tidak membutuhkan lock ini untuk berhenti.
    match running.thread.join() {
        Ok(()) => {
            st.last_error = None;
            true
        }
        Err(_) => {
            set_error(&mut st, "thread server panic saat berhenti".to_string());
            false
        }
    }
}

fn is_running_impl() -> bool {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    reap_finished(&mut st);
    st.running.is_some()
}

fn last_error_impl() -> String {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.last_error.clone().unwrap_or_default()
}

fn jstring_to_string(env: &mut JNIEnv, value: &JString) -> String {
    if value.as_raw().is_null() {
        return String::new();
    }
    match env.get_string(value) {
        Ok(java_str) => java_str.into(),
        Err(_) => String::new(),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_telecore_app_TeleCoreBackendNative_nativeStart<'local>(
    mut env: JNIEnv<'local>,
    _this: JObject<'local>,
    data_dir: JString<'local>,
    port: jint,
    api_key: JString<'local>,
    encryption_key: JString<'local>,
) -> jboolean {
    let data_dir = jstring_to_string(&mut env, &data_dir);
    let api_key = jstring_to_string(&mut env, &api_key);
    let encryption_key = jstring_to_string(&mut env, &encryption_key);
    let result = std::panic::catch_unwind(|| start_impl(data_dir, port, api_key, encryption_key));
    match result {
        Ok(true) => jni::sys::JNI_TRUE,
        Ok(false) => jni::sys::JNI_FALSE,
        Err(_) => {
            if let Ok(mut st) = state().lock() {
                set_error(&mut st, "kesalahan internal saat start".to_string());
            }
            jni::sys::JNI_FALSE
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_telecore_app_TeleCoreBackendNative_nativeStop<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
) {
    // Kontrak Java: void. Kegagalan stop dicatat ke lastError.
    if std::panic::catch_unwind(stop_impl).is_err() {
        if let Ok(mut st) = state().lock() {
            set_error(&mut st, "kesalahan internal saat stop".to_string());
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_telecore_app_TeleCoreBackendNative_nativeIsRunning<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
) -> jboolean {
    match std::panic::catch_unwind(is_running_impl) {
        Ok(true) => jni::sys::JNI_TRUE,
        _ => jni::sys::JNI_FALSE,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_telecore_app_TeleCoreBackendNative_nativeLastError<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
) -> JString<'local> {
    let message = std::panic::catch_unwind(last_error_impl).unwrap_or_default();
    match env.new_string(message) {
        Ok(s) => s,
        Err(_) => JString::from(jni::objects::JObject::null()),
    }
}
