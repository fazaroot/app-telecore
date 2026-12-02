import { Capacitor, registerPlugin } from '@capacitor/core'
import { useSettingsStore } from '../stores/settings'

/**
 * Wrapper plugin Capacitor "TeleCoreBackend" (backend on-device, v1.5).
 *
 * Kontrak native (Java com.telecore.app.TeleCoreBackendPlugin):
 *   getSpecs()     → { eligible, items, warnings, raw }
 *   start()        → status; menolak dengan pesan Bahasa Indonesia bila
 *                    syarat keras spesifikasi gagal
 *   stop()         → status
 *   status()       → { state, running, lastError, baseUrl, port, autoStart,
 *                      wakeLock, nativeLoaded, nativeLoadError, notificationsEnabled }
 *   getConnection()→ { baseUrl: 'http://127.0.0.1:1945', apiKey }
 *   setAutoStart({ autoStart?, wakeLock? }) → status
 *   getSupervisorStatus() → status supervisor (v1.6)
 *   setSupervisorEnabled({ enabled }) → status supervisor
 *   restartBackend() → status supervisor
 *   getDiagnosticReport() → { report }
 *   openBatterySettings() → { opened }
 *
 * Di web / non-Android semua fungsi mengembalikan status "tidak tersedia"
 * secara jujur tanpa throw.
 */

export const ON_DEVICE_BASE_URL = 'http://127.0.0.1:1945'

export type SpecStatus = 'pass' | 'warning' | 'fail'

export interface SpecItem {
  id: string
  label: string
  status: SpecStatus
  detail: string
}

export interface RawSpecs {
  sdkInt: number
  abis: string[]
  nativeLoaded: boolean
  nativeLoadError?: string | null
  totalRamBytes: number
  lowRamDevice: boolean
  freeBytes: number
  batteryOptimizationActive: boolean
}

export interface SpecGateResult {
  eligible: boolean
  items: SpecItem[]
  warnings: string[]
}

export interface NativeSpecsResult extends SpecGateResult {
  raw?: RawSpecs
}

export type OnDeviceState = 'stopped' | 'running' | 'error' | 'unavailable'

export interface OnDeviceStatus {
  available: boolean
  state: OnDeviceState
  running: boolean
  lastError: string | null
  baseUrl: string
  port: number
  autoStart: boolean
  wakeLock: boolean
  nativeLoaded: boolean
  nativeLoadError: string | null
  notificationsEnabled: boolean
  message?: string
}

export interface OnDeviceConnection {
  baseUrl: string
  apiKey: string
}

/** Status supervisor backend lokal (kontrak plugin v1.6, apa adanya dari native). */
export interface NativeSupervisorStatus {
  enabled: boolean
  expectedRunning: boolean
  nativeRunning: boolean
  healthOk: boolean
  restartCount: number
  lastRestartAt: number | null
  lastRestartReason: string | null
  lastHealthOkAt: number | null
  backendStartedAt: number | null
  nextRestartAt: number | null
  batteryOptimizationActive: boolean
  lastError: string | null
}

export interface SupervisorStatus extends NativeSupervisorStatus {
  available: boolean
  message?: string
}

export interface DiagnosticReport {
  available: boolean
  report: string
  message?: string
}

export interface TeleCoreBackendPlugin {
  getSpecs(): Promise<NativeSpecsResult>
  start(): Promise<Omit<OnDeviceStatus, 'available'>>
  stop(): Promise<Omit<OnDeviceStatus, 'available'>>
  status(): Promise<Omit<OnDeviceStatus, 'available'>>
  getConnection(): Promise<OnDeviceConnection>
  setAutoStart(options: { autoStart?: boolean; wakeLock?: boolean }): Promise<Omit<OnDeviceStatus, 'available'>>
  getSupervisorStatus(): Promise<NativeSupervisorStatus>
  setSupervisorEnabled(options: { enabled: boolean }): Promise<NativeSupervisorStatus>
  restartBackend(): Promise<NativeSupervisorStatus>
  getDiagnosticReport(): Promise<{ report: string }>
  openBatterySettings(): Promise<{ opened: boolean }>
}

