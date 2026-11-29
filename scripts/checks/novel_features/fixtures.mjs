import { mkdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { deflateRawSync } from 'node:zlib'

// Standard CRC32 table for ZIP generation.
const CRC_TABLE = (() => {
  const t = new Uint32Array(256)
  for (let i = 0; i < 256; i++) {
    let c = i
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
    t[i] = c >>> 0
  }
  return t
})()

function crc32(buf) {
  let c = 0xffffffff
  for (let i = 0; i < buf.length; i++) c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8)
  return (c ^ 0xffffffff) >>> 0
}

/**
 * Minimal pure-Node ZIP writer supporting Deflate compression for sigrok (.sr) archives.
 */
export function writeZip(filePath, entries) {
  const localParts = []
  const cdParts = []
  let offset = 0

  for (const { name, data } of entries) {
    const raw = Buffer.isBuffer(data) ? data : Buffer.from(data)
    const nameBuf = Buffer.from(name, 'utf8')
    const compressed = deflateRawSync(raw)
    const crc = crc32(raw)

    const local = Buffer.alloc(30 + nameBuf.length)
    local.writeUInt32LE(0x04034b50, 0)
    local.writeUInt16LE(20, 4) // version needed
    local.writeUInt16LE(0, 6) // flags
    local.writeUInt16LE(8, 8) // deflate
    local.writeUInt16LE(0, 10) // mod time
    local.writeUInt16LE(0x5421, 12) // mod date
    local.writeUInt32LE(crc, 14)
    local.writeUInt32LE(compressed.length, 18)
    local.writeUInt32LE(raw.length, 22)
    local.writeUInt16LE(nameBuf.length, 26)
    local.writeUInt16LE(0, 28) // extra len
    nameBuf.copy(local, 30)

    localParts.push(local, compressed)

    const cd = Buffer.alloc(46 + nameBuf.length)
    cd.writeUInt32LE(0x02014b50, 0)
    cd.writeUInt16LE(20, 4) // version made by
    cd.writeUInt16LE(20, 6) // version needed
    cd.writeUInt16LE(0, 8) // flags
    cd.writeUInt16LE(8, 10) // deflate
    cd.writeUInt16LE(0, 12) // mod time
    cd.writeUInt16LE(0x5421, 14) // mod date
    cd.writeUInt32LE(crc, 16)
    cd.writeUInt32LE(compressed.length, 20)
    cd.writeUInt32LE(raw.length, 24)
    cd.writeUInt16LE(nameBuf.length, 28)
    cd.writeUInt16LE(0, 30) // extra len
    cd.writeUInt16LE(0, 32) // comment len
    cd.writeUInt16LE(0, 34) // disk number
    cd.writeUInt16LE(0, 36) // internal attrs
    cd.writeUInt32LE(0, 38) // external attrs
    cd.writeUInt32LE(offset, 42)
    nameBuf.copy(cd, 46)

    cdParts.push(cd)
    offset += local.length + compressed.length
  }

  const cdBuf = Buffer.concat(cdParts)
  const eocd = Buffer.alloc(22)
  eocd.writeUInt32LE(0x06054b50, 0)
  eocd.writeUInt16LE(0, 4)
  eocd.writeUInt16LE(0, 6)
  eocd.writeUInt16LE(entries.length, 8)
  eocd.writeUInt16LE(entries.length, 10)
  eocd.writeUInt32LE(cdBuf.length, 12)
  eocd.writeUInt32LE(offset, 16)
  eocd.writeUInt16LE(0, 20)

  writeFileSync(filePath, Buffer.concat([...localParts, cdBuf, eocd]))
}

function gcd(a, b) {
  a = Math.abs(a)
  b = Math.abs(b)
  while (b !== 0) {
    const t = a % b
    a = b
    b = t
  }
  return a
}

