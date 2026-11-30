import {
  assert,
  assertCanvasChanged,
  assertClose,
  callEngine,
  clearAllDecoders,
  findContractViolationRow,
  getChannelNames,
  getPerDivText,
  normEnum,
  openFileViaUi,
  openInspectorTab,
  resetSettings,
  runAutoDetectAndAddAll,
  runCommandPalette,
  sampleCanvasState,
  selectDemoAndCapture,
  waitForCanvasSettled,
  waitForContractsSettled,
  waitForDecodeDone,
  withStubbedDialogs
} from './helpers.mjs'

async function resolveContractEnums(page, sampleRule = null) {
  let enums = {
    rising: 'rising',
    falling: 'falling',
    any: 'any',
    next: 'next',
    prev: 'prev'
  }
  if (sampleRule) {
    const isPascal = /^[A-Z]/.test(String(sampleRule.sourceEdge ?? ''))
    enums = isPascal
      ? { rising: 'Rising', falling: 'Falling', any: 'Any', next: 'Next', prev: 'Prev' }
      : { rising: 'rising', falling: 'falling', any: 'any', next: 'next', prev: 'prev' }
    return enums
  }
  // Probe minimal rule against current capture if no suggested rule exists
  for (const style of [
    { rising: 'rising', falling: 'falling', any: 'any', next: 'next', prev: 'prev' },
    { rising: 'Rising', falling: 'Falling', any: 'Any', next: 'Next', prev: 'Prev' }
  ]) {
    try {
      await callEngine(
        page,
        'evaluateTimingContracts',
        [
          {
            id: '__probe',
            name: 'probe',
            sourceCh: 0,
            sourceEdge: style.rising,
            targetCh: 0,
            targetEdge: style.falling,
            search: style.next,
            qualifierCh: null,
            qualifierHigh: false,
            minNs: 0,
            maxNs: 1000,
            timeoutNs: null
          }
        ],
        null,
        null
      )
      return style
    } catch {
      // Try next casing
    }
  }
  return enums
}

async function addAndEvaluateCustomContractInUi(sec, { name, sourceCh, targetCh, minNs, maxNs }) {
  const page = sec.page()
  const addBtn = sec
    .locator('[data-testid="contracts-add-btn"], [data-testid="contract-add-btn"], button', {
      hasText: /add|\+\s*rule|new\s*rule|custom/i
    })
    .first()
  if ((await addBtn.count()) > 0 && (await sec.locator('input[type="number"]').count()) < 2) {
    await addBtn.click()
    await sec.locator('[data-testid="contracts-rule-form"]').waitFor({ state: 'visible', timeout: 5_000 })
  }

  const nameInput = sec.locator('[data-testid="contract-name-input"], input[type="text"], input[placeholder*="name" i]').first()
  assert((await nameInput.count()) > 0, 'ContractsPanel renders rule name input')
  await nameInput.fill(name)

  const numInputs = sec.locator('input[type="number"]')
  assert((await numInputs.count()) >= 2, 'ContractsPanel renders min/max bound numeric inputs')
  await numInputs.nth(0).fill(String(minNs))
  await numInputs.nth(1).fill(String(maxNs))

  // Select source/target channels and falling->rising edges when matching controls are rendered
  const selects = sec.locator('select')
  const selCount = await selects.count()
  if (selCount >= 2) {
    await selects.nth(0).selectOption(String(sourceCh)).catch(() => {})
    const edgeSel0 = selects.filter({ has: sec.locator('option', { hasText: /falling/i }) }).first()
    if ((await edgeSel0.count()) > 0) {
      const fVal = await edgeSel0.locator('option', { hasText: /falling/i }).first().getAttribute('value')
      if (fVal) await edgeSel0.selectOption(fVal).catch(() => {})
    }
    const chSelects = selects.filter({ has: sec.locator(`option[value="${targetCh}"]`) })
    if ((await chSelects.count()) >= 2) {
      await chSelects.nth(0).selectOption(String(sourceCh)).catch(() => {})
      await chSelects.nth(1).selectOption(String(targetCh)).catch(() => {})
    } else {
      await selects.nth(1).selectOption(String(targetCh)).catch(() => {})
    }
  }

  // Submit/save the custom rule if a dedicated Save/Create/Add button is present
  const saveBtn = sec
    .locator('[data-testid="contract-save-btn"], [data-testid="contract-submit-btn"], [data-testid="contracts-rule-form"] button, form button[type="submit"]')
    .filter({ hasText: /save|create|submit|apply/i })
    .first()
  if ((await saveBtn.count()) > 0) {
    await saveBtn.click()
    await page.waitForSelector('[data-testid="contracts-rule-form"]', { state: 'detached', timeout: 5_000 }).catch(() => {})
    await sec.locator('[data-testid="contract-card"]').first().waitFor({ state: 'visible', timeout: 5_000 })
  }

  const evalBtn = sec
    .locator('[data-testid="contracts-run-btn"], [data-testid="contract-eval-btn"], button', { hasText: /eval|run|check/i })
    .first()
  assert((await evalBtn.count()) > 0, 'ContractsPanel has Evaluate/Run button')
  await evalBtn.click()
  await waitForContractsSettled(page, true)
  return evalBtn
}

