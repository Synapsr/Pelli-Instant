#!/usr/bin/env node
// Runs one model of the bake-off through llama-server (llama.cpp, Metal) and
// measures it. Nothing leaves the computer: the server listens on 127.0.0.1.
//
//   node bench.mjs <qwen|gemma|ministral> [--phases cold,warm,main,size,cache]
//
// Phases (all by default, in this order):
//   cold   start on APFS clones of the model files (`cp -c`: same blocks on
//          disk, but a new file the page cache has never seen, so a true cold
//          read), time until /health answers, then one first request; stop.
//   warm   files read once into the page cache, start again: time until ready,
//          then one warm-up request (not counted). The server stays up.
//   main   the 37 photos (<= 1600 px long side), prompt cache on.
//   size   8 photos at ~0.5 MP (compare with the same 8 in `main`).
//   cache  the same 8 photos at 1600 px with cache_prompt on, then off.
// The llama-server process' memory is sampled during the whole run (`ps` RSS
// every 250 ms, `footprint` every ~1.5 s: physical footprint and the
// IOAccelerator / Metal share).
//
// Output: $BAKEOFF_DATA/outputs/<model>/run.json (+ server-*.log).
import { spawn, spawnSync, execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync, createWriteStream, rmSync } from 'node:fs'
import { join, basename } from 'node:path'
import { homedir, loadavg } from 'node:os'
import { SCHEMA, SAMPLING, messages } from './prompt.mjs'

const data = process.env.BAKEOFF_DATA || join(homedir(), 'advisor-bakeoff-data')
const MODELS_DIR = join(data, 'models')
export const MODELS = {
  qwen: {
    label: 'Qwen3.5-4B (Q4_K_M + mmproj Q8_0)',
    model: 'Qwen3.5-4B-Q4_K_M.gguf',
    mmproj: 'mmproj-Qwen3.5-4B-Q8_0.gguf',
    // Thinking off (chat template enable_thinking=false), also sent per request.
    args: ['--chat-template-kwargs', '{"enable_thinking":false}', '--reasoning-budget', '0'],
  },
  gemma: {
    label: 'Gemma 4 E4B it (Q4_0 + mmproj Q8_0)',
    model: 'gemma-4-E4B-it-Q4_0.gguf',
    mmproj: 'mmproj-gemma-4-E4B-it-Q8_0.gguf',
    args: [],
  },
  ministral: {
    label: 'Ministral 3 3B Instruct 2512 (Q4_K_M + mmproj BF16)',
    model: 'Ministral-3-3B-Instruct-2512-Q4_K_M.gguf',
    mmproj: 'Ministral-3-3B-Instruct-2512-BF16-mmproj.gguf',
    args: [],
  },
}
export const SUBSET = [
  'family-kiss.jpg',
  'family-floor.jpg',
  'eyes-closed.jpg',
  'too-dark.jpg',
  'wedding.jpg',
  'pregnancy.jpg',
  'pumpkin-blurry.jpg',
  'dish.jpg',
]
const PORT = 8091
const BASE = `http://127.0.0.1:${PORT}`

const key = process.argv[2]
if (!MODELS[key]) {
  console.error(`usage: node bench.mjs <${Object.keys(MODELS).join('|')}> [--phases cold,warm,main,size,cache]`)
  process.exit(2)
}
const pi = process.argv.indexOf('--phases')
const phases = new Set((pi > 0 ? process.argv[pi + 1] : 'cold,warm,main,size,cache').split(','))
const cfg = MODELS[key]
const outDir = join(data, 'outputs', key)
mkdirSync(outDir, { recursive: true })
const tag = process.argv.includes('--tag') ? process.argv[process.argv.indexOf('--tag') + 1] : 'run'
const runPath = join(outDir, `${tag}.json`)
const run = existsSync(runPath) ? JSON.parse(readFileSync(runPath, 'utf8')) : {}
Object.assign(run, { model: key, label: cfg.label, llamaServer: execFileSync('llama-server', ['--version'], { stdio: ['ignore', 'pipe', 'pipe'] }).toString().trim() || '' })
const save = () => writeFileSync(runPath, JSON.stringify(run, null, 2))

