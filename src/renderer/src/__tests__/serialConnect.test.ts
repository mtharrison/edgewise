import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { DeviceInfo, PairedSerialDevice, PairedSerialIssue, SerialPortEntry, Status } from '../types'

const mockBridge = vi.hoisted(() => ({
  readOnly: false,
  chooseFirmware: vi.fn(),
  installUsbDriver: vi.fn(),
  installLinuxUdevRules: vi.fn(),
  confirmClear: vi.fn(),
  copyText: vi.fn(),
  saveDialog: vi.fn(),
  platform: 'darwin'
}))

vi.mock('../api', () => ({
  bridge: mockBridge,
  engine: {
    listDevices: vi.fn(),
    rescanDevices: vi.fn(),
    listSerialPorts: vi.fn(),
    connectSerialDevice: vi.fn(),
    disconnectSerialDevice: vi.fn(),
    setPairedSerialDevices: vi.fn(),
    listPairedSerialIssues: vi.fn(),
    start: vi.fn(),
    stop: vi.fn(),
    status: vi.fn(),
    removeDecoder: vi.fn()
  }
}))

import { engine } from '../api'
import {
  bufferedDurationOptions,
  connectSerialDevice,
  disconnectSerialDevice,
  dismissPairedSerialIssue,
  effectiveDurationValue,
  effectiveSampleLimit,
  forgetPairedSerialDevice,
  initPairedSerialDevices,
  listSerialPorts,
  refreshDevices,
  selectDevice,
  startCapture
} from '../actions'
import {
  formatBaudOption,
  resolveSelectedSerialPort,
  SerialConnectDialog,
  sortAndTagSerialPorts,
  type SerialConnectDialogProps
} from '../components/SerialConnectPopover'
import { CONNECT_SERIAL_OPTION_VALUE, PairedSerialIssueBannerView, TopBar } from '../components/TopBar'
import {
  DEFAULT_SERIAL_BAUD,
  fitToDevice,
  loadPairedSerialDevices,
  loadSerialDefaults,
  pairedSerialKey,
  parsePairedSerialDevices,
  parseSerialDefaults,
  savePairedSerialDevices,
  saveSerialDefaults,
  toSaved
} from '../settings'
import { DURATIONS, makeChannels, useStore } from '../store'

const idleStatus: Status = {
  state: 'idle',
  message: '',
  samples: 0,
  samplerate: 20_000_000,
  channels: 8,
  trigger: null,
  captureId: 0,
  decoding: false,
  decodeGen: 0,
  pretriggerKept: null,
  glitchFilter: 0
}

const demoDevice: DeviceInfo = {
  id: 'demo',
  name: 'Demo device',
  driver: 'demo',
  channels: 8,
  samplerates: [1_000_000, 10_000_000, 20_000_000],
  defaultSamplerate: 20_000_000,
  note: null,
  missingFirmware: null
}

const jtagulatorDevice: DeviceInfo = {
  id: 'sump:/dev/cu.usbserial-JT01',
  name: 'JTAGulator',
  driver: 'sump',
  channels: 24,
  samplerates: [1_000, 10_000, 100_000, 500_000, 1_000_000, 1_200_000],
  defaultSamplerate: 1_200_000,
  note: 'OLS / SUMP on /dev/cu.usbserial-JT01 (115200 baud · 1,024 samples)',
  missingFirmware: null,
  needsWinusbDriver: false,
  voltageThreshold: null,
  maxSamples: 1024,
  portName: '/dev/cu.usbserial-JT01',
  baudRate: 115200,
  vid: 0x0403,
  pid: 0x6001,
  serialNumber: 'JT01',
  paired: true
}

const jtagulatorPaired: PairedSerialDevice = {
  vid: 0x0403,
  pid: 0x6001,
  serialNumber: 'JT01',
  baudRate: 115200,
  name: 'JTAGulator'
}

const jtagulatorIssue: PairedSerialIssue = {
  vid: 0x0403,
  pid: 0x6001,
  serialNumber: 'JT01',
  portName: '/dev/cu.usbserial-JT01',
  baudRate: 115200,
  name: 'JTAGulator',
  reason: 'no_sump_response',
  message:
    "JTAGulator detected on /dev/cu.usbserial-JT01 didn't respond to SUMP — switch to Logic Analyzer / SUMP mode or close other serial terminals."
}

