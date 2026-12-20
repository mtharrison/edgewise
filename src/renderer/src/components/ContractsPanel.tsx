import { useEffect, useMemo, useState } from 'react'
import { AlertTriangle, Crosshair, Pencil, Play, Plus, ScanSearch, Trash2, X } from 'lucide-react'
import {
  addContractRule,
  clearContractBracket,
  contractsInputKey,
  deleteContractRule,
  isBusy,
  runTimingContracts,
  selectContractViolation,
  selectContractWorstPair,
  setContractScope,
  suggestContractsFromDecoders,
  updateContractRule
} from '../actions'
import { fmtRate, fmtTime } from '../format'
import { resolveMarkerRange } from '../markers'
import { useStore } from '../store'
import type {
  EdgeKind,
  HistogramBin,
  TargetSearch,
  TimingContractResult,
  TimingContractRule,
  TimingViolationKind
} from '../types'

const EDGE_SYM: Record<EdgeKind, string> = {
  rising: '↑',
  falling: '↓',
  any: '↕'
}

const VIOLATION_LABEL: Record<TimingViolationKind, string> = {
  tooShort: 'Short',
  tooLong: 'Long',
  marginal: 'Marg',
  unpaired: 'Unpaired'
}

interface RuleDraft {
  name: string
  sourceCh: number
  sourceEdge: EdgeKind
  targetCh: number
  targetEdge: EdgeKind
  search: TargetSearch
  qualifierCh: number | null
  qualifierHigh: boolean
  minNs: string
  maxNs: string
  timeoutNs: string
}

function draftFromRule(r?: TimingContractRule | null, maxCh = 7): RuleDraft {
  if (!r) {
    return {
      name: 'New Timing Contract',
      sourceCh: 0,
      sourceEdge: 'any',
      targetCh: Math.min(1, maxCh),
      targetEdge: 'rising',
      search: 'next',
      qualifierCh: null,
      qualifierHigh: false,
      minNs: '100',
      maxNs: '',
      timeoutNs: '10000'
    }
  }
  return {
    name: r.name,
    sourceCh: r.sourceCh,
    sourceEdge: r.sourceEdge,
    targetCh: r.targetCh,
    targetEdge: r.targetEdge,
    search: r.search,
    qualifierCh: r.qualifierCh,
    qualifierHigh: r.qualifierHigh,
    minNs: r.minNs !== null ? String(r.minNs) : '',
    maxNs: r.maxNs !== null ? String(r.maxNs) : '',
    timeoutNs: r.timeoutNs !== null ? String(r.timeoutNs) : ''
  }
}

function parseOptNum(raw: string): number | null {
  const t = raw.trim()
  if (!t) return null
  const n = Number(t)
  return Number.isFinite(n) ? n : NaN
}

function fmtNs(ns: number | null | undefined): string {
  if (ns === null || ns === undefined || !Number.isFinite(ns)) return '—'
  return fmtTime(ns * 1e-9, 4)
}

function binTone(bin: HistogramBin, rule: TimingContractRule, quantumNs: number): 'ok' | 'warn' | 'danger' {
  if (
    (rule.minNs !== null && Number.isFinite(rule.minNs) && bin.startNs < rule.minNs) ||
    (rule.maxNs !== null && Number.isFinite(rule.maxNs) && bin.endNs > rule.maxNs)
  ) {
    return 'danger'
  }
  if (
    quantumNs > 0 &&
    ((rule.minNs !== null && Number.isFinite(rule.minNs) && bin.startNs <= rule.minNs + quantumNs) ||
      (rule.maxNs !== null && Number.isFinite(rule.maxNs) && bin.endNs >= rule.maxNs - quantumNs))
  ) {
    return 'warn'
  }
  return 'ok'
}