const TeleCoreBackend = registerPlugin<TeleCoreBackendPlugin>('TeleCoreBackend')

export function isOnDeviceBackendAvailable(): boolean {
  try {
    return Capacitor.isNativePlatform() && Capacitor.getPlatform() === 'android'
  } catch {
    return false
  }
}

const UNAVAILABLE_MESSAGE = 'Backend perangkat hanya tersedia di aplikasi Android TeleCore.'

function unavailableStatus(): OnDeviceStatus {
  return {
    available: false,
    state: 'unavailable',
    running: false,
    lastError: null,
    baseUrl: ON_DEVICE_BASE_URL,
    port: 1945,
    autoStart: false,
    wakeLock: true,
    nativeLoaded: false,
    nativeLoadError: null,
    notificationsEnabled: false,
    message: UNAVAILABLE_MESSAGE,
  }
}

function toStatus(raw: Omit<OnDeviceStatus, 'available'>): OnDeviceStatus {
  return {
    available: true,
    state: raw.state ?? (raw.running ? 'running' : 'stopped'),
    running: Boolean(raw.running),
    lastError: raw.lastError ?? null,
    baseUrl: raw.baseUrl || ON_DEVICE_BASE_URL,
    port: raw.port ?? 1945,
    autoStart: Boolean(raw.autoStart),
    wakeLock: raw.wakeLock !== false,
    nativeLoaded: Boolean(raw.nativeLoaded),
    nativeLoadError: raw.nativeLoadError ?? null,
    notificationsEnabled: Boolean(raw.notificationsEnabled),
  }
}

// ---------------------------------------------------------------------------
// Gerbang spesifikasi (fungsi murni, bisa ditest)
// ---------------------------------------------------------------------------

export const RAM_MIN_BYTES = 2 * 1024 * 1024 * 1024
export const RAM_WARN_BYTES = 4 * 1024 * 1024 * 1024
export const STORAGE_MIN_BYTES = 200 * 1024 * 1024
export const STORAGE_WARN_BYTES = 500 * 1024 * 1024

function formatGb(bytes: number): string {
  return `${(bytes / 1073741824).toFixed(1)} GB`
}

function formatMb(bytes: number): string {
  return `${Math.round(bytes / 1048576)} MB`
}

/**
 * Evaluasi gerbang spesifikasi dari fakta mentah perangkat.
 * Syarat keras: SDK>=26, ABI arm64-v8a, library native termuat,
 * RAM>=2GB & bukan lowRamDevice, ruang kosong>=200MB.
 * Peringatan: RAM<4GB, ruang<500MB, optimasi baterai aktif.
 */
