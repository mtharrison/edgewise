import { create } from 'zustand'
import { MARKER_COLORS } from './markers'
import {
  getActiveResolvedTheme,
  loadThemeMode,
  resolveTheme,
  saveThemeMode,
  setActiveResolvedTheme,
  type ResolvedTheme,
  type ThemeMode
} from './theme'
import type {
  AnalogChannel,
  AutoDetectResult,
  BusSpan,
  BusTrack,
  CaptureDiffReport,
  CausalTraceStatus,
  Channel,
  ClassFilter,
  DecoderInst,
  DeviceInfo,
  DiffAnchor,
  Marker,
  Measurement,
  PairedSerialDevice,
  PairedSerialIssue,
  PipelineSpec,
  PipelineTraceReport,
  PulseTrigger,
  ReferenceSummary,
  SegmentRule,
  SigrokHostStatus,
  SimPickerState,
  SimulationMeta,
  Status,
  TimingContractResult,
  TimingContractRule
} from './types'

export const PALETTE = [
  '#ff6b9a', '#ff9f43', '#ffd43b', '#51cf66', '#22d3ee', '#4dabf7', '#9775fa', '#f783ac',
  '#ffa94d', '#a9e34b', '#3bc9db', '#748ffc', '#da77f2', '#ff8787', '#63e6be', '#e599f7'
]
export const DECODER_COLORS = ['#7c6cff', '#22d3ee', '#ff9f43', '#51cf66', '#ff6b9a', '#ffd43b']
export const BOOKMARK_COLORS = MARKER_COLORS
export { MARKER_COLORS }

export function makeChannels(n: number, names?: string[]): Channel[] {
  return Array.from({ length: n }, (_, i) => ({
    index: i,
    name: names?.[i] ?? `D${i}`,
    color: PALETTE[i % PALETTE.length],
    visible: true,
    trigger: null
  }))
}

export interface View {
  /** First visible sample (fractional). */
  start: number
  /** Samples per CSS pixel. */
  spp: number
}

export interface Hover {
  sample: number
  channel: number | null
  busId?: number | null
  analogChannel?: number | null
  x: number
  y: number
}

export interface BusHover {
  busId: number
  name: string
  fullName: string
  width: number
  span: BusSpan
}

export interface AnalogHover {
  channel: number
  name: string
  unit: string
  value: number
}

export const DURATIONS = [0.001, 0.01, 0.1, 0.5, 1, 2, 5, 10, 30, 0]

export type InspectorTab = 'timing' | 'stats' | 'anomalies' | 'diff' | 'contracts' | 'pipeline'

export type DecoderPlacement = 'below' | 'above'

export type PipelineStatusFilter = 'all' | CausalTraceStatus

export interface PipelineState {
  specs: PipelineSpec[]
  activeSpecId: string | null
  report: PipelineTraceReport | null
  selectedTraceId: number | null
  statusFilter: PipelineStatusFilter
  running: boolean
  error: string | null
  reportKey: string | null
}

export type ContractScope = 'full' | 'markers'

export interface ContractBracket {
  ruleId: string
  srcCh: number
  dstCh: number
  srcSample: number
  dstSample: number | null
  label: string
  status: 'pass' | 'marginal' | 'fail'
}

export interface ContractsState {
  rules: TimingContractRule[]
  results: TimingContractResult[]
  scope: ContractScope
  selectedContractId: string | null
  selectedViolationIndex: number | null
  selectedWorstPairRuleId: string | null
  bracket: ContractBracket | null
  running: boolean
  error: string | null
  resultKey: string | null
}

export interface DiffState {
  reference: ReferenceSummary | null
  anchor: DiffAnchor
  tolNs: number
  perBurstResync: boolean
  ghostOverlay: boolean
  report: CaptureDiffReport | null
  computing: boolean
  error: string | null
  reportKey: string | null
}

export interface TableState {
  decoder: number | null
  row: number
  focus: number | null
  mode: 'table' | 'packets' | 'terminal'
  query: string
  classFilter: ClassFilter
  /** 1-based selected segment number in Packets / Segments mode. */
  segmentIndex: number
  /** Total segments (`M`) currently known for the active decoder. */
  segmentTotal: number
}

export interface OverrunRetry {
  deviceId: string
  message: string
  nextSamplerate: number
}

export interface CustomDecoderDraft {
  source: string
  filename?: string
  channels?: string
  parentId?: string
  decoderId?: number | null
  autoRun?: boolean
}

