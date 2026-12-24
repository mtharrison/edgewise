import { useEffect, useState } from 'react'
import { Code2, Download, FileCode2, FolderOpen, Play, RefreshCw, Upload, X } from 'lucide-react'
import { bridge } from '../api'
import { pollStatus, toast } from '../actions'
import { CUSTOM_DECODER_TEMPLATES } from '../customDecoderTemplates'
import { DECODER_COLORS, get, makeChannels, set, useStore } from '../store'

const DEFAULT_DECODER_SRC = CUSTOM_DECODER_TEMPLATES[0].source

interface SavedCustomDecoderSession {
  source: string
  filename: string | null
  channels: string
  parentId: string
}

const customSessionsById = new Map<number, SavedCustomDecoderSession>()

const DEFAULT_SCRIPT_EXPORT = `// Edgewise Script (API v1): Export decoded frames as JSON
const payload = {
  capture,
  decoders: decoders.map((d) => ({
    id: d.id,
    name: d.name,
    rows: d.rows.map((row, idx) => ({ row, items: d.getAnnotations(idx, 5000) }))
  }))
}
console.log(\`Prepared \${payload.decoders.length} decoder(s) for JSON export.\`)
exportFile('decoded-frames.json', JSON.stringify(payload, null, 2))
`

const DEFAULT_SCRIPT_SYNTH = `// Edgewise Script (API v1): Synthesize a 2-channel square-wave VCD capture
const lines = [
  '$timescale 1us $end',
  '$scope module synth $end',
  '$var wire 1 ! clk $end',
  '$var wire 1 " data $end',
  '$upscope $end',
  '$enddefinitions $end',
  '#0', '0!', '0"'
]
for (let t = 5; t <= 100; t += 5) {
  lines.push(\`#\${t}\`, \`\${(t / 5) % 2 === 1 ? 1 : 0}!\`)
  if (t % 10 === 0) lines.push(\`\${(t / 10) % 2 === 1 ? 1 : 0}"\`)
}
synthesizeVcd(lines.join('\\n') + '\\n')
console.log('Synthesized 2-channel VCD test capture (100 µs).')
`

interface ErrorState {
  message: string
  line: number | null
  column: number | null
}

