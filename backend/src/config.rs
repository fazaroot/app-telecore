//! Konfigurasi server.
//!
//! Dua cara membangun [`Config`]:
//! - [`Config::from_env`]: mode host/server (env `TELECORE_*`, `DATABASE_URL`,
//!   `RUST_LOG`) — perilaku lama, tidak berubah.
//! - [`Config::on_device`]: mode on-device (v1.5, backend di dalam APK):
//!   host `127.0.0.1`, database `<data_dir>/telecore.db`, file kunci
//!   enkripsi `<data_dir>/telecore.key`, API key + kunci enkripsi diteruskan
//!   eksplisit oleh pemanggil (JNI), bukan dari env/cwd.

use std::env;
use std::fmt;
use std::path::{Path, PathBuf};

/// Port default mode on-device.
pub const ON_DEVICE_PORT: u16 = 1945;
/// Nama file database SQLite di dalam data_dir (mode on-device).
pub const ON_DEVICE_DB_FILE: &str = "telecore.db";
/// Nama file kunci enkripsi di dalam data_dir (mode on-device) / cwd (host).
pub const KEY_FILE_NAME: &str = "telecore.key";

/// Konfigurasi runtime TeleCore backend.
#[derive(Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub database_url: String,
    /// API key untuk header `X-API-Key`. Kosong = semua /api/* ditolak (401).
    pub api_key: String,
    pub rust_log: String,
    /// Direktori data eksplisit (mode on-device). `None` pada mode host:
    /// path database mengikuti `DATABASE_URL` dan file kunci di cwd.
    pub data_dir: Option<PathBuf>,
    /// Kunci enkripsi eksplisit (hex 64 karakter atau base64 44 karakter).
    /// `None` = muat/generate dari file kunci ([`Config::key_file_path`]).
    /// Nilai ini secret: tidak pernah ditulis ke log/debug.
    pub encryption_key: Option<String>,
}

// Debug manual: api_key dan encryption_key TIDAK PERNAH tampil utuh.
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database_url", &self.database_url)
            .field(
                "api_key",
                &if self.api_key.is_empty() { "<kosong>" } else { "****" },
            )
            .field("rust_log", &self.rust_log)
            .field("data_dir", &self.data_dir)
            .field(
                "encryption_key",
                &if self.encryption_key.is_some() {
                    "Some(****)"
                } else {
                    "None"
                },
            )
            .finish()
    }
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let host = env::var("TELECORE_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
        let port: u16 = env::var("TELECORE_PORT")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(8080);
        let database_url =
            env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite:telecore.db".to_string());
        let api_key = env::var("TELECORE_API_KEY").unwrap_or_default();
        if api_key.is_empty() {
            tracing::warn!(
                "TELECORE_API_KEY tidak diset — semua endpoint /api/* akan menolak request (401). \
                 Set env ini untuk mengaktifkan API."
            );
        }
        let rust_log = env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string());
        let encryption_key = env::var("TELECORE_ENCRYPTION_KEY")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        Ok(Self {
            host,
            port,
            database_url,
            api_key,
            rust_log,
            data_dir: None,
            encryption_key,
        })
    }

    /// Konfigurasi eksplisit mode on-device (backend lokal di dalam APK).
    ///
    /// - host selalu `127.0.0.1` (hanya loopback, tidak diekspos ke LAN),
    /// - database `<data_dir>/telecore.db`,
    /// - file kunci enkripsi `<data_dir>/telecore.key` (bukan cwd),
    /// - `api_key` dan `encryption_key` diteruskan eksplisit oleh pemanggil;
    ///   `encryption_key = None` berarti muat/generate dari file kunci.
    pub fn on_device(
        data_dir: impl Into<PathBuf>,
        port: u16,
        api_key: String,
        encryption_key: Option<String>,
    ) -> Self {
        let data_dir = data_dir.into();
        let database_url = format!("sqlite:{}", data_dir.join(ON_DEVICE_DB_FILE).display());
        Self {
            host: "127.0.0.1".to_string(),
            port,
            database_url,
            api_key,
            rust_log: "info".to_string(),
            data_dir: Some(data_dir),
            encryption_key: encryption_key
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty()),
        }
    }

    /// Path file SQLite dari DATABASE_URL (`sqlite:path` / `sqlite://path` / `sqlite::memory:`).
    pub fn db_path(&self) -> String {
        db_path_from_url(&self.database_url)
    }

    /// Path file kunci enkripsi: `<data_dir>/telecore.key` pada mode
    /// on-device, `telecore.key` di cwd pada mode host (perilaku lama).
    pub fn key_file_path(&self) -> PathBuf {
        match &self.data_dir {
            Some(dir) => dir.join(KEY_FILE_NAME),
            None => PathBuf::from(KEY_FILE_NAME),
        }
    }

    /// Direktori data eksplisit bila ada (mode on-device).
    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }
}

/// Ambil path file dari URL SQLite.
pub fn db_path_from_url(url: &str) -> String {
    let s = url.strip_prefix("sqlite:").unwrap_or(url);
    let s = s.strip_prefix("//").unwrap_or(s);
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_path_parsing() {
        assert_eq!(db_path_from_url("sqlite:telecore.db"), "telecore.db");
        assert_eq!(db_path_from_url("sqlite:/tmp/x.db"), "/tmp/x.db");
        assert_eq!(db_path_from_url("sqlite://telecore.db"), "telecore.db");
        assert_eq!(db_path_from_url("sqlite::memory:"), ":memory:");
    }

    #[test]
    fn on_device_config_uses_explicit_data_dir() {
        let dir = PathBuf::from("/data/user/0/com.telecore.app/files/telecore");
        let cfg = Config::on_device(
            dir.clone(),
            ON_DEVICE_PORT,
            "api-key-uji".to_string(),
            Some("ab".repeat(32)),
        );
        assert_eq!(cfg.host, "127.0.0.1");
        assert_eq!(cfg.port, 1945);
        assert_eq!(cfg.db_path(), dir.join("telecore.db").display().to_string());
        assert_eq!(cfg.key_file_path(), dir.join("telecore.key"));
        assert_eq!(cfg.data_dir(), Some(dir.as_path()));
        assert_eq!(cfg.api_key, "api-key-uji");
        assert!(cfg.encryption_key.is_some());
    }

    #[test]
    fn on_device_empty_encryption_key_becomes_none() {
        let cfg = Config::on_device("/tmp/telecore-uji", 1945, "k".to_string(), Some("  ".into()));
        assert_eq!(cfg.encryption_key, None);
        let cfg = Config::on_device("/tmp/telecore-uji", 1945, "k".to_string(), None);
        assert_eq!(cfg.encryption_key, None);
    }

    #[test]
    fn debug_redacts_secrets() {
        let cfg = Config::on_device(
            "/tmp/telecore-uji",
            1945,
            "api-key-sangat-rahasia".to_string(),
            Some("cd".repeat(32)),
        );
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("api-key-sangat-rahasia"));
        assert!(!dbg.contains(&"cd".repeat(32)));
    }
}
