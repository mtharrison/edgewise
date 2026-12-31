import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { DeviceInfo, Status } from './types'

vi.mock('./api', () => ({
  bridge: {
    chooseFirmware: vi.fn(),
    installUsbDriver: vi.fn(),
    installLinuxUdevRules: vi.fn(),
    confirmClear: vi.fn(),
    copyText: vi.fn(),
    saveDialog: vi.fn(),
    registerDroppedFile: vi.fn(),
    sigrokListDecoders: vi.fn(),
    sigrokSetDecodersDir: vi.fn(),
    sigrokAddDecoder: vi.fn(),
    sigrokRemoveDecoder: vi.fn(),
    sigrokDecode: vi.fn(),
    platform: 'linux'
  },
  engine: {
    clear: vi.fn(),
    setGlitchFilter: vi.fn(),
    listDevices: vi.fn(),
    rescanDevices: vi.fn(),
    hardwareTrace: vi.fn(),
    start: vi.fn(),
    addDecoder: vi.fn(),
    decoderRows: vi.fn(),
    decode: vi.fn(),
    removeDecoder: vi.fn(),
    status: vi.fn(),
    autoDetect: vi.fn(),
    diagnosticReport: vi.fn(),
    exportAnnotations: vi.fn(),
    segmentPage: vi.fn(),
    segmentDetail: vi.fn(),
    loadSession: vi.fn(),
    inspectSim: vi.fn(),
    loadSim: vi.fn()
  }
}))

import { bridge, engine } from './api'
import {
  addBookmark,
  addDecoder,
  addMarker,
  applyAllDetected,
  clearCapture,
  clearMarkers,
  contractBoundsSamples,
  copyDiagnosticReport,
  cycleTrigger,
  DECODER_DEFAULTS,
  dismissLinuxUdevPrompt,
  dismissOverrunRetry,
  exportDecoded,
  initSigrokHost,
  installLinuxUsbAccess,
  installUsbDriver,
  isLinuxUsbPermissionError,
  isSupportedCaptureName,
  nextLowerSamplerate,
  retryAtLowerRate,
  jumpToSegment,
  jumpToTrigger,
  moveMarker,
  openDroppedFile,
  openDroppedFiles,
  pageBy,
  pollStatus,
  refreshDevices,
  removeBookmark,
  removeDecoder,
  removeMarker,
  renameMarker,
  reorderChannels,
  reorderTrack,
  resetSettings,
  resetSigrokInitForTests,
  resetTrackOrder,
  restoreSettings,
  runAutoDetect,
  sameFx2Model,
  selectDevice,
  setContractScope,
  setDecoderPlacement,
  setGlitchFilter,
  setMarkerRange,
  setNamedMarker,
  setPulseTrigger,
  setSegmentRule,
  stepSegment,
  setReverseChannels,
  setTrigger,
  startCapture,
  updateChannel,
  zoomToSpan
} from './actions'
import { toSaved } from './settings'
import { makeChannels, useStore } from './store'

function device(id: string, overrides: Partial<DeviceInfo> = {}): DeviceInfo {
  return {
    id,
    name: id,
    driver: 'fx2lafw',
    channels: 8,
    samplerates: [20_000_000],
    defaultSamplerate: 20_000_000,
    note: null,
    missingFirmware: null,
    ...overrides
  }
}

const demo = device('demo', { driver: 'demo' })
const boardOnPortA = device('fx2:0925:3881:1')
const boardOnPortB = device('fx2:0925:3881:2')
const otherModel = device('fx2:1234:5678:1')

beforeEach(() => {
  useStore.setState(useStore.getInitialState(), true)
  resetSigrokInitForTests()
  vi.mocked(engine.listDevices).mockReset()
  vi.mocked(engine.rescanDevices).mockReset()
  vi.mocked(engine.start).mockReset()
  vi.mocked(engine.status).mockReset()
  vi.mocked(bridge.installUsbDriver).mockReset()
  vi.mocked(bridge.sigrokListDecoders!).mockReset()
  vi.mocked(bridge.sigrokSetDecodersDir!).mockReset()
  vi.mocked(bridge.sigrokAddDecoder!).mockReset()
  vi.mocked(bridge.sigrokRemoveDecoder!).mockReset()
  vi.mocked(bridge.sigrokDecode!).mockReset()
  vi.mocked(engine.removeDecoder).mockReset()
  let nextId = 1
  vi.mocked(engine.addDecoder).mockImplementation(async () => nextId++)
  vi.mocked(engine.decoderRows).mockResolvedValue(['Data'])
})

describe('sameFx2Model', () => {
  it('matches the same vendor:product id on a different port', () => {
    expect(sameFx2Model(boardOnPortA.id, boardOnPortB.id)).toBe(true)
  })

  it('does not match a different vendor:product id', () => {
    expect(sameFx2Model(boardOnPortA.id, otherModel.id)).toBe(false)
  })

  it('never matches a non-fx2 id such as the demo device', () => {
    expect(sameFx2Model(demo.id, demo.id)).toBe(false)
    expect(sameFx2Model(boardOnPortA.id, demo.id)).toBe(false)
  })
})

describe('refreshDevices', () => {
  it('keeps a vanished selection selected and marks it disconnected', async () => {
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo, boardOnPortA])
    await refreshDevices()
    selectDevice(boardOnPortA.id)

    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo])
    await refreshDevices()

    const state = useStore.getState()
    expect(state.deviceId).toBe(boardOnPortA.id)
    expect(state.deviceConnected).toBe(false)
    expect(state.devices.map((d) => d.id)).toContain(boardOnPortA.id)
  })

  it('reselects the same model when it reappears on a different port', async () => {
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo, boardOnPortA])
    await refreshDevices()
    selectDevice(boardOnPortA.id)

    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo])
    await refreshDevices()
    expect(useStore.getState().deviceConnected).toBe(false)

    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo, boardOnPortB])
    await refreshDevices()

    const state = useStore.getState()
    expect(state.deviceId).toBe(boardOnPortB.id)
    expect(state.deviceConnected).toBe(true)
  })

  it('does not reselect a device with a different vendor:product id', async () => {
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo, boardOnPortA])
    await refreshDevices()
    selectDevice(boardOnPortA.id)

    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo])
    await refreshDevices()

    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo, otherModel])
    await refreshDevices()

    const state = useStore.getState()
    expect(state.deviceId).toBe(boardOnPortA.id)
    expect(state.deviceConnected).toBe(false)
  })

  it('does not reselect a manually deselected device once it reappears', async () => {
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo, boardOnPortA])
    await refreshDevices()
    selectDevice(boardOnPortA.id)

    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo])
    await refreshDevices()
    expect(useStore.getState().deviceConnected).toBe(false)

    selectDevice(demo.id)
    expect(useStore.getState().devices.map((d) => d.id)).not.toContain(boardOnPortA.id)

    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo, boardOnPortB])
    await refreshDevices()

    expect(useStore.getState().deviceId).toBe(demo.id)
  })
})

