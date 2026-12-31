export interface VoltageThresholdSpec {
  min: number
  max: number
  step: number
  default: number
}

export interface SerialPortEntry {
  portName: string
  label: string
  isUsb: boolean
  vid?: number
  pid?: number
  manufacturer?: string
  product?: string
  serialNumber?: string
}

export interface PairedSerialDevice {
  vid: number
  pid: number
  serialNumber: string
  /** 0 = Auto (115200 -> 921600), or explicit baud rate (e.g. 115200). */
  baudRate: number
  name?: string
}

export type PairedSerialIssueReason = 'busy' | 'no_sump_response' | 'open_failed'

export interface PairedSerialIssue {
  vid: number
  pid: number
  serialNumber: string
  portName: string
  baudRate: number
  name: string
  reason: PairedSerialIssueReason
  message: string
}

export interface HardwareTraceEvent {
  /** Monotonic milliseconds since process/trace initialization (no wall-clock/timezone). */
  tsMs: number
  /** Trace subsystem (e.g. 'sump', 'engine'). */
  subsystem: string
  /** Event kind ('OPEN' | 'CLOSE' | 'TX' | 'RX' | 'TIMEOUT' | 'ERR' | 'ACQ_START' | 'ACQ_END'). */
  event: string
  /** Concise structured key=value summary with bounded hex preview (<=32B TX, <=16B RX). */
  detail: string
}

export interface DeviceInfo {
  id: string
  name: string
  driver: string
  channels: number
  samplerates: number[]
  defaultSamplerate: number
  note: string | null
  /** Firmware file a bare FX2 board needs that no firmware folder has. */
  missingFirmware: string | null
  /** On Windows, true when a supported FX2/Saleae board lacks a WinUSB driver binding. */
  needsWinusbDriver?: boolean
  /** Software-adjustable logic threshold range (e.g. Sipeed SLogic16U3 0.0–6.0 V). */
  voltageThreshold?: VoltageThresholdSpec | null
  /** Hardware buffer sample limit for buffered single-shot devices (e.g. 1,024 on JTAGulator). */
  maxSamples?: number
  /** Serial port path for user-connected serial devices (e.g. `/dev/cu.usbserial-...` or `COM5`). */
  portName?: string
  /** Configured baud rate for user-connected serial devices (e.g. `115200`). */
  baudRate?: number
  /** USB Vendor ID when available (e.g. `0x0403` for FTDI or `0x04d8` for OLS). */
  vid?: number
  /** USB Product ID when available. */
  pid?: number
  /** USB serial number for paired auto-reconnect devices. */
  serialNumber?: string
  /** True when the connected SUMP device matches a remembered paired device. */
  paired?: boolean
}

export type WinUsbInstallStatus =
  | 'installed'
  | 'already_installed'
  | 'cancelled'
  | 'not_found'
  | 'unsupported'
  | 'needs_admin'
  | 'error'

export interface WinUsbInstallResult {
  status: WinUsbInstallStatus
  message: string
}

export type LinuxUdevInstallStatus = 'installed' | 'cancelled' | 'no_pkexec' | 'unsupported' | 'error'

export interface LinuxUdevInstallResult {
  status: LinuxUdevInstallStatus
  message: string
  fallbackCommand?: string
}

/** The `sigrok-cli` found by the last full scan, or where to download one. */
export interface SigrokStatus {
  found: boolean
  path: string | null
  version: string | null
  download: string | null
}

export type AcqState = 'idle' | 'starting' | 'waiting' | 'running' | 'done' | 'error'

export interface AnalogChannelMeta {
  index: number
  name: string
  unit: string
  samples: number
  min: number | null
  max: number | null
}

export interface AnalogChannel extends AnalogChannelMeta {
  color: string
  visible: boolean
}

export interface Status {
  state: AcqState
  message: string
  samples: number
  samplerate: number
  channels: number
  trigger: number | null
  captureId: number
  decoding: boolean
  decodeGen: number
  /** Seconds kept before the trigger when the memory cap cut the pre-trigger time short. */
  pretriggerKept: number | null
  /** Active non-destructive glitch filter min pulse width in samples (0 = off). */
  glitchFilter: number
  /** Synchronized analog channels attached to the active capture. */
  analogChannels?: AnalogChannelMeta[]
}

export interface Annotation {
  start: number
  end: number
  row: number
  class: number
  text: string
}

export interface IndexedAnnotation extends Annotation {
  index: number
}

export interface FilteredPage {
  total: number
  totalAll: number
  items: IndexedAnnotation[]
}

export interface TerminalLine {
  start: number
  end: number
  text: string
  hex: string
  count: number
  hasError: boolean
}

export interface PacketField {
  row: number
  rowLabel: string
  start: number
  end: number
  class: number
  text: string
  byte: number | null
}

export interface DecodedSegment {
  index: number
  decoderId: number
  protocol: string
  start: number
  end: number
  durationS: number
  gapBeforeS: number | null
  byteCount: number
  itemCount: number
  hasError: boolean
  summary: string
  bytes: number[]
  bytesTruncated: boolean
  hexPreview: string
  asciiPreview: string
}

export interface SegmentPage {
  total: number
  totalAll: number
  items: DecodedSegment[]
}

export interface SegmentDetail {
  segment: DecodedSegment
  fields: PacketField[]
  fieldsTruncated: boolean
}

export interface Measurement {
  high: boolean
  start: number
  end: number
  period: number | null
  highTime: number | null
}

export interface ChannelStats {
  channel: number
  initialHigh: boolean
  edges: number
  rising: number
  falling: number
  minHighS: number | null
  meanHighS: number | null
  maxHighS: number | null
  minLowS: number | null
  meanLowS: number | null
  maxLowS: number | null
  minPeriodS: number | null
  meanPeriodS: number | null
  maxPeriodS: number | null
  freqHz: number | null
  dutyPct: number | null
  activityKind: string
  truncated: boolean
}

export interface SuggestedName {
  channel: number
  name: string
}

export interface SuggestedStack {
  kind: NativeDecoderKind
  label: string
  reason: string
  confidence: number
  configs: NativeDecoderConfig[]
}

export interface DetectedProtocol {
  kind: NativeDecoderKind
  label: string
  detail: string
  confidence: number
  channels: number[]
  suggestedNames: SuggestedName[]
  config: NativeDecoderConfig
  suggestedStacks?: SuggestedStack[]
}

export interface AutoDetectResult {
  channels: ChannelStats[]
  protocols: DetectedProtocol[]
}

