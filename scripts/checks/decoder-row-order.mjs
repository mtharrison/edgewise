// Decoder row placement and custom gutter reordering (issue #123):
// node scripts/ui.mjs scripts/checks/decoder-row-order.mjs
//
// Runs a demo capture with UART (D0) and I²C (D1/D2) decoders, then verifies:
// 1. Default placement puts UART rows below D0 and I²C rows below D2.
// 2. Toggling "Above signals" moves UART rows directly above D0 and I²C rows
//    directly above D1, with Cmd/Ctrl+click framing and channel hover tooltips
//    staying aligned to the relocated Y-coordinates.
// 3. Toggling "Bottom-up" reverses channel order (D7 above D0) with decoders
//    still anchored above their signals.
// 4. Dragging a decoder row (I²C Data) above D0 in the gutter reorders both the
//    gutter and canvas rows, stays click-aligned, and persists across reload.

const expect = (ok, what) => {
  if (!ok) throw new Error(what)
  console.log(`ok ${what}`)
}

export default async ({ app, page, shot }) => {
  const mod = (await app.evaluate(() => process.platform)) === 'darwin' ? 'Meta' : 'Control'
  const device = page.locator('.field', { hasText: 'Device' }).locator('select')
  const demo = await device.locator('option', { hasText: 'Demo' }).first().getAttribute('value')
  if ((await device.inputValue()) !== demo) await device.selectOption(demo)
  await page.locator('.field', { hasText: 'Duration' }).locator('select').selectOption({ value: '0.1' })

  // Start from clean settings so existing userData state doesn't interfere.
  await page.evaluate(() => localStorage.removeItem('edgewise.settings'))
  await page.reload()
  await page.waitForSelector('.gutter-layout-btn')
  await page.waitForTimeout(300)

  // Select Demo device and add UART + I²C decoders.
  const devSelect = page.locator('.field', { hasText: 'Device' }).locator('select')
  const demoVal = await devSelect.locator('option', { hasText: 'Demo' }).first().getAttribute('value')
  if ((await devSelect.inputValue()) !== demoVal) await devSelect.selectOption(demoVal)
  await page.locator('.field', { hasText: 'Duration' }).locator('select').selectOption({ value: '0.1' })
  await page.locator('.add-row .pill', { hasText: 'UART' }).click()
  await page.locator('.add-row .pill', { hasText: 'I²C' }).click()
  await page.waitForSelector('.dec-label:has-text("UART")')
  await page.waitForSelector('.dec-label:has-text("I²C")')

  await page.locator('.capture-btn').click()
  await page.waitForFunction(() => document.querySelector('.capture-btn')?.classList.contains('busy'))
  await page.waitForFunction(() => !document.querySelector('.capture-btn')?.classList.contains('busy'), null, { timeout: 30_000 })
  await page.waitForFunction(() => !document.querySelector('.statusbar .spinner'))
  await page.waitForTimeout(400)
  await page.evaluate(() => document.activeElement?.blur())

  // Zoom in to an I²C packet (selected in Decoded Data table) so decoded pills are clearly visible.
  await page.locator('.table-row').nth(2).click()
  await page.evaluate(() => document.activeElement?.blur())
  await page.waitForTimeout(200)

  const rowTop = async (locator) => (await locator.first().boundingBox()).y
  const chRow = (n) => page.locator(`.ch-label[data-track-key="ch:${n}"]`)
  const uartData = () => page.locator('.dec-label', { hasText: 'UART' }).filter({ hasText: 'Data' })
  const i2cData = () => page.locator('.dec-label', { hasText: 'I²C' }).filter({ hasText: 'Data' })

  // 1. Default: Below signals.
  expect((await rowTop(uartData())) > (await rowTop(chRow(0))), 'default Below: UART Data is below D0')
  expect((await rowTop(i2cData())) > (await rowTop(chRow(2))), 'default Below: I²C Data is below D2')

  // 2. Toggle to Above signals via Track layout popover.
  await page.locator('.gutter-layout-btn').click()
  await page.locator('.layout-menu button', { hasText: 'Above signals' }).click()
  await page.waitForTimeout(200)

  const uartAboveY = await rowTop(uartData())
  const d0AboveY = await rowTop(chRow(0))
  const i2cAboveY = await rowTop(i2cData())
  const d1AboveY = await rowTop(chRow(1))
  expect(uartAboveY < d0AboveY, `Above signals: UART Data (y=${uartAboveY}) is above D0 (y=${d0AboveY})`)
  expect(i2cAboveY < d1AboveY && i2cAboveY > d0AboveY, `Above signals: I²C Data (y=${i2cAboveY}) is between D0 and D1`)
  await shot('123-decodes-above-popover')

  // Close popover and verify hover tooltip on relocated D1 (I²C SCL) and Cmd+click hit-test on relocated I²C Data.
  await page.locator('.gutter-layout-btn').click()
  await page.waitForTimeout(150)
  await shot('123-decodes-above')

  const plot = await page.locator('.plot').boundingBox()
  const d1Box = await chRow(1).boundingBox()
  await page.mouse.move(plot.x + plot.width * 0.5, d1Box.y + d1Box.height / 2)
  await page.locator('.hover-tip').waitFor({ state: 'visible' })
  expect(await page.locator('.hover-tip').isVisible(), 'Hover tooltip aligns with relocated D1 row')

  const i2cBox = await i2cData().first().boundingBox()
  await page.keyboard.down(mod)
  await page.mouse.move(plot.x + plot.width * 0.5, i2cBox.y + i2cBox.height / 2)
  await page.waitForTimeout(150)
  const cursorOnI2c = await page.locator('.plot').evaluate((e) => e.style.cursor)
  await page.keyboard.up(mod)
  expect(cursorOnI2c === 'pointer', `Cmd+hover aligns with relocated I²C Data row (cursor=${cursorOnI2c})`)

  // 3. Toggle Bottom-up channel order and verify D7 sits above D0.
  await page.locator('.gutter-layout-btn').click()
  await page.locator('.layout-menu button', { hasText: 'Bottom-up' }).click()
  await page.waitForTimeout(150)
  expect((await rowTop(chRow(7))) < (await rowTop(chRow(0))), 'Bottom-up places D7 above D0')

  // Return to Top-down & Below signals before testing custom drag-and-drop.
  await page.locator('.layout-menu button', { hasText: 'Top-down' }).click()
  await page.locator('.layout-menu button', { hasText: 'Below signals' }).click()
  await page.locator('.gutter-layout-btn').click()
  await page.waitForTimeout(150)

  // 4. Drag I²C Data decoder row directly onto D0 to place it at the very top.
  await i2cData().first().dragTo(chRow(0))
  await page.waitForTimeout(250)

  const draggedI2cY = await rowTop(i2cData())
  const d0AfterDragY = await rowTop(chRow(0))
  expect(draggedI2cY < d0AfterDragY, `Custom drag moved I²C Data (y=${draggedI2cY}) above D0 (y=${d0AfterDragY})`)
  await shot('123-custom-dragged-order')

  // Verify clicking the dragged I²C Data row on the waveform focuses I²C in the Decoded Data table.
  const tableSelect = page.locator('.right .section.grow select').first()
  const uartOpt = await tableSelect.locator('option', { hasText: 'UART' }).first().getAttribute('value')
  await tableSelect.selectOption(uartOpt)
  await page.waitForTimeout(150)
  const draggedI2cBox = await i2cData().first().boundingBox()
  await page.mouse.click(plot.x + plot.width * 0.5, draggedI2cBox.y + draggedI2cBox.height / 2)
  await page.waitForTimeout(200)
  const selectedLabel = await tableSelect.locator('option:checked').innerText()
  expect(selectedLabel.includes('I²C'), `Clicking dragged I²C Data row switched Decoded Data table back to I²C (got "${selectedLabel}")`)

  // 5. Reload window and verify custom dragged decoder placement persists across reload!
  await page.waitForTimeout(250)
  await page.reload()
  await page.waitForSelector('.dec-label:has-text("I²C")')
  await page.waitForTimeout(400)
  const persistedI2cY = await rowTop(i2cData())
  const persistedD0Y = await rowTop(chRow(0))
  expect(
    persistedI2cY < persistedD0Y,
    `Custom dragged I²C Data position persisted across reload (I²C y=${persistedI2cY} < D0 y=${persistedD0Y})`
  )

  // Reset layout cleanly via Reset order button.
  await page.locator('.gutter-layout-btn').click()
  await page.locator('.layout-menu button', { hasText: 'Reset order' }).click()
  await page.waitForTimeout(150)
  expect((await rowTop(i2cData())) > (await rowTop(chRow(2))), 'Reset order restores I²C Data below D2')
}