describe('cycleTrigger', () => {
  const triggerOf = (index: number) => useStore.getState().channels.find((c) => c.index === index)?.trigger

  it('steps from none through rising, falling, any edge, high, low and back to none', () => {
    const seen = []
    for (let i = 0; i < 6; i++) {
      cycleTrigger(3)
      seen.push(triggerOf(3))
    }
    expect(seen).toEqual(['rising', 'falling', 'edge', 'high', 'low', null])
  })

  it('goes from falling to any edge without touching other channels', () => {
    setTrigger(0, 'high')
    setTrigger(3, 'falling')

    cycleTrigger(3)

    expect(triggerOf(3)).toBe('edge')
    expect(triggerOf(0)).toBe('high')
    expect(useStore.getState().channels.filter((c) => c.trigger !== null)).toHaveLength(2)
  })
})

function status(overrides: Partial<Status> = {}): Status {
  return { ...useStore.getInitialState().status, ...overrides }
}

/** Saved with the 16-channel board: TX on D0, D7 hidden, rising on D2, UART at 9600, I²C on D11/D12. */
function savedWithBoard() {
  const channels = makeChannels(16)
  channels[0] = { ...channels[0], name: 'TX' }
  channels[2] = { ...channels[2], trigger: 'rising' }
  channels[7] = { ...channels[7], visible: false }
  return toSaved({
    deviceId: boardOnPortA.id,
    samplerate: 24_000_000,
    duration: 1,
    pretrigger: 0.3,
    pretriggerTime: 0.25,
    channels,
    decoders: [
      { id: 0, name: '', color: '', rows: [], visible: true, config: { ...DECODER_DEFAULTS.uart, baud: 9600 } },
      { id: 0, name: '', color: '', rows: [], visible: false, config: { ...DECODER_DEFAULTS.i2c, scl: 11, sda: 12 } }
    ]
  })
}

const board16 = device(boardOnPortA.id, { channels: 16, samplerates: [20_000_000, 24_000_000] })

describe('restoreSettings', () => {
  it('restores device, rate, channels and decoders on the next refresh', async () => {
    restoreSettings(savedWithBoard())
    expect(useStore.getState()).toMatchObject({ duration: 1, pretrigger: 0.3, pretriggerTime: 0.25 })

    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo, board16])
    await refreshDevices()

    const s = useStore.getState()
    expect(s).toMatchObject({ deviceId: board16.id, samplerate: 24_000_000, deviceConnected: true })
    expect(s.channels).toHaveLength(16)
    expect(s.channels[0].name).toBe('TX')
    expect(s.channels[2].trigger).toBe('rising')
    expect(s.channels[7].visible).toBe(false)
    expect(s.decoders.map((d) => [d.name, 'baud' in d.config ? d.config.baud ?? null : null, d.visible, d.rows])).toEqual([
      ['UART', 9600, true, ['Data']],
      ['I²C', null, false, ['Data']]
    ])
  })

  it('drops decoders that do not fit the device or that the engine rejects', async () => {
    vi.mocked(engine.decoderRows).mockRejectedValueOnce(new Error('bad config'))
    restoreSettings(savedWithBoard())
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo])
    await refreshDevices()

    const s = useStore.getState()
    expect(s.deviceId).toBe(demo.id)
    expect(s.samplerate).toBe(demo.defaultSamplerate)
    expect(s.channels.map((c) => c.name)).toEqual(['TX', 'D1', 'D2', 'D3', 'D4', 'D5', 'D6', 'D7'])
    expect(s.decoders).toEqual([])
    expect(engine.removeDecoder).toHaveBeenCalledOnce()
    expect(s.toast).toBeNull()
  })

  it('leaves later refreshes to the in-session rules', async () => {
    restoreSettings(savedWithBoard())
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo, board16])
    await refreshDevices()
    selectDevice(demo.id)

    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo, board16])
    await refreshDevices()

    expect(useStore.getState().deviceId).toBe(demo.id)
    expect(engine.addDecoder).toHaveBeenCalledTimes(2)
  })
})

const dslogic = device('sigrok:dreamsourcelab-dslogic:1.7', {
  driver: 'sigrok',
  channels: 16,
  samplerates: [1_000_000, 20_000_000, 100_000_000],
  note: 'via sigrok-cli 0.7.2'
})

describe('refreshDevices with rescan', () => {
  it('runs the full scan for a rescan and only lists devices on the regular tick', async () => {
    vi.mocked(engine.rescanDevices).mockResolvedValueOnce([demo, dslogic])
    await refreshDevices({ rescan: true })
    expect(engine.rescanDevices).toHaveBeenCalledOnce()
    expect(engine.listDevices).not.toHaveBeenCalled()

    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo, dslogic])
    await refreshDevices()
    expect(engine.listDevices).toHaveBeenCalledOnce()
    expect(engine.rescanDevices).toHaveBeenCalledOnce()
    expect(useStore.getState().devices.map((d) => d.id)).toEqual([demo.id, dslogic.id])
  })

  it('sets scanning while the scan runs and skips plain refreshes meanwhile', async () => {
    let finish!: (l: DeviceInfo[]) => void
    vi.mocked(engine.rescanDevices).mockReturnValueOnce(new Promise((r) => (finish = r)))
    const scan = refreshDevices({ rescan: true })
    expect(useStore.getState().scanning).toBe(true)
    await refreshDevices()
    expect(engine.listDevices).not.toHaveBeenCalled()
    finish([demo])
    await scan
    expect(useStore.getState().scanning).toBe(false)
  })

  it('fits remembered settings to the rescan result so a remembered sigrok device is selected', async () => {
    const channels = makeChannels(16)
    channels[0] = { ...channels[0], name: 'CLK' }
    restoreSettings(toSaved({ deviceId: dslogic.id, samplerate: 100_000_000, duration: 1, pretrigger: 0.1, pretriggerTime: 0.1, channels, decoders: [] }))
    vi.mocked(engine.rescanDevices).mockResolvedValueOnce([demo, dslogic])
    await refreshDevices({ rescan: true })

    const s = useStore.getState()
    expect(s).toMatchObject({ deviceId: dslogic.id, samplerate: 100_000_000, deviceConnected: true })
    expect(s.channels[0].name).toBe('CLK')
  })

  it('keeps the selection when a rescan finds a new sigrok device', async () => {
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo])
    await refreshDevices()
    expect(useStore.getState().deviceId).toBe(demo.id)

    vi.mocked(engine.rescanDevices).mockResolvedValueOnce([dslogic, demo])
    await refreshDevices({ rescan: true })
    const s = useStore.getState()
    expect(s.deviceId).toBe(demo.id)
    expect(s.devices.map((d) => d.id)).toEqual([dslogic.id, demo.id])
  })
})

describe('pollStatus channel list', () => {
  beforeEach(() => {
    useStore.setState({ channels: makeChannels(8, ['TX', 'RX', 'SCL', 'SDA', 'CLK', 'MOSI', 'MISO', 'CS']) })
  })

  it('keeps restored names when the status reports the same count', async () => {
    vi.mocked(engine.status).mockResolvedValueOnce(status({ channels: 8, samples: 100 }))
    await pollStatus()
    expect(useStore.getState().channels[0].name).toBe('TX')
  })

  it('keeps D0–D7 names when a capture has 16 channels', async () => {
    vi.mocked(engine.status).mockResolvedValueOnce(status({ channels: 16, samples: 100 }))
    await pollStatus()
    const names = useStore.getState().channels.map((c) => c.name)
    expect(names).toHaveLength(16)
    expect(names.slice(0, 3)).toEqual(['TX', 'RX', 'SCL'])
    expect(names[8]).toBe('D8')
  })

  it('does not follow the count before anything is captured', async () => {
    vi.mocked(engine.status).mockResolvedValueOnce(status({ channels: 16, samples: 0 }))
    await pollStatus()
    expect(useStore.getState().channels).toHaveLength(8)
  })
})

