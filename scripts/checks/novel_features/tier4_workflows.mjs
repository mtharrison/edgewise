import {
  assert,
  assertCanvasChanged,
  assertClose,
  callEngine,
  findContractViolationRow,
  findPipelineTraceRow,
  getChannelNames,
  getViewWindowSignature,
  normEnum,
  openFileViaUi,
  openInspectorTab,
  removeDecoders,
  resetSettings,
  runAutoDetectAndAddAll,
  runCommandPalette,
  sampleCanvasState,
  selectDemoAndCapture,
  waitForCanvasSettled,
  waitForDecodeDone,
  waitForPipelineSettled
} from './helpers.mjs'
import { buildF3CustomSpec, resolvePipelineShapes } from './f3_pipeline.mjs'

export async function runTier4Workflows({ page, app, shot, fixtures }) {
  console.log('\n=== TIER 4: REAL-WORLD APPLICATION WORKFLOWS (6 SCENARIOS) ===')

  // ---------------------------------------------------------------------------
  // Workflow 1: Firmware Regression Hunt (Good vs. Buggy I2C/SPI .vcd)
  // ---------------------------------------------------------------------------
  await callEngine(page, 'clearReference').catch(() => {})
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f1Good20Vcd)
  await runAutoDetectAndAddAll(page)
  const diffSec = await openInspectorTab(page, 'Diff')
  const pinBtn = diffSec.locator('[data-testid="diff-pin-btn"], button', { hasText: /pin/i }).first()
  assert((await pinBtn.count()) > 0, 'T4-W1pre: Diff tab renders Pin Reference button')
  await pinBtn.click()
  await diffSec.locator('[data-testid="diff-ref-summary"]').waitFor({ state: 'visible', timeout: 10_000 })
  await page.waitForFunction(
    () =>
      !document.querySelector('[data-testid="diff-panel"] .spinner') &&
      !document.querySelector('[data-testid="diff-panel"] .diff-status.stale'),
    null,
    { timeout: 10_000 }
  )

  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f1Buggy20Vcd)
  await runAutoDetectAndAddAll(page)
  await openInspectorTab(page, 'Diff')

  // Ensure FirstEdge anchor and settled diff report before toggling Ghost
  const anchorSel = diffSec.locator('[data-testid="diff-anchor-select"]')
  assert((await anchorSel.count()) === 1, 'T4-W1pre2: DiffPanel renders anchor select')
  await anchorSel.selectOption('firstEdge')
  await page.waitForFunction(
    () =>
      !document.querySelector('[data-testid="diff-panel"] .spinner') &&
      !document.querySelector('[data-testid="diff-panel"] .diff-status.stale') &&
      Boolean(document.querySelector('[data-testid="diff-panel"] [data-testid="diff-hunk-item"]')),
    null,
    { timeout: 10_000 }
  )

  // Ghost overlay defaults to true: turn OFF first, sample baseline, then turn ON
  const ghostCb = diffSec.locator('[data-testid="diff-ghost-toggle"]')
  assert((await ghostCb.count()) === 1, 'T4-W1a0: Ghost overlay checkbox exists')
  if (await ghostCb.isChecked()) {
    await ghostCb.click()
    await page.waitForTimeout(220)
  }
  const beforeW1 = await sampleCanvasState(page)
  await ghostCb.click()
  await waitForCanvasSettled(page)
  const afterW1 = await sampleCanvasState(page)
  assertCanvasChanged(beforeW1, afterW1, 'T4-W1a: Ghost overlay painted Golden Reference over Buggy Suspect')

  const hunkRow = diffSec
    .locator('[data-testid="diff-hunk-item"], .diff-hunk')
    .filter({ hasText: /NACK|0xBA|→/i })
    .first()
  assert((await hunkRow.count()) > 0, 'T4-W1b-pre: DiffPanel renders clickable regression/mutation hunk row')
  const sig0 = await getViewWindowSignature(page)
  await hunkRow.click()
  await page.waitForTimeout(550)
  const sig1 = await getViewWindowSignature(page)
  assert(sig0.perDiv !== sig1.perDiv || sig0.rulerHash !== sig1.rulerHash, 'T4-W1b: Clicking regression hunk glides view')

  const w1Names = await getChannelNames(page)
  const w1Report = await callEngine(page, 'computeDiff', 'firstEdge', null, 100, w1Names, false)
  const w1Hunks = (
    w1Report.decoderDiffs ?? w1Report.protocolDiffs ?? w1Report.protocolHunks ?? w1Report.decoders ?? w1Report.hunks ?? []
  ).flatMap((g) => g.hunks ?? [g])
  assert(
    w1Hunks.some((h) => h.statusRegression === true) &&
      w1Hunks.some((h) => String(h.refText ?? '').includes('0xDE') && String(h.curText ?? '').includes('0xBA')),
    'T4-W1c: Firmware regression hunt identifies ACK->NACK and 0xDE->0xBA mutations'
  )
  await shot('t4-1-firmware-regression')

  // ---------------------------------------------------------------------------
  // Workflow 2: Board Rev A (.sr 10 MHz) vs. Rev B (.vcd 20 MHz) Cross-Format
  // ---------------------------------------------------------------------------
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f1RevASr)
  await runAutoDetectAndAddAll(page)
  await callEngine(page, 'pinReference', null, await getChannelNames(page))

  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f1RevBVcd)
  await runAutoDetectAndAddAll(page)
  const revBNames = await getChannelNames(page)
  await openInspectorTab(page, 'Diff')

  const w2Report = await callEngine(page, 'computeDiff', 'firstEdge', null, 100, revBNames, false)
  const w2Hunks = (
    w2Report.decoderDiffs ?? w2Report.protocolDiffs ?? w2Report.protocolHunks ?? w2Report.decoders ?? w2Report.hunks ?? []
  ).flatMap((g) => g.hunks ?? [g])
  assert(
    w2Hunks.some((h) => normEnum(h.kind) === 'changed'),
    'T4-W2: Cross-format Rev A (.sr 10MHz) vs Rev B (.vcd 20MHz, subset/reordered) detected protocol mutations'
  )
  await shot('t4-2-board-rev-diff')
  await diffSec.locator('[data-testid="diff-clear-btn"]').click().catch(() => {})
  await callEngine(page, 'clearReference')

  // ---------------------------------------------------------------------------
  // Workflow 3: SPI Flash Setup/Hold Margin Regression & Quantization Audit
  // ---------------------------------------------------------------------------
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f2FastVcd)
  await runAutoDetectAndAddAll(page)
  const contractsSec = await openInspectorTab(page, 'Contracts')

  // Add & evaluate custom CS->CLK contract (100..500 ns) via UI so violations (50ns / 800ns) are guaranteed
  const numSelector = '[data-testid="contract-min-ns"], [data-testid="contract-max-ns"], input[type="number"]'
  const addRuleBtn = contractsSec
    .locator('[data-testid="contracts-add-btn"], [data-testid="contract-add-btn"], button', { hasText: /add|\+\s*rule|new\s*rule|custom/i })
    .first()
  if ((await addRuleBtn.count()) > 0 && (await contractsSec.locator(numSelector).count()) < 2) {
    await addRuleBtn.click()
    await contractsSec.locator(numSelector).first().waitFor({ state: 'visible', timeout: 5_000 })
  }
  const nameIn = contractsSec.locator('[data-testid="contract-name-input"], input[type="text"], input[placeholder*="name" i]').first()
  if ((await nameIn.count()) > 0) await nameIn.fill('SPI CS Setup 100-500ns')
  const nums = contractsSec.locator(numSelector)
  assert((await nums.count()) >= 2, 'T4-W3pre1: ContractsPanel renders min/max bound inputs')
  await nums.nth(0).fill('100')
  await nums.nth(1).fill('500')
  const srcChSel = contractsSec.locator('[data-testid="contract-src-ch"]')
  const dstChSel = contractsSec.locator('[data-testid="contract-dst-ch"]')
  if ((await srcChSel.count()) > 0 && (await dstChSel.count()) > 0) {
    await srcChSel.selectOption('3').catch(() => {})
    await dstChSel.selectOption('0').catch(() => {})
  } else {
    const sels = contractsSec.locator('select')
    const chSels = sels.filter({ has: contractsSec.locator('option[value="3"]') })
    if ((await chSels.count()) >= 2) {
      await chSels.nth(0).selectOption('3').catch(() => {})
      await chSels.nth(1).selectOption('0').catch(() => {})
    }
  }
  const srcEdgeSel = contractsSec.locator('[data-testid="contract-src-edge"]')
  if ((await srcEdgeSel.count()) > 0) {
    await srcEdgeSel.selectOption('falling').catch(() => {})
  }
  const saveRuleBtn = contractsSec
    .locator(
      '[data-testid="contract-save-btn"], [data-testid="contract-submit-btn"], [data-testid="contracts-rule-form"] button, form button[type="submit"]'
    )
    .filter({ hasText: /save|create|submit|apply/i })
    .first()
  assert((await saveRuleBtn.count()) > 0, 'T4-W3pre-save: ContractsPanel renders Save Rule button')
  await saveRuleBtn.click()
  await page.waitForSelector('[data-testid="contracts-rule-form"]', { state: 'detached', timeout: 5_000 }).catch(() => {})
  await page.waitForTimeout(150)

  const evalRuleBtn = contractsSec
    .locator('[data-testid="contracts-run-btn"], [data-testid="contract-eval-btn"], button', { hasText: /eval|run|check/i })
    .first()
  assert((await evalRuleBtn.count()) > 0, 'T4-W3pre2: ContractsPanel renders Evaluate button')
  await evalRuleBtn.click()
  await page.waitForFunction(
    () => {
      const p = document.querySelector('[data-testid="contracts-panel"]')
      if (!p) return false
      const st = p.querySelector('.diff-status')?.textContent ?? ''
      return !p.querySelector('.diff-status.stale') && !/evaluating/i.test(st)
    },
    null,
    { timeout: 10_000 }
  )

  const beforeW3 = await sampleCanvasState(page)
  const vRow = await findContractViolationRow(contractsSec)
  assert((await vRow.count()) > 0, 'T4-W3a-pre: ContractsPanel renders clickable SPI setup violation row')
  await vRow.click()
  await page.waitForTimeout(550)
  const afterW3 = await sampleCanvasState(page)
  assertCanvasChanged(beforeW3, afterW3, 'T4-W3a: SPI setup violation click paints cross-channel bracket')
  await shot('t4-3-spi-margin-audit')

  // Quantization audit on 2 MHz coarse capture
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f2CoarseVcd)
  await runAutoDetectAndAddAll(page)
  await openInspectorTab(page, 'Contracts')
  await contractsSec
    .locator('[data-testid="contracts-suggest-btn"], [data-testid="contract-suggest-btn"], button', { hasText: /suggest|auto/i })
    .first()
    .click()
  await contractsSec.locator('[data-testid="contract-card"]').first().waitFor({ state: 'visible', timeout: 5_000 })
  await page.waitForFunction(
    () => {
      const p = document.querySelector('[data-testid="contracts-panel"]')
      if (!p) return false
      const st = p.querySelector('.diff-status')?.textContent ?? ''
      return !p.querySelector('.diff-status.stale') && !/evaluating/i.test(st)
    },
    null,
    { timeout: 10_000 }
  )
  await evalRuleBtn.click()
  await page.waitForFunction(
    () => {
      const p = document.querySelector('[data-testid="contracts-panel"]')
      if (!p) return false
      const st = p.querySelector('.diff-status')?.textContent ?? ''
      return !p.querySelector('.diff-status.stale') && !/evaluating/i.test(st)
    },
    null,
    { timeout: 10_000 }
  )
  assert(
    /500\s*ns|quantiz|±/i.test(await contractsSec.innerText()),
    'T4-W3b: Coarse 2 MHz capture triggers quantization audit warning in UI'
  )

  // ---------------------------------------------------------------------------
  // Workflow 4: Intermittent RTOS CS-Qualified Handshake SLA Spike Diagnosis
  // ---------------------------------------------------------------------------
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f2FastVcd)
  const suggested = await callEngine(page, 'suggestTimingContracts').catch(() => [])
  const isPascal = suggested[0] ? /^[A-Z]/.test(String(suggested[0].sourceEdge ?? '')) : false
  const E = isPascal
    ? { rising: 'Rising', falling: 'Falling', next: 'Next' }
    : { rising: 'rising', falling: 'falling', next: 'next' }

  const slaRule = {
    id: 'rtos_cs_sla',
    name: 'RTOS CS Fall -> CLK Rise (while CS Low)',
    sourceCh: 3,
    sourceEdge: E.falling,
    targetCh: 0,
    targetEdge: E.rising,
    search: E.next,
    qualifierCh: 3,
    qualifierHigh: false,
    minNs: 100,
    maxNs: 500,
    timeoutNs: null
  }
  const [slaRes] = await callEngine(page, 'evaluateTimingContracts', [slaRule], null, null)
  assert(slaRes.totalPairs === 5 && slaRes.failed === 2 && slaRes.unpaired >= 1, 'T4-W4a: RTOS CS-qualified SLA counts exact')
  assert(slaRes.histogramBins.length === 16, 'T4-W4b: 16-bin latency histogram generated')
  assertClose(slaRes.worstMarginNs, -300, 15, 'T4-W4c: Worst SLA margin ≈ -300 ns (800 ns vs 500 ns bound)')
  await shot('t4-4-rtos-sla-spike')

  // ---------------------------------------------------------------------------
  // Workflow 5: Multi-Bus Demo End-to-End Trace & Bottleneck Identification
  // ---------------------------------------------------------------------------
  await resetSettings(page, app)
  await selectDemoAndCapture(page, '0.1')
  await runAutoDetectAndAddAll(page)
  await runCommandPalette(page, 'Pipeline Tracer', /pipeline/i)
  const pipeSec = await openInspectorTab(page, 'Pipeline')
  await pipeSec.locator('[data-testid="pipeline-suggest-btn"], button', { hasText: /auto|template|suggest/i }).first().click()
  await waitForPipelineSettled(page, false)
  await pipeSec
    .locator('[data-testid="pipeline-run-btn"], [data-testid="pipeline-trace-btn"], button', { hasText: /trace|run/i })
    .first()
    .click()
  await waitForPipelineSettled(page, true)

  const beforeW5 = await sampleCanvasState(page)
  const demoTraceRow = await findPipelineTraceRow(pipeSec)
  assert((await demoTraceRow.count()) > 0, 'T4-W5a: Demo Auto-Template produced clickable causal trace')
  await demoTraceRow.click()
  await page.waitForTimeout(550)
  const afterW5 = await sampleCanvasState(page)
  assertCanvasChanged(beforeW5, afterW5, 'T4-W5b: Demo multi-bus causal trace renders cross-track arcs')
  await shot('t4-5-demo-pipeline')

  // ---------------------------------------------------------------------------
  // Workflow 6: Full-Stack RCA (F1 Diff + F2 Contracts + F3 Pipeline together)
  // ---------------------------------------------------------------------------
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f3PipelineVcd)
  const w6DecoderIds = []
  try {
    const uartId = await callEngine(page, 'addDecoder', { kind: 'uart', channel: 0, baud: 115200, format: 'ascii' })
    w6DecoderIds.push(uartId)
    const spiId = await callEngine(page, 'addDecoder', { kind: 'spi', clk: 3, mosi: 4, miso: 5, cs: 6, format: 'hex' })
    w6DecoderIds.push(spiId)
    const pwmId = await callEngine(page, 'addDecoder', { kind: 'pwm', channel: 7, activeHigh: true })
    w6DecoderIds.push(pwmId)
    await callEngine(page, 'decode', uartId)
    await callEngine(page, 'decode', spiId)
    await callEngine(page, 'decode', pwmId)
    await waitForDecodeDone(page)

    // F1: Pin baseline capture
    const f3Names = await getChannelNames(page)
    await callEngine(page, 'pinReference', null, f3Names)
    assert((await callEngine(page, 'referenceStatus')) !== null, 'T4-W6a: F1 Reference pinned for full-stack RCA')

    // F2: Verify SPI setup timing contract on same capture
    const f2OnF3 = await callEngine(page, 'suggestTimingContracts')
    const f2Results = await callEngine(page, 'evaluateTimingContracts', f2OnF3, null, null)
    assert(Array.isArray(f2Results) && f2Results.length >= 1, 'T4-W6b: F2 SPI timing contracts evaluated alongside F3 capture')

    // F3: Trace 4-stage UART -> GPIO -> SPI -> PWM pipeline using shared F3 serde probe/builder
    const w6Shapes = await resolvePipelineShapes(page, f3Names)
    const { report: w6Trace } = await buildF3CustomSpec(page, uartId, spiId, pwmId, w6Shapes, {
      id: 'w6_rca',
      name: 'Full-Stack RCA Pipeline'
    })
    const expectedBottleneck = w6Trace.hopStats?.length === 3 ? 1 : 2
    assert(
      w6Trace.completeCount === 3 &&
        w6Trace.stalledCount === 1 &&
        w6Trace.clippedCount === 1 &&
        w6Trace.bottleneckHopIndex === expectedBottleneck,
      `T4-W6c: Full-stack RCA pinpointed Complete=3, Stalled=1, Clipped=1, Bottleneck=Hop${expectedBottleneck}`
    )
    await shot('t4-6-fullstack-rca')
  } finally {
    await removeDecoders(page, w6DecoderIds)
    await callEngine(page, 'clearReference').catch(() => {})
  }
  console.log('TIER 4 ALL 6 WORKFLOWS PASSED!')
}