export interface Anomaly {
  kind: 'error' | 'warning' | 'glitch' | 'jitter'
  source: string
  channel: number | null
  decoderId: number | null
  start: number
  end: number
  message: string
}

export interface Marker {
  id: string
  /** Short badge displayed on the ruler and overview ('A', 'B', 'C', …). */
  badge: string
  /** Editable user-facing label (defaults to the badge or a custom name). */
  label: string
  /** Sample position (fractional allowed for sub-sample precision). */
  sample: number
  /** Accent color for vertical line, ruler flag, overview tick, and list swatch. */
  color: string
}

/** Unified alias retained for compatibility. */
export type Bookmark = Marker

export type TriggerCondition = 'rising' | 'falling' | 'edge' | 'high' | 'low'

export interface PulseTrigger {
  channel: number
  high: boolean
  mode: 'less' | 'greater'
  durationS: number
}

export interface Channel {
  index: number
  name: string
  color: string
  visible: boolean
  trigger: TriggerCondition | null
}

export type NativeDecoderKind =
  | 'uart'
  | 'i2c'
  | 'spi'
  | 'can'
  | 'onewire'
  | 'i2s'
  | 'parallel'
  | 'ws2812'
  | 'pwm'
  | 'timing'
  | 'jtag'
  | 'dcf77'
  | 'modbus_rtu'
  | 'sdcard_spi'
  | 'sdcard_sd'
  | 'dmx512'
  | 'ir_nec'
  | 'ir_rc5'
  | 'ir_rc6'
  | 'ps2'
  | 'wiegand'
  | 'seven_segment'
  | 'swd'
  | 'lin'
  | 'mdio'
  | 'i2cfilter'
  | 'jtag_stm32'
  | 'rtc8564'
  | 'mlx90614'
  | 'mxc6225xu'
  | 'nunchuk'
  | 'pan1321'
  | 'adns5020'
  | 'spiflash'
  | 'edid'
  | 'usb_signalling'
  | 'usb_packet'
  | 'usb_request'
export type DecoderKind = NativeDecoderKind | 'sigrok'

export interface SigrokChannelDef {
  id: string
  name: string
  desc: string
  optional: boolean
}

export interface SigrokOptionDef {
  id: string
  desc: string
  default: string | number
  values?: (string | number)[]
}

export interface SigrokDecoderInfo {
  id: string
  name: string
  longname: string
  desc: string
  license: string
  inputs: string[]
  outputs: string[]
  tags: string[]
  channels: SigrokChannelDef[]
  optionalChannels: SigrokChannelDef[]
  options: SigrokOptionDef[]
  rows: string[]
  sourceDir?: string
}

export interface SigrokHostStatus {
  available: boolean
  protocolVersion: number
  pythonPath: string | null
  pythonVersion: string | null
  dirs: string[]
  customDir: string | null
  decoders: SigrokDecoderInfo[]
  error: string | null
}

export interface SigrokDecoderConfig {
  kind: 'sigrok'
  decoderId: string
  channels: Record<string, number | null>
  options: Record<string, string | number>
  /** When set, this decoder stacks onto the parent decoder instance's structured protocol frames. */
  parentId?: number | null
}

export interface ProtocolFrame {
  start: number
  end: number
  data: unknown
}

export type NativeDecoderValue = string | number | boolean | number[] | null

export type NativeDecoderConfig = {
  kind: NativeDecoderKind
  /** When set, this native decoder stacks onto the parent decoder instance's structured protocol frames. */
  parentId?: number | null
} & Record<string, NativeDecoderValue | undefined>

export type DecoderConfig = NativeDecoderConfig | SigrokDecoderConfig

export type NativeFieldDef = {
  key: string
  label: string
  type: 'channel' | 'channel?' | 'channels' | 'number' | 'number?' | 'baud' | 'select' | 'bool' | 'text'
  options?: [string | number, string][]
  min?: number
  integer?: boolean
  placeholder?: string
}

export interface NativeDecoderMeta {
  kind: NativeDecoderKind
  name: string
  desc: string
  /** Protocol inputs: `['logic']` for raw-channel decoders, or parent protocol IDs like `['i2c']` for stacked decoders. */
  inputs: string[]
  /** Structured protocol outputs emitted as `ProtocolFrame`s (e.g. `['i2c']`, `['spi']`, or `[]`). */
  outputs: string[]
  /** Default configuration object for `engine.addDecoder` / `engine.decoderRows`. */
  defaults: NativeDecoderConfig
  /** Form fields rendered in `AnalyzerCard` for this decoder. */
  fields: NativeFieldDef[]
  /** Config keys holding raw channel indices (or number[] of channels); empty for stacked decoders. */
  channelKeys: string[]
  /** Optional collapsed card summary formatter. */
  summary?: (cfg: NativeDecoderConfig, channelName: (idx: unknown) => string) => string
}

const FORMAT_FIELD: NativeFieldDef = {
  key: 'format',
  label: 'Display',
  type: 'select',
  options: [
    ['hex', 'Hex'],
    ['dec', 'Decimal'],
    ['bin', 'Binary'],
    ['ascii', 'ASCII']
  ]
}