export function evaluateSpecGate(raw: RawSpecs): SpecGateResult {
  const items: SpecItem[] = []

  const sdkOk = raw.sdkInt >= 26
  items.push({
    id: 'android_sdk',
    label: 'Versi Android',
    status: sdkOk ? 'pass' : 'fail',
    detail: sdkOk
      ? `Android API ${raw.sdkInt} (minimal 26).`
      : `Android API ${raw.sdkInt} di bawah minimal 26 (Android 8.0).`,
  })

  const abiOk = (raw.abis ?? []).includes('arm64-v8a')
  items.push({
    id: 'abi_arm64',
    label: 'Arsitektur arm64',
    status: abiOk ? 'pass' : 'fail',
    detail: abiOk
      ? 'ABI arm64-v8a tersedia.'
      : `Perangkat tidak menyediakan ABI arm64-v8a (tersedia: ${(raw.abis ?? []).join(', ') || 'tidak diketahui'}).`,
  })

  items.push({
    id: 'native_library',
    label: 'Library backend native',
    status: raw.nativeLoaded ? 'pass' : 'fail',
    detail: raw.nativeLoaded
      ? 'Library telecore_backend berhasil dimuat.'
      : `Library telecore_backend tidak dapat dimuat: ${raw.nativeLoadError ?? 'tidak diketahui'}`,
  })

  const ramFail = raw.totalRamBytes > 0 && raw.totalRamBytes < RAM_MIN_BYTES
  const ramWarn = !ramFail && raw.totalRamBytes > 0 && raw.totalRamBytes < RAM_WARN_BYTES
  items.push({
    id: 'ram_total',
    label: 'RAM total',
    status: ramFail ? 'fail' : ramWarn ? 'warning' : 'pass',
    detail: ramFail
      ? `RAM total ${formatGb(raw.totalRamBytes)} di bawah minimal 2 GB.`
      : ramWarn
        ? `RAM total ${formatGb(raw.totalRamBytes)} di bawah 4 GB; backend mungkin terasa lambat.`
        : `RAM total ${formatGb(raw.totalRamBytes)}.`,
  })

  items.push({
    id: 'low_ram_device',
    label: 'Perangkat low-RAM',
    status: raw.lowRamDevice ? 'fail' : 'pass',
    detail: raw.lowRamDevice
      ? 'Perangkat terdeteksi sebagai lowRamDevice; backend lokal tidak didukung.'
      : 'Bukan perangkat low-RAM.',
  })

  const storageFail = raw.freeBytes < STORAGE_MIN_BYTES
  const storageWarn = !storageFail && raw.freeBytes < STORAGE_WARN_BYTES
  items.push({
    id: 'free_storage',
    label: 'Ruang penyimpanan',
    status: storageFail ? 'fail' : storageWarn ? 'warning' : 'pass',
    detail: storageFail
      ? `Ruang kosong ${formatMb(raw.freeBytes)} di bawah minimal 200 MB.`
      : storageWarn
        ? `Ruang kosong ${formatMb(raw.freeBytes)} di bawah 500 MB; data bot bisa cepat penuh.`
        : `Ruang kosong ${formatMb(raw.freeBytes)}.`,
  })

  items.push({
    id: 'battery_optimization',
    label: 'Optimasi baterai',
    status: raw.batteryOptimizationActive ? 'warning' : 'pass',
    detail: raw.batteryOptimizationActive
      ? 'Optimasi baterai aktif; sistem dapat menghentikan backend saat aplikasi di latar belakang.'
      : 'Aplikasi dikecualikan dari optimasi baterai.',
  })

  const eligible = items.every((i) => i.status !== 'fail')
  const warnings = items.filter((i) => i.status === 'warning').map((i) => i.detail)
  return { eligible, items, warnings }
}

// ---------------------------------------------------------------------------
// Wrapper plugin
// ---------------------------------------------------------------------------

export interface SpecsOutcome {
  available: boolean
  gate: SpecGateResult | null
  message?: string
}

export async function getOnDeviceSpecs(
  plugin: TeleCoreBackendPlugin = TeleCoreBackend,
): Promise<SpecsOutcome> {
  if (!isOnDeviceBackendAvailable()) {
    return { available: false, gate: null, message: UNAVAILABLE_MESSAGE }
  }
  try {
    const native = await plugin.getSpecs()
    // Evaluasi ulang dari fakta mentah agar UI memakai gerbang yang sama
    // dengan yang teruji; fallback ke items native bila raw tidak ada.
    const gate = native.raw
      ? evaluateSpecGate(native.raw)
      : { eligible: Boolean(native.eligible), items: native.items ?? [], warnings: native.warnings ?? [] }
    return { available: true, gate }
  } catch (e) {
    return {
      available: true,
      gate: null,
      message: e instanceof Error ? e.message : 'Gagal memeriksa spesifikasi perangkat.',
    }
  }
}

export async function getOnDeviceStatus(
  plugin: TeleCoreBackendPlugin = TeleCoreBackend,
): Promise<OnDeviceStatus> {
  if (!isOnDeviceBackendAvailable()) return unavailableStatus()
  try {
    return toStatus(await plugin.status())
  } catch (e) {
    return {
      ...unavailableStatus(),
      available: true,
      state: 'error',
      lastError: e instanceof Error ? e.message : 'Gagal membaca status backend perangkat.',
    }
  }
}

