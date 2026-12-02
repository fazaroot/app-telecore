# Backup & Restore TeleCore

Backup TeleCore adalah snapshot database SQLite yang dienkripsi
AES-256-GCM dengan passphrase (minimal 8 karakter), disimpan sebagai
file `telecore-backup-<timestamp>.enc`. Backup dapat dibuat manual atau
otomatis terjadwal (harian/mingguan, dengan retensi generasi).

## Backup ke Telegram (v1.7)

- **Kirim manual.** Di Settings → Backup & Restore, tiap backup punya
  tombol **Kirim ke Telegram**: pilih bot dan chat ID tujuan (numerik;
  ID grup negatif diperbolehkan). File dikirim sebagai dokumen dengan
  caption nama file, tanggal, dan ukuran.
- **Pengiriman otomatis.** Di bagian Auto-Backup Terjadwal, aktifkan
  **Kirim hasil auto-backup ke Telegram** dan isi bot + chat ID. Setiap
  auto-backup yang berhasil dibuat akan dikirim; status pengiriman
  terakhir (waktu sukses dan/atau error terakhir) tampil di Settings.
  Kegagalan pengiriman dicatat sebagai notifikasi dan tidak menghapus
  backup lokal.
- **Batas 50 MB.** Bot Telegram hanya dapat mengunggah file sampai
  50 MB. Backup yang lebih besar ditolak dengan pesan jelas; file lokal
  tetap tersimpan.
- **Passphrase tidak pernah dikirim.** Yang dikirim hanya file `.enc`
  terenkripsi. Simpan passphrase di tempat aman secara terpisah — tanpa
  passphrase, file backup tidak dapat dipulihkan. File terenkripsi tetap
  sensitif: jangan sebarkan ke chat yang tidak Anda kendalikan.

## Restore

- **Restore backup tersimpan** memakai daftar backup di backend.
- **Restore dari file** mengunggah file `.enc` dari perangkat: backend
  mendekripsi dengan passphrase, memeriksa header SQLite dan
  `integrity_check`, membuat **backup pra-restore otomatis** dengan
  passphrase yang sama, lalu menerapkan restore saat backend restart
  berikutnya. Di mode on-device aplikasi me-restart backend lokal
  otomatis; di mode remote restart backend server Anda.
- Passphrase salah atau file rusak ditolak tanpa mengubah data.

## Restore `.enc` vs paket migrasi

Restore `.enc` memulihkan database **apa adanya**. Secret di dalamnya
(token bot, kunci AI, secret webhook) terenkripsi dengan kunci enkripsi
backend asal, sehingga hanya terbaca bila backend tujuan memakai kunci
enkripsi yang sama.

Untuk memindahkan data antar-mode (Remote ↔ On-device) atau antar-server
dengan kunci berbeda, gunakan **Migrasi Data** (paket
`.telecore-migration`), yang mengenkripsi ulang secret ke kunci tujuan.
Lihat [MIGRATION.md](MIGRATION.md).
