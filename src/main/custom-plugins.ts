/**
 * Sandboxed JavaScript custom protocol decoder & user-triggered script host (API v1).
 *
 * Runs user-supplied JS in an isolated Node `vm` context with a strict execution
 * timeout and no access to `require`, `process`, `fs`, or child processes.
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
 * into plain JS `{ sample, value }` entries.
 */
export function unpackTransitions(buf: Buffer): Array<{ sample: number; value: bigint }> {
  const count = Math.floor(buf.length / 16)
  const out: Array<{ sample: number; value: bigint }> = new Array(count)
  for (let i = 0; i < count; i++) {
    const off = i * 16
    const sample = Number(buf.readBigUInt64LE(off))
    const value = buf.readBigUInt64LE(off + 8)
    out[i] = { sample, value }
  }
  return out
}

/**
 * Extract a concise `{ message, line, column }` from a Node `vm` error.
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
  const msg = typeof e.message === 'string' && e.message ? e.message : typeof e.name === 'string' && e.name ? e.name : String(err)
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

function makeSafeLogger(logs: string[]) {
  const push = (prefix: string, args: unknown[]) => {
    if (logs.length >= MAX_LOG_LINES) return
    const text = args
      .map((a) => {
        if (typeof a === 'string') return a
        if (typeof a === 'bigint') return a.toString()
        try {
          return JSON.stringify(a)
        } catch {
          return String(a)
        }
      })
      .join(' ')
    logs.push(prefix ? `[${prefix}] ${text}` : text)
  }
  return Object.freeze({
    log: (...args: unknown[]) => push('', args),
    info: (...args: unknown[]) => push('info', args),
    warn: (...args: unknown[]) => push('warn', args),
    error: (...args: unknown[]) => push('error', args)
  })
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

function createSandbox(extra: Record<string, unknown>) {
  const sandbox: Record<string, unknown> = {
    Math,
    Date,
    JSON,
    Number,
    String,
    Boolean,
    Array,
    Object,
    Map,
    Set,
    RegExp,
    Error,
    TypeError,
    RangeError,
    BigInt,
    Uint8Array,
    Int32Array,
    Float64Array,
    parseInt,
    parseFloat,
    isNaN,
    isFinite,
    ANN: Object.freeze({ ...ANN_CLASS }),
    API_VERSION: PLUGIN_API_VERSION,
    module: { exports: {} },
    exports: {},
    ...extra
  }
  return vm.createContext(sandbox, {
    codeGeneration: { strings: false, wasm: false }
  })
}

function extractModuleExports(ctx: vm.Context): Record<string, unknown> {
  const mod = ctx.module as { exports?: unknown } | undefined
  if (mod && mod.exports && typeof mod.exports === 'object' && Object.keys(mod.exports).length > 0) {
    return mod.exports as Record<string, unknown>
  }
  const ex = ctx.exports as Record<string, unknown> | undefined
  if (ex && typeof ex === 'object' && Object.keys(ex).length > 0) {
    return ex
  }
  return ctx as Record<string, unknown>
}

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
  const logs: string[] = []
  let decoderId: number | null = typeof req.decoderId === 'number' ? req.decoderId : null

  try {
    if (decoderId !== null) engine.setExternalDecoderBusy(decoderId, true)

    const ctx = createSandbox({ console: makeSafeLogger(logs) })
    const script = new vm.Script(req.source, { filename })
    script.runInContext(ctx, { timeout })

    const exported = extractModuleExports(ctx)
    const meta = normalizeDecoderMeta(exported.meta)
    const decodeFn = exported.decode
    if (typeof decodeFn !== 'function') {
      throw new Error('Custom decoder must export a `decode(ctx)` function')
    }

    const st = engine.status()
    const rowMap = new Map<string, number>()
    meta.rows.forEach((r, i) => rowMap.set(r, i))
    const rowBuckets: Array<Array<{ start: number; end: number; row: number; class: number; text: string }>> = meta.rows.map(() => [])
    let totalCount = 0

    const emit = (ann: { row?: string | number; start: number; end: number; kind?: unknown; cls?: unknown; class?: unknown; text: unknown }) => {
      if (totalCount >= MAX_ANNOTATIONS) return
      if (!ann || typeof ann !== 'object') return
      const start = Math.max(0, Math.floor(Number(ann.start)))
      const end = Math.max(start, Math.floor(Number(ann.end)))
      if (!Number.isFinite(start) || !Number.isFinite(end)) return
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

    const channels = Array.isArray(req.channels) && req.channels.length > 0 ? req.channels : [0]
    let mask = 0n
    for (const ch of channels) {
      if (Number.isInteger(ch) && ch >= 0 && ch < 64) mask |= 1n << BigInt(ch)
    }

    const getTransitions = (overrideChannels?: number[]) => {
      let m = mask
      if (Array.isArray(overrideChannels) && overrideChannels.length > 0) {
        m = 0n
        for (const ch of overrideChannels) {
          if (Number.isInteger(ch) && ch >= 0 && ch < 64) m |= 1n << BigInt(ch)
        }
      }
      const packed = engine.extractTransitions(m, req.maxTransitions ?? 250_000)
      return {
        samplerate: packed.samplerate,
        totalSamples: packed.totalSamples,
        initialValue: BigInt(packed.initialValue),
        truncated: packed.truncated,
        transitions: unpackTransitions(packed.data)
      }
    }

    const getParentFrames = (limit = 10_000) => {
      if (typeof req.parentDecoderId !== 'number') return []
      const page = engine.annotationPage(req.parentDecoderId, req.parentRow ?? 0, 0, Math.min(limit, 50_000))
      return page.items.map((item) => ({
        start: item.start,
        end: item.end,
        row: item.row,
        class: item.class,
        cls: item.class,
        text: item.text
      }))
    }

    const decodeCtx = {
      apiVersion: PLUGIN_API_VERSION,
      samplerate: st.samplerate,
      totalSamples: st.samples,
      channels: st.channels,
      selectedChannels: channels.slice(),
      options: { ...(req.options ?? {}) },
      emit,
      getTransitions,
      getParentFrames
    }

    ;(ctx as Record<string, unknown>).__edgewise_decode__ = decodeFn
    ;(ctx as Record<string, unknown>).__edgewise_ctx__ = decodeCtx
    new vm.Script('__edgewise_decode__(__edgewise_ctx__)', { filename: `${filename}:call` }).runInContext(ctx, {
      timeout
    })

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
 * Run a user-triggered JS script (API v1) with read-only access to the active
 * capture & decoded frames, plus queued file exports and optional VCD synthesis.
 */
