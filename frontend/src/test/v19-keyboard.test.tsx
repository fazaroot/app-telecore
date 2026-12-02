import { useState } from 'react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { KeyboardBuilder, type KeyboardRows } from '../components/KeyboardBuilder'
import {
  CONDITION_FIELDS,
  createActionNode,
  createConditionNode,
  createTriggerNode,
  nodesToWorkflowPayload,
  validateBuilder,
  workflowToNodes,
  type BuilderState,
} from '../components/workflowNodes'
import {
  keyboardPayloadToRows,
  normalizeKeyboardPayload,
  parseKeyboardJson,
  rowsToKeyboardPayload,
} from '../utils/keyboard'
import type { Workflow } from '../types'

/**
 * v1.9: keyboard untuk custom command + automation dan trigger callback.
 * Semua API di-mock; test tidak menyentuh backend live.
 */

vi.mock('../api/bots', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../api/bots')>()
  return { ...actual, fetchBots: vi.fn(async () => [{ id: 'b1', name: 'Bot testing' }]) }
})

vi.mock('../api/users', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../api/users')>()
  return {
    ...actual,
    fetchUsers: vi.fn(async () => []),
    fetchGroups: vi.fn(async () => []),
  }
})

vi.mock('../api/messages', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../api/messages')>()
  return {
    ...actual,
    fetchMessages: vi.fn(async () => []),
    fetchCommands: vi.fn(async () => []),
    createCommand: vi.fn(async (payload: object) => ({ id: 'c-new', ...payload })),
    updateCommand: vi.fn(async (id: string | number, payload: object) => ({ id, ...payload })),
    deleteCommand: vi.fn(async () => undefined),
    testCommand: vi.fn(async () => ({})),
    searchMessages: vi.fn(async () => []),
    sendBroadcast: vi.fn(async () => ({ broadcast_id: 'bc1', total: 0 })),
    fetchBroadcast: vi.fn(async () => ({ id: 'bc1', status: 'done', results: [] })),
    sendMessage: vi.fn(async () => ({ id: 'm1' })),
    sendPoll: vi.fn(async () => ({})),
    sendSticker: vi.fn(async () => ({})),
    retryMessage: vi.fn(async () => ({ id: 'm1' })),
    previewMessage: vi.fn(async () => ''),
  }
})

vi.mock('../api/automation', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../api/automation')>()
  return {
    ...actual,
    fetchWorkflows: vi.fn(async () => []),
    createWorkflow: vi.fn(async (payload: object) => ({ id: 'w-new', ...payload })),
    updateWorkflow: vi.fn(async (id: string | number, payload: object) => ({ id, ...payload })),
  }
})

import { createCommand, fetchCommands, updateCommand } from '../api/messages'
import { createWorkflow } from '../api/automation'
import { MessagesPage } from '../pages/MessagesPage'
import { AutomationPage } from '../pages/AutomationPage'

const fetchCommandsMock = vi.mocked(fetchCommands)
const createCommandMock = vi.mocked(createCommand)
const updateCommandMock = vi.mocked(updateCommand)
const createWorkflowMock = vi.mocked(createWorkflow)

function renderWithClient(ui: React.ReactElement) {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
  })
  return render(<QueryClientProvider client={queryClient}>{ui}</QueryClientProvider>)
}

beforeEach(() => {
  vi.clearAllMocks()
  fetchCommandsMock.mockResolvedValue([])
  createCommandMock.mockResolvedValue({ id: 'c-new' })
  updateCommandMock.mockResolvedValue({ id: 'c1' })
  createWorkflowMock.mockResolvedValue({ id: 'w-new' })
})

