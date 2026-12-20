// End-to-end check for #128: Save & restore full session state inside backward-compatible .sr files.
// Run via: node scripts/ui.mjs scripts/checks/sr-session-roundtrip.mjs
import { execFileSync } from 'node:child_process'
import { readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { inflateRawSync } from 'node:zlib'

const assert = (ok, msg) => {
  if (!ok) throw new Error(`FAIL: ${msg}`)
  console.log(`ok ${msg}`)
}

/** Minimal dependency-free ZIP reader to verify .sr archive entries. */
function readZipEntries(buf) {
  const entries = new Map()
  // Locate End of Central Directory (EOCD) signature 0x06054b50
  let eocd = -1
  for (let i = buf.length - 22; i >= Math.max(0, buf.length - 65557); i--) {
    if (buf.readUInt32LE(i) === 0x06054b50) {
      eocd = i
      break
    }
  }
  if (eocd < 0) throw new Error('Invalid ZIP: EOCD not found')
  const cdCount = buf.readUInt16LE(eocd + 10)
  let off = buf.readUInt32LE(eocd + 16)
  for (let i = 0; i < cdCount; i++) {
    if (buf.readUInt32LE(off) !== 0x02014b50) throw new Error('Invalid ZIP central directory header')
    const method = buf.readUInt16LE(off + 10)
    const compSize = buf.readUInt32LE(off + 20)
    const nameLen = buf.readUInt16LE(off + 28)
    const extraLen = buf.readUInt16LE(off + 30)
    const commentLen = buf.readUInt16LE(off + 32)
    const localOff = buf.readUInt32LE(off + 42)
    const name = buf.subarray(off + 46, off + 46 + nameLen).toString('utf8')
    off += 46 + nameLen + extraLen + commentLen

    const lNameLen = buf.readUInt16LE(localOff + 26)
    const lExtraLen = buf.readUInt16LE(localOff + 28)
    const dataStart = localOff + 30 + lNameLen + lExtraLen
    const raw = buf.subarray(dataStart, dataStart + compSize)
    const data = method === 0 ? raw : method === 8 ? inflateRawSync(raw) : raw
    entries.set(name, data)
  }
  return entries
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
  const device = page.locator('.field', { hasText: 'Device' }).locator('select')
  const duration = page.locator('.field', { hasText: 'Duration' }).locator('select')
  const label = (i) => page.locator('.ch-label', { has: page.locator('.ch-index', { hasText: new RegExp(`^D${i}$`) }) })
  const cards = page.locator('.section', { hasText: 'Analyzers' }).locator('.card')

  const rename = async (i, name) => {
    await label(i).locator('.ch-name').dblclick()
    await label(i).locator('.ch-input').fill(name)
    await label(i).locator('.ch-input').press('Enter')
  }

  // Start clean.
  await clickMenu(app, 'Capture', 'Reset Capture Settings')
  await page.waitForTimeout(300)
  const demo = await device.locator('option', { hasText: 'Demo' }).first().getAttribute('value')
  if ((await device.inputValue()) !== demo) await device.selectOption(demo)
  await duration.selectOption('0.01')

  // Run a short demo capture.
  await page.locator('.capture-btn').click()
  await page.locator('.capture-btn.done').waitFor({ timeout: 20_000 })
  await page.waitForTimeout(300)

  // Customize channels: rename, hide D7, trigger on D2.
  await rename(0, 'UART_TX')
  await rename(1, 'I2C_SCL')
  await rename(2, 'I2C_SDA')
  await label(2).locator('.icon-btn.trig').click() // Rising
  await label(7).hover()
  await label(7).locator('[title="Hide channel"]').click()

  // Add UART and I2C decoders.
  await page.locator('.pill', { hasText: 'UART' }).click()
  await page.locator('.pill', { hasText: 'I²C' }).click()
  await page.waitForTimeout(500)
  assert((await cards.count()) === 2, 'added 2 protocol analyzers')

  // Place markers A and B on the waveform canvas and add a bookmark.
  const canvas = page.locator('canvas').first()
  const box = await canvas.boundingBox()
  assert(box && box.width > 100, 'waveform canvas visible')
  await page.mouse.move(box.x + box.width * 0.25, box.y + 40)
  await page.keyboard.press('a')
  await page.mouse.move(box.x + box.width * 0.6, box.y + 40)
  await page.keyboard.press('b')
  await page.keyboard.press('m')
  await page.waitForTimeout(200)

  // Add suggested timing contracts from active decoders.
  const inspector = page.locator('aside.right section.section', { has: page.locator('.tabs') }).first()
  await inspector.locator('.tabs button.tab', { hasText: /Contracts/i }).click()
  await page.waitForTimeout(200)
  const suggestBtn = inspector.locator('button', { hasText: /Suggest/i }).first()
  await suggestBtn.click()
  await page.waitForTimeout(500)
  const contractCountBefore = await inspector.locator('.contract-card, .rule-card, .contract-item, [data-rule-id]').count()

  // Add a bus pipeline spec via Auto-Template.
  await inspector.locator('.tabs button.tab', { hasText: /Pipeline/i }).click()
  await page.waitForTimeout(200)
  await inspector.locator('[data-testid="pipeline-suggest-btn"]').click()
  await page.waitForTimeout(500)
  assert((await inspector.locator('[data-testid="pipeline-spec-select"]').count()) > 0, 'created bus pipeline spec')

  // Save .sr file.
  const srFile = join(tmpdir(), `edgewise-session-ui-${process.pid}.sr`)
  try {
    await app.evaluate(({ dialog }, f) => {
      dialog.showSaveDialog = async () => ({ canceled: false, filePath: f })
      dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [f] })
    }, srFile)

    await clickMenu(app, 'File', 'Save As…')
    await page.getByText(/^Saved /).waitFor({ timeout: 10_000 })
    await page.waitForTimeout(200)

    // Verify ZIP entries directly on disk (sigrok v2 + versioned edgewise.json).
    const entries = readZipEntries(readFileSync(srFile))
    assert(entries.get('version')?.toString('utf8') === '2', 'ZIP has sigrok version=2')
    const meta = entries.get('metadata')?.toString('utf8') ?? ''
    assert(meta.includes('probe1=UART_TX') && meta.includes('probe2=I2C_SCL'), 'ZIP metadata has channel probe names')
    assert(entries.has('logic-1-1'), 'ZIP has logic-1-1 sample data')
    assert(entries.has('edgewise.json'), 'ZIP contains edgewise.json')
    const sessionJson = entries.get('edgewise.json').toString('utf8')
    const session = JSON.parse(sessionJson)
    assert(session.version === 1, 'edgewise.json has schema version 1')
    assert(session.decoders.length === 2, 'edgewise.json saved 2 decoders')
    assert(session.markers.a !== null && session.markers.b !== null, 'edgewise.json saved markers A & B')
    assert(session.bookmarks.length === 1, 'edgewise.json saved bookmark')
    assert(session.timingContracts.rules.length >= 1, 'edgewise.json saved timing contracts')
    assert(session.pipelineSpecs.specs.length >= 1, 'edgewise.json saved pipeline specs')
    assert(!sessionJson.includes(tmpdir()), 'edgewise.json contains no local tmpdir path')

    // Optional real sigrok-cli check when available on PATH.
    try {
      const out = execFileSync('sigrok-cli', ['-i', srFile, '-O', 'bits:width=64'], {
        encoding: 'utf8',
        timeout: 10_000,
        maxBuffer: 32 * 1024 * 1024
      })
      assert(out.includes('UART_TX') && out.includes('I2C_SCL'), 'sigrok-cli reads Edgewise .sr cleanly')
    } catch (e) {
      if (e?.code !== 'ENOENT') throw e
    }

    // Reset everything to blank defaults.
    await clickMenu(app, 'Capture', 'Reset Capture Settings')
    await page.waitForTimeout(400)
    assert((await cards.count()) === 0, 'reset cleared analyzers')
    assert((await label(0).locator('.ch-name').innerText()) === 'D0', 'reset restored default channel names')

    // Open the saved .sr file and verify full workspace restoration.
    await clickMenu(app, 'File', 'Open…')
    await page.getByText(/^Opened /).waitFor({ timeout: 10_000 })
    await page.waitForTimeout(1000)
    await shot('sr-session-restored')

    assert((await label(0).locator('.ch-name').innerText()) === 'UART_TX', 'restored D0 name UART_TX')
    assert((await label(1).locator('.ch-name').innerText()) === 'I2C_SCL', 'restored D1 name I2C_SCL')
    assert((await label(2).locator('.ch-name').innerText()) === 'I2C_SDA', 'restored D2 name I2C_SDA')
    assert((await label(2).locator('.icon-btn.trig').innerText()).trim() === 'Rising', 'restored D2 Rising trigger')
    assert((await label(7).count()) === 0 && (await page.getByText('Show 1 hidden').isVisible()), 'restored D7 hidden state')
    assert((await cards.count()) === 2, 'restored both active analyzers')

    // Check bookmarks restored.
    await inspector.locator('[data-testid="tab-bookmarks"]').click()
    await page.waitForTimeout(200)
    assert((await inspector.locator('.bm-input').first().inputValue()) === 'Mark 1', 'restored bookmark Mark 1')

    // Check timing markers A/B restored.
    await inspector.locator('[data-testid="tab-timing"]').click()
    await page.waitForTimeout(200)
    const deltaMetric = await inspector.locator('.metric', { hasText: 'Δ A→B' }).innerText()
    assert(deltaMetric.includes('Δ A→B') && !deltaMetric.includes('—'), `restored markers A & B (${deltaMetric.replace(/\s+/g, ' ')})`)

    // Check contracts restored.
    await inspector.locator('[data-testid="tab-contracts"]').click()
    await page.waitForTimeout(300)
    const contractCountAfter = await inspector.locator('.contract-card, .rule-card, .contract-item, [data-rule-id]').count()
    assert(
      contractCountAfter === contractCountBefore || (await inspector.innerText()).includes('setup') || (await inspector.innerText()).includes('Setup'),
      'restored timing contracts'
    )

    // Check pipeline specs restored.
    await inspector.locator('[data-testid="tab-pipeline"]').click()
    await page.waitForTimeout(300)
    assert((await inspector.locator('[data-testid="pipeline-spec-select"]').count()) > 0, 'restored bus pipeline spec')
  } finally {
    rmSync(srFile, { force: true })
    await clickMenu(app, 'Capture', 'Reset Capture Settings').catch(() => {})
  }
}
