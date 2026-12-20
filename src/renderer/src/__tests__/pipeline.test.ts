import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { CausalTrace, DecoderInst, PipelineSpec, PipelineTraceReport, Status } from '../types'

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
    suggestPipelines: vi.fn(),
    tracePipeline: vi.fn(),
    clear: vi.fn(),
    start: vi.fn(),
    load: vi.fn(),
    loadSession: vi.fn(),
    listDevices: vi.fn(),
    rescanDevices: vi.fn(),
    status: vi.fn(),
    removeDecoder: vi.fn(),
    decode: vi.fn()
  }
}))

import { bridge, engine } from '../api'
import {
  addPipelineSpec,
  clearCapture,
  clearCausalTraceSelection,
  deletePipelineSpec,
  openFile,
  pipelineInputKey,
  removeDecoder,
  resetSettings,
  runPipelineTrace,
  selectCausalTrace,
  selectPipelineSpec,
  setPipelineStatusFilter,
  startCapture,
  suggestPipelinesFromContext,
  updatePipelineSpec
} from '../actions'
import { drawFrame, type Frame } from '../draw'
import { getDecoderSelectOptions, stageToDraft } from '../components/PipelinePanel'
import { layoutRows } from '../layout'
import { makeChannels, useStore } from '../store'

function makeStatus(overrides: Partial<Status> = {}): Status {
  return { ...useStore.getInitialState().status, ...overrides }
}

function makeSpec(overrides: Partial<PipelineSpec> = {}): PipelineSpec {
  return {
    id: 'pipe-1',
    name: 'UART → I²C → SPI',
    matchPolicy: 'strictFifo',
    stages: [
      {
        id: 's0',
        label: 'UART',
        kind: { kind: 'decoder', decoderId: 1, row: 0, classFilter: null, textContains: null, groupGapUs: 500 },
        minDelayUs: 0,
        maxDelayUs: 0
      },
      {
        id: 's1',
        label: 'I²C',
        kind: { kind: 'decoder', decoderId: 2, row: null, classFilter: null, textContains: null, groupGapUs: 200 },
        minDelayUs: 0,
        maxDelayUs: 5000
      },
      {
        id: 's2',
        label: 'SPI CS',
        kind: { kind: 'gpioEdge', channel: 6, edge: 'falling' },
        minDelayUs: 0,
        maxDelayUs: 6000
      }
    ],
    ...overrides
  }
}

