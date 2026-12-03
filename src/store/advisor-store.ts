import { create } from 'zustand'
import { api, toCullError } from '@/lib/api'
import type { AdviceState, AdvisorStatus, ChatMessage, ChatState, ModelPack } from '@/lib/contract'
import { t } from '@/lib/i18n'
import { notify } from '@/lib/notify'
import { usePlusStore } from './plus-store'

/**
 * The local advisor, part of Plus: its pack and this computer (settings),
 * and the comments of the photos (loupe). The engine comments the photo on
 * screen and the next ones; each comment arrives as `advice` events and is
 * kept here by photo.
 */
/** A conversation about a photo: the exchanges since its comment, and the answer under way. */
export interface Conversation {
  messages: ChatMessage[]
  answer: ChatState | null
}

interface AdvisorState {
  status: AdvisorStatus | null
  /** `projectId/photoId` → where its comment stands */
  advice: Record<string, AdviceState>
  /** `projectId/photoId` → its conversation, kept for the session */
  conversations: Record<string, Conversation>
  /** the photo whose conversation is open */
  chat: { projectId: string; photoId: string } | null
  openChat: (projectId: string, photoId: string) => void
  closeChat: () => void
  /** the photographer's message, then the advisor's answer (`advisor-chat` events) */
  sendChat: (text: string) => Promise<void>
  /** asks the last message again, after a failed answer */
  retryChat: () => Promise<void>
  cancelChat: () => void
  onChat: (e: { projectId: string; photoId: string; state: ChatState }) => void
  load: () => Promise<void>
  /** engine events */
  onPack: (pack: ModelPack) => void
  onAdvice: (e: { projectId: string; photoId: string; state: AdviceState }) => void
  /** comment `photoId`, then the first of `upcoming` ahead of time */
  request: (projectId: string, photoId: string, upcoming: string[]) => Promise<void>
  stop: () => void
  download: () => Promise<void>
  pause: () => Promise<void>
  remove: () => Promise<void>
}

export const adviceKey = (projectId: string, photoId: string) => `${projectId}/${photoId}`

/** When the last event of each photo came: a late answer of `advise` never hides a newer state. */
const eventAt = new Map<string, number>()

const EMPTY: Conversation = { messages: [], answer: null }

