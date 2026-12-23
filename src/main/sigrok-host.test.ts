import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  DEFAULT_DECODE_TIMEOUT_MS,
  DEFAULT_MAX_ANNOTATIONS,
  DEFAULT_MAX_PYTHON_OUTPUTS,
  DEFAULT_MAX_TRANSITIONS,
  SIGROK_IPC_VERSION,
  SigrokHost,
  pythonWorkerArgs,
  type EngineExternalBridge,
  type SigrokAnnotation
} from './sigrok-host'

const WORKER_SCRIPT = resolve(process.cwd(), 'resources/sigrok-host/worker.py')
const FIXTURE_DIR = resolve(process.cwd(), 'test/fixtures/sigrok-decoders')

const SYSTEM_SIGROK_DIR = [
  '/opt/homebrew/share/libsigrokdecode/decoders',
  '/usr/local/share/libsigrokdecode/decoders',
  '/usr/share/libsigrokdecode/decoders'
].find((d) => existsSync(d))

/** Pack `(sampleIndex, value)` transitions into little-endian `<QQ` 16-byte records. */
function packTransitions(samples: (number | bigint)[]): { initialValue: string; totalSamples: number; data: Buffer } {
  const initialVal = samples.length > 0 ? BigInt(samples[0]) : 0n
  const pairs: [number, bigint][] = []
  let prev = initialVal
  for (let i = 1; i < samples.length; i++) {
    const cur = BigInt(samples[i])
    if (cur !== prev) {
      pairs.push([i, cur])
      prev = cur
    }
  }
  const buf = Buffer.alloc(pairs.length * 16)
  for (let i = 0; i < pairs.length; i++) {
    buf.writeBigUInt64LE(BigInt(pairs[i][0]), i * 16)
    buf.writeBigUInt64LE(BigInt.asUintN(64, pairs[i][1]), i * 16 + 8)
  }
  return { initialValue: BigInt.asUintN(64, initialVal).toString(), totalSamples: samples.length, data: buf }
}

/** Synthesize an I2C write of `dataByte` to 7-bit `addr7` on ch0=SCL, ch1=SDA. */
function synthI2cWrite(addr7: number, dataByte: number): number[] {
  const samples: number[] = []
  const push = (scl: number, sda: number, count: number) => {
    const v = (scl ? 1 : 0) | (sda ? 2 : 0)
    for (let i = 0; i < count; i++) samples.push(v)
  }
  const writeByte = (byte: number, ackLow = true) => {
    for (let b = 7; b >= 0; b--) {
      const bit = (byte >> b) & 1
      push(0, bit, 4)
      push(1, bit, 4)
      push(0, bit, 2)
    }
    // ACK/NACK bit
    const ack = ackLow ? 0 : 1
    push(0, ack, 4)
    push(1, ack, 4)
    push(0, ack, 2)
  }
  // Idle high
  push(1, 1, 10)
  // START: SDA falls while SCL high
  push(1, 0, 5)
  push(0, 0, 5)
  writeByte((addr7 << 1) | 0, true)
  writeByte(dataByte, true)
  // STOP: SDA rises while SCL high
  push(0, 0, 4)
  push(1, 0, 4)
  push(1, 1, 12)
  return samples
}

/** Synthesize UART 8N1 bytes on ch0 at `baud` and `samplerate`. */
function synthUart(bytes: number[], samplerate = 1_000_000, baud = 100_000): number[] {
  const bitSamples = Math.round(samplerate / baud)
  const samples: number[] = []
  const push = (v: number, n: number) => {
    for (let i = 0; i < n; i++) samples.push(v)
  }
  push(1, bitSamples * 2)
  for (const byte of bytes) {
    push(0, bitSamples) // start bit
    for (let b = 0; b < 8; b++) {
      push((byte >> b) & 1, bitSamples)
    }
    push(1, bitSamples * 2) // stop bit + inter-frame idle
  }
  return samples
}

/** Synthesize SPI Mode 0 transfer (ch0=CLK, ch1=MISO, ch2=MOSI, ch3=CS# active-low). */
function synthSpiMode0(mosiByte: number, misoByte: number): number[] {
  const samples: number[] = []
  const push = (clk: number, miso: number, mosi: number, cs: number, n: number) => {
    const v = (clk ? 1 : 0) | (miso ? 2 : 0) | (mosi ? 4 : 0) | (cs ? 8 : 0)
    for (let i = 0; i < n; i++) samples.push(v)
  }
  // Idle CS# high
  push(0, 0, 0, 1, 10)
  // Assert CS# low
  push(0, 0, 0, 0, 6)
  for (let b = 7; b >= 0; b--) {
    const mo = (mosiByte >> b) & 1
    const mi = (misoByte >> b) & 1
    push(0, mi, mo, 0, 4)
    push(1, mi, mo, 0, 4)
    push(0, mi, mo, 0, 2)
  }
  // Deassert CS# high
  push(0, 0, 0, 1, 12)
  return samples
}

