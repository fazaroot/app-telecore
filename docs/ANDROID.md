# TeleCore untuk Android

Dokumen ini menjelaskan cara membangun APK TeleCore, menginstalnya di
perangkat, dan menghubungkannya ke backend.

## Arsitektur v1.5 — dua mode backend

TeleCore punya dua mode backend, dipilih di **Settings → Mode Backend**:

1. **Remote server** (default untuk user lama) — APK terhubung ke backend
   Rust terpisah lewat Backend URL + API key yang diisi user (mis. instabox,
   PC, atau Termux). Mode ini tidak berubah dari versi sebelumnya.
2. **Di perangkat ini (on-device)** — backend Rust yang sama berjalan lokal
   di dalam APK sebagai library native (`libtelecore_backend.so`, arm64-v8a)
   yang dimulai oleh foreground service Android. Backend lokal bind hanya
   `127.0.0.1:1945` dan datanya berada di penyimpanan privat aplikasi.

```
Remote:    ┌─────────────┐   HTTP(S) / WS    ┌──────────────────────┐
           │ TeleCore APK│ ────────────────▶ │ telecore-backend     │
           └─────────────┘  URL di Settings  │ (server terpisah)    │
                                             └──────────────────────┘
On-device: ┌──────────────────────────────────────────────────────────┐
           │ TeleCore APK: WebView ──▶ 127.0.0.1:1945 (Rust lokal)  │
           └──────────────────────────────────────────────────────────┘
```

### Spesifikasi minimum on-device

Mode on-device hanya bisa dimulai bila syarat keras berikut lolos; hasil cek
per item tampil di Settings:

- Android 8.0 (API 26) atau lebih baru.
- ABI `arm64-v8a` tersedia dan library native bisa dimuat.
- RAM total minimal 2 GB dan perangkat bukan low-RAM device.
- Ruang kosong minimal 200 MB.

Peringatan (tidak memblokir): RAM di bawah 4 GB, ruang kosong di bawah
500 MB, optimasi baterai masih aktif untuk TeleCore.

### Batas jujur on-device

- Backend lokal hanya bisa diakses dari perangkat yang sama. Webhook masuk
  dan klien MCP eksternal tidak bisa menjangkaunya dari internet; gunakan
  mode polling untuk bot.
- Android/HyperOS dapat menghentikan foreground service (mis. aplikasi
  dibersihkan dari recents, batas baterai agresif, atau restart perangkat
  tanpa auto-start). Selama service berhenti, bot tidak menerima pesan.
- Data lokal (database + secret) terpisah dari data server remote dan tidak
  ikut Android backup. Mengganti mode tidak memindahkan data.
- WakeLock parsial hanya ditahan selama backend lokal berjalan dan toggle-nya
  aktif; ini memakai baterai tambahan.

## Membangun APK (GitHub Actions)

Tidak ada build Gradle lokal — APK hanya dibangun di GitHub Actions.

1. Push ke branch `main` (atau jalankan manual lewat tab **Actions** →
   **TeleCore CI** → **Run workflow**).
2. Workflow `.github/workflows/android-build.yml` menjalankan tiga job:
   - `backend` — `cargo test` + `cargo build --release`, mengunggah binary
     `telecore-backend` Linux x86_64.
   - `frontend` — `npm ci`, `npm test`, `npm run build` di `frontend/`.
   - `android` — `needs: frontend`; build ulang frontend, `npx cap sync
     android`, pasang Rust target `aarch64-linux-android` + `cargo-ndk`,
     bangun `libtelecore_backend.so` ke `android/app/src/main/jniLibs/`
     (library hasil generate tidak di-commit), lalu `./gradlew
     assembleDebug`. APK divalidasi harus berisi
     `lib/arm64-v8a/libtelecore_backend.so` sebelum diunggah.
3. Unduh artifact **`telecore-debug-apk`** dari halaman run yang berhasil.
   Di dalamnya ada `app-debug.apk`.

> Catatan: workflow sengaja **tidak** memakai
> `android-actions/setup-android` — paket itu pernah gagal karena mencoba
> menginstal paket `tools` yang sudah usang. Runner `ubuntu-latest` sudah
> menyediakan Android SDK.

