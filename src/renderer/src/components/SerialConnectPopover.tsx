import { useCallback, useEffect, useRef, useState } from 'react'
import { AlertTriangle, Check, Loader2, Plug, RefreshCw, Trash2, Unplug, X } from 'lucide-react'
import {
  connectSerialDevice,
  disconnectSerialDevice,
  forgetPairedSerialDevice,
  listSerialPorts,
  openIssueReportModal,
  selectDevice
} from '../actions'
import {
  DEFAULT_SERIAL_BAUD,
  loadSerialDefaults,
  pairedSerialKey,
  samePairedSerial,
  SERIAL_BAUD_RATES
} from '../settings'
import { set, useStore } from '../store'
import type { DeviceInfo, PairedSerialDevice, PairedSerialIssue, SerialPortEntry } from '../types'

const POLL_INTERVAL_MS = 1500

const BAUD_LABELS: Record<number, string> = {
  0: 'Auto (115200 → 921600)',
  57600: '57,600 baud',
  115200: '115,200 baud',
  230400: '230,400 baud',
  460800: '460,800 baud',
  921600: '921,600 baud',
  1000000: '1,000,000 baud'
}

const ISSUE_REASON_LABELS: Record<PairedSerialIssue['reason'], string> = {
  busy: 'Port busy',
  no_sump_response: 'Not in SUMP mode',
  open_failed: 'Cannot open'
}

/** Chooses the active serial port from a refreshed list: prefers brand-new arrivals, else current, else saved, else first. */
export function resolveSelectedSerialPort(
  ports: SerialPortEntry[],
  currentPort: string,
  savedPort?: string | null,
  justArrivedPort?: string | null
): string {
  if (justArrivedPort && ports.some((p) => p.portName === justArrivedPort)) return justArrivedPort
  if (currentPort && ports.some((p) => p.portName === currentPort)) return currentPort
  if (savedPort && ports.some((p) => p.portName === savedPort)) return savedPort
  return ports[0]?.portName ?? ''
}

/** Computes ports that appeared after the popover opened (`initialPorts`), preserving newly arrived ports at the top. */
export function sortAndTagSerialPorts(
  ports: SerialPortEntry[],
  initialPorts: ReadonlySet<string> | null
): Array<SerialPortEntry & { isNew: boolean }> {
  const tagged = ports.map((p) => ({
    ...p,
    isNew: initialPorts !== null && !initialPorts.has(p.portName)
  }))
  return tagged.sort((a, b) => {
    if (a.isNew !== b.isNew) return a.isNew ? -1 : 1
    if (a.isUsb !== b.isUsb) return a.isUsb ? -1 : 1
    return 0
  })
}

export function formatBaudOption(baud: number): string {
  return BAUD_LABELS[baud] ?? `${baud.toLocaleString('en-US')} baud`
}

export interface SerialConnectDialogProps {
  ports: Array<SerialPortEntry & { isNew?: boolean }>
  loadingPorts: boolean
  selectedPort: string
  baudRate: number
  connecting: boolean
  disconnectingId: string | null
  forgettingKey: string | null
  retryingKey: string | null
  error: string | null
  busy: boolean
  activeDeviceId: string | null
  connectedSerial: DeviceInfo[]
  pairedSerialDevices: PairedSerialDevice[]
  pairedSerialIssues: PairedSerialIssue[]
  onSelectPort: (portName: string) => void
  onSelectBaud: (baudRate: number) => void
  onRefreshPorts: () => void
  onConnect: () => void
  onDisconnect: (deviceId: string) => void
  onForget: (target: { vid: number; pid: number; serialNumber: string; deviceId?: string; name?: string }) => void
  onRetryPaired: (paired: PairedSerialDevice, issue: PairedSerialIssue) => void
  onSelectConnected: (deviceId: string) => void
  onReportIssue?: (contextError?: string | null) => void
  onClose: () => void
}

