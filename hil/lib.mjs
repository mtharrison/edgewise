/**
 * Pure helper functions for the Edgewise Hardware-in-the-Loop (HIL) verification harness.
 * Zero external runtime dependencies; unit-tested by `hil/hil.test.mjs`.
 */

export function parseRateHz(raw) {
  if (typeof raw === 'number' && Number.isFinite(raw) && raw > 0) {
    return Math.round(raw)
  }
  const cleaned = String(raw ?? '').trim().replaceAll('_', '')
  if (!cleaned) throw new Error('Sample rate cannot be empty')
  const lower = cleaned.toLowerCase()
  const stripped = lower.replace(/(s\/s|sps|hz)$/, '').trim()
  let mult = 1
  let numStr = stripped
  if (stripped.endsWith('g')) {
    mult = 1e9
    numStr = stripped.slice(0, -1).trim()
  } else if (stripped.endsWith('m')) {
    mult = 1e6
    numStr = stripped.slice(0, -1).trim()
  } else if (stripped.endsWith('k')) {
    mult = 1e3
    numStr = stripped.slice(0, -1).trim()
  }
  const n = Number(numStr)
  if (!Number.isFinite(n) || n <= 0) {
    throw new Error(`Invalid sample rate: "${raw}"`)
  }
  return Math.round(n * mult)
}

export function formatRate(hz) {
  if (hz >= 1e9) return hz % 1e9 === 0 ? `${hz / 1e9} GHz` : `${(hz / 1e9).toFixed(2)} GHz`
  if (hz >= 1e6) return hz % 1e6 === 0 ? `${hz / 1e6} MHz` : `${(hz / 1e6).toFixed(2)} MHz`
  if (hz >= 1e3) return hz % 1e3 === 0 ? `${hz / 1e3} kHz` : `${(hz / 1e3).toFixed(1)} kHz`
  return `${hz} Hz`
}

export function formatNs(ns) {
  if (ns === null || ns === undefined || !Number.isFinite(ns)) return '—'
  const sign = ns > 0 ? '+' : ''
  const abs = Math.abs(ns)
  if (abs >= 1e6) return `${sign}${(ns / 1e6).toFixed(2)} ms`
  if (abs >= 1e3) return `${sign}${(ns / 1e3).toFixed(2)} µs`
  return `${sign}${ns.toFixed(1)} ns`
}

export function selectProfileName(device, profilesConfig, requestedProfile = 'auto') {
  const profiles = profilesConfig?.profiles ?? {}
  if (requestedProfile && requestedProfile !== 'auto') {
    if (!profiles[requestedProfile]) {
      throw new Error(
        `Unknown HIL profile "${requestedProfile}" (available: ${Object.keys(profiles).join(', ')})`
      )
    }
    return requestedProfile
  }
  const driver = String(device?.driver ?? '').toLowerCase()
  const id = String(device?.id ?? '').toLowerCase()
  for (const [name, prof] of Object.entries(profiles)) {
    const matches = prof.driverMatch ?? []
    if (matches.some((m) => driver === m.toLowerCase() || id.startsWith(`${m.toLowerCase()}:`) || id === m.toLowerCase())) {
      return name
    }
  }
  if (profiles.sigrok) return 'sigrok'
  throw new Error(`No HIL profile matches device "${device?.id}" (driver: "${device?.driver}")`)
}

export function buildRateMatrix(device, profile, overrides = {}) {
  const rawRates = overrides.rates?.length ? overrides.rates.map(parseRateHz) : (profile.rates ?? []).map(parseRateHz)
  const supported = Array.isArray(device?.samplerates) && device.samplerates.length > 0 ? new Set(device.samplerates) : null
  const skipped = []
  const rates = []
  for (const r of rawRates) {
    if (supported && !supported.has(r)) {
      skipped.push(r)
      continue
    }
    if (!rates.includes(r)) rates.push(r)
  }
  if (rates.length === 0) {
    throw new Error(
      `None of the requested rates (${rawRates.map(formatRate).join(', ')}) are supported by ${device?.id}`
    )
  }

  const duration = overrides.duration ?? profile.duration ?? '250ms'
  const cases = rates.map((rate) => ({
    rate,
    duration,
    mode: 'sweep'
  }))

  const sustained =
    overrides.sustained !== undefined ? overrides.sustained : (profile.sustainedDuration ?? null)
  if (sustained && !['0', 'off', 'none', 'false'].includes(String(sustained).toLowerCase())) {
    const maxRate = Math.max(...rates)
    cases.push({
      rate: maxRate,
      duration: String(sustained),
      mode: 'sustained'
    })
  }
  return { cases, skipped }
}

