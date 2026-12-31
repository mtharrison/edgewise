import { bridge, engine } from './api'
import { buildLocalDiagnosticReport, type DiagnosticContext } from './diagnostics'
import { fmtCount, fmtRate, fmtTime } from './format'
import { layoutRows, rowTrackKey } from './layout'
import { colorForBadge, getPrimaryMarkerSample, nextMarkerBadge, resolveMarkerRange } from './markers'
import { getDecoderSegmentRule } from './packets'
import {
  buildSessionFromState,
  filterTimingContracts,
  parseSessionDecoder,
  remapPipelineSpecs,
  remapSegmentRules,
  restoreSessionChannels,
  restoreSessionUnifiedMarkers
} from './session'
import {
  clampThreshold,
  fitToDevice,
  loadPairedSerialDevices,
  overlayChannels,
  pairedSerialKey,
  samePairedSerial,
  savePairedSerialDevices,
  saveSerialDefaults,
  type Saved,
  type SavedDecoder
} from './settings'
import {
  DECODER_COLORS,
  DURATIONS,
  get,
  makeChannels,
  PALETTE,
  set,
  useStore,
  type ContractScope,
  type ContractsState,
  type DecoderPlacement,
  type PipelineState,
  type PipelineStatusFilter
} from './store'
import {
  compatibleNativeStackedDecoders,
  compatibleStackedDecoders,
  isSigrokConfig,
  isStackedConfig,
  NATIVE_DECODER_CATALOG,
  NATIVE_DECODERS_BY_KIND,
  type AnalogChannel,
  type AnalogChannelMeta,
  type BusTrack,
  type CaptureDiffReport,
  type CausalTrace,
  type DecoderConfig,
  type DecoderInst,
  type DetectedProtocol,
  type DeviceInfo,
  type LoadedCapture,
  type Marker,
  type NativeDecoderConfig,
  type NativeDecoderKind,
  type NativeDecoderMeta,
  type PairedSerialDevice,
  type PairedSerialIssue,
  type PipelineSpec,
  type PipelineStage,
  type PipelineTraceReport,
  type PulseTrigger,
  type ReferenceSummary,
  type SegmentRuleMode,
  type SerialPortEntry,
  type SigrokDecoderConfig,
  type SigrokDecoderInfo,
  type SimulationMeta,
  type Status,
  type TimingContractResult,
  type TimingContractRule,
  type TimingViolation,
  type TriggerCondition
} from './types'
import { clampViewTo, frameExactRange, frameRange, pagePan, viewPath, type ViewRange } from './view'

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
    return (driver === 'fx2' || driver === 'saleae' || driver === 'slogic') && vid && pid
      ? `${driver}:${vid}:${pid}`
      : null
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
  if (saved) {
    set({
      duration: saved.duration,
      pretrigger: saved.pretrigger,
      pretriggerTime: saved.pretriggerTime,
      ...(saved.voltageThreshold !== undefined ? { voltageThreshold: saved.voltageThreshold } : {}),
      decoderPlacement: saved.decoderPlacement ?? 'below',
      reverseChannels: saved.reverseChannels ?? false
    })
  }
}

/**
 * Lists devices and fits the selection to them. With `rescan` it runs the full scan,
 * including sigrok-cli, which can take seconds; a plain refresh during that scan is
 * skipped so it cannot fit remembered settings to a list without the sigrok devices.
 */
export async function refreshDevices({ rescan = false } = {}) {
  let list: DeviceInfo[]
  if (rescan) {
    set({ scanning: true, dismissedSerialIssueKeys: [] })
    try {
      list = await engine.rescanDevices()
    } finally {
      set({ scanning: false })
    }
  } else {
    if (get().scanning) return
    list = await engine.listDevices()
  }
  await syncPairedSerialIssues()
  const fitted = pendingRestore && fitToDevice(pendingRestore, list)
  pendingRestore = null
  if (fitted) {
    const { deviceId, samplerate, voltageThreshold, channels, decoderPlacement, reverseChannels, trackOrder } = fitted
    set({
      devices: list,
      deviceConnected: true,
      deviceId,
      samplerate,
      voltageThreshold,
      channels,
      decoderPlacement,
      reverseChannels
    })
    await restoreDecoders(fitted.decoders, trackOrder)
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
  const remembered = prevDevices.find((d) => d.id === deviceId)
  const reappeared =
    list.find((d) => sameFx2Model(d.id, deviceId)) ??
    (remembered?.vid != null && remembered.pid != null && remembered.serialNumber
      ? list.find(
          (d) =>
            d.driver === remembered.driver &&
            d.vid === remembered.vid &&
            d.pid === remembered.pid &&
            d.serialNumber === remembered.serialNumber
        )
      : undefined)
  if (reappeared) {
    set({ devices: list })
    selectDevice(reappeared.id)
    return
  }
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
  const clearPrompt =
    prevId !== id
      ? { driverPromptDeviceId: null, linuxUdevPromptDeviceId: null, linuxUdevFallbackCmd: null, overrunRetry: null }
      : {}
  const thresholdPatch = dev.voltageThreshold
    ? {
        voltageThreshold: clampThreshold(
          get().voltageThreshold,
          dev.voltageThreshold.min,
          dev.voltageThreshold.max,
          dev.voltageThreshold.step
        )
      }
    : {}
  set({
    deviceId: id,
    samplerate: rate,
    deviceConnected: true,
    devices: nextDevices,
    ...thresholdPatch,
    ...clearPrompt
  })
  if (get().channels.length !== dev.channels) set({ channels: makeChannels(dev.channels) })
}

/** Puts every remembered capture setting back to its default; the capture is untouched. */
export function resetSettings() {
  const { status, decoders, devices } = get()
  if (isBusy(status)) return
  pendingRestore = null
  inFlightDiffKey = null
  inFlightDiffPromise = null
  inFlightDiffToken = null
  inFlightContractsKey = null
  inFlightContractsPromise = null
  inFlightContractsToken = null
  inFlightPipelineKey = null
  inFlightPipelinePromise = null
  inFlightPipelineToken = null
  for (const d of decoders) {
    if (isSigrokConfig(d.config) && !d.config.decoderId.startsWith('custom:')) void bridge.sigrokRemoveDecoder?.(d.id)
    else engine.removeDecoder(d.id)
  }
  const { duration, pretrigger, pretriggerTime, voltageThreshold, samplerate, table, contracts, pipeline } =
    useStore.getInitialState()
  set({
    decoders: [],
    decoderPlacement: 'below',
    reverseChannels: false,
    trackOrder: [],
    segmentRules: [],
    table,
    contracts,
    pipeline,
    duration,
    pretrigger,
    pretriggerTime,
    voltageThreshold,
    samplerate,
    pulseTrigger: null,
    overrunRetry: null
  })
  if (devices.length) selectDevice(devices[0].id)
  set({ channels: makeChannels(get().channels.length) })
}

export function isBusy(s: Status) {
  return s.state === 'starting' || s.state === 'waiting' || s.state === 'running'
}

export function isMissingWinusbError(message: string): boolean {
  const low = message.toLowerCase()
  return (
    low.includes('windows winusb driver') ||
    low.includes('incompatible driver is installed') ||
    low.includes('winusb driver may not be correctly installed')
  )
}

export function isLinuxUsbPermissionError(message: string): boolean {
  const low = message.toLowerCase()
  return (
    low.includes('permission denied') ||
    low.includes('eacces') ||
    low.includes('insufficient permissions') ||
    low.includes('operation not permitted') ||
    low.includes('access denied')
  )
}

export function dismissLinuxUdevPrompt() {
  set({ linuxUdevPromptDeviceId: null, linuxUdevFallbackCmd: null })
}

export function isFx2Device(dev: DeviceInfo | undefined): boolean {
  return Boolean(dev && (dev.driver === 'fx2lafw' || dev.id.startsWith('fx2:')))
}

export function isStoppedSendingError(message: string): boolean {
  return message.toLowerCase().includes('device stopped sending')
}

export function nextLowerSamplerate(samplerates: number[], current: number): number | null {
  const lower = samplerates.filter((r) => r < current)
  return lower.length ? Math.max(...lower) : null
}

export function dismissOverrunRetry() {
  set({ overrunRetry: null })
}

export async function retryAtLowerRate() {
  const retry = get().overrunRetry
  if (!retry) return
  set({ samplerate: retry.nextSamplerate, overrunRetry: null })
  await startCapture()
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))

/**
 * Installs Windows' WinUSB driver for a supported FX2 or Saleae board via
 * Edgewise's bundled libwdi helper (with UAC elevation), then automatically
 * rescans until the board is ready to capture without restarting the app.
 */
export async function installUsbDriver(
  device?: DeviceInfo,
  opts: { confirm?: boolean; maxRescanAttempts?: number; rescanDelayMs?: number } = {}
): Promise<boolean> {
  if (get().installingDriver) return false
  const dev = device ?? get().devices.find((d) => d.id === get().deviceId)
  if (!dev) return false

  set({ installingDriver: true })
  try {
    const res = await bridge.installUsbDriver(dev.id, dev.name, opts.confirm ?? false)
    if (res.status === 'cancelled') return false
    if (res.status !== 'installed' && res.status !== 'already_installed') {
      toast(res.message)
      return false
    }

    const attempts = opts.maxRescanAttempts ?? 8
    const delayMs = opts.rescanDelayMs ?? 350
    for (let i = 0; i < attempts; i++) {
      await refreshDevices()
      const curId = get().deviceId
      const updated = get().devices.find((d) => d.id === curId)
      if (get().deviceConnected && updated && !updated.needsWinusbDriver) break
      if (i + 1 < attempts && delayMs > 0) await sleep(delayMs)
    }

    set({ driverPromptDeviceId: null })
    toast(
      res.status === 'already_installed'
        ? `${dev.name} is already using the WinUSB driver`
        : `WinUSB driver installed for ${dev.name}`
    )
    return true
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return false
  } finally {
    set({ installingDriver: false })
  }
}

/**
 * Installs Linux udev rules via `pkexec` (piped over stdin from the bundled
 * `60-edgewise.rules`), then rescans devices automatically so the analyzer can
 * be opened immediately without a terminal or reboot.
 */
export async function installLinuxUsbAccess(
  device?: DeviceInfo,
  opts: { confirm?: boolean; maxRescanAttempts?: number; rescanDelayMs?: number } = {}
): Promise<boolean> {
  if (get().installingUdev) return false
  const dev = device ?? get().devices.find((d) => d.id === get().deviceId)
  if (!dev) return false

  set({ installingUdev: true })
  try {
    const res = await bridge.installLinuxUdevRules(dev.name, opts.confirm ?? false)
    if (res.status === 'cancelled') return false
    if (res.status !== 'installed') {
      if (res.fallbackCommand) set({ linuxUdevFallbackCmd: res.fallbackCommand })
      toast(res.message)
      return false
    }

    const attempts = opts.maxRescanAttempts ?? 6
    const delayMs = opts.rescanDelayMs ?? 300
    for (let i = 0; i < attempts; i++) {
      await refreshDevices()
      if (get().deviceConnected && get().devices.some((d) => d.id === get().deviceId)) break
      if (i + 1 < attempts && delayMs > 0) await sleep(delayMs)
    }

    set({ linuxUdevPromptDeviceId: null, linuxUdevFallbackCmd: null })
    toast(`USB access granted for ${dev.name}`)
    return true
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return false
  } finally {
    set({ installingUdev: false })
  }
}

export interface DurationOption {
  value: number
  label: string
  capped?: boolean
}

/**
 * Computes the capture sample limit sent to the engine. For buffered single-shot devices
 * (`maxSamples`), clamps to hardware memory so full-buffer and short captures match device limits.
 */
export function effectiveSampleLimit(duration: number, samplerate: number, maxSamples?: number): number {
  if (maxSamples != null && maxSamples > 0) {
    if (duration <= 0) return maxSamples
    const requested = Math.round(duration * samplerate)
    if (requested >= maxSamples) return maxSamples
    return Math.max(4, requested)
  }
  return duration === 0 ? 0 : Math.round(duration * samplerate)
}

/** Returns the active `<select>` value corresponding to `bufferedDurationOptions`. */
export function effectiveDurationValue(duration: number, samplerate: number, maxSamples?: number): number {
  if (maxSamples == null || maxSamples <= 0) return duration
  if (duration <= 0) return 0
  const requested = Math.round(duration * samplerate)
  if (requested < 4 || requested >= maxSamples) return 0
  return DURATIONS.includes(duration) ? duration : 0
}

/**
 * Builds Duration dropdown options. Streaming devices show all `DURATIONS` presets plus
 * "Until stopped"; buffered single-shot devices (`maxSamples`) show only sub-buffer presets
 * plus an explicit full-buffer option annotated with the device's sample cap.
 */
