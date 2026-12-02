-- TeleCore v1.8 schema (AI Knowledge Base + AI Actions).
-- Semua timestamp disimpan sebagai string RFC3339 (UTC).
-- Semua boolean disimpan sebagai INTEGER 0/1.
--
-- Catatan:
-- - File dokumen asli TIDAK disimpan; hanya teks hasil ekstraksi yang
--   disimpan sebagai chunk + indeks FTS5 (knowledge_fts).
-- - knowledge_fts adalah tabel virtual FTS5: kolom `text` terindeks,
--   `chunk_id` dan `kb_id` UNINDEXED (hanya untuk join/filter).
-- - Penghapusan dokumen/KB membersihkan baris FTS secara eksplisit di
--   handler (tidak hanya mengandalkan ON DELETE CASCADE).

CREATE TABLE IF NOT EXISTS knowledge_bases (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    description TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_knowledge_bases_bot_id ON knowledge_bases(bot_id);

CREATE TABLE IF NOT EXISTS knowledge_documents (
    id TEXT PRIMARY KEY,
    kb_id TEXT NOT NULL REFERENCES knowledge_bases(id) ON DELETE CASCADE,
    filename TEXT NOT NULL,
    format TEXT NOT NULL,
    size_bytes INTEGER NOT NULL DEFAULT 0,
    char_count INTEGER NOT NULL DEFAULT 0,
    chunk_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_knowledge_documents_kb_id ON knowledge_documents(kb_id);

CREATE TABLE IF NOT EXISTS knowledge_chunks (
    id TEXT PRIMARY KEY,
    kb_id TEXT NOT NULL REFERENCES knowledge_bases(id) ON DELETE CASCADE,
    document_id TEXT NOT NULL REFERENCES knowledge_documents(id) ON DELETE CASCADE,
    chunk_index INTEGER NOT NULL DEFAULT 0,
    text TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_knowledge_chunks_kb_id ON knowledge_chunks(kb_id);
CREATE INDEX IF NOT EXISTS idx_knowledge_chunks_document_id ON knowledge_chunks(document_id);

CREATE VIRTUAL TABLE IF NOT EXISTS knowledge_fts USING fts5(text, chunk_id UNINDEXED, kb_id UNINDEXED);

CREATE TABLE IF NOT EXISTS leads (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    telegram_user_id INTEGER NOT NULL,
    name TEXT,
    contact TEXT,
    note TEXT,
    status TEXT NOT NULL DEFAULT 'baru',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_leads_bot_id ON leads(bot_id);
CREATE INDEX IF NOT EXISTS idx_leads_created_at ON leads(created_at);

ALTER TABLE bot_configurations ADD COLUMN kb_enabled INTEGER NOT NULL DEFAULT 0;
ALTER TABLE bot_configurations ADD COLUMN ai_actions_enabled INTEGER NOT NULL DEFAULT 0;
