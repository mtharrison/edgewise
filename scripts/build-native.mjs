// Builds the Rust addon (and on Windows, the libwdi WinUSB driver helper) and copies them to native/.
import { execSync } from 'node:child_process'
import { copyFileSync, mkdirSync } from 'node:fs'
import { join } from 'node:path'

const release = !process.argv.includes('--debug')
const profile = release ? 'release' : 'debug'
const target = process.env.CARGO_TARGET_DIR ?? 'target'

execSync(`cargo build -p logic-node ${release ? '--release' : ''}`, { stdio: 'inherit' })
const ext = { darwin: 'dylib', linux: 'so', win32: 'dll' }[process.platform]
const prefix = process.platform === 'win32' ? '' : 'lib'
const src = join(target, profile, `${prefix}logic_node.${ext}`)
mkdirSync('native', { recursive: true })
copyFileSync(src, join('native', 'logic.node'))
console.log(`native/logic.node <- ${src}`)

if (process.platform === 'win32') {
  execSync(`cargo build -p edgewise-winusb ${release ? '--release' : ''}`, { stdio: 'inherit' })
  const helperSrc = join(target, profile, 'edgewise-winusb.exe')
  copyFileSync(helperSrc, join('native', 'edgewise-winusb.exe'))
  console.log(`native/edgewise-winusb.exe <- ${helperSrc}`)
}
