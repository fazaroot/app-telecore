import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

/**
 * v1.7 UI backup ke Telegram + restore dari file.
 * Modul api/misc, api/bots, api/watchdog, api/migration, api/ai, dan
 * api/onDeviceBackend di-mock agar tidak menyentuh backend/plugin native.
 * Passphrase di test ini string palsu khusus test.
 */
const TEST_PASSPHRASE = 'passphrase-uji-saja'

vi.mock('../api/misc', () => ({
  fetchBackups: vi.fn(async () => [
    {
      id: 'bk1',
      name: 'backup-uji.enc',
      filename: 'backup-uji.enc',
      size_bytes: 2048,
      created_at: '2026-12-01T00:00:00Z',
    },
  ]),
  createBackup: vi.fn(async () => ({ id: 'bk-baru' })),
  restoreBackup: vi.fn(async () => ({})),
  deleteBackup: vi.fn(async () => {}),
  sendBackupToTelegram: vi.fn(async () => ({
    sent: true,
    backup_id: 'bk1',
    filename: 'backup-uji.enc',
    size_bytes: 2048,
    chat_id: -100123,
    message_id: 42,
  })),
  restoreBackupUpload: vi.fn(async () => ({
    restored: true,
    restart_required: true,
    requires_restart: true,
    pre_restore_backup_id: 'pra-1',
    message: 'Restore diterima.',
  })),
  fetchAutoBackupSettings: vi.fn(async () => ({
    enabled: true,
    frequency: 'daily',
    hour: 2,
    retention: 7,
    telegram_enabled: false,
    telegram_bot_id: null,
    telegram_chat_id: null,
    last_telegram_delivery_at: '2026-12-01T02:00:00Z',
    last_telegram_error: null,
  })),
  updateAutoBackupSettings: vi.fn(async (settings: unknown) => settings),
  fetchAppSettings: vi.fn(async () => ({ theme: 'light' })),
  updateAppSettings: vi.fn(async () => ({ theme: 'light' })),
}))

vi.mock('../api/bots', () => ({
  fetchBots: vi.fn(async () => [{ id: 'b1', name: 'Bot Uji', username: 'bot_uji' }]),
  fetchHealth: vi.fn(async () => ({ status: 'ok', version: '1.7.0' })),
}))

vi.mock('../api/watchdog', () => ({
  fetchWatchdogStatus: vi.fn(async () => ({ interval_minutes: 5, auto_restart: true })),
  updateWatchdogSettings: vi.fn(async () => ({})),
}))

vi.mock('../api/migration', () => ({
  exportMigration: vi.fn(async () => ({
    filename: 'telecore-migration-20261202.telecore-migration',
    savedPath: null,
    native: false,
  })),
  previewMigration: vi.fn(async () => ({
    source_version: '1.6.0',
    created_at: '2026-12-01T00:00:00Z',
    counts: { bots: 1 },
    warnings: [],
    secrets: { bots: 1, webhooks: 0, ai_providers: 0, undecryptable: 0 },
  })),
  importMigration: vi.fn(async () => ({
    pre_import_backup_id: 'backup-123',
    counts: { bots: 1 },
    warnings: [],
    secrets_transformed: 1,
    secrets_cleared: 0,
    polling_restarted: true,
  })),
  exportMigrationToTelegram: vi.fn(async () => ({
    sent: true,
    filename: 'telecore-migration-20261202.telecore-migration',
    size_bytes: 2048,
  })),
}))

vi.mock('../api/ai', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../api/ai')>()
  return {
    ...actual,
    fetchAiProviders: vi.fn(async () => []),
    createAiProvider: vi.fn(async () => ({})),
    updateAiProvider: vi.fn(async () => ({})),
    deleteAiProvider: vi.fn(async () => {}),
    testAiProvider: vi.fn(async () => ({})),
  }
})

