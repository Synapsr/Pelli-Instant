#!/usr/bin/env node
// Smoke test of the advisor's helper with the real model: lists what can run
// it here, then comments one photo, and fails unless the answer is the
// expected JSON. The release and advisor workflows run it on each platform.
//
//   node scripts/advisor-smoke.mjs --bin <pelli-advisor> --model <gguf> --mmproj <gguf> [--image <jpg>] [--cpu]
//
// Without --image, a landscape drawn here (sky, sun, hills), as the app's own
// preparation of the pack does: what is tested is that the model runs.
import { execFileSync, spawn } from 'node:child_process'
import { createInterface } from 'node:readline'

const arg = (name) => {
  const i = process.argv.indexOf(`--${name}`)
  return i > 0 ? process.argv[i + 1] : null
}
const [bin, model, mmproj, image] = ['bin', 'model', 'mmproj', 'image'].map(arg)
if (!bin || !model || !mmproj) {
  console.error('usage: advisor-smoke.mjs --bin <pelli-advisor> --model <gguf> --mmproj <gguf> [--image <jpg>] [--cpu]')
  process.exit(2)
}

/** The engine's test image (crates/cull-engine/src/advisor/mod.rs), as RGB. */
function drawn() {
  const [w, h] = [768, 512]
  const rgb = Buffer.alloc(w * h * 3)
  for (let y = 0; y < h; y++)
    for (let x = 0; x < w; x++) {
      const [fx, fy] = [x / w, y / h]
      const hill = 0.62 + 0.08 * Math.sin(fx * 6)
      const sun = Math.hypot(fx - 0.7, fy - 0.3) < 0.07
      const p = sun ? [250, 220, 120] : fy > hill ? [40 + 60 * fy, 110 + 40 * fx, 50] : [120 + 100 * fy, 160 + 60 * fy, 235]
      rgb.set(p.map(Math.floor), (y * w + x) * 3)
    }
  return { width: w, height: h, rgb: rgb.toString('base64') }
}
const devices = execFileSync(bin, ['--devices'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] })
console.log('devices:', devices.trim())

const item = { type: 'string', minLength: 1, maxLength: 170 }
const schema = {
  type: 'object',
  properties: { strengths: { type: 'array', items: item, maxItems: 2 }, issues: { type: 'array', items: item, maxItems: 2 } },
  required: ['strengths', 'issues'],
  additionalProperties: false,
}
const request = {
  type: 'run',
  id: 1,
  system: 'You are the photo advisor of a culling app. Comment on ONE photo: at most 2 strengths and 2 issues, each one short sentence tied to a visible detail, in natural English.',
  user: '<__media__>\nFACTS measured by the sorting engine (authoritative):\n- Verdict of the sorting: Selected (score 80/100), no defect found.\n\nComment on this photo as a JSON object with the fields: strengths, issues.',
  image: image ? { path: image } : drawn(),
  schema,
  sampling: { temperature: 0.3, topP: 0.9, topK: 40, minP: 0.05, seed: 20261202, maxTokens: 400 },
}
const args = ['--model', model, '--mmproj', mmproj, ...(process.argv.includes('--cpu') ? ['--cpu'] : [])]
const helper = spawn(bin, args, { stdio: ['pipe', 'pipe', 'inherit'] })
const started = Date.now()
const timer = setTimeout(() => {
  console.error('no answer within 15 minutes')
  helper.kill()
  process.exit(1)
}, 15 * 60_000)
let done = false
createInterface({ input: helper.stdout }).on('line', (line) => {
  const e = JSON.parse(line)
  if (e.type === 'ready') {
    console.log(`ready on ${e.device} in ${e.loadMs} ms`)
    helper.stdin.end(`${JSON.stringify(request)}\n`)
  } else if (e.type === 'done') {
    const answer = JSON.parse(e.text)
    if (!Array.isArray(answer.strengths) || !Array.isArray(answer.issues) || answer.strengths.length + answer.issues.length === 0) {
      console.error('unexpected answer:', e.text)
      process.exit(1)
    }
    console.log(`answer in ${Date.now() - started} ms (from start), timings ${JSON.stringify(e.timings)}`)
    console.log(JSON.stringify(answer, null, 2))
    done = true
  } else if (e.type === 'failed') {
    console.error('failed:', e.message)
    process.exit(1)
  }
})
helper.on('exit', (code) => {
  clearTimeout(timer)
  if (!done) {
    console.error(`the helper quit (${code}) without an answer`)
    process.exit(1)
  }
})