describe('resetSettings', () => {
  async function customise() {
    vi.mocked(engine.listDevices).mockResolvedValueOnce([board16, demo])
    await refreshDevices()
    selectDevice(demo.id)
    useStore.setState({ samplerate: 1_000_000, duration: 1, pretrigger: 0.3, pretriggerTime: 0.7 })
    updateChannel(0, { name: 'TX', visible: false })
    setTrigger(2, 'rising')
    await addDecoder('uart')
  }

  it('puts every setting back to its default without touching the capture', async () => {
    await customise()
    const capture = status({ state: 'done', samples: 1234, captureId: 3 })
    useStore.setState({ status: capture })

    resetSettings()

    const s = useStore.getState()
    expect(s).toMatchObject({ deviceId: board16.id, samplerate: 20_000_000, duration: 0.1, pretrigger: 0.1, pretriggerTime: 0.1, decoders: [] })
    expect(s.channels).toEqual(makeChannels(16))
    expect(s.table.decoder).toBeNull()
    expect(engine.removeDecoder).toHaveBeenCalledOnce()
    expect(s.status).toBe(capture)
  })

  it('does nothing while a capture is running', async () => {
    await customise()
    useStore.setState({ status: status({ state: 'running' }) })
    const before = useStore.getState()

    resetSettings()

    expect(useStore.getState()).toBe(before)
    expect(engine.removeDecoder).not.toHaveBeenCalled()
  })
})

describe('clearCapture', () => {
  const captured = status({ state: 'done', samples: 1234, captureId: 3 })

  beforeEach(() => {
    vi.mocked(bridge.confirmClear).mockReset()
    vi.mocked(engine.clear).mockReset()
    vi.mocked(engine.status).mockResolvedValue(status({ captureId: 4 }))
    useStore.setState({
      status: captured,
      markers: [
        { id: 'ma', badge: 'A', label: 'A', sample: 100, color: '#22d3ee' },
        { id: 'mb', badge: 'B', label: 'B', sample: 200, color: '#ff9f43' }
      ]
    })
  })

  it('clears the capture and markers once confirmed', async () => {
    vi.mocked(bridge.confirmClear).mockResolvedValueOnce(true)
    await clearCapture()
    expect(engine.clear).toHaveBeenCalledOnce()
    const s = useStore.getState()
    expect(s.markers).toEqual([])
    expect(s.markerRange).toBeNull()
    expect(s.measurement).toBeNull()
    expect(s.status).toMatchObject({ state: 'idle', samples: 0 })
  })

  it('changes nothing when cancelled', async () => {
    vi.mocked(bridge.confirmClear).mockResolvedValueOnce(false)
    await clearCapture()
    expect(engine.clear).not.toHaveBeenCalled()
    expect(useStore.getState().status).toEqual(captured)
    expect(useStore.getState().markers.map((m) => [m.badge, m.sample])).toEqual([
      ['A', 100],
      ['B', 200]
    ])
  })

  it('does not ask while capturing or with nothing captured', async () => {
    useStore.setState({ status: status({ state: 'running', samples: 1234 }) })
    await clearCapture()
    useStore.setState({ status: status() })
    await clearCapture()
    expect(bridge.confirmClear).not.toHaveBeenCalled()
    expect(engine.clear).not.toHaveBeenCalled()
  })
})

describe('startCapture missing firmware', () => {
  const bare = device(boardOnPortA.id, { missingFirmware: 'fx2lafw-saleae-logic.fw' })

  beforeEach(async () => {
    vi.mocked(bridge.chooseFirmware).mockReset()
    vi.mocked(engine.start).mockReset()
    vi.mocked(engine.status).mockResolvedValue(status())
    vi.mocked(engine.listDevices).mockResolvedValueOnce([bare, demo])
    await refreshDevices()
  })

  it('asks for the firmware folder, re-lists devices, then starts', async () => {
    vi.mocked(bridge.chooseFirmware).mockResolvedValueOnce(true)
    vi.mocked(engine.listDevices).mockResolvedValueOnce([boardOnPortA, demo])

    await startCapture()

    expect(bridge.chooseFirmware).toHaveBeenCalledWith('fx2lafw-saleae-logic.fw')
    expect(useStore.getState().devices[0].missingFirmware).toBeNull()
    expect(engine.start).toHaveBeenCalledOnce()
    expect(vi.mocked(engine.start).mock.calls[0][0].deviceId).toBe(boardOnPortA.id)
  })

  it('does not start when the dialog is cancelled', async () => {
    vi.mocked(bridge.chooseFirmware).mockResolvedValueOnce(false)

    await startCapture()

    expect(engine.start).not.toHaveBeenCalled()
    expect(useStore.getState().toast).toBeNull()
  })

  it('starts without asking when no firmware is missing', async () => {
    selectDevice(demo.id)

    await startCapture()

    expect(bridge.chooseFirmware).not.toHaveBeenCalled()
    expect(engine.start).toHaveBeenCalledOnce()
  })
})

describe('pre-trigger settings', () => {
  beforeEach(async () => {
    vi.mocked(engine.start).mockReset()
    vi.mocked(engine.status).mockResolvedValue(status())
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo])
    await refreshDevices()
  })

  it('sends both the percentage and the "Until stopped" time on every start', async () => {
    useStore.setState({ duration: 0, pretrigger: 0.3, pretriggerTime: 0.5 })
    await startCapture()
    expect(vi.mocked(engine.start).mock.calls[0][0]).toMatchObject({ sampleLimit: 0, pretrigger: 0.3, pretriggerTime: 0.5 })

    useStore.setState({ duration: 1 })
    await startCapture()
    expect(vi.mocked(engine.start).mock.calls[1][0]).toMatchObject({ sampleLimit: 20_000_000, pretrigger: 0.3, pretriggerTime: 0.5 })
  })

  it('says how much was kept once per capture when the memory cap cut the pre-trigger time', async () => {
    vi.mocked(engine.status).mockResolvedValueOnce(status({ state: 'running', captureId: 41, pretriggerKept: 0.042 }))
    await pollStatus()
    expect(useStore.getState().toast).toBe('Kept 42 ms before the trigger (memory limit)')

    useStore.setState({ toast: null })
    vi.mocked(engine.status).mockResolvedValueOnce(status({ state: 'running', captureId: 41, pretriggerKept: 0.042 }))
    await pollStatus()
    expect(useStore.getState().toast).toBeNull()

    vi.mocked(engine.status).mockResolvedValueOnce(status({ state: 'running', captureId: 42 }))
    await pollStatus()
    expect(useStore.getState().toast).toBeNull()
  })
})

