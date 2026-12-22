// Run by .github/workflows/pages.yml before deploying: replaces the version
// written in site/ with the latest GitHub release's, then fails if any download
// link points at a file that release doesn't have.
// Try it on a copy: `node scripts/stamp-site.mjs <copy of site/>`.
import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

const dir = process.argv[2]
if (!dir) throw new Error('usage: node scripts/stamp-site.mjs <site dir>')
const repo = 'mtharrison/edgewise'

const token = process.env.GH_TOKEN
const res = await fetch(`https://api.github.com/repos/${repo}/releases/latest`, {
  headers: token ? { authorization: `Bearer ${token}` } : {},
})
if (!res.ok) throw new Error(`latest release: HTTP ${res.status}`)
const release = await res.json()
const latest = release.tag_name.replace(/^v/, '')
const assets = new Set(release.assets.map((a) => a.name))

const old = readFileSync(join(dir, 'download.js'), 'utf8').match(/var VERSION = '([^']+)'/)?.[1]
if (!old) throw new Error('no VERSION in download.js')

const missing = new Set()
for (const name of readdirSync(dir).filter((f) => /\.(html|js)$/.test(f))) {
  const path = join(dir, name)
  const text = readFileSync(path, 'utf8').replaceAll(old, latest)
  writeFileSync(path, text)
  for (const [, file] of text.matchAll(/\/releases\/download\/[^/"'\s]+\/([^"'\s<]+)/g)) if (!assets.has(file)) missing.add(file)
  // download.js builds its file names from VERSION.
  for (const [, suffix] of text.matchAll(/file: 'Edgewise-' \+ VERSION \+ '([^']+)'/g)) {
    const file = `Edgewise-${latest}${suffix}`
    if (!assets.has(file)) missing.add(file)
  }
}
if (missing.size) throw new Error(`v${latest} has no ${[...missing].join(', ')}`)
console.log(`site: v${old} -> v${latest}`)
