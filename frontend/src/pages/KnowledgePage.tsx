import { useEffect, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { BookOpen, FileText, Plus, Search, Trash2, Upload, Users } from 'lucide-react'
import { fetchBots } from '../api/bots'
import {
  createKnowledgeBase,
  deleteKnowledgeBase,
  deleteKnowledgeDocument,
  fetchKnowledgeBases,
  fetchKnowledgeDocuments,
  fetchLeads,
  searchKnowledge,
  updateKnowledgeBase,
  uploadKnowledgeDocument,
} from '../api/knowledge'
import { useUiStore } from '../stores/settings'
import { Badge, Card, EmptyState, ErrorState, LoadingSpinner, PageHeader } from '../components/ui'
import { ConfirmDialog } from '../components/Modal'
import type { KnowledgeBase, KnowledgeSearchResult } from '../types'

const inputCls =
  'w-full rounded-lg border border-ink/15 bg-bg px-3 py-2 text-sm dark:border-darktext/15 dark:bg-darkbg'

function formatBytes(bytes?: number): string {
  if (bytes === undefined || bytes === null || Number.isNaN(bytes)) return '—'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

function formatTime(iso?: string): string {
  if (!iso) return '—'
  const d = new Date(iso)
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleString('id-ID')
}

/** Daftar dokumen + upload untuk satu knowledge base. */
function KbDocuments({ kb }: { kb: KnowledgeBase }) {
  const queryClient = useQueryClient()
  const pushToast = useUiStore((s) => s.pushToast)
  const [uploadError, setUploadError] = useState<string | null>(null)

  const docsQuery = useQuery({
    queryKey: ['kb-documents', kb.id],
    queryFn: () => fetchKnowledgeDocuments(kb.id),
  })

  const uploadMutation = useMutation({
    mutationFn: (file: File) => uploadKnowledgeDocument(kb.id, file),
    onSuccess: (doc) => {
      setUploadError(null)
      pushToast(`Dokumen "${doc.filename ?? ''}" terupload.`, 'success')
      void queryClient.invalidateQueries({ queryKey: ['kb-documents', kb.id] })
    },
    onError: (e: Error) => {
      // Tampilkan pesan error backend apa adanya.
      setUploadError(e.message)
      pushToast(e.message, 'error')
    },
  })

  const deleteDocMutation = useMutation({
    mutationFn: (id: string | number) => deleteKnowledgeDocument(id),
    onSuccess: () => {
      pushToast('Dokumen dihapus.', 'success')
      void queryClient.invalidateQueries({ queryKey: ['kb-documents', kb.id] })
    },
    onError: (e: Error) => pushToast(e.message, 'error'),
  })

  const docs = docsQuery.data ?? []

  return (
    <div className="mt-3 border-t border-ink/10 pt-3 dark:border-darktext/10">
      <label className="flex cursor-pointer items-center gap-2 text-sm font-semibold text-primary">
        <Upload className="h-4 w-4" />
        {uploadMutation.isPending ? 'Mengupload…' : 'Upload dokumen'}
        <input
          type="file"
          accept=".txt,.md,.json,.pdf"
          aria-label={`Upload dokumen ke ${kb.name ?? 'knowledge base'}`}
          className="hidden"
          disabled={uploadMutation.isPending}
          onChange={(e) => {
            const file = e.target.files?.[0]
            e.target.value = ''
            if (file) {
              setUploadError(null)
              uploadMutation.mutate(file)
            }
          }}
        />
      </label>
      <p className="mt-1 text-xs text-ink/60 dark:text-darktext/60">Format: TXT, MD, JSON, atau PDF.</p>
      {uploadError && <p className="mt-2 rounded-xl bg-danger/10 p-2 text-sm text-danger">{uploadError}</p>}

      {docsQuery.isLoading ? (
        <LoadingSpinner label="Memuat dokumen…" />
      ) : docsQuery.isError ? (
        <ErrorState message={(docsQuery.error as Error).message} onRetry={() => void docsQuery.refetch()} />
      ) : docs.length === 0 ? (
        <p className="mt-3 text-sm text-ink/60 dark:text-darktext/60">
          Belum ada dokumen di knowledge base ini. Upload dokumen agar AI bisa menjawab dari isinya.
        </p>
      ) : (
        <ul className="mt-3 space-y-2">
          {docs.map((doc) => (
            <li
              key={String(doc.id)}
              className="flex items-start justify-between gap-3 rounded-xl bg-bg p-3 dark:bg-darkbg"
            >
              <div className="min-w-0">
                <p className="flex items-center gap-1.5 truncate text-sm font-semibold">
                  <FileText className="h-4 w-4 shrink-0 text-primary" />
                  {doc.filename ?? `Dokumen ${doc.id}`}
                </p>
                <p className="mt-0.5 text-xs text-ink/60 dark:text-darktext/60">
                  {(doc.format ?? '—').toUpperCase()} · {formatBytes(doc.size_bytes)} · {doc.chunk_count ?? 0} chunk
                </p>
              </div>
              <button
                type="button"
                aria-label={`Hapus dokumen ${doc.filename ?? doc.id}`}
                disabled={deleteDocMutation.isPending}
                onClick={() => deleteDocMutation.mutate(doc.id)}
                className="shrink-0 rounded-full p-2 text-danger hover:bg-danger/10 disabled:opacity-50"
              >
                <Trash2 className="h-4 w-4" />
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}

/** Tes pencarian: query → potongan dokumen teratas beserta sumbernya. */
function SearchSection({ botId }: { botId: string }) {
  const pushToast = useUiStore((s) => s.pushToast)
  const [query, setQuery] = useState('')
  const [results, setResults] = useState<KnowledgeSearchResult[] | null>(null)

  const searchMutation = useMutation({
    mutationFn: () => searchKnowledge({ bot_id: botId, query: query.trim() }),
    onSuccess: (r) => setResults(r),
    onError: (e: Error) => pushToast(e.message, 'error'),
  })

  return (
    <Card>
      <h2 className="mb-3 flex items-center gap-2 font-bold">
        <Search className="h-4 w-4 text-primary" /> Tes Pencarian
      </h2>
      <label className="block text-sm">
        <span className="mb-1 block font-medium">Query pencarian</span>
        <input
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder="mis. berapa harga paket premium?"
          className={inputCls}
        />
      </label>
      <button
        type="button"
        disabled={!query.trim() || searchMutation.isPending}
        onClick={() => searchMutation.mutate()}
        className="mt-3 w-full rounded-full bg-primary py-2.5 text-sm font-bold text-white disabled:opacity-50"
      >
        {searchMutation.isPending ? 'Mencari…' : 'Cari'}
      </button>
      {results !== null &&
        (results.length === 0 ? (
          <p className="mt-3 text-sm text-ink/60 dark:text-darktext/60">
            Tidak ada hasil. Pastikan knowledge base aktif dan dokumen sudah terupload.
          </p>
        ) : (
          <ul className="mt-3 space-y-2">
            {results.map((r, i) => (
              <li key={String(r.chunk_id ?? i)} className="rounded-xl bg-bg p-3 dark:bg-darkbg">
                <p className="text-sm text-ink/90 dark:text-darktext/90">{r.text ?? '—'}</p>
                <p className="mt-1 text-xs text-ink/60 dark:text-darktext/60">
                  {r.kb_name ?? 'Knowledge base'} · {r.filename ?? '—'}
                  {typeof r.score === 'number' ? ` · skor ${r.score.toFixed(3)}` : ''}
                </p>
              </li>
            ))}
          </ul>
        ))}
    </Card>
  )
}

/** Leads yang dicatat AI Actions untuk bot terpilih. */
function LeadsSection({ botId }: { botId: string }) {
  const leadsQuery = useQuery({ queryKey: ['knowledge-leads', botId], queryFn: () => fetchLeads(botId) })
  const leads = leadsQuery.data ?? []

  return (
    <Card>
      <h2 className="mb-3 flex items-center gap-2 font-bold">
        <Users className="h-4 w-4 text-primary" /> Leads Terbaru
      </h2>
      {leadsQuery.isLoading ? (
        <LoadingSpinner label="Memuat leads…" />
      ) : leadsQuery.isError ? (
        <ErrorState message={(leadsQuery.error as Error).message} onRetry={() => void leadsQuery.refetch()} />
      ) : leads.length === 0 ? (
        <p className="text-sm text-ink/60 dark:text-darktext/60">
          Belum ada lead untuk bot ini. Lead dicatat AI Actions saat pengguna menunjukkan minat.
        </p>
      ) : (
        <ul className="space-y-2">
          {leads.map((lead) => (
            <li key={String(lead.id)} className="rounded-xl bg-bg p-3 dark:bg-darkbg">
              <div className="flex items-center justify-between gap-2">
                <p className="text-sm font-semibold">{lead.name ?? 'Tanpa nama'}</p>
                {lead.status && <Badge tone="info">{lead.status}</Badge>}
              </div>
              {lead.contact && <p className="mt-0.5 text-sm text-ink/80 dark:text-darktext/80">{lead.contact}</p>}
              {lead.note && <p className="mt-0.5 text-sm text-ink/70 dark:text-darktext/70">{lead.note}</p>}
              <p className="mt-1 text-xs text-ink/60 dark:text-darktext/60">{formatTime(lead.created_at)}</p>
            </li>
          ))}
        </ul>
      )}
    </Card>
  )
}

export function KnowledgePage() {
  const queryClient = useQueryClient()
  const pushToast = useUiStore((s) => s.pushToast)
  const [selectedBotId, setSelectedBotId] = useState('')
  const [newName, setNewName] = useState('')
  const [newDescription, setNewDescription] = useState('')
  const [deletingKb, setDeletingKb] = useState<KnowledgeBase | null>(null)

  const botsQuery = useQuery({ queryKey: ['bots'], queryFn: fetchBots })
  const bots = botsQuery.data ?? []

  // Pilih bot pertama secara default begitu daftar bot termuat.
  useEffect(() => {
    if (selectedBotId === '' && bots.length > 0) setSelectedBotId(String(bots[0].id))
  }, [bots, selectedBotId])

  const kbsQuery = useQuery({
    queryKey: ['knowledge-bases', selectedBotId],
    queryFn: () => fetchKnowledgeBases(selectedBotId),
    enabled: selectedBotId !== '',
  })
  const kbs = kbsQuery.data ?? []

  const invalidateKbs = () => void queryClient.invalidateQueries({ queryKey: ['knowledge-bases', selectedBotId] })

  const createMutation = useMutation({
    mutationFn: () =>
      createKnowledgeBase({
        bot_id: selectedBotId,
        name: newName.trim(),
        ...(newDescription.trim() ? { description: newDescription.trim() } : {}),
      }),
    onSuccess: () => {
      pushToast('Knowledge base dibuat.', 'success')
      setNewName('')
      setNewDescription('')
      invalidateKbs()
    },
    onError: (e: Error) => pushToast(e.message, 'error'),
  })

  const toggleMutation = useMutation({
    mutationFn: (kb: KnowledgeBase) => updateKnowledgeBase(kb.id, { enabled: !(kb.enabled ?? true) }),
    onSuccess: invalidateKbs,
    onError: (e: Error) => pushToast(e.message, 'error'),
  })

  const deleteKbMutation = useMutation({
    mutationFn: (id: string | number) => deleteKnowledgeBase(id),
    onSuccess: () => {
      pushToast('Knowledge base dihapus.', 'success')
      setDeletingKb(null)
      invalidateKbs()
    },
    onError: (e: Error) => pushToast(e.message, 'error'),
  })

  return (
    <div className="space-y-4">
      <PageHeader
        title="Knowledge Base"
        subtitle="Dokumen yang dipakai AI untuk menjawab, plus leads dari AI Actions."
      />

      {botsQuery.isLoading ? (
        <LoadingSpinner label="Memuat daftar bot…" />
      ) : botsQuery.isError ? (
        <ErrorState message={(botsQuery.error as Error).message} onRetry={() => void botsQuery.refetch()} />
      ) : bots.length === 0 ? (
        <EmptyState
          icon={<BookOpen className="h-8 w-8 text-primary" />}
          title="Belum ada bot"
          description="Tambahkan bot dulu di halaman My Bots, lalu buat knowledge base untuk bot tersebut."
        />
      ) : (
        <>
          <Card>
            <label className="block text-sm">
              <span className="mb-1 block font-medium">Pilih bot</span>
              <select
                value={selectedBotId}
                onChange={(e) => setSelectedBotId(e.target.value)}
                className={inputCls}
              >
                {bots.map((b) => (
                  <option key={String(b.id)} value={String(b.id)}>
                    {b.name ?? b.username ?? `Bot ${b.id}`}
                  </option>
                ))}
              </select>
            </label>
          </Card>

          <Card>
            <h2 className="mb-3 flex items-center gap-2 font-bold">
              <Plus className="h-4 w-4 text-primary" /> Buat Knowledge Base
            </h2>
            <div className="space-y-3">
              <label className="block text-sm">
                <span className="mb-1 block font-medium">Nama knowledge base</span>
                <input
                  value={newName}
                  onChange={(e) => setNewName(e.target.value)}
                  placeholder="mis. Katalog produk"
                  className={inputCls}
                />
              </label>
              <label className="block text-sm">
                <span className="mb-1 block font-medium">Deskripsi (opsional)</span>
                <input
                  value={newDescription}
                  onChange={(e) => setNewDescription(e.target.value)}
                  placeholder="mis. Harga dan stok produk toko"
                  className={inputCls}
                />
              </label>
              <button
                type="button"
                disabled={!newName.trim() || createMutation.isPending}
                onClick={() => createMutation.mutate()}
                className="w-full rounded-full bg-primary py-2.5 text-sm font-bold text-white disabled:opacity-50"
              >
                {createMutation.isPending ? 'Membuat…' : 'Buat Knowledge Base'}
              </button>
            </div>
          </Card>

          {kbsQuery.isLoading ? (
            <LoadingSpinner label="Memuat knowledge base…" />
          ) : kbsQuery.isError ? (
            <ErrorState message={(kbsQuery.error as Error).message} onRetry={() => void kbsQuery.refetch()} />
          ) : kbs.length === 0 ? (
            <EmptyState
              icon={<BookOpen className="h-8 w-8 text-primary" />}
              title="Belum ada knowledge base"
              description="Bot ini belum punya knowledge base. Buat satu di atas, lalu upload dokumen TXT, MD, JSON, atau PDF."
            />
          ) : (
            kbs.map((kb) => (
              <Card key={String(kb.id)}>
                <div className="flex items-start justify-between gap-3">
                  <div className="min-w-0">
                    <h2 className="truncate font-bold">{kb.name ?? `Knowledge base ${kb.id}`}</h2>
                    {kb.description && (
                      <p className="mt-0.5 text-sm text-ink/60 dark:text-darktext/60">{kb.description}</p>
                    )}
                  </div>
                  <button
                    type="button"
                    aria-label={`Hapus knowledge base ${kb.name ?? kb.id}`}
                    onClick={() => setDeletingKb(kb)}
                    className="shrink-0 rounded-full p-2 text-danger hover:bg-danger/10"
                  >
                    <Trash2 className="h-4 w-4" />
                  </button>
                </div>
                <label className="mt-3 flex items-center justify-between gap-3">
                  <span className="text-sm font-medium">Aktif</span>
                  <input
                    type="checkbox"
                    aria-label={`Knowledge base ${kb.name ?? kb.id} aktif`}
                    checked={kb.enabled ?? true}
                    disabled={toggleMutation.isPending}
                    onChange={() => toggleMutation.mutate(kb)}
                    className="h-5 w-5 accent-primary"
                  />
                </label>
                <KbDocuments kb={kb} />
              </Card>
            ))
          )}

          {selectedBotId !== '' && (
            <>
              <SearchSection key={`search-${selectedBotId}`} botId={selectedBotId} />
              <LeadsSection key={`leads-${selectedBotId}`} botId={selectedBotId} />
            </>
          )}
        </>
      )}

      {/* Guard nullable: elemen JSX dibuat saat render walau dialog tertutup —
          jangan dereferensi deletingKb tanpa guard (pelajaran v1.2.1). */}
      <ConfirmDialog
        open={deletingKb !== null}
        onClose={() => setDeletingKb(null)}
        onConfirm={() => deletingKb && deleteKbMutation.mutate(deletingKb.id)}
        title="Hapus Knowledge Base"
        message={`Hapus knowledge base "${deletingKb?.name ?? ''}" beserta semua dokumennya? Tindakan ini tidak dapat dibatalkan.`}
        busy={deleteKbMutation.isPending}
      />
    </div>
  )
}
