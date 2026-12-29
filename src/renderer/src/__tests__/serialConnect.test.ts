import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { DeviceInfo, SerialPortEntry, Status } from '../types'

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
  effectiveDurationValue,
  effectiveSampleLimit,
  listSerialPorts,
  selectDevice,
  startCapture
} from '../actions'
import {
  resolveSelectedSerialPort,
  SerialConnectDialog,
  type SerialConnectDialogProps
} from '../components/SerialConnectPopover'
import { TopBar } from '../components/TopBar'
import {
  DEFAULT_SERIAL_BAUD,
  fitToDevice,
  loadSerialDefaults,
  parseSerialDefaults,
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
  baudRate: 115200
}

const samplePorts: SerialPortEntry[] = [
  {
    portName: '/dev/cu.usbserial-JT01',
    label: '/dev/cu.usbserial-JT01 — FT232R USB UART',
    vid: 0x0403,
    pid: 0x6001,
    manufacturer: 'FTDI',
    product: 'FT232R USB UART',
    serialNumber: 'JT01'
  },
  {
    portName: '/dev/cu.usbmodem14201',
    label: '/dev/cu.usbmodem14201 — OpenBench Logic Sniffer',
    vid: 0x04d8,
    pid: 0x000a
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
  useStore.setState({
    ...useStore.getInitialState(),
    devices: [demoDevice],
    deviceId: demoDevice.id,
    deviceConnected: true,
    samplerate: demoDevice.defaultSamplerate,
    duration: 0.1,
    channels: makeChannels(demoDevice.channels),
    status: idleStatus,
    serialConnectOpen: false,
    toast: null
  })
})

