import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { EdgewiseSession, PipelineSpec, Status, TimingContractRule } from './types'

vi.mock('./api', () => ({
  bridge: {
    openDialog: vi.fn(),
    saveDialog: vi.fn(),
    chooseFirmware: vi.fn(),
    confirmClear: vi.fn(),
    copyText: vi.fn(),
    platform: 'darwin'
  },
  engine: {
    addDecoder: vi.fn(),
    decoderRows: vi.fn(),
    decode: vi.fn(),
    removeDecoder: vi.fn(),
    status: vi.fn(),
    load: vi.fn(),
    loadSession: vi.fn(),
    save: vi.fn(),
    exportVcd: vi.fn()
  }
}))

import { bridge, engine } from './api'
import {
  addBookmark,
  addContractRule,
  addDecoder,
  addPipelineSpec,
  DECODER_DEFAULTS,
  openFile,
  reorderChannels,
  resetSettings,
  saveFile,
  setContractScope,
  setSegmentRule,
  setTrigger,
  toggleDecoderVisible,
  updateChannel
} from './actions'
import {
  buildSessionFromState,
  remapPipelineSpecs,
  remapSegmentRules,
  restoreSessionChannels,
  SESSION_SCHEMA_VERSION
} from './session'
import { makeChannels, useStore } from './store'

function makeStatus(overrides: Partial<Status> = {}): Status {
  return {
    ...useStore.getInitialState().status,
    state: 'done',
    samples: 100_000,
    samplerate: 20_000_000,
    channels: 8,
    trigger: 2500,
    captureId: 1,
    glitchFilter: 2,
    ...overrides
  }
}

beforeEach(() => {
  useStore.setState(useStore.getInitialState(), true)
  vi.mocked(bridge.openDialog).mockReset()
  vi.mocked(bridge.saveDialog).mockReset()
  vi.mocked(engine.addDecoder).mockReset()
  vi.mocked(engine.decoderRows).mockReset()
  vi.mocked(engine.decode).mockReset()
  vi.mocked(engine.removeDecoder).mockReset()
  vi.mocked(engine.status).mockReset()
  vi.mocked(engine.loadSession).mockReset()
  vi.mocked(engine.save).mockReset()
})

