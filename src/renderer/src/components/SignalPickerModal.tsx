import { useEffect, useMemo, useState } from 'react'
import { Check, ChevronDown, ChevronRight, Cpu, FolderTree, Search, X } from 'lucide-react'
import { closeSimPicker, loadSimSelection } from '../actions'
import { useStore } from '../store'
import type { SimScopeNode, SimSignalInfo } from '../types'

const MAX_SCALAR_CHANNELS = 64

type FilterKind = 'all' | 'scalar' | 'bus'

function collectAllSignals(scopes: SimScopeNode[], rootSignals: SimSignalInfo[]): SimSignalInfo[] {
  const out: SimSignalInfo[] = [...rootSignals]
  const walk = (node: SimScopeNode) => {
    out.push(...node.signals)
    for (const child of node.scopes) walk(child)
  }
  for (const s of scopes) walk(s)
  return out
}

function collectScopeSignals(node: SimScopeNode): SimSignalInfo[] {
  const out: SimSignalInfo[] = [...node.signals]
  for (const child of node.scopes) out.push(...collectScopeSignals(child))
  return out
}

function collectInitialExpanded(scopes: SimScopeNode[]): Set<string> {
  const expanded = new Set<string>()
  const walk = (node: SimScopeNode, depth: number) => {
    if (depth < 2) expanded.add(node.fullName)
    for (const child of node.scopes) walk(child, depth + 1)
  }
  for (const s of scopes) walk(s, 0)
  return expanded
}

function formatWidthBadge(sig: SimSignalInfo): string {
  if (sig.width <= 1) return '1b'
  if (sig.msb !== null && sig.lsb !== null) return `[${sig.msb}:${sig.lsb}]`
  return `${sig.width}b`
}

function matchesSignal(sig: SimSignalInfo, q: string, filter: FilterKind, refMode: boolean): boolean {
  if (refMode && sig.width > 1) return false
  if (filter === 'scalar' && sig.width > 1) return false
  if (filter === 'bus' && sig.width <= 1) return false
  if (!q) return true
  const hay = `${sig.fullName} ${sig.name} ${sig.scope.join('.')}`.toLowerCase()
  return q
    .split(/\s+/)
    .filter(Boolean)
    .every((tok) => hay.includes(tok))
}

function filterScopeNode(node: SimScopeNode, q: string, filter: FilterKind, refMode: boolean): SimScopeNode | null {
  const signals = node.signals.filter((s) => matchesSignal(s, q, filter, refMode))
  const scopes = node.scopes
    .map((c) => filterScopeNode(c, q, filter, refMode))
    .filter((c): c is SimScopeNode => c !== null)
  if (signals.length === 0 && scopes.length === 0) return null
  return { ...node, signals, scopes }
}