export function bufferedDurationOptions(samplerate: number, maxSamples?: number): DurationOption[] {
  const safeRate = Math.max(samplerate, 1)
  if (maxSamples == null || maxSamples <= 0) {
    return DURATIONS.map((d) => ({
      value: d,
      label: d === 0 ? 'Until stopped' : `${fmtTime(d)} · ${fmtCount(d * safeRate)}`
    }))
  }
  const opts: DurationOption[] = []
  for (const d of DURATIONS) {
    if (d <= 0) continue
    const samples = Math.round(d * safeRate)
    if (samples >= 4 && samples < maxSamples) {
      opts.push({ value: d, label: `${fmtTime(d)} · ${fmtCount(samples)}` })
    }
  }
  opts.push({
    value: 0,
    label: `${fmtTime(maxSamples / safeRate)} · ${maxSamples.toLocaleString('en-US')} max`,
    capped: true
  })
  return opts
}

/** Lists available OS serial ports without probing them. */
export async function listSerialPorts(): Promise<SerialPortEntry[]> {
  return engine.listSerialPorts()
}

/** Loads persisted paired USB serial devices and syncs them to the native SUMP scanner on startup. */
export async function initPairedSerialDevices(): Promise<PairedSerialDevice[]> {
  const paired = loadPairedSerialDevices()
  set({ pairedSerialDevices: paired })
  if (!bridge.readOnly && typeof engine.setPairedSerialDevices === 'function') {
    try {
      await engine.setPairedSerialDevices(paired)
    } catch {}
  }
  return paired
}

/** Pulls current actionable auto-reconnect issues for plugged-in paired serial devices. */
export async function syncPairedSerialIssues(): Promise<PairedSerialIssue[]> {
  if (bridge.readOnly || typeof engine.listPairedSerialIssues !== 'function') return []
  try {
    const issues = await engine.listPairedSerialIssues()
    if (!Array.isArray(issues)) return []
    const activeKeys = new Set(issues.map((i) => pairedSerialKey(i)))
    const prunedDismissed = get().dismissedSerialIssueKeys.filter((k) => activeKeys.has(k))
    set({ pairedSerialIssues: issues, dismissedSerialIssueKeys: prunedDismissed })
    return issues
  } catch {
    return get().pairedSerialIssues
  }
}

export function dismissPairedSerialIssue(issue: Pick<PairedSerialIssue, 'vid' | 'pid' | 'serialNumber'>) {
  const key = pairedSerialKey(issue)
  const prev = get().dismissedSerialIssueKeys
  if (!prev.includes(key)) set({ dismissedSerialIssueKeys: [...prev, key] })
}

/**
 * Explicitly probes a serial port for an OLS/SUMP logic analyzer (baudRate 0 = Auto 115200 -> 921600),
 * remembers USB serial-numbered boards as paired for future auto-reconnect, refreshes the device list,
 * auto-selects the newly connected device, and shows a confirmation toast.
 */
export async function connectSerialDevice(portName: string, baudRate: number): Promise<DeviceInfo> {
  const dev = await engine.connectSerialDevice(portName, baudRate)
  saveSerialDefaults({ portName, baudRate })

  const serialNumber = dev.serialNumber?.trim()
  const canPair = dev.vid != null && dev.pid != null && Boolean(serialNumber)
  let nextDev = dev
  if (canPair && serialNumber) {
    const entry: PairedSerialDevice = {
      vid: dev.vid!,
      pid: dev.pid!,
      serialNumber,
      baudRate: dev.baudRate ?? baudRate,
      name: dev.name
    }
    const nextPaired = [...get().pairedSerialDevices.filter((p) => !samePairedSerial(p, entry)), entry]
    savePairedSerialDevices(nextPaired)
    set({ pairedSerialDevices: nextPaired })
    if (!bridge.readOnly && typeof engine.setPairedSerialDevices === 'function') {
      try {
        await engine.setPairedSerialDevices(nextPaired)
      } catch {}
    }
    nextDev = { ...dev, paired: true }
  }

  let list: DeviceInfo[]
  try {
    list = await engine.listDevices()
  } catch {
    list = get().devices
  }
  const exists = list.some((d) => d.id === nextDev.id)
  list = exists ? list.map((d) => (d.id === nextDev.id ? { ...d, ...nextDev } : d)) : [...list, nextDev]
  set({ devices: list, deviceConnected: true })
  selectDevice(nextDev.id)
  await syncPairedSerialIssues()
  const capDetail =
    nextDev.maxSamples != null && nextDev.maxSamples > 0
      ? `${nextDev.channels} ch · ${nextDev.maxSamples.toLocaleString('en-US')} samples`
      : `${nextDev.channels} ch`
  toast(`Connected to ${nextDev.name} (${capDetail})`)
  return nextDev
}

/** Disconnects a user-connected OLS/SUMP serial device and removes it cleanly from the device list. */
export async function disconnectSerialDevice(deviceId: string): Promise<boolean> {
  const prev = get().devices.find((d) => d.id === deviceId)
  const removed = await engine.disconnectSerialDevice(deviceId)
  let list: DeviceInfo[]
  try {
    list = await engine.listDevices()
  } catch {
    list = get().devices.filter((d) => d.id !== deviceId)
  }
  list = list.filter((d) => d.id !== deviceId)
  if (get().deviceId === deviceId) {
    set({ devices: list, deviceId: null, deviceConnected: true })
    if (list.length > 0) selectDevice(list[0].id)
  } else {
    set({ devices: list })
  }
  await syncPairedSerialIssues()
  if (removed) {
    toast(`Disconnected ${prev?.name ?? deviceId}`)
  }
  return removed
}

/**
 * Forgets a remembered paired USB serial device: removes it from localStorage, syncs the updated
 * paired list to Rust (which clears cache, active SUMP connection, and issues), and updates UI state.
 */
export async function forgetPairedSerialDevice(target: {
  vid: number
  pid: number
  serialNumber: string
  deviceId?: string
  name?: string
}): Promise<void> {
  const nextPaired = get().pairedSerialDevices.filter((p) => !samePairedSerial(p, target))
  savePairedSerialDevices(nextPaired)
  const targetKey = pairedSerialKey(target)
  set({
    pairedSerialDevices: nextPaired,
    pairedSerialIssues: get().pairedSerialIssues.filter((i) => !samePairedSerial(i, target)),
    dismissedSerialIssueKeys: get().dismissedSerialIssueKeys.filter((k) => k !== targetKey)
  })
  if (!bridge.readOnly && typeof engine.setPairedSerialDevices === 'function') {
    await engine.setPairedSerialDevices(nextPaired)
  }
  const matchesTarget = (d: DeviceInfo) =>
    (target.deviceId !== undefined && d.id === target.deviceId) ||
    (d.driver === 'sump' && d.vid === target.vid && d.pid === target.pid && d.serialNumber === target.serialNumber)

  const prevSelected = get().devices.find((d) => d.id === get().deviceId)
  let list: DeviceInfo[]
  try {
    list = await engine.listDevices()
  } catch {
    list = get().devices.filter((d) => !matchesTarget(d))
  }
  list = list.filter((d) => !matchesTarget(d))
  if (prevSelected && matchesTarget(prevSelected)) {
    set({ devices: list, deviceId: null, deviceConnected: true })
    if (list.length > 0) selectDevice(list[0].id)
  } else {
    set({ devices: list })
  }
  await syncPairedSerialIssues()
  toast(`Forgot ${target.name ?? target.serialNumber}`)
}

