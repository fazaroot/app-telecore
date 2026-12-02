import { beforeEach, describe, expect, it, vi } from 'vitest'

/**
 * v1.6 API migrasi: parsing Content-Disposition, FormData preview/impor,
 * dan penyimpanan file native ke Documents/TeleCore.
 * client.apiRequest, Capacitor, dan Filesystem di-mock.
 */
const TEST_PASSPHRASE = 'passphrase-uji-saja'

vi.mock('../api/client', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../api/client')>()
  return {
    ...actual,
    apiRequest: vi.fn(async () => ({})),
    getBaseUrl: () => 'http://127.0.0.1:1945',
  }
})

vi.mock('@capacitor/core', () => ({
  Capacitor: {
    isNativePlatform: () => true,
    getPlatform: () => 'android',
  },
}))

const { writeFileMock } = vi.hoisted(() => ({
  writeFileMock: vi.fn(
    async (_options: { path: string; directory: string; data: string; recursive?: boolean }) => ({
      uri: 'file:///documents/TeleCore/telecore-migration-x.telecore-migration',
    }),
  ),
}))
vi.mock('@capacitor/filesystem', () => ({
  Directory: { Documents: 'DOCUMENTS' },
  Filesystem: { writeFile: writeFileMock },
}))

import { apiRequest } from '../api/client'
import {
  exportMigration,
  exportMigrationToTelegram,
  importMigration,
  parseContentDispositionFilename,
  previewMigration,
} from '../api/migration'

const apiRequestMock = vi.mocked(apiRequest)

describe('parseContentDispositionFilename (v1.6)', () => {
  it('membaca filename biasa dan filename* UTF-8', () => {
    expect(parseContentDispositionFilename('attachment; filename="telecore-migration-1.telecore-migration"')).toBe(
      'telecore-migration-1.telecore-migration',
    )
    expect(parseContentDispositionFilename("attachment; filename*=UTF-8''telecore-migration-2.telecore-migration")).toBe(
      'telecore-migration-2.telecore-migration',
    )
    expect(parseContentDispositionFilename(null)).toBeNull()
    expect(parseContentDispositionFilename('attachment')).toBeNull()
  })
})

describe('preview/impor migrasi (v1.6)', () => {
  beforeEach(() => {
    apiRequestMock.mockClear()
  })

  it('preview mengirim multipart file + passphrase', async () => {
    const file = new File(['isi'], 'paket.telecore-migration')
    await previewMigration(file, TEST_PASSPHRASE)
    expect(apiRequestMock).toHaveBeenCalledTimes(1)
    const [path, options] = apiRequestMock.mock.calls[0]
    expect(path).toBe('/api/migration/preview')
    const form = (options as { body: FormData }).body
    expect(form.get('file')).toBe(file)
    expect(form.get('passphrase')).toBe(TEST_PASSPHRASE)
    expect(form.get('confirm')).toBeNull()
  })

  it('impor mengirim confirm="true"', async () => {
    const file = new File(['isi'], 'paket.telecore-migration')
    await importMigration(file, TEST_PASSPHRASE)
    const [path, options] = apiRequestMock.mock.calls[0]
    expect(path).toBe('/api/migration/import')
    const form = (options as { body: FormData }).body
    expect(form.get('confirm')).toBe('true')
  })

  it('kirim ke Telegram mengirim bot_id dan chat_id numerik', async () => {
    await exportMigrationToTelegram(TEST_PASSPHRASE, 'b1', -100123)
    expect(apiRequestMock).toHaveBeenCalledWith('/api/migration/export-to-telegram', {
      method: 'POST',
      body: { passphrase: TEST_PASSPHRASE, bot_id: 'b1', chat_id: -100123 },
    })
  })
})

describe('ekspor migrasi native (v1.6)', () => {
  beforeEach(() => {
    writeFileMock.mockClear()
  })

  it('menyimpan paket ke Documents/TeleCore dengan nama dari Content-Disposition', async () => {
    const blob = new Blob(['paket-uji'], { type: 'application/octet-stream' })
    const fetchMock = vi.fn(async () => ({
      ok: true,
      status: 200,
      headers: {
        get: (name: string) =>
          name.toLowerCase() === 'content-disposition'
            ? 'attachment; filename="telecore-migration-x.telecore-migration"'
            : null,
      },
      blob: async () => blob,
      text: async () => '',
    }))
    vi.stubGlobal('fetch', fetchMock)

    const result = await exportMigration(TEST_PASSPHRASE)

    expect(fetchMock).toHaveBeenCalledWith(
      'http://127.0.0.1:1945/api/migration/export',
      expect.objectContaining({ method: 'POST' }),
    )
    expect(writeFileMock).toHaveBeenCalledTimes(1)
    const writeOptions = writeFileMock.mock.calls[0][0]
    expect(writeOptions.path).toBe('TeleCore/telecore-migration-x.telecore-migration')
    expect(writeOptions.directory).toBe('DOCUMENTS')
    expect(writeOptions.recursive).toBe(true)
    expect(writeOptions.data.length).toBeGreaterThan(0)
    expect(result.filename).toBe('telecore-migration-x.telecore-migration')
    expect(result.native).toBe(true)
    expect(result.savedPath).toContain('TeleCore/telecore-migration-x.telecore-migration')

    vi.unstubAllGlobals()
  })

  it('error envelope backend diteruskan sebagai ApiError', async () => {
    const fetchMock = vi.fn(async () => ({
      ok: false,
      status: 400,
      headers: { get: () => null },
      blob: async () => new Blob([]),
      text: async () => JSON.stringify({ success: false, error: { code: 'BAD', message: 'Passphrase salah.' } }),
    }))
    vi.stubGlobal('fetch', fetchMock)

    await expect(exportMigration(TEST_PASSPHRASE)).rejects.toThrow('Passphrase salah.')
    expect(writeFileMock).not.toHaveBeenCalled()

    vi.unstubAllGlobals()
  })
})