const facts = JSON.parse(readFileSync(join(data, 'analysis/facts.json'), 'utf8'))
const photosDir = join(data, 'photos')
const smallDir = join(data, 'photos-05mp')
// Warm-up photo, not in the set: the original of family-blurry, at 1600 px.
const warmupPhoto = join(data, 'photos-src/warmup.jpg')
if (!existsSync(warmupPhoto))
  execFileSync('magick', [join(data, 'photos-src/pexels/family-blurry-orig.jpg'), '-resize', '1600x1600>', '-quality', '92', warmupPhoto])
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

// ---------- memory sampling ----------
class MemSampler {
  constructor(pid) {
    this.pid = pid
    this.peakRss = 0
    this.peakFootprint = 0
    this.peakAccel = 0
    this.phasePeaks = {}
    this.phase = 'load'
    this.t1 = setInterval(() => this.rss(), 250)
    this.t2 = setInterval(() => this.fp(), 1500)
  }
  mark(phase) {
    this.phase = phase
  }
  bump(field, v) {
    const p = (this.phasePeaks[this.phase] ||= { rssMB: 0, footprintMB: 0, ioAcceleratorMB: 0 })
    if (v > p[field]) p[field] = v
  }
  rss() {
    const r = spawnSync('ps', ['-o', 'rss=', '-p', String(this.pid)])
    const kb = parseInt(r.stdout?.toString().trim() || '0', 10)
    const mb = kb / 1024
    if (mb > this.peakRss) this.peakRss = mb
    this.bump('rssMB', mb)
  }
  gpu() {
    // System-wide GPU utilisation (ours and other processes').
    const r = spawnSync('ioreg', ['-r', '-d', '1', '-c', 'IOAccelerator'])
    const m = r.stdout?.toString().match(/"Device Utilization %"=(\d+)/)
    if (m) ((this.gpuSamples ||= {})[this.phase] ||= []).push(Number(m[1]))
  }
  fp() {
    this.gpu()
    const r = spawnSync('footprint', ['-p', String(this.pid)], { timeout: 4000 })
    const s = r.stdout?.toString() || ''
    const toMB = (num, unit) => {
      const v = parseFloat(num)
      return unit === 'GB' ? v * 1024 : unit === 'MB' ? v : unit === 'KB' ? v / 1024 : v / 1048576
    }
    const m = s.match(/Footprint:\s*([\d.]+)\s*(GB|MB|KB|B)/)
    if (m) {
      const mb = toMB(m[1], m[2])
      if (mb > this.peakFootprint) this.peakFootprint = mb
      this.bump('footprintMB', mb)
    }
    // "  Dirty  Clean  Reclaimable  Regions  Category" rows: IOAccelerator = Metal buffers.
    for (const line of s.split('\n')) {
      if (!/IOAccelerator/.test(line)) continue
      const d = line.trim().match(/^([\d.]+)\s*(GB|MB|KB|B)/)
      if (d) {
        const mb = toMB(d[1], d[2])
        if (mb > this.peakAccel) this.peakAccel = mb
        this.bump('ioAcceleratorMB', mb)
      }
    }
  }
  stop() {
    clearInterval(this.t1)
    clearInterval(this.t2)
    this.rss()
    this.fp()
    const r = (v) => Math.round(v)
    const phases = {}
    for (const [k, v] of Object.entries(this.phasePeaks))
      phases[k] = { rssMB: r(v.rssMB), footprintMB: r(v.footprintMB), ioAcceleratorMB: r(v.ioAcceleratorMB) }
    for (const [k, v] of Object.entries(this.gpuSamples || {})) {
      const sorted = [...v].sort((a, b) => a - b)
      ;(phases[k] ||= {}).gpuUtilMedianPct = sorted[Math.floor(sorted.length / 2)]
    }
    return { peakRssMB: r(this.peakRss), peakFootprintMB: r(this.peakFootprint), peakIOAcceleratorMB: r(this.peakAccel), phases }
  }
}

