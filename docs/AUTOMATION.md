# Automation — Visual Builder (v1.4.0) + Keyboard & Callback (v1.9.0)

Automation TeleCore memakai **Visual Automation Builder**: workflow disusun
sebagai node **Trigger → Condition → Action** di kanvas vertikal dengan garis
penghubung. Klik node untuk mengeditnya di panel **Properties**. Action bisa
ditambah, dihapus, dan diurutkan naik/turun. Builder ini adalah builder node
visual dengan panel properties — bukan drag-drop.

Semua fitur automation gratis, tanpa paywall.

## Node

### Trigger

- `message_received` — pesan masuk.
- `keyword` — pesan mengandung kata kunci.
- `command` — pesan adalah command bot.
- `callback` — tombol inline diklik (v1.9.0). Workflow hanya berjalan
  bila `callback_data` klik sama persis dengan nilai pada
  `trigger_config.callback_data` atau condition `callback_data` equals.
- `new_user`, `user_joined_group`, `scheduled` — trigger lain yang didukung
  backend.

### Condition

Condition memeriksa konteks pesan (mis. `text`, `chat_type`, `chat_id`,
`user_id`, `username`, `first_name`, `message_id`) dengan operator backend
(mis. teks mengandung kata kunci). Pada trigger `callback`, konteks juga
memuat `callback_data` dan `message_text` (teks pesan asal tombol). Beberapa condition digabung dengan logika
AND/OR. Condition kata kunci tidak boleh kosong.

### Action

- **Kirim balasan** (`send_message`) — teks balasan mendukung template
  variables `{{first_name}}`, `{{username}}`, `{{chat_title}}`; chat tujuan
  opsional (default chat pemicu). Sejak v1.9.0 aksi ini juga dapat
  membawa keyboard (builder tombol atau JSON mentah di panel Properties).
- **Simpan aktivitas** (`save_activity`) — menulis activity log untuk
  user/chat terkait. `text` wajib; `label` opsional.
- **Kirim notifikasi admin** (`notify_admin`) — membuat notifikasi in-app.
  Bila `admin_chat_id` diisi (ID chat numerik), pesan Telegram juga dikirim
  ke chat itu memakai bot workflow.
- Aksi lama tetap didukung: `send_template`, `add_label`, `save_note`,
  `delay` (termasuk `delay_seconds` per aksi, maks 30 detik).

## Contoh workflow

1. Trigger: pesan masuk.
2. Condition: teks mengandung kata kunci, mis. `harga`.
3. Action: kirim balasan berisi daftar harga.
4. Action: simpan aktivitas "pengguna menanyakan harga".
5. Action: kirim notifikasi admin.

## Keyboard & callback (v1.9.0)

Custom command dan aksi `send_message` dapat membawa keyboard Telegram
dalam format `reply_markup`:

```json
{"inline_keyboard":[[{"text":"Menu","callback_data":"cmd:menu"},{"text":"Situs","url":"https://example.com"}]]}
```

Aturan validasi (builder, JSON mentah, dan API memakai aturan yang sama):

- Tepat satu dari `inline_keyboard` atau `keyboard`, berupa array baris
  tombol; baris dan tombol tidak boleh kosong.
- Teks tombol wajib terisi.
- Tombol inline tepat satu aksi: `url` (http/https) atau
  `callback_data` (1–64 byte). Bila keduanya diisi, URL menang dan
  `callback_data` dibuang — Telegram menolak tombol dengan keduanya.
- Tombol reply keyboard hanya membawa teks; opsi seperti
  `resize_keyboard` dan `one_time_keyboard` dipertahankan.

Saat tombol callback diklik, TeleCore menjawab klik dengan
`answerCallbackQuery` (spinner berhenti), mencatatnya di activity log,
lalu menjalankan rute berikut:

1. `callback_data` berbentuk `cmd:<nama>` — atau persis nama custom
   command aktif milik bot itu — menjalankan command tersebut di chat
   asal klik (balasan + keyboard-nya terkirim, `usage_count` bertambah).
2. Workflow trigger `callback` yang pencocokan `callback_data`-nya sama
   persis dijalankan dengan konteks chat/user/`callback_data` klik.

Callback tanpa rute yang cocok tidak error; klik tetap tercatat.
Callback dari pesan inline (tanpa chat) tidak dapat menjalankan command,
tetapi workflow callback tetap dievaluasi.

## Validasi

Sebelum disimpan, builder dan API menolak workflow bila:

- bot belum dipilih atau nama workflow kosong;
- tidak ada action;
- nilai condition kosong;
- teks balasan/aktivitas/notifikasi kosong untuk aksi yang dipilih;
- tipe action tidak dikenal backend;
- `admin_chat_id` diisi tetapi bukan ID numerik valid;
- keyboard tidak valid (teks tombol kosong, URL bukan http/https,
  `callback_data` lebih dari 64 byte, atau struktur JSON salah);
- trigger `callback` tanpa pencocokan `callback_data` equals yang valid.

Workflow lama tetap bisa dibuka di builder; aksi dan kondisi lama dimuat
tanpa dihilangkan. Bila workflow lama berisi tipe action yang tidak dikenal
backend, builder memintamu mengganti tipe itu sebelum menyimpan.