function makeReport(overrides: Partial<PipelineTraceReport> = {}): PipelineTraceReport {
  return {
    specId: 'pipe-1',
    specName: 'UART → I²C → SPI',
    completeCount: 1,
    stalledCount: 1,
    clippedCount: 0,
    totalTriggers: 2,
    bottleneckHopIndex: 1,
    hopStats: [
      {
        hopIndex: 0,
        fromStageId: 's0',
        toStageId: 's1',
        fromLabel: 'UART',
        toLabel: 'I²C',
        count: 1,
        minUs: 900,
        p50Us: 900,
        p95Us: 900,
        p99Us: 900,
        maxUs: 900,
        meanUs: 900,
        sharePct: 15.5,
        stalledHere: 1,
        clippedHere: 0
      },
      {
        hopIndex: 1,
        fromStageId: 's1',
        toStageId: 's2',
        fromLabel: 'I²C',
        toLabel: 'SPI CS',
        count: 1,
        minUs: 4900,
        p50Us: 4900,
        p95Us: 4900,
        p99Us: 4900,
        maxUs: 4900,
        meanUs: 4900,
        sharePct: 84.5,
        stalledHere: 0,
        clippedHere: 0
      }
    ],
    traces: [
      {
        id: 0,
        status: 'complete',
        stalledAtHop: null,
        totalUs: 5800,
        events: [
          {
            stageIndex: 0,
            rowKey: { kind: 'decoder', decoderId: 1, row: 0 },
            startSample: 100,
            endSample: 200,
            summary: 'Hello',
            deltaFromPrevUs: null
          },
          {
            stageIndex: 1,
            rowKey: { kind: 'decoder', decoderId: 2, row: 0 },
            startSample: 300,
            endSample: 400,
            summary: 'Write 0x50',
            deltaFromPrevUs: 900
          },
          {
            stageIndex: 2,
            rowKey: { kind: 'channel', channel: 6 },
            startSample: 700,
            endSample: 700,
            summary: 'D6 ↓',
            deltaFromPrevUs: 4900
          }
        ]
      },
      {
        id: 1,
        status: 'stalled',
        stalledAtHop: 0,
        totalUs: 0,
        events: [
          {
            stageIndex: 0,
            rowKey: { kind: 'decoder', decoderId: 1, row: 0 },
            startSample: 1000,
            endSample: 1100,
            summary: 'temp=23.5C',
            deltaFromPrevUs: null
          }
        ]
      }
    ],
    truncated: false,
    warning: null,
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
    closePath: vi.fn(() => calls.push({ fn: 'closePath', args: [] })),
    rect: vi.fn((...args: unknown[]) => calls.push({ fn: 'rect', args })),
    clip: vi.fn(() => calls.push({ fn: 'clip', args: [] })),
    translate: vi.fn((...args: unknown[]) => calls.push({ fn: 'translate', args })),
    fillRect: vi.fn((...args: unknown[]) => calls.push({ fn: 'fillRect', args })),
    strokeRect: vi.fn((...args: unknown[]) => calls.push({ fn: 'strokeRect', args })),
    moveTo: vi.fn((...args: unknown[]) => calls.push({ fn: 'moveTo', args })),
    lineTo: vi.fn((...args: unknown[]) => calls.push({ fn: 'lineTo', args })),
    bezierCurveTo: vi.fn((...args: unknown[]) => calls.push({ fn: 'bezierCurveTo', args })),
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
  vi.mocked(engine.suggestPipelines).mockReset()
  vi.mocked(engine.tracePipeline).mockReset()
  vi.mocked(engine.clear).mockReset()
  vi.mocked(engine.start).mockReset()
  vi.mocked(engine.load).mockReset()
  vi.mocked(engine.loadSession).mockReset()
  vi.mocked(engine.status).mockReset()
  vi.mocked(engine.removeDecoder).mockReset()
})

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('Bus Pipeline Tracer actions & store', () => {
  it('suggestPipelinesFromContext toasts when empty, deduplicates, and auto-runs when capture has samples', async () => {
    vi.mocked(engine.suggestPipelines).mockResolvedValueOnce([])
    expect(await suggestPipelinesFromContext()).toEqual([])
    expect(useStore.getState().toast).toContain('Add decoders')

    const s1 = makeSpec({ id: 'preset-bus-chain' })
    const rep = makeReport({ specId: s1.id })
    useStore.setState({ status: makeStatus({ state: 'done', samples: 20_000, samplerate: 20_000_000 }) })
    vi.mocked(engine.suggestPipelines).mockResolvedValueOnce([s1])
    vi.mocked(engine.tracePipeline).mockResolvedValueOnce(rep)

    const added = await suggestPipelinesFromContext()
    expect(added).toHaveLength(1)
    expect(useStore.getState().pipeline.specs).toHaveLength(1)
    expect(useStore.getState().pipeline.activeSpecId).toBe(s1.id)
    expect(engine.tracePipeline).toHaveBeenCalledTimes(1)
    expect(useStore.getState().pipeline.report).toEqual(rep)

    // Second call with identical signature deduplicates
    vi.mocked(engine.suggestPipelines).mockResolvedValueOnce([s1])
    const added2 = await suggestPipelinesFromContext()
    expect(added2).toEqual([])
    expect(useStore.getState().pipeline.specs).toHaveLength(1)
    expect(useStore.getState().toast).toBe('Suggested pipelines are already added')
  })

  it('supports spec CRUD, switching, and status filter updates', () => {
    const p1 = addPipelineSpec({ name: 'Chain A', stages: makeSpec().stages })
    const p2 = addPipelineSpec({ name: 'Chain B', stages: makeSpec().stages })
    expect(useStore.getState().pipeline.specs).toHaveLength(2)
    expect(useStore.getState().pipeline.activeSpecId).toBe(p2.id)

    useStore.setState({
      pipeline: {
        ...useStore.getState().pipeline,
        report: makeReport({ specId: p2.id }),
        selectedTraceId: 0,
        reportKey: 'k'
      }
    })

    updatePipelineSpec(p2.id, { matchPolicy: 'nearestPreceding' })
    expect(useStore.getState().pipeline.specs[1].matchPolicy).toBe('nearestPreceding')
    expect(useStore.getState().pipeline.selectedTraceId).toBeNull()
    expect(useStore.getState().pipeline.reportKey).toBeNull()

    selectPipelineSpec(p1.id)
    expect(useStore.getState().pipeline.activeSpecId).toBe(p1.id)
    expect(useStore.getState().pipeline.report).toBeNull()

    setPipelineStatusFilter('stalled')
    expect(useStore.getState().pipeline.statusFilter).toBe('stalled')

    deletePipelineSpec(p1.id)
    expect(useStore.getState().pipeline.specs).toHaveLength(1)
    expect(useStore.getState().pipeline.activeSpecId).toBe(p2.id)
  })

  it('guards empty/busy/decoding captures, handles stale async races, and surfaces errors', async () => {
    const spec = addPipelineSpec(makeSpec())

    // Empty capture guard
    expect(await runPipelineTrace()).toBeNull()
    expect(engine.tracePipeline).not.toHaveBeenCalled()

    // Busy capture guard
    useStore.setState({ status: makeStatus({ state: 'running', samples: 1000 }) })
    expect(await runPipelineTrace()).toBeNull()
    expect(engine.tracePipeline).not.toHaveBeenCalled()

    // Decoding-in-progress guard
    useStore.setState({ status: makeStatus({ state: 'done', samples: 1000, decoding: true }) })
    expect(await runPipelineTrace()).toBeNull()
    expect(engine.tracePipeline).not.toHaveBeenCalled()

    // Input key reacts to decodeGen & glitchFilter
    useStore.setState({ status: makeStatus({ state: 'done', samples: 5000, decodeGen: 1, glitchFilter: 0 }) })
    const k1 = pipelineInputKey()
    useStore.setState({ status: makeStatus({ state: 'done', samples: 5000, decodeGen: 2, glitchFilter: 0 }) })
    const k2 = pipelineInputKey()
    expect(k1).not.toBe(k2)

    const rep = makeReport({ specId: spec.id })
    vi.mocked(engine.tracePipeline).mockResolvedValueOnce(rep)
    await runPipelineTrace()
    expect(useStore.getState().pipeline.report).toEqual(rep)

    // Race safety: decodeGen mutates while tracePipeline is in flight -> discarded
    let resolvePending!: (v: PipelineTraceReport) => void
    vi.mocked(engine.tracePipeline).mockImplementationOnce(
      () => new Promise<PipelineTraceReport>((resolve) => { resolvePending = resolve })
    )
    useStore.setState({ status: makeStatus({ state: 'done', samples: 5000, decodeGen: 3 }) })
    const p = runPipelineTrace()
    expect(useStore.getState().pipeline.running).toBe(true)
    useStore.setState({ status: makeStatus({ state: 'done', samples: 5000, decodeGen: 4 }) })
    resolvePending(makeReport({ specId: spec.id, completeCount: 99 }))
    expect(await p).toBeNull()
    expect(useStore.getState().pipeline.running).toBe(false)
    expect(useStore.getState().pipeline.report).toEqual(rep)

    // Rejected RPC clears stale report & reportKey and sets error
    vi.mocked(engine.tracePipeline).mockRejectedValueOnce(new Error('Trace failed'))
    await runPipelineTrace()
    expect(useStore.getState().pipeline.error).toBe('Trace failed')
    expect(useStore.getState().pipeline.running).toBe(false)
    expect(useStore.getState().pipeline.report).toBeNull()
    expect(useStore.getState().pipeline.selectedTraceId).toBeNull()
    expect(useStore.getState().pipeline.reportKey).toBeNull()
  })

  it('coalesces concurrent runPipelineTrace calls with identical reqKey', async () => {
    const spec = addPipelineSpec(makeSpec())
    useStore.setState({
      status: makeStatus({ state: 'done', samples: 5000, decodeGen: 7, decoding: false })
    })

    let resolvePending!: (v: PipelineTraceReport) => void
    vi.mocked(engine.tracePipeline).mockImplementationOnce(
      () => new Promise<PipelineTraceReport>((resolve) => { resolvePending = resolve })
    )
    const rep = makeReport({ specId: spec.id })
    const p1 = runPipelineTrace()
    const p2 = runPipelineTrace()
    expect(engine.tracePipeline).toHaveBeenCalledTimes(1)
    resolvePending(rep)
    expect(await Promise.all([p1, p2])).toEqual([rep, rep])
    expect(useStore.getState().pipeline.report).toEqual(rep)
    expect(useStore.getState().pipeline.running).toBe(false)
  })

  it('preserves specs across capture lifecycle resets, clears on referenced removeDecoder and resetSettings', async () => {
    const spec = addPipelineSpec(makeSpec())
    useStore.setState({
      deviceId: 'demo',
      devices: [{ id: 'demo', name: 'Demo', driver: 'demo', channels: 8, samplerates: [20_000_000], defaultSamplerate: 20_000_000, note: null, missingFirmware: null }],
      decoders: [{ id: 1, name: 'UART', color: '#7c6cff', config: { kind: 'uart', channel: 0 }, rows: ['Data', 'Errors'], visible: true }],
      status: makeStatus({ state: 'done', samples: 1000 }),
      pipeline: {
        ...useStore.getState().pipeline,
        report: makeReport({ specId: spec.id }),
        selectedTraceId: 0,
        reportKey: 'k',
        error: 'err'
      }
    })

    // startCapture preserves specs, clears report
    vi.mocked(engine.status).mockResolvedValue(makeStatus({ state: 'running', samples: 0 }))
    vi.mocked(engine.start).mockResolvedValueOnce(undefined)
    await startCapture()
    expect(useStore.getState().pipeline.specs).toHaveLength(1)
    expect(useStore.getState().pipeline.report).toBeNull()
    expect(useStore.getState().pipeline.selectedTraceId).toBeNull()

    // clearCapture preserves specs
    useStore.setState({
      status: makeStatus({ state: 'done', samples: 1000 }),
      pipeline: { ...useStore.getState().pipeline, report: makeReport(), reportKey: 'k' }
    })
    vi.mocked(bridge.confirmClear).mockResolvedValueOnce(true)
    vi.mocked(engine.clear).mockResolvedValueOnce(undefined)
    vi.mocked(engine.status).mockResolvedValueOnce(makeStatus({ state: 'idle', samples: 0 }))
    await clearCapture()
    expect(useStore.getState().pipeline.specs).toHaveLength(1)
    expect(useStore.getState().pipeline.report).toBeNull()

    // openFile preserves specs
    useStore.setState({
      pipeline: { ...useStore.getState().pipeline, report: makeReport(), reportKey: 'k' }
    })
    vi.mocked(bridge.openDialog).mockResolvedValueOnce('/tmp/test.sr')
    vi.mocked(engine.loadSession).mockResolvedValueOnce({ names: ['D0', 'D1'], session: null })
    vi.mocked(engine.status).mockResolvedValueOnce(makeStatus({ state: 'done', samples: 500, channels: 2 }))
    await openFile()
    expect(useStore.getState().pipeline.specs).toHaveLength(1)
    expect(useStore.getState().pipeline.report).toBeNull()

    // removeDecoder clears stale report when referenced
    useStore.setState({
      pipeline: { ...useStore.getState().pipeline, report: makeReport(), selectedTraceId: 0, reportKey: 'k' }
    })
    removeDecoder(1)
    expect(useStore.getState().pipeline.report).toBeNull()
    expect(useStore.getState().pipeline.selectedTraceId).toBeNull()

    // resetSettings clears specs too
    resetSettings()
    expect(useStore.getState().pipeline.specs).toEqual([])
    expect(useStore.getState().pipeline.activeSpecId).toBeNull()
  })

  it('selectCausalTrace frames span, disables follow, and toggles selection off on second click', () => {
    vi.stubGlobal('requestAnimationFrame', () => 0)
    vi.stubGlobal('cancelAnimationFrame', () => {})
    useStore.setState({
      status: makeStatus({ state: 'done', samples: 10_000, samplerate: 20_000_000 }),
      plotWidth: 1000,
      follow: true
    })

    const trace = makeReport().traces[0]
    selectCausalTrace(trace)
    expect(useStore.getState().pipeline.selectedTraceId).toBe(trace.id)
    expect(useStore.getState().follow).toBe(false)

    // Clicking the same trace again toggles off
    selectCausalTrace(trace)
    expect(useStore.getState().pipeline.selectedTraceId).toBeNull()

    selectCausalTrace(trace)
    clearCausalTraceSelection()
    expect(useStore.getState().pipeline.selectedTraceId).toBeNull()
  })
})

