#!/usr/bin/env node
/**
 * Edgewise Hardware-in-the-Loop (HIL) Verification Harness
 *
 * Drives the standalone `edgewise` CLI (`capture`, `decode`, `check`) against
 * physical logic analyzers wired to the deterministic Pico signal generator
 * (`hil/pico-siggen`), or against `--device demo` for harness self-testing.
 *
 * Usage:
 *   node hil/run-hil.mjs [options]
 *
 * Examples:
 *   node hil/run-hil.mjs --device fx2 --markdown hil-summary.md
 *   node hil/run-hil.mjs --device saleae --rates 1M,10M,25M --sustained 2s
 *   node hil/run-hil.mjs --all-devices --rescan --junit hil-junit.xml
 *   node hil/run-hil.mjs --device demo --rates 20M,25M --duration 40ms
 */

import { spawnSync } from 'node:child_process'
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  assertCaptureIntegrity,
  assertDecodedPayloads,
  assertTimingContracts,
  buildRateMatrix,
  formatAggregatedJunit,
  formatConsoleTable,
  formatMarkdownSummary,
  formatRate,
  selectProfileName
} from './lib.mjs'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const REPO_ROOT = path.resolve(__dirname, '..')

function parseArgs(argv) {
  const opts = {
    bin: null,
    device: 'auto',
    profile: 'auto',
    rates: null,
    duration: null,
    sustained: undefined,
    allDevices: false,
    rescan: false,
    strict: true,
    firmwareDirs: [],
    sigrokPath: null,
    outDir: null,
    keepCaptures: false,
    markdown: null,
    junit: null,
    json: null,
    help: false
  }

  for (let i = 0; i < argv.length; i++) {
    const a = argv[i]
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`Missing value for ${a}`)
      return argv[++i]
    }
    switch (a) {
      case '-h':
      case '--help':
        opts.help = true
        break
      case '--bin':
        opts.bin = next()
        break
      case '--device':
        opts.device = next()
        break
      case '--profile':
        opts.profile = next()
        break
      case '--rates':
        opts.rates = next()
          .split(',')
          .map((s) => s.trim())
          .filter(Boolean)
        break
      case '--duration':
        opts.duration = next()
        break
      case '--sustained':
        opts.sustained = next()
        break
      case '--all-devices':
        opts.allDevices = true
        break
      case '--rescan':
        opts.rescan = true
        break
      case '--strict':
        opts.strict = true
        break
      case '--no-strict':
        opts.strict = false
        break
      case '--firmware-dir':
        opts.firmwareDirs.push(next())
        break
      case '--sigrok-path':
        opts.sigrokPath = next()
        break
      case '--out-dir':
        opts.outDir = next()
        break
      case '--keep-captures':
        opts.keepCaptures = true
        break
      case '--markdown':
        opts.markdown = next()
        break
      case '--junit':
        opts.junit = next()
        break
      case '--json':
        opts.json = next()
        break
      default:
        throw new Error(`Unknown option: ${a}`)
    }
  }
  return opts
}

function usage() {
  return `Edgewise Hardware-in-the-Loop (HIL) Verification Harness

Usage: node hil/run-hil.mjs [options]

Options:
  --bin <path>            Path to edgewise CLI binary (auto-detected if omitted)
  --device <id|auto>      Target device ID/driver (fx2, saleae, sigrok, demo, auto) [default: auto]
  --profile <name>        HIL profile (auto, fx2, saleae, sigrok, demo) [default: auto]
  --rates <list>          Comma-separated sample rate sweep (e.g. 1M,8M,16M,24M)
  --duration <dur>        Capture duration per sweep rate (e.g. 250ms)
  --sustained <dur|0>     Sustained streaming check duration at max rate (0 to disable)
  --all-devices           Test every connected ready physical analyzer
  --rescan                Scan sigrok-cli drivers during device discovery
  --no-strict             Disable --strict quantization gate on edgewise check
  --firmware-dir <dir>    Extra firmware directory (repeatable)
  --sigrok-path <path>    Explicit path to sigrok-cli executable
  --out-dir <dir>         Output directory for captures & per-rate JUnit XML
  --keep-captures         Preserve .sr captures on pass (always kept on failure)
  --markdown <file>       Write Markdown pass/fail summary table to file
  --junit <file>          Write aggregated JUnit XML report to file
  --json <file>           Write full JSON report to file
  -h, --help              Show this help
`
}

