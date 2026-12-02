import { useState } from 'react'
import { Plus, Trash2 } from 'lucide-react'
import {
  buildKeyboardPayload,
  rowsToRawKeyboardPayload,
  type KeyboardButton,
  type KeyboardRows,
} from '../utils/keyboard'

export type { KeyboardButton, KeyboardRows }
export { buildKeyboardPayload }

function safeRows(rows: KeyboardRows): KeyboardRows {
  if (!Array.isArray(rows)) return []
  return rows.map((row) =>
    Array.isArray(row)
      ? row.map((button) => ({
          text: typeof button?.text === 'string' ? button.text : '',
          callback_data: typeof button?.callback_data === 'string' ? button.callback_data : undefined,
          url: typeof button?.url === 'string' ? button.url : undefined,
        }))
      : [],
  )
}

export function KeyboardBuilder({
  kind,
  rows,
  onChange,
  showJsonPreview = true,
}: {
  kind: 'inline' | 'reply'
  rows: KeyboardRows
  onChange: (rows: KeyboardRows) => void
  showJsonPreview?: boolean
}) {
  const [showJson, setShowJson] = useState(false)
  const currentRows = safeRows(rows)

  const addRow = () => onChange([...currentRows, [{ text: '' }]])
  const removeRow = (ri: number) => onChange(currentRows.filter((_, i) => i !== ri))
  const addButton = (ri: number) => {
    const next = currentRows.map((r, i) => (i === ri ? [...r, { text: '' }] : r))
    onChange(next)
  }
  const removeButton = (ri: number, bi: number) => {
    const next = currentRows.map((r, i) => (i === ri ? r.filter((_, j) => j !== bi) : r)).filter((r) => r.length > 0)
    onChange(next)
  }
  const updateButton = (ri: number, bi: number, patch: Partial<KeyboardButton>) => {
    const nextPatch: Partial<KeyboardButton> = { ...patch }
    // Telegram menolak tombol inline dengan URL dan callback_data sekaligus:
    // mengisi salah satu membersihkan yang lain.
    if (typeof patch.url === 'string' && patch.url !== '') nextPatch.callback_data = undefined
    if (typeof patch.callback_data === 'string' && patch.callback_data !== '') nextPatch.url = undefined
    const next = currentRows.map((r, i) => (i === ri ? r.map((b, j) => (j === bi ? { ...b, ...nextPatch } : b)) : r))
    onChange(next)
  }

  const payload = rowsToRawKeyboardPayload(kind, currentRows)

  return (
    <div className="space-y-3">
      {currentRows.length === 0 && (
        <p className="text-sm text-ink/60 dark:text-darktext/60">
          Belum ada tombol. Tambah baris untuk mulai membuat keyboard.
        </p>
      )}
      {currentRows.map((row, ri) => (
        <div key={ri} className="rounded-xl border border-ink/10 p-3 dark:border-darktext/10">
          <div className="mb-2 flex items-center justify-between">
            <span className="text-xs font-semibold text-ink/60 dark:text-darktext/60">Baris {ri + 1}</span>
            <button
              type="button"
              onClick={() => removeRow(ri)}
              className="flex items-center gap-1 text-xs font-medium text-danger"
            >
              <Trash2 className="h-3.5 w-3.5" /> Hapus baris
            </button>
          </div>
          <div className="space-y-2">
            {(row ?? []).map((btn, bi) => (
              <div key={bi} className="flex flex-wrap items-center gap-2">
                <input
                  value={btn?.text ?? ''}
                  onChange={(e) => updateButton(ri, bi, { text: e.target.value })}
                  placeholder="Teks tombol"
                  className="min-w-0 flex-1 rounded-lg border border-ink/15 bg-bg px-3 py-2 text-sm dark:border-darktext/15 dark:bg-darkbg"
                />
                {kind === 'inline' && (
                  <>
                    <input
                      value={btn?.callback_data ?? ''}
                      onChange={(e) => updateButton(ri, bi, { callback_data: e.target.value })}
                      placeholder="callback_data (opsional)"
                      className="min-w-0 flex-1 rounded-lg border border-ink/15 bg-bg px-3 py-2 text-sm dark:border-darktext/15 dark:bg-darkbg"
                    />
                    <input
                      value={btn?.url ?? ''}
                      onChange={(e) => updateButton(ri, bi, { url: e.target.value })}
                      placeholder="URL (opsional)"
                      className="min-w-0 flex-1 rounded-lg border border-ink/15 bg-bg px-3 py-2 text-sm dark:border-darktext/15 dark:bg-darkbg"
                    />
                  </>
                )}
                <button
                  type="button"
                  onClick={() => removeButton(ri, bi)}
                  aria-label="Hapus tombol"
                  className="rounded-full p-1.5 text-danger hover:bg-danger/10"
                >
                  <Trash2 className="h-4 w-4" />
                </button>
              </div>
            ))}
          </div>
          <button
            type="button"
            onClick={() => addButton(ri)}
            className="mt-2 flex items-center gap-1 text-xs font-semibold text-primary"
          >
            <Plus className="h-3.5 w-3.5" /> Tambah tombol di baris ini
          </button>
        </div>
      ))}
      <div className="flex flex-wrap gap-2">
        <button
          type="button"
          onClick={addRow}
          className="flex items-center gap-1 rounded-full bg-primary/10 px-3 py-1.5 text-sm font-semibold text-primary"
        >
          <Plus className="h-4 w-4" /> Tambah baris
        </button>
        {showJsonPreview && (
          <button
            type="button"
            onClick={() => setShowJson((s) => !s)}
            className="rounded-full bg-ink/10 px-3 py-1.5 text-sm font-semibold dark:bg-darktext/10"
          >
            {showJson ? 'Sembunyikan JSON' : 'Lihat JSON'}
          </button>
        )}
      </div>
      {showJsonPreview && showJson && payload !== null && (
        <pre className="overflow-x-auto rounded-xl bg-ink p-3 text-xs text-white dark:bg-black/60">
          {JSON.stringify(payload, null, 2)}
        </pre>
      )}
    </div>
  )
}
