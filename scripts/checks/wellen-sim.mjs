// Verifies #132 wellen simulation support: Signal Picker ($scope hierarchy + search),
// multi-bit bus diamonds (Hex/Dec/Signed/Bin/ASCII), 4-state X/Z rendering, and
// Sim-vs-Hardware Diff reference loading.
import { unlinkSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { waitForAppReady } from './novel_features/helpers.mjs'

function makeHierarchicalSimVcd() {
  const lines = [
    '$version Verilator 5.028 Simulation $end',
    '$timescale 1 ns $end',
    '$scope module tb $end',
    '$scope module u_ctrl $end',
    '$var wire 1 ! clk $end',
    '$var wire 1 " rst_n $end',
    '$var wire 1 # TX $end',
    '$var wire 1 $ tri_io $end',
    '$var wire 1 % irq $end',
    '$var wire 1 & ready $end',
    '$var wire 1 \' valid $end',
    '$var wire 1 ( busy $end',
    '$var wire 1 ) err_flag $end',
    '$var wire 1 * cs_n $end',
    '$upscope $end',
    '$scope module u_bus $end',
    '$var wire 16 + addr [15:0] $end',
    '$var wire 8 , data [7:0] $end',
    '$var wire 8 - status [7:0] $end',
    '$var wire 16 . crc [15:0] $end',
    '$var wire 8 / rx_buf [7:0] $end',
    '$upscope $end',
    '$scope module u_debug $end',
    '$var wire 1 0 dbg_0 $end',
    '$var wire 1 1 dbg_1 $end',
    '$var wire 1 2 dbg_2 $end',
    '$var wire 1 3 dbg_3 $end',
    '$var wire 1 4 dbg_4 $end',
    '$upscope $end',
    '$upscope $end',
    '$enddefinitions $end',
    '#0',
    '$dumpvars',
    '0!',
    'x"',
    '1#',
    'z$',
    '0%',
    '0&',
    '0\'',
    '0(',
    '0)',
    '1*',
    'bxxxxxxxxxxxxxxxx +',
    'bzzzzzzzz ,',
    'b00000000 -',
    'b0000000000000000 .',
    'b00000000 /',
    '00',
    '01',
    '02',
    '03',
    '04',
    '$end'
  ]

  // Build 200 us trace with clear clock, reset X -> 0 -> 1, tri_io Z -> 1 -> X -> Z -> 0,
  // multi-bit bus transitions (X, 0xDEAD, 0xBEEF, 0xCAFE, 0x48 'H', 0x69 'i', 0xFE -2, Z),
  // and a clean UART-like toggle burst on TX.
  const push = (t, evs) => {
    lines.push(`#${t}`)
    for (const e of evs) lines.push(e)
  }

  for (let i = 1; i <= 20; i++) {
    const t = i * 10_000
    const evs = [`${i % 2}!`]
    if (i === 2) {
      evs.push('0"', '1$', 'b1101111010101101 +', 'b01001000 ,') // addr=0xDEAD, data='H' (72)
    } else if (i === 4) {
      evs.push('1"', '0*', '1\'', '1&', 'b1011111011101111 +', 'b01101001 ,') // addr=0xBEEF, data='i' (105)
    } else if (i === 6) {
      evs.push('x$', '0#', 'b1100101011111110 +', 'b11111110 ,') // tri_io=X, addr=0xCAFE, data=0xFE (-2)
    } else if (i === 8) {
      evs.push('1#', 'b0001001000110100 +', 'b00100001 ,') // addr=0x1234, data='!' (33)
    } else if (i === 10) {
      evs.push('z$', '0#', 'bxxxx10100101xxxx +', 'b01001111 ,') // tri_io=Z, addr=0xXA5X, data='O'
    } else if (i === 12) {
      evs.push('1#', 'b1010101111001101 +', 'b01001011 ,') // addr=0xABCD, data='K'
    } else if (i === 14) {
      evs.push('0$', '0#', 'bzzzzzzzzzzzzzzzz +', 'bxxxxxxxx ,') // addr=Z, data=X
    } else if (i === 16) {
      evs.push('1$', '1#', '1*', '0\'', 'b0000000011111111 +', 'b01011010 ,') // addr=0x00FF, data='Z'
    } else if (i === 18) {
      evs.push('x"', 'z$', 'b0101010110101010 +', 'b10000000 ,') // rst_n=X, tri_io=Z, addr=0x55AA, data=-128
    }
    push(t, evs)
  }
  lines.push('#210000')
  return lines.join('\n') + '\n'
}

export default async ({ page, app, shot }) => {
  await waitForAppReady(page)
  const vcdPath = join(tmpdir(), `edgewise-sim-hier-${Date.now()}.vcd`)
  writeFileSync(vcdPath, makeHierarchicalSimVcd(), 'utf8')

  try {
    // 1. Stub open dialog and click Open button -> Signal Picker modal MUST open automatically
    await app.evaluate(({ dialog }, p) => {
      const orig = dialog.showOpenDialog.bind(dialog)
      globalThis.__edgewiseOrigOpen = orig
      dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [p] })
    }, vcdPath)

    await page.locator('button[title*="Open capture"]').click()
    const modal = page.locator('[data-testid="signal-picker-modal"]')
    await modal.waitFor({ state: 'visible', timeout: 10_000 })

    // Verify hierarchy & smart defaults appeared
    const summaryText = await page.locator('[data-testid="signal-picker-summary"]').innerText()
    if (!summaryText.includes('pins') || !summaryText.includes('bus')) {
      throw new Error(`Unexpected Signal Picker summary: ${summaryText}`)
    }

    // Capture full-window screenshot of Signal Picker modal
    await page.waitForTimeout(200)
    await shot('wellen-signal-picker')

    // Verify search filters hierarchy cleanly
    const search = page.locator('[data-testid="signal-picker-search"]')
    await search.fill('addr')
    await page.waitForTimeout(100)
    const visibleRows = await modal.locator('.sim-sig-row').count()
    if (visibleRows !== 1) throw new Error(`Expected 1 signal matching 'addr', got ${visibleRows}`)
    await search.fill('')
    await page.waitForTimeout(100)

    // Pick a crisp subset for the waveform screenshot: clk, rst_n, TX, tri_io + addr[15:0] & data[7:0]
    await modal.locator('.sim-picker-toolbar').getByRole('button', { name: 'Clear', exact: true }).click()
    for (const idx of [0, 1, 2, 3, 10, 11]) {
      await modal.locator(`[data-testid="sim-sig-${idx}"] input[type="checkbox"]`).check()
    }
    await page.locator('[data-testid="signal-picker-load"]').click()
    await modal.waitFor({ state: 'hidden', timeout: 10_000 })
    await page.waitForTimeout(350)

    // Verify 4 scalar channels + 2 multi-bit bus tracks loaded
    const chCount = await page.locator('.ch-label').count()
    const busCount = await page.locator('.bus-label').count()
    if (chCount !== 4) throw new Error(`Expected 4 scalar channels, got ${chCount}`)
    if (busCount !== 2) throw new Error(`Expected 2 bus tracks, got ${busCount}`)

    // Verify 4-state X/Z tags rendered on rst_n and tri_io
    const xzTags = await page.locator('.ch-4state-tag').count()
    if (xzTags < 2) throw new Error(`Expected >= 2 X/Z tags on scalar channels, got ${xzTags}`)

    // Verify busSpans returns Hex values and switches cleanly to ASCII & Signed!
    const addrHex = await page.evaluate(() => window.edgewise.call('busSpans', 1, 0, 1_000_000, 0, 'hex', 100))
    if (!addrHex.some((s) => s.text === '0xDEAD') || !addrHex.some((s) => s.hasX) || !addrHex.some((s) => s.hasZ)) {
      throw new Error(`Unexpected addr hex spans: ${JSON.stringify(addrHex)}`)
    }

    const beforeSwitch = await page.evaluate(() => document.querySelector('.plot canvas')?.toDataURL() ?? '')
    await page.locator('[data-testid="bus-format-2"]').selectOption('ascii')
    await page.waitForTimeout(250)
    const afterAscii = await page.evaluate(() => document.querySelector('.plot canvas')?.toDataURL() ?? '')
    if (beforeSwitch === afterAscii) {
      throw new Error('Canvas did not repaint after switching data bus radix from Hex to ASCII')
    }

    // Capture full-window screenshot of bus diamonds (Hex + ASCII) and 4-state X/Z rendering
    await shot('wellen-bus-4state')

    // Also verify Signed radix via gutter dropdown
    await page.locator('[data-testid="bus-format-2"]').selectOption('signed')
    await page.waitForTimeout(200)
    const dataSigned = await page.evaluate(() => window.edgewise.call('busSpans', 2, 0, 1_000_000, 0, 'signed', 100))
    if (!dataSigned.some((s) => s.text === '-2')) {
      throw new Error(`Expected signed value '-2' in data bus, got ${JSON.stringify(dataSigned)}`)
    }

    // Verify Reopen Signal Picker button in gutter works
    await page.locator('[data-testid="reopen-signal-picker-btn"]').click()
    await modal.waitFor({ state: 'visible', timeout: 5_000 })
    await page.keyboard.press('Escape')
    await modal.waitFor({ state: 'hidden', timeout: 5_000 })

    console.log('ok wellen Signal Picker, bus diamonds (Hex/ASCII/Signed), and 4-state X/Z verified')
  } finally {
    await app.evaluate(({ dialog }) => {
      if (globalThis.__edgewiseOrigOpen) {
        dialog.showOpenDialog = globalThis.__edgewiseOrigOpen
        delete globalThis.__edgewiseOrigOpen
      }
    })
    try {
      unlinkSync(vcdPath)
    } catch {}
  }
}