function findEdgewiseBinary(explicit) {
  if (explicit) {
    if (!existsSync(explicit)) throw new Error(`edgewise CLI binary not found at ${explicit}`)
    return path.resolve(explicit)
  }
  const exe = process.platform === 'win32' ? 'edgewise.exe' : 'edgewise'
  const candidates = [
    path.join(REPO_ROOT, 'target', 'release', exe),
    path.join(REPO_ROOT, 'target', 'debug', exe)
  ]
  for (const c of candidates) {
    if (existsSync(c)) return c
  }
  // Fallback to PATH lookup.
  const probe = spawnSync(exe, ['--version'], { encoding: 'utf8' })
  if (probe.status === 0) return exe
  throw new Error(
    `Could not locate "${exe}". Build it first with "cargo build --release -p edgewise-cli" or pass --bin <path>.`
  )
}

function runEdgewise(bin, args) {
  const started = Date.now()
  const res = spawnSync(bin, args, {
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024
  })
  return {
    status: res.status ?? -1,
    stdout: res.stdout ?? '',
    stderr: res.stderr ?? '',
    error: res.error ? String(res.error.message ?? res.error) : null,
    elapsedMs: Date.now() - started
  }
}

function discoverDevices(bin, opts) {
  const args = ['devices', '--format', 'json']
  if (opts.rescan || opts.device.startsWith('sigrok')) args.push('--rescan')
  for (const d of opts.firmwareDirs) args.push('--firmware-dir', d)
  if (opts.sigrokPath) args.push('--sigrok-path', opts.sigrokPath)
  const res = runEdgewise(bin, args)
  if (res.status !== 0) {
    throw new Error(`edgewise devices failed (exit ${res.status}): ${res.stderr.trim() || res.error}`)
  }
  return JSON.parse(res.stdout)
}

function selectTargetDevices(allDevices, opts) {
  const readyPhysical = allDevices.filter((d) => d.id !== 'demo' && !d.missingFirmware)
  if (opts.allDevices) {
    if (readyPhysical.length === 0) {
      throw new Error('No ready physical analyzers detected (--all-devices excludes demo).')
    }
    return readyPhysical
  }

  const req = opts.device.trim()
  if (req.toLowerCase() === 'demo' || opts.profile === 'demo') {
    const demo = allDevices.find((d) => d.id === 'demo')
    if (!demo) throw new Error('Built-in demo device not found in edgewise devices output')
    return [demo]
  }

  if (req.toLowerCase() === 'auto') {
    if (readyPhysical.length === 0) {
      const unready = allDevices.find((d) => d.id !== 'demo' && d.missingFirmware)
      if (unready) {
        throw new Error(
          `Found ${unready.name} (${unready.id}) but firmware "${unready.missingFirmware}" is missing (pass --firmware-dir <dir>).`
        )
      }
      throw new Error(
        'No physical logic analyzer detected. Plug in an FX2, Saleae Logic 8, or sigrok analyzer (or pass --device demo to self-test the harness).'
      )
    }
    return [readyPhysical[0]]
  }

  const exact =
    allDevices.find((d) => d.id === req) ??
    allDevices.find((d) => d.driver.toLowerCase() === req.toLowerCase()) ??
    allDevices.find((d) => d.id.toLowerCase().startsWith(req.toLowerCase()))
  if (!exact) {
    const avail = allDevices.map((d) => d.id).join(', ')
    throw new Error(`Requested device "${req}" not found (available: ${avail})`)
  }
  if (exact.missingFirmware) {
    throw new Error(
      `Device "${exact.name}" (${exact.id}) requires missing firmware "${exact.missingFirmware}" (pass --firmware-dir <dir>).`
    )
  }
  return [exact]
}

function writeFileEnsureDir(filePath, content) {
  const dir = path.dirname(path.resolve(filePath))
  mkdirSync(dir, { recursive: true })
  writeFileSync(filePath, content, 'utf8')
}

