import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { CaptureDiffReport, ReferenceSummary, Status } from '../types'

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
    pinReference: vi.fn(),
    loadReferenceFile: vi.fn(),
    clearReference: vi.fn(),
    referenceStatus: vi.fn(),
    referenceRender: vi.fn(),
    computeDiff: vi.fn(),
    listDevices: vi.fn(),
    rescanDevices: vi.fn(),
    status: vi.fn()
  }
}))

import { bridge, engine } from '../api'
import {
  clearReference,
  diffInputKey,
  glideToDiffTime,
  loadReferenceFile,
  pinReference,
  refreshReferenceStatus,
  runCaptureDiff
} from '../actions'
import { drawFrame, type Frame } from '../draw'
import { makeChannels, useStore } from '../store'

function makeStatus(overrides: Partial<Status> = {}): Status {
  return { ...useStore.getInitialState().status, ...overrides }
}

function makeRef(overrides: Partial<ReferenceSummary> = {}): ReferenceSummary {
  return {
    sourceLabel: 'Capture #1',
    samplerate: 20_000_000,
    samples: 2000,
    durationS: 1e-4,
    channels: ['TX', 'RX'],
    trigger: 200,
    markerA: null,
    firstEdgeSample: 100,
    fromFile: false,
    decoders: [],
    ...overrides
  }
}

function makeReport(overrides: Partial<CaptureDiffReport> = {}): CaptureDiffReport {
  return {
    anchor: 'trigger',
    tolNs: 50,
    perBurstResync: false,
    t0RefS: 1e-5,
    t0CurS: 2e-5,
    offsetS: 1e-5,
    refSamplerate: 20_000_000,
    curSamplerate: 10_000_000,
    overlapStartS: -1e-5,
    overlapEndS: 9e-5,
    matchedChannels: [{ refIndex: 0, curIndex: 0, refName: 'TX', curName: 'TX', matchKind: 'name' }],
    unmatchedRefChannels: [],
    unmatchedCurChannels: [],
    channelSummaries: [],
    divergenceSpans: [],
    decoderDiffs: [],
    totalDivergences: 0,
    totalHunkChanges: 0,
    totalRegressions: 0,
    truncated: false,
    ...overrides
  }
}

