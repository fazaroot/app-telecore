//! TeleCore backend — Telegram Bot Control Center.
//!
//! Crate ini dipakai dua cara:
//! - Binary host `telecore-backend` (`main.rs` tipis): konfigurasi dari
//!   env, berjalan di server/PC/Termux, berhenti via Ctrl+C/SIGTERM.
//! - Library on-device (v1.5): [`start_server`] dengan
//!   [`config::Config::on_device`] menjalankan server yang sama di
//!   `127.0.0.1` dari dalam APK lewat JNI Android (`jni_android`).
//!
//! [`start_server`] mengembalikan [`ServerHandle`]; [`ServerHandle::stop`]
//! melakukan graceful shutdown HTTP lalu menghentikan polling, scheduler,
//! dan watchdog. Start/stop berulang dalam proses yang sama aman:
//! subscriber tracing dipasang sekali, sink log diganti per start, dan
//! semua state lain (pool, token shutdown, PollingManager) dibuat baru
//! untuk setiap start.

pub mod api;
pub mod automation;
pub mod bot;
pub mod config;
pub mod db;
pub mod error;
pub mod logging;
pub mod middleware;
pub mod models;
pub mod scheduler;
pub mod security;
pub mod services;
pub mod shutdown;
pub mod state;
pub mod websocket;

#[cfg(target_os = "android")]
pub mod jni_android;

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use bot::telegram::TelegramClient;
use config::Config;
use logging::{LogLayer, LogSink, SharedLogSink};
use security::Crypto;
use shutdown::ShutdownToken;
use state::AppState;
use websocket::Hub;

/// Batas tunggu graceful shutdown per komponen sebelum task di-abort.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

static TRACING_INIT: Once = Once::new();
static SHARED_LOG_SINK: OnceLock<SharedLogSink> = OnceLock::new();

fn shared_log_sink() -> &'static SharedLogSink {
    SHARED_LOG_SINK.get_or_init(SharedLogSink::new)
}

/// Pasang subscriber tracing global tepat sekali per proses.
///
/// Start berikutnya memakai subscriber yang sama (filter `rust_log` dari
/// start pertama); sink log diganti per start lewat [`SharedLogSink`]
/// agar log tidak bocor ke state start sebelumnya. `try_init` membuat
/// pemanggilan ini tidak panic bila subscriber lain sudah terpasang
/// (mis. oleh test harness).
fn init_tracing_once(rust_log: &str) {
    TRACING_INIT.call_once(|| {
        let filter = tracing_subscriber::EnvFilter::try_new(rust_log)
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
        let _ = tracing_subscriber::registry()
            .with(filter)
            .with(tracing_subscriber::fmt::layer())
            .with(LogLayer::with_shared_sink(shared_log_sink().clone()))
            .try_init();
    });
}

/// Handle server yang sedang berjalan. `stop` mengonsumsi handle.
pub struct ServerHandle {
    local_addr: SocketAddr,
    state: AppState,
    shutdown: ShutdownToken,
    server_task: JoinHandle<anyhow::Result<()>>,
    scheduler_task: JoinHandle<()>,
    watchdog_task: JoinHandle<()>,
    log_sink: Arc<LogSink>,
}

impl ServerHandle {
    /// Alamat bind aktual (berguna bila port konfigurasi 0/ephemeral).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Apakah task HTTP masih berjalan.
    pub fn is_running(&self) -> bool {
        !self.server_task.is_finished()
    }

    /// Graceful shutdown: hentikan penerimaan HTTP, tunggu request yang
    /// sedang jalan, hentikan scheduler/watchdog/polling, tutup pool DB.
    /// Setiap komponen diberi batas [`STOP_TIMEOUT`] lalu di-abort agar
    /// stop tidak pernah menggantung selamanya.
    pub async fn stop(self) -> anyhow::Result<()> {
        let Self {
            state,
            shutdown,
            server_task,
            scheduler_task,
            watchdog_task,
            log_sink,
            ..
        } = self;

        shutdown.cancel();

        let mut result: anyhow::Result<()> = Ok(());
        let server_abort = server_task.abort_handle();
        match tokio::time::timeout(STOP_TIMEOUT, server_task).await {
            Ok(Ok(serve_result)) => result = serve_result,
            Ok(Err(join_err)) => {
                result = Err(anyhow::anyhow!("task server gagal: {join_err}"));
            }
            Err(_) => {
                tracing::warn!("Graceful shutdown HTTP melewati batas waktu; server di-abort.");
                server_abort.abort();
            }
        }

        stop_task(scheduler_task, "scheduler").await;
        stop_task(watchdog_task, "watchdog").await;

        state.polling.stop_all().await;
        state.pool.close().await;
        shared_log_sink().clear_if_same(&log_sink);
        tracing::info!("TeleCore backend berhenti.");
        result
    }
}

