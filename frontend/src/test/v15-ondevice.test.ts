import { describe, expect, it, vi } from 'vitest'

/**
 * v1.5 mode on-device: gerbang spesifikasi (fungsi murni), peralihan mode
 * di store, dan self-test dengan plugin mock.
 * @capacitor/core di-mock sebagai Android native agar wrapper plugin aktif.
 */
vi.mock('@capacitor/core', () => ({
  Capacitor: {
    isNativePlatform: () => true,
    getPlatform: () => 'android',
  },
  registerPlugin: () => ({}),
}))

import {
  evaluateSpecGate,
  runOnDeviceSelfTest,
  type OnDeviceStatus,
  type RawSpecs,
  type TeleCoreBackendPlugin,
} from '../api/onDeviceBackend'
import { useSettingsStore } from '../stores/settings'

const GOOD_SPECS: RawSpecs = {
  sdkInt: 35,
  abis: ['arm64-v8a', 'armeabi-v7a'],
  nativeLoaded: true,
  nativeLoadError: null,
  totalRamBytes: 8 * 1024 * 1024 * 1024,
  lowRamDevice: false,
  freeBytes: 10 * 1024 * 1024 * 1024,
  batteryOptimizationActive: false,
}

function itemStatus(raw: RawSpecs, id: string) {
  return evaluateSpecGate(raw).items.find((i) => i.id === id)?.status
}

describe('gerbang spesifikasi on-device (v1.5)', () => {
  it('perangkat bagus: eligible, semua lolos, tanpa peringatan', () => {
    const gate = evaluateSpecGate(GOOD_SPECS)
    expect(gate.eligible).toBe(true)
    expect(gate.items.every((i) => i.status === 'pass')).toBe(true)
    expect(gate.warnings).toEqual([])
  })

  it('SDK di bawah 26 gagal (syarat keras)', () => {
    const gate = evaluateSpecGate({ ...GOOD_SPECS, sdkInt: 25 })
    expect(gate.eligible).toBe(false)
    expect(itemStatus({ ...GOOD_SPECS, sdkInt: 25 }, 'android_sdk')).toBe('fail')
  })

  it('ABI arm64-v8a tidak ada gagal', () => {
    const raw = { ...GOOD_SPECS, abis: ['armeabi-v7a'] }
    expect(evaluateSpecGate(raw).eligible).toBe(false)
    expect(itemStatus(raw, 'abi_arm64')).toBe('fail')
  })

  it('library native gagal dimuat gagal dengan detail error', () => {
    const raw = { ...GOOD_SPECS, nativeLoaded: false, nativeLoadError: 'dlopen failed' }
    const gate = evaluateSpecGate(raw)
    expect(gate.eligible).toBe(false)
    const item = gate.items.find((i) => i.id === 'native_library')
    expect(item?.status).toBe('fail')
    expect(item?.detail).toContain('dlopen failed')
  })

  it('RAM di bawah 2 GB gagal; RAM 3 GB peringatan tapi eligible', () => {
    const low = { ...GOOD_SPECS, totalRamBytes: 1.5 * 1024 * 1024 * 1024 }
    expect(evaluateSpecGate(low).eligible).toBe(false)
    expect(itemStatus(low, 'ram_total')).toBe('fail')

    const mid = { ...GOOD_SPECS, totalRamBytes: 3 * 1024 * 1024 * 1024 }
    const gate = evaluateSpecGate(mid)
    expect(gate.eligible).toBe(true)
    expect(itemStatus(mid, 'ram_total')).toBe('warning')
    expect(gate.warnings.length).toBeGreaterThan(0)
  })

  it('lowRamDevice gagal meski RAM besar', () => {
    const raw = { ...GOOD_SPECS, lowRamDevice: true }
    expect(evaluateSpecGate(raw).eligible).toBe(false)
    expect(itemStatus(raw, 'low_ram_device')).toBe('fail')
  })

  it('ruang kosong <200 MB gagal; 300 MB peringatan tapi eligible', () => {
    const low = { ...GOOD_SPECS, freeBytes: 100 * 1024 * 1024 }
    expect(evaluateSpecGate(low).eligible).toBe(false)
    expect(itemStatus(low, 'free_storage')).toBe('fail')

    const mid = { ...GOOD_SPECS, freeBytes: 300 * 1024 * 1024 }
    expect(evaluateSpecGate(mid).eligible).toBe(true)
    expect(itemStatus(mid, 'free_storage')).toBe('warning')
  })

  it('optimasi baterai aktif adalah peringatan, bukan kegagalan', () => {
    const raw = { ...GOOD_SPECS, batteryOptimizationActive: true }
    const gate = evaluateSpecGate(raw)
    expect(gate.eligible).toBe(true)
    expect(itemStatus(raw, 'battery_optimization')).toBe('warning')
  })
})

describe('peralihan mode backend di store (v1.5)', () => {
  it('default remote, WakeLock on, auto-start off; setter bekerja', () => {
    const store = useSettingsStore.getState()
    expect(store.backendMode).toBe('remote')
    expect(store.wakeLockOnDevice).toBe(true)
    expect(store.autoStartOnDevice).toBe(false)

    store.setBackendMode('ondevice')
    store.setAutoStartOnDevice(true)
    store.setWakeLockOnDevice(false)
    const next = useSettingsStore.getState()
    expect(next.backendMode).toBe('ondevice')
    expect(next.autoStartOnDevice).toBe(true)
    expect(next.wakeLockOnDevice).toBe(false)

    // Mode remote tidak mengubah baseUrl/apiKey yang sudah ada.
    next.setBackendMode('remote')
    expect(useSettingsStore.getState().backendMode).toBe('remote')
  })
})

