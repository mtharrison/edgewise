import { useCallback, useEffect, useRef, useState } from 'react'
import { AlertTriangle, Loader2, Plug, RefreshCw, Unplug, X } from 'lucide-react'
import { connectSerialDevice, disconnectSerialDevice, listSerialPorts, selectDevice } from '../actions'
import { DEFAULT_SERIAL_BAUD, loadSerialDefaults, SERIAL_BAUD_RATES } from '../settings'
import { set, useStore } from '../store'
import type { DeviceInfo, SerialPortEntry } from '../types'

const BAUD_LABELS: Record<number, string> = {
  57600: '57,600 baud',
  115200: '115,200 baud (default)',
  230400: '230,400 baud',
  460800: '460,800 baud',
  921600: '921,600 baud',
  1000000: '1,000,000 baud'
}

/** Chooses the active serial port from a refreshed list: keeps current selection, else saved default, else first port. */
export function resolveSelectedSerialPort(
  ports: SerialPortEntry[],
  currentPort: string,
  savedPort?: string | null
): string {
  if (currentPort && ports.some((p) => p.portName === currentPort)) return currentPort
  if (savedPort && ports.some((p) => p.portName === savedPort)) return savedPort
  return ports[0]?.portName ?? ''
}

export interface SerialConnectDialogProps {
  ports: SerialPortEntry[]
  loadingPorts: boolean
  selectedPort: string
  baudRate: number
  connecting: boolean
  disconnectingId: string | null
  error: string | null
  busy: boolean
  activeDeviceId: string | null
  connectedSerial: DeviceInfo[]
  onSelectPort: (portName: string) => void
  onSelectBaud: (baudRate: number) => void
  onRefreshPorts: () => void
  onConnect: () => void
  onDisconnect: (deviceId: string) => void
  onSelectConnected: (deviceId: string) => void
  onClose: () => void
}

export function SerialConnectDialog({
  ports,
  loadingPorts,
  selectedPort,
  baudRate,
  connecting,
  disconnectingId,
  error,
  busy,
  activeDeviceId,
  connectedSerial,
  onSelectPort,
  onSelectBaud,
  onRefreshPorts,
  onConnect,
  onDisconnect,
  onSelectConnected,
  onClose
}: SerialConnectDialogProps) {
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
          disabled={connecting}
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
          <span className="serial-field-label">Serial port</span>
          <div className="serial-port-row">
            {loadingPorts && ports.length === 0 ? (
              <div className="serial-empty" data-testid="serial-loading-ports">
                <Loader2 size={12} className="spin" />
                <span>Scanning serial ports…</span>
              </div>
            ) : ports.length === 0 ? (
              <div className="serial-empty" data-testid="serial-empty-state">
                No serial ports detected. Plug in your device and refresh.
              </div>
            ) : (
              <select
                aria-label="Serial port"
                data-testid="serial-port-select"
                value={selectedPort}
                onChange={(e) => onSelectPort(e.target.value)}
                disabled={connecting || loadingPorts}
              >
                {ports.map((p) => (
                  <option key={p.portName} value={p.portName}>
                    {p.label || p.portName}
                  </option>
                ))}
              </select>
            )}
            <button
              type="button"
              className="icon-btn serial-refresh-btn"
              data-testid="serial-refresh-ports-btn"
              aria-label="Refresh serial ports"
              title="Refresh serial ports"
              onClick={onRefreshPorts}
              disabled={connecting || loadingPorts}
            >
              <RefreshCw size={13} className={loadingPorts ? 'spin' : undefined} />
            </button>
          </div>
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
            disabled={connecting}
          >
            {SERIAL_BAUD_RATES.map((rate) => (
              <option key={rate} value={rate}>
                {BAUD_LABELS[rate] ?? `${rate.toLocaleString('en-US')} baud`}
              </option>
            ))}
          </select>
        </div>

        {error && (
          <div className="serial-error" role="alert" data-testid="serial-connect-error">
            <AlertTriangle size={14} className="serial-error-icon" />
            <span>{error}</span>
          </div>
        )}

        <div className="serial-actions">
          <span className="serial-hint">Probes only the selected port.</span>
          <button
            type="button"
            className="serial-connect-cta"
            data-testid="serial-connect-submit"
            onClick={onConnect}
            disabled={connecting || loadingPorts || !selectedPort || busy}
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
              const capParts = [
                `${d.channels} ch`,
                d.maxSamples ? `${d.maxSamples.toLocaleString('en-US')} samples` : null
              ].filter(Boolean)
              const portMeta = [
                portLabel,
                d.baudRate ? `${d.baudRate.toLocaleString('en-US')} baud` : null
              ]
                .filter(Boolean)
                .join(' · ')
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
                      <span className="serial-connected-caps">{capParts.join(' · ')}</span>
                    </button>
                    <button
                      type="button"
                      className="pill serial-disconnect-btn"
                      data-testid={`serial-disconnect-${d.id}`}
                      onClick={() => onDisconnect(d.id)}
                      disabled={busy || disconnectingId === d.id}
                      title={`Disconnect ${d.name} and release ${portLabel}`}
                    >
                      <Unplug size={11} />
                      <span>{disconnectingId === d.id ? 'Disconnecting…' : 'Disconnect'}</span>
                    </button>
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
    </div>
  )
}