export function SerialConnectDialog({
  ports,
  loadingPorts,
  selectedPort,
  baudRate,
  connecting,
  disconnectingId,
  forgettingKey,
  retryingKey,
  error,
  busy,
  activeDeviceId,
  connectedSerial,
  pairedSerialDevices,
  pairedSerialIssues,
  onSelectPort,
  onSelectBaud,
  onRefreshPorts,
  onConnect,
  onDisconnect,
  onForget,
  onRetryPaired,
  onSelectConnected,
  onReportIssue,
  onClose
}: SerialConnectDialogProps) {
  const isBusyAction = connecting || retryingKey !== null

  const offlinePaired = pairedSerialDevices.filter(
    (p) =>
      !connectedSerial.some(
        (d) => d.vid != null && d.pid != null && d.serialNumber != null && samePairedSerial(p, {
          vid: d.vid,
          pid: d.pid,
          serialNumber: d.serialNumber
        })
      )
  )

  return (
    <div
      className="popover serial-popover"
      role="dialog"
      aria-label="Connect Serial Device"
      data-testid="serial-connect-popover"
    >
      <div className="serial-popover-head">
        <div className="popover-title">Connect Serial Device</div>
        <button
          type="button"
          className="icon-btn serial-close-btn"
          aria-label="Close"
          title="Close"
          onClick={onClose}
          disabled={isBusyAction}
        >
          <X size={13} />
        </button>
      </div>

      <div className="serial-form">
        <div className="serial-field">
          <span className="serial-field-label">Protocol</span>
          <div className="serial-protocol-box" data-testid="serial-protocol-label">
            OLS / SUMP (JTAGulator, OpenBench Logic Sniffer, clones)
          </div>
        </div>

        <div className="serial-field">
          <div className="serial-field-head">
            <span className="serial-field-label">Serial port</span>
            <button
              type="button"
              className="icon-btn serial-refresh-btn"
              data-testid="serial-refresh-ports-btn"
              aria-label="Refresh serial ports"
              title="Refresh serial ports"
              onClick={onRefreshPorts}
              disabled={isBusyAction || loadingPorts}
            >
              <RefreshCw size={12} className={loadingPorts ? 'spin' : undefined} />
            </button>
          </div>
          {loadingPorts && ports.length === 0 ? (
            <div className="serial-empty" data-testid="serial-loading-ports">
              <Loader2 size={12} className="spin" />
              <span>Scanning serial ports…</span>
            </div>
          ) : ports.length === 0 ? (
            <div className="serial-empty" data-testid="serial-empty-state">
              No serial ports detected. Plug in your device — new ports appear automatically, or click refresh.
            </div>
          ) : (
            <div
              className="serial-port-list"
              role="listbox"
              aria-label="Serial port"
              data-testid="serial-port-list"
            >
              {ports.map((p) => {
                const selected = p.portName === selectedPort
                const displayName =
                  p.label && p.label !== p.portName ? p.label.replace(`${p.portName} — `, '').replace(` (${p.portName})`, '') : p.portName
                const showSecondaryPath = displayName !== p.portName
                return (
                  <button
                    key={p.portName}
                    type="button"
                    role="option"
                    aria-selected={selected}
                    className={`serial-port-opt ${selected ? 'selected' : ''} ${p.isNew ? 'is-new' : ''}`}
                    data-testid={`serial-port-opt-${p.portName}`}
                    onClick={() => onSelectPort(p.portName)}
                    disabled={isBusyAction}
                  >
                    <span className="serial-port-opt-main">
                      <span className="serial-port-opt-top">
                        <span className="serial-port-opt-title">{displayName}</span>
                        {p.isNew && (
                          <span className="serial-new-badge" data-testid="serial-port-new-badge">
                            New
                          </span>
                        )}
                        {p.isUsb && !p.isNew && <span className="serial-usb-badge">USB</span>}
                      </span>
                      {showSecondaryPath && <span className="serial-port-opt-path mono">{p.portName}</span>}
                    </span>
                    {selected && <Check size={13} className="serial-port-check" />}
                  </button>
                )
              })}
            </div>
          )}
        </div>

        <div className="serial-field">
          <label className="serial-field-label" htmlFor="serial-baud-select">
            Baud rate
          </label>
          <select
            id="serial-baud-select"
            aria-label="Baud rate"
            data-testid="serial-baud-select"
            value={baudRate}
            onChange={(e) => onSelectBaud(Number(e.target.value))}
            disabled={isBusyAction}
          >
            <option value={0}>{formatBaudOption(0)}</option>
            <optgroup label="Manual override">
              {SERIAL_BAUD_RATES.map((rate) => (
                <option key={rate} value={rate}>
                  {formatBaudOption(rate)}
                </option>
              ))}
            </optgroup>
          </select>
        </div>

        {error && (
          <div className="serial-error" role="alert" data-testid="serial-connect-error">
            <AlertTriangle size={14} className="serial-error-icon" />
            <div className="serial-error-body">
              <span>{error}</span>
              <button
                type="button"
                className="serial-report-link"
                data-testid="serial-error-report-issue-btn"
                onClick={() => (onReportIssue ? onReportIssue(error) : openIssueReportModal(error))}
              >
                Report issue…
              </button>
            </div>
          </div>
        )}

        <div className="serial-actions">
          <span className="serial-hint">Probes only the selected port. USB boards remember pairing.</span>
          <button
            type="button"
            className="serial-connect-cta"
            data-testid="serial-connect-submit"
            onClick={onConnect}
            disabled={isBusyAction || loadingPorts || !selectedPort || busy}
          >
            {connecting ? (
              <>
                <Loader2 size={13} className="spin" />
                <span>Probing…</span>
              </>
            ) : (
              <>
                <Plug size={13} />
                <span>Connect</span>
              </>
            )}
          </button>
        </div>
      </div>

      {connectedSerial.length > 0 && (
        <div className="popover-sub serial-connected-section">
          <div className="serial-field-label">Connected serial devices</div>
          <div className="serial-connected-list" data-testid="serial-connected-list">
            {connectedSerial.map((d) => {
              const active = d.id === activeDeviceId
              const portLabel = d.portName ?? d.id.replace(/^sump:/, '')
              const portMeta = [
                portLabel,
                d.baudRate ? `${d.baudRate.toLocaleString('en-US')} baud` : null,
                `${d.channels} ch`,
                d.maxSamples ? `${d.maxSamples.toLocaleString('en-US')} samples` : null
              ]
                .filter(Boolean)
                .join(' · ')
              const hasSerialIdentity = d.vid != null && d.pid != null && Boolean(d.serialNumber)
              const matchedPaired = hasSerialIdentity
                ? pairedSerialDevices.find((p) =>
                    samePairedSerial(p, { vid: d.vid!, pid: d.pid!, serialNumber: d.serialNumber! })
                  )
                : undefined
              const isPaired = Boolean(d.paired || matchedPaired)
              const forgetKey = hasSerialIdentity
                ? pairedSerialKey({ vid: d.vid!, pid: d.pid!, serialNumber: d.serialNumber! })
                : null

              return (
                <div
                  key={d.id}
                  className={`serial-connected-item ${active ? 'active' : ''}`}
                  data-testid={`serial-connected-item-${d.id}`}
                >
                  <div className="serial-connected-head">
                    <button
                      type="button"
                      className="serial-connected-info"
                      title={`Select ${d.name} (${portMeta})`}
                      onClick={() => onSelectConnected(d.id)}
                      disabled={busy}
                    >
                      <span className="serial-connected-name">{d.name}</span>
                      {isPaired && <span className="serial-paired-badge">Paired</span>}
                    </button>
                    <div className="serial-item-actions">
                      <button
                        type="button"
                        className="pill serial-disconnect-btn"
                        data-testid={`serial-disconnect-${d.id}`}
                        onClick={() => onDisconnect(d.id)}
                        disabled={busy || disconnectingId === d.id || (forgetKey !== null && forgettingKey === forgetKey)}
                        title={`Disconnect ${d.name} and release ${portLabel}`}
                      >
                        <Unplug size={11} />
                        <span>{disconnectingId === d.id ? 'Disconnecting…' : 'Disconnect'}</span>
                      </button>
                      {isPaired && forgetKey && (
                        <button
                          type="button"
                          className="pill serial-forget-btn"
                          data-testid={`serial-forget-${forgetKey}`}
                          onClick={() =>
                            onForget({
                              vid: d.vid!,
                              pid: d.pid!,
                              serialNumber: d.serialNumber!,
                              deviceId: d.id,
                              name: d.name
                            })
                          }
                          disabled={busy || forgettingKey === forgetKey || disconnectingId === d.id}
                          title={`Forget ${d.name} (stops auto-reconnect)`}
                        >
                          <Trash2 size={11} />
                          <span>{forgettingKey === forgetKey ? 'Forgetting…' : 'Forget'}</span>
                        </button>
                      )}
                    </div>
                  </div>
                  <div className="serial-connected-meta mono" title={portMeta}>
                    {portMeta}
                  </div>
                </div>
              )
            })}
          </div>
        </div>
      )}

      {offlinePaired.length > 0 && (
        <div className="popover-sub serial-connected-section">
          <div className="serial-field-label">Remembered serial devices</div>
          <div className="serial-connected-list" data-testid="serial-remembered-list">
            {offlinePaired.map((p) => {
              const key = pairedSerialKey(p)
              const issue = pairedSerialIssues.find((i) => samePairedSerial(i, p))
              const displayName = issue?.name || p.name || 'Paired SUMP device'
              const baudLabel = p.baudRate === 0 ? 'Auto baud' : `${p.baudRate.toLocaleString('en-US')} baud`
              const meta = issue ? `${issue.portName} · ${baudLabel}` : `SN ${p.serialNumber} · ${baudLabel}`

              return (
                <div
                  key={key}
                  className={`serial-connected-item ${issue ? 'has-issue' : ''}`}
                  data-testid={`serial-remembered-item-${key}`}
                >
                  <div className="serial-connected-head">
                    <div className="serial-connected-info">
                      <span className="serial-connected-name">{displayName}</span>
                      {issue ? (
                        <span className="serial-issue-badge" data-testid={`serial-issue-badge-${key}`}>
                          {ISSUE_REASON_LABELS[issue.reason]}
                        </span>
                      ) : (
                        <span className="serial-offline-badge">Offline</span>
                      )}
                    </div>
                    <div className="serial-item-actions">
                      {issue && (
                        <button
                          type="button"
                          className="pill accent serial-retry-btn"
                          data-testid={`serial-retry-${key}`}
                          onClick={() => onRetryPaired(p, issue)}
                          disabled={busy || isBusyAction || forgettingKey === key}
                          title={`Retry probing ${displayName} on ${issue.portName}`}
                        >
                          {retryingKey === key ? (
                            <Loader2 size={11} className="spin" />
                          ) : (
                            <RefreshCw size={11} />
                          )}
                          <span>{retryingKey === key ? 'Probing…' : 'Retry'}</span>
                        </button>
                      )}
                      <button
                        type="button"
                        className="pill serial-forget-btn"
                        data-testid={`serial-forget-${key}`}
                        onClick={() =>
                          onForget({
                            vid: p.vid,
                            pid: p.pid,
                            serialNumber: p.serialNumber,
                            name: displayName
                          })
                        }
                        disabled={busy || isBusyAction || forgettingKey === key}
                        title={`Forget ${displayName} (stops auto-reconnect)`}
                      >
                        <Trash2 size={11} />
                        <span>{forgettingKey === key ? 'Forgetting…' : 'Forget'}</span>
                      </button>
                    </div>
                  </div>
                  <div className="serial-connected-meta mono" title={meta}>
                    {meta}
                  </div>
                  {issue && (
                    <div className="serial-remembered-issue">
                      <span>{issue.message}</span>
                      <button
                        type="button"
                        className="serial-report-link"
                        data-testid={`serial-issue-report-${key}`}
                        onClick={() => (onReportIssue ? onReportIssue(issue.message) : openIssueReportModal(issue.message))}
                      >
                        Report issue…
                      </button>
                    </div>
                  )}
                </div>
              )
            })}
          </div>
        </div>
      )}
    </div>
  )
}