export async function startOnDeviceBackend(
  plugin: TeleCoreBackendPlugin = TeleCoreBackend,
): Promise<OnDeviceStatus> {
  if (!isOnDeviceBackendAvailable()) return unavailableStatus()
  // Plugin native menolak dengan pesan Bahasa Indonesia bila syarat keras
  // gagal — biarkan error itu naik ke pemanggil agar tampil apa adanya.
  return toStatus(await plugin.start())
}

export async function stopOnDeviceBackend(
  plugin: TeleCoreBackendPlugin = TeleCoreBackend,
): Promise<OnDeviceStatus> {
  if (!isOnDeviceBackendAvailable()) return unavailableStatus()
  return toStatus(await plugin.stop())
}

export async function getOnDeviceConnection(
  plugin: TeleCoreBackendPlugin = TeleCoreBackend,
): Promise<OnDeviceConnection | null> {
  if (!isOnDeviceBackendAvailable()) return null
  const conn = await plugin.getConnection()
  return { baseUrl: conn.baseUrl || ON_DEVICE_BASE_URL, apiKey: conn.apiKey ?? '' }
}

export async function setOnDeviceAutoStart(
  autoStart: boolean,
  wakeLock: boolean,
  plugin: TeleCoreBackendPlugin = TeleCoreBackend,
): Promise<OnDeviceStatus> {
  if (!isOnDeviceBackendAvailable()) return unavailableStatus()
  return toStatus(await plugin.setAutoStart({ autoStart, wakeLock }))
}

// ---------------------------------------------------------------------------
// Supervisor backend lokal (v1.6)
// ---------------------------------------------------------------------------

const SUPERVISOR_UNAVAILABLE_MESSAGE = 'Supervisor backend hanya tersedia di aplikasi Android TeleCore versi terbaru.'

function unavailableSupervisor(message: string = UNAVAILABLE_MESSAGE): SupervisorStatus {
  return {
    available: false,
    enabled: false,
    expectedRunning: false,
    nativeRunning: false,
    healthOk: false,
    restartCount: 0,
    lastRestartAt: null,
    lastRestartReason: null,
    lastHealthOkAt: null,
    backendStartedAt: null,
    nextRestartAt: null,
    batteryOptimizationActive: false,
    lastError: null,
    message,
  }
}

function toSupervisorStatus(raw: NativeSupervisorStatus): SupervisorStatus {
  return {
    available: true,
    enabled: Boolean(raw.enabled),
    expectedRunning: Boolean(raw.expectedRunning),
    nativeRunning: Boolean(raw.nativeRunning),
    healthOk: Boolean(raw.healthOk),
    restartCount: typeof raw.restartCount === 'number' ? raw.restartCount : 0,
    lastRestartAt: raw.lastRestartAt ?? null,
    lastRestartReason: raw.lastRestartReason ?? null,
    lastHealthOkAt: raw.lastHealthOkAt ?? null,
    backendStartedAt: raw.backendStartedAt ?? null,
    nextRestartAt: raw.nextRestartAt ?? null,
    batteryOptimizationActive: Boolean(raw.batteryOptimizationActive),
    lastError: raw.lastError ?? null,
  }
}

export async function getSupervisorStatus(
  plugin: TeleCoreBackendPlugin = TeleCoreBackend,
): Promise<SupervisorStatus> {
  if (!isOnDeviceBackendAvailable()) return unavailableSupervisor()
  if (typeof plugin.getSupervisorStatus !== 'function') {
    return unavailableSupervisor(SUPERVISOR_UNAVAILABLE_MESSAGE)
  }
  try {
    return toSupervisorStatus(await plugin.getSupervisorStatus())
  } catch (e) {
    return {
      ...unavailableSupervisor(),
      available: true,
      lastError: e instanceof Error ? e.message : 'Gagal membaca status supervisor.',
    }
  }
}

