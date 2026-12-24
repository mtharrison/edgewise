/**
 * Lazy-loaded, 100% MIT Web Worker host for Custom JS Decoders & Scripts (API v1)
 * in Edgewise's `/viewer/` WebAssembly app.
 *
 * - Zero eager overhead: no Web Worker is created until the first explicit run.
 * - Preemptive timeout isolation: hung or infinite-loop scripts are terminated
 *   immediately via `worker.terminate()` without freezing the UI.
 * - Writes annotations directly into `WasmEngine` via its external decoder bridge
 *   so custom decoders render identically to native Rust decoders on the canvas,
 *   Decoded Data table, search, and Packets inspector.
 */

import {
  DEFAULT_TIMEOUT_MS,
  type CustomDecoderRunRequest,
  type CustomDecoderRunResult,
  type ExternalAnnotation,
  type ScriptRunRequest,
  type ScriptRunResult,
  type WorkerDecodeResult,
  type WorkerRequestMessage,
  type WorkerResponseMessage,
  type WorkerScriptResult
} from './custom-decoder-runtime'

export type {
  ActiveDecoderSummary,
  CustomDecoderMeta,
  CustomDecoderRunRequest,
  CustomDecoderRunResult,
  ExternalAnnotation,
  PluginErrorInfo,
  ScriptExportArtifact,
  ScriptRunRequest,
  ScriptRunResult
} from './custom-decoder-runtime'

export interface WebEnginePluginBridge {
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
    data: BigUint64Array
  }
  annotationPage: (
    id: number,
    row: number,
    offset: number,
    limit: number
  ) => {
    total: number
    items: ExternalAnnotation[]
  }
  addExternalDecoder: (kind: string, name: string, rowNames: string[]) => number
  updateExternalDecoder: (id: number, name: string, rowNames: string[]) => void
  setExternalDecoderBusy: (id: number, busy: boolean) => void
  setExternalAnnotations: (id: number, rows: ExternalAnnotation[][]) => void
}

/** Minimal Worker interface so tests can inject a deterministic worker double. */
export interface WorkerLike {
  postMessage: (message: WorkerRequestMessage, transfer?: Transferable[]) => void
  terminate: () => void
  addEventListener: {
    (type: 'message', listener: (ev: { data: WorkerResponseMessage }) => void): void
    (type: 'error', listener: (ev: { message?: string; error?: unknown }) => void): void
  }
}

export type WorkerFactory = () => WorkerLike

function defaultWorkerFactory(): WorkerLike {
  return new Worker(new URL('./custom-decoder-worker.ts', import.meta.url), {
    type: 'module'
  }) as unknown as WorkerLike
}

interface PendingJob {
  resolve: (res: WorkerResponseMessage) => void
  reject: (err: Error) => void
  timer: ReturnType<typeof setTimeout>
}

export class WebCustomDecoderHost {
  private readonly engine: WebEnginePluginBridge
  private readonly workerFactory: WorkerFactory
  private worker: WorkerLike | null = null
  private nextId = 1
  private pending = new Map<number, PendingJob>()
  private queue: Promise<void> = Promise.resolve()

  constructor(engine: WebEnginePluginBridge, workerFactory: WorkerFactory = defaultWorkerFactory) {
    this.engine = engine
    this.workerFactory = workerFactory
  }

  /** True once a Web Worker has been lazily spawned and is currently alive. */
  hasActiveWorker(): boolean {
    return this.worker !== null
  }

  private ensureWorker(): WorkerLike {
    if (this.worker) return this.worker
    const w = this.workerFactory()
    w.addEventListener('message', (ev) => {
      const msg = ev.data
      if (!msg || typeof msg.id !== 'number') return
      const job = this.pending.get(msg.id)
      if (!job) return
      this.pending.delete(msg.id)
      clearTimeout(job.timer)
      job.resolve(msg)
    })
    w.addEventListener('error', (ev) => {
      const detail = ev?.message || (ev?.error instanceof Error ? ev.error.message : 'Custom decoder worker crashed')
      this.resetWorker(new Error(detail))
    })
    this.worker = w
    return w
  }

  private resetWorker(reason: Error): void {
    const w = this.worker
    this.worker = null
    if (w) {
      try {
        w.terminate()
      } catch {
        // Ignore terminate errors on already-dead workers.
      }
    }
    for (const [, job] of this.pending) {
      clearTimeout(job.timer)
      job.reject(reason)
    }
    this.pending.clear()
  }

  private dispatch(
    msg: Omit<WorkerRequestMessage, 'id'>,
    timeoutMs: number,
    transfer?: Transferable[]
  ): Promise<WorkerResponseMessage> {
    const run = (): Promise<WorkerResponseMessage> =>
      new Promise((resolve, reject) => {
        const w = this.ensureWorker()
        const id = this.nextId++
        const timer = setTimeout(() => {
          this.pending.delete(id)
          this.resetWorker(new Error(`Custom decoder timed out after ${timeoutMs} ms`))
          reject(new Error(`Custom decoder timed out after ${timeoutMs} ms`))
        }, timeoutMs)

        this.pending.set(id, { resolve, reject, timer })
        try {
          const fullMsg = { ...msg, id } as WorkerRequestMessage
          if (transfer && transfer.length > 0) {
            w.postMessage(fullMsg, transfer)
          } else {
            w.postMessage(fullMsg)
          }
        } catch (err) {
          this.pending.delete(id)
          clearTimeout(timer)
          reject(err instanceof Error ? err : new Error(String(err)))
        }
      })

    // Serialize worker invocations so a timeout kill never collides with a sibling run.
    const next = this.queue.then(run, run)
    this.queue = next.then(
      () => undefined,
      () => undefined
    )
    return next
  }

