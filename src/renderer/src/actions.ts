import { bridge, engine } from './api'
import { fmtTime } from './format'
import { fitToDevice, overlayChannels, type Saved, type SavedDecoder } from './settings'
import { BOOKMARK_COLORS, DECODER_COLORS, get, makeChannels, set, useStore } from './store'
import type {
  DecoderConfig,
  DecoderInst,
  DecoderKind,
  DetectedProtocol,
  DeviceInfo,
  PulseTrigger,
  Status,
  TriggerCondition
} from './types'
import { clampViewTo, frameRange, viewPath, type ViewRange } from './view'

const TRIGGER_CYCLE: (TriggerCondition | null)[] = [null, 'rising', 'falling', 'edge', 'high', 'low']

export function toast(msg: string) {
  set({ toast: msg })
  setTimeout(() => get().toast === msg && set({ toast: null }), 4000)
}

/**
 * True if two device ids are the same FX2 board model (matched by USB vendor:product
 * id, ignoring the port). Ids are `fx2:{vid}:{pid}:{port}` (see
 * `crates/logic-core/src/devices/fx2lafw.rs`); non-fx2 ids (e.g. the demo device)
 * never match.
 */
export function sameFx2Model(idA: string, idB: string): boolean {
  const vidPid = (id: string) => {
    const [driver, vid, pid] = id.split(':')
    return driver === 'fx2' && vid && pid ? `${vid}:${pid}` : null
  }
  const a = vidPid(idA)
  return a !== null && a === vidPid(idB)
}

let pendingRestore: Saved | null = null

/**
 * Applies the device-independent saved settings now and keeps the rest for the next
 * `refreshDevices()`, which fits them to the listed devices.
 */
export function restoreSettings(saved: Saved | null) {
  pendingRestore = saved
  if (saved) set({ duration: saved.duration, pretrigger: saved.pretrigger, pretriggerTime: saved.pretriggerTime })
}

/**
 * Lists devices and fits the selection to them. With `rescan` it runs the full scan,
 * including sigrok-cli, which can take seconds; a plain refresh during that scan is
 * skipped so it cannot fit remembered settings to a list without the sigrok devices.
 */
export async function refreshDevices({ rescan = false } = {}) {
  let list: DeviceInfo[]
  if (rescan) {
    set({ scanning: true })
    try {
      list = await engine.rescanDevices()
    } finally {
      set({ scanning: false })
    }
  } else {
    if (get().scanning) return
    list = await engine.listDevices()
  }
  const fitted = pendingRestore && fitToDevice(pendingRestore, list)
  pendingRestore = null
  if (fitted) {
    const { deviceId, samplerate, channels } = fitted
    set({ devices: list, deviceConnected: true, deviceId, samplerate, channels })
    await restoreDecoders(fitted.decoders)
    return
  }
  const { deviceId, devices: prevDevices } = get()
  if (deviceId === null) {
    set({ devices: list, deviceConnected: true })
    if (list.length) selectDevice(list[0].id)
    return
  }
  if (list.find((d) => d.id === deviceId)) {
    set({ devices: list, deviceConnected: true })
    return
  }
  const reappeared = list.find((d) => sameFx2Model(d.id, deviceId))
  if (reappeared) {
    set({ devices: list })
    selectDevice(reappeared.id)
    return
  }
  const remembered = prevDevices.find((d) => d.id === deviceId)
  set({ devices: remembered ? [...list, remembered] : list, deviceConnected: false })
}

export function selectDevice(id: string) {
  const { devices, deviceId: prevId, deviceConnected } = get()
  const dev = devices.find((d) => d.id === id)
  if (!dev) return
  const rate = dev.samplerates.includes(get().samplerate) ? get().samplerate : dev.defaultSamplerate
  // A disconnected selection is only remembered so the picker can show it; once the
  // user picks something else it must not be reselected if it reappears.
  const nextDevices = !deviceConnected && prevId && prevId !== id ? devices.filter((d) => d.id !== prevId) : devices
  set({ deviceId: id, samplerate: rate, deviceConnected: true, devices: nextDevices })
  if (get().channels.length !== dev.channels) set({ channels: makeChannels(dev.channels) })
}

