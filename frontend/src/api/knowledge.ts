import { apiRequest, asArray } from './client'
import type { KnowledgeBase, KnowledgeDocument, KnowledgeSearchResult, Lead } from '../types'

// --- v1.8: Knowledge Base + AI Actions ---

export async function fetchKnowledgeBases(botId: string | number): Promise<KnowledgeBase[]> {
  const data = await apiRequest<unknown>('/api/knowledge/bases', { query: { bot_id: botId } })
  return asArray<KnowledgeBase>(data, ['items', 'bases', 'knowledge_bases', 'data', 'results'])
}

export async function createKnowledgeBase(payload: {
  bot_id: string | number
  name: string
  description?: string
}): Promise<KnowledgeBase> {
  return apiRequest<KnowledgeBase>('/api/knowledge/bases', { method: 'POST', body: payload })
}

export async function updateKnowledgeBase(
  id: string | number,
  payload: { name?: string; description?: string; enabled?: boolean },
): Promise<KnowledgeBase> {
  return apiRequest<KnowledgeBase>(`/api/knowledge/bases/${id}`, { method: 'PUT', body: payload })
}

export async function deleteKnowledgeBase(id: string | number): Promise<void> {
  await apiRequest(`/api/knowledge/bases/${id}`, { method: 'DELETE' })
}

export async function fetchKnowledgeDocuments(kbId: string | number): Promise<KnowledgeDocument[]> {
  const data = await apiRequest<unknown>(`/api/knowledge/bases/${kbId}/documents`)
  return asArray<KnowledgeDocument>(data, ['items', 'documents', 'data', 'results'])
}

/** Upload dokumen ke knowledge base (multipart, field `file`). */
export async function uploadKnowledgeDocument(
  kbId: string | number,
  file: File,
): Promise<KnowledgeDocument> {
  const form = new FormData()
  form.append('file', file)
  return apiRequest<KnowledgeDocument>(`/api/knowledge/bases/${kbId}/documents`, {
    method: 'POST',
    body: form,
  })
}

export async function deleteKnowledgeDocument(id: string | number): Promise<void> {
  await apiRequest(`/api/knowledge/documents/${id}`, { method: 'DELETE' })
}

export async function searchKnowledge(payload: {
  bot_id: string | number
  query: string
  limit?: number
}): Promise<KnowledgeSearchResult[]> {
  const data = await apiRequest<unknown>('/api/knowledge/search', { method: 'POST', body: payload })
  return asArray<KnowledgeSearchResult>(data, ['results', 'items', 'data'])
}

export async function fetchLeads(botId: string | number): Promise<Lead[]> {
  const data = await apiRequest<unknown>('/api/knowledge/leads', { query: { bot_id: botId } })
  return asArray<Lead>(data, ['items', 'leads', 'data', 'results'])
}