## Menginstal APK di perangkat

1. Di perangkat Android, izinkan instalasi dari sumber tak dikenal untuk
   browser/file manager yang dipakai (Pengaturan → Keamanan → Instal aplikasi
   tak dikenal).
2. Buka `app-debug.apk` yang diunduh dan instal.
3. Syarat minimum: **Android 8.0 (API 26)** ke atas.
4. APK ini adalah build **debug** (ditandatangani kunci debug otomatis) —
   cocok untuk penggunaan pribadi/pengujian, bukan untuk distribusi Play
   Store. Untuk build release yang ditandatangani, lihat
   [SIGNING.md](SIGNING.md).

## Menjalankan backend & menghubungkan aplikasi

### Mode on-device (di perangkat ini)

1. Buka TeleCore → **Settings → Mode Backend → Di perangkat ini**.
2. Periksa hasil cek spesifikasi. Bila ada item **Gagal**, mode ini tidak
   bisa dimulai di perangkat tersebut; gunakan mode Remote server.
3. Ketuk **Mulai**, lalu **Gunakan backend perangkat**. Aplikasi mengambil
   koneksi lokal dari plugin dan menguji `/api/health`.
4. Gunakan **Tes backend perangkat** untuk self-test dan menyalin hasil
   mentahnya bila perlu dilaporkan. Aktifkan auto-start bila backend lokal
   harus mencoba jalan lagi setelah perangkat restart (best-effort).

### Supervisor backend lokal (v1.6)

Selama backend lokal diharapkan berjalan, service mengawasi kesehatan
backend tiap 60 detik. Backend dianggap sehat bila proses native berjalan
dan `GET /api/health` menjawab 200. Bila proses native mati, atau health
gagal 2 kali berurutan, supervisor me-restart backend dengan backoff
(30, 60, 120, lalu 300 detik) dan batas maksimal 5 restart per jam.
Menghentikan backend manual dari aplikasi menekan restart otomatis sampai
backend dimulai lagi manual.

Panel supervisor di Settings menampilkan status, jumlah restart, restart
terakhir beserta alasannya, dan health terakhir. Di sana juga ada toggle
supervisor, tombol Restart backend, peringatan optimasi baterai beserta
tombol membuka pengaturan baterai, dan tombol menyalin laporan
diagnostik (ringkasan spesifikasi, status service/health, riwayat
restart, error terakhir teredaksi — tanpa API key, kunci enkripsi, atau
token).

Batas jujur: supervisor tidak bisa mengalahkan force-stop oleh user atau
OEM. Bila aplikasi di-force-stop, backend lokal berhenti sampai aplikasi
dibuka lagi.

### Mode remote server

1. Jalankan backend di mesin yang terjangkau dari HP:
   - **Di PC/server (Linux):** unduh artifact `telecore-server-linux-x86_64`
     dari CI yang sama, beri izin eksekusi, lalu jalankan:
     ```bash
     chmod +x telecore-backend
     ./telecore-backend
     ```
     Secara default backend mendengarkan di `http://0.0.0.0:3000`
     (periksa `.env.example` / README backend untuk variabel yang tersedia).
   - **Di Termux (HP yang sama):** jalankan binary yang sama dari Termux,
     lalu pakai URL `http://127.0.0.1:3000` di aplikasi.
   - **Dari source:** `cargo run --release --manifest-path backend/Cargo.toml`.
2. Pastikan HP dan backend berada di jaringan yang sama (Wi-Fi/LAN yang
   sama) bila backend berjalan di PC — pakai alamat IP LAN PC, misal
   `http://192.168.1.10:3000`, bukan `localhost` (localhost di HP berarti HP
   itu sendiri).
3. Buka aplikasi TeleCore → **Settings** → isi **Backend URL** dengan alamat
   backend, lalu simpan. Aplikasi memakai URL itu untuk semua panggilan
   REST dan WebSocket.

## Catatan keamanan: cleartext HTTP lokal

`AndroidManifest.xml` mengaktifkan `android:usesCleartextTraffic="true"`.
Ini **sengaja** agar v1 bisa terhubung ke backend lokal via `http://`
(IP LAN) saat pengembangan — tanpa ini Android memblokir semua traffic
HTTP non-TLS.

