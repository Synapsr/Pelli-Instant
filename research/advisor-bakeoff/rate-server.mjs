#!/usr/bin/env node
// Blind rating page of the advisor bake-off, in French, for the owner.
//
//   node rate-server.mjs            -> http://localhost:4400
//
// Shows one photo at a time with the engine's verdict and the three models'
// answers as A / B / C, in an order shuffled per photo. The key (which letter
// is which model) is written once to $BAKEOFF_DATA/rating/key.json and never
// sent to the page. Ratings are saved on every change to
// $BAKEOFF_DATA/rating/ratings.json, so the work resumes where it stopped.
// Listens on 127.0.0.1 only. `node results.mjs` unblinds and sums up.
import { createServer } from 'node:http'
import { existsSync, mkdirSync, readFileSync, writeFileSync, renameSync } from 'node:fs'
import { join, basename } from 'node:path'
import { homedir } from 'node:os'
import { randomInt } from 'node:crypto'

const data = process.env.BAKEOFF_DATA || join(homedir(), 'advisor-bakeoff-data')
const PORT = Number(process.env.PORT || 4400)
const MODELS = ['qwen', 'gemma', 'ministral']
const LETTERS = ['A', 'B', 'C']
const ratingDir = join(data, 'rating')
mkdirSync(ratingDir, { recursive: true })
const keyPath = join(ratingDir, 'key.json')
const ratingsPath = join(ratingDir, 'ratings.json')

const facts = JSON.parse(readFileSync(join(data, 'analysis/facts.json'), 'utf8'))
const runs = Object.fromEntries(
  MODELS.map((m) => {
    const r = JSON.parse(readFileSync(join(data, 'outputs', m, 'run.json'), 'utf8'))
    return [m, new Map(r.main.map((x) => [x.file, x]))]
  }),
)
const files = Object.keys(facts)
  .filter((f) => MODELS.every((m) => runs[m].has(f)))
  .sort()

// Shuffle once per photo, then keep it (a reload must not reshuffle).
let key = existsSync(keyPath) ? JSON.parse(readFileSync(keyPath, 'utf8')) : {}
let changed = false
for (const f of files) {
  if (key[f]) continue
  const order = [...MODELS]
  for (let i = order.length - 1; i > 0; i--) {
    const j = randomInt(i + 1)
    ;[order[i], order[j]] = [order[j], order[i]]
  }
  key[f] = Object.fromEntries(LETTERS.map((l, i) => [l, order[i]]))
  changed = true
}
if (changed) writeFileSync(keyPath, JSON.stringify(key, null, 2))

// Photo order: shuffled once too (not alphabetical, so flawed copies do not
// come in a row), stored with the key.
const orderPath = join(ratingDir, 'order.json')
let order = existsSync(orderPath) ? JSON.parse(readFileSync(orderPath, 'utf8')) : null
if (!order || order.length !== files.length || !files.every((f) => order.includes(f))) {
  order = [...files]
  for (let i = order.length - 1; i > 0; i--) {
    const j = randomInt(i + 1)
    ;[order[i], order[j]] = [order[j], order[i]]
  }
  writeFileSync(orderPath, JSON.stringify(order, null, 2))
}

const credits = new Map()
const manifest = join(data, 'photos/MANIFEST.tsv')
if (existsSync(manifest))
  for (const line of readFileSync(manifest, 'utf8').split('\n').slice(1)) {
    const [file, license, author, source, note] = line.split('\t')
    if (file) credits.set(file, { license, author, source, note })
  }

const VERDICT_FR = { keep: 'Sélectionnée', maybe: 'À revoir', reject: 'Rejetée' }
const REASON_FR = {
  blurry: 'image floue',
  motionBlur: 'flou de bougé',
  subjectOutOfFocus: 'visage principal pas net',
  eyesClosed: 'yeux fermés',
  underexposed: 'trop sombre',
  overexposed: 'trop claire',
  duplicate: 'une meilleure photo du même moment existe',
  exactDuplicate: 'copie quasi identique',
  lowAesthetic: 'score esthétique faible',
}

function state() {
  const ratings = existsSync(ratingsPath) ? JSON.parse(readFileSync(ratingsPath, 'utf8')) : {}
  return {
    photos: order.map((f) => ({
      file: f,
      verdict: facts[f].verdict,
      verdictLabel: VERDICT_FR[facts[f].verdict],
      reasons: facts[f].reasons.map((r) => REASON_FR[r] || r),
      facts: facts[f].facts,
      credit: credits.get(f) || null,
      // Only the answer goes to the page: no model name, no timing.
      answers: Object.fromEntries(
        LETTERS.map((l) => {
          const x = runs[key[f][l]].get(f)
          return [l, x.answer ? { ok: true, ...x.answer } : { ok: false, raw: String(x.raw || '').slice(0, 1500) }]
        }),
      ),
    })),
    ratings,
  }
}

function saveRating(body) {
  const ratings = existsSync(ratingsPath) ? JSON.parse(readFileSync(ratingsPath, 'utf8')) : {}
  const { file, best, errors, clumsy, note } = body
  if (!files.includes(file)) throw new Error('unknown photo')
  ratings[file] = {
    best: LETTERS.includes(best) ? best : null,
    errors: (errors || []).filter((l) => LETTERS.includes(l)),
    clumsy: (clumsy || []).filter((l) => LETTERS.includes(l)),
    note: String(note || '').slice(0, 4000),
    ratedAt: new Date().toISOString(),
  }
  const tmp = ratingsPath + '.tmp'
  writeFileSync(tmp, JSON.stringify(ratings, null, 2))
  renameSync(tmp, ratingsPath)
  return ratings[file]
}

const html = readFileSync(new URL('./rate-page.html', import.meta.url), 'utf8')

createServer((req, res) => {
  const url = new URL(req.url, `http://localhost:${PORT}`)
  try {
    if (req.method === 'GET' && url.pathname === '/') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' })
      return res.end(html)
    }
    if (req.method === 'GET' && url.pathname === '/api/state') {
      res.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store' })
      return res.end(JSON.stringify(state()))
    }
    if (req.method === 'GET' && url.pathname.startsWith('/photo/')) {
      const f = basename(decodeURIComponent(url.pathname.slice(7)))
      if (!files.includes(f)) throw Object.assign(new Error('not found'), { status: 404 })
      res.writeHead(200, { 'content-type': 'image/jpeg', 'cache-control': 'max-age=3600' })
      return res.end(readFileSync(join(data, 'photos', f)))
    }
    if (req.method === 'POST' && url.pathname === '/api/rate') {
      let body = ''
      req.on('data', (c) => (body += c))
      req.on('end', () => {
        try {
          const saved = saveRating(JSON.parse(body))
          res.writeHead(200, { 'content-type': 'application/json' })
          res.end(JSON.stringify(saved))
        } catch (e) {
          res.writeHead(400, { 'content-type': 'application/json' })
          res.end(JSON.stringify({ error: String(e.message || e) }))
        }
      })
      return
    }
    throw Object.assign(new Error('not found'), { status: 404 })
  } catch (e) {
    res.writeHead(e.status || 500, { 'content-type': 'text/plain' })
    res.end(String(e.message || e))
  }
}).listen(PORT, '127.0.0.1', () => {
  console.log(`Notation à l'aveugle : http://localhost:${PORT}  (${files.length} photos, notes dans ${ratingsPath})`)
})
