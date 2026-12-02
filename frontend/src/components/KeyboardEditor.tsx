import { useEffect, useMemo, useRef, useState } from 'react'
import { KeyboardBuilder } from './KeyboardBuilder'
import {
  normalizeKeyboardPayload,
  parseKeyboardJson,
  rowsToKeyboardPayload,
  rowsToRawKeyboardPayload,
  type KeyboardKind,
  type KeyboardRows,
} from '../utils/keyboard'

const inputCls =
  'w-full rounded-lg border border-ink/15 bg-bg px-3 py-2 text-sm dark:border-darktext/15 dark:bg-darkbg'

function stableValue(value: unknown): string {
  return typeof value === 'string' ? `string:${value}` : JSON.stringify(value ?? null)
}

function initialRawText(value: unknown): string {
  if (typeof value === 'string') return value
  const parsed = normalizeKeyboardPayload(value)
  if (parsed.payload !== null) return JSON.stringify(parsed.payload, null, 2)
  if (value !== null && value !== undefined && typeof value === 'object') return JSON.stringify(value, null, 2)
  return ''
}

/**
 * Editor keyboard reusable untuk command dan automation.
 * Nilai invalid dari JSON mentah disimpan sebagai string/objek invalid agar
 * validasi form dapat memblokir simpan, bukan dibuang diam-diam.
 */
