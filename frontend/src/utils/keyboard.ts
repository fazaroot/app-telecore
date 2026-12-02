/**
 * Utilitas keyboard Telegram bersama untuk command dan automation.
 *
 * Payload yang valid hanya boleh memiliki tepat satu dari
 * `inline_keyboard` atau `keyboard`, setiap baris/tombol tidak kosong,
 * teks tombol wajib, tombol inline memakai URL http/https atau
 * callback_data 1–64 byte UTF-8. Bila URL dan callback_data sama-sama ada,
 * URL menang dan callback_data dibuang saat normalisasi.
 */

export type KeyboardKind = 'none' | 'inline' | 'reply'

export interface KeyboardButton {
  text: string
  callback_data?: string
  url?: string
}

export type KeyboardRows = KeyboardButton[][]

export type KeyboardPayload = Record<string, unknown>

export interface KeyboardParseResult {
  ok: boolean
  /** Payload ternormalisasi bila valid; null berarti tanpa keyboard. */
  payload: KeyboardPayload | null
  /** Nilai yang aman disimpan di state form: payload valid, objek invalid, atau teks JSON invalid. */
  value: unknown
  kind: KeyboardKind
  rows: KeyboardRows
  errors: string[]
}

const textEncoder = new TextEncoder()

export function utf8ByteLength(value: string): number {
  return textEncoder.encode(value).length
}

