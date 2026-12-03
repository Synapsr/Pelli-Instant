#!/usr/bin/env node
// Builds the local advisor's helper (`pelli-advisor`, crates/cull-advisor:
// llama.cpp with Metal) and puts it where Tauri bundles it as a sidecar, next
// to the app's executable (src-tauri/tauri.bundle.macos.conf.json):
//
//   node scripts/build-advisor.mjs [--target aarch64-apple-darwin]
//
// Needs CMake (llama.cpp is compiled in release mode, statically). `pnpm app`
// does not need it: a development build finds the helper in target/release
// (cargo build --release -p cull-advisor --features runtime).
import { execFileSync } from 'node:child_process'
import { copyFileSync, chmodSync, mkdirSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const i = process.argv.indexOf('--target')
const target =
  i > 0
    ? process.argv[i + 1]
    : execFileSync('rustc', ['-vV'], { encoding: 'utf8' })
        .split('\n')
        .find((l) => l.startsWith('host: '))
        .slice(6)
const exe = target.includes('windows') ? '.exe' : ''
execFileSync('cargo', ['build', '--release', '-p', 'cull-advisor', '--features', 'runtime', '--target', target], { cwd: root, stdio: 'inherit' })
const from = path.join(root, 'target', target, 'release', `pelli-advisor${exe}`)
const dir = path.join(root, 'src-tauri', 'binaries')
mkdirSync(dir, { recursive: true })
// Tauri's sidecar naming: the target triple after the name.
const to = path.join(dir, `pelli-advisor-${target}${exe}`)
copyFileSync(from, to)
chmodSync(to, 0o755)
console.log(`pelli-advisor → ${path.relative(root, to)}`)
