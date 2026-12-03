#!/usr/bin/env node
// Turns the engine's measures into short plain-language facts per photo.
//
// Reads `pelli-cull analyze <photos> --json` (verdict, reasons, groups, faces'
// eye state) and the engine's library (`<data-dir>/library.sqlite`, through the
// sqlite3 CLI) for the measures the JSON view leaves out (motion blur, exposure
// details, smile, raw aesthetic score). Writes $BAKEOFF_DATA/analysis/facts.json:
// { "<file>": { verdict, verdictLabel, reasons, facts: [..], text } }.
//
// Usage: node facts.mjs   (after prepare-photos.sh and the analysis, see run-all.sh)
import { execFileSync } from 'node:child_process'
import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { homedir } from 'node:os'

const data = process.env.BAKEOFF_DATA || join(homedir(), 'advisor-bakeoff-data')
const analysis = JSON.parse(readFileSync(join(data, 'analysis/analysis.json'), 'utf8'))
const rows = JSON.parse(
  execFileSync('sqlite3', [
    '-json',
    join(data, 'cull-data/library.sqlite'),
    'select p.id, p.rel_path, a.metrics_json, a.faces_json, a.aesthetic, a.exif_json from analysis a join photo p on p.id = a.photo_id and p.project_id = a.project_id',
  ]).toString(),
)
const byId = new Map(rows.map((r) => [r.id, r]))

const VERDICT = { keep: 'Selected', maybe: 'To review', reject: 'Rejected' }
const REASON = {
  blurry: 'the whole frame is out of focus',
  motionBlur: 'camera shake or motion blur',
  subjectOutOfFocus: "the main subject's face is soft while the rest of the frame is sharp",
  eyesClosed: 'eyes closed (main subject or most faces)',
  underexposed: 'too dark (crushed shadows)',
  overexposed: 'too bright (blown highlights)',
  duplicate: 'a better shot of the same moment exists in the set',
  exactDuplicate: 'near-identical copy of another photo',
  lowAesthetic: 'low aesthetic score compared with the rest of the set',
}

const photos = analysis.photos.filter((p) => p.assessment)
const n = photos.length
const m = new Map(photos.map((p) => [p.id, { p, row: byId.get(p.id), metrics: JSON.parse(byId.get(p.id).metrics_json) }]))

// Sharpness rank: the engine's focus score (it already judges the subject:
// the main face, else the sharpest region), ties broken by the raw energy.
const energy = (x) => x.metrics.sharpness.subject ?? x.metrics.sharpness.peak
const sharpRank = new Map(
  [...m.values()]
    .sort((a, b) => b.p.assessment.breakdown.focus - a.p.assessment.breakdown.focus || energy(b) - energy(a))
    .map((x, i) => [x.p.id, i + 1]),
)
const aesthRank = new Map(
  [...m.values()]
    .filter((x) => x.row.aesthetic != null)
    .sort((a, b) => b.row.aesthetic - a.row.aesthetic)
    .map((x, i) => [x.p.id, i + 1]),
)
const groupOf = new Map()
for (const g of analysis.groups || []) g.photoIds.forEach((id, i) => groupOf.set(id, { g, rank: i + 1 }))

const pct = (v) => `${Math.round(v * 100)}%`
const band = (s) => (s >= 0.9 ? 'sharp' : s >= 0.6 ? 'slightly soft' : s >= 0.3 ? 'soft' : 'blurry')

