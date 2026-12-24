import { useEffect, useMemo, useRef, useState } from 'react'
import {
  AlertTriangle,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Code2,
  Download,
  Eye,
  EyeOff,
  FileCode2,
  FolderOpen,
  Layers,
  Pencil,
  Plus,
  RefreshCw,
  ScanSearch,
  Search,
  Terminal,
  Table2,
  Trash2,
  Wand2,
  X
} from 'lucide-react'
import { bridge, engine } from '../api'
import {
  addDecoder,
  addMarker,
  addNativeStackedDecoder,
  addSigrokDecoder,
  addStackedDecoder,
  applyAllDetected,
  applyDetectedProtocol,
  autoDetectUartBaud,
  centerOn,
  chooseSigrokDecodersDir,
  clearMarkers,
  contractsInputKey,
  DECODER_NAMES,
  diffInputKey,
  exportDecoded,
  frameSpan,
  glideToSample,
  hardwareChannelNames,
  isBusy,
  pipelineInputKey,
  refreshSigrokDecoders,
  removeDecoder,
  removeMarker,
  renameMarker,
  runAutoDetect,
  runCaptureDiff,
  runPipelineTrace,
  runTimingContracts,
  setMarkerRange,
  toggleDecoderVisible,
  updateDecoder
} from '../actions'
import { ContractsPanel } from './ContractsPanel'
import { DiffPanel } from './DiffPanel'
import { PacketInspector } from './PacketInspector'
import { PipelinePanel } from './PipelinePanel'
import { CUSTOM_DECODER_TEMPLATES, type CustomDecoderTemplate } from '../customDecoderTemplates'
import { fmtCount, fmtFreq, fmtTime } from '../format'
import { computeConsecutiveDeltas, computePairDelta, resolveMarkerRange, sortMarkersBySample } from '../markers'
import { get, set, useStore, type InspectorTab } from '../store'
import {
  compatibleNativeStackedDecoders,
  compatibleStackedDecoders,
  decoderOutputs,
  isSigrokConfig,
  isStackedConfig,
  NATIVE_DECODERS_BY_KIND,
  NATIVE_LOGIC_DECODERS,
  type Anomaly,
  type ChannelStats,
  type ClassFilter,
  type DecoderInst,
  type IndexedAnnotation,
  type SigrokDecoderInfo,
  type TerminalLine
} from '../types'

const HEX_COLOR_RE = /^#([0-9A-Fa-f]{6})/

export function RightPanel() {
  return (
    <aside className="right">
      <Analyzers />
      <Inspector />
      <DataTable />
    </aside>
  )
}

function Section({ title, extra, children, grow }: { title: string; extra?: React.ReactNode; children: React.ReactNode; grow?: boolean }) {
  return (
    <section className={`section ${grow ? 'grow' : ''}`}>
      <div className="section-head">
        <span>{title}</span>
        {extra}
      </div>
      {children}
    </section>
  )
}