vi.mock('../api/onDeviceBackend', () => ({
  getOnDeviceSpecs: vi.fn(async () => ({
    available: true,
    gate: {
      eligible: true,
      items: [
        { id: 'android_sdk', label: 'Versi Android', status: 'pass', detail: 'Android API 35 (minimal 26).' },
      ],
      warnings: [],
    },
  })),
  getOnDeviceStatus: vi.fn(async () => ({
    available: true,
    state: 'running',
    running: true,
    lastError: null,
    baseUrl: 'http://127.0.0.1:1945',
    port: 1945,
    autoStart: false,
    wakeLock: true,
    nativeLoaded: true,
    nativeLoadError: null,
    notificationsEnabled: true,
  })),
  startOnDeviceBackend: vi.fn(async () => ({})),
  stopOnDeviceBackend: vi.fn(async () => ({})),
  getOnDeviceConnection: vi.fn(async () => ({ baseUrl: 'http://127.0.0.1:1945', apiKey: 'x' })),
  setOnDeviceAutoStart: vi.fn(async () => ({})),
  runOnDeviceSelfTest: vi.fn(async () => ({ ok: true, steps: [], raw: 'ok' })),
  getSupervisorStatus: vi.fn(async () => ({
    available: true,
    enabled: true,
    expectedRunning: true,
    nativeRunning: true,
    healthOk: true,
    restartCount: 0,
    lastRestartAt: null,
    lastRestartReason: null,
    lastHealthOkAt: null,
    backendStartedAt: null,
    nextRestartAt: null,
    batteryOptimizationActive: false,
    lastError: null,
  })),
  setSupervisorEnabled: vi.fn(async () => ({})),
  restartOnDeviceBackend: vi.fn(async () => ({ available: true })),
  restartBackend: vi.fn(async () => ({ available: true })),
  getDiagnosticReport: vi.fn(async () => ({ available: true, report: 'laporan diagnostik uji' })),
  openBatterySettings: vi.fn(async () => ({ available: true, opened: true })),
}))

import { restoreBackupUpload, sendBackupToTelegram, updateAutoBackupSettings } from '../api/misc'
import { restartOnDeviceBackend } from '../api/onDeviceBackend'
import { SettingsPage } from '../pages/SettingsPage'
import { useSettingsStore } from '../stores/settings'

const sendBackupToTelegramMock = vi.mocked(sendBackupToTelegram)
const restoreBackupUploadMock = vi.mocked(restoreBackupUpload)
const updateAutoBackupSettingsMock = vi.mocked(updateAutoBackupSettings)
const restartMock = vi.mocked(restartOnDeviceBackend)

function renderSettings() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
  })
  return render(
    <QueryClientProvider client={queryClient}>
      <SettingsPage />
    </QueryClientProvider>,
  )
}