export async function runF2ContractsTests({ page, app, shot, fixtures }) {
  console.log('\n=== F2: TIMING CONTRACTS (TIERS 1-3) ===')
  await resetSettings(page, app)

  // ---------------------------------------------------------------------------
  // TIER 1: Happy Path (Features #5-#8, >= 20 checks)
  // ---------------------------------------------------------------------------
  // #6 Auto-suggest from active decoders on Demo capture
  await selectDemoAndCapture(page, '0.1')
  await runAutoDetectAndAddAll(page)

  const contractsSec = await openInspectorTab(page, 'Contracts')
  const suggestBtn = contractsSec
    .locator('[data-testid="contracts-suggest-btn"], [data-testid="contract-suggest-btn"], button', { hasText: /suggest|auto/i })
    .first()
  assert((await suggestBtn.count()) > 0, 'F2-T1-1a: Contracts tab exposes Auto-Suggest button')
  await suggestBtn.click()
  await contractsSec.locator('[data-testid="contract-card"]').first().waitFor({ state: 'visible', timeout: 5_000 })
  await waitForContractsSettled(page, false)

  const suggested = await callEngine(page, 'suggestTimingContracts')
  assert(Array.isArray(suggested) && suggested.length >= 2, `F2-T1-1b: suggestTimingContracts returned ${suggested?.length} rules`)
  const ruleNames = suggested.map((r) => `${r.id} ${r.name}`).join(' | ')
  assert(/spi|cs|clk/i.test(ruleNames), `F2-T1-2: Suggested contracts include SPI rule (${ruleNames})`)
  assert(/i2c|i²c|sda|scl/i.test(ruleNames), `F2-T1-3: Suggested contracts include I2C rule (${ruleNames})`)

  const E = await resolveContractEnums(page, suggested[0])

  const demoEval = await callEngine(page, 'evaluateTimingContracts', suggested, null, null)
  assert(
    Array.isArray(demoEval) && demoEval.length === suggested.length && demoEval.some((r) => r.totalPairs > 0),
    `F2-T1-4: Suggested contracts evaluate on Demo capture with > 0 pairs`
  )

  // #5 Declarative Timing Contract Rules on f2_fast_100mhz.vcd
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f2FastVcd)
  await openInspectorTab(page, 'Contracts')

  const csToClkRule = {
    id: 'cs_setup_100_500',
    name: 'CS Fall -> CLK Rise (while CS Low)',
    sourceCh: 3, // CS
    sourceEdge: E.falling,
    targetCh: 0, // CLK
    targetEdge: E.rising,
    search: E.next,
    qualifierCh: 3,
    qualifierHigh: false, // while CS == Low
    minNs: 100,
    maxNs: 500,
    timeoutNs: null
  }

  // Submit & evaluate custom rule in UI (guaranteed to produce violations in UI!)
  const evalBtn = await addAndEvaluateCustomContractInUi(contractsSec, {
    name: csToClkRule.name,
    sourceCh: 3,
    targetCh: 0,
    minNs: 100,
    maxNs: 500
  })
  assert(
    (await contractsSec.innerText()).includes(csToClkRule.name) ||
      /100|500|fail|pass|pair/i.test(await contractsSec.innerText()),
    'F2-T1-5: Custom contract rule submitted and evaluated in ContractsPanel UI'
  )

  const [fastRes] = await callEngine(page, 'evaluateTimingContracts', [csToClkRule], null, null)
  assert(fastRes != null, 'F2-T1-6: evaluateTimingContracts returned result for CS->CLK rule')
  assert(fastRes.totalPairs === 5, `F2-T1-7: CS->CLK paired 5 events (got ${fastRes.totalPairs})`)
  assert(fastRes.failed === 2, `F2-T1-8: CS->CLK detected exactly 2 failures (50ns TooShort + 800ns TooLong, got ${fastRes.failed})`)
  assert(fastRes.unpaired >= 1, `F2-T1-9: CS->CLK detected trailing unpaired CS falling edge (got ${fastRes.unpaired})`)
  assert(
    fastRes.totalPairs - fastRes.failed === 3 && fastRes.passed >= 1 && fastRes.passed <= 3,
    `F2-T1-10: Remaining 3 pairs (200ns, 100ns, 300ns) did not fail (passed=${fastRes.passed}, marginal=${fastRes.marginal})`
  )

  // #5.4 Prev search direction (CLK Rising -> Prev CS Falling)
  const clkPrevCsRule = {
    id: 'clk_prev_cs',
    name: 'CLK Rise -> Prev CS Fall (while CS Low)',
    sourceCh: 0,
    sourceEdge: E.rising,
    targetCh: 3,
    targetEdge: E.falling,
    search: E.prev,
    qualifierCh: 3,
    qualifierHigh: false,
    minNs: 100,
    maxNs: 500,
    timeoutNs: null
  }
  const [prevRes] = await callEngine(page, 'evaluateTimingContracts', [clkPrevCsRule], null, null)
  assert(
    prevRes.totalPairs === 5 && prevRes.unpaired === 35 && prevRes.failed >= 2,
    `F2-T1-11: Prev search 1-to-1 pairing evaluated cleanly (pairs=${prevRes.totalPairs}, unpaired=${prevRes.unpaired}, failed=${prevRes.failed})`
  )
  const clkPulsePrevRule = {
    id: 'clk_fall_prev_rise',
    name: 'CLK Fall -> Prev CLK Rise (while CS Low)',
    sourceCh: 0,
    sourceEdge: E.falling,
    targetCh: 0,
    targetEdge: E.rising,
    search: E.prev,
    qualifierCh: 3,
    qualifierHigh: false,
    minNs: 100,
    maxNs: 500,
    timeoutNs: null
  }
  const [multiPrevRes] = await callEngine(page, 'evaluateTimingContracts', [clkPulsePrevRule], null, null)
  assert(
    multiPrevRes.totalPairs === 40 && multiPrevRes.failed === 0 && multiPrevRes.unpaired === 0,
    `F2-T1-11b: Multi-pair 1-to-1 Prev rule evaluated 40 CLK pulses cleanly (pairs=${multiPrevRes.totalPairs}, failed=${multiPrevRes.failed}, unpaired=${multiPrevRes.unpaired})`
  )

  // #5.5 EdgeKind::Any rule
  const anyEdgeRule = {
    id: 'clk_any',
    name: 'CLK Any -> Next CS Rising',
    sourceCh: 0,
    sourceEdge: E.any,
    targetCh: 3,
    targetEdge: E.rising,
    search: E.next,
    qualifierCh: null,
    qualifierHigh: false,
    minNs: 100,
    maxNs: 50000,
    timeoutNs: null
  }
  const [anyRes] = await callEngine(page, 'evaluateTimingContracts', [anyEdgeRule], null, null)
  assert(anyRes.totalPairs > 0, `F2-T1-12: EdgeKind::Any evaluated cleanly (pairs=${anyRes.totalPairs})`)

  // #7 Margin Distribution & Quantization Guardrail
  assertClose(fastRes.minNs, 50, 10, 'F2-T1-13: Margin minNs ≈ 50 ns')
  assertClose(fastRes.maxNs, 800, 10, 'F2-T1-14: Margin maxNs ≈ 800 ns')
  assertClose(fastRes.medianNs, 200, 15, 'F2-T1-15: Margin medianNs ≈ 200 ns')
  assert(
    fastRes.p5Ns <= fastRes.medianNs && fastRes.medianNs <= fastRes.p95Ns && fastRes.p95Ns <= fastRes.maxNs,
    `F2-T1-16: Ordered percentiles p5(${fastRes.p5Ns}) <= med(${fastRes.medianNs}) <= p95(${fastRes.p95Ns}) <= max(${fastRes.maxNs})`
  )
  assert(
    Array.isArray(fastRes.histogramBins) && fastRes.histogramBins.length === 16,
    `F2-T1-17: Histogram has 16 bins (got ${fastRes.histogramBins?.length})`
  )
  const histSum = fastRes.histogramBins.reduce((acc, b) => acc + (b.count ?? b), 0)
  assert(histSum === fastRes.totalPairs, `F2-T1-18: 16-bin histogram counts sum to totalPairs (${histSum} === ${fastRes.totalPairs})`)
  assertClose(fastRes.quantumNs, 10, 0.5, 'F2-T1-19: 100 MHz capture has quantumNs == 10 ns')
  assert(
    typeof fastRes.quantizationWarning === 'string' &&
      fastRes.quantizationWarning.includes('0.0 ns') &&
      !fastRes.quantizationWarning.includes('-300.0 ns'),
    `F2-T1-20a: 100 MHz boundary pair quantizationWarning reports 0.0 ns and not -300.0 ns (got ${fastRes.quantizationWarning})`
  )
  const [nonMarginal100MhzRes] = await callEngine(
    page,
    'evaluateTimingContracts',
    [{ ...csToClkRule, id: 'cs_setup_non_marginal', minNs: 80 }],
    null,
    null
  )
  assert(
    !nonMarginal100MhzRes.quantizationWarning,
    `F2-T1-20: Non-marginal 100 MHz rule has no quantizationWarning (got ${nonMarginal100MhzRes.quantizationWarning})`
  )

  // #8 Cross-Channel Dimension Bracket Overlay + Violation Click Glide
  // Click a violation row produced by our evaluated csToClkRule (50ns TooShort / 800ns TooLong)
  const violItem = await findContractViolationRow(contractsSec)
  const canvasBeforeBracket = await sampleCanvasState(page)
  assert((await violItem.count()) > 0, 'F2-T1-21a: ContractsPanel renders clickable violation row for custom rule')
  await violItem.click()
  await page.waitForTimeout(550)
  const canvasAfterBracket = await sampleCanvasState(page)
  assertCanvasChanged(canvasBeforeBracket, canvasAfterBracket, 'F2-T1-21b: Clicking violation renders cross-channel bracket on Canvas')
  await shot('f2-timing-bracket')

  // Command Palette entry (handle optional badge inside tab button)
  await openInspectorTab(page, 'Markers')
  await runCommandPalette(page, 'Timing Contracts', /timing contract/i)
  await page.waitForTimeout(150)
  const activeContractsTab = contractsSec
    .locator('.tabs button.tab.on')
    .filter({ hasText: /^\s*Contracts(?:\s|\d|$)/i })
  assert(
    (await activeContractsTab.count()) === 1,
    'F2-T1-22: Command Palette Timing Contracts entry activates Contracts inspector tab'
  )

  // ---------------------------------------------------------------------------
  // TIER 2: Boundary, Corner & Negative Cases (Features #5-#8, >= 20 checks)
  // ---------------------------------------------------------------------------
  // #5 Boundary/Negative
  const invertedRule = { ...csToClkRule, id: 'inverted', minNs: 500, maxNs: 100 }
  const invRes = await callEngine(page, 'evaluateTimingContracts', [invertedRule], null, null).catch((e) => ({ err: String(e) }))
  if (invRes?.err) {
    assert(
      !/unknown engine method/i.test(invRes.err) && /min|max|bound|range|invalid|invert/i.test(invRes.err),
      `F2-T2-1: Inverted bounds (minNs > maxNs) rejected with descriptive error (${invRes.err})`
    )
  } else {
    assert(
      Array.isArray(invRes) && invRes.length === 1 && invRes[0].passed === 0,
      'F2-T2-1: Inverted bounds (minNs > maxNs) yields 0 passing pairs'
    )
  }

  const badChRule = { ...csToClkRule, id: 'badch', sourceCh: 99, targetCh: 99 }
  const badChRes = await callEngine(page, 'evaluateTimingContracts', [badChRule], null, null).catch((e) => ({ err: String(e) }))
  if (badChRes?.err) {
    assert(
      !/unknown engine method/i.test(badChRes.err) && /channel|range|invalid|index|out/i.test(badChRes.err),
      `F2-T2-2: Out-of-range channel (99) rejected with descriptive error (${badChRes.err})`
    )
  } else {
    assert(
      Array.isArray(badChRes) && badChRes.length === 1 && badChRes[0].totalPairs === 0,
      'F2-T2-2: Out-of-range channel index (99) handles gracefully with 0 pairs'
    )
  }

  // Qualifier filtering test: CLK rising -> Next CLK falling WITHOUT vs WITH while CS==Low!
  const clkPulseUnqual = {
    id: 'unqual',
    name: 'CLK pulse unqualified',
    sourceCh: 0,
    sourceEdge: E.rising,
    targetCh: 0,
    targetEdge: E.falling,
    search: E.next,
    qualifierCh: null,
    qualifierHigh: false,
    minNs: 10,
    maxNs: 1000,
    timeoutNs: null
  }
  const clkPulseQual = { ...clkPulseUnqual, id: 'qual', name: 'CLK pulse CS==Low', qualifierCh: 3, qualifierHigh: false }
  const [unqualRes, qualRes] = await callEngine(page, 'evaluateTimingContracts', [clkPulseUnqual, clkPulseQual], null, null)
  assert(
    unqualRes.totalPairs === qualRes.totalPairs + 2,
    `F2-T2-3: Qualifier while CS==Low filtered exactly 2 stray CLK pulses while CS==High (${unqualRes.totalPairs} vs ${qualRes.totalPairs})`
  )

  // Windowed evaluation [0..25_000 ns] => 2500 samples @ 100 MHz (captures pairs 1, 2, 3 only!)
  const [winRes] = await callEngine(page, 'evaluateTimingContracts', [csToClkRule], 0, 2500)
  assert(winRes.totalPairs === 3, `F2-T2-4: Windowed evaluation [0..2500] sliced to 3 pairs (got ${winRes.totalPairs})`)

  // Same-channel rule (CLK pulse width)
  assert(qualRes.totalPairs === 40, `F2-T2-5: Same-channel CLK pulse rule measured 40 qualified pulses (got ${qualRes.totalPairs})`)

  // #6 Auto-Suggest Boundary/Negative
  await withStubbedDialogs(app, { confirmResponse: 0 }, async () => {
    await page.locator('.icon-btn[title="Clear capture"]').click()
    await page.waitForSelector('.empty-title', { timeout: 5_000 })
  })
  const emptySuggest = await callEngine(page, 'suggestTimingContracts')
  assert(Array.isArray(emptySuggest) && emptySuggest.length === 0, 'F2-T2-6: suggestTimingContracts on empty capture returns []')

  await selectDemoAndCapture(page, '0.1')
  await clearAllDecoders(page)
  const analyzersSec = page.locator('.section', { hasText: 'Analyzers' })
  // Verify UART-only auto-suggests its start-data-low rule (contracts.rs:916-936)
  await analyzersSec.locator('.pill', { hasText: 'UART' }).click()
  await waitForDecodeDone(page)
  const uartOnlySuggest = await callEngine(page, 'suggestTimingContracts')
  assert(
    Array.isArray(uartOnlySuggest) &&
      uartOnlySuggest.length === 1 &&
      /^uart-.*-start-data-low$/.test(uartOnlySuggest[0]?.id ?? ''),
    `F2-T2-7a: suggestTimingContracts with only UART decoder returns 1 uart-*-start-data-low rule (got ${uartOnlySuggest?.map((r) => r.id).join(', ')})`
  )

  // Remove UART and add an unsupported decoder (PWM via More popover) -> returns []
  await clearAllDecoders(page)
  await analyzersSec.locator('.pill', { hasText: 'More' }).click()
  await page.locator('.popover.analyzer-menu .analyzer-opt', { hasText: 'PWM' }).click()
  await waitForDecodeDone(page)
  const pwmOnlySuggest = await callEngine(page, 'suggestTimingContracts')
  assert(
    Array.isArray(pwmOnlySuggest) && pwmOnlySuggest.length === 0,
    `F2-T2-7: suggestTimingContracts with unsupported PWM-only decoder returns [] (got ${pwmOnlySuggest?.length})`
  )
  await clearAllDecoders(page)

  // Demo with all 4 decoders -> unique IDs
  await runAutoDetectAndAddAll(page)
  const allSuggest = await callEngine(page, 'suggestTimingContracts')
  assert(
    new Set(allSuggest.map((r) => r.id)).size === allSuggest.length,
    'F2-T2-8: suggestTimingContracts produces unique rule IDs'
  )

  // Evaluate empty rule array
  const emptyEval = await callEngine(page, 'evaluateTimingContracts', [], null, null)
  assert(Array.isArray(emptyEval) && emptyEval.length === 0, 'F2-T2-9: evaluateTimingContracts([]) returns []')

  // #7 Boundary/Negative: Exact bounds, TooShort, TooLong, Unpaired, Quantization
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f2FastVcd)
  const [exactRes] = await callEngine(page, 'evaluateTimingContracts', [csToClkRule], null, null)
  const vKinds = exactRes.violations.map((v) => ({ kind: normEnum(v.kind), deltaNs: v.deltaNs }))
  const hasTooShort50 = vKinds.some((v) => v.kind === 'tooshort' && Math.abs(v.deltaNs - 50) <= 10)
  const hasTooLong800 = vKinds.some((v) => v.kind === 'toolong' && Math.abs(v.deltaNs - 800) <= 10)
  const boundary100IsTooShort = vKinds.some((v) => v.kind === 'tooshort' && Math.abs(v.deltaNs - 100) <= 5)
  assert(hasTooShort50, 'F2-T2-10: 50 ns < 100 ns is classified as TooShort')
  assert(hasTooLong800, 'F2-T2-11: 800 ns > 500 ns is classified as TooLong')
  assert(!boundary100IsTooShort, 'F2-T2-12: Exact lower boundary delta == minNs (100 ns) is NOT classified as TooShort')
  assert(exactRes.unpaired >= 1, `F2-T2-13: Trailing unpaired CS fall reports unpaired=${exactRes.unpaired}`)

  // Zero-match rule (CS high while CS falls is impossible)
  const zeroMatchRule = { ...csToClkRule, id: 'impossible', qualifierCh: 3, qualifierHigh: true }
  const [zeroMatchRes] = await callEngine(page, 'evaluateTimingContracts', [zeroMatchRule], null, null)
  assert(
    zeroMatchRes.totalPairs === 0 && !Number.isNaN(zeroMatchRes.medianNs ?? 0),
    'F2-T2-14: Zero-matching rule returns totalPairs=0 without NaN percentiles'
  )

  // Quantization guardrail: 2 MHz (quantum = 500 ns)
  await openFileViaUi(page, app, fixtures.f2CoarseVcd)
  const coarseRule = { ...csToClkRule, id: 'coarse_tight', minNs: 100, maxNs: 2000 }
  const [coarseRes] = await callEngine(page, 'evaluateTimingContracts', [coarseRule], null, null)
  assertClose(coarseRes.quantumNs, 500, 1, 'F2-T2-15: 2 MHz capture has quantumNs == 500 ns')
  assert(
    typeof coarseRes.quantizationWarning === 'string' && coarseRes.quantizationWarning.length > 0,
    `F2-T2-16: 2 MHz capture triggers quantizationWarning ("${coarseRes.quantizationWarning}")`
  )
  assert(coarseRes.totalPairs === 3 && coarseRes.unpaired >= 1, 'F2-T2-17: 2 MHz coarse capture evaluates 3 pairs + 1 unpaired')

  // Verify UI renders quantization warning when Coarse 2 MHz rule is evaluated
  await openInspectorTab(page, 'Contracts')
  await runAutoDetectAndAddAll(page)
  await suggestBtn.click()
  await contractsSec.locator('[data-testid="contract-card"]').first().waitFor({ state: 'visible', timeout: 5_000 })
  await waitForContractsSettled(page, false)
  await evalBtn.click()
  await waitForContractsSettled(page, true)
  assert(
    /500\s*ns|quantiz|resolution|±/i.test(await contractsSec.innerText()),
    'F2-T2-18: ContractsPanel UI displays quantization guardrail warning on 2 MHz capture'
  )

  // #8 Canvas bracket edge cases
  // Clearing capture leaves no crash when switching back to Contracts
  await withStubbedDialogs(app, { confirmResponse: 0 }, async () => {
    await page.locator('.icon-btn[title="Clear capture"]').click()
    await page.waitForSelector('.empty-title', { timeout: 5_000 })
  })
  await openInspectorTab(page, 'Contracts')
  assert(await contractsSec.isVisible(), 'F2-T2-19: ContractsPanel stays stable after clearing capture')

  // Re-evaluate custom failing contract at zoomed-in state keeps bracket rendering functional (unconditional!)
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f2FastVcd)
  await openInspectorTab(page, 'Contracts')
  await addAndEvaluateCustomContractInUi(contractsSec, {
    name: 'Zoom Bracket Check',
    sourceCh: 3,
    targetCh: 0,
    minNs: 100,
    maxNs: 500
  })
  const prevPerDivZoom = await getPerDivText(page)
  assert(Boolean(prevPerDivZoom), 'F2-T2-20pre: StatusBar reports initial / div zoom text before zooming')
  const plotBoxZoom = await page.locator('.plot').boundingBox().catch(() => null)
  if (plotBoxZoom && typeof page.mouse?.move === 'function') {
    await page.mouse.move(plotBoxZoom.x + plotBoxZoom.width / 2, plotBoxZoom.y + plotBoxZoom.height / 2)
  }
  await page.evaluate(() => document.activeElement?.blur?.())
  const zoomFocusClean = await page.evaluate(() => !document.activeElement?.closest?.('input, select, textarea'))
  assert(zoomFocusClean, 'F2-T2-20pre2: Active element is not an input/select/textarea before zoom shortcut')
  await page.keyboard.press('=')
  await page.keyboard.press('=')
  await page.waitForFunction(
    (prev) => {
      const cur = [...document.querySelectorAll('.statusbar .mono')].find((e) => e.textContent?.endsWith('/ div'))?.textContent ?? ''
      return Boolean(cur) && cur !== prev
    },
    prevPerDivZoom,
    { timeout: 5_000 }
  )
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))))
  await waitForCanvasSettled(page)
  const violZoom = await findContractViolationRow(contractsSec)
  assert((await violZoom.count()) > 0, 'F2-T2-20a: ContractsPanel renders clickable violation row when zoomed in')
  const b0 = await sampleCanvasState(page)
  await violZoom.click()
  await page.waitForTimeout(550)
  const b1 = await sampleCanvasState(page)
  assertCanvasChanged(b0, b1, 'F2-T2-20: Clicking violation from zoomed-in view glides and paints bracket')

  // ---------------------------------------------------------------------------
  // TIER 3: Pairwise Combinations (F2)
  // ---------------------------------------------------------------------------
  // Pair 1: Auto-Detect + Suggest Contracts + Evaluate + UI Stats (Demo)
  await resetSettings(page, app)
  await selectDemoAndCapture(page, '0.1')
  await runAutoDetectAndAddAll(page)
  await openInspectorTab(page, 'Contracts')
  await suggestBtn.click()
  await contractsSec.locator('[data-testid="contract-card"]').first().waitFor({ state: 'visible', timeout: 5_000 })
  await waitForContractsSettled(page, false)
  await evalBtn.click()
  await waitForContractsSettled(page, true)
  const demoPanelText = await contractsSec.innerText()
  assert(/pass|fail|pair|min|med|p95/i.test(demoPanelText), 'F2-T3-Pair1: Auto-Detect + Suggest + Evaluate renders full stats in UI')

  // Pair 2: Qualifier + Prev search + 16-bin histogram
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f2FastVcd)
  const [p2Res] = await callEngine(page, 'evaluateTimingContracts', [clkPrevCsRule], null, null)
  assert(p2Res.histogramBins.length === 16 && p2Res.failed >= 2, 'F2-T3-Pair2: Qualifier + Prev search + 16-bin histogram verified')

  // Pair 3: Command Palette Timing Contracts + Coarse Quantization Warning
  await openFileViaUi(page, app, fixtures.f2CoarseVcd)
  await runAutoDetectAndAddAll(page)
  await runCommandPalette(page, 'Timing Contracts', /timing contract/i)
  await suggestBtn.click()
  await contractsSec.locator('[data-testid="contract-card"]').first().waitFor({ state: 'visible', timeout: 5_000 })
  await waitForContractsSettled(page, false)
  await evalBtn.click()
  await waitForContractsSettled(page, true)
  assert(/quantiz|500\s*ns|±/i.test(await contractsSec.innerText()), 'F2-T3-Pair3: Command Palette + Coarse 2 MHz Quantization Warning visible')

  // Pair 4: EdgeKind::Any + Windowed [0..2500] evaluation + 16-bin Histogram
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f2FastVcd)
  const [p4Res] = await callEngine(page, 'evaluateTimingContracts', [anyEdgeRule], 0, 2500)
  assert(
    p4Res.totalPairs > 0 && p4Res.histogramBins.length === 16,
    `F2-T3-Pair4: EdgeKind::Any + Windowed evaluation + 16-bin histogram (pairs=${p4Res.totalPairs})`
  )

  // Pair 5: Pin Reference (F1) + Suggest Timing Contracts (F2) on same Demo capture
  await resetSettings(page, app)
  await selectDemoAndCapture(page, '0.1')
  await runAutoDetectAndAddAll(page)
  const p5Names = await getChannelNames(page)
  await callEngine(page, 'pinReference', null, p5Names)
  const p5Contracts = await callEngine(page, 'suggestTimingContracts')
  assert(
    (await callEngine(page, 'referenceStatus')) !== null && Array.isArray(p5Contracts) && p5Contracts.length >= 2,
    'F2-T3-Pair5: Pin Reference (F1) + Suggest Timing Contracts (F2) interoperate on Demo capture'
  )
  await callEngine(page, 'clearReference')

  console.log('F2 ALL TIERS PASSED!')
}
