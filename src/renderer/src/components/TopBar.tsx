import { useEffect, useRef, useState } from 'react'
import {
  AlertTriangle,
  Check,
  Circle,
  ClipboardCheck,
  Code2,
  Command,
  Download,
  Filter,
  FolderOpen,
  Monitor,
  Moon,
  Play,
  RefreshCw,
  ShieldCheck,
  Sparkles,
  Square,
  Sun,
  Trash2,
  X,
  Zap
} from 'lucide-react'
import { bridge } from '../api'
import {
  bufferedDurationOptions,
  clearCapture,
  copyDiagnosticReport,
  dismissLinuxUdevPrompt,
  dismissOverrunRetry,
  dismissPairedSerialIssue,
  effectiveDurationValue,
  effectiveSampleLimit,
  installLinuxUsbAccess,
  installUsbDriver,
  isBusy,
  loadWebDemo,
  openFile,
  refreshDevices,
  retryAtLowerRate,
  selectDevice,
  setCaptureSamplerate,
  setGlitchFilter,
  setPulseTrigger,
  setTrigger,
  toast,
  toggleCapture
} from '../actions'
import { fmtFreq, fmtRate, fmtTime } from '../format'
import { pairedSerialKey } from '../settings'
import { set, setTheme, useStore } from '../store'
import type { ThemeMode } from '../theme'
import type { AcqState, PulseTrigger } from '../types'
import { SerialConnectPopover } from './SerialConnectPopover'

export const CONNECT_SERIAL_OPTION_VALUE = '__edgewise_connect_serial__'

export function canCopyDiagnosticReport(opts: {
  readOnly: boolean
  samples: number
  deviceId: string | null
  statusState: AcqState
  pairedSerialIssuesCount: number
}): boolean {
  if (opts.readOnly) return opts.samples > 0
  return Boolean(opts.deviceId || opts.statusState === 'error' || opts.samples > 0 || opts.pairedSerialIssuesCount > 0)
}

const COND_LABEL = { rising: '↑ Rising', falling: '↓ Falling', edge: '↕ Any edge', high: '▔ High', low: '▁ Low' }
const MOD = bridge.platform === 'darwin' ? '⌘' : 'Ctrl+'

const THRESHOLD_PRESET_LABELS: Record<string, string> = {
  '0.6': '0.6 V (1.2V)',
  '0.9': '0.9 V (1.8V)',
  '1.2': '1.2 V (2.5V)',
  '1.5': '1.5 V (3.3V)',
  '2.5': '2.5 V (5V)'
}

function thresholdOptions(min: number, max: number, step: number): number[] {
  const s = step > 0 ? step : 0.1
  const count = Math.round((max - min) / s)
  const out: number[] = []
  for (let i = 0; i <= count; i++) {
    out.push(Math.round((min + i * s) * 10) / 10)
  }
  return out
}

