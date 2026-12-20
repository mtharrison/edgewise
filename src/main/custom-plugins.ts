/**
 * Isolated JavaScript custom protocol decoder & user-triggered script host (API v1).
 *
 * Pre-fetches capture data into plain JSON, executes user-supplied JS inside a
 * fresh Node `vm` realm with NO host-realm objects or closures injected
 * (`Object.create(null)` + `codeGeneration: { strings: false, wasm: false }`)
 * and a strict execution timeout, and parses JSON results back on the host.
 *
 * Scripts and custom decoders ONLY execute on explicit user action — never
 * automatically when opening `.sr` or `.vcd` files.
 */

import vm from 'node:vm'

export const PLUGIN_API_VERSION = 1
export const DEFAULT_TIMEOUT_MS = 5_000
export const MAX_ANNOTATIONS = 200_000
export const MAX_EXPORTS = 16
export const MAX_LOG_LINES = 500
export const MAX_EXPORT_BYTES = 16 * 1024 * 1024

export const ANN_CLASS = {
  data: 0,
  address: 1,
  control: 2,
  ack: 3,
  warn: 4,
  error: 5
} as const

export type PluginAnnotationClass = keyof typeof ANN_CLASS

export interface EnginePluginBridge {
  status: () => { samplerate: number; samples: number; channels: number }
  extractTransitions: (
    channelMask: bigint,
    maxTransitions?: number
  ) => {
    captureId: number
    samplerate: number
    totalSamples: number
    channels: number
    initialValue: string
    truncated: boolean
    transitionCount: number
    data: Buffer
  }
  annotationPage: (
    id: number,
    row: number,
    offset: number,
    limit: number
  ) => {
    total: number
    items: Array<{ start: number; end: number; row: number; class: number; text: string }>
  }
  addExternalDecoder: (kind: string, name: string, rowNames: string[]) => number
  updateExternalDecoder: (id: number, name: string, rowNames: string[]) => void
  setExternalDecoderBusy: (id: number, busy: boolean) => void
  setExternalAnnotations: (
    id: number,
    rows: Array<Array<{ start: number; end: number; row: number; class: number; text: string }>>
  ) => void
}

export interface PluginErrorInfo {
  message: string
  line: number | null
  column: number | null
  stack?: string
}

export interface CustomDecoderMeta {
  apiVersion: number
  id: string
  name: string
  description?: string
  rows: string[]
  /** 'raw' reads sample transitions; 'stacked' reads parent decoder frames. */
  input: 'raw' | 'stacked'
}

export interface CustomDecoderRunRequest {
  source: string
  filename?: string
  /** Existing external decoder ID to update in-place for live-reload. */
  decoderId?: number | null
  /** Active hardware channel indices to read when `input === 'raw'`. */
  channels?: number[]
  /** Parent decoder instance ID to read frames from when `input === 'stacked'`. */
  parentDecoderId?: number | null
  /** Optional parent row index (default 0). */
  parentRow?: number
  /** User-supplied decoder options. */
  options?: Record<string, string | number | boolean>
  /** Maximum execution time in ms (default 5000). */
  timeoutMs?: number
  /** Maximum transitions to extract for raw decoders (default 250000). */
  maxTransitions?: number
}

export interface CustomDecoderRunResult {
  ok: boolean
  decoderId: number | null
  meta: CustomDecoderMeta | null
  annotationCount: number
  durationMs: number
  logs: string[]
  error: PluginErrorInfo | null
}

export interface ScriptExportArtifact {
  filename: string
  encoding: 'utf8' | 'base64'
  content: string
  bytes: number
}

export interface ActiveDecoderSummary {
  id: number
  name: string
  rows: string[]
}

export interface ScriptRunRequest {
  source: string
  filename?: string
  decoders?: ActiveDecoderSummary[]
  timeoutMs?: number
  maxTransitions?: number
}

export interface ScriptRunResult {
  ok: boolean
  durationMs: number
  logs: string[]
  exports: ScriptExportArtifact[]
  vcdCapture: string | null
  returnValue: string | null
  error: PluginErrorInfo | null
}

/**
 * Unpack the 16-byte `<QQ` transition buffer returned by `engine.extractTransitions`
 * into JSON-serializable `{ sample, value }` entries (value as decimal string).
 */