export function runUserScript(engine: EnginePluginBridge, req: ScriptRunRequest): ScriptRunResult {
  const t0 = Date.now()
  const filename = req.filename || 'script.js'
  const timeout = Math.max(50, Math.min(30_000, req.timeoutMs ?? DEFAULT_TIMEOUT_MS))
  const logs: string[] = []
  const exportsList: ScriptExportArtifact[] = []
  let vcdCapture: string | null = null

  try {
    const st = engine.status()
    const decoders = (req.decoders ?? []).map((d) =>
      Object.freeze({
        id: d.id,
        name: d.name,
        rows: Object.freeze(d.rows.slice()),
        getAnnotations: (row = 0, limit = 10_000) => {
          const rowIdx = typeof row === 'number' ? row : Math.max(0, d.rows.indexOf(row))
          const page = engine.annotationPage(d.id, rowIdx, 0, Math.min(Math.max(1, limit), 50_000))
          return page.items.map((item) => ({
            start: item.start,
            end: item.end,
            row: item.row,
            class: item.class,
            cls: item.class,
            text: item.text
          }))
        }
      })
    )

    const exportFile = (name: string, content: string | Uint8Array, encoding: 'utf8' | 'base64' = 'utf8') => {
      if (exportsList.length >= MAX_EXPORTS) {
        throw new Error(`Exceeded maximum exports per script run (${MAX_EXPORTS})`)
      }
      const safeName = String(name || 'export.txt').replace(/[\\/]/g, '_').trim() || 'export.txt'
      let encoded: string
      let enc: 'utf8' | 'base64' = encoding
      let bytes: number
      if (content instanceof Uint8Array) {
        const buf = Buffer.from(content)
        bytes = buf.byteLength
        encoded = buf.toString('base64')
        enc = 'base64'
      } else {
        const str = String(content)
        bytes = Buffer.byteLength(str, encoding)
        encoded = str
      }
      if (bytes > MAX_EXPORT_BYTES) {
        throw new Error(`Export "${safeName}" exceeds max size (${MAX_EXPORT_BYTES} bytes)`)
      }
      exportsList.push({ filename: safeName, encoding: enc, content: encoded, bytes })
    }

    const synthesizeVcd = (text: string) => {
      const s = String(text ?? '')
      if (!s.includes('$timescale') || !s.includes('$enddefinitions')) {
        throw new Error('synthesizeVcd() requires valid VCD text with $timescale and $enddefinitions')
      }
      if (Buffer.byteLength(s, 'utf8') > MAX_EXPORT_BYTES) {
        throw new Error(`Synthesized VCD exceeds max size (${MAX_EXPORT_BYTES} bytes)`)
      }
      vcdCapture = s
    }

    const getTransitions = (channelIndices: number[] = [0], maxTransitions?: number) => {
      let mask = 0n
      for (const ch of channelIndices) {
        if (Number.isInteger(ch) && ch >= 0 && ch < 64) mask |= 1n << BigInt(ch)
      }
      const packed = engine.extractTransitions(mask, maxTransitions ?? req.maxTransitions ?? 250_000)
      return {
        samplerate: packed.samplerate,
        totalSamples: packed.totalSamples,
        initialValue: BigInt(packed.initialValue),
        truncated: packed.truncated,
        transitions: unpackTransitions(packed.data)
      }
    }

    const ctx = createSandbox({
      console: makeSafeLogger(logs),
      capture: Object.freeze({
        samplerate: st.samplerate,
        totalSamples: st.samples,
        channels: st.channels,
        durationS: st.samplerate > 0 ? st.samples / st.samplerate : 0
      }),
      decoders: Object.freeze(decoders),
      getTransitions,
      exportFile,
      synthesizeVcd
    })

    const script = new vm.Script(req.source, { filename })
    const result = script.runInContext(ctx, { timeout })

    let returnValue: string | null = null
    if (result !== undefined) {
      if (typeof result === 'string') returnValue = result
      else if (typeof result === 'bigint') returnValue = result.toString()
      else {
        try {
          returnValue = JSON.stringify(result, null, 2)
        } catch {
          returnValue = String(result)
        }
      }
    }

    return {
      ok: true,
      durationMs: Date.now() - t0,
      logs,
      exports: exportsList,
      vcdCapture,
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
