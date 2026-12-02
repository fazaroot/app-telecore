import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

/**
 * v1.6 UI migrasi data + panel supervisor.
 * Modul api/migration, api/bots, dan api/onDeviceBackend di-mock agar
 * tidak menyentuh backend/plugin native. Passphrase di test ini string
 * palsu khusus test.
 */
const TEST_PASSPHRASE = 'passphrase-uji-saja'

vi.mock('../api/migration', () => ({
  exportMigration: vi.fn(async () => ({
    filename: 'telecore-migration-20261202.telecore-migration',
    savedPath: null,
    native: false,
  })),
  previewMigration: vi.fn(async () => ({
    source_version: '1.5.0',
    created_at: '2026-12-01T00:00:00Z',
    counts: { bots: 2, telegram_users: 5, tabel_asing: 7 },
    warnings: ['Contoh peringatan pratinjau.'],
    secrets: { bots: 2, webhooks: 1, ai_providers: 0, undecryptable: 1 },
  })),
  importMigration: vi.fn(async () => ({
    pre_import_backup_id: 'backup-123',
    counts: { bots: 2, telegram_users: 5 },
    warnings: [],
    secrets_transformed: 3,
    secrets_cleared: 1,
    polling_restarted: true,
  })),
  exportMigrationToTelegram: vi.fn(async () => ({
    sent: true,
    filename: 'telecore-migration-20261202.telecore-migration',
    size_bytes: 2048,
  })),
}))

vi.mock('../api/bots', () => ({
  fetchBots: vi.fn(async () => [{ id: 'b1', name: 'Bot Uji', username: 'bot_uji' }]),
  fetchHealth: vi.fn(async () => ({ status: 'ok', version: '1.6.0' })),
}))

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
    restartCount: 3,
    lastRestartAt: 1764652800000,
    lastRestartReason: 'health gagal',
    lastHealthOkAt: 1764652800000,
    backendStartedAt: 1764652800000,
    nextRestartAt: null,
    batteryOptimizationActive: true,
    lastError: null,
  })),
  setSupervisorEnabled: vi.fn(async () => ({})),
  restartOnDeviceBackend: vi.fn(async () => ({ available: true })),
  restartBackend: vi.fn(async () => ({ available: true })),
  getDiagnosticReport: vi.fn(async () => ({ available: true, report: 'laporan diagnostik uji' })),
  openBatterySettings: vi.fn(async () => ({ available: true, opened: true })),
}))

import { exportMigration, importMigration, previewMigration } from '../api/migration'
import { restartOnDeviceBackend } from '../api/onDeviceBackend'
import { MigrationSection } from '../components/MigrationSection'
import { OnDeviceBackendSection } from '../components/OnDeviceBackendSection'
import { useSettingsStore } from '../stores/settings'

const exportMigrationMock = vi.mocked(exportMigration)
const previewMigrationMock = vi.mocked(previewMigration)
const importMigrationMock = vi.mocked(importMigration)
const restartMock = vi.mocked(restartOnDeviceBackend)

function renderWithClient(ui: React.ReactNode) {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
  })
  return render(<QueryClientProvider client={queryClient}>{ui}</QueryClientProvider>)
}

async function runPreviewFlow() {
  const file = new File(['isi-paket'], 'paket.telecore-migration', { type: 'application/octet-stream' })
  fireEvent.change(screen.getByLabelText('File paket migrasi'), { target: { files: [file] } })
  fireEvent.change(screen.getByLabelText('Passphrase impor'), { target: { value: TEST_PASSPHRASE } })
  fireEvent.click(screen.getByText('Preview'))
  expect(await screen.findByText('Bot: 2')).toBeInTheDocument()
  return file
}