export interface State {
  devices: DeviceInfo[]
  deviceId: string | null
  deviceConnected: boolean
  /** Remembered USB serial SUMP devices (auto-reconnected by VID/PID/serialNumber). */
  pairedSerialDevices: PairedSerialDevice[]
  /** Actionable auto-reconnect issues for currently plugged-in paired serial devices. */
  pairedSerialIssues: PairedSerialIssue[]
  /** Dismissed paired-serial issue keys (cleared on explicit rescan). */
  dismissedSerialIssueKeys: string[]
  /** A full device scan (including sigrok-cli) is running. */
  scanning: boolean
  /** True while the Windows WinUSB driver helper is running (elevated via UAC). */
  installingDriver: boolean
  /** Device id that failed to open due to a missing Windows WinUSB driver. */
  driverPromptDeviceId: string | null
  /** True while installing Linux udev rules via pkexec. */
  installingUdev: boolean
  /** Device id that failed to open due to Linux USB/serial permission denied. */
  linuxUdevPromptDeviceId: string | null
  /** Manual udev command shown only if pkexec is unavailable. */
  linuxUdevFallbackCmd: string | null
  samplerate: number
  /** True when the last loaded `.sr` capture omitted `samplerate` metadata (defaulted to 1 MHz). */
  missingSamplerate: boolean
  duration: number
  /** Fraction of a timed capture kept before the trigger. */
  pretrigger: number
  /** Seconds kept before the trigger in an "Until stopped" capture. */
  pretriggerTime: number
  /** Input logic voltage threshold in volts (used on hardware with programmable DACs such as SLogic16U3). */
  voltageThreshold: number
  /** Optional pulse-width / glitch trigger condition. */
  pulseTrigger: PulseTrigger | null
  status: Status
  channels: Channel[]
  analogChannels: AnalogChannel[]
  analogHover: AnalogHover | null
  decoders: DecoderInst[]
  sigrokHost: SigrokHostStatus
  simMeta: SimulationMeta | null
  buses: BusTrack[]
  simPicker: SimPickerState | null
  busHover: BusHover | null
  decoderPlacement: DecoderPlacement
  reverseChannels: boolean
  /** Custom interleaved gutter row order (`ch:<index>` and `dec:<id>:<row>`); empty = automatic. */
  trackOrder: string[]
  view: View
  plotWidth: number
  follow: boolean
  /** Unified measurement markers & named bookmarks (A, B, C, D…). */
  markers: Marker[]
  /** Explicit `[fromId, toId]` pair scoping Range Stats, Timing Contracts, and shaded band (null = auto A→B or first two). */
  markerRange: [string, string] | null
  segmentRules: SegmentRule[]
  hover: Hover | null
  measurement: Measurement | null
  inspectorTab: InspectorTab
  autoDetect: AutoDetectResult | null
  detecting: boolean
  paletteOpen: boolean
  serialConnectOpen: boolean
  scriptsOpen: boolean
  issueReportOpen: boolean
  issueReportContextError: string | null
  customDecoderDraft: CustomDecoderDraft | null
  table: TableState
  toast: string | null
  overrunRetry: OverrunRetry | null
  diff: DiffState
  contracts: ContractsState
  pipeline: PipelineState
  theme: ThemeMode
  resolvedTheme: ResolvedTheme
}

export const useStore = create<State>(() => ({
  devices: [],
  deviceId: null,
  deviceConnected: true,
  pairedSerialDevices: [],
  pairedSerialIssues: [],
  dismissedSerialIssueKeys: [],
  scanning: false,
  installingDriver: false,
  driverPromptDeviceId: null,
  installingUdev: false,
  linuxUdevPromptDeviceId: null,
  linuxUdevFallbackCmd: null,
  samplerate: 20_000_000,
  missingSamplerate: false,
  duration: 0.1,
  pretrigger: 0.1,
  pretriggerTime: 0.1,
  voltageThreshold: 1.5,
  pulseTrigger: null,
  status: {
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
  },
  channels: makeChannels(8),
  analogChannels: [],
  analogHover: null,
  decoders: [],
  sigrokHost: {
    available: false,
    protocolVersion: 1,
    pythonPath: null,
    pythonVersion: null,
    dirs: [],
    customDir: null,
    decoders: [],
    error: null
  },
  simMeta: null,
  buses: [],
  simPicker: null,
  busHover: null,
  decoderPlacement: 'below',
  reverseChannels: false,
  trackOrder: [],
  view: { start: 0, spp: 1000 },
  plotWidth: 1000,
  follow: true,
  markers: [],
  markerRange: null,
  segmentRules: [],
  hover: null,
  measurement: null,
  inspectorTab: 'timing',
  autoDetect: null,
  detecting: false,
  paletteOpen: false,
  serialConnectOpen: false,
  scriptsOpen: false,
  issueReportOpen: false,
  issueReportContextError: null,
  customDecoderDraft: null,
  table: {
    decoder: null,
    row: 0,
    focus: null,
    mode: 'table',
    query: '',
    classFilter: 'all',
    segmentIndex: 1,
    segmentTotal: 0
  },
  toast: null,
  overrunRetry: null,
  diff: {
    reference: null,
    anchor: 'trigger',
    tolNs: 50,
    perBurstResync: false,
    ghostOverlay: true,
    report: null,
    computing: false,
    error: null,
    reportKey: null
  },
  contracts: {
    rules: [],
    results: [],
    scope: 'full',
    selectedContractId: null,
    selectedViolationIndex: null,
    selectedWorstPairRuleId: null,
    bracket: null,
    running: false,
    error: null,
    resultKey: null
  },
  pipeline: {
    specs: [],
    activeSpecId: null,
    report: null,
    selectedTraceId: null,
    statusFilter: 'all',
    running: false,
    error: null,
    reportKey: null
  },
  theme: loadThemeMode(),
  resolvedTheme: getActiveResolvedTheme()
}))

export const set = useStore.setState
export const get = useStore.getState

export function setTheme(mode: ThemeMode) {
  saveThemeMode(mode)
  const resolved = resolveTheme(mode)
  setActiveResolvedTheme(resolved)
  set({ theme: mode, resolvedTheme: resolved })
}

export function syncSystemTheme() {
  const { theme } = get()
  const resolved = resolveTheme(theme)
  setActiveResolvedTheme(resolved)
  if (get().resolvedTheme !== resolved) set({ resolvedTheme: resolved })
}
