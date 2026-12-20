import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Status, TimingContractResult, TimingContractRule } from '../types'

vi.mock('../api', () => ({
  bridge: {
    openDialog: vi.fn(),
    chooseFirmware: vi.fn(),
    confirmClear: vi.fn(),
    copyText: vi.fn(),
    saveDialog: vi.fn(),
    platform: 'darwin'
  },
  engine: {
    suggestTimingContracts: vi.fn(),
    evaluateTimingContracts: vi.fn(),
    clear: vi.fn(),
    start: vi.fn(),
    load: vi.fn(),
    loadSession: vi.fn(),
    listDevices: vi.fn(),
    rescanDevices: vi.fn(),
    status: vi.fn()
  }
}))

import { bridge, engine } from '../api'
import {
  addContractRule,
  clearCapture,
  clearContractBracket,
  contractBoundsSamples,
  deleteContractRule,
  openFile,
  resetSettings,
  runTimingContracts,
  selectContractViolation,
  selectContractWorstPair,
  setContractScope,
  startCapture,
  suggestContractsFromDecoders,
  updateContractRule
} from '../actions'
import { drawFrame, type Frame } from '../draw'
import { layoutRows } from '../layout'
import { makeChannels, useStore } from '../store'

function makeStatus(overrides: Partial<Status> = {}): Status {
  return { ...useStore.getInitialState().status, ...overrides }
}

function makeRule(overrides: Partial<TimingContractRule> = {}): TimingContractRule {
  return {
    id: 'rule-1',
    name: 'SPI MOSI Setup',
    sourceCh: 0,
    sourceEdge: 'any',
    targetCh: 1,
    targetEdge: 'rising',
    search: 'next',
    qualifierCh: null,
    qualifierHigh: false,
    minNs: 100,
    maxNs: null,
    timeoutNs: 5000,
    ...overrides
  }
}

function makeResult(overrides: Partial<TimingContractResult> = {}): TimingContractResult {
  return {
    ruleId: 'rule-1',
    ruleName: 'SPI MOSI Setup',
    sourceCh: 0,
    targetCh: 1,
    totalPairs: 10,
    passed: 8,
    failed: 1,
    marginal: 1,
    unpaired: 0,
    quantumNs: 50,
    quantizationWarning: null,
    minNs: 40,
    p5Ns: 45,
    medianNs: 250,
    p95Ns: 300,
    maxNs: 320,
    worstMarginNs: -60,
    worstPair: { srcSample: 100, dstSample: 102, deltaNs: 40, marginNs: -60 },
    histogramBins: Array.from({ length: 16 }, (_, i) => ({
      startNs: 40 + i * 20,
      endNs: 60 + i * 20,
      count: i === 0 ? 1 : 0
    })),
    violations: [{ srcSample: 100, dstSample: 102, deltaNs: 40, marginNs: -60, kind: 'tooShort' }],
    truncated: false,
    ...overrides
  }
}

