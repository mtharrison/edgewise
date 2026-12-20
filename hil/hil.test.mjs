import { spawnSync } from 'node:child_process'
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'
import {
  assertCaptureIntegrity,
  assertDecodedPayloads,
  assertTimingContracts,
  buildRateMatrix,
  containsContiguousSubsequence,
  formatAggregatedJunit,
  formatConsoleTable,
  formatMarkdownSummary,
  parsePwmAnnotation,
  parseRateHz,
  selectProfileName
} from './lib.mjs'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const REPO_ROOT = path.resolve(__dirname, '..')

describe('HIL harness core helpers', () => {
  const profilesConfig = JSON.parse(readFileSync(path.join(__dirname, 'profiles.json'), 'utf8'))

  it('parses human-readable sample rates', () => {
    expect(parseRateHz('1M')).toBe(1_000_000)
    expect(parseRateHz('24MHz')).toBe(24_000_000)
    expect(parseRateHz('25 MS/s')).toBe(25_000_000)
    expect(parseRateHz('500kHz')).toBe(500_000)
    expect(parseRateHz(8_000_000)).toBe(8_000_000)
    expect(() => parseRateHz('0')).toThrow()
    expect(() => parseRateHz('bogus')).toThrow()
  })

  it('selects matching profiles and filters unsupported device rates', () => {
    const fx2 = {
      id: 'fx2:1:2',
      driver: 'fx2lafw',
      samplerates: [1_000_000, 8_000_000, 16_000_000, 24_000_000]
    }
    const saleae = {
      id: 'saleae:1:3',
      driver: 'saleae',
      samplerates: [1_000_000, 5_000_000, 10_000_000, 25_000_000]
    }
    const sigrok = {
      id: 'sigrok:sipeed-slogic-analyzer',
      driver: 'sigrok',
      samplerates: [1_000_000, 4_000_000, 8_000_000]
    }

    expect(selectProfileName(fx2, profilesConfig)).toBe('fx2')
    expect(selectProfileName(saleae, profilesConfig)).toBe('saleae')
    expect(selectProfileName(sigrok, profilesConfig)).toBe('sigrok')
    expect(selectProfileName({ id: 'demo', driver: 'demo' }, profilesConfig)).toBe('demo')

    const fx2Matrix = buildRateMatrix(fx2, profilesConfig.profiles.fx2)
    expect(fx2Matrix.skipped).toEqual([])
    expect(fx2Matrix.cases.map((c) => [c.rate, c.mode])).toEqual([
      [1_000_000, 'sweep'],
      [8_000_000, 'sweep'],
      [16_000_000, 'sweep'],
      [24_000_000, 'sweep'],
      [24_000_000, 'sustained']
    ])

    const sigrokMatrix = buildRateMatrix(sigrok, profilesConfig.profiles.sigrok, { sustained: '0' })
    expect(sigrokMatrix.skipped).toEqual([16_000_000])
    expect(sigrokMatrix.cases.map((c) => c.rate)).toEqual([1_000_000, 4_000_000, 8_000_000])
  })

  it('catches premature capture stalls and dropped buffers', () => {
    expect(
      assertCaptureIntegrity(
        { requestedSamples: 2_000_000, capturedSamples: 2_000_000, samplerate: 8_000_000, channels: 8 },
        8_000_000
      ).ok
    ).toBe(true)

    const dropped = assertCaptureIntegrity(
      { requestedSamples: 24_000_000, capturedSamples: 19_500_000, samplerate: 24_000_000, channels: 8 },
      24_000_000
    )
    expect(dropped.ok).toBe(false)
    expect(dropped.errors[0]).toContain('Premature capture stall/drop')
  })

  it('verifies exact decoded UART, I2C, SPI, and PWM payloads and catches corruption', () => {
    expect(containsContiguousSubsequence(['a', 'b', 'c', 'd'], ['b', 'c'])).toBe(true)
    expect(containsContiguousSubsequence(['a', 'b', 'x', 'c'], ['b', 'c'])).toBe(false)
    expect(parsePwmAnnotation('25.0% · 10.0 kHz')).toEqual({ dutyPct: 25, freqHz: 10_000 })

    const picoExpected = profilesConfig.profiles.fx2.expected
    const goodDecode = {
      decoders: [
        {
          kind: 'UART',
          errorCount: 0,
          terminalLines: [{ text: 'EDGEWISE-HIL-OK' }, { text: 'SEQ=0123456789' }]
        }
      ],
      annotations: [
        ...picoExpected.i2cData.map((value) => ({ decoder: 'I²C', row: 'Data', value })),
        ...picoExpected.spiMosi.flat().map((value) => ({ decoder: 'SPI', row: 'MOSI', value })),
        ...picoExpected.spiMiso.flat().map((value) => ({ decoder: 'SPI', row: 'MISO', value })),
        ...Array.from({ length: 120 }, () => ({ decoder: 'PWM', row: 'Cycles', value: '25.0% · 10.0 kHz' }))
      ]
    }
    const okRes = assertDecodedPayloads(goodDecode, picoExpected)
    expect(okRes.ok).toBe(true)

    // Corrupt a single SPI MISO byte and verify the assertion fails precisely on SPI.
    const badDecode = structuredClone(goodDecode)
    const misoIdx = badDecode.annotations.findIndex((a) => a.decoder === 'SPI' && a.row === 'MISO' && a.value === '0xBE')
    badDecode.annotations[misoIdx].value = '0x00'
    const badRes = assertDecodedPayloads(badDecode, picoExpected)
    expect(badRes.ok).toBe(false)
    expect(badRes.spi.ok).toBe(false)
    expect(badRes.uart.ok).toBe(true)
    expect(badRes.i2c.ok).toBe(true)
    expect(badRes.pwm.ok).toBe(true)
  })

  it('validates contract results and renders Markdown, console, and JUnit summaries', () => {
    const chk = assertTimingContracts({
      passed: true,
      totalRules: 2,
      failedRules: 0,
      results: [
        { failedGate: false, result: { ruleId: 'r1', ruleName: 'Rule 1', totalPairs: 12, worstMarginNs: 2500 } },
        { failedGate: false, result: { ruleId: 'r2', ruleName: 'Rule 2', totalPairs: 8, worstMarginNs: 1200 } }
      ]
    })
    expect(chk.ok).toBe(true)
    expect(chk.worstMarginNs).toBe(1200)

    const report = {
      timestamp: '2026-12-20T04:00:00.000Z',
      host: 'linux-x64',
      passed: false,
      totalCases: 2,
      passedCases: 1,
      failedCases: 1,
      rows: [
        {
          deviceId: 'fx2:1:2',
          profile: 'fx2',
          rate: 8_000_000,
          mode: 'sweep',
          capturedSamples: 2_000_000,
          captureOk: true,
          uartOk: true,
          i2cOk: true,
          spiOk: true,
          pwmOk: true,
          contractsOk: true,
          worstMarginNs: 2500,
          passed: true,
          elapsedMs: 320,
          errors: []
        },
        {
          deviceId: 'fx2:1:2',
          profile: 'fx2',
          rate: 24_000_000,
          mode: 'sustained',
          capturedSamples: 12_000_000,
          captureOk: false,
          uartOk: null,
          i2cOk: null,
          spiOk: null,
          pwmOk: null,
          contractsOk: null,
          worstMarginNs: null,
          passed: false,
          elapsedMs: 650,
          errors: ['Premature capture stall/drop: got 12000000 of 48000000 requested samples']
        }
      ]
    }

    const md = formatMarkdownSummary(report)
    expect(md).toContain('# Edgewise HIL Verification Summary — FAIL')
    expect(md).toContain('| `fx2:1:2` | fx2 | 8 MHz | sweep |')
    expect(md).toContain('Premature capture stall/drop')

    const consoleOut = formatConsoleTable(report)
    expect(consoleOut).toContain('HIL result: FAIL (1/2 passed)')

    const xml = formatAggregatedJunit(report)
    expect(xml).toContain('tests="2" failures="1"')
    expect(xml).toContain('<failure type="HilFailure"')
  })

  it('keeps Pico C firmware waveform_spec.h aligned with HIL profiles and contracts', () => {
    const header = readFileSync(path.join(__dirname, 'pico-siggen', 'src', 'waveform_spec.h'), 'utf8')
    const contracts = JSON.parse(readFileSync(path.join(__dirname, 'contracts', 'pico-siggen.json'), 'utf8'))
    const decoders = JSON.parse(readFileSync(path.join(__dirname, 'decoders', 'pico-siggen.json'), 'utf8'))

    expect(header).toContain('"EDGEWISE-HIL-OK\\r\\n"')
    expect(header).toContain('"SEQ=0123456789\\r\\n"')
    expect(header).toContain('0xA0u, 0x10u, 0xDEu, 0xADu')
    expect(header).toContain('0x9Fu, 0x00u, 0x00u, 0x00u')
    expect(header).toContain('0xCAu, 0xFEu, 0xBAu, 0xBEu')
    expect(contracts.rules.length).toBeGreaterThanOrEqual(6)
    expect(decoders.decoders.map((d) => d.kind)).toEqual(['uart', 'i2c', 'spi', 'pwm'])
  })

  it('runs hil/run-hil.mjs end-to-end against the compiled edgewise CLI (demo profile)', () => {
    const exe = process.platform === 'win32' ? 'edgewise.exe' : 'edgewise'
    const bin = [
      path.join(REPO_ROOT, 'target', 'release', exe),
      path.join(REPO_ROOT, 'target', 'debug', exe)
    ].find((p) => existsSync(p))
    expect(bin, 'expected compiled edgewise binary in target/release or target/debug').toBeTruthy()

    const tmp = mkdtempSync(path.join(os.tmpdir(), 'edgewise-hil-test-'))
    try {
      const mdPath = path.join(tmp, 'summary.md')
      const junitPath = path.join(tmp, 'junit.xml')
      const jsonPath = path.join(tmp, 'report.json')

      const res = spawnSync(
        process.execPath,
        [
          path.join(__dirname, 'run-hil.mjs'),
          '--bin',
          bin,
          '--device',
          'demo',
          '--rates',
          '20M,25M',
          '--duration',
          '40ms',
          '--sustained',
          '60ms',
          '--markdown',
          mdPath,
          '--junit',
          junitPath,
          '--json',
          jsonPath
        ],
        { encoding: 'utf8', timeout: 60_000 }
      )

      expect(res.status, `stdout:\n${res.stdout}\nstderr:\n${res.stderr}`).toBe(0)
      expect(res.stdout).toContain('HIL result: PASS (3/3 passed)')

      const md = readFileSync(mdPath, 'utf8')
      expect(md).toContain('# Edgewise HIL Verification Summary — PASS')
      expect(md).toContain('20 MHz')
      expect(md).toContain('25 MHz')
      expect(md).toContain('sustained')

      const xml = readFileSync(junitPath, 'utf8')
      expect(xml).toContain('tests="3" failures="0"')

      const report = JSON.parse(readFileSync(jsonPath, 'utf8'))
      expect(report.passed).toBe(true)
      expect(report.totalCases).toBe(3)
      expect(report.rows.every((r) => r.captureOk && r.uartOk && r.i2cOk && r.spiOk && r.pwmOk && r.contractsOk)).toBe(true)
    } finally {
      rmSync(tmp, { recursive: true, force: true })
    }
  }, 60_000)

  it('validates Pico signal-generator waveform timing & contracts under --strict at 1 MHz and 24 MHz', () => {
    const exe = process.platform === 'win32' ? 'edgewise.exe' : 'edgewise'
    const bin = [
      path.join(REPO_ROOT, 'target', 'release', exe),
      path.join(REPO_ROOT, 'target', 'debug', exe)
    ].find((p) => existsSync(p))
    expect(bin).toBeTruthy()

    // Synthesize one exact 50 ms Pico super-frame matching hil/pico-siggen/src/main.c & waveform_spec.h,
    // quantized at 1 MHz (1000 ns worst-case sample period) and at 24 MHz (~41.67 ns).
    const synthesizePicoVcd = (rateHz, outPath) => {
      const totalUs = 30_000 // 30 ms covers all bursts (2 ms..26 ms) + 300 PWM cycles
      const events = [] // [t_ns, ch, val]
      const add = (tUs, ch, val) => events.push([Math.round(tUs * 1000), ch, val ? 1 : 0])

      // UART 115200 8N1 on ch0
      const emitUart = (startUs, text) => {
        const bitUs = 1e6 / 115200
        let t = startUs
        for (let i = 0; i < text.length; i++) {
          const b = text.charCodeAt(i)
          add(t, 0, 0) // start bit
          for (let bit = 0; bit < 8; bit++) {
            add(t + bitUs * (bit + 1), 0, (b >> bit) & 1)
          }
          add(t + bitUs * 9, 0, 1) // stop bit
          t += bitUs * 10.5
        }
      }

      // I2C 50 kHz (q = 5 us) on ch1=SCL, ch2=SDA
      const emitI2c = (startUs) => {
        const q = 5
        let t = startUs
        const start = (rep) => {
          if (rep) {
            add(t, 2, 1)
            t += q
            add(t, 1, 1)
            t += q
          } else {
            add(t, 2, 1)
            add(t, 1, 1)
            t += q
          }
          add(t, 2, 0)
          t += q
          add(t, 1, 0)
          t += q
        }
        const bit = (lvl) => {
          add(t, 2, lvl)
          t += q
          add(t, 1, 1)
          t += 2 * q
          add(t, 1, 0)
          t += q
        }
        const byte = (v, nack) => {
          for (let b = 7; b >= 0; b--) bit((v >> b) & 1)
          bit(nack ? 1 : 0)
        }
        const stop = () => {
          add(t, 2, 0)
          t += q
          add(t, 1, 1)
          t += q
          add(t, 2, 1)
          t += 2 * q
        }

        start(false)
        for (const v of [0xa0, 0x10, 0xde, 0xad]) byte(v, false)
        stop()
        t += 1500
        start(false)
        for (const v of [0xa0, 0x10]) byte(v, false)
        start(true)
        const rd = [0xa1, 0xbe, 0xef]
        rd.forEach((v, idx) => byte(v, idx === rd.length - 1))
        stop()
      }

      // SPI Mode 0 50 kHz (q = 5 us, 10 us high / 10 us low) on ch3=SCK, ch4=MOSI, ch5=MISO, ch6=CS
      const emitSpi = (startUs, mosi, miso) => {
        const q = 5
        let t = startUs
        add(t, 3, 0)
        add(t, 4, 0)
        add(t, 5, 0)
        add(t, 6, 0)
        t += 10
        for (let i = 0; i < mosi.length; i++) {
          for (let b = 7; b >= 0; b--) {
            add(t, 4, (mosi[i] >> b) & 1)
            add(t, 5, (miso[i] >> b) & 1)
            t += q
            add(t, 3, 1)
            t += 2 * q
            add(t, 3, 0)
            t += q
          }
        }
        t += 10 - q
        add(t, 6, 1)
        t += q
        add(t, 4, 0)
        add(t, 5, 0)
      }

      emitUart(2000, 'EDGEWISE-HIL-OK\r\n')
      emitI2c(6000)
      emitSpi(14000, [0x9f, 0x00, 0x00, 0x00], [0xff, 0xef, 0x40, 0x18])
      emitSpi(17000, [0xa5, 0x5a, 0x12, 0x34], [0xca, 0xfe, 0xba, 0xbe])
      emitUart(24000, 'SEQ=0123456789\r\n')

      // Continuous 10 kHz PWM, 25% duty (25 us high / 75 us low) on ch7
      for (let t = 0; t < totalUs; t += 100) {
        add(t, 7, 1)
        add(t + 25, 7, 0)
      }

      // Quantize timestamps to target sample rate ticks (matching real hardware sampling!)
      const tickPs = Math.round(1e12 / rateHz)
      const bySample = new Map()
      for (const [tNs, ch, val] of events) {
        const sample = Math.round((tNs * 1000) / tickPs)
        if (!bySample.has(sample)) bySample.set(sample, [])
        bySample.get(sample).push([ch, val])
      }
      const names = profilesConfig.channels
      const ids = names.map((_, i) => String.fromCharCode(33 + i))
      const lines = [
        '$version Edgewise-HIL-Test $end',
        `$timescale ${tickPs} ps $end`,
        '$scope module pico $end',
        ...names.map((n, i) => `$var wire 1 ${ids[i]} ${n} $end`),
        '$upscope $end',
        '$enddefinitions $end'
      ]
      // Idle levels: TX(0)=1, SCL(1)=1, SDA(2)=1, SCK(3)=0, MOSI(4)=0, MISO(5)=0, CS(6)=1, PWM(7)=0
      const state = [1, 1, 1, 0, 0, 0, 1, 0]
      const sortedSamples = [...bySample.keys()].sort((a, b) => a - b)
      if (sortedSamples[0] === 0) {
        for (const [ch, val] of bySample.get(0)) state[ch] = val
      }
      lines.push('#0', ...state.map((v, i) => `${v}${ids[i]}`))
      for (const s of sortedSamples) {
        if (s === 0) continue
        const changes = []
        for (const [ch, val] of bySample.get(s)) {
          if (state[ch] !== val) {
            state[ch] = val
            changes.push(`${val}${ids[ch]}`)
          }
        }
        if (changes.length > 0) {
          lines.push(`#${s}`, ...changes)
        }
      }
      const endSample = Math.round((totalUs * 1e6) / tickPs)
      lines.push(`#${endSample}`, '')
      writeFileSync(outPath, lines.join('\n'), 'utf8')
    }

    const tmp = mkdtempSync(path.join(os.tmpdir(), 'edgewise-pico-sim-'))
    try {
      const decodersPath = path.join(__dirname, 'decoders', 'pico-siggen.json')
      const contractsPath = path.join(__dirname, 'contracts', 'pico-siggen.json')

      for (const rate of [1_000_000, 24_000_000]) {
        const vcdPath = path.join(tmp, `pico-${rate}.vcd`)
        synthesizePicoVcd(rate, vcdPath)

        const dec = spawnSync(bin, ['decode', vcdPath, '--config', decodersPath, '--format', 'json'], {
          encoding: 'utf8',
          maxBuffer: 32 * 1024 * 1024
        })
        expect(dec.status, `decode @ ${rate}: ${dec.stderr}`).toBe(0)
        const payloadCheck = assertDecodedPayloads(JSON.parse(dec.stdout), profilesConfig.profiles.fx2.expected)
        expect(payloadCheck.ok, `payload @ ${rate}: ${payloadCheck.errors.join('; ')}`).toBe(true)

        const chk = spawnSync(
          bin,
          ['check', vcdPath, '--contracts', contractsPath, '--strict', '--fail-on-empty'],
          { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 }
        )
        expect(chk.status, `check @ ${rate}:\n${chk.stdout}\n${chk.stderr}`).toBe(0)
        const contractCheck = assertTimingContracts(JSON.parse(chk.stdout))
        expect(contractCheck.ok, `contracts @ ${rate}: ${contractCheck.errors.join('; ')}`).toBe(true)
        expect(contractCheck.totalRules).toBe(6)
      }
    } finally {
      rmSync(tmp, { recursive: true, force: true })
    }
  }, 60_000)
})