export function unpackTransitionsJson(buf: Buffer): Array<{ sample: number; value: string }> {
  const count = Math.floor(buf.length / 16)
  const out: Array<{ sample: number; value: string }> = new Array(count)
  for (let i = 0; i < count; i++) {
    const off = i * 16
    const sample = Number(buf.readBigUInt64LE(off))
    const value = buf.readBigUInt64LE(off + 8).toString()
    out[i] = { sample, value }
  }
  return out
}

/**
 * Extract a concise `{ message, line, column }` from a Node `vm` error
 * (handles cross-realm errors where `err instanceof Error` is false).
 */
export function parseVmError(err: unknown, filename = 'plugin.js'): PluginErrorInfo {
  if (!err || typeof err !== 'object') {
    return { message: String(err), line: null, column: null }
  }
  const e = err as { name?: unknown; message?: unknown; stack?: unknown }
  const stack = typeof e.stack === 'string' ? e.stack : ''
  const escaped = filename.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const match =
    stack.match(new RegExp(`${escaped}:(\\d+)(?::(\\d+))?`)) ??
    stack.match(/<anonymous>:(\d+)(?::(\d+))?/) ??
    stack.match(/evalmachine\.<anonymous>:(\d+)(?::(\d+))?/)
  const line = match ? Number(match[1]) : null
  const column = match && match[2] ? Number(match[2]) : null
  const msg =
    typeof e.message === 'string' && e.message
      ? e.message
      : typeof e.name === 'string' && e.name
        ? e.name
        : String(err)
  return {
    message: msg || 'Runtime error',
    line: Number.isFinite(line) ? line : null,
    column: Number.isFinite(column) ? column : null,
    stack: stack ? stack.split('\n').slice(0, 6).join('\n') : undefined
  }
}

function classToCode(cls: unknown): number {
  if (typeof cls === 'number' && Number.isInteger(cls) && cls >= 0 && cls <= 5) return cls
  if (typeof cls === 'string') {
    const key = cls.toLowerCase() as PluginAnnotationClass
    if (key in ANN_CLASS) return ANN_CLASS[key]
  }
  return ANN_CLASS.data
}

function normalizeDecoderMeta(raw: unknown): CustomDecoderMeta {
  if (!raw || typeof raw !== 'object') {
    throw new Error('Custom decoder must define `meta` or export `{ meta, decode }`')
  }
  const obj = raw as Record<string, unknown>
  const apiVersion = typeof obj.apiVersion === 'number' ? obj.apiVersion : PLUGIN_API_VERSION
  if (apiVersion !== PLUGIN_API_VERSION) {
    throw new Error(`Unsupported custom decoder API version ${apiVersion} (expected ${PLUGIN_API_VERSION})`)
  }
  const name = typeof obj.name === 'string' && obj.name.trim() ? obj.name.trim() : 'Custom Decoder'
  const id =
    typeof obj.id === 'string' && obj.id.trim()
      ? obj.id.trim().replace(/[^a-zA-Z0-9_-]/g, '_')
      : name.toLowerCase().replace(/[^a-z0-9]+/g, '_').replace(/^_|_$/g, '') || 'custom_decoder'
  const rows = Array.isArray(obj.rows)
    ? obj.rows.filter((r): r is string => typeof r === 'string' && r.trim().length > 0).map((r) => r.trim())
    : ['Data']
  if (rows.length === 0) rows.push('Data')
  const input: 'raw' | 'stacked' = obj.input === 'stacked' ? 'stacked' : 'raw'
  const description = typeof obj.description === 'string' ? obj.description : undefined
  return { apiVersion, id, name, description, rows, input }
}

/**
 * Create a completely blank VM realm with zero host-realm intrinsics or closures.
 */
function createBlankContext(): vm.Context {
  return vm.createContext(Object.create(null), {
    codeGeneration: { strings: false, wasm: false }
  })
}

/**
 * Bootstrap script executed INSIDE the VM realm so `console`, `ANN`, `module`,
 * `exports`, and all plugin API helpers belong strictly to the VM realm.
 * Only primitive strings cross the host/VM boundary.
 */
const REALM_SETUP_COMMON = `
const __logs = [];
const __MAX_LOGS = ${MAX_LOG_LINES};
const __fmt = (args) => args.map((a) => {
  if (typeof a === 'string') return a;
  if (typeof a === 'bigint') return a.toString();
  try { return JSON.stringify(a); } catch { return String(a); }
}).join(' ');
const __pushLog = (prefix, args) => {
  if (__logs.length >= __MAX_LOGS) return;
  const text = __fmt(args);
  __logs.push(prefix ? '[' + prefix + '] ' + text : text);
};
globalThis.console = Object.freeze({
  log: (...args) => __pushLog('', args),
  info: (...args) => __pushLog('info', args),
  warn: (...args) => __pushLog('warn', args),
  error: (...args) => __pushLog('error', args),
});
globalThis.ANN = Object.freeze({ data: 0, address: 1, control: 2, ack: 3, warn: 4, error: 5 });
globalThis.API_VERSION = ${PLUGIN_API_VERSION};
globalThis.module = { exports: {} };
globalThis.exports = globalThis.module.exports;
`