function mockCanvasCtx() {
  const calls: { fn: string; args: unknown[] }[] = []
  const ctx: Record<string, unknown> = {
    fillStyle: '',
    strokeStyle: '',
    lineWidth: 1,
    lineJoin: 'miter',
    font: '',
    textAlign: 'left',
    textBaseline: 'alphabetic',
    save: vi.fn(() => calls.push({ fn: 'save', args: [] })),
    restore: vi.fn(() => calls.push({ fn: 'restore', args: [] })),
    beginPath: vi.fn(() => calls.push({ fn: 'beginPath', args: [] })),
    rect: vi.fn((...args: unknown[]) => calls.push({ fn: 'rect', args })),
    clip: vi.fn(() => calls.push({ fn: 'clip', args: [] })),
    translate: vi.fn((...args: unknown[]) => calls.push({ fn: 'translate', args })),
    fillRect: vi.fn((...args: unknown[]) => calls.push({ fn: 'fillRect', args })),
    strokeRect: vi.fn((...args: unknown[]) => calls.push({ fn: 'strokeRect', args })),
    moveTo: vi.fn((...args: unknown[]) => calls.push({ fn: 'moveTo', args })),
    lineTo: vi.fn((...args: unknown[]) => calls.push({ fn: 'lineTo', args })),
    arc: vi.fn((...args: unknown[]) => calls.push({ fn: 'arc', args })),
    roundRect: vi.fn((...args: unknown[]) => calls.push({ fn: 'roundRect', args })),
    fill: vi.fn(() => calls.push({ fn: 'fill', args: [] })),
    stroke: vi.fn(() => calls.push({ fn: 'stroke', args: [] })),
    setLineDash: vi.fn((...args: unknown[]) => calls.push({ fn: 'setLineDash', args })),
    fillText: vi.fn((...args: unknown[]) => calls.push({ fn: 'fillText', args })),
    measureText: vi.fn((s: string) => ({ width: s.length * 7 }))
  }
  return { ctx: ctx as unknown as CanvasRenderingContext2D, calls }
}