describe('drawFrame cross-track causal connector arcs', () => {
  const decoders: DecoderInst[] = [
    {
      id: 1,
      name: 'UART',
      color: '#7c6cff',
      config: { kind: 'uart', channel: 0 },
      rows: ['Data', 'Errors'],
      visible: true
    },
    {
      id: 2,
      name: 'I²C',
      color: '#22d3ee',
      config: { kind: 'i2c', scl: 1, sda: 2 },
      rows: ['Data', 'Events'],
      visible: true
    }
  ]

  function baseFrame(overrides: Partial<Frame> = {}): Frame {
    const channels = makeChannels(8)
    return {
      view: { start: 0, spp: 1 },
      samplerate: 20_000_000,
      samples: 2000,
      trigger: null,
      rows: layoutRows(channels, decoders),
      scrollY: 0,
      wave: null,
      annotations: new Map(),
      markers: { a: null, b: null },
      bookmarks: [],
      hover: null,
      measurement: null,
      hoverChannel: null,
      highlight: null,
      burst: null,
      ...overrides
    }
  }

  it('draws smooth Bezier causal arcs, arrowheads, and +Δt labels across decoder and channel rows', () => {
    const { ctx, calls } = mockCanvasCtx()
    const trace = makeReport().traces[0]
    drawFrame(
      ctx,
      1000,
      500,
      1,
      baseFrame({
        causalTrace: trace,
        causalBottleneckHop: 1
      })
    )
    expect(calls.some((c) => c.fn === 'bezierCurveTo')).toBe(true)
    expect(calls.some((c) => c.fn === 'fillText' && String(c.args[0]).startsWith('+900'))).toBe(true)
    expect(calls.some((c) => c.fn === 'fillText' && String(c.args[0]).includes('★'))).toBe(true)
  })

  it('draws stalled and clipped terminal stubs cleanly', () => {
    const { ctx: ctx1, calls: calls1 } = mockCanvasCtx()
    const stalled: CausalTrace = makeReport().traces[1]
    drawFrame(ctx1, 1000, 500, 1, baseFrame({ view: { start: 800, spp: 1 }, causalTrace: stalled }))
    expect(calls1.some((c) => c.fn === 'fillText' && c.args[0] === 'STALL')).toBe(true)

    const { ctx: ctx2, calls: calls2 } = mockCanvasCtx()
    const clipped: CausalTrace = { ...stalled, id: 2, status: 'clipped', stalledAtHop: null }
    drawFrame(ctx2, 1000, 500, 1, baseFrame({ view: { start: 800, spp: 1 }, causalTrace: clipped }))
    expect(calls2.some((c) => c.fn === 'fillText' && c.args[0] === 'CLIP')).toBe(true)
  })

  it('handles reordered channels, hidden rows, vertical scrollY, and offscreen endpoints safely', () => {
    const chs = makeChannels(8)
    const reordered = [chs[6], chs[0], ...chs.slice(1, 6), chs[7]]
    reordered[1].visible = false // hide D0
    const hiddenDecs = decoders.map((d) => (d.id === 2 ? { ...d, visible: false } : d))
    const rows = layoutRows(reordered, hiddenDecs)

    const trace: CausalTrace = {
      id: 0,
      status: 'complete',
      stalledAtHop: null,
      totalUs: 5800,
      events: [
        {
          stageIndex: 0,
          rowKey: { kind: 'decoder', decoderId: 1, row: 0 },
          startSample: -500, // offscreen left
          endSample: -200,
          summary: 'UART',
          deltaFromPrevUs: null
        },
        {
          stageIndex: 1,
          rowKey: { kind: 'decoder', decoderId: 2, row: 0 }, // hidden decoder!
          startSample: 300,
          endSample: 400,
          summary: 'I2C',
          deltaFromPrevUs: 900
        },
        {
          stageIndex: 2,
          rowKey: { kind: 'channel', channel: 6 },
          startSample: 1400, // offscreen right when w=1000
          endSample: 1400,
          summary: 'D6 ↓',
          deltaFromPrevUs: 4900
        }
      ]
    }

    const { ctx } = mockCanvasCtx()
    expect(() =>
      drawFrame(
        ctx,
        1000,
        240,
        1,
        baseFrame({
          rows,
          scrollY: 120,
          causalTrace: trace,
          causalBottleneckHop: 0
        })
      )
    ).not.toThrow()
  })

  it('starts outgoing Bezier arc, anchor dot, and STALL stub at anchorSample for non-terminal PwmDutyShift', () => {
    const pwmDec: DecoderInst = {
      id: 4,
      name: 'PWM',
      color: '#37b24d',
      config: { kind: 'pwm', channel: 7, activeHigh: true },
      rows: ['Cycles'],
      visible: true
    }
    const rows = layoutRows(makeChannels(8), [pwmDec])
    const trace: CausalTrace = {
      id: 0,
      status: 'complete',
      stalledAtHop: null,
      totalUs: 2.5,
      events: [
        {
          stageIndex: 0,
          rowKey: { kind: 'decoder', decoderId: 4, row: 0 },
          startSample: 100,
          endSample: 300,
          anchorSample: 100,
          summary: '25.0% → 75.0% (+50.0%)',
          deltaFromPrevUs: null
        },
        {
          stageIndex: 1,
          rowKey: { kind: 'channel', channel: 6 },
          startSample: 150,
          endSample: 150,
          anchorSample: 150,
          summary: 'D6 ↑',
          deltaFromPrevUs: 2.5
        }
      ]
    }
    const { ctx, calls } = mockCanvasCtx()
    drawFrame(ctx, 1000, 500, 1, baseFrame({ rows, causalTrace: trace }))

    const bezIdx = calls.findIndex((c) => c.fn === 'bezierCurveTo')
    expect(bezIdx).toBeGreaterThan(0)
    const moveBeforeBez = calls[bezIdx - 1]
    expect(moveBeforeBez.fn).toBe('moveTo')
    // Must originate at x(anchorSample) = 100, NOT x(endSample) = 300
    expect(moveBeforeBez.args[0]).toBe(100)
    // Endpoint dot for event 0 must also be drawn at x = 100
    const arcXs = calls.filter((c) => c.fn === 'arc').map((c) => c.args[0])
    expect(arcXs).toContain(100)
    expect(arcXs).not.toContain(300)

    // Terminal stalled PwmDutyShift stub must also start at x(anchorSample) = 100
    const stalledPwm: CausalTrace = {
      id: 1,
      status: 'stalled',
      stalledAtHop: 0,
      totalUs: 0,
      events: [trace.events[0]]
    }
    const { ctx: sCtx, calls: sCalls } = mockCanvasCtx()
    drawFrame(sCtx, 1000, 500, 1, baseFrame({ rows, causalTrace: stalledPwm }))
    const stubStart = sCalls.find((c) => c.fn === 'moveTo' && c.args[0] === 100)
    expect(stubStart).toBeDefined()
  })
})

