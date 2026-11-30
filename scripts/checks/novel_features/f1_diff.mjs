import {
  assert,
  assertCanvasChanged,
  assertClose,
  callEngine,
  dropMarkerA,
  expectAsyncThrows,
  getChannelNames,
  getViewWindowSignature,
  normEnum,
  openFileViaUi,
  openInspectorTab,
  resetSettings,
  runAutoDetectAndAddAll,
  runCommandPalette,
  sampleCanvasState,
  selectDemoAndCapture,
  waitForCanvasSettled,
  withStubbedDialogs
} from './helpers.mjs'

async function resolveDiffAnchors(page, diffSec) {
  const optVals = await diffSec
    .locator('[data-testid="diff-anchor-select"] option, select option')
    .evaluateAll((els) => els.map((e) => ({ value: e.value, label: e.textContent?.trim() ?? '' })))
    .catch(() => [])
  const findOpt = (re, fallbacks) => {
    const m = optVals.find((o) => re.test(o.label) || re.test(o.value))
    return m ? [m.value] : fallbacks
  }
  const pickWorking = async (candidates, markerA, curChannels) => {
    let lastErr = null
    for (const c of candidates) {
      try {
        const res = await callEngine(page, 'computeDiff', c, markerA, 100, curChannels, false)
        if (res) return { anchor: c, report: res }
      } catch (e) {
        lastErr = e
      }
    }
    throw lastErr ?? new Error(`No DiffAnchor variant worked from ${candidates.join(', ')}`)
  }
  return {
    triggerCandidates: findOpt(/trigger/i, ['trigger', 'Trigger']),
    firstEdgeCandidates: findOpt(/first\s*edge/i, ['firstEdge', 'FirstEdge', 'first_edge', 'firstedge']),
    markerACandidates: findOpt(/marker\s*a/i, ['markerA', 'MarkerA', 'marker_a', 'markera']),
    pickWorking
  }
}

async function selectAnchorUi(diffSec, labelRe) {
  const selById = diffSec.locator('[data-testid="diff-anchor-select"]')
  const sel =
    (await selById.count()) > 0
      ? selById.first()
      : diffSec.locator('select').filter({ has: diffSec.locator('option', { hasText: labelRe }) }).first()
  if ((await sel.count()) > 0) {
    const opt = sel.locator('option', { hasText: labelRe }).first()
    if ((await opt.count()) === 0) return false
    const val = await opt.getAttribute('value')
    await sel.selectOption(val)
    await diffSec.page().waitForTimeout(200)
    return true
  }
  const btn = diffSec.locator('button', { hasText: labelRe }).first()
  if ((await btn.count()) > 0) {
    await btn.click()
    await diffSec.page().waitForTimeout(200)
    return true
  }
  return false
}

async function toggleGhostUi(diffSec, wantOn) {
  const byId = diffSec.locator('[data-testid="diff-ghost-toggle"]')
  const cb =
    (await byId.count()) > 0
      ? byId.first()
      : diffSec.locator('label', { hasText: /ghost/i }).locator('input[type="checkbox"]').first()
  if ((await cb.count()) > 0) {
    const checked = await cb.isChecked()
    if (checked !== wantOn) {
      await cb.click()
      await diffSec.page().waitForTimeout(220)
    }
    return true
  }
  const btn = diffSec.locator('button', { hasText: /ghost/i }).first()
  if ((await btn.count()) > 0) {
    const pressed = await btn.getAttribute('aria-pressed')
    const cls = (await btn.getAttribute('class')) ?? ''
    const isOn = pressed === 'true' || /\bon\b|\bactive\b/.test(cls)
    if (isOn !== wantOn) {
      await btn.click()
      await diffSec.page().waitForTimeout(220)
    }
    return true
  }
  return false
}

async function waitForDiffSettled(page, diffSec) {
  await page.waitForFunction(
    () => !document.querySelector('[data-testid="diff-panel"] .spinner'),
    null,
    { timeout: 10_000 }
  )
  await diffSec.locator('.diff-summary, [data-testid="diff-error"]').first().waitFor({ state: 'visible', timeout: 10_000 })
}