/** Puts every remembered capture setting back to its default; the capture is untouched. */
export function resetSettings() {
  const { status, decoders, devices } = get()
  if (isBusy(status)) return
  pendingRestore = null
  for (const d of decoders) engine.removeDecoder(d.id)
  const { duration, pretrigger, pretriggerTime, samplerate, table } = useStore.getInitialState()
  set({ decoders: [], table, duration, pretrigger, pretriggerTime, samplerate, pulseTrigger: null })
  if (devices.length) selectDevice(devices[0].id)
  set({ channels: makeChannels(get().channels.length) })
}

export function isBusy(s: Status) {
  return s.state === 'starting' || s.state === 'waiting' || s.state === 'running'
}

export async function startCapture() {
  const { deviceId, deviceConnected, samplerate, duration, channels, pretrigger, pretriggerTime, pulseTrigger } = get()
  if (!deviceId) return toast('No device selected')
  if (!deviceConnected) return toast("Device isn't connected")
  const dev = get().devices.find((d) => d.id === deviceId)
  if (dev?.missingFirmware) {
    if (!(await bridge.chooseFirmware(dev.missingFirmware))) return
    await refreshDevices()
  }
  const trigger = channels.filter((c) => c.trigger).map((c) => ({ channel: c.index, condition: c.trigger! }))
  const sampleLimit = duration === 0 ? 0 : Math.round(duration * samplerate)
  try {
    set({ follow: true, markers: { a: null, b: null }, bookmarks: [], autoDetect: null })
    await engine.start({
      deviceId,
      samplerate,
      sampleLimit,
      trigger,
      ...(pulseTrigger ? { pulseTrigger } : {}),
      pretrigger,
      pretriggerTime
    })
    await pollStatus()
  } catch (e) {
    toast(String((e as Error).message ?? e))
  }
}

export async function stopCapture() {
  await engine.stop()
  await pollStatus()
}

export function toggleCapture() {
  if (isBusy(get().status)) stopCapture()
  else startCapture()
}

/** Discards the current capture once confirmed; keeps settings and decoders. */
export async function clearCapture() {
  const { status } = get()
  if (isBusy(status) || status.samples === 0) return
  if (!(await bridge.confirmClear())) return
  await engine.clear()
  set({ markers: { a: null, b: null }, bookmarks: [], measurement: null, autoDetect: null })
  await pollStatus()
}

export async function setGlitchFilter(minSamples: number) {
  const { status } = get()
  if (isBusy(status) || status.samples === 0) return
  await engine.setGlitchFilter(minSamples)
  await pollStatus()
  toast(minSamples > 1 ? `Glitch filter: suppressing pulses < ${minSamples} samples` : 'Glitch filter off (raw capture)')
}

let lastDecodeAt = 0
let lastCaptureId = -1
let lastState = ''
let lastKeptCaptureId = -1

/** Poll engine status; re-run decoders when the capture changes. */
export async function pollStatus() {
  const s = await engine.status()
  const prev = get().status
  const changed = (Object.keys(s) as (keyof Status)[]).some((k) => s[k] !== prev[k])
  if (changed) set({ status: s })
  // Follow the channel count of an actual capture, keeping the current channel settings
  // by index. Before anything is captured the channel list belongs to the device.
  if (s.samples > 0 && s.channels !== get().channels.length) {
    const cur = get().channels
    const byIdx = Array.from({ length: cur.length }, () => null as any)
    for (const c of cur) byIdx[c.index] = c
    set({ channels: overlayChannels(s.channels, byIdx) })
  }

  const newCapture = s.captureId !== lastCaptureId
  const finished = lastState !== s.state && (s.state === 'done' || s.state === 'error')
  const live = s.state === 'running' && performance.now() - lastDecodeAt > 1000
  if (newCapture || finished || live) {
    lastCaptureId = s.captureId
    lastDecodeAt = performance.now()
    for (const d of get().decoders) engine.decode(d.id)
  }
  if (finished && s.state === 'error' && s.message) toast(s.message)
  if (s.pretriggerKept !== null && s.captureId !== lastKeptCaptureId) {
    lastKeptCaptureId = s.captureId
    toast(`Kept ${fmtTime(s.pretriggerKept)} before the trigger (memory limit)`)
  }
  lastState = s.state
  if (get().follow && s.samples > 0) fit()
}

