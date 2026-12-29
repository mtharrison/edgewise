import { DECODER_DEFAULTS, decoderChannels, sameFx2Model } from './actions'
import { DURATIONS, makeChannels, type DecoderPlacement, type State } from './store'
import { isStackedConfig, type Channel, type DecoderConfig, type DeviceInfo, type PairedSerialDevice, type TriggerCondition } from './types'

/** The capture settings kept across launches (spec: app-shell, Remembered capture settings). */
export interface SavedChannel {
  name: string
  color: string
  visible: boolean
  trigger: TriggerCondition | null
}

export interface SavedDecoder {
  config: DecoderConfig
  visible: boolean
  /** Index of parent decoder in `Saved.decoders` when stacked. */
  parentIndex?: number
}

export interface Saved {
  version: 1
  deviceId: string | null
  samplerate: number
  duration: number
  pretrigger: number
  pretriggerTime: number
  /** Optional programmable input voltage threshold in volts (omitted when default 1.5 V). */
  voltageThreshold?: number
  channels: (SavedChannel | null)[]
  /** Optional display ordering of hardware channel indices (omitted when default 0..n-1). */
  channelOrder?: number[]
  /** Optional decoder row placement relative to signals (omitted when default 'below'). */
  decoderPlacement?: DecoderPlacement
  /** Optional reversed bottom-up channel order (omitted when false). */
  reverseChannels?: boolean
  /** Optional custom interleaved track order (`c:<ch>` and `d:<decoderIdx>:<row>`). */
  trackOrder?: string[]
  decoders: SavedDecoder[]
}

const KEY = 'edgewise.settings'
const SERIAL_DEFAULTS_KEY = 'edgewise.serialDefaults'
const PAIRED_SERIAL_KEY = 'edgewise.pairedSerialDevices'
export const SERIAL_BAUD_RATES = [115200, 921600, 57600, 230400, 460800, 1000000] as const
/** 0 = Auto (probes 115200 first, then 921600). */
export const DEFAULT_SERIAL_BAUD = 0

export interface SerialConnectDefaults {
  portName: string
  baudRate: number
}

export function pairedSerialKey(entry: Pick<PairedSerialDevice, 'vid' | 'pid' | 'serialNumber'>): string {
  return `${entry.vid.toString(16).padStart(4, '0')}:${entry.pid.toString(16).padStart(4, '0')}:${entry.serialNumber}`
}

export function samePairedSerial(
  a: Pick<PairedSerialDevice, 'vid' | 'pid' | 'serialNumber'>,
  b: Pick<PairedSerialDevice, 'vid' | 'pid' | 'serialNumber'>
): boolean {
  return a.vid === b.vid && a.pid === b.pid && a.serialNumber === b.serialNumber
}
const DEFAULT_DURATION = 0.1
const DEFAULT_PRETRIGGER = 0.1
const DEFAULT_PRETRIGGER_TIME = 0.1
const DEFAULT_VOLTAGE_THRESHOLD = 1.5
const TRIGGERS: (TriggerCondition | null)[] = [null, 'rising', 'falling', 'edge', 'high', 'low']

const SAVED_TRACK_RE = /^(?:c:\d+|d:\d+:\d+)$/

const roundTenth = (v: number) => Math.round(v * 10) / 10

export function clampThreshold(v: number, min: number, max: number, step = 0.1): number {
  const clamped = Math.min(max, Math.max(min, v))
  const inv = step > 0 ? Math.round(1 / step) : 10
  return Math.round(clamped * inv) / inv
}