function formatRateSr(hz) {
  if (hz >= 1_000_000_000 && hz % 1_000_000_000 === 0) return `${hz / 1_000_000_000} GHz`
  if (hz >= 1_000_000 && hz % 1_000_000 === 0) return `${hz / 1_000_000} MHz`
  if (hz >= 1_000 && hz % 1_000 === 0) return `${hz / 1_000} kHz`
  return `${hz} Hz`
}

function formatTimescaleVcd(samplerateHz) {
  const periodPs = Math.round(1e12 / samplerateHz)
  if (periodPs >= 1_000_000 && periodPs % 1_000_000 === 0) return `${periodPs / 1_000_000} us`
  if (periodPs >= 1_000 && periodPs % 1_000 === 0) return `${periodPs / 1_000} ns`
  return `${periodPs} ps`
}

/**
 * Deterministic multi-channel digital waveform builder supporting VCD and .sr export.
 */
export class SignalBuilder {
  constructor(channels, samplerateHz, initialMask = 0) {
    if (channels < 1 || channels > 16) throw new Error(`channels must be 1..16 (got ${channels})`)
    this.channels = channels
    this.samplerate = samplerateHz
    this.initialMask = initialMask & ((1 << channels) - 1)
    this.edges = []
  }

  ticksForUs(us) {
    return Math.round((us * 1e-6) * this.samplerate)
  }

  ticksForNs(ns) {
    return Math.round((ns * 1e-9) * this.samplerate)
  }

  set(tick, ch, val) {
    if (ch < 0 || ch >= this.channels) throw new Error(`channel ${ch} out of range 0..${this.channels - 1}`)
    const t = Math.max(0, Math.round(tick))
    this.edges.push({ tick: t, ch, val: val ? 1 : 0 })
  }

  pulse(startTick, ch, activeHigh, durationTicks) {
    this.set(startTick, ch, activeHigh ? 1 : 0)
    this.set(startTick + Math.max(1, Math.round(durationTicks)), ch, activeHigh ? 0 : 1)
  }

  addUartByte(startTick, ch, byte, baud = 115200) {
    const spb = this.samplerate / baud
    this.set(startTick, ch, 0) // start bit
    for (let i = 0; i < 8; i++) {
      this.set(startTick + Math.round((1 + i) * spb), ch, (byte >> i) & 1)
    }
    this.set(startTick + Math.round(9 * spb), ch, 1) // stop bit
    return startTick + Math.round(11 * spb)
  }

  addUartText(startTick, ch, text, baud = 115200) {
    let t = startTick
    for (let i = 0; i < text.length; i++) {
      t = this.addUartByte(t, ch, text.charCodeAt(i), baud)
    }
    return t
  }

  addI2cTransaction(startTick, scl, sda, segments, { freq = 400_000, nackLast = false } = {}) {
    const q = Math.max(1, Math.round(this.samplerate / freq / 4))
    let t = Math.round(startTick)
    for (let sIdx = 0; sIdx < segments.length; sIdx++) {
      const bytes = segments[sIdx]
      if (sIdx === 0) {
        this.set(t, sda, 0)
        t += q
      } else {
        this.set(t, scl, 0)
        this.set(t, sda, 1)
        t += q
        this.set(t, scl, 1)
        t += q
        this.set(t, sda, 0)
        t += q
      }
      for (let bIdx = 0; bIdx < bytes.length; bIdx++) {
        const byte = bytes[bIdx]
        for (let bit = 7; bit >= 0; bit--) {
          this.set(t, scl, 0)
          this.set(t, sda, (byte >> bit) & 1)
          t += 2 * q
          this.set(t, scl, 1)
          t += 2 * q
        }
        const isNack = nackLast && sIdx === segments.length - 1 && bIdx === bytes.length - 1
        this.set(t, scl, 0)
        this.set(t, sda, isNack ? 1 : 0)
        t += 2 * q
        this.set(t, scl, 1)
        t += 2 * q
      }
    }
    this.set(t, scl, 0)
    this.set(t, sda, 0)
    t += q
    this.set(t, scl, 1)
    t += q
    this.set(t, sda, 1)
    t += 2 * q
    return t
  }

