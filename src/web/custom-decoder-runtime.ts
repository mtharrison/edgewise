/**
 * 100% MIT browser runtime for Edgewise Custom Protocol Decoders & Scripts (API v1).
 *
 * Designed to execute inside a dedicated Web Worker with locked-down globals
 * (no DOM, no network, no storage, no worker IPC access) and zero Node/GPL
 * dependencies. Matches `src/main/custom-plugins.ts` API v1 so user decoders
 * run identically on Desktop and in `/viewer/`.
 */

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

export interface ExternalAnnotation {
  start: number
  end: number
  row: number
  class: number
  text: string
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

export interface PackedWorkerTransitions {
  samplerate: number
  totalSamples: number
  initialValue: string
  truncated: boolean
  /** Interleaved `[sample0, value0, sample1, value1, ...]` 64-bit unsigned words. */
  packedData: BigUint64Array
}

export interface ParentAnnotationFrame {
  start: number
  end: number
  row: number
  class: number
  cls: number
  text: string
}

export interface WorkerDecodePayload {
  source: string
  filename: string
  samplerate: number
  totalSamples: number
  channels: number
  selectedChannels: number[]
  options: Record<string, string | number | boolean>
  transitions: PackedWorkerTransitions
  parentFrames: ParentAnnotationFrame[]
}

export interface WorkerDecodeResult {
  ok: boolean
  meta: CustomDecoderMeta | null
  rows: ExternalAnnotation[][]
  annotationCount: number
  logs: string[]
  error: PluginErrorInfo | null
}

export interface WorkerScriptDecoderSnapshot {
  id: number
  name: string
  rows: string[]
  rowItems: ParentAnnotationFrame[][]
}

export interface WorkerScriptPayload {
  source: string
  filename: string
  capture: {
    samplerate: number
    totalSamples: number
    channels: number
    durationS: number
  }
  decoders: WorkerScriptDecoderSnapshot[]
  transitions: PackedWorkerTransitions
}

export interface WorkerScriptResult {
  ok: boolean
  logs: string[]
  exports: ScriptExportArtifact[]
  vcdCapture: string | null
  returnValue: string | null
  error: PluginErrorInfo | null
}

export type WorkerRequestMessage =
  | { id: number; kind: 'decode'; payload: WorkerDecodePayload }
  | { id: number; kind: 'script'; payload: WorkerScriptPayload }

export type WorkerResponseMessage =
  | { id: number; kind: 'decode'; result: WorkerDecodeResult }
  | { id: number; kind: 'script'; result: WorkerScriptResult }

/**
 * Dangerous worker/browser globals removed from the worker scope and shadowed
 * during user script evaluation so custom decoders stay purely computational.
 */
export const BLOCKED_WORKER_GLOBALS = [
  'fetch',
  'XMLHttpRequest',
  'WebSocket',
  'EventSource',
  'importScripts',
  'indexedDB',
  'caches',
  'navigator',
  'BroadcastChannel',
  'SharedWorker',
  'Worker',
  'FileReaderSync',
  'postMessage',
  'onmessage',
  'onmessageerror',
  'addEventListener',
  'removeEventListener',
  'dispatchEvent',
  'close',
  'openDatabase',
  'location',
  'origin'
] as const

const SHADOWED_PARAMS = [
  'self',
  'window',
  'document',
  'require',
  'process',
  ...BLOCKED_WORKER_GLOBALS
] as const

/**
 * Disable network, storage, and worker-messaging globals on a dedicated worker's
 * global object BEFORE evaluating any user code. Call only after binding private
 * closure references to `postMessage` and `addEventListener`.
 */
export function lockdownWorkerScope(scope: Record<string, unknown>): void {
  for (const key of BLOCKED_WORKER_GLOBALS) {
    try {
      Object.defineProperty(scope, key, {
        value: undefined,
        writable: false,
        configurable: false,
        enumerable: false
      })
    } catch {
      try {
        scope[key] = undefined
      } catch {
        // Non-writable host property; still shadowed in the evaluator's parameter list.
      }
    }
  }
}

/** Unpack interleaved `[sample, value, ...]` `BigUint64Array` into `{ sample, value }` objects. */
export function unpackBigUint64Transitions(
  packed: BigUint64Array
): Array<{ sample: number; value: bigint }> {
  const count = Math.floor(packed.length / 2)
  const out: Array<{ sample: number; value: bigint }> = new Array(count)
  for (let i = 0; i < count; i++) {
    out[i] = {
      sample: Number(packed[i * 2]),
      value: packed[i * 2 + 1]
    }
  }
  return out
}

function classToCode(cls: unknown): number {
  if (typeof cls === 'number' && Number.isInteger(cls) && cls >= 0 && cls <= 5) return cls
  if (typeof cls === 'string') {
    const key = cls.toLowerCase() as PluginAnnotationClass
    if (key in ANN_CLASS) return ANN_CLASS[key]
  }
  return ANN_CLASS.data
}

export function normalizeDecoderMeta(raw: unknown): CustomDecoderMeta {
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

let cachedFnLineOffset: number | null = null

/** Measure the engine-specific line offset injected by `new Function(...)`. */
export function getFunctionLineOffset(): number {
  if (cachedFnLineOffset !== null) return cachedFnLineOffset
  try {
    const probe = new Function('return new Error("probe").stack\n//# sourceURL=__ew_line_probe.js') as () =>
      | string
      | undefined
    const stack = String(probe() ?? '')
    const m = stack.match(/__ew_line_probe\.js:(\d+)(?::\d+)?/)
    if (m) {
      cachedFnLineOffset = Math.max(0, Number(m[1]) - 1)
      return cachedFnLineOffset
    }
  } catch {
    // Fall back to V8 default below.
  }
  cachedFnLineOffset = 2
  return cachedFnLineOffset
}

function sanitizeSourceUrl(filename: string): string {
  const cleaned = filename.replace(/[\r\n\s]+/g, '_').replace(/[^a-zA-Z0-9._-]/g, '_')
  return cleaned || 'custom-decoder.js'
}

export function parseWorkerError(
  err: unknown,
  filename = 'custom-decoder.js',
  lineOffset = getFunctionLineOffset()
): PluginErrorInfo {
  if (!err || typeof err !== 'object') {
    return { message: String(err), line: null, column: null }
  }
  const e = err as { name?: unknown; message?: unknown; stack?: unknown }
  const stack = typeof e.stack === 'string' ? e.stack : ''
  const safeName = sanitizeSourceUrl(filename)
  const escapedSafe = safeName.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const escapedRaw = filename.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const match =
    stack.match(new RegExp(`${escapedSafe}:(\\d+)(?::(\\d+))?`)) ??
    stack.match(new RegExp(`${escapedRaw}:(\\d+)(?::(\\d+))?`)) ??
    stack.match(/<anonymous>:(\d+)(?::(\d+))?/)
  const rawLine = match ? Number(match[1]) : null
  const adjustedLine = rawLine !== null && Number.isFinite(rawLine) ? Math.max(1, rawLine - lineOffset) : null
  const column = match && match[2] ? Number(match[2]) : null
  const msg =
    typeof e.message === 'string' && e.message
      ? e.message
      : typeof e.name === 'string' && e.name
        ? e.name
        : String(err)
  return {
    message: msg || 'Runtime error',
    line: adjustedLine,
    column: column !== null && Number.isFinite(column) ? column : null,
    stack: stack ? stack.split('\n').slice(0, 6).join('\n') : undefined
  }
}

function makeSandboxConsole(logs: string[]) {
  const fmt = (args: unknown[]) =>
    args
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
  const push = (prefix: string, args: unknown[]) => {
    if (logs.length >= MAX_LOG_LINES) return
    const text = fmt(args)
    logs.push(prefix ? `[${prefix}] ${text}` : text)
  }
  return Object.freeze({
    log: (...args: unknown[]) => push('', args),
    info: (...args: unknown[]) => push('info', args),
    warn: (...args: unknown[]) => push('warn', args),
    error: (...args: unknown[]) => push('error', args)
  })
}

function byteLengthOf(content: string, encoding: 'utf8' | 'base64'): number {
  if (encoding === 'base64') {
    const cleaned = content.replace(/\s+/g, '')
    const pad = cleaned.endsWith('==') ? 2 : cleaned.endsWith('=') ? 1 : 0
    return Math.max(0, Math.floor((cleaned.length * 3) / 4) - pad)
  }
  return new TextEncoder().encode(content).byteLength
}

function makeLazyTransitionsGetter(packed: PackedWorkerTransitions) {
  let cached: {
    samplerate: number
    totalSamples: number
    initialValue: bigint
    truncated: boolean
    transitions: Array<{ sample: number; value: bigint }>
  } | null = null
  return () => {
    if (!cached) {
      cached = {
        samplerate: packed.samplerate,
        totalSamples: packed.totalSamples,
        initialValue: BigInt(packed.initialValue || '0'),
        truncated: packed.truncated,
        transitions: unpackBigUint64Transitions(packed.packedData)
      }
    }
    return cached
  }
}

/**
 * Execute an API v1 custom JS protocol decoder payload cleanly and return
 * normalized metadata and per-row annotations ready for `WasmEngine`.
 */
export function executeCustomDecoderPayload(payload: WorkerDecodePayload): WorkerDecodeResult {
  const logs: string[] = []
  const filename = payload.filename || 'custom-decoder.js'
  const safeUrl = sanitizeSourceUrl(filename)

  try {
    const sandboxConsole = makeSandboxConsole(logs)
    const ANN = Object.freeze({ ...ANN_CLASS })
    const moduleObj: { exports: Record<string, unknown> } = { exports: {} }
    const exportsObj = moduleObj.exports
    const sandboxGlobal: Record<string, unknown> = Object.assign(Object.create(null), {
      console: sandboxConsole,
      ANN,
      API_VERSION: PLUGIN_API_VERSION,
      module: moduleObj,
      exports: exportsObj
    })

    const resolveExports = (
      mod: { exports: unknown },
      exp: unknown,
      localMeta: unknown,
      localDecode: unknown,
      g: Record<string, unknown>
    ): { meta?: unknown; decode?: unknown } => {
      if (mod && mod.exports && typeof mod.exports === 'object' && Object.keys(mod.exports as object).length > 0) {
        return mod.exports as { meta?: unknown; decode?: unknown }
      }
      if (exp && typeof exp === 'object' && Object.keys(exp as object).length > 0) {
        return exp as { meta?: unknown; decode?: unknown }
      }
      if (localMeta !== undefined || localDecode !== undefined) {
        return { meta: localMeta, decode: localDecode }
      }
      return g as { meta?: unknown; decode?: unknown }
    }

    const body =
      `${payload.source}\n` +
      `;return __ewResolveExports(module, exports, typeof meta !== 'undefined' ? meta : undefined, typeof decode !== 'undefined' ? decode : undefined, globalThis);\n` +
      `//# sourceURL=${safeUrl}`

    const paramNames = [
      'globalThis',
      'console',
      'ANN',
      'API_VERSION',
      'module',
      'exports',
      '__ewResolveExports',
      ...SHADOWED_PARAMS
    ]
    const paramValues: unknown[] = [
      sandboxGlobal,
      sandboxConsole,
      ANN,
      PLUGIN_API_VERSION,
      moduleObj,
      exportsObj,
      resolveExports,
      ...SHADOWED_PARAMS.map(() => undefined)
    ]

    const runner = new Function(...paramNames, body)
    const exported = runner.apply(sandboxGlobal, paramValues) as { meta?: unknown; decode?: unknown } | null
    if (!exported || !exported.meta) {
      throw new Error('Custom decoder must define `meta` or export `{ meta, decode }`')
    }
    if (typeof exported.decode !== 'function') {
      throw new Error('Custom decoder must export a `decode(ctx)` function')
    }

    const meta = normalizeDecoderMeta(exported.meta)
    const rawAnns: Array<{
      row?: string | number
      start: number
      end: number
      kind?: unknown
      cls?: unknown
      class?: unknown
      text: unknown
    }> = []

    const getTransitions = makeLazyTransitionsGetter(payload.transitions)
    const ctx = {
      apiVersion: PLUGIN_API_VERSION,
      samplerate: payload.samplerate,
      totalSamples: payload.totalSamples,
      channels: payload.channels,
      selectedChannels: payload.selectedChannels.slice(),
      options: { ...payload.options },
      emit: (ann: {
        row?: string | number
        start: number
        end: number
        kind?: unknown
        cls?: unknown
        class?: unknown
        text: unknown
      }) => {
        if (rawAnns.length < MAX_ANNOTATIONS) rawAnns.push(ann)
      },
      getTransitions,
      getParentFrames: (limit?: number) =>
        typeof limit === 'number' ? payload.parentFrames.slice(0, limit) : payload.parentFrames.slice()
    }

    exported.decode(ctx)

    const rowMap = new Map<string, number>()
    meta.rows.forEach((r, i) => rowMap.set(r, i))
    const rowBuckets: ExternalAnnotation[][] = meta.rows.map(() => [])
    let totalCount = 0

    for (const ann of rawAnns) {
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

    return {
      ok: true,
      meta,
      rows: rowBuckets,
      annotationCount: totalCount,
      logs,
      error: null
    }
  } catch (err) {
    return {
      ok: false,
      meta: null,
      rows: [],
      annotationCount: 0,
      logs,
      error: parseWorkerError(err, filename)
    }
  }
}

/**
 * Execute a user-triggered API v1 script payload against pre-fetched capture
 * and decoder snapshots.
 */
export function executeUserScriptPayload(payload: WorkerScriptPayload): WorkerScriptResult {
  const logs: string[] = []
  const filename = payload.filename || 'script.js'
  const safeUrl = sanitizeSourceUrl(filename)

  try {
    const sandboxConsole = makeSandboxConsole(logs)
    const ANN = Object.freeze({ ...ANN_CLASS })
    const exportsList: ScriptExportArtifact[] = []
    let vcdCapture: string | null = null

    const captureObj = Object.freeze({ ...payload.capture })
    const decodersArr = Object.freeze(
      payload.decoders.map((d) =>
        Object.freeze({
          id: d.id,
          name: d.name,
          rows: Object.freeze(d.rows.slice()),
          getAnnotations: (row: number | string = 0, limit = 10_000) => {
            const idx = typeof row === 'number' ? row : Math.max(0, d.rows.indexOf(row))
            const list = d.rowItems[idx] ?? []
            return list.slice(0, Math.min(Math.max(1, limit), 50_000))
          }
        })
      )
    )
    const getTransitions = makeLazyTransitionsGetter(payload.transitions)
    const exportFile = (name: string, content: string, encoding: 'utf8' | 'base64' = 'utf8') => {
      if (exportsList.length >= MAX_EXPORTS) {
        throw new Error(`Exceeded maximum exports per script run (${MAX_EXPORTS})`)
      }
      const safeName = String(name || 'export.txt').replace(/[\\/]/g, '_').trim() || 'export.txt'
      const enc: 'utf8' | 'base64' = encoding === 'base64' ? 'base64' : 'utf8'
      const text = String(content)
      const bytes = byteLengthOf(text, enc)
      if (bytes > MAX_EXPORT_BYTES) {
        throw new Error(`Export "${safeName}" exceeds max size (${MAX_EXPORT_BYTES} bytes)`)
      }
      exportsList.push({ filename: safeName, content: text, encoding: enc, bytes })
    }
    const synthesizeVcd = (text: string) => {
      const s = String(text ?? '')
      if (!s.includes('$timescale') || !s.includes('$enddefinitions')) {
        throw new Error('synthesizeVcd() requires valid VCD text with $timescale and $enddefinitions')
      }
      if (byteLengthOf(s, 'utf8') > MAX_EXPORT_BYTES) {
        throw new Error(`Synthesized VCD exceeds max size (${MAX_EXPORT_BYTES} bytes)`)
      }
      vcdCapture = s
    }

    const sandboxGlobal: Record<string, unknown> = Object.assign(Object.create(null), {
      console: sandboxConsole,
      ANN,
      API_VERSION: PLUGIN_API_VERSION,
      capture: captureObj,
      decoders: decodersArr,
      getTransitions,
      exportFile,
      synthesizeVcd
    })

    const body = `${payload.source}\n//# sourceURL=${safeUrl}`
    const paramNames = [
      'globalThis',
      'console',
      'ANN',
      'API_VERSION',
      'capture',
      'decoders',
      'getTransitions',
      'exportFile',
      'synthesizeVcd',
      ...SHADOWED_PARAMS
    ]
    const paramValues: unknown[] = [
      sandboxGlobal,
      sandboxConsole,
      ANN,
      PLUGIN_API_VERSION,
      captureObj,
      decodersArr,
      getTransitions,
      exportFile,
      synthesizeVcd,
      ...SHADOWED_PARAMS.map(() => undefined)
    ]

    const runner = new Function(...paramNames, body)
    const rawReturn = runner.apply(sandboxGlobal, paramValues)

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

    return {
      ok: true,
      logs,
      exports: exportsList,
      vcdCapture,
      returnValue,
      error: null
    }
  } catch (err) {
    return {
      ok: false,
      logs,
      exports: [],
      vcdCapture: null,
      returnValue: null,
      error: parseWorkerError(err, filename)
    }
  }
}