export const NATIVE_DECODER_CATALOG: readonly NativeDecoderMeta[] = [
  {
    kind: 'uart',
    name: 'UART',
    desc: 'Async serial (RS-232 / TTL) with auto-baud',
    inputs: ['logic'],
    outputs: ['uart'],
    defaults: { kind: 'uart', channel: 0, baud: 115200, dataBits: 8, parity: 'none', stopBits: 1, invert: false, msbFirst: false, format: 'ascii' },
    fields: [
      { key: 'channel', label: 'Channel', type: 'channel' },
      { key: 'baud', label: 'Baud', type: 'baud' },
      { key: 'dataBits', label: 'Data bits', type: 'select', options: [5, 6, 7, 8, 9].map((n) => [n, String(n)]) },
      { key: 'parity', label: 'Parity', type: 'select', options: [['none', 'None'], ['even', 'Even'], ['odd', 'Odd']] },
      { key: 'stopBits', label: 'Stop bits', type: 'select', options: [[1, '1'], [1.5, '1.5'], [2, '2']] },
      { key: 'msbFirst', label: 'MSB first', type: 'bool' },
      { key: 'invert', label: 'Inverted', type: 'bool' },
      FORMAT_FIELD
    ],
    channelKeys: ['channel', 'tx'],
    summary: (c, name) => `${name(c.channel)} · ${c.baud} baud`
  },
  {
    kind: 'i2c',
    name: 'I²C',
    desc: 'Two-wire SCL / SDA bus with ACK/NACK',
    inputs: ['logic'],
    outputs: ['i2c'],
    defaults: { kind: 'i2c', scl: 1, sda: 2, format: 'hex' },
    fields: [
      { key: 'scl', label: 'SCL', type: 'channel' },
      { key: 'sda', label: 'SDA', type: 'channel' },
      FORMAT_FIELD
    ],
    channelKeys: ['scl', 'sda'],
    summary: (c, name) => `${name(c.scl)} / ${name(c.sda)}`
  },
  {
    kind: 'spi',
    name: 'SPI',
    desc: 'Synchronous 3/4-wire serial (Modes 0–3)',
    inputs: ['logic'],
    outputs: ['spi'],
    defaults: { kind: 'spi', clk: 3, mosi: 4, miso: 5, cs: 6, csActiveLow: true, cpol: 0, cpha: 0, wordBits: 8, msbFirst: true, format: 'hex' },
    fields: [
      { key: 'clk', label: 'Clock', type: 'channel' },
      { key: 'mosi', label: 'MOSI', type: 'channel?' },
      { key: 'miso', label: 'MISO', type: 'channel?' },
      { key: 'cs', label: 'Enable', type: 'channel?' },
      { key: 'csActiveLow', label: 'Enable active low', type: 'bool' },
      { key: 'cpol', label: 'CPOL', type: 'select', options: [[0, '0 · idle low'], [1, '1 · idle high']] },
      { key: 'cpha', label: 'CPHA', type: 'select', options: [[0, '0 · leading edge'], [1, '1 · trailing edge']] },
      { key: 'wordBits', label: 'Bits/word', type: 'number' },
      { key: 'msbFirst', label: 'MSB first', type: 'bool' },
      FORMAT_FIELD
    ],
    channelKeys: ['clk', 'mosi', 'miso', 'cs'],
    summary: (c, name) => `CLK ${name(c.clk)} · mode ${Number(c.cpol) * 2 + Number(c.cpha)}`
  },
  {
    kind: 'can',
    name: 'CAN',
    desc: 'CAN 2.0A / 2.0B with CRC-15 & stuff errors',
    inputs: ['logic'],
    outputs: ['can'],
    defaults: { kind: 'can', channel: 0, bitrate: 500000, samplePoint: 0.75, invert: false, format: 'hex' },
    fields: [
      { key: 'channel', label: 'Channel', type: 'channel' },
      { key: 'bitrate', label: 'Bitrate', type: 'number' },
      { key: 'samplePoint', label: 'Sample pt', type: 'select', options: [[0.5, '50%'], [0.625, '62.5%'], [0.75, '75%'], [0.875, '87.5%']] },
      { key: 'invert', label: 'Inverted', type: 'bool' },
      FORMAT_FIELD
    ],
    channelKeys: ['channel'],
    summary: (c, name) => `${name(c.channel)} · ${Math.round(Number(c.bitrate) / 1000)} kbps`
  },
  {
    kind: 'onewire',
    name: '1-Wire',
    desc: 'Dallas / Maxim 1-Wire (DS18B20, EEPROM)',
    inputs: ['logic'],
    outputs: ['onewire_link'],
    defaults: { kind: 'onewire', channel: 0, overdrive: false, format: 'hex' },
    fields: [
      { key: 'channel', label: 'Data', type: 'channel' },
      { key: 'overdrive', label: 'Overdrive', type: 'bool' },
      FORMAT_FIELD
    ],
    channelKeys: ['channel'],
    summary: (c, name) => `${name(c.channel)}${c.overdrive ? ' · OD' : ''}`
  },
  {
    kind: 'i2s',
    name: 'I²S',
    desc: 'Stereo digital audio (Philips / LJ / RJ)',
    inputs: ['logic'],
    outputs: ['i2s'],
    defaults: { kind: 'i2s', sck: 0, ws: 1, sd: 2, bits: 16, variant: 'philips', signed: true, wsHighRight: true, format: 'dec' },
    fields: [
      { key: 'sck', label: 'BCLK (SCK)', type: 'channel' },
      { key: 'ws', label: 'LRCLK (WS)', type: 'channel' },
      { key: 'sd', label: 'Data (SD)', type: 'channel' },
      { key: 'bits', label: 'Bit depth', type: 'select', options: [[8, '8-bit'], [16, '16-bit'], [24, '24-bit'], [32, '32-bit']] },
      { key: 'variant', label: 'Alignment', type: 'select', options: [['philips', 'Philips I²S'], ['left', 'Left-justified'], ['right', 'Right-justified']] },
      { key: 'signed', label: 'Signed', type: 'bool' },
      { key: 'wsHighRight', label: 'WS high = Right', type: 'bool' },
      FORMAT_FIELD
    ],
    channelKeys: ['sck', 'ws', 'sd'],
    summary: (c, name) => `${name(c.sck)}/${name(c.ws)}/${name(c.sd)} · ${c.bits}b`
  },
  {
    kind: 'parallel',
    name: 'Parallel',
    desc: '2–32 bit clocked or async parallel bus',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'parallel', channels: [0, 1, 2, 3, 4, 5, 6, 7], clk: null, clkEdge: 'rising', enable: null, enableActiveLow: true, format: 'hex' },
    fields: [
      { key: 'channels', label: 'Bus bits', type: 'channels' },
      { key: 'clk', label: 'Clock', type: 'channel?' },
      { key: 'clkEdge', label: 'Clk edge', type: 'select', options: [['rising', 'Rising'], ['falling', 'Falling'], ['both', 'Both']] },
      { key: 'enable', label: 'Enable', type: 'channel?' },
      { key: 'enableActiveLow', label: 'Enable active low', type: 'bool' },
      FORMAT_FIELD
    ],
    channelKeys: ['channels', 'clk', 'enable'],
    summary: (c, name) => `${Array.isArray(c.channels) ? c.channels.length : 0}-bit${c.clk !== null ? ` · CLK ${name(c.clk)}` : ''}`
  },
  {
    kind: 'ws2812',
    name: 'WS2812',
    desc: 'NeoPixel RGB/RGBW LEDs with color swatches',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'ws2812', channel: 0, order: 'grb', thresholdNs: 550 },
    fields: [
      { key: 'channel', label: 'Data', type: 'channel' },
      { key: 'order', label: 'Color order', type: 'select', options: [['grb', 'GRB (WS2812B)'], ['rgb', 'RGB'], ['grbw', 'GRBW (SK6812)'], ['rgbw', 'RGBW']] },
      { key: 'thresholdNs', label: 'Bit1 (ns)', type: 'number' }
    ],
    channelKeys: ['channel'],
    summary: (c, name) => `${name(c.channel)} · ${String(c.order).toUpperCase()}`
  },
  {
    kind: 'pwm',
    name: 'PWM',
    desc: 'Per-cycle duty cycle % and frequency',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'pwm', channel: 7, activeHigh: true },
    fields: [
      { key: 'channel', label: 'Channel', type: 'channel' },
      { key: 'activeHigh', label: 'Active high', type: 'bool' }
    ],
    channelKeys: ['channel'],
    summary: (c, name) => `${name(c.channel)}`
  },
  {
    kind: 'timing',
    name: 'Timing',
    desc: 'Edge counter, period/frequency, A→B skew & jitter analysis',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'timing', data: 0, secondary: null, edge: 'rising', avgWindow: 16, jitterWarnPct: null },
    fields: [
      { key: 'data', label: 'Signal', type: 'channel' },
      { key: 'secondary', label: 'Secondary', type: 'channel?' },
      {
        key: 'edge',
        label: 'Edge',
        type: 'select',
        options: [
          ['rising', 'Rising'],
          ['falling', 'Falling'],
          ['both', 'Both']
        ]
      },
      { key: 'avgWindow', label: 'Avg window (0=all)', type: 'number', min: 0, integer: true },
      { key: 'jitterWarnPct', label: 'Jitter warn (%)', type: 'number?', placeholder: 'Off' }
    ],
    channelKeys: ['data', 'secondary'],
    summary: (c, name) => {
      const sec = typeof c.secondary === 'number' && c.secondary !== c.data ? `→${name(c.secondary)}` : ''
      return `${name(c.data)}${sec} · ${String(c.edge ?? 'rising')}`
    }
  },
  {
    kind: 'jtag',
    name: 'JTAG',
    desc: 'IEEE 1149.1 TAP state machine & IR/DR scans',
    inputs: ['logic'],
    outputs: ['jtag'],
    defaults: { kind: 'jtag', tck: 0, tms: 1, tdi: 2, tdo: 3, trst: null, srst: null, format: 'hex' },
    fields: [
      { key: 'tck', label: 'TCK', type: 'channel' },
      { key: 'tms', label: 'TMS', type: 'channel' },
      { key: 'tdi', label: 'TDI', type: 'channel?' },
      { key: 'tdo', label: 'TDO', type: 'channel?' },
      { key: 'trst', label: 'TRST#', type: 'channel?' },
      { key: 'srst', label: 'SRST#', type: 'channel?' },
      FORMAT_FIELD
    ],
    channelKeys: ['tck', 'tms', 'tdi', 'tdo', 'trst', 'srst'],
    summary: (c, name) => `TCK ${name(c.tck)} · TMS ${name(c.tms)}`
  },
  {
    kind: 'dcf77',
    name: 'DCF77',
    desc: 'PTB 77.5 kHz longwave time signal (BCD + parity)',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'dcf77', channel: 0 },
    fields: [{ key: 'channel', label: 'Data', type: 'channel' }],
    channelKeys: ['channel'],
    summary: (c, name) => `${name(c.channel)}`
  },
  {
    kind: 'modbus_rtu',
    name: 'Modbus RTU',
    desc: 'RS-485/UART Modbus RTU frames, exceptions & CRC-16',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'modbus_rtu', channel: 0, tx: null, baud: 9600, parity: 'none', stopBits: 1, invert: false, frameGapChars: 3.5 },
    fields: [
      { key: 'channel', label: 'RX / Bus', type: 'channel' },
      { key: 'tx', label: 'TX (opt)', type: 'channel?' },
      { key: 'baud', label: 'Baud', type: 'baud' },
      { key: 'parity', label: 'Parity', type: 'select', options: [['none', 'None'], ['even', 'Even'], ['odd', 'Odd']] },
      { key: 'stopBits', label: 'Stop bits', type: 'select', options: [[1, '1'], [1.5, '1.5'], [2, '2']] },
      { key: 'invert', label: 'Inverted', type: 'bool' },
      { key: 'frameGapChars', label: 'Gap (chars)', type: 'number' }
    ],
    channelKeys: ['channel', 'tx'],
    summary: (c, name) => `${name(c.channel)} · ${c.baud} baud`
  },
  {
    kind: 'sdcard_sd',
    name: 'SD Card (SD)',
    desc: 'Native SD bus CLK/CMD (48/136-bit, CRC7) & 1/4-bit DAT',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'sdcard_sd', clk: 0, cmd: 1, dat0: null, dat1: null, dat2: null, dat3: null, risingEdge: true, busWidth: 'auto', blockLen: 512 },
    fields: [
      { key: 'clk', label: 'CLK', type: 'channel' },
      { key: 'cmd', label: 'CMD', type: 'channel' },
      { key: 'dat0', label: 'DAT0', type: 'channel?' },
      { key: 'dat1', label: 'DAT1', type: 'channel?' },
      { key: 'dat2', label: 'DAT2', type: 'channel?' },
      { key: 'dat3', label: 'DAT3', type: 'channel?' },
      { key: 'risingEdge', label: 'Rising edge', type: 'bool' },
      { key: 'busWidth', label: 'Bus width', type: 'select', options: [['auto', 'Auto'], ['1-bit', '1-bit'], ['4-bit', '4-bit']] },
      { key: 'blockLen', label: 'Block len', type: 'number' }
    ],
    channelKeys: ['clk', 'cmd', 'dat0', 'dat1', 'dat2', 'dat3'],
    summary: (c, name) => `CLK ${name(c.clk)} · CMD ${name(c.cmd)}`
  },
  {
    kind: 'dmx512',
    name: 'DMX512',
    desc: 'ANSI E1.11 DMX512-A Break, MAB, Start Code & 512 slots',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'dmx512', channel: 0, baud: 250000, invert: false, format: 'dec' },
    fields: [
      { key: 'channel', label: 'DMX+', type: 'channel' },
      { key: 'baud', label: 'Baud', type: 'number' },
      { key: 'invert', label: 'Inverted (DMX−)', type: 'bool' },
      FORMAT_FIELD
    ],
    channelKeys: ['channel'],
    summary: (c, name) => `${name(c.channel)} · ${Math.round(Number(c.baud) / 1000)} kbaud`
  },
  {
    kind: 'ir_nec',
    name: 'IR NEC',
    desc: 'NEC infrared remote (standard 8-bit, extended 16-bit & repeats)',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'ir_nec', channel: 0, activeLow: true, mode: 'auto', format: 'hex' },
    fields: [
      { key: 'channel', label: 'IR', type: 'channel' },
      { key: 'activeLow', label: 'Active low', type: 'bool' },
      {
        key: 'mode',
        label: 'Address mode',
        type: 'select',
        options: [
          ['auto', 'Auto (Std / Ext)'],
          ['standard', 'Standard (8-bit)'],
          ['extended', 'Extended (16-bit)']
        ]
      },
      FORMAT_FIELD
    ],
    channelKeys: ['channel'],
    summary: (c, name) => `${name(c.channel)} · ${String(c.mode ?? 'auto')}`
  },
  {
    kind: 'ir_rc5',
    name: 'IR RC-5',
    desc: 'Philips RC-5 / RC-5X Manchester bi-phase infrared remote',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'ir_rc5', channel: 0, activeLow: true, extended: true, format: 'hex' },
    fields: [
      { key: 'channel', label: 'IR', type: 'channel' },
      { key: 'activeLow', label: 'Active low', type: 'bool' },
      { key: 'extended', label: 'RC-5X (7-bit cmd)', type: 'bool' },
      FORMAT_FIELD
    ],
    channelKeys: ['channel'],
    summary: (c, name) => `${name(c.channel)}${c.extended ? ' · RC-5X' : ''}`
  },
  {
    kind: 'ir_rc6',
    name: 'IR RC-6',
    desc: 'Philips RC-6 infrared remote (Mode 0 & Mode 6A)',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'ir_rc6', channel: 0, activeLow: true, format: 'hex' },
    fields: [
      { key: 'channel', label: 'IR', type: 'channel' },
      { key: 'activeLow', label: 'Active low', type: 'bool' },
      FORMAT_FIELD
    ],
    channelKeys: ['channel'],
    summary: (c, name) => `${name(c.channel)}`
  },
  {
    kind: 'ps2',
    name: 'PS/2',
    desc: 'IBM PS/2 keyboard/mouse serial (odd parity, Set 2 keys, H->D ACK)',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'ps2', clk: 0, data: 1, format: 'hex' },
    fields: [
      { key: 'clk', label: 'CLK', type: 'channel' },
      { key: 'data', label: 'DATA', type: 'channel' },
      FORMAT_FIELD
    ],
    channelKeys: ['clk', 'data'],
    summary: (c, name) => `${name(c.clk)} / ${name(c.data)}`
  },
  {
    kind: 'wiegand',
    name: 'Wiegand',
    desc: 'Access control reader (26-bit H10301, 34-bit & generic N-bit)',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'wiegand', d0: 0, d1: 1, activeLow: true, bitTimeoutMs: 25, format: 'hex' },
    fields: [
      { key: 'd0', label: 'D0', type: 'channel' },
      { key: 'd1', label: 'D1', type: 'channel' },
      { key: 'activeLow', label: 'Active low', type: 'bool' },
      { key: 'bitTimeoutMs', label: 'Timeout (ms)', type: 'number', min: 0.1 },
      FORMAT_FIELD
    ],
    channelKeys: ['d0', 'd1'],
    summary: (c, name) => `${name(c.d0)} / ${name(c.d1)}`
  },
  {
    kind: 'seven_segment',
    name: '7-Segment',
    desc: '7-segment LED display (A–G + optional DP, CC/CA polarity)',
    inputs: ['logic'],
    outputs: [],
    defaults: { kind: 'seven_segment', a: 0, b: 1, c: 2, d: 3, e: 4, f: 5, g: 6, dp: null, activeLow: false, minStableUs: 0 },
    fields: [
      { key: 'a', label: 'A', type: 'channel' },
      { key: 'b', label: 'B', type: 'channel' },
      { key: 'c', label: 'C', type: 'channel' },
      { key: 'd', label: 'D', type: 'channel' },
      { key: 'e', label: 'E', type: 'channel' },
      { key: 'f', label: 'F', type: 'channel' },
      { key: 'g', label: 'G', type: 'channel' },
      { key: 'dp', label: 'DP', type: 'channel?' },
      { key: 'activeLow', label: 'Common anode', type: 'bool' },
      { key: 'minStableUs', label: 'Min stable (µs)', type: 'number', min: 0 }
    ],
    channelKeys: ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'dp'],
    summary: (c, name) => `${name(c.a)}–${name(c.g)}${c.activeLow ? ' · CA' : ' · CC'}`
  },
  {
    kind: 'swd',
    name: 'SWD',
    desc: 'ARM ADIv5 Serial Wire Debug (DP/AP packets, ACK & parity)',
    inputs: ['logic'],
    outputs: ['swd'],
    defaults: { kind: 'swd', swclk: 0, swdio: 1, turnaround: 1, format: 'hex' },
    fields: [
      { key: 'swclk', label: 'SWCLK', type: 'channel' },
      { key: 'swdio', label: 'SWDIO', type: 'channel' },
      {
        key: 'turnaround',
        label: 'Turnaround',
        type: 'select',
        options: [
          [1, '1 cycle'],
          [2, '2 cycles'],
          [3, '3 cycles'],
          [4, '4 cycles']
        ]
      },
      FORMAT_FIELD
    ],
    channelKeys: ['swclk', 'swdio'],
    summary: (c, name) => `${name(c.swclk)}/${name(c.swdio)}`
  },
  {
    kind: 'lin',
    name: 'LIN',
    desc: 'LIN 1.x/2.x automotive bus (auto-baud, PID parity & checksum)',
    inputs: ['logic'],
    outputs: ['lin'],
    defaults: { kind: 'lin', channel: 0, baud: 0, version: 'auto', invert: false, format: 'hex' },
    fields: [
      { key: 'channel', label: 'LIN', type: 'channel' },
      { key: 'baud', label: 'Baud (0=Auto)', type: 'number', min: 0 },
      {
        key: 'version',
        label: 'Version',
        type: 'select',
        options: [
          ['auto', 'Auto'],
          ['2', 'LIN 2.x (Enhanced)'],
          ['1', 'LIN 1.x (Classic)']
        ]
      },
      { key: 'invert', label: 'Invert', type: 'bool' },
      FORMAT_FIELD
    ],
    channelKeys: ['channel'],
    summary: (c, name) => `${name(c.channel)} · ${Number(c.baud) > 0 ? `${c.baud} baud` : 'auto-baud'}`
  },
  {
    kind: 'mdio',
    name: 'MDIO',
    desc: 'IEEE 802.3 Clause 22 & 45 Ethernet PHY management',
    inputs: ['logic'],
    outputs: ['mdio'],
    defaults: { kind: 'mdio', mdc: 0, mdio: 1, minPreamble: 0, format: 'hex' },
    fields: [
      { key: 'mdc', label: 'MDC', type: 'channel' },
      { key: 'mdio', label: 'MDIO', type: 'channel' },
      {
        key: 'minPreamble',
        label: 'Preamble',
        type: 'select',
        options: [
          [0, 'Optional (0+)'],
          [32, 'Strict (32 bits)']
        ]
      },
      FORMAT_FIELD
    ],
    channelKeys: ['mdc', 'mdio'],
    summary: (c, name) => `${name(c.mdc)}/${name(c.mdio)}`
  },
  {
    kind: 'i2cfilter',
    name: 'I²C Filter',
    desc: 'Filter & re-emit I²C traffic by 7-bit address and direction',
    inputs: ['i2c'],
    outputs: ['i2c'],
    defaults: { kind: 'i2cfilter', address: 0, direction: 'both' },
    fields: [
      { key: 'address', label: '7-bit Addr', type: 'number' },
      {
        key: 'direction',
        label: 'Direction',
        type: 'select',
        options: [
          ['both', 'Read & Write'],
          ['read', 'Read only'],
          ['write', 'Write only']
        ]
      }
    ],
    channelKeys: [],
    summary: (c) => (Number(c.address) > 0 ? `0x${(Number(c.address) & 0x7f).toString(16).toUpperCase().padStart(2, '0')} · ${c.direction}` : `All · ${c.direction}`)
  },
  {
    kind: 'jtag_stm32',
    name: 'JTAG STM32',
    desc: 'STM32F10x JTAG IR/DR/IDCODE & ADIv5 DPACC/APACC',
    inputs: ['jtag'],
    outputs: [],
    defaults: { kind: 'jtag_stm32' },
    fields: [],
    channelKeys: []
  },
  {
    kind: 'rtc8564',
    name: 'RTC-8564',
    desc: 'Epson RTC-8564JE/NB I²C BCD clock/calendar & alarms',
    inputs: ['i2c'],
    outputs: [],
    defaults: { kind: 'rtc8564' },
    fields: [],
    channelKeys: []
  },
  {
    kind: 'mlx90614',
    name: 'MLX90614',
    desc: 'Melexis MLX90614 IR thermometer (°C/K, RAM/EEPROM, PEC)',
    inputs: ['i2c'],
    outputs: [],
    defaults: { kind: 'mlx90614' },
    fields: [],
    channelKeys: []
  },
  {
    kind: 'mxc6225xu',
    name: 'MXC6225XU',
    desc: 'MEMSIC MXC6225XU I²C accelerometer (X/Y, orientation, shake)',
    inputs: ['i2c'],
    outputs: [],
    defaults: { kind: 'mxc6225xu' },
    fields: [],
    channelKeys: []
  },
  {
    kind: 'nunchuk',
    name: 'Wii Nunchuk',
    desc: 'Nintendo Wii Nunchuk joystick, 10-bit accel & C/Z buttons',
    inputs: ['i2c'],
    outputs: [],
    defaults: { kind: 'nunchuk' },
    fields: [],
    channelKeys: []
  },
  {
    kind: 'pan1321',
    name: 'PAN1321',
    desc: 'Panasonic PAN1321 Bluetooth SPP AT commands & replies',
    inputs: ['uart'],
    outputs: [],
    defaults: { kind: 'pan1321' },
    fields: [],
    channelKeys: []
  },
  {
    kind: 'adns5020',
    name: 'ADNS-5020',
    desc: 'Avago ADNS-5020 / ADNS-2051 optical mouse sensor registers',
    inputs: ['spi'],
    outputs: [],
    defaults: { kind: 'adns5020' },
    fields: [],
    channelKeys: []
  },
  {
    kind: 'spiflash',
    name: 'SPI Flash',
    desc: 'JEDEC SPI NOR Flash (RDID, READ, PP, SE/BE/CE, RDSR)',
    inputs: ['spi'],
    outputs: [],
    defaults: { kind: 'spiflash', chip: '' },
    fields: [{ key: 'chip', label: 'Chip', type: 'text' }],
    channelKeys: []
  },
  {
    kind: 'sdcard_spi',
    name: 'SD Card (SPI)',
    desc: 'SD Card SPI mode CMD/ACMD, R1–R7 responses & data blocks',
    inputs: ['spi'],
    outputs: [],
    defaults: { kind: 'sdcard_spi', blockLen: 512 },
    fields: [{ key: 'blockLen', label: 'Block len', type: 'number' }],
    channelKeys: []
  },
  {
    kind: 'edid',
    name: 'EDID',
    desc: 'VESA E-EDID 1.3/1.4 display identification & timings',
    inputs: ['i2c'],
    outputs: [],
    defaults: { kind: 'edid' },
    fields: [],
    channelKeys: []
  },
  {
    kind: 'usb_signalling',
    name: 'USB Signalling',
    desc: 'USB 1.x/2.0 LS/FS differential D+/D- NRZI & bit unstuffing',
    inputs: ['logic'],
    outputs: ['usb_signalling'],
    defaults: { kind: 'usb_signalling', dp: 0, dm: 1, signalling: 'auto' },
    fields: [
      { key: 'dp', label: 'D+', type: 'channel' },
      { key: 'dm', label: 'D−', type: 'channel' },
      {
        key: 'signalling',
        label: 'Speed',
        type: 'select',
        options: [
          ['auto', 'Auto'],
          ['full-speed', 'Full-Speed (12 Mbps)'],
          ['low-speed', 'Low-Speed (1.5 Mbps)']
        ]
      }
    ],
    channelKeys: ['dp', 'dm'],
    summary: (c, name) => `${name(c.dp)}/${name(c.dm)} · ${String(c.signalling ?? 'auto')}`
  },
  {
    kind: 'usb_packet',
    name: 'USB Packet',
    desc: 'USB 1.x/2.0 SYNC, PID, ADDR/EP/FRAME, payload & CRC5/16',
    inputs: ['usb_signalling'],
    outputs: ['usb_packet'],
    defaults: { kind: 'usb_packet', format: 'hex' },
    fields: [FORMAT_FIELD],
    channelKeys: [],
    summary: (c) => `${String(c.format ?? 'hex').toUpperCase()}`
  },
  {
    kind: 'usb_request',
    name: 'USB Request',
    desc: 'USB transactions, control transfers, HID requests & descriptors',
    inputs: ['usb_packet'],
    outputs: [],
    defaults: { kind: 'usb_request' },
    fields: [],
    channelKeys: []
  }
]