function runSingleCase(bin, device, profileName, profile, channels, testCase, opts, workDir) {
  const t0 = Date.now()
  const safeId = device.id.replace(/[^a-zA-Z0-9_-]+/g, '_')
  const stem = `${safeId}-${testCase.rate}-${testCase.mode}`
  const srPath = path.join(workDir, `${stem}.sr`)
  const junitPath = path.join(workDir, `${stem}-contracts.xml`)
  const decodersPath = path.resolve(__dirname, profile.decoders)
  const contractsPath = path.resolve(__dirname, profile.contracts)

  const row = {
    deviceId: device.id,
    deviceName: device.name,
    profile: profileName,
    rate: testCase.rate,
    duration: testCase.duration,
    mode: testCase.mode,
    capturedSamples: 0,
    requestedSamples: 0,
    captureOk: false,
    uartOk: null,
    i2cOk: null,
    spiOk: null,
    pwmOk: null,
    contractsOk: null,
    worstMarginNs: null,
    passed: false,
    elapsedMs: 0,
    captureFile: srPath,
    errors: []
  }

  // 1. Capture
  const capArgs = [
    'capture',
    '--device',
    device.id,
    '--rate',
    String(testCase.rate),
    '--duration',
    testCase.duration,
    '--channels',
    channels.join(','),
    '-o',
    srPath,
    '--json'
  ]
  if (device.id !== 'demo') capArgs.push('--no-demo')
  if (opts.rescan || device.id.startsWith('sigrok:')) capArgs.push('--rescan')
  if (profile.trigger) {
    capArgs.push('--trigger', profile.trigger, '--pretrigger', String(profile.pretrigger ?? 0.05))
  }
  for (const d of opts.firmwareDirs) capArgs.push('--firmware-dir', d)
  if (opts.sigrokPath) capArgs.push('--sigrok-path', opts.sigrokPath)

  const capRes = runEdgewise(bin, capArgs)
  if (capRes.status !== 0) {
    row.errors.push(`edgewise capture failed (exit ${capRes.status}): ${capRes.stderr.trim() || capRes.error}`)
    row.elapsedMs = Date.now() - t0
    return row
  }

  let capJson
  try {
    capJson = JSON.parse(capRes.stdout)
  } catch (err) {
    row.errors.push(`Invalid JSON from edgewise capture: ${err.message}`)
    row.elapsedMs = Date.now() - t0
    return row
  }

  row.capturedSamples = capJson.capturedSamples ?? 0
  row.requestedSamples = capJson.requestedSamples ?? 0
  const capCheck = assertCaptureIntegrity(capJson, testCase.rate)
  row.captureOk = capCheck.ok
  if (!capCheck.ok) {
    row.errors.push(...capCheck.errors)
    row.elapsedMs = Date.now() - t0
    return row
  }

  // 2. Decode & verify exact expected payloads
  const decRes = runEdgewise(bin, ['decode', srPath, '--config', decodersPath, '--format', 'json'])
  if (decRes.status !== 0) {
    row.uartOk = false
    row.i2cOk = false
    row.spiOk = false
    row.pwmOk = false
    row.errors.push(`edgewise decode failed (exit ${decRes.status}): ${decRes.stderr.trim() || decRes.error}`)
  } else {
    try {
      const decJson = JSON.parse(decRes.stdout)
      const payloadCheck = assertDecodedPayloads(decJson, profile.expected)
      row.uartOk = payloadCheck.uart.ok
      row.i2cOk = payloadCheck.i2c.ok
      row.spiOk = payloadCheck.spi.ok
      row.pwmOk = payloadCheck.pwm.ok
      if (!payloadCheck.ok) row.errors.push(...payloadCheck.errors)
    } catch (err) {
      row.uartOk = false
      row.i2cOk = false
      row.spiOk = false
      row.pwmOk = false
      row.errors.push(`Invalid JSON from edgewise decode: ${err.message}`)
    }
  }

  // 3. Check timing contracts
  const chkArgs = [
    'check',
    srPath,
    '--contracts',
    contractsPath,
    '--junit',
    junitPath,
    '--fail-on-empty'
  ]
  if (opts.strict && profile.strictContracts !== false) {
    chkArgs.push('--strict')
  }
  const chkRes = runEdgewise(bin, chkArgs)
  if (chkRes.status !== 0 && chkRes.status !== 1) {
    row.contractsOk = false
    row.errors.push(`edgewise check errored (exit ${chkRes.status}): ${chkRes.stderr.trim() || chkRes.error}`)
  } else {
    try {
      const chkJson = JSON.parse(chkRes.stdout)
      const contractCheck = assertTimingContracts(chkJson)
      row.contractsOk = chkRes.status === 0 && contractCheck.ok
      row.worstMarginNs = contractCheck.worstMarginNs
      if (!row.contractsOk) {
        row.errors.push(...(contractCheck.errors.length ? contractCheck.errors : [`edgewise check exited ${chkRes.status}`]))
      }
    } catch (err) {
      row.contractsOk = false
      row.errors.push(`Invalid JSON from edgewise check: ${err.message}`)
    }
  }

  row.passed =
    row.captureOk &&
    row.uartOk === true &&
    row.i2cOk === true &&
    row.spiOk === true &&
    row.pwmOk === true &&
    row.contractsOk === true &&
    row.errors.length === 0
  row.elapsedMs = Date.now() - t0

  if (row.passed && !opts.keepCaptures && !opts.outDir) {
    try {
      rmSync(srPath, { force: true })
    } catch {}
  }

  return row
}