export function toSaved(
  s: Pick<State, 'deviceId' | 'samplerate' | 'duration' | 'pretrigger' | 'pretriggerTime' | 'channels' | 'decoders'> &
    Partial<Pick<State, 'decoderPlacement' | 'reverseChannels' | 'trackOrder' | 'voltageThreshold'>>
): Saved {
  // Store channels indexed by hardware index for backward compatibility with v1 settings.
  const byIndex: (SavedChannel | null)[] = Array.from({ length: s.channels.length }, () => null)
  for (const c of s.channels) {
    byIndex[c.index] = { name: c.name, color: c.color, visible: c.visible, trigger: c.trigger }
  }
  const order = s.channels.map((c) => c.index)
  const isDefaultOrder = order.every((idx, pos) => idx === pos)
  const decIdToIdx = new Map<number, number>(s.decoders.map((d, idx) => [d.id, idx]))
  const savedTrackOrder: string[] = []
  for (const key of s.trackOrder ?? []) {
    if (key.startsWith('ch:')) {
      const ch = Number(key.slice(3))
      if (Number.isInteger(ch) && ch >= 0) savedTrackOrder.push(`c:${ch}`)
    } else if (key.startsWith('dec:')) {
      const parts = key.split(':')
      const id = Number(parts[1])
      const row = Number(parts[2])
      const idx = decIdToIdx.get(id)
      if (idx !== undefined && Number.isInteger(row) && row >= 0) savedTrackOrder.push(`d:${idx}:${row}`)
    }
  }
  return {
    version: 1,
    deviceId: s.deviceId,
    samplerate: s.samplerate,
    duration: s.duration,
    pretrigger: s.pretrigger,
    pretriggerTime: s.pretriggerTime,
    ...(typeof s.voltageThreshold === 'number' &&
    Number.isFinite(s.voltageThreshold) &&
    roundTenth(s.voltageThreshold) !== DEFAULT_VOLTAGE_THRESHOLD
      ? { voltageThreshold: roundTenth(s.voltageThreshold) }
      : {}),
    channels: byIndex,
    ...(isDefaultOrder ? {} : { channelOrder: order }),
    ...(s.decoderPlacement === 'above' ? { decoderPlacement: 'above' as const } : {}),
    ...(s.reverseChannels ? { reverseChannels: true } : {}),
    ...(savedTrackOrder.length > 0 ? { trackOrder: savedTrackOrder } : {}),
    decoders: s.decoders.map(({ config, visible }) => {
      if (isStackedConfig(config)) {
        const parentIndex = decIdToIdx.get(config.parentId)
        const { parentId: _drop, ...rest } = config
        return { config: rest, visible, ...(parentIndex !== undefined ? { parentIndex } : {}) }
      }
      return { config, visible }
    })
  }
}

const isObj = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v)

function parseChannel(v: unknown): SavedChannel | null {
  if (!isObj(v)) return null
  const { name, color, visible, trigger } = v
  if (typeof name !== 'string' || typeof color !== 'string' || typeof visible !== 'boolean') return null
  if (!TRIGGERS.includes(trigger as TriggerCondition | null)) return null
  return { name, color, visible, trigger: trigger as TriggerCondition | null }
}

function parseDecoder(v: unknown): SavedDecoder | null {
  if (!isObj(v) || !isObj(v.config)) return null
  const kind = v.config.kind
  if (kind === 'sigrok') {
    const decoderId = v.config.decoderId
    if (typeof decoderId !== 'string' || !decoderId.trim()) return null
    const channels: Record<string, number | null> = {}
    if (isObj(v.config.channels)) {
      for (const [k, val] of Object.entries(v.config.channels)) {
        if (val === null || (typeof val === 'number' && Number.isInteger(val) && val >= 0)) {
          channels[k] = val
        }
      }
    }
    const options: Record<string, string | number> = {}
    if (isObj(v.config.options)) {
      for (const [k, val] of Object.entries(v.config.options)) {
        if (typeof val === 'string' || (typeof val === 'number' && Number.isFinite(val))) {
          options[k] = val
        }
      }
    }
    const parentIndex =
      typeof v.parentIndex === 'number' && Number.isInteger(v.parentIndex) && v.parentIndex >= 0
        ? v.parentIndex
        : undefined
    return {
      config: { kind: 'sigrok', decoderId: decoderId.trim(), channels, options },
      visible: typeof v.visible === 'boolean' ? v.visible : true,
      ...(parentIndex !== undefined ? { parentIndex } : {})
    }
  }
  if (typeof kind !== 'string' || !(kind in DECODER_DEFAULTS)) return null
  const defaults = DECODER_DEFAULTS[kind as keyof typeof DECODER_DEFAULTS]
  const config: Record<string, string | number | boolean | number[] | null | undefined> = { ...defaults }
  for (const [k, val] of Object.entries(v.config)) {
    if (!(k in defaults)) continue
    const def = defaults[k]
    if (Array.isArray(def)) {
      if (Array.isArray(val) && val.every((n) => typeof n === 'number')) config[k] = val as number[]
      continue
    }
    // Numeric fields may be null (e.g. an unused SPI or Parallel clock/enable line).
    const ok = typeof val === typeof def || (val === null && typeof def === 'number') || (def === null && typeof val === 'number')
    if (ok) config[k] = val as string | number | boolean | null
  }
  const parentIndex =
    typeof v.parentIndex === 'number' && Number.isInteger(v.parentIndex) && v.parentIndex >= 0
      ? v.parentIndex
      : undefined
  return {
    config: config as DecoderConfig,
    visible: typeof v.visible === 'boolean' ? v.visible : true,
    ...(parentIndex !== undefined ? { parentIndex } : {})
  }
}