// ---- view ----

export function fit() {
  const { status, plotWidth } = get()
  const n = Math.max(status.samples, 1)
  set({ view: { start: 0, spp: n / Math.max(plotWidth, 1) } })
}

export function clampView(start: number, spp: number) {
  const { status, plotWidth } = get()
  return clampViewTo(start, spp, status.samples, plotWidth, status.samplerate)
}

export function zoomAt(factor: number, x: number) {
  const { view } = get()
  const sample = view.start + x * view.spp
  const spp = view.spp * factor
  set({ view: clampView(sample - x * spp, spp), follow: false })
}

export function panBy(px: number) {
  const { view } = get()
  set({ view: clampView(view.start + px * view.spp, view.spp), follow: false })
}

export function centerOn(sample: number, width?: number) {
  const { view, plotWidth } = get()
  let spp = view.spp
  if (width && width / spp < 24) spp = Math.max(width / (plotWidth / 8), 1 / 64)
  set({ view: clampView(sample - (plotWidth / 2) * spp, spp), follow: false })
}

let glide = 0

const reduceMotion = () => typeof matchMedia !== 'undefined' && matchMedia('(prefers-reduced-motion: reduce)').matches

/**
 * Moves the view to `to` along a smooth zoom-and-pan path. Anything else that sets the view
 * meanwhile (pan, zoom, fit) takes over, and the glide stops where it is.
 */
function glideTo(to: ViewRange) {
  cancelAnimationFrame(glide)
  const { view: from, plotWidth } = get()
  const path = viewPath(from, to, plotWidth)
  if (reduceMotion() || !Number.isFinite(path.length) || path.length < 1e-3) return set({ view: to })
  const ms = Math.min(180 + 110 * path.length, 480)
  const t0 = performance.now()
  let last = from
  if (get().measurement) set({ measurement: null })
  const step = (now: number) => {
    if (get().view !== last) return
    const t = Math.min((now - t0) / ms, 1)
    last = t < 1 ? path.at(1 - (1 - t) ** 3) : to
    set({ view: last })
    if (t < 1) glide = requestAnimationFrame(step)
  }
  glide = requestAnimationFrame(step)
}

/** Glides the view so [start, end] fills the plot width with a small margin. */
export function frameSpan(start: number, end: number) {
  const v = frameRange(start, end, get().plotWidth)
  set({ follow: false })
  glideTo(clampView(v.start, v.spp))
}

/** Glides to center on a single sample (e.g., bookmark or edge). */
export function glideToSample(sample: number, width?: number) {
  const { view, plotWidth } = get()
  let spp = view.spp
  if (width && width / spp < 24) spp = Math.max(width / (plotWidth / 8), 1 / 64)
  set({ follow: false })
  glideTo(clampView(sample - (plotWidth / 2) * spp, spp))
}

// ---- channels ----

export function cycleTrigger(index: number) {
  set({
    channels: get().channels.map((c) =>
      c.index === index ? { ...c, trigger: TRIGGER_CYCLE[(TRIGGER_CYCLE.indexOf(c.trigger) + 1) % TRIGGER_CYCLE.length] } : c
    )
  })
}

export function setTrigger(index: number, trigger: TriggerCondition | null) {
  set({ channels: get().channels.map((c) => (c.index === index ? { ...c, trigger } : c)) })
}

export function setPulseTrigger(pulseTrigger: PulseTrigger | null) {
  set({ pulseTrigger })
}

export function updateChannel(index: number, patch: Partial<{ name: string; visible: boolean; color: string }>) {
  set({ channels: get().channels.map((c) => (c.index === index ? { ...c, ...patch } : c)) })
}

export function showAllChannels() {
  set({ channels: get().channels.map((c) => ({ ...c, visible: true })) })
}