describe('backup ke Telegram (v1.7)', () => {
  beforeEach(() => {
    sendBackupToTelegramMock.mockClear()
    restoreBackupUploadMock.mockClear()
    updateAutoBackupSettingsMock.mockClear()
    restartMock.mockClear()
    useSettingsStore.setState({ backendMode: 'remote' })
  })

  it('dialog kirim ke Telegram memanggil API dengan bot dan chat yang benar', async () => {
    renderSettings()

    const item = (await screen.findByText('backup-uji.enc')).closest('li')
    expect(item).not.toBeNull()
    fireEvent.click(within(item as HTMLElement).getByText('Kirim ke Telegram'))

    const botSelect = await screen.findByLabelText('Bot pengirim backup')
    expect(screen.getByText(/Passphrase tidak ikut terkirim/)).toBeInTheDocument()
    expect(screen.getByText(/50 MB/)).toBeInTheDocument()

    fireEvent.change(botSelect, { target: { value: 'b1' } })
    fireEvent.change(screen.getByLabelText('Chat ID tujuan backup'), { target: { value: '-100123' } })

    const dialogBody = botSelect.closest('div')
    expect(dialogBody).not.toBeNull()
    fireEvent.click(within(dialogBody as HTMLElement).getByText('Kirim ke Telegram'))

    await waitFor(() => expect(sendBackupToTelegramMock).toHaveBeenCalledWith('bk1', 'b1', -100123))
  })

  it('toggle auto-backup Telegram ikut terkirim saat simpan dan status terakhir tampil', async () => {
    renderSettings()

    expect(await screen.findByText(/Pengiriman Telegram terakhir berhasil/)).toBeInTheDocument()

    fireEvent.click(screen.getByLabelText('Kirim hasil auto-backup ke Telegram'))
    fireEvent.change(screen.getByLabelText('Bot pengirim auto-backup'), { target: { value: 'b1' } })
    fireEvent.change(screen.getByLabelText('Chat ID tujuan auto-backup'), { target: { value: '777' } })
    fireEvent.click(screen.getByText('Simpan Auto-Backup'))

    await waitFor(() =>
      expect(updateAutoBackupSettingsMock).toHaveBeenCalledWith(
        expect.objectContaining({ telegram_enabled: true, telegram_bot_id: 'b1', telegram_chat_id: 777 }),
      ),
    )
  })

  it('toggle Telegram aktif tanpa bot ditolak di UI tanpa memanggil API', async () => {
    renderSettings()

    fireEvent.click(await screen.findByLabelText('Kirim hasil auto-backup ke Telegram'))
    fireEvent.click(screen.getByText('Simpan Auto-Backup'))

    expect(await screen.findByText('Pilih bot pengirim untuk pengiriman Telegram.')).toBeInTheDocument()
    expect(updateAutoBackupSettingsMock).not.toHaveBeenCalled()
  })

  it('restore dari file memanggil restoreBackupUpload setelah konfirmasi (mode remote)', async () => {
    renderSettings()

    expect(await screen.findByText(/kunci enkripsi backend tujuan sama/)).toBeInTheDocument()

    const file = new File(['isi-backup'], 'backup-uji.enc', { type: 'application/octet-stream' })
    fireEvent.change(screen.getByLabelText('Passphrase backup'), { target: { value: TEST_PASSPHRASE } })
    fireEvent.change(screen.getByLabelText('File backup (.enc)'), { target: { files: [file] } })
    fireEvent.click(screen.getByRole('button', { name: 'Restore dari file' }))

    expect(await screen.findByText(/Backup pra-restore dibuat otomatis/)).toBeInTheDocument()
    expect(restoreBackupUploadMock).not.toHaveBeenCalled()

    fireEvent.click(screen.getByText('Restore sekarang'))

    await waitFor(() => expect(restoreBackupUploadMock).toHaveBeenCalledWith(file, TEST_PASSPHRASE))
    expect(await screen.findByText(/Restart backend TeleCore di server/)).toBeInTheDocument()
    expect(restartMock).not.toHaveBeenCalled()
  })

  it('restore dari file di mode ondevice memulai ulang backend lokal dan menampilkan health', async () => {
    useSettingsStore.setState({ backendMode: 'ondevice' })
    renderSettings()

    const file = new File(['isi-backup'], 'backup-uji.enc', { type: 'application/octet-stream' })
    fireEvent.change(await screen.findByLabelText('Passphrase backup'), {
      target: { value: TEST_PASSPHRASE },
    })
    fireEvent.change(screen.getByLabelText('File backup (.enc)'), { target: { files: [file] } })
    fireEvent.click(screen.getByRole('button', { name: 'Restore dari file' }))
    fireEvent.click(await screen.findByText('Restore sekarang'))

    await waitFor(() => expect(restoreBackupUploadMock).toHaveBeenCalledWith(file, TEST_PASSPHRASE))
    expect(await screen.findByText(/Backend lokal dimulai ulang — health OK/)).toBeInTheDocument()
    expect(restartMock).toHaveBeenCalledTimes(1)
  })
})