Risikonya: traffic HTTP bisa disadap/dimodifikasi di jaringan lokal.
Untuk penggunaan di luar jaringan rumah tepercaya:

- Jalankan backend di belakang HTTPS (reverse proxy Nginx/Caddy dengan
  sertifikat TLS), dan isi Backend URL dengan `https://...`.
- Setelah semua pemakaian beralih ke HTTPS, hapus atribut
  `android:usesCleartextTraffic="true"` dari
  `android/app/src/main/AndroidManifest.xml`.

## Ikon & splash screen

- Launcher icon dan splash screen dibuat khusus untuk TeleCore: pesawat
  kertas putih di atas biru `#526FE5` (semua densitas `mdpi`–`xxxhdpi`,
  termasuk foreground adaptive icon dan splash portrait/landscape).
- Splash screen dikonfigurasi di `capacitor.config.ts`:
  `launchShowDuration` 1500 ms, warna latar `#526FE5`.
- Status bar: gaya `light` dengan latar `#526FE5`.

## Detail build Android

| Item | Nilai |
| --- | --- |
| applicationId | `com.telecore.app` |
| minSdk | 26 (Android 8.0) |
| compileSdk / targetSdk | 35 |
| versionCode / versionName | 1 / `1.7.0` |
| Capacitor | 7.x (`@capacitor/core` 7.6.x) |
| Gradle wrapper | 8.11.1, AGP 8.7.2, JDK 21 (di CI) |

> **Mengapa compileSdk/targetSdk 35, bukan 34?** Capacitor 7 dan dependensi
> AndroidX-nya (mis. `androidx.core` 1.15.0) mewajibkan compileSdk API 35;
> menurunkan ke 34 akan menggagalkan build Gradle di CI. `minSdk` tetap 26
> sesuai target proyek.

## Izin (permissions)

`AndroidManifest.xml` mendeklarasikan:

- `INTERNET` — terhubung ke backend.
- `ACCESS_NETWORK_STATE` — deteksi status jaringan (plugin Network).
- `POST_NOTIFICATIONS` — notifikasi lokal (Android 13+ meminta izin runtime).
- `VIBRATE` — getar untuk notifikasi.
- `RECEIVE_BOOT_COMPLETED` — penjadwalan ulang notifikasi setelah reboot dan
  auto-start best-effort backend lokal bila toggle-nya aktif.
- `FOREGROUND_SERVICE` + `FOREGROUND_SERVICE_SPECIAL_USE` — foreground service
  backend lokal on-device.
- `WAKE_LOCK` — WakeLock parsial hanya selama backend lokal berjalan dan
  toggle-nya aktif.

## Pengembangan lokal (tanpa Android Studio)

```bash
# 1. Build frontend
cd frontend && npm ci && npm run build && cd ..

# 2. Sinkronkan aset web ke proyek Android
npm run sync        # = npx cap sync android

# 3. APK dibangun di GitHub Actions (tidak ada JDK/SDK lokal)
```

Setiap perubahan frontend harus diikuti `npm run build` + `npm run sync`
sebelum APK dibangun ulang di CI. Workflow CI sudah melakukan kedua langkah
itu secara otomatis.

## Batasan v1.5

- Mode on-device hanya untuk perangkat `arm64-v8a` yang lolos gerbang
  spesifikasi; perangkat lain tetap memakai mode Remote server.
- Backend lokal tidak terjangkau dari internet (webhook masuk/MCP eksternal
  tidak bisa menjangkaunya); gunakan polling.
- Android/HyperOS dapat menghentikan service lokal; ketahanan di perangkat
  nyata harus diuji di perangkat target.
- Hanya tersedia APK **debug**; belum ada signing release
  (lihat [SIGNING.md](SIGNING.md)).
- Koneksi backend lokal memakai HTTP cleartext ke `127.0.0.1` — lihat catatan
  keamanan di atas.
- Notifikasi memakai `LocalNotifications` (lokal, dijadwalkan dari
  aplikasi); belum ada push notification server (FCM).
