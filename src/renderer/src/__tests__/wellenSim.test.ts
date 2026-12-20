import { beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('../api', () => ({
  bridge: {
    platform: 'darwin',
    openDialog: vi.fn(),
    saveDialog: vi.fn(),
    copyText: vi.fn(),
    openFirmwareFolder: vi.fn(),
    chooseFirmware: vi.fn(),
    confirmClear: vi.fn(),
    onMenu: vi.fn(() => () => {})
  },
  engine: {
    status: vi.fn(),
    inspectSim: vi.fn(),
    loadSim: vi.fn(),
    loadSession: vi.fn(),
    loadReferenceFile: vi.fn(),
    computeDiff: vi.fn(),
    removeDecoder: vi.fn()
  }
}))

import { bridge, engine } from '../api'
import { isSimPath, loadReferenceFile, loadSimSelection, openFile, showAllChannels, updateBus } from '../actions'
import { busTrackKey, layoutRows, rowTrackKey } from '../layout'
import { makeChannels, useStore } from '../store'
import type { BusTrack, SimInspectResult, SimulationMeta } from '../types'

function sampleInspect(needsPicker: boolean): SimInspectResult {
  return {
    path: '/sim/soc.fst',
    format: 'fst',
    timescale: '1 ns',
    version: 'Verilator',
    date: '',
    totalSignals: needsPicker ? 24 : 5,
    scalarCount: needsPicker ? 18 : 3,
    busCount: needsPicker ? 6 : 2,
    rootSignals: [],
    rootScopes: [
      {
        name: 'tb',
        fullName: 'tb',
        scopeType: 'module',
        signals: [],
        scopes: [
          {
            name: 'dut',
            fullName: 'tb.dut',
            scopeType: 'module',
            scopes: [],
            signals: [
              { varIndex: 0, signalRef: 0, name: 'clk', fullName: 'tb.dut.clk', scope: ['tb', 'dut'], width: 1, msb: null, lsb: null, varType: 'wire' },
              { varIndex: 1, signalRef: 1, name: 'TX', fullName: 'tb.dut.TX', scope: ['tb', 'dut'], width: 1, msb: null, lsb: null, varType: 'wire' },
              { varIndex: 2, signalRef: 2, name: 'addr', fullName: 'tb.dut.addr', scope: ['tb', 'dut'], width: 16, msb: 15, lsb: 0, varType: 'wire' }
            ]
          }
        ]
      }
    ],
    needsPicker,
    defaultSelection: [0, 1, 2]
  }
}

function sampleSimMeta(): SimulationMeta {
  return {
    path: '/sim/soc.fst',
    format: 'fst',
    timescale: '1 ns',
    selectedVars: [0, 1, 2],
    channels: [
      { index: 0, name: 'clk', fullName: 'tb.dut.clk', scope: ['tb', 'dut'], hasFourState: false },
      { index: 1, name: 'TX', fullName: 'tb.dut.TX', scope: ['tb', 'dut'], hasFourState: true }
    ],
    buses: [
      {
        id: 1,
        name: 'addr',
        fullName: 'tb.dut.addr',
        scope: ['tb', 'dut'],
        width: 16,
        msb: 15,
        lsb: 0,
        transitions: 12,
        hasFourState: true
      }
    ]
  }
}

describe('wellen simulation integration (#132)', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    useStore.setState(useStore.getInitialState())
  })

  it('recognizes .fst, .vcd, and .ghw simulation file paths', () => {
    expect(isSimPath('/tmp/sim.fst')).toBe(true)
    expect(isSimPath('/tmp/TRACE.VCD')).toBe(true)
    expect(isSimPath('C:\\rtl\\bench.ghw')).toBe(true)
    expect(isSimPath('/tmp/capture.sr')).toBe(false)
    expect(isSimPath('/tmp/decoded.csv')).toBe(false)
  })

  it('lays out visible multi-bit bus tracks and supports custom trackOrder', () => {
    const chs = makeChannels(2, ['clk', 'TX'])
    const buses: BusTrack[] = [
      {
        id: 1,
        name: 'addr',
        fullName: 'tb.dut.addr',
        scope: ['tb', 'dut'],
        width: 16,
        msb: 15,
        lsb: 0,
        transitions: 5,
        hasFourState: true,
        format: 'hex',
        color: '#22d3ee',
        visible: true
      },
      {
        id: 2,
        name: 'hidden_bus',
        fullName: 'tb.dut.hidden_bus',
        scope: ['tb', 'dut'],
        width: 8,
        msb: 7,
        lsb: 0,
        transitions: 2,
        hasFourState: false,
        format: 'dec',
        color: '#4dabf7',
        visible: false
      }
    ]

    const rows = layoutRows(chs, [], { buses })
    expect(rows.map(rowTrackKey)).toEqual(['ch:0', 'ch:1', busTrackKey(1)])

    const reordered = layoutRows(chs, [], { buses, trackOrder: [busTrackKey(1), 'ch:0', 'ch:1'] })
    expect(reordered.map(rowTrackKey)).toEqual([busTrackKey(1), 'ch:0', 'ch:1'])
  })

  it('opens Signal Picker for wide/hierarchical simulations and loads directly for small ones', async () => {
    vi.mocked(bridge.openDialog).mockResolvedValueOnce('/sim/soc.fst')
    vi.mocked(engine.inspectSim).mockResolvedValueOnce(sampleInspect(true))

    await openFile()
    expect(useStore.getState().simPicker?.mode).toBe('capture')
    expect(useStore.getState().simPicker?.initialSelection).toEqual([0, 1, 2])
    expect(engine.loadSim).not.toHaveBeenCalled()

    // Now confirm selection from picker
    vi.mocked(engine.loadSim).mockResolvedValueOnce({
      names: ['clk', 'TX'],
      session: null,
      sim: sampleSimMeta()
    })
    vi.mocked(engine.status).mockResolvedValueOnce({
      ...useStore.getState().status,
      state: 'done',
      samples: 500,
      samplerate: 10_000_000,
      channels: 2,
      captureId: 2
    })

    await loadSimSelection('/sim/soc.fst', [0, 1, 2], 'capture')
    const st = useStore.getState()
    expect(st.simPicker).toBeNull()
    expect(st.simMeta?.format).toBe('fst')
    expect(st.channels.map((c) => c.name)).toEqual(['clk', 'TX'])
    expect(st.buses).toHaveLength(1)
    expect(st.buses[0].format).toBe('hex')

    // Changing bus format & visibility works and showAllChannels restores hidden buses
    updateBus(1, { format: 'ascii', visible: false })
    expect(useStore.getState().buses[0].format).toBe('ascii')
    expect(useStore.getState().buses[0].visible).toBe(false)
    showAllChannels()
    expect(useStore.getState().buses[0].visible).toBe(true)
  })

  it('opens Signal Picker in reference mode when loading a wide .fst as Golden Reference', async () => {
    vi.mocked(bridge.openDialog).mockResolvedValueOnce('/sim/golden.fst')
    vi.mocked(engine.inspectSim).mockResolvedValueOnce(sampleInspect(true))

    const res = await loadReferenceFile()
    expect(res).toBeNull()
    expect(useStore.getState().simPicker?.mode).toBe('reference')
    expect(engine.loadReferenceFile).not.toHaveBeenCalled()

    vi.mocked(engine.loadReferenceFile).mockResolvedValueOnce({
      sourceLabel: 'golden.fst',
      samplerate: 10_000_000,
      samples: 500,
      durationS: 5e-5,
      channels: ['clk', 'TX'],
      trigger: null,
      markerA: null,
      firstEdgeSample: 10,
      fromFile: true,
      decoders: []
    })

    const ref = await loadSimSelection('/sim/golden.fst', [0, 1], 'reference')
    expect(ref?.sourceLabel).toBe('golden.fst')
    expect(engine.loadReferenceFile).toHaveBeenCalledWith('/sim/golden.fst', [0, 1])
    expect(useStore.getState().diff.reference?.sourceLabel).toBe('golden.fst')
    expect(useStore.getState().simPicker).toBeNull()
  })
})