export function SerialConnectPopover({ busy }: { busy: boolean }) {
  const open = useStore((s) => s.serialConnectOpen)
  const devices = useStore((s) => s.devices)
  const deviceId = useStore((s) => s.deviceId)
  const pairedSerialDevices = useStore((s) => s.pairedSerialDevices)
  const pairedSerialIssues = useStore((s) => s.pairedSerialIssues)
  const connectedSerial = devices.filter((d) => d.driver === 'sump')

  const [ports, setPorts] = useState<Array<SerialPortEntry & { isNew: boolean }>>([])
  const [loadingPorts, setLoadingPorts] = useState(false)
  const [selectedPort, setSelectedPort] = useState('')
  const [baudRate, setBaudRate] = useState<number>(() => {
    const saved = loadSerialDefaults()
    if (!saved) return DEFAULT_SERIAL_BAUD
    if (saved.baudRate === 0 || (SERIAL_BAUD_RATES as readonly number[]).includes(saved.baudRate)) {
      return saved.baudRate
    }
    return DEFAULT_SERIAL_BAUD
  })
  const [connecting, setConnecting] = useState(false)
  const [disconnectingId, setDisconnectingId] = useState<string | null>(null)
  const [forgettingKey, setForgettingKey] = useState<string | null>(null)
  const [retryingKey, setRetryingKey] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)

  const popoverRef = useRef<HTMLDivElement>(null)
  const reqIdRef = useRef(0)
  const selectedPortRef = useRef(selectedPort)
  selectedPortRef.current = selectedPort
  const initialPortsRef = useRef<Set<string> | null>(null)
  const prevPortsRef = useRef<Set<string>>(new Set())

  const fetchPorts = useCallback(async ({ silent = false } = {}) => {
    const reqId = ++reqIdRef.current
    if (!silent) {
      setLoadingPorts(true)
      setError(null)
    }
    try {
      const list = await listSerialPorts()
      if (reqId !== reqIdRef.current) return

      const isInitial = initialPortsRef.current === null
      if (isInitial) {
        initialPortsRef.current = new Set(list.map((p) => p.portName))
      }
      const justArrived = !isInitial
        ? list.find((p) => !initialPortsRef.current!.has(p.portName) && !prevPortsRef.current.has(p.portName))?.portName ?? null
        : null
      prevPortsRef.current = new Set(list.map((p) => p.portName))

      const sorted = sortAndTagSerialPorts(list, initialPortsRef.current)
      setPorts(sorted)
      const saved = loadSerialDefaults()
      setSelectedPort(resolveSelectedSerialPort(sorted, selectedPortRef.current, saved?.portName, justArrived))
    } catch (e) {
      if (reqId !== reqIdRef.current) return
      if (!silent) {
        setPorts([])
        setSelectedPort('')
        setError(e instanceof Error ? e.message : String(e))
      }
    } finally {
      if (reqId === reqIdRef.current) setLoadingPorts(false)
    }
  }, [])

  useEffect(() => {
    if (!open) {
      initialPortsRef.current = null
      prevPortsRef.current = new Set()
      return
    }
    initialPortsRef.current = null
    prevPortsRef.current = new Set()
    const saved = loadSerialDefaults()
    if (saved && (saved.baudRate === 0 || (SERIAL_BAUD_RATES as readonly number[]).includes(saved.baudRate))) {
      setBaudRate(saved.baudRate)
    } else {
      setBaudRate(DEFAULT_SERIAL_BAUD)
    }
    void fetchPorts()
  }, [open, fetchPorts])

  useEffect(() => {
    if (!open || connecting || retryingKey !== null) return
    const timer = window.setInterval(() => {
      void fetchPorts({ silent: true })
    }, POLL_INTERVAL_MS)
    return () => window.clearInterval(timer)
  }, [open, connecting, retryingKey, fetchPorts])

  useEffect(() => {
    if (!open) return
    const isLocked = connecting || retryingKey !== null
    const onMouseDown = (e: MouseEvent) => {
      if (isLocked) return
      if (!popoverRef.current?.contains(e.target as Node)) {
        set({ serialConnectOpen: false })
      }
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        if (!isLocked) set({ serialConnectOpen: false })
      }
    }
    window.addEventListener('mousedown', onMouseDown)
    window.addEventListener('keydown', onKeyDown, true)
    return () => {
      window.removeEventListener('mousedown', onMouseDown)
      window.removeEventListener('keydown', onKeyDown, true)
    }
  }, [open, connecting, retryingKey])

  if (!open) return null

  const handleConnect = async () => {
    if (!selectedPort || connecting || retryingKey || busy) return
    setError(null)
    setConnecting(true)
    try {
      await connectSerialDevice(selectedPort, baudRate)
      set({ serialConnectOpen: false })
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setConnecting(false)
    }
  }

  const handleDisconnect = async (id: string) => {
    if (busy || disconnectingId) return
    setError(null)
    setDisconnectingId(id)
    try {
      await disconnectSerialDevice(id)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setDisconnectingId(null)
    }
  }

  const handleForget = async (target: {
    vid: number
    pid: number
    serialNumber: string
    deviceId?: string
    name?: string
  }) => {
    if (busy || forgettingKey) return
    const key = pairedSerialKey(target)
    setError(null)
    setForgettingKey(key)
    try {
      await forgetPairedSerialDevice(target)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setForgettingKey(null)
    }
  }

  const handleRetryPaired = async (paired: PairedSerialDevice, issue: PairedSerialIssue) => {
    if (busy || connecting || retryingKey) return
    const key = pairedSerialKey(paired)
    setError(null)
    setRetryingKey(key)
    try {
      await connectSerialDevice(issue.portName, paired.baudRate)
      set({ serialConnectOpen: false })
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setRetryingKey(null)
    }
  }

  return (
    <div className="serial-popover-anchor" ref={popoverRef}>
      <SerialConnectDialog
        ports={ports}
        loadingPorts={loadingPorts}
        selectedPort={selectedPort}
        baudRate={baudRate}
        connecting={connecting}
        disconnectingId={disconnectingId}
        forgettingKey={forgettingKey}
        retryingKey={retryingKey}
        error={error}
        busy={busy}
        activeDeviceId={deviceId}
        connectedSerial={connectedSerial}
        pairedSerialDevices={pairedSerialDevices}
        pairedSerialIssues={pairedSerialIssues}
        onSelectPort={(port) => {
          setSelectedPort(port)
          setError(null)
        }}
        onSelectBaud={(baud) => {
          setBaudRate(baud)
          setError(null)
        }}
        onRefreshPorts={() => void fetchPorts()}
        onConnect={() => void handleConnect()}
        onDisconnect={(id) => void handleDisconnect(id)}
        onForget={(target) => void handleForget(target)}
        onRetryPaired={(p, issue) => void handleRetryPaired(p, issue)}
        onSelectConnected={(id) => {
          if (!busy) selectDevice(id)
        }}
        onReportIssue={(ctxErr) => openIssueReportModal(ctxErr)}
        onClose={() => set({ serialConnectOpen: false })}
      />
    </div>
  )
}
