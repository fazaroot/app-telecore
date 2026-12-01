//! Token shutdown kooperatif untuk task background (scheduler, watchdog,
//! HTTP graceful shutdown).
//!
//! Berbasis `tokio::sync::watch`: satu token dibagikan ke semua loop,
//! `cancel()` membangunkan semua penunggu sekaligus. Setiap
//! `start_server` membuat token baru, jadi tidak ada state global yang
//! bocor antar-start.

use tokio::sync::watch;

/// Token shutdown yang bisa di-clone ke banyak task.
#[derive(Clone)]
pub struct ShutdownToken {
    tx: watch::Sender<bool>,
    rx: watch::Receiver<bool>,
}

impl ShutdownToken {
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self { tx, rx }
    }

    /// Minta semua task berhenti. Idempoten.
    pub fn cancel(&self) {
        let _ = self.tx.send(true);
    }

    /// Apakah shutdown sudah diminta.
    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }

    /// Tunggu sampai shutdown diminta. Aman dipanggil berkali-kali dan
    /// dari banyak task sekaligus.
    pub async fn cancelled(&self) {
        let mut rx = self.rx.clone();
        loop {
            if *rx.borrow() {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }
}

impl Default for ShutdownToken {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancel_wakes_waiters_and_is_idempotent() {
        let token = ShutdownToken::new();
        assert!(!token.is_cancelled());
        let waiter = token.clone();
        let handle = tokio::spawn(async move { waiter.cancelled().await });
        token.cancel();
        token.cancel();
        assert!(token.is_cancelled());
        tokio::time::timeout(std::time::Duration::from_secs(2), handle)
            .await
            .expect("waiter harus bangun setelah cancel")
            .unwrap();
        // cancelled() setelah cancel langsung kembali.
        token.cancelled().await;
    }
}
