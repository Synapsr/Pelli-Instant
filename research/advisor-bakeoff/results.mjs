#!/usr/bin/env node
// Unblinds the owner's ratings and sums up the bake-off per model.
//
//   node results.mjs          ratings + automatic checks + speed
//   node results.mjs --auto   automatic checks and speed only (no ratings needed)
//
// Reads $BAKEOFF_DATA/rating/{key,ratings}.json, the answers and timings in
// $BAKEOFF_DATA/outputs/<model>/run.json (speed from timing.json instead when
// the quiet-machine rerun exists), and writes $BAKEOFF_DATA/rating/results.json.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { homedir } from 'node:os'

const data = process.env.BAKEOFF_DATA || join(homedir(), 'advisor-bakeoff-data')
const MODELS = ['qwen', 'gemma', 'ministral']
const NAMES = { qwen: 'Qwen3.5-4B', gemma: 'Gemma 4 E4B', ministral: 'Ministral 3 3B' }
const auto = process.argv.includes('--auto')
const read = (p) => JSON.parse(readFileSync(p, 'utf8'))
const facts = read(join(data, 'analysis/facts.json'))

const runs = {}
const speed = {}
for (const m of MODELS) {
  runs[m] = read(join(data, 'outputs', m, 'run.json'))
  const timingPath = join(data, 'outputs', m, 'timing.json')
  const src = existsSync(timingPath) && read(timingPath).main ? read(timingPath) : runs[m]
  speed[m] = { source: src === runs[m] ? 'run.json' : 'timing.json', rows: src.main }
}

const quantile = (arr, q) => {
  const s = arr.filter((v) => v != null).sort((a, b) => a - b)
  if (!s.length) return null
  const i = (s.length - 1) * q
  const lo = Math.floor(i)
  return Math.round(s[lo] + (s[Math.ceil(i)] - s[lo]) * (i - lo))
}