  addSpiTransaction(startTick, { clk, mosi, miso = null, cs }, txBytes, rxBytes = [], { freq = 2_000_000 } = {}) {
    const h = Math.max(1, Math.round((0.5 * this.samplerate) / freq))
    let t = Math.round(startTick)
    this.set(t, cs, 0)
    t += 3 * h
    for (let b = 0; b < txBytes.length; b++) {
      const tx = txBytes[b]
      const rx = rxBytes[b] ?? 0xff
      for (let bit = 7; bit >= 0; bit--) {
        if (mosi != null) this.set(t, mosi, (tx >> bit) & 1)
        if (miso != null) this.set(t, miso, (rx >> bit) & 1)
        t += h
        this.set(t, clk, 1)
        t += h
        this.set(t, clk, 0)
        t += h
      }
      t += 2 * h
    }
    this.set(t, cs, 1)
    t += 2 * h
    return t
  }

  addPwmCycles(startTick, ch, periodTicks, cycles, dutyFn) {
    let t = Math.round(startTick)
    for (let i = 0; i < cycles; i++) {
      const duty = typeof dutyFn === 'function' ? dutyFn(i) : dutyFn
      const highTicks = Math.max(1, Math.min(periodTicks - 1, Math.round(periodTicks * duty)))
      this.set(t, ch, 1)
      this.set(t + highTicks, ch, 0)
      t += periodTicks
    }
    // Emit one extra rising+falling anchor so pwm::decode closes the final cycle.
    this.set(t, ch, 1)
    this.set(t + Math.max(1, Math.round(periodTicks * 0.1)), ch, 0)
    return t + periodTicks
  }

  compileTimeline(endTick) {
    const sorted = [...this.edges].sort((a, b) => a.tick - b.tick)
    const frames = []
    let cur = this.initialMask
    let idx = 0
    while (idx < sorted.length && sorted[idx].tick === 0) {
      const e = sorted[idx++]
      cur = e.val ? cur | (1 << e.ch) : cur & ~(1 << e.ch)
    }
    const initVal = cur
    while (idx < sorted.length) {
      const t = sorted[idx].tick
      if (t >= endTick) break
      const prev = cur
      while (idx < sorted.length && sorted[idx].tick === t) {
        const e = sorted[idx++]
        cur = e.val ? cur | (1 << e.ch) : cur & ~(1 << e.ch)
      }
      if (cur !== prev) {
        frames.push({ tick: t, val: cur, diff: prev ^ cur })
      }
    }
    return { initVal, frames }
  }

  writeVcd(filePath, { endTick, channelNames = null }) {
    const { initVal, frames } = this.compileTimeline(endTick)
    const names = Array.from({ length: this.channels }, (_, i) => channelNames?.[i] ?? `D${i}`)
    const idFor = (i) => String.fromCharCode(33 + i) // '!' .. '0'

    const lines = [
      '$version Edgewise E2E Fixture $end',
      `$timescale ${formatTimescaleVcd(this.samplerate)} $end`,
      '$scope module logic $end',
      ...names.map((n, i) => `$var wire 1 ${idFor(i)} ${n.replace(/\s+/g, '_')} $end`),
      '$upscope $end',
      '$enddefinitions $end',
      '#0',
      '$dumpvars',
      ...names.map((_, i) => `${(initVal >> i) & 1}${idFor(i)}`),
      '$end'
    ]

    let stepGcd = 0
    let prevTick = 0
    for (const f of frames) {
      const delta = f.tick - prevTick
      if (delta > 0) stepGcd = stepGcd === 0 ? delta : gcd(stepGcd, delta)
      prevTick = f.tick
      lines.push(`#${f.tick}`)
      for (let i = 0; i < this.channels; i++) {
        if ((f.diff >> i) & 1) {
          lines.push(`${(f.val >> i) & 1}${idFor(i)}`)
        }
      }
    }

    const finalDelta = endTick - prevTick
    if (finalDelta > 0) stepGcd = stepGcd === 0 ? finalDelta : gcd(stepGcd, finalDelta)
    // Guarantee load_vcd derives exact samplerate (gcd == 1) without altering sample duration.
    if (stepGcd > 1 && endTick >= 2 && endTick - 1 > prevTick) {
      lines.push(`#${endTick - 1}`)
    }
    lines.push(`#${endTick}`)

    writeFileSync(filePath, lines.join('\n') + '\n', 'utf8')
    return filePath
  }