export function containsContiguousSubsequence(haystack, needle) {
  if (!Array.isArray(needle) || needle.length === 0) return true
  if (!Array.isArray(haystack) || haystack.length < needle.length) return false
  outer: for (let i = 0; i <= haystack.length - needle.length; i++) {
    for (let j = 0; j < needle.length; j++) {
      if (haystack[i + j] !== needle[j]) continue outer
    }
    return true
  }
  return false
}

export function parsePwmAnnotation(text) {
  const m = String(text ?? '').match(/^\s*([0-9]+(?:\.[0-9]+)?)%\s*[·•]\s*([0-9]+(?:\.[0-9]+)?)\s*(MHz|kHz|Hz)\s*$/i)
  if (!m) return null
  const dutyPct = Number(m[1])
  const val = Number(m[2])
  const unit = m[3].toLowerCase()
  const mult = unit === 'mhz' ? 1e6 : unit === 'khz' ? 1e3 : 1
  return { dutyPct, freqHz: val * mult }
}

function median(values) {
  if (!values.length) return null
  const sorted = [...values].sort((a, b) => a - b)
  const mid = Math.floor(sorted.length / 2)
  return sorted.length % 2 === 1 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2
}

export function assertCaptureIntegrity(captureJson, expectedRate) {
  const errors = []
  if (!captureJson || typeof captureJson !== 'object') {
    return { ok: false, errors: ['Missing capture JSON summary'] }
  }
  const req = Number(captureJson.requestedSamples ?? 0)
  const got = Number(captureJson.capturedSamples ?? 0)
  const rate = Number(captureJson.samplerate ?? 0)
  const ch = Number(captureJson.channels ?? 0)

  if (got <= 0) errors.push('Capture produced 0 samples')
  if (req > 0 && got < req) {
    errors.push(`Premature capture stall/drop: got ${got} of ${req} requested samples`)
  }
  if (expectedRate && rate !== expectedRate) {
    errors.push(`Sample rate mismatch: expected ${expectedRate} Hz, got ${rate} Hz`)
  }
  if (ch < 8) {
    errors.push(`Expected at least 8 channels, got ${ch}`)
  }
  return { ok: errors.length === 0, errors }
}