export function TopBar() {
  const devices = useStore((s) => s.devices)
  const deviceId = useStore((s) => s.deviceId)
  const deviceConnected = useStore((s) => s.deviceConnected)
  const pairedSerialDevices = useStore((s) => s.pairedSerialDevices)
  const pairedSerialIssues = useStore((s) => s.pairedSerialIssues)
  const scanning = useStore((s) => s.scanning)
  const samplerate = useStore((s) => s.samplerate)
  const duration = useStore((s) => s.duration)
  const voltageThreshold = useStore((s) => s.voltageThreshold)
  const missingSamplerate = useStore((s) => s.missingSamplerate)
  const status = useStore((s) => s.status)
  const dev = devices.find((d) => d.id === deviceId)
  const hasSerialOrPaired = pairedSerialDevices.length > 0 || devices.some((d) => d.driver === 'sump')
  const busy = isBusy(status)
  const readOnly = Boolean(bridge.readOnly)

  if (readOnly) {
    return (
      <header className="topbar">
        <div className="brand">
          <Logo busy={busy} />
          <span>Edgewise</span>
          <span className="web-viewer-badge">Web Viewer</span>
        </div>

        <div className="controls">
          <SamplerateOverrideChip busy={busy} />
          <GlitchFilterChip busy={busy} />
          <button
            className="web-cta-btn"
            data-testid="web-import-btn"
            onClick={openFile}
            title={`Import a local capture or simulation (.sr / .csv / .fst / .vcd / .ghw) (${MOD}O)`}
          >
            <FolderOpen size={14} />
            Import Capture…
          </button>
          <button
            className="web-ghost-btn"
            data-testid="web-demo-btn"
            onClick={() => void loadWebDemo()}
            title="Load built-in mixed-signal demo (UART, I²C, SPI, PWM + Analog)"
          >
            <Sparkles size={14} />
            Demo
          </button>
        </div>

        <div className="spacer" />
        <span
          className="web-local-badge"
          title="Your captures are parsed locally by WebAssembly in your browser — zero uploads, zero servers, zero telemetry"
        >
          <ShieldCheck size={13} />
          Local only · never uploaded
        </span>
        <ThemeMenu />
        <button
          className="icon-btn ghost"
          data-testid="web-custom-decoders-btn"
          title="Custom JS Decoders & Scripts (Web Worker)"
          aria-label="Custom Decoders and Scripts"
          onClick={() => set({ scriptsOpen: true })}
        >
          <Code2 size={15} />
        </button>
        <button className="icon-btn ghost" title={`Command palette (${MOD}K)`} onClick={() => set({ paletteOpen: true })}>
          <Command size={15} />
        </button>
        <button
          className="icon-btn ghost"
          title={`Copy diagnostic report (${MOD}⇧C)`}
          onClick={copyDiagnosticReport}
          disabled={status.samples === 0}
        >
          <ClipboardCheck size={15} />
        </button>
        <button className="icon-btn ghost" title="Clear capture" onClick={clearCapture} disabled={busy || status.samples === 0}>
          <Trash2 size={16} />
        </button>
        <a
          className="web-desktop-link"
          data-testid="web-desktop-link"
          href="../"
          title="Download the desktop app for live USB hardware capture"
        >
          <Download size={14} />
          Desktop App
        </a>
      </header>
    )
  }

  return (
    <header className={`topbar ${bridge.platform === 'darwin' ? 'mac' : ''}`}>
      <div className="brand">
        <Logo busy={busy} />
        <span>Edgewise</span>
      </div>

      <div className="controls">
        <div className="field-group">
          <label className="field">
            <span className="field-label">Device</span>
            <div className="field-row">
              <select
                value={deviceId ?? ''}
                onChange={(e) => {
                  if (e.target.value === CONNECT_SERIAL_OPTION_VALUE) {
                    set({ serialConnectOpen: true })
                    return
                  }
                  selectDevice(e.target.value)
                }}
                disabled={busy}
              >
                {devices.map((d) => (
                  <option key={d.id} value={d.id}>
                    {d.name}
                    {d.driver === 'sigrok' ? ' via sigrok-cli' : ''}
                    {d.id === deviceId && !deviceConnected ? ' (disconnected)' : ''}
                  </option>
                ))}
                <optgroup label="Serial / SUMP">
                  <option value={CONNECT_SERIAL_OPTION_VALUE}>
                    {hasSerialOrPaired ? 'Manage / connect serial devices…' : 'Connect serial / SUMP device…'}
                  </option>
                </optgroup>
              </select>
              <button
                className="icon-btn"
                title={scanning ? 'Scanning for devices…' : 'Rescan devices'}
                onClick={() => refreshDevices({ rescan: true })}
                disabled={busy || scanning}
              >
                <RefreshCw size={14} />
              </button>
            </div>
          </label>
          <SerialConnectPopover busy={busy} />
        </div>

        <label className="field">
          <span className="field-label">Sample rate</span>
          <select value={samplerate} onChange={(e) => set({ samplerate: Number(e.target.value) })} disabled={busy}>
            {(dev?.samplerates ?? [samplerate]).map((r) => (
              <option key={r} value={r}>
                {fmtRate(r)}
              </option>
            ))}
          </select>
        </label>

        <label className="field">
          <span className="field-label">Duration</span>
          <select
            value={effectiveDurationValue(duration, samplerate, dev?.maxSamples)}
            onChange={(e) => set({ duration: Number(e.target.value) })}
            disabled={busy}
            title={
              dev?.maxSamples
                ? `Hardware buffer limit: ${dev.maxSamples.toLocaleString('en-US')} samples max (${fmtTime(dev.maxSamples / Math.max(samplerate, 1))} at ${fmtRate(samplerate)}). Lower the sample rate for a longer capture window.`
                : undefined
            }
          >
            {bufferedDurationOptions(samplerate, dev?.maxSamples).map((opt) => (
              <option key={opt.value} value={opt.value}>
                {opt.label}
              </option>
            ))}
          </select>
        </label>

        {dev?.voltageThreshold && (
          <label className="field">
            <span className="field-label">Threshold</span>
            <select
              data-testid="threshold-select"
              value={voltageThreshold.toFixed(1)}
              onChange={(e) => set({ voltageThreshold: Number(e.target.value) })}
              disabled={busy}
            >
              {thresholdOptions(dev.voltageThreshold.min, dev.voltageThreshold.max, dev.voltageThreshold.step).map((v) => {
                const key = v.toFixed(1)
                return (
                  <option key={key} value={key}>
                    {THRESHOLD_PRESET_LABELS[key] ?? `${key} V`}
                  </option>
                )
              })}
            </select>
          </label>
        )}

        <TriggerChip />
        <GlitchFilterChip busy={busy} />
        {missingSamplerate && status.samples > 0 && <SamplerateOverrideChip busy={busy} />}
      </div>

      <div className="spacer" />
      {dev?.note && !dev.needsWinusbDriver && (
        <div className="device-note" title={dev.note}>
          {dev.note}
        </div>
      )}
      <ThemeMenu />
      <button
        className="icon-btn ghost"
        title="Custom Decoders & Scripts"
        aria-label="Custom Decoders and Scripts"
        onClick={() => set({ scriptsOpen: true })}
      >
        <Code2 size={15} />
      </button>
      <button className="icon-btn ghost" title={`Command palette (${MOD}K)`} onClick={() => set({ paletteOpen: true })}>
        <Command size={15} />
      </button>
      <button
        className="icon-btn ghost"
        title={`Copy diagnostic report (${MOD}⇧C)`}
        onClick={copyDiagnosticReport}
        disabled={
          !canCopyDiagnosticReport({
            readOnly: false,
            samples: status.samples,
            deviceId,
            statusState: status.state,
            pairedSerialIssuesCount: pairedSerialIssues.length
          })
        }
      >
        <ClipboardCheck size={15} />
      </button>
      <button className="icon-btn ghost" title={`Open capture or simulation (.sr / .csv / .fst / .vcd / .ghw) (${MOD}O)`} onClick={openFile}>
        <FolderOpen size={16} />
      </button>
      <button className="icon-btn ghost" title="Clear capture" onClick={clearCapture} disabled={busy || status.samples === 0}>
        <Trash2 size={16} />
      </button>
      <CaptureButton busy={busy} deviceConnected={deviceConnected} />
    </header>
  )
}

