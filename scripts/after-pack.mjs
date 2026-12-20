// electron-builder afterPack hook.
// 1. If optional GPL sigrok decoders were fetched via scripts/fetch-sigrok-decoders.mjs,
//    aggregate them into Resources/sigrok-decoders alongside COPYING, README.txt, and
//    the upstream source tarball (matching the fx2lafw aggregation pattern).
// 2. Without a Developer ID on macOS, re-sign ad hoc so Gatekeeper offers "Open Anyway".
import { execFileSync } from 'node:child_process'
import { cpSync, existsSync, mkdirSync, readdirSync } from 'node:fs'
import { join } from 'node:path'

function copyOptionalSigrokDecoders(resourcesDir) {
  const src = 'sigrok-decoders'
  if (!existsSync(join(src, 'decoders'))) return
  const dest = join(resourcesDir, 'sigrok-decoders')
  mkdirSync(dest, { recursive: true })
  cpSync(join(src, 'decoders'), join(dest, 'decoders'), { recursive: true })
  for (const name of readdirSync(src)) {
    if (name === 'COPYING' || name === 'README.txt' || /^libsigrokdecode-.*\.tar\.gz$/.test(name)) {
      cpSync(join(src, name), join(dest, name))
    }
  }
  console.log(`  • aggregated      ${dest}`)
}

export default async function afterPack({ appOutDir, packager, electronPlatformName }) {
  const resourcesDir =
    electronPlatformName === 'darwin'
      ? join(appOutDir, `${packager.appInfo.productFilename}.app`, 'Contents', 'Resources')
      : join(appOutDir, 'resources')
  copyOptionalSigrokDecoders(resourcesDir)

  if (electronPlatformName !== 'darwin' || process.env.CSC_IDENTITY_AUTO_DISCOVERY !== 'false') return
  const app = join(appOutDir, `${packager.appInfo.productFilename}.app`)
  execFileSync('codesign', ['--force', '--deep', '--sign', '-', app], { stdio: 'inherit' })
  console.log(`  • ad-hoc signed   ${app}`)
}
