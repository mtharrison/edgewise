import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import {
  WebCustomDecoderHost,
  type ExternalAnnotation,
  type WebEnginePluginBridge,
  type WorkerFactory,
  type WorkerLike
} from './custom-decoder-host'
import {
  BLOCKED_WORKER_GLOBALS,
  PLUGIN_API_VERSION,
  executeCustomDecoderPayload,
  executeUserScriptPayload,
  lockdownWorkerScope,
  unpackBigUint64Transitions,
  type WorkerRequestMessage,
  type WorkerResponseMessage
} from './custom-decoder-runtime'
import { CUSTOM_DECODER_TEMPLATES } from '../renderer/src/customDecoderTemplates'

function packInterleaved(entries: Array<[number, bigint]>): BigUint64Array {
  const out = new BigUint64Array(entries.length * 2)
  for (let i = 0; i < entries.length; i++) {
    out[i * 2] = BigInt(entries[i][0])
    out[i * 2 + 1] = BigInt.asUintN(64, entries[i][1])
  }
  return out
}

function makeMockWebEngine(opts?: {
  samplerate?: number
  samples?: number
  channels?: number
  initialValue?: bigint
  transitions?: Array<[number, bigint]>
  parentFrames?: Array<{ start: number; end: number; row?: number; class: number; text: string }>
}) {
  const samplerate = opts?.samplerate ?? 1_000_000
  const samples = opts?.samples ?? 1000
  const channels = opts?.channels ?? 8
  const initialValue = (opts?.initialValue ?? 0n).toString()
  const parentFrames = (opts?.parentFrames ?? []).map((f) => ({ row: 0, ...f }))

  let nextId = 10
  const decoders = new Map<
    number,
    { kind: string; name: string; rows: string[]; busy: boolean; anns: ExternalAnnotation[][] }
  >()
  const extractCalls: Array<{ mask: bigint; maxTransitions?: number }> = []

  const engine: WebEnginePluginBridge = {
    status: () => ({ samplerate, samples, channels }),
    extractTransitions: (mask, maxTransitions) => {
      extractCalls.push({ mask, maxTransitions })
      return {
        captureId: 1,
        samplerate,
        totalSamples: samples,
        channels,
        initialValue,
        truncated: false,
        transitionCount: opts?.transitions?.length ?? 0,
        // Return a fresh copy per call to match real WASM allocation & transfer semantics.
        data: packInterleaved(opts?.transitions ?? [])
      }
    },
    annotationPage: (_id, _row, offset, limit) => ({
      total: parentFrames.length,
      items: parentFrames.slice(offset, offset + limit)
    }),
    addExternalDecoder: (kind, name, rowNames) => {
      const id = nextId++
      decoders.set(id, { kind, name, rows: rowNames, busy: false, anns: [] })
      return id
    },
    updateExternalDecoder: (id, name, rowNames) => {
      const d = decoders.get(id)
      if (d) {
        d.name = name
        d.rows = rowNames
      }
    },
    setExternalDecoderBusy: (id, busy) => {
      const d = decoders.get(id)
      if (d) d.busy = busy
    },
    setExternalAnnotations: (id, rows) => {
      const d = decoders.get(id)
      if (d) d.anns = rows
    }
  }

  return { engine, decoders, extractCalls }
}

/**
 * In-process Worker adapter executing the exact `custom-decoder-runtime.ts`
 * logic asynchronously over the same message protocol as `custom-decoder-worker.ts`.
 */
function createRuntimeWorkerFactory(opts?: { hangOnRun?: number; crashOnRun?: number }) {
  let created = 0
  let terminated = 0
  let runCounter = 0

  const factory: WorkerFactory = () => {
    created++
    let alive = true
    const messageListeners: Array<(ev: { data: WorkerResponseMessage }) => void> = []
    const errorListeners: Array<(ev: { message?: string; error?: unknown }) => void> = []

    const worker: WorkerLike = {
      addEventListener: ((type: string, listener: any) => {
        if (type === 'message') messageListeners.push(listener)
        else if (type === 'error') errorListeners.push(listener)
      }) as WorkerLike['addEventListener'],
      postMessage: (msg: WorkerRequestMessage) => {
        runCounter++
        const thisRun = runCounter
        if (!alive) return
        if (opts?.hangOnRun === thisRun) {
          // Simulate an infinite loop inside the worker that never replies.
          return
        }
        if (opts?.crashOnRun === thisRun) {
          queueMicrotask(() => {
            if (!alive) return
            for (const l of errorListeners) l({ message: 'Simulated worker crash' })
          })
          return
        }
        queueMicrotask(() => {
          if (!alive) return
          const reply: WorkerResponseMessage =
            msg.kind === 'decode'
              ? { id: msg.id, kind: 'decode', result: executeCustomDecoderPayload(msg.payload) }
              : { id: msg.id, kind: 'script', result: executeUserScriptPayload(msg.payload) }
          for (const l of messageListeners) l({ data: reply })
        })
      },
      terminate: () => {
        if (alive) {
          alive = false
          terminated++
        }
      }
    }
    return worker
  }

  return {
    factory,
    stats: () => ({ created, terminated })
  }
}