  async runCustomDecoder(req: CustomDecoderRunRequest): Promise<CustomDecoderRunResult> {
    const t0 = Date.now()
    const filename = req.filename || 'custom-decoder.js'
    const timeoutMs = Math.max(50, Math.min(30_000, req.timeoutMs ?? DEFAULT_TIMEOUT_MS))
    let decoderId: number | null = typeof req.decoderId === 'number' ? req.decoderId : null

    try {
      if (decoderId !== null) this.engine.setExternalDecoderBusy(decoderId, true)

      const st = this.engine.status()
      const channels = Array.isArray(req.channels) && req.channels.length > 0 ? req.channels : [0]
      let mask = 0n
      for (const ch of channels) {
        if (Number.isInteger(ch) && ch >= 0 && ch < 64) mask |= 1n << BigInt(ch)
      }

      const packed = this.engine.extractTransitions(mask, req.maxTransitions ?? 250_000)
      const parentFrames =
        typeof req.parentDecoderId === 'number'
          ? this.engine.annotationPage(req.parentDecoderId, req.parentRow ?? 0, 0, 50_000).items.map((item) => ({
              start: item.start,
              end: item.end,
              row: item.row,
              class: item.class,
              cls: item.class,
              text: item.text
            }))
          : []

      const transfer: Transferable[] =
        packed.data instanceof BigUint64Array && packed.data.buffer instanceof ArrayBuffer
          ? [packed.data.buffer]
          : []

      const reply = await this.dispatch(
        {
          kind: 'decode',
          payload: {
            source: req.source,
            filename,
            samplerate: st.samplerate,
            totalSamples: st.samples,
            channels: st.channels,
            selectedChannels: channels.slice(),
            options: req.options ?? {},
            transitions: {
              samplerate: packed.samplerate,
              totalSamples: packed.totalSamples,
              initialValue: packed.initialValue,
              truncated: packed.truncated,
              packedData: packed.data
            },
            parentFrames
          }
        },
        timeoutMs,
        transfer
      )

      const result = reply.result as WorkerDecodeResult
      if (!result.ok || !result.meta) {
        if (decoderId !== null) this.engine.setExternalDecoderBusy(decoderId, false)
        return {
          ok: false,
          decoderId,
          meta: null,
          annotationCount: 0,
          durationMs: Date.now() - t0,
          logs: result.logs ?? [],
          error: result.error ?? { message: 'Custom decoder failed', line: null, column: null }
        }
      }

      if (decoderId === null) {
        decoderId = this.engine.addExternalDecoder(`custom:${result.meta.id}`, result.meta.name, result.meta.rows)
      } else {
        this.engine.updateExternalDecoder(decoderId, result.meta.name, result.meta.rows)
      }
      this.engine.setExternalAnnotations(decoderId, result.rows)
      this.engine.setExternalDecoderBusy(decoderId, false)

      return {
        ok: true,
        decoderId,
        meta: result.meta,
        annotationCount: result.annotationCount,
        durationMs: Date.now() - t0,
        logs: result.logs,
        error: null
      }
    } catch (err) {
      if (decoderId !== null) this.engine.setExternalDecoderBusy(decoderId, false)
      return {
        ok: false,
        decoderId,
        meta: null,
        annotationCount: 0,
        durationMs: Date.now() - t0,
        logs: [],
        error: {
          message: err instanceof Error ? err.message : String(err),
          line: null,
          column: null
        }
      }
    }
  }

  async runUserScript(req: ScriptRunRequest): Promise<ScriptRunResult> {
    const t0 = Date.now()
    const filename = req.filename || 'script.js'
    const timeoutMs = Math.max(50, Math.min(30_000, req.timeoutMs ?? DEFAULT_TIMEOUT_MS))

    try {
      const st = this.engine.status()
      const preDecoders = (req.decoders ?? []).map((d) => ({
        id: d.id,
        name: d.name,
        rows: d.rows.slice(),
        rowItems: d.rows.map((_r, rowIdx) =>
          this.engine.annotationPage(d.id, rowIdx, 0, 10_000).items.map((item) => ({
            start: item.start,
            end: item.end,
            row: item.row,
            class: item.class,
            cls: item.class,
            text: item.text
          }))
        )
      }))

      const packed = this.engine.extractTransitions(0xffn, req.maxTransitions ?? 100_000)
      const transfer: Transferable[] =
        packed.data instanceof BigUint64Array && packed.data.buffer instanceof ArrayBuffer
          ? [packed.data.buffer]
          : []

      const reply = await this.dispatch(
        {
          kind: 'script',
          payload: {
            source: req.source,
            filename,
            capture: {
              samplerate: st.samplerate,
              totalSamples: st.samples,
              channels: st.channels,
              durationS: st.samplerate > 0 ? st.samples / st.samplerate : 0
            },
            decoders: preDecoders,
            transitions: {
              samplerate: packed.samplerate,
              totalSamples: packed.totalSamples,
              initialValue: packed.initialValue,
              truncated: packed.truncated,
              packedData: packed.data
            }
          }
        },
        timeoutMs,
        transfer
      )

      const result = reply.result as WorkerScriptResult
      return {
        ok: result.ok,
        durationMs: Date.now() - t0,
        logs: result.logs,
        exports: result.exports,
        vcdCapture: result.vcdCapture,
        returnValue: result.returnValue,
        error: result.error
      }
    } catch (err) {
      return {
        ok: false,
        durationMs: Date.now() - t0,
        logs: [],
        exports: [],
        vcdCapture: null,
        returnValue: null,
        error: {
          message: err instanceof Error ? err.message : String(err),
          line: null,
          column: null
        }
      }
    }
  }

  dispose(): void {
    this.resetWorker(new Error('Custom decoder host disposed'))
  }
}