describe('v0.4.0 signal intelligence, bookmarks, glitch filter and exports', () => {
  it('auto-detects protocols and applies all with suggested names on default channels', async () => {
    useStore.setState({ status: status({ state: 'done', samples: 1000 }) })
    vi.mocked(engine.autoDetect).mockResolvedValueOnce({
      channels: [],
      protocols: [
        {
          kind: 'uart',
          label: 'UART · 115200 baud',
          detail: 'D0 · 34 frames',
          confidence: 99,
          channels: [0],
          suggestedNames: [{ channel: 0, name: 'TX' }],
          config: { ...DECODER_DEFAULTS.uart }
        }
      ]
    })
    await runAutoDetect()
    expect(useStore.getState().autoDetect?.protocols).toHaveLength(1)
    await applyAllDetected(true)
    expect(useStore.getState().channels[0].name).toBe('TX')
    expect(useStore.getState().decoders).toHaveLength(1)
  })

  it('reorders channels and manages unified markers', () => {
    reorderChannels(3, 0)
    expect(useStore.getState().channels.slice(0, 4).map((c) => c.index)).toEqual([3, 0, 1, 2])
    const m1 = addBookmark(500, 'Start')
    const m2 = addBookmark(100, 'Early')
    expect(useStore.getState().markers.map((b) => [b.label, b.sample])).toEqual([
      ['Start', 500],
      ['Early', 100]
    ])
    removeBookmark(m1.id)
    expect(useStore.getState().markers.map((m) => m.id)).toEqual([m2.id])
  })

  it('applies non-destructive glitch filter and pulse-width trigger', async () => {
    useStore.setState({ status: status({ state: 'done', samples: 5000 }) })
    vi.mocked(engine.status).mockResolvedValueOnce(status({ state: 'done', samples: 5000, glitchFilter: 3, captureId: 9 }))
    await setGlitchFilter(3)
    expect(engine.setGlitchFilter).toHaveBeenCalledWith(3)
    expect(useStore.getState().status.glitchFilter).toBe(3)

    vi.mocked(engine.start).mockReset()
    vi.mocked(engine.status).mockResolvedValueOnce(status())
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo])
    await refreshDevices()
    setPulseTrigger({ channel: 0, high: true, mode: 'less', durationS: 1e-6 })
    await startCapture()
    expect(vi.mocked(engine.start).mock.calls[0][0].pulseTrigger).toEqual({
      channel: 0,
      high: true,
      mode: 'less',
      durationS: 1e-6
    })
  })

  it('copies diagnostic report and exports decoded CSV', async () => {
    useStore.setState({ status: status({ state: 'done', samples: 5000 }) })
    vi.mocked(engine.hardwareTrace).mockResolvedValueOnce([])
    vi.mocked(engine.diagnosticReport).mockResolvedValueOnce('# Edgewise Report')
    await copyDiagnosticReport()
    const copied = vi.mocked(bridge.copyText).mock.calls.at(-1)?.[0] ?? ''
    expect(copied).toContain('# Edgewise Diagnostic Report')
    expect(copied).toContain('# Edgewise Report')

    await addDecoder('uart')
    vi.mocked(bridge.saveDialog).mockResolvedValueOnce('/tmp/decoded.csv')
    vi.mocked(engine.exportAnnotations).mockResolvedValueOnce(42)
    await exportDecoded('csv', null)
    expect(engine.exportAnnotations).toHaveBeenCalledWith(null, 'csv', '/tmp/decoded.csv')
  })
})

describe('marquee zoom, keyboard paging and jump to trigger', () => {
  it('zoomToSpan frames exact span, supports reversed selection, and turns off follow', () => {
    useStore.setState({
      status: status({ state: 'done', samples: 2_000_000, samplerate: 20_000_000 }),
      plotWidth: 1000,
      view: { start: 0, spp: 2000 },
      follow: true
    })
    zoomToSpan(300_000, 700_000)
    const v = useStore.getState().view
    expect(useStore.getState().follow).toBe(false)
    expect(v.start).toBeCloseTo(300_000)
    expect(v.start + 1000 * v.spp).toBeCloseTo(700_000)

    // Reversed drag produces the same exact framing.
    zoomToSpan(500_000, 400_000)
    const v2 = useStore.getState().view
    expect(v2.start).toBeCloseTo(400_000)
    expect(v2.start + 1000 * v2.spp).toBeCloseTo(500_000)

    // Zero-width span does nothing.
    zoomToSpan(450_000, 450_000)
    expect(useStore.getState().view).toEqual(v2)
  })

  it('pageBy steps 85% of viewport width and clamps to capture bounds ±10 ms', () => {
    // 100 ms at 100 kHz -> 10_000 samples, 10 ms margin = 1000 samples.
    useStore.setState({
      status: status({ state: 'done', samples: 10_000, samplerate: 100_000 }),
      plotWidth: 1000,
      view: { start: 2000, spp: 1 },
      follow: true
    })
    pageBy(1)
    expect(useStore.getState().follow).toBe(false)
    expect(useStore.getState().view.start).toBeCloseTo(2850)

    pageBy(-1)
    expect(useStore.getState().view.start).toBeCloseTo(2000)

    for (let i = 0; i < 10; i++) pageBy(-1)
    expect(useStore.getState().view.start).toBe(-1000)

    for (let i = 0; i < 30; i++) pageBy(1)
    const right = useStore.getState().view
    expect(right.start + right.spp * 1000).toBe(11_000)
  })

  it('jumpToTrigger centers on status.trigger when present and ignores captures without trigger', () => {
    useStore.setState({
      status: status({ state: 'done', samples: 100_000, samplerate: 1_000_000, trigger: null }),
      plotWidth: 1000,
      view: { start: 50_000, spp: 10 },
      follow: true
    })
    expect(jumpToTrigger()).toBe(false)
    expect(useStore.getState().view.start).toBe(50_000)
    expect(useStore.getState().follow).toBe(true)

    useStore.setState({
      status: status({ state: 'done', samples: 100_000, samplerate: 1_000_000, trigger: 25_000 }),
      view: { start: 70_000, spp: 10 },
      follow: true
    })
    expect(jumpToTrigger()).toBe(true)
    expect(useStore.getState().follow).toBe(false)
    const v = useStore.getState().view
    expect(v.start + 500 * v.spp).toBeCloseTo(25_000)
  })
})

describe('decoder row placement and custom track order', () => {
  it('reorders decoder rows freely, persists across save/restore with new decoder IDs, and prunes on removal', async () => {
    vi.mocked(engine.decoderRows).mockResolvedValue(['Data', 'Errors'])
    vi.mocked(engine.listDevices).mockResolvedValue([demo])
    await refreshDevices()

    await addDecoder('uart')
    const i2cId = (await addDecoder('i2c'))!

    // Drag I²C Data above D0.
    reorderTrack(`dec:${i2cId}:0`, 'ch:0')
    expect(useStore.getState().trackOrder[0]).toBe(`dec:${i2cId}:0`)
    expect(useStore.getState().trackOrder[1]).toBe('ch:0')

    // Save and restore with different engine IDs (101, 102).
    const saved = toSaved(useStore.getState())
    expect(saved.trackOrder?.[0]).toBe('d:1:0')

    useStore.setState(useStore.getInitialState(), true)
    let nextId = 101
    vi.mocked(engine.addDecoder).mockImplementation(async () => nextId++)
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demo])
    restoreSettings(saved)
    await refreshDevices()

    expect(useStore.getState().decoders.map((d) => d.id)).toEqual([101, 102])
    expect(useStore.getState().trackOrder[0]).toBe('dec:102:0')
    expect(useStore.getState().trackOrder[1]).toBe('ch:0')

    // Removing decoder 102 prunes its trackOrder entries.
    removeDecoder(102)
    expect(useStore.getState().trackOrder.some((k) => k.startsWith('dec:102:'))).toBe(false)

    // Toggling placement / reverse channels clears custom trackOrder and persists setting.
    setDecoderPlacement('above')
    expect(useStore.getState().decoderPlacement).toBe('above')
    expect(useStore.getState().trackOrder).toEqual([])

    setReverseChannels(true)
    expect(useStore.getState().reverseChannels).toBe(true)

    resetTrackOrder()
    expect(useStore.getState().trackOrder).toEqual([])
  })
})