beforeEach(() => {
  useStore.setState(useStore.getInitialState(), true)
  vi.mocked(bridge.openDialog).mockReset()
  vi.mocked(engine.pinReference).mockReset()
  vi.mocked(engine.loadReferenceFile).mockReset()
  vi.mocked(engine.clearReference).mockReset()
  vi.mocked(engine.referenceStatus).mockReset()
  vi.mocked(engine.computeDiff).mockReset()
})

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('Capture Diff actions', () => {
  it('pinReference rejects empty and decoding captures and pins + diffs ready captures', async () => {
    await pinReference()
    expect(engine.pinReference).not.toHaveBeenCalled()
    expect(useStore.getState().toast).toBe('Capture or open a trace first')

    useStore.setState({
      status: makeStatus({ state: 'done', samples: 2000, samplerate: 10_000_000, captureId: 2, decoding: true })
    })
    expect(await pinReference()).toBeNull()
    expect(engine.pinReference).not.toHaveBeenCalled()
    expect(useStore.getState().toast).toBe('Wait for protocol decoders to finish before pinning')

    const ref = makeRef()
    const report = makeReport()
    useStore.setState({
      status: makeStatus({ state: 'done', samples: 2000, samplerate: 10_000_000, captureId: 2, trigger: 200, decoding: false }),
      channels: makeChannels(2, ['TX', 'RX']),
      markers: [{ id: 'ma', badge: 'A', label: 'A', sample: 123.6, color: '#22d3ee' }]
    })
    vi.mocked(engine.pinReference).mockResolvedValueOnce(ref)
    vi.mocked(engine.computeDiff).mockResolvedValueOnce(report)

    const out = await pinReference()
    expect(out).toEqual(ref)
    expect(engine.pinReference).toHaveBeenCalledWith(124, ['TX', 'RX'])
    expect(engine.computeDiff).toHaveBeenCalledWith('trigger', 124, 50, ['TX', 'RX'], false)
    expect(useStore.getState().diff.reference).toEqual(ref)
    expect(useStore.getState().diff.report).toEqual(report)
    expect(useStore.getState().toast).toContain('Pinned "Capture #1"')
  })

  it('loadReferenceFile handles cancel and loads .sr/.vcd with anchor fallback', async () => {
    vi.mocked(bridge.openDialog).mockResolvedValueOnce(null)
    expect(await loadReferenceFile()).toBeNull()
    expect(engine.loadReferenceFile).not.toHaveBeenCalled()

    const fileRef = makeRef({ sourceLabel: 'golden.vcd', trigger: null, fromFile: true })
    const report = makeReport({ anchor: 'firstEdge' })
    useStore.setState({
      status: makeStatus({ state: 'done', samples: 1000, samplerate: 10_000_000, captureId: 5 }),
      channels: makeChannels(2, ['TX', 'RX'])
    })
    vi.mocked(bridge.openDialog).mockResolvedValueOnce('/traces/golden.vcd')
    vi.mocked(engine.loadReferenceFile).mockResolvedValueOnce(fileRef)
    vi.mocked(engine.computeDiff).mockResolvedValueOnce(report)

    const out = await loadReferenceFile()
    expect(out).toEqual(fileRef)
    expect(useStore.getState().diff.anchor).toBe('firstEdge')
    expect(engine.computeDiff).toHaveBeenCalledWith('firstEdge', null, 50, ['TX', 'RX'], false)
    expect(useStore.getState().toast).toContain('golden.vcd')
  })

  it('clearReference and refreshReferenceStatus reset stale report state', async () => {
    useStore.setState({
      diff: {
        ...useStore.getState().diff,
        reference: makeRef(),
        report: makeReport(),
        reportKey: 'k1',
        error: 'old err'
      }
    })
    vi.mocked(engine.clearReference).mockResolvedValueOnce(undefined)
    await clearReference()
    expect(useStore.getState().diff.reference).toBeNull()
    expect(useStore.getState().diff.report).toBeNull()
    expect(useStore.getState().diff.reportKey).toBeNull()
    expect(useStore.getState().diff.error).toBeNull()

    useStore.setState({
      diff: { ...useStore.getState().diff, reference: makeRef(), report: makeReport(), reportKey: 'k2' }
    })
    vi.mocked(engine.referenceStatus).mockResolvedValueOnce(null)
    await refreshReferenceStatus()
    expect(useStore.getState().diff.reference).toBeNull()
    expect(useStore.getState().diff.report).toBeNull()
  })

  it('diffInputKey detects input changes and runCaptureDiff discards stale async responses', async () => {
    const ref = makeRef()
    useStore.setState({
      status: makeStatus({ state: 'done', samples: 1000, captureId: 1, decodeGen: 0 }),
      channels: makeChannels(2, ['TX', 'RX']),
      diff: { ...useStore.getState().diff, reference: ref }
    })

    const k0 = diffInputKey()
    useStore.setState({ status: makeStatus({ state: 'done', samples: 1000, captureId: 2, decodeGen: 0 }) })
    expect(diffInputKey()).not.toBe(k0)

    const k1 = diffInputKey()
    useStore.setState({ markers: [{ id: 'ma', badge: 'A', label: 'A', sample: 50, color: '#22d3ee' }] })
    expect(diffInputKey()).not.toBe(k1)

    const k2 = diffInputKey()
    useStore.setState({ diff: { ...useStore.getState().diff, tolNs: 200 } })
    expect(diffInputKey()).not.toBe(k2)

    const k3 = diffInputKey()
    useStore.setState({ diff: { ...useStore.getState().diff, perBurstResync: true } })
    expect(diffInputKey()).not.toBe(k3)

    // Busy guard
    useStore.setState({ status: makeStatus({ state: 'running', samples: 1000 }) })
    expect(await runCaptureDiff()).toBeNull()
    expect(engine.computeDiff).not.toHaveBeenCalled()

    // Race test: mutate tolNs while computeDiff is in flight
    useStore.setState({ status: makeStatus({ state: 'done', samples: 1000, captureId: 3 }) })
    let resolveStale!: (r: CaptureDiffReport) => void
    vi.mocked(engine.computeDiff).mockReturnValueOnce(
      new Promise<CaptureDiffReport>((r) => {
        resolveStale = r
      })
    )
    const pending = runCaptureDiff()
    useStore.setState({ diff: { ...useStore.getState().diff, tolNs: 999 } })
    resolveStale(makeReport({ tolNs: 200 }))
    expect(await pending).toBeNull()
    expect(useStore.getState().diff.report).toBeNull()

    // Error path clears stale report & reportKey
    const goodReport = makeReport()
    vi.mocked(engine.computeDiff).mockResolvedValueOnce(goodReport)
    await runCaptureDiff()
    expect(useStore.getState().diff.report).toEqual(goodReport)
    expect(useStore.getState().diff.reportKey).not.toBeNull()

    useStore.setState({ diff: { ...useStore.getState().diff, anchor: 'trigger' } })
    vi.mocked(engine.computeDiff).mockRejectedValueOnce(new Error('Current capture has no trigger'))
    await runCaptureDiff()
    expect(useStore.getState().diff.error).toContain('no trigger')
    expect(useStore.getState().diff.computing).toBe(false)
    expect(useStore.getState().diff.report).toBeNull()
    expect(useStore.getState().diff.reportKey).toBeNull()
  })

  it('coalesces concurrent runCaptureDiff calls with identical reqKey without dropping newer keys', async () => {
    const ref = makeRef()
    useStore.setState({
      status: makeStatus({ state: 'done', samples: 1000, captureId: 10, decodeGen: 0 }),
      channels: makeChannels(2, ['TX', 'RX']),
      diff: { ...useStore.getState().diff, reference: ref, anchor: 'firstEdge', tolNs: 50 }
    })

    let resolveFirst!: (r: CaptureDiffReport) => void
    vi.mocked(engine.computeDiff).mockImplementationOnce(
      () => new Promise<CaptureDiffReport>((r) => { resolveFirst = r })
    )
    const rep1 = makeReport({ tolNs: 50 })
    const [r1, r2] = [runCaptureDiff(), runCaptureDiff()]
    expect(engine.computeDiff).toHaveBeenCalledTimes(1)
    resolveFirst(rep1)
    expect(await Promise.all([r1, r2])).toEqual([rep1, rep1])

    // Newer reqKey starts while older key is still in flight; older completion must not clear computing
    let resolveOld!: (r: CaptureDiffReport) => void
    let resolveNew!: (r: CaptureDiffReport) => void
    vi.mocked(engine.computeDiff)
      .mockImplementationOnce(() => new Promise<CaptureDiffReport>((r) => { resolveOld = r }))
      .mockImplementationOnce(() => new Promise<CaptureDiffReport>((r) => { resolveNew = r }))

    useStore.setState({ diff: { ...useStore.getState().diff, tolNs: 100 } })
    const pOld = runCaptureDiff()
    useStore.setState({ diff: { ...useStore.getState().diff, tolNs: 200 } })
    const pNew = runCaptureDiff()
    expect(engine.computeDiff).toHaveBeenCalledTimes(3)

    resolveOld(makeReport({ tolNs: 100 }))
    expect(await pOld).toBeNull()
    expect(useStore.getState().diff.computing).toBe(true)

    const repNew = makeReport({ tolNs: 200 })
    resolveNew(repNew)
    expect(await pNew).toEqual(repNew)
    expect(useStore.getState().diff.computing).toBe(false)
    expect(useStore.getState().diff.report).toEqual(repNew)
  })

  it('glideToDiffTime maps anchor-relative aligned seconds (including removed hunks) to Current samples', () => {
    vi.stubGlobal('matchMedia', vi.fn(() => ({ matches: true })))
    vi.stubGlobal('cancelAnimationFrame', vi.fn())
    vi.stubGlobal('requestAnimationFrame', vi.fn(() => 1))
    useStore.setState({
      status: makeStatus({ state: 'done', samples: 100_000, samplerate: 10_000_000 }),
      plotWidth: 1000,
      follow: true,
      diff: { ...useStore.getState().diff, report: makeReport({ t0CurS: 0.002 }) } // t0Cur = 20,000 samples
    })

    // Point glide (e.g. removed hunk at refStartS = 0.001 s -> 30,000 samples)
    glideToDiffTime(0.001)
    const s1 = useStore.getState()
    expect(s1.follow).toBe(false)
    const center1 = s1.view.start + (s1.plotWidth / 2) * s1.view.spp
    expect(Math.abs(center1 - 30_000)).toBeLessThan(1)

    // Span glide [0.001, 0.0015] -> samples [30,000, 35,000]
    glideToDiffTime(0.001, 0.0005)
    const s2 = useStore.getState()
    expect(s2.view.start).toBeLessThan(30_000)
    expect(s2.view.start + s2.plotWidth * s2.view.spp).toBeGreaterThan(35_000)
  })
})

