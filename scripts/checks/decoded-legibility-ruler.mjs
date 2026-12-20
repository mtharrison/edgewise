// Decoded label legibility & auto-scaled ruler time units (#120):
// node scripts/ui.mjs scripts/checks/decoded-legibility-ruler.mjs
//
// Captures from the demo device, adds auto-detected analyzers (UART ASCII, I²C,
// SPI, PWM), verifies printable ASCII values render without single quotes and
// spaces render as SP, confirms Terminal view still reconstructs "Hello from
// Edgewise!" and "temp=23.5C", and frames the 1 ms–3 ms UART burst so the
// screenshot confirms both 12.5px pill legibility and auto-scaled ms ruler ticks.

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

  await page.locator('.capture-btn').click()
  await page.waitForFunction(() => document.querySelector('.capture-btn')?.classList.contains('busy'))
  await page.waitForFunction(() => !document.querySelector('.capture-btn')?.classList.contains('busy'), null, { timeout: 20_000 })
  await page.waitForTimeout(300)

  // Auto-Detect & add all Demo analyzers.
  await page.locator('.section', { hasText: 'Analyzers' }).locator('.pill.accent', { hasText: 'Auto' }).click()
  await page.waitForSelector('.detect-panel .detect-item', { timeout: 10_000 })
  await page.locator('.detect-panel .pill.accent', { hasText: 'Add all' }).click()
  await page.waitForTimeout(400)
  await page.waitForFunction(() => !document.querySelector('.statusbar .spinner'), null, { timeout: 15_000 })
  await page.locator('.detect-panel button[title="Dismiss"]').click()

  // Select UART Data in Decoded data table and verify unquoted ASCII values + SP.
  const decodedSelect = page.locator('.section', { hasText: 'Decoded data' }).locator('select')
  const uartOpt = await decodedSelect.locator('option', { hasText: 'UART' }).first().getAttribute('value')
  await decodedSelect.selectOption(uartOpt)
  await page.waitForSelector('.table-row .value', { timeout: 10_000 })

  const tableVals = (await page.locator('.table-row .value').allInnerTexts()).map((s) => s.trim())
  console.log('UART table values (first 8):', tableVals.slice(0, 8))
  expect(
    tableVals.slice(0, 6).join('|') === 'H|e|l|l|o|SP',
    `UART ASCII table shows unquoted H e l l o SP (got ${tableVals.slice(0, 6).join('|')})`
  )
  expect(!tableVals.slice(0, 12).some((v) => v.startsWith("'") && v.endsWith("'")), 'No single-quoted ASCII tokens in decoded table')

  // Verify Terminal view reconstructs both UART lines including spaces and digits.
  await page.locator('button[title="Console / Terminal view"]').click()
  await page.waitForSelector('.terminal .term-line', { timeout: 10_000 })
  const termTexts = await page.locator('.terminal .term-txt').allInnerTexts()
  console.log('Terminal lines (first 2):', termTexts.slice(0, 2))
  expect(termTexts.some((t) => t.includes('Hello from Edgewise!')), `Terminal reconstructed Hello from Edgewise!`)
  expect(termTexts.some((t) => t.includes('temp=23.5C')), `Terminal reconstructed temp=23.5C`)

  // Click the first terminal line to glide right onto the 1 ms–3 ms UART burst (200 µs step -> 1 ms..2.8 ms ticks).
  await page.locator('.terminal .term-line').first().click()
  await page.waitForTimeout(650)
  // Switch back to Table view so both waveform pills and unquoted table values are visible together.
  await page.locator('button[title="Table view"]').click()
  await page.waitForTimeout(200)

  await shot('decoded-legibility-ruler')

  await clickMenu(app, 'Capture', 'Reset Capture Settings')
  console.log('ALL #120 CHECKS PASSED!')
}
