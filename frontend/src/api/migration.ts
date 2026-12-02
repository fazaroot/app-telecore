import { Capacitor } from '@capacitor/core'
import { Directory, Filesystem } from '@capacitor/filesystem'
import { ApiError, apiRequest, getBaseUrl } from './client'
import { useSettingsStore, useUiStore } from '../stores/settings'
import type { ApiEnvelope } from '../types'

/**
 * API migrasi data TeleCore (v1.6): paket terenkripsi passphrase untuk
 * memindahkan data antar backend (Remote ↔ On-device).
 *
 * Kontrak backend:
 *   POST /api/migration/export {passphrase} → file unduhan octet-stream
 *   POST /api/migration/preview (multipart file, passphrase) → ringkasan
 *   POST /api/migration/import (multipart file, passphrase, confirm="true")
 *   POST /api/migration/export-to-telegram {passphrase, bot_id, chat_id}
 *
 * Passphrase hanya diteruskan ke backend; tidak pernah dicatat di log.
 */

export interface MigrationSecretsSummary {
  bots: number
  webhooks: number
  ai_providers: number
  undecryptable: number
}

export interface MigrationPreview {
  source_version: string
  created_at: string
  counts: Record<string, number>
  warnings: string[]
  secrets: MigrationSecretsSummary
}

export interface MigrationImportResult {
  pre_import_backup_id: string | number
  counts: Record<string, number>
  warnings: string[]
  secrets_transformed: number
  secrets_cleared: number
  polling_restarted: boolean
}

export interface MigrationTelegramResult {
  sent: boolean
  filename: string
  size_bytes: number
}

export interface MigrationExportResult {
  filename: string
  /** Path/URI file tersimpan di perangkat (native); null di web. */
  savedPath: string | null
  native: boolean
}

const FALLBACK_FILENAME = 'telecore-migration.telecore-migration'

/** Ambil filename dari header Content-Disposition (filename* atau filename). */
export function parseContentDispositionFilename(header: string | null): string | null {
  if (!header) return null
  const star = /filename\*\s*=\s*(?:UTF-8'')?([^;]+)/i.exec(header)
  if (star) {
    const raw = star[1].trim().replace(/^"|"$/g, '')
    try {
      return decodeURIComponent(raw)
    } catch {
      return raw
    }
  }
  const plain = /filename\s*=\s*"?([^";]+)"?/i.exec(header)
  if (plain) return plain[1].trim()
  return null
}

async function parseJsonSafe(res: Response): Promise<unknown> {
  const text = await res.text()
  if (!text) return null
  try {
    return JSON.parse(text)
  } catch {
    return text
  }
}

function errorFromEnvelope(parsed: unknown, status: number): ApiError {
  const env = parsed as ApiEnvelope<unknown> | null
  const message =
    (env && typeof env === 'object' && env.error?.message) ||
    (typeof parsed === 'string' ? parsed : null) ||
    `Permintaan gagal (HTTP ${status})`
  return new ApiError(message, env && typeof env === 'object' ? env.error?.code : undefined, status)
}

function blobToBase64(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => {
      const result = typeof reader.result === 'string' ? reader.result : ''
      const comma = result.indexOf(',')
      resolve(comma >= 0 ? result.slice(comma + 1) : result)
    }
    reader.onerror = () => reject(new Error('Gagal membaca paket migrasi.'))
    reader.readAsDataURL(blob)
  })
}

function isNativeAndroid(): boolean {
  try {
    return Capacitor.isNativePlatform() && Capacitor.getPlatform() === 'android'
  } catch {
    return false
  }
}

/**
 * Ekspor paket migrasi terenkripsi. Di Android native file disimpan ke
 * Documents/TeleCore/<filename>; di web diunduh lewat anchor seperti
 * apiDownload. Mengembalikan nama file dan path tersimpan (bila native).
 */
export async function exportMigration(passphrase: string): Promise<MigrationExportResult> {
  const headers: Record<string, string> = { 'Content-Type': 'application/json' }
  const apiKey = useSettingsStore.getState().apiKey
  if (apiKey) headers['X-API-Key'] = apiKey

  let res: Response
  try {
    res = await fetch(`${getBaseUrl()}/api/migration/export`, {
      method: 'POST',
      headers,
      body: JSON.stringify({ passphrase }),
    })
  } catch {
    useUiStore.getState().setBackendReachable(false)
    throw new ApiError('Backend tidak dapat dijangkau. Periksa alamat server di Settings.', 'NETWORK_ERROR')
  }
  useUiStore.getState().setBackendReachable(true)

  if (!res.ok) {
    throw errorFromEnvelope(await parseJsonSafe(res), res.status)
  }

  const filename = parseContentDispositionFilename(res.headers.get('Content-Disposition')) ?? FALLBACK_FILENAME
  const blob = await res.blob()

  if (isNativeAndroid()) {
    const data = await blobToBase64(blob)
    const written = await Filesystem.writeFile({
      path: `TeleCore/${filename}`,
      directory: Directory.Documents,
      data,
      recursive: true,
    })
    return { filename, savedPath: written.uri ?? `Documents/TeleCore/${filename}`, native: true }
  }

  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = filename
  document.body.appendChild(a)
  a.click()
  a.remove()
  window.setTimeout(() => URL.revokeObjectURL(url), 5000)
  return { filename, savedPath: null, native: false }
}

/** Pratinjau isi paket migrasi tanpa mengubah data. */
export async function previewMigration(file: File, passphrase: string): Promise<MigrationPreview> {
  const form = new FormData()
  form.append('file', file)
  form.append('passphrase', passphrase)
  return apiRequest<MigrationPreview>('/api/migration/preview', { method: 'POST', body: form })
}

/** Impor paket migrasi: mengganti seluruh data (backend membuat backup pra-impor). */
export async function importMigration(file: File, passphrase: string): Promise<MigrationImportResult> {
  const form = new FormData()
  form.append('file', file)
  form.append('passphrase', passphrase)
  form.append('confirm', 'true')
  return apiRequest<MigrationImportResult>('/api/migration/import', { method: 'POST', body: form })
}

/** Kirim paket migrasi terenkripsi ke chat Telegram lewat bot yang dipilih. */
export async function exportMigrationToTelegram(
  passphrase: string,
  botId: string | number,
  chatId: number,
): Promise<MigrationTelegramResult> {
  return apiRequest<MigrationTelegramResult>('/api/migration/export-to-telegram', {
    method: 'POST',
    body: { passphrase, bot_id: botId, chat_id: chatId },
  })
}