export const NATIVE_DECODERS_BY_KIND = Object.fromEntries(
  NATIVE_DECODER_CATALOG.map((m) => [m.kind, m])
) as Record<NativeDecoderKind, NativeDecoderMeta>

export const NATIVE_LOGIC_DECODERS: readonly NativeDecoderMeta[] = NATIVE_DECODER_CATALOG.filter((m) =>
  m.inputs.includes('logic')
)

export const NATIVE_STACKED_DECODERS: readonly NativeDecoderMeta[] = NATIVE_DECODER_CATALOG.filter((m) =>
  m.inputs.some((inp) => inp !== 'logic')
)

export function isSigrokConfig(cfg: DecoderConfig): cfg is SigrokDecoderConfig {
  return cfg.kind === 'sigrok'
}

export function isStackedConfig(cfg: DecoderConfig): cfg is DecoderConfig & { parentId: number } {
  return typeof cfg.parentId === 'number' && Number.isFinite(cfg.parentId)
}

export function nativeDecoderOutputs(kind: NativeDecoderKind): string[] {
  return NATIVE_DECODERS_BY_KIND[kind]?.outputs ?? []
}

export function decoderOutputs(d: Pick<DecoderInst, 'config' | 'sigrokMeta'>): string[] {
  if (isSigrokConfig(d.config)) {
    return d.sigrokMeta?.outputs ?? []
  }
  return nativeDecoderOutputs(d.config.kind)
}