  writeSr(filePath, { endTick, channelNames = null }) {
    const unitsize = this.channels > 8 ? 2 : 1
    const { initVal, frames } = this.compileTimeline(endTick)
    const buf = Buffer.alloc(endTick * unitsize)

    let prevTick = 0
    let prevVal = initVal
    const fill = (from, to, val) => {
      if (unitsize === 1) {
        buf.fill(val & 0xff, from, to)
      } else {
        const lo = val & 0xff
        const hi = (val >> 8) & 0xff
        for (let i = from; i < to; i++) {
          buf[i * 2] = lo
          buf[i * 2 + 1] = hi
        }
      }
    }
    for (const f of frames) {
      fill(prevTick, f.tick, prevVal)
      prevTick = f.tick
      prevVal = f.val
    }
    fill(prevTick, endTick, prevVal)

    const names = Array.from({ length: this.channels }, (_, i) => channelNames?.[i] ?? `D${i}`)
    const metaLines = [
      '[global]',
      'sigrok version=0.5.2',
      '',
      '[device 1]',
      'capturefile=logic-1',
      `total probes=${this.channels}`,
      `samplerate=${formatRateSr(this.samplerate)}`,
      'total analog=0',
      ...names.map((n, i) => `probe${i + 1}=${n}`),
      `unitsize=${unitsize}`
    ]

    writeZip(filePath, [
      { name: 'version', data: '2' },
      { name: 'metadata', data: metaLines.join('\n') + '\n' },
      { name: 'logic-1-1', data: buf }
    ])
    return filePath
  }
}

/**
 * Generates all deterministic F1, F2, F3, and Tier-4 .vcd/.sr fixtures inside `rootDir`.
 */
