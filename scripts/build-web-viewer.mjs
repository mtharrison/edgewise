#!/usr/bin/env node
import { execFileSync } from 'node:child_process'
import { existsSync, readdirSync, statSync } from 'node:fs'
import { join, resolve } from 'node:path'

const root = resolve(import.meta.dirname, '..')
const wasmOut = join(root, 'target/wasm32-unknown-unknown/release/logic_wasm.wasm')
const bindingsDir = join(root, 'src/web/wasm')
const viewerDist = join(root, 'site/viewer')

function run(cmd, args) {
  console.log(`> ${cmd} ${args.join(' ')}`)
  execFileSync(cmd, args, { cwd: root, stdio: 'inherit' })
}

run('cargo', ['build', '--release', '--target', 'wasm32-unknown-unknown', '-p', 'logic-wasm'])

if (!existsSync(wasmOut)) {
  throw new Error(`Expected wasm binary not found at ${wasmOut}`)
}

run('wasm-bindgen', ['--target', 'web', '--no-typescript', '--out-dir', bindingsDir, wasmOut])
run(process.platform === 'win32' ? 'npx.cmd' : 'npx', ['vite', 'build', '--config', 'vite.web.config.ts'])

console.log('\nBuilt web viewer at site/viewer/:')
const walk = (dir, prefix = '') => {
  for (const name of readdirSync(dir).sort()) {
    const full = join(dir, name)
    const st = statSync(full)
    if (st.isDirectory()) walk(full, `${prefix}${name}/`)
    else console.log(`  ${prefix}${name} (${(st.size / 1024).toFixed(1)} KB)`)
  }
}
walk(viewerDist)