export function WinUsbDriverBanner() {
  const devices = useStore((s) => s.devices)
  const deviceId = useStore((s) => s.deviceId)
  const deviceConnected = useStore((s) => s.deviceConnected)
  const installingDriver = useStore((s) => s.installingDriver)
  const driverPromptDeviceId = useStore((s) => s.driverPromptDeviceId)
  const busy = isBusy(useStore((s) => s.status))
  const dev = devices.find((d) => d.id === deviceId)
  const needsDriver = Boolean(deviceConnected && dev && (dev.needsWinusbDriver || driverPromptDeviceId === dev.id))

  if (bridge.readOnly || !needsDriver || !dev) return null

  return (
    <div className="winusb-banner" role="alert">
      <AlertTriangle size={15} className="winusb-banner-icon" />
      <div className="winusb-banner-text">
        <strong>{dev.name}</strong> needs the Windows WinUSB driver before Edgewise can capture from it (no Zadig
        needed).
      </div>
      <button
        className="winusb-install-btn"
        onClick={() => installUsbDriver(dev)}
        disabled={installingDriver || busy}
      >
        <ShieldCheck size={13} />
        {installingDriver ? 'Installing USB driver…' : 'Install USB driver'}
      </button>
    </div>
  )
}

export function LinuxUdevBanner() {
  const devices = useStore((s) => s.devices)
  const deviceId = useStore((s) => s.deviceId)
  const deviceConnected = useStore((s) => s.deviceConnected)
  const installingUdev = useStore((s) => s.installingUdev)
  const linuxUdevPromptDeviceId = useStore((s) => s.linuxUdevPromptDeviceId)
  const linuxUdevFallbackCmd = useStore((s) => s.linuxUdevFallbackCmd)
  const scanning = useStore((s) => s.scanning)
  const busy = isBusy(useStore((s) => s.status))
  const dev = devices.find((d) => d.id === deviceId)

  if (bridge.readOnly || !deviceConnected || !dev || linuxUdevPromptDeviceId !== dev.id) return null

  return (
    <div className="winusb-banner" role="alert" data-testid="linux-udev-banner">
      <AlertTriangle size={15} className="winusb-banner-icon" />
      <div className="winusb-banner-text">
        {linuxUdevFallbackCmd ? (
          <>Polkit (pkexec) wasn&apos;t found. Run the udev setup command in a terminal, then rescan.</>
        ) : (
          <>
            <strong>{dev.name}</strong> needs Linux USB permission before Edgewise can open it.
          </>
        )}
      </div>
      {linuxUdevFallbackCmd ? (
        <>
          <button
            className="winusb-install-btn"
            data-testid="linux-udev-copy-btn"
            onClick={async () => {
              await bridge.copyText(linuxUdevFallbackCmd)
              toast('Setup command copied')
            }}
          >
            <ClipboardCheck size={13} />
            Copy setup command
          </button>
          <button
            className="winusb-install-btn"
            data-testid="linux-udev-rescan-btn"
            onClick={async () => {
              await refreshDevices({ rescan: true })
              dismissLinuxUdevPrompt()
            }}
            disabled={scanning || busy}
          >
            <RefreshCw size={13} />
            Rescan
          </button>
        </>
      ) : (
        <button
          className="winusb-install-btn"
          data-testid="linux-udev-grant-btn"
          onClick={() => installLinuxUsbAccess(dev)}
          disabled={installingUdev || busy}
        >
          <ShieldCheck size={13} />
          {installingUdev ? 'Granting USB access…' : 'Grant USB access'}
        </button>
      )}
      <button
        className="icon-btn ghost overrun-banner-dismiss"
        data-testid="linux-udev-dismiss"
        title="Dismiss"
        aria-label="Dismiss notification"
        onClick={dismissLinuxUdevPrompt}
      >
        <X size={14} />
      </button>
    </div>
  )
}

