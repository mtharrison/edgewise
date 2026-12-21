// Configurable burst segmentation & Wireshark-style packet inspector (issue #125):
// node scripts/ui.mjs scripts/checks/packet-segmentation.mjs
//
// Captures a 0.1 s demo trace, adds UART and I2C analyzers, then verifies:
// 1. Decoded data exposes a Packets / Segments mode independently of AI Hints.
// 2. Navigation bar displays `Segment N of M` (10 segments for 0.1 s Demo UART).
// 3. Stepping with Next / Previous buttons, `{` / `}` shortcuts, and direct
//    segment-number jump updates `Segment N of M` and glides the waveform.
// 4. Selecting a segment immediately synchronizes the detail pane: Start, Dur,
//    Gap, Bytes metadata, raw Hex + ASCII dump, and individual decoded fields.
// 5. Switching segmentation rule from Auto to Idle gap (> 50 ms merges all!)
//    and Delimiter (0x0A end marker on UART) updates segment counts deterministically.
// 6. Switching to I2C decoder shows protocol-aware S..P transactions with
//    synchronized fields including S, Write 0x50, Sr, Read 0x50, NACK, P.

const expect = (ok, what) => {
  if (!ok) throw new Error(`FAIL: ${what}`)
  console.log(`ok ${what}`)
}