export async function startCapture() {
  const {
    deviceId,
    deviceConnected,
    duration,
    channels,
    pretrigger,
    pretriggerTime,
    pulseTrigger,
    driverPromptDeviceId,
    linuxUdevPromptDeviceId,
    linuxUdevFallbackCmd
  } = get()
  if (!deviceId) return toast('No device selected')
  if (!deviceConnected) return toast("Device isn't connected")
  let activeId = deviceId
  let dev = get().devices.find((d) => d.id === activeId)
  if (dev && (dev.needsWinusbDriver || driverPromptDeviceId === dev.id)) {
    if (!(await installUsbDriver(dev, { confirm: true }))) return
    activeId = get().deviceId ?? activeId
    dev = get().devices.find((d) => d.id === activeId)
    if (!get().deviceConnected || !dev || dev.needsWinusbDriver) return
  }
  if (dev && linuxUdevPromptDeviceId === dev.id && !linuxUdevFallbackCmd) {
    if (!(await installLinuxUsbAccess(dev, { confirm: true }))) return
    activeId = get().deviceId ?? activeId
    dev = get().devices.find((d) => d.id === activeId)
    if (!get().deviceConnected || !dev) return
  }
  if (dev?.missingFirmware) {
    if (!(await bridge.chooseFirmware(dev.missingFirmware))) return
    await refreshDevices()
    activeId = get().deviceId ?? activeId
  }
  const samplerate = get().samplerate
  const trigger = channels.filter((c) => c.trigger).map((c) => ({ channel: c.index, condition: c.trigger! }))
  const sampleLimit = effectiveSampleLimit(duration, samplerate, dev?.maxSamples)
  try {
    set({
      follow: true,
      overrunRetry: null,
      missingSamplerate: false,
      simMeta: null,
      buses: [],
      simPicker: null,
      busHover: null,
      markers: [],
      markerRange: null,
      autoDetect: null,
      contracts: resetContractEvaluationState(get().contracts),
      pipeline: resetPipelineReportState(get().pipeline)
    })
    lastState = ''
    await engine.start({
      deviceId: activeId,
      samplerate,
      sampleLimit,
      trigger,
      ...(pulseTrigger ? { pulseTrigger } : {}),
      pretrigger,
      pretriggerTime,
      ...(dev?.voltageThreshold ? { voltageThreshold: get().voltageThreshold } : {})
    })
    await pollStatus()
  } catch (e) {
    lastState = get().status.state
    const msg = String((e as Error).message ?? e)
    if (bridge.platform === 'linux' && dev && !dev.id.startsWith('demo') && isLinuxUsbPermissionError(msg)) {
      set({ linuxUdevPromptDeviceId: dev.id })
    }
    toast(msg)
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
  set({
    overrunRetry: null,
    missingSamplerate: false,
    simMeta: null,
    buses: [],
    simPicker: null,
    busHover: null,
    markers: [],
    markerRange: null,
    measurement: null,
    autoDetect: null,
    contracts: resetContractEvaluationState(get().contracts),
    pipeline: resetPipelineReportState(get().pipeline)
  })
  await pollStatus()
}

export async function setGlitchFilter(minSamples: number) {
  const { status } = get()
  if (isBusy(status) || status.samples === 0) return
  await engine.setGlitchFilter(minSamples)
  await pollStatus()
  toast(minSamples > 1 ? `Glitch filter: suppressing pulses < ${minSamples} samples` : 'Glitch filter off (raw capture)')
}

/** Override the active capture's sample rate in Hz (e.g. for `.sr` files omitting `samplerate`). */
export async function setCaptureSamplerate(rate: number) {
  const { status } = get()
  if (isBusy(status) || status.samples === 0) return
  if (!Number.isFinite(rate) || rate <= 0) return
  const hz = Math.round(rate)
  await engine.setSamplerate(hz)
  set({ samplerate: hz, missingSamplerate: false })
  await pollStatus()
  toast(`Sample rate set to ${fmtRate(hz)}`)
}

let lastDecodeAt = 0
let lastCaptureId = -1
let lastState = ''
let lastKeptCaptureId = -1
let loadingFile = false

/** Poll engine status; re-run decoders when the capture changes. */
export async function pollStatus() {
  const s = await engine.status()
  const prev = get().status
  const changed = (Object.keys(s) as (keyof Status)[]).some((k) => s[k] !== prev[k])
  if (changed) set({ status: s })
  // Follow the channel count of an actual capture, keeping the current channel settings
  // by index. Before anything is captured the channel list belongs to the device.
  if (!loadingFile && s.samples > 0 && s.channels !== get().channels.length) {
    const cur = get().channels
    const byIdx = Array.from({ length: cur.length }, () => null as any)
    for (const c of cur) byIdx[c.index] = c
    set({ channels: overlayChannels(s.channels, byIdx) })
  }
  const nextAnalog = s.analogChannels ?? []
  const curAnalog = get().analogChannels
  const analogChanged =
    nextAnalog.length !== curAnalog.length ||
    nextAnalog.some(
      (a: AnalogChannelMeta, i: number) =>
        !curAnalog[i] ||
        curAnalog[i].name !== a.name ||
        curAnalog[i].samples !== a.samples ||
        curAnalog[i].min !== a.min ||
        curAnalog[i].max !== a.max
    )
  if (analogChanged) {
    const ANALOG_PALETTE = ['#38bdf8', '#c084fc', '#4ade80', '#fb923c', '#f472b6', '#facc15']
    const merged: AnalogChannel[] = nextAnalog.map((a, i) => {
      const prevA = s.captureId === lastCaptureId ? curAnalog[i] : undefined
      return {
        ...a,
        color: prevA?.color ?? ANALOG_PALETTE[i % ANALOG_PALETTE.length],
        visible: prevA?.visible ?? true
      }
    })
    set({ analogChannels: merged })
  }

  const newCapture = s.captureId !== lastCaptureId
  const finished = (lastState !== s.state || newCapture) && (s.state === 'done' || s.state === 'error')
  const live = s.state === 'running' && performance.now() - lastDecodeAt > 1000
  if (newCapture || finished || live) {
    lastCaptureId = s.captureId
    lastDecodeAt = performance.now()
    void runDecoderCascade(get().decoders.map((d) => d.id))
  }
  if (s.state === 'running' || s.state === 'done') {
    if (get().linuxUdevPromptDeviceId !== null || get().linuxUdevFallbackCmd !== null) {
      set({ linuxUdevPromptDeviceId: null, linuxUdevFallbackCmd: null })
    }
  }
  if (finished && s.state === 'error' && s.message) {
    const dev = get().devices.find((d) => d.id === get().deviceId)
    if (isMissingWinusbError(s.message)) {
      set({ driverPromptDeviceId: get().deviceId })
    }
    if (bridge.platform === 'linux' && dev && !dev.id.startsWith('demo') && isLinuxUsbPermissionError(s.message)) {
      set({ linuxUdevPromptDeviceId: dev.id })
    }
    const failedRate = s.samplerate > 0 ? s.samplerate : get().samplerate
    const nextRate =
      isFx2Device(dev) && isStoppedSendingError(s.message) ? nextLowerSamplerate(dev!.samplerates, failedRate) : null
    set({
      overrunRetry: nextRate !== null && dev ? { deviceId: dev.id, message: s.message, nextSamplerate: nextRate } : null
    })
    toast(s.message)
  }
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

/** Pans by a full page (~85% of viewport width) in the given direction (-1 left, +1 right). */
export function pageBy(direction: -1 | 1) {
  const { view, status, plotWidth } = get()
  set({ view: pagePan(view, direction, status.samples, plotWidth, status.samplerate), follow: false })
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
  if (typeof cancelAnimationFrame !== 'undefined') cancelAnimationFrame(glide)
  const { view: from, plotWidth } = get()
  const path = viewPath(from, to, plotWidth)
  if (typeof requestAnimationFrame === 'undefined' || reduceMotion() || !Number.isFinite(path.length) || path.length < 1e-3) {
    return set({ view: to })
  }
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

/** Glides the view so [start, end] fills the exact plot width (used by box/marquee zoom). */
export function zoomToSpan(start: number, end: number) {
  const lo = Math.min(start, end)
  const hi = Math.max(start, end)
  if (hi - lo <= 0) return
  const v = frameExactRange(lo, hi, get().plotWidth)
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

/** Glides the view to center on the capture's trigger point when present. */
export function jumpToTrigger(): boolean {
  const { status } = get()
  if (status.trigger === null || status.samples === 0) return false
  glideToSample(status.trigger)
  return true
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

export function updateAnalogChannel(index: number, patch: Partial<Pick<AnalogChannel, 'color' | 'visible' | 'name'>>) {
  set({ analogChannels: get().analogChannels.map((a) => (a.index === index ? { ...a, ...patch } : a)) })
}

export function showAllChannels() {
  set({
    channels: get().channels.map((c) => ({ ...c, visible: true })),
    buses: get().buses.map((b) => ({ ...b, visible: true })),
    analogChannels: get().analogChannels.map((a) => ({ ...a, visible: true }))
  })
}

export function updateBus(id: number, patch: Partial<Pick<BusTrack, 'format' | 'visible' | 'color'>>) {
  set({ buses: get().buses.map((b) => (b.id === id ? { ...b, ...patch } : b)) })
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

export function setDecoderPlacement(decoderPlacement: DecoderPlacement) {
  set({ decoderPlacement, trackOrder: [] })
}

export function toggleDecoderPlacement() {
  setDecoderPlacement(get().decoderPlacement === 'above' ? 'below' : 'above')
}

export function setReverseChannels(reverseChannels: boolean) {
  set({ reverseChannels, trackOrder: [] })
}

export function toggleReverseChannels() {
  setReverseChannels(!get().reverseChannels)
}

export function resetTrackOrder() {
  set({ trackOrder: [] })
}

/**
 * Reorders any gutter row (`ch:<index>` or `dec:<id>:<row>`) relative to any other row.
 * When dragging two channels with no custom decoder placement yet, updates `channels` directly
 * so automatic decoder attachment continues to follow them; otherwise records an interleaved
 * `trackOrder` that persists across reloads.
 */
export function reorderTrack(fromKey: string, toKey: string) {
  if (fromKey === toKey) return
  const { channels, decoders, buses, decoderPlacement, reverseChannels, trackOrder } = get()
  if (trackOrder.length === 0 && fromKey.startsWith('ch:') && toKey.startsWith('ch:')) {
    const fromCh = Number(fromKey.slice(3))
    const toCh = Number(toKey.slice(3))
    if (!reverseChannels) {
      reorderChannels(fromCh, toCh)
      return
    }
    const visual = [...channels].reverse()
    const a = visual.findIndex((c) => c.index === fromCh)
    const b = visual.findIndex((c) => c.index === toCh)
    if (a < 0 || b < 0) return
    const [moved] = visual.splice(a, 1)
    visual.splice(b, 0, moved)
    set({ channels: visual.reverse() })
    return
  }
  const visibleKeys = layoutRows(channels, decoders, {
    decoderPlacement,
    reverseChannels,
    trackOrder,
    buses,
    analogChannels: get().analogChannels
  }).map(rowTrackKey)
  const a = visibleKeys.indexOf(fromKey)
  const b = visibleKeys.indexOf(toKey)
  if (a < 0 || b < 0) return
  const [moved] = visibleKeys.splice(a, 1)
  visibleKeys.splice(b, 0, moved)
  const visibleSet = new Set(visibleKeys)
  const hiddenPreserved = trackOrder.filter((k) => !visibleSet.has(k))
  set({ trackOrder: [...visibleKeys, ...hiddenPreserved] })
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

// ---- unified markers ----

let markerSeq = 1

export function addMarker(
  sample: number,
  opts: { badge?: string; label?: string; color?: string; silent?: boolean } = {}
): Marker {
  const existing = get().markers
  const badge = opts.badge?.trim() || nextMarkerBadge(existing)
  const label = opts.label?.trim() || badge
  const color = opts.color || colorForBadge(badge, existing.length)
  const marker: Marker = {
    id: `m-${Date.now()}-${markerSeq++}`,
    badge,
    label,
    sample,
    color
  }
  set({ markers: [...existing, marker] })
  if (!opts.silent) toast(`Added marker "${marker.label}"`)
  return marker
}

/** Places or moves quick-access marker 'A' or 'B' (preserving A/B keyboard shortcuts). */
export function setNamedMarker(badge: 'A' | 'B', sample: number): Marker {
  const existing = get().markers
  const found = existing.find((m) => m.badge === badge)
  if (found) {
    const updated = { ...found, sample }
    set({ markers: existing.map((m) => (m.id === found.id ? updated : m)) })
    return updated
  }
  return addMarker(sample, { badge, label: badge, silent: true })
}

export function moveMarker(id: string, sample: number) {
  set({ markers: get().markers.map((m) => (m.id === id ? { ...m, sample } : m)) })
}

export function renameMarker(id: string, label: string) {
  set({ markers: get().markers.map((m) => (m.id === id ? { ...m, label } : m)) })
}

export function removeMarker(id: string) {
  const next = get().markers.filter((m) => m.id !== id)
  const curRange = get().markerRange
  const nextRange = curRange && (curRange[0] === id || curRange[1] === id) ? null : curRange
  set({ markers: next, markerRange: nextRange })
}

export function clearMarkers() {
  set({ markers: [], markerRange: null })
}

export function setMarkerRange(fromId: string, toId: string) {
  if (fromId === toId) return
  const markers = get().markers
  if (!markers.some((m) => m.id === fromId) || !markers.some((m) => m.id === toId)) return
  set({ markerRange: [fromId, toId] })
}

/** Drops a named marker (used by M shortcut and Command Palette; unified with Markers). */
export function addBookmark(sample: number, label?: string): Marker {
  const existing = get().markers
  const markCount = existing.filter((m) => /^Mark \d+$/.test(m.label)).length
  const resolvedLabel = label?.trim() || `Mark ${markCount + 1}`
  return addMarker(Math.round(sample), { label: resolvedLabel })
}

export function removeBookmark(id: string) {
  removeMarker(id)
}

export function renameBookmark(id: string, label: string) {
  renameMarker(id, label.trim() || get().markers.find((m) => m.id === id)?.label || '')
}

// ---- decoders ----

export const DECODER_DEFAULTS = Object.fromEntries(
  NATIVE_DECODER_CATALOG.map((m) => [m.kind, m.defaults])
) as Record<NativeDecoderKind, NativeDecoderConfig>

export const DECODER_NAMES = Object.fromEntries(
  NATIVE_DECODER_CATALOG.map((m) => [m.kind, m.name])
) as Record<NativeDecoderKind, string>

export const DECODER_DESC = Object.fromEntries(
  NATIVE_DECODER_CATALOG.map((m) => [m.kind, m.desc])
) as Record<NativeDecoderKind, string>

const SIGROK_DIR_KEY = 'edgewise.sigrokDecodersDir'

let sigrokInitPromise: Promise<void> | null = null

export function resetSigrokInitForTests() {
  sigrokInitPromise = null
}

export function initSigrokHost(): Promise<void> {
  if (!bridge.sigrokListDecoders) return Promise.resolve()
  if (sigrokInitPromise) return sigrokInitPromise
  sigrokInitPromise = (async () => {
    try {
      const savedDir = typeof localStorage !== 'undefined' ? localStorage.getItem(SIGROK_DIR_KEY) : null
      if (savedDir && bridge.sigrokSetDecodersDir) {
        const st = await bridge.sigrokSetDecodersDir(savedDir)
        set({ sigrokHost: st })
        return
      }
      const st = await bridge.sigrokListDecoders!(false)
      set({ sigrokHost: st })
    } catch (e) {
      set({
        sigrokHost: {
          ...get().sigrokHost,
          available: false,
          error: String((e as Error).message ?? e)
        }
      })
    }
  })()
  return sigrokInitPromise
}

export async function refreshSigrokDecoders(forceRefresh = true) {
  if (!bridge.sigrokListDecoders) return null
  try {
    const st = await bridge.sigrokListDecoders(forceRefresh)
    set({ sigrokHost: st })
    return st
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return null
  }
}

export async function chooseSigrokDecodersDir() {
  if (!bridge.sigrokChooseDecodersDir) return null
  try {
    const st = await bridge.sigrokChooseDecodersDir()
    if (!st) return null
    try {
      if (st.customDir) localStorage.setItem(SIGROK_DIR_KEY, st.customDir)
      else localStorage.removeItem(SIGROK_DIR_KEY)
    } catch {}
    set({ sigrokHost: st })
    const logicCount = st.decoders.filter((d) => d.inputs.includes('logic')).length
    toast(
      logicCount > 0
        ? `Loaded ${logicCount} sigrok decoders (${st.decoders.length} total)`
        : 'No sigrok decoders found in selected folder'
    )
    return st
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return null
  }
}

const cascadeGen = new Map<number, number>()

/** Return all transitive stacked child decoder IDs underneath `rootId`. */
export function descendantDecoderIds(rootId: number, decoders: DecoderInst[]): number[] {
  const result: number[] = []
  const visited = new Set<number>([rootId])
  const queue: number[] = [rootId]
  while (queue.length > 0) {
    const cur = queue.shift()!
    for (const d of decoders) {
      if (visited.has(d.id)) continue
      if (isStackedConfig(d.config) && d.config.parentId === cur) {
        visited.add(d.id)
        result.push(d.id)
        queue.push(d.id)
      }
    }
  }
  return result
}

/**
 * Partition `rootIds` and all of their transitive stacked descendants into strict
 * topological execution levels (level 0 = roots, level 1 = direct children, ...).
 */
export function topologicalDecoderLevels(rootIds: number[], decoders: DecoderInst[]): DecoderInst[][] {
  const byId = new Map<number, DecoderInst>(decoders.map((d) => [d.id, d]))
  const affected = new Set<number>()
  for (const rid of rootIds) {
    if (!byId.has(rid)) continue
    affected.add(rid)
    for (const cid of descendantDecoderIds(rid, decoders)) affected.add(cid)
  }
  if (affected.size === 0) return []

  const depthCache = new Map<number, number>()
  const depthOf = (id: number, stack: Set<number>): number => {
    const cached = depthCache.get(id)
    if (cached !== undefined) return cached
    const d = byId.get(id)
    if (!d || !isStackedConfig(d.config) || !affected.has(d.config.parentId) || stack.has(d.config.parentId)) {
      depthCache.set(id, 0)
      return 0
    }
    stack.add(id)
    const dep = depthOf(d.config.parentId, stack) + 1
    stack.delete(id)
    depthCache.set(id, dep)
    return dep
  }

  const levels: DecoderInst[][] = []
  for (const d of decoders) {
    if (!affected.has(d.id)) continue
    const lvl = depthOf(d.id, new Set())
    while (levels.length <= lvl) levels.push([])
    levels[lvl].push(d)
  }
  return levels
}

/**
 * Execute `rootIds` and all downstream stacked decoders in strict topological order,
 * immediately cancelling any stale in-flight sigrok runs on affected decoders.
 */
export async function runDecoderCascade(rootIds: number[]): Promise<void> {
  const levels = topologicalDecoderLevels(rootIds, get().decoders)
  if (levels.length === 0) return

  const myGen = new Map<number, number>()
  for (const level of levels) {
    for (const d of level) {
      const next = (cascadeGen.get(d.id) ?? 0) + 1
      cascadeGen.set(d.id, next)
      myGen.set(d.id, next)
      if (isSigrokConfig(d.config)) {
        void bridge.sigrokCancel?.(d.id)
      }
    }
  }

  for (const level of levels) {
    const active = level.filter(
      (d) => cascadeGen.get(d.id) === myGen.get(d.id) && get().decoders.some((x) => x.id === d.id)
    )
    if (active.length === 0) continue
    await Promise.all(
      active.map(async (d) => {
        if (isSigrokConfig(d.config)) {
          await runSigrokDecode(d.id)
        } else {
          await engine.decode(d.id)
        }
      })
    )
  }
  if (bridge.readOnly) {
    await pollStatus()
  }
}

export async function runSigrokDecode(id: number) {
  const inst = get().decoders.find((d) => d.id === id)
  if (inst && isSigrokConfig(inst.config) && inst.config.decoderId.startsWith('custom:')) return
  if (!bridge.sigrokDecode) return
  try {
    const res = await bridge.sigrokDecode(id)
    if (res.cancelled) return
    set({
      decoders: get().decoders.map((d) => (d.id === id ? { ...d, error: res.ok ? null : (res.error ?? 'Decode failed') } : d))
    })
  } catch (e) {
    set({
      decoders: get().decoders.map((d) => (d.id === id ? { ...d, error: String((e as Error).message ?? e) } : d))
    })
  }
}

function defaultSigrokChannels(info: SigrokDecoderInfo): Record<string, number | null> {
  const chs = [...get().channels].sort((a, b) => a.index - b.index)
  const used = new Set<number>()
  const out: Record<string, number | null> = {}

  const matchByName = (def: { id: string; name: string }): number | null => {
    const targets = [def.id.toLowerCase(), def.name.toLowerCase().replace(/[^a-z0-9]/g, '')]
    const found = chs.find((c) => {
      if (used.has(c.index)) return false
      const norm = c.name.toLowerCase().replace(/[^a-z0-9]/g, '')
      return targets.some((t) => t && (norm === t || norm.endsWith(t)))
    })
    return found ? found.index : null
  }

  const nextFree = (): number | null => {
    const found = chs.find((c) => !used.has(c.index))
    return found ? found.index : (chs[0]?.index ?? null)
  }

  for (const ch of info.channels) {
    const idx = matchByName(ch) ?? nextFree()
    out[ch.id] = idx
    if (idx !== null) used.add(idx)
  }
  for (const ch of info.optionalChannels) {
    out[ch.id] = null
  }
  // Decoders like sigrok `uart` have 0 required channels and optional `rx`/`tx`: pre-assign one so it works out of the box.
  if (info.channels.length === 0 && info.optionalChannels.length > 0) {
    const first = info.optionalChannels[0]
    const idx = matchByName(first) ?? nextFree()
    out[first.id] = idx
  }
  return out
}

export async function addSigrokDecoder(
  info: SigrokDecoderInfo,
  overrides?: Partial<Pick<SigrokDecoderConfig, 'channels' | 'options'>>
) {
  if (!bridge.sigrokAddDecoder) {
    toast('Sigrok decoder host is unavailable')
    return null
  }
  const channels = { ...defaultSigrokChannels(info), ...(overrides?.channels ?? {}) }
  const options: Record<string, string | number> = {}
  for (const opt of info.options) options[opt.id] = opt.default
  if (overrides?.options) Object.assign(options, overrides.options)

  const config: SigrokDecoderConfig = {
    kind: 'sigrok',
    decoderId: info.id,
    channels,
    options
  }
  try {
    const id = await bridge.sigrokAddDecoder(config, info)
    const n = get().decoders.length
    const rows = info.rows.length > 0 ? [...info.rows] : ['Annotations']
    const d: DecoderInst = {
      id,
      name: info.name || info.id,
      color: DECODER_COLORS[n % DECODER_COLORS.length],
      config,
      rows,
      visible: true,
      error: null,
      sigrokMeta: info
    }
    set({ decoders: [...get().decoders, d], table: { ...get().table, decoder: id, row: 0, focus: null } })
    void runDecoderCascade([id])
    return id
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return null
  }
}

export async function addStackedDecoder(
  parentId: number,
  info: SigrokDecoderInfo,
  overrides?: Partial<Pick<SigrokDecoderConfig, 'options'>>
) {
  if (!bridge.sigrokAddDecoder) {
    toast('Sigrok decoder host is unavailable')
    return null
  }
  const parent = get().decoders.find((d) => d.id === parentId)
  if (!parent) {
    toast('Parent decoder not found')
    return null
  }
  const compatible = compatibleStackedDecoders(parent, [info])
  if (compatible.length === 0) {
    toast(`${info.name} cannot stack onto ${parent.name}`)
    return null
  }
  const options: Record<string, string | number> = {}
  for (const opt of info.options) options[opt.id] = opt.default
  if (overrides?.options) Object.assign(options, overrides.options)

  const config: SigrokDecoderConfig = {
    kind: 'sigrok',
    decoderId: info.id,
    channels: {},
    options,
    parentId
  }
  try {
    const id = await bridge.sigrokAddDecoder(config, info)
    const n = get().decoders.length
    const rows = info.rows.length > 0 ? [...info.rows] : ['Annotations']
    const d: DecoderInst = {
      id,
      name: info.name || info.id,
      color: DECODER_COLORS[n % DECODER_COLORS.length],
      config,
      rows,
      visible: true,
      error: null,
      sigrokMeta: info
    }
    set({ decoders: [...get().decoders, d], table: { ...get().table, decoder: id, row: 0, focus: null } })
    void runDecoderCascade([id])
    return id
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return null
  }
}

export async function addNativeStackedDecoder(
  parentId: number,
  kindOrMeta: NativeDecoderKind | NativeDecoderMeta,
  overrides?: Partial<NativeDecoderConfig>
) {
  const meta = typeof kindOrMeta === 'string' ? NATIVE_DECODERS_BY_KIND[kindOrMeta] : kindOrMeta
  if (!meta) {
    toast(`Unknown native stacked decoder "${String(kindOrMeta)}"`)
    return null
  }
  const parent = get().decoders.find((d) => d.id === parentId)
  if (!parent) {
    toast('Parent decoder not found')
    return null
  }
  const compatible = compatibleNativeStackedDecoders(parent, [meta])
  if (compatible.length === 0) {
    toast(`${meta.name} cannot stack onto ${parent.name}`)
    return null
  }
  const config: NativeDecoderConfig = {
    ...meta.defaults,
    ...(overrides ?? {}),
    parentId
  }
  try {
    const id = await engine.addDecoder(config)
    const rows = await engine.decoderRows(config)
    const n = get().decoders.length
    const d: DecoderInst = {
      id,
      name: meta.name,
      color: DECODER_COLORS[n % DECODER_COLORS.length],
      config,
      rows,
      visible: true
    }
    set({ decoders: [...get().decoders, d], table: { ...get().table, decoder: id, row: 0, focus: null } })
    void runDecoderCascade([id])
    return id
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return null
  }
}

export async function addDecoder(kindOrConfig: NativeDecoderKind | NativeDecoderConfig) {
  const config: NativeDecoderConfig =
    typeof kindOrConfig === 'string' ? { ...DECODER_DEFAULTS[kindOrConfig] } : { ...kindOrConfig }
  // Clamp default channel references to available channel count.
  const maxCh = Math.max(0, get().channels.length - 1)
  if (config.kind === 'pwm' && typeof config.channel === 'number' && config.channel > maxCh) config.channel = maxCh
  if (config.kind === 'timing') {
    if (typeof config.data === 'number' && config.data > maxCh) config.data = maxCh
    if (typeof config.secondary === 'number' && config.secondary > maxCh) config.secondary = maxCh
  }
  if (config.kind === 'jtag') {
    for (const k of ['tck', 'tms', 'tdi', 'tdo'] as const) {
      if (typeof config[k] === 'number' && config[k] > maxCh) config[k] = maxCh
    }
  }
  if (config.kind === 'sdcard_sd') {
    for (const k of ['clk', 'cmd', 'dat0', 'dat1', 'dat2', 'dat3'] as const) {
      if (typeof config[k] === 'number' && config[k] > maxCh) config[k] = maxCh
    }
  }
  if ((config.kind === 'modbus_rtu' || config.kind === 'dmx512') && typeof config.channel === 'number' && config.channel > maxCh) {
    config.channel = maxCh
  }
  if (config.kind === 'ps2') {
    for (const k of ['clk', 'data'] as const) {
      if (typeof config[k] === 'number' && config[k] > maxCh) config[k] = maxCh
    }
  }
  if (config.kind === 'wiegand') {
    for (const k of ['d0', 'd1'] as const) {
      if (typeof config[k] === 'number' && config[k] > maxCh) config[k] = maxCh
    }
  }
  if (config.kind === 'seven_segment') {
    for (const k of ['a', 'b', 'c', 'd', 'e', 'f', 'g'] as const) {
      if (typeof config[k] === 'number' && config[k] > maxCh) config[k] = maxCh
    }
    if (typeof config.dp === 'number' && config.dp > maxCh) config.dp = null
  }
  if (config.kind === 'swd') {
    for (const k of ['swclk', 'swdio'] as const) {
      if (typeof config[k] === 'number' && config[k] > maxCh) config[k] = maxCh
    }
  }
  if (config.kind === 'lin' && typeof config.channel === 'number' && config.channel > maxCh) config.channel = maxCh
  if (config.kind === 'mdio') {
    for (const k of ['mdc', 'mdio'] as const) {
      if (typeof config[k] === 'number' && config[k] > maxCh) config[k] = maxCh
    }
  }
  if (config.kind === 'parallel' && Array.isArray(config.channels)) {
    config.channels = config.channels.filter((c) => c <= maxCh)
  }
  try {
    const id = await engine.addDecoder(config)
    const rows = await engine.decoderRows(config)
    const n = get().decoders.length
    const d: DecoderInst = {
      id,
      name: DECODER_NAMES[config.kind] ?? config.kind,
      color: DECODER_COLORS[n % DECODER_COLORS.length],
      config,
      rows,
      visible: true
    }
    set({ decoders: [...get().decoders, d], table: { ...get().table, decoder: id, row: 0, focus: null } })
    void runDecoderCascade([id])
    return id
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return null
  }
}

/** Re-creates saved decoders in topological order; any the engine rejects is dropped without a toast. */
async function restoreDecoders(saved: SavedDecoder[], savedTrackOrder: string[] = []) {
  const hasSigrok = saved.some((s) => isSigrokConfig(s.config))
  if (hasSigrok && bridge.sigrokListDecoders) {
    await initSigrokHost()
  }
  let sigrokCatalog = get().sigrokHost.decoders
  if (hasSigrok && sigrokCatalog.length === 0 && bridge.sigrokListDecoders) {
    const st = await refreshSigrokDecoders(false)
    sigrokCatalog = st?.decoders ?? []
  }

  type Created = {
    origIdx: number
    id: number
    config: DecoderConfig
    rows: string[]
    visible: boolean
    name: string
    sigrokMeta?: SigrokDecoderInfo
  }
  const origIdxToId = new Map<number, number>()
  const kept: Created[] = []
  const attempted = new Set<number>()

  // Restore parents before stacked children so parentId remapping always resolves.
  let progress = true
  while (progress) {
    progress = false
    for (let origIdx = 0; origIdx < saved.length; origIdx++) {
      if (attempted.has(origIdx)) continue
      const entry = saved[origIdx]
      let mappedParentId: number | undefined
      if (entry.parentIndex !== undefined) {
        const pid = origIdxToId.get(entry.parentIndex)
        if (pid === undefined) continue
        mappedParentId = pid
      }
      attempted.add(origIdx)
      progress = true
      const { visible } = entry
      if (isSigrokConfig(entry.config)) {
        if (!bridge.sigrokAddDecoder) continue
        const meta = sigrokCatalog.find((m) => m.id === entry.config.decoderId)
        if (!meta) continue
        const cfg: SigrokDecoderConfig =
          mappedParentId !== undefined ? { ...entry.config, parentId: mappedParentId } : entry.config
        let id: number | undefined
        try {
          id = await bridge.sigrokAddDecoder(cfg, meta)
          const rows = meta.rows.length > 0 ? [...meta.rows] : ['Annotations']
          origIdxToId.set(origIdx, id)
          kept.push({ origIdx, id, config: cfg, rows, visible, name: meta.name || meta.id, sigrokMeta: meta })
        } catch {
          if (id !== undefined) void bridge.sigrokRemoveDecoder?.(id)
        }
        continue
      }
      const nativeCfg: NativeDecoderConfig =
        mappedParentId !== undefined ? { ...entry.config, parentId: mappedParentId } : entry.config
      let id: number | undefined
      try {
        id = await engine.addDecoder(nativeCfg)
        const rows = await engine.decoderRows(nativeCfg)
        origIdxToId.set(origIdx, id)
        kept.push({
          origIdx,
          id,
          config: nativeCfg,
          rows,
          visible,
          name: DECODER_NAMES[nativeCfg.kind] ?? nativeCfg.kind,
          sigrokMeta: undefined
        })
      } catch {
        if (id !== undefined) engine.removeDecoder(id)
      }
    }
  }

  const remappedOrder: string[] = []
  for (const key of savedTrackOrder) {
    if (key.startsWith('c:')) {
      remappedOrder.push(`ch:${key.slice(2)}`)
    } else if (key.startsWith('d:')) {
      const parts = key.split(':')
      const liveId = origIdxToId.get(Number(parts[1]))
      if (liveId !== undefined) remappedOrder.push(`dec:${liveId}:${parts[2]}`)
    }
  }
  const decoders: DecoderInst[] = kept.map((d, n) => ({
    id: d.id,
    config: d.config,
    rows: d.rows,
    visible: d.visible,
    name: d.name,
    color: DECODER_COLORS[n % DECODER_COLORS.length],
    ...(d.sigrokMeta ? { sigrokMeta: d.sigrokMeta, error: null } : {})
  }))
  if (!decoders.length) {
    if (remappedOrder.length > 0) set({ trackOrder: remappedOrder })
    return
  }
  set({
    decoders,
    trackOrder: remappedOrder,
    table: { ...get().table, decoder: decoders[0].id, row: 0, focus: null }
  })
  void runDecoderCascade(decoders.map((d) => d.id))
}

export async function updateDecoder(id: number, patch: Partial<DecoderConfig>) {
  const d = get().decoders.find((x) => x.id === id)
  if (!d) return
  if (isSigrokConfig(d.config)) {
    const p = patch as Partial<SigrokDecoderConfig>
    const config: SigrokDecoderConfig = {
      ...d.config,
      ...(p.channels ? { channels: { ...d.config.channels, ...p.channels } } : {}),
      ...(p.options ? { options: { ...d.config.options, ...p.options } } : {})
    }
    set({ decoders: get().decoders.map((x) => (x.id === id ? { ...x, config, error: null } : x)) })
    try {
      await bridge.sigrokUpdateDecoder?.(id, config)
      void runDecoderCascade([id])
    } catch (e) {
      toast(String((e as Error).message ?? e))
    }
    return
  }
  const config = { ...d.config, ...patch } as NativeDecoderConfig
  set({ decoders: get().decoders.map((x) => (x.id === id ? { ...x, config } : x)) })
  try {
    await engine.updateDecoder(id, config)
    void runDecoderCascade([id])
  } catch (e) {
    toast(String((e as Error).message ?? e))
  }
}

export function removeDecoder(id: number) {
  const curDecoders = get().decoders
  const childIds = descendantDecoderIds(id, curDecoders)
  const removeIds = new Set<number>([id, ...childIds])
  for (const rid of removeIds) {
    const existing = curDecoders.find((d) => d.id === rid)
    if (existing && isSigrokConfig(existing.config) && !existing.config.decoderId.startsWith('custom:')) {
      void bridge.sigrokRemoveDecoder?.(rid)
    } else {
      engine.removeDecoder(rid)
    }
  }
  const decoders = curDecoders.filter((d) => !removeIds.has(d.id))
  const segmentRules = get().segmentRules.filter((r) => !removeIds.has(r.decoderId))
  const curTable = get().table
  const table =
    curTable.decoder !== null && removeIds.has(curTable.decoder)
      ? { ...curTable, decoder: decoders[0]?.id ?? null, row: 0, focus: null, segmentIndex: 1, segmentTotal: 0 }
      : curTable
  const curPipe = get().pipeline
  const spec = activePipelineSpec(get())
  const refsDeleted =
    spec?.stages.some(
      (st) => (st.kind.kind === 'decoder' || st.kind.kind === 'pwmDutyShift') && removeIds.has(st.kind.decoderId)
    ) ?? false
  const nextTrackOrder = get().trackOrder.filter((k) => {
    for (const rid of removeIds) {
      if (k.startsWith(`dec:${rid}:`)) return false
    }
    return true
  })
  set({
    decoders,
    trackOrder: nextTrackOrder,
    segmentRules,
    table,
    ...(refsDeleted ? { pipeline: resetPipelineReportState(curPipe) } : {})
  })
  if (childIds.length > 0) {
    toast(`Removed ${childIds.length} stacked child decoder${childIds.length > 1 ? 's' : ''}`)
  }
}

export function setSegmentRule(decoderId: number, rule: SegmentRuleMode) {
  const rest = get().segmentRules.filter((r) => r.decoderId !== decoderId)
  const curTable = get().table
  const activeDecId = curTable.decoder ?? get().decoders[0]?.id ?? null
  set({
    segmentRules: [...rest, { decoderId, rule }],
    ...(activeDecId === decoderId ? { table: { ...curTable, segmentIndex: 1 } } : {})
  })
}

export function clearSegmentRule(decoderId: number) {
  const curTable = get().table
  const activeDecId = curTable.decoder ?? get().decoders[0]?.id ?? null
  set({
    segmentRules: get().segmentRules.filter((r) => r.decoderId !== decoderId),
    ...(activeDecId === decoderId ? { table: { ...curTable, segmentIndex: 1 } } : {})
  })
}

/** Select a 1-based segment for the active decoder and glide the waveform to its span. */
export async function jumpToSegment(index: number, opts?: { switchMode?: boolean }): Promise<boolean> {
  const { decoders, table, segmentRules } = get()
  const dec = decoders.find((d) => d.id === table.decoder) ?? decoders[0]
  if (!dec) return false
  const rule = getDecoderSegmentRule(segmentRules, dec.id)
  const page = await engine.segmentPage(dec.id, rule, 0, 0, '')
  if (page.totalAll === 0) {
    set({
      table: {
        ...get().table,
        decoder: dec.id,
        ...(opts?.switchMode ? { mode: 'packets' as const } : {}),
        segmentIndex: 1,
        segmentTotal: 0
      }
    })
    return false
  }
  const target = Math.max(1, Math.min(page.totalAll, Math.round(index)))
  const detail = await engine.segmentDetail(dec.id, rule, target)
  set({
    table: {
      ...get().table,
      decoder: dec.id,
      ...(opts?.switchMode ? { mode: 'packets' as const } : {}),
      segmentIndex: target,
      segmentTotal: page.totalAll
    }
  })
  if (detail) {
    frameSpan(detail.segment.start, detail.segment.end)
    return true
  }
  return false
}

/** Step to the previous (-1) or next (+1) decoded segment and glide the waveform to it. */
export async function stepSegment(delta: -1 | 1): Promise<boolean> {
  const { decoders, table } = get()
  const dec = decoders.find((d) => d.id === table.decoder) ?? decoders[0]
  if (!dec) return false
  const next = table.mode === 'packets' ? table.segmentIndex + delta : 1
  return jumpToSegment(next, { switchMode: true })
}

export function toggleDecoderVisible(id: number) {
  set({ decoders: get().decoders.map((d) => (d.id === id ? { ...d, visible: !d.visible } : d)) })
}

/** Channels a decoder reads, for placing its rows under the last one. */
export function decoderChannels(cfg: DecoderConfig): number[] {
  if (isSigrokConfig(cfg)) {
    return Object.values(cfg.channels).filter((v): v is number => typeof v === 'number')
  }
  if (isStackedConfig(cfg)) {
    return []
  }
  const meta = NATIVE_DECODERS_BY_KIND[cfg.kind]
  const keys = meta?.channelKeys ?? []
  const list: number[] = []
  for (const k of keys) {
    const val = cfg[k]
    if (typeof val === 'number') {
      list.push(val)
    } else if (Array.isArray(val)) {
      for (const n of val) {
        if (typeof n === 'number') list.push(n)
      }
    }
  }
  return list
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
  if (!d || (d.config.kind !== 'uart' && d.config.kind !== 'modbus_rtu')) return
  if (get().status.samples === 0) return toast('Nothing captured yet')
  const baud = await engine.detectUartBaud(Number(d.config.channel), Boolean(d.config.invert))
  if (!baud) return toast('Could not lock onto a UART baud rate on this channel')
  await updateDecoder(decoderId, { baud })
  toast(`Detected baud: ${Math.round(baud)}`)
}

// ---- files, simulation waveforms & exports ----

export const SUPPORTED_CAPTURE_EXTS = ['.sr', '.csv', '.fst', '.vcd', '.ghw'] as const

export function isSupportedCaptureName(name: string): boolean {
  return /\.(sr|csv|fst|vcd|ghw)$/i.test(name)
}

export function isSimPath(path: string): boolean {
  return /\.(fst|vcd|ghw)$/i.test(path)
}

export function makeBusTracks(sim: SimulationMeta | null | undefined): BusTrack[] {
  if (!sim || !sim.buses.length) return []
  return sim.buses.map((b, i) => ({
    ...b,
    format: 'hex',
    color: PALETTE[(i + 4) % PALETTE.length],
    visible: true
  }))
}

export function closeSimPicker() {
  set({ simPicker: null })
}

export async function reopenSimPicker() {
  const sim = get().simMeta
  if (!sim?.path) return
  try {
    const inspect = await engine.inspectSim(sim.path)
    set({
      simPicker: {
        mode: 'capture',
        inspect,
        initialSelection: sim.selectedVars.length > 0 ? sim.selectedVars : inspect.defaultSelection
      }
    })
  } catch (e) {
    toast(String((e as Error).message ?? e))
  }
}

async function applyLoadedCapture(path: string, loaded: LoadedCapture) {
  const { names, session, sim } = loaded
  const missingSamplerate = loaded.hasSamplerate === false
  if (session) {
    pendingRestore = null
    inFlightDiffKey = null
    inFlightDiffPromise = null
    inFlightDiffToken = null
    inFlightContractsKey = null
    inFlightContractsPromise = null
    inFlightContractsToken = null
    inFlightPipelineKey = null
    inFlightPipelinePromise = null
    inFlightPipelineToken = null

    const prevDecoders = get().decoders
    await Promise.all(
      prevDecoders.map((d) =>
        isSigrokConfig(d.config) && !d.config.decoderId.startsWith('custom:')
          ? bridge.sigrokRemoveDecoder?.(d.id)
          : engine.removeDecoder(d.id)
      )
    )

    const channels = restoreSessionChannels(names, session)
    const decoderIdMap = new Map<number, number>()
    const restoredDecoders: DecoderInst[] = []
    const hasSigrokInSession = (session.decoders ?? []).some((d) => d?.config?.kind === 'sigrok')
    if (hasSigrokInSession && bridge.sigrokListDecoders) {
      await initSigrokHost()
    }
    let sigrokCatalog = get().sigrokHost.decoders
    if (hasSigrokInSession && sigrokCatalog.length === 0 && bridge.sigrokListDecoders) {
      const st = await refreshSigrokDecoders(false)
      sigrokCatalog = st?.decoders ?? []
    }
    const parsedList = (session.decoders ?? [])
      .map((rawDec, idx) => parseSessionDecoder(rawDec, names.length, idx))
      .filter((d): d is NonNullable<typeof d> => d !== null)
    const processedSessionIdx = new Set<number>()
    let sessionProgress = true
    while (sessionProgress) {
      sessionProgress = false
      for (let i = 0; i < parsedList.length; i++) {
        if (processedSessionIdx.has(i)) continue
        const parsed = parsedList[i]
        if (isStackedConfig(parsed.config)) {
          const mappedParent = decoderIdMap.get(parsed.config.parentId)
          if (mappedParent === undefined) continue
          processedSessionIdx.add(i)
          sessionProgress = true
          if (isSigrokConfig(parsed.config)) {
            if (!bridge.sigrokAddDecoder) continue
            const meta = sigrokCatalog.find((m) => m.id === parsed.config.decoderId)
            if (!meta) continue
            const remappedCfg: SigrokDecoderConfig = { ...parsed.config, parentId: mappedParent }
            let id: number | undefined
            try {
              id = await bridge.sigrokAddDecoder(remappedCfg, meta)
              const rows = meta.rows.length > 0 ? [...meta.rows] : ['Annotations']
              decoderIdMap.set(parsed.id, id)
              restoredDecoders.push({
                id,
                name: parsed.name || meta.name || meta.id,
                color: parsed.color,
                config: remappedCfg,
                rows,
                visible: parsed.visible,
                error: null,
                sigrokMeta: meta
              })
            } catch {
              if (id !== undefined) await bridge.sigrokRemoveDecoder?.(id)
            }
          } else {
            const remappedCfg: NativeDecoderConfig = { ...parsed.config, parentId: mappedParent }
            let id: number | undefined
            try {
              id = await engine.addDecoder(remappedCfg)
              const rows = await engine.decoderRows(remappedCfg)
              decoderIdMap.set(parsed.id, id)
              restoredDecoders.push({
                id,
                name: parsed.name || DECODER_NAMES[remappedCfg.kind] || remappedCfg.kind,
                color: parsed.color,
                config: remappedCfg,
                rows,
                visible: parsed.visible
              })
            } catch {
              if (id !== undefined) await engine.removeDecoder(id)
            }
          }
          continue
        }
        processedSessionIdx.add(i)
        sessionProgress = true
        if (isSigrokConfig(parsed.config)) {
          if (!bridge.sigrokAddDecoder) continue
          const meta = sigrokCatalog.find((m) => m.id === parsed.config.decoderId)
          if (!meta) continue
          let id: number | undefined
          try {
            id = await bridge.sigrokAddDecoder(parsed.config, meta)
            const rows = meta.rows.length > 0 ? [...meta.rows] : ['Annotations']
            decoderIdMap.set(parsed.id, id)
            restoredDecoders.push({
              id,
              name: parsed.name || meta.name || meta.id,
              color: parsed.color,
              config: parsed.config,
              rows,
              visible: parsed.visible,
              error: null,
              sigrokMeta: meta
            })
          } catch {
            if (id !== undefined) await bridge.sigrokRemoveDecoder?.(id)
          }
          continue
        }
        let id: number | undefined
        try {
          id = await engine.addDecoder(parsed.config)
          const rows = await engine.decoderRows(parsed.config)
          decoderIdMap.set(parsed.id, id)
          restoredDecoders.push({
            id,
            name: parsed.name || DECODER_NAMES[parsed.config.kind],
            color: parsed.color,
            config: parsed.config,
            rows,
            visible: parsed.visible
          })
        } catch {
          if (id !== undefined) await engine.removeDecoder(id)
        }
      }
    }

    const markers = restoreSessionUnifiedMarkers(session)
    const segmentRules = remapSegmentRules(session.segmentRules, decoderIdMap)
    const contractRules = filterTimingContracts(session.timingContracts?.rules, names.length)
    const contractScope: ContractScope = session.timingContracts?.scope === 'markers' ? 'markers' : 'full'
    const { specs: pipelineSpecs, activeSpecId } = remapPipelineSpecs(
      session.pipelineSpecs?.specs,
      session.pipelineSpecs?.activeSpecId,
      decoderIdMap,
      names.length
    )
    const initial = useStore.getInitialState()

    set({
      channels,
      decoders: restoredDecoders,
      missingSamplerate,
      simMeta: null,
      buses: [],
      simPicker: null,
      busHover: null,
      follow: true,
      markers,
      markerRange: null,
      segmentRules,
      measurement: null,
      autoDetect: null,
      table: { ...initial.table, decoder: restoredDecoders[0]?.id ?? null },
      contracts: {
        ...initial.contracts,
        scope: contractScope,
        rules: contractRules,
        selectedContractId: contractRules[0]?.id ?? null
      },
      pipeline: {
        ...initial.pipeline,
        specs: pipelineSpecs,
        activeSpecId
      }
    })

    void runDecoderCascade(restoredDecoders.map((d) => d.id))
  } else {
    const buses = makeBusTracks(sim)
    set({
      channels: makeChannels(names.length, names),
      missingSamplerate,
      simMeta: sim ?? null,
      buses,
      simPicker: null,
      busHover: null,
      follow: true,
      markers: [],
      markerRange: null,
      segmentRules: [],
      autoDetect: null,
      contracts: resetContractEvaluationState(get().contracts),
      pipeline: resetPipelineReportState(get().pipeline)
    })
  }
  loadingFile = false
  await pollStatus()
  fit()
  const base = path.split(/[\\/]/).pop() ?? path
  if (sim && sim.buses.length > 0) {
    toast(`Opened ${base} (${names.length} pins, ${sim.buses.length} ${sim.buses.length === 1 ? 'bus' : 'buses'})`)
  } else if (missingSamplerate) {
    toast(`Opened ${base} — missing sample rate metadata (defaulted to 1 MHz; override in top bar)`)
  } else {
    toast(`Opened ${base}`)
  }
}

async function applyLoadedReference(path: string, selectedVars: number[] | null): Promise<ReferenceSummary | null> {
  const ref = await engine.loadReferenceFile(path, selectedVars)
  const cur = get().diff
  const nextAnchor = cur.anchor === 'trigger' && ref.trigger === null && ref.firstEdgeSample !== null ? 'firstEdge' : cur.anchor
  set({
    simPicker: null,
    diff: {
      ...cur,
      reference: ref,
      anchor: nextAnchor,
      report: null,
      reportKey: null,
      error: null
    }
  })
  toast(`Loaded "${path.split(/[\\/]/).pop()}" as Golden Reference`)
  if (get().status.samples > 0 && !isBusy(get().status)) {
    await runCaptureDiff()
  }
  return ref
}

export async function loadSimSelection(
  path: string,
  selectedVars: number[] | null,
  mode: 'capture' | 'reference' = 'capture'
): Promise<ReferenceSummary | null> {
  if (mode === 'reference') {
    try {
      return await applyLoadedReference(path, selectedVars)
    } catch (e) {
      toast(String((e as Error).message ?? e))
      return null
    }
  }
  loadingFile = true
  set({ overrunRetry: null })
  try {
    const loaded =
      typeof engine.loadSim === 'function' ? await engine.loadSim(path, selectedVars) : await engine.loadSession(path)
    await applyLoadedCapture(path, loaded ?? (await engine.loadSession(path)))
    return null
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return null
  } finally {
    loadingFile = false
  }
}

async function openPath(path: string) {
  if (isSimPath(path) && typeof engine.inspectSim === 'function') {
    try {
      const inspect = await engine.inspectSim(path)
      if (inspect?.needsPicker) {
        set({
          simPicker: {
            mode: 'capture',
            inspect,
            initialSelection: inspect.defaultSelection
          }
        })
        return
      }
      if (inspect) {
        await loadSimSelection(path, null, 'capture')
        return
      }
    } catch (e) {
      toast(String((e as Error).message ?? e))
      return
    }
  }
  loadingFile = true
  set({ overrunRetry: null })
  try {
    const loaded = await engine.loadSession(path)
    await applyLoadedCapture(path, loaded)
  } catch (e) {
    toast(String((e as Error).message ?? e))
  } finally {
    loadingFile = false
  }
}

export async function openFile() {
  const path = await bridge.openDialog()
  if (!path) return
  await openPath(path)
}

export async function openDroppedFile(file: File) {
  if (!bridge.registerDroppedFile) return
  if (!isSupportedCaptureName(file.name)) {
    toast(`Unsupported file "${file.name || 'dropped item'}" — drop a .sr, .csv, .fst, .vcd, or .ghw file`)
    return
  }
  try {
    const path = await bridge.registerDroppedFile(file)
    if (!path) {
      toast(`Could not resolve local path for "${file.name}".`)
      return
    }
    await openPath(path)
  } catch (e) {
    toast(String((e as Error).message ?? e))
  }
}

export async function openDroppedFiles(files: ArrayLike<File>) {
  const list = Array.from(files)
  if (list.length === 0) return
  const match = list.find((f) => isSupportedCaptureName(f.name)) ?? list[0]
  await openDroppedFile(match)
}

/** Loads the built-in mixed-signal demo synchronously and auto-decodes its protocols (web viewer). */
export async function loadWebDemo() {
  const existing = get().decoders
  for (const d of existing) {
    engine.removeDecoder(d.id)
  }
  const samplerate = 20_000_000
  const sampleLimit = 400_000 // 20 ms — one complete UART, I²C, SPI, PWM + analog loop
  set({
    overrunRetry: null,
    missingSamplerate: false,
    simMeta: null,
    buses: [],
    simPicker: null,
    busHover: null,
    decoders: [],
    autoDetect: null,
    markers: [],
    markerRange: null,
    segmentRules: [],
    deviceId: 'demo',
    deviceConnected: true,
    samplerate,
    channels: makeChannels(8),
    follow: true,
    contracts: resetContractEvaluationState(get().contracts),
    pipeline: resetPipelineReportState(get().pipeline)
  })
  try {
    await engine.start({
      deviceId: 'demo',
      samplerate,
      sampleLimit,
      trigger: [],
      pulseTrigger: null,
      pretrigger: 0,
      pretriggerTime: 0
    })
    await pollStatus()
    await runAutoDetect()
    await applyAllDetected(true)
    set({ autoDetect: null })
    fit()
    toast('Loaded mixed-signal demo (UART · I²C · SPI · PWM + Analog)')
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
    await (kind === 'sr' ? engine.save(path, names, buildSessionFromState(get())) : engine.exportVcd(path, names))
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

export function openIssueReportModal(contextError?: string | null) {
  set({
    issueReportOpen: true,
    issueReportContextError: contextError ?? null,
    serialConnectOpen: false,
    paletteOpen: false
  })
}

export function closeIssueReportModal() {
  set({ issueReportOpen: false, issueReportContextError: null })
}

export async function collectDiagnosticContext(
  opts: { includeEngineReport?: boolean; contextError?: string | null } = {}
): Promise<DiagnosticContext> {
  const s = get()
  const device = s.devices.find((d) => d.id === s.deviceId) ?? null
  const limit = effectiveSampleLimit(s.duration, s.samplerate, device?.maxSamples)
  let hardwareTrace: DiagnosticContext['hardwareTrace'] = []
  if (typeof engine.hardwareTrace === 'function') {
    try {
      const trace = await engine.hardwareTrace()
      if (Array.isArray(trace)) hardwareTrace = trace
    } catch {}
  }
  let engineDiagnosticReport: string | null = null
  if (opts.includeEngineReport && s.status.samples > 0 && typeof engine.diagnosticReport === 'function') {
    engineDiagnosticReport = await engine.diagnosticReport(hardwareChannelNames())
  }
  return {
    env: {
      appVersion: bridge.appVersion,
      osInfo: bridge.osInfo,
      electronVersion: bridge.electronVersion,
      platform: bridge.platform,
      readOnly: Boolean(bridge.readOnly)
    },
    device,
    deviceId: s.deviceId,
    deviceConnected: s.deviceConnected,
    pairedSerialDevices: s.pairedSerialDevices,
    pairedSerialIssues: s.pairedSerialIssues,
    samplerate: s.samplerate,
    duration: s.duration,
    effectiveSampleLimit: limit,
    channels: s.channels,
    pulseTrigger: s.pulseTrigger,
    pretrigger: s.pretrigger,
    pretriggerTime: s.pretriggerTime,
    voltageThreshold: s.voltageThreshold,
    status: s.status,
    hardwareTrace,
    engineDiagnosticReport,
    contextError: opts.contextError ?? s.issueReportContextError
  }
}

export async function copyDiagnosticReport() {
  if (bridge.readOnly && get().status.samples === 0) return toast('Nothing captured yet')
  try {
    const ctx = await collectDiagnosticContext({ includeEngineReport: true })
    const report = buildLocalDiagnosticReport(ctx)
    await bridge.copyText(report)
    toast('Copied diagnostic report to clipboard')
  } catch (e) {
    toast(String((e as Error).message ?? e))
  }
}

// ---- capture diff (Golden vs. Suspect) ----

export function diffInputKey(s = get()): string {
  const ref = s.diff.reference
  if (!ref) return 'no-ref'
  const chNames = Array.from({ length: s.channels.length }, (_, i) => `D${i}`)
  for (const c of s.channels) {
    if (c.index >= 0 && c.index < chNames.length) chNames[c.index] = c.name
  }
  const primary = getPrimaryMarkerSample(s.markers, s.markerRange)
  const markerA = primary !== null ? Math.round(primary) : 'null'
  return [
    ref.sourceLabel,
    ref.samples,
    ref.samplerate,
    ref.fromFile ? 1 : 0,
    ref.markerA ?? 'null',
    s.status.captureId,
    s.status.samples,
    s.status.decodeGen,
    markerA,
    chNames.join('\0'),
    s.diff.anchor,
    s.diff.tolNs,
    s.diff.perBurstResync ? 1 : 0
  ].join('|')
}

let inFlightDiffKey: string | null = null
let inFlightDiffPromise: Promise<CaptureDiffReport | null> | null = null
let inFlightDiffToken: symbol | null = null

export async function pinReference(): Promise<ReferenceSummary | null> {
  const { status, markers, markerRange } = get()
  if (status.samples === 0) {
    toast('Capture or open a trace first')
    return null
  }
  if (isBusy(status)) {
    toast('Stop capture before pinning Golden Reference')
    return null
  }
  if (status.decoding) {
    toast('Wait for protocol decoders to finish before pinning')
    return null
  }
  try {
    const primary = getPrimaryMarkerSample(markers, markerRange)
    const ma = primary !== null ? Math.round(primary) : null
    const ref = await engine.pinReference(ma, hardwareChannelNames())
    const cur = get().diff
    const nextAnchor = cur.anchor === 'trigger' && ref.trigger === null && ref.firstEdgeSample !== null ? 'firstEdge' : cur.anchor
    set({
      diff: {
        ...cur,
        reference: ref,
        anchor: nextAnchor,
        report: null,
        reportKey: null,
        error: null
      }
    })
    toast(`Pinned "${ref.sourceLabel}" as Golden Reference`)
    if (get().status.samples > 0 && !isBusy(get().status)) {
      await runCaptureDiff()
    }
    return ref
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return null
  }
}

export async function loadReferenceFile(): Promise<ReferenceSummary | null> {
  const path = await bridge.openDialog()
  if (!path) return null
  if (isSimPath(path) && typeof engine.inspectSim === 'function') {
    try {
      const inspect = await engine.inspectSim(path)
      if (inspect?.needsPicker) {
        set({
          simPicker: {
            mode: 'reference',
            inspect,
            initialSelection: inspect.defaultSelection
          }
        })
        return null
      }
    } catch (e) {
      toast(String((e as Error).message ?? e))
      return null
    }
  }
  try {
    return await applyLoadedReference(path, null)
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return null
  }
}

export async function clearReference(): Promise<void> {
  await engine.clearReference()
  set({
    diff: {
      ...get().diff,
      reference: null,
      report: null,
      reportKey: null,
      computing: false,
      error: null
    }
  })
  toast('Cleared Golden Reference')
}

export async function refreshReferenceStatus(): Promise<ReferenceSummary | null> {
  const ref = await engine.referenceStatus()
  const cur = get().diff
  set({
    diff: {
      ...cur,
      reference: ref,
      ...(ref ? {} : { report: null, reportKey: null, error: null })
    }
  })
  return ref
}

export async function runCaptureDiff(): Promise<CaptureDiffReport | null> {
  const st = get()
  if (!st.diff.reference || st.status.samples === 0 || isBusy(st.status)) {
    if (st.diff.report && st.status.samples === 0) {
      set({ diff: { ...st.diff, report: null, reportKey: null, computing: false } })
    }
    return null
  }
  const reqKey = diffInputKey(st)
  if (inFlightDiffKey === reqKey && inFlightDiffPromise) {
    return inFlightDiffPromise
  }
  const token = Symbol('diff')
  inFlightDiffKey = reqKey
  inFlightDiffToken = token
  inFlightDiffPromise = null
  set({ diff: { ...st.diff, computing: true, error: null } })
  const runPromise = (async (): Promise<CaptureDiffReport | null> => {
    try {
      const primary = getPrimaryMarkerSample(st.markers, st.markerRange)
      const curMarkerA = primary !== null ? Math.round(primary) : null
      const report = await engine.computeDiff(
        st.diff.anchor,
        curMarkerA,
        st.diff.tolNs,
        hardwareChannelNames(),
        st.diff.perBurstResync
      )
      if (diffInputKey() !== reqKey || !get().diff.reference) {
        if (inFlightDiffToken === token && get().diff.computing) {
          set({ diff: { ...get().diff, computing: false } })
        }
        return null
      }
      set({
        diff: {
          ...get().diff,
          report,
          reportKey: reqKey,
          computing: false,
          error: null
        }
      })
      return report
    } catch (e) {
      if (diffInputKey() === reqKey) {
        set({
          diff: {
            ...get().diff,
            report: null,
            reportKey: null,
            computing: false,
            error: String((e as Error).message ?? e)
          }
        })
      } else if (inFlightDiffToken === token && get().diff.computing) {
        set({ diff: { ...get().diff, computing: false } })
      }
      return null
    } finally {
      if (inFlightDiffToken === token) {
        inFlightDiffKey = null
        inFlightDiffPromise = null
        inFlightDiffToken = null
      }
    }
  })()
  if (inFlightDiffToken === token) {
    inFlightDiffPromise = runPromise
  }
  return runPromise
}

export function glideToDiffTime(curTS: number, spanS = 0): void {
  const { status, diff } = get()
  if (status.samples === 0 || status.samplerate <= 0 || !Number.isFinite(curTS)) return
  const t0CurS = diff.report?.t0CurS ?? (status.trigger !== null ? status.trigger / status.samplerate : 0)
  const startSample = (t0CurS + curTS) * status.samplerate
  if (spanS > 0) {
    frameSpan(startSample, Math.max(startSample + spanS * status.samplerate, startSample + 4))
  } else {
    glideToSample(startSample, Math.max(4, status.samplerate * 2e-6))
  }
}

// ---- timing contracts (F2) ----

function resetContractEvaluationState(contracts: ContractsState): ContractsState {
  return {
    ...contracts,
    results: [],
    selectedViolationIndex: null,
    selectedWorstPairRuleId: null,
    bracket: null,
    running: false,
    error: null,
    resultKey: null
  }
}

export function contractBoundsSamples(s = get()): [number | null, number | null] {
  if (s.contracts.scope !== 'markers' || s.status.samples === 0) {
    return [null, null]
  }
  const pair = resolveMarkerRange(s.markers, s.markerRange)
  if (!pair) return [null, null]
  const lo = Math.max(0, Math.floor(Math.min(pair[0].sample, pair[1].sample)))
  const hi = Math.min(s.status.samples, Math.ceil(Math.max(pair[0].sample, pair[1].sample)))
  return lo < hi ? [lo, hi] : [null, null]
}

export function contractsInputKey(s = get()): string {
  const [lo, hi] = contractBoundsSamples(s)
  return [
    s.status.captureId,
    s.status.samples,
    s.status.samplerate,
    s.status.glitchFilter,
    lo ?? 'null',
    hi ?? 'null',
    JSON.stringify(s.contracts.rules)
  ].join('|')
}

export function setContractScope(scope: ContractScope): void {
  const cur = get().contracts
  if (cur.scope === scope) return
  set({
    contracts: {
      ...cur,
      scope,
      selectedViolationIndex: null,
      selectedWorstPairRuleId: null,
      bracket: null
    }
  })
}

export function addContractRule(rule: Omit<TimingContractRule, 'id'> & { id?: string }): TimingContractRule {
  const id = rule.id?.trim() || `rule-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`
  const created: TimingContractRule = { ...rule, id }
  const cur = get().contracts
  set({
    contracts: {
      ...cur,
      rules: [...cur.rules, created],
      selectedContractId: created.id
    }
  })
  return created
}

export function updateContractRule(id: string, patch: Partial<TimingContractRule>): void {
  const cur = get().contracts
  const clearBracket = cur.bracket?.ruleId === id
  set({
    contracts: {
      ...cur,
      rules: cur.rules.map((r) => (r.id === id ? { ...r, ...patch, id } : r)),
      ...(clearBracket ? { bracket: null, selectedViolationIndex: null, selectedWorstPairRuleId: null } : {})
    }
  })
}

export function deleteContractRule(id: string): void {
  const cur = get().contracts
  const clearSel = cur.selectedContractId === id
  const clearBracket = cur.bracket?.ruleId === id
  set({
    contracts: {
      ...cur,
      rules: cur.rules.filter((r) => r.id !== id),
      results: cur.results.filter((r) => r.ruleId !== id),
      ...(clearSel ? { selectedContractId: null, selectedViolationIndex: null, selectedWorstPairRuleId: null } : {}),
      ...(clearBracket ? { bracket: null, selectedViolationIndex: null, selectedWorstPairRuleId: null } : {})
    }
  })
}

function ruleSignature(r: TimingContractRule): string {
  return [r.sourceCh, r.sourceEdge, r.targetCh, r.targetEdge, r.search, r.qualifierCh ?? 'none', r.qualifierHigh ? 1 : 0].join(':')
}

export async function suggestContractsFromDecoders(): Promise<TimingContractRule[]> {
  try {
    const suggested = await engine.suggestTimingContracts()
    if (!suggested.length) {
      toast('Add a SPI, I²C, Parallel, or UART decoder first to auto-suggest contracts')
      return []
    }
    const cur = get().contracts
    const existingSigs = new Set(cur.rules.map(ruleSignature))
    const existingIds = new Set(cur.rules.map((r) => r.id))
    const added: TimingContractRule[] = []
    for (const r of suggested) {
      const sig = ruleSignature(r)
      if (existingSigs.has(sig)) continue
      existingSigs.add(sig)
      let id = r.id
      let n = 2
      while (existingIds.has(id)) {
        id = `${r.id}-${n++}`
      }
      existingIds.add(id)
      added.push({ ...r, id })
    }
    if (!added.length) {
      toast('All suggested decoder contracts are already added')
      return []
    }
    set({
      contracts: {
        ...get().contracts,
        rules: [...get().contracts.rules, ...added],
        selectedContractId: added[0].id
      }
    })
    toast(`Added ${added.length} timing contract${added.length === 1 ? '' : 's'}`)
    const st = get().status
    if (st.samples > 0 && !isBusy(st)) {
      await runTimingContracts()
    }
    return added
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return []
  }
}

let inFlightContractsKey: string | null = null
let inFlightContractsPromise: Promise<TimingContractResult[]> | null = null
let inFlightContractsToken: symbol | null = null

export async function runTimingContracts(): Promise<TimingContractResult[]> {
  const st = get()
  if (st.status.samples === 0 || isBusy(st.status) || st.contracts.rules.length === 0) {
    if (st.contracts.results.length > 0 || st.contracts.resultKey !== null || st.contracts.running) {
      set({
        contracts: {
          ...st.contracts,
          results: [],
          resultKey: null,
          running: false
        }
      })
    }
    return []
  }
  const reqKey = contractsInputKey(st)
  if (inFlightContractsKey === reqKey && inFlightContractsPromise) {
    return inFlightContractsPromise
  }
  const token = Symbol('contracts')
  inFlightContractsKey = reqKey
  inFlightContractsToken = token
  inFlightContractsPromise = null
  set({ contracts: { ...st.contracts, running: true, error: null } })
  const runPromise = (async (): Promise<TimingContractResult[]> => {
    try {
      const [lo, hi] = contractBoundsSamples(st)
      const results = await engine.evaluateTimingContracts(st.contracts.rules, lo, hi)
      if (contractsInputKey() !== reqKey) {
        if (inFlightContractsToken === token && get().contracts.running) {
          set({ contracts: { ...get().contracts, running: false } })
        }
        return []
      }
      const cur = get().contracts
      const keepBracket = cur.bracket && cur.rules.some((r) => r.id === cur.bracket!.ruleId)
      set({
        contracts: {
          ...cur,
          results,
          resultKey: reqKey,
          running: false,
          error: null,
          ...(keepBracket ? {} : { bracket: null, selectedViolationIndex: null, selectedWorstPairRuleId: null })
        }
      })
      return results
    } catch (e) {
      if (contractsInputKey() === reqKey) {
        set({
          contracts: {
            ...get().contracts,
            results: [],
            resultKey: null,
            running: false,
            error: String((e as Error).message ?? e)
          }
        })
      } else if (inFlightContractsToken === token && get().contracts.running) {
        set({ contracts: { ...get().contracts, running: false } })
      }
      return []
    } finally {
      if (inFlightContractsToken === token) {
        inFlightContractsKey = null
        inFlightContractsPromise = null
        inFlightContractsToken = null
      }
    }
  })()
  if (inFlightContractsToken === token) {
    inFlightContractsPromise = runPromise
  }
  return runPromise
}

export function selectContractViolation(rule: TimingContractRule, violation: TimingViolation, index: number): void {
  const cur = get().contracts
  if (cur.selectedContractId === rule.id && cur.selectedViolationIndex === index && cur.bracket !== null) {
    clearContractBracket()
    return
  }
  if (violation.dstSample !== null) {
    const lo = Math.min(violation.srcSample, violation.dstSample)
    const hi = Math.max(violation.srcSample, violation.dstSample)
    frameSpan(lo, Math.max(hi, lo + 4))
  } else {
    glideToSample(violation.srcSample, Math.max(4, get().status.samplerate * 2e-6))
  }
  const deltaStr = violation.deltaNs !== null ? fmtTime(violation.deltaNs * 1e-9, 4) : 'Unpaired'
  const marginStr =
    violation.marginNs !== null ? ` (${violation.marginNs >= 0 ? '+' : ''}${fmtTime(violation.marginNs * 1e-9, 3)})` : ''
  const status: 'pass' | 'marginal' | 'fail' = violation.kind === 'marginal' ? 'marginal' : 'fail'
  set({
    contracts: {
      ...get().contracts,
      selectedContractId: rule.id,
      selectedViolationIndex: index,
      selectedWorstPairRuleId: null,
      bracket: {
        ruleId: rule.id,
        srcCh: rule.sourceCh,
        dstCh: rule.targetCh,
        srcSample: violation.srcSample,
        dstSample: violation.dstSample,
        label: `${deltaStr}${marginStr}`,
        status
      }
    }
  })
}

export function selectContractWorstPair(rule: TimingContractRule, result: TimingContractResult): void {
  const pair = result.worstPair
  if (!pair) return
  const cur = get().contracts
  if (cur.selectedContractId === rule.id && cur.selectedWorstPairRuleId === rule.id && cur.bracket !== null) {
    clearContractBracket()
    return
  }
  const lo = Math.min(pair.srcSample, pair.dstSample)
  const hi = Math.max(pair.srcSample, pair.dstSample)
  frameSpan(lo, Math.max(hi, lo + 4))
  const deltaStr = fmtTime(pair.deltaNs * 1e-9, 4)
  const marginStr = ` (${pair.marginNs >= 0 ? '+' : ''}${fmtTime(pair.marginNs * 1e-9, 3)})`
  const status: 'pass' | 'marginal' | 'fail' =
    pair.marginNs < 0 ? 'fail' : pair.marginNs <= result.quantumNs ? 'marginal' : 'pass'
  set({
    contracts: {
      ...get().contracts,
      selectedContractId: rule.id,
      selectedViolationIndex: null,
      selectedWorstPairRuleId: rule.id,
      bracket: {
        ruleId: rule.id,
        srcCh: rule.sourceCh,
        dstCh: rule.targetCh,
        srcSample: pair.srcSample,
        dstSample: pair.dstSample,
        label: `${deltaStr}${marginStr}`,
        status
      }
    }
  })
}

export function clearContractBracket(): void {
  set({
    contracts: {
      ...get().contracts,
      selectedViolationIndex: null,
      selectedWorstPairRuleId: null,
      bracket: null
    }
  })
}

// ---- bus pipeline tracer (F3) ----

function resetPipelineReportState(pipeline: PipelineState): PipelineState {
  return {
    ...pipeline,
    report: null,
    selectedTraceId: null,
    running: false,
    error: null,
    reportKey: null
  }
}

export function activePipelineSpec(s = get()): PipelineSpec | null {
  const { specs, activeSpecId } = s.pipeline
  return specs.find((p) => p.id === activeSpecId) ?? null
}

export function pipelineInputKey(s = get()): string {
  const spec = activePipelineSpec(s)
  if (!spec) return 'no-spec'
  return [
    s.status.captureId,
    s.status.samples,
    s.status.samplerate,
    s.status.decodeGen,
    s.status.glitchFilter,
    JSON.stringify(spec)
  ].join('|')
}

export function selectPipelineSpec(id: string): void {
  const cur = get().pipeline
  if (cur.activeSpecId === id) return
  set({
    pipeline: {
      ...cur,
      activeSpecId: id,
      report: null,
      selectedTraceId: null,
      error: null,
      reportKey: null
    }
  })
}

export function setPipelineStatusFilter(statusFilter: PipelineStatusFilter): void {
  set({
    pipeline: {
      ...get().pipeline,
      statusFilter
    }
  })
}

function defaultPipelineStages(): PipelineStage[] {
  const decs = get().decoders
  if (decs.length >= 2) {
    return [
      {
        id: 'stage-0',
        label: decs[0].name,
        kind: { kind: 'decoder', decoderId: decs[0].id, row: null, classFilter: null, textContains: null, groupGapUs: 200 },
        minDelayUs: 0,
        maxDelayUs: 0
      },
      {
        id: 'stage-1',
        label: decs[1].name,
        kind: { kind: 'decoder', decoderId: decs[1].id, row: null, classFilter: null, textContains: null, groupGapUs: 200 },
        minDelayUs: 0,
        maxDelayUs: 5000
      }
    ]
  }
  const chs = get().channels
  const ch0 = chs[0]?.index ?? 0
  const ch1 = chs[1]?.index ?? 0
  return [
    {
      id: 'stage-0',
      label: chs[0]?.name ?? `D${ch0}`,
      kind: { kind: 'gpioEdge', channel: ch0, edge: 'rising' },
      minDelayUs: 0,
      maxDelayUs: 0
    },
    {
      id: 'stage-1',
      label: chs[1]?.name ?? `D${ch1}`,
      kind: { kind: 'gpioEdge', channel: ch1, edge: 'rising' },
      minDelayUs: 0,
      maxDelayUs: 5000
    }
  ]
}

export function addPipelineSpec(spec?: Partial<PipelineSpec>): PipelineSpec {
  const cur = get().pipeline
  const id = spec?.id?.trim() || `pipe-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`
  const created: PipelineSpec = {
    id,
    name: spec?.name?.trim() || `Pipeline ${cur.specs.length + 1}`,
    matchPolicy: spec?.matchPolicy ?? 'strictFifo',
    stages: spec?.stages && spec.stages.length >= 2 ? spec.stages : defaultPipelineStages(),
    ...(spec?.startSample !== undefined ? { startSample: spec.startSample } : {}),
    ...(spec?.endSample !== undefined ? { endSample: spec.endSample } : {})
  }
  set({
    pipeline: {
      ...cur,
      specs: [...cur.specs, created],
      activeSpecId: created.id,
      report: null,
      selectedTraceId: null,
      error: null,
      reportKey: null
    }
  })
  return created
}

export function updatePipelineSpec(id: string, patch: Partial<PipelineSpec>): void {
  const cur = get().pipeline
  const isActive = cur.activeSpecId === id
  set({
    pipeline: {
      ...cur,
      specs: cur.specs.map((p) => (p.id === id ? { ...p, ...patch, id } : p)),
      ...(isActive ? { selectedTraceId: null, reportKey: null, error: null } : {})
    }
  })
}

export function deletePipelineSpec(id: string): void {
  const cur = get().pipeline
  const nextSpecs = cur.specs.filter((p) => p.id !== id)
  const deletedActive = cur.activeSpecId === id
  set({
    pipeline: {
      ...cur,
      specs: nextSpecs,
      ...(deletedActive
        ? {
            activeSpecId: nextSpecs[0]?.id ?? null,
            report: null,
            selectedTraceId: null,
            error: null,
            reportKey: null
          }
        : {})
    }
  })
}

function pipelineSignature(p: PipelineSpec): string {
  return JSON.stringify({
    name: p.name,
    stages: p.stages.map((s) => s.kind)
  })
}

export async function suggestPipelinesFromContext(): Promise<PipelineSpec[]> {
  try {
    const suggested = await engine.suggestPipelines(hardwareChannelNames())
    if (!suggested.length) {
      toast('Add decoders or capture bus traffic first to auto-template a pipeline')
      return []
    }
    const cur = get().pipeline
    const existingSigs = new Set(cur.specs.map(pipelineSignature))
    const existingIds = new Set(cur.specs.map((p) => p.id))
    const added: PipelineSpec[] = []
    let firstMatchId: string | null = null

    for (const s of suggested) {
      const sig = pipelineSignature(s)
      if (existingSigs.has(sig)) {
        if (!firstMatchId) {
          firstMatchId = cur.specs.find((p) => pipelineSignature(p) === sig)?.id ?? null
        }
        continue
      }
      existingSigs.add(sig)
      let id = s.id
      let n = 2
      while (existingIds.has(id)) {
        id = `${s.id}-${n++}`
      }
      existingIds.add(id)
      added.push({ ...s, id })
    }

    if (!added.length) {
      if (firstMatchId && cur.activeSpecId !== firstMatchId) {
        selectPipelineSpec(firstMatchId)
      }
      toast('Suggested pipelines are already added')
      return []
    }

    set({
      pipeline: {
        ...get().pipeline,
        specs: [...get().pipeline.specs, ...added],
        activeSpecId: added[0].id,
        report: null,
        selectedTraceId: null,
        error: null,
        reportKey: null
      }
    })
    toast(`Added ${added.length} bus pipeline${added.length === 1 ? '' : 's'}`)

    const st = get().status
    if (st.samples > 0 && !isBusy(st) && !st.decoding) {
      await runPipelineTrace()
    }
    return added
  } catch (e) {
    toast(String((e as Error).message ?? e))
    return []
  }
}

let inFlightPipelineKey: string | null = null
let inFlightPipelinePromise: Promise<PipelineTraceReport | null> | null = null
let inFlightPipelineToken: symbol | null = null

export async function runPipelineTrace(): Promise<PipelineTraceReport | null> {
  const st = get()
  const spec = activePipelineSpec(st)
  if (!spec || st.status.samples === 0 || isBusy(st.status) || st.status.decoding) {
    if ((!spec || st.status.samples === 0) && (st.pipeline.report || st.pipeline.reportKey !== null || st.pipeline.running)) {
      set({
        pipeline: {
          ...st.pipeline,
          report: null,
          selectedTraceId: null,
          reportKey: null,
          running: false
        }
      })
    }
    return null
  }

  const reqKey = pipelineInputKey(st)
  if (inFlightPipelineKey === reqKey && inFlightPipelinePromise) {
    return inFlightPipelinePromise
  }
  const token = Symbol('pipeline')
  inFlightPipelineKey = reqKey
  inFlightPipelineToken = token
  inFlightPipelinePromise = null
  set({ pipeline: { ...st.pipeline, running: true, error: null } })
  const runPromise = (async (): Promise<PipelineTraceReport | null> => {
    try {
      const report = await engine.tracePipeline(spec)
      if (pipelineInputKey() !== reqKey) {
        if (inFlightPipelineToken === token && get().pipeline.running) {
          set({ pipeline: { ...get().pipeline, running: false } })
        }
        return null
      }
      const cur = get().pipeline
      const keepSelected =
        cur.selectedTraceId !== null && report.traces.some((t) => t.id === cur.selectedTraceId)
          ? cur.selectedTraceId
          : null
      set({
        pipeline: {
          ...cur,
          report,
          selectedTraceId: keepSelected,
          reportKey: reqKey,
          running: false,
          error: null
        }
      })
      return report
    } catch (e) {
      if (pipelineInputKey() === reqKey) {
        set({
          pipeline: {
            ...get().pipeline,
            report: null,
            selectedTraceId: null,
            reportKey: null,
            running: false,
            error: String((e as Error).message ?? e)
          }
        })
      } else if (inFlightPipelineToken === token && get().pipeline.running) {
        set({ pipeline: { ...get().pipeline, running: false } })
      }
      return null
    } finally {
      if (inFlightPipelineToken === token) {
        inFlightPipelineKey = null
        inFlightPipelinePromise = null
        inFlightPipelineToken = null
      }
    }
  })()
  if (inFlightPipelineToken === token) {
    inFlightPipelinePromise = runPromise
  }
  return runPromise
}

export function selectCausalTrace(trace: CausalTrace): void {
  const cur = get().pipeline
  if (cur.selectedTraceId === trace.id) {
    clearCausalTraceSelection()
    return
  }
  if (trace.events.length > 0) {
    const lo = Math.min(...trace.events.map((e) => e.startSample))
    const hi = Math.max(...trace.events.map((e) => e.endSample))
    frameSpan(lo, Math.max(hi, lo + 4))
  }
  set({
    pipeline: {
      ...get().pipeline,
      selectedTraceId: trace.id
    }
  })
}

export function clearCausalTraceSelection(): void {
  set({
    pipeline: {
      ...get().pipeline,
      selectedTraceId: null
    }
  })
}
