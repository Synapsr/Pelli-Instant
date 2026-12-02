#!/usr/bin/env node
// Prints the machine-fit figures of each model from outputs/<model>/<tag>.json
// (default tag: timing, else run): load time cold / warm, peak memory, image
// size effect (0.5 MP vs 1600 px on the same 8 photos) and prompt-cache effect.
//
//   node timing-report.mjs [tag]
import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { homedir } from 'node:os'

const data = process.env.BAKEOFF_DATA || join(homedir(), 'advisor-bakeoff-data')
const MODELS = ['qwen', 'gemma', 'ministral']
const tag = process.argv[2] || 'timing'
const med = (a) => {
  const s = a.filter((v) => v != null).sort((x, y) => x - y)
  return s.length ? s[Math.floor((s.length - 1) / 2)] : null
}
const s = (ms) => (ms == null ? '-' : `${(ms / 1000).toFixed(1)} s`)
const out = {}
for (const m of MODELS) {
  const p = join(data, 'outputs', m, `${tag}.json`)
  if (!existsSync(p)) continue
  const r = JSON.parse(readFileSync(p, 'utf8'))
  console.log(`\n== ${r.label}  [${tag}]`)
  if (r.cold)
    console.log(
      `cold start: ready ${s(r.cold.readyMs)} (load ${r.cold.loadAvg1}), first answer ${s(r.cold.firstRequest.totalMs)} (ttft ${s(r.cold.firstRequest.ttftMs)})`,
    )
  if (r.warm)
    console.log(
      `warm start: ready ${s(r.warm.readyMs)}, first answer ${s(r.warm.firstRequest.totalMs)} (ttft ${s(r.warm.firstRequest.ttftMs)}, load ${r.warm.firstRequest.loadAvg1})`,
    )
  const mem = r.warmMemory
  if (mem) {
    console.log(`peak memory (warm server, whole run): RSS ${mem.peakRssMB} MB, footprint ${mem.peakFootprintMB} MB, IOAccelerator ${mem.peakIOAcceleratorMB} MB`)
    for (const [ph, v] of Object.entries(mem.phases))
      console.log(`  ${ph.padEnd(15)} RSS ${String(v.rssMB).padStart(5)} MB  footprint ${String(v.footprintMB).padStart(5)} MB  GPU busy (median, system-wide) ${v.gpuUtilMedianPct ?? '-'}%`)
  }
  if (r.cold?.memory) console.log(`peak memory (cold server): RSS ${r.cold.memory.peakRssMB} MB, footprint ${r.cold.memory.peakFootprintMB} MB`)
  const b = (r.buffers || []).filter((l) => /memory breakdown|MTL0 \(|Host  /.test(l))
  if (b.length) console.log('  ' + b.slice(-3).join('\n  '))
  if (r.main) {
    const ttft = r.main.map((x) => x.ttftMs)
    const tot = r.main.map((x) => x.totalMs)
    console.log(`37 photos: ttft median ${s(med(ttft))}, total median ${s(med(tot))}, load median ${med(r.main.map((x) => x.loadAvg1))}`)
  }
  if (r.size05) {
    const big = new Map((r.cacheOn || r.main || []).map((x) => [x.file, x]))
    console.log('image size (same 8 photos):  0.5 MP  vs  1600 px')
    const rows = r.size05.map((x) => ({ f: x.file, a: x, b: big.get(x.file) })).filter((x) => x.b)
    for (const { f, a, b } of rows)
      console.log(
        `  ${f.padEnd(20)} ${a.width}x${a.height} ${String(a.timings?.prompt_n).padStart(5)} tok  ttft ${s(a.ttftMs).padStart(6)} total ${s(a.totalMs).padStart(6)}   |  ${b.width}x${b.height} ${String(b.timings?.prompt_n).padStart(5)} tok  ttft ${s(b.ttftMs).padStart(6)} total ${s(b.totalMs).padStart(6)}`,
      )
    console.log(
      `  median: 0.5 MP ttft ${s(med(rows.map((x) => x.a.ttftMs)))} total ${s(med(rows.map((x) => x.a.totalMs)))}  |  1600 px ttft ${s(med(rows.map((x) => x.b.ttftMs)))} total ${s(med(rows.map((x) => x.b.totalMs)))}`,
    )
  }
  if (r.cacheOn && r.cacheOff) {
    const on = r.cacheOn
    const off = r.cacheOff
    console.log(
      `prompt cache: on  ttft median ${s(med(on.map((x) => x.ttftMs)))} (cached ${med(on.map((x) => x.timings?.cache_n))} tok, prompt ${med(on.map((x) => x.timings?.prompt_n))} tok)` +
        `  |  off ttft median ${s(med(off.map((x) => x.ttftMs)))} (cached ${med(off.map((x) => x.timings?.cache_n))} tok, prompt ${med(off.map((x) => x.timings?.prompt_n))} tok)`,
    )
  }
  out[m] = r
}
