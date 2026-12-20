// End-to-end Playwright UI check for #127 (Stacked protocol decoders / OUTPUT_PYTHON chaining).
// Run via: node scripts/ui.mjs scripts/checks/stacked-decoders.mjs
import { resolve } from 'node:path'

const assert = (ok, msg) => {
  if (!ok) throw new Error(`FAIL: ${msg}`)
  console.log(`ok ${msg}`)
}

const clickMenu = (app, menuLabel, itemLabel) =>
  app.evaluate(
    ({ Menu }, [m, it]) => {
      const top = Menu.getApplicationMenu().items.find((i) => i.label === m)
      top.submenu.items.find((i) => i.label === it).click()
    },
    [menuLabel, itemLabel]
  )

export default async ({ page, app, shot }) => {
  const fixtureDir = resolve('test/fixtures/sigrok-decoders')
  await page.evaluate(async (dir) => {
    await window.edgewise.sigrokSetDecodersDir(dir)
  }, fixtureDir)

  await clickMenu(app, 'Capture', 'Reset Capture Settings')
  await page.waitForTimeout(250)

  // Capture a short demo trace (D0=UART, D1=I2C SCL, D2=I2C SDA, D3=SPI CLK, D4=MOSI, D5=MISO, D6=CS).
  const device = page.locator('.field', { hasText: 'Device' }).locator('select')
  const demo = await device.locator('option', { hasText: 'Demo' }).first().getAttribute('value')
  if ((await device.inputValue()) !== demo) await device.selectOption(demo)
  await page.locator('.field', { hasText: 'Duration' }).locator('select').selectOption('0.01')
  await page.locator('.capture-btn').click()
  await page.locator('.capture-btn.done').waitFor({ timeout: 20_000 })
  await page.waitForTimeout(300)

  // Add native Rust I2C decoder on D1/D2 (default Demo wiring).
  await page.locator('button.pill', { hasText: 'I²C' }).first().click()
  await page.waitForTimeout(500)

  // Verify the parent analyzer card offers the Stack button with compatible stacked decoders (eeprom24xx).
  const stackBtn = page.locator('[data-testid^="stack-btn-"]').first()
  await stackBtn.waitFor({ timeout: 5000 })
  assert(await stackBtn.isVisible(), 'Stack button appears on native I2C analyzer card')
  await stackBtn.click()
  await page.waitForTimeout(200)

  const eepromOpt = page.locator('[data-testid="stack-opt-eeprom24xx"]')
  assert(await eepromOpt.isVisible(), 'eeprom24xx appears as compatible stacked decoder for native I2C')
  await eepromOpt.click()
  await page.waitForTimeout(900)

  // Confirm stacked child card is rendered with data-stacked="true".
  const stackedCard = page.locator('[data-stacked="true"]')
  assert((await stackedCard.count()) === 1, 'stacked eeprom24xx analyzer card rendered beneath parent')

  // Confirm stacked row appears in the waveform gutter with ↳ indicator.
  const gutterIndent = page.locator('.dec-stack-indent')
  assert((await gutterIndent.count()) >= 1, 'stacked row renders with ↳ indicator in waveform gutter')

  // Confirm the Decoded Data table can select the stacked decoder and displays its rows.
  const dataTable = page.locator('aside.right section.section.grow')
  const tableText = await dataTable.innerText()
  assert(
    tableText.includes('Operations') || tableText.includes('Warnings') || tableText.includes('EEPROM'),
    `stacked eeprom24xx rows visible in Decoded Data table (${tableText.slice(0, 140).replace(/\s+/g, ' ')})`
  )

  await shot('stacked-decoders')
  await clickMenu(app, 'Capture', 'Reset Capture Settings')
}