export async function setSupervisorEnabled(
  enabled: boolean,
  plugin: TeleCoreBackendPlugin = TeleCoreBackend,
): Promise<SupervisorStatus> {
  if (!isOnDeviceBackendAvailable() || typeof plugin.setSupervisorEnabled !== 'function') {
    return unavailableSupervisor(SUPERVISOR_UNAVAILABLE_MESSAGE)
  }
  return toSupervisorStatus(await plugin.setSupervisorEnabled({ enabled }))
}

export async function restartOnDeviceBackend(
  plugin: TeleCoreBackendPlugin = TeleCoreBackend,
): Promise<SupervisorStatus> {
  if (!isOnDeviceBackendAvailable() || typeof plugin.restartBackend !== 'function') {
    return unavailableSupervisor(SUPERVISOR_UNAVAILABLE_MESSAGE)
  }
  return toSupervisorStatus(await plugin.restartBackend())
}

/** Alias mengikuti nama metode plugin native. */
export const restartBackend = restartOnDeviceBackend

export async function getDiagnosticReport(
  plugin: TeleCoreBackendPlugin = TeleCoreBackend,
): Promise<DiagnosticReport> {
  if (!isOnDeviceBackendAvailable() || typeof plugin.getDiagnosticReport !== 'function') {
    return { available: false, report: '', message: SUPERVISOR_UNAVAILABLE_MESSAGE }
  }
  const result = await plugin.getDiagnosticReport()
  return { available: true, report: result.report ?? '' }
}

export async function openBatterySettings(
  plugin: TeleCoreBackendPlugin = TeleCoreBackend,
): Promise<{ available: boolean; opened: boolean }> {
  if (!isOnDeviceBackendAvailable() || typeof plugin.openBatterySettings !== 'function') {
    return { available: false, opened: false }
  }
  const result = await plugin.openBatterySettings()
  return { available: true, opened: Boolean(result.opened) }
}

// ---------------------------------------------------------------------------
// Self-test & auto-start saat aplikasi dibuka
// ---------------------------------------------------------------------------

export interface SelfTestStep {
  label: string
  ok: boolean
  detail: string
}

export interface SelfTestResult {
  ok: boolean
  steps: SelfTestStep[]
  /** Hasil mentah yang bisa disalin pengguna. */
  raw: string
}

export interface SelfTestDeps {
  plugin?: TeleCoreBackendPlugin
  fetchFn?: typeof fetch
  sleep?: (ms: number) => Promise<void>
  healthAttempts?: number
  healthDelayMs?: number
}

const defaultSleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms))

async function checkHealth(
  baseUrl: string,
  fetchFn: typeof fetch,
  attempts: number,
  delayMs: number,
  sleep: (ms: number) => Promise<void>,
): Promise<{ ok: boolean; detail: string }> {
  let lastDetail = 'tidak ada respons'
  for (let i = 0; i < attempts; i++) {
    try {
      const res = await fetchFn(`${baseUrl.replace(/\/+$/, '')}/api/health`)
      const text = await res.text()
      if (res.ok) {
        return { ok: true, detail: `HTTP ${res.status} ${text.slice(0, 200)}` }
      }
      lastDetail = `HTTP ${res.status} ${text.slice(0, 200)}`
    } catch (e) {
      lastDetail = e instanceof Error ? e.message : 'fetch gagal'
    }
    if (i < attempts - 1) await sleep(delayMs)
  }
  return { ok: false, detail: lastDetail }
}

/**
 * Self-test backend perangkat: pastikan backend berjalan bila eligible,
 * panggil /api/health dari WebView, lalu cek status plugin.
 */
