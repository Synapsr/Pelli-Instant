import { AnimatePresence, motion, useReducedMotion } from 'framer-motion'
import { ChevronDown, CircleAlert, CircleCheck, Lightbulb, Loader, MessageCircle, RotateCcw, ShieldCheck, Sparkles } from 'lucide-react'
import { useEffect, useRef, type ReactNode } from 'react'
import type { Advice, AdviceState, PhotoView } from '@/lib/contract'
import { cn } from '@/lib/cn'
import { formatPercent } from '@/lib/format'
import { useT } from '@/lib/i18n'
import { adviceKey, useAdvisorStore } from '@/store/advisor-store'
import { useAppStore } from '@/store/app-store'
import { usePlusStore } from '@/store/plus-store'
import { usePrefsStore } from '@/store/prefs-store'
import { useReviewStore } from '@/store/review-store'
import { chatLayoutId } from './AdvisorChat'
import { formatSeconds } from './AdvisorSettings'

/** Photos asked ahead of the one on screen, in the direction the photographer goes. */
const AHEAD = 2

/**
 * While `active`, asks the advisor for the photo on screen and the next ones
 * (the previous ones when going back), a moment after the photo changes so
 * that holding an arrow key does not ask for every photo passed. Stops it
 * when the section closes or the loupe goes.
 */
function useAdvisorRequests(active: boolean) {
  const projectId = useReviewStore((s) => s.projectId)
  const focusId = useReviewStore((s) => s.focusId)
  const index = useReviewStore((s) => (s.focusSlot ? s.visibleIds.indexOf(s.focusSlot) : s.focusId ? s.visibleIds.indexOf(s.focusId) : -1))
  const last = useRef<number | null>(null)
  const backwards = last.current !== null && index >= 0 && index < last.current
  const upcomingKey = useReviewStore((s) => {
    const step = backwards ? -1 : 1
    return Array.from({ length: AHEAD }, (_, i) => s.visibleIds[index + step * (i + 1)])
      .filter((id): id is string => Boolean(id))
      .join('\n')
  })
  useEffect(() => {
    last.current = index
  }, [index])
  useEffect(() => {
    if (!active || !projectId || !focusId) return
    const upcoming = upcomingKey ? upcomingKey.split('\n') : []
    const timer = window.setTimeout(() => void useAdvisorStore.getState().request(projectId, focusId, upcoming), 150)
    return () => window.clearTimeout(timer)
  }, [active, projectId, focusId, upcomingKey])
  useEffect(() => {
    if (!active) return
    return () => useAdvisorStore.getState().stop()
  }, [active])
}

function Lines({ icon: Icon, tone, title, items }: { icon: typeof CircleCheck; tone: string; title: string; items: string[] }) {
  if (items.length === 0) return null
  return (
    <div>
      <p className="mb-1.5 text-[11px] font-medium text-default-400">{title}</p>
      <ul className="space-y-2">
        {items.map((item) => (
          <li key={item} className="flex gap-2.5">
            <Icon className={cn('mt-[3px] size-3.5 shrink-0', tone)} aria-hidden />
            <span className="selectable text-pretty text-[13px] leading-snug text-foreground">{item}</span>
          </li>
        ))}
      </ul>
    </div>
  )
}

/** Where a comment stands while it is written: a line of text, a thin bar, two ghost lines. */
function Working({ state }: { state: AdviceState | undefined }) {
  const t = useT()
  const reduce = useReducedMotion()
  const label =
    state?.status === 'loading'
      ? t('advisor.states.loading')
      : state?.status === 'writing'
        ? t('advisor.states.writing')
        : state?.status === 'queued'
          ? t('advisor.states.queued')
          : t('advisor.states.reading')
  const progress = state?.status === 'writing' ? state.progress : state?.status === 'reading' ? 0.03 : 0
  return (
    <div role="status" aria-live="polite">
      <p className="flex items-center gap-2 text-[12px] text-default-500">
        <Loader className={cn('size-3.5', !reduce && 'animate-spin')} aria-hidden />
        {label}
      </p>
      <span className="mt-2.5 block h-1 overflow-hidden rounded-full bg-white/[0.06]" aria-hidden>
        <span
          className="block h-full origin-left rounded-full bg-gradient-to-r from-[#5840f0] to-[#a599f5] transition-transform duration-500 ease-out"
          style={{ transform: `scaleX(${Math.max(0.02, progress)})` }}
        />
      </span>
      <div className="mt-3 space-y-2" aria-hidden>
        <span className="block h-2.5 w-[85%] rounded-full bg-white/[0.05]" />
        <span className="block h-2.5 w-[62%] rounded-full bg-white/[0.05]" />
      </div>
    </div>
  )
}