export const useAdvisorStore = create<AdvisorState>((set, get) => ({
  status: null,
  advice: {},
  conversations: {},
  chat: null,

  openChat: (projectId, photoId) => {
    // The photos ahead wait: the conversation has the model to itself.
    get().stop()
    set({ chat: { projectId, photoId } })
  },

  closeChat: () => {
    const { chat, conversations } = get()
    if (chat && conversations[adviceKey(chat.projectId, chat.photoId)]?.answer) get().cancelChat()
    set({ chat: null })
  },

  sendChat: async (text) => {
    const chat = get().chat
    const message = text.trim()
    if (!chat || !message) return
    const key = adviceKey(chat.projectId, chat.photoId)
    const before = get().conversations[key] ?? EMPTY
    if (before.answer && before.answer.status !== 'failed') return
    const messages: ChatMessage[] = [...before.messages, { role: 'user', text: message }]
    set((s) => ({ conversations: { ...s.conversations, [key]: { messages, answer: { status: 'thinking' } } } }))
    try {
      await api().advisorChat(chat.projectId, chat.photoId, messages)
    } catch (error) {
      const e = toCullError(error)
      set((s) => ({ conversations: { ...s.conversations, [key]: { messages, answer: { status: 'failed', code: e.code, message: e.message } } } }))
    }
  },

  retryChat: async () => {
    const chat = get().chat
    if (!chat) return
    const key = adviceKey(chat.projectId, chat.photoId)
    const c = get().conversations[key]
    const last = c?.messages.at(-1)
    if (!c || last?.role !== 'user') return
    set((s) => ({ conversations: { ...s.conversations, [key]: { messages: c.messages.slice(0, -1), answer: null } } }))
    await get().sendChat(last.text)
  },

  cancelChat: () => {
    void api()
      .advisorChatCancel()
      .catch(() => undefined)
    const chat = get().chat
    if (!chat) return
    const key = adviceKey(chat.projectId, chat.photoId)
    set((s) => {
      const c = s.conversations[key]
      if (!c?.answer) return s
      // What was written stays, as the advisor's (shorter) answer.
      const written = c.answer.status === 'writing' ? c.answer.text.trim() : ''
      const messages: ChatMessage[] = written ? [...c.messages, { role: 'assistant', text: `${written}…` }] : c.messages.slice(0, -1)
      return { conversations: { ...s.conversations, [key]: { messages, answer: null } } }
    })
  },

  onChat: ({ projectId, photoId, state }) => {
    const key = adviceKey(projectId, photoId)
    set((s) => {
      const c = s.conversations[key]
      if (!c?.answer) return s
      if (state.status === 'done') {
        return { conversations: { ...s.conversations, [key]: { messages: [...c.messages, { role: 'assistant', text: state.text }], answer: null } } }
      }
      return { conversations: { ...s.conversations, [key]: { ...c, answer: state } } }
    })
  },

  load: async () => {
    try {
      set({ status: await api().advisorStatus() })
    } catch {
      /* an engine without the advisor: its settings stay hidden */
    }
  },

  onPack: (pack) => {
    const before = get().status
    if (!before) return
    set({ status: { ...before, pack } })
    // Prepared: the speed measured on this computer replaces the estimate.
    if (pack.state.status === 'ready' && before.pack.state.status !== 'ready') {
      void get().load()
      if (before.pack.state.status === 'downloading' || before.pack.state.status === 'preparing') notify({ title: t('advisor.settings.readyToast'), tone: 'success' })
    }
  },

  onAdvice: ({ projectId, photoId, state }) => {
    const key = adviceKey(projectId, photoId)
    eventAt.set(key, performance.now())
    set((s) => ({ advice: { ...s.advice, [key]: state } }))
  },

  request: async (projectId, photoId, upcoming) => {
    const key = adviceKey(projectId, photoId)
    const asked = performance.now()
    try {
      const state = await api().advise(projectId, photoId, upcoming)
      if ((eventAt.get(key) ?? 0) > asked) return
      set((s) => ({ advice: { ...s.advice, [key]: state } }))
    } catch (error) {
      const e = toCullError(error)
      set((s) => ({ advice: { ...s.advice, [key]: { status: 'failed', code: e.code, message: e.message } } }))
    }
  },

  stop: () => {
    void api()
      .stopAdvice()
      .catch(() => undefined)
  },

  download: async () => {
    try {
      await api().downloadModelPack('advisor')
    } catch (error) {
      const e = toCullError(error)
      if (e.code === 'plusRequired') {
        usePlusStore.getState().openDialog('advisor')
        return
      }
      const status = get().status
      if (status) {
        const pack = status.pack
        const received = pack.state.status === 'failed' || pack.state.status === 'downloading' ? pack.state.receivedBytes : 0
        set({ status: { ...status, pack: { ...pack, state: { status: 'failed', code: e.code, message: e.message, receivedBytes: received, totalBytes: pack.sizeBytes } } } })
      }
    }
  },

  pause: async () => {
    try {
      const pack = await api().cancelModelPack('advisor')
      const status = get().status
      if (status) set({ status: { ...status, pack } })
    } catch (error) {
      notify({ title: t('errors.generic'), description: toCullError(error).message, tone: 'danger' })
    }
  },

  remove: async () => {
    try {
      const pack = await api().removeModelPack('advisor')
      const status = get().status
      if (status) set({ status: { ...status, pack }, advice: {}, conversations: {}, chat: null })
    } catch (error) {
      notify({ title: t('errors.generic'), description: toCullError(error).message, tone: 'danger' })
    }
  },
}))