/** Synthesize JTAG TAP sequence on ch0=TDI, ch1=TDO, ch2=TCK, ch3=TMS. */
function synthJtagIrShift(): number[] {
  const samples: number[] = []
  const clockBit = (tdi: number, tdo: number, tms: number) => {
    const lo = (tdi ? 1 : 0) | (tdo ? 2 : 0) | (tms ? 8 : 0)
    const hi = lo | 4
    for (let i = 0; i < 4; i++) samples.push(lo)
    for (let i = 0; i < 4; i++) samples.push(hi)
    for (let i = 0; i < 2; i++) samples.push(lo)
  }
  for (let i = 0; i < 8; i++) samples.push(8) // idle TCK=0, TMS=1
  // Standard IEEE 1149.1 5-clock TMS=1 reset guarantees TEST-LOGIC-RESET from any initial TAP state.
  for (let i = 0; i < 5; i++) clockBit(0, 0, 1)
  // Reset -> Run-Test/Idle -> Select-DR -> Select-IR -> Capture-IR -> Shift-IR
  clockBit(0, 0, 0) // RUN-TEST/IDLE
  clockBit(0, 0, 1) // SELECT-DR-SCAN
  clockBit(0, 0, 1) // SELECT-IR-SCAN
  clockBit(0, 0, 0) // CAPTURE-IR
  clockBit(0, 0, 0) // SHIFT-IR
  // Shift 4 bits LSB-first: TDI = 1011 (LSB 1,1,0,1), TDO = 0101 (LSB 1,0,1,0)
  clockBit(1, 1, 0) // bit 0 in SHIFT-IR
  clockBit(1, 0, 0) // bit 1 in SHIFT-IR
  clockBit(0, 1, 0) // bit 2 in SHIFT-IR
  clockBit(1, 0, 1) // bit 3 + TMS=1 -> EXIT1-IR
  clockBit(0, 0, 1) // UPDATE-IR
  clockBit(0, 0, 0) // RUN-TEST/IDLE
  return samples
}

