// 64-channel rendering, scrolling, and trigger popover check:
// node scripts/ui.mjs scripts/checks/channels-64.mjs
import { writeFileSync, unlinkSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { openFileViaUi, waitForAppReady } from './novel_features/helpers.mjs'

function make64ChannelVcd() {
  const lines = [
    '$version Edgewise-64ch-Test $end',
    '$timescale 1 us $end',
    '$scope module top $end'
  ]
  const id = (i) => String.fromCharCode(33 + i)
  for (let i = 0; i < 64; i++) {
    lines.push(`$var wire 1 ${id(i)} CH${i} $end`)
  }
  lines.push('$upscope $end', '$enddefinitions $end')
  lines.push('#0')
  for (let i = 0; i < 64; i++) lines.push(`0${id(i)}`)
  // Emit staggered square waves across all 64 channels over 2000 us.
  for (let t = 20; t <= 2000; t += 20) {
    lines.push(`#${t}`)
    const step = t / 20
    for (let i = 0; i < 64; i++) {
      const period = (i % 7) + 1
      if (step % period === 0) {
        const val = Math.floor(step / period) % 2
        lines.push(`${val}${id(i)}`)
      }
    }
  }
  lines.push('#2100')
  return lines.join('\n') + '\n'
}

export default async ({ page, app, shot }) => {
  await waitForAppReady(page)
  const vcdPath = join(tmpdir(), `edgewise-64ch-${Date.now()}.vcd`)
  writeFileSync(vcdPath, make64ChannelVcd(), 'utf8')
  try {
    await openFileViaUi(page, app, vcdPath)
    await page.waitForTimeout(300)

    const count = await page.locator('.ch-label').count()
    if (count !== 64) throw new Error(`Expected 64 channel labels, got ${count}`)

    const status = await page.evaluate(() => window.edgewise.call('status'))
    if (status.channels !== 64) throw new Error(`Expected status.channels === 64, got ${status.channels}`)

    // Verify D0 is visible at top and canvas has drawn waveforms.
    const firstIdx = (await page.locator('.ch-label .ch-index').first().innerText()).trim()
    if (firstIdx !== 'D0') throw new Error(`Expected first channel D0, got ${firstIdx}`)

    const snapTop = await page.evaluate(() => {
      const cv = document.querySelector('.plot canvas')
      return cv ? cv.toDataURL() : ''
    })

    // Scroll gutter to the bottom and verify D63 is rendered and canvas updates.
    await page.evaluate(() => {
      const g = document.querySelector('.gutter')
      if (!g) throw new Error('missing .gutter')
      g.scrollTop = g.scrollHeight
    })
    await page.waitForTimeout(250)

    const lastIdx = (await page.locator('.ch-label .ch-index').last().innerText()).trim()
    if (lastIdx !== 'D63') throw new Error(`Expected last channel D63, got ${lastIdx}`)
    const lastBox = await page.locator('.ch-label').last().boundingBox()
    const gutterBox = await page.locator('.gutter').boundingBox()
    if (!lastBox || !gutterBox || lastBox.y + lastBox.height > gutterBox.y + gutterBox.height + 2) {
      throw new Error(`D63 not scrolled into gutter viewport: ${JSON.stringify({ lastBox, gutterBox })}`)
    }

    const snapBottom = await page.evaluate(() => {
      const cv = document.querySelector('.plot canvas')
      return cv ? cv.toDataURL() : ''
    })
    if (snapTop === snapBottom) throw new Error('Canvas did not repaint after scrolling to D63')
    await shot('channels-64-scrolled')

    // Open trigger popover, verify filter input works for 64 channels, set trigger on D63.
    await page.locator('.field.trigger .chip').click()
    const filter = page.locator('.trig-filter')
    await filter.waitFor({ state: 'visible' })
    await filter.fill('CH63')
    const rowsAfterFilter = await page.locator('.trig-row').count()
    if (rowsAfterFilter !== 1) throw new Error(`Expected 1 filtered trigger row for CH63, got ${rowsAfterFilter}`)
    await page.locator('.trig-row select').first().selectOption('rising')
    await shot('channels-64-trigger-popover')

    const chipText = (await page.locator('.field.trigger .chip').innerText()).trim()
    if (!chipText.includes('CH63') || !chipText.includes('↑')) {
      throw new Error(`Expected trigger chip to include CH63 ↑, got "${chipText}"`)
    }
    console.log('ok 64-channel load, scroll, render, and trigger popover verified')
  } finally {
    try {
      unlinkSync(vcdPath)
    } catch {}
  }
}
