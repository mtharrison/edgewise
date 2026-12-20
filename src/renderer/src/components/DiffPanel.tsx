import { useEffect, useMemo, useState } from 'react'
import { AlertCircle, ChevronDown, ChevronRight, Eye, FolderOpen, Pin, Trash2 } from 'lucide-react'
import { clearReference, diffInputKey, glideToDiffTime, isBusy, loadReferenceFile, pinReference } from '../actions'
import { fmtRate, fmtTime } from '../format'
import { get, set, useStore } from '../store'
import type { DiffAnchor, DivergenceKind, ProtocolDiffHunk } from '../types'

const KIND_LABEL: Record<DivergenceKind, string> = {
  skew: 'Skew',
  missingEdge: 'Missing',
  extraEdge: 'Extra',
  levelMismatch: 'Level'
}

type HunkEntry =
  | { kind: 'single'; key: string; hunk: ProtocolDiffHunk }
  | { kind: 'unchangedRun'; key: string; totalCount: number; items: ProtocolDiffHunk[] }

function groupHunks(hunks: ProtocolDiffHunk[], prefix: string): HunkEntry[] {
  const out: HunkEntry[] = []
  let run: ProtocolDiffHunk[] = []
  let runStart = 0

  const flushRun = () => {
    if (run.length === 0) return
    const totalCount = run.reduce((acc, h) => acc + Math.max(h.count, 1), 0)
    out.push({
      kind: 'unchangedRun',
      key: `${prefix}-run-${runStart}`,
      totalCount,
      items: run
    })
    run = []
  }

  for (let i = 0; i < hunks.length; i++) {
    const h = hunks[i]
    if (h.kind === 'unchanged') {
      if (run.length === 0) runStart = i
      run.push(h)
    } else {
      flushRun()
      out.push({ kind: 'single', key: `${prefix}-h-${i}`, hunk: h })
    }
  }
  flushRun()
  return out
}