describe('drawFrame Ghost Reference & divergence ribbons', () => {
  function mockCanvasCtx() {
    const dashes: number[][] = []
    const ctx = {
      fillStyle: '',
      strokeStyle: '',
      lineWidth: 1,
      lineJoin: 'miter',
      font: '',
      textBaseline: 'alphabetic',
      textAlign: 'left',
      save: vi.fn(),
      restore: vi.fn(),
      beginPath: vi.fn(),
      rect: vi.fn(),
      clip: vi.fn(),
      translate: vi.fn(),
      fillRect: vi.fn(),
      strokeRect: vi.fn(),
      moveTo: vi.fn(),
      lineTo: vi.fn(),
      stroke: vi.fn(),
      fill: vi.fn(),
      roundRect: vi.fn(),
      fillText: vi.fn(),
      measureText: vi.fn(() => ({ width: 20 })),
      setLineDash: vi.fn((d: number[]) => dashes.push([...d]))
    }
    return { ctx: ctx as unknown as CanvasRenderingContext2D, dashes }
  }

  it('draws Ghost waveform and divergence ribbons cleanly in both LOD and raw modes', () => {
    const baseFrame: Omit<Frame, 'wave'> = {
      view: { start: 0, spp: 2 },
      samplerate: 10_000_000,
      samples: 2000,
      trigger: 100,
      rows: [{ kind: 'channel', ch: makeChannels(1, ['TX'])[0], y: 0, h: 44 }],
      scrollY: 0,
      annotations: new Map(),
      markers: [],
      hover: null,
      measurement: null,
      hoverChannel: null,
      highlight: null,
      burst: null,
      ghostWave: new Uint16Array([0, 0, 1, 0, 1, 1, 0, 0]),
      ghostBounds: { startSample: 0, endSample: 1000 },
      diffSpans: [
        { channel: 0, startS: 1e-6, endS: 2e-6, kind: 'skew', skewNs: 150 },
        { channel: 0, startS: 5e-6, endS: 5.5e-6, kind: 'missingEdge', skewNs: null }
      ],
      diffT0CurS: 1e-5
    }

    const lodMock = mockCanvasCtx()
    drawFrame(lodMock.ctx, 800, 300, 2, {
      ...baseFrame,
      wave: { kind: 'lod', data: new Uint16Array([0, 0, 1, 0, 0, 1, 0, 0]), start: 0, spp: 2 }
    })
    expect(lodMock.dashes).toContainEqual([4, 3])
    expect(lodMock.dashes).toContainEqual([])
    expect((lodMock.ctx.stroke as unknown as ReturnType<typeof vi.fn>).mock.calls.length).toBeGreaterThan(0)
    expect((lodMock.ctx.fillRect as unknown as ReturnType<typeof vi.fn>).mock.calls.length).toBeGreaterThan(0)

    const rawMock = mockCanvasCtx()
    drawFrame(rawMock.ctx, 800, 300, 2, {
      ...baseFrame,
      view: { start: 0, spp: 0.25 },
      wave: { kind: 'raw', data: new Uint16Array([0, 1, 1, 0]), first: 0 }
    })
    expect(rawMock.dashes).toContainEqual([4, 3])
    expect(rawMock.dashes).toContainEqual([])
  })
})