export function assertDecodedPayloads(decodeJson, expected) {
  const decoders = Array.isArray(decodeJson?.decoders) ? decodeJson.decoders : []
  const annotations = Array.isArray(decodeJson?.annotations) ? decodeJson.annotations : []
  const errors = []

  // 1. UART
  const uartDec = decoders.find((d) => d.kind === 'UART')
  const uartErrors = []
  if (!uartDec) {
    uartErrors.push('UART decoder output missing')
  } else {
    const text = (uartDec.terminalLines ?? []).map((l) => l.text).join('\n')
    for (const line of expected.uartLines ?? []) {
      if (!text.includes(line)) {
        uartErrors.push(`UART missing expected text "${line}" (got: ${JSON.stringify(text.slice(0, 120))})`)
      }
    }
    const maxErr = expected.uartMaxErrors ?? 0
    if ((uartDec.errorCount ?? 0) > maxErr) {
      uartErrors.push(`UART framing/parity errors: ${uartDec.errorCount} > ${maxErr}`)
    }
  }
  errors.push(...uartErrors)

  // 2. I2C
  const i2cValues = annotations
    .filter((a) => a.decoder === 'I²C' && a.row === 'Data')
    .map((a) => a.value)
  const i2cErrors = []
  if (expected.i2cData?.length && !containsContiguousSubsequence(i2cValues, expected.i2cData)) {
    i2cErrors.push(
      `I²C missing expected sequence [${expected.i2cData.join(', ')}] (decoded ${i2cValues.length} items: ${i2cValues.slice(0, 12).join(', ')})`
    )
  }
  errors.push(...i2cErrors)

  // 3. SPI (MOSI + MISO)
  const spiMosi = annotations.filter((a) => a.decoder === 'SPI' && a.row === 'MOSI').map((a) => a.value)
  const spiMiso = annotations.filter((a) => a.decoder === 'SPI' && a.row === 'MISO').map((a) => a.value)
  const spiErrors = []
  for (const frame of expected.spiMosi ?? []) {
    if (!containsContiguousSubsequence(spiMosi, frame)) {
      spiErrors.push(
        `SPI MOSI missing expected frame [${frame.join(', ')}] (decoded ${spiMosi.length} bytes: ${spiMosi.slice(0, 12).join(', ')})`
      )
    }
  }
  for (const frame of expected.spiMiso ?? []) {
    if (!containsContiguousSubsequence(spiMiso, frame)) {
      spiErrors.push(
        `SPI MISO missing expected frame [${frame.join(', ')}] (decoded ${spiMiso.length} bytes: ${spiMiso.slice(0, 12).join(', ')})`
      )
    }
  }
  errors.push(...spiErrors)

  // 4. PWM
  const pwmParsed = annotations
    .filter((a) => a.decoder === 'PWM' && a.row === 'Cycles')
    .map((a) => parsePwmAnnotation(a.value))
    .filter(Boolean)
  const pwmErrors = []
  const pwmExp = expected.pwm
  if (pwmExp) {
    if (pwmParsed.length < (pwmExp.minCycles ?? 1)) {
      pwmErrors.push(`PWM decoded ${pwmParsed.length} cycles (< expected ${pwmExp.minCycles})`)
    } else {
      const medFreq = median(pwmParsed.map((p) => p.freqHz))
      const medDuty = median(pwmParsed.map((p) => p.dutyPct))
      const freqTol = (pwmExp.freqHz * (pwmExp.freqTolerancePct ?? 5)) / 100
      if (Math.abs(medFreq - pwmExp.freqHz) > freqTol) {
        pwmErrors.push(
          `PWM median frequency ${medFreq.toFixed(1)} Hz outside ${pwmExp.freqHz} Hz ± ${pwmExp.freqTolerancePct ?? 5}%`
        )
      }
      if (typeof pwmExp.dutyPct === 'number') {
        const tol = pwmExp.dutyTolerancePct ?? 3.0
        if (Math.abs(medDuty - pwmExp.dutyPct) > tol) {
          pwmErrors.push(`PWM median duty ${medDuty.toFixed(1)}% outside ${pwmExp.dutyPct}% ± ${tol}%`)
        }
      } else if (Array.isArray(pwmExp.dutyRangePct) && pwmExp.dutyRangePct.length === 2) {
        const [lo, hi] = pwmExp.dutyRangePct
        if (medDuty < lo || medDuty > hi) {
          pwmErrors.push(`PWM median duty ${medDuty.toFixed(1)}% outside [${lo}%, ${hi}%]`)
        }
      }
    }
  }
  errors.push(...pwmErrors)

  return {
    ok: errors.length === 0,
    uart: { ok: uartErrors.length === 0, errors: uartErrors },
    i2c: { ok: i2cErrors.length === 0, errors: i2cErrors },
    spi: { ok: spiErrors.length === 0, errors: spiErrors },
    pwm: { ok: pwmErrors.length === 0, errors: pwmErrors },
    errors
  }
}

export function assertTimingContracts(checkJson) {
  const errors = []
  if (!checkJson || typeof checkJson !== 'object') {
    return { ok: false, worstMarginNs: null, totalRules: 0, failedRules: 0, errors: ['Missing check JSON output'] }
  }
  const results = Array.isArray(checkJson.results) ? checkJson.results : []
  let worstMarginNs = null
  for (const entry of results) {
    const r = entry.result ?? {}
    if (typeof r.worstMarginNs === 'number' && Number.isFinite(r.worstMarginNs)) {
      worstMarginNs = worstMarginNs === null ? r.worstMarginNs : Math.min(worstMarginNs, r.worstMarginNs)
    }
    if (entry.failedGate) {
      errors.push(`Contract "${r.ruleName ?? r.ruleId}" failed: ${entry.failureReason ?? 'violation'}`)
    } else if ((r.totalPairs ?? 0) === 0) {
      errors.push(`Contract "${r.ruleName ?? r.ruleId}" matched 0 edge pairs`)
    }
  }
  if (!checkJson.passed && errors.length === 0) {
    errors.push(`Timing contracts check failed (${checkJson.failedRules ?? '?'} failing rules)`)
  }
  return {
    ok: Boolean(checkJson.passed) && errors.length === 0,
    worstMarginNs,
    totalRules: checkJson.totalRules ?? results.length,
    failedRules: checkJson.failedRules ?? 0,
    errors
  }
}