/** Move channel `fromHardwareIndex` before `toHardwareIndex` in the display order. */
export function reorderChannels(fromIndex: number, toIndex: number) {
  if (fromIndex === toIndex) return
  const list = [...get().channels]
  const a = list.findIndex((c) => c.index === fromIndex)
  const b = list.findIndex((c) => c.index === toIndex)
  if (a < 0 || b < 0) return
  const [moved] = list.splice(a, 1)
  list.splice(b, 0, moved)
  set({ channels: list })
}

/** Ordered channel names by hardware channel index (0..n-1) for engine calls. */
export function hardwareChannelNames(): string[] {
  const chs = get().channels
  const out = Array.from({ length: chs.length }, (_, i) => `D${i}`)
  for (const c of chs) {
    if (c.index >= 0 && c.index < out.length) out[c.index] = c.name
  }
  return out
}

// ---- bookmarks ----

export function addBookmark(sample: number, label?: string) {
  const existing = get().bookmarks
  const n = existing.length + 1
  const id = `bm-${Date.now()}-${n}`
  const bm = {
    id,
    sample: Math.round(sample),
    label: label?.trim() || `Mark ${n}`,
    color: BOOKMARK_COLORS[(n - 1) % BOOKMARK_COLORS.length]
  }
  set({ bookmarks: [...existing, bm].sort((a, b) => a.sample - b.sample) })
  toast(`Added bookmark "${bm.label}"`)
}

export function removeBookmark(id: string) {
  set({ bookmarks: get().bookmarks.filter((b) => b.id !== id) })
}

export function renameBookmark(id: string, label: string) {
  set({ bookmarks: get().bookmarks.map((b) => (b.id === id ? { ...b, label: label.trim() || b.label } : b)) })
}

// ---- decoders ----

export const DECODER_DEFAULTS: Record<DecoderKind, DecoderConfig> = {
  uart: { kind: 'uart', channel: 0, baud: 115200, dataBits: 8, parity: 'none', stopBits: 1, invert: false, msbFirst: false, format: 'ascii' },
  i2c: { kind: 'i2c', scl: 1, sda: 2, format: 'hex' },
  spi: { kind: 'spi', clk: 3, mosi: 4, miso: 5, cs: 6, csActiveLow: true, cpol: 0, cpha: 0, wordBits: 8, msbFirst: true, format: 'hex' },
  can: { kind: 'can', channel: 0, bitrate: 500000, samplePoint: 0.75, invert: false, format: 'hex' },
  onewire: { kind: 'onewire', channel: 0, overdrive: false, format: 'hex' },
  i2s: { kind: 'i2s', sck: 0, ws: 1, sd: 2, bits: 16, variant: 'philips', signed: true, wsHighRight: true, format: 'dec' },
  parallel: { kind: 'parallel', channels: [0, 1, 2, 3, 4, 5, 6, 7], clk: null, clkEdge: 'rising', enable: null, enableActiveLow: true, format: 'hex' },
  ws2812: { kind: 'ws2812', channel: 0, order: 'grb', thresholdNs: 550 },
  pwm: { kind: 'pwm', channel: 7, activeHigh: true }
}

export const DECODER_NAMES: Record<DecoderKind, string> = {
  uart: 'UART',
  i2c: 'I²C',
  spi: 'SPI',
  can: 'CAN',
  onewire: '1-Wire',
  i2s: 'I²S',
  parallel: 'Parallel',
  ws2812: 'WS2812',
  pwm: 'PWM'
}

export const DECODER_DESC: Record<DecoderKind, string> = {
  uart: 'Async serial (RS-232 / TTL) with auto-baud',
  i2c: 'Two-wire SCL / SDA bus with ACK/NACK',
  spi: 'Synchronous 3/4-wire serial (Modes 0–3)',
  can: 'CAN 2.0A / 2.0B with CRC-15 & stuff errors',
  onewire: 'Dallas / Maxim 1-Wire (DS18B20, EEPROM)',
  i2s: 'Stereo digital audio (Philips / LJ / RJ)',
  parallel: '2–16 bit clocked or async parallel bus',
  ws2812: 'NeoPixel RGB/RGBW LEDs with color swatches',
  pwm: 'Per-cycle duty cycle % and frequency'
}