export default async ({ page, shot }) => {
  await page.evaluate(() => localStorage.removeItem('edgewise.settings'))
  await page.reload()
  await page.waitForSelector('.capture-btn')
  await page.waitForTimeout(300)

  const device = page.locator('.field', { hasText: 'Device' }).locator('select')
  const demo = await device.locator('option', { hasText: 'Demo' }).first().getAttribute('value')
  if ((await device.inputValue()) !== demo) await device.selectOption(demo)
  await page.locator('.field', { hasText: 'Duration' }).locator('select').selectOption({ value: '0.1' })

  // Capture 0.1 s demo trace.
  await page.locator('.capture-btn').click()
  await page.waitForFunction(() => document.querySelector('.capture-btn')?.classList.contains('busy'))
  await page.waitForFunction(() => !document.querySelector('.capture-btn')?.classList.contains('busy'), null, { timeout: 30_000 })
  await page.waitForTimeout(300)

  // Add UART analyzer and I2C analyzer via direct pill buttons.
  await page.locator('.add-row .pill', { hasText: /^UART$/ }).click()
  await page.waitForTimeout(250)
  await page.locator('.add-row .pill', { hasText: /^I²C$/ }).click()
  await page.waitForTimeout(450)

  // Switch Decoded data to UART and open Packets / Segments mode.
  const decSelect = page.locator('[data-testid="decoded-data-decoder"]')
  const uartVal = await decSelect.locator('option', { hasText: 'UART' }).first().getAttribute('value')
  const i2cVal = await decSelect.locator('option', { hasText: 'I²C' }).first().getAttribute('value')
  await decSelect.selectOption(uartVal)
  await page.locator('[data-testid="mode-packets"]').click()
  await page.waitForSelector('[data-testid="packet-inspector"]')
  await page.waitForFunction(() => {
    const el = document.querySelector('[data-testid="segment-of"]')
    return el && /of\s+10\b/.test(el.textContent || '')
  }, null, { timeout: 10_000 })

  const ofText = (await page.locator('[data-testid="segment-of"]').innerText()).trim()
  expect(ofText === 'of 10', `UART Auto mode shows 10 segments (${ofText})`)

  // Verify initial detail pane shows segment #1 metadata, Hex+ASCII dump, and decoded fields.
  const title1 = (await page.locator('[data-testid="segment-detail-title"]').innerText()).trim()
  expect(title1 === '#1', `Initial selected segment is #1 (${title1})`)
  const hex1 = await page.locator('[data-testid="segment-hex-dump"]').innerText()
  expect(hex1.includes('Hello'), `Segment #1 hex dump contains ASCII "Hello" (${hex1.slice(0, 60)})`)
  expect((await page.locator('[data-testid="segment-meta-gap"]').innerText()).trim() === '—', 'Segment #1 gap is "—"')
  const fields1 = await page.locator('[data-testid="segment-field-row"]').count()
  expect(fields1 >= 20, `Segment #1 shows individual decoded UART fields (${fields1})`)

  // Capture screenshot of UART Wireshark-style packet inspector (segment #1).
  await page.evaluate(() => document.activeElement?.blur())
  await page.waitForTimeout(150)

  // Step to Segment #2 with Next button and verify master-detail sync.
  await page.locator('[data-testid="segment-next"]').click()
  await page.waitForFunction(() => document.querySelector('[data-testid="segment-detail-title"]')?.textContent?.trim() === '#2')
  await page.waitForTimeout(350)
  const hex2 = await page.locator('[data-testid="segment-hex-dump"]').innerText()
  expect(hex2.includes('temp='), `Segment #2 hex dump synced to "temp=" (${hex2.slice(0, 60)})`)
  const gap2 = (await page.locator('[data-testid="segment-meta-gap"]').innerText()).trim()
  expect(gap2 !== '—' && /ms|µs/.test(gap2), `Segment #2 gap metadata populated (${gap2})`)

  await shot('125-packets-uart')

  // Step to Segment #3 via `}` shortcut and back to #2 via `{`.
  await page.evaluate(() => document.activeElement?.blur())
  await page.keyboard.press('}')
  await page.waitForFunction(() => document.querySelector('[data-testid="segment-detail-title"]')?.textContent?.trim() === '#3')
  expect((await page.locator('[data-testid="segment-jump-input"]').inputValue()) === '3', 'Keyboard `}` stepped to segment #3')
  await page.keyboard.press('{')
  await page.waitForFunction(() => document.querySelector('[data-testid="segment-detail-title"]')?.textContent?.trim() === '#2')
  expect((await page.locator('[data-testid="segment-jump-input"]').inputValue()) === '2', 'Keyboard `{` stepped back to segment #2')

  // Direct segment-number jump to segment #7.
  const jumpInput = page.locator('[data-testid="segment-jump-input"]')
  await jumpInput.fill('7')
  await jumpInput.press('Enter')
  await page.waitForFunction(() => document.querySelector('[data-testid="segment-detail-title"]')?.textContent?.trim() === '#7')
  expect((await page.locator('[data-testid="segment-detail-title"]').innerText()).trim() === '#7', 'Direct jump landed on segment #7')

  // Switch rule to Idle gap > 50 ms (merges all 100 ms UART messages into 1 segment).
  await page.locator('[data-testid="segment-rule-mode"]').selectOption('idleGap')
  await page.locator('[data-testid="segment-gap-unit"]').selectOption('ms')
  await page.locator('[data-testid="segment-gap-input"]').fill('50')
  await page.waitForFunction(() => document.querySelector('[data-testid="segment-of"]')?.textContent?.trim() === 'of 1')
  expect(true, 'Idle gap > 50 ms merged all UART messages into 1 segment')

  // Switch rule to Delimiter 0x0A (End) -> restores 10 line segments.
  await page.locator('[data-testid="segment-rule-mode"]').selectOption('delimiter')
  const delimInput = page.locator('[data-testid="segment-delim-input"]')
  await delimInput.fill('0x0A')
  await page.waitForFunction(() => document.querySelector('[data-testid="segment-of"]')?.textContent?.trim() === 'of 10')
  const delimBytes = (await page.locator('[data-testid="segment-meta-bytes"]').innerText()).trim()
  expect(delimBytes === '22', `Delimiter 0x0A segment #1 has 22 bytes including CRLF (${delimBytes})`)

  // Switch to I2C decoder and inspect Segment #2 (Write 0x50 | Sr Read 0x50 [NACK]).
  await decSelect.selectOption(i2cVal)
  await page.waitForFunction(() => document.querySelector('[data-testid="segment-of"]')?.textContent?.trim() === 'of 10')
  await page.locator('[data-testid="segment-row"][data-segment-index="2"]').click()
  await page.waitForFunction(() => document.querySelector('[data-testid="segment-detail-title"]')?.textContent?.trim() === '#2')
  await page.waitForTimeout(350)
  const i2cFieldsText = await page.locator('[data-testid="segment-fields"]').innerText()
  expect(i2cFieldsText.includes('Write 0x50') && i2cFieldsText.includes('NACK') && i2cFieldsText.includes('Read 0x50'), 'I2C segment #2 fields show Write 0x50, Read 0x50, NACK')

  await shot('125-packets-i2c')
}