export function SerialConnectPopover({ busy }: { busy: boolean }) {
  const open = useStore((s) => s.serialConnectOpen)
  const devices = useStore((s) => s.devices)
  const deviceId = useStore((s) => s.deviceId)
  const connectedSerial = devices.filter((d) => d.driver === 'sump')

  const [ports, setPorts] = useState<SerialPortEntry[]>([])
  const [loadingPorts, setLoadingPorts] = useState(false)
  const [selectedPort, setSelectedPort] = useState('')
  const [baudRate, setBaudRate] = useState<number>(() => {
    const saved = loadSerialDefaults()
    return saved && (SERIAL_BAUD_RATES as readonly number[]).includes(saved.baudRate)
      ? saved.baudRate
      : DEFAULT_SERIAL_BAUD
  })
  const [connecting, setConnecting] = useState(false)
  const [disconnectingId, setDisconnectingId] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)

  const wrapRef = useRef<HTMLDivElement>(null)
  const reqIdRef = useRef(0)
  const selectedPortRef = useRef(selectedPort)
  selectedPortRef.current = selectedPort

  const fetchPorts = useCallback(async () => {
    const reqId = ++reqIdRef.current
    setLoadingPorts(true)
    setError(null)
    try {
      const list = await listSerialPorts()
      if (reqId !== reqIdRef.current) return
      setPorts(list)
      const saved = loadSerialDefaults()
      setSelectedPort(resolveSelectedSerialPort(list, selectedPortRef.current, saved?.portName))
    } catch (e) {
      if (reqId !== reqIdRef.current) return
      setPorts([])
      setSelectedPort('')
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      if (reqId === reqIdRef.current) setLoadingPorts(false)
    }
  }, [])

  useEffect(() => {
    if (!open) return
    const saved = loadSerialDefaults()
    if (saved && (SERIAL_BAUD_RATES as readonly number[]).includes(saved.baudRate)) {
      setBaudRate(saved.baudRate)
    }
    void fetchPorts()
  }, [open, fetchPorts])

  useEffect(() => {
    if (!open) return
    const onMouseDown = (e: MouseEvent) => {
      if (connecting) return
      if (!wrapRef.current?.contains(e.target as Node)) {
        set({ serialConnectOpen: false })
      }
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        if (!connecting) set({ serialConnectOpen: false })
      }
    }
    window.addEventListener('mousedown', onMouseDown)
    window.addEventListener('keydown', onKeyDown, true)
    return () => {
      window.removeEventListener('mousedown', onMouseDown)
      window.removeEventListener('keydown', onKeyDown, true)
    }
  }, [open, connecting])

  const handleConnect = async () => {
    if (!selectedPort || connecting || busy) return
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

  return (
    <div className="serial-connect-wrap" ref={wrapRef}>
      <button
        type="button"
        className={`icon-btn serial-connect-btn ${open ? 'active' : ''} ${connectedSerial.length > 0 ? 'on-accent' : ''}`}
        data-testid="serial-connect-btn"
        aria-label="Connect serial device (OLS / SUMP)"
        aria-expanded={open}
        aria-haspopup="dialog"
        title="Connect serial device (OLS / SUMP)…"
        onClick={() => set({ serialConnectOpen: !open })}
        disabled={busy}
      >
        <Plug size={14} />
      </button>

      {open && (
        <SerialConnectDialog
          ports={ports}
          loadingPorts={loadingPorts}
          selectedPort={selectedPort}
          baudRate={baudRate}
          connecting={connecting}
          disconnectingId={disconnectingId}
          error={error}
          busy={busy}
          activeDeviceId={deviceId}
          connectedSerial={connectedSerial}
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
          onSelectConnected={(id) => {
            if (!busy) selectDevice(id)
          }}
          onClose={() => set({ serialConnectOpen: false })}
        />
      )}
    </div>
  )
}