export function SignalPickerModal() {
  const picker = useStore((s) => s.simPicker)
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState<FilterKind>('all')
  const [selected, setSelected] = useState<Set<number>>(() => new Set())
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set())
  const [loading, setLoading] = useState(false)

  useEffect(() => {
    if (!picker) return
    setQuery('')
    setFilter(picker.mode === 'reference' ? 'scalar' : 'all')
    setLoading(false)
    const all = collectAllSignals(picker.inspect.rootScopes, picker.inspect.rootSignals)
    const byIdx = new Map(all.map((s) => [s.varIndex, s]))
    const init = picker.initialSelection.filter((id) => {
      const info = byIdx.get(id)
      if (!info) return false
      return picker.mode === 'reference' ? info.width === 1 : true
    })
    setSelected(new Set(init))
    setExpanded(collectInitialExpanded(picker.inspect.rootScopes))
  }, [picker])

  useEffect(() => {
    if (!picker) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !loading) {
        e.preventDefault()
        closeSimPicker()
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [picker, loading])

  const allSignals = useMemo(
    () => (picker ? collectAllSignals(picker.inspect.rootScopes, picker.inspect.rootSignals) : []),
    [picker]
  )
  const signalByVar = useMemo(() => new Map(allSignals.map((s) => [s.varIndex, s])), [allSignals])

  const { selectedScalars, selectedBuses } = useMemo(() => {
    let sc = 0
    let bu = 0
    for (const id of selected) {
      const info = signalByVar.get(id)
      if (!info) continue
      if (info.width <= 1) sc++
      else bu++
    }
    return { selectedScalars: sc, selectedBuses: bu }
  }, [selected, signalByVar])

  const q = query.trim().toLowerCase()
  const refMode = picker?.mode === 'reference'

  const filteredRootSignals = useMemo(
    () => (picker ? picker.inspect.rootSignals.filter((s) => matchesSignal(s, q, filter, refMode)) : []),
    [picker, q, filter, refMode]
  )

  const filteredScopes = useMemo(
    () =>
      picker
        ? picker.inspect.rootScopes
            .map((s) => filterScopeNode(s, q, filter, refMode))
            .filter((s): s is SimScopeNode => s !== null)
        : [],
    [picker, q, filter, refMode]
  )

  if (!picker) return null
  const { inspect, mode } = picker
  const filename = inspect.path.split(/[\\/]/).pop() ?? inspect.path

  const toggleSignal = (sig: SimSignalInfo) => {
    setSelected((prev) => {
      const next = new Set(prev)
      if (next.has(sig.varIndex)) {
        next.delete(sig.varIndex)
        return next
      }
      if (sig.width <= 1 && selectedScalars >= MAX_SCALAR_CHANNELS) return prev
      next.add(sig.varIndex)
      return next
    })
  }

  const toggleScopeAll = (node: SimScopeNode) => {
    const scopeSigs = collectScopeSignals(node).filter((s) => (refMode ? s.width === 1 : true))
    const allChosen = scopeSigs.length > 0 && scopeSigs.every((s) => selected.has(s.varIndex))
    setSelected((prev) => {
      const next = new Set(prev)
      if (allChosen) {
        for (const s of scopeSigs) next.delete(s.varIndex)
      } else {
        let scalarCount = 0
        for (const id of next) {
          const info = signalByVar.get(id)
          if (info && info.width <= 1) scalarCount++
        }
        for (const s of scopeSigs) {
          if (next.has(s.varIndex)) continue
          if (s.width <= 1) {
            if (scalarCount >= MAX_SCALAR_CHANNELS) continue
            scalarCount++
          }
          next.add(s.varIndex)
        }
      }
      return next
    })
  }

  const toggleExpand = (fullName: string) => {
    setExpanded((prev) => {
      const next = new Set(prev)
      if (next.has(fullName)) next.delete(fullName)
      else next.add(fullName)
      return next
    })
  }

  const applyDefaults = () => {
    const def = inspect.defaultSelection.filter((id) => {
      const info = signalByVar.get(id)
      if (!info) return false
      return refMode ? info.width === 1 : true
    })
    setSelected(new Set(def))
  }

  const handleLoad = async () => {
    if (selected.size === 0 || loading) return
    setLoading(true)
    // Preserve declaration order from the simulation hierarchy.
    const ordered = allSignals.filter((s) => selected.has(s.varIndex)).map((s) => s.varIndex)
    try {
      await loadSimSelection(inspect.path, ordered, mode)
    } finally {
      setLoading(false)
    }
  }

  const renderSignalRow = (sig: SimSignalInfo, depth: number) => {
    const checked = selected.has(sig.varIndex)
    const disabled = !checked && sig.width <= 1 && selectedScalars >= MAX_SCALAR_CHANNELS
    return (
      <label
        key={sig.varIndex}
        className={`sim-sig-row ${checked ? 'checked' : ''} ${disabled ? 'disabled' : ''}`}
        style={{ paddingLeft: 14 + depth * 16 }}
        data-testid={`sim-sig-${sig.varIndex}`}
        title={disabled ? `Maximum ${MAX_SCALAR_CHANNELS} 1-bit scalar channels reached` : sig.fullName}
      >
        <input
          type="checkbox"
          checked={checked}
          disabled={disabled}
          onChange={() => toggleSignal(sig)}
        />
        <span className={`sim-width-badge ${sig.width > 1 ? 'bus' : 'pin'}`}>{formatWidthBadge(sig)}</span>
        <span className="sim-sig-name mono">{sig.name}</span>
        {q && sig.scope.length > 0 && <span className="sim-sig-scope mono muted">{sig.scope.join('.')}</span>}
        <span className="sim-sig-type muted">{sig.varType}</span>
      </label>
    )
  }

  const renderScope = (node: SimScopeNode, depth: number) => {
    const isOpen = Boolean(q) || expanded.has(node.fullName)
    const totalInScope = collectScopeSignals(node).length
    const chosenInScope = collectScopeSignals(node).filter((s) => selected.has(s.varIndex)).length
    return (
      <div key={node.fullName || node.name} className="sim-scope">
        <div className="sim-scope-row" style={{ paddingLeft: 8 + depth * 16 }}>
          <button type="button" className="sim-scope-toggle" onClick={() => toggleExpand(node.fullName)}>
            {isOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
            <FolderTree size={12} className="muted" />
            <span className="sim-scope-name mono">{node.name}</span>
            <span className="sim-scope-count muted">
              {chosenInScope > 0 ? `${chosenInScope}/${totalInScope}` : totalInScope}
            </span>
          </button>
          <button
            type="button"
            className="sim-scope-pick"
            onClick={() => toggleScopeAll(node)}
            title={`Toggle all signals in ${node.fullName}`}
          >
            {chosenInScope === totalInScope && totalInScope > 0 ? 'Clear' : 'Select'}
          </button>
        </div>
        {isOpen && (
          <div className="sim-scope-children">
            {node.signals.map((sig) => renderSignalRow(sig, depth + 1))}
            {node.scopes.map((child) => renderScope(child, depth + 1))}
          </div>
        )}
      </div>
    )
  }

  const totalSelected = selectedScalars + selectedBuses

  return (
    <div
      className="palette-backdrop sim-picker-backdrop"
      onMouseDown={(e) => e.target === e.currentTarget && !loading && closeSimPicker()}
    >
      <div
        className="sim-picker"
        role="dialog"
        aria-modal="true"
        aria-label="Select Simulation Signals"
        data-testid="signal-picker-modal"
      >
        <div className="sim-picker-head">
          <div className="sim-picker-title-row">
            <Cpu size={16} className="accent-icon" />
            <div>
              <div className="sim-picker-title">
                {mode === 'reference' ? 'Select Golden Reference Signals' : 'Select Simulation Signals'}
              </div>
              <div className="sim-picker-sub mono">
                <span>{filename}</span>
                <span className="sim-fmt-badge">{inspect.format.toUpperCase()}</span>
                {inspect.timescale && <span className="muted">{inspect.timescale}</span>}
                <span className="muted">
                  {inspect.scalarCount} pins · {inspect.busCount} buses
                </span>
              </div>
            </div>
          </div>
          <button
            type="button"
            className="icon-btn"
            onClick={closeSimPicker}
            disabled={loading}
            aria-label="Close signal picker"
          >
            <X size={15} />
          </button>
        </div>

        {refMode && (
          <div className="sim-picker-note">
            Golden Reference compares 1-bit scalar simulation pins against your hardware capture by matching signal
            names.
          </div>
        )}

        <div className="sim-picker-toolbar">
          <div className="sim-picker-search">
            <Search size={13} className="muted" />
            <input
              autoFocus
              data-testid="signal-picker-search"
              placeholder="Search signals or $scope paths…"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
            {query && (
              <button type="button" className="icon-btn" onClick={() => setQuery('')} aria-label="Clear search">
                <X size={12} />
              </button>
            )}
          </div>
          {!refMode && (
            <div className="sim-picker-seg" role="group" aria-label="Filter signal type">
              <button type="button" className={filter === 'all' ? 'on' : ''} onClick={() => setFilter('all')}>
                All
              </button>
              <button type="button" className={filter === 'scalar' ? 'on' : ''} onClick={() => setFilter('scalar')}>
                1-bit
              </button>
              <button type="button" className={filter === 'bus' ? 'on' : ''} onClick={() => setFilter('bus')}>
                Buses
              </button>
            </div>
          )}
          <button type="button" className="pill" onClick={applyDefaults}>
            Smart Defaults
          </button>
          <button type="button" className="pill" onClick={() => setSelected(new Set())}>
            Clear
          </button>
        </div>

        <div className="sim-picker-tree" data-testid="signal-picker-tree">
          {filteredRootSignals.map((sig) => renderSignalRow(sig, 0))}
          {filteredScopes.map((scope) => renderScope(scope, 0))}
          {filteredRootSignals.length === 0 && filteredScopes.length === 0 && (
            <div className="sim-picker-empty muted">No matching signals found.</div>
          )}
        </div>

        <div className="sim-picker-foot">
          <div className="sim-picker-summary mono" data-testid="signal-picker-summary">
            Selected: <b>{selectedScalars}</b>/{MAX_SCALAR_CHANNELS} pins
            {!refMode && (
              <>
                {' '}
                · <b>{selectedBuses}</b> {selectedBuses === 1 ? 'bus' : 'buses'}
              </>
            )}
          </div>
          <div className="sim-picker-actions">
            <button type="button" className="pill" onClick={closeSimPicker} disabled={loading}>
              Cancel
            </button>
            <button
              type="button"
              className="pill accent"
              data-testid="signal-picker-load"
              disabled={totalSelected === 0 || loading}
              onClick={handleLoad}
            >
              <Check size={12} />
              {loading
                ? 'Loading…'
                : mode === 'reference'
                  ? `Load ${selectedScalars} Reference ${selectedScalars === 1 ? 'Pin' : 'Pins'}`
                  : `Load ${totalSelected} ${totalSelected === 1 ? 'Signal' : 'Signals'}`}
            </button>
          </div>
        </div>
      </div>
    </div>
  )
}
