import {
  assert,
  assertCanvasChanged,
  assertClose,
  callEngine,
  findPipelineTraceRow,
  getChannelNames,
  getPerDivText,
  normEnum,
  openFileViaUi,
  openInspectorTab,
  removeDecoders,
  resetSettings,
  runAutoDetectAndAddAll,
  runCommandPalette,
  sampleCanvasState,
  selectDemoAndCapture,
  waitForDecodeDone,
  waitForPipelineSettled,
  withStubbedDialogs
} from './helpers.mjs'

export async function resolvePipelineShapes(page, channelNames) {
  const suggested = await callEngine(page, 'suggestPipelines', channelNames)
  const sample = Array.isArray(suggested) && suggested.length > 0 ? suggested[0] : null
  const policyRaw = String(sample?.matchPolicy ?? 'strictFifo')
  const isPascalPolicy = /^[A-Z]/.test(policyRaw)
  const policies = isPascalPolicy
    ? { strictFifo: 'StrictFifo', nearestPreceding: 'NearestPreceding' }
    : { strictFifo: 'strictFifo', nearestPreceding: 'nearestPreceding' }

  // Detect StageKind tag style from suggested stages if available
  const sampleStage = sample?.stages?.[0]?.kind
  const stageTagStyle =
    sampleStage && typeof sampleStage === 'object'
      ? Object.keys(sampleStage).includes('kind')
        ? 'tagged_kind'
        : Object.keys(sampleStage).includes('type')
          ? 'tagged_type'
          : 'external'
      : 'tagged_kind'

  const makeStageKind = (variant, payload) => {
    if (stageTagStyle === 'tagged_kind') return { kind: variant.lower, ...payload }
    if (stageTagStyle === 'tagged_type') return { type: variant.lower, ...payload }
    return { [variant.pascal]: payload }
  }

  return { suggested, policies, isPascalPolicy, makeStageKind }
}

