export interface VoltageThresholdSpec {
  min: number
  max: number
  step: number
  default: number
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

export interface DetectedProtocol {
  kind: NativeDecoderKind
  label: string
  detail: string
  confidence: number
  channels: number[]
  suggestedNames: SuggestedName[]
  config: NativeDecoderConfig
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

export type NativeDecoderKind = 'uart' | 'i2c' | 'spi' | 'can' | 'onewire' | 'i2s' | 'parallel' | 'ws2812' | 'pwm'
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

export type NativeDecoderConfig = { kind: NativeDecoderKind } & Record<string, string | number | boolean | number[] | null>
export type DecoderConfig = NativeDecoderConfig | SigrokDecoderConfig

export function isSigrokConfig(cfg: DecoderConfig): cfg is SigrokDecoderConfig {
  return cfg.kind === 'sigrok'
}

export function isStackedConfig(cfg: DecoderConfig): cfg is SigrokDecoderConfig & { parentId: number } {
  return cfg.kind === 'sigrok' && typeof cfg.parentId === 'number'
}

export function nativeDecoderOutputs(kind: NativeDecoderKind): string[] {
  switch (kind) {
    case 'i2c':
      return ['i2c']
    case 'spi':
      return ['spi']
    case 'uart':
      return ['uart']
    case 'onewire':
      return ['onewire_link']
    case 'can':
      return ['can']
    default:
      return []
  }
}

export function decoderOutputs(d: Pick<DecoderInst, 'config' | 'sigrokMeta'>): string[] {
  if (isSigrokConfig(d.config)) {
    return d.sigrokMeta?.outputs ?? []
  }
  return nativeDecoderOutputs(d.config.kind)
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
}