function Body({ photo, state, onRetry }: { photo: PhotoView; state: AdviceState | undefined; onRetry: () => void }) {
  const t = useT()
  if (photo.status !== 'analyzed') return <p className="text-[12px] text-default-500">{t('advisor.notAnalyzed')}</p>
  // Installed, but Plus went away (licence released, plan changed): the engine says so.
  if (state?.status === 'failed' && state.code === 'plusRequired')
    return <Before action={{ label: t('advisor.promo.cta'), run: () => usePlusStore.getState().openDialog('advisor') }}>{t('advisor.promo.body')}</Before>
  if (state?.status === 'failed') {
    return (
      <div>
        <p className="text-pretty text-[12px] leading-snug text-default-500">{state.code === 'notAnalyzed' ? t('advisor.notAnalyzed') : t('advisor.failed')}</p>
        {state.code !== 'notAnalyzed' && (
          <button
            type="button"
            onClick={onRetry}
            className="focus-ring mt-2 inline-flex h-7 items-center gap-1.5 rounded-full bg-white/[0.06] px-3 text-[12px] font-medium text-foreground transition-[background-color,scale] duration-150 hover:bg-white/[0.1] active:scale-[0.96]"
          >
            <RotateCcw className="size-3" />
            {t('advisor.retry')}
          </button>
        )}
      </div>
    )
  }
  if (state?.status !== 'done') return <Working state={state} />
  return <AdviceCard photo={photo} advice={state.advice} seconds={state.seconds} />
}

/**
 * The comment, as a card that opens the conversation with the advisor (it
 * grows into it, and back when the conversation closes).
 */
function AdviceCard({ photo, advice, seconds }: { photo: PhotoView; advice: Advice; seconds: number | null }) {
  const t = useT()
  const projectId = useReviewStore((s) => s.projectId)
  const chatting = useAdvisorStore((s) => s.chat?.photoId === photo.id)
  const reduce = useReducedMotion()
  const empty = advice.strengths.length === 0 && advice.issues.length === 0
  const open = () => projectId && useAdvisorStore.getState().openChat(projectId, photo.id)
  const content = (
    <>
      {empty ? (
        <p className="text-[13px] text-default-500">{t('advisor.nothing')}</p>
      ) : (
        <>
          <Lines icon={CircleCheck} tone="text-success" title={t('advisor.strengths')} items={advice.strengths} />
          <Lines icon={CircleAlert} tone="text-warning" title={t('advisor.issues')} items={advice.issues} />
        </>
      )}
      <div className="flex items-center justify-between gap-2">
        <p className="flex min-w-0 items-center gap-1.5 text-[11px] text-default-400">
          <ShieldCheck className="size-3 shrink-0" aria-hidden />
          <span className="truncate">{seconds !== null ? t('advisor.localSeconds', { seconds: formatSeconds(seconds) }) : t('advisor.local')}</span>
        </p>
        <button
          type="button"
          onClick={open}
          title={t('advisor.chat.openHint')}
          className="focus-ring inline-flex h-7 shrink-0 items-center gap-1.5 rounded-full bg-[#5840f0]/15 px-3 text-[12px] font-medium text-[#5840f0] transition-[background-color,scale] duration-150 hover:bg-[#5840f0]/25 active:scale-[0.96] dark:bg-[#5840f0]/25 dark:text-[#c3b9fa]"
        >
          <MessageCircle className="size-3.5" />
          {t('advisor.chat.open')}
        </button>
      </div>
    </>
  )
  // While the conversation is open, the card stays as a placeholder: the
  // window took its place (shared layout).
  if (chatting) return <div className="space-y-3.5 rounded-[14px] border border-transparent p-3 opacity-0">{content}</div>
  return (
    <motion.div
      layoutId={reduce ? undefined : chatLayoutId(photo.id)}
      style={{ borderRadius: 14 }}
      initial={{ opacity: 0, y: 4 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ type: 'spring', duration: 0.5, bounce: 0.12 }}
      className="space-y-3.5 border border-white/[0.06] bg-white/[0.02] p-3"
    >
      {content}
    </motion.div>
  )
}