function main() {
  const opts = parseArgs(process.argv.slice(2))
  if (opts.help) {
    process.stdout.write(usage())
    process.exit(0)
  }

  const profilesConfig = JSON.parse(readFileSync(path.join(__dirname, 'profiles.json'), 'utf8'))
  const bin = findEdgewiseBinary(opts.bin)
  const discovered = discoverDevices(bin, opts)
  const targets = selectTargetDevices(discovered, opts)

  const ownTempDir = !opts.outDir
  const workDir = opts.outDir
    ? path.resolve(opts.outDir)
    : path.join(os.tmpdir(), `edgewise-hil-${process.pid}-${Date.now()}`)
  mkdirSync(workDir, { recursive: true })

  const rows = []
  for (const device of targets) {
    const profileName = selectProfileName(device, profilesConfig, opts.profile)
    const profile = profilesConfig.profiles[profileName]
    const { cases, skipped } = buildRateMatrix(device, profile, {
      rates: opts.rates,
      duration: opts.duration,
      sustained: opts.sustained
    })
    if (skipped.length > 0) {
      console.error(
        `note: skipped unsupported rate(s) for ${device.id}: ${skipped.map(formatRate).join(', ')}`
      )
    }
    for (const tc of cases) {
      console.error(
        `[HIL] ${device.id} (${profileName}) @ ${formatRate(tc.rate)} [${tc.mode}, ${tc.duration}]...`
      )
      const row = runSingleCase(
        bin,
        device,
        profileName,
        profile,
        profilesConfig.channels,
        tc,
        opts,
        workDir
      )
      rows.push(row)
    }
  }

  const passedCases = rows.filter((r) => r.passed).length
  const failedCases = rows.length - passedCases
  const report = {
    timestamp: new Date().toISOString(),
    host: `${os.platform()}-${os.arch()} (${os.release()})`,
    passed: failedCases === 0 && rows.length > 0,
    totalCases: rows.length,
    passedCases,
    failedCases,
    rows
  }

  process.stdout.write(formatConsoleTable(report))

  if (opts.markdown) {
    writeFileEnsureDir(opts.markdown, formatMarkdownSummary(report))
  }
  if (opts.junit) {
    writeFileEnsureDir(opts.junit, formatAggregatedJunit(report))
  }
  if (opts.json) {
    writeFileEnsureDir(opts.json, `${JSON.stringify(report, null, 2)}\n`)
  }

  if (ownTempDir && report.passed && !opts.keepCaptures) {
    try {
      rmSync(workDir, { recursive: true, force: true })
    } catch {}
  } else if (!report.passed) {
    console.error(`Failed capture artifacts preserved in: ${workDir}`)
  }

  process.exit(report.passed ? 0 : 1)
}

try {
  main()
} catch (err) {
  console.error(`HIL harness error: ${err instanceof Error ? err.message : String(err)}`)
  process.exit(2)
}
