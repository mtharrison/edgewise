import { Bug, Check } from 'lucide-react'
import { openIssueReportModal } from '../actions'
import { bridge } from '../api'
import { fmtCount, fmtTime } from '../format'
import { useStore, type View } from '../store'
import type { Status } from '../types'

const MOD = bridge.platform === 'darwin' ? '⌘' : 'Ctrl'

const STATE_LABEL = {
  idle: 'Ready',
  starting: 'Starting',
  waiting: 'Waiting for trigger',
  running: 'Capturing',
  done: 'Done',
  error: 'Error'
}

export interface StatusBarViewProps {
  status: Status
  view: View
  toast: string | null
  modKey?: string
  onReportIssue: () => void
}

export function StatusBarView({ status: s, view, toast, modKey = MOD, onReportIssue }: StatusBarViewProps) {
  const perDiv = (view.spp * 120) / Math.max(s.samplerate, 1)
  const trimmedMsg = s.message.trim()
  const showErrorMsg = s.state === 'error' && trimmedMsg.length > 0
  const showDoneNotice = s.state === 'done' && trimmedMsg.length > 0
  const showStatusMsg = showErrorMsg || showDoneNotice
  const showReportBtn = s.state === 'error' || showDoneNotice
  const showToast = Boolean(toast) && !(showStatusMsg && toast === s.message)

  return (
    <footer className="statusbar">
      {s.state === 'done' ? (
        <Check size={12} className="state-done-icon" aria-hidden="true" />
      ) : (
        <span className={`state-dot ${s.state}`} />
      )}
      <span className={`state-label ${s.state}`}>{STATE_LABEL[s.state]}</span>
      {s.samples > 0 && (
        <>
          <span className="sep" />
          <span className="mono">{fmtCount(s.samples)} samples</span>
          <span className="sep" />
          <span className="mono">{fmtTime(perDiv)} / div</span>
        </>
      )}
      {s.glitchFilter > 0 && (
        <>
          <span className="sep" />
          <span className="gf-badge mono">GF &lt;{s.glitchFilter}s</span>
        </>
      )}
      {s.decoding && (
        <>
          <span className="sep" />
          <span className="spinner" /> Decoding
        </>
      )}
      {showStatusMsg && (
        <>
          <span className="sep" />
          <span
            className={`status-msg ${showErrorMsg ? 'error' : 'info'}`}
            title={trimmedMsg}
            data-testid="statusbar-message"
          >
            {trimmedMsg}
          </span>
        </>
      )}
      {showReportBtn && (
        <button
          type="button"
          className={`status-report-btn ${s.state === 'error' ? 'error' : 'info'}`}
          data-testid="statusbar-report-issue-btn"
          title="Prepare a PII-sanitized debug log and open a GitHub issue"
          onClick={onReportIssue}
        >
          <Bug size={11} aria-hidden="true" />
          <span>Report issue…</span>
        </button>
      )}
      <span className="spacer" />
      {showToast && <span className="toast">{toast}</span>}
      <span className="muted keys">
        <kbd>Space</kbd> capture · <kbd>F</kbd> fit · <kbd>{modKey}</kbd> click zoom · <kbd>A</kbd>/<kbd>B</kbd> markers ·{' '}
        <kbd>M</kbd> mark · <kbd>{modKey}K</kbd> commands
      </span>
    </footer>
  )
}

export function StatusBar() {
  const status = useStore((st) => st.status)
  const view = useStore((st) => st.view)
  const toast = useStore((st) => st.toast)
  return <StatusBarView status={status} view={view} toast={toast} onReportIssue={() => openIssueReportModal()} />
}