export function OverrunRetryBanner() {
  const overrunRetry = useStore((s) => s.overrunRetry)
  const deviceId = useStore((s) => s.deviceId)
  const deviceConnected = useStore((s) => s.deviceConnected)
  const busy = isBusy(useStore((s) => s.status))

  if (bridge.readOnly || !overrunRetry || overrunRetry.deviceId !== deviceId) return null

  return (
    <div className="winusb-banner overrun-banner" role="alert" data-testid="overrun-retry-banner">
      <AlertTriangle size={15} className="winusb-banner-icon" />
      <div className="winusb-banner-text">{overrunRetry.message}</div>
      <button
        className="winusb-install-btn"
        data-testid="overrun-retry-btn"
        onClick={() => retryAtLowerRate()}
        disabled={busy || !deviceConnected}
      >
        <RefreshCw size={13} />
        Retry at {fmtFreq(overrunRetry.nextSamplerate)}
      </button>
      <button
        className="icon-btn ghost overrun-banner-dismiss"
        data-testid="overrun-retry-dismiss"
        title="Dismiss"
        aria-label="Dismiss notification"
        onClick={dismissOverrunRetry}
      >
        <X size={14} />
      </button>
    </div>
  )
}

export interface PairedSerialIssueBannerViewProps {
  issue: {
    vid: number
    pid: number
    serialNumber: string
    message: string
  }
  extraCount: number
  scanning: boolean
  busy: boolean
  onRescan: () => void
  onManage: () => void
  onDismiss: () => void
}