/**
 * Compile and run a custom JS protocol decoder (API v1) against the active capture,
 * installing or live-reloading its external decoder instance in `engine`.
 */
export function runCustomDecoder(
  engine: EnginePluginBridge,
  req: CustomDecoderRunRequest
): CustomDecoderRunResult {
  const t0 = Date.now()
  const filename = req.filename || 'custom-decoder.js'
  const timeout = Math.max(50, Math.min(30_000, req.timeoutMs ?? DEFAULT_TIMEOUT_MS))
  let decoderId: number | null = typeof req.decoderId === 'number' ? req.decoderId : null
  const logs: string[] = []

  try {
    if (decoderId !== null) engine.setExternalDecoderBusy(decoderId, true)

    const st = engine.status()
    const channels = Array.isArray(req.channels) && req.channels.length > 0 ? req.channels : [0]
    let mask = 0n
    for (const ch of channels) {
      if (Number.isInteger(ch) && ch >= 0 && ch < 64) mask |= 1n << BigInt(ch)
    }

    // Pre-fetch raw transitions & parent frames as plain JSON so the VM holds NO host closures.
    const packed = engine.extractTransitions(mask, req.maxTransitions ?? 250_000)
    const preTransitions = {
      samplerate: packed.samplerate,
      totalSamples: packed.totalSamples,
      initialValue: packed.initialValue,
      truncated: packed.truncated,
      transitions: unpackTransitionsJson(packed.data)
    }
    const preParentFrames =
      typeof req.parentDecoderId === 'number'
        ? engine.annotationPage(req.parentDecoderId, req.parentRow ?? 0, 0, 50_000).items.map((item) => ({
            start: item.start,
            end: item.end,
            row: item.row,
            class: item.class,
            cls: item.class,
            text: item.text
          }))
        : []

    const inputJson = JSON.stringify({
      samplerate: st.samplerate,
      totalSamples: st.samples,
      channels: st.channels,
      selectedChannels: channels.slice(),
      options: req.options ?? {},
      transitions: preTransitions,
      parentFrames: preParentFrames
    })

    const ctx = createBlankContext()
    new vm.Script(REALM_SETUP_COMMON, { filename: 'edgewise:bootstrap' }).runInContext(ctx, { timeout })

    // Run user decoder source inside the blank VM realm.
    new vm.Script(req.source, { filename }).runInContext(ctx, { timeout })

    // Invoke exported decode(ctx) strictly inside the VM realm and serialize outputs as JSON.
    const invokeScript = `
      (() => {
        const __in = JSON.parse(${JSON.stringify(inputJson)});
        const __ex = (module && module.exports && Object.keys(module.exports).length > 0)
          ? module.exports
          : (exports && Object.keys(exports).length > 0 ? exports : globalThis);
        if (!__ex || !__ex.meta) throw new Error('Custom decoder must define \`meta\` or export \`{ meta, decode }\`');
        if (typeof __ex.decode !== 'function') throw new Error('Custom decoder must export a \`decode(ctx)\` function');
        const __anns = [];
        const __tr = {
          samplerate: __in.transitions.samplerate,
          totalSamples: __in.transitions.totalSamples,
          initialValue: BigInt(__in.transitions.initialValue),
          truncated: __in.transitions.truncated,
          transitions: __in.transitions.transitions.map((t) => ({ sample: t.sample, value: BigInt(t.value) })),
        };
        const __ctx = {
          apiVersion: ${PLUGIN_API_VERSION},
          samplerate: __in.samplerate,
          totalSamples: __in.totalSamples,
          channels: __in.channels,
          selectedChannels: __in.selectedChannels,
          options: __in.options,
          emit: (ann) => { if (__anns.length < ${MAX_ANNOTATIONS}) __anns.push(ann); },
          getTransitions: () => __tr,
          getParentFrames: (limit) => typeof limit === 'number' ? __in.parentFrames.slice(0, limit) : __in.parentFrames.slice(),
        };
        __ex.decode(__ctx);
        return JSON.stringify({ meta: __ex.meta, anns: __anns, logs: __logs });
      })()
    `
    const rawResult = new vm.Script(invokeScript, { filename: `${filename}:invoke` }).runInContext(ctx, { timeout })
    const parsed = JSON.parse(String(rawResult)) as {
      meta: unknown
      anns: Array<{ row?: string | number; start: number; end: number; kind?: unknown; cls?: unknown; class?: unknown; text: unknown }>
      logs: string[]
    }
    if (Array.isArray(parsed.logs)) logs.push(...parsed.logs.slice(0, MAX_LOG_LINES))

    const meta = normalizeDecoderMeta(parsed.meta)
    const rowMap = new Map<string, number>()
    meta.rows.forEach((r, i) => rowMap.set(r, i))
    const rowBuckets: Array<Array<{ start: number; end: number; row: number; class: number; text: string }>> =
      meta.rows.map(() => [])
    let totalCount = 0

    for (const ann of parsed.anns ?? []) {
      if (totalCount >= MAX_ANNOTATIONS) break
      if (!ann || typeof ann !== 'object') continue
      const start = Math.max(0, Math.floor(Number(ann.start)))
      const end = Math.max(start, Math.floor(Number(ann.end)))
      if (!Number.isFinite(start) || !Number.isFinite(end)) continue
      let rowIdx = 0
      if (typeof ann.row === 'number' && Number.isInteger(ann.row) && ann.row >= 0 && ann.row < rowBuckets.length) {
        rowIdx = ann.row
      } else if (typeof ann.row === 'string' && rowMap.has(ann.row)) {
        rowIdx = rowMap.get(ann.row)!
      }
      const text = String(ann.text ?? '').slice(0, 512)
      const cls = classToCode(ann.kind ?? ann.class ?? ann.cls)
      rowBuckets[rowIdx].push({ start, end, row: rowIdx, class: cls, text })
      totalCount++
    }

    for (const bucket of rowBuckets) {
      bucket.sort((a, b) => a.start - b.start || a.end - b.end)
    }

    if (decoderId === null) {
      decoderId = engine.addExternalDecoder(`custom:${meta.id}`, meta.name, meta.rows)
    } else {
      engine.updateExternalDecoder(decoderId, meta.name, meta.rows)
    }
    engine.setExternalAnnotations(decoderId, rowBuckets)
    engine.setExternalDecoderBusy(decoderId, false)

    return {
      ok: true,
      decoderId,
      meta,
      annotationCount: totalCount,
      durationMs: Date.now() - t0,
      logs,
      error: null
    }
  } catch (err) {
    if (decoderId !== null) engine.setExternalDecoderBusy(decoderId, false)
    return {
      ok: false,
      decoderId,
      meta: null,
      annotationCount: 0,
      durationMs: Date.now() - t0,
      logs,
      error: parseVmError(err, filename)
    }
  }
}

