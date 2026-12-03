#!/usr/bin/env node
// Builds the local advisor's helper (`pelli-advisor`, crates/cull-advisor:
// llama.cpp, statically linked) and puts it where Tauri bundles it as a
// sidecar, next to the app's executable:
//
//   node scripts/build-advisor.mjs [--target aarch64-apple-darwin]
//
// - macOS: one build, Metal (src-tauri/tauri.bundle.macos.conf.json).
// - Windows: two (src-tauri/tauri.bundle.windows.conf.json): Vulkan, for the
//   graphics card (`pelli-advisor.exe`; needs the Vulkan SDK to build, and
//   the Vulkan runtime that GPU drivers install to start), and the
//   processor's (`pelli-advisor-cpu.exe`), which the app starts when the
//   first cannot start (a computer without Vulkan).
//
// Needs CMake. `pnpm app` does not need this script: a development build
// finds the helper in target/release (cargo build --release -p cull-advisor
// --features runtime).
import { execFileSync } from 'node:child_process'
import { chmodSync, copyFileSync, mkdirSync } from 'node:fs'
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
const windows = target.includes('windows')
const exe = windows ? '.exe' : ''
const dir = path.join(root, 'src-tauri', 'binaries')
mkdirSync(dir, { recursive: true })

/** One build, copied under Tauri's sidecar name (the target triple after the name). */
function build(features, name) {
  execFileSync('cargo', ['build', '--release', '-p', 'cull-advisor', '--features', features, '--target', target], { cwd: root, stdio: 'inherit' })
  const to = path.join(dir, `${name}-${target}${exe}`)
  copyFileSync(path.join(root, 'target', target, 'release', `pelli-advisor${exe}`), to)
  chmodSync(to, 0o755)
  console.log(`${name} → ${path.relative(root, to)}`)
}

if (windows) {
  // The processor's first: the Vulkan build then reuses the target folder.
  build('runtime', 'pelli-advisor-cpu')
  build('runtime,vulkan', 'pelli-advisor')
} else {
  build('runtime', 'pelli-advisor')
}