export function PairedSerialIssueBannerView({
  issue,
  extraCount,
  scanning,
  busy,
  onRescan,
  onManage,
  onDismiss
}: PairedSerialIssueBannerViewProps) {
  return (
    <div className="winusb-banner" role="alert" data-testid="paired-serial-issue-banner">
      <AlertTriangle size={15} className="winusb-banner-icon" />
      <div className="winusb-banner-text">
        {issue.message}
        {extraCount > 0 ? ` (+${extraCount} more)` : ''}
      </div>
      <button
        type="button"
        className="winusb-install-btn"
        data-testid="serial-issue-rescan-btn"
        onClick={onRescan}
        disabled={scanning || busy}
      >
        <RefreshCw size={13} className={scanning ? 'spin' : undefined} />
        {scanning ? 'Rescanning…' : 'Rescan'}
      </button>
      <button
        type="button"
        className="winusb-install-btn"
        data-testid="serial-issue-manage-btn"
        onClick={onManage}
        disabled={busy}
      >
        Manage
      </button>
      <button
        type="button"
        className="icon-btn ghost overrun-banner-dismiss"
        data-testid="serial-issue-dismiss-btn"
        title="Dismiss"
        aria-label="Dismiss notification"
        onClick={onDismiss}
      >
        <X size={14} />
      </button>
    </div>
  )
}

export function PairedSerialIssueBanner() {
  const issues = useStore((s) => s.pairedSerialIssues)
  const dismissed = useStore((s) => s.dismissedSerialIssueKeys)
  const scanning = useStore((s) => s.scanning)
  const busy = isBusy(useStore((s) => s.status))

  if (bridge.readOnly) return null
  const visible = issues.filter((issue) => !dismissed.includes(pairedSerialKey(issue)))
  if (visible.length === 0) return null
  const primary = visible[0]

  return (
    <PairedSerialIssueBannerView
      issue={primary}
      extraCount={visible.length - 1}
      scanning={scanning}
      busy={busy}
      onRescan={() => void refreshDevices({ rescan: true })}
      onManage={() => set({ serialConnectOpen: true })}
      onDismiss={() => dismissPairedSerialIssue(primary)}
    />
  )
}

function CaptureButton({ busy, deviceConnected }: { busy: boolean; deviceConnected: boolean }) {
  const status = useStore((s) => s.status)
  const duration = useStore((s) => s.duration)
  const rate = useStore((s) => s.samplerate)
  const maxSamples = useStore((s) => s.devices.find((d) => d.id === s.deviceId)?.maxSamples)
  const limit = effectiveSampleLimit(duration, rate, maxSamples)
  const pct = busy && limit > 0 ? Math.min(100, (status.samples / limit) * 100) : 0
  const label =
    status.state === 'starting' ? status.message || 'Starting…' : status.state === 'waiting' ? 'Armed' : busy ? 'Stop' : 'Start'
  const disabled = !busy && !deviceConnected
  return (
    <button
      className={`capture-btn ${busy ? 'busy' : ''} ${status.state}`}
      onClick={toggleCapture}
      disabled={disabled}
      title={disabled ? "Device isn't connected" : 'Start / stop (Space)'}
    >
      <span className="capture-fill" style={{ width: `${pct}%` }} />
      <span className="capture-content">
        {busy ? (
          status.state === 'waiting' ? (
            <Circle size={12} className="pulse" />
          ) : (
            <Square size={12} fill="currentColor" />
          )
        ) : (
          <Play size={13} fill="currentColor" />
        )}
        {label}
      </span>
    </button>
  )
}