describe('utilitas keyboard v1.9', () => {
  it('URL menang atas callback_data pada normalisasi payload dan rows', () => {
    const fromPayload = normalizeKeyboardPayload({
      inline_keyboard: [[{ text: 'Situs', url: 'https://example.com', callback_data: 'abaikan' }]],
    })
    expect(fromPayload.ok).toBe(true)
    expect(fromPayload.payload).toEqual({
      inline_keyboard: [[{ text: 'Situs', url: 'https://example.com' }]],
    })

    const fromRows = rowsToKeyboardPayload('inline', [
      [{ text: 'Situs', url: 'https://example.com', callback_data: 'abaikan' }],
    ])
    expect(fromRows.payload).toEqual({
      inline_keyboard: [[{ text: 'Situs', url: 'https://example.com' }]],
    })
  })

  it('menolak callback_data lebih dari 64 byte UTF-8 dan teks tombol kosong', () => {
    const tooLong = normalizeKeyboardPayload({
      inline_keyboard: [[{ text: 'Harga', callback_data: 'é'.repeat(33) }]],
    })
    expect(tooLong.ok).toBe(false)
    expect(tooLong.errors.join(' ')).toContain('64 byte')

    const emptyText = normalizeKeyboardPayload({
      inline_keyboard: [[{ text: '   ', callback_data: 'menu_harga' }]],
    })
    expect(emptyText.ok).toBe(false)
    expect(emptyText.errors.join(' ')).toContain('Teks tombol')
  })

  it('menolak dua jenis keyboard sekaligus dan JSON mentah invalid berbahasa Indonesia', () => {
    const both = normalizeKeyboardPayload({
      inline_keyboard: [[{ text: 'Harga', callback_data: 'menu_harga' }]],
      keyboard: [[{ text: 'Harga' }]],
    })
    expect(both.ok).toBe(false)
    expect(both.errors.join(' ')).toContain('satu jenis')

    const parsed = parseKeyboardJson('{invalid')
    expect(parsed.ok).toBe(false)
    expect(parsed.value).toBe('{invalid')
    expect(parsed.errors.join(' ')).toContain('JSON keyboard tidak valid')
  })

  it('konversi payload reply ke rows hanya mempertahankan teks tombol', () => {
    const converted = keyboardPayloadToRows({
      keyboard: [[{ text: 'Halo', url: 'https://example.com', callback_data: 'abaikan' }]],
      resize_keyboard: false,
      one_time_keyboard: true,
    })
    expect(converted).toEqual({ kind: 'reply', rows: [[{ text: 'Halo' }]], errors: [] })
  })
})

function BuilderHarness() {
  const [rows, setRows] = useState<KeyboardRows>([[{ text: 'Harga', callback_data: 'menu_harga' }]])
  return <KeyboardBuilder kind="inline" rows={rows} onChange={setRows} />
}

describe('KeyboardBuilder v1.9', () => {
  it('mengisi URL membersihkan callback_data dan preview JSON tidak memuat keduanya', () => {
    const { container } = render(<BuilderHarness />)
    const callbackInput = screen.getByPlaceholderText('callback_data (opsional)')
    expect(callbackInput).toHaveValue('menu_harga')

    fireEvent.change(screen.getByPlaceholderText('URL (opsional)'), {
      target: { value: 'https://example.com' },
    })
    expect(callbackInput).toHaveValue('')

    fireEvent.click(screen.getByText('Lihat JSON'))
    expect(container.textContent).toContain('"url": "https://example.com"')
    expect(container.textContent).not.toContain('"callback_data"')
  })
})