describe('Windows WinUSB driver provisioning', () => {
  const needsDriverBoard = device('fx2:0925:3881:1', {
    name: 'Saleae Logic (FX2 clone)',
    note: 'Needs Windows WinUSB driver',
    needsWinusbDriver: true
  })
  const readyBoard = device('fx2:0925:3881:1', {
    name: 'Saleae Logic (FX2 clone)',
    note: null,
    needsWinusbDriver: false
  })

  it('installs WinUSB, rescans automatically, and starts capture without restart', async () => {
    vi.mocked(engine.listDevices)
      .mockResolvedValueOnce([needsDriverBoard, demo])
      .mockResolvedValueOnce([readyBoard, demo])
    vi.mocked(bridge.installUsbDriver).mockResolvedValueOnce({
      status: 'installed',
      message: 'Installed WinUSB driver for Saleae Logic (FX2 clone).'
    })
    vi.mocked(engine.start).mockResolvedValueOnce(undefined)
    vi.mocked(engine.status).mockResolvedValueOnce(status({ state: 'running', samples: 100 }))

    await refreshDevices()
    selectDevice(needsDriverBoard.id)
    await startCapture()

    expect(bridge.installUsbDriver).toHaveBeenCalledWith(needsDriverBoard.id, needsDriverBoard.name, true)
    expect(engine.listDevices).toHaveBeenCalledTimes(2)
    expect(engine.start).toHaveBeenCalledWith(expect.objectContaining({ deviceId: readyBoard.id }))
    expect(useStore.getState().devices[0].needsWinusbDriver).toBe(false)
    expect(useStore.getState().installingDriver).toBe(false)
  })

  it('leaves capture stopped without error when UAC prompt is cancelled', async () => {
    vi.mocked(engine.listDevices).mockResolvedValueOnce([needsDriverBoard, demo])
    vi.mocked(bridge.installUsbDriver).mockResolvedValueOnce({
      status: 'cancelled',
      message: 'USB driver installation was cancelled.'
    })

    await refreshDevices()
    selectDevice(needsDriverBoard.id)
    await startCapture()

    expect(engine.start).not.toHaveBeenCalled()
    expect(useStore.getState().toast).toBeNull()
  })

  it('treats already-bound WinUSB as a safe no-op and rescans cleanly', async () => {
    vi.mocked(engine.listDevices)
      .mockResolvedValueOnce([needsDriverBoard, demo])
      .mockResolvedValueOnce([readyBoard, demo])
    vi.mocked(bridge.installUsbDriver).mockResolvedValueOnce({
      status: 'already_installed',
      message: 'Already bound to WinUSB.'
    })

    await refreshDevices()
    selectDevice(needsDriverBoard.id)
    const ok = await installUsbDriver(needsDriverBoard, { rescanDelayMs: 0 })

    expect(ok).toBe(true)
    expect(useStore.getState().toast).toContain('already using the WinUSB driver')
    expect(useStore.getState().driverPromptDeviceId).toBeNull()
  })
})

describe('unified multi-markers and scope pair selection', () => {
  it('supports placing 4+ markers, A/B quick shortcuts, moving, renaming, deleting, and scoping contracts', () => {
    useStore.setState({ status: status({ state: 'done', samples: 10_000, samplerate: 1_000_000 }) })
    const a = setNamedMarker('A', 1000)
    const b = setNamedMarker('B', 2000)
    const c = addMarker(4000, { silent: true })
    const d = addMarker(7000, { silent: true })

    expect(useStore.getState().markers.map((m) => m.badge)).toEqual(['A', 'B', 'C', 'D'])

    // Moving A via quick shortcut updates existing A instead of duplicating.
    setNamedMarker('A', 1200)
    expect(useStore.getState().markers).toHaveLength(4)
    expect(useStore.getState().markers.find((m) => m.id === a.id)?.sample).toBe(1200)

    // Move and rename individual markers.
    moveMarker(c.id, 4500)
    renameMarker(c.id, 'CS Low')
    expect(useStore.getState().markers.find((m) => m.id === c.id)).toMatchObject({ sample: 4500, label: 'CS Low' })

    // Scope contracts to custom pair B -> D.
    setContractScope('markers')
    expect(contractBoundsSamples()).toEqual([1200, 2000])
    setMarkerRange(b.id, d.id)
    expect(contractBoundsSamples()).toEqual([2000, 7000])

    // Deleting a marker in the active range resets range cleanly to default A -> B.
    removeMarker(d.id)
    expect(useStore.getState().markerRange).toBeNull()
    expect(contractBoundsSamples()).toEqual([1200, 2000])

    clearMarkers()
    expect(useStore.getState().markers).toEqual([])
    expect(contractBoundsSamples()).toEqual([null, null])
  })
})

