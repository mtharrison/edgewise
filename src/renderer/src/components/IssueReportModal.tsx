import { useCallback, useEffect, useState } from 'react'
import { Bug, Check, Clipboard, Download, ExternalLink, RefreshCw, ShieldCheck, X } from 'lucide-react'
import { closeIssueReportModal, collectDiagnosticContext, toast } from '../actions'
import { bridge } from '../api'
import { buildGithubIssueBundle, type GithubIssueBundle } from '../diagnostics'
import { useStore } from '../store'

export interface IssueReportDialogProps {
  bundle: GithubIssueBundle | null
  traceCount: number
  loading: boolean
  copied: boolean
  saving: boolean
  opening: boolean
  onRefresh: () => void
  onCopyLog: () => void
  onSaveLog: () => void
  onCopyAndOpenGithub: () => void
  onClose: () => void
}

export function IssueReportDialog({
  bundle,
  traceCount,
  loading,
  copied,
  saving,
  opening,
  onRefresh,
  onCopyLog,
  onSaveLog,
  onCopyAndOpenGithub,
  onClose
}: IssueReportDialogProps) {
  const disabled = loading || !bundle

  return (
    <div
      className="palette-backdrop sim-picker-backdrop issue-report-backdrop"
      data-testid="issue-report-backdrop"
      onMouseDown={onClose}
    >
      <div
        className="issue-report-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="issue-report-title"
        data-testid="issue-report-modal"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="issue-report-head">
          <div className="issue-report-title-row">
            <Bug size={18} className="accent-icon" aria-hidden="true" />
            <div>
              <h2 id="issue-report-title" className="issue-report-title">
                Report Issue on GitHub
              </h2>
              <div className="issue-report-sub">
                Review the privacy-checked debug log below before sharing on GitHub.
              </div>
            </div>
          </div>
          <div className="issue-report-head-actions">
            <button
              type="button"
              className="icon-btn"
              title="Refresh debug log"
              aria-label="Refresh debug log"
              onClick={onRefresh}
              disabled={loading}
            >
              <RefreshCw size={13} className={loading ? 'spin' : undefined} />
            </button>
            <button
              type="button"
              className="icon-btn"
              title="Close (Esc)"
              aria-label="Close"
              onClick={onClose}
            >
              <X size={14} />
            </button>
          </div>
        </div>

        <div className="issue-privacy-banner" data-testid="issue-privacy-banner">
          <ShieldCheck size={16} className="issue-privacy-icon" aria-hidden="true" />
          <div className="issue-privacy-text">
            <div className="issue-privacy-line">
              <strong>Included:</strong> App &amp; OS version, redacted device/port metadata, capture settings &amp;
              triggers, live status, and bounded raw SUMP/serial debug trace.
            </div>
            <div className="issue-privacy-line">
              <strong>Excluded / redacted:</strong> Usernames, host home paths (<code>&lt;HOME&gt;</code>), hostnames,
              emails, full USB serial numbers, personal serial port names, and all captured waveform or decoded protocol
              payload data.
            </div>
          </div>
        </div>

        <div className="issue-preview-section">
          <div className="issue-preview-bar">
            <span className="issue-preview-label">Sanitized debug log preview</span>
            <span className="issue-preview-meta mono">
              {traceCount} trace {traceCount === 1 ? 'event' : 'events'}
              {bundle?.truncatedInUrl ? ' · full log copied on open' : ''}
            </span>
          </div>
          <pre
            className="issue-log-preview mono"
            data-testid="issue-log-preview"
            aria-label="Sanitized debug log preview"
            tabIndex={0}
          >
            {loading || !bundle ? 'Collecting sanitized diagnostic trace…' : bundle.logFileContent}
          </pre>
        </div>

        <div className="issue-report-foot">
          <span className="issue-report-hint">Review preview before posting publicly.</span>
          <div className="issue-report-actions">
            <button
              type="button"
              className="issue-btn"
              data-testid="issue-copy-log-btn"
              onClick={onCopyLog}
              disabled={disabled}
            >
              {copied ? <Check size={13} /> : <Clipboard size={13} />}
              <span>{copied ? 'Copied' : 'Copy Log'}</span>
            </button>
            <button
              type="button"
              className="issue-btn"
              data-testid="issue-save-log-btn"
              onClick={onSaveLog}
              disabled={disabled || saving}
            >
              <Download size={13} />
              <span>{saving ? 'Saving…' : 'Save Log (.txt)…'}</span>
            </button>
            <button
              type="button"
              className="issue-btn primary"
              data-testid="issue-open-github-btn"
              onClick={onCopyAndOpenGithub}
              disabled={disabled || opening}
            >
              <ExternalLink size={13} />
              <span>{opening ? 'Opening…' : 'Copy Log & Open GitHub Issue'}</span>
            </button>
          </div>
        </div>
      </div>
    </div>
  )
}