/** Reads saved settings; `null` if missing, unreadable or from an unknown version. */
export function parseSaved(text: string | null): Saved | null {
  if (!text) return null
  let v: unknown
  try {
    v = JSON.parse(text)
  } catch {
    return null
  }
  if (!isObj(v) || v.version !== 1) return null
  const {
    deviceId,
    samplerate,
    duration,
    pretrigger,
    pretriggerTime,
    voltageThreshold,
    channels,
    channelOrder,
    decoderPlacement,
    reverseChannels,
    trackOrder,
    decoders
  } = v
  const parsedOrder =
    Array.isArray(channelOrder) && channelOrder.every((n) => typeof n === 'number' && Number.isInteger(n) && n >= 0)
      ? (channelOrder as number[])
      : undefined
  const parsedPlacement: DecoderPlacement | undefined = decoderPlacement === 'above' ? 'above' : undefined
  const parsedReverse = reverseChannels === true ? true : undefined
  const parsedTrackOrder =
    Array.isArray(trackOrder) && trackOrder.length > 0
      ? trackOrder.filter((k): k is string => typeof k === 'string' && SAVED_TRACK_RE.test(k))
      : undefined
  const parsedThreshold =
    typeof voltageThreshold === 'number' && Number.isFinite(voltageThreshold) && voltageThreshold >= 0 && voltageThreshold <= 6
      ? roundTenth(voltageThreshold)
      : undefined
  return {
    version: 1,
    deviceId: typeof deviceId === 'string' ? deviceId : null,
    samplerate: typeof samplerate === 'number' ? samplerate : 0,
    duration: typeof duration === 'number' && DURATIONS.includes(duration) ? duration : DEFAULT_DURATION,
    pretrigger: typeof pretrigger === 'number' && pretrigger >= 0 && pretrigger <= 0.9 ? pretrigger : DEFAULT_PRETRIGGER,
    pretriggerTime:
      typeof pretriggerTime === 'number' && pretriggerTime >= 0 && pretriggerTime <= 1 ? pretriggerTime : DEFAULT_PRETRIGGER_TIME,
    ...(parsedThreshold !== undefined && parsedThreshold !== DEFAULT_VOLTAGE_THRESHOLD
      ? { voltageThreshold: parsedThreshold }
      : {}),
    channels: Array.isArray(channels) ? channels.map(parseChannel) : [],
    ...(parsedOrder ? { channelOrder: parsedOrder } : {}),
    ...(parsedPlacement ? { decoderPlacement: parsedPlacement } : {}),
    ...(parsedReverse ? { reverseChannels: parsedReverse } : {}),
    ...(parsedTrackOrder && parsedTrackOrder.length > 0 ? { trackOrder: parsedTrackOrder } : {}),
    decoders: Array.isArray(decoders) ? decoders.map(parseDecoder).filter((d): d is SavedDecoder => d !== null) : []
  }
}

export function load(): Saved | null {
  try {
    return parseSaved(localStorage.getItem(KEY))
  } catch {
    return null
  }
}

export function save(saved: Saved) {
  try {
    localStorage.setItem(KEY, JSON.stringify(saved))
  } catch {}
}

/** Parses last-used serial popover defaults (convenience only; never auto-probed on startup). */
export function parseSerialDefaults(text: string | null): SerialConnectDefaults | null {
  if (!text) return null
  let v: unknown
  try {
    v = JSON.parse(text)
  } catch {
    return null
  }
  if (!isObj(v)) return null
  const portName = typeof v.portName === 'string' ? v.portName.trim() : ''
  const baudRate =
    typeof v.baudRate === 'number' && Number.isInteger(v.baudRate) && v.baudRate >= 0
      ? v.baudRate
      : DEFAULT_SERIAL_BAUD
  if (!portName && baudRate === DEFAULT_SERIAL_BAUD) return null
  return { portName, baudRate }
}

export function loadSerialDefaults(): SerialConnectDefaults | null {
  try {
    return parseSerialDefaults(localStorage.getItem(SERIAL_DEFAULTS_KEY))
  } catch {
    return null
  }
}

export function saveSerialDefaults(defaults: SerialConnectDefaults) {
  try {
    localStorage.setItem(SERIAL_DEFAULTS_KEY, JSON.stringify(defaults))
  } catch {}
}

/** Parses persisted paired USB serial devices (matched by vid, pid, and USB serial number). */
export function parsePairedSerialDevices(text: string | null): PairedSerialDevice[] {
  if (!text) return []
  let raw: unknown
  try {
    raw = JSON.parse(text)
  } catch {
    return []
  }
  if (!Array.isArray(raw)) return []
  const out: PairedSerialDevice[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (!isObj(item)) continue
    const { vid, pid, serialNumber, baudRate, name } = item
    if (
      typeof vid !== 'number' ||
      !Number.isInteger(vid) ||
      vid < 0 ||
      vid > 0xffff ||
      typeof pid !== 'number' ||
      !Number.isInteger(pid) ||
      pid < 0 ||
      pid > 0xffff ||
      typeof serialNumber !== 'string'
    ) {
      continue
    }
    const trimmedSerial = serialNumber.trim()
    if (!trimmedSerial) continue
    const validBaud =
      typeof baudRate === 'number' && Number.isInteger(baudRate) && baudRate >= 0 ? baudRate : DEFAULT_SERIAL_BAUD
    const entry: PairedSerialDevice = {
      vid,
      pid,
      serialNumber: trimmedSerial,
      baudRate: validBaud,
      ...(typeof name === 'string' && name.trim() ? { name: name.trim() } : {})
    }
    const key = pairedSerialKey(entry)
    if (seen.has(key)) continue
    seen.add(key)
    out.push(entry)
  }
  return out
}