describe('sigrok host startup ordering', () => {
  it('awaits saved custom-dir initialization before restoring saved sigrok decoders', async () => {
    const storage = new Map<string, string>([['edgewise.sigrokDecodersDir', '/custom/sigrok']])
    const prevStorage = (globalThis as any).localStorage
    ;(globalThis as any).localStorage = {
      getItem: (k: string) => storage.get(k) ?? null,
      setItem: (k: string, v: string) => storage.set(k, v),
      removeItem: (k: string) => storage.delete(k)
    }

    try {
      const customMeta = {
        id: 'custom_bus',
        name: 'Custom Bus',
        longname: 'Custom Bus Decoder',
        desc: 'Test custom sigrok decoder',
        license: 'mit',
        inputs: ['logic'],
        outputs: ['custom_bus'],
        tags: [],
        channels: [{ id: 'clk', name: 'CLK', desc: 'Clock', optional: false }],
        optionalChannels: [],
        options: [],
        rows: ['Frames']
      }
      let resolveCustomDir!: (st: any) => void
      vi.mocked(bridge.sigrokSetDecodersDir!).mockImplementation(
        () =>
          new Promise((resolve) => {
            resolveCustomDir = resolve
          })
      )
      vi.mocked(bridge.sigrokListDecoders!).mockResolvedValue({
        available: true,
        protocolVersion: 1,
        pythonPath: 'python3',
        pythonVersion: '3.12.0',
        dirs: [],
        customDir: null,
        decoders: [],
        error: null
      })
      vi.mocked(bridge.sigrokAddDecoder!).mockResolvedValue(99)
      vi.mocked(engine.listDevices).mockResolvedValueOnce([demo])

      // Simulate App.tsx startup: initSigrokHost() and refreshDevices() -> restoreSettings() run concurrently.
      const saved = toSaved({
        deviceId: demo.id,
        samplerate: demo.defaultSamplerate,
        duration: 0.01,
        pretrigger: 0,
        pretriggerTime: 0,
        channels: makeChannels(demo.channels),
        decoders: [
          {
            id: 1,
            name: 'Custom Bus',
            color: '#6ea8fe',
            config: { kind: 'sigrok', decoderId: 'custom_bus', channels: { clk: 0 }, options: {} },
            rows: ['Frames'],
            visible: true,
            sigrokMeta: customMeta
          }
        ],
        trackOrder: [],
        decoderPlacement: 'below',
        reverseChannels: false
      })

      restoreSettings(saved)
      const initP = initSigrokHost()
      const restoreP = refreshDevices()

      // Resolve custom dir slightly later; restoreSettings must wait for it instead of calling sigrokListDecoders prematurely.
      await new Promise((r) => setTimeout(r, 20))
      expect(bridge.sigrokListDecoders).not.toHaveBeenCalled()
      resolveCustomDir({
        available: true,
        protocolVersion: 1,
        pythonPath: 'python3',
        pythonVersion: '3.12.0',
        dirs: ['/custom/sigrok'],
        customDir: '/custom/sigrok',
        decoders: [customMeta],
        error: null
      })

      await Promise.all([initP, restoreP])
      expect(bridge.sigrokSetDecodersDir).toHaveBeenCalledTimes(1)
      expect(bridge.sigrokSetDecodersDir).toHaveBeenCalledWith('/custom/sigrok')
      expect(bridge.sigrokAddDecoder).toHaveBeenCalledTimes(1)
      expect(useStore.getState().decoders).toHaveLength(1)
      expect(useStore.getState().decoders[0].id).toBe(99)
    } finally {
      ;(globalThis as any).localStorage = prevStorage
    }
  })
})

describe('SLogic16U3 voltage threshold', () => {
  const slogic16: DeviceInfo = {
    id: 'slogic:359f:3031:7',
    name: 'Sipeed SLogic16U3',
    driver: 'slogic',
    channels: 16,
    samplerates: [5_000_000, 100_000_000, 200_000_000, 400_000_000, 800_000_000],
    defaultSamplerate: 100_000_000,
    note: null,
    missingFirmware: null,
    voltageThreshold: { min: 0.0, max: 6.0, step: 0.1, default: 1.5 }
  }

  beforeEach(() => {
    vi.mocked(engine.start).mockReset()
    vi.mocked(engine.status).mockResolvedValue(status())
  })

  it('forwards configured voltageThreshold to engine.start only for devices that support it', async () => {
    vi.mocked(engine.listDevices).mockResolvedValueOnce([slogic16, demo])
    await refreshDevices()
    selectDevice(slogic16.id)
    useStore.setState({ voltageThreshold: 0.9 })
    await startCapture()
    expect(vi.mocked(engine.start).mock.calls[0][0]).toMatchObject({
      deviceId: slogic16.id,
      voltageThreshold: 0.9
    })

    selectDevice(demo.id)
    await startCapture()
    expect(vi.mocked(engine.start).mock.calls[1][0].voltageThreshold).toBeUndefined()
  })
})

describe('packet segment navigation and per-decoder rules', () => {
  it('steps and jumps between segments, clamps bounds, and glides the waveform', async () => {
    useStore.setState({
      status: status({ state: 'done', samples: 200_000, samplerate: 20_000_000 }),
      plotWidth: 1000,
      decoders: [
        {
          id: 7,
          name: 'UART',
          color: '#7c6cff',
          rows: ['Data', 'Errors'],
          visible: true,
          config: { ...DECODER_DEFAULTS.uart }
        }
      ]
    })

    setSegmentRule(7, { mode: 'idleGap', gapUs: 500 })
    expect(useStore.getState().segmentRules).toEqual([{ decoderId: 7, rule: { mode: 'idleGap', gapUs: 500 } }])

    vi.mocked(engine.segmentPage).mockResolvedValue({ total: 5, totalAll: 5, items: [] })
    vi.mocked(engine.segmentDetail).mockImplementation(async (_id, _rule, idx) => ({
      segment: {
        index: idx,
        decoderId: 7,
        protocol: 'UART',
        start: idx * 20_000,
        end: idx * 20_000 + 2_000,
        durationS: 0.0001,
        gapBeforeS: idx > 1 ? 0.0009 : null,
        byteCount: 4,
        itemCount: 4,
        hasError: false,
        summary: `seg-${idx}`,
        bytes: [0x41, 0x42, 0x43, 0x44],
        bytesTruncated: false,
        hexPreview: '41 42 43 44',
        asciiPreview: 'ABCD'
      },
      fields: [],
      fieldsTruncated: false
    }))

    // Stepping from table mode switches into packets mode at segment 1.
    expect(await stepSegment(1)).toBe(true)
    expect(useStore.getState().table).toMatchObject({
      decoder: 7,
      mode: 'packets',
      segmentIndex: 1,
      segmentTotal: 5
    })
    const view1 = useStore.getState().view

    // Next segment advances to 2 and moves the viewport.
    expect(await stepSegment(1)).toBe(true)
    expect(useStore.getState().table.segmentIndex).toBe(2)
    expect(useStore.getState().view.start).toBeGreaterThan(view1.start)

    // Direct jump clamps out-of-range numbers to [1, totalAll].
    expect(await jumpToSegment(99)).toBe(true)
    expect(useStore.getState().table.segmentIndex).toBe(5)

    // Previous segment steps back to 4.
    expect(await stepSegment(-1)).toBe(true)
    expect(useStore.getState().table.segmentIndex).toBe(4)

    // Changing rule resets active segment back to 1.
    setSegmentRule(7, { mode: 'delimiter', bytes: [0x0a], position: 'end' })
    expect(useStore.getState().table.segmentIndex).toBe(1)
  })
})

