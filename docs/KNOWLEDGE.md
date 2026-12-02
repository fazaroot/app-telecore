# AI Knowledge Base + Actions

TeleCore v1.8.0 menambahkan Knowledge Base per bot: unggah dokumen
FAQ/pengetahuan, lalu AI Smart Reply menjawab berdasarkan isi dokumen
itu. API key LLM tetap milik user sendiri lewat AI Providers yang sudah
ada (OpenAI-compatible dengan base_url/model bebas, Anthropic, Gemini) —
tidak ada API key tambahan dan tidak ada layanan embedding berbayar.

## Dokumen yang didukung

- Format: TXT, MD, JSON, PDF (teks ringan). Ukuran unggah maks 5 MB.
- JSON diratakan menjadi baris `path: nilai` (objek bersarang memakai
  titik, array memakai `[i]`). PDF diekstrak teksnya; PDF hasil scan
  gambar tanpa teks tidak didukung.
- Batas agar ringan di HP: teks hasil ekstraksi maks 500.000 karakter
  dan maks 500 potongan (chunk) per dokumen. File asli tidak disimpan;
  yang disimpan hanya potongan teksnya.

## Cara retrieval bekerja

Dokumen dipecah per paragraf menjadi chunk ±800 karakter dengan overlap
±100 karakter, lalu diindeks lokal dengan SQLite FTS5 (BM25). Saat user
mengirim pesan, backend mencari 5 chunk paling relevan dari Knowledge
Base aktif milik bot itu dan menyisipkannya ke system prompt AI beserta
label sumbernya (nama KB + nama file). Retrieval berjalan lokal di
backend (termasuk mode on-device) tanpa panggilan API tambahan. Bila
konteks tidak memuat jawaban, AI diinstruksikan mengatakan tidak tahu
dan menawarkan bantuan admin.

Menu **Knowledge** di aplikasi menyediakan pengelolaan KB/dokumen, tes
pencarian (menampilkan chunk teratas + sumbernya), dan daftar leads.

## AI Actions

Bila toggle **AI Actions** per bot aktif, model dapat memanggil aksi
berikut (allowlist, dieksekusi server-side, tercatat di activity log):

- `tag_user` — memberi tag CRM ke user yang sedang chat.
- `save_lead` — mencatat lead (nama/kontak/catatan) untuk user itu.
- `notify_admin` — membuat notifikasi in-app untuk admin.
- `save_note` — menambah catatan pada user.

Toggle per bot ada di pengaturan AI bot: **Knowledge Base** dan
**AI Actions** (keduanya nonaktif secara default). Aksi di luar
allowlist atau dengan argumen tidak valid diabaikan dan dicatat, tidak
menggagalkan balasan. Bila provider menolak tool calling, permintaan
diulangi sekali tanpa tools.

## Privasi

Potongan dokumen yang relevan dikirim ke provider LLM pilihan user
sebagai konteks, sama seperti pesan user pada AI Smart Reply. Dokumen
tidak dikirim ke layanan lain. Matikan toggle Knowledge Base per bot
bila dokumen tidak boleh meninggalkan backend.
