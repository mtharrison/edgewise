// Desktop drag-and-drop capture opening (issue #199):
// node scripts/ui.mjs scripts/checks/drag-drop-capture.mjs
//
// Exercises the real Electron Chromium drag/drop pipeline (including
// webUtils.getPathForFile) via CDP Input.dispatchDragEvent:
// 1. Dragging a .vcd file over .plot displays the drop overlay ("Drop capture to open").
// 2. Dropping the .vcd hides the overlay and loads the capture (spi_clk, spi_mosi).
// 3. Dropping a .csv directly onto the channel gutter opens the CSV without reordering tracks.
// 4. Dropping an unsupported .txt shows an error toast, keeps the loaded capture, and never navigates.
// 5. Dragging ch:0 onto ch:1 in the gutter reorders channels without showing the file-drop overlay.
import { rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const expect = (ok, what) => {
  if (!ok) throw new Error(what)
  console.log(`ok ${what}`)
}

async function dispatchFileDrag(cdp, type, x, y, files) {
  await cdp.send('Input.dispatchDragEvent', {
    type,
    x,
    y,
    data: {
      items: [],
      files,
      dragOperationsMask: 1
    }
  })
}

export default async ({ page, shot }) => {
  const pid = process.pid
  const tmpVcd = join(tmpdir(), `edgewise-dnd-${pid}.vcd`)
  const tmpCsv = join(tmpdir(), `edgewise-dnd-${pid}.csv`)
  const tmpTxt = join(tmpdir(), `edgewise-dnd-${pid}.txt`)

  const vcdContent = [
    '$timescale 1ns $end',
    '$scope module tb $end',
    '$var wire 1 ! spi_clk $end',
    '$var wire 1 " spi_mosi $end',
    '$upscope $end',
    '$enddefinitions $end',
    '#0',
    '0!',
    '1"',
    '#50',
    '1!',
    '#100',
    '0!',
    '0"',
    '#150',
    '1!',
    '#200',
    '0!',
    '1"',
    ''
  ].join('\n')

  const csvContent = [
    'Time [s],uart_tx,spi_cs',
    '0.000000000,1,1',
    '0.000001000,0,0',
    '0.000003000,1,0',
    '0.000006000,1,1',
    ''
  ].join('\n')

  writeFileSync(tmpVcd, vcdContent, 'utf8')
  writeFileSync(tmpCsv, csvContent, 'utf8')
  writeFileSync(tmpTxt, 'not a capture file\n', 'utf8')

  const cdp = await page.context().newCDPSession(page)
  const initialUrl = page.url()

  try {
    await page.waitForSelector('.plot')
    const plotBox = await page.locator('.plot').boundingBox()
    const plotX = Math.round(plotBox.x + plotBox.width * 0.5)
    const plotY = Math.round(plotBox.y + plotBox.height * 0.5)

    // 1. Drag VCD over the plot -> overlay visible.
    await dispatchFileDrag(cdp, 'dragEnter', plotX, plotY, [tmpVcd])
    await dispatchFileDrag(cdp, 'dragOver', plotX, plotY, [tmpVcd])
    const overlay = page.locator('[data-testid="file-drop-overlay"]')
    await overlay.waitFor({ state: 'visible' })
    const overlayText = await overlay.innerText()
    expect(overlayText.includes('Drop capture to open'), `drop overlay shows desktop copy (got: ${overlayText.replace(/\s+/g, ' ')})`)
    await shot('drag-drop-overlay')

    // 2. Drop VCD -> overlay hides and spi_clk / spi_mosi load.
    await dispatchFileDrag(cdp, 'drop', plotX, plotY, [tmpVcd])
    await overlay.waitFor({ state: 'hidden' })
    await page.waitForFunction(
      () => {
        const text = document.body.textContent || ''
        return text.includes('spi_clk') && text.includes('spi_mosi')
      },
      null,
      { timeout: 10_000 }
    )
    const statusText = await page.locator('.statusbar').innerText()
    expect(statusText.trim().length > 0, `status bar updated after VCD drop (${statusText.trim()})`)
    await page.waitForTimeout(250)
    await shot('drag-drop-opened')
    expect(true, 'dropped .vcd loaded spi_clk and spi_mosi')

    // 3. Drop CSV directly onto a channel label in the gutter -> loads CSV cleanly.
    const ch0Box = await page.locator('.ch-label[data-track-key="ch:0"]').boundingBox()
    const gutterX = Math.round(ch0Box.x + ch0Box.width * 0.5)
    const gutterY = Math.round(ch0Box.y + ch0Box.height * 0.5)
    await dispatchFileDrag(cdp, 'dragEnter', gutterX, gutterY, [tmpCsv])
    await dispatchFileDrag(cdp, 'dragOver', gutterX, gutterY, [tmpCsv])
    await overlay.waitFor({ state: 'visible' })
    await dispatchFileDrag(cdp, 'drop', gutterX, gutterY, [tmpCsv])
    await overlay.waitFor({ state: 'hidden' })
    await page.waitForFunction(
      () => {
        const text = document.body.textContent || ''
        return text.includes('uart_tx') && text.includes('spi_cs')
      },
      null,
      { timeout: 10_000 }
    )
    const y0 = (await page.locator('.ch-label[data-track-key="ch:0"]').boundingBox()).y
    const y1 = (await page.locator('.ch-label[data-track-key="ch:1"]').boundingBox()).y
    expect(y0 < y1, 'dropping CSV over gutter did not reorder tracks')

    // 4. Drop unsupported .txt -> toast error, capture preserved, URL unchanged.
    await dispatchFileDrag(cdp, 'dragEnter', plotX, plotY, [tmpTxt])
    await dispatchFileDrag(cdp, 'dragOver', plotX, plotY, [tmpTxt])
    await dispatchFileDrag(cdp, 'drop', plotX, plotY, [tmpTxt])
    await overlay.waitFor({ state: 'hidden' })
    await page.waitForFunction(
      () => (document.querySelector('.toast')?.textContent || '').includes('Unsupported file'),
      null,
      { timeout: 5_000 }
    )
    const stillHasCsv = await page.evaluate(() => {
      const text = document.body.textContent || ''
      return text.includes('uart_tx') && text.includes('spi_cs')
    })
    expect(stillHasCsv, 'unsupported file drop preserved open CSV capture')
    expect(page.url() === initialUrl, `unsupported file drop did not navigate away (url=${page.url()})`)

    // 5. Internal track drag-to-reorder must not trigger the file-drop overlay.
    await page.evaluate(() => {
      window.__sawFileDropOverlay = false
      const obs = new MutationObserver(() => {
        if (document.querySelector('[data-testid="file-drop-overlay"]')) window.__sawFileDropOverlay = true
      })
      obs.observe(document.body, { childList: true, subtree: true })
      window.__dragOverlayObserver = obs
    })
    await page.locator('.ch-label[data-track-key="ch:0"]').dragTo(page.locator('.ch-label[data-track-key="ch:1"]'))
    await page.waitForTimeout(200)
    const sawOverlay = await page.evaluate(() => {
      window.__dragOverlayObserver?.disconnect()
      return Boolean(window.__sawFileDropOverlay)
    })
    expect(!sawOverlay, 'internal track drag did not show file-drop overlay')
    const y0After = (await page.locator('.ch-label[data-track-key="ch:0"]').boundingBox()).y
    const y1After = (await page.locator('.ch-label[data-track-key="ch:1"]').boundingBox()).y
    expect(y0After > y1After, `internal track drag reordered ch:0 below ch:1 (y0=${y0After}, y1=${y1After})`)
  } finally {
    await cdp.detach().catch(() => {})
    rmSync(tmpVcd, { force: true })
    rmSync(tmpCsv, { force: true })
    rmSync(tmpTxt, { force: true })
  }
}
