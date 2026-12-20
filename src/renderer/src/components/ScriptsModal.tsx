import { useState } from 'react'
import { Code2, Download, FileCode2, FolderOpen, Play, RefreshCw, Upload, X } from 'lucide-react'
import { bridge } from '../api'
import { pollStatus, toast } from '../actions'
import { DECODER_COLORS, get, makeChannels, set, useStore } from '../store'

const DEFAULT_DECODER_SRC = `// Edgewise Custom Protocol Decoder (API v1)
module.exports = {
  meta: {
    apiVersion: 1,
    id: 'pulse_width_custom',
    name: 'Pulse Width (Custom)',
    input: 'raw',
    rows: ['Pulses', 'Summary']
  },
  decode(ctx) {
    const ch = ctx.selectedChannels[0] ?? 0
    const bit = 1n << BigInt(ch)
    const { transitions, initialValue, samplerate, totalSamples } = ctx.getTransitions([ch])
    let level = (initialValue & bit) !== 0n
    let start = level ? 0 : null
    let count = 0
    for (const tr of transitions) {
      const next = (tr.value & bit) !== 0n
      if (next === level) continue
      if (next) start = tr.sample
      else if (start !== null) {
        const us = samplerate > 0 ? ((tr.sample - start) / samplerate) * 1e6 : tr.sample - start
        ctx.emit({ row: 'Pulses', start, end: tr.sample, kind: us < 2 ? 'warn' : 'data', text: \`\${us.toFixed(1)} µs\` })
        count++
        start = null
      }
      level = next
    }
    if (totalSamples > 0) {
      ctx.emit({ row: 'Summary', start: 0, end: totalSamples, kind: count > 0 ? 'ack' : 'warn', text: \`\${count} pulse(s) on D\${ch}\` })
    }
  }
}
`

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

  if (!open) return null

  const close = () => set({ scriptsOpen: false })

  const parseChannels = (text: string): number[] =>
    text
      .split(',')
      .map((s) => Number(s.trim()))
      .filter((n) => Number.isInteger(n) && n >= 0 && n < 64)

  const runDecoderWithSource = async (src: string, fileLabel?: string) => {
    if (!bridge.pluginsRunDecoder) return toast('Custom decoders are unavailable in this build')
    setDecRunning(true)
    setDecError(null)
    setDecInfo(null)
    try {
      const channels = parseChannels(decChannels)
      const res = await bridge.pluginsRunDecoder({
        source: src,
        filename: fileLabel ?? (decPath ? decPath.split(/[\\/]/).pop() : 'custom-decoder.js'),
        decoderId: activeCustomId,
        channels: channels.length > 0 ? channels : [0],
        parentDecoderId: parentId ? Number(parentId) : null
      })
      setDecLogs(res.logs)
      if (!res.ok) {
        setDecError(res.error ?? { message: 'Decoder failed', line: null, column: null })
        return
      }
      if (res.decoderId !== null && res.meta) {
        setActiveCustomId(res.decoderId)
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
            ]
          })
        }
        await pollStatus()
        setDecInfo(`Decoded ${res.annotationCount} annotation(s) in ${res.durationMs} ms`)
      }
    } finally {
      setDecRunning(false)
    }
  }

  const chooseDecoderFile = async () => {
    const picked = await bridge.pluginsChooseDecoderFile?.()
    if (!picked) return
    setDecPath(picked.path)
    setDecSource(picked.source)
    await runDecoderWithSource(picked.source, picked.path.split(/[\\/]/).pop())
  }

  const reloadDecoderFile = async () => {
    if (!decPath || !bridge.pluginsReadFile) return runDecoderWithSource(decSource)
    try {
      const fresh = await bridge.pluginsReadFile(decPath)
      setDecSource(fresh)
      await runDecoderWithSource(fresh, decPath.split(/[\\/]/).pop())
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
            <span style={{ fontSize: 11, opacity: 0.7 }}>Isolated VM realm · manual run only</span>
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
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8, alignItems: 'center' }}>
              <button className="btn" onClick={chooseDecoderFile} disabled={decRunning}>
                <FolderOpen size={13} /> Open .js File…
              </button>
              {decPath && (
                <button className="btn" onClick={reloadDecoderFile} disabled={decRunning} title={decPath}>
                  <RefreshCw size={13} /> Reload File
                </button>
              )}
              <label style={{ fontSize: 12, display: 'flex', alignItems: 'center', gap: 4 }}>
                Channels
                <input
                  value={decChannels}
                  onChange={(e) => setDecChannels(e.target.value)}
                  style={{ width: 64 }}
                  placeholder="0,1"
                />
              </label>
              <label style={{ fontSize: 12, display: 'flex', alignItems: 'center', gap: 4 }}>
                Stack on
                <select value={parentId} onChange={(e) => setParentId(e.target.value)}>
                  <option value="">Raw channels</option>
                  {decoders.map((d) => (
                    <option key={d.id} value={String(d.id)}>
                      {d.name} (#{d.id})
                    </option>
                  ))}
                </select>
              </label>
              <div style={{ flex: 1 }} />
              <button className="capture-btn" onClick={() => runDecoderWithSource(decSource)} disabled={decRunning}>
                <span className="capture-content">
                  <Play size={12} fill="currentColor" />
                  {activeCustomId !== null ? 'Live-Reload' : 'Run Decoder'}
                </span>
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
              <button className="capture-btn" onClick={runScript} disabled={scriptRunning}>
                <span className="capture-content">
                  <Play size={12} fill="currentColor" />
                  Run Script
                </span>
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