describe('session serialization and restoration', () => {
  it('buildSessionFromState captures full allowlisted workspace state without deviceId or paths', () => {
    useStore.setState({
      deviceId: 'fx2:0925:3881:usb-1-2',
      status: makeStatus({ trigger: 1234, glitchFilter: 3 }),
      channels: makeChannels(4)
    })
    updateChannel(0, { name: 'TX', color: '#112233' })
    updateChannel(1, { name: 'SCL', visible: false })
    setTrigger(2, 'rising')
    reorderChannels(2, 0) // Order becomes [2, 0, 1, 3]
    useStore.setState({
      markers: [
        { id: 'ma', badge: 'A', label: 'A', sample: 100, color: '#22d3ee' },
        { id: 'mb', badge: 'B', label: 'B', sample: 500, color: '#ff9f43' },
        { id: 'bm-1', badge: 'C', sample: 300, label: 'Start of burst', color: '#38bdf8' }
      ],
      decoders: [
        {
          id: 5,
          name: 'UART Debug',
          color: '#7c6cff',
          config: { ...DECODER_DEFAULTS.uart, channel: 0, baud: 115200 },
          rows: ['Data', 'Errors'],
          visible: true
        }
      ],
      segmentRules: [{ decoderId: 5, rule: { mode: 'idleGap', gapUs: 500 } }]
    })
    setContractScope('markers')
    addContractRule({
      id: 'rule-1',
      name: 'Setup check',
      sourceCh: 0,
      sourceEdge: 'rising',
      targetCh: 1,
      targetEdge: 'falling',
      search: 'next',
      qualifierCh: null,
      qualifierHigh: true,
      minNs: 50,
      maxNs: null,
      timeoutNs: 1000
    })
    addPipelineSpec({
      id: 'pipe-1',
      name: 'UART -> GPIO',
      matchPolicy: 'strictFifo',
      stages: [
        {
          id: 's0',
          label: 'UART',
          kind: { kind: 'decoder', decoderId: 5, row: 0, classFilter: null, textContains: 'OK', groupGapUs: 200 },
          minDelayUs: 0,
          maxDelayUs: 0
        },
        {
          id: 's1',
          label: 'ACK pin',
          kind: { kind: 'gpioEdge', channel: 2, edge: 'rising' },
          minDelayUs: 0,
          maxDelayUs: 2000
        }
      ]
    })

    const session = buildSessionFromState(useStore.getState())
    expect(session.version).toBe(SESSION_SCHEMA_VERSION)
    expect(session.channelOrder).toEqual([2, 0, 1, 3])
    expect(session.channels.map((c) => c.index)).toEqual([0, 1, 2, 3])
    expect(session.channels[0]).toMatchObject({ name: 'TX', color: '#112233', visible: true })
    expect(session.channels[1]).toMatchObject({ name: 'SCL', visible: false })
    expect(session.channels[2].trigger).toBe('rising')
    expect(session.triggerSample).toBe(1234)
    expect(session.glitchFilter).toBe(3)
    expect(session.decoders).toHaveLength(1)
    expect(session.markers).toEqual({ a: 100, b: 500 })
    expect(session.bookmarks).toHaveLength(1)
    expect(session.segmentRules).toEqual([{ decoderId: 5, rule: { mode: 'idleGap', gapUs: 500 } }])
    expect(session.timingContracts.scope).toBe('markers')
    expect(session.timingContracts.rules).toHaveLength(1)
    expect(session.pipelineSpecs.activeSpecId).toBe('pipe-1')
    expect(session.pipelineSpecs.specs).toHaveLength(1)

    // Ensure no deviceId or secret keys leak into the serialized JSON.
    const serialized = JSON.stringify(session)
    expect(serialized).not.toContain('fx2:0925')
    expect(serialized).not.toContain('deviceId')
  })

  it('saveFile and openFile round-trip full workspace state and remap decoder IDs', async () => {
    let nextId = 1
    vi.mocked(engine.addDecoder).mockImplementation(async () => nextId++)
    vi.mocked(engine.decoderRows).mockImplementation(async (cfg) =>
      cfg.kind === 'i2c' ? ['Data', 'Events'] : ['Data', 'Errors']
    )
    vi.mocked(engine.save).mockResolvedValue(undefined)
    vi.mocked(engine.removeDecoder).mockResolvedValue(undefined)

    // Set up a rich investigation workspace.
    useStore.setState({ status: makeStatus({ channels: 4, samples: 50_000, captureId: 1 }), channels: makeChannels(4) })
    updateChannel(0, { name: 'TX', color: '#ff00aa' })
    updateChannel(1, { name: 'SCL', color: '#00ccff' })
    updateChannel(2, { name: 'SDA', color: '#55ee66' })
    updateChannel(3, { name: 'INT', visible: false })
    reorderChannels(1, 0) // [1, 0, 2, 3]

    const uartId = (await addDecoder({ ...DECODER_DEFAULTS.uart, channel: 0, baud: 9600 }))!
    const i2cId = (await addDecoder({ ...DECODER_DEFAULTS.i2c, scl: 1, sda: 2 }))!
    toggleDecoderVisible(i2cId)

    useStore.setState({
      markers: [
        { id: 'ma', badge: 'A', label: 'A', sample: 400, color: '#22d3ee' },
        { id: 'mb', badge: 'B', label: 'B', sample: 1200, color: '#ff9f43' }
      ]
    })
    addBookmark(750, 'Glitch event')
    setSegmentRule(uartId, { mode: 'delimiter', bytes: [0x0d, 0x0a], position: 'end' })
    setContractScope('markers')
    const contract: TimingContractRule = addContractRule({
      id: 'c-sda-setup',
      name: 'SDA Setup',
      sourceCh: 2,
      sourceEdge: 'any',
      targetCh: 1,
      targetEdge: 'rising',
      search: 'next',
      qualifierCh: null,
      qualifierHigh: true,
      minNs: 100,
      maxNs: null,
      timeoutNs: 5000
    })
    const pipe: PipelineSpec = addPipelineSpec({
      id: 'p-uart-i2c',
      name: 'UART -> I2C',
      matchPolicy: 'strictFifo',
      stages: [
        {
          id: 's0',
          label: 'UART Cmd',
          kind: { kind: 'decoder', decoderId: uartId, row: 0, classFilter: null, textContains: 'GO', groupGapUs: 200 },
          minDelayUs: 0,
          maxDelayUs: 0
        },
        {
          id: 's1',
          label: 'I2C Bus',
          kind: { kind: 'decoder', decoderId: i2cId, row: 0, classFilter: null, textContains: null, groupGapUs: 200 },
          minDelayUs: 10,
          maxDelayUs: 2000
        }
      ]
    })

    // Save as .sr and capture the session payload sent to Rust.
    vi.mocked(bridge.saveDialog).mockResolvedValueOnce('/tmp/investigation.sr')
    await saveFile('sr')
    expect(engine.save).toHaveBeenCalledOnce()
    const [savedPath, savedNames, savedSession] = vi.mocked(engine.save).mock.calls[0]
    expect(savedPath).toBe('/tmp/investigation.sr')
    expect(savedNames).toEqual(['TX', 'SCL', 'SDA', 'INT'])
    expect(savedSession).toBeTruthy()

    // Reset the workspace completely, then allocate higher decoder IDs (simulating a fresh session).
    resetSettings()
    expect(useStore.getState().decoders).toEqual([])
    expect(useStore.getState().contracts.rules).toEqual([])
    expect(useStore.getState().pipeline.specs).toEqual([])
    nextId = 40 // New runtime IDs will be 40 and 41 instead of 1 and 2!

    // Open the saved .sr file.
    vi.mocked(bridge.openDialog).mockResolvedValueOnce('/tmp/investigation.sr')
    vi.mocked(engine.loadSession).mockResolvedValueOnce({
      names: savedNames,
      session: savedSession as EdgewiseSession
    })
    vi.mocked(engine.status).mockResolvedValueOnce(makeStatus({ channels: 4, samples: 50_000, captureId: 2 }))

    await openFile()

    const restored = useStore.getState()
    expect(restored.channels.map((c) => c.index)).toEqual([1, 0, 2, 3])
    expect(restored.channels.find((c) => c.index === 0)).toMatchObject({ name: 'TX', color: '#ff00aa', visible: true })
    expect(restored.channels.find((c) => c.index === 3)).toMatchObject({ name: 'INT', visible: false })

    expect(restored.decoders).toHaveLength(2)
    expect(restored.decoders[0]).toMatchObject({ id: 40, visible: true })
    expect('baud' in restored.decoders[0].config ? restored.decoders[0].config.baud : null).toBe(9600)
    expect(restored.decoders[1]).toMatchObject({ id: 41, visible: false })

    // Verify unified markers (A, B, and named marker), segment rules (remapped!), timing contracts, and pipeline specs (remapped!).
    expect(restored.markers.map((m) => [m.badge, m.label, m.sample])).toEqual([
      ['A', 'A', 400],
      ['B', 'B', 1200],
      ['C', 'Glitch event', 750]
    ])
    expect(restored.segmentRules).toEqual([
      { decoderId: 40, rule: { mode: 'delimiter', bytes: [0x0d, 0x0a], position: 'end' } }
    ])
    expect(restored.contracts.scope).toBe('markers')
    expect(restored.contracts.rules).toEqual([contract])
    expect(restored.pipeline.activeSpecId).toBe(pipe.id)
    expect(restored.pipeline.specs).toHaveLength(1)
    expect(restored.pipeline.specs[0].stages[0].kind).toMatchObject({ kind: 'decoder', decoderId: 40 })
    expect(restored.pipeline.specs[0].stages[1].kind).toMatchObject({ kind: 'decoder', decoderId: 41 })

    // Decoders were triggered to decode the opened capture.
    expect(engine.decode).toHaveBeenCalledWith(40)
    expect(engine.decode).toHaveBeenCalledWith(41)
  })

  it('openFile handles plain PulseView .sr without edgewise.json cleanly', async () => {
    vi.mocked(bridge.openDialog).mockResolvedValueOnce('/tmp/pulseview.sr')
    vi.mocked(engine.loadSession).mockResolvedValueOnce({
      names: ['CLK', 'DATA'],
      session: null
    })
    vi.mocked(engine.status).mockResolvedValueOnce(makeStatus({ channels: 2, samples: 1000, captureId: 9 }))

    await openFile()

    const s = useStore.getState()
    expect(s.channels.map((c) => c.name)).toEqual(['CLK', 'DATA'])
    expect(s.markers).toEqual([])
    expect(s.toast).toBe('Opened pulseview.sr')
  })

  it('handles out-of-range channel orders, missing decoders, and invalid rules gracefully', () => {
    const chs = restoreSessionChannels(['A', 'B'], {
      version: 1,
      channels: [
        { index: 0, name: 'A_custom', color: 'bad', visible: true, trigger: 'rising' },
        { index: 99, name: 'Ghost', color: '#ffffff', visible: true, trigger: null }
      ],
      channelOrder: [5, 1, 1, 0],
      glitchFilter: 0,
      decoders: [],
      markers: { a: null, b: null },
      bookmarks: [],
      segmentRules: [],
      timingContracts: { scope: 'full', rules: [] },
      pipelineSpecs: { activeSpecId: null, specs: [] }
    })
    expect(chs.map((c) => c.index)).toEqual([1, 0])
    expect(chs[1].name).toBe('A_custom')
    expect(chs[1].color).toMatch(/^#/)

    const idMap = new Map([[1, 10]])
    expect(
      remapSegmentRules(
        [
          { decoderId: 1, rule: { mode: 'auto' } },
          { decoderId: 999, rule: { mode: 'idleGap', gapUs: 100 } }
        ],
        idMap
      )
    ).toEqual([{ decoderId: 10, rule: { mode: 'auto' } }])

    const remappedPipe = remapPipelineSpecs(
      [
        {
          id: 'p-missing',
          name: 'Broken',
          matchPolicy: 'strictFifo',
          stages: [
            { id: 's0', label: 'A', kind: { kind: 'decoder', decoderId: 999 }, minDelayUs: 0, maxDelayUs: 0 },
            { id: 's1', label: 'B', kind: { kind: 'gpioEdge', channel: 0, edge: 'rising' }, minDelayUs: 0, maxDelayUs: 100 }
          ]
        }
      ],
      'p-missing',
      idMap,
      2
    )
    expect(remappedPipe).toEqual({ specs: [], activeSpecId: null })
  })
})