// ---------- server ----------
async function startServer(modelPath, mmprojPath, logName) {
  const args = [
    '-m', modelPath,
    '--mmproj', mmprojPath,
    '--host', '127.0.0.1',
    '--port', String(PORT),
    '-c', '8192',
    '-np', '1',
    '--cache-ram', '0',
    '--no-webui',
    '-lv', '4',
    ...cfg.args,
  ]
  const log = createWriteStream(join(outDir, logName))
  const t0 = performance.now()
  const proc = spawn('llama-server', args, { stdio: ['ignore', 'pipe', 'pipe'] })
  proc.stdout.pipe(log)
  proc.stderr.pipe(log)
  const mem = new MemSampler(proc.pid)
  let exited = false
  proc.on('exit', () => (exited = true))
  for (;;) {
    if (exited) throw new Error(`llama-server exited during load, see ${logName}`)
    try {
      const r = await fetch(`${BASE}/health`)
      if (r.status === 200) break
    } catch {}
    await sleep(50)
    if (performance.now() - t0 > 300000) throw new Error('server not ready after 5 min')
  }
  const readyMs = Math.round(performance.now() - t0)
  return { proc, mem, readyMs, args }
}

async function stopServer(s) {
  const memory = s.mem.stop()
  s.proc.kill('SIGTERM')
  for (let i = 0; i < 100 && s.proc.exitCode === null; i++) await sleep(100)
  if (s.proc.exitCode === null) s.proc.kill('SIGKILL')
  await sleep(500)
  return memory
}

// ---------- one request ----------
function dataUrl(path) {
  return `data:image/jpeg;base64,${readFileSync(path).toString('base64')}`
}
function dims(path) {
  const [w, h] = execFileSync('magick', ['identify', '-format', '%w %h', path]).toString().trim().split(' ').map(Number)
  return { width: w, height: h, megapixels: Math.round((w * h) / 1e4) / 100 }
}

async function ask(imagePath, factsText, { cachePrompt = true } = {}) {
  const body = {
    messages: messages(dataUrl(imagePath), factsText),
    stream: true,
    cache_prompt: cachePrompt,
    response_format: { type: 'json_schema', json_schema: { name: 'conseil', strict: true, schema: SCHEMA } },
    chat_template_kwargs: { enable_thinking: false },
    ...SAMPLING,
  }
  const load1 = Math.round(loadavg()[0] * 10) / 10
  const t0 = performance.now()
  const res = await fetch(`${BASE}/v1/chat/completions`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  })
  if (!res.ok) throw new Error(`HTTP ${res.status}: ${await res.text()}`)
  let ttft = null
  let text = ''
  let reasoning = ''
  let timings = null
  let finish = null
  let buf = ''
  const dec = new TextDecoder()
  for await (const chunk of res.body) {
    buf += dec.decode(chunk, { stream: true })
    let i
    while ((i = buf.indexOf('\n')) >= 0) {
      const line = buf.slice(0, i).trim()
      buf = buf.slice(i + 1)
      if (!line.startsWith('data:')) continue
      const payload = line.slice(5).trim()
      if (payload === '[DONE]') continue
      let j
      try {
        j = JSON.parse(payload)
      } catch {
        continue
      }
      const d = j.choices?.[0]?.delta || {}
      if (d.reasoning_content) reasoning += d.reasoning_content
      if (d.content) {
        if (ttft === null) ttft = performance.now() - t0
        text += d.content
      }
      if (j.choices?.[0]?.finish_reason) finish = j.choices[0].finish_reason
      if (j.timings) timings = j.timings
    }
  }
  const total = performance.now() - t0
  let parsed = null
  let parseError = null
  try {
    parsed = JSON.parse(text)
  } catch (e) {
    parseError = String(e.message || e)
  }
  return {
    ttftMs: ttft === null ? null : Math.round(ttft),
    totalMs: Math.round(total),
    loadAvg1: load1,
    finish,
    timings: timings && {
      cache_n: timings.cache_n,
      prompt_n: timings.prompt_n,
      prompt_ms: Math.round(timings.prompt_ms),
      prompt_per_second: Math.round(timings.prompt_per_second * 10) / 10,
      predicted_n: timings.predicted_n,
      predicted_ms: Math.round(timings.predicted_ms),
      predicted_per_second: Math.round(timings.predicted_per_second * 10) / 10,
    },
    raw: text,
    reasoning: reasoning || undefined,
    answer: parsed,
    parseError,
  }
}

async function series(name, files, dir, opts, mem) {
  mem?.mark(name)
  const results = []
  for (const f of files) {
    const path = join(dir, f)
    const r = await ask(path, facts[f].text, opts)
    results.push({ file: f, ...dims(path), ...r })
    console.log(`[${key}] ${name} ${f}: ttft ${r.ttftMs} ms, total ${r.totalMs} ms, prompt ${r.timings?.prompt_n} tok (cache ${r.timings?.cache_n}), out ${r.timings?.predicted_n} tok${r.parseError ? ' PARSE ERROR' : ''}`)
  }
  return results
}

