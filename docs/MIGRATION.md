# Migrasi Data TeleCore (v1.6)

Migrasi data memindahkan seluruh data TeleCore (bot, pengguna, pesan,
workflow, pengaturan, dan lain-lain) antara backend remote dan backend
on-device, atau antar dua backend mana pun. Fitur ini ada di
**Settings → Migrasi Data** dan tampil di kedua mode backend.

## Kenapa tidak cukup menyalin file database?

Database TeleCore menyimpan secret dalam bentuk terenkripsi dengan kunci
enkripsi milik backend asal: token bot, secret webhook keluar, kunci API
provider AI, dan passphrase auto-backup. Menyalin file database mentah ke
backend dengan kunci berbeda membuat secret itu tidak bisa didekripsi lagi.

Paket migrasi menyelesaikan masalah ini: secret didekripsi dengan kunci
sumber lalu dienkripsi ulang dengan kunci tujuan saat impor, sehingga bot
dan integrasi tetap berfungsi di backend baru.

## Format paket `.telecore-migration`

- Header JSON (magic, versi format, waktu pembuatan, versi sumber,
  parameter KDF + salt, nonce) diikuti ciphertext AES-256-GCM.
- Kunci paket diturunkan dari passphrase dengan Argon2id. Header dipakai
  sebagai data terautentikasi tambahan (AAD), jadi header yang diubah
  membuat paket ditolak.
- Isi paket (terenkripsi): manifest jumlah data per tabel, snapshot SQLite
  konsisten (`VACUUM INTO`), dan kunci enkripsi sumber. Kunci sumber hanya
  ada di dalam paket terenkripsi; kunci dan secret plaintext tidak pernah
  masuk log atau respons API.
- Passphrase minimal 8 karakter. Passphrase yang hilang berarti paket
  tidak bisa diimpor — tidak ada jalan pemulihan.

## Alur ekspor

1. Buka Settings → Migrasi Data → Ekspor.
2. Isi passphrase dan konfirmasinya, lalu unduh paket. Di Android paket
   disimpan ke folder Documents/TeleCore.
3. Alternatif: **Kirim ke Telegram** mengirim paket terenkripsi sebagai
   dokumen lewat bot pilihan ke chat tujuan. Paket tetap terenkripsi,
   tetapi melewati server Telegram — perlakukan file-nya sebagai sensitif.

Paket ekspor tidak disimpan sebagai baris backup di backend sumber.

## Alur impor

1. Pilih file paket dan isi passphrase-nya, lalu ketuk **Preview**.
   Preview memvalidasi paket dan menampilkan jumlah data, versi sumber,
   peringatan, dan ringkasan secret — tanpa mengubah database tujuan.
2. Ketuk **Impor** dan konfirmasi. Impor bersifat ganti-semua dan atomik:
   semua tabel TeleCore diganti dari paket dalam satu transaksi, kecuali
   tabel `backups` (riwayat backup tujuan dipertahankan; file backup tidak
   ikut paket).
3. Sebelum menerapkan, backend membuat **backup pra-impor otomatis**
   memakai passphrase yang sama. ID backup itu ditampilkan di ringkasan
   hasil, jadi data lama bisa dipulihkan dari menu Backup bila perlu.
4. Secret ditransformasi ke kunci tujuan. Secret yang gagal didekripsi
   tidak menggagalkan seluruh impor: secret itu dikosongkan (bot terkait
   dinonaktifkan) dan dihitung sebagai peringatan di ringkasan.
5. Setelah impor, polling bot aktif dimulai ulang. Di mode on-device,
   aplikasi me-restart backend lokal lalu memeriksa health.

Passphrase salah atau file rusak ditolak dengan pesan jelas dan database
tujuan tidak berubah sama sekali.

## Batas jujur

- Impor mengganti semua data tujuan (backup pra-impor dibuat otomatis).
- Migrasi dari mode remote memerlukan backend remote v1.6 untuk membuat
  paket; backend versi lama tidak mengenal format paket ini.
- Pengaturan keamanan ikut termigrasi, termasuk PIN admin.
- Kirim ke Telegram berarti paket terenkripsi melewati server Telegram;
  kekuatan perlindungannya bergantung pada passphrase yang dipilih.

## Endpoint API

| Endpoint | Fungsi |
| --- | --- |
| `POST /api/migration/export` | Buat paket migrasi (unduhan file) |
| `POST /api/migration/preview` | Validasi paket tanpa mengubah data |
| `POST /api/migration/import` | Impor atomik (wajib `confirm=true`) |
| `POST /api/migration/export-to-telegram` | Buat paket lalu kirim sebagai dokumen via bot |