export function DiffPanel() {
  const diff = useStore((s) => s.diff)
  const status = useStore((s) => s.status)
  const channels = useStore((s) => s.channels)
  const markers = useStore((s) => s.markers)
  const markerRange = useStore((s) => s.markerRange)

  const [tolUnit, setTolUnit] = useState<'ns' | 'us'>(diff.tolNs >= 1000 && diff.tolNs % 1000 === 0 ? 'us' : 'ns')
  const [tolDraft, setTolDraft] = useState<string>(() =>
    tolUnit === 'us' ? String(diff.tolNs / 1000) : String(diff.tolNs)
  )
  const [expandedRuns, setExpandedRuns] = useState<Set<string>>(() => new Set())

  useEffect(() => {
    setTolDraft(tolUnit === 'us' ? String(diff.tolNs / 1000) : String(diff.tolNs))
  }, [diff.tolNs, tolUnit])

  const commitTol = () => {
    const parsed = Number(tolDraft)
    if (!Number.isFinite(parsed) || parsed < 0) {
      setTolDraft(tolUnit === 'us' ? String(diff.tolNs / 1000) : String(diff.tolNs))
      return
    }
    const nextNs = tolUnit === 'us' ? parsed * 1000 : parsed
    if (nextNs !== diff.tolNs) {
      set({ diff: { ...get().diff, tolNs: nextNs } })
    }
  }

  const currentKey = useMemo(
    () => diffInputKey(),
    [diff.reference, diff.anchor, diff.tolNs, diff.perBurstResync, status.captureId, status.samples, status.decodeGen, markers, markerRange, channels]
  )
  const isStale = Boolean(diff.reference && diff.reportKey && diff.reportKey !== currentKey && !diff.computing)

  const chColor = (idx: number) => channels.find((c) => c.index === idx)?.color ?? 'var(--accent)'

  const toggleRun = (key: string) => {
    setExpandedRuns((prev) => {
      const next = new Set(prev)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  }

  const report = diff.report
  const busy = isBusy(status)

  return (
    <div className="diff-panel" data-testid="diff-panel">
      <div className="diff-actions">
        <button
          type="button"
          className="pill accent"
          data-testid="diff-pin-btn"
          disabled={status.samples === 0 || busy || status.decoding}
          onClick={() => void pinReference()}
          title="Freeze current capture and decoders as Golden Reference"
        >
          <Pin size={11} />
          Pin Current as Golden
        </button>
        <button
          type="button"
          className="pill"
          data-testid="diff-load-btn"
          onClick={() => void loadReferenceFile()}
          title="Load a .sr, .fst, .vcd, or .ghw file as Golden Reference without replacing active capture"
        >
          <FolderOpen size={11} />
          Load .sr / .fst / .vcd…
        </button>
        {diff.reference && (
          <button
            type="button"
            className="icon-btn danger"
            data-testid="diff-clear-btn"
            title="Clear Golden Reference"
            onClick={() => void clearReference()}
          >
            <Trash2 size={12} />
          </button>
        )}
      </div>

      {diff.reference && (
        <div className="diff-ref-bar" data-testid="diff-ref-summary">
          <span className="diff-ref-name" title={diff.reference.sourceLabel}>
            Golden: <b>{diff.reference.sourceLabel}</b>
          </span>
          <span className="mono muted">
            {fmtRate(diff.reference.samplerate)} · {fmtTime(diff.reference.durationS)} · {diff.reference.channels.length}ch
          </span>
        </div>
      )}

      <div className="diff-controls">
        <label className="diff-ctrl">
          <span>Anchor</span>
          <select
            data-testid="diff-anchor-select"
            value={diff.anchor}
            onChange={(e) => set({ diff: { ...get().diff, anchor: e.target.value as DiffAnchor } })}
          >
            <option value="trigger">Trigger</option>
            <option value="firstEdge">First Edge</option>
            <option value="markerA">Marker A</option>
          </select>
        </label>

        <label className="diff-ctrl diff-tol">
          <span>Tol</span>
          <div className="diff-tol-wrap">
            <input
              data-testid="diff-tol-input"
              className="mono"
              value={tolDraft}
              onChange={(e) => setTolDraft(e.target.value)}
              onBlur={commitTol}
              onKeyDown={(e) => e.key === 'Enter' && commitTol()}
            />
            <select
              data-testid="diff-tol-unit"
              value={tolUnit}
              onChange={(e) => {
                const nextUnit = e.target.value as 'ns' | 'us'
                setTolUnit(nextUnit)
                setTolDraft(nextUnit === 'us' ? String(diff.tolNs / 1000) : String(diff.tolNs))
              }}
            >
              <option value="ns">ns</option>
              <option value="us">µs</option>
            </select>
          </div>
        </label>
      </div>

      <div className="diff-toggles">
        <label className="diff-check">
          <input
            type="checkbox"
            data-testid="diff-resync-toggle"
            checked={diff.perBurstResync}
            onChange={(e) => set({ diff: { ...get().diff, perBurstResync: e.target.checked } })}
          />
          <span>Per-burst resync</span>
        </label>
        <label className="diff-check">
          <input
            type="checkbox"
            data-testid="diff-ghost-toggle"
            checked={diff.ghostOverlay}
            onChange={(e) => set({ diff: { ...get().diff, ghostOverlay: e.target.checked } })}
          />
          <Eye size={11} />
          <span>Ghost overlay</span>
        </label>
        {diff.computing && (
          <span className="diff-status">
            <span className="spinner" /> Diffing…
          </span>
        )}
        {isStale && <span className="diff-status stale">Stale</span>}
      </div>

      {!diff.reference && (
        <div className="hint">
          Pin the active capture as Golden Reference or load a saved <code>.sr</code> / <code>.fst</code> / <code>.vcd</code> / <code>.ghw</code> trace to compare timing skew, missing/extra edges, and decoded protocol mutations.
        </div>
      )}

      {diff.reference && status.samples === 0 && (
        <div className="hint">Golden Reference ready. Capture or open a trace to compare.</div>
      )}

      {diff.error && (
        <div className="diff-error" data-testid="diff-error">
          <AlertCircle size={12} />
          <span>{diff.error}</span>
        </div>
      )}

      {report && (
        <div className="diff-scroll">
          <div className="diff-summary">
            <div
              className="diff-card"
              title={[
                report.unmatchedRefChannels.length ? `Unmatched Golden: ${report.unmatchedRefChannels.join(', ')}` : '',
                report.unmatchedCurChannels.length ? `Unmatched Suspect: ${report.unmatchedCurChannels.join(', ')}` : ''
              ]
                .filter(Boolean)
                .join(' · ')}
            >
              <span className="diff-card-label">Matched Ch</span>
              <span className="diff-card-val mono">{report.matchedChannels.length}</span>
            </div>
            <div className={`diff-card ${report.totalDivergences > 0 ? 'warn' : ''}`}>
              <span className="diff-card-label">Divergences</span>
              <span className="diff-card-val mono">{report.totalDivergences}</span>
            </div>
            <div className={`diff-card ${report.totalHunkChanges > 0 ? 'warn' : ''}`}>
              <span className="diff-card-label">Proto Hunks</span>
              <span className="diff-card-val mono">{report.totalHunkChanges}</span>
            </div>
            <div className={`diff-card ${report.totalRegressions > 0 ? 'danger' : 'ok'}`}>
              <span className="diff-card-label">Regressions</span>
              <span className="diff-card-val mono">{report.totalRegressions}</span>
            </div>
          </div>

          <div className="diff-section-title">
            <span>Timing &amp; Edge Divergences ({report.divergenceSpans.length})</span>
            {report.truncated && <span className="muted">truncated</span>}
          </div>

          {report.divergenceSpans.length === 0 ? (
            <div className="hint">No edge or timing divergences beyond {fmtTime(report.tolNs * 1e-9)}.</div>
          ) : (
            <div className="diff-list">
              {report.divergenceSpans.map((sp, i) => {
                const isCrit = sp.kind === 'missingEdge' || sp.kind === 'levelMismatch'
                return (
                  <div
                    key={`${sp.channel}-${sp.kind}-${sp.startS}-${i}`}
                    className={`diff-span ${isCrit ? 'crit' : 'warn'}`}
                    data-testid="diff-span-item"
                    onClick={() => glideToDiffTime(sp.startS, Math.max(sp.endS - sp.startS, 0))}
                  >
                    <div className="diff-span-top">
                      <span className="diff-span-ch">
                        <span className="dot" style={{ background: chColor(sp.channel) }} />
                        <span>{sp.channelName}</span>
                        <span className={`diff-kind ${isCrit ? 'crit' : 'warn'}`}>{KIND_LABEL[sp.kind]}</span>
                      </span>
                      <span className="mono muted">{fmtTime(sp.startS, 6)}</span>
                    </div>
                    <div className="diff-span-msg">
                      <span>{sp.summary}</span>
                      {sp.skewNs !== null && <span className="mono">{fmtTime(sp.skewNs * 1e-9)}</span>}
                    </div>
                  </div>
                )
              })}
            </div>
          )}

          {report.decoderDiffs.length > 0 && (
            <>
              <div className="diff-section-title">
                <span>Protocol Diff ({report.decoderDiffs.length})</span>
              </div>
              <div className="diff-groups">
                {report.decoderDiffs.map((g) => {
                  const prefix = `${g.curDecoderId}-${g.rowIndex}`
                  const entries = groupHunks(g.hunks, prefix)
                  return (
                    <div key={prefix} className="diff-group">
                      <div className="diff-group-head">
                        <span className="diff-group-title" title={`Paired by ${g.pairedBy}`}>
                          {g.label} · {g.rowName}
                        </span>
                        <span className="diff-group-badges mono">
                          {g.changedCount > 0 && <span className="d-chg">~{g.changedCount}</span>}
                          {g.addedCount > 0 && <span className="d-add">+{g.addedCount}</span>}
                          {g.removedCount > 0 && <span className="d-rem">-{g.removedCount}</span>}
                          {g.regressionCount > 0 && <span className="d-reg">{g.regressionCount} reg</span>}
                          {g.changedCount === 0 && g.addedCount === 0 && g.removedCount === 0 && (
                            <span className="d-ok">={g.matchedCount}</span>
                          )}
                        </span>
                      </div>

                      <div className="diff-hunks">
                        {entries.map((entry) => {
                          if (entry.kind === 'unchangedRun') {
                            const open = expandedRuns.has(entry.key)
                            return (
                              <div key={entry.key} className="diff-run">
                                <button
                                  type="button"
                                  className="diff-unchanged-toggle"
                                  data-testid="diff-unchanged-toggle"
                                  onClick={() => toggleRun(entry.key)}
                                >
                                  {open ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
                                  <span>= {entry.totalCount} unchanged packet{entry.totalCount === 1 ? '' : 's'}</span>
                                </button>
                                {open &&
                                  entry.items.map((h, hi) => {
                                    const t = h.curStartS ?? h.refStartS
                                    return (
                                      <div
                                        key={`${entry.key}-${hi}`}
                                        className="diff-hunk unchanged"
                                        data-testid="diff-hunk-item"
                                        onClick={() => t !== null && glideToDiffTime(t)}
                                      >
                                        <span className="diff-hunk-text mono">
                                          = {h.curText ?? h.refText ?? ''}
                                          {h.count > 1 ? ` (×${h.count})` : ''}
                                        </span>
                                        <span className="diff-hunk-meta mono muted">
                                          {t !== null ? fmtTime(t, 6) : '—'}
                                        </span>
                                      </div>
                                    )
                                  })}
                              </div>
                            )
                          }
                          const h = entry.hunk
                          const t = h.curStartS ?? h.refStartS
                          const cls =
                            h.statusRegression || h.kind === 'removed'
                              ? 'regression'
                              : h.kind === 'changed'
                                ? 'changed'
                                : h.kind === 'added'
                                  ? 'added'
                                  : 'unchanged'
                          const text =
                            h.kind === 'changed'
                              ? `${h.refText ?? ''} → ${h.curText ?? ''}`
                              : h.kind === 'removed'
                                ? `- ${h.refText ?? ''}`
                                : h.kind === 'added'
                                  ? `+ ${h.curText ?? ''}`
                                  : `= ${h.curText ?? h.refText ?? ''}`
                          return (
                            <div
                              key={entry.key}
                              className={`diff-hunk ${cls}`}
                              data-testid="diff-hunk-item"
                              onClick={() => t !== null && glideToDiffTime(t)}
                            >
                              <span className="diff-hunk-text mono">{text}</span>
                              <span className="diff-hunk-meta mono">
                                {h.deltaUs !== null && (
                                  <span className="diff-delta">
                                    {h.deltaUs >= 0 ? '+' : ''}
                                    {h.deltaUs.toFixed(2)} µs
                                  </span>
                                )}
                                <span className="muted">{t !== null ? fmtTime(t, 6) : '—'}</span>
                              </span>
                            </div>
                          )
                        })}
                      </div>
                    </div>
                  )
                })}
              </div>
            </>
          )}
        </div>
      )}
    </div>
  )
}