function factsFor(x) {
  const { p, row, metrics } = x
  const a = p.assessment
  const out = []
  const reasons = a.reasons.map((r) => REASON[r] || r)
  out.push(
    `Verdict of the sorting: ${VERDICT[a.verdict]} (score ${Math.round(a.score)}/100)` +
      (reasons.length ? `, because: ${reasons.join('; ')}.` : ', no defect found.'),
  )

  // Sharpness
  const s = metrics.sharpness
  const subjectWord = p.faces.length ? 'main face' : 'sharpest area'
  out.push(
    `Sharpness (${subjectWord}): ${band(a.breakdown.focus)}, rank ${sharpRank.get(p.id)} of ${n} in this set (1 = sharpest).`,
  )
  out.push(
    `Motion blur: ${s.motionBlur < 0.2 ? 'none' : s.motionBlur < 0.5 ? 'slight' : 'strong'}.`,
  )

  // Exposure
  const e = metrics.exposure
  let expo
  if (a.breakdown.exposure >= 0.85) expo = 'well exposed'
  else if (e.meanLuma < 0.35) expo = a.breakdown.exposure < 0.4 ? 'clearly too dark' : 'a little dark'
  else expo = a.breakdown.exposure < 0.4 ? 'clearly too bright' : 'a little bright'
  const extras = []
  if (e.highlightsClipped >= 0.01) extras.push(`${pct(e.highlightsClipped)} of the pixels are blown white`)
  if (e.shadowsClipped >= 0.02) extras.push(`${pct(e.shadowsClipped)} of the pixels are pure black`)
  out.push(`Exposure: ${expo}${extras.length ? ` (${extras.join(', ')})` : ''}.`)

  // Faces
  const faces = JSON.parse(row.faces_json || '[]')
  if (!faces.length) {
    out.push('Faces: none detected.')
  } else {
    const largest = Math.max(...faces.map((f) => f.areaRatio))
    const mainIdx = faces.map((f, i) => [f, i]).filter(([f]) => f.areaRatio >= largest * 0.3)
    const view = p.faces // same order as faces_json (the engine's view)
    let closed = 0
    let open = 0
    let smiling = 0
    let neutral = 0
    for (const [f, i] of mainIdx) {
      const c = view[i]?.eyesClosed
      if (c === true) closed++
      else if (c === false) open++
      const sm = f.expression?.smile
      if (sm != null) sm >= 0.5 ? smiling++ : neutral++
    }
    const k = mainIdx.length
    const parts = [
      k === faces.length
        ? `${k} detected`
        : `${faces.length} detected (${k} large enough to matter, the others small in the background)`,
    ]
    const eyes = []
    if (open) eyes.push(`${open} with eyes open`)
    if (closed) eyes.push(`${closed} with eyes closed`)
    if (k - open - closed) eyes.push(`${k - open - closed} unreadable`)
    if (k) parts.push(`main face${k > 1 ? 's' : ''}: ${eyes.join(', ')}`)
    const sm = []
    if (smiling) sm.push(`${smiling} smiling`)
    if (neutral) sm.push(`${neutral} not smiling`)
    if (sm.length) parts.push(sm.join(', '))
    out.push(`Faces: ${parts.join('; ')}.`)
  }

  // Burst / similar shots
  const g = groupOf.get(p.id)
  if (g) {
    const kind = g.g.kind === 'burst' ? 'burst' : g.g.kind === 'exact' ? 'set of identical copies' : 'group of similar shots'
    out.push(
      `Similar shots: part of a ${kind} of ${g.g.photoIds.length} photos; ${g.rank === 1 ? 'this one is the best of the group' : `this one ranks ${g.rank} of ${g.g.photoIds.length} in the group`}.`,
    )
  } else out.push('Similar shots: none (unique moment in this set).')

  // Aesthetic
  if (aesthRank.has(p.id))
    out.push(`Aesthetic score: rank ${aesthRank.get(p.id)} of ${n} in this set (1 = highest).`)

  // EXIF
  const ex = JSON.parse(row.exif_json || '{}')
  const exif = []
  if (ex.cameraModel) exif.push(ex.cameraModel)
  if (ex.lens) exif.push(ex.lens)
  if (ex.focalLengthMm) exif.push(`${Math.round(ex.focalLengthMm)} mm`)
  if (ex.fNumber) exif.push(`f/${ex.fNumber}`)
  if (ex.exposureTimeS) exif.push(ex.exposureTimeS >= 1 ? `${ex.exposureTimeS} s` : `1/${Math.round(1 / ex.exposureTimeS)} s`)
  if (ex.iso) exif.push(`ISO ${ex.iso}`)
  out.push(exif.length ? `EXIF: ${exif.join(', ')}.` : 'EXIF: none in the file (camera settings unknown).')
  return out
}

const result = {}
for (const x of [...m.values()].sort((a, b) => a.p.relPath.localeCompare(b.p.relPath))) {
  const facts = factsFor(x)
  result[x.p.relPath] = {
    verdict: x.p.assessment.verdict,
    verdictLabel: VERDICT[x.p.assessment.verdict],
    reasons: x.p.assessment.reasons,
    score: Math.round(x.p.assessment.score),
    facts,
    text: facts.map((f) => `- ${f}`).join('\n'),
  }
}
writeFileSync(join(data, 'analysis/facts.json'), JSON.stringify(result, null, 2))
console.log(`${Object.keys(result).length} photos -> ${join(data, 'analysis/facts.json')}`)
