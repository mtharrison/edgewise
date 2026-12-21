import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import {
  PLUGIN_API_VERSION,
  runCustomDecoder,
  runUserScript,
  type EnginePluginBridge
} from './custom-plugins'

function packTransitions(entries: Array<[number, bigint]>): Buffer {
  const buf = Buffer.alloc(entries.length * 16)
  for (let i = 0; i < entries.length; i++) {
    buf.writeBigUInt64LE(BigInt(entries[i][0]), i * 16)
    buf.writeBigUInt64LE(entries[i][1], i * 16 + 8)
  }
  return buf
}

function makeMockEngine(opts?: {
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
  const data = packTransitions(opts?.transitions ?? [])
  const initialValue = (opts?.initialValue ?? 0n).toString()
  const parentFrames = (opts?.parentFrames ?? []).map((f) => ({ row: 0, ...f }))

  let nextId = 10
  const decoders = new Map<
    number,
    { kind: string; name: string; rows: string[]; busy: boolean; anns: Array<Array<{ start: number; end: number; row: number; class: number; text: string }>> }
  >()

  const engine: EnginePluginBridge = {
    status: () => ({ samplerate, samples, channels }),
    extractTransitions: () => ({
      captureId: 1,
      samplerate,
      totalSamples: samples,
      channels,
      initialValue,
      truncated: false,
      transitionCount: opts?.transitions?.length ?? 0,
      data
    }),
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

  return { engine, decoders }
}

const examplesDir = join(process.cwd(), 'examples', 'scripts')

describe('custom protocol decoder API v1', () => {
  it('runs the example raw-channel pulse-width decoder and live-reloads in place', () => {
    const source = readFileSync(join(examplesDir, 'decoder-pulse-width.js'), 'utf8')
    const { engine, decoders } = makeMockEngine({
      samplerate: 1_000_000,
      samples: 100,
      transitions: [
        [10, 1n],
        [11, 0n], // 1 us pulse -> warn
        [20, 1n],
        [30, 0n] // 10 us pulse -> data
      ]
    })

    const first = runCustomDecoder(engine, { source, channels: [0] })
    expect(first.ok).toBe(true)
    expect(first.meta?.apiVersion).toBe(PLUGIN_API_VERSION)
    expect(first.decoderId).toBe(10)
    expect(first.annotationCount).toBe(3)
    const inst = decoders.get(10)!
    expect(inst.rows).toEqual(['Pulses', 'Summary'])
    expect(inst.busy).toBe(false)
    expect(inst.anns[0]).toEqual([
      { start: 10, end: 11, row: 0, class: 4, text: '1.0 µs' },
      { start: 20, end: 30, row: 0, class: 0, text: '10.0 µs' }
    ])
    expect(inst.anns[1][0].text).toBe('2 pulses on D0')

    // Live-reload reuses the same decoder ID.
    const second = runCustomDecoder(engine, { source, decoderId: first.decoderId, channels: [0] })
    expect(second.ok).toBe(true)
    expect(second.decoderId).toBe(10)
    expect(decoders.size).toBe(1)
  })

  it('runs the example stacked packet-grouper decoder over parent frames', () => {
    const source = readFileSync(join(examplesDir, 'decoder-stacked-frames.js'), 'utf8')
    const { engine, decoders } = makeMockEngine({
      samplerate: 1_000_000,
      samples: 2000,
      parentFrames: [
        { start: 10, end: 20, class: 0, text: 'A' },
        { start: 30, end: 40, class: 0, text: 'B' },
        { start: 500, end: 510, class: 5, text: 'ERR' }
      ]
    })

    const res = runCustomDecoder(engine, { source, parentDecoderId: 1, parentRow: 0 })
    expect(res.error).toBeNull()
    expect(res.ok).toBe(true)
    expect(res.annotationCount).toBe(2)
    const anns = decoders.get(res.decoderId!)!.anns[0]
    expect(anns[0]).toMatchObject({ start: 10, end: 40, row: 0, class: 2, text: 'PKT #0 (2): A B' })
    expect(anns[1]).toMatchObject({ start: 500, end: 510, row: 0, class: 5, text: 'PKT #1 (1): ERR' })
  })

  it('rejects unsupported apiVersion and catches runtime errors with line context', () => {
    const { engine } = makeMockEngine()
    const badVer = runCustomDecoder(engine, {
      source: 'module.exports = { meta: { apiVersion: 99, name: "Bad" }, decode() {} }'
    })
    expect(badVer.ok).toBe(false)
    expect(badVer.error?.message).toContain('Unsupported custom decoder API version 99')

    const boom = runCustomDecoder(engine, {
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
  })

  it('blocks access to Node globals (require, process) and host-realm constructor escapes', () => {
    const { engine } = makeMockEngine()
    const escaped = runCustomDecoder(engine, {
      source: 'module.exports = { meta: { apiVersion: 1, name: "X" }, decode() { return require("fs") } }'
    })
    expect(escaped.ok).toBe(false)
    expect(escaped.error?.message).toMatch(/require is not defined/)

    const ctorEscapeObj = runCustomDecoder(engine, {
      source: 'module.exports = { meta: { apiVersion: 1, name: "E1" }, decode() { return Object.constructor("return process")() } }'
    })
    expect(ctorEscapeObj.ok).toBe(false)
    expect(ctorEscapeObj.error?.message).toMatch(/code generation|not allowed|process/i)

    const ctorEscapeLog = runCustomDecoder(engine, {
      source: 'module.exports = { meta: { apiVersion: 1, name: "E2" }, decode() { return console.log.constructor("return process")() } }'
    })
    expect(ctorEscapeLog.ok).toBe(false)
    expect(ctorEscapeLog.error?.message).toMatch(/code generation|not allowed|process/i)

    const timedOut = runCustomDecoder(engine, {
      timeoutMs: 60,
      source: 'module.exports = { meta: { apiVersion: 1, name: "Loop" }, decode() { while (true) {} } }'
    })
    expect(timedOut.ok).toBe(false)
    expect(timedOut.error?.message).toMatch(/timed out/i)
  })
})

describe('user-triggered scripts runner API v1', () => {
  it('runs the example JSON export script and queues an export artifact', () => {
    const source = readFileSync(join(examplesDir, 'script-export-json.js'), 'utf8')
    const { engine } = makeMockEngine({
      parentFrames: [{ start: 0, end: 10, class: 0, text: '0x42' }]
    })

    const res = runUserScript(engine, {
      source,
      decoders: [{ id: 1, name: 'UART', rows: ['Data'] }]
    })
    expect(res.error).toBeNull()
    expect(res.ok).toBe(true)
    expect(res.exports).toHaveLength(1)
    expect(res.exports[0].filename).toBe('decoded-frames.json')
    const parsed = JSON.parse(res.exports[0].content)
    expect(parsed.exportedDecoders[0].frames[0].items[0].text).toBe('0x42')
    expect(res.logs.some((l) => l.includes('1 decoder(s), 1 frame(s)'))).toBe(true)
  })

  it('runs the example VCD synthesizer script cleanly', () => {
    const source = readFileSync(join(examplesDir, 'script-synth-vcd.js'), 'utf8')
    const { engine } = makeMockEngine()
    const res = runUserScript(engine, { source })
    expect(res.error).toBeNull()
    expect(res.ok).toBe(true)
    expect(res.vcdCapture).toContain('$timescale 1us $end')
    expect(res.vcdCapture).toContain('$enddefinitions $end')
  })

  it('catches script runtime errors and rejects invalid VCD output', () => {
    const { engine } = makeMockEngine()
    const bad = runUserScript(engine, { source: 'synthesizeVcd("not a vcd")' })
    expect(bad.ok).toBe(false)
    expect(bad.error?.message).toContain('$timescale')

    const runtime = runUserScript(engine, { source: 'const x = 1\nthrow new Error("script fail")' })
    expect(runtime.ok).toBe(false)
    expect(runtime.error?.message).toContain('script fail')
    expect(runtime.error?.line).toBe(2)
  })
})