describe('migrasi data (v1.6)', () => {
  beforeEach(() => {
    exportMigrationMock.mockClear()
    previewMigrationMock.mockClear()
    importMigrationMock.mockClear()
    restartMock.mockClear()
    useSettingsStore.setState({ backendMode: 'remote' })
  })

  it('alur preview -> dialog konfirmasi -> impor -> ringkasan tampil', async () => {
    renderWithClient(<MigrationSection />)
    const file = await runPreviewFlow()

    expect(previewMigrationMock).toHaveBeenCalledWith(file, TEST_PASSPHRASE)
    expect(screen.getByText('Pengguna: 5')).toBeInTheDocument()
    expect(screen.getByText('tabel_asing: 7')).toBeInTheDocument()
    expect(screen.getByText('Secret tidak dapat didekripsi: 1')).toBeInTheDocument()
    expect(screen.getByText('Contoh peringatan pratinjau.')).toBeInTheDocument()

    fireEvent.click(screen.getByText('Impor data'))
    expect(await screen.findByText(/Backup pra-impor otomatis dibuat/)).toBeInTheDocument()
    fireEvent.click(screen.getByText('Impor sekarang'))

    expect(await screen.findByText('ID backup pra-impor: backup-123')).toBeInTheDocument()
    expect(screen.getByText('Secret tertransformasi: 3')).toBeInTheDocument()
    expect(screen.getByText('Secret dikosongkan: 1')).toBeInTheDocument()
    expect(screen.getByText('Polling dimulai ulang: Ya')).toBeInTheDocument()
    expect(importMigrationMock).toHaveBeenCalledWith(file, TEST_PASSPHRASE)
    expect(restartMock).not.toHaveBeenCalled()
  })

  it('impor di mode ondevice memulai ulang backend lokal dan menampilkan health', async () => {
    useSettingsStore.setState({ backendMode: 'ondevice' })
    renderWithClient(<MigrationSection />)
    await runPreviewFlow()

    fireEvent.click(screen.getByText('Impor data'))
    fireEvent.click(await screen.findByText('Impor sekarang'))

    expect(await screen.findByText(/Backend lokal dimulai ulang — health OK/)).toBeInTheDocument()
    expect(restartMock).toHaveBeenCalledTimes(1)
  })

  it('passphrase ekspor tidak cocok ditolak di UI tanpa memanggil API', async () => {
    renderWithClient(<MigrationSection />)
    fireEvent.change(screen.getByLabelText('Passphrase ekspor'), { target: { value: 'abcdefgh' } })
    fireEvent.change(screen.getByLabelText('Konfirmasi passphrase ekspor'), { target: { value: 'abcdefgX' } })
    fireEvent.click(screen.getByText('Unduh paket'))

    expect(await screen.findByText('Konfirmasi passphrase tidak cocok.')).toBeInTheDocument()
    expect(exportMigrationMock).not.toHaveBeenCalled()
  })

  it('passphrase ekspor terlalu pendek ditolak di UI', async () => {
    renderWithClient(<MigrationSection />)
    fireEvent.change(screen.getByLabelText('Passphrase ekspor'), { target: { value: 'abc' } })
    fireEvent.change(screen.getByLabelText('Konfirmasi passphrase ekspor'), { target: { value: 'abc' } })
    fireEvent.click(screen.getByText('Unduh paket'))

    expect(await screen.findByText('Passphrase minimal 8 karakter.')).toBeInTheDocument()
    expect(exportMigrationMock).not.toHaveBeenCalled()
  })
})

describe('panel supervisor (v1.6)', () => {
  it('menampilkan jumlah restart, alasan, peringatan baterai; salin laporan memanggil clipboard', async () => {
    const writeText = vi.fn(async () => {})
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })

    renderWithClient(<OnDeviceBackendSection />)

    expect(await screen.findByText('Jumlah restart: 3')).toBeInTheDocument()
    expect(screen.getByText('Alasan restart terakhir: health gagal')).toBeInTheDocument()
    expect(screen.getByText('Buka pengaturan baterai')).toBeInTheDocument()

    fireEvent.click(screen.getByText('Salin laporan diagnostik'))
    await waitFor(() => expect(writeText).toHaveBeenCalledWith('laporan diagnostik uji'))
  })
})