export async function runOnDeviceSelfTest(deps: SelfTestDeps = {}): Promise<SelfTestResult> {
  const plugin = deps.plugin ?? TeleCoreBackend
  const fetchFn = deps.fetchFn ?? fetch
  const sleep = deps.sleep ?? defaultSleep
  const steps: SelfTestStep[] = []

  const finish = (): SelfTestResult => {
    const ok = steps.every((s) => s.ok)
    const raw = [
      `TeleCore backend perangkat — self-test ${new Date().toISOString()}`,
      ...steps.map((s) => `[${s.ok ? 'OK' : 'GAGAL'}] ${s.label}: ${s.detail}`),
      `Hasil akhir: ${ok ? 'BERHASIL' : 'GAGAL'}`,
    ].join('\n')
    return { ok, steps, raw }
  }

  if (!isOnDeviceBackendAvailable()) {
    steps.push({ label: 'Plugin TeleCoreBackend', ok: false, detail: UNAVAILABLE_MESSAGE })
    return finish()
  }
  steps.push({ label: 'Plugin TeleCoreBackend', ok: true, detail: 'Plugin tersedia di Android.' })

  const specs = await getOnDeviceSpecs(plugin)
  if (!specs.gate) {
    steps.push({
      label: 'Gerbang spesifikasi',
      ok: false,
      detail: specs.message ?? 'Spesifikasi tidak dapat diperiksa.',
    })
    return finish()
  }
  const failedItems = specs.gate.items.filter((i) => i.status === 'fail')
  steps.push({
    label: 'Gerbang spesifikasi',
    ok: specs.gate.eligible,
    detail: specs.gate.eligible
      ? `Eligible (${specs.gate.warnings.length} peringatan).`
      : `Tidak eligible: ${failedItems.map((i) => i.detail).join(' ')}`,
  })
  if (!specs.gate.eligible) return finish()

  let status = await getOnDeviceStatus(plugin)
  if (!status.running) {
    try {
      status = await startOnDeviceBackend(plugin)
      steps.push({
        label: 'Mulai backend',
        ok: status.running,
        detail: status.running ? 'Backend berjalan.' : `Backend belum berjalan (status: ${status.state}).`,
      })
    } catch (e) {
      steps.push({
        label: 'Mulai backend',
        ok: false,
        detail: e instanceof Error ? e.message : 'Gagal memulai backend.',
      })
      return finish()
    }
  } else {
    steps.push({ label: 'Mulai backend', ok: true, detail: 'Backend sudah berjalan.' })
  }

  const health = await checkHealth(
    status.baseUrl || ON_DEVICE_BASE_URL,
    fetchFn,
    deps.healthAttempts ?? 10,
    deps.healthDelayMs ?? 500,
    sleep,
  )
  steps.push({ label: 'GET /api/health dari WebView', ok: health.ok, detail: health.detail })

  const finalStatus = await getOnDeviceStatus(plugin)
  steps.push({
    label: 'Status plugin',
    ok: finalStatus.running,
    detail: `state=${finalStatus.state}, running=${finalStatus.running}, lastError=${finalStatus.lastError ?? '-'}`,
  })

  return finish()
}

/**
 * Dipanggil saat aplikasi dibuka: bila mode on-device + auto-start aktif,
 * sinkronkan toggle ke plugin, pastikan backend berjalan, lalu arahkan
 * store ke koneksi lokal. Tidak pernah throw.
 */
export async function ensureOnDeviceBackendRunning(
  plugin: TeleCoreBackendPlugin = TeleCoreBackend,
): Promise<boolean> {
  try {
    const settings = useSettingsStore.getState()
    if (settings.backendMode !== 'ondevice' || !settings.autoStartOnDevice) return false
    if (!isOnDeviceBackendAvailable()) return false

    await setOnDeviceAutoStart(settings.autoStartOnDevice, settings.wakeLockOnDevice, plugin)

    const specs = await getOnDeviceSpecs(plugin)
    if (!specs.gate?.eligible) return false

    const status = await getOnDeviceStatus(plugin)
    if (!status.running) {
      await startOnDeviceBackend(plugin)
    }
    const conn = await getOnDeviceConnection(plugin)
    if (!conn) return false
    settings.setBaseUrl(conn.baseUrl)
    settings.setApiKey(conn.apiKey)
    return true
  } catch {
    return false
  }
}
