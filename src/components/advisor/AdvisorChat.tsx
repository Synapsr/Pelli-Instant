import { AnimatePresence, motion, useReducedMotion } from 'framer-motion'
import { ArrowUp, CircleAlert, CircleCheck, Lightbulb, RotateCcw, ShieldCheck, Square, X } from 'lucide-react'
import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react'
import { DecisionDot } from '@/components/ui/Decision'
import type { Advice, ChatMessage, ChatState, PhotoView } from '@/lib/contract'
import { cn } from '@/lib/cn'
import { useT, type TKey } from '@/lib/i18n'
import { adviceKey, useAdvisorStore, type Conversation } from '@/store/advisor-store'

const EMPTY: Conversation = { messages: [], answer: null }
const SPRING = { type: 'spring', duration: 0.5, bounce: 0.12 } as const
const ENTER = { initial: { opacity: 0, y: 6, filter: 'blur(3px)' }, animate: { opacity: 1, y: 0, filter: 'blur(0px)' } }

/** What the chips under the conversation ask; `disagree` is completed by the photographer. */
const SUGGESTIONS: { id: string; key: TKey; complete?: boolean }[] = [
  { id: 'why', key: 'advisor.chat.suggestions.why' },
  { id: 'improve', key: 'advisor.chat.suggestions.improve' },
  { id: 'crop', key: 'advisor.chat.suggestions.crop' },
  { id: 'next', key: 'advisor.chat.suggestions.next' },
  { id: 'disagree', key: 'advisor.chat.suggestions.disagree', complete: true },
]

export const chatLayoutId = (photoId: string) => `advisor-card-${photoId}`

function Avatar() {
  return (
    <span className="mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-full bg-gradient-to-b from-[#5840f0]/40 to-[#5840f0]/15 text-[#d0c9ff] ring-1 ring-[#a599f5]/25" aria-hidden>
      <Lightbulb className="size-3.5" strokeWidth={2} />
    </span>
  )
}

/** The advisor's first message: its comment, as the inspector shows it. */
function FirstAdvice({ advice }: { advice: Advice }) {
  const t = useT()
  const block = (title: string, items: string[], Icon: typeof CircleCheck, tone: string) =>
    items.length > 0 && (
      <div>
        <p className="mb-1 text-[11px] font-medium text-default-400">{title}</p>
        <ul className="space-y-1.5">
          {items.map((item) => (
            <li key={item} className="flex gap-2">
              <Icon className={cn('mt-[3px] size-3.5 shrink-0', tone)} aria-hidden />
              <span className="text-pretty">{item}</span>
            </li>
          ))}
        </ul>
      </div>
    )
  return (
    <div className="space-y-3">
      {advice.strengths.length + advice.issues.length === 0 && <p>{t('advisor.nothing')}</p>}
      {block(t('advisor.strengths'), advice.strengths, CircleCheck, 'text-success')}
      {block(t('advisor.issues'), advice.issues, CircleAlert, 'text-warning')}
    </div>
  )
}

function AdvisorMessage({ children }: { children: React.ReactNode }) {
  return (
    <motion.div {...ENTER} transition={{ duration: 0.3, ease: 'easeOut' }} className="flex gap-2.5">
      <Avatar />
      <div className="selectable min-w-0 flex-1 text-[13.5px] leading-relaxed text-foreground">{children}</div>
    </motion.div>
  )
}

function UserMessage({ text }: { text: string }) {
  return (
    <motion.div {...ENTER} transition={{ duration: 0.25, ease: 'easeOut' }} className="flex justify-end">
      <p className="selectable max-w-[85%] whitespace-pre-wrap rounded-2xl rounded-br-md bg-[#5840f0] px-3.5 py-2 text-[13.5px] leading-snug text-white shadow-[inset_0_1px_0_rgba(255,255,255,0.12)]">
        {text}
      </p>
    </motion.div>
  )
}

/** The answer under way: dots while it reads, then the text as it is written. */
function Answer({ state, onRetry }: { state: ChatState; onRetry: () => void }) {
  const t = useT()
  const reduce = useReducedMotion()
  if (state.status === 'failed') {
    return (
      <AdvisorMessage>
        <p className="text-default-500">{state.code === 'noAdvice' ? t('advisor.notAnalyzed') : t('advisor.chat.failed')}</p>
        <button
          type="button"
          onClick={onRetry}
          className="focus-ring mt-2 inline-flex h-7 items-center gap-1.5 rounded-full bg-white/[0.06] px-3 text-[12px] font-medium text-foreground transition-[background-color,scale] duration-150 hover:bg-white/[0.1] active:scale-[0.96]"
        >
          <RotateCcw className="size-3" />
          {t('advisor.retry')}
        </button>
      </AdvisorMessage>
    )
  }
  if (state.status === 'writing' && state.text) {
    return (
      <AdvisorMessage>
        <span className="whitespace-pre-wrap">{state.text}</span>
        <span className={cn('ml-0.5 inline-block h-[1.05em] w-[2px] translate-y-[3px] rounded-full bg-[#a599f5]', !reduce && 'animate-pulse')} aria-hidden />
      </AdvisorMessage>
    )
  }
  return (
    <AdvisorMessage>
      <span className="sr-only">{t('advisor.chat.thinking')}</span>
      <span className="inline-flex h-5 items-center gap-1" aria-hidden>
        {[0, 1, 2].map((i) => (
          <motion.span
            key={i}
            className="size-1.5 rounded-full bg-[#a599f5]"
            animate={reduce ? undefined : { opacity: [0.25, 1, 0.25], y: [0, -2, 0] }}
            transition={{ duration: 1, repeat: Infinity, delay: i * 0.15, ease: 'easeInOut' }}
          />
        ))}
      </span>
    </AdvisorMessage>
  )
}