describe('PipelinePanel draft & decoder fallback options', () => {
  it('defaults new decoder stages to All rows (null / empty string) and surfaces missing/non-PWM decoders', () => {
    const decs: DecoderInst[] = [
      { id: 1, name: 'UART', color: '#7c6cff', config: { kind: 'uart', channel: 0 }, rows: ['Data', 'Errors'], visible: true },
      { id: 2, name: 'SPI', color: '#22d3ee', config: { kind: 'spi', clk: 3, mosi: null, miso: 5, cs: null }, rows: ['MOSI', 'MISO'], visible: true }
    ]
    useStore.setState({ decoders: decs })
    const created = addPipelineSpec({ name: 'Auto Default' })
    expect(created.stages[0].kind).toMatchObject({ kind: 'decoder', decoderId: 1, row: null })
    expect(created.stages[1].kind).toMatchObject({ kind: 'decoder', decoderId: 2, row: null })

    // Deleted decoder ID 99 produces explicit fallback label instead of silently showing #1
    const missingSel = getDecoderSelectOptions(decs, 99, false)
    expect(missingSel.missingLabel).toBe('#99 · (missing)')
    expect(missingSel.emptyLabel).toBeNull()

    // Non-PWM decoder when a PWM decoder exists shows explicit (not PWM) fallback
    const withPwm: DecoderInst[] = [
      ...decs,
      { id: 4, name: 'PWM', color: '#37b24d', config: { kind: 'pwm', channel: 7, activeHigh: true }, rows: ['Cycles'], visible: true }
    ]
    const notPwmSel = getDecoderSelectOptions(withPwm, 1, true)
    expect(notPwmSel.missingLabel).toBe('#1 · UART (not PWM)')
    expect(notPwmSel.options.map((d) => d.id)).toEqual([4])

    // stageToDraft preserves missing decoderId and defaults non-decoder row to ''
    const draft = stageToDraft(
      {
        id: 's0',
        label: 'Deleted',
        kind: { kind: 'decoder', decoderId: 99, row: 1, classFilter: null, textContains: null, groupGapUs: null },
        minDelayUs: 0,
        maxDelayUs: 0
      },
      1
    )
    expect(draft.decoderId).toBe(99)
    expect(draft.row).toBe('1')
    const gpioDraft = stageToDraft(
      { id: 's1', label: 'GPIO', kind: { kind: 'gpioEdge', channel: 0, edge: 'rising' }, minDelayUs: 0, maxDelayUs: 100 },
      1
    )
    expect(gpioDraft.row).toBe('')
  })
})