function xmlEscape(input) {
  return String(input ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&apos;')
}

export function formatMarkdownSummary(report) {
  const badge = report.passed ? 'PASS' : 'FAIL'
  const lines = [
    `# Edgewise HIL Verification Summary — ${badge}`,
    '',
    `- **Timestamp:** ${report.timestamp}`,
    `- **Host:** ${report.host}`,
    `- **Cases:** ${report.totalCases} total — ${report.passedCases} passed, ${report.failedCases} failed`,
    '',
    '| Device | Profile | Rate | Mode | Samples | Capture | UART | I²C | SPI | PWM | Contracts | Worst Margin | Status |',
    '|---|---|---:|---|---:|---|---|---|---|---|---|---:|---|'
  ]

  for (const row of report.rows) {
    const okMark = (ok) => (ok === true ? 'PASS' : ok === false ? 'FAIL' : '—')
    const samples = row.capturedSamples
      ? `${row.capturedSamples.toLocaleString('en-US')}`
      : '0'
    lines.push(
      `| \`${row.deviceId}\` | ${row.profile} | ${formatRate(row.rate)} | ${row.mode} | ${samples} | ${okMark(row.captureOk)} | ${okMark(row.uartOk)} | ${okMark(row.i2cOk)} | ${okMark(row.spiOk)} | ${okMark(row.pwmOk)} | ${okMark(row.contractsOk)} | ${formatNs(row.worstMarginNs)} | **${row.passed ? 'PASS' : 'FAIL'}** |`
    )
  }

  const failures = report.rows.filter((r) => !r.passed)
  if (failures.length > 0) {
    lines.push('', '## Failures', '')
    for (const f of failures) {
      lines.push(`### \`${f.deviceId}\` @ ${formatRate(f.rate)} (${f.mode})`, '')
      for (const err of f.errors) {
        lines.push(`- ${err}`)
      }
      lines.push('')
    }
  }
  return `${lines.join('\n')}\n`
}

export function formatConsoleTable(report) {
  const headers = ['DEVICE', 'RATE', 'MODE', 'SAMPLES', 'CAP', 'UART', 'I2C', 'SPI', 'PWM', 'CONTRACTS', 'MARGIN', 'STATUS']
  const rows = report.rows.map((r) => [
    r.deviceId,
    formatRate(r.rate),
    r.mode,
    String(r.capturedSamples ?? 0),
    r.captureOk ? 'OK' : 'FAIL',
    r.uartOk === null ? '-' : r.uartOk ? 'OK' : 'FAIL',
    r.i2cOk === null ? '-' : r.i2cOk ? 'OK' : 'FAIL',
    r.spiOk === null ? '-' : r.spiOk ? 'OK' : 'FAIL',
    r.pwmOk === null ? '-' : r.pwmOk ? 'OK' : 'FAIL',
    r.contractsOk === null ? '-' : r.contractsOk ? 'OK' : 'FAIL',
    formatNs(r.worstMarginNs),
    r.passed ? 'PASS' : 'FAIL'
  ])
  const widths = headers.map((h, i) => Math.max(h.length, ...rows.map((r) => r[i].length)))
  const fmt = (cols) => cols.map((c, i) => c.padEnd(widths[i])).join('  ')
  const sep = widths.map((w) => '-'.repeat(w)).join('  ')
  const out = [fmt(headers), sep, ...rows.map(fmt)]
  out.push('', `HIL result: ${report.passed ? 'PASS' : 'FAIL'} (${report.passedCases}/${report.totalCases} passed)`)
  for (const f of report.rows.filter((r) => !r.passed)) {
    out.push(`  FAIL ${f.deviceId} @ ${formatRate(f.rate)} (${f.mode}): ${f.errors.join('; ')}`)
  }
  return `${out.join('\n')}\n`
}

export function formatAggregatedJunit(report) {
  const lines = [
    '<?xml version="1.0" encoding="UTF-8"?>',
    `<testsuites tests="${report.totalCases}" failures="${report.failedCases}" errors="0">`,
    `  <testsuite name="edgewise.hil" tests="${report.totalCases}" failures="${report.failedCases}" errors="0" skipped="0">`
  ]
  for (const row of report.rows) {
    const name = `${row.deviceId} @ ${formatRate(row.rate)} (${row.mode})`
    const sec = ((row.elapsedMs ?? 0) / 1000).toFixed(3)
    lines.push(
      `    <testcase classname="edgewise.hil.${xmlEscape(row.profile)}" name="${xmlEscape(name)}" time="${sec}">`
    )
    if (!row.passed) {
      const msg = row.errors[0] ?? 'HIL verification failed'
      lines.push(
        `      <failure type="HilFailure" message="${xmlEscape(msg)}">${xmlEscape(row.errors.join('\n'))}</failure>`
      )
    }
    lines.push(
      `      <system-out>${xmlEscape(`samples=${row.capturedSamples ?? 0} margin=${formatNs(row.worstMarginNs)}`)}</system-out>`
    )
    lines.push('    </testcase>')
  }
  lines.push('  </testsuite>', '</testsuites>', '')
  return lines.join('\n')
}