export function compatibleNativeStackedDecoders(
  parent: Pick<DecoderInst, 'config' | 'sigrokMeta'>,
  catalog: readonly NativeDecoderMeta[] = NATIVE_DECODER_CATALOG
): NativeDecoderMeta[] {
  const outs = decoderOutputs(parent)
  if (outs.length === 0) return []
  return catalog
    .filter((meta) => meta.inputs.some((inp) => inp !== 'logic' && outs.includes(inp)))
    .sort((a, b) => a.name.localeCompare(b.name))
}

export function compatibleStackedDecoders(
  parent: Pick<DecoderInst, 'config' | 'sigrokMeta'>,
  catalog: SigrokDecoderInfo[]
): SigrokDecoderInfo[] {
  const outs = decoderOutputs(parent)
  if (outs.length === 0) return []
  return catalog
    .filter((info) => info.inputs.some((inp) => inp !== 'logic' && outs.includes(inp)))
    .sort((a, b) => a.name.localeCompare(b.name))
}

export interface DecoderInst {
  id: number
  name: string
  color: string
  config: DecoderConfig
  rows: string[]
  visible: boolean
  /** Error message reported by an isolated out-of-process decoder host (never crashes UI/engine). */
  error?: string | null
  /** Metadata for sigrok decoders so AnalyzerCard builds dynamic channel/option pickers. */
  sigrokMeta?: SigrokDecoderInfo
}