/** What the section shows before the advisor can comment: Plus, its install, its download. */
function Before({ children, action }: { children: ReactNode; action?: { label: string; run: () => void } }) {
  return (
    <div>
      <p className="text-pretty text-[12px] leading-snug text-default-500">{children}</p>
      {action && (
        <button
          type="button"
          onClick={action.run}
          className="focus-ring mt-2.5 inline-flex h-7 items-center gap-1.5 rounded-full bg-[#5840f0]/15 px-3 text-[12px] font-medium text-[#5840f0] transition-[background-color,scale] duration-150 hover:bg-[#5840f0]/25 active:scale-[0.96] dark:bg-[#5840f0]/25 dark:text-[#c3b9fa]"
        >
          {action.label}
        </button>
      )}
    </div>
  )
}

/**
 * The advisor's section of the inspector: its comment on the photo on
 * screen (two strengths, two issues at most), written on this computer. A
 * folds it away (the advisor then rests). Before it can comment, the same
 * place says what it needs: Plus, its install, the end of its download.
 */
export function AdvisorSection({ photo }: { photo: PhotoView }) {
  const t = useT()
  const status = useAdvisorStore((s) => s.status)
  const plus = usePlusStore((s) => s.status.active)
  const open = usePrefsStore((s) => s.advisorOpen)
  const enabled = usePrefsStore((s) => s.advisorEnabled)
  const toggle = usePrefsStore((s) => s.toggleAdvisor)
  const projectId = useReviewStore((s) => s.projectId)
  const state = useAdvisorStore((s) => (projectId ? s.advice[adviceKey(projectId, photo.id)] : undefined))
  const packState = status?.pack.state
  const ready = packState?.status === 'ready'
  // Plus is the engine's call (it answers `plusRequired`): an installed pack stays usable as long as Plus is.
  const active = Boolean(enabled && open && ready && photo.status === 'analyzed')
  useAdvisorRequests(active)
  // Turned off in Settings → AI advisor: no section at all.
  if (!status || !packState || (!enabled && ready)) return null

  const openSettings = () => useAppStore.getState().openDialog('settings', 'advisor')
  const retry = () => {
    if (projectId) void useAdvisorStore.getState().request(projectId, photo.id, [])
  }
  const content = (() => {
    if (!plus && !ready) return <Before action={{ label: t('advisor.promo.cta'), run: () => usePlusStore.getState().openDialog('advisor') }}>{t('advisor.promo.body')}</Before>
    if (packState.status === 'downloading' || packState.status === 'preparing') {
      const percent = packState.status === 'downloading' && packState.totalBytes ? packState.receivedBytes / packState.totalBytes : 1
      return <Before>{packState.status === 'preparing' ? t('advisor.settings.preparing') : t('advisor.installing', { percent: formatPercent(percent) })}</Before>
    }
    if (!ready) {
      if (status.fit.verdict === 'unsupported') return <Before action={{ label: t('advisor.why'), run: openSettings }}>{t('advisor.unsupported')}</Before>
      return <Before action={{ label: t('advisor.install.cta'), run: openSettings }}>{t('advisor.install.body')}</Before>
    }
    return <Body photo={photo} state={state} onRetry={retry} />
  })()

  return (
    <section className="border-b border-default-200/60 px-5 py-4 dark:border-white/[0.06]">
      <button
        type="button"
        onClick={toggle}
        aria-expanded={open}
        aria-keyshortcuts="A"
        className="focus-ring -mx-1 flex w-[calc(100%+8px)] items-center gap-2 rounded-md px-1 py-0.5 text-left"
      >
        <Lightbulb className="size-3.5 text-[#5840f0] dark:text-[#a599f5]" aria-hidden />
        <h3 className="text-[11px] font-semibold uppercase tracking-[0.08em] text-default-400">{t('advisor.section')}</h3>
        {!plus && <Sparkles className="size-3 text-[#a599f5]" aria-label={t('plus.badge')} />}
        <kbd className="ml-auto font-sans text-[10px] text-default-400">A</kbd>
        <ChevronDown className={cn('size-3.5 text-default-400 transition-transform duration-200', !open && '-rotate-90')} aria-hidden />
      </button>
      <AnimatePresence initial={false}>
        {open && (
          <motion.div
            key="body"
            initial={{ opacity: 0, height: 0 }}
            animate={{ opacity: 1, height: 'auto' }}
            exit={{ opacity: 0, height: 0 }}
            transition={{ type: 'spring', duration: 0.35, bounce: 0 }}
            className="overflow-hidden"
          >
            <div className="pt-3">{content}</div>
          </motion.div>
        )}
      </AnimatePresence>
    </section>
  )
}