export function ScriptsModal() {
  const open = useStore((s) => s.scriptsOpen)
  const decoders = useStore((s) => s.decoders)
  const draft = useStore((s) => s.customDecoderDraft)
  const [tab, setTab] = useState<'decoder' | 'script'>('decoder')

  // Custom decoder state
  const [decPath, setDecPath] = useState<string | null>(null)
  const [decSource, setDecSource] = useState(DEFAULT_DECODER_SRC)
  const [decChannels, setDecChannels] = useState('0')
  const [parentId, setParentId] = useState<string>('')
  const [activeCustomId, setActiveCustomId] = useState<number | null>(null)
  const [decRunning, setDecRunning] = useState(false)
  const [decLogs, setDecLogs] = useState<string[]>([])
  const [decInfo, setDecInfo] = useState<string | null>(null)
  const [decError, setDecError] = useState<ErrorState | null>(null)

  // Script runner state
  const [scriptSource, setScriptSource] = useState(DEFAULT_SCRIPT_EXPORT)
  const [scriptRunning, setScriptRunning] = useState(false)
  const [scriptLogs, setScriptLogs] = useState<string[]>([])
  const [scriptExports, setScriptExports] = useState<
    Array<{ filename: string; encoding: 'utf8' | 'base64'; content: string; bytes: number }>
  >([])
  const [scriptVcd, setScriptVcd] = useState<string | null>(null)
  const [scriptInfo, setScriptInfo] = useState<string | null>(null)
  const [scriptError, setScriptError] = useState<ErrorState | null>(null)

  const parseChannels = (text: string): number[] =>
    text
      .split(',')
      .map((s) => Number(s.trim()))
      .filter((n) => Number.isInteger(n) && n >= 0 && n < 64)

  const runDecoderWithSource = async (
    src: string,
    opts?: { fileLabel?: string; channelsText?: string; parentIdText?: string; targetDecoderId?: number | null }
  ) => {
    if (!bridge.pluginsRunDecoder) return toast('Custom decoders are unavailable in this build')
    setDecRunning(true)
    setDecError(null)
    setDecInfo(null)
    try {
      const chText = opts?.channelsText ?? decChannels
      const pText = opts?.parentIdText ?? parentId
      const rawTarget = opts?.targetDecoderId !== undefined ? opts.targetDecoderId : activeCustomId
      const liveTarget = rawTarget !== null && get().decoders.some((d) => d.id === rawTarget) ? rawTarget : null
      const channels = parseChannels(chText)
      const filename = opts?.fileLabel ?? (decPath ? decPath.split(/[\\/]/).pop() : 'custom-decoder.js')
      const res = await bridge.pluginsRunDecoder({
        source: src,
        filename,
        decoderId: liveTarget,
        channels: channels.length > 0 ? channels : [0],
        parentDecoderId: pText ? Number(pText) : null
      })
      setDecLogs(res.logs)
      if (!res.ok) {
        setDecError(res.error ?? { message: 'Decoder failed', line: null, column: null })
        return
      }
      if (res.decoderId !== null && res.meta) {
        setActiveCustomId(res.decoderId)
        customSessionsById.set(res.decoderId, {
          source: src,
          filename: opts?.fileLabel ?? decPath,
          channels: chText,
          parentId: pText
        })
        const existing = get().decoders.find((d) => d.id === res.decoderId)
        if (existing) {
          set({
            decoders: get().decoders.map((d) =>
              d.id === res.decoderId ? { ...d, name: res.meta!.name, rows: res.meta!.rows, error: null } : d
            )
          })
        } else {
          const color = DECODER_COLORS[get().decoders.length % DECODER_COLORS.length]
          set({
            decoders: [
              ...get().decoders,
              {
                id: res.decoderId,
                name: res.meta.name,
                color,
                config: { kind: 'sigrok', decoderId: `custom:${res.meta.id}`, channels: {}, options: {} },
                rows: res.meta.rows,
                visible: true,
                error: null
              }
            ],
            table: { ...get().table, decoder: res.decoderId, row: 0, focus: null }
          })
        }
        await pollStatus()
        setDecInfo(`Decoded ${res.annotationCount} annotation(s) in ${res.durationMs} ms`)
      }
    } finally {
      setDecRunning(false)
    }
  }

  useEffect(() => {
    if (!open || !draft) return
    set({ customDecoderDraft: null })
    setTab('decoder')
    setDecError(null)
    setDecInfo(null)
    setDecLogs([])

    if (typeof draft.decoderId === 'number' && !draft.source) {
      const saved = customSessionsById.get(draft.decoderId)
      setActiveCustomId(draft.decoderId)
      if (saved) {
        setDecSource(saved.source)
        setDecPath(saved.filename)
        setDecChannels(saved.channels)
        setParentId(saved.parentId)
      }
      return
    }

    const nextSource = draft.source || DEFAULT_DECODER_SRC
    const nextChannels = draft.channels ?? '0'
    const nextParent = draft.parentId ?? ''
    const nextTarget = draft.decoderId ?? null
    setDecSource(nextSource)
    setDecPath(draft.filename ?? null)
    setDecChannels(nextChannels)
    setParentId(nextParent)
    setActiveCustomId(nextTarget)
    if (draft.autoRun) {
      void runDecoderWithSource(nextSource, {
        fileLabel: draft.filename?.split(/[\\/]/).pop(),
        channelsText: nextChannels,
        parentIdText: nextParent,
        targetDecoderId: nextTarget
      })
    }
  }, [open, draft])

  if (!open) return null

  const close = () => set({ scriptsOpen: false })

  const chooseDecoderFile = async () => {
    const picked = await bridge.pluginsChooseDecoderFile?.()
    if (!picked) return
    setDecPath(picked.path)
    setDecSource(picked.source)
    await runDecoderWithSource(picked.source, { fileLabel: picked.path.split(/[\\/]/).pop() })
  }

  const reloadDecoderFile = async () => {
    if (!decPath || !bridge.pluginsReadFile) return runDecoderWithSource(decSource)
    try {
      const fresh = await bridge.pluginsReadFile(decPath)
      setDecSource(fresh)
      await runDecoderWithSource(fresh, { fileLabel: decPath.split(/[\\/]/).pop() })
    } catch (e) {
      setDecError({ message: String((e as Error).message ?? e), line: null, column: null })
    }
  }

  const runScript = async () => {
    if (!bridge.pluginsRunScript) return toast('Scripts runner is unavailable in this build')
    setScriptRunning(true)
    setScriptError(null)
    setScriptInfo(null)
    setScriptExports([])
    setScriptVcd(null)
    try {
      const res = await bridge.pluginsRunScript({
        source: scriptSource,
        filename: 'script.js',
        decoders: decoders.map((d) => ({ id: d.id, name: d.name, rows: d.rows }))
      })
      setScriptLogs(res.logs)
      if (!res.ok) {
        setScriptError(res.error ?? { message: 'Script failed', line: null, column: null })
        return
      }
      setScriptExports(res.exports)
      setScriptVcd(res.vcdCapture)
      setScriptInfo(
        `Finished in ${res.durationMs} ms` +
          (res.exports.length ? ` · ${res.exports.length} export(s)` : '') +
          (res.vcdCapture ? ' · VCD ready' : '')
      )
    } finally {
      setScriptRunning(false)
    }
  }

  const saveExport = async (artifact: { filename: string; encoding: 'utf8' | 'base64'; content: string; bytes: number }) => {
    const out = await bridge.pluginsSaveExport?.(artifact)
    if (out) toast(`Saved ${artifact.filename}`)
  }

  const loadSynthVcd = async () => {
    if (!scriptVcd || !bridge.pluginsLoadSynthesizedVcd) return
    try {
      const loaded = await bridge.pluginsLoadSynthesizedVcd(scriptVcd)
      await pollStatus()
      const total = get().status.samples
      const nextChannels = loaded.names.length > 0 ? makeChannels(loaded.names.length, loaded.names) : get().channels
      set({
        channels: nextChannels,
        view: { start: 0, spp: Math.max(1, total / Math.max(1, get().plotWidth)) },
        follow: false
      })
      toast(`Loaded synthesized capture (${total} samples, ${loaded.names.length} ch)`)
      close()
    } catch (e) {
      setScriptError({ message: String((e as Error).message ?? e), line: null, column: null })
    }
  }

  return (
    <div
      className="palette-backdrop"
      role="dialog"
      aria-label="Custom Decoders and Scripts"
      onClick={close}
    >
      <div
        className="palette"
        style={{ width: 760, maxWidth: '94vw', maxHeight: '86vh', display: 'flex', flexDirection: 'column', gap: 10, padding: 14 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <Code2 size={16} />
            <strong>Custom Decoders &amp; Scripts (API v1)</strong>
            <span style={{ fontSize: 11, opacity: 0.7 }}>
              {bridge.readOnly ? 'Isolated Web Worker · 100% MIT · manual run only' : 'Isolated VM realm · manual run only'}
            </span>
          </div>
          <button className="icon-btn ghost" onClick={close} aria-label="Close">
            <X size={15} />
          </button>
        </div>

        <div style={{ display: 'flex', gap: 6 }}>
          <button className={`tab ${tab === 'decoder' ? 'on' : ''}`} onClick={() => setTab('decoder')}>
            <FileCode2 size={13} style={{ marginRight: 5 }} /> Custom Decoder
          </button>
          <button className={`tab ${tab === 'script' ? 'on' : ''}`} onClick={() => setTab('script')}>
            <Code2 size={13} style={{ marginRight: 5 }} /> Scripts Runner
          </button>
        </div>

        {tab === 'decoder' ? (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 8, flex: 1, minHeight: 0 }}>
            <div className="template-pills">
              <span className="muted" style={{ fontSize: 11 }}>
                MIT templates:
              </span>
              {CUSTOM_DECODER_TEMPLATES.map((tpl) => (
                <button
                  key={tpl.id}
                  type="button"
                  className="pill"
                  data-testid={`modal-template-${tpl.id}`}
                  disabled={decRunning}
                  title={tpl.desc}
                  onClick={() => {
                    setDecPath(`${tpl.id}.js`)
                    setDecSource(tpl.source)
                    setDecChannels(tpl.defaultChannels)
                    setParentId(tpl.input === 'stacked' && decoders[0] ? String(decoders[0].id) : '')
                    setActiveCustomId(null)
                    setDecError(null)
                    setDecInfo(null)
                  }}
                >
                  {tpl.shortLabel}
                </button>
              ))}
            </div>
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8, alignItems: 'center' }}>
              <button className="btn" data-testid="custom-decoder-open-file" onClick={chooseDecoderFile} disabled={decRunning}>
                <FolderOpen size={13} /> Open .js File…
              </button>
              {decPath && bridge.pluginsReadFile && (
                <button className="btn" onClick={reloadDecoderFile} disabled={decRunning} title={decPath}>
                  <RefreshCw size={13} /> Reload File
                </button>
              )}
              <label style={{ fontSize: 12, display: 'flex', alignItems: 'center', gap: 4 }}>
                Channels
                <input
                  data-testid="custom-decoder-channels"
                  value={decChannels}
                  onChange={(e) => setDecChannels(e.target.value)}
                  style={{ width: 64 }}
                  placeholder="0,1"
                />
              </label>
              <label style={{ fontSize: 12, display: 'flex', alignItems: 'center', gap: 4 }}>
                Stack on
                <select data-testid="custom-decoder-parent" value={parentId} onChange={(e) => setParentId(e.target.value)}>
                  <option value="">Raw channels</option>
                  {decoders.map((d) => (
                    <option key={d.id} value={String(d.id)}>
                      {d.name} (#{d.id})
                    </option>
                  ))}
                </select>
              </label>
              <div style={{ flex: 1 }} />
              <button
                className="run-plugin-btn"
                data-testid="custom-decoder-run-btn"
                onClick={() => runDecoderWithSource(decSource)}
                disabled={decRunning}
              >
                <Play size={12} fill="currentColor" />
                {activeCustomId !== null && decoders.some((d) => d.id === activeCustomId) ? 'Live-Reload' : 'Run Decoder'}
              </button>
            </div>
            <textarea
              data-testid="custom-decoder-editor"
              value={decSource}
              onChange={(e) => setDecSource(e.target.value)}
              spellCheck={false}
              style={{
                width: '100%',
                minHeight: 260,
                fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace',
                fontSize: 12,
                padding: 10,
                resize: 'vertical',
                borderRadius: 6,
                border: '1px solid var(--line)',
                background: 'var(--bg-0)',
                color: 'var(--text)'
              }}
            />
            {decError && (
              <div
                data-testid="custom-decoder-error"
                style={{ fontSize: 12, color: 'var(--bad, #ff6b6b)', fontFamily: 'monospace', whiteSpace: 'pre-wrap' }}
              >
                {decError.line !== null ? `Line ${decError.line}${decError.column !== null ? `:${decError.column}` : ''}: ` : ''}
                {decError.message}
              </div>
            )}
            {decInfo && <div style={{ fontSize: 12, color: 'var(--good, #51cf66)' }}>{decInfo}</div>}
            {decLogs.length > 0 && (
              <pre style={{ margin: 0, fontSize: 11, maxHeight: 110, overflow: 'auto', opacity: 0.85 }}>
                {decLogs.join('\n')}
              </pre>
            )}
          </div>
        ) : (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 8, flex: 1, minHeight: 0 }}>
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8, alignItems: 'center' }}>
              <button className="btn" onClick={() => setScriptSource(DEFAULT_SCRIPT_EXPORT)}>
                Example: Export JSON
              </button>
              <button className="btn" onClick={() => setScriptSource(DEFAULT_SCRIPT_SYNTH)}>
                Example: Synth VCD
              </button>
              <div style={{ flex: 1 }} />
              <button className="run-plugin-btn" data-testid="script-runner-run-btn" onClick={runScript} disabled={scriptRunning}>
                <Play size={12} fill="currentColor" />
                Run Script
              </button>
            </div>
            <textarea
              data-testid="script-runner-editor"
              value={scriptSource}
              onChange={(e) => setScriptSource(e.target.value)}
              spellCheck={false}
              style={{
                width: '100%',
                minHeight: 240,
                fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace',
                fontSize: 12,
                padding: 10,
                resize: 'vertical',
                borderRadius: 6,
                border: '1px solid var(--line)',
                background: 'var(--bg-0)',
                color: 'var(--text)'
              }}
            />
            {scriptError && (
              <div
                data-testid="script-runner-error"
                style={{ fontSize: 12, color: 'var(--bad, #ff6b6b)', fontFamily: 'monospace', whiteSpace: 'pre-wrap' }}
              >
                {scriptError.line !== null
                  ? `Line ${scriptError.line}${scriptError.column !== null ? `:${scriptError.column}` : ''}: `
                  : ''}
                {scriptError.message}
              </div>
            )}
            {scriptInfo && <div style={{ fontSize: 12, color: 'var(--good, #51cf66)' }}>{scriptInfo}</div>}
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
              {scriptExports.map((art, i) => (
                <button key={`${art.filename}-${i}`} className="btn" onClick={() => saveExport(art)}>
                  <Download size={13} /> Save {art.filename} ({art.bytes} B)
                </button>
              ))}
              {scriptVcd && (
                <button className="btn" onClick={loadSynthVcd}>
                  <Upload size={13} /> Load Synthesized VCD
                </button>
              )}
            </div>
            {scriptLogs.length > 0 && (
              <pre style={{ margin: 0, fontSize: 11, maxHeight: 110, overflow: 'auto', opacity: 0.85 }}>
                {scriptLogs.join('\n')}
              </pre>
            )}
          </div>
        )}
      </div>
    </div>
  )
}
