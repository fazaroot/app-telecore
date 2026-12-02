import { useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { AlertTriangle, CheckCircle2, Download, Send, Upload } from 'lucide-react'
import {
  exportMigration,
  exportMigrationToTelegram,
  importMigration,
  previewMigration,
  type MigrationImportResult,
  type MigrationPreview,
} from '../api/migration'
import { fetchBots, fetchHealth } from '../api/bots'
import { restartOnDeviceBackend } from '../api/onDeviceBackend'
import { useSettingsStore, useUiStore } from '../stores/settings'
import { Card, LoadingSpinner } from './ui'
import { ConfirmDialog } from './Modal'

const inputCls =
  'w-full rounded-lg border border-ink/15 bg-bg px-3 py-2 text-sm dark:border-darktext/15 dark:bg-darkbg'

/** Label ramah per tabel; tabel tak dikenal ditampilkan apa adanya. */
const TABLE_LABELS: Record<string, string> = {
  bots: 'Bot',
  bot_configurations: 'Konfigurasi bot',
  commands: 'Perintah',
  users: 'Pengguna',
  telegram_users: 'Pengguna',
  user_tags: 'Tag pengguna',
  user_notes: 'Catatan pengguna',
  segments: 'Segmen',
  messages: 'Pesan',
  groups: 'Grup',
  group_settings: 'Pengaturan grup',
  workflows: 'Workflow',
  workflow_executions: 'Eksekusi workflow',
  scheduled_tasks: 'Tugas terjadwal',
  broadcasts: 'Broadcast',
  notifications: 'Notifikasi',
  channels: 'Channel',
  ai_providers: 'Provider AI',
  outgoing_webhooks: 'Webhook keluar',
  webhooks: 'Webhook',
  personal_tokens: 'Token API pribadi',
  payment_products: 'Produk pembayaran',
  payment_orders: 'Pesanan pembayaran',
  backups: 'Backup',
  app_settings: 'Pengaturan aplikasi',
}

function tableLabel(table: string): string {
  return TABLE_LABELS[table] ?? table
}

function CountsList({ counts }: { counts: Record<string, number> }) {
  const entries = Object.entries(counts ?? {})
  if (entries.length === 0) {
    return <p className="text-sm text-ink/60 dark:text-darktext/60">Tidak ada data tercatat di paket.</p>
  }
  return (
    <ul className="space-y-1 text-sm">
      {entries.map(([table, count]) => (
        <li key={table}>
          <span className="font-medium">{`${tableLabel(table)}: ${count}`}</span>
        </li>
      ))}
    </ul>
  )
}

function WarningsList({ warnings }: { warnings: string[] }) {
  const list = warnings ?? []
  if (list.length === 0) return null
  return (
    <div className="rounded-xl bg-amber-500/15 p-3 text-sm text-amber-700 dark:text-amber-400">
      <p className="mb-1 flex items-center gap-1.5 font-semibold">
        <AlertTriangle className="h-4 w-4" /> Peringatan
      </p>
      <ul className="list-inside list-disc space-y-0.5">
        {list.map((w, i) => (
          <li key={`${i}-${w}`}>{w}</li>
        ))}
      </ul>
    </div>
  )
}

function formatDateTime(value: string): string {
  const date = new Date(value)
  return Number.isNaN(date.getTime()) ? value : date.toLocaleString('id-ID')
}

/**
 * Migrasi data (v1.6): ekspor paket terenkripsi passphrase (unduh atau
 * kirim ke Telegram) dan impor paket dengan pratinjau + konfirmasi
 * ganti-semua. Tampil di kedua mode backend. Semua state nullable
 * (file, preview, hasil) dijaga sebelum dirender.
 */
export function MigrationSection() {
  const queryClient = useQueryClient()
  const pushToast = useUiStore((s) => s.pushToast)
  const backendMode = useSettingsStore((s) => s.backendMode)

  // --- Ekspor ---
  const [exportPass, setExportPass] = useState('')
  const [exportPassConfirm, setExportPassConfirm] = useState('')
  const [exportSubmitted, setExportSubmitted] = useState(false)
  const [exportInfo, setExportInfo] = useState<string | null>(null)
  const [selectedBot, setSelectedBot] = useState('')
  const [chatId, setChatId] = useState('')
  const [telegramError, setTelegramError] = useState<string | null>(null)

  // --- Impor ---
  const [importFile, setImportFile] = useState<File | null>(null)
  const [importPass, setImportPass] = useState('')
  const [preview, setPreview] = useState<MigrationPreview | null>(null)
  const [importResult, setImportResult] = useState<MigrationImportResult | null>(null)
  const [importError, setImportError] = useState<string | null>(null)
  const [confirmOpen, setConfirmOpen] = useState(false)
  const [postImportNote, setPostImportNote] = useState<string | null>(null)

  const botsQuery = useQuery({ queryKey: ['bots'], queryFn: fetchBots })
  const bots = botsQuery.data ?? []

  const exportPassError = exportSubmitted && exportPass.length < 8 ? 'Passphrase minimal 8 karakter.' : null
  const exportConfirmError =
    (exportSubmitted || exportPassConfirm.length > 0) && exportPassConfirm !== exportPass
      ? 'Konfirmasi passphrase tidak cocok.'
      : null

  const validateExportPassphrase = (): boolean => {
    setExportSubmitted(true)
    return exportPass.length >= 8 && exportPassConfirm === exportPass
  }

  const clearExportPassphrase = () => {
    setExportPass('')
    setExportPassConfirm('')
    setExportSubmitted(false)
  }

  const exportMutation = useMutation({
    mutationFn: () => exportMigration(exportPass),
    onSuccess: (result) => {
      const info =
        result.native && result.savedPath
          ? `Paket migrasi tersimpan di ${result.savedPath}`
          : `Paket migrasi diunduh: ${result.filename}`
      setExportInfo(info)
      pushToast(info, 'success')
      clearExportPassphrase()
    },
    onError: (e: Error) => pushToast(e.message, 'error'),
  })

  const telegramMutation = useMutation({
    mutationFn: (payload: { botId: string | number; chatId: number }) =>
      exportMigrationToTelegram(exportPass, payload.botId, payload.chatId),
    onSuccess: (result) => {
      const info = `Paket migrasi terkirim ke Telegram: ${result.filename} (${(result.size_bytes / 1024).toFixed(1)} KB)`
      setExportInfo(info)
      pushToast(info, 'success')
      clearExportPassphrase()
    },
    onError: (e: Error) => pushToast(e.message, 'error'),
  })

  const handleExport = () => {
    if (!validateExportPassphrase()) return
    exportMutation.mutate()
  }

  const handleExportToTelegram = () => {
    if (!validateExportPassphrase()) return
    if (!selectedBot) {
      setTelegramError('Pilih bot pengirim dulu.')
      return
    }
    const trimmedChatId = chatId.trim()
    if (!/^-?\d+$/.test(trimmedChatId)) {
      setTelegramError('Chat ID harus berupa angka.')
      return
    }
    setTelegramError(null)
    const bot = bots.find((b) => String(b.id) === selectedBot)
    telegramMutation.mutate({ botId: bot?.id ?? selectedBot, chatId: Number(trimmedChatId) })
  }

  const previewMutation = useMutation({
    mutationFn: () => {
      if (!importFile) throw new Error('Pilih file paket migrasi dulu.')
      return previewMigration(importFile, importPass)
    },
    onSuccess: (result) => {
      setPreview(result)
      setImportResult(null)
      setPostImportNote(null)
      setImportError(null)
    },
    onError: (e: Error) => {
      setPreview(null)
      setImportError(e.message)
      pushToast(e.message, 'error')
    },
  })

  const importMutation = useMutation({
    mutationFn: () => {
      if (!importFile) throw new Error('Pilih file paket migrasi dulu.')
      return importMigration(importFile, importPass)
    },
    onSuccess: async (result) => {
      setImportResult(result)
      setConfirmOpen(false)
      setPreview(null)
      setImportError(null)
      setImportPass('')
      pushToast('Impor paket migrasi berhasil.', 'success')
      void queryClient.invalidateQueries()
      if (backendMode === 'ondevice') {
        try {
          await restartOnDeviceBackend()
          const health = await fetchHealth()
          setPostImportNote(
            `Backend lokal dimulai ulang — health OK (status ${health.status ?? 'ok'}, versi ${health.version ?? '—'}).`,
          )
        } catch (e) {
          setPostImportNote(
            `Impor berhasil, tetapi backend lokal gagal dimulai ulang: ${e instanceof Error ? e.message : 'tidak diketahui'}. Mulai ulang backend dari panel Backend di Perangkat Ini.`,
          )
        }
        void queryClient.invalidateQueries()
      }
    },
    onError: (e: Error) => {
      setConfirmOpen(false)
      setImportError(e.message)
      pushToast(e.message, 'error')
    },
  })

  const handlePreview = () => {
    if (!importFile) {
      setImportError('Pilih file paket migrasi dulu.')
      return
    }
    if (!importPass) {
      setImportError('Isi passphrase paket migrasi.')
      return
    }
    setImportError(null)
    previewMutation.mutate()
  }

  const handleFileChange = (file: File | null) => {
    setImportFile(file)
    setPreview(null)
    setImportResult(null)
    setPostImportNote(null)
    setImportError(null)
  }

  const handleImportPassChange = (value: string) => {
    setImportPass(value)
    // Preview lama tidak lagi cocok bila passphrase berubah.
    setPreview(null)
  }

  const previewSecrets = preview?.secrets ?? null
  const confirmMessage = preview
    ? `Impor akan mengganti seluruh data saat ini dengan isi paket dari TeleCore versi ${preview.source_version}. Backup pra-impor otomatis dibuat sebelum data diganti, sehingga data lama masih bisa dipulihkan dari daftar backup.`
    : 'Impor akan mengganti seluruh data saat ini dengan isi paket. Backup pra-impor otomatis dibuat sebelum data diganti.'

  return (
    <>
      <Card>
        <h2 className="mb-3 flex items-center gap-2 font-bold">
          <Download className="h-5 w-5" /> Migrasi Data — Ekspor
        </h2>
        <p className="mb-3 text-sm text-ink/60 dark:text-darktext/60">
          Buat paket migrasi terenkripsi untuk memindahkan data TeleCore ke backend lain (mis. dari server
          remote ke perangkat ini, atau sebaliknya). Paket hanya bisa dibuka dengan passphrase yang sama.
        </p>
        <div className="space-y-3">
          <label className="block text-sm">
            <span className="mb-1 block font-medium">Passphrase ekspor (min. 8 karakter)</span>
            <input
              type="password"
              aria-label="Passphrase ekspor"
              value={exportPass}
              onChange={(e) => setExportPass(e.target.value)}
              autoComplete="off"
              className={inputCls}
            />
          </label>
          {exportPassError && <p className="text-sm font-medium text-danger">{exportPassError}</p>}
          <label className="block text-sm">
            <span className="mb-1 block font-medium">Konfirmasi passphrase</span>
            <input
              type="password"
              aria-label="Konfirmasi passphrase ekspor"
              value={exportPassConfirm}
              onChange={(e) => setExportPassConfirm(e.target.value)}
              autoComplete="off"
              className={inputCls}
            />
          </label>
          {exportConfirmError && <p className="text-sm font-medium text-danger">{exportConfirmError}</p>}
          <button
            type="button"
            onClick={handleExport}
            disabled={exportMutation.isPending}
            className="flex items-center gap-1 rounded-full bg-primary px-4 py-2 text-sm font-bold text-white disabled:opacity-50"
          >
            <Download className="h-4 w-4" /> {exportMutation.isPending ? 'Membuat paket…' : 'Unduh paket'}
          </button>
          {exportInfo && (
            <p className="flex items-center gap-1.5 text-sm font-medium text-success">
              <CheckCircle2 className="h-4 w-4 shrink-0" /> {exportInfo}
            </p>
          )}

          <div className="space-y-3 border-t border-ink/10 pt-4 dark:border-darktext/10">
            <h3 className="text-sm font-bold">Kirim ke Telegram</h3>
            <p className="rounded-xl bg-amber-500/15 p-3 text-sm text-amber-700 dark:text-amber-400">
              Paket terenkripsi tetap sensitif; paket melewati server Telegram.
            </p>
            {botsQuery.isLoading ? (
              <LoadingSpinner label="Memuat daftar bot…" />
            ) : (
              <label className="block text-sm">
                <span className="mb-1 block font-medium">Bot pengirim</span>
                <select
                  aria-label="Bot pengirim"
                  value={selectedBot}
                  onChange={(e) => setSelectedBot(e.target.value)}
                  className={inputCls}
                >
                  <option value="">Pilih bot…</option>
                  {bots.map((bot) => (
                    <option key={String(bot.id)} value={String(bot.id)}>
                      {bot.name ?? bot.username ?? `Bot ${String(bot.id)}`}
                    </option>
                  ))}
                </select>
              </label>
            )}
            <label className="block text-sm">
              <span className="mb-1 block font-medium">Chat ID tujuan</span>
              <input
                aria-label="Chat ID Telegram"
                value={chatId}
                onChange={(e) => setChatId(e.target.value)}
                inputMode="numeric"
                placeholder="mis. 123456789 atau -1001234567890"
                className={inputCls}
              />
            </label>
            {telegramError && <p className="text-sm font-medium text-danger">{telegramError}</p>}
            <button
              type="button"
              onClick={handleExportToTelegram}
              disabled={telegramMutation.isPending}
              className="flex items-center gap-1 rounded-full bg-primary/10 px-4 py-2 text-sm font-bold text-primary disabled:opacity-50"
            >
              <Send className="h-4 w-4" /> {telegramMutation.isPending ? 'Mengirim…' : 'Kirim ke Telegram'}
            </button>
          </div>
        </div>
      </Card>

      <Card>
        <h2 className="mb-3 flex items-center gap-2 font-bold">
          <Upload className="h-5 w-5" /> Migrasi Data — Impor
        </h2>
        <p className="mb-3 text-sm text-ink/60 dark:text-darktext/60">
          Impor mengganti seluruh data saat ini dengan isi paket. Lihat pratinjau dulu sebelum mengimpor;
          backup pra-impor otomatis dibuat oleh backend.
        </p>
        <div className="space-y-3">
          <label className="block text-sm">
            <span className="mb-1 block font-medium">File paket migrasi (.telecore-migration)</span>
            <input
              type="file"
              aria-label="File paket migrasi"
              accept=".telecore-migration"
              onChange={(e) => handleFileChange(e.target.files?.[0] ?? null)}
              className="w-full text-sm"
            />
          </label>
          {importFile && <p className="text-sm text-ink/60 dark:text-darktext/60">{`File dipilih: ${importFile.name}`}</p>}
          <label className="block text-sm">
            <span className="mb-1 block font-medium">Passphrase paket</span>
            <input
              type="password"
              aria-label="Passphrase impor"
              value={importPass}
              onChange={(e) => handleImportPassChange(e.target.value)}
              autoComplete="off"
              className={inputCls}
            />
          </label>
          {importError && <p className="text-sm font-medium text-danger">{importError}</p>}
          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              onClick={handlePreview}
              disabled={previewMutation.isPending || importMutation.isPending}
              className="rounded-full bg-primary px-4 py-2 text-sm font-bold text-white disabled:opacity-50"
            >
              {previewMutation.isPending ? 'Memeriksa…' : 'Preview'}
            </button>
            {preview && (
              <button
                type="button"
                onClick={() => setConfirmOpen(true)}
                disabled={importMutation.isPending}
                className="rounded-full bg-danger px-4 py-2 text-sm font-bold text-white disabled:opacity-50"
              >
                Impor data
              </button>
            )}
          </div>

          {preview && (
            <div className="space-y-3 rounded-xl border border-ink/10 p-3 dark:border-darktext/10">
              <h3 className="text-sm font-bold">Pratinjau Paket</h3>
              <p className="text-sm">{`Versi sumber: ${preview.source_version}`}</p>
              <p className="text-sm">{`Dibuat: ${formatDateTime(preview.created_at)}`}</p>
              <CountsList counts={preview.counts} />
              <WarningsList warnings={preview.warnings} />
              {previewSecrets && (
                <div className="space-y-1 text-sm">
                  <p className="font-semibold">Ringkasan secret</p>
                  <p>{`Secret bot: ${previewSecrets.bots}`}</p>
                  <p>{`Secret webhook: ${previewSecrets.webhooks}`}</p>
                  <p>{`Secret provider AI: ${previewSecrets.ai_providers}`}</p>
                  <p className={previewSecrets.undecryptable > 0 ? 'font-medium text-danger' : undefined}>
                    {`Secret tidak dapat didekripsi: ${previewSecrets.undecryptable}`}
                  </p>
                </div>
              )}
            </div>
          )}

          {importResult && (
            <div className="space-y-3 rounded-xl border border-ink/10 p-3 dark:border-darktext/10">
              <h3 className="flex items-center gap-1.5 text-sm font-bold">
                <CheckCircle2 className="h-4 w-4 text-success" /> Hasil Impor
              </h3>
              <CountsList counts={importResult.counts} />
              <div className="space-y-1 text-sm">
                <p>{`Secret tertransformasi: ${importResult.secrets_transformed}`}</p>
                <p>{`Secret dikosongkan: ${importResult.secrets_cleared}`}</p>
                <p>{`ID backup pra-impor: ${importResult.pre_import_backup_id}`}</p>
                <p>{`Polling dimulai ulang: ${importResult.polling_restarted ? 'Ya' : 'Tidak'}`}</p>
              </div>
              <WarningsList warnings={importResult.warnings} />
              {postImportNote && <p className="text-sm font-medium">{postImportNote}</p>}
            </div>
          )}
        </div>
      </Card>

      <ConfirmDialog
        open={confirmOpen}
        onClose={() => setConfirmOpen(false)}
        onConfirm={() => {
          if (importFile && preview) importMutation.mutate()
        }}
        title="Impor Paket Migrasi"
        message={confirmMessage}
        confirmLabel="Impor sekarang"
        busy={importMutation.isPending}
      />
    </>
  )
}