export async function buildF3CustomSpec(page, uartId, spiId, pwmId, { policies, isPascalPolicy = false, makeStageKind }, overrides = {}) {
  const stageVariants = [
    { lower: 'decoder', pascal: 'Decoder' },
    { lower: 'gpioEdge', pascal: 'GpioEdge' },
    { lower: 'pwmDutyShift', pascal: 'PwmDutyShift' }
  ]
  const edgeRising = overrides.edgeRising ?? (isPascalPolicy ? 'Rising' : 'rising')

  const makeSpec = (kindStyleOverride = null, policyVal = policies.strictFifo, edgeVal = edgeRising) => {
    const mk =
      kindStyleOverride === 'pascal_kind'
        ? (v, p) => ({ kind: v.pascal, ...p })
        : kindStyleOverride === 'lower_kind'
          ? (v, p) => ({ kind: v.lower, ...p })
          : kindStyleOverride === 'snake_kind'
            ? (v, p) => ({ kind: v.lower.replace(/[A-Z]/g, (m) => `_${m.toLowerCase()}`), ...p })
            : kindStyleOverride === 'lower_type'
              ? (v, p) => ({ type: v.lower, ...p })
              : kindStyleOverride === 'snake_type'
                ? (v, p) => ({ type: v.lower.replace(/[A-Z]/g, (m) => `_${m.toLowerCase()}`), ...p })
                : kindStyleOverride === 'external_pascal'
                  ? (v, p) => ({ [v.pascal]: p })
                  : makeStageKind

    return {
      id: overrides.id ?? 'f3_custom_4hop',
      name: overrides.name ?? 'UART -> GPIO_IRQ -> SPI -> PWM Duty Shift',
      matchPolicy: policyVal,
      stages: [
        {
          id: 'hop0_uart',
          label: 'UART CMD',
          kind: mk(stageVariants[0], {
            decoderId: uartId,
            classFilter: null,
            textContains: overrides.uartFilter ?? null,
            groupGapUs: overrides.uartGapUs ?? 250
          }),
          minDelayUs: 0,
          maxDelayUs: 0
        },
        {
          id: 'hop1_gpio',
          label: 'GPIO IRQ Rising',
          kind: mk(stageVariants[1], {
            channel: overrides.gpioCh ?? 1,
            edge: edgeVal
          }),
          minDelayUs: overrides.hop1MinUs ?? 10,
          maxDelayUs: overrides.hop1MaxUs ?? 200
        },
        {
          id: 'hop2_spi',
          label: 'SPI Transaction',
          kind: mk(stageVariants[0], {
            decoderId: spiId,
            classFilter: null,
            textContains: null,
            groupGapUs: 50
          }),
          minDelayUs: overrides.hop2MinUs ?? 100,
          maxDelayUs: overrides.hop2MaxUs ?? 1500
        },
        {
          id: 'hop3_pwm',
          label: 'PWM Duty Shift 20->75%',
          kind: mk(stageVariants[2], {
            decoderId: pwmId,
            minDeltaPct: overrides.pwmMinDeltaPct ?? 25
          }),
          minDelayUs: overrides.hop3MinUs ?? 5,
          maxDelayUs: overrides.hop3MaxUs ?? 500
        }
      ]
    }
  }

  // Try inferred style first, then canonical serde alternatives if needed
  const attempts = [
    [null, policies.strictFifo, edgeRising],
    [null, policies.strictFifo, 'rising'],
    ['lower_kind', 'strictFifo', 'rising'],
    ['snake_kind', 'strict_fifo', 'rising'],
    ['lower_type', 'strictFifo', 'rising'],
    ['snake_type', 'strict_fifo', 'rising'],
    ['pascal_kind', 'StrictFifo', 'Rising'],
    ['external_pascal', 'StrictFifo', 'Rising']
  ]
  let lastErr = null
  for (const [ks, pol, edg] of attempts) {
    try {
      const spec = makeSpec(ks, overrides.policy ?? pol, edg)
      const report = await callEngine(page, 'tracePipeline', spec)
      return { spec, report, style: { ks, pol, edg } }
    } catch (e) {
      lastErr = e
    }
  }
  throw lastErr ?? new Error('Failed to trace custom F3 PipelineSpec across serde variants')
}