const examplesDir = join(process.cwd(), 'examples', 'scripts')

describe('WebCustomDecoderHost (100% MIT lazy Web Worker runner)', () => {
  it('stays completely lazy until the user explicitly runs a decoder or script', async () => {
    const { engine } = makeMockWebEngine({
      transitions: [
        [10, 1n],
        [20, 0n]
      ]
    })
    const { factory, stats } = createRuntimeWorkerFactory()
    const host = new WebCustomDecoderHost(engine, factory)

    // Constructing the host must create 0 workers (zero initial page-load overhead).
    expect(host.hasActiveWorker()).toBe(false)
    expect(stats().created).toBe(0)

    const res = await host.runCustomDecoder({
      source: CUSTOM_DECODER_TEMPLATES[0].source,
      channels: [0]
    })
    expect(res.ok).toBe(true)
    expect(host.hasActiveWorker()).toBe(true)
    expect(stats().created).toBe(1)

    // Subsequent runs reuse the existing healthy worker.
    const res2 = await host.runCustomDecoder({
      source: CUSTOM_DECODER_TEMPLATES[0].source,
      decoderId: res.decoderId,
      channels: [0]
    })
    expect(res2.ok).toBe(true)
    expect(stats().created).toBe(1)

    host.dispose()
    expect(host.hasActiveWorker()).toBe(false)
    expect(stats().terminated).toBe(1)
  })

  it('matches desktop custom-plugins API v1 on raw & stacked example decoders and live-reloads in place', async () => {
    const pulseSrc = readFileSync(join(examplesDir, 'decoder-pulse-width.js'), 'utf8')
    const { engine, decoders } = makeMockWebEngine({
      samplerate: 1_000_000,
      samples: 100,
      transitions: [
        [10, 1n],
        [11, 0n], // 1 us -> warn
        [20, 1n],
        [30, 0n] // 10 us -> data
      ]
    })
    const { factory } = createRuntimeWorkerFactory()
    const host = new WebCustomDecoderHost(engine, factory)

    const first = await host.runCustomDecoder({ source: pulseSrc, channels: [0] })
    expect(first.error).toBeNull()
    expect(first.ok).toBe(true)
    expect(first.meta?.apiVersion).toBe(PLUGIN_API_VERSION)
    expect(first.decoderId).toBe(10)
    expect(first.annotationCount).toBe(3)
    const inst = decoders.get(10)!
    expect(inst.kind).toBe('custom:pulse_width_demo')
    expect(inst.rows).toEqual(['Pulses', 'Summary'])
    expect(inst.busy).toBe(false)
    expect(inst.anns[0]).toEqual([
      { start: 10, end: 11, row: 0, class: 4, text: '1.0 µs' },
      { start: 20, end: 30, row: 0, class: 0, text: '10.0 µs' }
    ])
    expect(inst.anns[1][0].text).toBe('2 pulses on D0')

    // Live-reload updates the same external decoder instance in place.
    const second = await host.runCustomDecoder({ source: pulseSrc, decoderId: first.decoderId, channels: [0] })
    expect(second.ok).toBe(true)
    expect(second.decoderId).toBe(10)
    expect(decoders.size).toBe(1)

    // Stacked frame grouper matches desktop output verbatim.
    const stackedSrc = readFileSync(join(examplesDir, 'decoder-stacked-frames.js'), 'utf8')
    const stackedMock = makeMockWebEngine({
      samplerate: 1_000_000,
      samples: 2000,
      parentFrames: [
        { start: 10, end: 20, class: 0, text: 'A' },
        { start: 30, end: 40, class: 0, text: 'B' },
        { start: 500, end: 510, class: 5, text: 'ERR' }
      ]
    })
    const stackedHost = new WebCustomDecoderHost(stackedMock.engine, factory)
    const stackedRes = await stackedHost.runCustomDecoder({
      source: stackedSrc,
      parentDecoderId: 1,
      parentRow: 0
    })
    expect(stackedRes.error).toBeNull()
    expect(stackedRes.ok).toBe(true)
    expect(stackedRes.annotationCount).toBe(2)
    expect(stackedMock.decoders.get(stackedRes.decoderId!)!.anns[0]).toEqual([
      { start: 10, end: 40, row: 0, class: 2, text: 'PKT #0 (2): A B' },
      { start: 500, end: 510, row: 0, class: 5, text: 'PKT #1 (1): ERR' }
    ])
  })

  it('runs all 4 built-in clean-room MIT starter templates cleanly', async () => {
    const { factory } = createRuntimeWorkerFactory()

    // 1. Pulse Width & Glitch Detector
    const pulseMock = makeMockWebEngine({
      samplerate: 1_000_000,
      samples: 200,
      transitions: [
        [10, 1n],
        [11, 0n],
        [40, 1n],
        [55, 0n]
      ]
    })
    const pulseHost = new WebCustomDecoderHost(pulseMock.engine, factory)
    const rPulse = await pulseHost.runCustomDecoder({
      source: CUSTOM_DECODER_TEMPLATES.find((t) => t.id === 'pulse_width_custom')!.source,
      channels: [0]
    })
    expect(rPulse.ok).toBe(true)
    expect(pulseMock.decoders.get(rPulse.decoderId!)!.anns[0].map((a) => [a.text, a.class])).toEqual([
      ['1.0 µs', 4],
      ['15.0 µs', 0]
    ])
    expect(pulseMock.decoders.get(rPulse.decoderId!)!.anns[1][0].text).toContain('1 short')

    // 2. Edge & Frequency Counter (100 kHz square wave on D7 @ 1 MHz = 10 samples/period)
    const edgeMock = makeMockWebEngine({
      samplerate: 1_000_000,
      samples: 100,
      transitions: [
        [10, 1n << 7n],
        [15, 0n],
        [20, 1n << 7n],
        [25, 0n],
        [30, 1n << 7n],
        [35, 0n]
      ]
    })
    const edgeHost = new WebCustomDecoderHost(edgeMock.engine, factory)
    const rEdge = await edgeHost.runCustomDecoder({
      source: CUSTOM_DECODER_TEMPLATES.find((t) => t.id === 'edge_counter_custom')!.source,
      channels: [7]
    })
    expect(rEdge.ok).toBe(true)
    expect(edgeMock.decoders.get(rEdge.decoderId!)!.anns[0].map((a) => a.text)).toEqual(['100.0 kHz', '100.0 kHz'])
    expect(edgeMock.decoders.get(rEdge.decoderId!)!.anns[1][0].text).toBe('D7: 3 rising · 3 falling')

    // 3. Clocked Serial Protocol Template (MSB-first 0xA5 on CLK=D3, DATA=D4)
    const serialTransitions: Array<[number, bigint]> = []
    const byteVal = 0xa5
    let t = 10
    for (let b = 7; b >= 0; b--) {
      const bit = BigInt((byteVal >> b) & 1) << 4n
      serialTransitions.push([t, bit]) // setup DATA with CLK low
      serialTransitions.push([t + 2, bit | (1n << 3n)]) // CLK rising edge
      serialTransitions.push([t + 4, bit]) // CLK falling edge
      t += 6
    }
    const serialMock = makeMockWebEngine({
      samplerate: 1_000_000,
      samples: 200,
      transitions: serialTransitions
    })
    const serialHost = new WebCustomDecoderHost(serialMock.engine, factory)
    const rSerial = await serialHost.runCustomDecoder({
      source: CUSTOM_DECODER_TEMPLATES.find((t) => t.id === 'clocked_serial_template')!.source,
      channels: [3, 4]
    })
    expect(rSerial.ok).toBe(true)
    expect(serialMock.decoders.get(rSerial.decoderId!)!.anns[0].map((a) => a.text)).toEqual(['0xA5'])
    expect(rSerial.logs.some((l) => l.includes('Decoded 1 byte(s)'))).toBe(true)

    // 4. Stacked Frame Grouper
    const stackMock = makeMockWebEngine({
      samplerate: 1_000_000,
      samples: 1000,
      parentFrames: [
        { start: 10, end: 20, class: 0, text: '0x50' },
        { start: 25, end: 35, class: 0, text: '0x42' }
      ]
    })
    const stackHost = new WebCustomDecoderHost(stackMock.engine, factory)
    const rStack = await stackHost.runCustomDecoder({
      source: CUSTOM_DECODER_TEMPLATES.find((t) => t.id === 'stacked_packets_custom')!.source,
      parentDecoderId: 1
    })
    expect(rStack.ok).toBe(true)
    expect(stackMock.decoders.get(rStack.decoderId!)!.anns[0][0].text).toBe('PKT #0 (2): 0x50 0x42')
  })

  it('preserves 64-channel high bits (channels 58 and 63) without 53-bit precision loss', async () => {
    const bit58 = 1n << 58n
    const bit63 = 1n << 63n
    const packed = packInterleaved([
      [10, bit58],
      [20, bit58 | bit63],
      [30, 0n]
    ])
    const unpacked = unpackBigUint64Transitions(packed)
    expect(unpacked).toEqual([
      { sample: 10, value: bit58 },
      { sample: 20, value: bit58 | bit63 },
      { sample: 30, value: 0n }
    ])

    const { engine, decoders, extractCalls } = makeMockWebEngine({
      samplerate: 1_000_000,
      samples: 100,
      channels: 64,
      transitions: [
        [10, bit63],
        [25, 0n]
      ]
    })
    const { factory } = createRuntimeWorkerFactory()
    const host = new WebCustomDecoderHost(engine, factory)
    const res = await host.runCustomDecoder({
      source: CUSTOM_DECODER_TEMPLATES[0].source,
      channels: [63]
    })
    expect(res.ok).toBe(true)
    expect(extractCalls[0].mask).toBe(bit63)
    expect(decoders.get(res.decoderId!)!.anns[0][0].text).toBe('15.0 µs')
  })

  it('reports unsupported apiVersion and runtime errors with accurate source line numbers', async () => {
    const { engine } = makeMockWebEngine()
    const { factory } = createRuntimeWorkerFactory()
    const host = new WebCustomDecoderHost(engine, factory)

    const badVer = await host.runCustomDecoder({
      source: 'module.exports = { meta: { apiVersion: 99, name: "Bad" }, decode() {} }'
    })
    expect(badVer.ok).toBe(false)
    expect(badVer.error?.message).toContain('Unsupported custom decoder API version 99')

    const boom = await host.runCustomDecoder({
      filename: 'broken.js',
      source: [
        'module.exports = {',
        '  meta: { apiVersion: 1, name: "Boom", rows: ["Data"] },',
        '  decode() {',
        '    throw new Error("kaboom")',
        '  }',
        '}'
      ].join('\n')
    })
    expect(boom.ok).toBe(false)
    expect(boom.error?.message).toContain('kaboom')
    expect(boom.error?.line).toBe(4)

    const missingDecode = await host.runCustomDecoder({
      source: 'module.exports = { meta: { apiVersion: 1, name: "NoDecode" } }'
    })
    expect(missingDecode.ok).toBe(false)
    expect(missingDecode.error?.message).toContain('decode(ctx)')
  })

  it('preemptively terminates timed-out workers, clears busy flag, and recovers cleanly on next run', async () => {
    const { engine, decoders } = makeMockWebEngine({
      transitions: [
        [10, 1n],
        [20, 0n]
      ]
    })
    const setBusySpy = vi.spyOn(engine, 'setExternalDecoderBusy')
    const { factory, stats } = createRuntimeWorkerFactory({ hangOnRun: 2 })
    const host = new WebCustomDecoderHost(engine, factory)

    // Run 1 succeeds and creates decoder #10.
    const ok1 = await host.runCustomDecoder({
      source: CUSTOM_DECODER_TEMPLATES[0].source,
      channels: [0]
    })
    expect(ok1.ok).toBe(true)
    expect(stats()).toEqual({ created: 1, terminated: 0 })

    // Run 2 hangs and hits timeout -> terminates worker and clears busy state.
    const timedOut = await host.runCustomDecoder({
      source: 'module.exports = { meta: { apiVersion: 1, name: "Hang" }, decode() {} }',
      decoderId: ok1.decoderId,
      timeoutMs: 60
    })
    expect(timedOut.ok).toBe(false)
    expect(timedOut.error?.message).toMatch(/timed out/i)
    expect(host.hasActiveWorker()).toBe(false)
    expect(stats()).toEqual({ created: 1, terminated: 1 })
    expect(decoders.get(ok1.decoderId!)!.busy).toBe(false)
    expect(setBusySpy).toHaveBeenLastCalledWith(ok1.decoderId, false)

    // Run 3 lazily spawns a fresh worker and succeeds.
    const ok3 = await host.runCustomDecoder({
      source: CUSTOM_DECODER_TEMPLATES[0].source,
      decoderId: ok1.decoderId,
      channels: [0]
    })
    expect(ok3.ok).toBe(true)
    expect(host.hasActiveWorker()).toBe(true)
    expect(stats()).toEqual({ created: 2, terminated: 1 })
  })

  it('recovers from unexpected worker error events without leaving busy state stuck', async () => {
    const { engine, decoders } = makeMockWebEngine()
    const { factory, stats } = createRuntimeWorkerFactory({ crashOnRun: 1 })
    const host = new WebCustomDecoderHost(engine, factory)
    const id = engine.addExternalDecoder('custom:test', 'Test', ['Data'])

    const crashed = await host.runCustomDecoder({
      source: CUSTOM_DECODER_TEMPLATES[0].source,
      decoderId: id
    })
    expect(crashed.ok).toBe(false)
    expect(crashed.error?.message).toContain('Simulated worker crash')
    expect(decoders.get(id)!.busy).toBe(false)
    expect(stats().terminated).toBe(1)
  })

  it('blocks network, storage, IPC, and Node globals inside user decoder code and lockdownWorkerScope', () => {
    const fakeScope: Record<string, unknown> = {}
    for (const key of BLOCKED_WORKER_GLOBALS) {
      fakeScope[key] = () => 'should-be-blocked'
    }
    lockdownWorkerScope(fakeScope)
    for (const key of BLOCKED_WORKER_GLOBALS) {
      expect(fakeScope[key]).toBeUndefined()
    }

    const res = executeCustomDecoderPayload({
      source: `
        module.exports = {
          meta: { apiVersion: 1, name: 'SandboxCheck', rows: ['Info'] },
          decode(ctx) {
            const seen = {
              fetch: typeof fetch,
              xhr: typeof XMLHttpRequest,
              ws: typeof WebSocket,
              importScripts: typeof importScripts,
              indexedDB: typeof indexedDB,
              postMessage: typeof postMessage,
              self: typeof self,
              window: typeof window,
              document: typeof document,
              require: typeof require,
              process: typeof process,
              gFetch: typeof globalThis.fetch
            }
            ctx.emit({ row: 0, start: 0, end: 10, kind: 'ack', text: JSON.stringify(seen) })
          }
        }
      `,
      filename: 'sandbox.js',
      samplerate: 1_000_000,
      totalSamples: 100,
      channels: 8,
      selectedChannels: [0],
      options: {},
      transitions: {
        samplerate: 1_000_000,
        totalSamples: 100,
        initialValue: '0',
        truncated: false,
        packedData: new BigUint64Array(0)
      },
      parentFrames: []
    })
    expect(res.ok).toBe(true)
    const seen = JSON.parse(res.rows[0][0].text)
    for (const val of Object.values(seen)) {
      expect(val).toBe('undefined')
    }
  })

  it('runs user scripts (export JSON and synthesize VCD) identically to desktop', async () => {
    const { factory } = createRuntimeWorkerFactory()
    const { engine } = makeMockWebEngine({
      parentFrames: [{ start: 0, end: 10, class: 0, text: '0x42' }]
    })
    const host = new WebCustomDecoderHost(engine, factory)

    const exportSrc = readFileSync(join(examplesDir, 'script-export-json.js'), 'utf8')
    const exportRes = await host.runUserScript({
      source: exportSrc,
      decoders: [{ id: 1, name: 'UART', rows: ['Data'] }]
    })
    expect(exportRes.error).toBeNull()
    expect(exportRes.ok).toBe(true)
    expect(exportRes.exports).toHaveLength(1)
    expect(exportRes.exports[0].filename).toBe('decoded-frames.json')
    expect(JSON.parse(exportRes.exports[0].content).exportedDecoders[0].frames[0].items[0].text).toBe('0x42')

    const synthSrc = readFileSync(join(examplesDir, 'script-synth-vcd.js'), 'utf8')
    const synthRes = await host.runUserScript({ source: synthSrc })
    expect(synthRes.error).toBeNull()
    expect(synthRes.ok).toBe(true)
    expect(synthRes.vcdCapture).toContain('$timescale 1us $end')
    expect(synthRes.vcdCapture).toContain('$enddefinitions $end')

    const invalidVcd = await host.runUserScript({ source: 'synthesizeVcd("invalid")' })
    expect(invalidVcd.ok).toBe(false)
    expect(invalidVcd.error?.message).toContain('$timescale')
  })
})
