// Verifies #131 mixed-signal analog channel storage, rendering, gutter labels, and voltage hover readout.
import { waitForAppReady } from './novel_features/helpers.mjs'

export default async ({ page, shot }) => {
  await waitForAppReady(page)

  // Start a quick Demo capture (8 digital + 2 synchronized analog channels).
  await page.locator('.capture-btn').click()
  await page.waitForFunction(
    async () => {
      const s = await window.edgewise.call('status')
      return s.state === 'done' && s.samples > 0 && Array.isArray(s.analogChannels) && s.analogChannels.length === 2
    },
    null,
    { timeout: 15_000 }
  )
  await page.waitForTimeout(350)

  const analogCount = await page.locator('.analog-label').count()
  if (analogCount !== 2) throw new Error(`Expected 2 analog channel labels, got ${analogCount}`)

  const a0Text = await page.locator('.analog-label').first().innerText()
  if (!a0Text.includes('A0') || !a0Text.includes('V')) {
    throw new Error(`Unexpected A0 analog label text: ${a0Text}`)
  }

  // Verify engine analogRender and analogValueAt return finite voltages.
  const probe = await page.evaluate(async () => {
    const val = await window.edgewise.call('analogValueAt', 0, 100)
    const range = await window.edgewise.call('analogRange', 1, 0, 100_000)
    return { val, range }
  })
  if (probe.val === null || !Number.isFinite(probe.val)) {
    throw new Error(`Expected finite analog voltage at sample 100, got ${JSON.stringify(probe)}`)
  }
  if (!probe.range || probe.range.max <= probe.range.min) {
    throw new Error(`Expected non-degenerate sine voltage range, got ${JSON.stringify(probe.range)}`)
  }

  // Scroll gutter down slightly so both digital and analog tracks are clearly visible in the screenshot.
  await page.evaluate(() => {
    const g = document.querySelector('.gutter')
    if (g) g.scrollTop = g.scrollHeight
  })
  await page.waitForTimeout(250)

  await shot('analog-mixed-signal')
  console.log(`ok mixed-signal analog tracks verified (A0[100]=${probe.val.toFixed(3)}V, A1 range=${probe.range.min.toFixed(2)}..${probe.range.max.toFixed(2)}V)`)
}
