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
//
// On Windows, llama.cpp's Vulkan backend builds its shader generator as a
// nested CMake project (ExternalProject, built always). Two things keep it
// building:
// - Ninja (CMAKE_GENERATOR=Ninja), in the environment of a Visual Studio
//   developer shell that this script sets up for the build only (vswhere,
//   vcvars64.bat): the Visual Studio generator runs that project's steps in
//   parallel, its install before its configure is done. The environment
//   stays in this script: left to the steps after it, it would make Rust
//   link with Git's `link` in a bash step;
// - a short folder at the root of the drive (`\pa-target`, or
//   PELLI_ADVISOR_TARGET_DIR): under target\ its paths exceed the 260
//   characters MSVC accepts.
import { execFileSync } from 'node:child_process'
import { chmodSync, copyFileSync, mkdirSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const host = execFileSync('rustc', ['-vV'], { encoding: 'utf8' })
  .split('\n')
  .find((l) => l.startsWith('host: '))
  .slice(6)
const i = process.argv.indexOf('--target')
const target = i > 0 ? process.argv[i + 1] : host
const windows = target.includes('windows')
const targetDir = process.env.PELLI_ADVISOR_TARGET_DIR || (windows ? path.join(path.parse(root).root, 'pa-target') : path.join(root, 'target'))
// The host's own target needs no triple folder: shorter paths.
const cross = target !== host
/** Windows: the environment of a Visual Studio developer shell (x64), unless already in one. */
function developerShell() {
  if (process.env.VCINSTALLDIR) return { ...process.env }
  const vswhere = path.join(process.env['ProgramFiles(x86)'] ?? 'C:\\Program Files (x86)', 'Microsoft Visual Studio', 'Installer', 'vswhere.exe')
  const vs = execFileSync(vswhere, ['-latest', '-products', '*', '-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64', '-property', 'installationPath'], { encoding: 'utf8' }).trim()
  if (!vs) throw new Error('Visual Studio with the C++ tools not found')
  const vcvars = path.join(vs, 'VC', 'Auxiliary', 'Build', 'vcvars64.bat')
  const out = execFileSync('cmd.exe', ['/d', '/s', '/c', `"call "${vcvars}" >nul && set"`], { encoding: 'utf8', windowsVerbatimArguments: true })
  const env = {}
  for (const line of out.split(/\r?\n/)) {
    const i = line.indexOf('=')
    if (i > 0) env[line.slice(0, i)] = line.slice(i + 1)
  }
  return env
}

const env = windows ? developerShell() : { ...process.env }
if (windows && !env.CMAKE_GENERATOR) {
  try {
    execFileSync('ninja', ['--version'], { stdio: 'ignore', env })
    env.CMAKE_GENERATOR = 'Ninja'
  } catch {
    console.warn('ninja not found: the Vulkan build needs it')
  }
}
const exe = windows ? '.exe' : ''
const dir = path.join(root, 'src-tauri', 'binaries')
mkdirSync(dir, { recursive: true })

/** One build, copied under Tauri's sidecar name (the target triple after the name). */
function build(features, name) {
  const args = ['build', '--release', '-p', 'cull-advisor', '--features', features, '--target-dir', targetDir, ...(cross ? ['--target', target] : [])]
  execFileSync('cargo', args, { cwd: root, stdio: 'inherit', env })
  const to = path.join(dir, `${name}-${target}${exe}`)
  copyFileSync(path.join(targetDir, cross ? target : '', 'release', `pelli-advisor${exe}`), to)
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
