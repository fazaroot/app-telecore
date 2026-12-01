//! Test host mode on-device (v1.5): config eksplisit dengan data_dir,
//! start server di port ephemeral, GET /api/health, stop bersih, lalu
//! start/stop kedua dalam proses yang sama tidak panic.
//!
//! Test ini tidak membutuhkan jaringan Telegram: database kosong berarti
//! tidak ada bot aktif yang di-polling, dan health hanya menyentuh SQLite
//! lokal.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

use telecore_backend::config::Config;
use telecore_backend::start_server;

fn temp_data_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "telecore-on-device-test-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn http_get_health(addr: SocketAddr) -> String {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .expect("koneksi ke server uji gagal");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(b"GET /api/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

fn assert_port_closed(addr: SocketAddr) {
    // Beri jeda singkat: socket listener ditutup saat task serve selesai,
    // yang sudah ditunggu oleh stop(); koneksi baru harus ditolak.
    for _ in 0..20 {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("port {addr} masih terbuka setelah stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_device_start_health_stop_twice() {
    let data_dir = temp_data_dir("twice");

    // Start pertama: port 0 = ephemeral, kunci enkripsi dari file di
    // data_dir (None = muat/generate <data_dir>/telecore.key).
    let config = Config::on_device(data_dir.clone(), 0, "api-key-uji".to_string(), None);
    assert_eq!(config.host, "127.0.0.1");
    assert_eq!(
        config.db_path(),
        data_dir.join("telecore.db").display().to_string()
    );
    assert_eq!(config.key_file_path(), data_dir.join("telecore.key"));

    let handle = start_server(config).await.expect("start pertama gagal");
    let addr = handle.local_addr();
    assert_ne!(addr.port(), 0, "port ephemeral harus terisi");
    assert!(handle.is_running());

    let response = http_get_health(addr);
    assert!(
        response.contains("200"),
        "health harus 200, dapat: {response}"
    );
    assert!(response.contains("\"status\""), "body health: {response}");

    // Database dan file kunci benar-benar di dalam data_dir.
    assert!(data_dir.join("telecore.db").exists());
    assert!(data_dir.join("telecore.key").exists());

    handle.stop().await.expect("stop pertama gagal");
    assert_port_closed(addr);

    // Start kedua dalam proses yang sama (data_dir sama): tidak panic,
    // tracing tidak diinisialisasi ulang, kunci lama dimuat dari file.
    let config = Config::on_device(data_dir.clone(), 0, "api-key-uji".to_string(), None);
    let handle = start_server(config).await.expect("start kedua gagal");
    let addr2 = handle.local_addr();
    let response = http_get_health(addr2);
    assert!(
        response.contains("200"),
        "health kedua harus 200, dapat: {response}"
    );
    handle.stop().await.expect("stop kedua gagal");
    assert_port_closed(addr2);

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_device_explicit_encryption_key_skips_key_file() {
    let data_dir = temp_data_dir("explicit-key");
    let config = Config::on_device(
        data_dir.clone(),
        0,
        "api-key-uji".to_string(),
        Some("ab".repeat(32)),
    );
    let handle = start_server(config).await.expect("start gagal");
    let response = http_get_health(handle.local_addr());
    assert!(response.contains("200"), "health: {response}");
    // Kunci eksplisit: file kunci tidak dibuat.
    assert!(!data_dir.join("telecore.key").exists());
    handle.stop().await.expect("stop gagal");
    let _ = std::fs::remove_dir_all(&data_dir);
}