export async function addDecoder(kindOrConfig: DecoderKind | DecoderConfig) {
  const config: DecoderConfig =
    typeof kindOrConfig === 'string' ? { ...DECODER_DEFAULTS[kindOrConfig] } : { ...kindOrConfig }
  // Clamp default channel references to available channel count.
  const maxCh = Math.max(0, get().channels.length - 1)
  if (config.kind === 'pwm' && typeof config.channel === 'number' && config.channel > maxCh) config.channel = maxCh
  if (config.kind === 'parallel' && Array.isArray(config.channels)) {
    config.channels = config.channels.filter((c) => c <= maxCh)
  }
  try {
    const id = await engine.addDecoder(config)
    const rows = await engine.decoderRows(config)
    const n = get().decoders.length
    const d: DecoderInst = {
      id,
      name: DECODER_NAMES[config.kind],
      color: DECODER_COLORS[n % DECODER_COLORS.length],
      config,
      rows,
      visible: true
    }
    set({ decoders: [...get().decoders, d], table: { ...get().table, decoder: id, row: 0, focus: null } })
    engine.decode(id)
    return id
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return null
  }
}

/** Re-creates saved decoders; any the engine rejects is dropped without a toast. */
async function restoreDecoders(saved: SavedDecoder[]) {
  const made = await Promise.all(
    saved.map(async ({ config, visible }) => {
      let id: number | undefined
      try {
        id = await engine.addDecoder(config)
        const rows = await engine.decoderRows(config)
        return { id, config, rows, visible }
      } catch {
        if (id !== undefined) engine.removeDecoder(id)
        return null
      }
    })
  )
  const decoders: DecoderInst[] = made
    .filter((d) => d !== null)
    .map((d, n) => ({ ...d, name: DECODER_NAMES[d.config.kind], color: DECODER_COLORS[n % DECODER_COLORS.length] }))
  if (!decoders.length) return
  set({ decoders, table: { ...get().table, decoder: decoders[0].id, row: 0, focus: null } })
  for (const d of decoders) engine.decode(d.id)
}

export async function updateDecoder(id: number, patch: Partial<DecoderConfig>) {
  const d = get().decoders.find((x) => x.id === id)
  if (!d) return
  const config = { ...d.config, ...patch } as DecoderConfig
  set({ decoders: get().decoders.map((x) => (x.id === id ? { ...x, config } : x)) })
  try {
    await engine.updateDecoder(id, config)
    engine.decode(id)
  } catch (e) {
    toast(String((e as Error).message ?? e))
  }
}

export function removeDecoder(id: number) {
  engine.removeDecoder(id)
  const decoders = get().decoders.filter((d) => d.id !== id)
  const curTable = get().table
  const table = curTable.decoder === id ? { ...curTable, decoder: decoders[0]?.id ?? null, row: 0, focus: null } : curTable
  set({ decoders, table })
}

export function toggleDecoderVisible(id: number) {
  set({ decoders: get().decoders.map((d) => (d.id === id ? { ...d, visible: !d.visible } : d)) })
}

/** Channels a decoder reads, for placing its rows under the last one. */
export function decoderChannels(cfg: DecoderConfig): number[] {
  if (cfg.kind === 'parallel') {
    const list: number[] = Array.isArray(cfg.channels) ? [...cfg.channels] : []
    if (typeof cfg.clk === 'number') list.push(cfg.clk)
    if (typeof cfg.enable === 'number') list.push(cfg.enable)
    return list
  }
  const keysByKind: Record<Exclude<DecoderKind, 'parallel'>, string[]> = {
    uart: ['channel'],
    i2c: ['scl', 'sda'],
    spi: ['clk', 'mosi', 'miso', 'cs'],
    can: ['channel'],
    onewire: ['channel'],
    i2s: ['sck', 'ws', 'sd'],
    ws2812: ['channel'],
    pwm: ['channel']
  }
  const keys = keysByKind[cfg.kind] ?? []
  return keys.map((k) => cfg[k]).filter((v): v is number => typeof v === 'number')
}

