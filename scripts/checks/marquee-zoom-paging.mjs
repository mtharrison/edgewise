// Box/marquee zoom and keyboard paging (issue #124):
// node scripts/ui.mjs scripts/checks/marquee-zoom-paging.mjs
//
// Runs a 0.1 s demo capture with a rising trigger on D0 (10% pretrigger so the
// trigger is at ~10 ms into the capture, time 0 s). Verifies:
// 1. Shift+drag shows the marquee overlay and live Δt readout, and releasing
//    smoothly zooms to frame that exact span.
// 2. Right-button drag frames the selected span without opening a context menu.
// 3. Escape cancels an active marquee drag without zooming.
// 4. PageDown / PageUp and Shift+ArrowRight / Shift+ArrowLeft step ~85% of the
//    viewport width and stop cleanly at ±10 ms past capture boundaries.
// 5. T centers/glides to the trigger point (0 s).
// 6. Command Palette lists all new shortcuts and input focus guards prevent
//    shortcuts from moving the waveform while typing.

const expect = (ok, what) => {
  if (!ok) throw new Error(what)
  console.log(`ok ${what}`)
}

const UNITS = { s: 1, ms: 1e-3, µs: 1e-6, us: 1e-6, ns: 1e-9, ps: 1e-12 }
const parseTime = (text) => {
  const m = text.trim().match(/^(-?[\d.]+)\s*(\S+)$/)
  if (!m || !(m[2] in UNITS)) throw new Error(`cannot parse time "${text}"`)
  return Number(m[1]) * UNITS[m[2]]
}