const samplePorts: SerialPortEntry[] = [
  {
    portName: '/dev/cu.usbserial-JT01',
    label: '/dev/cu.usbserial-JT01 — FT232R USB UART',
    isUsb: true,
    vid: 0x0403,
    pid: 0x6001,
    manufacturer: 'FTDI',
    product: 'FT232R USB UART',
    serialNumber: 'JT01'
  },
  {
    portName: '/dev/cu.usbmodem14201',
    label: '/dev/cu.usbmodem14201 — OpenBench Logic Sniffer',
    isUsb: true,
    vid: 0x04d8,
    pid: 0xfc92
  }
]

function createMemoryStorage(): Storage {
  const map = new Map<string, string>()
  return {
    get length() {
      return map.size
    },
    clear: () => map.clear(),
    getItem: (key: string) => (map.has(key) ? map.get(key)! : null),
    key: (index: number) => Array.from(map.keys())[index] ?? null,
    removeItem: (key: string) => {
      map.delete(key)
    },
    setItem: (key: string, value: string) => {
      map.set(key, String(value))
    }
  }
}

beforeEach(() => {
  vi.clearAllMocks()
  mockBridge.readOnly = false
  vi.stubGlobal('localStorage', createMemoryStorage())
  vi.mocked(engine.setPairedSerialDevices).mockResolvedValue(undefined)
  vi.mocked(engine.listPairedSerialIssues).mockResolvedValue([])
  useStore.setState({
    ...useStore.getInitialState(),
    devices: [demoDevice],
    deviceId: demoDevice.id,
    deviceConnected: true,
    pairedSerialDevices: [],
    pairedSerialIssues: [],
    dismissedSerialIssueKeys: [],
    samplerate: demoDevice.defaultSamplerate,
    duration: 0.1,
    channels: makeChannels(demoDevice.channels),
    status: idleStatus,
    serialConnectOpen: false,
    toast: null
  })
})

describe('Serial OLS/SUMP port listing, New tagging & defaults', () => {
  it('lists OS serial ports via engine.listSerialPorts', async () => {
    vi.mocked(engine.listSerialPorts).mockResolvedValueOnce(samplePorts)
    const result = await listSerialPorts()
    expect(engine.listSerialPorts).toHaveBeenCalledTimes(1)
    expect(result).toEqual(samplePorts)
  })

  it('tags newly plugged-in ports as New, sorts them first, and prefers brand-new arrivals for selection', () => {
    const initial = new Set(['/dev/cu.usbserial-JT01'])
    const tagged = sortAndTagSerialPorts(samplePorts, initial)
    expect(tagged.map((p) => [p.portName, p.isNew])).toEqual([
      ['/dev/cu.usbmodem14201', true],
      ['/dev/cu.usbserial-JT01', false]
    ])
    expect(
      resolveSelectedSerialPort(tagged, '/dev/cu.usbserial-JT01', '/dev/cu.usbserial-JT01', '/dev/cu.usbmodem14201')
    ).toBe('/dev/cu.usbmodem14201')
    expect(resolveSelectedSerialPort(tagged, '/dev/cu.usbserial-JT01', '/dev/cu.usbmodem14201')).toBe(
      '/dev/cu.usbserial-JT01'
    )
    expect(resolveSelectedSerialPort(tagged, '/dev/cu.missing', '/dev/cu.usbmodem14201')).toBe('/dev/cu.usbmodem14201')
    expect(resolveSelectedSerialPort([], '/dev/cu.usbserial-JT01', '/dev/cu.usbserial-JT01')).toBe('')
  })

  it('defaults serial baud to Auto (0) and parses/persists defaults and paired devices safely', () => {
    expect(DEFAULT_SERIAL_BAUD).toBe(0)
    expect(formatBaudOption(0)).toBe('Auto (115200 → 921600)')
    expect(parseSerialDefaults(null)).toBeNull()
    expect(parseSerialDefaults('{invalid')).toBeNull()
    expect(parseSerialDefaults('{}')).toBeNull()
    expect(parseSerialDefaults(JSON.stringify({ portName: '/dev/cu.usbserial-JT01', baudRate: 0 }))).toEqual({
      portName: '/dev/cu.usbserial-JT01',
      baudRate: 0
    })

    saveSerialDefaults({ portName: '/dev/cu.usbserial-JT01', baudRate: 230400 })
    expect(loadSerialDefaults()).toEqual({ portName: '/dev/cu.usbserial-JT01', baudRate: 230400 })

    expect(parsePairedSerialDevices(null)).toEqual([])
    expect(parsePairedSerialDevices('{bad')).toEqual([])
    expect(
      parsePairedSerialDevices(
        JSON.stringify([
          jtagulatorPaired,
          { ...jtagulatorPaired }, // duplicate dropped
          { vid: 0x0403, pid: 0x6001, serialNumber: '   ', baudRate: 115200 }, // blank serial ignored
          { vid: -1, pid: 1, serialNumber: 'BAD', baudRate: 115200 } // invalid vid ignored
        ])
      )
    ).toEqual([jtagulatorPaired])

    savePairedSerialDevices([jtagulatorPaired])
    expect(loadPairedSerialDevices()).toEqual([jtagulatorPaired])
  })

  it('syncs persisted paired devices to Rust on startup via initPairedSerialDevices', async () => {
    savePairedSerialDevices([jtagulatorPaired])
    const loaded = await initPairedSerialDevices()
    expect(loaded).toEqual([jtagulatorPaired])
    expect(useStore.getState().pairedSerialDevices).toEqual([jtagulatorPaired])
    expect(engine.setPairedSerialDevices).toHaveBeenCalledWith([jtagulatorPaired])
  })

  it('falls back cleanly on startup when a saved SUMP device is not present', () => {
    const saved = toSaved({
      deviceId: jtagulatorDevice.id,
      samplerate: jtagulatorDevice.defaultSamplerate,
      duration: 0.1,
      pretrigger: 0.1,
      pretriggerTime: 0.1,
      channels: makeChannels(24),
      decoders: []
    })
    const fitted = fitToDevice(saved, [demoDevice])
    expect(fitted?.deviceId).toBe('demo')
    expect(fitted?.samplerate).toBe(demoDevice.defaultSamplerate)
    expect(fitted?.channels).toHaveLength(demoDevice.channels)
  })
})

