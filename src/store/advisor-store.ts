import { create } from 'zustand'
import { api, toCullError } from '@/lib/api'
import type { AdviceState, AdvisorStatus, ModelPack } from '@/lib/contract'
import { t } from '@/lib/i18n'
import { notify } from '@/lib/notify'
import { usePlusStore } from './plus-store'

/**
 * The local advisor, part of Plus: its pack and this computer (settings),
 * and the comments of the photos (loupe). The engine comments the photo on
 * screen and the next ones; each comment arrives as `advice` events and is
 * kept here by photo.
 */
interface AdvisorState {
  status: AdvisorStatus | null
  /** `projectId/photoId` → where its comment stands */
  advice: Record<string, AdviceState>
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

export const useAdvisorStore = create<AdvisorState>((set, get) => ({
  status: null,
  advice: {},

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
      if (status) set({ status: { ...status, pack }, advice: {} })
    } catch (error) {
      notify({ title: t('errors.generic'), description: toCullError(error).message, tone: 'danger' })
    }
  },
}))