function SamplerateOverrideChip({ busy }: { busy: boolean }) {
  const rate = useStore((s) => s.status.samplerate)
  const samples = useStore((s) => s.status.samples)
  const missing = useStore((s) => s.missingSamplerate)
  const [open, setOpen] = useState(false)
  const [customText, setCustomText] = useState('')
  const ref = useRef<HTMLDivElement>(null)

  useEffect(() => {
    if (!open) return
    setCustomText(String(rate || 1_000_000))
    const close = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && setOpen(false)
    window.addEventListener('mousedown', close)
    return () => window.removeEventListener('mousedown', close)
  }, [open, rate])

  const presets = [100_000, 1_000_000, 4_000_000, 8_000_000, 12_000_000, 16_000_000, 20_000_000, 24_000_000, 48_000_000, 100_000_000]
  const applyCustom = () => {
    const cleaned = customText.trim().toLowerCase().replace(/_/g, '')
    const m = cleaned.match(/^([0-9]+(?:\.[0-9]+)?)\s*(ghz|g|mhz|m|khz|k|hz)?$/)
    if (!m) return
    const num = Number(m[1])
    if (!Number.isFinite(num) || num <= 0) return
    const unit = m[2] ?? ''
    const mult = unit.startsWith('g') ? 1e9 : unit.startsWith('m') ? 1e6 : unit.startsWith('k') ? 1e3 : 1
    void setCaptureSamplerate(num * mult)
    setOpen(false)
  }

  return (
    <div className="field" ref={ref}>
      <span className="field-label">Rate</span>
      <button
        className={`chip ${missing ? 'on-accent' : ''}`}
        data-testid="samplerate-override-btn"
        onClick={() => setOpen(!open)}
        disabled={busy || samples === 0}
        title={
          missing
            ? 'Capture omitted sample rate metadata (defaulted to 1 MHz) — click to override'
            : 'Override capture sample rate (re-runs protocol decoders)'
        }
      >
        {fmtRate(rate || 1_000_000)}
      </button>
      {open && (
        <div className="popover sm" data-testid="samplerate-override-popover">
          <div className="popover-title">Override sample rate</div>
          <div className="hint" style={{ marginBottom: 8 }}>
            {missing
              ? 'This .sr file omitted samplerate metadata. Pick the capture rate to decode timing accurately.'
              : 'Overrides capture timing and re-runs active decoders without modifying the file.'}
          </div>
          <div className="gf-list">
            {presets.map((r) => (
              <button
                key={r}
                className={`gf-opt ${rate === r ? 'on' : ''}`}
                data-testid={`rate-opt-${r}`}
                onClick={() => {
                  void setCaptureSamplerate(r)
                  setOpen(false)
                }}
              >
                <span>{fmtRate(r)}</span>
                <span className="mono muted">{fmtTime(1 / r)}/sample</span>
              </button>
            ))}
          </div>
          <div className="form-row" style={{ marginTop: 8 }}>
            <input
              type="text"
              data-testid="rate-custom-input"
              placeholder="e.g. 16MHz or 4000000"
              value={customText}
              onChange={(e) => setCustomText(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && applyCustom()}
            />
            <button type="button" className="pill accent" onClick={applyCustom}>
              Apply
            </button>
          </div>
        </div>
      )}
    </div>
  )
}

function GlitchFilterChip({ busy }: { busy: boolean }) {
  const gf = useStore((s) => s.status.glitchFilter)
  const samples = useStore((s) => s.status.samples)
  const rate = useStore((s) => s.status.samplerate)
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLDivElement>(null)

  useEffect(() => {
    if (!open) return
    const close = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && setOpen(false)
    window.addEventListener('mousedown', close)
    return () => window.removeEventListener('mousedown', close)
  }, [open])

  const presets = [0, 2, 3, 5, 10, 20]
  return (
    <div className="field" ref={ref}>
      <span className="field-label">Filter</span>
      <button
        className={`chip ${gf > 0 ? 'on-accent' : ''}`}
        onClick={() => setOpen(!open)}
        disabled={busy || samples === 0}
        title="Non-destructive digital glitch filter"
      >
        <Filter size={12} />
        {gf > 0 ? `< ${gf}s` : 'Off'}
      </button>
      {open && (
        <div className="popover sm">
          <div className="popover-title">Digital glitch filter (non-destructive)</div>
          <div className="hint" style={{ marginBottom: 8 }}>
            Suppresses pulses narrower than the threshold without altering raw capture data.
          </div>
          <div className="gf-list">
            {presets.map((n) => (
              <button
                key={n}
                className={`gf-opt ${gf === n ? 'on' : ''}`}
                onClick={() => {
                  setGlitchFilter(n)
                  setOpen(false)
                }}
              >
                <span>{n === 0 ? 'Off (raw signal)' : `< ${n} samples`}</span>
                {n > 0 && <span className="mono muted">{fmtTime(n / Math.max(rate, 1))}</span>}
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  )
}

function TriggerChip() {
  const channels = useStore((s) => s.channels)
  const pretrigger = useStore((s) => s.pretrigger)
  const pretriggerTime = useStore((s) => s.pretriggerTime)
  const pulseTrigger = useStore((s) => s.pulseTrigger)
  // "Until stopped" has no length to take a percentage of, so it keeps a time instead.
  const untilStopped = useStore((s) => s.duration === 0 && !s.devices.find((d) => d.id === s.deviceId)?.maxSamples)
  const [open, setOpen] = useState(false)
  const [filter, setFilter] = useState('')
  const ref = useRef<HTMLDivElement>(null)
  const active = channels.filter((c) => c.trigger)
  const byIndex = [...channels].sort((a, b) => a.index - b.index)
  const q = filter.trim().toLowerCase()
  const filtered = q
    ? byIndex.filter((c) => c.name.toLowerCase().includes(q) || `d${c.index}`.includes(q))
    : byIndex

  useEffect(() => {
    if (!open) {
      setFilter('')
      return
    }
    const close = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && setOpen(false)
    window.addEventListener('mousedown', close)
    return () => window.removeEventListener('mousedown', close)
  }, [open])

  const summaryParts = active.map((c) => `${c.name} ${COND_LABEL[c.trigger!].split(' ')[0]}`)
  if (pulseTrigger) {
    const ch = channels.find((c) => c.index === pulseTrigger.channel)?.name ?? `D${pulseTrigger.channel}`
    summaryParts.push(`${ch} ${pulseTrigger.high ? 'H' : 'L'}${pulseTrigger.mode === 'less' ? '<' : '>'}${fmtTime(pulseTrigger.durationS)}`)
  }
  const hasTrigger = summaryParts.length > 0

  const updatePulse = (patch: Partial<PulseTrigger>) => {
    const base: PulseTrigger = pulseTrigger ?? { channel: 0, high: true, mode: 'less', durationS: 1e-6 }
    setPulseTrigger({ ...base, ...patch })
  }

  return (
    <div className="field trigger" ref={ref}>
      <span className="field-label">Trigger</span>
      <button className={`chip ${hasTrigger ? 'on' : ''}`} onClick={() => setOpen(!open)}>
        <Zap size={12} />
        {!hasTrigger ? 'None' : summaryParts.join(' & ')}
      </button>
      {open && (
        <div className="popover">
          <div className="popover-title">Trigger when all match</div>
          {byIndex.length > 16 && (
            <input
              className="trig-filter"
              placeholder={`Filter ${byIndex.length} channels…`}
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
            />
          )}
          <div className="trig-grid">
            {filtered.map((c) => (
              <div key={c.index} className="trig-row">
                <span className="ch-bar sm" style={{ background: c.color }} />
                <span className="trig-name" title={`D${c.index} · ${c.name}`}>
                  {c.name}
                </span>
                <select value={c.trigger ?? ''} onChange={(e) => setTrigger(c.index, (e.target.value || null) as any)}>
                  <option value="">—</option>
                  {Object.entries(COND_LABEL).map(([k, v]) => (
                    <option key={k} value={k}>
                      {v}
                    </option>
                  ))}
                </select>
              </div>
            ))}
          </div>

          <div className="popover-sub">
            <label className="pulse-toggle">
              <input
                type="checkbox"
                checked={pulseTrigger !== null}
                onChange={(e) =>
                  setPulseTrigger(e.target.checked ? { channel: 0, high: true, mode: 'less', durationS: 1e-6 } : null)
                }
              />
              <span>Pulse-width / Glitch trigger</span>
            </label>
            {pulseTrigger && (
              <div className="pulse-row">
                <select value={pulseTrigger.channel} onChange={(e) => updatePulse({ channel: Number(e.target.value) })}>
                  {byIndex.map((c) => (
                    <option key={c.index} value={c.index}>
                      {c.name}
                    </option>
                  ))}
                </select>
                <select value={pulseTrigger.high ? '1' : '0'} onChange={(e) => updatePulse({ high: e.target.value === '1' })}>
                  <option value="1">High</option>
                  <option value="0">Low</option>
                </select>
                <select value={pulseTrigger.mode} onChange={(e) => updatePulse({ mode: e.target.value as 'less' | 'greater' })}>
                  <option value="less">&lt;</option>
                  <option value="greater">&gt;</option>
                </select>
                <select value={String(pulseTrigger.durationS)} onChange={(e) => updatePulse({ durationS: Number(e.target.value) })}>
                  {[
                    [100e-9, '100 ns'],
                    [250e-9, '250 ns'],
                    [500e-9, '500 ns'],
                    [1e-6, '1 µs'],
                    [5e-6, '5 µs'],
                    [10e-6, '10 µs'],
                    [50e-6, '50 µs'],
                    [100e-6, '100 µs'],
                    [500e-6, '500 µs'],
                    [1e-3, '1 ms'],
                    [10e-3, '10 ms']
                  ].map(([v, l]) => (
                    <option key={String(v)} value={String(v)}>
                      {l}
                    </option>
                  ))}
                </select>
              </div>
            )}
          </div>

          <label className="slider">
            <span>Pre-trigger</span>
            {untilStopped ? (
              <input
                type="range"
                min={0}
                max={1}
                step={0.01}
                value={pretriggerTime}
                onChange={(e) => set({ pretriggerTime: Number(e.target.value) })}
              />
            ) : (
              <input
                type="range"
                min={0}
                max={0.9}
                step={0.05}
                value={pretrigger}
                onChange={(e) => set({ pretrigger: Number(e.target.value) })}
              />
            )}
            <span className="mono">{untilStopped ? fmtTime(pretriggerTime) : `${Math.round(pretrigger * 100)}%`}</span>
          </label>
          {hasTrigger && (
            <button
              className="link"
              onClick={() => {
                active.forEach((c) => setTrigger(c.index, null))
                setPulseTrigger(null)
              }}
            >
              Clear trigger
            </button>
          )}
        </div>
      )}
    </div>
  )
}

const THEME_OPTIONS: { mode: ThemeMode; label: string; desc: string }[] = [
  { mode: 'dark', label: 'Dark', desc: 'Low-glare bench palette' },
  { mode: 'light', label: 'Light', desc: 'High-contrast datasheet & lab notes' },
  { mode: 'system', label: 'System', desc: 'Match operating system appearance' }
]

function ThemeMenu() {
  const theme = useStore((s) => s.theme)
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLDivElement>(null)

  useEffect(() => {
    if (!open) return
    const close = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && setOpen(false)
    window.addEventListener('mousedown', close)
    return () => window.removeEventListener('mousedown', close)
  }, [open])

  const Icon = theme === 'light' ? Sun : theme === 'system' ? Monitor : Moon
  const label = theme === 'light' ? 'Light' : theme === 'system' ? 'System' : 'Dark'
  return (
    <div className="theme-menu-wrap" ref={ref}>
      <button
        className={`icon-btn ghost ${open ? 'active' : ''}`}
        aria-label="Theme"
        data-theme-mode={theme}
        title={`Appearance: ${label} (click to switch Dark / Light / System)`}
        onClick={() => setOpen((o) => !o)}
      >
        <Icon size={15} />
      </button>
      {open && (
        <div className="popover sm theme-popover" role="menu" aria-label="Appearance theme">
          <div className="popover-title">Appearance</div>
          <div className="gf-list">
            {THEME_OPTIONS.map((opt) => (
              <button
                key={opt.mode}
                role="menuitemradio"
                aria-checked={theme === opt.mode}
                className={`gf-opt theme-opt ${theme === opt.mode ? 'on' : ''}`}
                onClick={() => {
                  setTheme(opt.mode)
                  setOpen(false)
                }}
              >
                <span className="theme-opt-text">
                  <span className="theme-opt-name">{opt.label}</span>
                  <span className="theme-opt-desc">{opt.desc}</span>
                </span>
                {theme === opt.mode && <Check size={13} className="theme-opt-check" />}
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  )
}

function Logo({ busy }: { busy: boolean }) {
  return (
    <svg width="22" height="22" viewBox="0 0 24 24" fill="none" className={busy ? 'logo-busy' : undefined}>
      <rect x="1" y="1" width="22" height="22" rx="6" fill="var(--logo-bg)" stroke="var(--logo-border)" strokeWidth="1" />
      <path d="M5 15h3V9h4v6h3V9h4" stroke="var(--logo-stroke)" strokeWidth="1.8" strokeLinejoin="round" strokeLinecap="round" />
    </svg>
  )
}
