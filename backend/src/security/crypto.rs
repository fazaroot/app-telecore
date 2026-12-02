//! Enkripsi token bot dengan AES-256-GCM.
//!
//! - Kunci eksplisit: hex 64 karakter ATAU base64 44 karakter (32 byte),
//!   dari env `TELECORE_ENCRYPTION_KEY` (mode host) atau diteruskan
//!   eksplisit oleh pemanggil (mode on-device/JNI).
//! - Tanpa kunci eksplisit, kunci dimuat dari file kunci bila sudah ada,
//!   atau digenerate sekali lalu disimpan ke file kunci mode 0600.
//!   Mode host: `telecore.key` di cwd. Mode on-device:
//!   `<data_dir>/telecore.key` (lihat [`Crypto::load_or_generate_with`]).
//! - Format ciphertext tidak berubah: base64(nonce 12 byte || ciphertext+tag).
//! - Token TIDAK PERNAH dikembalikan lengkap via API; gunakan
//!   [`Crypto::mask_token`] untuk tampilan (hanya 4 karakter terakhir).

use aes_gcm::{
    aead::{Aead, OsRng},
    Aes256Gcm, KeyInit, Nonce,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use rand::RngCore;
use std::fs;
use std::path::Path;

const KEY_FILE: &str = "telecore.key";

pub struct Crypto {
    cipher: Aes256Gcm,
    /// Byte kunci mentah, disimpan hanya untuk migrasi data (paket
    /// .telecore-migration membawa kunci sumber agar secret bisa
    /// ditransformasi ke kunci tujuan). TIDAK PERNAH diekspos lewat
    /// API/log/Debug — akses hanya crate-private via [`Crypto::key_bytes`].
    key: [u8; 32],
}

impl Crypto {
    pub fn from_key_bytes(key: [u8; 32]) -> Self {
        Self {
            cipher: Aes256Gcm::new(&key.into()),
            key,
        }
    }

    /// Byte kunci enkripsi (crate-private, hanya untuk migrasi data).
    /// Pemanggil wajib memperlakukannya sebagai secret: tidak boleh
    /// ditulis ke log, respons API, atau pesan error.
    pub(crate) fn key_bytes(&self) -> [u8; 32] {
        self.key
    }

    /// Muat kunci dari env, atau muat/generate file `telecore.key` di cwd.
    /// Jalur host lama; mode on-device memakai [`Crypto::load_or_generate_with`].
    pub fn load_or_generate() -> anyhow::Result<Self> {
        let explicit = std::env::var("TELECORE_ENCRYPTION_KEY")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        Self::load_or_generate_with(explicit.as_deref(), Path::new(KEY_FILE))
    }

    /// Bangun Crypto dari kunci eksplisit dan/atau file kunci.
    ///
    /// - `explicit` terisi (hex 64 / base64 44) => kunci itu yang dipakai,
    ///   file tidak disentuh.
    /// - `explicit` kosong/None => bila `key_file` ada, kunci dimuat darinya;
    ///   bila belum ada, kunci baru digenerate dan disimpan ke `key_file`
    ///   (mode 0600 di Unix). Format enkripsi tidak berubah.
    pub fn load_or_generate_with(
        explicit: Option<&str>,
        key_file: &Path,
    ) -> anyhow::Result<Self> {
        if let Some(raw) = explicit {
            let raw = raw.trim();
            if !raw.is_empty() {
                return Self::from_key_value(raw);
            }
        }
        if key_file.exists() {
            let raw = fs::read_to_string(key_file)?;
            let raw = raw.trim();
            if raw.is_empty() {
                anyhow::bail!("file kunci enkripsi kosong: {}", key_file.display());
            }
            return Self::from_key_value(raw);
        }
        let mut key = [0u8; 32];
        OsRng.fill_bytes(&mut key);
        let hex_key = hex::encode(key);
        if let Some(parent) = key_file.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        fs::write(key_file, &hex_key)?;
        set_key_file_permissions(key_file)?;
        tracing::warn!(
            "Kunci enkripsi baru digenerate dan disimpan ke {} (mode 0600). \
             BACKUP file ini; tanpanya token bot terenkripsi tidak bisa \
             didekripsi lagi.",
            key_file.display()
        );
        Ok(Self::from_key_bytes(key))
    }

    /// Bangun Crypto dari nilai kunci eksplisit (hex 64 karakter atau
    /// base64 44 karakter, 32 byte). Pesan error tidak memuat nilai kunci.
    pub fn from_key_value(raw: &str) -> anyhow::Result<Self> {
        // Coba hex 64 karakter dulu.
        if raw.len() == 64 {
            if let Ok(bytes) = hex::decode(raw) {
                if bytes.len() == 32 {
                    let key: [u8; 32] = bytes.try_into().unwrap();
                    return Ok(Self::from_key_bytes(key));
                }
            }
        }
        // Lalu base64 (44 karakter untuk 32 byte).
        if let Ok(bytes) = BASE64.decode(raw) {
            if bytes.len() == 32 {
                let key: [u8; 32] = bytes.try_into().unwrap();
                return Ok(Self::from_key_bytes(key));
            }
        }
        anyhow::bail!(
            "kunci enkripsi tidak valid: harus hex 64 karakter atau base64 44 karakter (32 byte)"
        )
    }

    pub fn encrypt(&self, plaintext: &str) -> anyhow::Result<String> {
        let mut nonce_bytes = [0u8; 12];
        OsRng.fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = self
            .cipher
            .encrypt(nonce, plaintext.as_bytes())
            .map_err(|e| anyhow::anyhow!("enkripsi gagal: {e}"))?;
        let mut out = nonce_bytes.to_vec();
        out.extend_from_slice(&ciphertext);
        Ok(BASE64.encode(out))
    }

    pub fn decrypt(&self, encoded: &str) -> anyhow::Result<String> {
        let bytes = BASE64.decode(encoded)?;
        if bytes.len() < 12 {
            anyhow::bail!("ciphertext terlalu pendek");
        }
        let (nonce_bytes, ciphertext) = bytes.split_at(12);
        let nonce = Nonce::from_slice(nonce_bytes);
        let plain = self
            .cipher
            .decrypt(nonce, ciphertext)
            .map_err(|e| anyhow::anyhow!("dekripsi gagal (kunci salah atau data rusak): {e}"))?;
        Ok(String::from_utf8(plain)?)
    }

    /// Masking token: hanya 4 karakter terakhir yang tampil, mis. "****abcd".
    pub fn mask_token(token: &str) -> String {
        let tail: String = token.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        if token.chars().count() <= 4 {
            "****".to_string()
        } else {
            format!("****{tail}")
        }
    }
}

fn set_key_file_permissions(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Hash PIN admin: SHA-256(salt || pin), salt berupa hex acak 16 byte.
/// Disimpan sebagai (hash_hex, salt_hex) di `app_settings`.
pub fn hash_pin(pin: &str, salt_hex: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(salt_hex.as_bytes());
    hasher.update(pin.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn generate_salt_hex() -> String {
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    hex::encode(salt)
}

/// Enkripsi backup dengan passphrase: kunci = SHA-256(passphrase).
/// Format sama seperti Crypto: base64(nonce || ciphertext).
pub fn encrypt_with_passphrase(passphrase: &str, plaintext: &[u8]) -> anyhow::Result<String> {
    use sha2::{Digest, Sha256};
    let key = Sha256::digest(passphrase.as_bytes());
    let crypto = Crypto::from_key_bytes(key.into());
    // Reuse logika encrypt dengan input biner melalui helper string tidak aman
    // untuk data biner, jadi enkripsi di sini langsung.
    let mut nonce_bytes = [0u8; 12];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = crypto
        .cipher
        .encrypt(nonce, plaintext)
        .map_err(|e| anyhow::anyhow!("enkripsi backup gagal: {e}"))?;
    let mut out = nonce_bytes.to_vec();
    out.extend_from_slice(&ciphertext);
    Ok(BASE64.encode(out))
}

pub fn decrypt_with_passphrase(passphrase: &str, encoded: &str) -> anyhow::Result<Vec<u8>> {
    use sha2::{Digest, Sha256};
    let key = Sha256::digest(passphrase.as_bytes());
    let crypto = Crypto::from_key_bytes(key.into());
    let bytes = BASE64.decode(encoded)?;
    if bytes.len() < 12 {
        anyhow::bail!("ciphertext backup terlalu pendek");
    }
    let (nonce_bytes, ciphertext) = bytes.split_at(12);
    let nonce = Nonce::from_slice(nonce_bytes);
    let plain = crypto
        .cipher
        .decrypt(nonce, ciphertext)
        .map_err(|e| anyhow::anyhow!("dekripsi backup gagal (passphrase salah atau file rusak): {e}"))?;
    Ok(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypt_decrypt_round_trip() {
        let crypto = Crypto::from_key_bytes([7u8; 32]);
        let token = "123456:ABC-DEF1234ghIkl-zyx57W2v1u123ew11";
        let enc = crypto.encrypt(token).unwrap();
        assert_ne!(enc, token);
        assert_eq!(crypto.decrypt(&enc).unwrap(), token);
        // Nonce acak: dua enkripsi plaintext sama menghasilkan ciphertext beda.
        assert_ne!(crypto.encrypt(token).unwrap(), enc);
    }

    #[test]
    fn decrypt_with_wrong_key_fails() {
        let a = Crypto::from_key_bytes([1u8; 32]);
        let b = Crypto::from_key_bytes([2u8; 32]);
        let enc = a.encrypt("secret").unwrap();
        assert!(b.decrypt(&enc).is_err());
    }

    #[test]
    fn mask_token_shows_only_last_four() {
        assert_eq!(Crypto::mask_token("123456:ABC-DEF1234ghIkl-zyx57W2v1u123ew11"), "****ew11");
        assert_eq!(Crypto::mask_token("abcd"), "****");
        assert_eq!(Crypto::mask_token(""), "****");
    }

    #[test]
    fn passphrase_round_trip() {
        let data = b"SQLite format 3\0-- fake db bytes";
        let enc = encrypt_with_passphrase("passphrase-rahasia", data).unwrap();
        let dec = decrypt_with_passphrase("passphrase-rahasia", &enc).unwrap();
        assert_eq!(dec, data);
        assert!(decrypt_with_passphrase("passphrase-salah", &enc).is_err());
    }

    fn temp_key_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "telecore-crypto-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn explicit_key_value_round_trip_and_invalid_rejected() {
        let hex_key = "ab".repeat(32);
        let crypto = Crypto::from_key_value(&hex_key).unwrap();
        let enc = crypto.encrypt("token-uji").unwrap();
        assert_eq!(crypto.decrypt(&enc).unwrap(), "token-uji");
        // Kunci eksplisit yang sama menghasilkan Crypto yang bisa dekripsi.
        let again = Crypto::from_key_value(&hex_key).unwrap();
        assert_eq!(again.decrypt(&enc).unwrap(), "token-uji");
        // Pesan error tidak memuat nilai kunci yang ditolak.
        match Crypto::from_key_value("bukan-kunci") {
            Ok(_) => panic!("kunci tidak valid harus ditolak"),
            Err(err) => assert!(!err.to_string().contains("bukan-kunci")),
        }
    }

    #[test]
    fn key_file_in_data_dir_is_generated_then_reloaded() {
        let dir = temp_key_dir("reload");
        let key_file = dir.join("telecore.key");
        let first = Crypto::load_or_generate_with(None, &key_file).unwrap();
        assert!(key_file.exists());
        let enc = first.encrypt("token-uji").unwrap();
        // Start kedua dengan file yang sama: kunci dimuat, bukan diganti.
        let second = Crypto::load_or_generate_with(None, &key_file).unwrap();
        assert_eq!(second.decrypt(&enc).unwrap(), "token-uji");
        // Kunci eksplisit menang atas file dan tidak mengubah file.
        let before = std::fs::read_to_string(&key_file).unwrap();
        let explicit = Crypto::load_or_generate_with(Some(&"cd".repeat(32)), &key_file).unwrap();
        assert!(explicit.decrypt(&enc).is_err());
        assert_eq!(std::fs::read_to_string(&key_file).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pin_hash_is_deterministic_with_same_salt() {
        let salt = "00112233445566778899aabbccddeeff";
        assert_eq!(hash_pin("1234", salt), hash_pin("1234", salt));
        assert_ne!(hash_pin("1234", salt), hash_pin("4321", salt));
    }
}