describe('connectSerialDevice, pairing, Forget, Disconnect & paired issues', () => {
  it('connects with Auto baud (0), persists pairing by USB serial number, syncs Rust, selects device, and toasts', async () => {
    vi.mocked(engine.connectSerialDevice).mockResolvedValueOnce(jtagulatorDevice)
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demoDevice, jtagulatorDevice])

    const connected = await connectSerialDevice('/dev/cu.usbserial-JT01', 0)

    expect(connected.id).toBe('sump:/dev/cu.usbserial-JT01')
    expect(engine.connectSerialDevice).toHaveBeenCalledWith('/dev/cu.usbserial-JT01', 0)
    expect(engine.setPairedSerialDevices).toHaveBeenCalledWith([jtagulatorPaired])
    expect(loadPairedSerialDevices()).toEqual([jtagulatorPaired])

    const st = useStore.getState()
    expect(st.deviceId).toBe('sump:/dev/cu.usbserial-JT01')
    expect(st.deviceConnected).toBe(true)
    expect(st.samplerate).toBe(1_200_000)
    expect(st.channels).toHaveLength(24)
    expect(st.pairedSerialDevices).toEqual([jtagulatorPaired])
    expect(st.toast).toBe('Connected to JTAGulator (24 ch · 1,024 samples)')
    expect(loadSerialDefaults()).toEqual({ portName: '/dev/cu.usbserial-JT01', baudRate: 0 })
  })

  it('propagates actionable probe errors without altering selected device or pairing state', async () => {
    const errMsg =
      'No OLS/SUMP response on /dev/cu.usbserial-JT01 at 115200 baud. Make sure the device is in Logic Analyzer / SUMP mode and verify the baud rate.'
    vi.mocked(engine.connectSerialDevice).mockRejectedValueOnce(new Error(errMsg))

    await expect(connectSerialDevice('/dev/cu.usbserial-JT01', 0)).rejects.toThrow(errMsg)

    const st = useStore.getState()
    expect(st.deviceId).toBe('demo')
    expect(st.channels).toHaveLength(8)
    expect(st.pairedSerialDevices).toEqual([])
    expect(engine.setPairedSerialDevices).not.toHaveBeenCalled()
    expect(loadSerialDefaults()).toBeNull()
  })

  it('disconnects active SUMP device cleanly without forgetting pairing', async () => {
    savePairedSerialDevices([jtagulatorPaired])
    useStore.setState({
      devices: [demoDevice, jtagulatorDevice],
      deviceId: jtagulatorDevice.id,
      deviceConnected: true,
      pairedSerialDevices: [jtagulatorPaired],
      samplerate: jtagulatorDevice.defaultSamplerate,
      channels: makeChannels(24)
    })
    vi.mocked(engine.disconnectSerialDevice).mockResolvedValueOnce(true)
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demoDevice])

    const removed = await disconnectSerialDevice(jtagulatorDevice.id)

    expect(removed).toBe(true)
    expect(engine.disconnectSerialDevice).toHaveBeenCalledWith('sump:/dev/cu.usbserial-JT01')
    const st = useStore.getState()
    expect(st.devices.map((d) => d.id)).toEqual(['demo'])
    expect(st.deviceId).toBe('demo')
    expect(st.pairedSerialDevices).toEqual([jtagulatorPaired])
    expect(st.toast).toBe('Disconnected JTAGulator')
  })

  it('forgets a paired device, clears persistence, syncs Rust, removes active device and issues', async () => {
    savePairedSerialDevices([jtagulatorPaired])
    useStore.setState({
      devices: [demoDevice, jtagulatorDevice],
      deviceId: jtagulatorDevice.id,
      deviceConnected: true,
      pairedSerialDevices: [jtagulatorPaired],
      pairedSerialIssues: [jtagulatorIssue],
      samplerate: jtagulatorDevice.defaultSamplerate,
      channels: makeChannels(24)
    })
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demoDevice])

    await forgetPairedSerialDevice({
      vid: jtagulatorPaired.vid,
      pid: jtagulatorPaired.pid,
      serialNumber: jtagulatorPaired.serialNumber,
      deviceId: jtagulatorDevice.id,
      name: jtagulatorDevice.name
    })

    expect(engine.setPairedSerialDevices).toHaveBeenCalledWith([])
    expect(loadPairedSerialDevices()).toEqual([])
    const st = useStore.getState()
    expect(st.pairedSerialDevices).toEqual([])
    expect(st.pairedSerialIssues).toEqual([])
    expect(st.devices.map((d) => d.id)).toEqual(['demo'])
    expect(st.deviceId).toBe('demo')
    expect(st.toast).toBe('Forgot JTAGulator')
  })

  it('pulls paired serial issues on refresh/rescan, supports dismiss, and clears dismiss on explicit rescan', async () => {
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demoDevice])
    vi.mocked(engine.listPairedSerialIssues).mockResolvedValueOnce([jtagulatorIssue])

    await refreshDevices()
    expect(useStore.getState().pairedSerialIssues).toEqual([jtagulatorIssue])

    dismissPairedSerialIssue(jtagulatorIssue)
    expect(useStore.getState().dismissedSerialIssueKeys).toEqual([pairedSerialKey(jtagulatorIssue)])

    vi.mocked(engine.rescanDevices).mockResolvedValueOnce([demoDevice])
    vi.mocked(engine.listPairedSerialIssues).mockResolvedValueOnce([jtagulatorIssue])
    await refreshDevices({ rescan: true })
    expect(useStore.getState().dismissedSerialIssueKeys).toEqual([])
    expect(useStore.getState().pairedSerialIssues).toEqual([jtagulatorIssue])
  })

  it('re-selects a paired SUMP device seamlessly if its OS port path changes after replug', async () => {
    useStore.setState({
      devices: [demoDevice, jtagulatorDevice],
      deviceId: jtagulatorDevice.id,
      deviceConnected: true
    })
    const renamedJtagulator: DeviceInfo = {
      ...jtagulatorDevice,
      id: 'sump:/dev/cu.usbserial-NEWPORT',
      portName: '/dev/cu.usbserial-NEWPORT'
    }
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demoDevice, renamedJtagulator])
    vi.mocked(engine.listPairedSerialIssues).mockResolvedValueOnce([])

    await refreshDevices()
    expect(useStore.getState().deviceId).toBe('sump:/dev/cu.usbserial-NEWPORT')
    expect(useStore.getState().deviceConnected).toBe(true)
  })
})