describe('SigrokHost out-of-process Python decoder host', () => {
  const hosts: SigrokHost[] = []
  const tempDirs: string[] = []
  const makeHost = (dirs: string[]) => {
    const h = new SigrokHost({ workerScript: WORKER_SCRIPT, dirs, includeSystemDirs: false })
    hosts.push(h)
    return h
  }
  const makeTempDecoderDir = (decoders: Record<string, string>) => {
    const dir = mkdtempSync(join(tmpdir(), 'edgewise-srd-test-'))
    tempDirs.push(dir)
    for (const [id, source] of Object.entries(decoders)) {
      const sub = join(dir, id)
      mkdirSync(sub, { recursive: true })
      writeFileSync(join(sub, '__init__.py'), 'from .pd import Decoder\n')
      writeFileSync(join(sub, 'pd.py'), source)
    }
    return dir
  }

  afterEach(() => {
    while (hosts.length) hosts.pop()!.dispose()
    while (tempDirs.length) rmSync(tempDirs.pop()!, { recursive: true, force: true })
  })

  it('speaks versioned IPC v1 and lists decoder metadata dynamically', async () => {
    const host = makeHost([FIXTURE_DIR])
    const ping = await host.ping()
    expect(ping.ok).toBe(true)
    expect(ping.protocolVersion).toBe(SIGROK_IPC_VERSION)
    expect(ping.pythonVersion).toMatch(/^3\./)

    const status = await host.listDecoders()
    expect(status.available).toBe(true)
    expect(status.error).toBeNull()
    const ids = status.decoders.map((d) => d.id)
    expect(ids).toEqual(expect.arrayContaining(['i2c', 'uart', 'spi', 'jtag']))

    const spi = status.decoders.find((d) => d.id === 'spi')!
    expect(spi.channels.map((c) => c.id)).toEqual(['clk'])
    expect(spi.optionalChannels.map((c) => c.id)).toEqual(['miso', 'mosi', 'cs'])
    expect(spi.options.map((o) => o.id)).toEqual(expect.arrayContaining(['cpol', 'cpha', 'wordsize']))
    expect(spi.rows).toEqual(['MISO data', 'MOSI data'])
  })

  it('decodes I2C, UART, SPI, and JTAG sigrok Python decoders end-to-end', async () => {
    const host = makeHost([FIXTURE_DIR])

    // 1. I2C (addr 0x50 write 0x42)
    const i2cStream = packTransitions(synthI2cWrite(0x50, 0x42))
    const i2cRes = await host.decodeDirect(1, {
      decoderId: 'i2c',
      samplerate: 1_000_000,
      totalSamples: i2cStream.totalSamples,
      initialValue: i2cStream.initialValue,
      transitions: i2cStream.data,
      channels: { scl: 0, sda: 1 },
      options: { address_format: 'shifted' }
    })
    expect(i2cRes.ok).toBe(true)
    const i2cTexts = i2cRes.rows.flat().map((a) => a.text)
    expect(i2cTexts).toEqual(['Start', 'Address write: 50', 'ACK', 'Data write: 42', 'ACK', 'Stop'])

    // 2. UART ("Hi" at 100 kbaud @ 1 MHz)
    const uartStream = packTransitions(synthUart([0x48, 0x69], 1_000_000, 100_000))
    const uartRes = await host.decodeDirect(2, {
      decoderId: 'uart',
      samplerate: 1_000_000,
      totalSamples: uartStream.totalSamples,
      initialValue: uartStream.initialValue,
      transitions: uartStream.data,
      channels: { rx: 0, tx: null },
      options: { baudrate: 100_000, data_bits: 8, format: 'ascii' }
    })
    expect(uartRes.ok).toBe(true)
    expect(uartRes.rows[0].map((a) => a.text)).toEqual(['H', 'i'])

    // 3. SPI (Mode 0, MOSI=0xA5, MISO=0x3C)
    const spiStream = packTransitions(synthSpiMode0(0xa5, 0x3c))
    const spiRes = await host.decodeDirect(3, {
      decoderId: 'spi',
      samplerate: 1_000_000,
      totalSamples: spiStream.totalSamples,
      initialValue: spiStream.initialValue,
      transitions: spiStream.data,
      channels: { clk: 0, miso: 1, mosi: 2, cs: 3 },
      options: { cpol: 0, cpha: 0, wordsize: 8, cs_polarity: 'active-low' }
    })
    expect(spiRes.ok).toBe(true)
    expect(spiRes.rows[0].map((a) => a.text)).toEqual(['3C'])
    expect(spiRes.rows[1].map((a) => a.text)).toEqual(['A5'])

    // 4. JTAG (TAP states + Shift-IR bitstrings)
    const jtagStream = packTransitions(synthJtagIrShift())
    const jtagRes = await host.decodeDirect(4, {
      decoderId: 'jtag',
      samplerate: 1_000_000,
      totalSamples: jtagStream.totalSamples,
      initialValue: jtagStream.initialValue,
      transitions: jtagStream.data,
      channels: { tdi: 0, tdo: 1, tck: 2, tms: 3 },
      options: {}
    })
    expect(jtagRes.ok).toBe(true)
    expect(jtagRes.rows[0].map((a) => a.text)).toContain('SHIFT-IR')
    expect(jtagRes.rows[0].map((a) => a.text)).toContain('UPDATE-IR')
    expect(jtagRes.rows[1].map((a) => a.text)).toContain('IR TDI: 1011')
    expect(jtagRes.rows[2].map((a) => a.text)).toContain('IR TDO: 0101')
  })

  it('preemptively cancels an in-flight decode when settings or captures change', async () => {
    const host = makeHost([FIXTURE_DIR])
    const stream = packTransitions([0, 0, 1, 1, 0, 1, 1, 0])

    const t0 = Date.now()
    const slowPromise = host.decodeDirect(10, {
      decoderId: 'slow_test',
      samplerate: 1_000_000,
      totalSamples: stream.totalSamples,
      initialValue: stream.initialValue,
      transitions: stream.data,
      channels: { sig: 0 },
      options: { delay_ms: 5000 }
    })

    // Give worker a moment to enter decode, then immediately supersede with a fast decode.
    await new Promise((r) => setTimeout(r, 80))
    const fastPromise = host.decodeDirect(10, {
      decoderId: 'slow_test',
      samplerate: 1_000_000,
      totalSamples: stream.totalSamples,
      initialValue: stream.initialValue,
      transitions: stream.data,
      channels: { sig: 0 },
      options: { delay_ms: 0 }
    })

    const [slowRes, fastRes] = await Promise.all([slowPromise, fastPromise])
    const elapsedMs = Date.now() - t0
    expect(elapsedMs).toBeLessThan(3000)
    expect(slowRes.cancelled).toBe(true)
    expect(fastRes.ok).toBe(true)
    expect(fastRes.rows[0].map((a) => a.text)).toEqual(['Rise@2', 'Rise@5'])
  })

  it('isolates decoder runtime errors without crashing the host or blocking later decodes', async () => {
    const host = makeHost([FIXTURE_DIR])
    const stream = packTransitions([0, 1, 0, 1])

    const failRes = await host.decodeDirect(20, {
      decoderId: 'slow_test',
      samplerate: 1_000_000,
      totalSamples: stream.totalSamples,
      initialValue: stream.initialValue,
      transitions: stream.data,
      channels: { sig: 0 },
      options: { fail_msg: 'simulated decoder crash' }
    })
    expect(failRes.ok).toBe(false)
    expect(failRes.error).toContain('simulated decoder crash')

    // Subsequent decode on the same instance succeeds cleanly.
    const okRes = await host.decodeDirect(20, {
      decoderId: 'slow_test',
      samplerate: 1_000_000,
      totalSamples: stream.totalSamples,
      initialValue: stream.initialValue,
      transitions: stream.data,
      channels: { sig: 0 },
      options: { fail_msg: '' }
    })
    expect(okRes.ok).toBe(true)
    expect(okRes.annotationCount).toBe(2)
  })

  it('integrates cleanly with EngineExternalBridge (busy state, annotations, missing required channel)', async () => {
    const host = makeHost([FIXTURE_DIR])
    const status = await host.listDecoders()
    const i2cMeta = status.decoders.find((d) => d.id === 'i2c')!
    const stream = packTransitions(synthI2cWrite(0x50, 0x42))

    let storedRows: SigrokAnnotation[][] = []
    const mockEngine: EngineExternalBridge = {
      addExternalDecoder: vi.fn(() => 42),
      updateExternalDecoder: vi.fn(),
      setExternalDecoderBusy: vi.fn(),
      setExternalAnnotations: vi.fn((_id, rows) => {
        storedRows = rows
      }),
      removeDecoder: vi.fn(),
      extractTransitions: vi.fn(() => ({
        captureId: 1,
        samplerate: 1_000_000,
        totalSamples: stream.totalSamples,
        channels: 8,
        initialValue: stream.initialValue,
        truncated: false,
        transitionCount: stream.data.length / 16,
        data: stream.data
      }))
    }

    const id = host.addEngineInstance(
      mockEngine,
      { kind: 'sigrok', decoderId: 'i2c', channels: { scl: 0, sda: 1 }, options: { address_format: 'shifted' } },
      i2cMeta
    )
    expect(id).toBe(42)

    const out = await host.decodeEngineInstance(mockEngine, id)
    expect(out.ok).toBe(true)
    expect(out.annotationCount).toBe(6)
    expect(mockEngine.setExternalDecoderBusy).toHaveBeenCalledWith(42, true)
    expect(storedRows.flat().map((a) => a.text)).toContain('Data write: 42')

    // Missing required channel returns clear validation error without spawning worker.
    host.updateEngineInstance(mockEngine, id, {
      kind: 'sigrok',
      decoderId: 'i2c',
      channels: { scl: 0, sda: null },
      options: { address_format: 'shifted' }
    })
    const missingRes = await host.decodeEngineInstance(mockEngine, id)
    expect(missingRes.ok).toBe(false)
    expect(missingRes.error).toContain('SDA')

    host.removeEngineInstance(mockEngine, id)
    expect(mockEngine.removeDecoder).toHaveBeenCalledWith(42)
  })

  it('supports 64-channel high-bit signals (channels 58 and 63) without 53-bit precision loss', async () => {
    const host = makeHost([FIXTURE_DIR])
    const status = await host.listDecoders()
    const i2cMeta = status.decoders.find((d) => d.id === 'i2c')!

    // Remap synthetic I2C ch0=SCL -> ch58 and ch1=SDA -> ch63 (bits 58 and 63).
    const samples64 = synthI2cWrite(0x50, 0x42).map((v) => {
      const scl = BigInt(v & 1) << 58n
      const sda = BigInt((v >> 1) & 1) << 63n
      return scl | sda
    })
    const stream = packTransitions(samples64)
    let storedRows: SigrokAnnotation[][] = []
    const mockEngine: EngineExternalBridge = {
      addExternalDecoder: vi.fn(() => 64),
      updateExternalDecoder: vi.fn(),
      setExternalDecoderBusy: vi.fn(),
      setExternalAnnotations: vi.fn((_id, rows) => {
        storedRows = rows
      }),
      removeDecoder: vi.fn(),
      extractTransitions: vi.fn(() => ({
        captureId: 1,
        samplerate: 1_000_000,
        totalSamples: stream.totalSamples,
        channels: 64,
        initialValue: stream.initialValue,
        truncated: false,
        transitionCount: stream.data.length / 16,
        data: stream.data
      }))
    }

    const id = host.addEngineInstance(
      mockEngine,
      { kind: 'sigrok', decoderId: 'i2c', channels: { scl: 58, sda: 63 }, options: { address_format: 'shifted' } },
      i2cMeta
    )
    const out = await host.decodeEngineInstance(mockEngine, id)
    expect(out.ok).toBe(true)
    expect(mockEngine.extractTransitions).toHaveBeenCalledWith((1n << 58n) | (1n << 63n), expect.any(Number))
    expect(storedRows.flat().map((a) => a.text)).toContain('Address write: 50')
    expect(storedRows.flat().map((a) => a.text)).toContain('Data write: 42')
  })

  it('clears the engine busy flag on direct cancelEngineInstance and preserves Windows py -3 flag', async () => {
    expect(pythonWorkerArgs('py', 'worker.py')).toEqual(['-3', '-u', 'worker.py'])
    expect(pythonWorkerArgs('C:\\Windows\\py.exe', 'worker.py')).toEqual(['-3', '-u', 'worker.py'])
    expect(pythonWorkerArgs('python3', 'worker.py')).toEqual(['-u', 'worker.py'])

    const host = makeHost([FIXTURE_DIR])
    const status = await host.listDecoders()
    const slowMeta = status.decoders.find((d) => d.id === 'slow_test')!
    const stream = packTransitions([0, 0, 1, 1, 0, 1, 1, 0])

    let busy = false
    const mockEngine: EngineExternalBridge = {
      addExternalDecoder: vi.fn(() => 77),
      updateExternalDecoder: vi.fn(),
      setExternalDecoderBusy: vi.fn((_id, b) => {
        busy = b
      }),
      setExternalAnnotations: vi.fn(() => {
        busy = false
      }),
      removeDecoder: vi.fn(),
      extractTransitions: vi.fn(() => ({
        captureId: 1,
        samplerate: 1_000_000,
        totalSamples: stream.totalSamples,
        channels: 8,
        initialValue: stream.initialValue,
        truncated: false,
        transitionCount: stream.data.length / 16,
        data: stream.data
      }))
    }

    const id = host.addEngineInstance(
      mockEngine,
      { kind: 'sigrok', decoderId: 'slow_test', channels: { sig: 0 }, options: { delay_ms: 5000 } },
      slowMeta
    )
    const pending = host.decodeEngineInstance(mockEngine, id)
    await new Promise((r) => setTimeout(r, 80))
    expect(busy).toBe(true)

    host.cancelEngineInstance(mockEngine, id)
    const outcome = await pending
    expect(outcome.cancelled).toBe(true)
    expect(busy).toBe(false)
    expect(mockEngine.setExternalDecoderBusy).toHaveBeenLastCalledWith(77, false)
  })

  it.skipIf(!SYSTEM_SIGROK_DIR)(
    'loads and decodes real upstream GPL sigrok decoders (i2c, uart, spi, jtag) in the isolated worker',
    async () => {
      const host = makeHost([SYSTEM_SIGROK_DIR!])
      const catalog = await host.listDecoders()
      expect(catalog.available).toBe(true)
      expect(catalog.decoders.length).toBeGreaterThan(20)

      // Real upstream i2c
      const i2cStream = packTransitions(synthI2cWrite(0x50, 0x42))
      const i2c = await host.decodeDirect(101, {
        decoderId: 'i2c',
        samplerate: 1_000_000,
        totalSamples: i2cStream.totalSamples,
        initialValue: i2cStream.initialValue,
        transitions: i2cStream.data,
        channels: { scl: 0, sda: 1 },
        options: { address_format: 'shifted' }
      })
      expect(i2c.ok).toBe(true)
      const i2cFlat = i2c.rows.flat().map((a) => a.text)
      expect(i2cFlat).toContain('Address write: 50')
      expect(i2cFlat).toContain('Data write: 42')

      // Real upstream uart
      const uartStream = packTransitions(synthUart([0x48, 0x69], 1_000_000, 100_000))
      const uart = await host.decodeDirect(102, {
        decoderId: 'uart',
        samplerate: 1_000_000,
        totalSamples: uartStream.totalSamples,
        initialValue: uartStream.initialValue,
        transitions: uartStream.data,
        channels: { rx: 0, tx: null },
        options: { baudrate: 100_000, data_bits: 8, format: 'ascii' }
      })
      expect(uart.ok).toBe(true)
      const uartFlat = uart.rows.flat().map((a) => a.text)
      expect(uartFlat).toContain('H')
      expect(uartFlat).toContain('i')

      // Real upstream spi
      const spiStream = packTransitions(synthSpiMode0(0xa5, 0x3c))
      const spi = await host.decodeDirect(103, {
        decoderId: 'spi',
        samplerate: 1_000_000,
        totalSamples: spiStream.totalSamples,
        initialValue: spiStream.initialValue,
        transitions: spiStream.data,
        channels: { clk: 0, miso: 1, mosi: 2, cs: 3 },
        options: { cpol: 0, cpha: 0, wordsize: 8, cs_polarity: 'active-low' }
      })
      expect(spi.ok).toBe(true)
      const spiFlat = spi.rows.flat().map((a) => a.text)
      expect(spiFlat).toContain('A5')
      expect(spiFlat).toContain('3C')

      // Real upstream jtag
      const jtagStream = packTransitions(synthJtagIrShift())
      const jtag = await host.decodeDirect(104, {
        decoderId: 'jtag',
        samplerate: 1_000_000,
        totalSamples: jtagStream.totalSamples,
        initialValue: jtagStream.initialValue,
        transitions: jtagStream.data,
        channels: { tdi: 0, tdo: 1, tck: 2, tms: 3 },
        options: {}
      })
      expect(jtag.ok).toBe(true)
      const jtagFlat = jtag.rows.flat().map((a) => a.text)
      expect(jtagFlat).toContain('SHIFT-IR')
      expect(jtagFlat).toContain('UPDATE-IR')
    }
  )

  it('chains multi-stage stacked decoders (i2c -> i2cfilter -> eeprom24xx, spi -> spiflash) via OUTPUT_PYTHON', async () => {
    const host = makeHost([FIXTURE_DIR])
    const catalog = await host.listDecoders()
    const byId = new Map(catalog.decoders.map((d) => [d.id, d]))
    expect(byId.get('eeprom24xx')?.inputs).toEqual(['i2c'])
    expect(byId.get('i2cfilter')?.inputs).toEqual(['i2c'])
    expect(byId.get('i2cfilter')?.outputs).toEqual(['i2c'])
    expect(byId.get('spiflash')?.inputs).toEqual(['spi'])

    const framesById = new Map<number, { samplerate: number; totalSamples: number; frames: any[] }>()
    const rowsById = new Map<number, SigrokAnnotation[][]>()
    const busyById = new Map<number, boolean>()
    let nextId = 200
    const mockEngine: EngineExternalBridge = {
      addExternalDecoder: vi.fn(() => nextId++),
      updateExternalDecoder: vi.fn(),
      setExternalDecoderBusy: vi.fn((id, busy) => {
        busyById.set(id, busy)
      }),
      setExternalAnnotations: vi.fn((id, rows) => {
        rowsById.set(id, rows)
        busyById.set(id, false)
      }),
      setExternalFrames: vi.fn((id, frames) => {
        const prev = framesById.get(id)
        framesById.set(id, {
          samplerate: prev?.samplerate ?? 1_000_000,
          totalSamples: prev?.totalSamples ?? i2cStream.totalSamples,
          frames
        })
      }),
      decoderBusy: vi.fn((id) => busyById.get(id) ?? false),
      decoderFrames: vi.fn((id) => {
        const rec = framesById.get(id)
        return {
          captureId: 1,
          samplerate: rec?.samplerate ?? 1_000_000,
          totalSamples: rec?.totalSamples ?? 0,
          busy: busyById.get(id) ?? false,
          frames: rec?.frames ?? []
        }
      }),
      removeDecoder: vi.fn(),
      extractTransitions: vi.fn(() => ({
        captureId: 1,
        samplerate: 1_000_000,
        totalSamples: i2cStream.totalSamples,
        channels: 4,
        initialValue: i2cStream.initialValue,
        truncated: false,
        transitionCount: i2cStream.data.length / 16,
        data: i2cStream.data
      }))
    }

    // 3-stage I2C stack: i2c -> i2cfilter (addr 0x50 = 80) -> eeprom24xx (addr 0x50)
    const i2cStream = packTransitions(synthI2cWrite(0x50, 0x42))
    const i2cId = host.addEngineInstance(
      mockEngine,
      { kind: 'sigrok', decoderId: 'i2c', channels: { scl: 0, sda: 1 }, options: { address_format: 'shifted' } },
      byId.get('i2c')!
    )
    const filterId = host.addEngineInstance(
      mockEngine,
      { kind: 'sigrok', decoderId: 'i2cfilter', channels: {}, options: { address: 80 }, parentId: i2cId },
      byId.get('i2cfilter')!
    )
    const eepromId = host.addEngineInstance(
      mockEngine,
      { kind: 'sigrok', decoderId: 'eeprom24xx', channels: {}, options: { address: '0x50' }, parentId: filterId },
      byId.get('eeprom24xx')!
    )

    expect((await host.decodeEngineInstance(mockEngine, i2cId)).ok).toBe(true)
    expect(framesById.get(i2cId)?.frames.length).toBeGreaterThan(0)

    expect((await host.decodeEngineInstance(mockEngine, filterId)).ok).toBe(true)
    expect(rowsById.get(filterId)?.flat().map((a) => a.text)).toContain('Pass 0x50')

    expect((await host.decodeEngineInstance(mockEngine, eepromId)).ok).toBe(true)
    const eepromTexts = rowsById.get(eepromId)?.flat().map((a) => a.text) ?? []
    expect(eepromTexts).toContain('EEPROM Write @ 50')
    expect(eepromTexts).toContain('Data write: 42')
    expect(eepromTexts).toContain('WRITE [42]')

    // Changing filter address to 0x51 drops the transaction cleanly downstream.
    host.updateEngineInstance(mockEngine, filterId, {
      kind: 'sigrok',
      decoderId: 'i2cfilter',
      channels: {},
      options: { address: 0x51 },
      parentId: i2cId
    })
    expect((await host.decodeEngineInstance(mockEngine, filterId)).ok).toBe(true)
    expect((await host.decodeEngineInstance(mockEngine, eepromId)).ok).toBe(true)
    expect(rowsById.get(eepromId)?.flat() ?? []).toHaveLength(0)

    // SPI -> spiflash
    const spiStream = packTransitions(synthSpiMode0(0xa5, 0x3c))
    const spiRes = await host.decodeDirect(301, {
      decoderId: 'spi',
      samplerate: 1_000_000,
      totalSamples: spiStream.totalSamples,
      initialValue: spiStream.initialValue,
      transitions: spiStream.data,
      channels: { clk: 0, miso: 1, mosi: 2, cs: 3 },
      options: { cpol: 0, cpha: 0, wordsize: 8, cs_polarity: 'active-low' },
      capturePython: true
    })
    expect(spiRes.ok).toBe(true)
    const spiFrames = (spiRes.pythonOutputs ?? []).map((p) => ({
      start: Number(p[0]),
      end: Number(p[1]),
      data: p[2]
    }))
    const flashRes = await host.decodeStackedDirect(302, {
      decoderId: 'spiflash',
      samplerate: 1_000_000,
      totalSamples: spiStream.totalSamples,
      frames: spiFrames,
      options: { format: 'name' }
    })
    expect(flashRes.ok).toBe(true)
    expect(flashRes.rows.flat().map((a) => a.text)).toContain('CMD: CUSTOM_A5')
  })

  it.skipIf(!SYSTEM_SIGROK_DIR)(
    'stacks real upstream GPL eeprom24xx and spiflash decoders over OUTPUT_PYTHON',
    async () => {
      const host = makeHost([SYSTEM_SIGROK_DIR!])
      const catalog = await host.listDecoders()
      const hasEeprom = catalog.decoders.some((d) => d.id === 'eeprom24xx')
      const hasSpiflash = catalog.decoders.some((d) => d.id === 'spiflash')
      if (!hasEeprom && !hasSpiflash) return

      if (hasEeprom) {
        const i2cStream = packTransitions(synthI2cWrite(0x50, 0x42))
        const i2c = await host.decodeDirect(401, {
          decoderId: 'i2c',
          samplerate: 1_000_000,
          totalSamples: i2cStream.totalSamples,
          initialValue: i2cStream.initialValue,
          transitions: i2cStream.data,
          channels: { scl: 0, sda: 1 },
          options: { address_format: 'shifted' },
          capturePython: true
        })
        expect(i2c.ok).toBe(true)
        const frames = (i2c.pythonOutputs ?? []).map((p) => ({
          start: Number(p[0]),
          end: Number(p[1]),
          data: p[2]
        }))
        const eeprom = await host.decodeStackedDirect(402, {
          decoderId: 'eeprom24xx',
          samplerate: 1_000_000,
          totalSamples: i2cStream.totalSamples,
          frames,
          options: {}
        })
        expect(eeprom.ok).toBe(true)
        expect(eeprom.annotationCount).toBeGreaterThan(0)
      }

      if (hasSpiflash) {
        const spiStream = packTransitions(synthSpiMode0(0x06, 0x00))
        const spi = await host.decodeDirect(403, {
          decoderId: 'spi',
          samplerate: 1_000_000,
          totalSamples: spiStream.totalSamples,
          initialValue: spiStream.initialValue,
          transitions: spiStream.data,
          channels: { clk: 0, miso: 1, mosi: 2, cs: 3 },
          options: { cpol: 0, cpha: 0, wordsize: 8, cs_polarity: 'active-low' },
          capturePython: true
        })
        expect(spi.ok).toBe(true)
        const frames = (spi.pythonOutputs ?? []).map((p) => ({
          start: Number(p[0]),
          end: Number(p[1]),
          data: p[2]
        }))
        const flash = await host.decodeStackedDirect(404, {
          decoderId: 'spiflash',
          samplerate: 1_000_000,
          totalSamples: spiStream.totalSamples,
          frames,
          options: {}
        })
        expect(flash.ok).toBe(true)
        expect(flash.annotationCount).toBeGreaterThan(0)
      }
    }
  )

  it('uses *Json engine bridge methods, clears busy on exception, and propagates truncation (SH-1/SH-2/SH-3)', async () => {
    expect(DEFAULT_MAX_TRANSITIONS).toBeGreaterThanOrEqual(5_000_000)
    expect(DEFAULT_MAX_ANNOTATIONS).toBeGreaterThanOrEqual(2_500_000)
    expect(DEFAULT_MAX_PYTHON_OUTPUTS).toBeGreaterThanOrEqual(2_500_000)
    expect(DEFAULT_DECODE_TIMEOUT_MS).toBeGreaterThanOrEqual(120_000)

    const host = makeHost([FIXTURE_DIR])
    const status = await host.listDecoders()
    const i2cMeta = status.decoders.find((d) => d.id === 'i2c')!
    const stream = packTransitions(synthI2cWrite(0x50, 0x42))

    let busy = false
    let storedAnnJson = ''
    let storedFramesJson = ''
    const jsonEngine: EngineExternalBridge = {
      addExternalDecoder: vi.fn(() => 90),
      updateExternalDecoder: vi.fn(),
      setExternalDecoderBusy: vi.fn((_id, b) => {
        busy = b
      }),
      setExternalAnnotations: vi.fn(),
      setExternalAnnotationsJson: vi.fn((_id, json) => {
        storedAnnJson = json
        busy = false
      }),
      setExternalFrames: vi.fn(),
      setExternalFramesJson: vi.fn((_id, json) => {
        storedFramesJson = json
      }),
      removeDecoder: vi.fn(),
      extractTransitions: vi.fn(() => ({
        captureId: 1,
        samplerate: 1_000_000,
        totalSamples: stream.totalSamples,
        channels: 4,
        initialValue: stream.initialValue,
        truncated: true,
        transitionCount: stream.data.length / 16,
        data: stream.data
      }))
    }

    const id = host.addEngineInstance(
      jsonEngine,
      { kind: 'sigrok', decoderId: 'i2c', channels: { scl: 0, sda: 1 }, options: { address_format: 'shifted' } },
      i2cMeta
    )
    const out = await host.decodeEngineInstance(jsonEngine, id)
    expect(out.ok).toBe(true)
    expect(out.truncated).toBe(true)
    expect(jsonEngine.setExternalAnnotationsJson).toHaveBeenCalledTimes(1)
    expect(jsonEngine.setExternalFramesJson).toHaveBeenCalledTimes(1)
    expect(jsonEngine.setExternalAnnotations).not.toHaveBeenCalled()
    expect(jsonEngine.setExternalFrames).not.toHaveBeenCalled()
    expect(JSON.parse(storedAnnJson).flat().map((a: SigrokAnnotation) => a.text)).toContain('Data write: 42')
    expect(JSON.parse(storedFramesJson).length).toBeGreaterThan(0)
    expect(busy).toBe(false)

    // Throwing inside setExternalFramesJson must NEVER leave decoder stuck busy=true.
    const throwingEngine: EngineExternalBridge = {
      ...jsonEngine,
      addExternalDecoder: vi.fn(() => 91),
      setExternalFramesJson: vi.fn(() => {
        throw new Error('simulated bridge failure')
      })
    }
    const id2 = host.addEngineInstance(
      throwingEngine,
      { kind: 'sigrok', decoderId: 'i2c', channels: { scl: 0, sda: 1 }, options: { address_format: 'shifted' } },
      i2cMeta
    )
    await expect(host.decodeEngineInstance(throwingEngine, id2)).rejects.toThrow('simulated bridge failure')
    expect(busy).toBe(false)

    // Hitting maxPythonOutputs must set truncated=true (SH-3).
    const truncRes = await host.decodeDirect(92, {
      decoderId: 'i2c',
      samplerate: 1_000_000,
      totalSamples: stream.totalSamples,
      initialValue: stream.initialValue,
      transitions: stream.data,
      channels: { scl: 0, sda: 1 },
      options: { address_format: 'shifted' },
      capturePython: true,
      maxPythonOutputs: 2
    })
    expect(truncRes.ok).toBe(true)
    expect(truncRes.truncated).toBe(true)
    expect(truncRes.pythonOutputs?.length).toBe(2)
  })

  it('implements libsigrokdecode v3 wait() semantics, raw spans, rows, lifecycle, optional pins, options, and typed OUTPUT_PYTHON (SH-4..SH-11)', async () => {
    const dir = makeTempDecoderDir({
      sem_probe: `
import collections
import sigrokdecode as srd

Item = collections.namedtuple('Item', ['ss', 'es', 'val'])

class Decoder(srd.Decoder):
    api_version = 3
    id = 'sem_probe'
    name = 'SemProbe'
    longname = 'Semantics Probe'
    desc = 'Tests SH-4..SH-11'
    license = 'mit'
    inputs = ['logic']
    outputs = ['sem_probe']
    channels = ({'id': 'd0', 'name': 'D0', 'desc': 'Data 0'},)
    optional_channels = ({'id': 'opt', 'name': 'OPT', 'desc': 'Optional'},)
    options = (
        {'id': 'addr', 'desc': 'Address', 'default': 0},
        {'id': 'stop', 'desc': 'Stop', 'default': 1.0, 'values': (0.5, 1.0, 1.5, 2.0)},
        {'id': 'mode', 'desc': 'Mode', 'default': 'a', 'values': ('a', 'b')},
    )
    annotations = (
        ('r0', 'Row Zero'),
        ('r1', 'Row One'),
    )

    def __init__(self):
        self.reset()

    def reset(self):
        self.samplerate = None
        self.sr_in_start = None

    def metadata(self, key, value):
        if key == srd.SRD_CONF_SAMPLERATE:
            self.samplerate = value

    def start(self):
        self.sr_in_start = self.samplerate
        self.out_ann = self.register(srd.OUTPUT_ANN)
        self.out_py = self.register(srd.OUTPUT_PYTHON)

    def decode(self):
        # SH-9 + SH-11 check
        self.put(0, 0, self.out_ann, [0, [f"sr={self.sr_in_start} addr={self.options['addr']} stop={self.options['stop']!r} mode={self.options['mode']}"]])
        # Samples: 0:0, 1:1, 2:1, 3:1, 4:0, 5:0, 6:1, 7:1, 8:0, 9:0, 10:1, 11:1
        p0 = self.wait()
        self.put(self.samplenum, self.samplenum, self.out_ann, [1, [f"init@{self.samplenum} opt={p0[1]}"]])
        p1 = self.wait() # 1 (D0=1)
        p_skip0 = self.wait([{'skip': 0}]) # stays at 1!
        self.put(self.samplenum, self.samplenum, self.out_ann, [1, [f"skip0@{self.samplenum} p={p_skip0[0]}"]])
        p_h = self.wait({0: 'high'}) # already high -> stays at 1!
        self.put(self.samplenum, self.samplenum, self.out_ann, [1, [f"high@{self.samplenum}"]])
        p_r = self.wait({0: 'rising'}) # next rise at 6!
        self.put(self.samplenum, self.samplenum, self.out_ann, [1, [f"rise@{self.samplenum}"]])
        p_neg = self.wait([{'skip': -5}, {0: 'falling'}]) # skip<0 always false -> fall at 8!
        self.put(self.samplenum, self.samplenum, self.out_ann, [1, [f"neg@{self.samplenum} m={self.matched}"]])
        p_skh = self.wait({'skip': 1, 0: 'h'}) # >= 9 and high -> 10!
        self.put(self.samplenum, self.samplenum, self.out_ann, [1, [f"skh@{self.samplenum}"]])
        p_ne = self.wait({0: 'no-edge'}) # at 10, old==cur -> stays at 10!
        self.put(self.samplenum, self.samplenum, self.out_ann, [1, [f"ne@{self.samplenum}"]])
        # Unassigned optional channel 1 must NEVER match 'l' (SH-10) -> matches skip:1 at 11!
        self.wait([{1: 'l'}, {'skip': 1}])
        self.put(self.samplenum, 999, self.out_ann, [1, [f"optl@{self.samplenum} m={self.matched}"]])
        # SH-8: emit namedtuple, tuple, bytes, bytearray, int-keyed dict
        self.put(1, 5, self.out_py, [Item(1, 5, 0xAB), ('k', 2), b'\\x01\\x02', bytearray(b'\\x03'), {7: 'seven'}])
`,
      sem_child: `
import sigrokdecode as srd

class Decoder(srd.Decoder):
    api_version = 3
    id = 'sem_child'
    name = 'SemChild'
    longname = 'Semantics Child'
    desc = 'Verifies SH-7 partial annotation_rows and SH-8 typed OUTPUT_PYTHON'
    license = 'mit'
    inputs = ['sem_probe']
    outputs = []
    annotations = (
        ('a0', 'First'),
        ('a1', 'Second'),
        ('a2', 'Uncovered Fallback'),
    )
    annotation_rows = (
        ('main', 'Main', (0, 1)),
    )

    def start(self):
        self.out_ann = self.register(srd.OUTPUT_ANN)

    def decode(self, ss, es, data):
        item, tup, bs, ba, d = data
        ok = (
            item.ss == 1 and item.es == 5 and item.val == 0xAB
            and isinstance(tup, tuple) and tup == ('k', 2)
            and isinstance(bs, bytes) and bs == b'\\x01\\x02'
            and isinstance(ba, bytearray) and ba == bytearray(b'\\x03')
            and isinstance(d, dict) and d.get(7) == 'seven'
        )
        self.put(ss, es, self.out_ann, [2, [f"typed_ok={ok}"]])
`
    })

    const host = makeHost([dir])
    const catalog = await host.listDecoders()
    const probeMeta = catalog.decoders.find((d) => d.id === 'sem_probe')!
    const childMeta = catalog.decoders.find((d) => d.id === 'sem_child')!

    // SH-7: omitted annotation_rows -> one row per annotations entry; partial annotation_rows -> fallback row.
    expect(probeMeta.rows).toEqual(['Row Zero', 'Row One'])
    expect(childMeta.rows).toEqual(['Main', 'Uncovered Fallback'])

    const stream = packTransitions([0, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1])
    const res = await host.decodeDirect(501, {
      decoderId: 'sem_probe',
      samplerate: 2_000_000,
      totalSamples: stream.totalSamples,
      initialValue: stream.initialValue,
      transitions: stream.data,
      channels: { d0: 0, opt: null },
      options: { addr: '0x50', stop: '1', mode: 'invalid_val' },
      capturePython: true
    })
    expect(res.ok).toBe(true)
    expect(res.rows).toHaveLength(2)

    // SH-9 (metadata before start) + SH-11 (hex int, float match, invalid clamped to default) + SH-6 (raw ss == es)
    expect(res.rows[0]).toEqual([
      expect.objectContaining({
        start: 0,
        end: 0,
        text: 'sr=2000000 addr=80 stop=1.0 mode=a'
      })
    ])

    const r1 = res.rows[1]
    expect(r1.map((a) => a.text)).toEqual([
      'init@0 opt=255',
      'skip0@1 p=1',
      'high@1',
      'rise@6',
      'neg@8 m=(False, True)',
      'skh@10',
      'ne@10',
      'optl@11 m=(False, True)'
    ])
    // SH-6: zero-width (start === end) and es > totalSamples preserved verbatim!
    expect(r1[0].start).toBe(0)
    expect(r1[0].end).toBe(0)
    expect(r1[r1.length - 1].start).toBe(11)
    expect(r1[r1.length - 1].end).toBe(999)

    // SH-8: typed OUTPUT_PYTHON round-trip into stacked child + SH-7 fallback row index 1.
    const frames = (res.pythonOutputs ?? []).map((p) => ({
      start: Number(p[0]),
      end: Number(p[1]),
      data: p[2]
    }))
    const childRes = await host.decodeStackedDirect(502, {
      decoderId: 'sem_child',
      samplerate: 2_000_000,
      totalSamples: stream.totalSamples,
      frames,
      options: {}
    })
    expect(childRes.ok).toBe(true)
    expect(childRes.rows[0]).toHaveLength(0)
    expect(childRes.rows[1].map((a) => a.text)).toEqual(['typed_ok=True'])
  })
})
