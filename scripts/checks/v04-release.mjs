// Edgewise v0.4.0 end-to-end UI verification:
// node scripts/ui.mjs scripts/checks/v04-release.mjs
//
// Captures from the demo device, runs one-click Auto-Detect (expecting UART, I²C,
// SPI and PWM), adds all 4 analyzers, verifies Terminal view, Search & Error
// filter, Range Stats tab, Issues/Anomalies tab (I²C NACK), Named Bookmarks,
// Non-destructive Glitch Filter, Command Palette (Cmd/Ctrl+K) and Diagnostic Report.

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
  const mod = (await app.evaluate(() => process.platform)) === 'darwin' ? 'Meta' : 'Control'

  // Wait for launch rescan to finish, then start clean on Demo device.
  await page.waitForFunction(() => !document.querySelector('button[title="Scanning for devices…"]'), null, { timeout: 15_000 })
  await clickMenu(app, 'Capture', 'Reset Capture Settings')
  const device = page.locator('.field', { hasText: 'Device' }).locator('select')
  const demo = await device.locator('option', { hasText: 'Demo' }).first().getAttribute('value')
  if ((await device.inputValue()) !== demo) await device.selectOption(demo)
  await page.locator('.field', { hasText: 'Duration' }).locator('select').selectOption({ value: '0.1' })

  // 1. Capture from Demo device.
  await page.locator('.capture-btn').click()
  await page.waitForFunction(() => document.querySelector('.capture-btn')?.classList.contains('busy'))
  await page.waitForFunction(() => !document.querySelector('.capture-btn')?.classList.contains('busy'), null, { timeout: 20_000 })
  await page.waitForTimeout(300)

  // 2. Run Auto-Detect and verify all 4 Demo protocols are detected!
  await page.locator('.section', { hasText: 'Analyzers' }).locator('.pill.accent', { hasText: 'Auto' }).click()
  await page.waitForSelector('.detect-panel .detect-item', { timeout: 10_000 })
  const detectedTexts = await page.locator('.detect-panel .detect-label').allInnerTexts()
  console.log('auto-detected:', detectedTexts)
  expect(detectedTexts.some((t) => t.includes('UART')), `Auto-Detect found UART (${detectedTexts})`)
  expect(detectedTexts.some((t) => t.includes('I²C')), `Auto-Detect found I²C (${detectedTexts})`)
  expect(detectedTexts.some((t) => t.includes('SPI')), `Auto-Detect found SPI (${detectedTexts})`)
  expect(detectedTexts.some((t) => t.includes('PWM')), `Auto-Detect found PWM (${detectedTexts})`)
  await shot('v04-1-auto-detect')

  // 3. Click "Add all" and wait for background decoding to finish.
  await page.locator('.detect-panel .pill.accent', { hasText: 'Add all' }).click()
  await page.waitForTimeout(400)
  await page.waitForFunction(() => !document.querySelector('.statusbar .spinner'), null, { timeout: 15_000 })
  const cardCount = await page.locator('.section', { hasText: 'Analyzers' }).locator('.card').count()
  expect(cardCount === 4, `4 analyzer cards added (got ${cardCount})`)

  // Verify suggested channel names were applied.
  const chNames = await page.locator('.ch-label .ch-name').allInnerTexts()
  console.log('channel names after Add all:', chNames)
  expect(chNames.includes('TX') && chNames.includes('SCL') && chNames.includes('SDA') && chNames.includes('PWM'), `Suggested names applied (${chNames})`)
  // Dismiss detect panel so waveform & cards are crisp.
  await page.locator('.detect-panel button[title="Dismiss"]').click()
  await shot('v04-2-decoded-all')

  // 4. Switch Decoded data to UART -> Terminal view and check reconstructed lines.
  const decodedSelect = page.locator('.section', { hasText: 'Decoded data' }).locator('select')
  const uartOpt = await decodedSelect.locator('option', { hasText: 'UART' }).first().getAttribute('value')
  await decodedSelect.selectOption(uartOpt)
  await page.locator('button[title="Console / Terminal view"]').click()
  await page.waitForSelector('.terminal .term-line', { timeout: 10_000 })
  const termTexts = await page.locator('.terminal .term-txt').allInnerTexts()
  console.log('terminal lines (first 3):', termTexts.slice(0, 3))
  expect(termTexts.some((t) => t.includes('Hello from Edgewise!')), `Terminal reconstructed UART text (${termTexts[0]})`)
  expect(termTexts.some((t) => t.includes('temp=23.5C')), `Terminal reconstructed second UART line`)
  // Click first terminal line to glide to it!
  await page.locator('.terminal .term-line').first().click()
  await page.waitForTimeout(600)
  await shot('v04-3-terminal-view')

  // 5. Switch back to Table view, select I²C Events, and filter to Errors (should find NACKs).
  await page.locator('button[title="Table view"]').click()
  const i2cOpt = await decodedSelect.locator('option', { hasText: 'I²C' }).first().getAttribute('value')
  await decodedSelect.selectOption(i2cOpt)
  await page.locator('.section', { hasText: 'Decoded data' }).locator('.tab', { hasText: 'Events' }).click()
  await page.locator('.filter-pills .f-pill', { hasText: 'Errors' }).click()
  await page.waitForTimeout(250)
  const errValues = await page.locator('.table-row .value').allInnerTexts()
  expect(errValues.length > 0 && errValues.every((v) => v.includes('NACK')), `Errors filter shows I²C NACKs (${errValues.slice(0, 3)})`)

  // 6. Check Inspector tabs: Stats, Issues, Marks.
  const timingSec = page.locator('.section', { hasText: 'Inspector' })
  await timingSec.locator('.tab', { hasText: 'Stats' }).click()
  await page.waitForSelector('.stats-row', { timeout: 5_000 })
  const statsRows = await timingSec.locator('.stats-row').count()
  expect(statsRows === 8, `Stats tab shows all 8 channels (got ${statsRows})`)
  await shot('v04-4-stats-and-search')

  await timingSec.locator('.tab', { hasText: 'Issues' }).click()
  await page.waitForSelector('.anom-row', { timeout: 5_000 })
  const anomCount = await timingSec.locator('.anom-row').count()
  expect(anomCount > 0, `Issues tab detected anomalies (got ${anomCount})`)
  await timingSec.locator('.anom-row').first().click()
  await page.waitForTimeout(600)
  await shot('v04-5-anomalies')

  // 7. Drop a named bookmark via Marks tab.
  await timingSec.locator('.tab', { hasText: 'Marks' }).click()
  await timingSec.locator('.pill', { hasText: 'Add mark' }).click()
  expect((await timingSec.locator('.bm-row').count()) === 1, 'Bookmark added')

  // 8. Test Non-Destructive Glitch Filter popover.
  await page.locator('.field', { hasText: 'Filter' }).locator('.chip').click()
  await page.locator('.gf-opt', { hasText: '< 2 samples' }).click()
  await page.waitForFunction(() => document.querySelector('.statusbar .gf-badge')?.textContent?.includes('<2s'))
  expect(true, 'Glitch filter active in status bar')
  await page.locator('.field', { hasText: 'Filter' }).locator('.chip').click()
  await page.locator('.gf-opt', { hasText: 'Off' }).click()
  await page.waitForFunction(() => !document.querySelector('.statusbar .gf-badge'))
  expect(true, 'Glitch filter restored to raw')

  // 9. Test Command Palette (Cmd/Ctrl+K) and Add CAN analyzer via palette.
  await page.evaluate(() => document.activeElement?.blur())
  await page.keyboard.press(`${mod}+k`)
  await page.waitForSelector('.palette-input')
  await page.locator('.palette-input').fill('CAN')
  await shot('v04-6-command-palette')
  await page.keyboard.press('Enter')
  await page.waitForTimeout(250)
  expect((await page.locator('.section', { hasText: 'Analyzers' }).locator('.card').count()) === 5, 'Command Palette added CAN analyzer')

  // 10. Copy Diagnostic Report and verify clipboard content!
  await page.locator('button[title*="diagnostic report"]').click()
  await page.waitForTimeout(200)
  const clip = await app.evaluate(({ clipboard }) => clipboard.readText())
  expect(clip.includes('# Edgewise Capture Diagnostic Report') && clip.includes('Hello from Edgewise!'), 'Diagnostic report copied to clipboard with signal summary & UART text')

  // Clean up remembered settings so later checks start clean.
  await clickMenu(app, 'Capture', 'Reset Capture Settings')
  console.log('ALL v0.4.0 CHECKS PASSED!')
}