describe('Buffered device maxSamples handling', () => {
  it('caps duration options and sampleLimit cleanly for JTAGulator (1,024 samples at 1.2 MS/s)', async () => {
    const opts = bufferedDurationOptions(1_200_000, 1024)
    expect(opts).toEqual([{ value: 0, label: '853.3 µs · 1,024 max', capped: true }])
    expect(effectiveDurationValue(0.1, 1_200_000, 1024)).toBe(0)
    expect(effectiveDurationValue(10, 1_200_000, 1024)).toBe(0)
    expect(effectiveSampleLimit(0.1, 1_200_000, 1024)).toBe(1024)
    expect(effectiveSampleLimit(0, 1_200_000, 1024)).toBe(1024)

    useStore.setState({
      devices: [demoDevice, jtagulatorDevice],
      deviceId: demoDevice.id,
      deviceConnected: true,
      samplerate: 20_000_000,
      duration: 10,
      channels: makeChannels(8)
    })
    selectDevice(jtagulatorDevice.id)
    expect(useStore.getState().samplerate).toBe(1_200_000)
    expect(useStore.getState().channels).toHaveLength(24)
    vi.mocked(engine.start).mockResolvedValueOnce(undefined)
    vi.mocked(engine.status).mockResolvedValueOnce({ ...idleStatus, state: 'running', channels: 24, samplerate: 1_200_000 })

    await startCapture()
    expect(engine.start).toHaveBeenCalledWith(
      expect.objectContaining({
        deviceId: 'sump:/dev/cu.usbserial-JT01',
        samplerate: 1_200_000,
        sampleLimit: 1024
      })
    )
  })

  it('offers sub-buffer presets when sample rate is lowered below full buffer duration', () => {
    const opts = bufferedDurationOptions(10_000, 1024)
    expect(opts.map((o) => o.value)).toEqual([0.001, 0.01, 0.1, 0])
    expect(opts.map((o) => o.label)).toEqual(['1 ms · 10', '10 ms · 100', '100 ms · 1k', '102.4 ms · 1,024 max'])
    expect(effectiveDurationValue(0.01, 10_000, 1024)).toBe(0.01)
    expect(effectiveSampleLimit(0.01, 10_000, 1024)).toBe(100)
    expect(effectiveDurationValue(0.5, 10_000, 1024)).toBe(0)
    expect(effectiveSampleLimit(0.5, 10_000, 1024)).toBe(1024)
  })

  it('preserves standard streaming duration options when maxSamples is unset', () => {
    const opts = bufferedDurationOptions(20_000_000, undefined)
    expect(opts.map((o) => o.value)).toEqual(DURATIONS)
    expect(opts[opts.length - 1]).toEqual({ value: 0, label: 'Until stopped' })
    expect(effectiveDurationValue(0.1, 20_000_000, undefined)).toBe(0.1)
    expect(effectiveSampleLimit(0.1, 20_000_000, undefined)).toBe(2_000_000)
    expect(effectiveSampleLimit(0, 20_000_000, undefined)).toBe(0)
  })
})

