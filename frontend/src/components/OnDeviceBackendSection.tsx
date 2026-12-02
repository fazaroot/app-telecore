import { useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { AlertTriangle, CheckCircle2, ClipboardCopy, Play, RotateCw, ShieldCheck, Smartphone, Square, Stethoscope, XCircle } from 'lucide-react'
import {
  getDiagnosticReport,
  getOnDeviceConnection,
  getOnDeviceSpecs,
  getOnDeviceStatus,
  getSupervisorStatus,
  openBatterySettings,
  restartOnDeviceBackend,
  runOnDeviceSelfTest,
  setOnDeviceAutoStart,
  setSupervisorEnabled,
  startOnDeviceBackend,
  stopOnDeviceBackend,
  type SelfTestResult,
  type SpecItem,
} from '../api/onDeviceBackend'
import { fetchHealth } from '../api/bots'
import { useSettingsStore, useUiStore } from '../stores/settings'
import { Badge, Card, LoadingSpinner } from './ui'

function SpecIcon({ status }: { status: SpecItem['status'] }) {
  if (status === 'pass') return <CheckCircle2 className="h-4 w-4 shrink-0 text-success" />
  if (status === 'warning') return <AlertTriangle className="h-4 w-4 shrink-0 text-amber-500" />
  return <XCircle className="h-4 w-4 shrink-0 text-danger" />
}

function specBadge(status: SpecItem['status']) {
  if (status === 'pass') return <Badge tone="success">Lolos</Badge>
  if (status === 'warning') return <Badge tone="warning">Peringatan</Badge>
  return <Badge tone="danger">Gagal</Badge>
}

function formatTimestamp(ts: number | null): string {
  if (ts === null || ts === undefined) return '—'
  const date = new Date(ts)
  return Number.isNaN(date.getTime()) ? '—' : date.toLocaleString('id-ID')
}

/**
 * Panel mode backend on-device (v1.5): cek spesifikasi, status backend
 * lokal, mulai/hentikan, toggle auto-start + WakeLock, pakai koneksi lokal,
 * dan self-test. Semua state nullable dijaga sebelum dirender.
 */
export function OnDeviceBackendSection() {
  const queryClient = useQueryClient()
  const pushToast = useUiStore((s) => s.pushToast)
  const autoStartOnDevice = useSettingsStore((s) => s.autoStartOnDevice)
  const wakeLockOnDevice = useSettingsStore((s) => s.wakeLockOnDevice)
  const setAutoStartOnDevice = useSettingsStore((s) => s.setAutoStartOnDevice)
  const setWakeLockOnDevice = useSettingsStore((s) => s.setWakeLockOnDevice)
  const setBaseUrl = useSettingsStore((s) => s.setBaseUrl)
  const setApiKey = useSettingsStore((s) => s.setApiKey)

  const [selfTest, setSelfTest] = useState<SelfTestResult | null>(null)

  const specsQuery = useQuery({
    queryKey: ['ondevice', 'specs'],
    queryFn: () => getOnDeviceSpecs(),
  })
  const statusQuery = useQuery({
    queryKey: ['ondevice', 'status'],
    queryFn: () => getOnDeviceStatus(),
    refetchInterval: 5000,
  })
  const supervisorQuery = useQuery({
    queryKey: ['ondevice', 'supervisor'],
    queryFn: () => getSupervisorStatus(),
    refetchInterval: 5000,
  })

  const invalidateOnDevice = () => {
    void queryClient.invalidateQueries({ queryKey: ['ondevice'] })
  }

  const startMutation = useMutation({
    mutationFn: () => startOnDeviceBackend(),
    onSuccess: (status) => {
      pushToast(
        status.running ? 'Backend perangkat berjalan.' : 'Backend perangkat belum berjalan.',
        status.running ? 'success' : 'error',
      )
      invalidateOnDevice()
    },
    onError: (e: Error) => {
      pushToast(e.message, 'error')
      invalidateOnDevice()
    },
  })

  const stopMutation = useMutation({
    mutationFn: () => stopOnDeviceBackend(),
    onSuccess: () => {
      pushToast('Backend perangkat dihentikan.', 'success')
      invalidateOnDevice()
    },
    onError: (e: Error) => pushToast(e.message, 'error'),
  })

  const toggleMutation = useMutation({
    mutationFn: (next: { autoStart: boolean; wakeLock: boolean }) =>
      setOnDeviceAutoStart(next.autoStart, next.wakeLock),
    onSuccess: () => invalidateOnDevice(),
    onError: (e: Error) => pushToast(e.message, 'error'),
  })

  const useLocalMutation = useMutation({
    mutationFn: async () => {
      const conn = await getOnDeviceConnection()
      if (!conn) throw new Error('Koneksi backend perangkat tidak tersedia.')
      setBaseUrl(conn.baseUrl)
      setApiKey(conn.apiKey)
      return fetchHealth()
    },
    onSuccess: (health) => {
      pushToast(`Backend perangkat aktif — server ${health.status ?? 'ok'} (v${health.version ?? '—'}).`, 'success')
      void queryClient.invalidateQueries()
    },
    onError: (e: Error) => pushToast(`Gagal memakai backend perangkat: ${e.message}`, 'error'),
  })

  const selfTestMutation = useMutation({
    mutationFn: () => runOnDeviceSelfTest(),
    onSuccess: (result) => {
      setSelfTest(result)
      pushToast(result.ok ? 'Tes backend perangkat berhasil.' : 'Tes backend perangkat gagal.', result.ok ? 'success' : 'error')
      invalidateOnDevice()
    },
    onError: (e: Error) => pushToast(`Tes backend perangkat gagal: ${e.message}`, 'error'),
  })

  const supervisorToggleMutation = useMutation({
    mutationFn: (enabled: boolean) => setSupervisorEnabled(enabled),
    onSuccess: (next) => {
      pushToast(next.enabled ? 'Supervisor backend diaktifkan.' : 'Supervisor backend dinonaktifkan.', 'success')
      invalidateOnDevice()
    },
    onError: (e: Error) => pushToast(e.message, 'error'),
  })

  const supervisorRestartMutation = useMutation({
    mutationFn: () => restartOnDeviceBackend(),
    onSuccess: () => {
      pushToast('Backend lokal dimulai ulang.', 'success')
      invalidateOnDevice()
    },
    onError: (e: Error) => pushToast(`Gagal memulai ulang backend: ${e.message}`, 'error'),
  })

  const batterySettingsMutation = useMutation({
    mutationFn: () => openBatterySettings(),
    onSuccess: (result) => {
      pushToast(
        result.opened ? 'Pengaturan baterai dibuka.' : 'Pengaturan baterai tidak dapat dibuka.',
        result.opened ? 'success' : 'error',
      )
    },
    onError: (e: Error) => pushToast(e.message, 'error'),
  })

  const copyDiagnosticReport = async () => {
    try {
      const result = await getDiagnosticReport()
      if (!result.available || !result.report) {
        pushToast(result.message ?? 'Laporan diagnostik tidak tersedia.', 'error')
        return
      }
      await navigator.clipboard.writeText(result.report)
      pushToast('Laporan diagnostik disalin.', 'success')
    } catch (e) {
      pushToast(`Gagal menyalin laporan diagnostik: ${e instanceof Error ? e.message : 'tidak diketahui'}`, 'error')
    }
  }

  const specs = specsQuery.data ?? null
  const gate = specs?.gate ?? null
  const status = statusQuery.data ?? null
  const supervisor = supervisorQuery.data ?? null
  const available = specs?.available === true || status?.available === true
  const running = status?.running === true
  const eligible = gate?.eligible === true
  const busy =
    startMutation.isPending || stopMutation.isPending || useLocalMutation.isPending || selfTestMutation.isPending

  const handleAutoStart = (enabled: boolean) => {
    setAutoStartOnDevice(enabled)
    toggleMutation.mutate({ autoStart: enabled, wakeLock: wakeLockOnDevice })
  }

  const handleWakeLock = (enabled: boolean) => {
    setWakeLockOnDevice(enabled)
    toggleMutation.mutate({ autoStart: autoStartOnDevice, wakeLock: enabled })
  }

  const copySelfTest = async () => {
    if (!selfTest) return
    try {
      await navigator.clipboard.writeText(selfTest.raw)
      pushToast('Hasil tes disalin.', 'success')
    } catch {
      pushToast('Gagal menyalin hasil tes.', 'error')
    }
  }

  return (
    <Card>
      <h2 className="mb-3 flex items-center gap-2 font-bold">
        <Smartphone className="h-5 w-5" /> Backend di Perangkat Ini
      </h2>

      {specsQuery.isLoading || statusQuery.isLoading ? (
        <LoadingSpinner label="Memeriksa perangkat…" />
      ) : !available ? (
        <p className="rounded-xl bg-amber-500/15 p-3 text-sm text-amber-700 dark:text-amber-400">
          {specs?.message ?? status?.message ?? 'Backend perangkat hanya tersedia di aplikasi Android TeleCore.'}
        </p>
      ) : (
        <div className="space-y-4">
          <div>
            <h3 className="mb-2 text-sm font-bold">Cek Spesifikasi</h3>
            {gate ? (
              <>
                <ul className="space-y-2">
                  {gate.items.map((item) => (
                    <li
                      key={item.id}
                      className="flex items-start gap-2 rounded-xl border border-ink/10 p-3 dark:border-darktext/10"
                    >
                      <SpecIcon status={item.status} />
                      <div className="min-w-0 flex-1 text-sm">
                        <p className="flex flex-wrap items-center gap-1.5 font-semibold">
                          {item.label} {specBadge(item.status)}
                        </p>
                        <p className="text-ink/60 dark:text-darktext/60">{item.detail}</p>
                      </div>
                    </li>
                  ))}
                </ul>
                <p className="mt-2 text-sm font-medium">
                  {eligible
                    ? 'Perangkat memenuhi syarat backend lokal.'
                    : 'Perangkat tidak memenuhi syarat backend lokal — gunakan mode Remote server.'}
                </p>
              </>
            ) : (
              <p className="text-sm text-danger">{specs?.message ?? 'Spesifikasi tidak dapat diperiksa.'}</p>
            )}
          </div>

          <div>
            <h3 className="mb-2 text-sm font-bold">Status Backend Lokal</h3>
            {status ? (
              <div className="space-y-1 text-sm">
                <p className="flex items-center gap-1.5 font-medium">
                  {running ? (
                    <>
                      <CheckCircle2 className="h-4 w-4 text-success" /> Berjalan di {status.baseUrl}
                    </>
                  ) : status.state === 'error' ? (
                    <>
                      <XCircle className="h-4 w-4 text-danger" /> Error
                    </>
                  ) : (
                    <>
                      <Square className="h-4 w-4 text-ink/50 dark:text-darktext/50" /> Berhenti
                    </>
                  )}
                </p>
                {status.lastError && (
                  <p className="rounded-xl bg-danger/10 p-3 text-danger">Error terakhir: {status.lastError}</p>
                )}
                {!status.notificationsEnabled && (
                  <p className="rounded-xl bg-amber-500/15 p-3 text-amber-700 dark:text-amber-400">
                    Izin notifikasi belum aktif; notifikasi persisten backend mungkin tidak tampil. Aktifkan
                    notifikasi TeleCore di pengaturan sistem agar status backend terlihat.
                  </p>
                )}
              </div>
            ) : (
              <p className="text-sm text-ink/60 dark:text-darktext/60">Status belum tersedia.</p>
            )}
          </div>

          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              onClick={() => startMutation.mutate()}
              disabled={busy || running || !eligible}
              className="flex items-center gap-1 rounded-full bg-primary px-4 py-2 text-sm font-bold text-white disabled:opacity-50"
            >
              <Play className="h-4 w-4" /> {startMutation.isPending ? 'Memulai…' : 'Mulai'}
            </button>
            <button
              type="button"
              onClick={() => stopMutation.mutate()}
              disabled={busy || !running}
              className="flex items-center gap-1 rounded-full bg-ink/10 px-4 py-2 text-sm font-bold dark:bg-darktext/10 disabled:opacity-50"
            >
              <Square className="h-4 w-4" /> {stopMutation.isPending ? 'Menghentikan…' : 'Hentikan'}
            </button>
            <button
              type="button"
              onClick={() => useLocalMutation.mutate()}
              disabled={busy || !eligible}
              className="rounded-full bg-primary/10 px-4 py-2 text-sm font-bold text-primary disabled:opacity-50"
            >
              {useLocalMutation.isPending ? 'Menghubungkan…' : 'Gunakan backend perangkat'}
            </button>
            <button
              type="button"
              onClick={() => selfTestMutation.mutate()}
              disabled={busy}
              className="flex items-center gap-1 rounded-full bg-ink/10 px-4 py-2 text-sm font-bold dark:bg-darktext/10 disabled:opacity-50"
            >
              <Stethoscope className="h-4 w-4" /> {selfTestMutation.isPending ? 'Menguji…' : 'Tes backend perangkat'}
            </button>
          </div>

          {selfTest && (
            <div className="space-y-2">
              <ul className="space-y-1 text-sm">
                {selfTest.steps.map((step) => (
                  <li key={step.label} className="flex items-start gap-1.5">
                    {step.ok ? (
                      <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0 text-success" />
                    ) : (
                      <XCircle className="mt-0.5 h-4 w-4 shrink-0 text-danger" />
                    )}
                    <span>
                      <span className="font-semibold">{step.label}:</span> {step.detail}
                    </span>
                  </li>
                ))}
              </ul>
              <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-xl bg-ink/5 p-3 text-xs dark:bg-darktext/5">
                {selfTest.raw}
              </pre>
              <button
                type="button"
                onClick={() => void copySelfTest()}
                className="flex items-center gap-1 rounded-full bg-ink/10 px-3 py-1.5 text-xs font-semibold dark:bg-darktext/10"
              >
                <ClipboardCopy className="h-3.5 w-3.5" /> Salin hasil tes
              </button>
            </div>
          )}

          <div className="space-y-3 border-t border-ink/10 pt-4 dark:border-darktext/10">
            <label className="flex items-center justify-between gap-3">
              <span className="text-sm font-medium">Auto-start saat aplikasi dibuka / setelah boot</span>
              <input
                type="checkbox"
                checked={autoStartOnDevice}
                onChange={(e) => handleAutoStart(e.target.checked)}
                className="h-5 w-5 accent-primary"
              />
            </label>
            <label className="flex items-center justify-between gap-3">
              <span className="text-sm font-medium">WakeLock selama backend berjalan</span>
              <input
                type="checkbox"
                checked={wakeLockOnDevice}
                onChange={(e) => handleWakeLock(e.target.checked)}
                className="h-5 w-5 accent-primary"
              />
            </label>
            <p className="rounded-xl bg-amber-500/15 p-3 text-sm text-amber-700 dark:text-amber-400">
              Peringatan baterai: backend lokal dan WakeLock membuat CPU tetap aktif agar bot bisa menerima
              pesan, sehingga baterai lebih boros. Matikan WakeLock bila baterai lebih penting, tetapi bot
              mungkin tertunda saat layar mati. Sistem (terutama ROM agresif) tetap dapat menghentikan backend
              di latar belakang.
            </p>
          </div>

          <div className="space-y-3 rounded-xl border border-ink/10 p-3 dark:border-darktext/10">
            <h3 className="flex items-center gap-1.5 text-sm font-bold">
              <ShieldCheck className="h-4 w-4" /> Supervisor Backend
            </h3>
            {supervisorQuery.isLoading ? (
              <p className="text-sm text-ink/60 dark:text-darktext/60">Memeriksa supervisor…</p>
            ) : !supervisor ? (
              <p className="text-sm text-ink/60 dark:text-darktext/60">Status supervisor belum tersedia.</p>
            ) : !supervisor.available ? (
              <p className="rounded-xl bg-amber-500/15 p-3 text-sm text-amber-700 dark:text-amber-400">
                {supervisor.message ?? 'Supervisor backend hanya tersedia di aplikasi Android TeleCore versi terbaru.'}
              </p>
            ) : (
              <div className="space-y-3">
                <div className="space-y-1 text-sm">
                  <p className="flex flex-wrap items-center gap-1.5 font-medium">
                    {`Supervisor: ${supervisor.enabled ? 'Aktif' : 'Nonaktif'}`}
                    {supervisor.enabled ? <Badge tone="success">Aktif</Badge> : <Badge>Nonaktif</Badge>}
                  </p>
                  <p>{`Backend native: ${supervisor.nativeRunning ? 'Berjalan' : 'Berhenti'}`}</p>
                  <p>{`Health: ${supervisor.healthOk ? 'OK' : 'Belum OK'}`}</p>
                  <p>{`Jumlah restart: ${supervisor.restartCount}`}</p>
                  <p>{`Restart terakhir: ${formatTimestamp(supervisor.lastRestartAt)}`}</p>
                  <p>{`Alasan restart terakhir: ${supervisor.lastRestartReason ?? '—'}`}</p>
                  <p>{`Health OK terakhir: ${formatTimestamp(supervisor.lastHealthOkAt)}`}</p>
                  <p>{`Backend dimulai: ${formatTimestamp(supervisor.backendStartedAt)}`}</p>
                  {supervisor.nextRestartAt !== null && (
                    <p>{`Restart berikutnya: ${formatTimestamp(supervisor.nextRestartAt)}`}</p>
                  )}
                  {supervisor.lastError && (
                    <p className="rounded-xl bg-danger/10 p-3 text-danger">Error supervisor: {supervisor.lastError}</p>
                  )}
                </div>

                <label className="flex items-center justify-between gap-3">
                  <span className="text-sm font-medium">Supervisor aktif (restart otomatis terbatas)</span>
                  <input
                    type="checkbox"
                    aria-label="Supervisor aktif"
                    checked={supervisor.enabled}
                    disabled={supervisorToggleMutation.isPending}
                    onChange={(e) => supervisorToggleMutation.mutate(e.target.checked)}
                    className="h-5 w-5 accent-primary"
                  />
                </label>

                <div className="flex flex-wrap gap-2">
                  <button
                    type="button"
                    onClick={() => supervisorRestartMutation.mutate()}
                    disabled={supervisorRestartMutation.isPending}
                    className="flex items-center gap-1 rounded-full bg-primary/10 px-4 py-2 text-sm font-bold text-primary disabled:opacity-50"
                  >
                    <RotateCw className="h-4 w-4" />{' '}
                    {supervisorRestartMutation.isPending ? 'Memulai ulang…' : 'Restart backend'}
                  </button>
                  <button
                    type="button"
                    onClick={() => void copyDiagnosticReport()}
                    className="flex items-center gap-1 rounded-full bg-ink/10 px-4 py-2 text-sm font-bold dark:bg-darktext/10"
                  >
                    <ClipboardCopy className="h-4 w-4" /> Salin laporan diagnostik
                  </button>
                </div>

                {supervisor.batteryOptimizationActive && (
                  <div className="space-y-2 rounded-xl bg-amber-500/15 p-3 text-sm text-amber-700 dark:text-amber-400">
                    <p>
                      Optimasi baterai aktif: sistem dapat menghentikan backend lokal di latar belakang.
                      Kecualikan TeleCore dari optimasi baterai agar supervisor bisa menjaga backend tetap
                      berjalan.
                    </p>
                    <button
                      type="button"
                      onClick={() => batterySettingsMutation.mutate()}
                      disabled={batterySettingsMutation.isPending}
                      className="rounded-full bg-amber-500/20 px-3 py-1.5 text-xs font-bold disabled:opacity-50"
                    >
                      {batterySettingsMutation.isPending ? 'Membuka…' : 'Buka pengaturan baterai'}
                    </button>
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      )}
    </Card>
  )
}