/**
 * The conversation with the advisor about the photo on screen: the photo,
 * its comment as the first message, then the exchanges (the answer written
 * as it comes). Opens from the comment's card, which grows into it. Esc
 * closes it; the answer under way stops.
 */
export function AdvisorChat({ photo, previewUrl }: { photo: PhotoView; previewUrl: string | null }) {
  const t = useT()
  const reduce = useReducedMotion()
  const chat = useAdvisorStore((s) => s.chat)
  const key = chat ? adviceKey(chat.projectId, chat.photoId) : ''
  const conversation = useAdvisorStore((s) => s.conversations[key]) ?? EMPTY
  const adviceState = useAdvisorStore((s) => s.advice[key])
  const { closeChat, sendChat, retryChat, cancelChat } = useAdvisorStore.getState()
  const [draft, setDraft] = useState('')
  const input = useRef<HTMLTextAreaElement>(null)
  const scroller = useRef<HTMLDivElement>(null)
  const busy = conversation.answer !== null && conversation.answer.status !== 'failed'
  const advice = adviceState?.status === 'done' ? adviceState.advice : null

  // Esc closes, from anywhere (the workspace's keys rest while a dialog is open).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        closeChat()
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [closeChat])

  useEffect(() => {
    const timer = window.setTimeout(() => input.current?.focus(), reduce ? 0 : 260)
    return () => window.clearTimeout(timer)
  }, [reduce])

  // The latest words stay in view.
  const lastText = conversation.answer?.status === 'writing' ? conversation.answer.text.length : 0
  useLayoutEffect(() => {
    const el = scroller.current
    if (el) el.scrollTo({ top: el.scrollHeight, behavior: reduce ? 'auto' : 'smooth' })
  }, [conversation.messages.length, conversation.answer?.status, lastText, reduce])

  // The field grows with the message, up to five lines.
  useLayoutEffect(() => {
    const el = input.current
    if (!el) return
    el.style.height = 'auto'
    el.style.height = `${Math.min(el.scrollHeight, 120)}px`
  }, [draft])

  const send = (text: string) => {
    if (busy || !text.trim()) return
    void sendChat(text)
    setDraft('')
  }
  const onKeyDown = (e: ReactKeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault()
      send(draft)
    }
  }
  const suggest = (s: (typeof SUGGESTIONS)[number]) => {
    const text = t(s.key)
    if (s.complete) {
      setDraft(`${text} `)
      input.current?.focus()
    } else send(text)
  }

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center p-6">
      <motion.div
        className="absolute inset-0 bg-black/55 backdrop-blur-md"
        initial={{ opacity: 0 }}
        animate={{ opacity: 1 }}
        exit={{ opacity: 0 }}
        transition={{ duration: 0.25 }}
        onClick={closeChat}
        aria-hidden
      />
      <motion.div
        layoutId={reduce ? undefined : chatLayoutId(photo.id)}
        role="dialog"
        aria-modal="true"
        aria-label={t('advisor.name')}
        data-slot="base"
        transition={SPRING}
        initial={reduce ? { opacity: 0 } : undefined}
        animate={reduce ? { opacity: 1 } : undefined}
        exit={reduce ? { opacity: 0 } : undefined}
        style={{ borderRadius: 28 }}
        className="glass-strong relative grid h-[min(720px,calc(100vh-48px))] w-[min(1120px,calc(100vw-48px))] grid-cols-[minmax(0,1fr)_420px] overflow-hidden"
      >
        <motion.div
          initial={{ opacity: 0 }}
          animate={{ opacity: 1, transition: { delay: reduce ? 0 : 0.18, duration: 0.3 } }}
          exit={{ opacity: 0, transition: { duration: 0.1 } }}
          className="relative min-w-0 bg-[var(--loupe-bg)]"
        >
          {(previewUrl ?? photo.thumbUrl) && (
            <img src={previewUrl ?? photo.thumbUrl ?? undefined} alt={photo.fileName} className="absolute inset-0 h-full w-full object-contain p-5" draggable={false} />
          )}
          <span className="absolute bottom-4 left-4 inline-flex h-7 max-w-[70%] items-center gap-2 rounded-full bg-black/55 px-3 text-[12px] font-medium text-white/90 backdrop-blur-md">
            <DecisionDot decision={photo.decision} user={photo.mark.flag !== 'none'} pending={photo.status !== 'analyzed'} size={7} />
            <span className="truncate">{photo.fileName}</span>
          </span>
        </motion.div>

        <motion.div
          initial={{ opacity: 0, x: 12 }}
          animate={{ opacity: 1, x: 0, transition: { delay: reduce ? 0 : 0.22, duration: 0.35, ease: 'easeOut' } }}
          exit={{ opacity: 0, transition: { duration: 0.1 } }}
          className="flex min-h-0 flex-col border-l border-white/[0.06]"
        >
          <header className="flex items-center gap-3 border-b border-white/[0.06] px-5 py-4">
            <span className="flex size-9 items-center justify-center rounded-xl border border-[#a599f5]/20 bg-gradient-to-b from-[#5840f0]/30 to-[#5840f0]/10 text-[#d0c9ff]" aria-hidden>
              <Lightbulb className="size-[17px]" strokeWidth={1.8} />
            </span>
            <div className="min-w-0 flex-1">
              <h2 className="text-[15px] font-semibold tracking-[-0.01em] text-foreground">{t('advisor.name')}</h2>
              <p className="flex items-center gap-1 text-[11.5px] text-default-500">
                <ShieldCheck className="size-3 shrink-0 text-success" aria-hidden />
                {t('advisor.chat.local')}
              </p>
            </div>
            <button
              type="button"
              onClick={closeChat}
              aria-label={`${t('advisor.chat.close')} (Esc)`}
              className="focus-ring relative flex size-8 items-center justify-center rounded-full text-default-500 transition-colors duration-150 after:absolute after:-inset-1 hover:bg-white/[0.08] hover:text-foreground"
            >
              <X className="size-4" />
            </button>
          </header>

          <div ref={scroller} className="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-5" aria-live="polite">
            {advice && (
              <AdvisorMessage>
                <FirstAdvice advice={advice} />
              </AdvisorMessage>
            )}
            {conversation.messages.map((m: ChatMessage, i) =>
              m.role === 'user' ? (
                <UserMessage key={i} text={m.text} />
              ) : (
                <AdvisorMessage key={i}>
                  <p className="whitespace-pre-wrap text-pretty">{m.text}</p>
                </AdvisorMessage>
              ),
            )}
            {conversation.answer && <Answer state={conversation.answer} onRetry={() => void retryChat()} />}
          </div>

          <div className="border-t border-white/[0.06] px-4 pb-4 pt-3">
            <AnimatePresence initial={false}>
              {!busy && (
                <motion.div
                  key="chips"
                  initial={{ opacity: 0, height: 0 }}
                  animate={{ opacity: 1, height: 'auto' }}
                  exit={{ opacity: 0, height: 0 }}
                  transition={{ type: 'spring', duration: 0.3, bounce: 0 }}
                  className="overflow-hidden"
                >
                  <div className="flex flex-wrap gap-1.5 pb-3">
                    {SUGGESTIONS.map((s) => (
                      <button
                        key={s.id}
                        type="button"
                        onClick={() => suggest(s)}
                        className="focus-ring h-7 rounded-full border border-white/[0.08] bg-white/[0.04] px-3 text-[12px] text-default-600 transition-[background-color,border-color,color,scale] duration-150 hover:border-[#a599f5]/30 hover:bg-[#5840f0]/15 hover:text-foreground active:scale-[0.96]"
                      >
                        {t(s.key)}
                      </button>
                    ))}
                  </div>
                </motion.div>
              )}
            </AnimatePresence>
            <div className="flex items-end gap-2 rounded-2xl border border-white/[0.09] bg-white/[0.04] p-1.5 pl-3.5 transition-[border-color] duration-150 focus-within:border-[#a599f5]/40">
              <textarea
                ref={input}
                rows={1}
                value={draft}
                onChange={(e) => setDraft(e.target.value)}
                onKeyDown={onKeyDown}
                placeholder={t('advisor.chat.placeholder')}
                aria-label={t('advisor.chat.placeholder')}
                className="max-h-[120px] min-h-[22px] flex-1 resize-none bg-transparent py-1.5 text-[13.5px] leading-snug text-foreground outline-none placeholder:text-default-400"
              />
              {busy ? (
                <button
                  type="button"
                  onClick={cancelChat}
                  aria-label={t('advisor.chat.stop')}
                  className="focus-ring flex size-8 shrink-0 items-center justify-center rounded-full bg-white/[0.1] text-foreground transition-[background-color,scale] duration-150 hover:bg-white/[0.16] active:scale-[0.94]"
                >
                  <Square className="size-3 fill-current" />
                </button>
              ) : (
                <button
                  type="button"
                  onClick={() => send(draft)}
                  disabled={!draft.trim()}
                  aria-label={t('advisor.chat.send')}
                  className="focus-ring btn-brand flex size-8 shrink-0 items-center justify-center rounded-full transition-[opacity,scale] duration-150 active:scale-[0.94] disabled:opacity-35"
                >
                  <ArrowUp className="size-4" strokeWidth={2.2} />
                </button>
              )}
            </div>
          </div>
        </motion.div>
      </motion.div>
    </div>
  )
}