describe('form custom command v1.9', () => {
  it('simpan command baru berkkeyboard mengirim payload keyboard ternormalisasi', async () => {
    renderWithClient(<MessagesPage />)

    fireEvent.click(screen.getByRole('button', { name: 'Perintah' }))
    fireEvent.click(await screen.findByText('+ Command Baru', {}, { timeout: 10_000 }))
    expect(await screen.findByText('Command Baru', {}, { timeout: 10_000 })).toBeInTheDocument()

    fireEvent.change(screen.getByLabelText('Bot'), { target: { value: 'b1' } })
    fireEvent.change(screen.getByPlaceholderText('/start'), { target: { value: '/harga' } })
    fireEvent.change(screen.getByPlaceholderText('Teks balasan bot'), {
      target: { value: 'Pilih menu harga.' },
    })
    fireEvent.click(screen.getByRole('button', { name: 'Inline keyboard' }))
    fireEvent.change(screen.getByPlaceholderText('Teks tombol'), { target: { value: 'Harga' } })
    fireEvent.change(screen.getByPlaceholderText('callback_data (opsional)'), {
      target: { value: 'menu_harga' },
    })
    fireEvent.click(screen.getByRole('button', { name: 'Simpan Command' }))

    await waitFor(() => expect(createCommandMock).toHaveBeenCalledTimes(1))
    expect(createCommandMock).toHaveBeenCalledWith(
      expect.objectContaining({
        bot_id: 'b1',
        name: '/harga',
        response_template: 'Pilih menu harga.',
        keyboard: { inline_keyboard: [[{ text: 'Harga', callback_data: 'menu_harga' }]] },
      }),
    )
    expect(updateCommandMock).not.toHaveBeenCalled()
  }, 20_000)

  it('JSON keyboard invalid ditolak tanpa memanggil create/update command', async () => {
    renderWithClient(<MessagesPage />)

    fireEvent.click(screen.getByRole('button', { name: 'Perintah' }))
    fireEvent.click(await screen.findByText('+ Command Baru', {}, { timeout: 10_000 }))
    expect(await screen.findByText('Command Baru', {}, { timeout: 10_000 })).toBeInTheDocument()

    fireEvent.change(screen.getByLabelText('Bot'), { target: { value: 'b1' } })
    fireEvent.change(screen.getByPlaceholderText('/start'), { target: { value: '/harga' } })
    fireEvent.click(screen.getByRole('button', { name: 'Inline keyboard' }))
    fireEvent.click(screen.getByRole('button', { name: 'JSON mentah' }))
    fireEvent.change(screen.getByLabelText('JSON keyboard'), { target: { value: '{invalid' } })
    expect(screen.getByLabelText('JSON keyboard')).toHaveValue('{invalid')
    fireEvent.click(screen.getByRole('button', { name: 'Simpan Command' }))

    expect(await screen.findByText(/Perbaiki keyboard sebelum menyimpan/)).toBeInTheDocument()
    expect(screen.getByText(/JSON keyboard tidak valid/)).toBeInTheDocument()
    expect(createCommandMock).not.toHaveBeenCalled()
    expect(updateCommandMock).not.toHaveBeenCalled()
  }, 20_000)

  it('command lama memuat keyboard saat diedit dan update mengirim keyboard yang sama', async () => {
    fetchCommandsMock.mockResolvedValue([
      {
        id: 'c1',
        bot_id: 'b1',
        command: '/start',
        description: 'Mulai',
        response_template: 'Halo',
        keyboard: { inline_keyboard: [[{ text: 'Harga', callback_data: 'menu_harga' }]] },
        is_enabled: true,
      },
    ])
    renderWithClient(<MessagesPage />)

    fireEvent.click(screen.getByRole('button', { name: 'Perintah' }))
    expect(await screen.findByText('/start', {}, { timeout: 10_000 })).toBeInTheDocument()
    expect(screen.getByText('Keyboard aktif')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'Edit' }))

    expect(await screen.findByDisplayValue('Harga', {}, { timeout: 10_000 })).toBeInTheDocument()
    expect(screen.getByDisplayValue('menu_harga')).toBeInTheDocument()
    fireEvent.change(screen.getByPlaceholderText('Teks balasan bot'), { target: { value: 'Halo baru' } })
    fireEvent.click(screen.getByRole('button', { name: 'Simpan Command' }))

    await waitFor(() => expect(updateCommandMock).toHaveBeenCalledTimes(1))
    expect(updateCommandMock).toHaveBeenCalledWith(
      'c1',
      expect.objectContaining({
        response_template: 'Halo baru',
        keyboard: { inline_keyboard: [[{ text: 'Harga', callback_data: 'menu_harga' }]] },
      }),
    )
  }, 20_000)
})

