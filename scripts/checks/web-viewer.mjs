#!/usr/bin/env node
// Smoke test for the read-only WASM web viewer built into site/viewer/.
// Run after `npm run build:viewer`: node scripts/checks/web-viewer.mjs
import { createServer } from 'node:http'
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { extname, join, normalize, resolve } from 'node:path'
import { tmpdir } from 'node:os'
import { chromium } from 'playwright-core'

const root = resolve(import.meta.dirname, '../..')
const siteDir = join(root, 'site')
const viewerDir = join(siteDir, 'viewer')
const outDir = join(root, 'ui-checks')
const shotPath = join(outDir, 'web-viewer.png')

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.mjs': 'application/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.wasm': 'application/wasm',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.ico': 'image/x-icon',
  '.json': 'application/json; charset=utf-8'
}

function findChrome() {
  const candidates = [
    process.env.CHROME_PATH,
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    '/usr/bin/google-chrome',
    '/usr/bin/chromium',
    '/usr/bin/chromium-browser'
  ].filter(Boolean)
  for (const p of candidates) {
    if (existsSync(p)) return p
  }
  return undefined
}

function startStaticServer(dir) {
  return new Promise((resolvePromise, reject) => {
    const server = createServer((req, res) => {
      const urlPath = decodeURIComponent((req.url || '/').split('?')[0])
      const cleaned = urlPath.replace(/^\/+/, '')
      const rel = cleaned === '' || cleaned.endsWith('/') ? `${cleaned}index.html` : cleaned
      const full = normalize(join(dir, rel))
      if (!full.startsWith(dir)) {
        res.writeHead(403)
        res.end('Forbidden')
        return
      }
      if (!existsSync(full)) {
        res.writeHead(404)
        res.end(`Not found: ${rel}`)
        return
      }
      const ext = extname(full).toLowerCase()
      res.writeHead(200, { 'Content-Type': MIME[ext] || 'application/octet-stream' })
      res.end(readFileSync(full))
    })
    server.on('error', reject)
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address()
      resolvePromise({ server, url: `http://127.0.0.1:${addr.port}/` })
    })
  })
}

async function main() {
  if (!existsSync(join(viewerDir, 'index.html'))) {
    throw new Error(`Missing ${join(viewerDir, 'index.html')} — run npm run build:viewer first`)
  }
  mkdirSync(outDir, { recursive: true })

  const { server, url } = await startStaticServer(siteDir)
  const executablePath = findChrome()
  let browser
  const tmpVcd = join(tmpdir(), `edgewise-web-smoke-${process.pid}.vcd`)

  try {
    browser = await chromium.launch({
      headless: true,
      ...(executablePath ? { executablePath } : {})
    })
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
    const errors = []
    const badResponses = []

    page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`))
    page.on('console', (msg) => {
      if (msg.type() === 'error') errors.push(`console.error: ${msg.text()}`)
    })
    page.on('response', (res) => {
      const status = res.status()
      if (status >= 400) {
        badResponses.push(`${status} ${res.url()}`)
      }
    })

    await page.goto(`${url}viewer/`, { waitUntil: 'networkidle' })

    // Verify read-only chrome.
    await page.locator('[data-testid="web-import-btn"]').waitFor({ timeout: 20_000 })
    await page.locator('[data-testid="web-demo-btn"]').waitFor({ timeout: 10_000 })
    await page.locator('[data-testid="web-desktop-link"]').waitFor({ timeout: 10_000 })
    const badgeVisible = await page.locator('.web-viewer-badge', { hasText: 'Web Viewer' }).isVisible()
    if (!badgeVisible) throw new Error('Expected Web Viewer badge to be visible')

    // Hardware controls must be hidden.
    const deviceSelectCount = await page.locator('.field', { hasText: 'Device' }).count()
    const captureBtnCount = await page.locator('.capture-btn').count()
    if (deviceSelectCount !== 0) throw new Error(`Expected 0 Device selectors, found ${deviceSelectCount}`)
    if (captureBtnCount !== 0) throw new Error(`Expected 0 Capture buttons, found ${captureBtnCount}`)

    // Wait for mixed-signal demo to finish loading and auto-decoding.
    await page.waitForFunction(
      () => {
        const status = document.querySelector('.statusbar')?.textContent || ''
        return status.includes('400,000') || status.includes('400k') || status.includes('20.00 ms') || status.includes('20.0 ms')
      },
      null,
      { timeout: 20_000 }
    )
    await page.waitForFunction(
      () => document.querySelectorAll('.analyzer-card, .decoder-card, .dec-card, tbody tr, .table-row').length > 0,
      null,
      { timeout: 15_000 }
    )
    await page.waitForTimeout(400)

    const statusText = ((await page.locator('.statusbar').first().textContent()) || '').trim()
    console.log('Demo status:', statusText)

    await page.screenshot({ path: shotPath })
    console.log('Saved screenshot:', shotPath)

    // Test importing a local VCD file via file chooser.
    const vcdContent = [
      '$timescale 1ns $end',
      '$scope module tb $end',
      '$var wire 1 ! spi_clk $end',
      '$var wire 1 " spi_mosi $end',
      '$upscope $end',
      '$enddefinitions $end',
      '#0',
      '0!',
      '1"',
      '#50',
      '1!',
      '#100',
      '0!',
      '0"',
      '#150',
      '1!',
      '#200',
      '0!',
      '1"',
      ''
    ].join('\n')
    writeFileSync(tmpVcd, vcdContent, 'utf8')

    const [chooser] = await Promise.all([
      page.waitForEvent('filechooser'),
      page.locator('[data-testid="web-import-btn"]').click()
    ])
    await chooser.setFiles(tmpVcd)

    await page.waitForFunction(
      () => {
        const text = document.body.textContent || ''
        return text.includes('spi_clk') && text.includes('spi_mosi')
      },
      null,
      { timeout: 15_000 }
    )
    console.log('VCD import verified: spi_clk, spi_mosi visible')

    // Reload demo via Demo button.
    await page.locator('[data-testid="web-demo-btn"]').click()
    await page.waitForFunction(
      () => {
        const text = document.body.textContent || ''
        return !text.includes('spi_clk') && (document.querySelector('.statusbar')?.textContent || '').includes('400k')
      },
      null,
      { timeout: 15_000 }
    )
    console.log('Demo reload verified')

    if (errors.length > 0) {
      throw new Error(`Console/page errors:\n${errors.join('\n')}`)
    }
    if (badResponses.length > 0) {
      throw new Error(`HTTP errors:\n${badResponses.join('\n')}`)
    }
    console.log('PASS: web viewer smoke check')
  } finally {
    rmSync(tmpVcd, { force: true })
    if (browser) await browser.close()
    server.close()
  }
}

main().catch((err) => {
  console.error(err)
  process.exit(1)
})
