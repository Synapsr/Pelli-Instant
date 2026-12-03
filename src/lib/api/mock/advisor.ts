import type { Advice, AdviceState, AdvisorFit, AdvisorStatus, Assessment, ChatMessage, CullEvents, Language, ModelPack, ModelPackState } from '@/lib/contract'
import { hashString } from '@/lib/procedural/random'
import { CullError } from '../errors'

/** The advisor pack's size (Qwen3.5-4B and its vision encoder). */
export const ADVISOR_BYTES = 3_398_986_144
const STORAGE_ADVISOR = 'pelli-cull:mock-advisor'

export interface MockAdvisorDeps {
  params: URLSearchParams
  speed: number
  emit: <E extends keyof CullEvents>(event: E, payload: CullEvents[E]) => void
  read: (key: string) => string | null
  write: (key: string, value: string) => void
  plusActive: () => boolean
  language: () => Language
  /** the photo's verdict and reasons; null while it is not analysed */
  assessment: (projectId: string, photoId: string) => Assessment | null
}

/** What the mock advisor says, by language (English for the others) and verdict. */
const LINES: Record<'fr' | 'en', { strengths: string[]; issues: string[]; rejected: string[] }> = {
  fr: {
    strengths: [
      'Le regard de la mariée vers son père, au centre, porte toute l’émotion.',
      'La lumière douce de la fenêtre à gauche modèle les visages sans ombre dure.',
      'Le fond flou et sombre détache le couple au premier plan.',
      'Les mains jointes au premier plan racontent le moment.',
      'Le rire de l’enfant à droite est saisi au bon instant.',
    ],
    issues: [
      'Le bras de l’invité est coupé au bord droit.',
      'Le ciel est brûlé en haut à gauche, sans détail.',
      'L’horizon penche légèrement vers la droite.',
      'Un verre posé sur la table distrait au premier plan.',
    ],
    rejected: ['Le visage principal est flou, la mise au point est sur le fond.', 'Les yeux du marié sont fermés au moment du déclenchement.', 'L’image est trop sombre : les visages se perdent dans l’ombre.'],
  },
  en: {
    strengths: [
      'The bride’s look towards her father, in the centre, carries the emotion.',
      'The soft window light on the left shapes the faces without harsh shadows.',
      'The dark, blurred background sets the couple apart in the foreground.',
      'The joined hands in the foreground tell the moment.',
      'The child’s laugh on the right is caught at the right instant.',
    ],
    issues: ['The guest’s arm is cut at the right edge.', 'The sky is blown out at the top left, without detail.', 'The horizon tilts slightly to the right.', 'A glass on the table distracts in the foreground.'],
    rejected: ['The main face is blurred, the focus is on the background.', 'The groom’s eyes are closed at the moment of the shot.', 'The image is too dark: the faces are lost in the shadows.'],
  },
}

/** What the mock advisor answers in a conversation, by language (English for the others). */
const REPLIES: Record<'fr' | 'en', string[]> = {
  fr: [
    'Regardez le bras de l’invité au bord droit : il est coupé au coude, et l’œil sort du cadre par là. Un recadrage en 4:5 qui le retire entièrement garderait toute l’émotion du centre.',
    'Vous avez raison, si l’intention était de montrer tout le lieu, la petite taille du couple se défend. Je baisserais alors un peu les hautes lumières du ciel pour que l’œil revienne vers eux.',
    'Pour la prochaine fois, un pas sur la gauche aurait dégagé l’invité du bord et placé la fenêtre derrière la mariée, en contre-jour doux.',
  ],
  en: [
    'Look at the guest’s arm at the right edge: it is cut at the elbow, and the eye leaves the frame there. A 4:5 crop removing it entirely would keep all the emotion in the centre.',
    'You are right, if the intention was to show the whole place, the couple’s small size makes sense. I would then lower the sky’s highlights a little so the eye comes back to them.',
    'Next time, a step to the left would have cleared the guest from the edge and put the window behind the bride, as a soft backlight.',
  ],
}

function adviceFor(language: Language, photoId: string, a: Assessment): Advice {
  const lines = LINES[language === 'fr' ? 'fr' : 'en']
  const h = hashString(photoId)
  const pick = (list: string[], n: number) => Array.from({ length: n }, (_, i) => list[(h + i * 7) % list.length]).filter((v, i, all) => all.indexOf(v) === i)
  if (a.verdict === 'reject') return { strengths: pick(lines.strengths, h % 2), issues: pick(lines.rejected, 1 + (h % 2)) }
  if (a.verdict === 'maybe') return { strengths: pick(lines.strengths, 1), issues: pick(lines.issues, 1) }
  return { strengths: pick(lines.strengths, 2), issues: h % 3 === 0 ? pick(lines.issues, 1) : [] }
}