export function generateAllFixtures(rootDir) {
  mkdirSync(rootDir, { recursive: true })
  const ch8 = ['TX', 'SCL', 'SDA', 'CLK', 'MOSI', 'MISO', 'CS', 'PWM']
  // Idle high on TX(0), SCL(1), SDA(2), CS(6)
  const idleI2cSpiUart = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 6)

  // ---------------------------------------------------------------------------
  // F1 Fixture Set 1: Good vs Buggy I2C+SPI (20 MHz & 10 MHz)
  // ---------------------------------------------------------------------------
  const buildF1Good = (rate) => {
    const b = new SignalBuilder(8, rate, idleI2cSpiUart)
    // Identical initial handshake at 500 us
    b.addI2cTransaction(b.ticksForUs(500), 1, 2, [[0xa0, 0x10, 0xaa]], { nackLast: false })
    b.addSpiTransaction(b.ticksForUs(1500), { clk: 3, mosi: 4, miso: 5, cs: 6 }, [0x9f, 0xde, 0xad], [0xff, 0x11, 0x22])
    // Second I2C Write 0x50 (ACK) at 3500 us
    b.addI2cTransaction(b.ticksForUs(3500), 1, 2, [[0xa0, 0x20, 0x55]], { nackLast: false })
    // Second SPI Transaction at 5000 us
    b.addSpiTransaction(b.ticksForUs(5000), { clk: 3, mosi: 4, miso: 5, cs: 6 }, [0x03, 0xde, 0x01], [0xaa, 0xbb, 0xcc])
    // Third SPI Transaction at 7000 us (present in Good, dropped in Buggy)
    b.addSpiTransaction(b.ticksForUs(7000), { clk: 3, mosi: 4, miso: 5, cs: 6 }, [0x05, 0x42], [0x00, 0x01])
    return b
  }

  const buildF1Buggy = (rate, spiSkewNs) => {
    const b = new SignalBuilder(8, rate, idleI2cSpiUart)
    // Identical initial handshake at 500 us
    b.addI2cTransaction(b.ticksForUs(500), 1, 2, [[0xa0, 0x10, 0xaa]], { nackLast: false })
    b.addSpiTransaction(b.ticksForUs(1500), { clk: 3, mosi: 4, miso: 5, cs: 6 }, [0x9f, 0xde, 0xad], [0xff, 0x11, 0x22])
    // Second I2C Write 0x50 shifted +2.5 us AND ACK -> NACK regression!
    b.addI2cTransaction(b.ticksForNs(3_500_000 + 2500), 1, 2, [[0xa0, 0x20, 0x55]], { nackLast: true })
    // Second SPI Transaction shifted +spiSkewNs AND byte mutation 0xDE -> 0xBA!
    b.addSpiTransaction(
      b.ticksForNs(5_000_000 + spiSkewNs),
      { clk: 3, mosi: 4, miso: 5, cs: 6 },
      [0x03, 0xba, 0x01],
      [0xaa, 0xbb, 0xcc]
    )
    // Third SPI dropped; extra I2C probe to 0x51 (NACK) added at 8500 us so trailing ACK,P suffix
    // does not match Tx2's ACK,P in diff_decoder_row suffix stripping.
    b.addI2cTransaction(b.ticksForUs(8500), 1, 2, [[0xa2]], { nackLast: true })
    return b
  }

  const f1Good20Vcd = join(rootDir, 'f1_good_20mhz.vcd')
  buildF1Good(20_000_000).writeVcd(f1Good20Vcd, { endTick: 240_000, channelNames: ch8 })

  const f1Buggy20Vcd = join(rootDir, 'f1_buggy_20mhz.vcd')
  buildF1Buggy(20_000_000, 350).writeVcd(f1Buggy20Vcd, { endTick: 240_000, channelNames: ch8 })

  const f1Buggy10Vcd = join(rootDir, 'f1_buggy_10mhz.vcd')
  buildF1Buggy(10_000_000, 400).writeVcd(f1Buggy10Vcd, { endTick: 120_000, channelNames: ch8 })

  // ---------------------------------------------------------------------------
  // F1 Fixture Set 2: Board Rev A (.sr, 10 MHz, 8ch) vs Rev B (.vcd, 20 MHz, reordered/subset)
  // ---------------------------------------------------------------------------
  const revACh = ['UART_TX', 'SCL', 'SDA', 'CLK', 'MOSI', 'MISO', 'CS', 'IRQ']
  const revA = new SignalBuilder(8, 10_000_000, (1 << 0) | (1 << 1) | (1 << 2) | (1 << 6))
  revA.addUartText(revA.ticksForUs(200), 0, 'OK\n', 115200)
  revA.addI2cTransaction(revA.ticksForUs(1200), 1, 2, [[0xa0, 0x10, 0xca, 0xfe]], { nackLast: false })
  revA.addSpiTransaction(revA.ticksForUs(3000), { clk: 3, mosi: 4, miso: 5, cs: 6 }, [0x9f, 0x12, 0x34], [0xff, 0x55, 0x66])
  revA.pulse(revA.ticksForUs(5000), 7, true, revA.ticksForUs(40))
  const f1RevASr = join(rootDir, 'f1_rev_a_10mhz.sr')
  revA.writeSr(f1RevASr, { endTick: 80_000, channelNames: revACh })

  // Rev B: 20 MHz, 6 channels in reordered order (UART_TX & MISO omitted)
  const revBCh = ['SDA', 'SCL', 'CS', 'MOSI', 'CLK', 'IRQ']
  // Idle high: SDA(0), SCL(1), CS(2)
  const revB = new SignalBuilder(6, 20_000_000, (1 << 0) | (1 << 1) | (1 << 2))
  revB.addI2cTransaction(revB.ticksForUs(1200), 1, 0, [[0xa0, 0x10, 0xca, 0xff]], { nackLast: false }) // 0xFE -> 0xFF
  revB.addSpiTransaction(revB.ticksForUs(3000), { clk: 4, mosi: 3, miso: null, cs: 2 }, [0x9f, 0x12, 0x35]) // 0x34 -> 0x35
  revB.pulse(revB.ticksForNs(5_001_500), 5, true, revB.ticksForUs(40)) // +1.5 us skew
  const f1RevBVcd = join(rootDir, 'f1_rev_b_20mhz.vcd')
  revB.writeVcd(f1RevBVcd, { endTick: 160_000, channelNames: revBCh })

  // ---------------------------------------------------------------------------
  // F1 Fixture Set 3: Alignment Anchor Fixtures (500 us pre-idle shift)
  // ---------------------------------------------------------------------------
  const anchorCh = ['CLK', 'MOSI', 'CS', 'IRQ']
  const anchorRef = new SignalBuilder(4, 20_000_000, 1 << 2)
  anchorRef.pulse(anchorRef.ticksForUs(100), 3, true, anchorRef.ticksForUs(20)) // FirstEdge at 100 us
  anchorRef.addSpiTransaction(anchorRef.ticksForUs(1000), { clk: 0, mosi: 1, miso: null, cs: 2 }, [0xaa, 0x55])
  const f1AnchorRefVcd = join(rootDir, 'f1_anchor_ref.vcd')
  anchorRef.writeVcd(f1AnchorRefVcd, { endTick: 60_000, channelNames: anchorCh })

  const anchorShifted = new SignalBuilder(4, 20_000_000, 1 << 2)
  anchorShifted.pulse(anchorShifted.ticksForUs(600), 3, true, anchorShifted.ticksForUs(20)) // FirstEdge shifted +500 us
  anchorShifted.addSpiTransaction(anchorShifted.ticksForUs(1500), { clk: 0, mosi: 1, miso: null, cs: 2 }, [0xaa, 0x55])
  const f1AnchorShiftedVcd = join(rootDir, 'f1_anchor_shifted.vcd')
  anchorShifted.writeVcd(f1AnchorShiftedVcd, { endTick: 70_000, channelNames: anchorCh })

  // Corrupted / invalid VCD for Tier 2 error test
  const f1CorruptVcd = join(rootDir, 'f1_corrupt.vcd')
  writeFileSync(f1CorruptVcd, '$version broken $end\n$timescale 1 ns $end\n$enddefinitions $end\n', 'utf8')

  // ---------------------------------------------------------------------------
  // F2 Fixture Set: High-rate (100 MHz, q=10ns) vs Coarse-rate (2 MHz, q=500ns)
  // ---------------------------------------------------------------------------
  const f2Ch = ['CLK', 'MOSI', 'MISO', 'CS']
  // Fast: 100 MHz => 1 tick = 10 ns. Rule: CS Falling -> Next CLK Rising while CS==Low, min=100ns, max=500ns
  const f2Fast = new SignalBuilder(4, 100_000_000, 1 << 3) // CS idle high
  // Helper to emit CS fall -> delay -> 8-bit SPI clock burst -> CS rise
  const emitCsSpiBurst = (b, csFallNs, delayNs, txByte = 0xa5) => {
    const tFall = b.ticksForNs(csFallNs)
    const tClk0 = b.ticksForNs(csFallNs + delayNs)
    b.set(tFall, 3, 0) // CS low
    let t = tClk0
    const h = b.ticksForNs(250) // 2 MHz SPI half period = 25 ticks @ 100 MHz (or 1 tick @ 2 MHz)
    for (let bit = 7; bit >= 0; bit--) {
      b.set(t - Math.max(1, Math.floor(h / 2)), 1, (txByte >> bit) & 1)
      b.set(t, 0, 1) // CLK rising
      b.set(t + h, 0, 0)
      t += 2 * h
    }
    b.set(t + h, 3, 1) // CS high
    return t + 2 * h
  }
  // 1) Pass: 200 ns
  emitCsSpiBurst(f2Fast, 1_000, 200, 0x9f)
  // 2) TooShort: 50 ns (< 100 ns)
  emitCsSpiBurst(f2Fast, 10_000, 50, 0x11)
  // 3) TooLong: 800 ns (> 500 ns)
  emitCsSpiBurst(f2Fast, 20_000, 800, 0x22)
  // 4) Exact lower bound: 100 ns (== min_ns)
  emitCsSpiBurst(f2Fast, 30_000, 100, 0x33)
  // 5) Pass: 300 ns
  emitCsSpiBurst(f2Fast, 40_000, 300, 0x44)
  // 6) Unqualified CLK rising edges while CS == High (must be ignored by while CS==Low qualifier)
  f2Fast.pulse(f2Fast.ticksForNs(50_000), 0, true, f2Fast.ticksForNs(200))
  f2Fast.pulse(f2Fast.ticksForNs(51_000), 0, true, f2Fast.ticksForNs(200))
  // 7) Trailing unpaired CS falling edge (no CLK edge follows)
  f2Fast.set(f2Fast.ticksForNs(60_000), 3, 0)
  const f2FastVcd = join(rootDir, 'f2_fast_100mhz.vcd')
  f2Fast.writeVcd(f2FastVcd, { endTick: f2Fast.ticksForNs(70_000), channelNames: f2Ch })

  // Coarse: 2 MHz => 1 tick = 500 ns (quantum = 500 ns).
  const f2Coarse = new SignalBuilder(4, 2_000_000, 1 << 3)
  // 1) Pass: 1500 ns (3 ticks)
  emitCsSpiBurst(f2Coarse, 5_000, 1_500, 0x9f)
  // 2) TooShort: 500 ns (1 tick, < 1000 ns)
  emitCsSpiBurst(f2Coarse, 25_000, 500, 0x11)
  // 3) TooLong: 3500 ns (7 ticks, > 2000 ns)
  emitCsSpiBurst(f2Coarse, 45_000, 3_500, 0x22)
  // 4) Unpaired trailing CS fall
  f2Coarse.set(f2Coarse.ticksForNs(65_000), 3, 0)
  const f2CoarseVcd = join(rootDir, 'f2_coarse_2mhz.vcd')
  f2Coarse.writeVcd(f2CoarseVcd, { endTick: f2Coarse.ticksForNs(75_000), channelNames: f2Ch })

  // ---------------------------------------------------------------------------
  // F3 Fixture Set: Multi-Hop Causal Pipeline (UART -> GPIO_IRQ -> SPI -> PWM duty shift)
  // ---------------------------------------------------------------------------
  const f3Ch = ['UART_TX', 'GPIO_IRQ', 'SCL', 'CLK', 'MOSI', 'MISO', 'CS', 'PWM']
  const f3 = new SignalBuilder(8, 20_000_000, (1 << 0) | (1 << 2) | (1 << 6))
  const pwmPeriod = f3.ticksForUs(50) // 20 kHz PWM (50 us period)
  const endUs = 15_000
  // Continuous 20 kHz PWM across 0..15000 us, shifting from 20% to 75% in 3 bursts after SPI completes
  const highIntervalsUs = [
    [1900, 2250],
    [5100, 5450],
    [8050, 8400]
  ]
  const totalPwmCycles = Math.floor(endUs / 50) - 1
  for (let c = 0; c < totalPwmCycles; c++) {
    const startUs = c * 50
    const isHighDuty = highIntervalsUs.some(([a, z]) => startUs >= a && startUs < z)
    const highTicks = Math.round(pwmPeriod * (isHighDuty ? 0.75 : 0.2))
    const t0 = f3.ticksForUs(startUs)
    f3.set(t0, 7, 1)
    f3.set(t0 + highTicks, 7, 0)
  }

  // Chain 1 (Complete): UART CMD1 (~1000 us) -> GPIO_IRQ (+50 us) -> SPI (+800 us BOTTLENECK) -> PWM 75% (+60 us)
  const u1End = f3.addUartText(f3.ticksForUs(500), 0, 'CMD1\n', 115200)
  const irq1 = u1End + f3.ticksForUs(50)
  f3.pulse(irq1, 1, true, f3.ticksForUs(20))
  const spi1 = irq1 + f3.ticksForUs(800)
  f3.addSpiTransaction(spi1, { clk: 3, mosi: 4, miso: 5, cs: 6 }, [0x01, 0xaa], [0x00, 0x11])

  // Chain 2 (Complete): UART CMD2 (~3600 us) -> GPIO_IRQ (+45 us) -> SPI (+900 us BOTTLENECK) -> PWM 75% (+55 us)
  const u2End = f3.addUartText(f3.ticksForUs(3600), 0, 'CMD2\n', 115200)
  const irq2 = u2End + f3.ticksForUs(45)
  f3.pulse(irq2, 1, true, f3.ticksForUs(20))
  const spi2 = irq2 + f3.ticksForUs(900)
  f3.addSpiTransaction(spi2, { clk: 3, mosi: 4, miso: 5, cs: 6 }, [0x02, 0xbb], [0x00, 0x22])

  // Chain 3 (Complete): UART CMD3 (~6600 us) -> GPIO_IRQ (+55 us) -> SPI (+850 us BOTTLENECK) -> PWM 75% (+65 us)
  const u3End = f3.addUartText(f3.ticksForUs(6600), 0, 'CMD3\n', 115200)
  const irq3 = u3End + f3.ticksForUs(55)
  f3.pulse(irq3, 1, true, f3.ticksForUs(20))
  const spi3 = irq3 + f3.ticksForUs(850)
  f3.addSpiTransaction(spi3, { clk: 3, mosi: 4, miso: 5, cs: 6 }, [0x03, 0xcc], [0x00, 0x33])

  // Chain 4 (Stalled at Hop 2): UART CMD4 (~10000 us) -> GPIO_IRQ (+50 us) -> NO SPI!
  const u4End = f3.addUartText(f3.ticksForUs(10000), 0, 'CMD4\n', 115200)
  const irq4 = u4End + f3.ticksForUs(50)
  f3.pulse(irq4, 1, true, f3.ticksForUs(20))

  // Chain 5 (Boundary-Clipped at end of capture): UART CMD5 (~14350 us) -> GPIO_IRQ (+50 us) -> ends at 15000 us (< maxDelayUs 1500 us)
  const u5End = f3.addUartText(f3.ticksForUs(14350), 0, 'CMD5\n', 115200)
  const irq5 = u5End + f3.ticksForUs(50)
  f3.pulse(irq5, 1, true, f3.ticksForUs(20))

  const f3PipelineVcd = join(rootDir, 'f3_pipeline_20mhz.vcd')
  f3.writeVcd(f3PipelineVcd, { endTick: f3.ticksForUs(endUs), channelNames: f3Ch })

  return {
    rootDir,
    f1Good20Vcd,
    f1Buggy20Vcd,
    f1Buggy10Vcd,
    f1RevASr,
    f1RevBVcd,
    f1AnchorRefVcd,
    f1AnchorShiftedVcd,
    f1CorruptVcd,
    f2FastVcd,
    f2CoarseVcd,
    f3PipelineVcd
  }
}