export function loadPairedSerialDevices(): PairedSerialDevice[] {
  try {
    return parsePairedSerialDevices(localStorage.getItem(PAIRED_SERIAL_KEY))
  } catch {
    return []
  }
}

export function savePairedSerialDevices(entries: PairedSerialDevice[]) {
  try {
    localStorage.setItem(PAIRED_SERIAL_KEY, JSON.stringify(entries))
  } catch {}
}

/** `n` default channels with the given per-index settings laid over them. */
export function overlayChannels(n: number, over: (SavedChannel | null)[], order?: number[]): Channel[] {
  const list = makeChannels(n).map((c, i) => (over[i] ? { ...c, ...over[i], index: i } : c))
  if (!order?.length) return list
  const seen = new Set<number>()
  const ordered: Channel[] = []
  for (const idx of order) {
    if (idx >= 0 && idx < n && !seen.has(idx)) {
      seen.add(idx)
      ordered.push(list[idx])
    }
  }
  for (const c of list) {
    if (!seen.has(c.index)) ordered.push(c)
  }
  return ordered
}

export interface Fitted {
  deviceId: string
  samplerate: number
  voltageThreshold: number
  channels: Channel[]
  decoderPlacement: DecoderPlacement
  reverseChannels: boolean
  trackOrder: string[]
  decoders: SavedDecoder[]
}

/** Fits saved settings to the listed devices; `null` if no device is listed. */
export function fitToDevice(saved: Saved, devices: DeviceInfo[]): Fitted | null {
  const { deviceId } = saved
  const dev =
    (deviceId && (devices.find((d) => d.id === deviceId) ?? devices.find((d) => sameFx2Model(d.id, deviceId)))) || devices[0]
  if (!dev) return null
  const oldToNewIdx = new Map<number, number>()
  const decoders: SavedDecoder[] = []
  // Admit root decoders whose channels fit, then iteratively admit stacked children whose parents were admitted.
  let progress = true
  while (progress) {
    progress = false
    saved.decoders.forEach((d, oldIdx) => {
      if (oldToNewIdx.has(oldIdx)) return
      if (d.parentIndex !== undefined) {
        const mappedParent = oldToNewIdx.get(d.parentIndex)
        if (mappedParent === undefined) return
        oldToNewIdx.set(oldIdx, decoders.length)
        decoders.push({ ...d, parentIndex: mappedParent })
        progress = true
        return
      }
      if (decoderChannels(d.config).every((ch) => ch < dev.channels)) {
        oldToNewIdx.set(oldIdx, decoders.length)
        decoders.push(d)
        progress = true
      }
    })
  }
  const trackOrder: string[] = []
  for (const key of saved.trackOrder ?? []) {
    if (key.startsWith('c:')) {
      const ch = Number(key.slice(2))
      if (Number.isInteger(ch) && ch >= 0 && ch < dev.channels) trackOrder.push(key)
    } else if (key.startsWith('d:')) {
      const parts = key.split(':')
      const newIdx = oldToNewIdx.get(Number(parts[1]))
      const row = Number(parts[2])
      if (newIdx !== undefined && Number.isInteger(row) && row >= 0) trackOrder.push(`d:${newIdx}:${row}`)
    }
  }
  const baseThreshold = saved.voltageThreshold ?? dev.voltageThreshold?.default ?? DEFAULT_VOLTAGE_THRESHOLD
  const fittedThreshold = dev.voltageThreshold
    ? clampThreshold(baseThreshold, dev.voltageThreshold.min, dev.voltageThreshold.max, dev.voltageThreshold.step)
    : baseThreshold
  return {
    deviceId: dev.id,
    samplerate: dev.samplerates.includes(saved.samplerate) ? saved.samplerate : dev.defaultSamplerate,
    voltageThreshold: fittedThreshold,
    channels: overlayChannels(dev.channels, saved.channels, saved.channelOrder),
    decoderPlacement: saved.decoderPlacement ?? 'below',
    reverseChannels: saved.reverseChannels ?? false,
    trackOrder,
    decoders
  }
}
