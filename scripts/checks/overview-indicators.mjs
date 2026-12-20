// Overview strip indicators (#121):
// node scripts/ui.mjs scripts/checks/overview-indicators.mjs
//
// Captures from Demo with a D0 falling trigger (so T appears in the overview),
// drops markers A & B and two named bookmarks both inside and outside a zoomed
// viewport box, verifies hover tooltips for Trigger, Markers, and Bookmarks,
// checks alignment across window resize and click-to-navigate, and saves a
// full-window screenshot.

const expect = (ok, what) => {
  if (!ok) throw new Error(`FAIL: ${what}`)
  console.log(`ok ${what}`)
}

const clickMenu = (app, topLabel, itemLabel) =>
  app.evaluate(
    ({ Menu }, { topLabel, itemLabel }) => {
      const top = Menu.getApplicationMenu().items.find((i) => i.label === topLabel)
      top.submenu.items.find((i) => i.label === itemLabel).click()
    },
    { topLabel, itemLabel }
  )

export default async ({ page, app, shot }) => {
  await page.waitForFunction(() => !document.querySelector('button[title="Scanning for devices…"]'), null, { timeout: 15_000 })
  await clickMenu(app, 'Capture', 'Reset Capture Settings')

  const device = page.locator('.field', { hasText: 'Device' }).locator('select')
  const demo = await device.locator('option', { hasText: 'Demo' }).first().getAttribute('value')
  if ((await device.inputValue()) !== demo) await device.selectOption(demo)
  await page.locator('.field', { hasText: 'Duration' }).locator('select').selectOption({ value: '0.1' })

  // Set Falling trigger on D0 (click trigger button twice: None -> Rising -> Falling).
  const trigBtn = page.locator('.ch-label').first().locator('.icon-btn.trig')
  await trigBtn.click()
  await trigBtn.click()

  // Capture with trigger (first D0 falling edge fires at 1 ms -> ~1% of the 100 ms capture).
  await page.locator('.capture-btn').click()
  await page.waitForFunction(() => document.querySelector('.capture-btn')?.classList.contains('busy'))
  await page.waitForFunction(() => !document.querySelector('.capture-btn')?.classList.contains('busy'), null, { timeout: 20_000 })
  await page.waitForTimeout(300)

  // Fit full capture so ruler coordinates map 1:1 with overview positions.
  await page.evaluate(() => document.activeElement?.blur())
  await page.keyboard.press('f')
  await page.waitForTimeout(150)

  const plot = await page.locator('.plot').boundingBox()
  const rulerY = plot.y + 16
  const waveY = plot.y + 80

  // Place Marker A at 42% (inside zoomed viewport) and Marker B at 72% (outside).
  await page.mouse.click(plot.x + plot.width * 0.42, rulerY)
  await page.mouse.click(plot.x + plot.width * 0.72, rulerY)
  await page.waitForTimeout(150)

  // Place two named bookmarks at 46% (inside zoomed viewport) and 86% (outside).
  await page.mouse.move(plot.x + plot.width * 0.46, waveY)
  await page.keyboard.press('m')
  await page.mouse.move(plot.x + plot.width * 0.86, waveY)
  await page.keyboard.press('m')
  await page.waitForTimeout(150)

  // Zoom in around 44% so A (42%) and Bookmark 1 (46%) sit INSIDE the viewport box,
  // while Trigger T (~1%), Marker B (72%), and Bookmark 2 (86%) sit OUTSIDE it.
  await page.mouse.move(plot.x + plot.width * 0.44, waveY)
  for (let i = 0; i < 4; i++) await page.keyboard.press('+')
  await page.waitForTimeout(200)

  const ov = await page.locator('.overview canvas').boundingBox()
  const tip = page.locator('.overview-tip')

  // Verify Trigger (T) hover tooltip (~1% = 1 ms into 100 ms capture).
  await page.mouse.move(ov.x + Math.max(4, ov.width * 0.01), ov.y + ov.height / 2)
  await page.waitForTimeout(120)
  expect(await tip.isVisible(), 'Trigger hover tooltip is visible on overview')
  const trigText = (await tip.innerText()).replace(/\s+/g, ' ').trim()
  console.log('trigger tooltip:', trigText)
  expect(trigText.includes('Trigger (T)') && trigText.includes('0 s'), `Trigger tooltip shows label and 0 s (${trigText})`)

  // Verify Marker A hover tooltip (42%, inside viewport highlight box).
  await page.mouse.move(ov.x + ov.width * 0.42, ov.y + ov.height / 2)
  await page.waitForTimeout(120)
  expect(await tip.isVisible(), 'Marker A hover tooltip is visible inside viewport box')
  const aText = (await tip.innerText()).replace(/\s+/g, ' ').trim()
  console.log('marker A tooltip:', aText)
  expect(aText.includes('Marker A'), `Marker A tooltip shows label (${aText})`)

  // Verify Bookmark 1 hover tooltip (46%, inside viewport highlight box).
  await page.mouse.move(ov.x + ov.width * 0.46, ov.y + ov.height / 2)
  await page.waitForTimeout(120)
  expect(await tip.isVisible(), 'Bookmark 1 hover tooltip is visible inside viewport box')
  const bm1Text = (await tip.innerText()).replace(/\s+/g, ' ').trim()
  console.log('bookmark 1 tooltip:', bm1Text)
  expect(bm1Text.includes('Mark 1'), `Bookmark 1 tooltip shows label (${bm1Text})`)

  // Verify Bookmark 2 hover tooltip (86%, outside viewport highlight box).
  await page.mouse.move(ov.x + ov.width * 0.86, ov.y + ov.height / 2)
  await page.waitForTimeout(120)
  expect(await tip.isVisible(), 'Bookmark 2 hover tooltip is visible outside viewport box')
  const bm2Text = (await tip.innerText()).replace(/\s+/g, ' ').trim()
  console.log('bookmark 2 tooltip:', bm2Text)
  expect(bm2Text.includes('Mark 2'), `Bookmark 2 tooltip shows label (${bm2Text})`)

  // Open Markers tab so A/B timestamps are also visible alongside the overview tooltip.
  await page.locator('.section', { hasText: 'Inspector' }).locator('.tab', { hasText: 'Markers' }).click()
  await page.mouse.move(ov.x + ov.width * 0.72, ov.y + ov.height / 2)
  await page.waitForTimeout(150)
  const bText = (await tip.innerText()).replace(/\s+/g, ' ').trim()
  console.log('marker B tooltip:', bText)
  expect(bText.includes('Marker B'), `Marker B tooltip shows label (${bText})`)
  await shot('overview-indicators')

  // Verify indicator alignment survives a window resize.
  const origBounds = await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].getBounds())
  await app.evaluate(
    ({ BrowserWindow }, b) => BrowserWindow.getAllWindows()[0].setBounds({ ...b, width: Math.max(960, b.width - 140) }),
    origBounds
  )
  await page.waitForTimeout(250)
  const resizedOv = await page.locator('.overview canvas').boundingBox()
  expect(resizedOv.width < ov.width, `Overview canvas resized (${ov.width} -> ${resizedOv.width})`)
  await page.mouse.move(resizedOv.x + resizedOv.width * 0.72, resizedOv.y + resizedOv.height / 2)
  await page.waitForTimeout(120)
  expect(await tip.isVisible(), 'Marker B tooltip stays aligned after window resize')
  const resizedBText = (await tip.innerText()).replace(/\s+/g, ' ').trim()
  expect(resizedBText.includes('Marker B'), `Marker B still hit at 72% after resize (${resizedBText})`)
  await app.evaluate(({ BrowserWindow }, b) => BrowserWindow.getAllWindows()[0].setBounds(b), origBounds)
  await page.waitForTimeout(200)

  // Verify clicking the overview strip still navigates cleanly.
  const finalOv = await page.locator('.overview canvas').boundingBox()
  const beforeImg = await page.locator('.overview canvas').screenshot()
  await page.mouse.click(finalOv.x + finalOv.width * 0.80, finalOv.y + finalOv.height / 2)
  await page.waitForTimeout(150)
  const afterImg = await page.locator('.overview canvas').screenshot()
  expect(!beforeImg.equals(afterImg), 'Clicking overview strip moved viewport highlight box')

  // Leave overview and confirm tooltip dismisses.
  await page.mouse.move(plot.x + 20, waveY)
  await page.waitForTimeout(100)
  expect(!(await tip.isVisible()), 'Overview tooltip hides when pointer leaves')

  await clickMenu(app, 'Capture', 'Reset Capture Settings')
  console.log('ALL #121 CHECKS PASSED!')
}