describe('Device dropdown trigger, SerialConnectDialog & PairedSerialIssueBanner rendering', () => {
  const baseDialogProps = (): SerialConnectDialogProps => ({
    ports: samplePorts.map((p, idx) => ({ ...p, isNew: idx === 0 })),
    loadingPorts: false,
    selectedPort: samplePorts[0].portName,
    baudRate: 0,
    connecting: false,
    disconnectingId: null,
    forgettingKey: null,
    retryingKey: null,
    error: null,
    busy: false,
    activeDeviceId: demoDevice.id,
    connectedSerial: [],
    pairedSerialDevices: [],
    pairedSerialIssues: [],
    onSelectPort: () => {},
    onSelectBaud: () => {},
    onRefreshPorts: () => {},
    onConnect: () => {},
    onDisconnect: () => {},
    onForget: () => {},
    onRetryPaired: () => {},
    onSelectConnected: () => {},
    onClose: () => {}
  })

  it('places Connect serial / SUMP device inside the Desktop Device dropdown without a separate Plug icon, and omits it in Web Viewer', () => {
    const desktopHtml = renderToStaticMarkup(createElement(TopBar))
    expect(desktopHtml).not.toContain('data-testid="serial-connect-btn"')
    expect(desktopHtml).toContain(`value="${CONNECT_SERIAL_OPTION_VALUE}"`)
    expect(desktopHtml).toContain('Connect serial / SUMP device…')

    mockBridge.readOnly = true
    const webHtml = renderToStaticMarkup(createElement(TopBar))
    expect(webHtml).not.toContain(CONNECT_SERIAL_OPTION_VALUE)
  })

  it('renders empty serial port state, Auto baud default, manual override optgroup, and disables Connect', () => {
    const html = renderToStaticMarkup(
      createElement(SerialConnectDialog, {
        ...baseDialogProps(),
        ports: [],
        selectedPort: ''
      })
    )
    expect(html).toContain('data-testid="serial-connect-popover"')
    expect(html).toContain('OLS / SUMP (JTAGulator, OpenBench Logic Sniffer, clones)')
    expect(html).toContain('No serial ports detected.')
    expect(html).toContain('Auto (115200 → 921600)')
    expect(html).toContain('Manual override')
    expect(html).toContain('1,000,000 baud')
    expect(html).toMatch(/data-testid="serial-connect-submit"[^>]*disabled=""/)
  })

  it('renders live New badge, Connected devices with Disconnect + Forget, and Remembered devices with Retry + Forget', () => {
    const offlinePaired: PairedSerialDevice = {
      vid: 0x0403,
      pid: 0x6001,
      serialNumber: 'BUSP9',
      baudRate: 115200,
      name: 'Bus Pirate'
    }
    const issuePaired: PairedSerialIssue = {
      vid: 0x0403,
      pid: 0x6001,
      serialNumber: 'BUSP9',
      portName: '/dev/cu.usbserial-BP9',
      baudRate: 115200,
      name: 'Bus Pirate',
      reason: 'busy',
      message: 'Bus Pirate on /dev/cu.usbserial-BP9 is busy — close other serial terminals.'
    }

    const html = renderToStaticMarkup(
      createElement(SerialConnectDialog, {
        ...baseDialogProps(),
        connectedSerial: [jtagulatorDevice],
        activeDeviceId: jtagulatorDevice.id,
        pairedSerialDevices: [jtagulatorPaired, offlinePaired],
        pairedSerialIssues: [issuePaired]
      })
    )
    expect(html).toContain('data-testid="serial-port-list"')
    expect(html).toContain('data-testid="serial-port-new-badge"')
    expect(html).toContain('FT232R USB UART')
    expect(html).toContain('Connected serial devices')
    expect(html).toContain('data-testid="serial-disconnect-sump:/dev/cu.usbserial-JT01"')
    expect(html).toContain(`data-testid="serial-forget-${pairedSerialKey(jtagulatorPaired)}"`)
    expect(html).toContain('Remembered serial devices')
    expect(html).toContain(`data-testid="serial-retry-${pairedSerialKey(offlinePaired)}"`)
    expect(html).toContain(`data-testid="serial-forget-${pairedSerialKey(offlinePaired)}"`)
    expect(html).toContain('Port busy')
    expect(html).toContain('Bus Pirate on /dev/cu.usbserial-BP9 is busy')
    expect(html).toContain(`data-testid="serial-issue-report-${pairedSerialKey(offlinePaired)}"`)
    expect(html).toContain('Report issue…')

    const errHtml = renderToStaticMarkup(
      createElement(SerialConnectDialog, {
        ...baseDialogProps(),
        error: 'Port /dev/cu.usbserial-JT01 timed out waiting for SUMP ID.'
      })
    )
    expect(errHtml).toContain('data-testid="serial-connect-error"')
    expect(errHtml).toContain('data-testid="serial-error-report-issue-btn"')
    expect(errHtml).toContain('Report issue…')
  })

  it('renders PairedSerialIssueBanner with Rescan, Manage, and Dismiss actions', () => {
    const html = renderToStaticMarkup(
      createElement(PairedSerialIssueBannerView, {
        issue: jtagulatorIssue,
        extraCount: 0,
        scanning: false,
        busy: false,
        onRescan: () => {},
        onManage: () => {},
        onDismiss: () => {}
      })
    )
    expect(html).toContain('data-testid="paired-serial-issue-banner"')
    expect(html).toContain("JTAGulator detected on /dev/cu.usbserial-JT01 didn&#x27;t respond to SUMP")
    expect(html).toContain('data-testid="serial-issue-rescan-btn"')
    expect(html).toContain('data-testid="serial-issue-manage-btn"')
    expect(html).toContain('data-testid="serial-issue-dismiss-btn"')
  })
})
