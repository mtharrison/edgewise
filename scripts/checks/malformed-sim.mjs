// Opening a damaged simulation file, or loading one as the Diff reference, must show an error and
// keep the current capture. The simulation reader panics on these, which used to close the app.
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { assert, callEngine, waitForAppReady } from './novel_features/helpers.mjs'

const vcd = (value) =>
  `$timescale 1 ns $end\n$scope module top $end\n$var wire 4 ! d $end\n$upscope $end\n$enddefinitions $end\n#0\n${value} !\n#100\n${value} !\n`

// Sections: a 329-byte header, then a geometry section claiming 2^56 bytes of data.
function fst() {
  const header = Buffer.alloc(330)
  header.writeBigUInt64BE(329n, 1)
  header.writeDoubleLE(Math.E, 25)
  const geometry = Buffer.alloc(35)
  geometry[0] = 3
  geometry.writeBigUInt64BE(34n, 1)
  geometry.writeBigUInt64BE(1n << 56n, 9)
  geometry.writeBigUInt64BE(1n, 17)
  return Buffer.concat([header, geometry])
}

export default async ({ page, app, shot }) => {
  await waitForAppReady(page)
  const dir = mkdtempSync(join(tmpdir(), 'edgewise-malformed-'))
  const files = [
    ['wide-value.vcd', vcd('b10101010')],
    ['real-value.vcd', vcd('r1.5')],
    ['huge-size.fst', fst()]
  ]
  try {
    await page.keyboard.press('Space')
    await page.waitForFunction(async () => (await window.edgewise.call('status')).samples > 0)
    await page.keyboard.press('Space')
    await page.waitForFunction(async () => (await window.edgewise.call('status')).state !== 'running')
    const { samples } = await callEngine(page, 'status')

    const check = async (name, how) => {
      const toast = page.locator('.toast', { hasText: name })
      await toast.waitFor({ state: 'visible' })
      const text = await toast.innerText()
      assert(/^Opening .*: the file is damaged/.test(text), `${how} ${name} shows an error: ${text.split(': ').pop()}`)
      assert((await callEngine(page, 'status')).samples === samples, `${how} ${name} keeps the ${samples} captured samples`)
    }

    for (const [name, data] of files) {
      const path = join(dir, name)
      writeFileSync(path, data)
      await app.evaluate(({ dialog }, p) => {
        globalThis.__edgewiseOrigOpen ??= dialog.showOpenDialog
        dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [p] })
      }, path)
      await page.locator('button[title*="Open capture"]').click()
      await check(name, 'opening')
    }
    await shot('malformed-sim')

    await page.getByRole('tab', { name: 'Diff', exact: true }).click()
    const [name] = files[0]
    await app.evaluate(({ dialog }, p) => {
      dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [p] })
    }, join(dir, name))
    await page.locator('[data-testid="diff-load-btn"]').click()
    await check(name, 'loading as reference')
    assert((await callEngine(page, 'referenceStatus')) == null, 'no reference was set')
  } finally {
    await app.evaluate(({ dialog }) => {
      if (globalThis.__edgewiseOrigOpen) dialog.showOpenDialog = globalThis.__edgewiseOrigOpen
      delete globalThis.__edgewiseOrigOpen
    })
    rmSync(dir, { recursive: true, force: true })
  }
}
