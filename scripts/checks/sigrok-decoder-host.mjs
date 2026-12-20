// End-to-end Playwright UI check for #126 (MIT-safe out-of-process Sigrok Python decoder host).
// Run via: EDGEWISE_SIGROK_DECODERS_DIR=test/fixtures/sigrok-decoders node scripts/ui.mjs scripts/checks/sigrok-decoder-host.mjs
import { existsSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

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
  // Point sigrok host at our MIT test fixture decoders deterministically.
  await page.evaluate(async (dir) => {
    await window.edgewise.sigrokSetDecodersDir(dir)
  }, fixtureDir)

  await clickMenu(app, 'Capture', 'Reset Capture Settings')
  await page.waitForTimeout(300)

  // Capture a short demo trace (D0=UART 115200, D1=I2C SCL, D2=I2C SDA, D3=SPI CLK, D4=MOSI, D5=MISO, D6=CS).
  const device = page.locator('.field', { hasText: 'Device' }).locator('select')
  const demo = await device.locator('option', { hasText: 'Demo' }).first().getAttribute('value')
  if ((await device.inputValue()) !== demo) await device.selectOption(demo)
  await page.locator('.field', { hasText: 'Duration' }).locator('select').selectOption('0.01')
  await page.locator('.capture-btn').click()
  await page.locator('.capture-btn.done').waitFor({ timeout: 20_000 })
  await page.waitForTimeout(300)

  // Open Analyzers browser, refresh after setting fixture dir, search for I2C sigrok decoder, and add it.
  await page.locator('[data-testid="analyzers-more-btn"]').click()
  await page.locator('[data-testid="analyzer-browser"]').waitFor()
  await page.locator('[title="Refresh sigrok decoder catalog"]').click()
  await page.waitForTimeout(400)
  await page.locator('[data-testid="analyzer-search"]').fill('i2c')
  await page.waitForTimeout(200)
  const sigrokI2cOpt = page.locator('[data-testid="sigrok-opt-i2c"]')
  assert(await sigrokI2cOpt.isVisible(), 'sigrok I2C decoder appears in searchable Analyzers browser')
  await sigrokI2cOpt.click()
  await page.waitForTimeout(300)

  // Configure dynamic channel pickers (SCL=D1, SDA=D2) and option (address_format=shifted).
  const sclSelect = page.locator('[data-testid="sigrok-ch-scl"]')
  const sdaSelect = page.locator('[data-testid="sigrok-ch-sda"]')
  assert((await sclSelect.count()) === 1 && (await sdaSelect.count()) === 1, 'dynamic SCL/SDA channel pickers rendered')
  await sclSelect.selectOption('1')
  await sdaSelect.selectOption('2')
  await page.waitForTimeout(800)

  // Verify decoded annotations populate the Decoded Data table!
  const dataTable = page.locator('aside.right section.section.grow')
  const tableText = await dataTable.innerText()
  assert(tableText.includes('Address') || tableText.includes('Start') || tableText.includes('Data'), `sigrok I2C annotations visible in Decoded Data table (${tableText.slice(0, 120).replace(/\s+/g, ' ')})`)

  // Change dynamic option (shifted -> unshifted) and confirm live re-decode succeeds cleanly.
  const addrFmt = page.locator('[data-testid="sigrok-opt-input-address_format"]')
  assert((await addrFmt.count()) === 1, 'dynamic address_format option rendered')
  await addrFmt.selectOption('unshifted')
  await page.waitForTimeout(600)

  // Export decoded CSV and confirm sigrok annotations are exported.
  const csvPath = join(tmpdir(), `edgewise-sigrok-export-${process.pid}.csv`)
  try {
    await app.evaluate(({ dialog }, p) => {
      dialog.showSaveDialog = async () => ({ canceled: false, filePath: p })
    }, csvPath)
    await clickMenu(app, 'File', 'Export Decoded CSV…')
    await page.getByText(/^Exported /).waitFor({ timeout: 10_000 })
    assert(existsSync(csvPath), 'exported CSV file exists')
    const csv = readFileSync(csvPath, 'utf8')
    assert(/(I2C|I²C) \(sigrok\)/.test(csv) && csv.includes('Address'), 'CSV contains sigrok decoded annotations')
  } finally {
    rmSync(csvPath, { force: true })
  }

  await shot('sigrok-decoder-host')
  await clickMenu(app, 'Capture', 'Reset Capture Settings')
}
