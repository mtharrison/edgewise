// Unified Markers & Bookmarks with 4+ measurement markers (issue #122):
// node scripts/ui.mjs scripts/checks/unified-markers.mjs
//
// Captures a 0.1 s demo trace with a rising trigger on D0, then verifies:
// 1. Inspector unifies Markers & Marks into a single Markers tab (no separate Marks tab).
// 2. Placing 4+ markers (A, B, C, D on the ruler + E via M shortcut) shows all
//    markers in the compact scrollable list with trigger-relative timestamps.
// 3. Pairwise consecutive deltas (A->B, B->C, C->D, D->E) display Δ and 1/Δ.
// 4. Renaming a marker inline updates its name; dragging a marker on the ruler
//    updates its timestamp; clicking a marker row glides the waveform to it.
// 5. Selecting a custom pair (B -> D) updates the active delta readout, Range
//    Stats scope ("Markers B → D"), and Timing Contracts scope ("B → D").
// 6. Deleting an individual marker removes it cleanly and updates pairwise deltas.

const expect = (ok, what) => {
  if (!ok) throw new Error(`FAIL: ${what}`)
  console.log(`ok ${what}`)
}

const UNITS = { s: 1, ms: 1e-3, µs: 1e-6, us: 1e-6, ns: 1e-9, ps: 1e-12 }
const parseTime = (text) => {
  const m = text.trim().match(/^(-?[\d.]+)\s*(\S+)$/)
  if (!m || !(m[2] in UNITS)) throw new Error(`cannot parse time "${text}"`)
  return Number(m[1]) * UNITS[m[2]]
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

  // Set Rising trigger on D0 so trigger-relative timestamps are exercised.
  const d0Trig = page.locator('.ch-label[data-track-key="ch:0"] .trig')
  await d0Trig.click()

  await page.locator('.capture-btn').click()
  await page.waitForFunction(() => document.querySelector('.capture-btn')?.classList.contains('busy'))
  await page.waitForFunction(() => !document.querySelector('.capture-btn')?.classList.contains('busy'), null, { timeout: 30_000 })
  await page.waitForTimeout(350)
  await page.evaluate(() => document.activeElement?.blur())
  await page.keyboard.press('f')
  await page.waitForTimeout(150)

  // 1. Verify Markers & Marks are unified (no Marks tab).
  const inspectorTabs = page.locator('.inspector-tabs .tab')
  expect((await inspectorTabs.count()) === 6, `Inspector has 6 unified tabs (got ${await inspectorTabs.count()})`)
  expect((await page.locator('.inspector-tabs .tab', { hasText: /^Marks$/ }).count()) === 0, 'No separate Marks tab exists')

  const plot = await page.locator('.plot').boundingBox()
  const rulerY = plot.y + 16
  const waveY = plot.y + plot.height * 0.45

  // 2. Place 4 markers on the ruler (A at 20%, B at 40%, C at 60%, D at 80%) + 5th marker E via M at 90%.
  await page.mouse.click(plot.x + plot.width * 0.2, rulerY)
  await page.mouse.click(plot.x + plot.width * 0.4, rulerY)
  await page.mouse.click(plot.x + plot.width * 0.6, rulerY)
  await page.mouse.click(plot.x + plot.width * 0.8, rulerY)
  await page.mouse.move(plot.x + plot.width * 0.9, waveY)
  await page.keyboard.press('m')
  await page.waitForTimeout(200)

  const rows = page.locator('.marker-row')
  expect((await rows.count()) === 5, `Markers list displays all 5 placed markers (got ${await rows.count()})`)

  // 3. Verify consecutive pairwise deltas (A->B, B->C, C->D, D->E) are all present with ~20 ms / ~10 ms intervals.
  const deltaRows = page.locator('.marker-delta-row')
  expect((await deltaRows.count()) === 4, `Displays 4 consecutive pairwise deltas (got ${await deltaRows.count()})`)
  const abText = await page.locator('.marker-delta-row[data-pair="A->B"]').innerText()
  const bcText = await page.locator('.marker-delta-row[data-pair="B->C"]').innerText()
  const cdText = await page.locator('.marker-delta-row[data-pair="C->D"]').innerText()
  expect(abText.includes('ms') && abText.includes('Hz'), `A->B delta shows time and 1/Δ (${abText.replace(/\s+/g, ' ')})`)
  expect(bcText.includes('ms') && bcText.includes('Hz'), `B->C delta shows time and 1/Δ (${bcText.replace(/\s+/g, ' ')})`)
  expect(cdText.includes('ms') && cdText.includes('Hz'), `C->D delta shows time and 1/Δ (${cdText.replace(/\s+/g, ' ')})`)

  // 4. Rename marker A inline to "Start" (via edit button) and marker B to "Burst" (via double-click).
  await page.locator('button[aria-label="Rename marker A"]').click()
  const nameA = page.locator('input[aria-label="Marker A name"]')
  await nameA.fill('Start')
  await nameA.press('Enter')
  await page.locator('.marker-row[data-marker-badge="B"] .marker-name').dblclick()
  const nameB = page.locator('input[aria-label="Marker B name"]')
  await nameB.fill('Burst')
  await nameB.press('Enter')
  await page.waitForTimeout(150)
  expect(
    (await page.locator('.marker-row[data-marker-badge="A"] .marker-name').innerText()).trim() === 'Start',
    'Marker A renamed inline to "Start"'
  )
  expect(
    (await page.locator('.marker-row[data-marker-badge="B"] .marker-name').innerText()).trim() === 'Burst',
    'Marker B renamed inline to "Burst"'
  )

  // 5. Re-fit full capture (dblclick glided to B) then drag marker D on ruler from 80% to 75%.
  await page.evaluate(() => document.activeElement?.blur())
  await page.keyboard.press('f')
  await page.waitForTimeout(150)
  const timeDBefore = parseTime(await page.locator('.marker-row[data-marker-badge="D"] .marker-time').innerText())
  await page.mouse.move(plot.x + plot.width * 0.8, rulerY)
  await page.mouse.down()
  await page.mouse.move(plot.x + plot.width * 0.75, rulerY, { steps: 6 })
  await page.mouse.up()
  await page.waitForTimeout(150)
  const timeDAfter = parseTime(await page.locator('.marker-row[data-marker-badge="D"] .marker-time').innerText())
  expect(timeDAfter < timeDBefore - 0.002, `Dragging marker D on ruler updated timestamp (${timeDBefore.toFixed(4)} -> ${timeDAfter.toFixed(4)} s)`)

  // 6. Select custom scope pair B -> D via scope dropdowns and verify active delta updates.
  const fromSel = page.locator('select[aria-label="Scope start marker"]')
  const toSel = page.locator('select[aria-label="Scope end marker"]')
  const bId = await page.locator('.marker-row[data-marker-badge="B"]').getAttribute('data-marker-id')
  const dId = await page.locator('.marker-row[data-marker-badge="D"]').getAttribute('data-marker-id')
  await fromSel.selectOption(bId)
  await toSel.selectOption(dId)
  await page.waitForTimeout(150)
  const activeDeltaText = (await page.locator('[data-testid="active-marker-delta"]').innerText()).replace(/\s+/g, ' ')
  expect(activeDeltaText.includes('B→D'), `Active delta reflects custom pair B→D (${activeDeltaText})`)
  await shot('122-multi-markers-inspector')

  // 7. Verify Stats tab & Contracts tab reflect selected marker pair B -> D.
  await page.locator('[data-testid="tab-stats"]').click()
  await page.waitForTimeout(200)
  const statsScope = (await page.locator('.scope-bar .scope-pill').innerText()).trim()
  expect(statsScope === 'Markers B → D', `Stats tab scoped to selected pair "Markers B → D" (got "${statsScope}")`)
  await shot('122-stats-selected-pair')

  await page.locator('[data-testid="tab-contracts"]').click()
  await page.waitForTimeout(150)
  const contractsScopeText = (await page.locator('[data-testid="contracts-scope-markers"]').innerText()).trim()
  expect(contractsScopeText === 'B → D', `Contracts tab marker scope button shows "B → D" (got "${contractsScopeText}")`)

  // 8. Return to Markers tab, zoom in and click marker row C to glide to it, then delete marker E.
  await page.locator('[data-testid="tab-timing"]').click()
  await page.waitForTimeout(120)
  await page.mouse.move(plot.x + plot.width * 0.2, waveY)
  for (let i = 0; i < 4; i++) await page.keyboard.press('+')
  await page.waitForTimeout(150)
  await page.locator('.marker-row[data-marker-badge="C"]').click()
  await page.waitForTimeout(650)
  const timeC = parseTime(await page.locator('.marker-row[data-marker-badge="C"] .marker-time').innerText())
  await page.mouse.move(plot.x + plot.width * 0.5, waveY)
  await page.waitForTimeout(100)
  const cursorMid = parseTime(await page.locator('.marker-cursor .mono').innerText())
  expect(Math.abs(cursorMid - timeC) < 0.001, `Clicking marker C glided viewport center to C (${cursorMid.toFixed(4)} vs ${timeC.toFixed(4)} s)`)

  await page.locator('button[aria-label="Delete marker E"]').click()
  await page.waitForTimeout(150)
  expect((await rows.count()) === 4, 'Deleting marker E leaves 4 markers')
  expect((await deltaRows.count()) === 3, 'Deleting marker E leaves 3 consecutive deltas (A->B, B->C, C->D)')
}
