import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

/**
 * v1.5 UI: panel backend perangkat menampilkan cek spesifikasi per item dan
 * status backend lokal; state tidak tersedia ditampilkan jujur.
 * Modul api/onDeviceBackend di-mock agar tidak menyentuh plugin native.
 */
vi.mock('../api/onDeviceBackend', () => ({
  getOnDeviceSpecs: vi.fn(async () => ({
    available: true,
    gate: {
      eligible: true,
      items: [
        { id: 'android_sdk', label: 'Versi Android', status: 'pass', detail: 'Android API 35 (minimal 26).' },
        { id: 'ram_total', label: 'RAM total', status: 'warning', detail: 'RAM total 3.0 GB di bawah 4 GB.' },
      ],
      warnings: ['RAM total 3.0 GB di bawah 4 GB.'],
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
  // v1.6: supervisor (mock aditif agar panel supervisor tidak crash)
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
  restartOnDeviceBackend: vi.fn(async () => ({})),
  restartBackend: vi.fn(async () => ({})),
  getDiagnosticReport: vi.fn(async () => ({ available: true, report: 'laporan' })),
  openBatterySettings: vi.fn(async () => ({ available: true, opened: true })),
}))

import { OnDeviceBackendSection } from '../components/OnDeviceBackendSection'

describe('panel backend perangkat (v1.5)', () => {
  it('menampilkan item spesifikasi lolos/peringatan dan status berjalan', async () => {
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
    })
    render(
      <QueryClientProvider client={queryClient}>
        <OnDeviceBackendSection />
      </QueryClientProvider>,
    )

    expect(await screen.findByText('Versi Android')).toBeInTheDocument()
    expect(await screen.findByText('RAM total')).toBeInTheDocument()
    expect(screen.getByText('Lolos')).toBeInTheDocument()
    expect(screen.getByText('Peringatan')).toBeInTheDocument()
    expect(await screen.findByText(/Berjalan di http:\/\/127\.0\.0\.1:1945/)).toBeInTheDocument()
    expect(screen.getByText('Gunakan backend perangkat')).toBeInTheDocument()
    expect(screen.getByText('Tes backend perangkat')).toBeInTheDocument()
  })
})
