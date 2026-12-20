import { useEffect, useMemo, useState } from 'react'
import { AlertTriangle, Pencil, Play, Plus, ScanSearch, Trash2, X } from 'lucide-react'
import {
  addPipelineSpec,
  clearCausalTraceSelection,
  deletePipelineSpec,
  isBusy,
  pipelineInputKey,
  runPipelineTrace,
  selectCausalTrace,
  selectPipelineSpec,
  setPipelineStatusFilter,
  suggestPipelinesFromContext,
  updatePipelineSpec
} from '../actions'
import { fmtTime } from '../format'
import { useStore } from '../store'
import type {
  CausalTraceStatus,
  DecoderInst,
  EdgeKind,
  MatchPolicy,
  PipelineSpec,
  PipelineStage,
  PipelineStageKind
} from '../types'

const CLASS_OPTIONS: [string, string][] = [
  ['', 'Any class'],
  ['0', 'Data'],
  ['1', 'Address'],
  ['2', 'Control'],
  ['3', 'ACK'],
  ['4', 'Warn'],
  ['5', 'Error']
]

interface StageDraft {
  id: string
  label: string
  kindType: 'decoder' | 'gpioEdge' | 'pwmDutyShift'
  decoderId: number
  row: string // '' for all rows, or '0', '1', ...
  classFilter: string // '' or '0'..'5'
  textContains: string
  groupGapUs: string
  channel: number
  edge: EdgeKind
  minDeltaPct: string
  minDelayUs: string
  maxDelayUs: string
}

function fmtUs(us: number | null | undefined): string {
  if (us === null || us === undefined || !Number.isFinite(us)) return '—'
  return fmtTime(us * 1e-6, 3)
}

export function getDecoderSelectOptions(
  decoders: DecoderInst[],
  decoderId: number,
  pwmOnly = false
): {
  options: DecoderInst[]
  missingLabel: string | null
  emptyLabel: string | null
} {
  const pwmDecoders = pwmOnly ? decoders.filter((d) => d.config.kind === 'pwm') : decoders
  const options = pwmOnly && pwmDecoders.length > 0 ? pwmDecoders : decoders
  const hasSelected = options.some((d) => d.id === decoderId)
  const dec = decoders.find((d) => d.id === decoderId)
  let missingLabel: string | null = null
  if (decoderId > 0 && !hasSelected) {
    missingLabel =
      pwmOnly && dec ? `#${dec.id} · ${dec.name} (not PWM)` : `#${decoderId} · (missing)`
  }
  let emptyLabel: string | null = null
  if (options.length === 0 || decoderId <= 0) {
    emptyLabel =
      options.length === 0 ? 'No decoders' : pwmOnly ? 'Select PWM decoder…' : 'Select decoder…'
  }
  return { options, missingLabel, emptyLabel }
}

export function stageToDraft(s: PipelineStage, defaultDecId: number): StageDraft {
  const base = {
    id: s.id,
    label: s.label,
    minDelayUs: String(s.minDelayUs ?? 0),
    maxDelayUs: String(s.maxDelayUs ?? 5000)
  }
  if (s.kind.kind === 'decoder') {
    return {
      ...base,
      kindType: 'decoder',
      decoderId: s.kind.decoderId,
      row: s.kind.row === null || s.kind.row === undefined ? '' : String(s.kind.row),
      classFilter: s.kind.classFilter === null || s.kind.classFilter === undefined ? '' : String(s.kind.classFilter),
      textContains: s.kind.textContains ?? '',
      groupGapUs: s.kind.groupGapUs === null || s.kind.groupGapUs === undefined ? '' : String(s.kind.groupGapUs),
      channel: 0,
      edge: 'rising',
      minDeltaPct: '5'
    }
  }
  if (s.kind.kind === 'gpioEdge') {
    return {
      ...base,
      kindType: 'gpioEdge',
      decoderId: defaultDecId,
      row: '',
      classFilter: '',
      textContains: '',
      groupGapUs: '200',
      channel: s.kind.channel,
      edge: s.kind.edge,
      minDeltaPct: '5'
    }
  }
  return {
    ...base,
    kindType: 'pwmDutyShift',
    decoderId: s.kind.decoderId,
    row: '',
    classFilter: '',
    textContains: '',
    groupGapUs: '',
    channel: 0,
    edge: 'rising',
    minDeltaPct: String(s.kind.minDeltaPct)
  }
}