export function IssueReportModal() {
  const open = useStore((s) => s.issueReportOpen)
  const contextError = useStore((s) => s.issueReportContextError)
  const [bundle, setBundle] = useState<GithubIssueBundle | null>(null)
  const [traceCount, setTraceCount] = useState(0)
  const [loading, setLoading] = useState(false)
  const [copied, setCopied] = useState(false)
  const [saving, setSaving] = useState(false)
  const [opening, setOpening] = useState(false)

  const loadBundle = useCallback(async () => {
    setLoading(true)
    setCopied(false)
    try {
      const ctx = await collectDiagnosticContext({
        includeEngineReport: false,
        contextError
      })
      setTraceCount(ctx.hardwareTrace.length)
      setBundle(buildGithubIssueBundle(ctx))
    } catch (e) {
      toast(String((e as Error).message ?? e))
    } finally {
      setLoading(false)
    }
  }, [contextError])

  useEffect(() => {
    if (!open) {
      setBundle(null)
      setCopied(false)
      return
    }
    void loadBundle()
  }, [open, loadBundle])

  useEffect(() => {
    if (!open) return
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        closeIssueReportModal()
      }
    }
    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [open])

  if (!open) return null

  const handleCopyLog = async () => {
    if (!bundle) return
    try {
      await bridge.copyText(bundle.logFileContent)
      setCopied(true)
      toast('Copied sanitized debug log to clipboard')
      setTimeout(() => setCopied(false), 2000)
    } catch (e) {
      toast(String((e as Error).message ?? e))
    }
  }

  const handleSaveLog = async () => {
    if (!bundle || saving) return
    if (!bridge.saveDebugLog) {
      toast('Saving debug logs is unavailable in this environment')
      return
    }
    setSaving(true)
    try {
      const savedPath = await bridge.saveDebugLog(bundle.defaultFilename, bundle.logFileContent)
      if (savedPath) {
        const name = savedPath.split(/[\\/]/).pop() || bundle.defaultFilename
        toast(`Saved debug log to ${name}`)
      }
    } catch (e) {
      toast(String((e as Error).message ?? e))
    } finally {
      setSaving(false)
    }
  }

  const handleCopyAndOpenGithub = async () => {
    if (!bundle || opening) return
    setOpening(true)
    try {
      await bridge.copyText(bundle.logFileContent)
      setCopied(true)
      if (bridge.openExternalUrl) {
        await bridge.openExternalUrl(bundle.githubIssueUrl)
      }
      toast(
        bundle.truncatedInUrl
          ? 'Copied full debug log & opened GitHub issue — paste or attach the log'
          : 'Copied debug log & opened GitHub issue'
      )
    } catch (e) {
      toast(String((e as Error).message ?? e))
    } finally {
      setOpening(false)
    }
  }

  return (
    <IssueReportDialog
      bundle={bundle}
      traceCount={traceCount}
      loading={loading}
      copied={copied}
      saving={saving}
      opening={opening}
      onRefresh={() => void loadBundle()}
      onCopyLog={() => void handleCopyLog()}
      onSaveLog={() => void handleSaveLog()}
      onCopyAndOpenGithub={() => void handleCopyAndOpenGithub()}
      onClose={closeIssueReportModal}
    />
  )
}