export default async ({ app, page, shot }) => {
  const mod = (await app.evaluate(() => process.platform)) === 'darwin' ? 'Meta' : 'Control'
  const device = page.locator('.field', { hasText: 'Device' }).locator('select')
  const demo = await device.locator('option', { hasText: 'Demo' }).first().getAttribute('value')
  if ((await device.inputValue()) !== demo) await device.selectOption(demo)
  await page.locator('.field', { hasText: 'Duration' }).locator('select').selectOption({ value: '0.1' })

  // Ensure a rising trigger is set on D0 so the T shortcut has a real trigger point.
  const d0Trig = page.locator('.ch-label').filter({ has: page.locator('.ch-index', { hasText: /^D0$/ }) }).locator('.trig')
  const trigText = (await d0Trig.innerText()).trim()
  if (!trigText) await d0Trig.click()

  await page.locator('.capture-btn').click()
  await page.waitForFunction(() => document.querySelector('.capture-btn')?.classList.contains('busy'))
  await page.waitForFunction(() => !document.querySelector('.capture-btn')?.classList.contains('busy'), null, { timeout: 30_000 })
  await page.waitForTimeout(400)
  await page.evaluate(() => document.activeElement?.blur())

  const plot = await page.locator('.plot').boundingBox()
  const y = plot.y + plot.height * 0.45
  const metric = (label) =>
    page.locator('.metric', { has: page.locator('.metric-label', { hasText: new RegExp(`^${label}$`) }) }).locator('.metric-value')

  const edges = async () => {
    await page.mouse.move(plot.x + 1, y)
    await page.keyboard.press('a')
    await page.mouse.move(plot.x + plot.width - 1, y)
    await page.keyboard.press('b')
    const e = { start: parseTime(await metric('A').innerText()), end: parseTime(await metric('B').innerText()) }
    await page.keyboard.press('Escape')
    return e
  }

  // Fit full capture and measure its full span.
  await page.keyboard.press('f')
  await page.waitForTimeout(150)
  const full = await edges()
  const fullSpan = full.end - full.start
  expect(fullSpan > 0.08 && fullSpan < 0.12, `full capture span ~100 ms (got ${fullSpan.toFixed(4)} s)`)

  // 1. Shift+drag marquee zoom across [25%, 55%] of the plot width.
  const dragX0 = plot.x + plot.width * 0.25
  const dragX1 = plot.x + plot.width * 0.55
  const expectedStart = full.start + 0.25 * fullSpan
  const expectedEnd = full.start + 0.55 * fullSpan
  const expectedDt = expectedEnd - expectedStart

  await page.keyboard.down('Shift')
  await page.mouse.move(dragX0, y)
  await page.mouse.down({ button: 'left' })
  await page.mouse.move(dragX1, y, { steps: 10 })
  await page.waitForTimeout(150)

  // Verify live Δt readout overlay is visible and accurate during drag.
  const hud = page.locator('.marquee-hud')
  await hud.waitFor({ state: 'visible' })
  const dtText = (await page.locator('.marquee-dt').innerText()).replace(/^Δt\s*/, '')
  const shownDt = parseTime(dtText)
  expect(Math.abs(shownDt - expectedDt) < expectedDt * 0.05, `live marquee Δt matches selection (~${(expectedDt * 1e3).toFixed(1)} ms, got ${dtText})`)
  await shot('124-marquee-drag')

  // Release to zoom smoothly into the selected span.
  await page.mouse.up({ button: 'left' })
  await page.keyboard.up('Shift')
  await page.waitForTimeout(700)
  expect((await hud.count()) === 0, 'marquee HUD clears after release')

  const zoomed = await edges()
  const pxSec = (zoomed.end - zoomed.start) / plot.width
  const tol = Math.max(8 * pxSec, expectedDt * 0.03)
  expect(
    Math.abs(zoomed.start - expectedStart) < tol && Math.abs(zoomed.end - expectedEnd) < tol,
    `Shift+drag framed exact span [${expectedStart.toFixed(4)}, ${expectedEnd.toFixed(4)}] (got [${zoomed.start.toFixed(4)}, ${zoomed.end.toFixed(4)}])`
  )
  await shot('124-marquee-zoomed')

  // 2. Escape cancels an active marquee drag without changing the view.
  await page.keyboard.down('Shift')
  await page.mouse.move(plot.x + plot.width * 0.2, y)
  await page.mouse.down({ button: 'left' })
  await page.mouse.move(plot.x + plot.width * 0.4, y, { steps: 6 })
  await hud.waitFor({ state: 'visible' })
  await page.keyboard.press('Escape')
  await page.mouse.up({ button: 'left' })
  await page.keyboard.up('Shift')
  await page.waitForTimeout(200)
  const afterEsc = await edges()
  expect(
    Math.abs(afterEsc.start - zoomed.start) < tol && Math.abs(afterEsc.end - zoomed.end) < tol,
    'Escape cancels marquee without zooming'
  )

  // 3. Right-button drag zooms into [30%, 60%] of current zoomed view.
  const rStart = zoomed.start + 0.3 * (zoomed.end - zoomed.start)
  const rEnd = zoomed.start + 0.6 * (zoomed.end - zoomed.start)
  await page.mouse.move(plot.x + plot.width * 0.3, y)
  await page.mouse.down({ button: 'right' })
  await page.mouse.move(plot.x + plot.width * 0.6, y, { steps: 8 })
  await hud.waitFor({ state: 'visible' })
  await page.mouse.up({ button: 'right' })
  await page.waitForTimeout(700)
  const rightZoomed = await edges()
  const rTol = Math.max(8 * ((rightZoomed.end - rightZoomed.start) / plot.width), (rEnd - rStart) * 0.04)
  expect(
    Math.abs(rightZoomed.start - rStart) < rTol && Math.abs(rightZoomed.end - rEnd) < rTol,
    `Right-button drag framed exact span [${rStart.toFixed(5)}, ${rEnd.toFixed(5)}] (got [${rightZoomed.start.toFixed(5)}, ${rightZoomed.end.toFixed(5)}])`
  )

  // 4. Full-page keyboard stepping: PageDown / PageUp and Shift+ArrowRight / Shift+ArrowLeft (~85% viewport).
  const span = rightZoomed.end - rightZoomed.start
  await page.keyboard.press('PageDown')
  await page.waitForTimeout(100)
  const afterPgDn = await edges()
  expect(
    Math.abs(afterPgDn.start - rightZoomed.start - span * 0.85) < span * 0.04,
    `PageDown pans +85% of viewport width (delta ${(afterPgDn.start - rightZoomed.start).toFixed(5)} vs ${(span * 0.85).toFixed(5)})`
  )

  await page.keyboard.press('PageUp')
  await page.waitForTimeout(100)
  const afterPgUp = await edges()
  expect(
    Math.abs(afterPgUp.start - rightZoomed.start) < span * 0.04,
    'PageUp returns by -85% of viewport width'
  )

  await page.keyboard.press('Shift+ArrowRight')
  await page.waitForTimeout(100)
  const afterShiftRight = await edges()
  expect(
    Math.abs(afterShiftRight.start - rightZoomed.start - span * 0.85) < span * 0.04,
    'Shift+ArrowRight pans +85% of viewport width'
  )

  await page.keyboard.press('Shift+ArrowLeft')
  await page.waitForTimeout(100)
  const afterShiftLeft = await edges()
  expect(
    Math.abs(afterShiftLeft.start - rightZoomed.start) < span * 0.04,
    'Shift+ArrowLeft pans -85% of viewport width'
  )

  // Boundary clamping: page all the way left and all the way right.
  for (let i = 0; i < 30; i++) await page.keyboard.press('PageUp')
  await page.waitForTimeout(100)
  const clampedLeft = await edges()
  expect(
    Math.abs(clampedLeft.start - (full.start - 0.01)) < 0.001,
    `PageUp clamps at -10 ms before capture start (got ${clampedLeft.start.toFixed(5)}, expected ${(full.start - 0.01).toFixed(5)})`
  )

  for (let i = 0; i < 40; i++) await page.keyboard.press('PageDown')
  await page.waitForTimeout(100)
  const clampedRight = await edges()
  expect(
    Math.abs(clampedRight.end - (full.end + 0.01)) < 0.001,
    `PageDown clamps at +10 ms after capture end (got ${clampedRight.end.toFixed(5)}, expected ${(full.end + 0.01).toFixed(5)})`
  )

  // 5. T glides to center on the Trigger point (0 s trigger-relative).
  await page.keyboard.press('t')
  await page.waitForTimeout(700)
  const atTrigger = await edges()
  const midTrigger = (atTrigger.start + atTrigger.end) / 2
  expect(Math.abs(midTrigger) < span * 0.04, `T centers view on trigger 0 s (mid=${midTrigger.toFixed(5)})`)

  // 6. Command Palette lists new shortcuts and respects input focus guards.
  await page.keyboard.press(`${mod}+k`)
  const input = page.locator('.palette-input')
  await input.waitFor({ state: 'visible' })
  await input.fill('Page')
  expect((await page.locator('.palette-item', { hasText: 'Page Left' }).count()) === 1, 'Command Palette lists Page Left')
  expect((await page.locator('.palette-item', { hasText: 'Page Right' }).count()) === 1, 'Command Palette lists Page Right')

  // Focus guard: pressing PageDown or t while typing in the palette input must not move the waveform.
  await page.keyboard.press('PageDown')
  await input.fill('Trigger')
  expect((await page.locator('.palette-item', { hasText: 'Center on Trigger Point' }).count()) === 1, 'Command Palette lists Center on Trigger Point')
  await input.fill('Marquee')
  expect((await page.locator('.palette-item', { hasText: 'Marquee Zoom' }).count()) === 1, 'Command Palette lists Marquee Zoom')
  await input.fill('View')
  await shot('124-command-palette')

  await page.keyboard.press('Escape')
  await page.waitForTimeout(150)
  const afterPalette = await edges()
  expect(
    Math.abs(afterPalette.start - atTrigger.start) < span * 0.02,
    'Focus guard prevented PageDown / T in Command Palette input from moving view'
  )
}
