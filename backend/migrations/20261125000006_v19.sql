-- TeleCore v1.9 schema (keyboard tombol untuk custom command).
-- keyboard_json menyimpan JSON keyboard ternormalisasi (inline/reply)
-- sebagai TEXT; NULL = command tanpa keyboard.

ALTER TABLE bot_commands ADD COLUMN keyboard_json TEXT;