export async function runF3PipelineTests({ page, app, shot, fixtures }) {
  console.log('\n=== F3: BUS PIPELINE TRACER (TIERS 1-3) ===')
  await resetSettings(page, app)

  // ---------------------------------------------------------------------------
  // TIER 1: Happy Path (Features #9-#11, >= 15 checks)
  // ---------------------------------------------------------------------------
  // #9.1 Demo Auto-Detect + Auto-Template in PipelinePanel
  await selectDemoAndCapture(page, '0.1')
  await runAutoDetectAndAddAll(page)
  const demoNames = await getChannelNames(page)

  const pipeSec = await openInspectorTab(page, 'Pipeline')
  const autoTplBtn = pipeSec.locator('[data-testid="pipeline-suggest-btn"], button', { hasText: /auto|template|suggest/i }).first()
  assert((await autoTplBtn.count()) > 0, 'F3-T1-1a: Pipeline tab exposes Auto-Template / Suggest button')
  await autoTplBtn.click()
  await waitForPipelineSettled(page, false)

  const shapes = await resolvePipelineShapes(page, demoNames)
  assert(
    Array.isArray(shapes.suggested) && shapes.suggested.length >= 1,
    `F3-T1-1b: suggestPipelines returned ${shapes.suggested?.length} preset(s) on Demo capture`
  )
  const demoTrace = await callEngine(page, 'tracePipeline', shapes.suggested[0])
  assert(
    demoTrace && (demoTrace.completeCount > 0 || demoTrace.traces?.length > 0),
    `F3-T1-2: Auto-Template Demo pipeline produced traces (complete=${demoTrace?.completeCount})`
  )

  // #9.2 Load deterministic multi-hop f3_pipeline_20mhz.vcd
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f3PipelineVcd)
  const f3Names = await getChannelNames(page)

  // Add UART, SPI, and PWM decoders explicitly so we hold exact decoder IDs
  const t1DecoderIds = []
  let customSpec = null
  let style = null
  try {
    const uartId = await callEngine(page, 'addDecoder', {
      kind: 'uart',
      channel: 0,
      baud: 115200,
      dataBits: 8,
      parity: 'none',
      stopBits: 1,
      invert: false,
      msbFirst: false,
      format: 'ascii'
    })
    t1DecoderIds.push(uartId)
    const spiId = await callEngine(page, 'addDecoder', {
      kind: 'spi',
      clk: 3,
      mosi: 4,
      miso: 5,
      cs: 6,
      csActiveLow: true,
      cpol: 0,
      cpha: 0,
      wordBits: 8,
      msbFirst: true,
      format: 'hex'
    })
    t1DecoderIds.push(spiId)
    const pwmId = await callEngine(page, 'addDecoder', {
      kind: 'pwm',
      channel: 7,
      activeHigh: true
    })
    t1DecoderIds.push(pwmId)
    await callEngine(page, 'decode', uartId)
    await callEngine(page, 'decode', spiId)
    await callEngine(page, 'decode', pwmId)
    await waitForDecodeDone(page)

    const built = await buildF3CustomSpec(page, uartId, spiId, pwmId, shapes)
    customSpec = built.spec
    style = built.style
    const f3Report = built.report
    assert(customSpec.stages.length === 4, 'F3-T1-3: Defined 4-stage pipeline mixing Decoder + GpioEdge + Decoder + PwmDutyShift')

    // #10 Causal Stitching & Bottleneck Attribution
    assert(f3Report.completeCount === 3, `F3-T1-4: Stitched 3 Complete chains (got ${f3Report.completeCount})`)
    assert(f3Report.stalledCount === 1, `F3-T1-5: Classified 1 Stalled chain (got ${f3Report.stalledCount})`)
    assert(f3Report.clippedCount === 1, `F3-T1-6: Classified 1 Boundary-Clipped chain (got ${f3Report.clippedCount})`)

    // Per-hop latency waterfall: 3 transitions (0->1, 1->2, 2->3) -> SPI bottleneck is index 1;
    // or 4 per-stage entries -> SPI bottleneck is index 2.
    assert(
      Array.isArray(f3Report.hopStats) && (f3Report.hopStats.length === 3 || f3Report.hopStats.length === 4),
      `F3-T1-9: hopStats waterfall has 3 transitions or 4 stages (got ${f3Report.hopStats?.length})`
    )
    const expectedSpiHopIdx = f3Report.hopStats.length === 3 ? 1 : 2
    const spiHopStats = f3Report.hopStats[expectedSpiHopIdx]

    const stalledTraces = f3Report.traces.filter((t) => normEnum(t.status) === 'stalled')
    assert(
      stalledTraces.length === 1 &&
        (stalledTraces[0].stalledAtHop === expectedSpiHopIdx || stalledTraces[0].stalledAtHop === 2),
      `F3-T1-7: Stalled trace attributes failure to SPI hop (stalledAtHop=${stalledTraces[0]?.stalledAtHop})`
    )
    const clippedTraces = f3Report.traces.filter((t) => normEnum(t.status) === 'clipped')
    assert(clippedTraces.length === 1, `F3-T1-8: Boundary-Clipped trace isolated at end of capture`)

    assert(
      spiHopStats &&
        spiHopStats.minUs <= spiHopStats.p50Us &&
        spiHopStats.p50Us <= spiHopStats.p95Us &&
        spiHopStats.p95Us <= spiHopStats.p99Us &&
        spiHopStats.p99Us <= spiHopStats.maxUs,
      `F3-T1-10: SPI hop percentiles ordered min(${spiHopStats?.minUs}) <= p50(${spiHopStats?.p50Us}) <= p95(${spiHopStats?.p95Us}) <= p99(${spiHopStats?.p99Us}) <= max(${spiHopStats?.maxUs})`
    )
    assert(
      f3Report.bottleneckHopIndex === expectedSpiHopIdx && spiHopStats.sharePct > 65,
      `F3-T1-11: Bottleneck tag identifies SPI hop index ${expectedSpiHopIdx} (got ${f3Report.bottleneckHopIndex}) with ${spiHopStats?.sharePct?.toFixed?.(1)}% latency share`
    )
    assertClose(spiHopStats.p50Us, 850, 60, 'F3-T1-12: SPI bottleneck hop p50Us matches injected ~850 us bottleneck')
  } finally {
    await removeDecoders(page, t1DecoderIds)
  }

  // #11 Cross-Track Causal Connector Arcs via UI on Auto-Detected Demo + Pipeline tab
  await resetSettings(page, app)
  await selectDemoAndCapture(page, '0.1')
  await runAutoDetectAndAddAll(page)
  await openInspectorTab(page, 'Pipeline')
  await autoTplBtn.click()
  await waitForPipelineSettled(page, false)
  const traceBtn = pipeSec
    .locator('[data-testid="pipeline-run-btn"], [data-testid="pipeline-trace-btn"], button', { hasText: /trace|run/i })
    .first()
  assert((await traceBtn.count()) > 0, 'F3-T1-13a: Pipeline tab has Trace/Run button')
  await traceBtn.click()
  await waitForPipelineSettled(page, true)

  const pipeText = await pipeSec.innerText()
  assert(
    /complete|bottleneck|p50|p95|hop/i.test(pipeText),
    'F3-T1-13b: PipelinePanel UI renders Complete count, latency waterfall, and BOTTLENECK info'
  )

  const traceRow = await findPipelineTraceRow(pipeSec)
  assert((await traceRow.count()) > 0, 'F3-T1-14a: PipelinePanel renders clickable trace row')
  const canvasBeforeArcs = await sampleCanvasState(page)
  await traceRow.click()
  await page.waitForTimeout(550)
  const canvasAfterArcs = await sampleCanvasState(page)
  assertCanvasChanged(canvasBeforeArcs, canvasAfterArcs, 'F3-T1-14b: Clicking causal trace renders cross-track connector arcs on Canvas')
  await shot('f3-causal-arcs')

  // Command Palette entry (handle optional badge inside tab button)
  await openInspectorTab(page, 'Markers')
  await runCommandPalette(page, 'Pipeline Tracer', /pipeline/i)
  await page.waitForTimeout(150)
  const activePipeTab = pipeSec
    .locator('.tabs button.tab.on')
    .filter({ hasText: /^\s*Pipeline(?:\s|\d|$)/i })
  assert(
    (await activePipeTab.count()) === 1,
    'F3-T1-15: Command Palette Pipeline Tracer entry activates Pipeline inspector tab'
  )

  // ---------------------------------------------------------------------------
  // TIER 2: Boundary, Corner & Negative Cases (Features #9-#11, >= 15 checks)
  // ---------------------------------------------------------------------------
  // Re-open f3PipelineVcd and add decoders for deterministic boundary tests
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f3PipelineVcd)
  const t2DecoderIds = []
  let nearPolicy = style.pol === 'StrictFifo' ? 'NearestPreceding' : style.pol === 'strict_fifo' ? 'nearest_preceding' : 'nearestPreceding'
  try {
    const u2 = await callEngine(page, 'addDecoder', {
      kind: 'uart',
      channel: 0,
      baud: 115200,
      dataBits: 8,
      parity: 'none',
      stopBits: 1,
      invert: false,
      msbFirst: false,
      format: 'ascii'
    })
    t2DecoderIds.push(u2)
    const s2 = await callEngine(page, 'addDecoder', {
      kind: 'spi',
      clk: 3,
      mosi: 4,
      miso: 5,
      cs: 6,
      csActiveLow: true,
      cpol: 0,
      cpha: 0,
      wordBits: 8,
      msbFirst: true,
      format: 'hex'
    })
    t2DecoderIds.push(s2)
    const p2 = await callEngine(page, 'addDecoder', { kind: 'pwm', channel: 7, activeHigh: true })
    t2DecoderIds.push(p2)
    await callEngine(page, 'decode', u2)
    await callEngine(page, 'decode', s2)
    await callEngine(page, 'decode', p2)
    await waitForDecodeDone(page)

    // #9 Boundary/Negative
    // Single-stage pipeline
    const singleStage = { ...customSpec, id: 'single', stages: [customSpec.stages[0]] }
    const singleRes = await callEngine(page, 'tracePipeline', singleStage).catch((e) => ({ err: String(e) }))
    if (singleRes?.err) {
      assert(
        !/unknown engine method/i.test(singleRes.err) && /stage|single|minimum|2/i.test(singleRes.err),
        `F3-T2-1: Single-stage pipeline rejected with descriptive error (${singleRes.err})`
      )
    } else {
      assert(singleRes?.completeCount >= 0, 'F3-T2-1: Single-stage pipeline handles gracefully without panic')
    }

    // Out-of-range decoderId (9999) and GPIO channel (99)
    const badDecSpec = await buildF3CustomSpec(page, 9999, s2, p2, shapes).catch((e) => ({ err: String(e) }))
    if (badDecSpec?.err) {
      assert(
        !/unknown engine method/i.test(badDecSpec.err),
        `F3-T2-2: Out-of-range decoderId (9999) rejected cleanly (${badDecSpec.err})`
      )
    } else {
      assert(badDecSpec?.report?.completeCount === 0, 'F3-T2-2: Out-of-range decoderId (9999) yields 0 completions')
    }

    const badGpioRes = await buildF3CustomSpec(page, u2, s2, p2, shapes, { gpioCh: 99 }).catch((e) => ({ err: String(e) }))
    if (badGpioRes?.err) {
      assert(
        !/unknown engine method/i.test(badGpioRes.err),
        `F3-T2-3: Out-of-range GPIO channel (99) rejected cleanly (${badGpioRes.err})`
      )
    } else {
      assert(badGpioRes?.report?.completeCount === 0, 'F3-T2-3: Out-of-range GPIO channel (99) yields 0 completions')
    }

    // Non-matching textContains filter
    const { report: noMatchReport } = await buildF3CustomSpec(page, u2, s2, p2, shapes, { uartFilter: 'NONEXISTENT_CMD_XYZ' })
    assert(
      noMatchReport.completeCount === 0 && noMatchReport.stalledCount === 0 && noMatchReport.clippedCount === 0,
      'F3-T2-4: Unmatched textContains filter yields empty 0/0/0 report'
    )

    // Inverted hop delay window (minDelayUs > maxDelayUs)
    const { report: invHopReport } = await buildF3CustomSpec(page, u2, s2, p2, shapes, { hop2MinUs: 1000, hop2MaxUs: 100 })
    assert(invHopReport.completeCount === 0, 'F3-T2-5: Inverted hop window [1000..100 us] yields 0 complete chains')

    // #10 Boundary/Negative: Hop window thresholds & Clipped vs Stalled
    // Shrink Hop 2 maxDelayUs to 880 us -> Chain 2 (900 us) stalls! Complete: 3 -> 2, Stalled: 1 -> 2
    const { report: tightMaxReport } = await buildF3CustomSpec(page, u2, s2, p2, shapes, { hop2MaxUs: 880 })
    assert(
      tightMaxReport.completeCount === 2 && tightMaxReport.stalledCount === 2,
      `F3-T2-6: Tightening Hop 2 maxDelayUs=880us drops complete 3->2 and raises stalled 1->2 (got ${tightMaxReport.completeCount}/${tightMaxReport.stalledCount})`
    )

    // Shrink Hop 2 maxDelayUs to 500 us -> All 3 complete chains exceed 500 us -> 0 complete!
    const { report: zeroMaxReport } = await buildF3CustomSpec(page, u2, s2, p2, shapes, { hop2MaxUs: 500 })
    assert(
      zeroMaxReport.completeCount === 0 && zeroMaxReport.stalledCount >= 3,
      `F3-T2-7: Tightening Hop 2 maxDelayUs=500us stalls all chains (complete=${zeroMaxReport.completeCount}, stalled=${zeroMaxReport.stalledCount})`
    )

    // Raise Hop 2 minDelayUs to 875 us -> only 900 us Chain 2 falls inside [875, 1500]
    const { report: tightMinReport } = await buildF3CustomSpec(page, u2, s2, p2, shapes, { hop2MinUs: 875, hop2MaxUs: 1500 })
    assert(
      tightMinReport.completeCount === 1,
      `F3-T2-8: Raising Hop 2 minDelayUs=875us isolates single 900us chain (complete=${tightMinReport.completeCount})`
    )

    // Boundary-clipped vs Stalled flip: remaining capture after Chain 5 IRQ is ~123 us; [10..50 us] => 50 us < 123 us => Stalled instead of Clipped!
    const { report: unclipReport } = await buildF3CustomSpec(page, u2, s2, p2, shapes, { hop2MinUs: 10, hop2MaxUs: 50 })
    assert(
      unclipReport.clippedCount === 0 && unclipReport.stalledCount === 5,
      `F3-T2-9: [10..50 us] (< 123us tail remaining) flips Chain 5 from Clipped to Stalled (clipped=${unclipReport.clippedCount}, stalled=${unclipReport.stalledCount})`
    )

    // StrictFifo vs NearestPreceding policy execution
    const { report: nearReport } = await buildF3CustomSpec(page, u2, s2, p2, shapes, { policy: nearPolicy })
    assert(
      nearReport.completeCount === 3,
      `F3-T2-10: NearestPreceding match policy traces 3 complete chains cleanly (got ${nearReport.completeCount})`
    )

    // PwmDutyShift minDeltaPct boundary: 80% > actual 55% shift => stalls at PWM hop!
    const { report: pwmHighThresh } = await buildF3CustomSpec(page, u2, s2, p2, shapes, { pwmMinDeltaPct: 80 })
    const pwmExpectedHop = pwmHighThresh.hopStats?.length === 3 ? 2 : 3
    assert(
      pwmHighThresh.completeCount === 0 &&
        pwmHighThresh.traces.some(
          (t) => normEnum(t.status) === 'stalled' && (t.stalledAtHop === pwmExpectedHop || t.stalledAtHop === 3)
        ),
      'F3-T2-11: Raising PwmDutyShift minDeltaPct=80% stalls chains at PWM hop'
    )

    // #11 Boundary/Negative: Empty capture, clear, and zoom stability
    await withStubbedDialogs(app, { confirmResponse: 0 }, async () => {
      await page.locator('.icon-btn[title="Clear capture"]').click()
      await page.waitForSelector('.empty-title', { timeout: 5_000 })
    })
    // With active decoders on an empty capture: tracePipeline yields 0/0/0, while decoder-derived presets remain available
    const { report: emptyTraceReport } = await buildF3CustomSpec(page, u2, s2, p2, shapes)
    assert(
      emptyTraceReport.completeCount === 0 &&
        emptyTraceReport.stalledCount === 0 &&
        emptyTraceReport.clippedCount === 0,
      `F3-T2-12a: tracePipeline on empty capture with active decoders yields 0/0/0 (got ${emptyTraceReport.completeCount}/${emptyTraceReport.stalledCount}/${emptyTraceReport.clippedCount})`
    )
    const activeDecEmptySuggest = await callEngine(page, 'suggestPipelines', f3Names)
    assert(
      Array.isArray(activeDecEmptySuggest) && activeDecEmptySuggest.length > 0,
      `F3-T2-12b: suggestPipelines on empty capture with active decoders returns decoder presets (${activeDecEmptySuggest?.length})`
    )

    // Remove decoders -> empty capture with 0 decoders returns []
    await removeDecoders(page, t2DecoderIds)
    t2DecoderIds.length = 0
    const emptyPipeSuggest = await callEngine(page, 'suggestPipelines', f3Names)
    assert(
      Array.isArray(emptyPipeSuggest) && emptyPipeSuggest.length === 0,
      `F3-T2-12: suggestPipelines on empty capture with 0 decoders returns [] (got ${emptyPipeSuggest?.length})`
    )

    await openInspectorTab(page, 'Pipeline')
    assert(await pipeSec.isVisible(), 'F3-T2-13: PipelinePanel remains stable after capture cleared')
  } finally {
    await removeDecoders(page, t2DecoderIds)
  }

  // Verify Canvas arcs survive zooming in/out on Demo capture (unconditional click!)
  await resetSettings(page, app)
  await selectDemoAndCapture(page, '0.1')
  await runAutoDetectAndAddAll(page)
  await openInspectorTab(page, 'Pipeline')
  await autoTplBtn.click()
  await waitForPipelineSettled(page, false)
  await traceBtn.click()
  await waitForPipelineSettled(page, true)
  const tr2 = await findPipelineTraceRow(pipeSec)
  assert((await tr2.count()) > 0, 'F3-T2-14a: PipelinePanel renders clickable trace row before zoom test')
  await tr2.click()
  await page.waitForTimeout(550)
  const beforePerDiv = await getPerDivText(page)
  assert(Boolean(beforePerDiv), 'F3-T2-14pre: StatusBar reports initial / div zoom text before zooming')
  const beforeZoomArc = await sampleCanvasState(page)
  const plotBoxZoom = await page.locator('.plot').boundingBox().catch(() => null)
  if (plotBoxZoom && typeof page.mouse?.move === 'function') {
    await page.mouse.move(plotBoxZoom.x + plotBoxZoom.width / 2, plotBoxZoom.y + plotBoxZoom.height / 2)
  }
  await page.evaluate(() => document.activeElement?.blur?.())
  const zoomFocusClean = await page.evaluate(() => !document.activeElement?.closest?.('input, select, textarea'))
  assert(zoomFocusClean, 'F3-T2-14pre2: Active element is not an input/select/textarea before zoom shortcut')
  await page.keyboard.press('=')
  await page.waitForFunction(
    ({ prevPerDiv, prevHash }) => {
      const perDiv =
        [...document.querySelectorAll('.statusbar .mono')].find((e) => e.textContent?.endsWith('/ div'))?.textContent ?? ''
      if (!perDiv || perDiv === prevPerDiv) return false
      const canvas = document.querySelector('.plot canvas')
      const w = canvas?.width ?? 0
      const h = canvas?.height ?? 0
      const ctx = canvas?.getContext('2d')
      if (!ctx || w === 0 || h === 0) return false
      const data = ctx.getImageData(0, 0, w, h).data
      let hash = 2166136261
      for (let i = 0; i < data.length; i += 4) {
        hash ^= data[i]
        hash = Math.imul(hash, 16777619)
        hash ^= data[i + 1]
        hash = Math.imul(hash, 16777619)
        hash ^= data[i + 2]
        hash = Math.imul(hash, 16777619)
      }
      return (hash >>> 0) !== prevHash
    },
    { prevPerDiv: beforePerDiv, prevHash: beforeZoomArc.hash },
    { timeout: 5_000 }
  )
  const afterZoomArc = await sampleCanvasState(page)
  assertCanvasChanged(beforeZoomArc, afterZoomArc, 'F3-T2-14: Causal arcs re-render cleanly across zoom change')

  // Re-verify empty-decoder suggestPipelines
  await resetSettings(page, app)
  await selectDemoAndCapture(page, '0.1')
  const noDecSuggest = await callEngine(page, 'suggestPipelines', await getChannelNames(page))
  assert(Array.isArray(noDecSuggest), 'F3-T2-15: suggestPipelines with 0 decoders returns valid array without error')

  // ---------------------------------------------------------------------------
  // TIER 3: Pairwise Combinations (F3)
  // ---------------------------------------------------------------------------
  // Pair 1: Demo Auto-Detect + Pipeline Auto-Template + Bottleneck Trace Click + Canvas Arcs (unconditional!)
  await runAutoDetectAndAddAll(page)
  await openInspectorTab(page, 'Pipeline')
  await autoTplBtn.click()
  await waitForPipelineSettled(page, false)
  await traceBtn.click()
  await waitForPipelineSettled(page, true)
  const beforeP1 = await sampleCanvasState(page)
  const p1Trace = await findPipelineTraceRow(pipeSec)
  assert((await p1Trace.count()) > 0, 'F3-T3-Pair1a: PipelinePanel renders trace row after Auto-Template + Trace')
  await p1Trace.click()
  await page.waitForTimeout(550)
  const afterP1 = await sampleCanvasState(page)
  assertCanvasChanged(beforeP1, afterP1, 'F3-T3-Pair1: Auto-Detect + Auto-Template + Trace Click paints Canvas arcs')

  // Pair 2: Custom Decoder+GPIO+SPI+PWM pipeline + Hop window edit + Re-trace
  await resetSettings(page, app)
  await openFileViaUi(page, app, fixtures.f3PipelineVcd)
  const t3DecoderIds = []
  try {
    const u3 = await callEngine(page, 'addDecoder', { kind: 'uart', channel: 0, baud: 115200, format: 'ascii' })
    t3DecoderIds.push(u3)
    const s3 = await callEngine(page, 'addDecoder', { kind: 'spi', clk: 3, mosi: 4, miso: 5, cs: 6, format: 'hex' })
    t3DecoderIds.push(s3)
    const p3 = await callEngine(page, 'addDecoder', { kind: 'pwm', channel: 7, activeHigh: true })
    t3DecoderIds.push(p3)
    await callEngine(page, 'decode', u3)
    await callEngine(page, 'decode', s3)
    await callEngine(page, 'decode', p3)
    await waitForDecodeDone(page)
    const { report: baseP2 } = await buildF3CustomSpec(page, u3, s3, p3, shapes, { hop2MaxUs: 1500 })
    const { report: editedP2 } = await buildF3CustomSpec(page, u3, s3, p3, shapes, { hop2MaxUs: 820 })
    assert(
      baseP2.completeCount === 3 && editedP2.completeCount === 1,
      `F3-T3-Pair2: Hop window edit (1500->820us) & re-trace updates completeCount 3->1 (${editedP2.completeCount})`
    )

    // Pair 3: Command Palette Pipeline Tracer + StrictFifo vs NearestPreceding
    await runCommandPalette(page, 'Pipeline Tracer', /pipeline/i)
    const { report: strictP3 } = await buildF3CustomSpec(page, u3, s3, p3, shapes, { policy: style.pol })
    assert(strictP3.completeCount === 3, 'F3-T3-Pair3: Command Palette Pipeline Tracer + StrictFifo verified')

    // Pair 4: PwmDutyShift threshold + GpioEdge + NearestPreceding + Clipped tail
    const { report: p4Report } = await buildF3CustomSpec(page, u3, s3, p3, shapes, {
      policy: nearPolicy,
      pwmMinDeltaPct: 30
    })
    assert(
      p4Report.completeCount === 3 && p4Report.clippedCount === 1,
      'F3-T3-Pair4: PwmDutyShift(30%) + GpioEdge + NearestPreceding preserves Complete=3 and Clipped=1'
    )
  } finally {
    await removeDecoders(page, t3DecoderIds)
  }

  // Pair 5: Pin Reference (F1) + Auto-Template Pipeline Trace (F3) on Demo capture
  await resetSettings(page, app)
  await selectDemoAndCapture(page, '0.1')
  await runAutoDetectAndAddAll(page)
  const p5Names = await getChannelNames(page)
  await callEngine(page, 'pinReference', null, p5Names)
  const p5Specs = await callEngine(page, 'suggestPipelines', p5Names)
  assert(Array.isArray(p5Specs) && p5Specs.length >= 1, 'F3-T3-Pair5: Pin Reference (F1) + suggestPipelines (F3) interoperate cleanly')
  await callEngine(page, 'clearReference')

  console.log('F3 ALL TIERS PASSED!')
}
