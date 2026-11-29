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
}

/** The `sigrok-cli` found by the last full scan, or where to download one. */
export interface SigrokStatus {
  found: boolean
  path: string | null
  version: string | null
  download: string | null
}

export type AcqState = 'idle' | 'starting' | 'waiting' | 'running' | 'done' | 'error'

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

export interface DetectedProtocol {
  kind: DecoderKind
  label: string
  detail: string
  confidence: number
  channels: number[]
  suggestedNames: SuggestedName[]
  config: DecoderConfig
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

export interface Bookmark {
  id: string
  sample: number
  label: string
  color: string
}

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

export type DecoderKind = 'uart' | 'i2c' | 'spi' | 'can' | 'onewire' | 'i2s' | 'parallel' | 'ws2812' | 'pwm'

export type DecoderConfig = { kind: DecoderKind } & Record<string, string | number | boolean | number[] | null>

export interface DecoderInst {
  id: number
  name: string
  color: string
  config: DecoderConfig
  rows: string[]
  visible: boolean
}

export type ClassFilter = 'all' | 'errors' | 'data' | 'address' | 'control'

export const ANN = { DATA: 0, ADDRESS: 1, CONTROL: 2, ACK: 3, WARN: 4, ERROR: 5, DENSE: 255 } as const
