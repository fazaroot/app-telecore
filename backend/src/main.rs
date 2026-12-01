//! TeleCore backend — binary host.
//!
//! Tipis: konfigurasi dari env lalu jalankan server library sampai
//! Ctrl+C/SIGTERM. Mode on-device (v1.5) memakai API library yang sama
//! lewat JNI, bukan binary ini.

use telecore_backend::config::Config;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = Config::from_env()?;
    telecore_backend::run_server(config).await
}