export type ClassFilter = 'all' | 'errors' | 'data' | 'address' | 'control'

export const ANN = { DATA: 0, ADDRESS: 1, CONTROL: 2, ACK: 3, WARN: 4, ERROR: 5, DENSE: 255 } as const

// ---- F1: Capture Diff (Golden vs. Suspect) ----

export type DiffAnchor = 'trigger' | 'firstEdge' | 'markerA'

export interface ReferenceDecoderSummary {
  id: number
  kind: DecoderKind | string
  label: string
  rows: string[]
  annotationCount: number
}

export interface ReferenceSummary {
  sourceLabel: string
  samplerate: number
  samples: number
  durationS: number
  channels: string[]
  trigger: number | null
  markerA: number | null
  firstEdgeSample: number | null
  fromFile: boolean
  decoders: ReferenceDecoderSummary[]
}

export interface ChannelMapping {
  refIndex: number
  curIndex: number
  refName: string
  curName: string
  matchKind: 'name' | 'index'
}

export interface ChannelDiffSummary {
  curChannel: number
  refChannel: number
  curName: string
  refName: string
  refEdges: number
  curEdges: number
  matchedEdges: number
  skewCount: number
  missingCount: number
  extraCount: number
  maxAbsSkewNs: number
  truncated: boolean
}