/**
 * Run a user-triggered JS script (API v1) inside a blank VM realm with pre-fetched
 * read-only capture & decoded frame snapshots, plus queued file exports and optional VCD synthesis.
 */
export function runUserScript(engine: EnginePluginBridge, req: ScriptRunRequest): ScriptRunResult {
  const t0 = Date.now()
  const filename = req.filename || 'script.js'
  const timeout = Math.max(50, Math.min(30_000, req.timeoutMs ?? DEFAULT_TIMEOUT_MS))
  const logs: string[] = []

  try {
    const st = engine.status()
    const preDecoders = (req.decoders ?? []).map((d) => ({
      id: d.id,
      name: d.name,
      rows: d.rows.slice(),
      rowItems: d.rows.map((_r, rowIdx) =>
        engine.annotationPage(d.id, rowIdx, 0, 10_000).items.map((item) => ({
          start: item.start,
          end: item.end,
          row: item.row,
          class: item.class,
          cls: item.class,
          text: item.text
        }))
      )
    }))

    const packed = engine.extractTransitions(0xffn, req.maxTransitions ?? 100_000)
    const preTransitions = {
      samplerate: packed.samplerate,
      totalSamples: packed.totalSamples,
      initialValue: packed.initialValue,
      truncated: packed.truncated,
      transitions: unpackTransitionsJson(packed.data)
    }

    const inputJson = JSON.stringify({
      capture: {
        samplerate: st.samplerate,
        totalSamples: st.samples,
        channels: st.channels,
        durationS: st.samplerate > 0 ? st.samples / st.samplerate : 0
      },
      decoders: preDecoders,
      transitions: preTransitions
    })

    const ctx = createBlankContext()
    const setupScript = `
      ${REALM_SETUP_COMMON}
      const __scriptIn = JSON.parse(${JSON.stringify(inputJson)});
      const __exports = [];
      let __vcdCapture = null;
      globalThis.capture = Object.freeze(__scriptIn.capture);
      globalThis.decoders = Object.freeze(__scriptIn.decoders.map((d) => Object.freeze({
        id: d.id,
        name: d.name,
        rows: Object.freeze(d.rows),
        getAnnotations: (row = 0, limit = 10000) => {
          const idx = typeof row === 'number' ? row : Math.max(0, d.rows.indexOf(row));
          const list = d.rowItems[idx] || [];
          return list.slice(0, Math.min(Math.max(1, limit), 50000));
        }
      })));
      globalThis.getTransitions = () => ({
        samplerate: __scriptIn.transitions.samplerate,
        totalSamples: __scriptIn.transitions.totalSamples,
        initialValue: BigInt(__scriptIn.transitions.initialValue),
        truncated: __scriptIn.transitions.truncated,
        transitions: __scriptIn.transitions.transitions.map((t) => ({ sample: t.sample, value: BigInt(t.value) })),
      });
      globalThis.exportFile = (name, content, encoding = 'utf8') => {
        if (__exports.length >= ${MAX_EXPORTS}) throw new Error('Exceeded maximum exports per script run (${MAX_EXPORTS})');
        const safeName = String(name || 'export.txt').replace(/[\\\\/]/g, '_').trim() || 'export.txt';
        __exports.push({ filename: safeName, content: String(content), encoding: encoding === 'base64' ? 'base64' : 'utf8' });
      };
      globalThis.synthesizeVcd = (text) => {
        const s = String(text ?? '');
        if (!s.includes('$timescale') || !s.includes('$enddefinitions')) {
          throw new Error('synthesizeVcd() requires valid VCD text with $timescale and $enddefinitions');
        }
        __vcdCapture = s;
      };
    `
    new vm.Script(setupScript, { filename: 'edgewise:script-bootstrap' }).runInContext(ctx, { timeout })

    const rawReturn = new vm.Script(req.source, { filename }).runInContext(ctx, { timeout })

    let returnValue: string | null = null
    if (rawReturn !== undefined) {
      if (typeof rawReturn === 'string') returnValue = rawReturn
      else if (typeof rawReturn === 'bigint') returnValue = rawReturn.toString()
      else {
        try {
          returnValue = JSON.stringify(rawReturn, null, 2)
        } catch {
          returnValue = String(rawReturn)
        }
      }
    }

    const outJson = new vm.Script(
      'JSON.stringify({ logs: __logs, exports: __exports, vcdCapture: __vcdCapture })',
      { filename: 'edgewise:script-collect' }
    ).runInContext(ctx, { timeout })
    const out = JSON.parse(String(outJson)) as {
      logs: string[]
      exports: Array<{ filename: string; content: string; encoding: 'utf8' | 'base64' }>
      vcdCapture: string | null
    }

    if (Array.isArray(out.logs)) logs.push(...out.logs.slice(0, MAX_LOG_LINES))
    const exportsList: ScriptExportArtifact[] = (out.exports ?? []).slice(0, MAX_EXPORTS).map((e) => {
      const bytes = Buffer.byteLength(e.content, e.encoding)
      if (bytes > MAX_EXPORT_BYTES) {
        throw new Error(`Export "${e.filename}" exceeds max size (${MAX_EXPORT_BYTES} bytes)`)
      }
      return { filename: e.filename, encoding: e.encoding, content: e.content, bytes }
    })

    if (out.vcdCapture && Buffer.byteLength(out.vcdCapture, 'utf8') > MAX_EXPORT_BYTES) {
      throw new Error(`Synthesized VCD exceeds max size (${MAX_EXPORT_BYTES} bytes)`)
    }

    return {
      ok: true,
      durationMs: Date.now() - t0,
      logs,
      exports: exportsList,
      vcdCapture: out.vcdCapture ?? null,
      returnValue,
      error: null
    }
  } catch (err) {
    return {
      ok: false,
      durationMs: Date.now() - t0,
      logs,
      exports: [],
      vcdCapture: null,
      returnValue: null,
      error: parseVmError(err, filename)
    }
  }
}