function newStageDraft(index: number, defaultDecId: number, chCount: number): StageDraft {
  return {
    id: `stage-${Date.now()}-${index}`,
    label: `Stage ${index + 1}`,
    kindType: defaultDecId > 0 ? 'decoder' : 'gpioEdge',
    decoderId: defaultDecId,
    row: '',
    classFilter: '',
    textContains: '',
    groupGapUs: '200',
    channel: Math.min(index, Math.max(0, chCount - 1)),
    edge: 'rising',
    minDeltaPct: '5',
    minDelayUs: '0',
    maxDelayUs: index === 0 ? '0' : '5000'
  }
}

function statusBadgeCls(st: CausalTraceStatus): string {
  if (st === 'complete') return 'ok'
  if (st === 'stalled') return 'danger'
  return 'warn'
}

export function PipelinePanel() {
  const pipeline = useStore((s) => s.pipeline)
  const decoders = useStore((s) => s.decoders)
  const channels = useStore((s) => s.channels)
  const status = useStore((s) => s.status)

  const byIndex = useMemo(() => [...channels].sort((a, b) => a.index - b.index), [channels])
  const activeSpec = useMemo(
    () => pipeline.specs.find((p) => p.id === pipeline.activeSpecId) ?? null,
    [pipeline.specs, pipeline.activeSpecId]
  )
  const defaultDecId = decoders[0]?.id ?? 0
  const pwmDecoders = useMemo(() => decoders.filter((d) => d.config.kind === 'pwm'), [decoders])

  const [editingMode, setEditingMode] = useState<'new' | 'edit' | null>(null)
  const [draftName, setDraftName] = useState('')
  const [draftPolicy, setDraftPolicy] = useState<MatchPolicy>('strictFifo')
  const [draftStages, setDraftStages] = useState<StageDraft[]>([])
  const [formError, setFormError] = useState<string | null>(null)

  useEffect(() => {
    if (editingMode === 'edit' && !activeSpec) setEditingMode(null)
  }, [editingMode, activeSpec])

  const currentKey = useMemo(
    () => pipelineInputKey(),
    [
      pipeline.specs,
      pipeline.activeSpecId,
      status.captureId,
      status.samples,
      status.samplerate,
      status.decodeGen,
      status.glitchFilter
    ]
  )
  const isStale = Boolean(pipeline.reportKey && pipeline.reportKey !== currentKey && !pipeline.running)
  const busy = isBusy(status)

  const openNewEditor = () => {
    setFormError(null)
    setDraftName(`Pipeline ${pipeline.specs.length + 1}`)
    setDraftPolicy('strictFifo')
    setDraftStages([
      newStageDraft(0, defaultDecId, byIndex.length),
      newStageDraft(1, decoders[1]?.id ?? defaultDecId, byIndex.length)
    ])
    setEditingMode('new')
  }

  const openEditEditor = (spec: PipelineSpec) => {
    setFormError(null)
    setDraftName(spec.name)
    setDraftPolicy(spec.matchPolicy)
    setDraftStages(spec.stages.map((st) => stageToDraft(st, defaultDecId)))
    setEditingMode('edit')
  }

  const saveDraft = () => {
    if (draftStages.length < 2 || draftStages.length > 5) {
      setFormError('Pipeline must have between 2 and 5 stages.')
      return
    }
    const built: PipelineStage[] = []
    for (let i = 0; i < draftStages.length; i++) {
      const sd = draftStages[i]
      const minDelayUs = i === 0 ? 0 : Number(sd.minDelayUs.trim() || '0')
      const maxDelayUs = i === 0 ? 0 : Number(sd.maxDelayUs.trim() || '0')
      if (!Number.isFinite(minDelayUs) || minDelayUs < 0 || !Number.isFinite(maxDelayUs) || maxDelayUs < 0) {
        setFormError(`Stage ${i + 1}: Min and Max delay (µs) must be non-negative finite numbers.`)
        return
      }
      if (i > 0 && minDelayUs > maxDelayUs) {
        setFormError(`Stage ${i + 1}: Min delay (µs) cannot exceed Max delay (µs).`)
        return
      }

      let kind: PipelineStageKind
      if (sd.kindType === 'decoder') {
        if (!sd.decoderId) {
          setFormError(`Stage ${i + 1}: Select a decoder instance.`)
          return
        }
        const gapRaw = sd.groupGapUs.trim()
        const groupGapUs = gapRaw ? Number(gapRaw) : null
        if (groupGapUs !== null && (!Number.isFinite(groupGapUs) || groupGapUs < 0)) {
          setFormError(`Stage ${i + 1}: Burst gap (µs) must be a non-negative number.`)
          return
        }
        kind = {
          kind: 'decoder',
          decoderId: sd.decoderId,
          row: sd.row === '' ? null : Number(sd.row),
          classFilter: sd.classFilter === '' ? null : Number(sd.classFilter),
          textContains: sd.textContains.trim() ? sd.textContains.trim() : null,
          groupGapUs
        }
      } else if (sd.kindType === 'gpioEdge') {
        kind = {
          kind: 'gpioEdge',
          channel: sd.channel,
          edge: sd.edge
        }
      } else {
        const minDeltaPct = Number(sd.minDeltaPct.trim() || '5')
        if (!Number.isFinite(minDeltaPct) || minDeltaPct < 0) {
          setFormError(`Stage ${i + 1}: PWM Min Δ% must be non-negative.`)
          return
        }
        const pwmDecId = sd.decoderId || pwmDecoders[0]?.id || 0
        if (!pwmDecId) {
          setFormError(`Stage ${i + 1}: Select a PWM decoder.`)
          return
        }
        kind = {
          kind: 'pwmDutyShift',
          decoderId: pwmDecId,
          minDeltaPct
        }
      }

      built.push({
        id: sd.id || `stage-${i}`,
        label: sd.label.trim() || `Stage ${i + 1}`,
        kind,
        minDelayUs,
        maxDelayUs
      })
    }

    const name = draftName.trim() || built.map((s) => s.label).join(' → ')
    if (editingMode === 'new') {
      addPipelineSpec({ name, matchPolicy: draftPolicy, stages: built })
    } else if (editingMode === 'edit' && activeSpec) {
      updatePipelineSpec(activeSpec.id, { name, matchPolicy: draftPolicy, stages: built })
    }
    setFormError(null)
    setEditingMode(null)
  }

  const report = pipeline.report
  const filteredTraces = useMemo(() => {
    if (!report) return []
    if (pipeline.statusFilter === 'all') return report.traces
    return report.traces.filter((t) => t.status === pipeline.statusFilter)
  }, [report, pipeline.statusFilter])

  const origin = status.trigger ?? 0
  const rate = status.samplerate

  return (
    <div className="pipeline-panel" data-testid="pipeline-panel">
      <div className="pipeline-actions">
        <button
          type="button"
          className="pill accent"
          data-testid="pipeline-suggest-btn"
          onClick={() => void suggestPipelinesFromContext()}
          title="Auto-template cross-protocol causal pipelines from active decoders & channels"
        >
          <ScanSearch size={11} />
          Auto-Template
        </button>
        <button
          type="button"
          className="pill"
          data-testid="pipeline-add-btn"
          onClick={openNewEditor}
        >
          <Plus size={11} />
          New Pipeline
        </button>
        <button
          type="button"
          className="pill"
          data-testid="pipeline-run-btn"
          disabled={status.samples === 0 || busy || status.decoding || !activeSpec || pipeline.running}
          onClick={() => void runPipelineTrace()}
        >
          <Play size={11} />
          Trace
        </button>
        {pipeline.selectedTraceId !== null && (
          <button
            type="button"
            className="pill"
            data-testid="pipeline-clear-trace-btn"
            onClick={clearCausalTraceSelection}
            title="Clear causal connector arcs from Canvas"
          >
            <X size={11} />
            Clear Arcs
          </button>
        )}
      </div>

      {pipeline.specs.length > 0 && (
        <div className="pipeline-config-bar">
          <select
            className="pipeline-spec-select"
            data-testid="pipeline-spec-select"
            value={pipeline.activeSpecId ?? ''}
            onChange={(e) => selectPipelineSpec(e.target.value)}
          >
            {pipeline.specs.map((sp) => (
              <option key={sp.id} value={sp.id}>
                {sp.name} ({sp.stages.length} stages)
              </option>
            ))}
          </select>
          <select
            className="pipeline-policy-select"
            data-testid="pipeline-policy-select"
            value={activeSpec?.matchPolicy ?? 'strictFifo'}
            disabled={!activeSpec}
            onChange={(e) =>
              activeSpec && updatePipelineSpec(activeSpec.id, { matchPolicy: e.target.value as MatchPolicy })
            }
            title="Causal stitching policy"
          >
            <option value="strictFifo">Strict FIFO</option>
            <option value="nearestPreceding">Nearest Preceding</option>
          </select>
          {activeSpec && (
            <>
              <button
                type="button"
                className="icon-btn"
                data-testid="pipeline-edit-btn"
                title="Edit pipeline stages"
                onClick={() => openEditEditor(activeSpec)}
              >
                <Pencil size={11} />
              </button>
              <button
                type="button"
                className="icon-btn danger"
                data-testid="pipeline-delete-btn"
                title="Delete pipeline"
                onClick={() => deletePipelineSpec(activeSpec.id)}
              >
                <Trash2 size={11} />
              </button>
            </>
          )}
          {pipeline.running && <span className="diff-status">Tracing…</span>}
          {isStale && <span className="diff-status stale">Stale</span>}
        </div>
      )}

      {pipeline.error && (
        <div className="diff-error" data-testid="pipeline-error">
          <AlertTriangle size={13} />
          <span>{pipeline.error}</span>
        </div>
      )}

      {report?.warning && (
        <div className="contracts-warn-banner" data-testid="pipeline-warning">
          <AlertTriangle size={12} className="contracts-warn-icon" />
          <span>{report.warning}</span>
        </div>
      )}

      {editingMode && (
        <div className="pipeline-editor" data-testid="pipeline-editor">
          <div className="contracts-form-row">
            <label className="contracts-field">
              <span>Pipeline Name</span>
              <input
                data-testid="pipeline-name-input"
                value={draftName}
                onChange={(e) => setDraftName(e.target.value)}
                placeholder="e.g. UART -> I2C -> SPI"
              />
            </label>
            <label className="contracts-field">
              <span>Match Policy</span>
              <select
                value={draftPolicy}
                onChange={(e) => setDraftPolicy(e.target.value as MatchPolicy)}
              >
                <option value="strictFifo">Strict FIFO</option>
                <option value="nearestPreceding">Nearest Preceding</option>
              </select>
            </label>
          </div>

          <div className="pipeline-stage-list">
            {draftStages.map((sd, idx) => {
              const dec = decoders.find((d) => d.id === sd.decoderId)
              const decRows = dec?.rows ?? ['Data']
              const decSelect = getDecoderSelectOptions(decoders, sd.decoderId, false)
              const pwmSelect = getDecoderSelectOptions(decoders, sd.decoderId, true)
              const updateSd = (patch: Partial<StageDraft>) =>
                setDraftStages((prev) => prev.map((item, j) => (j === idx ? { ...item, ...patch } : item)))

              return (
                <div key={sd.id} className="pipeline-stage-card" data-testid="pipeline-stage-row">
                  <div className="pipeline-stage-head">
                    <span className="mono muted">S{idx}</span>
                    <input
                      value={sd.label}
                      onChange={(e) => updateSd({ label: e.target.value })}
                      placeholder={`Stage ${idx + 1}`}
                    />
                    <select
                      value={sd.kindType}
                      onChange={(e) => {
                        const k = e.target.value as StageDraft['kindType']
                        updateSd({
                          kindType: k,
                          decoderId:
                            k === 'pwmDutyShift'
                              ? pwmDecoders[0]?.id ?? sd.decoderId
                              : sd.decoderId || defaultDecId
                        })
                      }}
                    >
                      <option value="decoder">Decoder</option>
                      <option value="gpioEdge">GPIO Edge</option>
                      <option value="pwmDutyShift">PWM Shift</option>
                    </select>
                    {draftStages.length > 2 && (
                      <button
                        type="button"
                        className="icon-btn danger"
                        title="Remove stage"
                        onClick={() => setDraftStages((prev) => prev.filter((_, j) => j !== idx))}
                      >
                        <Trash2 size={11} />
                      </button>
                    )}
                  </div>

                  {sd.kindType === 'decoder' && (
                    <div className="pipeline-stage-fields">
                      <div className="contracts-form-row">
                        <label className="contracts-field">
                          <span>Decoder</span>
                          <select
                            value={sd.decoderId}
                            onChange={(e) => updateSd({ decoderId: Number(e.target.value), row: '' })}
                          >
                            {decSelect.missingLabel && (
                              <option value={sd.decoderId}>{decSelect.missingLabel}</option>
                            )}
                            {decSelect.emptyLabel && (
                              <option value={0}>{decSelect.emptyLabel}</option>
                            )}
                            {decSelect.options.map((d) => (
                              <option key={d.id} value={d.id}>
                                #{d.id} · {d.name}
                              </option>
                            ))}
                          </select>
                        </label>
                        <label className="contracts-field">
                          <span>Row</span>
                          <select value={sd.row} onChange={(e) => updateSd({ row: e.target.value })}>
                            <option value="">All rows</option>
                            {decRows.map((rn, rIdx) => (
                              <option key={rIdx} value={String(rIdx)}>
                                {rn}
                              </option>
                            ))}
                            {sd.row !== '' && Number(sd.row) >= decRows.length && (
                              <option value={sd.row}>Row {sd.row}</option>
                            )}
                          </select>
                        </label>
                      </div>
                      <div className="contracts-form-row three">
                        <label className="contracts-field">
                          <span>Class</span>
                          <select
                            value={sd.classFilter}
                            onChange={(e) => updateSd({ classFilter: e.target.value })}
                          >
                            {CLASS_OPTIONS.map(([val, lbl]) => (
                              <option key={val} value={val}>
                                {lbl}
                              </option>
                            ))}
                          </select>
                        </label>
                        <label className="contracts-field">
                          <span>Text Contains</span>
                          <input
                            value={sd.textContains}
                            onChange={(e) => updateSd({ textContains: e.target.value })}
                            placeholder="optional"
                          />
                        </label>
                        <label className="contracts-field">
                          <span>Burst Gap µs</span>
                          <input
                            className="mono"
                            value={sd.groupGapUs}
                            onChange={(e) => updateSd({ groupGapUs: e.target.value })}
                            placeholder="none"
                          />
                        </label>
                      </div>
                    </div>
                  )}

                  {sd.kindType === 'gpioEdge' && (
                    <div className="contracts-form-row">
                      <label className="contracts-field">
                        <span>Channel</span>
                        <select
                          value={sd.channel}
                          onChange={(e) => updateSd({ channel: Number(e.target.value) })}
                        >
                          {byIndex.map((c) => (
                            <option key={c.index} value={c.index}>
                              D{c.index} · {c.name}
                            </option>
                          ))}
                        </select>
                      </label>
                      <label className="contracts-field">
                        <span>Edge</span>
                        <select
                          value={sd.edge}
                          onChange={(e) => updateSd({ edge: e.target.value as EdgeKind })}
                        >
                          <option value="rising">Rising ↑</option>
                          <option value="falling">Falling ↓</option>
                          <option value="any">Any ↕</option>
                        </select>
                      </label>
                    </div>
                  )}

                  {sd.kindType === 'pwmDutyShift' && (
                    <div className="contracts-form-row">
                      <label className="contracts-field">
                        <span>PWM Decoder</span>
                        <select
                          value={sd.decoderId}
                          onChange={(e) => updateSd({ decoderId: Number(e.target.value) })}
                        >
                          {pwmSelect.missingLabel && (
                            <option value={sd.decoderId}>{pwmSelect.missingLabel}</option>
                          )}
                          {pwmSelect.emptyLabel && (
                            <option value={0}>{pwmSelect.emptyLabel}</option>
                          )}
                          {pwmSelect.options.map((d) => (
                            <option key={d.id} value={d.id}>
                              #{d.id} · {d.name}
                            </option>
                          ))}
                        </select>
                      </label>
                      <label className="contracts-field">
                        <span>Min Δ%</span>
                        <input
                          className="mono"
                          value={sd.minDeltaPct}
                          onChange={(e) => updateSd({ minDeltaPct: e.target.value })}
                        />
                      </label>
                    </div>
                  )}

                  {idx > 0 && (
                    <div className="contracts-form-row">
                      <label className="contracts-field">
                        <span>Hop Min Delay (µs)</span>
                        <input
                          className="mono"
                          value={sd.minDelayUs}
                          onChange={(e) => updateSd({ minDelayUs: e.target.value })}
                        />
                      </label>
                      <label className="contracts-field">
                        <span>Hop Max Delay (µs)</span>
                        <input
                          className="mono"
                          value={sd.maxDelayUs}
                          onChange={(e) => updateSd({ maxDelayUs: e.target.value })}
                        />
                      </label>
                    </div>
                  )}
                </div>
              )
            })}
          </div>

          {draftStages.length < 5 && (
            <button
              type="button"
              className="pill"
              onClick={() =>
                setDraftStages((prev) => [...prev, newStageDraft(prev.length, defaultDecId, byIndex.length)])
              }
            >
              <Plus size={10} /> Add Stage ({draftStages.length}/5)
            </button>
          )}

          {formError && <div className="contracts-form-err">{formError}</div>}

          <div className="contracts-form-btns">
            <button type="button" className="pill accent" data-testid="pipeline-save-btn" onClick={saveDraft}>
              Save
            </button>
            <button
              type="button"
              className="pill"
              onClick={() => {
                setFormError(null)
                setEditingMode(null)
              }}
            >
              Cancel
            </button>
          </div>
        </div>
      )}

      {!activeSpec ? (
        <div className="hint">
          Trace cross-protocol causality &amp; per-hop latency across buses (UART → I²C → SPI → PWM/GPIO). Click{' '}
          <b>Auto-Template</b> or <b>+ New Pipeline</b>.
        </div>
      ) : !report ? (
        <div className="hint">
          {status.samples === 0
            ? 'Capture or open a trace, then click Trace to stitch causal chains.'
            : status.decoding
              ? 'Waiting for active protocol decoders to finish…'
              : 'Click Trace to stitch causal chains across stages.'}
        </div>
      ) : (
        <div className="pipeline-scroll">
          <div className="diff-summary">
            <div className={`diff-card ${report.completeCount > 0 ? 'ok' : ''}`}>
              <span className="diff-card-label">Complete</span>
              <span className="diff-card-val mono">{report.completeCount}</span>
            </div>
            <div className={`diff-card ${report.stalledCount > 0 ? 'danger' : ''}`}>
              <span className="diff-card-label">Stalled</span>
              <span className="diff-card-val mono">{report.stalledCount}</span>
            </div>
            <div className={`diff-card ${report.clippedCount > 0 ? 'warn' : ''}`}>
              <span className="diff-card-label">Clipped</span>
              <span className="diff-card-val mono">{report.clippedCount}</span>
            </div>
            <div className={`diff-card ${report.bottleneckHopIndex !== null ? 'warn' : ''}`}>
              <span className="diff-card-label">Bottleneck</span>
              <span className="diff-card-val mono">
                {report.bottleneckHopIndex !== null ? `Hop ${report.bottleneckHopIndex}` : '—'}
              </span>
            </div>
          </div>

          <div className="diff-section-title">
            <span>Hop Latency Attribution</span>
            <span className="mono">{report.totalTriggers} triggers</span>
          </div>

          <div className="pipeline-hops" data-testid="pipeline-hop-stats">
            {report.hopStats.map((hop) => {
              const isBn = report.bottleneckHopIndex === hop.hopIndex
              const pct = Math.max(0, Math.min(100, hop.sharePct))
              return (
                <div key={hop.hopIndex} className={`pipeline-hop-card ${isBn ? 'bottleneck' : ''}`}>
                  <div className="pipeline-hop-head">
                    <span className="pipeline-hop-title">
                      H{hop.hopIndex}: {hop.fromLabel} → {hop.toLabel}
                    </span>
                    {isBn && (
                      <span className="badge warn" data-testid="pipeline-bottleneck-badge">
                        BOTTLENECK
                      </span>
                    )}
                  </div>
                  <div className="pipeline-hop-bar-row">
                    <div className="pipeline-hop-bar-track">
                      <div
                        className={`pipeline-hop-bar-fill ${isBn ? 'warn' : ''}`}
                        style={{ width: `${pct}%` }}
                      />
                    </div>
                    <span className="mono pipeline-hop-share">{pct.toFixed(0)}%</span>
                  </div>
                  <div className="pipeline-hop-metrics mono">
                    <span>Min {fmtUs(hop.minUs)}</span>
                    <span>P50 {fmtUs(hop.p50Us)}</span>
                    <span>P95 {fmtUs(hop.p95Us)}</span>
                    <span>P99 {fmtUs(hop.p99Us)}</span>
                    <span>Max {fmtUs(hop.maxUs)}</span>
                    <span className={hop.stalledHere > 0 ? 'c-fail' : 'muted'}>
                      Stall {hop.stalledHere}
                    </span>
                  </div>
                </div>
              )
            })}
          </div>

          <div className="pipeline-filter-row">
            <div className="contracts-scope-pills">
              {(
                [
                  ['all', `All (${report.traces.length})`],
                  ['complete', `Complete (${report.completeCount})`],
                  ['stalled', `Stalled (${report.stalledCount})`],
                  ['clipped', `Clipped (${report.clippedCount})`]
                ] as const
              ).map(([key, lbl]) => (
                <button
                  key={key}
                  type="button"
                  className={`f-pill ${pipeline.statusFilter === key ? 'on' : ''}`}
                  data-testid={`pipeline-filter-${key}`}
                  onClick={() => setPipelineStatusFilter(key)}
                >
                  {lbl}
                </button>
              ))}
            </div>
          </div>

          <div className="pipeline-traces" data-testid="pipeline-traces-list">
            {filteredTraces.length === 0 ? (
              <div className="hint">No traces match this filter.</div>
            ) : (
              filteredTraces.map((tr) => {
                const active = pipeline.selectedTraceId === tr.id
                const t0 = tr.events[0]
                const ts = t0 && rate > 0 ? fmtTime((t0.startSample - origin) / rate, 6) : `#${tr.id}`
                const statusText =
                  tr.status === 'complete'
                    ? 'Complete'
                    : tr.status === 'stalled'
                      ? `Stalled @ H${tr.stalledAtHop ?? 0}`
                      : 'Clipped'
                return (
                  <div
                    key={tr.id}
                    className={`pipeline-trace-item ${active ? 'on' : ''}`}
                    data-testid="pipeline-trace-item"
                    onClick={() => selectCausalTrace(tr)}
                  >
                    <div className="pipeline-trace-top">
                      <span className={`badge ${statusBadgeCls(tr.status)}`}>{statusText}</span>
                      <span className="mono muted">{ts}</span>
                      <span className="mono pipeline-trace-total">{fmtUs(tr.totalUs)}</span>
                    </div>
                    <div className="pipeline-trace-chips mono">
                      {tr.events.map((ev, idx) => (
                        <span key={idx} className="pipeline-chip">
                          {ev.deltaFromPrevUs !== null && (
                            <span className="pipeline-chip-dt">+{fmtUs(ev.deltaFromPrevUs)} → </span>
                          )}
                          <span>{ev.summary || `S${ev.stageIndex}`}</span>
                        </span>
                      ))}
                    </div>
                  </div>
                )
              })
            )}
            {report.truncated && (
              <div className="hint" style={{ fontSize: 10 }}>
                Showing first {report.traces.length} of {report.totalTriggers} triggers.
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  )
}