describe('automation callback + keyboard v1.9', () => {
  it('workflow callback termuat dan payload menyimpan trigger_config.callback_data serta keyboard ternormalisasi', () => {
    const legacy: Workflow = {
      id: 'w1',
      bot_id: 'b1',
      name: 'Callback harga',
      trigger_type: 'callback',
      trigger_config: { callback_data: 'menu_harga' },
      conditions: [{ field: 'callback_data', operator: 'equals', value: 'menu_harga' }],
      actions: [
        {
          type: 'send_message',
          text: 'Harga mulai Rp10.000.',
          keyboard: {
            inline_keyboard: [[{ text: 'Situs', url: 'https://example.com', callback_data: 'abaikan' }]],
          },
        },
      ],
      is_enabled: true,
    }

    const nodes = workflowToNodes(legacy)
    expect(nodes.trigger.triggerType).toBe('callback')
    expect(nodes.trigger.triggerValue).toBe('menu_harga')
    expect(CONDITION_FIELDS.map((f) => f.value)).toContain('callback_data')
    expect(validateBuilder(nodes, { botId: 'b1', name: 'Callback harga' })).toEqual([])

    const payload = nodesToWorkflowPayload(nodes, { botId: 'b1', name: 'Callback harga', isEnabled: true })
    expect(payload.trigger_type).toBe('callback')
    expect(payload.trigger_config).toEqual({ callback_data: 'menu_harga' })
    expect(payload.conditions).toEqual([{ field: 'callback_data', operator: 'equals', value: 'menu_harga' }])
    expect(payload.actions).toEqual([
      {
        type: 'send_message',
        text: 'Harga mulai Rp10.000.',
        keyboard: { inline_keyboard: [[{ text: 'Situs', url: 'https://example.com' }]] },
      },
    ])
  })

  it('validateBuilder menolak callback_data kosong/>64 byte dan keyboard JSON invalid', () => {
    const emptyCallback: BuilderState = {
      trigger: createTriggerNode('callback'),
      conditions: [],
      actions: [createActionNode('send_message', { text: 'Halo' })],
      conditionLogic: 'AND',
    }
    expect(validateBuilder(emptyCallback, { botId: 'b1', name: 'X' }).join(' ')).toContain(
      'callback_data tidak boleh kosong',
    )

    const longCallback: BuilderState = {
      trigger: { ...createTriggerNode('callback'), triggerValue: 'é'.repeat(33) },
      conditions: [createConditionNode({ field: 'callback_data', operator: 'equals', value: 'menu_harga' })],
      actions: [createActionNode('send_message', { text: 'Halo', keyboard: '{invalid' })],
      conditionLogic: 'AND',
    }
    const errors = validateBuilder(longCallback, { botId: 'b1', name: 'X' }).join(' ')
    expect(errors).toContain('64 byte')
    expect(errors).toContain('keyboard tidak valid')
  })

  it('AutomationPage menyimpan trigger callback dan keyboard send_message lewat API mock', async () => {
    renderWithClient(<AutomationPage />)

    expect(await screen.findByText('Belum ada workflow', {}, { timeout: 10_000 })).toBeInTheDocument()
    fireEvent.click(screen.getByText('Buat Workflow'))
    expect(await screen.findByText('Workflow Baru', {}, { timeout: 10_000 })).toBeInTheDocument()

    fireEvent.change(screen.getByLabelText('Bot'), { target: { value: 'b1' } })
    fireEvent.change(screen.getByPlaceholderText(/Balas kata/), { target: { value: 'Callback harga' } })
    fireEvent.change(screen.getByLabelText('Tipe trigger'), { target: { value: 'callback' } })
    fireEvent.change(screen.getByLabelText('callback_data'), { target: { value: 'menu_harga' } })

    fireEvent.click(screen.getByLabelText('Action 1: Kirim balasan'))
    fireEvent.change(screen.getByPlaceholderText(/Halo \{\{first_name\}\}/), { target: { value: 'Halo!' } })
    fireEvent.click(screen.getByRole('button', { name: 'Inline keyboard' }))
    fireEvent.change(screen.getByPlaceholderText('Teks tombol'), { target: { value: 'Harga' } })
    fireEvent.change(screen.getByPlaceholderText('callback_data (opsional)'), {
      target: { value: 'menu_harga' },
    })
    fireEvent.change(screen.getByPlaceholderText('URL (opsional)'), {
      target: { value: 'https://example.com' },
    })
    fireEvent.click(screen.getByText('Simpan Workflow'))

    await waitFor(() => expect(createWorkflowMock).toHaveBeenCalledTimes(1))
    expect(createWorkflowMock).toHaveBeenCalledWith(
      expect.objectContaining({
        bot_id: 'b1',
        name: 'Callback harga',
        trigger_type: 'callback',
        trigger_config: { callback_data: 'menu_harga' },
        actions: [
          {
            type: 'send_message',
            text: 'Halo!',
            keyboard: { inline_keyboard: [[{ text: 'Harga', url: 'https://example.com' }]] },
          },
        ],
      }),
    )
  }, 20_000)
})