/**
 * The local advisor in the mock engine: its pack (`?mockAdvisor=ready|absent|downloading`),
 * this computer (`?mockFit=good|slow|nogpu|unsupported`) and comments that take a few
 * seconds, the photo on screen first, then the next ones.
 */
export function createMockAdvisor(d: MockAdvisorDeps) {
  const initial = (): ModelPackState => {
    const stored = d.params.get('mockAdvisor') ?? d.read(STORAGE_ADVISOR)
    if (stored === 'ready') return { status: 'ready' }
    if (stored === 'downloading' || stored?.startsWith('part:'))
      return { status: 'failed', code: 'cancelled', message: 'Paused', receivedBytes: Number(stored.slice(5)) || Math.round(ADVISOR_BYTES * 0.3), totalBytes: ADVISOR_BYTES }
    return { status: 'absent' }
  }
  let state = initial()
  let stopDownload: (() => void) | null = null
  let measured: number | null = state.status === 'ready' ? 6.4 : null
  const fitParam = d.params.get('mockFit')

  const fit = (): AdvisorFit => {
    if (fitParam === 'unsupported')
      return { verdict: 'unsupported', reasons: ['memoryTooLow'], memoryBytes: 4 * 1024 ** 3, device: 'Apple M1', estimatedSeconds: 15, measuredSeconds: null }
    if (fitParam === 'nogpu')
      return { verdict: 'slow', reasons: ['noGpu'], memoryBytes: 16 * 1024 ** 3, device: 'AMD Ryzen 5 5600H with Radeon Graphics', estimatedSeconds: 50, measuredSeconds: measured }
    if (fitParam === 'slow') return { verdict: 'slow', reasons: ['memoryLow'], memoryBytes: 8 * 1024 ** 3, device: 'Apple M1', estimatedSeconds: 15, measuredSeconds: measured }
    return { verdict: 'good', reasons: [], memoryBytes: 32 * 1024 ** 3, device: 'Apple M4', estimatedSeconds: 9, measuredSeconds: measured }
  }
  const pack = (): ModelPack => ({ id: 'advisor', sizeBytes: ADVISOR_BYTES, diskBytes: ADVISOR_BYTES, freeBytes: 182_000_000_000, state })
  const setState = (next: ModelPackState) => {
    state = next
    if (next.status === 'ready' || next.status === 'absent') d.write(STORAGE_ADVISOR, next.status)
    else if (next.status === 'failed') d.write(STORAGE_ADVISOR, `part:${next.receivedBytes}`)
    d.emit('model-pack', pack())
  }

  function download(): void {
    if (state.status === 'downloading' || state.status === 'preparing' || state.status === 'ready') return
    if (!d.plusActive()) throw new CullError('plusRequired', 'The advisor is part of Pelli Instant Plus')
    let stopped = false
    stopDownload = () => {
      stopped = true
    }
    let received = state.status === 'failed' ? state.receivedBytes : 0
    const tick = () => {
      if (stopped) return
      const rate = 60_000_000 * d.speed
      received = Math.min(ADVISOR_BYTES, received + rate / 4)
      if (received < ADVISOR_BYTES) {
        setState({ status: 'downloading', receivedBytes: Math.round(received), totalBytes: ADVISOR_BYTES, bytesPerSecond: rate })
        setTimeout(tick, 250)
        return
      }
      let progress = 0
      const prepare = () => {
        if (stopped) return
        progress = Math.min(1, progress + 0.1 * d.speed)
        if (progress < 1) {
          setState({ status: 'preparing', progress })
          setTimeout(prepare, 300)
        } else {
          measured = 6.4
          stopDownload = null
          setState({ status: 'ready' })
        }
      }
      prepare()
    }
    setState({ status: 'downloading', receivedBytes: received, totalBytes: ADVISOR_BYTES, bytesPerSecond: null })
    setTimeout(tick, 250)
  }

  // ---- comments: one at a time, kept by photo ----
  const kept = new Map<string, Advice>()
  let wanted: { projectId: string; photoId: string }[] = []
  let running: { projectId: string; photoId: string; cancel: () => void; state: AdviceState } | null = null
  let warm = false
  let stopChat: (() => void) | null = null
  const key = (p: string, id: string) => `${p}/${id}`

  const emitState = (projectId: string, photoId: string, s: AdviceState) => {
    if (running && running.projectId === projectId && running.photoId === photoId) running.state = s
    d.emit('advice', { projectId, photoId, state: s })
  }

  function next(): void {
    if (running) return
    const job = wanted.shift()
    if (!job) return
    const a = d.assessment(job.projectId, job.photoId)
    if (!a) {
      emitState(job.projectId, job.photoId, { status: 'failed', code: 'notAnalyzed', message: 'not analysed yet' })
      return next()
    }
    const timers: ReturnType<typeof setTimeout>[] = []
    const at = (ms: number, f: () => void) => timers.push(setTimeout(f, ms / d.speed))
    running = { ...job, cancel: () => timers.forEach(clearTimeout), state: { status: 'reading' } }
    const started = performance.now()
    let t = 0
    if (!warm) {
      emitState(job.projectId, job.photoId, { status: 'loading' })
      t += 1400
      warm = true
    }
    at(t, () => emitState(job.projectId, job.photoId, { status: 'reading' }))
    t += 1800
    for (let i = 1; i <= 8; i++) at(t + i * 300, () => emitState(job.projectId, job.photoId, { status: 'writing', progress: Math.min(0.95, i / 8) }))
    t += 9 * 300
    at(t, () => {
      const advice = adviceFor(d.language(), job.photoId, a)
      kept.set(key(job.projectId, job.photoId), advice)
      emitState(job.projectId, job.photoId, { status: 'done', advice, seconds: (performance.now() - started) / 1000 })
      running = null
      next()
    })
  }

  return {
    status: (): AdvisorStatus => ({ pack: pack(), fit: fit(), language: d.language() }),
    pack,
    download,
    cancel: (): ModelPack => {
      if (state.status === 'downloading' || state.status === 'preparing') {
        stopDownload?.()
        stopDownload = null
        setState({ status: 'failed', code: 'cancelled', message: 'Paused', receivedBytes: state.status === 'downloading' ? state.receivedBytes : ADVISOR_BYTES, totalBytes: ADVISOR_BYTES })
      }
      return pack()
    },
    remove: (): ModelPack => {
      stopDownload?.()
      stopDownload = null
      running?.cancel()
      running = null
      wanted = []
      kept.clear()
      measured = null
      setState({ status: 'absent' })
      return pack()
    },
    advise: (projectId: string, photoId: string, upcoming: string[]): AdviceState => {
      if (!d.plusActive()) throw new CullError('plusRequired', 'The advisor is part of Pelli Instant Plus')
      if (state.status !== 'ready') throw new CullError('advisorUnavailable', 'The advisor pack is not installed')
      const ids = [photoId, ...upcoming].filter((id, i) => i === 0 || !kept.has(key(projectId, id))).slice(0, 3)
      const done = kept.get(key(projectId, photoId))
      const jobs = (done ? ids.slice(1) : ids).map((id) => ({ projectId, photoId: id }))
      const keep = running && jobs.some((j) => j.projectId === running?.projectId && j.photoId === running.photoId)
      if (running && !keep) {
        running.cancel()
        running = null
      }
      wanted = jobs.filter((j) => !(running && j.projectId === running.projectId && j.photoId === running.photoId))
      const current: AdviceState = done
        ? { status: 'done', advice: done, seconds: null }
        : running && running.photoId === photoId && running.projectId === projectId
          ? running.state
          : { status: 'queued' }
      next()
      return current
    },
    stop: () => {
      wanted = []
      running?.cancel()
      running = null
    },
    chat: (projectId: string, photoId: string, messages: ChatMessage[]): void => {
      if (!d.plusActive()) throw new CullError('plusRequired', 'The advisor is part of Pelli Instant Plus')
      if (state.status !== 'ready') throw new CullError('advisorUnavailable', 'The advisor pack is not installed')
      stopChat?.()
      const replies = REPLIES[d.language() === 'fr' ? 'fr' : 'en']
      const words = replies[(messages.filter((m) => m.role === 'user').length - 1) % replies.length].split(' ')
      const timers: ReturnType<typeof setTimeout>[] = []
      stopChat = () => timers.forEach(clearTimeout)
      const started = performance.now()
      const emit = (s: import('@/lib/contract').ChatState) => d.emit('advisor-chat', { projectId, photoId, state: s })
      emit({ status: 'thinking' })
      const first = 900 / d.speed
      words.forEach((_, i) => timers.push(setTimeout(() => emit({ status: 'writing', text: words.slice(0, i + 1).join(' ') }), first + (i * 55) / d.speed)))
      timers.push(
        setTimeout(() => {
          stopChat = null
          emit({ status: 'done', text: words.join(' '), seconds: (performance.now() - started) / 1000 })
        }, first + (words.length * 55) / d.speed + 50),
      )
    },
    chatCancel: () => {
      stopChat?.()
      stopChat = null
    },
  }
}