function extractProtocolHunks(report) {
  // CaptureDiffReport exposes decoderDiffs (plus fallback aliases).
  const groups =
    report?.decoderDiffs ?? report?.protocolDiffs ?? report?.protocolHunks ?? report?.decoders ?? report?.hunks ?? []
  if (!Array.isArray(groups)) return []
  const out = []
  for (const item of groups) {
    if (Array.isArray(item?.hunks)) out.push(...item.hunks)
    else if (item?.kind !== undefined) out.push(item)
  }
  return out
}

function extractDivergenceSpans(report) {
  const spans = report?.divergenceSpans ?? report?.spans ?? report?.structuralDiffs ?? []
  if (Array.isArray(spans) && spans.length > 0 && Array.isArray(spans[0]?.spans)) {
    return spans.flatMap((c) => c.spans)
  }
  return Array.isArray(spans) ? spans : []
}

export async function runF1DiffTests({ page, app, shot, fixtures }) {
  console.log('\n=== F1: CAPTURE DIFF (TIERS 1-3) ===')

  // Ensure clean baseline
  await callEngine(page, 'clearReference').catch(() => {})
  await resetSettings(page, app)

  // ---------------------------------------------------------------------------
  // TIER 1: Happy Path (Features #1-#4, >= 20 checks)
  // ---------------------------------------------------------------------------
  // #1.1 Capture Demo (0.1s = 2,000,000 samples @ 20 MHz) + Auto-Detect -> Add all
  const demoStatus = await selectDemoAndCapture(page, '0.1')
  await runAutoDetectAndAddAll(page)
  const demoNames = await getChannelNames(page)

  // #1.2 Open Diff Inspector Tab and Pin Golden Reference via UI
  const diffSec = await openInspectorTab(page, 'Diff')
  const pinBtn = diffSec.locator('[data-testid="diff-pin-btn"], button', { hasText: /pin/i }).first()
  assert((await pinBtn.count()) > 0, 'F1-T1-1a: Diff tab renders Pin Reference button')
  await pinBtn.click()
  await page.waitForTimeout(250)
  const pinnedStatus = await callEngine(page, 'referenceStatus')
  assert(
    pinnedStatus && pinnedStatus.samples === demoStatus.samples && pinnedStatus.samplerate === 20_000_000,
    `F1-T1-1b: Pin Golden Reference persisted (${pinnedStatus?.samples} samples @ ${pinnedStatus?.samplerate} Hz)`
  )

  // #1.3 Load .sr Reference via Command Palette ("Load Reference") + dialog stub without replacing active Demo capture
  await withStubbedDialogs(app, { openPath: fixtures.f1RevASr }, async () => {
    await runCommandPalette(page, 'Load Reference', /load reference/i)
    await page.waitForFunction(
      async () => (await window.edgewise.call('referenceStatus'))?.samplerate === 10_000_000,
      null,
      { timeout: 10_000 }
    )
  })
  const srRefStatus = await callEngine(page, 'referenceStatus')
  const activeAfterSrRef = await callEngine(page, 'status')
  assert(
    srRefStatus && srRefStatus.samplerate === 10_000_000 && activeAfterSrRef.samples === demoStatus.samples,
    `F1-T1-2: Loaded .sr Reference (${srRefStatus?.samplerate} Hz) without replacing active capture (${activeAfterSrRef.samples} samples)`
  )

  // #1.4 Load .vcd Reference via DiffPanel UI button + dialog stub
  await withStubbedDialogs(app, { openPath: fixtures.f1Good20Vcd }, async () => {
    const loadBtn = diffSec.locator('[data-testid="diff-load-btn"]')
    assert((await loadBtn.count()) === 1, 'F1-T1-3a: Diff tab has Load .sr / .vcd button')
    await loadBtn.click()
    await page.waitForFunction(
      async () => (await window.edgewise.call('referenceStatus'))?.samplerate === 20_000_000 &&
        (await window.edgewise.call('referenceStatus'))?.fromFile === true,
      null,
      { timeout: 10_000 }
    )
  })
  const vcdRefStatus = await callEngine(page, 'referenceStatus')
  assert(vcdRefStatus && vcdRefStatus.samplerate === 20_000_000, 'F1-T1-3b: Loaded .vcd Reference (20 MHz)')

  // #1.5 Clear Reference via icon-only UI button ([data-testid="diff-clear-btn"])
  const clearBtn = diffSec.locator('[data-testid="diff-clear-btn"], button[title*="Clear" i]').first()
  assert((await clearBtn.count()) > 0, 'F1-T1-4a: Diff tab has Clear Reference button')
  await clearBtn.click()
  await page.waitForTimeout(200)
  const clearedStatus = await callEngine(page, 'referenceStatus')
  assert(clearedStatus === null || clearedStatus === undefined, 'F1-T1-4b: Clear Reference resets referenceStatus to null')

  // #1.6 Re-pin via Command Palette ("Pin") and clear via UI
  await runCommandPalette(page, 'Pin', /pin current/i)
  await page.waitForTimeout(250)
  assert((await callEngine(page, 'referenceStatus')) !== null, 'F1-T1-5: Command Palette Pin action pins current capture')
  await clearBtn.click()
  await page.waitForTimeout(150)

  // #2 Alignment Anchors & Rate Normalization
  // #2.0 Dedicated DiffAnchor::Trigger test on Demo captures with Rising trigger configured
  await resetSettings(page, app)
  const trigBtn = page.locator('.ch-label').first().locator('.icon-btn.trig')
  assert((await trigBtn.count()) === 1, 'F1-T1-5b: Channel D0 trigger button exists')
  await trigBtn.click() // cycles null -> rising
  const trigRefDemo = await selectDemoAndCapture(page, '0.1')
  assert(trigRefDemo.trigger !== null, `F1-T1-5c: Demo capture with Rising trigger recorded trigger=${trigRefDemo.trigger}`)
  await openInspectorTab(page, 'Diff')
  await diffSec.locator('[data-testid="diff-pin-btn"]').click()
  await page.waitForTimeout(250)

  await page.locator('.field', { hasText: 'Sample rate' }).locator('select').selectOption('10000000')
  const trigCurDemo = await selectDemoAndCapture(page, '0.1')
  assert(trigCurDemo.trigger !== null, `F1-T1-5d: Second Demo capture at 10 MHz recorded trigger=${trigCurDemo.trigger}`)
  await openInspectorTab(page, 'Diff')
  assert(await selectAnchorUi(diffSec, /trigger/i), 'F1-T1-5e: Anchor control switches to Trigger')
  const anchors = await resolveDiffAnchors(page, diffSec)
  const { anchor: trigAnchor, report: trigReport } = await anchors.pickWorking(
    anchors.triggerCandidates,
    null,
    await getChannelNames(page)
  )
  assert(
    trigReport.t0RefS > 0 && trigReport.t0CurS > 0,
    `F1-T1-5f: Trigger anchor aligns two triggered captures (t0Ref=${trigReport.t0RefS}s, t0Cur=${trigReport.t0CurS}s)`
  )
  const trigRenderBuf = await callEngine(page, 'referenceRender', 0.0, 1e-6, 200, trigAnchor, null, await getChannelNames(page))
  assert(trigRenderBuf && trigRenderBuf.length === 400, 'F1-T1-5g: referenceRender works with Trigger anchor on triggered captures')

  // Clear and reset for VCD anchor shift tests
  await diffSec.locator('[data-testid="diff-clear-btn"]').click()
  await resetSettings(page, app)

  // #2.1 MarkerA at sample 0 exposes +500 us pre-idle shift between f1AnchorRefVcd and f1AnchorShiftedVcd
  await openFileViaUi(page, app, fixtures.f1AnchorRefVcd)
  const anchorRefNames = await getChannelNames(page)
  await callEngine(page, 'pinReference', 0, anchorRefNames)
  await openFileViaUi(page, app, fixtures.f1AnchorShiftedVcd)
  const anchorChNames = await getChannelNames(page)
  const maZeroShiftReport = await callEngine(page, 'computeDiff', 'markerA', 0, 100, anchorChNames, false)
  const shiftSpans = extractDivergenceSpans(maZeroShiftReport)
  assert(shiftSpans.length > 0, `F1-T1-6: Sample-0 MarkerA anchor exposes +500 us shift divergences (${shiftSpans.length} spans)`)

  // #2.2 FirstEdge anchor: aligns +500 us pre-idle offset => zero divergence spans!
  await openInspectorTab(page, 'Diff')
  assert(await selectAnchorUi(diffSec, /first\s*edge/i), 'F1-T1-7a: Anchor control switches to FirstEdge')
  const { anchor: feAnchor, report: feReport } = await anchors.pickWorking(anchors.firstEdgeCandidates, null, anchorChNames)
  const feSpans = extractDivergenceSpans(feReport)
  assert(feSpans.length === 0, `F1-T1-7b: FirstEdge anchor cancels 500 us pre-idle shift (spans=${feSpans.length})`)
  assertClose(feReport.t0CurS - feReport.t0RefS, 500e-6, 5e-6, 'F1-T1-8: FirstEdge anchor offset t0CurS - t0RefS ≈ +500 us')

  // #2.3 MarkerA anchor (must pin reference WITH Marker A set before selecting MarkerA anchor!)
  await openFileViaUi(page, app, fixtures.f1AnchorRefVcd)
  await dropMarkerA(page, 0.25)
  await openInspectorTab(page, 'Diff')
  await diffSec.locator('[data-testid="diff-pin-btn"]').click()
  await page.waitForTimeout(250)
  const maPinnedRef = await callEngine(page, 'referenceStatus')
  assert(maPinnedRef?.markerA !== null && maPinnedRef.markerA > 0, `F1-T1-9a: Pinned reference captured Marker A (${maPinnedRef?.markerA})`)

  await openFileViaUi(page, app, fixtures.f1AnchorShiftedVcd)
  await dropMarkerA(page, 0.35)
  await openInspectorTab(page, 'Diff')
  assert(await selectAnchorUi(diffSec, /marker\s*a/i), 'F1-T1-9b: Anchor control switches to MarkerA')
  const { anchor: maAnchor, report: maReport } = await anchors.pickWorking(anchors.markerACandidates, 15_000, anchorChNames)
  assert(
    typeof maReport.t0RefS === 'number' && maReport.t0RefS > 0 && typeof maReport.t0CurS === 'number' && maReport.t0CurS > 0,
    `F1-T1-9c: MarkerA anchor uses refMarkerA (${maReport.t0RefS}s) & curMarkerA (${maReport.t0CurS}s)`
  )

  // #2.4 Cross-rate normalization: 20 MHz Good Ref vs 10 MHz Buggy Suspect using FirstEdge anchor
  await callEngine(page, 'loadReferenceFile', fixtures.f1Good20Vcd)
  await openFileViaUi(page, app, fixtures.f1Buggy10Vcd)
  const rateNames = await getChannelNames(page)
  const { report: crossRateReport } = await anchors.pickWorking(anchors.firstEdgeCandidates, null, rateNames)
  assert(
    extractDivergenceSpans(crossRateReport).length > 0,
    'F1-T1-10: Cross-rate 20 MHz Ref vs 10 MHz Suspect normalizes time and detects true divergences'
  )

  // #3 Ghost Waveform Overlay & Edge Divergence (20 MHz Good vs 20 MHz Buggy)
  await callEngine(page, 'clearReference')
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f1Good20Vcd)
  await runAutoDetectAndAddAll(page)
  await openInspectorTab(page, 'Diff')
  await diffSec.locator('[data-testid="diff-pin-btn"]').click()
  await page.waitForTimeout(250)

  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f1Buggy20Vcd)
  await runAutoDetectAndAddAll(page)
  const f1Names = await getChannelNames(page)

  await openInspectorTab(page, 'Diff')
  assert(await selectAnchorUi(diffSec, /first\s*edge/i), 'F1-T1-11pre: Select FirstEdge anchor in DiffPanel')
  await waitForDiffSettled(page, diffSec)

  // ghostOverlay defaults to true in store.ts -> turn OFF first, sample baseline, then turn ON!
  assert(await toggleGhostUi(diffSec, false), 'F1-T1-11a0: Ghost waveform toggle OFF baseline')
  await waitForCanvasSettled(page)
  const canvasBeforeGhost = await sampleCanvasState(page)
  assert(await toggleGhostUi(diffSec, true), 'F1-T1-11a: Ghost waveform toggle ON in DiffPanel')
  await waitForCanvasSettled(page)
  const canvasAfterGhost = await sampleCanvasState(page)
  assertCanvasChanged(canvasBeforeGhost, canvasAfterGhost, 'F1-T1-11b: Ghost waveform overlay renders pixels on Canvas')
  await shot('f1-ghost-overlay')

  // #3.2 referenceRender returns typed array with waveform LOD pairs (using FirstEdge on VCDs)
  const refRenderBuf = await callEngine(page, 'referenceRender', 0.0, 1e-6, 400, feAnchor, null, f1Names)
  assert(
    refRenderBuf && refRenderBuf.length === 800,
    `F1-T1-12: referenceRender returns interleaved (first, toggleMask) buffer (len=${refRenderBuf?.length})`
  )

  // #3.3 Toggle Ghost OFF restores Canvas
  assert(await toggleGhostUi(diffSec, false), 'F1-T1-13a: Ghost waveform toggle OFF')
  await waitForCanvasSettled(page)
  const canvasGhostOff = await sampleCanvasState(page)
  assert(
    canvasGhostOff.hash === canvasBeforeGhost.hash,
    `F1-T1-13: Toggling Ghost OFF restores exact baseline Canvas (${canvasGhostOff.hash} === ${canvasBeforeGhost.hash})`
  )

  // #3.4 Divergence spans detect +350 ns SPI skew and +2500 ns I2C skew above tol_ns=100 ns
  const diff20 = await callEngine(page, 'computeDiff', feAnchor, null, 100, f1Names, false)
  const spans20 = extractDivergenceSpans(diff20)
  assert(spans20.length > 0, `F1-T1-14: Divergence spans detected above 100 ns tolerance (count=${spans20.length})`)
  assert(
    spans20.every((s) => typeof s.startS === 'number' && typeof s.endS === 'number' && s.endS >= s.startS),
    'F1-T1-15: Every divergence span has valid ordered [startS, endS] timestamps'
  )

  // #4 Myers/LCS Protocol Packet Diff (reading report.decoderDiffs)
  const hunks20 = extractProtocolHunks(diff20)
  assert(hunks20.length > 0, `F1-T1-16: Myers protocol diff returned hunks (count=${hunks20.length})`)
  const kinds20 = new Set(hunks20.map((h) => normEnum(h.kind)))
  assert(kinds20.has('unchanged'), `F1-T1-17: Protocol diff preserves Unchanged initial handshake (${[...kinds20]})`)
  assert(
    kinds20.has('changed') && (kinds20.has('removed') || kinds20.has('added')),
    `F1-T1-18: Protocol diff classifies Changed + Removed/Added packets (${[...kinds20]})`
  )
  const hasAckNackRegression = hunks20.some((h) => h.statusRegression === true)
  assert(hasAckNackRegression, 'F1-T1-19: Protocol diff flags ACK -> NACK statusRegression=true')
  const hasSpiMutation = hunks20.some(
    (h) => String(h.refText ?? '').includes('0xDE') && String(h.curText ?? '').includes('0xBA')
  )
  assert(hasSpiMutation, 'F1-T1-20: Protocol diff catches SPI payload mutation 0xDE -> 0xBA')

  // #4.5 Click a diverged protocol hunk row in DiffPanel -> glides/pans view (unconditional!)
  await toggleGhostUi(diffSec, true)
  await waitForDiffSettled(page, diffSec)
  const hunkRow = diffSec
    .locator('[data-testid="diff-hunk-item"], .diff-hunk')
    .filter({ hasText: /NACK|0xBA|→/i })
    .first()
  await hunkRow.waitFor({ state: 'visible', timeout: 10_000 })
  assert((await hunkRow.count()) > 0, 'F1-T1-21a: DiffPanel UI renders clickable regression/mutation hunk row')
  const diffText = await diffSec.innerText()
  assert(/NACK|0xBA|0xDE/i.test(diffText), 'F1-T1-21a2: DiffPanel UI renders protocol diff summary/hunks')

  const beforeSig = await getViewWindowSignature(page)
  await hunkRow.click()
  await page.waitForTimeout(550)
  const afterSig = await getViewWindowSignature(page)
  assert(
    beforeSig.perDiv !== afterSig.perDiv || beforeSig.rulerHash !== afterSig.rulerHash,
    'F1-T1-21b: Clicking protocol diff hunk pans/glides waveform view'
  )

  // ---------------------------------------------------------------------------
  // TIER 2: Boundary, Corner & Negative Cases (Features #1-#4, >= 20 checks)
  // ---------------------------------------------------------------------------
  // #1 Boundary/Error checks
  await diffSec.locator('[data-testid="diff-clear-btn"]').click().catch(() => {})
  await callEngine(page, 'clearReference')
  await callEngine(page, 'clearReference') // idempotent
  assert((await callEngine(page, 'referenceStatus')) === null, 'F1-T2-1: Double clearReference is idempotent')

  await expectAsyncThrows(
    () => callEngine(page, 'loadReferenceFile', fixtures.f1Good20Vcd + '.does_not_exist.vcd'),
    'F1-T2-2: loadReferenceFile rejects non-existent file'
  )
  await expectAsyncThrows(
    () => callEngine(page, 'loadReferenceFile', fixtures.f1CorruptVcd),
    'F1-T2-3: loadReferenceFile rejects corrupted/empty VCD without $var'
  )

  // #1.4 Pin overwrites previous reference cleanly
  await resetSettings(page, app)
  await callEngine(page, 'loadReferenceFile', fixtures.f1RevASr)
  await openFileViaUi(page, app, fixtures.f1Good20Vcd)
  await callEngine(page, 'pinReference', null, f1Names)
  const overwritten = await callEngine(page, 'referenceStatus')
  assert(overwritten?.samplerate === 20_000_000, 'F1-T2-4: pinReference cleanly overwrites previous .sr reference')

  // #1.5 pinReference on cleared/empty capture throws
  await withStubbedDialogs(app, { confirmResponse: 0 }, async () => {
    await page.locator('.icon-btn[title="Clear capture"]').click()
    await page.waitForSelector('.empty-title', { timeout: 5_000 })
  })
  await expectAsyncThrows(
    () => callEngine(page, 'pinReference', null, demoNames),
    'F1-T2-5: pinReference on empty capture throws error'
  )

  // #2 Boundary/Error checks
  await callEngine(page, 'clearReference')
  await expectAsyncThrows(
    () => callEngine(page, 'computeDiff', feAnchor, null, 100, demoNames, false),
    'F1-T2-6: computeDiff without reference throws error'
  )

  // Rev A (.sr 10 MHz, 8ch) vs Rev B (.vcd 20 MHz, 6ch reordered/subset) with FirstEdge anchor
  await callEngine(page, 'loadReferenceFile', fixtures.f1RevASr)
  await openFileViaUi(page, app, fixtures.f1RevBVcd)
  const revBNames = await getChannelNames(page)
  const revDiff = await callEngine(page, 'computeDiff', feAnchor, null, 100, revBNames, false)
  assert(revDiff != null, 'F1-T2-7: Cross-format Rev A (.sr) vs Rev B (.vcd) computes diff cleanly')
  const revRender = await callEngine(page, 'referenceRender', 0.0, 1e-5, 200, feAnchor, null, revBNames)
  assert(revRender && revRender.length === 400, 'F1-T2-8: referenceRender maps reordered/subset channel names without OOB')

  // MarkerA anchor with null curMarkerA (and file-loaded ref with null refMarkerA) must reject specifically for Marker A
  let fileMaErr = ''
  try {
    await callEngine(page, 'computeDiff', maAnchor, 1000, 100, revBNames, false)
  } catch (e) {
    fileMaErr = String(e)
  }
  assert(/marker\s*a/i.test(fileMaErr), `F1-T2-9a: File reference without Marker A rejects MarkerA anchor (${fileMaErr})`)

  await callEngine(page, 'pinReference', 1000, revBNames)
  let curMaNullErr = ''
  try {
    await callEngine(page, 'computeDiff', maAnchor, null, 100, revBNames, false)
  } catch (e) {
    curMaNullErr = String(e)
  }
  assert(/marker\s*a/i.test(curMaNullErr), `F1-T2-9b: Null curMarkerA rejects MarkerA anchor (${curMaNullErr})`)

  // FirstEdge on identical self-capture
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f1Good20Vcd)
  await runAutoDetectAndAddAll(page)
  const goodNames = await getChannelNames(page)
  await callEngine(page, 'pinReference', null, goodNames)
  const selfFeDiff = await callEngine(page, 'computeDiff', feAnchor, null, 10, goodNames, false)
  assert(
    extractDivergenceSpans(selfFeDiff).length === 0,
    'F1-T2-10: Self-diff with FirstEdge anchor produces 0 divergence spans'
  )

  // #3 Boundary/Error checks
  // Self-diff unchanged hunks
  const selfHunks = extractProtocolHunks(selfFeDiff)
  assert(
    selfHunks.length > 0 && selfHunks.every((h) => normEnum(h.kind) === 'unchanged' && !h.statusRegression),
    `F1-T2-11: Self-diff produces 100% Unchanged protocol hunks (${selfHunks.length} hunks)`
  )

  // tol_ns = 0 vs tol_ns = 100_000 boundary on Good vs Buggy (using FirstEdge)
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f1Buggy20Vcd)
  await runAutoDetectAndAddAll(page)
  const buggyNames = await getChannelNames(page)
  const tol0Spans = extractDivergenceSpans(await callEngine(page, 'computeDiff', feAnchor, null, 0, buggyNames, false))
  const tolHugeSpans = extractDivergenceSpans(
    await callEngine(page, 'computeDiff', feAnchor, null, 100_000, buggyNames, false)
  )
  assert(
    tol0Spans.length >= tolHugeSpans.length && tol0Spans.length > 0,
    `F1-T2-12: tol_ns=0 (${tol0Spans.length} spans) >= tol_ns=100us (${tolHugeSpans.length} spans)`
  )

  // Large tol_ns still preserves protocol mutations
  const tolHugeHunks = extractProtocolHunks(
    await callEngine(page, 'computeDiff', feAnchor, null, 100_000, buggyNames, false)
  )
  assert(
    tolHugeHunks.some((h) => h.statusRegression === true),
    'F1-T2-13: Large tol_ns does not suppress protocol ACK->NACK statusRegression'
  )

  // Out-of-range referenceRender
  const oobRender = await callEngine(page, 'referenceRender', 999.0, 1e-6, 100, feAnchor, null, buggyNames)
  assert(
    oobRender && oobRender.length === 200,
    `F1-T2-14: Out-of-range referenceRender startS handles cleanly without crash (len=${oobRender?.length})`
  )

  // Zero-width referenceRender clamps width.clamp(1, 16_384) -> length 2 (1 pixel)
  const zeroRender = await callEngine(page, 'referenceRender', 0.0, 1e-6, 0, feAnchor, null, buggyNames)
  assert(
    zeroRender && zeroRender.length === 2,
    `F1-T2-15: width=0 referenceRender clamps to 1 pixel (len=${zeroRender?.length})`
  )

  // #4 Boundary/Error checks
  // No active decoders on suspect -> empty protocol diff, non-empty structural diff
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f1Buggy20Vcd)
  const noDecDiff = await callEngine(page, 'computeDiff', feAnchor, null, 100, await getChannelNames(page), false)
  assert(
    extractProtocolHunks(noDecDiff).length === 0 && extractDivergenceSpans(noDecDiff).length > 0,
    'F1-T2-16: Suspect without active decoders returns empty protocol hunks while preserving structural spans'
  )

  // Cross-format Rev A (.sr) vs Rev B (.vcd) protocol diff with decoders
  await openFileViaUi(page, app, fixtures.f1RevASr)
  await runAutoDetectAndAddAll(page)
  await callEngine(page, 'pinReference', null, await getChannelNames(page))
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f1RevBVcd)
  await runAutoDetectAndAddAll(page)
  const revBDecDiff = await callEngine(page, 'computeDiff', feAnchor, null, 100, await getChannelNames(page), false)
  const revBHunks = extractProtocolHunks(revBDecDiff)
  assert(
    revBHunks.some((h) => normEnum(h.kind) === 'changed'),
    `F1-T2-17: Cross-format Rev A (.sr) vs Rev B (.vcd) Myers diff catches byte mutations (hunks=${revBHunks.length})`
  )
  assert(
    !revBHunks.some((h) => h.statusRegression === true),
    'F1-T2-18: Rev A vs Rev B (both ACK) produces 0 false-positive statusRegression flags'
  )
  assert(
    revBHunks.some((h) => String(h.refText ?? '').includes('0xFE') && String(h.curText ?? '').includes('0xFF')),
    'F1-T2-19: Cross-format Myers diff matches reordered I2C channels (0xFE -> 0xFF)'
  )
  assert(
    revBHunks.some((h) => String(h.refText ?? '').includes('0x34') && String(h.curText ?? '').includes('0x35')),
    'F1-T2-20: Cross-format Myers diff matches reordered SPI channels (0x34 -> 0x35)'
  )

  // ---------------------------------------------------------------------------
  // TIER 3: Pairwise Combinations (F1)
  // ---------------------------------------------------------------------------
  // Pair 1: Pin Demo + FirstEdge Anchor + Ghost Toggle + Canvas pixel delta
  await resetSettings(page, app)
  await selectDemoAndCapture(page, '0.1')
  await runAutoDetectAndAddAll(page)
  await openInspectorTab(page, 'Diff')
  await diffSec.locator('[data-testid="diff-pin-btn"]').click()
  await page.waitForTimeout(250)
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f1Buggy20Vcd)
  await runAutoDetectAndAddAll(page)
  await openInspectorTab(page, 'Diff')
  assert(await selectAnchorUi(diffSec, /first\s*edge/i), 'F1-T3-Pair1a: Select FirstEdge anchor')
  await waitForDiffSettled(page, diffSec)
  assert(await toggleGhostUi(diffSec, false), 'F1-T3-Pair1b: Toggle Ghost OFF before baseline sample')
  await waitForCanvasSettled(page)
  const beforePair1 = await sampleCanvasState(page)
  assert(await toggleGhostUi(diffSec, true), 'F1-T3-Pair1c: Toggle Ghost ON')
  await waitForCanvasSettled(page)
  const afterPair1 = await sampleCanvasState(page)
  assertCanvasChanged(beforePair1, afterPair1, 'F1-T3-Pair1: Pin Demo + FirstEdge + Ghost Overlay paints Canvas')

  // Pair 2: Command Palette Load Reference (.sr) + Auto-Detect + Myers diff
  await withStubbedDialogs(app, { openPath: fixtures.f1RevASr }, async () => {
    await runCommandPalette(page, 'Load Reference', /load reference/i)
    await page.waitForFunction(
      async () => (await window.edgewise.call('referenceStatus'))?.samplerate === 10_000_000,
      null,
      { timeout: 10_000 }
    )
  })
  assert(
    (await callEngine(page, 'referenceStatus'))?.samplerate === 10_000_000,
    'F1-T3-Pair2: Command Palette Load Reference loaded 10 MHz .sr'
  )

  // Pair 3: Command Palette Load Reference (.vcd) + tol_ns=0 boundary + FirstEdge skew spans
  await withStubbedDialogs(app, { openPath: fixtures.f1Good20Vcd }, async () => {
    await runCommandPalette(page, 'Load Reference', /load reference/i)
    await page.waitForFunction(
      async () => (await window.edgewise.call('referenceStatus'))?.samplerate === 20_000_000,
      null,
      { timeout: 10_000 }
    )
  })
  const p3Names = await getChannelNames(page)
  const p3Tol0 = extractDivergenceSpans(await callEngine(page, 'computeDiff', feAnchor, null, 0, p3Names, false))
  assert(p3Tol0.length > 0, 'F1-T3-Pair3: Command Palette Load Reference + tol_ns=0 detected skew spans')

  // Pair 4: Pinned MarkerA anchor + 20 MHz Ref vs 10 MHz Suspect + Ghost Overlay
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f1Good20Vcd)
  await dropMarkerA(page, 0.25)
  await openInspectorTab(page, 'Diff')
  await diffSec.locator('[data-testid="diff-pin-btn"]').click()
  await page.waitForTimeout(250)

  await openFileViaUi(page, app, fixtures.f1Buggy10Vcd)
  await dropMarkerA(page, 0.3)
  await openInspectorTab(page, 'Diff')
  assert(await selectAnchorUi(diffSec, /marker\s*a/i), 'F1-T3-Pair4a: Select MarkerA anchor')
  await waitForDiffSettled(page, diffSec)
  assert(await toggleGhostUi(diffSec, false), 'F1-T3-Pair4b: Toggle Ghost OFF before baseline sample')
  await waitForCanvasSettled(page)
  const beforePair4 = await sampleCanvasState(page)
  assert(await toggleGhostUi(diffSec, true), 'F1-T3-Pair4c: Toggle Ghost ON')
  await waitForCanvasSettled(page)
  const afterPair4 = await sampleCanvasState(page)
  assertCanvasChanged(beforePair4, afterPair4, 'F1-T3-Pair4: MarkerA anchor + 20MHz/10MHz cross-rate + Ghost Overlay paints Canvas')

  await diffSec.locator('[data-testid="diff-clear-btn"]').click().catch(() => {})
  await callEngine(page, 'clearReference')
  console.log('F1 ALL TIERS PASSED!')
}