async fn stop_task(task: JoinHandle<()>, name: &str) {
    let abort = task.abort_handle();
    match tokio::time::timeout(STOP_TIMEOUT, task).await {
        Ok(Ok(())) => {}
        Ok(Err(join_err)) => {
            if !join_err.is_cancelled() {
                tracing::warn!("Task {name} berakhir dengan error: {join_err}");
            }
        }
        Err(_) => {
            tracing::warn!("Task {name} tidak berhenti dalam batas waktu; di-abort.");
            abort.abort();
        }
    }
}

/// Jalankan server dengan konfigurasi eksplisit dan kembalikan handle-nya.
///
/// Urutan start sama dengan binary host lama: tracing, crypto, restore
/// tertunda, pool+migrasi, scheduler, watchdog, polling bot aktif, bind,
/// serve. Port `0` berarti ephemeral (lihat [`ServerHandle::local_addr`]).
pub async fn start_server(config: Config) -> anyhow::Result<ServerHandle> {
    if let Some(dir) = config.data_dir() {
        std::fs::create_dir_all(dir)?;
    }

    // Infrastruktur live logs dibuat sebelum subscriber tracing agar layer
    // log memakai handle yang sama dengan AppState (sink dipasang ke
    // sink bersama; subscriber global hanya dipasang sekali).
    let (log_tx, _log_rx) = broadcast::channel(state::LOG_BUFFER_CAPACITY);
    let log_ring = Arc::new(Mutex::new(VecDeque::new()));
    let hub = Hub::new();
    let log_sink = shared_log_sink().set(LogSink::new(
        log_tx.clone(),
        log_ring.clone(),
        hub.clone(),
    ));
    init_tracing_once(&config.rust_log);

    let start = start_inner(config, log_tx, log_ring, hub, log_sink.clone()).await;
    if start.is_err() {
        shared_log_sink().clear_if_same(&log_sink);
    }
    start
}

async fn start_inner(
    config: Config,
    log_tx: broadcast::Sender<String>,
    log_ring: Arc<Mutex<VecDeque<String>>>,
    hub: Hub,
    log_sink: Arc<LogSink>,
) -> anyhow::Result<ServerHandle> {
    let crypto = Arc::new(Crypto::load_or_generate_with(
        config.encryption_key.as_deref(),
        &config.key_file_path(),
    )?);

    // Terapkan restore backup yang tertunda SEBELUM pool dibuka.
    db::apply_pending_restore(&config.db_path())?;

    let pool = db::init_pool(&config.database_url).await?;
    tracing::info!("Database siap: {}", config.db_path());

    let telegram = TelegramClient::new()?;
    let state = AppState::new_with_log(
        pool,
        config.clone(),
        crypto,
        telegram,
        hub,
        log_tx,
        log_ring,
    );

    // Bind dulu sebelum task background jalan: bila bind gagal,
    // start gagal bersih tanpa task/pool yang tertinggal.
    let addr: SocketAddr = match format!("{}:{}", config.host, config.port).parse() {
        Ok(addr) => addr,
        Err(e) => {
            state.pool.close().await;
            return Err(e.into());
        }
    };
    let listener = match TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(e) => {
            state.pool.close().await;
            return Err(e.into());
        }
    };
    let local_addr = listener.local_addr()?;

    let shutdown = ShutdownToken::new();

    // Scheduler: loop tiap 10 detik.
    let scheduler_task = tokio::spawn(scheduler::scheduler_loop(
        state.clone(),
        shutdown.clone(),
    ));

    // Watchdog (v1.2): cek getMe tiap interval (default 5 menit).
    let watchdog_task = tokio::spawn(services::watchdog::watchdog_loop(
        state.clone(),
        shutdown.clone(),
    ));

    // Long polling untuk bot aktif (polling_enabled, bukan webhook).
    bot::start_polling_for_active_bots(&state).await;

    let app = api::build_router(state.clone());
    tracing::info!("TeleCore backend berjalan di http://{local_addr} (health: /api/health)");

    let serve_shutdown = shutdown.clone();
    let server_task = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move { serve_shutdown.cancelled().await })
        .await?;
        Ok::<(), anyhow::Error>(())
    });

    Ok(ServerHandle {
        local_addr,
        state,
        shutdown,
        server_task,
        scheduler_task,
        watchdog_task,
        log_sink,
    })
}

/// Jalankan server sampai Ctrl+C/SIGTERM, lalu graceful shutdown.
/// Dipakai binary host; perilaku sama dengan `main.rs` lama.
pub async fn run_server(config: Config) -> anyhow::Result<()> {
    let handle = start_server(config).await?;
    shutdown_signal().await;
    handle.stop().await
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("gagal memasang handler Ctrl+C");
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("gagal memasang handler SIGTERM")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("Sinyal shutdown diterima, menghentikan server...");
}