function Analyzers() {
  const decoders = useStore((s) => s.decoders)
  const samples = useStore((s) => s.status.samples)
  const autoDetect = useStore((s) => s.autoDetect)
  const detecting = useStore((s) => s.detecting)
  const sigrokHost = useStore((s) => s.sigrokHost)
  const [moreOpen, setMoreOpen] = useState(false)
  const [searchQuery, setSearchQuery] = useState('')
  const moreRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    if (!moreOpen) return
    if (!bridge.readOnly && sigrokHost.decoders.length === 0 && !sigrokHost.error) {
      void refreshSigrokDecoders(false)
    }
    const close = (e: MouseEvent) => !moreRef.current?.contains(e.target as Node) && setMoreOpen(false)
    window.addEventListener('mousedown', close)
    return () => window.removeEventListener('mousedown', close)
  }, [moreOpen])

  const q = searchQuery.trim().toLowerCase()
  const filteredNative = useMemo(
    () =>
      NATIVE_LOGIC_DECODERS.filter((m) => {
        if (!q) return true
        return m.kind.includes(q) || m.name.toLowerCase().includes(q) || m.desc.toLowerCase().includes(q)
      }),
    [q]
  )
  const logicSigrok = useMemo(
    () => sigrokHost.decoders.filter((d) => d.inputs.includes('logic')),
    [sigrokHost.decoders]
  )
  const filteredSigrok = useMemo(
    () =>
      logicSigrok.filter((d) => {
        if (!q) return true
        return (
          d.id.toLowerCase().includes(q) ||
          d.name.toLowerCase().includes(q) ||
          d.longname.toLowerCase().includes(q) ||
          d.desc.toLowerCase().includes(q) ||
          d.tags.some((t) => t.toLowerCase().includes(q))
        )
      }),
    [logicSigrok, q]
  )
  const filteredCustomTemplates = useMemo(
    () =>
      CUSTOM_DECODER_TEMPLATES.filter((t) => {
        if (!q) return true
        return (
          t.id.toLowerCase().includes(q) ||
          t.name.toLowerCase().includes(q) ||
          t.shortLabel.toLowerCase().includes(q) ||
          t.desc.toLowerCase().includes(q) ||
          'custom'.includes(q) ||
          'javascript'.includes(q) ||
          'js'.includes(q)
        )
      }),
    [q]
  )

  const openCustomTemplate = (tpl: CustomDecoderTemplate) => {
    const firstParent = tpl.input === 'stacked' ? decoders[0]?.id : undefined
    set({
      customDecoderDraft: {
        source: tpl.source,
        filename: `${tpl.id}.js`,
        channels: tpl.defaultChannels,
        parentId: firstParent !== undefined ? String(firstParent) : '',
        decoderId: null,
        autoRun: false
      },
      scriptsOpen: true
    })
    setMoreOpen(false)
    setSearchQuery('')
  }

  const loadLocalCustomJs = async () => {
    setMoreOpen(false)
    setSearchQuery('')
    const picked = await bridge.pluginsChooseDecoderFile?.()
    if (!picked) return
    set({
      customDecoderDraft: {
        source: picked.source,
        filename: picked.path,
        channels: '0',
        parentId: '',
        decoderId: null,
        autoRun: true
      },
      scriptsOpen: true
    })
  }

  return (
    <Section
      title="Analyzers"
      extra={
        <div className="add-row" ref={moreRef}>
          <button
            className="pill accent"
            onClick={runAutoDetect}
            disabled={samples === 0 || detecting}
            title="Automatically detect signals, baud rates and protocols (⌘⇧A)"
          >
            <ScanSearch size={11} className={detecting ? 'spin' : undefined} />
            {detecting ? 'Scanning…' : 'Auto'}
          </button>
          {(['uart', 'i2c', 'spi'] as const).map((k) => (
            <button key={k} className="pill" onClick={() => addDecoder(k)}>
              <Plus size={11} />
              {DECODER_NAMES[k]}
            </button>
          ))}
          <button
            className="pill"
            data-testid="analyzers-more-btn"
            onClick={() => {
              setMoreOpen(!moreOpen)
              if (moreOpen) setSearchQuery('')
            }}
            title={
              bridge.readOnly
                ? 'Browse native & custom JS protocol analyzers'
                : 'Browse native & sigrok protocol analyzers'
            }
          >
            <Plus size={10} />
            More
          </button>
          {moreOpen && (
            <div className="popover analyzer-menu" data-testid="analyzer-browser">
              <div className="popover-title">Add protocol analyzer</div>
              <div className="analyzer-search">
                <Search size={12} />
                <input
                  type="text"
                  autoFocus
                  data-testid="analyzer-search"
                  placeholder={
                    bridge.readOnly ? 'Search native & custom JS decoders…' : 'Search native & sigrok decoders…'
                  }
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                />
                {searchQuery && (
                  <button type="button" className="icon-btn" onClick={() => setSearchQuery('')}>
                    <X size={11} />
                  </button>
                )}
              </div>
              <div className="analyzer-list">
                {filteredNative.length > 0 && (
                  <>
                    <div className="analyzer-group-head">
                      <span>Native (Rust)</span>
                      <span className="muted">{filteredNative.length}</span>
                    </div>
                    {filteredNative.map((m) => (
                      <button
                        key={m.kind}
                        className="analyzer-opt"
                        onClick={() => {
                          addDecoder(m.kind)
                          setMoreOpen(false)
                          setSearchQuery('')
                        }}
                      >
                        <span className="analyzer-opt-name">{m.name}</span>
                        <span className="analyzer-opt-desc">{m.desc}</span>
                      </button>
                    ))}
                  </>
                )}

                {bridge.readOnly && (
                  <div data-testid="web-custom-decoders-section">
                    <div className="analyzer-group-head sigrok">
                      <span className="custom-group-title">
                        Custom JS
                        <span className="analyzer-badge mit">MIT</span>
                      </span>
                      <div className="analyzer-group-actions">
                        <button
                          type="button"
                          className="link"
                          data-testid="web-load-custom-js-btn"
                          title="Load a local .js custom protocol decoder (API v1)"
                          onClick={() => void loadLocalCustomJs()}
                        >
                          <FolderOpen size={11} /> Load .js…
                        </button>
                        <button
                          type="button"
                          className="link"
                          data-testid="web-open-custom-editor-btn"
                          title="Open Custom JS Decoder Editor"
                          onClick={() => {
                            setMoreOpen(false)
                            setSearchQuery('')
                            set({ scriptsOpen: true })
                          }}
                        >
                          <Code2 size={11} /> Editor
                        </button>
                      </div>
                    </div>
                    <div className="custom-js-note">
                      Decode niche or proprietary buses locally in a lazy sandboxed Web Worker — zero extra downloads,
                      100% MIT.
                    </div>
                    {filteredCustomTemplates.length === 0 ? (
                      <div className="analyzer-empty">No custom JS templates match “{searchQuery}”.</div>
                    ) : (
                      filteredCustomTemplates.map((tpl) => (
                        <button
                          key={`custom-tpl:${tpl.id}`}
                          type="button"
                          className="analyzer-opt"
                          data-testid={`custom-template-${tpl.id}`}
                          onClick={() => openCustomTemplate(tpl)}
                        >
                          <span className="analyzer-opt-row">
                            <span className="analyzer-opt-name">{tpl.name}</span>
                            <span className="analyzer-badge">{tpl.input}</span>
                          </span>
                          <span className="analyzer-opt-desc">{tpl.desc}</span>
                        </button>
                      ))
                    )}
                  </div>
                )}

                {!bridge.readOnly && (
                  <>
                    <div className="analyzer-group-head sigrok">
                      <span>
                        Sigrok (Python){logicSigrok.length > 0 ? ` · ${filteredSigrok.length}` : ''}
                      </span>
                      <div className="analyzer-group-actions">
                        <button
                          type="button"
                          className="link"
                          data-testid="sigrok-folder-btn"
                          title={
                            sigrokHost.dirs.length > 0
                              ? `Active dirs: ${sigrokHost.dirs.join(', ')}`
                              : 'Point to a sigrok libsigrokdecode decoders folder'
                          }
                          onClick={() => void chooseSigrokDecodersDir()}
                        >
                          <FolderOpen size={11} /> Folder…
                        </button>
                        <button
                          type="button"
                          className="icon-btn"
                          title="Refresh sigrok decoder catalog"
                          onClick={() => void refreshSigrokDecoders(true)}
                        >
                          <RefreshCw size={11} />
                        </button>
                      </div>
                    </div>

                    {sigrokHost.error ? (
                      <div className="analyzer-empty">{sigrokHost.error}</div>
                    ) : logicSigrok.length === 0 ? (
                      <div className="analyzer-empty">
                        No sigrok decoders directory detected. Click <strong>Folder…</strong> to point Edgewise at a{' '}
                        <code>libsigrokdecode/decoders</code> directory (e.g. from PulseView or Homebrew).
                      </div>
                    ) : filteredSigrok.length === 0 ? (
                      <div className="analyzer-empty">No sigrok decoders match “{searchQuery}”.</div>
                    ) : (
                      filteredSigrok.map((info: SigrokDecoderInfo) => (
                        <button
                          key={`sigrok:${info.id}`}
                          className="analyzer-opt"
                          data-testid={`sigrok-opt-${info.id}`}
                          onClick={() => {
                            void addSigrokDecoder(info)
                            setMoreOpen(false)
                            setSearchQuery('')
                          }}
                        >
                      <span className="analyzer-opt-row">
                        <span className="analyzer-opt-name">{info.name}</span>
                        <span className="analyzer-badge">{info.id}</span>
                      </span>
                      <span className="analyzer-opt-desc">{info.desc || info.longname}</span>
                    </button>
                  ))
                )}
                  </>
                )}
              </div>
            </div>
          )}
        </div>
      }
    >
      {autoDetect && (
        <div className="detect-panel">
          <div className="detect-head">
            <span className="detect-title">
              <ScanSearch size={12} />
              {autoDetect.protocols.length
                ? `Detected ${autoDetect.protocols.length} protocol${autoDetect.protocols.length === 1 ? '' : 's'}`
                : 'No standard protocols found'}
            </span>
            <div className="detect-actions">
              {autoDetect.protocols.length > 0 && (
                <button className="pill accent" onClick={() => applyAllDetected(true)}>
                  Add all
                </button>
              )}
              <button className="icon-btn" title="Dismiss" onClick={() => set({ autoDetect: null })}>
                <X size={12} />
              </button>
            </div>
          </div>
          {autoDetect.protocols.length > 0 && (
            <div className="detect-list">
              {autoDetect.protocols.map((p, i) => (
                <div key={`${p.kind}-${i}`} className="detect-item">
                  <div className="detect-info">
                    <div className="detect-label">
                      <span>{p.label}</span>
                      <span className="conf-badge">{p.confidence}%</span>
                    </div>
                    <div className="detect-detail mono">{p.detail}</div>
                  </div>
                  <button className="pill" onClick={() => applyDetectedProtocol(p, true)}>
                    <Plus size={10} /> Add
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>
      )}
      {decoders.length === 0 && !autoDetect && (
        <div className="hint">Click Auto to detect protocols automatically, or add UART, I²C, SPI, CAN, 1-Wire, I²S, Parallel, WS2812, PWM, Timing, JTAG, DCF77, SWD, LIN, MDIO, Modbus RTU, SD Card, DMX512, IR (NEC/RC-5/RC-6), PS/2, Wiegand or 7-Segment.</div>
      )}
      <div className="cards">
        {(() => {
          const byId = new Map<number, DecoderInst>(decoders.map((d) => [d.id, d]))
          const childrenByParent = new Map<number, DecoderInst[]>()
          const roots: DecoderInst[] = []
          for (const d of decoders) {
            if (isStackedConfig(d.config) && byId.has(d.config.parentId) && d.config.parentId !== d.id) {
              const list = childrenByParent.get(d.config.parentId) ?? []
              list.push(d)
              childrenByParent.set(d.config.parentId, list)
            } else {
              roots.push(d)
            }
          }
          const renderNode = (d: DecoderInst, depth: number, parent?: DecoderInst): React.ReactNode => {
            const kids = childrenByParent.get(d.id) ?? []
            return (
              <div key={d.id} className={depth > 0 ? 'stacked-node' : undefined}>
                <AnalyzerCard
                  d={d}
                  depth={depth}
                  parent={parent}
                  defaultOpen={decoders.length === 1 || depth > 0}
                />
                {kids.map((kid) => renderNode(kid, depth + 1, d))}
              </div>
            )
          }
          return roots.map((r) => renderNode(r, 0))
        })()}
      </div>
    </Section>
  )
}

function AnalyzerCard({
  d,
  depth = 0,
  parent,
  defaultOpen = true
}: {
  d: DecoderInst
  depth?: number
  parent?: DecoderInst
  defaultOpen?: boolean
}) {
  const channels = useStore((s) => s.channels)
  const samples = useStore((s) => s.status.samples)
  const sigrokHost = useStore((s) => s.sigrokHost)
  const [open, setOpen] = useState(defaultOpen)
  const [stackOpen, setStackOpen] = useState(false)
  const [stackQuery, setStackQuery] = useState('')
  const stackRef = useRef<HTMLDivElement>(null)
  const byIndex = useMemo(() => [...channels].sort((a, b) => a.index - b.index), [channels])

  const outputs = useMemo(() => decoderOutputs(d), [d])
  const nativeStackOptions = useMemo(() => compatibleNativeStackedDecoders(d), [d])
  const stackOptions = useMemo(
    () => (bridge.readOnly ? [] : compatibleStackedDecoders(d, sigrokHost.decoders)),
    [d, sigrokHost.decoders]
  )
  const filteredNativeStackOptions = useMemo(() => {
    const q = stackQuery.trim().toLowerCase()
    if (!q) return nativeStackOptions
    return nativeStackOptions.filter(
      (meta) =>
        meta.kind.toLowerCase().includes(q) ||
        meta.name.toLowerCase().includes(q) ||
        meta.desc.toLowerCase().includes(q)
    )
  }, [nativeStackOptions, stackQuery])
  const filteredStackOptions = useMemo(() => {
    const q = stackQuery.trim().toLowerCase()
    if (!q) return stackOptions
    return stackOptions.filter(
      (info) =>
        info.id.toLowerCase().includes(q) ||
        info.name.toLowerCase().includes(q) ||
        info.longname.toLowerCase().includes(q) ||
        info.desc.toLowerCase().includes(q)
    )
  }, [stackOptions, stackQuery])

  useEffect(() => {
    if (!stackOpen) return
    if (!bridge.readOnly && sigrokHost.decoders.length === 0 && !sigrokHost.error) {
      void refreshSigrokDecoders(false)
    }
    const close = (e: MouseEvent) => !stackRef.current?.contains(e.target as Node) && setStackOpen(false)
    window.addEventListener('mousedown', close)
    return () => window.removeEventListener('mousedown', close)
  }, [stackOpen])

  const stacked = isStackedConfig(d.config)
  const nativeMeta = !isSigrokConfig(d.config) ? NATIVE_DECODERS_BY_KIND[d.config.kind] : undefined

  const summary = (() => {
    const c = d.config
    const name = (i: unknown) => (typeof i === 'number' ? byIndex.find((x) => x.index === i)?.name ?? `D${i}` : '—')
    if (isSigrokConfig(c)) {
      if (c.decoderId.startsWith('custom:')) {
        return c.decoderId.slice('custom:'.length)
      }
      if (isStackedConfig(c)) {
        return parent ? `on ${parent.name}` : `stacked (${c.decoderId})`
      }
      const assigned = Object.entries(c.channels)
        .filter(([, idx]) => typeof idx === 'number')
        .map(([cid, idx]) => `${cid.toUpperCase()} ${name(idx)}`)
      return assigned.length > 0 ? assigned.slice(0, 3).join(' · ') : c.decoderId
    }
    if (isStackedConfig(c)) {
      return parent ? `on ${parent.name}` : `stacked (${c.kind})`
    }
    if (nativeMeta?.summary) {
      return nativeMeta.summary(c, name)
    }
    return `${name(c.channel)}`
  })()

  const sigrokCfg = isSigrokConfig(d.config) ? d.config : null
  const isCustomCfg = Boolean(sigrokCfg && sigrokCfg.decoderId.startsWith('custom:'))
  const sigrokMeta = d.sigrokMeta
  const canStack = outputs.length > 0 && (nativeStackOptions.length > 0 || stackOptions.length > 0)

  return (
    <div
      className={`card ${depth > 0 ? 'stacked' : ''}`}
      data-testid={`analyzer-card-${d.id}`}
      data-stacked={stacked ? 'true' : undefined}
      style={
        depth > 0
          ? { marginLeft: Math.min(depth, 3) * 14, borderLeftColor: parent?.color ?? d.color }
          : undefined
      }
    >
      <div className="card-head">
        <button className="icon-btn" onClick={() => setOpen(!open)}>
          {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        </button>
        {depth > 0 && (
          <span className="stack-arrow" title={parent ? `Stacked on ${parent.name}` : 'Stacked decoder'}>
            ↳
          </span>
        )}
        <span className="dot" style={{ background: d.color }} />
        <span className="card-title">{d.name}</span>
        {isCustomCfg ? (
          <span className="analyzer-badge mit">custom JS</span>
        ) : sigrokCfg ? (
          <span className="analyzer-badge">sigrok</span>
        ) : null}
        <span className="card-sub">{summary}</span>
        {canStack && (
          <div className="stack-picker-wrap" ref={stackRef}>
            <button
              type="button"
              className="pill stack-btn"
              data-testid={`stack-btn-${d.id}`}
              title={`Stack a higher-level protocol decoder onto ${d.name} (${outputs.join(', ')})`}
              onClick={() => {
                setStackOpen(!stackOpen)
                if (stackOpen) setStackQuery('')
              }}
            >
              <Layers size={10} />
              Stack
            </button>
            {stackOpen && (
              <div className="popover analyzer-menu stack-menu" data-testid={`stack-menu-${d.id}`}>
                <div className="popover-title">
                  Stack on {d.name}{' '}
                  <span className="analyzer-badge">{outputs.join(', ')}</span>
                </div>
                <div className="analyzer-search">
                  <Search size={12} />
                  <input
                    type="text"
                    autoFocus
                    data-testid="stack-search"
                    placeholder={`Search ${outputs.join('/')} decoders…`}
                    value={stackQuery}
                    onChange={(e) => setStackQuery(e.target.value)}
                  />
                  {stackQuery && (
                    <button type="button" className="icon-btn" onClick={() => setStackQuery('')}>
                      <X size={11} />
                    </button>
                  )}
                </div>
                <div className="analyzer-list">
                  {filteredNativeStackOptions.length === 0 && filteredStackOptions.length === 0 ? (
                    <div className="analyzer-empty">No compatible decoders match “{stackQuery}”.</div>
                  ) : (
                    <>
                      {filteredNativeStackOptions.length > 0 && (
                        <>
                          <div className="analyzer-group-head">
                            <span>Native (Rust)</span>
                            <span className="muted">{filteredNativeStackOptions.length}</span>
                          </div>
                          {filteredNativeStackOptions.map((meta) => (
                            <button
                              type="button"
                              key={`native:${meta.kind}`}
                              className="analyzer-opt"
                              data-testid={`stack-opt-native-${meta.kind}`}
                              onClick={() => {
                                void addNativeStackedDecoder(d.id, meta)
                                setStackOpen(false)
                                setStackQuery('')
                              }}
                            >
                              <span className="analyzer-opt-row">
                                <span className="analyzer-opt-name">{meta.name}</span>
                                <span className="analyzer-badge">{meta.kind}</span>
                              </span>
                              <span className="analyzer-opt-desc">{meta.desc}</span>
                            </button>
                          ))}
                        </>
                      )}
                      {filteredStackOptions.length > 0 && (
                        <>
                          {filteredNativeStackOptions.length > 0 && (
                            <div className="analyzer-group-head sigrok">
                              <span>Sigrok (Python)</span>
                              <span className="muted">{filteredStackOptions.length}</span>
                            </div>
                          )}
                          {filteredStackOptions.map((info) => (
                            <button
                              type="button"
                              key={info.id}
                              className="analyzer-opt"
                              data-testid={`stack-opt-${info.id}`}
                              onClick={() => {
                                void addStackedDecoder(d.id, info)
                                setStackOpen(false)
                                setStackQuery('')
                              }}
                            >
                              <span className="analyzer-opt-row">
                                <span className="analyzer-opt-name">{info.name}</span>
                                <span className="analyzer-badge">{info.id}</span>
                              </span>
                              <span className="analyzer-opt-desc">{info.desc || info.longname}</span>
                            </button>
                          ))}
                        </>
                      )}
                    </>
                  )}
                </div>
              </div>
            )}
          </div>
        )}
        <button className="icon-btn" title={d.visible ? 'Hide rows' : 'Show rows'} onClick={() => toggleDecoderVisible(d.id)}>
          {d.visible ? <Eye size={13} /> : <EyeOff size={13} />}
        </button>
        <button className="icon-btn danger" title="Remove" onClick={() => removeDecoder(d.id)}>
          <Trash2 size={13} />
        </button>
      </div>
      {open && (
        <div className="card-body">
          {d.error && (
            <div className="decoder-error-box" data-testid="decoder-error">
              <AlertTriangle size={12} />
              <span>{d.error}</span>
            </div>
          )}
          {isCustomCfg ? (
            <div className="custom-card-actions">
              <span className="stack-note">
                Custom JS decoder ({bridge.readOnly ? 'Web Worker' : 'VM realm'}) · manual live-reload
              </span>
              <button
                type="button"
                className="pill"
                data-testid={`edit-custom-decoder-${d.id}`}
                onClick={() =>
                  set({
                    customDecoderDraft: {
                      source: '',
                      decoderId: d.id,
                      autoRun: false
                    },
                    scriptsOpen: true
                  })
                }
              >
                <FileCode2 size={11} /> Edit / Reload…
              </button>
            </div>
          ) : sigrokCfg && sigrokMeta ? (
            <>
              {!stacked &&
                sigrokMeta.channels.map((ch) => {
                  const val = sigrokCfg.channels[ch.id]
                  return (
                    <label key={`ch:${ch.id}`} className="form-row" title={ch.desc}>
                      <span>{ch.name}</span>
                      <select
                        data-testid={`sigrok-ch-${ch.id}`}
                        value={val === null || val === undefined ? '' : String(val)}
                        onChange={(e) =>
                          void updateDecoder(d.id, {
                            channels: { [ch.id]: e.target.value === '' ? null : Number(e.target.value) }
                          })
                        }
                      >
                        {byIndex.map((c) => (
                          <option key={c.index} value={c.index}>
                            {c.name}
                          </option>
                        ))}
                      </select>
                    </label>
                  )
                })}
              {!stacked &&
                sigrokMeta.optionalChannels.map((ch) => {
                  const val = sigrokCfg.channels[ch.id]
                  return (
                    <label key={`optch:${ch.id}`} className="form-row" title={ch.desc}>
                      <span>{ch.name} (opt)</span>
                      <select
                        data-testid={`sigrok-ch-${ch.id}`}
                        value={val === null || val === undefined ? '' : String(val)}
                        onChange={(e) =>
                          void updateDecoder(d.id, {
                            channels: { [ch.id]: e.target.value === '' ? null : Number(e.target.value) }
                          })
                        }
                      >
                        <option value="">None</option>
                        {byIndex.map((c) => (
                          <option key={c.index} value={c.index}>
                            {c.name}
                          </option>
                        ))}
                      </select>
                    </label>
                  )
                })}
              {stacked && sigrokMeta.options.length === 0 && (
                <div className="stack-note">
                  Consumes <code>{sigrokMeta.inputs.join(', ')}</code> frames from {parent?.name ?? 'parent decoder'}.
                </div>
              )}
              {sigrokMeta.options.map((opt) => {
                const val = sigrokCfg.options[opt.id] ?? opt.default
                const commitOpt = (next: string | number) =>
                  void updateDecoder(d.id, { options: { [opt.id]: next } })
                let control: React.ReactNode
                if (opt.values && opt.values.length > 0) {
                  control = (
                    <select
                      data-testid={`sigrok-opt-input-${opt.id}`}
                      value={String(val)}
                      onChange={(e) => {
                        const matched = opt.values!.find((v) => String(v) === e.target.value)
                        commitOpt(matched !== undefined ? matched : e.target.value)
                      }}
                    >
                      {opt.values.map((v) => (
                        <option key={String(v)} value={String(v)}>
                          {String(v)}
                        </option>
                      ))}
                    </select>
                  )
                } else if (typeof opt.default === 'number') {
                  control = <AnyNumberInput value={Number(val)} onCommit={commitOpt} testId={`sigrok-opt-input-${opt.id}`} />
                } else {
                  control = <TextOptionInput value={String(val)} onCommit={commitOpt} testId={`sigrok-opt-input-${opt.id}`} />
                }
                return (
                  <label key={`opt:${opt.id}`} className="form-row" title={opt.desc}>
                    <span>{opt.desc || opt.id}</span>
                    {control}
                  </label>
                )
              })}
            </>
          ) : !isSigrokConfig(d.config) ? (
            (() => {
              const nativeCfg = d.config
              const fields = nativeMeta?.fields ?? []
              if (stacked && fields.length === 0) {
                return (
                  <div className="stack-note">
                    Consumes <code>{(nativeMeta?.inputs ?? []).join(', ')}</code> frames from {parent?.name ?? 'parent decoder'}.
                  </div>
                )
              }
              return fields.map((f) => {
                const v = nativeCfg[f.key]
                const update = (val: unknown) => updateDecoder(d.id, { [f.key]: val } as any)
                let input: React.ReactNode
                if (f.type === 'channel' || f.type === 'channel?') {
                  input = (
                    <select value={v === null || v === undefined ? '' : String(v)} onChange={(e) => update(e.target.value === '' ? null : Number(e.target.value))}>
                      {f.type === 'channel?' && <option value="">None</option>}
                      {byIndex.map((c) => (
                        <option key={c.index} value={c.index}>
                          {c.name}
                        </option>
                      ))}
                    </select>
                  )
                } else if (f.type === 'channels') {
                  const sel = Array.isArray(v) ? v : []
                  const toggleBit = (idx: number) => {
                    const next = sel.includes(idx) ? sel.filter((x) => x !== idx) : [...sel, idx].sort((a, b) => a - b)
                    if (next.length > 0) update(next)
                  }
                  input = (
                    <div className="bit-grid">
                      {byIndex.map((c) => (
                        <button
                          type="button"
                          key={c.index}
                          className={`bit-chip ${sel.includes(c.index) ? 'on' : ''}`}
                          onClick={() => toggleBit(c.index)}
                          title={`${c.name} (D${c.index})`}
                        >
                          D{c.index}
                        </button>
                      ))}
                    </div>
                  )
                } else if (f.type === 'select') {
                  input = (
                    <select
                      value={String(v)}
                      onChange={(e) => {
                        const opt = f.options!.find(([k]) => String(k) === e.target.value)!
                        update(opt[0])
                      }}
                    >
                      {f.options!.map(([k, label]) => (
                        <option key={String(k)} value={String(k)}>
                          {label}
                        </option>
                      ))}
                    </select>
                  )
                } else if (f.type === 'bool') {
                  input = <input type="checkbox" checked={Boolean(v)} onChange={(e) => update(e.target.checked)} />
                } else if (f.type === 'text') {
                  input = <TextOptionInput value={String(v ?? '')} onCommit={update} />
                } else if (f.type === 'baud') {
                  input = (
                    <div className="baud-row">
                      <NumberInput value={Number(v)} onCommit={update} />
                      <button
                        type="button"
                        className="pill"
                        title="Auto-detect baud rate on this channel"
                        disabled={samples === 0}
                        onClick={() => autoDetectUartBaud(d.id)}
                      >
                        <Wand2 size={10} /> Auto
                      </button>
                    </div>
                  )
                } else if (f.type === 'number?') {
                  input = (
                    <OptionalNumberInput
                      value={typeof v === 'number' ? v : null}
                      placeholder={f.placeholder}
                      onCommit={update}
                    />
                  )
                } else {
                  input = <NumberInput value={Number(v)} min={f.min} integer={f.integer} onCommit={update} />
                }
                return (
                  <label key={f.key} className={`form-row ${f.type === 'bool' ? 'bool' : ''}`}>
                    <span>{f.label}</span>
                    {input}
                  </label>
                )
              })
            })()
          ) : null}
        </div>
      )}
    </div>
  )
}

function AnyNumberInput({ value, onCommit, testId }: { value: number; onCommit: (v: number) => void; testId?: string }) {
  const [text, setText] = useState(String(value))
  useEffect(() => setText(String(value)), [value])
  const commit = () => {
    const n = Number(text)
    if (Number.isFinite(n) && n !== value) onCommit(n)
    else setText(String(value))
  }
  return (
    <input
      type="text"
      inputMode="decimal"
      data-testid={testId}
      value={text}
      onChange={(e) => setText(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
    />
  )
}

function TextOptionInput({ value, onCommit, testId }: { value: string; onCommit: (v: string) => void; testId?: string }) {
  const [text, setText] = useState(value)
  useEffect(() => setText(value), [value])
  const commit = () => {
    if (text !== value) onCommit(text)
  }
  return (
    <input
      type="text"
      data-testid={testId}
      value={text}
      onChange={(e) => setText(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
    />
  )
}

function OptionalNumberInput({
  value,
  placeholder,
  onCommit
}: {
  value: number | null
  placeholder?: string
  onCommit: (v: number | null) => void
}) {
  const [text, setText] = useState(value === null ? '' : String(value))
  useEffect(() => setText(value === null ? '' : String(value)), [value])
  const commit = () => {
    const trimmed = text.trim()
    if (trimmed === '') {
      if (value !== null) onCommit(null)
      return
    }
    const n = Number(trimmed)
    if (isFinite(n) && n === 0) {
      if (value !== null) onCommit(null)
      else setText('')
      return
    }
    if (isFinite(n) && n > 0 && n !== value) onCommit(n)
    else setText(value === null ? '' : String(value))
  }
  return (
    <input
      className="mono"
      placeholder={placeholder}
      value={text}
      onChange={(e) => setText(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => e.key === 'Enter' && commit()}
    />
  )
}

function NumberInput({
  value,
  min,
  integer,
  onCommit
}: {
  value: number
  min?: number
  integer?: boolean
  onCommit: (v: number) => void
}) {
  const [text, setText] = useState(String(value))
  useEffect(() => setText(String(value)), [value])
  const commit = () => {
    const n = Number(text)
    const ok = isFinite(n) && (min !== undefined ? n >= min : n > 0)
    const next = integer ? Math.round(n) : n
    if (ok && next !== value) onCommit(next)
    else setText(String(value))
  }
  return (
    <input
      className="mono"
      value={text}
      onChange={(e) => setText(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => e.key === 'Enter' && commit()}
    />
  )
}

function Inspector() {
  const tab = useStore((s) => s.inspectorTab)
  const markers = useStore((s) => s.markers)
  const markerRange = useStore((s) => s.markerRange)
  const status = useStore((s) => s.status)
  const channels = useStore((s) => s.channels)
  const diff = useStore((s) => s.diff)
  const contracts = useStore((s) => s.contracts)
  const pipeline = useStore((s) => s.pipeline)
  const [anomalies, setAnomalies] = useState<Anomaly[]>([])
  const [stats, setStats] = useState<ChannelStats[]>([])

  const activeRange = useMemo(() => resolveMarkerRange(markers, markerRange), [markers, markerRange])

  // Refresh anomalies whenever capture or decoders finish updating.
  useEffect(() => {
    if (status.samples === 0) {
      setAnomalies([])
      return
    }
    let live = true
    engine.findAnomalies(hardwareChannelNames(), 0, 200).then((list) => live && setAnomalies(list))
    return () => {
      live = false
    }
  }, [status.captureId, status.samples, status.decodeGen])

  const lastAutoDiffKeyRef = useRef<string | null>(null)
  const lastAutoContractsKeyRef = useRef<string | null>(null)
  const lastAutoPipelineKeyRef = useRef<string | null>(null)

  // Debounced Capture Diff refresh so both DiffPanel and Canvas ribbons stay fresh.
  const channelNamesKey = useMemo(() => hardwareChannelNames().join('\0'), [channels])
  useEffect(() => {
    if (!diff.reference || status.samples === 0) {
      lastAutoDiffKeyRef.current = null
      if (diff.report && status.samples === 0) {
        set({ diff: { ...get().diff, report: null, reportKey: null, computing: false, error: null } })
      }
      return
    }
    if (isBusy(status)) return
    const curKey = diffInputKey()
    if (curKey === diff.reportKey) return
    if (diff.error && lastAutoDiffKeyRef.current === curKey) return
    const timer = setTimeout(() => {
      lastAutoDiffKeyRef.current = curKey
      void runCaptureDiff()
    }, 80)
    return () => clearTimeout(timer)
  }, [
    diff.reference,
    diff.anchor,
    diff.tolNs,
    diff.perBurstResync,
    diff.reportKey,
    diff.error,
    status.captureId,
    status.samples,
    status.state,
    status.decodeGen,
    markers,
    markerRange,
    channelNamesKey
  ])

  // Refresh range stats when viewing Stats tab or when markers/capture change.
  useEffect(() => {
    if (tab !== 'stats' || status.samples === 0) {
      if (status.samples === 0) setStats([])
      return
    }
    const lo = activeRange ? Math.max(0, Math.floor(Math.min(activeRange[0].sample, activeRange[1].sample))) : 0
    const hi = activeRange ? Math.min(status.samples, Math.ceil(Math.max(activeRange[0].sample, activeRange[1].sample))) : status.samples
    let live = true
    engine.channelStats(lo, hi).then((list) => live && setStats(list))
    return () => {
      live = false
    }
  }, [tab, status.captureId, status.samples, activeRange])

  // Debounced Timing Contracts refresh when rules, scope, markers, or capture change.
  useEffect(() => {
    if (contracts.rules.length === 0 || status.samples === 0) {
      lastAutoContractsKeyRef.current = null
      if (contracts.results.length > 0 || contracts.resultKey !== null) {
        set({ contracts: { ...get().contracts, results: [], resultKey: null, running: false, error: null } })
      }
      return
    }
    if (isBusy(status)) return
    const curKey = contractsInputKey()
    if (curKey === contracts.resultKey) return
    if (contracts.error && lastAutoContractsKeyRef.current === curKey) return
    const timer = setTimeout(() => {
      lastAutoContractsKeyRef.current = curKey
      void runTimingContracts()
    }, 80)
    return () => clearTimeout(timer)
  }, [
    contracts.rules,
    contracts.scope,
    contracts.resultKey,
    contracts.error,
    status.captureId,
    status.samples,
    status.samplerate,
    status.glitchFilter,
    status.state,
    markers,
    markerRange
  ])

  // Debounced Bus Pipeline Tracer refresh when active pipeline, decoders, or capture change.
  useEffect(() => {
    const spec = pipeline.specs.find((p) => p.id === pipeline.activeSpecId) ?? null
    if (!spec || status.samples === 0) {
      lastAutoPipelineKeyRef.current = null
      if (pipeline.report || pipeline.reportKey !== null) {
        set({
          pipeline: {
            ...get().pipeline,
            report: null,
            selectedTraceId: null,
            reportKey: null,
            running: false,
            error: null
          }
        })
      }
      return
    }
    if (isBusy(status) || status.decoding) return
    const curKey = pipelineInputKey()
    if (curKey === pipeline.reportKey) return
    if (pipeline.error && lastAutoPipelineKeyRef.current === curKey) return
    const timer = setTimeout(() => {
      lastAutoPipelineKeyRef.current = curKey
      void runPipelineTrace()
    }, 80)
    return () => clearTimeout(timer)
  }, [
    pipeline.specs,
    pipeline.activeSpecId,
    pipeline.reportKey,
    pipeline.error,
    status.captureId,
    status.samples,
    status.samplerate,
    status.decodeGen,
    status.glitchFilter,
    status.state,
    status.decoding
  ])

  const setTab = (t: InspectorTab) => set({ inspectorTab: t })
  const diffChanges = (diff.report?.totalDivergences ?? 0) + (diff.report?.totalHunkChanges ?? 0)
  const diffRegressions = diff.report?.totalRegressions ?? 0
  const contractFailCount = contracts.results.reduce((acc, r) => acc + r.failed + r.unpaired, 0)
  const contractMargCount = contracts.results.reduce((acc, r) => acc + r.marginal, 0)
  const contractPassCount = contracts.results.reduce((acc, r) => acc + r.passed, 0)
  const pipelineStalledCount = pipeline.report?.stalledCount ?? 0
  const pipelineCompleteCount = pipeline.report?.completeCount ?? 0

  return (
    <Section
      title="Inspector"
      extra={
        diff.reference ? (
          <span className="scope-pill diff-ref-pill" title={`Golden Reference: ${diff.reference.sourceLabel}`}>
            Ref: {diff.reference.sourceLabel}
          </span>
        ) : undefined
      }
    >
      <div className="tabs inspector-tabs" role="tablist">
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'timing'}
          data-testid="tab-timing"
          className={`tab ${tab === 'timing' ? 'on' : ''}`}
          onClick={() => setTab('timing')}
        >
          Markers
          {markers.length > 0 && <span className="badge">{markers.length}</span>}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'stats'}
          data-testid="tab-stats"
          className={`tab ${tab === 'stats' ? 'on' : ''}`}
          onClick={() => setTab('stats')}
        >
          Stats
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'anomalies'}
          data-testid="tab-anomalies"
          className={`tab ${tab === 'anomalies' ? 'on' : ''}`}
          onClick={() => setTab('anomalies')}
        >
          Issues
          {anomalies.length > 0 && <span className="badge warn">{anomalies.length}</span>}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'diff'}
          data-testid="tab-diff"
          className={`tab ${tab === 'diff' ? 'on' : ''}`}
          onClick={() => setTab('diff')}
        >
          Diff
          {diffChanges > 0 && (
            <span className={`badge ${diffRegressions > 0 ? 'danger' : 'warn'}`}>{diffChanges}</span>
          )}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'contracts'}
          data-testid="tab-contracts"
          className={`tab ${tab === 'contracts' ? 'on' : ''}`}
          onClick={() => setTab('contracts')}
        >
          Contracts
          {contractFailCount > 0 ? (
            <span className="badge danger">{contractFailCount}</span>
          ) : contractMargCount > 0 ? (
            <span className="badge warn">{contractMargCount}</span>
          ) : contractPassCount > 0 ? (
            <span className="badge ok">✓</span>
          ) : null}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'pipeline'}
          data-testid="tab-pipeline"
          className={`tab ${tab === 'pipeline' ? 'on' : ''}`}
          onClick={() => setTab('pipeline')}
        >
          Pipeline
          {pipelineStalledCount > 0 ? (
            <span className="badge danger">{pipelineStalledCount}</span>
          ) : pipelineCompleteCount > 0 ? (
            <span className="badge ok">{pipelineCompleteCount}</span>
          ) : null}
        </button>
      </div>
      {tab === 'timing' && <MarkersView />}
      {tab === 'stats' && (
        <StatsView
          stats={stats}
          channels={channels}
          scopeLabel={activeRange ? `Markers ${activeRange[0].badge} → ${activeRange[1].badge}` : 'Full capture'}
        />
      )}
      {tab === 'anomalies' && <AnomaliesView anomalies={anomalies} rate={status.samplerate} trigger={status.trigger} />}
      {tab === 'diff' && <DiffPanel />}
      {tab === 'contracts' && <ContractsPanel />}
      {tab === 'pipeline' && <PipelinePanel />}
    </Section>
  )
}

function MarkersView() {
  const markers = useStore((s) => s.markers)
  const markerRange = useStore((s) => s.markerRange)
  const rate = useStore((s) => s.status.samplerate)
  const trigger = useStore((s) => s.status.trigger)
  const hover = useStore((s) => s.hover)
  const samples = useStore((s) => s.status.samples)
  const [editingId, setEditingId] = useState<string | null>(null)
  const origin = trigger ?? 0
  const t = (s: number) => fmtTime((s - origin) / rate, 6)

  const sorted = useMemo(() => sortMarkersBySample(markers), [markers])
  const activePair = useMemo(() => resolveMarkerRange(markers, markerRange), [markers, markerRange])
  const activeDelta = useMemo(
    () => (activePair ? computePairDelta(activePair[0], activePair[1], rate) : null),
    [activePair, rate]
  )
  const consecutive = useMemo(() => computeConsecutiveDeltas(markers, rate), [markers, rate])

  const isSelectedPair = (fromId: string, toId: string) =>
    activePair !== null &&
    ((activePair[0].id === fromId && activePair[1].id === toId) ||
      (activePair[0].id === toId && activePair[1].id === fromId))

  return (
    <div className="markers-panel">
      <div className="marker-toolbar">
        <div className="marker-cursor">
          <span className="muted">Cursor</span>
          <span className="mono">{hover ? t(hover.sample) : '—'}</span>
        </div>
        <div className="marker-toolbar-actions">
          {markers.length > 0 && (
            <button type="button" className="link" onClick={clearMarkers}>
              Clear
            </button>
          )}
          <button
            type="button"
            className="pill"
            disabled={samples === 0}
            title="Add marker at cursor or viewport center"
            onClick={() => {
              const { hover: h, view, plotWidth } = get()
              addMarker(h?.sample ?? view.start + (view.spp * plotWidth) / 2, { silent: true })
            }}
          >
            <Plus size={10} /> Add
          </button>
        </div>
      </div>

      {markers.length === 0 ? (
        <div className="hint">Click ruler to place A, B, C… (hold Shift to snap to edge). Press A / B or M at cursor.</div>
      ) : (
        <>
          <div className="marker-list-scroll">
            <div className="marker-list">
              {sorted.map((m) => {
                const isEditing = editingId === m.id
                return (
                  <div
                    key={m.id}
                    className="marker-row"
                    data-marker-id={m.id}
                    data-marker-badge={m.badge}
                    title="Click to glide waveform · Double-click name to rename"
                    onClick={() => !isEditing && glideToSample(m.sample)}
                  >
                    <span className="marker-badge" style={{ background: m.color }}>
                      {m.badge}
                    </span>
                    {isEditing ? (
                      <input
                        autoFocus
                        className="marker-name-input"
                        aria-label={`Marker ${m.badge} name`}
                        defaultValue={m.label}
                        onClick={(e) => e.stopPropagation()}
                        onBlur={(e) => {
                          renameMarker(m.id, e.target.value.trim() || m.badge)
                          setEditingId(null)
                        }}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter' || e.key === 'Escape') {
                            e.stopPropagation()
                            if (e.key === 'Escape') setEditingId(null)
                            else (e.target as HTMLInputElement).blur()
                          }
                        }}
                      />
                    ) : (
                      <span
                        className="marker-name"
                        onDoubleClick={(e) => {
                          e.stopPropagation()
                          setEditingId(m.id)
                        }}
                      >
                        {m.label}
                      </span>
                    )}
                    <span className="marker-time mono">{t(m.sample)}</span>
                    <button
                      type="button"
                      className="icon-btn marker-edit"
                      title={`Rename marker ${m.badge}`}
                      aria-label={`Rename marker ${m.badge}`}
                      onClick={(e) => {
                        e.stopPropagation()
                        setEditingId(isEditing ? null : m.id)
                      }}
                    >
                      <Pencil size={10} />
                    </button>
                    <button
                      type="button"
                      className="icon-btn danger marker-del"
                      title={`Delete marker ${m.badge}`}
                      aria-label={`Delete marker ${m.badge}`}
                      onClick={(e) => {
                        e.stopPropagation()
                        removeMarker(m.id)
                      }}
                    >
                      <Trash2 size={11} />
                    </button>
                  </div>
                )
              })}
            </div>
          </div>

          {activePair && activeDelta && (
            <div className="marker-deltas-section">
              <div className="marker-scope-bar">
                <span className="muted">Scope</span>
                <select
                  className="marker-pair-sel"
                  aria-label="Scope start marker"
                  value={activePair[0].id}
                  onChange={(e) => {
                    const nextFrom = e.target.value
                    const nextTo = nextFrom === activePair[1].id ? activePair[0].id : activePair[1].id
                    setMarkerRange(nextFrom, nextTo)
                  }}
                >
                  {sorted.map((m) => (
                    <option key={m.id} value={m.id}>
                      {m.label === m.badge ? m.badge : `${m.badge} (${m.label})`}
                    </option>
                  ))}
                </select>
                <span className="muted">→</span>
                <select
                  className="marker-pair-sel"
                  aria-label="Scope end marker"
                  value={activePair[1].id}
                  onChange={(e) => {
                    const nextTo = e.target.value
                    const nextFrom = nextTo === activePair[0].id ? activePair[1].id : activePair[0].id
                    setMarkerRange(nextFrom, nextTo)
                  }}
                >
                  {sorted.map((m) => (
                    <option key={m.id} value={m.id}>
                      {m.label === m.badge ? m.badge : `${m.badge} (${m.label})`}
                    </option>
                  ))}
                </select>
              </div>

              <div className="marker-delta-active" data-testid="active-marker-delta">
                <span className="marker-delta-pair">
                  Δ {activePair[0].badge}→{activePair[1].badge}
                </span>
                <span className="marker-delta-val mono">{fmtTime(activeDelta.dtSec, 6)}</span>
                <span className="marker-delta-freq mono muted">
                  {activeDelta.freqHz ? fmtFreq(activeDelta.freqHz) : '—'}
                </span>
              </div>

              {consecutive.length > 0 && (
                <div className="marker-deltas">
                  {consecutive.map((d) => {
                    const selected = isSelectedPair(d.from.id, d.to.id)
                    return (
                      <button
                        type="button"
                        key={`${d.from.id}:${d.to.id}`}
                        className={`marker-delta-row ${selected ? 'on' : ''}`}
                        data-pair={`${d.from.badge}->${d.to.badge}`}
                        title={`Scope Stats & Contracts to ${d.from.badge} → ${d.to.badge}`}
                        onClick={() => setMarkerRange(d.from.id, d.to.id)}
                      >
                        <span className="marker-delta-pair">
                          <span className="dot" style={{ background: d.from.color }} />
                          <span>{d.from.badge}→{d.to.badge}</span>
                          <span className="dot" style={{ background: d.to.color }} />
                        </span>
                        <span className="mono">{fmtTime(d.dtSec, 5)}</span>
                        <span className="mono muted">{d.freqHz ? fmtFreq(d.freqHz) : '—'}</span>
                      </button>
                    )
                  })}
                </div>
              )}
            </div>
          )}
        </>
      )}
    </div>
  )
}

function StatsView({
  stats,
  channels,
  scopeLabel
}: {
  stats: ChannelStats[]
  channels: { index: number; name: string; color: string }[]
  scopeLabel: string
}) {
  if (!stats.length) return <div className="hint">Capture or open a trace to view per-channel edge, frequency, duty and pulse width statistics.</div>
  return (
    <div className="inspector-scroll">
      <div className="scope-bar">
        <span className="muted">Scope:</span>
        <span className="scope-pill">{scopeLabel}</span>
      </div>
      <div className="stats-grid stats-head">
        <span>Ch</span>
        <span>Edges</span>
        <span>Freq</span>
        <span>Duty</span>
        <span>Min W</span>
      </div>
      {stats.map((st) => {
        const ch = channels.find((c) => c.index === st.channel)
        const minW =
          st.minHighS !== null && st.minLowS !== null
            ? Math.min(st.minHighS, st.minLowS)
            : st.minHighS ?? st.minLowS
        return (
          <div key={st.channel} className="stats-grid stats-row" title={`${ch?.name ?? `D${st.channel}`} · ${st.activityKind} · ↑${st.rising} ↓${st.falling}`}>
            <span className="stats-ch">
              <span className="dot" style={{ background: ch?.color ?? 'var(--accent)' }} />
              {ch?.name ?? `D${st.channel}`}
            </span>
            <span className="mono">{fmtCount(st.edges)}</span>
            <span className="mono">{st.freqHz ? fmtFreq(st.freqHz) : st.activityKind}</span>
            <span className="mono">{st.dutyPct !== null ? `${st.dutyPct.toFixed(0)}%` : '—'}</span>
            <span className="mono">{minW !== null ? fmtTime(minW) : '—'}</span>
          </div>
        )
      })}
    </div>
  )
}

function AnomaliesView({ anomalies, rate, trigger }: { anomalies: Anomaly[]; rate: number; trigger: number | null }) {
  const origin = trigger ?? 0
  if (!anomalies.length) {
    return <div className="hint">No protocol errors, NACKs, runt glitches or clock dropouts detected.</div>
  }
  return (
    <div className="inspector-scroll">
      {anomalies.map((a, i) => (
        <div
          key={`${a.kind}-${a.start}-${i}`}
          className={`anom-row ${a.kind}`}
          onClick={() => frameSpan(a.start, Math.max(a.end, a.start + 4))}
        >
          <AlertTriangle size={12} className="anom-icon" />
          <div className="anom-body">
            <div className="anom-top">
              <span className="anom-src">{a.source}</span>
              <span className="mono muted">{fmtTime((a.start - origin) / rate, 6)}</span>
            </div>
            <div className="anom-msg">{a.message}</div>
          </div>
        </div>
      ))}
    </div>
  )
}

const ROW_H = 26

function DataTable() {
  const decoders = useStore((s) => s.decoders)
  const table = useStore((s) => s.table)
  const decodeGen = useStore((s) => s.status.decodeGen)
  const decoding = useStore((s) => s.status.decoding)
  const rate = useStore((s) => s.status.samplerate)
  const trigger = useStore((s) => s.status.trigger)
  const dec = decoders.find((d) => d.id === table.decoder) ?? decoders[0]
  const scroller = useRef<HTMLDivElement>(null)
  const [range, setRange] = useState({ offset: 0, height: 300 })
  const [page, setPage] = useState<{ total: number; totalAll: number; offset: number; items: IndexedAnnotation[] }>({
    total: 0,
    totalAll: 0,
    offset: 0,
    items: []
  })
  const [termLines, setTermLines] = useState<TerminalLine[]>([])
  const [termFmt, setTermFmt] = useState<'text' | 'hex' | 'split'>('text')
  const [matchCursor, setMatchCursor] = useState(0)

  const first = Math.max(0, Math.floor(range.offset / ROW_H) - 10)
  const count = Math.ceil(range.height / ROW_H) + 20

  useEffect(() => {
    if (!dec || table.mode === 'packets') {
      if (!dec) {
        setPage({ total: 0, totalAll: 0, offset: 0, items: [] })
        setTermLines([])
      }
      return
    }
    let live = true
    if (table.mode === 'terminal') {
      engine.annotationTerminal(dec.id, table.row, 500).then((lines) => live && setTermLines(lines))
    } else {
      engine
        .annotationPageFiltered(dec.id, table.row, first, count, table.query, table.classFilter)
        .then((p) => live && setPage({ ...p, offset: first }))
    }
    return () => {
      live = false
    }
  }, [dec?.id, table.row, table.mode, table.query, table.classFilter, first, count, decodeGen])

  useEffect(() => {
    setMatchCursor(0)
  }, [dec?.id, table.row, table.query, table.classFilter])

  useEffect(() => {
    const el = scroller.current
    if (!el) return
    const ro = new ResizeObserver(() => setRange((r) => ({ ...r, height: el.clientHeight })))
    ro.observe(el)
    return () => ro.disconnect()
  }, [table.mode])

  // Scroll to an annotation clicked in the waveform.
  useEffect(() => {
    if (table.focus === null || table.mode !== 'table' || !scroller.current) return
    const el = scroller.current
    const y = table.focus * ROW_H
    if (y < el.scrollTop || y > el.scrollTop + el.clientHeight - ROW_H) el.scrollTop = y - el.clientHeight / 2
  }, [table.focus, table.mode])

  const jumpMatch = async (delta: number) => {
    if (!dec || page.total === 0) return
    const next = (matchCursor + delta + page.total) % page.total
    setMatchCursor(next)
    const p = await engine.annotationPageFiltered(dec.id, table.row, next, 1, table.query, table.classFilter)
    const item = p.items[0]
    if (!item) return
    set({ table: { ...table, decoder: dec.id, focus: item.index } })
    frameSpan(item.start, item.end)
    if (scroller.current) scroller.current.scrollTop = Math.max(0, next * ROW_H - scroller.current.clientHeight / 2)
  }

  const origin = trigger ?? 0
  const filtering = table.query.trim().length > 0 || table.classFilter !== 'all'

  return (
    <Section
      title="Decoded data"
      grow
      extra={
        dec && (
          <div className="tabs">
            {decoders.length > 1 && (
              <select
                data-testid="decoded-data-decoder"
                value={dec.id}
                onChange={(e) =>
                  set({
                    table: { ...table, decoder: Number(e.target.value), row: 0, focus: null, segmentIndex: 1 }
                  })
                }
              >
                {decoders.map((d) => (
                  <option key={d.id} value={d.id}>
                    {isStackedConfig(d.config) ? `↳ ${d.name}` : d.name}
                  </option>
                ))}
              </select>
            )}
            {table.mode !== 'packets' &&
              dec.rows.map((r, i) => (
                <button
                  key={r}
                  className={`tab ${i === table.row ? 'on' : ''}`}
                  onClick={() => set({ table: { ...table, decoder: dec.id, row: i, focus: null } })}
                >
                  {r}
                </button>
              ))}
            <button
              className={`icon-btn ${table.mode === 'table' ? 'active' : ''}`}
              data-testid="mode-table"
              title="Table view"
              onClick={() => set({ table: { ...table, mode: 'table' } })}
            >
              <Table2 size={13} />
            </button>
            <button
              className={`icon-btn ${table.mode === 'packets' ? 'active' : ''}`}
              data-testid="mode-packets"
              title="Packets / Segments view"
              onClick={() => set({ table: { ...table, decoder: dec.id, mode: 'packets' } })}
            >
              <Layers size={13} />
            </button>
            <button
              className={`icon-btn ${table.mode === 'terminal' ? 'active' : ''}`}
              data-testid="mode-terminal"
              title="Console / Terminal view"
              onClick={() => set({ table: { ...table, mode: 'terminal' } })}
            >
              <Terminal size={13} />
            </button>
            <button
              className="icon-btn"
              title="Export decoded CSV"
              onClick={() => exportDecoded('csv', dec.id)}
            >
              <Download size={13} />
            </button>
          </div>
        )
      }
    >
      {!dec ? (
        <div className="hint">Decoded frames, packet segments and serial terminal output appear here.</div>
      ) : table.mode === 'packets' ? (
        <PacketInspector dec={dec} />
      ) : table.mode === 'terminal' ? (
        <>
          <div className="term-bar">
            <span className="muted">{termLines.length} line{termLines.length === 1 ? '' : 's'} · click to glide</span>
            <div className="tabs">
              {(['text', 'hex', 'split'] as const).map((m) => (
                <button key={m} className={`tab ${termFmt === m ? 'on' : ''}`} onClick={() => setTermFmt(m)}>
                  {m === 'text' ? 'ASCII' : m === 'hex' ? 'Hex' : 'Both'}
                </button>
              ))}
            </div>
          </div>
          <div className="terminal">
            {termLines.length === 0 ? (
              <div className="hint">No decoded bytes yet.</div>
            ) : (
              termLines.map((l, i) => (
                <div
                  key={`${l.start}-${i}`}
                  className={`term-line ${l.hasError ? 'err' : ''}`}
                  onClick={() => frameSpan(l.start, l.end)}
                >
                  <span className="term-ts mono muted">{fmtTime((l.start - origin) / rate, 6)}</span>
                  <div className="term-content mono">
                    {(termFmt === 'text' || termFmt === 'split') && <div className="term-txt">{l.text || '·'}</div>}
                    {(termFmt === 'hex' || termFmt === 'split') && <div className="term-hex">{l.hex}</div>}
                  </div>
                </div>
              ))
            )}
          </div>
        </>
      ) : (
        <>
          <div className="search-bar">
            <div className="search-input-wrap">
              <Search size={12} className="search-icon" />
              <input
                className="search-input"
                placeholder="Filter values (e.g. 0x50, NACK, Hello)…"
                value={table.query}
                onChange={(e) => set({ table: { ...table, query: e.target.value } })}
                onKeyDown={(e) => e.key === 'Enter' && jumpMatch(e.shiftKey ? -1 : 1)}
              />
              {table.query && (
                <button className="icon-btn" onClick={() => set({ table: { ...table, query: '' } })}>
                  <X size={11} />
                </button>
              )}
            </div>
            {filtering && page.total > 0 && (
              <div className="match-nav">
                <button className="icon-btn" title="Previous match" onClick={() => jumpMatch(-1)}>
                  <ChevronLeft size={13} />
                </button>
                <button className="icon-btn" title="Next match" onClick={() => jumpMatch(1)}>
                  <ChevronRight size={13} />
                </button>
              </div>
            )}
          </div>
          <div className="filter-pills">
            {([
              ['all', 'All'],
              ['errors', 'Errors'],
              ['address', 'Addr'],
              ['data', 'Data']
            ] as [ClassFilter, string][]).map(([k, lbl]) => (
              <button
                key={k}
                className={`f-pill ${table.classFilter === k ? 'on' : ''}`}
                onClick={() => set({ table: { ...table, classFilter: k } })}
              >
                {lbl}
              </button>
            ))}
            <span className="spacer" />
            <button className="link sm" onClick={() => exportDecoded('json', dec.id)} title="Export decoded JSON">
              JSON
            </button>
          </div>
          <div className="table-head">
            <span>#</span>
            <span>Time</span>
            <span>Value</span>
            <span className="muted">
              {decoding
                ? 'decoding…'
                : filtering
                  ? `${page.total.toLocaleString()} / ${page.totalAll.toLocaleString()}`
                  : `${page.total.toLocaleString()} rows`}
            </span>
          </div>
          <div className="table" ref={scroller} onScroll={(e) => setRange({ offset: e.currentTarget.scrollTop, height: e.currentTarget.clientHeight })}>
            <div style={{ height: page.total * ROW_H, position: 'relative' }}>
              {page.items.map((a, i) => {
                const pos = page.offset + i
                const swatch = HEX_COLOR_RE.exec(a.text)?.[0]
                return (
                  <div
                    key={`${a.index}-${pos}`}
                    className={`table-row ${a.index === table.focus ? 'focus' : ''} cls-${a.class}`}
                    style={{ top: pos * ROW_H, height: ROW_H }}
                    onClick={() => {
                      set({ table: { ...table, decoder: dec.id, focus: a.index } })
                      centerOn((a.start + a.end) / 2, a.end - a.start)
                    }}
                  >
                    <span className="muted mono">{a.index + 1}</span>
                    <span className="mono">{fmtTime((a.start - origin) / rate, 6)}</span>
                    <span className="mono value">
                      {swatch && <span className="swatch" style={{ background: swatch }} />}
                      {a.text}
                    </span>
                  </div>
                )
              })}
            </div>
          </div>
        </>
      )}
    </Section>
  )
}
