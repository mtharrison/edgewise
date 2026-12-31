import { useEffect, useMemo, useRef, useState } from 'react'
import { Command, Search } from 'lucide-react'
import { bridge } from '../api'
import {
  addBookmark,
  addDecoder,
  clearCapture,
  clearMarkers,
  clearReference,
  copyDiagnosticReport,
  exportDecoded,
  fit,
  jumpToTrigger,
  loadReferenceFile,
  openFile,
  openIssueReportModal,
  pageBy,
  pinReference,
  reopenSimPicker,
  resetSettings,
  resetTrackOrder,
  runAutoDetect,
  runCaptureDiff,
  runPipelineTrace,
  runTimingContracts,
  saveFile,
  setDecoderPlacement,
  setGlitchFilter,
  showAllChannels,
  stepSegment,
  suggestContractsFromDecoders,
  suggestPipelinesFromContext,
  toast,
  toggleCapture,
  toggleReverseChannels
} from '../actions'
import { get, set, setTheme, useStore } from '../store'
import { NATIVE_LOGIC_DECODERS } from '../types'

interface PaletteItem {
  id: string
  category: string
  title: string
  hint?: string
  run: () => void
}

export function CommandPalette() {
  const open = useStore((s) => s.paletteOpen)
  const [query, setQuery] = useState('')
  const [selected, setSelected] = useState(0)
  const inputRef = useRef<HTMLInputElement>(null)

  const items = useMemo<PaletteItem[]>(
    () => [
      { id: 'auto-detect', category: 'Signal Intelligence', title: 'Auto-Detect Signals & Protocols', hint: '⌘⇧A', run: () => runAutoDetect() },
      { id: 'copy-report', category: 'Signal Intelligence', title: 'Copy Diagnostic Report (Markdown)', hint: '⌘⇧C', run: () => copyDiagnosticReport() },
      {
        id: 'report-issue',
        category: 'Help & Diagnostics',
        title: 'Report Issue on GitHub (with debug log)…',
        run: () => openIssueReportModal()
      },
      { id: 'tab-stats', category: 'Inspector', title: 'Open Per-Channel Range Statistics', run: () => set({ inspectorTab: 'stats' }) },
      { id: 'tab-anomalies', category: 'Inspector', title: 'Open Issues & Anomaly Hunter', run: () => set({ inspectorTab: 'anomalies' }) },
      { id: 'tab-diff', category: 'Inspector', title: 'Open Capture Diff (Golden vs. Suspect)', run: () => set({ inspectorTab: 'diff' }) },
      {
        id: 'diff-pin',
        category: 'Capture Diff',
        title: 'Pin Current Capture as Golden Reference',
        run: () => {
          set({ inspectorTab: 'diff' })
          void pinReference()
        }
      },
      {
        id: 'diff-load',
        category: 'Capture Diff',
        title: 'Load Reference File (.sr / .fst / .vcd / .ghw) for Diff…',
        run: () => {
          set({ inspectorTab: 'diff' })
          void loadReferenceFile()
        }
      },
      { id: 'diff-clear', category: 'Capture Diff', title: 'Clear Golden Reference', run: () => void clearReference() },
      {
        id: 'diff-toggle-ghost',
        category: 'Capture Diff',
        title: 'Toggle Ghost Reference Waveform Overlay',
        run: () => set({ diff: { ...get().diff, ghostOverlay: !get().diff.ghostOverlay } })
      },
      {
        id: 'diff-run',
        category: 'Capture Diff',
        title: 'Recompute Capture Diff',
        run: () => {
          set({ inspectorTab: 'diff' })
          void runCaptureDiff()
        }
      },
      {
        id: 'contracts-open',
        category: 'Timing Contracts',
        title: 'Timing Contracts: Open Contracts Tab',
        run: () => set({ inspectorTab: 'contracts' })
      },
      {
        id: 'contracts-suggest',
        category: 'Timing Contracts',
        title: 'Timing Contracts: Auto-Suggest from Decoders',
        run: () => {
          set({ inspectorTab: 'contracts' })
          void suggestContractsFromDecoders()
        }
      },
      {
        id: 'contracts-run',
        category: 'Timing Contracts',
        title: 'Timing Contracts: Run All Contracts',
        run: () => {
          set({ inspectorTab: 'contracts' })
          void runTimingContracts()
        }
      },
      {
        id: 'pipeline-open',
        category: 'Bus Pipeline Tracer',
        title: 'Bus Pipeline Tracer: Open Pipeline Tab',
        run: () => set({ inspectorTab: 'pipeline' })
      },
      {
        id: 'pipeline-suggest',
        category: 'Bus Pipeline Tracer',
        title: 'Bus Pipeline Tracer: Auto-Template from Active Buses',
        run: () => {
          set({ inspectorTab: 'pipeline' })
          void suggestPipelinesFromContext()
        }
      },
      {
        id: 'pipeline-run',
        category: 'Bus Pipeline Tracer',
        title: 'Bus Pipeline Tracer: Trace Active Pipeline',
        run: () => {
          set({ inspectorTab: 'pipeline' })
          void runPipelineTrace()
        }
      },
      {
        id: 'add-bookmark',
        category: 'Inspector',
        title: 'Add Named Marker at Cursor',
        hint: 'M',
        run: () => {
          const { hover, view, plotWidth } = get()
          addBookmark(hover?.sample ?? view.start + (view.spp * plotWidth) / 2)
          set({ inspectorTab: 'timing' })
        }
      },
      { id: 'packets-view', category: 'Decoded Data', title: 'Switch to Packets / Segments Inspector', run: () => set({ table: { ...get().table, mode: 'packets' } }) },
      { id: 'packet-prev', category: 'Decoded Data', title: 'Previous Packet / Segment', hint: '{', run: () => void stepSegment(-1) },
      { id: 'packet-next', category: 'Decoded Data', title: 'Next Packet / Segment', hint: '}', run: () => void stepSegment(1) },
      { id: 'term-view', category: 'Decoded Data', title: 'Switch to Live Serial Terminal View', run: () => set({ table: { ...get().table, mode: 'terminal' } }) },
      { id: 'table-view', category: 'Decoded Data', title: 'Switch to Decoded Data Table View', run: () => set({ table: { ...get().table, mode: 'table' } }) },
      ...NATIVE_LOGIC_DECODERS.map((m) => ({
        id: `add-${m.kind}`,
        category: 'Analyzers',
        title: `Add ${m.name} Analyzer`,
        hint: m.desc,
        run: () => addDecoder(m.kind)
      })),
      { id: 'gf-off', category: 'Glitch Filter', title: 'Glitch Filter: Off (Raw Signal)', run: () => setGlitchFilter(0) },
      { id: 'gf-2', category: 'Glitch Filter', title: 'Glitch Filter: Suppress < 2 samples', run: () => setGlitchFilter(2) },
      { id: 'gf-3', category: 'Glitch Filter', title: 'Glitch Filter: Suppress < 3 samples', run: () => setGlitchFilter(3) },
      { id: 'gf-5', category: 'Glitch Filter', title: 'Glitch Filter: Suppress < 5 samples', run: () => setGlitchFilter(5) },
      { id: 'export-csv', category: 'Export', title: 'Export Decoded Data as CSV…', run: () => exportDecoded('csv', null) },
      { id: 'export-json', category: 'Export', title: 'Export Decoded Data as JSON…', run: () => exportDecoded('json', null) },
      { id: 'export-vcd', category: 'Export', title: 'Export Waveform as VCD…', hint: '⌘E', run: () => saveFile('vcd') },
      { id: 'save-sr', category: 'File', title: 'Save sigrok Session (.sr)…', hint: '⌘S', run: () => saveFile('sr') },
      { id: 'open-file', category: 'File', title: 'Open Capture or Simulation (.sr / .fst / .vcd / .ghw)…', hint: '⌘O', run: () => openFile() },
      {
        id: 'pick-sim-signals',
        category: 'Simulation',
        title: 'Pick Simulation Signals ($scope Hierarchy)…',
        run: () => {
          if (!get().simMeta) toast('Open a .fst, .vcd, or .ghw simulation file first')
          else void reopenSimPicker()
        }
      },
      { id: 'capture-toggle', category: 'Capture', title: 'Start / Stop Capture', hint: 'Space', run: () => toggleCapture() },
      ...(!bridge.readOnly
        ? [
            {
              id: 'connect-serial',
              category: 'Capture',
              title: 'Connect Serial Device (OLS / SUMP)…',
              run: () => set({ serialConnectOpen: true })
            }
          ]
        : []),
      { id: 'fit', category: 'View', title: 'Zoom to Fit Capture', hint: 'F', run: () => { set({ follow: false }); fit() } },
      { id: 'page-left', category: 'View', title: 'Page Left (Previous Viewport)', hint: 'PgUp / ⇧←', run: () => pageBy(-1) },
      { id: 'page-right', category: 'View', title: 'Page Right (Next Viewport)', hint: 'PgDn / ⇧→', run: () => pageBy(1) },
      {
        id: 'jump-trigger',
        category: 'View',
        title: 'Center on Trigger Point',
        hint: 'T',
        run: () => {
          if (!jumpToTrigger()) toast('No trigger in current capture')
        }
      },
      {
        id: 'marquee-zoom',
        category: 'View',
        title: 'Box / Marquee Zoom (Drag on Waveform)',
        hint: '⇧Drag / Right-Drag',
        run: () => toast('Drag on the waveform with Shift or Right-Click to zoom to a span')
      },
      { id: 'show-all-ch', category: 'Channels', title: 'Show All Hidden Channels', run: () => showAllChannels() },
      { id: 'decodes-above', category: 'Layout', title: 'Place Decoder Rows Above Signals', run: () => setDecoderPlacement('above') },
      { id: 'decodes-below', category: 'Layout', title: 'Place Decoder Rows Below Signals', run: () => setDecoderPlacement('below') },
      { id: 'reverse-channels', category: 'Layout', title: 'Toggle Bottom-Up Channel Order', run: () => toggleReverseChannels() },
      { id: 'reset-track-order', category: 'Layout', title: 'Reset Custom Track Row Order', run: () => resetTrackOrder() },
      { id: 'clear-markers', category: 'Timing', title: 'Clear All Markers', hint: 'Esc', run: () => clearMarkers() },
      { id: 'theme-dark', category: 'Appearance', title: 'Theme: Dark', run: () => setTheme('dark') },
      { id: 'theme-light', category: 'Appearance', title: 'Theme: Light', run: () => setTheme('light') },
      { id: 'theme-system', category: 'Appearance', title: 'Theme: System (Follow OS)', run: () => setTheme('system') },
      { id: 'clear-cap', category: 'Capture', title: 'Clear Capture…', run: () => clearCapture() },
      { id: 'scripts', category: 'Decode', title: 'Custom Decoders & Scripts…', run: () => set({ scriptsOpen: true }) },
      { id: 'reset', category: 'Capture', title: 'Reset Capture Settings', run: () => resetSettings() }
    ],
    []
  )

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return items
    return items.filter(
      (i) => i.title.toLowerCase().includes(q) || i.category.toLowerCase().includes(q) || i.hint?.toLowerCase().includes(q)
    )
  }, [items, query])

  useEffect(() => {
    if (open) {
      setQuery('')
      setSelected(0)
      requestAnimationFrame(() => inputRef.current?.focus())
    }
  }, [open])

  useEffect(() => {
    setSelected(0)
  }, [query])

  if (!open) return null

  const close = () => set({ paletteOpen: false })
  const exec = (item: PaletteItem) => {
    close()
    item.run()
  }

  return (
    <div className="palette-backdrop" onMouseDown={close}>
      <div className="palette" onMouseDown={(e) => e.stopPropagation()}>
        <div className="palette-input-row">
          <Search size={14} className="muted" />
          <input
            ref={inputRef}
            className="palette-input"
            placeholder="Type a command, analyzer or action…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Escape') {
                e.preventDefault()
                close()
              } else if (e.key === 'ArrowDown') {
                e.preventDefault()
                setSelected((s) => Math.min(filtered.length - 1, s + 1))
              } else if (e.key === 'ArrowUp') {
                e.preventDefault()
                setSelected((s) => Math.max(0, s - 1))
              } else if (e.key === 'Enter' && filtered[selected]) {
                e.preventDefault()
                exec(filtered[selected])
              }
            }}
          />
          <kbd>Esc</kbd>
        </div>
        <div className="palette-list">
          {filtered.length === 0 ? (
            <div className="hint" style={{ padding: 14 }}>
              No matching commands.
            </div>
          ) : (
            filtered.map((item, idx) => (
              <button
                key={item.id}
                className={`palette-item ${idx === selected ? 'on' : ''}`}
                onMouseEnter={() => setSelected(idx)}
                onClick={() => exec(item)}
              >
                <span className="palette-cat">{item.category}</span>
                <span className="palette-title">{item.title}</span>
                {item.hint && <span className="palette-hint">{item.hint}</span>}
              </button>
            ))
          )}
        </div>
        <div className="palette-foot">
          <Command size={11} />
          <span>Enter to run · ↑↓ to navigate</span>
        </div>
      </div>
    </div>
  )
}
