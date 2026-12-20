// Restrained chrome, StatusBar deduplication, and Light/Dark/System themes (#119):
// node scripts/ui.mjs scripts/checks/theme-and-chrome.mjs
//
// Verifies:
// 1. Resting Dark & Light themes with restrained matte Start button (no gradient) and no AI Hints chip
// 2. Theme persistence across reload (Dark -> Light -> reload -> Light)
// 3. System theme live OS color-scheme tracking (prefers-color-scheme: dark/light)
// 4. Captured state with decoded UART/I²C/SPI/PWM pills, markers, and overview in both Light & Dark
// 5. StatusBar omits duplicated sample rate / duration and uses subtle muted Done completion icon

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

  await page.waitForFunction(() => !document.querySelector('button[title="Scanning for devices…"]'), null, { timeout: 15_000 })
  await clickMenu(app, 'Capture', 'Reset Capture Settings')

  // Start cleanly in Dark mode for resting Dark capture.
  const themeBtn = page.locator('button[aria-label="Theme"]')
  const selectTheme = async (label) => {
    await themeBtn.click()
    await page.locator('.theme-popover .theme-opt', { hasText: label }).click()
    await page.waitForTimeout(150)
  }

  await selectTheme('Dark')
  expect((await page.evaluate(() => document.documentElement.dataset.theme)) === 'dark', 'Dark theme active')

  const topbarText = await page.locator('.topbar').innerText()
  expect(!topbarText.includes('AI Hints'), 'TopBar has no AI Hints chip')
  const ctaBgImage = await page.locator('.capture-btn').evaluate((el) => getComputedStyle(el).backgroundImage)
  expect(ctaBgImage === 'none', `Start button uses solid restrained fill without gradient (${ctaBgImage})`)

  await shot('theme-dark-resting')

  // Switch to Light theme and capture resting Light state.
  await selectTheme('Light')
  expect((await page.evaluate(() => document.documentElement.dataset.theme)) === 'light', 'Light theme active')
  const lightBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor)
  expect(lightBg === 'rgb(255, 255, 255)', `Light theme uses crisp white background (${lightBg})`)
  await shot('theme-light-resting')

  // Reload and confirm Light theme persisted via localStorage.
  await page.reload()
  await page.waitForSelector('#root > *')
  await page.waitForFunction(() => !document.querySelector('button[title="Scanning for devices…"]'), null, { timeout: 15_000 })
  expect((await page.evaluate(() => document.documentElement.dataset.theme)) === 'light', 'Light theme persisted across reload')
  expect((await themeBtn.getAttribute('data-theme-mode')) === 'light', 'Theme button reports persisted Light mode')

  // Verify System theme tracks prefers-color-scheme live.
  await selectTheme('System')
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.waitForTimeout(150)
  expect((await page.evaluate(() => document.documentElement.dataset.theme)) === 'dark', 'System theme resolved to Dark under dark OS scheme')
  await page.emulateMedia({ colorScheme: 'light' })
  await page.waitForTimeout(150)
  expect((await page.evaluate(() => document.documentElement.dataset.theme)) === 'light', 'System theme resolved to Light under light OS scheme')
  await page.emulateMedia({ colorScheme: 'no-preference' })

  // Capture from Demo device in Light theme with Auto-Detected decoders & markers.
  await selectTheme('Light')
  const device = page.locator('.field', { hasText: 'Device' }).locator('select')
  const demo = await device.locator('option', { hasText: 'Demo' }).first().getAttribute('value')
  if ((await device.inputValue()) !== demo) await device.selectOption(demo)
  await page.locator('.field', { hasText: 'Duration' }).locator('select').selectOption({ value: '0.1' })

  await page.locator('.capture-btn').click()
  await page.waitForFunction(() => document.querySelector('.capture-btn')?.classList.contains('busy'))
  await page.waitForFunction(() => !document.querySelector('.capture-btn')?.classList.contains('busy'), null, { timeout: 20_000 })
  await page.waitForTimeout(300)

  // Verify StatusBar deduplication & subtle Done state.
  const barText = (await page.locator('.statusbar').innerText()).replace(/\s+/g, ' ').trim()
  console.log('statusbar after capture:', barText)
  expect(barText.includes('Done'), `StatusBar shows Done (${barText})`)
  expect(barText.includes('samples') && barText.includes('/ div'), `StatusBar keeps sample count and time/div (${barText})`)
  expect(!barText.includes('MS/s') && !barText.includes('@ '), `StatusBar omits redundant sample rate (${barText})`)
  expect(!barText.includes('100 ms'), `StatusBar omits redundant duration (${barText})`)
  expect((await page.locator('.statusbar .state-done-icon').count()) === 1, 'StatusBar uses subtle muted checkmark for Done')
  expect((await page.locator('.statusbar .state-dot.done').count()) === 0, 'StatusBar removed bright green Done dot')

  // Auto-detect protocols and frame the UART burst for rich waveform/pill contrast check.
  await page.locator('.section', { hasText: 'Analyzers' }).locator('.pill.accent', { hasText: 'Auto' }).click()
  await page.waitForSelector('.detect-panel .detect-item', { timeout: 10_000 })
  await page.locator('.detect-panel .pill.accent', { hasText: 'Add all' }).click()
  await page.waitForTimeout(400)
  await page.waitForFunction(() => !document.querySelector('.statusbar .spinner'), null, { timeout: 15_000 })
  await page.locator('.detect-panel button[title="Dismiss"]').click()

  const decodedSelect = page.locator('.section', { hasText: 'Decoded data' }).locator('select')
  const uartOpt = await decodedSelect.locator('option', { hasText: 'UART' }).first().getAttribute('value')
  await decodedSelect.selectOption(uartOpt)
  await page.locator('button[title="Console / Terminal view"]').click()
  await page.waitForSelector('.terminal .term-line', { timeout: 10_000 })
  await page.locator('.terminal .term-line').first().click()
  await page.waitForTimeout(650)
  await page.locator('button[title="Table view"]').click()
  await page.waitForTimeout(200)

  // Drop markers A and B in view to confirm marker & ruler contrast in both themes.
  const plot = await page.locator('.plot').boundingBox()
  await page.mouse.click(plot.x + plot.width * 0.25, plot.y + 16)
  await page.mouse.click(plot.x + plot.width * 0.68, plot.y + 16)
  await page.waitForTimeout(180)

  await shot('theme-light-captured')

  // Switch back to Dark via Command Palette and capture matching Dark captured state.
  await page.evaluate(() => document.activeElement?.blur())
  await page.keyboard.press(`${mod}+k`)
  await page.waitForSelector('.palette-input')
  await page.locator('.palette-input').fill('Theme: Dark')
  await page.keyboard.press('Enter')
  await page.waitForTimeout(250)
  expect((await page.evaluate(() => document.documentElement.dataset.theme)) === 'dark', 'Command Palette switched to Dark theme')

  await shot('theme-dark-captured')

  await clickMenu(app, 'Capture', 'Reset Capture Settings')
  console.log('ALL #119 CHECKS PASSED!')
}