function mockStatus(running: boolean): Omit<OnDeviceStatus, 'available'> {
  return {
    state: running ? 'running' : 'stopped',
    running,
    lastError: null,
    baseUrl: 'http://127.0.0.1:1945',
    port: 1945,
    autoStart: false,
    wakeLock: true,
    nativeLoaded: true,
    nativeLoadError: null,
    notificationsEnabled: true,
  }
}

function mockPlugin(overrides: Partial<TeleCoreBackendPlugin> = {}): TeleCoreBackendPlugin {
  let running = false
  return {
    getSpecs: vi.fn(async () => ({
      eligible: true,
      items: evaluateSpecGate(GOOD_SPECS).items,
      warnings: [],
      raw: GOOD_SPECS,
    })),
    start: vi.fn(async () => {
      running = true
      return mockStatus(true)
    }),
    stop: vi.fn(async () => {
      running = false
      return mockStatus(false)
    }),
    status: vi.fn(async () => mockStatus(running)),
    getConnection: vi.fn(async () => ({ baseUrl: 'http://127.0.0.1:1945', apiKey: 'test-key' })),
    setAutoStart: vi.fn(async () => mockStatus(running)),
    // v1.6: metode supervisor pada kontrak plugin (stub aditif)
    getSupervisorStatus: vi.fn(async () => ({
      enabled: true,
      expectedRunning: running,
      nativeRunning: running,
      healthOk: running,
      restartCount: 0,
      lastRestartAt: null,
      lastRestartReason: null,
      lastHealthOkAt: null,
      backendStartedAt: null,
      nextRestartAt: null,
      batteryOptimizationActive: false,
      lastError: null,
    })),
    setSupervisorEnabled: vi.fn(async () => ({
      enabled: true,
      expectedRunning: running,
      nativeRunning: running,
      healthOk: running,
      restartCount: 0,
      lastRestartAt: null,
      lastRestartReason: null,
      lastHealthOkAt: null,
      backendStartedAt: null,
      nextRestartAt: null,
      batteryOptimizationActive: false,
      lastError: null,
    })),
    restartBackend: vi.fn(async () => ({
      enabled: true,
      expectedRunning: true,
      nativeRunning: true,
      healthOk: true,
      restartCount: 1,
      lastRestartAt: null,
      lastRestartReason: 'manual',
      lastHealthOkAt: null,
      backendStartedAt: null,
      nextRestartAt: null,
      batteryOptimizationActive: false,
      lastError: null,
    })),
    getDiagnosticReport: vi.fn(async () => ({ report: 'laporan diagnostik test' })),
    openBatterySettings: vi.fn(async () => ({ opened: true })),
    ...overrides,
  }
}

function fakeResponse(ok: boolean, status: number, body: string): Response {
  return { ok, status, text: async () => body } as unknown as Response
}

describe('self-test backend perangkat (v1.5)', () => {
  it('berhasil: backend dimulai lalu /api/health OK', async () => {
    const plugin = mockPlugin()
    const fetchFn = vi.fn(async () => fakeResponse(true, 200, '{"status":"ok"}'))
    const result = await runOnDeviceSelfTest({
      plugin,
      fetchFn: fetchFn as unknown as typeof fetch,
      sleep: async () => {},
      healthAttempts: 2,
      healthDelayMs: 1,
    })
    expect(result.ok).toBe(true)
    expect(plugin.start).toHaveBeenCalled()
    expect(fetchFn).toHaveBeenCalledWith('http://127.0.0.1:1945/api/health')
    expect(result.raw).toContain('BERHASIL')
  })

  it('gagal health: hasil akhir gagal dan detail HTTP tercatat', async () => {
    const plugin = mockPlugin()
    const fetchFn = vi.fn(async () => fakeResponse(false, 503, 'backend down'))
    const result = await runOnDeviceSelfTest({
      plugin,
      fetchFn: fetchFn as unknown as typeof fetch,
      sleep: async () => {},
      healthAttempts: 2,
      healthDelayMs: 1,
    })
    expect(result.ok).toBe(false)
    const healthStep = result.steps.find((s) => s.label.includes('/api/health'))
    expect(healthStep?.ok).toBe(false)
    expect(healthStep?.detail).toContain('503')
    expect(result.raw).toContain('GAGAL')
  })

  it('tidak eligible: backend tidak dimulai', async () => {
    const plugin = mockPlugin({
      getSpecs: vi.fn(async () => {
        const raw = { ...GOOD_SPECS, abis: ['armeabi-v7a'] }
        const gate = evaluateSpecGate(raw)
        return { ...gate, raw }
      }),
    })
    const result = await runOnDeviceSelfTest({
      plugin,
      fetchFn: vi.fn(async () => fakeResponse(true, 200, '{}')) as unknown as typeof fetch,
      sleep: async () => {},
    })
    expect(result.ok).toBe(false)
    expect(plugin.start).not.toHaveBeenCalled()
  })
})