function ensureSmall() {
  mkdirSync(smallDir, { recursive: true })
  for (const f of SUBSET) {
    const out = join(smallDir, f)
    if (!existsSync(out)) execFileSync('magick', [join(photosDir, f), '-resize', '500000@', '-quality', '92', out])
  }
}

// ---------- main ----------
const modelPath = join(MODELS_DIR, cfg.model)
const mmprojPath = join(MODELS_DIR, cfg.mmproj)
const warmupFacts = facts['family-floor.jpg'].text

if (phases.has('cold')) {
  const cm = join(MODELS_DIR, `.cold-${cfg.model}`)
  const cp = join(MODELS_DIR, `.cold-${cfg.mmproj}`)
  rmSync(cm, { force: true })
  rmSync(cp, { force: true })
  execFileSync('cp', ['-c', modelPath, cm])
  execFileSync('cp', ['-c', mmprojPath, cp])
  try {
    const s = await startServer(cm, cp, 'server-cold.log')
    s.mem.mark('first-request')
    const first = await ask(warmupPhoto, warmupFacts)
    const memory = await stopServer(s)
    run.cold = { readyMs: s.readyMs, loadAvg1: Math.round(loadavg()[0] * 10) / 10, firstRequest: { ttftMs: first.ttftMs, totalMs: first.totalMs, timings: first.timings, answer: first.answer }, memory }
    console.log(`[${key}] cold: ready in ${s.readyMs} ms, first answer ${first.totalMs} ms (ttft ${first.ttftMs})`)
    save()
  } finally {
    rmSync(cm, { force: true })
    rmSync(cp, { force: true })
  }
}

if (phases.has('warm') || phases.has('main') || phases.has('size') || phases.has('cache')) {
  execFileSync('cat', [modelPath, mmprojPath], { stdio: ['ignore', 'ignore', 'ignore'], maxBuffer: 1 })
  const s = await startServer(modelPath, mmprojPath, 'server-warm.log')
  run.serverArgs = s.args
  try {
    s.mem.mark('warmup-request')
    const w = await ask(warmupPhoto, warmupFacts)
    run.warm = { readyMs: s.readyMs, firstRequest: { ttftMs: w.ttftMs, totalMs: w.totalMs, loadAvg1: w.loadAvg1, timings: w.timings, answer: w.answer, raw: w.answer ? undefined : w.raw } }
    console.log(`[${key}] warm: ready in ${s.readyMs} ms, first answer ${w.totalMs} ms (ttft ${w.ttftMs})`)
    save()
    if (phases.has('main')) {
      const oi = process.argv.indexOf('--only')
      const only = oi > 0 ? new Set(process.argv[oi + 1].split(',')) : null
      const files = readdirSync(photosDir)
        .filter((f) => f.endsWith('.jpg') && (!only || only.has(f)))
        .sort()
      run.main = await series('main', files, photosDir, { cachePrompt: true }, s.mem)
      save()
    }
    if (phases.has('size')) {
      ensureSmall()
      run.size05 = await series('size-0.5MP', SUBSET, smallDir, { cachePrompt: true }, s.mem)
      save()
    }
    if (phases.has('cache')) {
      run.cacheOn = await series('cache-on', SUBSET, photosDir, { cachePrompt: true }, s.mem)
      run.cacheOff = await series('cache-off', SUBSET, photosDir, { cachePrompt: false }, s.mem)
      save()
    }
  } finally {
    run.warmMemory = await stopServer(s)
    // Metal buffer sizes reported by llama.cpp at load.
    const log = readFileSync(join(outDir, 'server-warm.log'), 'utf8')
    run.buffers = [
      ...new Set(
        log
          .split('\n')
          .filter((l) => /buffer size|memory breakdown|MTL0 \(|Host  |image tokens|n_tokens_per_image|clip_model_loader: (model size|minicpmv|projector)/i.test(l))
          .map((l) => l.replace(/^[\d.]+ [IWED] /, '').trim()),
      ),
    ].slice(0, 60)
    save()
  }
}
console.log(`[${key}] done -> ${runPath}`)