describe('FX2 overrun lower-rate retry (#72)', () => {
  const fx2Board: DeviceInfo = {
    id: 'fx2:0925:3881:1',
    name: 'Saleae Logic',
    driver: 'fx2lafw',
    channels: 8,
    samplerates: [20_000, 250_000, 1_000_000, 8_000_000, 12_000_000, 16_000_000, 24_000_000],
    defaultSamplerate: 24_000_000,
    note: null,
    missingFirmware: null,
    needsWinusbDriver: false
  }

  const stallMsg =
    'Device stopped sending after 512 samples (USB stalled). Captured data was kept. Try another cable or USB port, or a lower sample rate.'

  it('picks the next lower supported sample rate and returns null at the lowest rate', () => {
    expect(nextLowerSamplerate(fx2Board.samplerates, 24_000_000)).toBe(16_000_000)
    expect(nextLowerSamplerate(fx2Board.samplerates, 16_000_000)).toBe(12_000_000)
    expect(nextLowerSamplerate(fx2Board.samplerates, 20_000)).toBeNull()
  })

  it('offers Retry at the next lower rate when an FX2 capture stops sending, keeps data visible, and retries with the same settings', async () => {
    vi.mocked(engine.listDevices).mockResolvedValueOnce([fx2Board, demo])
    await refreshDevices()
    selectDevice(fx2Board.id)

    // Configure duration, trigger, pulse trigger, pre-trigger, and a decoder.
    useStore.setState({
      samplerate: 24_000_000,
      duration: 0.5,
      pretrigger: 0.2,
      pretriggerTime: 0.25,
      pulseTrigger: { channel: 1, high: true, mode: 'less', durationS: 1e-6 },
      decoders: [
        {
          id: 5,
          name: 'UART',
          color: '#6ea8fe',
          config: { kind: 'uart', rx: 0, baud: 115200, bits: 8, parity: 'none', stop: 1, bitOrder: 'lsb', invert: false },
          rows: ['Data'],
          visible: true
        }
      ]
    })
    setTrigger(0, 'rising')

    // Simulate running capture, then FX2 stopping mid-capture with partial samples kept.
    vi.mocked(engine.status).mockResolvedValueOnce(
      status({ state: 'running', captureId: 90, samples: 512, samplerate: 24_000_000 })
    )
    await pollStatus()
    expect(useStore.getState().overrunRetry).toBeNull()

    vi.mocked(engine.status).mockResolvedValueOnce(
      status({ state: 'error', captureId: 90, samples: 512, samplerate: 24_000_000, message: stallMsg })
    )
    await pollStatus()

    // Notification offers Retry at 16 MHz, and captured data from the failed attempt stays visible.
    expect(useStore.getState().overrunRetry).toEqual({
      deviceId: fx2Board.id,
      message: stallMsg,
      nextSamplerate: 16_000_000
    })
    expect(useStore.getState().status.samples).toBe(512)

    // Choosing Retry starts the same capture (duration, trigger, pulseTrigger, pretrigger, decoders) at 16 MHz.
    vi.mocked(engine.start).mockResolvedValueOnce(undefined)
    vi.mocked(engine.status).mockResolvedValueOnce(
      status({ state: 'running', captureId: 91, samples: 0, samplerate: 16_000_000 })
    )
    await retryAtLowerRate()

    expect(useStore.getState().overrunRetry).toBeNull()
    expect(useStore.getState().samplerate).toBe(16_000_000)
    expect(useStore.getState().decoders).toHaveLength(1)
    expect(engine.start).toHaveBeenCalledWith({
      deviceId: fx2Board.id,
      samplerate: 16_000_000,
      sampleLimit: Math.round(0.5 * 16_000_000),
      trigger: [{ channel: 0, condition: 'rising' }],
      pulseTrigger: { channel: 1, high: true, mode: 'less', durationS: 1e-6 },
      pretrigger: 0.2,
      pretriggerTime: 0.25
    })
  })

  it('offers no retry at the lowest supported FX2 sample rate', async () => {
    vi.mocked(engine.listDevices).mockResolvedValueOnce([fx2Board, demo])
    await refreshDevices()
    selectDevice(fx2Board.id)
    useStore.setState({ samplerate: 20_000 })

    vi.mocked(engine.status).mockResolvedValueOnce(
      status({ state: 'running', captureId: 92, samples: 64, samplerate: 20_000 })
    )
    await pollStatus()

    vi.mocked(engine.status).mockResolvedValueOnce(
      status({ state: 'error', captureId: 92, samples: 64, samplerate: 20_000, message: stallMsg })
    )
    await pollStatus()

    expect(useStore.getState().overrunRetry).toBeNull()
    expect(useStore.getState().toast).toBe(stallMsg)
    expect(useStore.getState().status.samples).toBe(64)
  })

  it('does not offer retry for non-FX2 devices or non-overrun errors, and dismiss clears the banner', async () => {
    vi.mocked(engine.listDevices).mockResolvedValueOnce([fx2Board, demo])
    await refreshDevices()
    selectDevice(demo.id)

    vi.mocked(engine.status).mockResolvedValueOnce(
      status({ state: 'running', captureId: 93, samples: 100, samplerate: 20_000_000 })
    )
    await pollStatus()
    vi.mocked(engine.status).mockResolvedValueOnce(
      status({ state: 'error', captureId: 93, samples: 100, samplerate: 20_000_000, message: stallMsg })
    )
    await pollStatus()
    expect(useStore.getState().overrunRetry).toBeNull()

    selectDevice(fx2Board.id)
    vi.mocked(engine.status).mockResolvedValueOnce(
      status({ state: 'running', captureId: 94, samples: 100, samplerate: 24_000_000 })
    )
    await pollStatus()
    vi.mocked(engine.status).mockResolvedValueOnce(
      status({ state: 'error', captureId: 94, samples: 100, samplerate: 24_000_000, message: 'USB device was unplugged' })
    )
    await pollStatus()
    expect(useStore.getState().overrunRetry).toBeNull()

    // Dismiss clears the banner while keeping captured data visible.
    useStore.setState({
      overrunRetry: { deviceId: fx2Board.id, message: stallMsg, nextSamplerate: 16_000_000 }
    })
    dismissOverrunRetry()
    expect(useStore.getState().overrunRetry).toBeNull()
    expect(useStore.getState().status.samples).toBe(100)
  })
})

describe('Linux udev USB permission banner (#185)', () => {
  const fx2Board: DeviceInfo = {
    id: 'fx2:0925:3881:2',
    name: 'Saleae Logic (FX2 clone)',
    driver: 'fx2lafw',
    channels: 8,
    samplerates: [1_000_000, 12_000_000, 24_000_000],
    defaultSamplerate: 24_000_000,
    note: null,
    missingFirmware: null
  }

  beforeEach(() => {
    vi.mocked(bridge.installLinuxUdevRules).mockReset()
    vi.mocked(engine.start).mockReset()
    vi.mocked(engine.status).mockResolvedValue(status())
    useStore.setState({
      installingUdev: false,
      linuxUdevPromptDeviceId: null,
      linuxUdevFallbackCmd: null
    })
  })

  it('detects permission errors and prompts on pollStatus error for native Linux boards', async () => {
    expect(isLinuxUsbPermissionError('Opening device: Permission denied (os error 13)')).toBe(true)
    expect(isLinuxUsbPermissionError('Device disconnected')).toBe(false)

    vi.mocked(engine.listDevices).mockResolvedValueOnce([fx2Board, demo])
    await refreshDevices()
    selectDevice(fx2Board.id)

    vi.mocked(engine.status).mockResolvedValueOnce(
      status({ state: 'running', captureId: 201, samples: 0, samplerate: 24_000_000 })
    )
    await pollStatus()
    vi.mocked(engine.status).mockResolvedValueOnce(
      status({
        state: 'error',
        captureId: 201,
        samples: 0,
        samplerate: 24_000_000,
        message: 'Opening device: Permission denied (os error 13)'
      })
    )
    await pollStatus()

    expect(useStore.getState().linuxUdevPromptDeviceId).toBe(fx2Board.id)
    expect(useStore.getState().linuxUdevFallbackCmd).toBeNull()

    // Dismissing clears both fields cleanly.
    dismissLinuxUdevPrompt()
    expect(useStore.getState().linuxUdevPromptDeviceId).toBeNull()
    expect(useStore.getState().linuxUdevFallbackCmd).toBeNull()
  })

  it('handles installed, cancelled, and no_pkexec outcomes in installLinuxUsbAccess', async () => {
    vi.mocked(engine.listDevices).mockResolvedValue([fx2Board, demo])
    await refreshDevices()
    selectDevice(fx2Board.id)
    useStore.setState({ linuxUdevPromptDeviceId: fx2Board.id })

    // Cancelled keeps the prompt visible.
    vi.mocked(bridge.installLinuxUdevRules).mockResolvedValueOnce({
      status: 'cancelled',
      message: 'USB permission setup was cancelled.'
    })
    expect(await installLinuxUsbAccess(fx2Board)).toBe(false)
    expect(useStore.getState().linuxUdevPromptDeviceId).toBe(fx2Board.id)

    // no_pkexec switches the banner to fallback command mode.
    vi.mocked(bridge.installLinuxUdevRules).mockResolvedValueOnce({
      status: 'no_pkexec',
      message: 'Polkit (pkexec) is not available.',
      fallbackCommand: 'curl ... | sudo tee /etc/udev/rules.d/60-edgewise.rules'
    })
    expect(await installLinuxUsbAccess(fx2Board)).toBe(false)
    expect(useStore.getState().linuxUdevFallbackCmd).toContain('60-edgewise.rules')

    // Installed rescans and clears both prompt and fallback command.
    vi.mocked(bridge.installLinuxUdevRules).mockResolvedValueOnce({
      status: 'installed',
      message: 'Linux USB permissions installed.'
    })
    expect(await installLinuxUsbAccess(fx2Board, { maxRescanAttempts: 1, rescanDelayMs: 0 })).toBe(true)
    expect(useStore.getState().linuxUdevPromptDeviceId).toBeNull()
    expect(useStore.getState().linuxUdevFallbackCmd).toBeNull()
    expect(useStore.getState().toast).toBe(`USB access granted for ${fx2Board.name}`)
  })
})