// ---- signal intelligence ----

export async function runAutoDetect() {
  if (get().status.samples === 0) return toast('Capture or open a file first')
  set({ detecting: true })
  try {
    const res = await engine.autoDetect()
    set({ autoDetect: res })
    if (res.protocols.length === 0) toast('No standard protocols detected — inspect Stats tab for raw timing')
    else toast(`Detected ${res.protocols.length} protocol${res.protocols.length === 1 ? '' : 's'}`)
  } catch (e) {
    toast(String((e as Error).message ?? e))
  } finally {
    set({ detecting: false })
  }
}

function sameDecoderConfig(a: DecoderConfig, b: DecoderConfig): boolean {
  return a.kind === b.kind && JSON.stringify(a) === JSON.stringify(b)
}

export async function applyDetectedProtocol(proto: DetectedProtocol, applyNames = true) {
  if (applyNames) {
    for (const s of proto.suggestedNames) {
      const ch = get().channels.find((c) => c.index === s.channel)
      if (ch && ch.name === `D${s.channel}`) updateChannel(s.channel, { name: s.name })
    }
  }
  const exists = get().decoders.some((d) => sameDecoderConfig(d.config, proto.config))
  if (!exists) await addDecoder(proto.config)
}

export async function applyAllDetected(applyNames = true) {
  const res = get().autoDetect
  if (!res?.protocols.length) return
  for (const p of res.protocols) {
    await applyDetectedProtocol(p, applyNames)
  }
  toast(`Added ${res.protocols.length} detected analyzer${res.protocols.length === 1 ? '' : 's'}`)
}

export async function autoDetectUartBaud(decoderId: number) {
  const d = get().decoders.find((x) => x.id === decoderId)
  if (!d || d.config.kind !== 'uart') return
  if (get().status.samples === 0) return toast('Nothing captured yet')
  const baud = await engine.detectUartBaud(Number(d.config.channel), Boolean(d.config.invert))
  if (!baud) return toast('Could not lock onto a UART baud rate on this channel')
  await updateDecoder(decoderId, { baud })
  toast(`Detected UART baud: ${Math.round(baud)}`)
}

// ---- files & exports ----

export async function openFile() {
  const path = await bridge.openDialog()
  if (!path) return
  try {
    const names = await engine.load(path)
    set({ channels: makeChannels(names.length, names), follow: true, markers: { a: null, b: null }, bookmarks: [], autoDetect: null })
    await pollStatus()
    fit()
    toast(`Opened ${path.split(/[\\/]/).pop()}`)
  } catch (e) {
    toast(String((e as Error).message ?? e))
  }
}

export async function saveFile(kind: 'sr' | 'vcd') {
  if (get().status.samples === 0) return toast('Nothing captured yet')
  const path = await bridge.saveDialog(kind)
  if (!path) return
  const names = hardwareChannelNames()
  try {
    await (kind === 'sr' ? engine.save(path, names) : engine.exportVcd(path, names))
    toast(`Saved ${path.split(/[\\/]/).pop()}`)
  } catch (e) {
    toast(String((e as Error).message ?? e))
  }
}

export async function exportDecoded(format: 'csv' | 'json', decoderId: number | null = null) {
  if (get().decoders.length === 0) return toast('Add a protocol analyzer first')
  const path = await bridge.saveDialog(format)
  if (!path) return
  try {
    const count = await engine.exportAnnotations(decoderId, format, path)
    toast(`Exported ${count.toLocaleString()} annotations to ${path.split(/[\\/]/).pop()}`)
  } catch (e) {
    toast(String((e as Error).message ?? e))
  }
}

export async function copyDiagnosticReport() {
  if (get().status.samples === 0) return toast('Nothing captured yet')
  try {
    const report = await engine.diagnosticReport(hardwareChannelNames())
    await bridge.copyText(report)
    toast('Copied diagnostic report to clipboard')
  } catch (e) {
    toast(String((e as Error).message ?? e))
  }
}