export type DivergenceKind = 'skew' | 'missingEdge' | 'extraEdge' | 'levelMismatch'

export interface DivergenceSpan {
  channel: number
  refChannel: number
  channelName: string
  startS: number
  endS: number
  kind: DivergenceKind
  skewNs: number | null
  count: number
  summary: string
}

export type DiffHunkKind = 'unchanged' | 'changed' | 'removed' | 'added'

export interface ProtocolDiffHunk {
  kind: DiffHunkKind
  count: number
  refText: string | null
  curText: string | null
  refClass: number | null
  curClass: number | null
  refStartS: number | null
  curStartS: number | null
  deltaUs: number | null
  statusRegression: boolean
}

export interface DecoderDiffGroup {
  decoderKind: DecoderKind | string
  label: string
  rowName: string
  rowIndex: number
  pairedBy: string
  refDecoderId: number | null
  curDecoderId: number
  refCount: number
  curCount: number
  matchedCount: number
  changedCount: number
  removedCount: number
  addedCount: number
  regressionCount: number
  truncated: boolean
  hunks: ProtocolDiffHunk[]
}

export interface CaptureDiffReport {
  anchor: DiffAnchor
  tolNs: number
  perBurstResync: boolean
  t0RefS: number
  t0CurS: number
  offsetS: number
  refSamplerate: number
  curSamplerate: number
  overlapStartS: number
  overlapEndS: number
  matchedChannels: ChannelMapping[]
  unmatchedRefChannels: string[]
  unmatchedCurChannels: string[]
  channelSummaries: ChannelDiffSummary[]
  divergenceSpans: DivergenceSpan[]
  decoderDiffs: DecoderDiffGroup[]
  totalDivergences: number
  totalHunkChanges: number
  totalRegressions: number
  truncated: boolean
}

// ---- F2: Timing Contracts ----

export type EdgeKind = 'rising' | 'falling' | 'any'
export type TargetSearch = 'next' | 'prev'

export interface TimingContractRule {
  id: string
  name: string
  sourceCh: number
  sourceEdge: EdgeKind
  targetCh: number
  targetEdge: EdgeKind
  search: TargetSearch
  qualifierCh: number | null
  qualifierHigh: boolean
  minNs: number | null
  maxNs: number | null
  timeoutNs: number | null
}