describe('desktop drag-and-drop capture open (#199)', () => {
  beforeEach(() => {
    vi.mocked(bridge.registerDroppedFile!).mockReset()
    vi.mocked(engine.loadSession).mockReset()
    vi.mocked(engine.inspectSim).mockReset()
    vi.mocked(engine.loadSim).mockReset()
    vi.mocked(engine.status).mockResolvedValue(status({ state: 'done', samples: 128, channels: 2, samplerate: 1_000_000 }))
  })

  it('recognizes supported capture and simulation extensions case-insensitively', () => {
    expect(isSupportedCaptureName('trace.sr')).toBe(true)
    expect(isSupportedCaptureName('capture.SR')).toBe(true)
    expect(isSupportedCaptureName('export.csv')).toBe(true)
    expect(isSupportedCaptureName('sim.fst')).toBe(true)
    expect(isSupportedCaptureName('sim.VCD')).toBe(true)
    expect(isSupportedCaptureName('sim.ghw')).toBe(true)
    expect(isSupportedCaptureName('notes.txt')).toBe(false)
    expect(isSupportedCaptureName('image.png')).toBe(false)
    expect(isSupportedCaptureName('')).toBe(false)
    expect(isSupportedCaptureName('folder')).toBe(false)
  })

  it('loads dropped .sr and .csv files through registerDroppedFile and loadSession', async () => {
    vi.mocked(bridge.registerDroppedFile!).mockResolvedValueOnce('/tmp/trace.sr')
    vi.mocked(engine.loadSession).mockResolvedValueOnce({ names: ['TX', 'RX'], session: null, sim: null })

    await openDroppedFile({ name: 'trace.sr' } as File)
    expect(bridge.registerDroppedFile).toHaveBeenCalledTimes(1)
    expect(engine.loadSession).toHaveBeenCalledWith('/tmp/trace.sr')
    expect(useStore.getState().channels.map((c) => c.name)).toEqual(['TX', 'RX'])
    expect(useStore.getState().toast).toBe('Opened trace.sr')

    vi.mocked(bridge.registerDroppedFile!).mockResolvedValueOnce('/tmp/logic.csv')
    vi.mocked(engine.loadSession).mockResolvedValueOnce({ names: ['uart_tx', 'spi_cs'], session: null, sim: null })

    await openDroppedFile({ name: 'logic.csv' } as File)
    expect(engine.loadSession).toHaveBeenCalledWith('/tmp/logic.csv')
    expect(useStore.getState().channels.map((c) => c.name)).toEqual(['uart_tx', 'spi_cs'])
    expect(useStore.getState().toast).toBe('Opened logic.csv')
  })

  it('routes dropped simulation files through inspectSim -> loadSim or opens the Signal Picker', async () => {
    vi.mocked(bridge.registerDroppedFile!).mockResolvedValueOnce('/tmp/small.vcd')
    vi.mocked(engine.inspectSim).mockResolvedValueOnce({
      path: '/tmp/small.vcd',
      format: 'vcd',
      needsPicker: false,
      defaultSelection: [0, 1]
    } as any)
    vi.mocked(engine.loadSim).mockResolvedValueOnce({
      names: ['spi_clk', 'spi_mosi'],
      session: null,
      sim: { format: 'vcd', timescale: '1ns', channels: [], buses: [] }
    } as any)

    await openDroppedFile({ name: 'small.vcd' } as File)
    expect(engine.inspectSim).toHaveBeenCalledWith('/tmp/small.vcd')
    expect(engine.loadSim).toHaveBeenCalledWith('/tmp/small.vcd', null)
    expect(useStore.getState().channels.map((c) => c.name)).toEqual(['spi_clk', 'spi_mosi'])

    const bigInspect = {
      path: '/tmp/large.fst',
      format: 'fst',
      needsPicker: true,
      defaultSelection: [0, 1, 2]
    } as any
    vi.mocked(bridge.registerDroppedFile!).mockResolvedValueOnce('/tmp/large.fst')
    vi.mocked(engine.inspectSim).mockResolvedValueOnce(bigInspect)

    await openDroppedFile({ name: 'large.fst' } as File)
    expect(useStore.getState().simPicker).toEqual({
      mode: 'capture',
      inspect: bigInspect,
      initialSelection: [0, 1, 2]
    })
  })

  it('rejects unsupported files, selects the first supported file on multi-drop, and surfaces resolver errors', async () => {
    await openDroppedFile({ name: 'notes.txt' } as File)
    expect(bridge.registerDroppedFile).not.toHaveBeenCalled()
    expect(engine.loadSession).not.toHaveBeenCalled()
    expect(useStore.getState().toast).toContain('Unsupported file "notes.txt"')

    vi.mocked(bridge.registerDroppedFile!).mockResolvedValueOnce('/tmp/trace.csv')
    vi.mocked(engine.loadSession).mockResolvedValueOnce({ names: ['SCL', 'SDA'], session: null, sim: null })
    await openDroppedFiles([{ name: 'notes.txt' } as File, { name: 'trace.csv' } as File])
    expect(engine.loadSession).toHaveBeenCalledWith('/tmp/trace.csv')

    vi.mocked(bridge.registerDroppedFile!).mockRejectedValueOnce(new Error('Could not resolve local path for "broken.sr".'))
    await openDroppedFile({ name: 'broken.sr' } as File)
    expect(useStore.getState().toast).toContain('Could not resolve local path')
  })
})
