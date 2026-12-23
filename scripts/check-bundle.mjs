// Run after `npm run package`: fails unless every unpacked app under dist/
// ships the fx2lafw firmware for each supported FX2 board, plus its license,
// README and source tarball (see scripts/fetch-firmware.mjs). On Linux it also
// fails unless the .deb installs the udev rule that lets non-root users open them,
// and unless the AppImage opens without libfuse2, which Ubuntu desktops lack.
import { execFileSync } from 'node:child_process'
import { closeSync, existsSync, openSync, readdirSync, readFileSync, readSync } from 'node:fs'
import { join } from 'node:path'

// The firmware files named in the FX2 profile table.
const table = readFileSync('crates/logic-core/src/devices/fx2lafw.rs', 'utf8')
const firmware = [...new Set([...table.matchAll(/firmware: "([^"]+\.fw)"/g)].map((m) => m[1]))]
if (firmware.length === 0) throw new Error('no firmware files found in the FX2 profile table')
const source = /^sigrok-firmware-fx2lafw-\d[^/]*\.tar\.gz$/

// electron-builder's unpacked output: mac*/Edgewise.app, linux*-unpacked, win*-unpacked.
const resources = readdirSync('dist', { withFileTypes: true })
  .filter((d) => d.isDirectory())
  .flatMap(({ name }) =>
    /^mac/.test(name) ? readdirSync(join('dist', name)).filter((a) => a.endsWith('.app')).map((a) => join('dist', name, a, 'Contents', 'Resources'))
    : /^(linux|win).*unpacked$/.test(name) ? [join('dist', name, 'resources')]
    : [],
  )
if (resources.length === 0) {
  console.error('check-bundle: no unpacked app under dist/')
  process.exit(1)
}

let failed = false
for (const dir of resources) {
  const fw = join(dir, 'firmware')
  const files = existsSync(fw) ? readdirSync(fw) : []
  const missing = [...firmware, 'COPYING', 'README.txt'].filter((f) => !files.includes(f))
  if (!files.some((f) => source.test(f))) missing.push('sigrok-firmware-fx2lafw-<version>.tar.gz')
  if (missing.length) {
    failed = true
    console.error(`check-bundle: ${fw} is missing ${missing.join(', ')}`)
  } else {
    console.log(`check-bundle: ${fw} ok (${firmware.length} firmware files, COPYING, README.txt, source tarball)`)
  }
  if (/win[^/\\]*unpacked/i.test(dir)) {
    const helper = join(dir, 'native', 'edgewise-winusb.exe')
    if (!existsSync(helper)) {
      failed = true
      console.error(`check-bundle: ${helper} is missing`)
    } else {
      console.log(`check-bundle: ${helper} ok`)
    }
  }
  if (/linux[^/\\]*unpacked/i.test(dir)) {
    const rules = join(dir, 'linux', '60-edgewise.rules')
    if (!existsSync(rules)) {
      failed = true
      console.error(`check-bundle: ${rules} is missing`)
    } else {
      console.log(`check-bundle: ${rules} ok`)
    }
  }
}
if (process.platform === 'linux') {
  const rule = './usr/lib/udev/rules.d/60-edgewise.rules'
  const debs = readdirSync('dist').filter((f) => f.endsWith('.deb'))
  if (debs.length === 0) {
    failed = true
    console.error('check-bundle: no .deb under dist/')
  }
  for (const deb of debs) {
    const listing = execFileSync('dpkg-deb', ['-c', join('dist', deb)], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 })
    if (listing.split('\n').some((line) => line.endsWith(` ${rule}`))) {
      console.log(`check-bundle: ${deb} installs ${rule.slice(1)}`)
    } else {
      failed = true
      console.error(`check-bundle: ${deb} is missing ${rule.slice(1)}`)
    }
    try {
      const postinst = execFileSync('dpkg-deb', ['--info', join('dist', deb), 'postinst'], { encoding: 'utf8' })
      if (postinst.includes('udevadm control --reload-rules')) {
        console.log(`check-bundle: ${deb} postinst reloads udev rules`)
      } else {
        failed = true
        console.error(`check-bundle: ${deb} postinst does not run udevadm control --reload-rules`)
      }
    } catch {
      failed = true
      console.error(`check-bundle: ${deb} is missing postinst hook`)
    }
  }
  const appImages = readdirSync('dist').filter((f) => f.endsWith('.AppImage'))
  if (appImages.length === 0) {
    failed = true
    console.error('check-bundle: no .AppImage under dist/')
  }
  for (const appImage of appImages) {
    // The launcher is the first part of the file, under 1 MB. The kind that needs
    // libfuse2 loads it by name at run time, so it isn't listed as a dependency.
    const launcher = Buffer.alloc(1024 * 1024)
    const fd = openSync(join('dist', appImage), 'r')
    readSync(fd, launcher, 0, launcher.length, 0)
    closeSync(fd)
    if (launcher.includes('libfuse.so.2')) {
      failed = true
      console.error(`check-bundle: ${appImage} needs libfuse2 (see toolsets.appimage in electron-builder.yml)`)
    } else {
      console.log(`check-bundle: ${appImage} opens without libfuse2`)
    }
  }
}
if (failed) process.exit(1)