export function validateCallbackData(value: unknown, label = 'callback_data'): string | null {
  if (typeof value !== 'string' || value.trim() === '') {
    return `${label} tidak boleh kosong.`
  }
  const bytes = utf8ByteLength(value)
  if (bytes < 1 || bytes > 64) {
    return `${label} harus 1–64 byte UTF-8.`
  }
  return null
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function buttonLabel(rowIndex: number, buttonIndex: number): string {
  return `baris ${rowIndex + 1} tombol ${buttonIndex + 1}`
}

function isValidHttpUrl(value: string): boolean {
  try {
    const url = new URL(value)
    return url.protocol === 'http:' || url.protocol === 'https:'
  } catch {
    return false
  }
}

function emptyResult(): KeyboardParseResult {
  return { ok: true, payload: null, value: null, kind: 'none', rows: [], errors: [] }
}

function errorResult(
  value: unknown,
  errors: string[],
  kind: KeyboardKind = 'none',
  rows: KeyboardRows = [],
): KeyboardParseResult {
  return { ok: false, payload: null, value, kind, rows, errors }
}

/**
 * Validasi + normalisasi payload keyboard dari API/JSON.
 * `null`/`undefined` berarti tanpa keyboard dan valid.
 */
export function normalizeKeyboardPayload(input: unknown): KeyboardParseResult {
  if (input === null || input === undefined) return emptyResult()
  if (typeof input === 'string') {
    return errorResult(input, ['Keyboard harus berupa objek JSON yang valid.'])
  }
  if (!isPlainObject(input)) {
    return errorResult(input, ['Keyboard harus berupa objek JSON.'])
  }

  const hasInline = Object.prototype.hasOwnProperty.call(input, 'inline_keyboard')
  const hasReply = Object.prototype.hasOwnProperty.call(input, 'keyboard')
  const kind: KeyboardKind = hasInline ? 'inline' : hasReply ? 'reply' : 'none'

  if (hasInline === hasReply) {
    return errorResult(input, ['Keyboard hanya boleh memiliki satu jenis: inline_keyboard atau keyboard.'], kind)
  }

  const rawRows = hasInline ? input.inline_keyboard : input.keyboard
  if (!Array.isArray(rawRows) || rawRows.length === 0) {
    return errorResult(input, ['Keyboard harus memiliki minimal satu baris tombol.'], kind)
  }

  const errors: string[] = []
  const rows: KeyboardRows = []
  const payloadRows: Record<string, unknown>[][] = []

  rawRows.forEach((rawRow, rowIndex) => {
    if (!Array.isArray(rawRow) || rawRow.length === 0) {
      errors.push(`Baris ${rowIndex + 1} keyboard tidak boleh kosong.`)
      rows.push([])
      payloadRows.push([])
      return
    }

    const row: KeyboardButton[] = []
    const payloadRow: Record<string, unknown>[] = []

    rawRow.forEach((rawButton, buttonIndex) => {
      const label = buttonLabel(rowIndex, buttonIndex)
      if (!isPlainObject(rawButton)) {
        errors.push(`Tombol ${label} harus berupa objek.`)
        row.push({ text: '' })
        payloadRow.push({ text: '' })
        return
      }

      const text = typeof rawButton.text === 'string' ? rawButton.text.trim() : ''
      if (!text) errors.push(`Teks tombol ${label} wajib diisi.`)

      if (kind === 'reply') {
        row.push({ text })
        payloadRow.push({ text })
        return
      }

      const urlRaw = rawButton.url
      const callbackRaw = rawButton.callback_data
      const url = typeof urlRaw === 'string' ? urlRaw.trim() : ''

      if (urlRaw !== undefined && urlRaw !== null && typeof urlRaw !== 'string') {
        errors.push(`URL tombol ${label} harus berupa teks.`)
      }

      if (url) {
        if (!isValidHttpUrl(url)) {
          errors.push(`URL tombol ${label} harus diawali http:// atau https://.`)
        }
        // URL menang: callback_data tidak ikut disimpan/ditampilkan.
        row.push({ text, url })
        payloadRow.push({ text, url })
        return
      }

      if (callbackRaw === undefined || callbackRaw === null || (typeof callbackRaw === 'string' && callbackRaw.trim() === '')) {
        errors.push(`Tombol inline ${label} harus memiliki url atau callback_data.`)
        row.push({ text })
        payloadRow.push({ text })
        return
      }

      const callbackError = validateCallbackData(callbackRaw, `callback_data tombol ${label}`)
      if (callbackError) errors.push(callbackError)
      const callbackData = typeof callbackRaw === 'string' ? callbackRaw : ''
      row.push({ text, callback_data: callbackData })
      payloadRow.push({ text, callback_data: callbackData })
    })

    rows.push(row)
    payloadRows.push(payloadRow)
  })

  if (kind === 'reply') {
    if (input.resize_keyboard !== undefined && typeof input.resize_keyboard !== 'boolean') {
      errors.push('resize_keyboard harus berupa boolean.')
    }
    if (input.one_time_keyboard !== undefined && typeof input.one_time_keyboard !== 'boolean') {
      errors.push('one_time_keyboard harus berupa boolean.')
    }
  }

  if (errors.length > 0) return errorResult(input, errors, kind, rows)

  const payload: KeyboardPayload =
    kind === 'inline'
      ? { inline_keyboard: payloadRows }
      : {
          keyboard: payloadRows,
          resize_keyboard: typeof input.resize_keyboard === 'boolean' ? input.resize_keyboard : true,
          one_time_keyboard: typeof input.one_time_keyboard === 'boolean' ? input.one_time_keyboard : false,
        }

  return { ok: true, payload, value: payload, kind, rows, errors: [] }
}

export function validateKeyboardValue(input: unknown): string[] {
  return normalizeKeyboardPayload(input).errors
}

export function hasKeyboard(input: unknown): boolean {
  const result = normalizeKeyboardPayload(input)
  return result.ok && result.payload !== null
}

/** Konversi payload keyboard menjadi baris builder (best-effort untuk data invalid). */
export function keyboardPayloadToRows(input: unknown): { kind: KeyboardKind; rows: KeyboardRows; errors: string[] } {
  const result = normalizeKeyboardPayload(input)
  return { kind: result.kind, rows: result.rows, errors: result.errors }
}

/**
 * Bentuk payload mentah dari baris builder tanpa validasi penuh.
 * Dipakai untuk preview dan mempertahankan state invalid agar tidak hilang diam-diam.
 */
export function rowsToRawKeyboardPayload(kind: KeyboardKind, rows: KeyboardRows): KeyboardPayload | null {
  if (kind === 'none') return null
  const safeRows = Array.isArray(rows) ? rows : []
  if (kind === 'inline') {
    return {
      inline_keyboard: safeRows.map((row) =>
        (Array.isArray(row) ? row : []).map((button) => {
          const text = typeof button?.text === 'string' ? button.text : ''
          const url = typeof button?.url === 'string' ? button.url.trim() : ''
          if (url) return { text, url }
          const callback = typeof button?.callback_data === 'string' && button.callback_data !== '' ? button.callback_data : text
          return { text, callback_data: callback }
        }),
      ),
    }
  }
  return {
    keyboard: safeRows.map((row) =>
      (Array.isArray(row) ? row : []).map((button) => ({ text: typeof button?.text === 'string' ? button.text : '' })),
    ),
    resize_keyboard: true,
    one_time_keyboard: false,
  }
}

/** Konversi baris builder menjadi payload valid/ternormalisasi. */
export function rowsToKeyboardPayload(kind: KeyboardKind, rows: KeyboardRows): KeyboardParseResult {
  if (kind === 'none') return emptyResult()
  return normalizeKeyboardPayload(rowsToRawKeyboardPayload(kind, rows))
}

/**
 * Kompatibilitas builder lama (MessageComposer): tanpa keyboard/baris kosong
 * menghasilkan undefined; payload valid ternormalisasi; payload invalid tetap
 * dikembalikan apa adanya agar tidak hilang diam-diam sebelum backend menolak.
 */
export function buildKeyboardPayload(kind: KeyboardKind, rows: KeyboardRows): KeyboardPayload | undefined {
  if (kind === 'none' || !Array.isArray(rows) || rows.length === 0) return undefined
  const result = rowsToKeyboardPayload(kind, rows)
  if (result.ok) return result.payload ?? undefined
  return rowsToRawKeyboardPayload(kind, rows) ?? undefined
}

/** Parse JSON mentah keyboard dengan pesan error Bahasa Indonesia. */
export function parseKeyboardJson(text: string): KeyboardParseResult {
  if (text.trim() === '') {
    return errorResult(text, ['JSON keyboard tidak boleh kosong.'])
  }
  let parsed: unknown
  try {
    parsed = JSON.parse(text) as unknown
  } catch {
    return errorResult(text, ['JSON keyboard tidak valid. Periksa tanda koma, kurung, dan tanda kutip.'])
  }
  if (parsed === null) return emptyResult()
  const result = normalizeKeyboardPayload(parsed)
  return result.ok ? result : { ...result, value: parsed }
}
