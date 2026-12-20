// Downloads upstream sigrok protocol decoders from libsigrokdecode into
// sigrok-decoders/ for optional aggregation into packaged Edgewise builds
// (matching the fx2lafw aggregation pattern from scripts/fetch-firmware.mjs).
//
// The release is pinned by version and SHA-256. The unmodified source tarball,
// upstream COPYING license, and README.txt travel alongside the extracted
// decoders/ folder so GPL compliance and source availability are preserved,
// while Edgewise's Rust core (crates/logic-core) stays strictly MIT and never
// links libsigrokdecode.
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { copyFileSync, cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

const VERSION = '0.5.3'
const SRC_SHA256 = 'c50814aa6743cd8c4e88c84a0cdd8889d883c3be122289be90c63d7d67883fc0'

const SRC = `libsigrokdecode-${VERSION}`
const SRC_URL = `https://sigrok.org/download/source/libsigrokdecode/${SRC}.tar.gz`
const OUT = 'sigrok-decoders'
const STAMP = join(OUT, '.stamp')
const pin = `${VERSION} ${SRC_SHA256}\n`

async function download(url, sha256) {
  const res = await fetch(url)
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`)
  const data = Buffer.from(await res.arrayBuffer())
  const actual = createHash('sha256').update(data).digest('hex')
  if (actual !== sha256) {
    throw new Error(`${url}: SHA-256 is ${actual}, expected ${sha256}. Not the pinned libsigrokdecode ${VERSION} release.`)
  }
  return data
}

const readme = `sigrok protocol decoders (libsigrokdecode ${VERSION})

The Python protocol decoders under decoders/ in this folder are extracted
unchanged from upstream ${SRC}.tar.gz. Edgewise executes them strictly inside
an isolated out-of-process Python worker over JSON/binary IPC; Edgewise's core
(crates/logic-core) is MIT-licensed and never links libsigrokdecode.

The sigrok protocol decoders are free software licensed under the GNU General
Public License (GPL-2.0-or-later / GPL-3.0-or-later; see COPYING and individual
decoder headers).

Source: the complete upstream source tarball for this release is included right
next to this file in ${SRC}.tar.gz, and is also published at:
${SRC_URL}

Project home page: https://sigrok.org/wiki/Protocol_decoders
`

if (existsSync(STAMP) && readFileSync(STAMP, 'utf8') === pin) {
  console.log(`${OUT}/ already holds libsigrokdecode ${VERSION}`)
} else {
  try {
    const src = await download(SRC_URL, SRC_SHA256)
    rmSync(OUT, { recursive: true, force: true })
    const unpack = join(OUT, '.unpack')
    mkdirSync(unpack, { recursive: true })
    writeFileSync(join(unpack, 'src.tar.gz'), src)
    execFileSync('tar', ['-xzf', 'src.tar.gz'], { cwd: unpack, stdio: 'inherit' })
    const extracted = join(unpack, SRC)
    cpSync(join(extracted, 'decoders'), join(OUT, 'decoders'), { recursive: true })
    if (existsSync(join(extracted, 'COPYING'))) {
      copyFileSync(join(extracted, 'COPYING'), join(OUT, 'COPYING'))
    }
    rmSync(unpack, { recursive: true, force: true })
    writeFileSync(join(OUT, `${SRC}.tar.gz`), src)
    writeFileSync(join(OUT, 'README.txt'), readme)
    writeFileSync(STAMP, pin)
    console.log(`${OUT}/ <- libsigrokdecode ${VERSION} (decoders/, COPYING, README.txt, ${SRC}.tar.gz)`)
  } catch (e) {
    console.error(`fetch-sigrok-decoders: ${e.message}`)
    process.exit(1)
  }
}