describe('Serial OLS/SUMP port listing & defaults', () => {
  it('lists OS serial ports via engine.listSerialPorts', async () => {
    vi.mocked(engine.listSerialPorts).mockResolvedValueOnce(samplePorts)
    const result = await listSerialPorts()
    expect(engine.listSerialPorts).toHaveBeenCalledTimes(1)
    expect(result).toEqual(samplePorts)
  })

  it('resolves selected port preferring current selection, then saved default, then first port', () => {
    expect(resolveSelectedSerialPort(samplePorts, '/dev/cu.usbmodem14201', '/dev/cu.usbserial-JT01')).toBe(
      '/dev/cu.usbmodem14201'
    )
    expect(resolveSelectedSerialPort(samplePorts, '/dev/cu.missing', '/dev/cu.usbmodem14201')).toBe(
      '/dev/cu.usbmodem14201'
    )
    expect(resolveSelectedSerialPort(samplePorts, '', '/dev/cu.missing')).toBe('/dev/cu.usbserial-JT01')
    expect(resolveSelectedSerialPort([], '/dev/cu.usbserial-JT01', '/dev/cu.usbserial-JT01')).toBe('')
  })

  it('parses and persists last-used port and baud rate defaults safely', () => {
    expect(parseSerialDefaults(null)).toBeNull()
    expect(parseSerialDefaults('{invalid')).toBeNull()
    expect(parseSerialDefaults('{}')).toBeNull()
    expect(parseSerialDefaults(JSON.stringify({ portName: '/dev/cu.usbserial-JT01', baudRate: 'bad' }))).toEqual({
      portName: '/dev/cu.usbserial-JT01',
      baudRate: DEFAULT_SERIAL_BAUD
    })

    saveSerialDefaults({ portName: '/dev/cu.usbserial-JT01', baudRate: 230400 })
    expect(loadSerialDefaults()).toEqual({ portName: '/dev/cu.usbserial-JT01', baudRate: 230400 })
  })

  it('does not crash or keep a stale SUMP selection on startup when port is not auto-probed', () => {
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

describe('connectSerialDevice & disconnectSerialDevice actions', () => {
  it('connects, refreshes devices, auto-selects device, fits samplerate/channels, persists defaults, and toasts', async () => {
    vi.mocked(engine.connectSerialDevice).mockResolvedValueOnce(jtagulatorDevice)
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demoDevice, jtagulatorDevice])

    const connected = await connectSerialDevice('/dev/cu.usbserial-JT01', 115200)

    expect(connected).toEqual(jtagulatorDevice)
    expect(engine.connectSerialDevice).toHaveBeenCalledWith('/dev/cu.usbserial-JT01', 115200)
    expect(engine.listDevices).toHaveBeenCalledTimes(1)

    const st = useStore.getState()
    expect(st.deviceId).toBe('sump:/dev/cu.usbserial-JT01')
    expect(st.deviceConnected).toBe(true)
    expect(st.samplerate).toBe(1_200_000)
    expect(st.channels).toHaveLength(24)
    expect(st.devices.map((d) => d.id)).toEqual(['demo', 'sump:/dev/cu.usbserial-JT01'])
    expect(st.toast).toBe('Connected to JTAGulator (24 ch · 1,024 samples)')
    expect(loadSerialDefaults()).toEqual({ portName: '/dev/cu.usbserial-JT01', baudRate: 115200 })
  })

  it('propagates actionable probe errors without changing selected device or saved defaults', async () => {
    const errMsg =
      'No OLS/SUMP response on /dev/cu.usbserial-JT01 at 115200 baud. Make sure the device is in Logic Analyzer / SUMP mode and verify the baud rate.'
    vi.mocked(engine.connectSerialDevice).mockRejectedValueOnce(new Error(errMsg))

    await expect(connectSerialDevice('/dev/cu.usbserial-JT01', 115200)).rejects.toThrow(errMsg)

    const st = useStore.getState()
    expect(st.deviceId).toBe('demo')
    expect(st.channels).toHaveLength(8)
    expect(st.devices.map((d) => d.id)).toEqual(['demo'])
    expect(loadSerialDefaults()).toBeNull()
  })

  it('disconnects active SUMP device cleanly and switches back to the remaining device', async () => {
    useStore.setState({
      devices: [demoDevice, jtagulatorDevice],
      deviceId: jtagulatorDevice.id,
      deviceConnected: true,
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
    expect(st.deviceConnected).toBe(true)
    expect(st.channels).toHaveLength(8)
    expect(st.toast).toBe('Disconnected JTAGulator')
  })

  it('disconnects a non-active SUMP device without disturbing the active device', async () => {
    useStore.setState({
      devices: [demoDevice, jtagulatorDevice],
      deviceId: demoDevice.id,
      deviceConnected: true,
      samplerate: demoDevice.defaultSamplerate,
      channels: makeChannels(8)
    })
    vi.mocked(engine.disconnectSerialDevice).mockResolvedValueOnce(true)
    vi.mocked(engine.listDevices).mockResolvedValueOnce([demoDevice])

    const removed = await disconnectSerialDevice(jtagulatorDevice.id)

    expect(removed).toBe(true)
    const st = useStore.getState()
    expect(st.devices.map((d) => d.id)).toEqual(['demo'])
    expect(st.deviceId).toBe('demo')
    expect(st.toast).toBe('Disconnected JTAGulator')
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

describe('SerialConnectPopover & TopBar rendering', () => {
  const baseDialogProps = (): SerialConnectDialogProps => ({
    ports: samplePorts,
    loadingPorts: false,
    selectedPort: samplePorts[0].portName,
    baudRate: 115200,
    connecting: false,
    disconnectingId: null,
    error: null,
    busy: false,
    activeDeviceId: demoDevice.id,
    connectedSerial: [],
    onSelectPort: () => {},
    onSelectBaud: () => {},
    onRefreshPorts: () => {},
    onConnect: () => {},
    onDisconnect: () => {},
    onSelectConnected: () => {},
    onClose: () => {}
  })

  it('renders serial connect trigger in Desktop TopBar and omits it in read-only Web Viewer', () => {
    const desktopHtml = renderToStaticMarkup(createElement(TopBar))
    expect(desktopHtml).toContain('data-testid="serial-connect-btn"')
    expect(desktopHtml).toContain('Connect serial device (OLS / SUMP)')

    mockBridge.readOnly = true
    const webHtml = renderToStaticMarkup(createElement(TopBar))
    expect(webHtml).not.toContain('data-testid="serial-connect-btn"')
  })

  it('renders empty serial port state and disables Connect when no ports exist', () => {
    const html = renderToStaticMarkup(
      createElement(SerialConnectDialog, {
        ...baseDialogProps(),
        ports: [],
        selectedPort: ''
      })
    )
    expect(html).toContain('data-testid="serial-connect-popover"')
    expect(html).toContain('OLS / SUMP (JTAGulator, OpenBench Logic Sniffer, clones)')
    expect(html).toContain('No serial ports detected. Plug in your device and refresh.')
    expect(html).toContain('115,200 baud (default)')
    expect(html).toContain('1,000,000 baud')
    expect(html).toMatch(/data-testid="serial-connect-submit"[^>]*disabled=""/)
  })

  it('renders detected ports, probing spinner state, inline probe error, and connected SUMP disconnect list', () => {
    const portsHtml = renderToStaticMarkup(
      createElement(SerialConnectDialog, {
        ...baseDialogProps(),
        connectedSerial: [jtagulatorDevice],
        activeDeviceId: jtagulatorDevice.id
      })
    )
    expect(portsHtml).toContain('data-testid="serial-port-select"')
    expect(portsHtml).toContain('/dev/cu.usbserial-JT01 — FT232R USB UART')
    expect(portsHtml).toContain('Connected serial devices')
    expect(portsHtml).toContain('data-testid="serial-connected-list"')
    expect(portsHtml).toContain('data-testid="serial-disconnect-sump:/dev/cu.usbserial-JT01"')
    expect(portsHtml).toContain('24 ch · 1,024 samples')
    expect(portsHtml).toContain('Disconnect')

    const probingHtml = renderToStaticMarkup(
      createElement(SerialConnectDialog, {
        ...baseDialogProps(),
        connecting: true
      })
    )
    expect(probingHtml).toContain('Probing…')

    const errorHtml = renderToStaticMarkup(
      createElement(SerialConnectDialog, {
        ...baseDialogProps(),
        error:
          'No OLS/SUMP response on /dev/cu.usbserial-JT01 at 115200 baud. Make sure the device is in Logic Analyzer / SUMP mode.'
      })
    )
    expect(errorHtml).toContain('data-testid="serial-connect-error"')
    expect(errorHtml).toContain('Make sure the device is in Logic Analyzer / SUMP mode.')
  })
})
