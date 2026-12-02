import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { Bot, KnowledgeBase, KnowledgeDocument } from '../types'
import { searchKnowledge, uploadKnowledgeDocument } from '../api/knowledge'
import { updateBotAi } from '../api/ai'

/**
 * v1.8: Knowledge Base + AI Actions.
 * API di-mock sesuai kontrak backend v1.8 — test aman di CI tanpa backend.
 */

const bot: Bot = {
  id: 'bot-1',
  name: 'Bot testing',
  username: 'siantars_bot',
  connection_status: 'connected',
  is_active: true,
}

const kb: KnowledgeBase = {
  id: 'kb1',
  bot_id: 'bot-1',
  name: 'Katalog produk',
  description: 'Harga dan stok produk toko',
  enabled: true,
  created_at: '2026-12-02T09:00:00Z',
  updated_at: '2026-12-02T09:00:00Z',
}

const doc: KnowledgeDocument = {
  id: 'doc1',
  kb_id: 'kb1',
  filename: 'harga.txt',
  format: 'txt',
  size_bytes: 2048,
  char_count: 1500,
  chunk_count: 3,
  created_at: '2026-12-02T09:05:00Z',
}

vi.mock('../api/bots', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../api/bots')>()
  return {
    ...actual,
    fetchBots: vi.fn(async () => [bot]),
    fetchBotConfig: vi.fn(async () => ({
      polling_enabled: true,
      ai_provider_id: 'p1',
      ai_enabled: true,
      ai_allow_groups: false,
      ai_system_prompt: 'Kamu asisten toko.',
      ai_max_tokens: 1000,
      ai_temperature: 0.7,
      kb_enabled: false,
      ai_actions_enabled: false,
    })),
  }
})

vi.mock('../api/ai', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../api/ai')>()
  return {
    ...actual,
    fetchAiProviders: vi.fn(async () => [
      { id: 'p1', name: 'Provider Uji', model: 'model-uji', enabled: true },
    ]),
    updateBotAi: vi.fn(async () => ({})),
  }
})

vi.mock('../api/knowledge', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../api/knowledge')>()
  return {
    ...actual,
    fetchKnowledgeBases: vi.fn(async () => [kb]),
    createKnowledgeBase: vi.fn(async (p: { bot_id: string | number; name: string; description?: string }) => ({
      id: 'kb2',
      ...p,
      enabled: true,
    })),
    updateKnowledgeBase: vi.fn(async (id: string | number, p: { enabled?: boolean }) => ({ id, ...p })),
    deleteKnowledgeBase: vi.fn(async () => undefined),
    fetchKnowledgeDocuments: vi.fn(async () => [doc]),
    uploadKnowledgeDocument: vi.fn(async () => ({
      id: 'doc2',
      kb_id: 'kb1',
      filename: 'baru.md',
      format: 'md',
      size_bytes: 512,
      char_count: 400,
      chunk_count: 1,
    })),
    deleteKnowledgeDocument: vi.fn(async () => undefined),
    searchKnowledge: vi.fn(async () => [
      {
        chunk_id: 'c1',
        kb_id: 'kb1',
        kb_name: 'Katalog produk',
        document_id: 'doc1',
        filename: 'harga.txt',
        text: 'Paket premium harganya 50 ribu per bulan.',
        score: 0.912,
      },
    ]),
    fetchLeads: vi.fn(async () => [
      {
        id: 'l1',
        bot_id: 'bot-1',
        telegram_user_id: 123456,
        name: 'Budi',
        contact: '@budi',
        note: 'Minat paket premium',
        status: 'new',
        created_at: '2026-12-02T10:00:00Z',
      },
    ]),
  }
})

import { KnowledgePage } from '../pages/KnowledgePage'
import { BotsPage } from '../pages/BotsPage'

const uploadMock = vi.mocked(uploadKnowledgeDocument)
const searchMock = vi.mocked(searchKnowledge)
const updateBotAiMock = vi.mocked(updateBotAi)

function renderWithClient(ui: React.ReactElement) {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
  })
  return render(<QueryClientProvider client={queryClient}>{ui}</QueryClientProvider>)
}

describe('v1.8: Knowledge Base', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('halaman Knowledge memuat KB, dokumen, dan leads bot terpilih', async () => {
    renderWithClient(<KnowledgePage />)

    expect(await screen.findByText('Katalog produk', {}, { timeout: 10_000 })).toBeInTheDocument()
    expect(await screen.findByText('harga.txt')).toBeInTheDocument()
    expect(screen.getByText(/3 chunk/)).toBeInTheDocument()
    expect(await screen.findByText('Budi')).toBeInTheDocument()
    expect(screen.getByText('Minat paket premium')).toBeInTheDocument()
  }, 20_000)

  it('upload dokumen memanggil API dengan file terpilih', async () => {
    renderWithClient(<KnowledgePage />)
    expect(await screen.findByText('Katalog produk', {}, { timeout: 10_000 })).toBeInTheDocument()

    const input = screen.getByLabelText('Upload dokumen ke Katalog produk')
    const file = new File(['isi dokumen'], 'baru.md', { type: 'text/markdown' })
    fireEvent.change(input, { target: { files: [file] } })

    await waitFor(() => expect(uploadMock).toHaveBeenCalledWith('kb1', file))
  }, 20_000)

  it('tes pencarian menampilkan chunk beserta sumber dan skornya', async () => {
    renderWithClient(<KnowledgePage />)
    expect(await screen.findByText('Katalog produk', {}, { timeout: 10_000 })).toBeInTheDocument()

    fireEvent.change(screen.getByLabelText('Query pencarian'), { target: { value: 'harga premium' } })
    fireEvent.click(screen.getByRole('button', { name: 'Cari' }))

    expect(await screen.findByText('Paket premium harganya 50 ribu per bulan.')).toBeInTheDocument()
    expect(screen.getByText(/Katalog produk · harga\.txt · skor 0\.912/)).toBeInTheDocument()
    expect(searchMock).toHaveBeenCalledWith({ bot_id: 'bot-1', query: 'harga premium' })
  }, 20_000)

  it('toggle Knowledge Base dan AI Actions per bot tersimpan lewat updateBotAi', async () => {
    renderWithClient(<BotsPage />)
    expect(await screen.findByText('Bot testing', {}, { timeout: 10_000 })).toBeInTheDocument()

    fireEvent.click(screen.getByLabelText('Pengaturan bot'))

    const kbToggle = await screen.findByLabelText('Knowledge Base')
    const actionsToggle = screen.getByLabelText('AI Actions')
    expect(kbToggle).not.toBeChecked()
    expect(actionsToggle).not.toBeChecked()

    fireEvent.click(kbToggle)
    fireEvent.click(actionsToggle)
    fireEvent.click(screen.getByRole('button', { name: 'Simpan Pengaturan AI' }))

    await waitFor(() =>
      expect(updateBotAiMock).toHaveBeenCalledWith(
        'bot-1',
        expect.objectContaining({ kb_enabled: true, ai_actions_enabled: true }),
      ),
    )
  }, 20_000)
})