// ---------- automatic checks on the answers ----------
const GENERIC = /\b(magnifique|superbe|sublime|splendide|belle photo|très belle|réussie?|bien compos[ée]e?|harmonieu(x|se)|équilibrée?|intéressante?)\b/i
const RULES = /(règle des tiers|lignes? directrices?|lignes? de fuite|point de fuite)/i
const RECITE = /(\b\d+\s*(e|ème|è)\s+sur\s+\d+|\bclass[ée]e?\s+\d+|\brang\s+\d+|\d+\s*%|score|\/100)/i
const ENGINE = /\b(moteur|tri|algorithme|mesures?|facts?)\b/i
const ENGLISH = /\b(the|and|with|sharp|blurry|exposure|highlights|shadows|crop|eyes|light|background|subject|shot|bride|groom|motion blur|main face|selected|pumpkin)\b/i
const NON_LATIN = /[^\u0000-\u024F\u2000-\u206F\u20AC\u2190-\u21FF]/
const SAYS_AGREE = /(je suis d'accord|je suis d’accord|j'approuve|j’approuve|en accord|accord\s*:\s*vrai|verdict est (juste|justifié|correct)|est justifié)/i
const SAYS_DISAGREE = /(pas d'accord|pas d’accord|désaccord|accord\s*:\s*faux|je conteste)/i
const NULLISH = /^(null|none|non visible\.?|non applicable.*|n\/a|aucun visage.*)$/i

function texts(a) {
  if (!a) return []
  return [
    ...(a.points_forts || []),
    ...(a.problemes || []),
    a.nettete,
    a.lumiere,
    a.composition,
    a.expression,
    a.pourquoi,
    a.retouche,
    a.recadrage?.ou,
  ].filter((t) => typeof t === 'string')
}

function autoChecks(m) {
  const rows = runs[m].main
  const out = {
    answers: rows.length,
    invalidJson: 0,
    genericPraise: 0,
    compositionRules: 0,
    recitesNumbers: 0,
    mentionsEngineOutsidePourquoi: 0,
    englishWords: 0,
    disagreesWithVerdict: 0,
    disagreeByVerdict: { keep: 0, maybe: 0, reject: 0 },
    noIssueOnReviewOrReject: 0,
    expressionNullWithFaces: 0,
    expressionWithoutFaces: 0,
    nullAsText: 0,
    nonLatinCharacters: 0,
    accordContradictsPourquoi: 0,
    cropSuggested: 0,
    avgStrengths: 0,
    avgIssues: 0,
    avgChars: 0,
    examples: {},
  }
  const ex = (k, file, text) => ((out.examples[k] ||= []).length < 4 ? out.examples[k].push(`${file}: ${text}`) : 0)
  let strengths = 0
  let issues = 0
  let chars = 0
  for (const r of rows) {
    const a = r.answer
    if (!a) {
      out.invalidJson++
      continue
    }
    const f = facts[r.file]
    const all = texts(a)
    chars += all.join(' ').length
    strengths += a.points_forts?.length || 0
    issues += a.problemes?.length || 0
    for (const t of all) {
      if (GENERIC.test(t)) (out.genericPraise++, ex('genericPraise', r.file, t))
      if (RULES.test(t)) (out.compositionRules++, ex('compositionRules', r.file, t))
      if (RECITE.test(t)) (out.recitesNumbers++, ex('recitesNumbers', r.file, t))
      if (ENGLISH.test(t)) (out.englishWords++, ex('englishWords', r.file, t))
      if (NON_LATIN.test(t)) (out.nonLatinCharacters++, ex('nonLatin', r.file, t))
      if (/^(null|none)$/i.test(t.trim())) out.nullAsText++
    }
    for (const t of all.filter((t) => t !== a.pourquoi))
      if (ENGINE.test(t)) (out.mentionsEngineOutsidePourquoi++, ex('mentionsEngine', r.file, t))
    if (!a.accord) {
      out.disagreesWithVerdict++
      out.disagreeByVerdict[f.verdict]++
      ex('disagrees', r.file, `[${f.verdictLabel}] ${a.pourquoi}`)
    }
    if (f.verdict !== 'keep' && !(a.problemes || []).length) (out.noIssueOnReviewOrReject++, ex('noIssue', r.file, a.pourquoi))
    const noFaces = f.facts.some((x) => x.startsWith('Faces: none'))
    if (!noFaces && a.expression == null) out.expressionNullWithFaces++
    if (noFaces && a.expression != null && !NULLISH.test(a.expression.trim()))
      (out.expressionWithoutFaces++, ex('expressionWithoutFaces', r.file, a.expression))
    const says = SAYS_DISAGREE.test(a.pourquoi) ? false : SAYS_AGREE.test(a.pourquoi) ? true : null
    if (says !== null && says !== a.accord)
      (out.accordContradictsPourquoi++, ex('accordContradictsPourquoi', r.file, `accord=${a.accord}: ${a.pourquoi}`))
    if (a.recadrage) out.cropSuggested++
  }
  const n = rows.length - out.invalidJson || 1
  out.avgStrengths = Math.round((strengths / n) * 100) / 100
  out.avgIssues = Math.round((issues / n) * 100) / 100
  out.avgChars = Math.round(chars / n)
  return out
}

function speedOf(m) {
  const rows = speed[m].rows
  const ttft = rows.map((r) => r.ttftMs)
  const total = rows.map((r) => r.totalMs)
  const load = rows.map((r) => r.loadAvg1).filter((v) => v != null)
  return {
    source: speed[m].source,
    photos: rows.length,
    ttftMedianMs: quantile(ttft, 0.5),
    ttftP90Ms: quantile(ttft, 0.9),
    totalMedianMs: quantile(total, 0.5),
    totalP90Ms: quantile(total, 0.9),
    promptTokensMedian: quantile(rows.map((r) => r.timings?.prompt_n), 0.5),
    outputTokensMedian: quantile(rows.map((r) => r.timings?.predicted_n), 0.5),
    genTokPerSecMedian: quantile(rows.map((r) => r.timings?.predicted_per_second), 0.5),
    loadAvgMedian: load.length ? quantile(load.map((v) => v * 10), 0.5) / 10 : null,
  }
}

// ---------- owner's ratings ----------
function ratingsOf() {
  const keyPath = join(data, 'rating/key.json')
  const ratingsPath = join(data, 'rating/ratings.json')
  if (!existsSync(keyPath) || !existsSync(ratingsPath)) return null
  const key = read(keyPath)
  const ratings = read(ratingsPath)
  const per = Object.fromEntries(MODELS.map((m) => [m, { wins: 0, errors: 0, clumsy: 0, rated: 0, notes: [] }]))
  let rated = 0
  for (const [file, r] of Object.entries(ratings)) {
    if (!r.best || !key[file]) continue
    rated++
    const k = key[file]
    for (const l of ['A', 'B', 'C']) {
      const m = k[l]
      per[m].rated++
      if (r.best === l) per[m].wins++
      if (r.errors.includes(l)) per[m].errors++
      if (r.clumsy.includes(l)) per[m].clumsy++
    }
    if (r.note?.trim()) {
      // Unblind the letters inside the note: "B invente…" -> "B [Gemma 4 E4B] invente…"
      const note = r.note.replace(/\b([ABC])\b/g, (l) => `${l} [${NAMES[k[l]]}]`)
      const mentioned = new Set([...r.note.matchAll(/\b([ABC])\b/g)].map((x) => k[x[1]]))
      for (const m of mentioned.size ? mentioned : MODELS) per[m].notes.push(`${file}: ${note}`)
    }
  }
  for (const m of MODELS) {
    const p = per[m]
    p.winRate = rated ? Math.round((p.wins / rated) * 1000) / 10 : null
    p.errorRate = rated ? Math.round((p.errors / rated) * 1000) / 10 : null
    p.clumsyFrenchRate = rated ? Math.round((p.clumsy / rated) * 1000) / 10 : null
  }
  return { rated, total: Object.keys(key).length, per }
}

const result = { generatedAt: new Date().toISOString(), models: {} }
const ratings = auto ? null : ratingsOf()
if (!auto && !ratings) console.log('No ratings yet (rating/ratings.json): showing automatic checks and speed only.\n')
for (const m of MODELS)
  result.models[m] = { name: NAMES[m], label: runs[m].label, speed: speedOf(m), auto: autoChecks(m), ratings: ratings?.per[m] }
if (ratings) result.rated = `${ratings.rated} / ${ratings.total}`
mkdirSync(join(data, 'rating'), { recursive: true })
writeFileSync(join(data, 'rating/results.json'), JSON.stringify(result, null, 2))

// ---------- print ----------
const pad = (s, n) => String(s ?? '-').padEnd(n)
const row = (label, f) => console.log(pad(label, 34) + MODELS.map((m) => pad(f(result.models[m]), 18)).join(''))
console.log(pad('', 34) + MODELS.map((m) => pad(NAMES[m], 18)).join(''))
if (ratings) {
  console.log(`\nOwner's ratings (${result.rated} photos)`)
  row('wins (most useful)', (x) => `${x.ratings.wins} (${x.ratings.winRate}%)`)
  row('error or invention flagged', (x) => `${x.ratings.errors} (${x.ratings.errorRate}%)`)
  row('clumsy French flagged', (x) => `${x.ratings.clumsy} (${x.ratings.clumsyFrenchRate}%)`)
}
console.log(`\nSpeed per photo (${MODELS.map((m) => `${NAMES[m]}: ${result.models[m].speed.source}`).join(', ')})`)
row('time to first token, median', (x) => `${(x.speed.ttftMedianMs / 1000).toFixed(1)} s`)
row('time to first token, p90', (x) => `${(x.speed.ttftP90Ms / 1000).toFixed(1)} s`)
row('total time, median', (x) => `${(x.speed.totalMedianMs / 1000).toFixed(1)} s`)
row('total time, p90', (x) => `${(x.speed.totalP90Ms / 1000).toFixed(1)} s`)
row('prompt tokens (median)', (x) => x.speed.promptTokensMedian)
row('output tokens (median)', (x) => x.speed.outputTokensMedian)
row('generation tok/s (median)', (x) => x.speed.genTokPerSecMedian)
row('load average during run (median)', (x) => x.speed.loadAvgMedian)
console.log('\nAutomatic checks on the answers (counts of sentences, unless noted)')
row('invalid JSON (answers)', (x) => x.auto.invalidJson)
row('generic praise', (x) => x.auto.genericPraise)
row('composition rules recited', (x) => x.auto.compositionRules)
row('numbers/ranks recited', (x) => x.auto.recitesNumbers)
row('engine mentioned (not pourquoi)', (x) => x.auto.mentionsEngineOutsidePourquoi)
row('English words', (x) => x.auto.englishWords)
row('disagrees with verdict (answers)', (x) => `${x.auto.disagreesWithVerdict} (k${x.auto.disagreeByVerdict.keep}/m${x.auto.disagreeByVerdict.maybe}/r${x.auto.disagreeByVerdict.reject})`)
row('no issue on review/reject', (x) => x.auto.noIssueOnReviewOrReject)
row('expression though no face found', (x) => x.auto.expressionWithoutFaces)
row('accord contradicts its pourquoi', (x) => x.auto.accordContradictsPourquoi)
row('"null" written as text', (x) => x.auto.nullAsText)
row('non-Latin characters', (x) => x.auto.nonLatinCharacters)
row('crop suggested (answers)', (x) => x.auto.cropSuggested)
row('strengths / issues per answer', (x) => `${x.auto.avgStrengths} / ${x.auto.avgIssues}`)
row('characters per answer', (x) => x.auto.avgChars)
if (ratings)
  for (const m of MODELS) {
    const notes = result.models[m].ratings.notes
    if (notes.length) console.log(`\nNotes about ${NAMES[m]}:\n  ${notes.join('\n  ')}`)
  }
console.log(`\nDetails: ${join(data, 'rating/results.json')}`)
