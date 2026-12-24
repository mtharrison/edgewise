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
const siteShotPath = join(outDir, 'site-will-it-work.png')

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.mjs': 'application/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.wasm': 'application/wasm',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.ico': 'image/x-icon',
  '.json': 'application/json; charset=utf-8',
  '.mp4': 'video/mp4',
  '.webm': 'video/webm'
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
        res.writeHead(403, { 'Content-Type': 'text/plain; charset=utf-8' })
        res.end('Forbidden')
        return
      }
      if (!existsSync(full)) {
        res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' })
        res.end('Not found')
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
  const tmpCsv = join(tmpdir(), `edgewise-web-smoke-${process.pid}.csv`)

  try {
    browser = await chromium.launch({
      headless: true,
      ...(executablePath ? { executablePath } : {})
    })
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
    const errors = []
    const badResponses = []
    const requestedUrls = []

    page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`))
    page.on('console', (msg) => {
      if (msg.type() === 'error') errors.push(`console.error: ${msg.text()}`)
    })
    page.on('response', (res) => {
      requestedUrls.push(res.url())
      const status = res.status()
      if (status >= 400) {
        badResponses.push(`${status} ${res.url()}`)
      }
    })

    await page.goto(`${url}viewer/`, { waitUntil: 'networkidle' })

    // Zero-GPL & lazy-load invariant: no Pyodide, GPL, or custom-decoder worker assets loaded on boot.
    const eagerBloat = requestedUrls.filter((u) => /pyodide|sigrok|custom-decoder/i.test(u))
    if (eagerBloat.length > 0) {
      throw new Error(`Expected zero eager custom-decoder/Pyodide requests on initial load, got: ${eagerBloat.join(', ')}`)
    }
    console.log('Zero-GPL & lazy-load boot verified (0 eager plugin/worker chunks)')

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

    // Regression check: prevent horizontal trackpad/touch swipes from triggering Back/Forward navigation.
    const swipeGuard = await page.evaluate(() => {
      const htmlOverscroll = getComputedStyle(document.documentElement).overscrollBehaviorX
      const bodyOverscroll = getComputedStyle(document.body).overscrollBehaviorX
      const plot = document.querySelector('.plot')
      const plotTouchAction = plot ? getComputedStyle(plot).touchAction : null
      const dispatchLeftSwipe = (selector) => {
        const target = document.querySelector(selector)
        if (!target) return null
        const ev = new WheelEvent('wheel', { deltaX: -120, deltaY: 0, bubbles: true, cancelable: true })
        target.dispatchEvent(ev)
        return ev.defaultPrevented
      }
      return {
        htmlOverscroll,
        bodyOverscroll,
        plotTouchAction,
        plotPrevented: dispatchLeftSwipe('.plot'),
        gutterPrevented: dispatchLeftSwipe('.gutter'),
        topbarPrevented: dispatchLeftSwipe('.topbar')
      }
    })
    if (
      swipeGuard.htmlOverscroll !== 'none' ||
      swipeGuard.bodyOverscroll !== 'none' ||
      swipeGuard.plotTouchAction !== 'none' ||
      !swipeGuard.plotPrevented ||
      !swipeGuard.gutterPrevented ||
      !swipeGuard.topbarPrevented
    ) {
      throw new Error(`Swipe-back guard check failed: ${JSON.stringify(swipeGuard)}`)
    }
    console.log('Swipe-back guard verified:', JSON.stringify(swipeGuard))

    // Regression check: editing a decoder in read-only mode refreshes status.decodeGen and table rows.
    const beforeGen = await page.evaluate(async () => (await window.edgewise.call('status')).decodeGen)
    const baudInput = page.locator('.right .card', { hasText: 'UART' }).locator('input').first()
    await baudInput.fill('9600')
    await baudInput.press('Enter')
    await baudInput.blur()
    await page.waitForFunction(
      async (prev) => (await window.edgewise.call('status')).decodeGen > prev,
      beforeGen,
      { timeout: 10_000 }
    )
    const afterGen = await page.evaluate(async () => (await window.edgewise.call('status')).decodeGen)
    console.log(`Decoder update verified: decodeGen ${beforeGen} -> ${afterGen}`)

    // Verify 100% MIT Custom JS Decoders (Web Worker) workflow end-to-end in Chromium.
    await page.locator('[data-testid="analyzers-more-btn"]').click()
    const customSection = page.locator('[data-testid="web-custom-decoders-section"]')
    await customSection.waitFor({ timeout: 5_000 })
    const customSectionText = (await customSection.textContent()) || ''
    if (/pyodide|gpl|libsigrokdecode/i.test(customSectionText)) {
      throw new Error(`Unexpected Pyodide/GPL reference in web viewer More menu: ${customSectionText}`)
    }
    await page.locator('[data-testid="custom-template-pulse_width_custom"]').click()
    await page.locator('[data-testid="custom-decoder-editor"]').waitFor({ timeout: 5_000 })
    await page.locator('[data-testid="custom-decoder-channels"]').fill('7')
    const genBeforeCustom = await page.evaluate(async () => (await window.edgewise.call('status')).decodeGen)
    await page.locator('[data-testid="custom-decoder-run-btn"]').click()
    await page.waitForFunction(
      async (prev) => (await window.edgewise.call('status')).decodeGen > prev,
      genBeforeCustom,
      { timeout: 10_000 }
    )
    const customInfo = await page.locator('text=/Decoded \\d+ annotation\\(s\\)/').first().textContent()
    console.log('Custom JS Web Worker decoder verified:', customInfo?.trim())
    await page.locator('[aria-label="Close"]').click()
    const customBadgeVisible = await page.locator('.right .card .analyzer-badge', { hasText: 'custom JS' }).isVisible()
    if (!customBadgeVisible) {
      throw new Error('Expected active Custom JS decoder card with "custom JS" badge in Analyzers panel')
    }

    // Regression check: WasmEngine::computeDiff unwraps Result (returns report directly, rejects on error).
    const diffResult = await page.evaluate(async () => {
      const chs = ['TX', 'SCL', 'SDA', 'SCK', 'MOSI', 'MISO', 'CS', 'PWM']
      await window.edgewise.call('pinReference', null, chs)
      const report = await window.edgewise.call('computeDiff', 'firstEdge', null, 50, chs, false)
      await window.edgewise.call('clearReference')
      let errMsg = null
      try {
        await window.edgewise.call('computeDiff', 'firstEdge', null, 50, chs, false)
      } catch (e) {
        errMsg = String(e?.message ?? e)
      }
      return { hasOkWrapper: 'Ok' in report, hasErrWrapper: 'Err' in report, keys: Object.keys(report), errMsg }
    })
    if (diffResult.hasOkWrapper || diffResult.hasErrWrapper || !diffResult.keys.length) {
      throw new Error(`computeDiff returned wrapped Result instead of report: ${JSON.stringify(diffResult)}`)
    }
    if (!diffResult.errMsg) {
      throw new Error('Expected computeDiff without reference to reject with an error')
    }
    console.log('computeDiff unwrap verified:', diffResult.errMsg)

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

    // Test importing a Saleae Logic 2-style transition-based CSV file.
    const csvContent = [
      'Time [s],uart_tx,spi_cs',
      '0.000000000,1,1',
      '0.000001000,0,0',
      '0.000003000,1,0',
      '0.000006000,1,1',
      ''
    ].join('\n')
    writeFileSync(tmpCsv, csvContent, 'utf8')

    const [csvChooser] = await Promise.all([
      page.waitForEvent('filechooser'),
      page.locator('[data-testid="web-import-btn"]').click()
    ])
    await csvChooser.setFiles(tmpCsv)

    await page.waitForFunction(
      () => {
        const text = document.body.textContent || ''
        return text.includes('uart_tx') && text.includes('spi_cs')
      },
      null,
      { timeout: 15_000 }
    )
    console.log('CSV import verified: uart_tx, spi_cs visible')

    // Reload demo via Demo button.
    await page.locator('[data-testid="web-demo-btn"]').click()
    await page.waitForFunction(
      () => {
        const text = document.body.textContent || ''
        return !text.includes('uart_tx') && (document.querySelector('.statusbar')?.textContent || '').includes('400k')
      },
      null,
      { timeout: 15_000 }
    )
    console.log('Demo reload verified')

    // Capture the landing page "Will this work with my board?" section for visual review.
    await page.goto(url, { waitUntil: 'networkidle' })
    await page.locator('#will-it-work').waitFor({ timeout: 10_000 })
    await page.locator('#will-it-work').scrollIntoViewIfNeeded()
    await page.waitForTimeout(200)
    await page.screenshot({ path: siteShotPath })
    console.log('Saved screenshot:', siteShotPath)

    if (errors.length > 0) {
      throw new Error(`Console/page errors:\n${errors.join('\n')}`)
    }
    if (badResponses.length > 0) {
      throw new Error(`HTTP errors:\n${badResponses.join('\n')}`)
    }
    console.log('PASS: web viewer smoke check')
  } finally {
    rmSync(tmpVcd, { force: true })
    rmSync(tmpCsv, { force: true })
    if (browser) await browser.close()
    server.close()
  }
}

main().catch((err) => {
  console.error(err)
  process.exit(1)
})