export function ContractsPanel() {
  const contracts = useStore((s) => s.contracts)
  const decoders = useStore((s) => s.decoders)
  const status = useStore((s) => s.status)
  const channels = useStore((s) => s.channels)
  const markers = useStore((s) => s.markers)
  const markerRange = useStore((s) => s.markerRange)

  const byIndex = useMemo(() => [...channels].sort((a, b) => a.index - b.index), [channels])
  const maxCh = Math.max(0, (byIndex.at(-1)?.index ?? 0))
  const [editingId, setEditingId] = useState<string | 'new' | null>(null)
  const [draft, setDraft] = useState<RuleDraft>(() => draftFromRule(null, maxCh))
  const [formError, setFormError] = useState<string | null>(null)

  useEffect(() => {
    if (editingId && editingId !== 'new' && !contracts.rules.some((r) => r.id === editingId)) {
      setEditingId(null)
    }
  }, [contracts.rules, editingId])

  const currentKey = useMemo(
    () => contractsInputKey(),
    [contracts.rules, contracts.scope, status.captureId, status.samples, status.samplerate, status.glitchFilter, markers, markerRange]
  )
  const isStale = Boolean(contracts.resultKey && contracts.resultKey !== currentKey && !contracts.running)
  const activePair = useMemo(() => resolveMarkerRange(markers, markerRange), [markers, markerRange])
  const hasMarkers = activePair !== null
  const pairLabel = activePair ? `${activePair[0].badge} → ${activePair[1].badge}` : 'A → B'
  const busy = isBusy(status)
  const quantumNs = status.samplerate > 0 ? 1e9 / status.samplerate : 0

  const resultMap = useMemo(() => {
    const map = new Map<string, TimingContractResult>()
    for (const r of contracts.results) map.set(r.ruleId, r)
    return map
  }, [contracts.results])

  const draftQuantWarning = useMemo(() => {
    if (!editingId) return null
    const mn = parseOptNum(draft.minNs)
    const mx = parseOptNum(draft.maxNs)
    if ((mn !== null && (!Number.isFinite(mn) || mn < 0)) || (mx !== null && (!Number.isFinite(mx) || mx < 0))) {
      return 'Bounds must be finite non-negative numbers in nanoseconds.'
    }
    if (mn !== null && mx !== null && mn > mx) {
      return 'Min ns exceeds Max ns; no transition can satisfy both.'
    }
    if (quantumNs > 0) {
      const tight = mn !== null && mx !== null ? Math.min(mn, mx) : mn ?? mx
      if (tight !== null && tight < quantumNs) {
        return `Draft bound (${tight.toFixed(1)} ns) is < 1 sample period (${quantumNs.toFixed(1)} ns).`
      }
      if (tight !== null && tight < 2 * quantumNs) {
        return `Draft bound (${tight.toFixed(1)} ns) is < 2× sample period (${(2 * quantumNs).toFixed(1)} ns); ±1 sample quantization may trigger marginal flags.`
      }
    }
    return null
  }, [editingId, draft.minNs, draft.maxNs, quantumNs])

  const quantizationWarnings = useMemo(() => {
    const seen = new Set<string>()
    const out: string[] = []
    if (draftQuantWarning) {
      seen.add(draftQuantWarning)
      out.push(draftQuantWarning)
    }
    for (const res of contracts.results) {
      if (res.quantizationWarning && !seen.has(res.quantizationWarning)) {
        seen.add(res.quantizationWarning)
        out.push(`${res.ruleName}: ${res.quantizationWarning}`)
      }
    }
    return out
  }, [contracts.results, draftQuantWarning])

  const startAdd = () => {
    setFormError(null)
    setDraft(draftFromRule(null, maxCh))
    setEditingId('new')
  }

  const startEdit = (r: TimingContractRule) => {
    setFormError(null)
    setDraft(draftFromRule(r, maxCh))
    setEditingId(r.id)
  }

  const saveDraft = () => {
    const minNs = parseOptNum(draft.minNs)
    const maxNs = parseOptNum(draft.maxNs)
    const timeoutNs = parseOptNum(draft.timeoutNs)
    if ((minNs !== null && (!Number.isFinite(minNs) || minNs < 0)) || (maxNs !== null && (!Number.isFinite(maxNs) || maxNs < 0))) {
      setFormError('Min and Max bounds must be non-negative numbers.')
      return
    }
    if (timeoutNs !== null && (!Number.isFinite(timeoutNs) || timeoutNs <= 0)) {
      setFormError('Timeout must be a positive number in nanoseconds.')
      return
    }
    if (minNs !== null && maxNs !== null && minNs > maxNs) {
      setFormError('Min ns cannot exceed Max ns.')
      return
    }
    const chLabel = (idx: number) => byIndex.find((c) => c.index === idx)?.name ?? `D${idx}`
    const payload = {
      name: draft.name.trim() || `${chLabel(draft.sourceCh)} ${EDGE_SYM[draft.sourceEdge]} → ${chLabel(draft.targetCh)} ${EDGE_SYM[draft.targetEdge]}`,
      sourceCh: draft.sourceCh,
      sourceEdge: draft.sourceEdge,
      targetCh: draft.targetCh,
      targetEdge: draft.targetEdge,
      search: draft.search,
      qualifierCh: draft.qualifierCh,
      qualifierHigh: draft.qualifierHigh,
      minNs,
      maxNs,
      timeoutNs
    }
    if (editingId === 'new') {
      addContractRule(payload)
    } else if (editingId) {
      updateContractRule(editingId, payload)
    }
    setFormError(null)
    setEditingId(null)
  }

  const chName = (idx: number) => byIndex.find((c) => c.index === idx)?.name ?? `D${idx}`
  const origin = status.trigger ?? 0
  const rate = status.samplerate

  const renderChannelOptions = (currentValue: number) => {
    const has = byIndex.some((c) => c.index === currentValue)
    return (
      <>
        {!has && <option value={currentValue}>D{currentValue} (out of range)</option>}
        {byIndex.map((c) => (
          <option key={c.index} value={c.index}>
            D{c.index} · {c.name}
          </option>
        ))}
      </>
    )
  }

  return (
    <div className="contracts-panel" data-testid="contracts-panel">
      <div className="contracts-actions">
        <button
          type="button"
          className="pill accent"
          data-testid="contracts-suggest-btn"
          disabled={decoders.length === 0}
          onClick={() => void suggestContractsFromDecoders()}
          title="Derive setup, hold, and clock-width contracts from active SPI/I²C/Parallel/UART decoders"
        >
          <ScanSearch size={11} />
          Auto-Suggest
        </button>
        <button
          type="button"
          className="pill"
          data-testid="contracts-add-btn"
          onClick={startAdd}
        >
          <Plus size={11} />
          Add Rule
        </button>
        <button
          type="button"
          className="pill"
          data-testid="contracts-run-btn"
          disabled={status.samples === 0 || busy || contracts.rules.length === 0 || contracts.running}
          onClick={() => void runTimingContracts()}
        >
          <Play size={11} />
          Run
        </button>
        {contracts.bracket && (
          <button
            type="button"
            className="pill"
            data-testid="contracts-clear-bracket-btn"
            onClick={clearContractBracket}
            title="Clear Canvas dimension bracket"
          >
            <X size={11} />
            Clear Bracket
          </button>
        )}
      </div>

      <div className="contracts-scope-bar">
        <div className="contracts-scope-pills">
          <button
            type="button"
            className={`f-pill ${contracts.scope === 'full' ? 'on' : ''}`}
            data-testid="contracts-scope-full"
            onClick={() => setContractScope('full')}
          >
            Full capture
          </button>
          <button
            type="button"
            className={`f-pill ${contracts.scope === 'markers' ? 'on' : ''}`}
            data-testid="contracts-scope-markers"
            disabled={!hasMarkers}
            onClick={() => setContractScope('markers')}
            title={hasMarkers ? `Evaluate only within Markers ${pairLabel}` : 'Place at least two markers to scope evaluation'}
          >
            {pairLabel}
          </button>
        </div>
        {contracts.running && <span className="diff-status">Evaluating…</span>}
        {isStale && <span className="diff-status stale">Stale</span>}
      </div>

      {status.samplerate > 0 && (
        <div className="contracts-quantum-banner mono" data-testid="contracts-quantum-banner">
          Resolution: ±{fmtNs(quantumNs)} @ {fmtRate(status.samplerate)}
        </div>
      )}

      {quantizationWarnings.length > 0 && (
        <div className="contracts-warn-banner" data-testid="contracts-quantization-warning">
          <AlertTriangle size={12} className="contracts-warn-icon" />
          <div className="contracts-warn-list">
            {quantizationWarnings.map((w, i) => (
              <div key={i}>{w}</div>
            ))}
          </div>
        </div>
      )}

      {contracts.error && (
        <div className="diff-error" data-testid="contracts-error">
          <AlertTriangle size={13} />
          <span>{contracts.error}</span>
        </div>
      )}

      {editingId && (
        <div className="contracts-form" data-testid="contracts-rule-form">
          <label className="contracts-field">
            <span>Name</span>
            <input
              data-testid="contract-name-input"
              value={draft.name}
              onChange={(e) => setDraft({ ...draft, name: e.target.value })}
              placeholder="Contract name"
            />
          </label>
          <div className="contracts-form-row">
            <label className="contracts-field">
              <span>Source</span>
              <select
                data-testid="contract-src-ch"
                value={draft.sourceCh}
                onChange={(e) => setDraft({ ...draft, sourceCh: Number(e.target.value) })}
              >
                {renderChannelOptions(draft.sourceCh)}
              </select>
            </label>
            <label className="contracts-field">
              <span>Edge</span>
              <select
                data-testid="contract-src-edge"
                value={draft.sourceEdge}
                onChange={(e) => setDraft({ ...draft, sourceEdge: e.target.value as EdgeKind })}
              >
                <option value="rising">Rising ↑</option>
                <option value="falling">Falling ↓</option>
                <option value="any">Any ↕</option>
              </select>
            </label>
          </div>
          <div className="contracts-form-row three">
            <label className="contracts-field">
              <span>Search</span>
              <select
                data-testid="contract-search"
                value={draft.search}
                onChange={(e) => setDraft({ ...draft, search: e.target.value as TargetSearch })}
              >
                <option value="next">Next</option>
                <option value="prev">Prev</option>
              </select>
            </label>
            <label className="contracts-field">
              <span>Target</span>
              <select
                data-testid="contract-dst-ch"
                value={draft.targetCh}
                onChange={(e) => setDraft({ ...draft, targetCh: Number(e.target.value) })}
              >
                {renderChannelOptions(draft.targetCh)}
              </select>
            </label>
            <label className="contracts-field">
              <span>Edge</span>
              <select
                data-testid="contract-dst-edge"
                value={draft.targetEdge}
                onChange={(e) => setDraft({ ...draft, targetEdge: e.target.value as EdgeKind })}
              >
                <option value="rising">Rising ↑</option>
                <option value="falling">Falling ↓</option>
                <option value="any">Any ↕</option>
              </select>
            </label>
          </div>
          <div className="contracts-form-row">
            <label className="contracts-field">
              <span>Qualifier</span>
              <select
                data-testid="contract-qual-ch"
                value={draft.qualifierCh === null ? '' : String(draft.qualifierCh)}
                onChange={(e) =>
                  setDraft({
                    ...draft,
                    qualifierCh: e.target.value === '' ? null : Number(e.target.value)
                  })
                }
              >
                <option value="">None</option>
                {byIndex.map((c) => (
                  <option key={c.index} value={c.index}>
                    D{c.index} · {c.name}
                  </option>
                ))}
              </select>
            </label>
            <label className="contracts-field">
              <span>Level</span>
              <select
                data-testid="contract-qual-level"
                disabled={draft.qualifierCh === null}
                value={draft.qualifierHigh ? 'high' : 'low'}
                onChange={(e) => setDraft({ ...draft, qualifierHigh: e.target.value === 'high' })}
              >
                <option value="low">Low (0)</option>
                <option value="high">High (1)</option>
              </select>
            </label>
          </div>
          <div className="contracts-form-row three">
            <label className="contracts-field">
              <span>Min ns</span>
              <input
                type="number"
                step="any"
                className="mono"
                data-testid="contract-min-ns"
                value={draft.minNs}
                onChange={(e) => setDraft({ ...draft, minNs: e.target.value })}
                placeholder="e.g. 100"
              />
            </label>
            <label className="contracts-field">
              <span>Max ns</span>
              <input
                type="number"
                step="any"
                className="mono"
                data-testid="contract-max-ns"
                value={draft.maxNs}
                onChange={(e) => setDraft({ ...draft, maxNs: e.target.value })}
                placeholder="optional"
              />
            </label>
            <label className="contracts-field">
              <span>Timeout ns</span>
              <input
                type="number"
                step="any"
                className="mono"
                data-testid="contract-timeout-ns"
                value={draft.timeoutNs}
                onChange={(e) => setDraft({ ...draft, timeoutNs: e.target.value })}
                placeholder="optional"
              />
            </label>
          </div>
          {formError && <div className="contracts-form-err">{formError}</div>}
          <div className="contracts-form-btns">
            <button type="button" className="pill accent" data-testid="contract-save-btn" onClick={saveDraft}>
              Save
            </button>
            <button
              type="button"
              className="pill"
              data-testid="contract-cancel-btn"
              onClick={() => {
                setFormError(null)
                setEditingId(null)
              }}
            >
              Cancel
            </button>
          </div>
        </div>
      )}

      {contracts.rules.length === 0 ? (
        <div className="hint">
          Verify cross-channel setup/hold &amp; handshake margins. Click <b>Auto-Suggest</b> from decoders or <b>+ Add Rule</b>.
        </div>
      ) : (
        <div className="contracts-scroll">
          {contracts.rules.map((rule) => {
            const res = resultMap.get(rule.id)
            const hasFail = res ? res.failed > 0 || res.unpaired > 0 : false
            const hasMarg = res ? !hasFail && res.marginal > 0 : false
            const statusLabel = !res ? 'IDLE' : hasFail ? 'FAIL' : hasMarg ? 'MARGINAL' : res.totalPairs > 0 ? 'PASS' : 'EMPTY'
            const statusCls = !res ? '' : hasFail ? 'danger' : hasMarg ? 'warn' : res.totalPairs > 0 ? 'ok' : ''
            const maxBin = res ? Math.max(1, ...res.histogramBins.map((b) => b.count)) : 1
            const worstPairActive = contracts.selectedContractId === rule.id && contracts.selectedWorstPairRuleId === rule.id

            return (
              <div key={rule.id} className="contract-card" data-testid="contract-card">
                <div className="contract-card-head">
                  <div className="contract-card-title-wrap">
                    <div className="contract-card-name">{rule.name}</div>
                    <div className="contract-card-spec mono">
                      {chName(rule.sourceCh)} {EDGE_SYM[rule.sourceEdge]} → {rule.search === 'next' ? 'Next' : 'Prev'}{' '}
                      {chName(rule.targetCh)} {EDGE_SYM[rule.targetEdge]}
                      {rule.qualifierCh !== null ? ` · while ${chName(rule.qualifierCh)}=${rule.qualifierHigh ? '1' : '0'}` : ''}
                    </div>
                  </div>
                  <span className={`badge ${statusCls}`} data-testid="contract-status-badge">
                    {statusLabel}
                  </span>
                  <button
                    type="button"
                    className="icon-btn"
                    data-testid="contract-edit-btn"
                    title="Edit rule"
                    onClick={() => startEdit(rule)}
                  >
                    <Pencil size={11} />
                  </button>
                  <button
                    type="button"
                    className="icon-btn danger"
                    data-testid="contract-delete-btn"
                    title="Delete rule"
                    onClick={() => deleteContractRule(rule.id)}
                  >
                    <Trash2 size={11} />
                  </button>
                </div>

                {res && (
                  <>
                    <div className="contract-counts mono">
                      <span className="c-ok">Pass {res.passed}</span>
                      <span className={res.failed > 0 ? 'c-fail' : 'muted'}>Fail {res.failed}</span>
                      <span className={res.marginal > 0 ? 'c-warn' : 'muted'}>Marg {res.marginal}</span>
                      <span className={res.unpaired > 0 ? 'c-fail' : 'muted'}>Unpaired {res.unpaired}</span>
                    </div>

                    <div className="contract-stats mono">
                      <span>Min {fmtNs(res.minNs)}</span>
                      <span>P5 {fmtNs(res.p5Ns)}</span>
                      <span>Med {fmtNs(res.medianNs)}</span>
                      <span>P95 {fmtNs(res.p95Ns)}</span>
                      <span>Max {fmtNs(res.maxNs)}</span>
                      <span>Margin {fmtNs(res.worstMarginNs)}</span>
                    </div>

                    {res.worstPair && (
                      <button
                        type="button"
                        className={`contract-worst-btn mono ${worstPairActive ? 'on' : ''}`}
                        data-testid="contract-worst-pair-btn"
                        onClick={() => selectContractWorstPair(rule, res)}
                        title="Frame tightest pair and display cross-channel dimension bracket on Canvas"
                      >
                        <Crosshair size={11} />
                        <span>
                          Worst Pair: {fmtNs(res.worstPair.deltaNs)} ({res.worstPair.marginNs >= 0 ? '+' : ''}
                          {fmtNs(res.worstPair.marginNs)})
                        </span>
                      </button>
                    )}

                    {res.histogramBins.length > 0 && (
                      <div className="contract-hist" data-testid="contract-histogram">
                        {res.histogramBins.map((bin, idx) => {
                          const pct = bin.count > 0 ? Math.max(10, Math.round((bin.count / maxBin) * 100)) : 4
                          const tone = binTone(bin, rule, res.quantumNs)
                          return (
                            <div
                              key={idx}
                              className={`contract-hist-bar ${bin.count === 0 ? 'empty' : tone}`}
                              style={{ height: `${pct}%` }}
                              title={`${fmtNs(bin.startNs)}..${fmtNs(bin.endNs)}: ${bin.count}`}
                            />
                          )
                        })}
                      </div>
                    )}

                    {res.violations.length > 0 && (
                      <div className="contract-violations" data-testid="contract-violations">
                        {res.violations.map((v, idx) => {
                          const active =
                            contracts.selectedContractId === rule.id && contracts.selectedViolationIndex === idx
                          const ts = rate > 0 ? fmtTime((v.srcSample - origin) / rate, 6) : `#${v.srcSample}`
                          const badgeCls = v.kind === 'marginal' ? 'warn' : 'danger'
                          return (
                            <div
                              key={`${v.srcSample}-${idx}`}
                              className={`contract-viol-item ${active ? 'on' : ''}`}
                              data-testid="contract-violation-item"
                              onClick={() => selectContractViolation(rule, v, idx)}
                            >
                              <span className={`badge ${badgeCls}`}>{VIOLATION_LABEL[v.kind]}</span>
                              <span className="mono muted">{ts}</span>
                              <span className="mono">{v.deltaNs !== null ? fmtNs(v.deltaNs) : 'Unpaired'}</span>
                              <span className={`mono ${v.marginNs !== null && v.marginNs < 0 ? 'c-fail' : 'c-warn'}`}>
                                {v.marginNs !== null ? `${v.marginNs >= 0 ? '+' : ''}${fmtNs(v.marginNs)}` : '—'}
                              </span>
                            </div>
                          )
                        })}
                        {res.truncated && (
                          <div className="hint" style={{ fontSize: 10 }}>
                            Showing first {res.violations.length} violations.
                          </div>
                        )}
                      </div>
                    )}
                  </>
                )}
              </div>
            )
          })}
        </div>
      )}
    </div>
  )
}