export function KeyboardEditor({
  value,
  onChange,
  label = 'Keyboard (opsional)',
}: {
  value?: unknown
  onChange: (value: unknown) => void
  label?: string
}) {
  const parsed = useMemo(() => normalizeKeyboardPayload(value), [value])
  const [editMode, setEditMode] = useState<'builder' | 'json'>(
    typeof value === 'string' || (value !== null && value !== undefined && !parsed.ok) ? 'json' : 'builder',
  )
  const [rawText, setRawText] = useState(() => initialRawText(value))
  const [rawTouched, setRawTouched] = useState(typeof value === 'string')
  const [localKind, setLocalKind] = useState<KeyboardKind>(() =>
    parsed.kind !== 'none' ? parsed.kind : value !== null && value !== undefined && !parsed.ok ? 'inline' : 'none',
  )
  const lastEmittedRef = useRef(stableValue(value))

  useEffect(() => {
    const current = stableValue(value)
    if (current === lastEmittedRef.current) return
    lastEmittedRef.current = current
    const externalParsed = normalizeKeyboardPayload(value)
    setRawText(initialRawText(value))
    setRawTouched(typeof value === 'string')
    setLocalKind(
      externalParsed.kind !== 'none'
        ? externalParsed.kind
        : value !== null && value !== undefined && !externalParsed.ok
          ? 'inline'
          : 'none',
    )
    if (typeof value === 'string' || (value !== null && value !== undefined && !externalParsed.ok)) {
      setEditMode('json')
    }
  }, [value])

  const kind: KeyboardKind = localKind
  const rows: KeyboardRows = parsed.rows ?? []
  const rawParsed = editMode === 'json' && rawTouched ? parseKeyboardJson(rawText) : null
  const errors = rawParsed !== null && !rawParsed.ok ? rawParsed.errors : parsed.errors

  const emit = (next: unknown) => {
    lastEmittedRef.current = stableValue(next)
    onChange(next)
  }

  const emitRows = (nextKind: Exclude<KeyboardKind, 'none'>, nextRows: KeyboardRows) => {
    const result = rowsToKeyboardPayload(nextKind, nextRows)
    const nextValue = result.ok ? result.payload : rowsToRawKeyboardPayload(nextKind, nextRows)
    emit(nextValue)
    setRawText(JSON.stringify(nextValue, null, 2))
    setRawTouched(false)
  }

  const selectKind = (nextKind: KeyboardKind) => {
    setLocalKind(nextKind)
    setEditMode('builder')
    if (nextKind === 'none') {
      emit(null)
      setRawText('')
      setRawTouched(false)
      return
    }
    const nextRows = rows.length > 0 ? rows : [[{ text: '' }]]
    emitRows(nextKind, nextRows)
  }

  const openJson = () => {
    setRawText(initialRawText(value))
    setRawTouched(typeof value === 'string')
    setEditMode('json')
  }

  return (
    <div className="space-y-3">
      <p className="text-sm font-medium">{label}</p>
      <div className="flex flex-wrap gap-2" role="group" aria-label="Mode keyboard">
        {(
          [
            { value: 'none', label: 'Tanpa keyboard' },
            { value: 'inline', label: 'Inline keyboard' },
            { value: 'reply', label: 'Reply keyboard' },
          ] as const
        ).map((option) => (
          <button
            key={option.value}
            type="button"
            aria-pressed={kind === option.value}
            onClick={() => selectKind(option.value)}
            className={`rounded-full px-3 py-1.5 text-sm font-semibold ${
              kind === option.value ? 'bg-primary text-white' : 'bg-ink/10 dark:bg-darktext/10'
            }`}
          >
            {option.label}
          </button>
        ))}
      </div>

      {kind === 'none' && editMode !== 'json' ? (
        <p className="text-sm text-ink/60 dark:text-darktext/60">Tidak ada keyboard pada balasan ini.</p>
      ) : (
        <>
          <div className="flex flex-wrap gap-2" role="group" aria-label="Cara edit keyboard">
            <button
              type="button"
              aria-pressed={editMode === 'builder'}
              onClick={() => setEditMode('builder')}
              className={`rounded-full px-3 py-1.5 text-sm font-semibold ${
                editMode === 'builder' ? 'bg-primary text-white' : 'bg-ink/10 dark:bg-darktext/10'
              }`}
            >
              Builder
            </button>
            <button
              type="button"
              aria-pressed={editMode === 'json'}
              onClick={openJson}
              className={`rounded-full px-3 py-1.5 text-sm font-semibold ${
                editMode === 'json' ? 'bg-primary text-white' : 'bg-ink/10 dark:bg-darktext/10'
              }`}
            >
              JSON mentah
            </button>
          </div>

          {editMode === 'builder' ? (
            kind === 'none' ? (
              <p className="text-sm text-ink/60 dark:text-darktext/60">Tidak ada keyboard pada balasan ini.</p>
            ) : (
              <KeyboardBuilder
                kind={kind}
                rows={rows}
                onChange={(nextRows) => emitRows(kind, nextRows)}
                showJsonPreview={false}
              />
            )
          ) : (
            <label className="block text-sm">
              <span className="mb-1 block font-medium">JSON keyboard</span>
              <textarea
                aria-label="JSON keyboard"
                value={rawText}
                onChange={(e) => {
                  const text = e.target.value
                  setRawText(text)
                  setRawTouched(true)
                  const result = parseKeyboardJson(text)
                  if (result.ok || result.kind !== 'none') setLocalKind(result.kind)
                  emit(result.value)
                }}
                placeholder={'{\n  "inline_keyboard": [[{ "text": "Harga", "callback_data": "menu_harga" }]]\n}'}
                rows={8}
                spellCheck={false}
                className={`${inputCls} font-mono text-xs`}
              />
              <span className="mt-1 block text-xs text-ink/50 dark:text-darktext/50">
                JSON harus berisi tepat satu inline_keyboard atau keyboard. Tombol URL tidak boleh ikut membawa
                callback_data.
              </span>
            </label>
          )}
        </>
      )}

      {errors.length > 0 && (
        <div className="rounded-xl bg-danger/10 p-3 text-sm text-danger" role="alert">
          <p className="font-semibold">Keyboard belum valid:</p>
          <ul className="mt-1 list-disc space-y-0.5 pl-5">
            {errors.map((error) => (
              <li key={error} className="break-words [overflow-wrap:anywhere]">
                {error}
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  )
}