beforeEach(() => {
  useStore.setState(useStore.getInitialState(), true)
  vi.mocked(bridge.openDialog).mockReset()
  vi.mocked(bridge.confirmClear).mockReset()
  vi.mocked(engine.suggestTimingContracts).mockReset()
  vi.mocked(engine.evaluateTimingContracts).mockReset()
  vi.mocked(engine.clear).mockReset()
  vi.mocked(engine.start).mockReset()
  vi.mocked(engine.load).mockReset()
  vi.mocked(engine.loadSession).mockReset()
  vi.mocked(engine.status).mockReset()
})

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('Timing Contracts actions & store', () => {
  it('suggestContractsFromDecoders toasts when empty, deduplicates, and auto-runs when capture has samples', async () => {
    vi.mocked(engine.suggestTimingContracts).mockResolvedValueOnce([])
    expect(await suggestContractsFromDecoders()).toEqual([])
    expect(useStore.getState().toast).toContain('Add a SPI')

    const r1 = makeRule({ id: 'spi-1-mosi-setup' })
    const r2 = makeRule({ id: 'spi-1-mosi-hold', search: 'prev' })
    useStore.setState({ status: makeStatus({ state: 'done', samples: 4000, samplerate: 20_000_000 }) })
    vi.mocked(engine.suggestTimingContracts).mockResolvedValueOnce([r1, r2])
    vi.mocked(engine.evaluateTimingContracts).mockResolvedValueOnce([makeResult({ ruleId: r1.id }), makeResult({ ruleId: r2.id })])

    const added = await suggestContractsFromDecoders()
    expect(added).toHaveLength(2)
    expect(useStore.getState().contracts.rules).toHaveLength(2)
    expect(engine.evaluateTimingContracts).toHaveBeenCalledTimes(1)

    // Second call with identical signatures deduplicates completely
    vi.mocked(engine.suggestTimingContracts).mockResolvedValueOnce([r1, r2])
    const added2 = await suggestContractsFromDecoders()
    expect(added2).toEqual([])
    expect(useStore.getState().contracts.rules).toHaveLength(2)
    expect(useStore.getState().toast).toBe('All suggested decoder contracts are already added')
  })

  it('supports rule CRUD and clears bracket when edited or deleted', () => {
    const created = addContractRule({
      name: 'Custom Hold',
      sourceCh: 0,
      sourceEdge: 'rising',
      targetCh: 1,
      targetEdge: 'falling',
      search: 'prev',
      qualifierCh: null,
      qualifierHigh: false,
      minNs: 50,
      maxNs: null,
      timeoutNs: 1000
    })
    expect(useStore.getState().contracts.rules).toHaveLength(1)
    expect(useStore.getState().contracts.selectedContractId).toBe(created.id)

    useStore.setState({
      contracts: {
        ...useStore.getState().contracts,
        bracket: {
          ruleId: created.id,
          srcCh: 0,
          dstCh: 1,
          srcSample: 10,
          dstSample: 20,
          label: '500 ns',
          status: 'fail'
        }
      }
    })

    updateContractRule(created.id, { minNs: 80 })
    expect(useStore.getState().contracts.rules[0].minNs).toBe(80)
    expect(useStore.getState().contracts.bracket).toBeNull()

    deleteContractRule(created.id)
    expect(useStore.getState().contracts.rules).toHaveLength(0)
    expect(useStore.getState().contracts.selectedContractId).toBeNull()
  })

  it('guards empty/busy captures, scopes A->B bounds, handles stale async races, and surfaces errors', async () => {
    const rule = makeRule()
    addContractRule(rule)

    // Empty capture guard
    expect(await runTimingContracts()).toEqual([])
    expect(engine.evaluateTimingContracts).not.toHaveBeenCalled()

    // Busy capture guard
    useStore.setState({ status: makeStatus({ state: 'running', samples: 1000 }) })
    expect(await runTimingContracts()).toEqual([])
    expect(engine.evaluateTimingContracts).not.toHaveBeenCalled()

    // Markers A -> B scope
    useStore.setState({
      status: makeStatus({ state: 'done', samples: 2000, samplerate: 20_000_000, captureId: 5 }),
      markers: [
        { id: 'ma', badge: 'A', label: 'A', sample: 500.4, color: '#22d3ee' },
        { id: 'mb', badge: 'B', label: 'B', sample: 100.2, color: '#ff9f43' }
      ],
      markerRange: null
    })
    setContractScope('markers')
    expect(contractBoundsSamples()).toEqual([100, 501])

    const res = makeResult({ ruleId: rule.id })
    vi.mocked(engine.evaluateTimingContracts).mockResolvedValueOnce([res])
    await runTimingContracts()
    expect(engine.evaluateTimingContracts).toHaveBeenCalledWith([rule], 100, 501)
    expect(useStore.getState().contracts.results).toEqual([res])

    // Race safety: captureId mutates while RPC is in flight -> stale response discarded
    let resolvePending!: (v: TimingContractResult[]) => void
    vi.mocked(engine.evaluateTimingContracts).mockImplementationOnce(
      () => new Promise<TimingContractResult[]>((resolve) => { resolvePending = resolve })
    )
    setContractScope('full')
    const p = runTimingContracts()
    expect(useStore.getState().contracts.running).toBe(true)
    useStore.setState({ status: makeStatus({ state: 'done', samples: 2000, samplerate: 20_000_000, captureId: 6 }) })
    resolvePending([res])
    expect(await p).toEqual([])
    expect(useStore.getState().contracts.running).toBe(false)
    expect(useStore.getState().contracts.results).toEqual([res]) // unchanged from previous valid run

    // Rejected RPC clears stale results & resultKey and sets error
    vi.mocked(engine.evaluateTimingContracts).mockRejectedValueOnce(new Error('Eval failed'))
    await runTimingContracts()
    expect(useStore.getState().contracts.error).toBe('Eval failed')
    expect(useStore.getState().contracts.running).toBe(false)
    expect(useStore.getState().contracts.results).toEqual([])
    expect(useStore.getState().contracts.resultKey).toBeNull()
  })

  it('coalesces concurrent runTimingContracts calls with identical reqKey', async () => {
    const rule = makeRule()
    addContractRule(rule)
    useStore.setState({
      status: makeStatus({ state: 'done', samples: 2000, samplerate: 20_000_000, captureId: 12 })
    })

    let resolvePending!: (v: TimingContractResult[]) => void
    vi.mocked(engine.evaluateTimingContracts).mockImplementationOnce(
      () => new Promise<TimingContractResult[]>((resolve) => { resolvePending = resolve })
    )
    const res = [makeResult({ ruleId: rule.id })]
    const p1 = runTimingContracts()
    const p2 = runTimingContracts()
    expect(engine.evaluateTimingContracts).toHaveBeenCalledTimes(1)
    resolvePending(res)
    expect(await Promise.all([p1, p2])).toEqual([res, res])
    expect(useStore.getState().contracts.results).toEqual(res)
    expect(useStore.getState().contracts.running).toBe(false)
  })

  it('preserves rules across capture lifecycle resets and clears everything on resetSettings', async () => {
    const rule = makeRule()
    addContractRule(rule)
    useStore.setState({
      deviceId: 'demo',
      devices: [{ id: 'demo', name: 'Demo', driver: 'demo', channels: 8, samplerates: [20_000_000], defaultSamplerate: 20_000_000, note: null, missingFirmware: null }],
      status: makeStatus({ state: 'done', samples: 1000 }),
      contracts: {
        ...useStore.getState().contracts,
        results: [makeResult()],
        bracket: { ruleId: rule.id, srcCh: 0, dstCh: 1, srcSample: 10, dstSample: 20, label: '50 ns', status: 'fail' },
        selectedViolationIndex: 0,
        error: 'old error',
        resultKey: 'k'
      }
    })

    vi.mocked(engine.status).mockResolvedValue(makeStatus({ state: 'running', samples: 0 }))
    vi.mocked(engine.start).mockResolvedValueOnce(undefined)
    await startCapture()
    expect(useStore.getState().contracts.rules).toHaveLength(1)
    expect(useStore.getState().contracts.results).toEqual([])
    expect(useStore.getState().contracts.bracket).toBeNull()

    // clearCapture preserves rules
    useStore.setState({
      status: makeStatus({ state: 'done', samples: 1000 }),
      contracts: { ...useStore.getState().contracts, results: [makeResult()], resultKey: 'k' }
    })
    vi.mocked(bridge.confirmClear).mockResolvedValueOnce(true)
    vi.mocked(engine.clear).mockResolvedValueOnce(undefined)
    vi.mocked(engine.status).mockResolvedValueOnce(makeStatus({ state: 'idle', samples: 0 }))
    await clearCapture()
    expect(useStore.getState().contracts.rules).toHaveLength(1)
    expect(useStore.getState().contracts.results).toEqual([])

    // openFile preserves rules
    useStore.setState({
      contracts: { ...useStore.getState().contracts, results: [makeResult()], resultKey: 'k' }
    })
    vi.mocked(bridge.openDialog).mockResolvedValueOnce('/tmp/test.sr')
    vi.mocked(engine.loadSession).mockResolvedValueOnce({ names: ['D0', 'D1'], session: null })
    vi.mocked(engine.status).mockResolvedValueOnce(makeStatus({ state: 'done', samples: 500, channels: 2 }))
    await openFile()
    expect(useStore.getState().contracts.rules).toHaveLength(1)
    expect(useStore.getState().contracts.results).toEqual([])

    // resetSettings clears rules too
    resetSettings()
    expect(useStore.getState().contracts.rules).toEqual([])
  })

  it('selectContractViolation and selectContractWorstPair update view & toggle bracket', () => {
    vi.stubGlobal('requestAnimationFrame', () => 0)
    vi.stubGlobal('cancelAnimationFrame', () => {})
    useStore.setState({
      status: makeStatus({ state: 'done', samples: 10_000, samplerate: 20_000_000 }),
      plotWidth: 1000
    })

    const rule = makeRule()
    const pairedV = { srcSample: 200, dstSample: 210, deltaNs: 500, marginNs: 400, kind: 'marginal' as const }
    selectContractViolation(rule, pairedV, 0)
    expect(useStore.getState().contracts.bracket).toMatchObject({
      ruleId: rule.id,
      srcCh: 0,
      dstCh: 1,
      srcSample: 200,
      dstSample: 210,
      status: 'marginal'
    })
    // Clicking same violation again toggles off
    selectContractViolation(rule, pairedV, 0)
    expect(useStore.getState().contracts.bracket).toBeNull()

    // Unpaired violation
    const unpairedV = { srcSample: 500, dstSample: null, deltaNs: null, marginNs: null, kind: 'unpaired' as const }
    selectContractViolation(rule, unpairedV, 1)
    expect(useStore.getState().contracts.bracket).toMatchObject({
      srcSample: 500,
      dstSample: null,
      label: 'Unpaired',
      status: 'fail'
    })

    // Worst Pair on a 0-violation passing rule
    const passingRes = makeResult({
      failed: 0,
      marginal: 0,
      passed: 10,
      worstMarginNs: 150,
      worstPair: { srcSample: 300, dstSample: 305, deltaNs: 250, marginNs: 150 },
      violations: []
    })
    selectContractWorstPair(rule, passingRes)
    expect(useStore.getState().contracts.bracket).toMatchObject({
      ruleId: rule.id,
      srcSample: 300,
      dstSample: 305,
      status: 'pass'
    })
    clearContractBracket()
    expect(useStore.getState().contracts.bracket).toBeNull()
  })
})