export type TimingViolationKind = 'tooShort' | 'tooLong' | 'marginal' | 'unpaired'

export interface TimingViolation {
  srcSample: number
  dstSample: number | null
  deltaNs: number | null
  marginNs: number | null
  kind: TimingViolationKind
}

export interface TimingSamplePair {
  srcSample: number
  dstSample: number
  deltaNs: number
  marginNs: number
}

export interface HistogramBin {
  startNs: number
  endNs: number
  count: number
}

export interface TimingContractResult {
  ruleId: string
  ruleName: string
  sourceCh: number
  targetCh: number
  totalPairs: number
  passed: number
  failed: number
  marginal: number
  unpaired: number
  quantumNs: number
  quantizationWarning: string | null
  minNs: number | null
  p5Ns: number | null
  medianNs: number | null
  p95Ns: number | null
  maxNs: number | null
  worstMarginNs: number | null
  worstPair: TimingSamplePair | null
  histogramBins: HistogramBin[]
  violations: TimingViolation[]
  truncated: boolean
}

// ---- F3: Bus Pipeline Tracer ----

export type PipelineStageKind =
  | {
      kind: 'decoder'
      decoderId: number
      row?: number | null
      classFilter?: number | null
      textContains?: string | null
      groupGapUs?: number | null
    }
  | {
      kind: 'gpioEdge'
      channel: number
      edge: EdgeKind
    }
  | {
      kind: 'pwmDutyShift'
      decoderId: number
      minDeltaPct: number
    }

export interface PipelineStage {
  id: string
  label: string
  kind: PipelineStageKind
  minDelayUs: number
  maxDelayUs: number
}

export type MatchPolicy = 'strictFifo' | 'nearestPreceding'

export interface PipelineSpec {
  id: string
  name: string
  stages: PipelineStage[]
  matchPolicy: MatchPolicy
  startSample?: number | null
  endSample?: number | null
}

export type CausalTraceStatus = 'complete' | 'stalled' | 'clipped'

export type CausalRowKey =
  | { kind: 'channel'; channel: number }
  | { kind: 'decoder'; decoderId: number; row: number }

export interface CausalEvent {
  stageIndex: number
  rowKey: CausalRowKey
  startSample: number
  endSample: number
  anchorSample?: number
  summary: string
  deltaFromPrevUs: number | null
}

export interface CausalTrace {
  id: number
  status: CausalTraceStatus
  stalledAtHop: number | null
  totalUs: number
  events: CausalEvent[]
}

export interface HopLatencyStats {
  hopIndex: number
  fromStageId: string
  toStageId: string
  fromLabel: string
  toLabel: string
  count: number
  minUs: number | null
  p50Us: number | null
  p95Us: number | null
  p99Us: number | null
  maxUs: number | null
  meanUs: number | null
  sharePct: number
  stalledHere: number
  clippedHere: number
}

export interface PipelineTraceReport {
  specId: string
  specName: string
  completeCount: number
  stalledCount: number
  clippedCount: number
  totalTriggers: number
  bottleneckHopIndex: number | null
  hopStats: HopLatencyStats[]
  traces: CausalTrace[]
  truncated: boolean
  warning: string | null
}

// ---- Session State (.sr edgewise.json) ----

export type DelimiterPosition = 'start' | 'end'

export type SegmentRuleMode =
  | { mode: 'auto' }
  | { mode: 'idleGap'; gapUs: number }
  | { mode: 'delimiter'; bytes: number[]; position: DelimiterPosition }

export interface SegmentRule {
  decoderId: number
  rule: SegmentRuleMode
}

export interface SessionChannel {
  index: number
  name: string
  color: string
  visible: boolean
  trigger: TriggerCondition | null
}

export interface SessionDecoder {
  id: number
  name: string
  color: string
  visible: boolean
  config: DecoderConfig
}

export interface SessionMarkers {
  a: number | null
  b: number | null
}

export interface SessionTimingContracts {
  scope: 'full' | 'markers'
  rules: TimingContractRule[]
}

export interface SessionPipelines {
  activeSpecId: string | null
  specs: PipelineSpec[]
}

export interface SessionBookmark {
  id: string
  sample: number
  label: string
  color: string
}

export interface EdgewiseSession {
  version: number
  channels: SessionChannel[]
  channelOrder: number[]
  triggerSample?: number | null
  glitchFilter: number
  decoders: SessionDecoder[]
  markers: SessionMarkers
  bookmarks: SessionBookmark[]
  segmentRules: SegmentRule[]
  timingContracts: SessionTimingContracts
  pipelineSpecs: SessionPipelines
}

export type BusFormat = 'hex' | 'dec' | 'signed' | 'bin' | 'ascii'
export type FourState = 'x' | 'z'

export interface ScalarStateSpan {
  start: number
  end: number
  state: FourState
}

export interface BusSpan {
  start: number
  end: number
  text: string
  rawBits: string
  hasX: boolean
  hasZ: boolean
  dense: boolean
}

export interface SimSignalInfo {
  varIndex: number
  signalRef: number
  name: string
  fullName: string
  scope: string[]
  width: number
  msb: number | null
  lsb: number | null
  varType: string
}

export interface SimScopeNode {
  name: string
  fullName: string
  scopeType: string
  scopes: SimScopeNode[]
  signals: SimSignalInfo[]
}

export interface SimInspectResult {
  path: string
  format: string
  timescale: string | null
  version: string
  date: string
  totalSignals: number
  scalarCount: number
  busCount: number
  rootScopes: SimScopeNode[]
  rootSignals: SimSignalInfo[]
  needsPicker: boolean
  defaultSelection: number[]
}

export interface SimChannelMeta {
  index: number
  name: string
  fullName: string
  scope: string[]
  hasFourState: boolean
}

export interface BusTrackMeta {
  id: number
  name: string
  fullName: string
  scope: string[]
  width: number
  msb: number | null
  lsb: number | null
  transitions: number
  hasFourState: boolean
}

export interface BusTrack extends BusTrackMeta {
  format: BusFormat
  color: string
  visible: boolean
}

export interface SimulationMeta {
  path: string
  format: string
  timescale: string | null
  selectedVars: number[]
  channels: SimChannelMeta[]
  buses: BusTrackMeta[]
}

export interface SimPickerState {
  mode: 'capture' | 'reference'
  inspect: SimInspectResult
  initialSelection: number[]
}

export interface LoadedCapture {
  names: string[]
  session: EdgewiseSession | null
  sim?: SimulationMeta | null
  hasSamplerate?: boolean
}