describe('drawFrame cross-channel contract bracket', () => {
  function baseFrame(overrides: Partial<Frame> = {}): Frame {
    const channels = makeChannels(4)
    return {
      view: { start: 0, spp: 1 },
      samplerate: 20_000_000,
      samples: 2000,
      trigger: null,
      rows: layoutRows(channels, []),
      scrollY: 0,
      wave: null,
      annotations: new Map(),
      markers: [],
      hover: null,
      measurement: null,
      hoverChannel: null,
      highlight: null,
      burst: null,
      ...overrides
    }
  }

  it('draws cross-channel dimension bracket, arrowheads, and label', () => {
    const { ctx, calls } = mockCanvasCtx()
    drawFrame(
      ctx,
      1000,
      300,
      1,
      baseFrame({
        contractBracket: {
          ruleId: 'r1',
          srcCh: 0,
          dstCh: 2,
          srcSample: 100,
          dstSample: 200,
          label: '5 µs (-50 ns)',
          status: 'fail'
        }
      })
    )
    expect(calls.some((c) => c.fn === 'setLineDash' && JSON.stringify(c.args) === '[[3,2]]')).toBe(true)
    expect(calls.some((c) => c.fn === 'fillText' && c.args[0] === '5 µs (-50 ns)')).toBe(true)
  })

  it('handles reordered channels, hidden channel, offscreen endpoints, and unpaired brackets safely', () => {
    const reordered = [makeChannels(4)[2], makeChannels(4)[0], makeChannels(4)[1]]
    reordered[2].visible = false
    const rows = layoutRows(reordered, [])

    const { ctx: ctx1, calls: calls1 } = mockCanvasCtx()
    drawFrame(
      ctx1,
      1000,
      300,
      1,
      baseFrame({
        rows,
        contractBracket: {
          ruleId: 'r1',
          srcCh: 0,
          dstCh: 1, // hidden!
          srcSample: -200, // offscreen left!
          dstSample: 1200, // offscreen right!
          label: '1.4 ms',
          status: 'marginal'
        }
      })
    )
    expect(calls1.some((c) => c.fn === 'fillText' && c.args[0] === '1.4 ms')).toBe(true)

    const { ctx: ctx2, calls: calls2 } = mockCanvasCtx()
    drawFrame(
      ctx2,
      1000,
      300,
      1,
      baseFrame({
        rows,
        contractBracket: {
          ruleId: 'r2',
          srcCh: 2,
          dstCh: 0,
          srcSample: 150,
          dstSample: null, // unpaired!
          label: 'Unpaired',
          status: 'fail'
        }
      })
    )
    expect(calls2.some((c) => c.fn === 'fillText' && c.args[0] === 'Unpaired')).toBe(true)
  })
})
