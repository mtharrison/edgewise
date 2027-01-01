import { fmtRate, fmtTime } from './format'
import type {
  Channel,
  DeviceInfo,
  HardwareTraceEvent,
  PairedSerialDevice,
  PairedSerialIssue,
  PulseTrigger,
  Status
} from './types'

export const GITHUB_NEW_ISSUE_BASE_URL = 'https://github.com/mtharrison/edgewise/issues/new'
export const MAX_GITHUB_ISSUE_URL_LEN = 6000

export interface DiagnosticEnv {
  appVersion?: string
  osInfo?: string
  electronVersion?: string
  platform?: string
  readOnly?: boolean
}

export interface DiagnosticContext {
  env: DiagnosticEnv
  device: DeviceInfo | null
  deviceId: string | null
  deviceConnected: boolean
  pairedSerialDevices: PairedSerialDevice[]
  pairedSerialIssues: PairedSerialIssue[]
  samplerate: number
  duration: number
  effectiveSampleLimit: number
  channels: Channel[]
  pulseTrigger: PulseTrigger | null
  pretrigger: number
  pretriggerTime: number
  voltageThreshold: number
  status: Status
  hardwareTrace: HardwareTraceEvent[]
  /** Local-only capture/decoder analysis from `engine.diagnosticReport()`. NEVER included in public GitHub exports. */
  engineDiagnosticReport?: string | null
  /** Optional contextual error (e.g. a SerialConnectPopover probe failure). */
  contextError?: string | null
}

export interface GithubIssueBundle {
  markdown: string
  logFileContent: string
  githubIssueUrl: string
  truncatedInUrl: boolean
  redactionsSummary: string[]
  defaultFilename: string
}

/**
 * Redacts a USB serial number to `***<last4>` (or `<redacted>` if 4 chars or shorter).
 */
export function redactUsbSerial(serial: string | null | undefined): string {
  if (!serial) return '<none>'
  const trimmed = serial.trim()
  if (!trimmed) return '<none>'
  if (trimmed.length <= 4) return '<redacted>'
  return `***${trimmed.slice(-4)}`
}

/**
 * Redacts serial port paths so hardware serial suffixes and custom/Bluetooth personal device
 * names (e.g. `/dev/cu.MattsPhone`) never leak PII, while keeping generic OS ports
 * (`/dev/ttyUSB0`, `/dev/ttyACM0`, `COM5`) intact.
 */
export function redactSerialPortName(port: string): string {
  const trimmed = port.trim()
  if (!trimmed) return trimmed

  // Generic OS serial device names that carry no hardware serial number or owner name.
  if (/^(\/dev\/tty(?:USB|ACM|S|AMA|O)\d+|(?:\\\\\.\\)?COM\d+)$/i.test(trimmed)) {
    return trimmed
  }

  // Standard macOS USB serial / modem paths: keep prefix + masked last 4 chars.
  const macUsb = trimmed.match(
    /^(\/dev\/(?:cu|tty)\.(?:usbserial[-_]?|usbmodem[-_]?|wchusbserial[-_]?|SLAB_USBtoUART[-_]?))(.+)$/i
  )
  if (macUsb) {
    const [, prefix, suffix] = macUsb
    return suffix.length <= 4 ? `${prefix}<redacted>` : `${prefix}***${suffix.slice(-4)}`
  }

  // Bare known macOS USB serial names without suffix.
  if (/^\/dev\/(?:cu|tty)\.(?:SLAB_USBtoUART|usbserial|usbmodem)$/i.test(trimmed)) {
    return trimmed
  }

  // Any other macOS /dev/cu.* or /dev/tty.* (could contain owner's name, e.g. /dev/cu.MattsPhone).
  const macOther = trimmed.match(/^(\/dev\/(?:cu|tty)\.)(.+)$/)
  if (macOther) {
    return `${macOther[1]}<redacted>`
  }

  // Linux persistent serial symlinks often embed the full USB serial number.
  const linuxById = trimmed.match(/^(\/dev\/serial\/by-(?:id|path)\/)(.+)$/)
  if (linuxById) {
    return `${linuxById[1]}<redacted>`
  }

  return trimmed
}

function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

/**
 * Scrubs PII from arbitrary text (error strings, trace lines, paired serial issue messages):
 * - macOS/Linux/Windows serial ports with embedded serials or personal names
 * - Host filesystem home directories (`/Users/<user>`, `/home/<user>`, `C:\Users\<user>`)
 * - Key=value USB serial numbers and known device serial numbers
 * - Email addresses -> `<redacted-email>`
 * - `user@host` tokens -> `<redacted-user>@<redacted-host>`
 * - MAC addresses -> `<redacted-mac>`
 * - IPv4 addresses -> `<redacted-ip>`
 */
export function scrubPiiText(input: string, knownSerials: readonly string[] = []): string {
  if (!input) return input
  let out = input

  // 1. Redact serial port paths embedded anywhere in the text (preserving trailing sentence dots).
  out = out.replace(/\/dev\/(?:(?:cu|tty)\.|serial\/by-(?:id|path)\/)[^\s"'`,;:()[\]{}]+/g, (match) => {
    const trailingDot = match.endsWith('.') ? '.' : ''
    const core = trailingDot ? match.slice(0, -1) : match
    return `${redactSerialPortName(core)}${trailingDot}`
  })

  // 2. Scrub host filesystem home paths (Windows backslash & forward-slash, macOS, Linux).
  out = out.replace(/[A-Za-z]:\\Users\\[^\s\\/:*?"<>|\r\n]+(?: [^\s\\/:*?"<>|\r\n]+)?(?=\\)/gi, '<HOME>')
  out = out.replace(/[A-Za-z]:\\Users\\[^\s\\/:*?"<>|\r\n"'`,;)}\]]+/gi, '<HOME>')
  out = out.replace(/[A-Za-z]:\/Users\/[^\s\\/:*?"<>|\r\n]+(?: [^\s\\/:*?"<>|\r\n]+)?(?=\/)/gi, '<HOME>')
  out = out.replace(/[A-Za-z]:\/Users\/[^\s\\/:*?"<>|\r\n"'`,;)}\]]+/gi, '<HOME>')
  out = out.replace(/(?:\/private)?\/(?:Users|home)\/[^\s/"'`:;,)}\]]+/g, '<HOME>')

  // 3. Scrub key=value USB serial attributes (serial=..., serialNumber=..., sn=...).
  out = out.replace(/\b(serial(?:Number|_number)?|sn)(\s*[=:]\s*)([^\s,;)\]"']+)/gi, (full, key, sep, val: string) => {
    if (val.startsWith('***') || val.startsWith('<')) return full
    return `${key}${sep}${redactUsbSerial(val)}`
  })
  out = out.replace(/\bSN\s+([A-Za-z0-9_-]{4,})\b/g, (full, val: string) => {
    if (val.startsWith('***') || val.startsWith('<')) return full
    return `SN ${redactUsbSerial(val)}`
  })

  // 4. Scrub explicit known USB serial numbers if they still appear verbatim.
  const uniqueSerials = Array.from(new Set(knownSerials.map((s) => s.trim()).filter((s) => s.length >= 4))).sort(
    (a, b) => b.length - a.length
  )
  for (const serial of uniqueSerials) {
    const redacted = redactUsbSerial(serial)
    const re = new RegExp(`(^|[^A-Za-z0-9*])(${escapeRegExp(serial)})(?=$|[^A-Za-z0-9])`, 'g')
    out = out.replace(re, `$1${redacted}`)
  }

  // 5. Scrub email addresses -> <redacted-email>.
  out = out.replace(/\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g, '<redacted-email>')

  // 6. Scrub remaining user@host tokens -> <redacted-user>@<redacted-host>.
  out = out.replace(/\b[A-Za-z][A-Za-z0-9._%+-]*@[A-Za-z][A-Za-z0-9._-]*\b/g, '<redacted-user>@<redacted-host>')

  // 7. Scrub MAC addresses (6 hex octets separated by : or -).
  out = out.replace(/\b(?:[0-9a-fA-F]{2}[:-]){5}[0-9a-fA-F]{2}\b/g, '<redacted-mac>')

  // 8. Scrub IPv4 addresses.
  out = out.replace(/\b(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)\b/g, '<redacted-ip>')

  return out
}

function formatHexId(n: number | undefined): string {
  if (n == null || !Number.isFinite(n)) return '—'
  return `0x${n.toString(16).padStart(4, '0')}`
}

function formatVidPid(vid: number | undefined, pid: number | undefined): string | null {
  if (vid == null && pid == null) return null
  return `${formatHexId(vid)}:${formatHexId(pid)}`
}

function formatDurationSetting(duration: number, maxSamples?: number): string {
  if (duration <= 0) {
    return maxSamples && maxSamples > 0 ? `Max buffer (${maxSamples.toLocaleString('en-US')} samples)` : 'Until stopped (0)'
  }
  return `${fmtTime(duration)} (${duration} s)`
}

function formatPulseTrigger(pulse: PulseTrigger | null, channels: Channel[], includeChannelNames: boolean): string {
  if (!pulse) return 'None'
  const chName = includeChannelNames ? channels.find((c) => c.index === pulse.channel)?.name : undefined
  const label = chName && chName !== `D${pulse.channel}` ? `D${pulse.channel} (${chName})` : `D${pulse.channel}`
  const level = pulse.high ? 'high' : 'low'
  const cmp = pulse.mode === 'less' ? '<' : '>'
  return `${label} ${level} ${cmp} ${fmtTime(pulse.durationS)}`
}

function formatChannelTriggers(channels: Channel[], includeChannelNames: boolean): string {
  const armed = channels.filter((c) => c.trigger !== null)
  if (armed.length === 0) return 'None'
  return armed
    .map((c) => {
      const label = includeChannelNames && c.name !== `D${c.index}` ? `D${c.index} (${c.name})` : `D${c.index}`
      return `${label}: ${c.trigger}`
    })
    .join(', ')
}

function formatTraceLines(events: HardwareTraceEvent[], scrub?: (line: string) => string): string[] {
  return events.map((ev) => {
    const raw = `+${Math.round(ev.tsMs)}ms ${ev.subsystem} ${ev.event}${ev.detail ? ` ${ev.detail}` : ''}`
    return scrub ? scrub(raw) : raw
  })
}

function collectKnownSerials(ctx: DiagnosticContext): string[] {
  const serials: string[] = []
  if (ctx.device?.serialNumber) serials.push(ctx.device.serialNumber)
  for (const p of ctx.pairedSerialDevices) {
    if (p.serialNumber) serials.push(p.serialNumber)
  }
  for (const i of ctx.pairedSerialIssues) {
    if (i.serialNumber) serials.push(i.serialNumber)
  }
  return serials
}

function formatEnvLines(env: DiagnosticEnv): string[] {
  const appVer = env.appVersion?.trim() ? `Edgewise ${env.appVersion.trim()}` : 'Edgewise (unknown version)'
  const osText = env.osInfo?.trim() || env.platform?.trim() || 'unknown'
  const lines = [`- **App:** ${appVer}${env.readOnly ? ' (Web Viewer)' : ''}`, `- **OS:** ${osText}`]
  if (env.electronVersion?.trim()) {
    lines.push(`- **Electron:** ${env.electronVersion.trim()}`)
  }
  return lines
}

/**
 * Builds the full local diagnostic report for `⌘⇧C` clipboard copy:
 * includes Environment, Active Device & Serial State, Paired Serial Issues, Capture Config,
 * Live Engine Status, Raw Hardware/Serial Debug Trace, and (if `samples > 0`) the engine's
 * capture & protocol decoder diagnostic report.
 */
export function buildLocalDiagnosticReport(ctx: DiagnosticContext): string {
  const lines: string[] = ['# Edgewise Diagnostic Report', '']

  lines.push('## Environment')
  lines.push(...formatEnvLines(ctx.env), '')

  lines.push('## Active Device & Serial State')
  if (ctx.device) {
    lines.push(`- **Name:** ${ctx.device.name}`)
    lines.push(`- **Device ID:** \`${ctx.device.id}\``)
    lines.push(`- **Driver:** \`${ctx.device.driver}\``)
    lines.push(`- **Connected:** ${ctx.deviceConnected ? 'yes' : 'no'}`)
    lines.push(`- **Channels:** ${ctx.device.channels}`)
    if (ctx.device.maxSamples != null && ctx.device.maxSamples > 0) {
      lines.push(`- **Hardware buffer max:** ${ctx.device.maxSamples.toLocaleString('en-US')} samples`)
    }
    if (ctx.device.portName) lines.push(`- **Serial port:** \`${ctx.device.portName}\``)
    if (ctx.device.baudRate != null) {
      lines.push(`- **Baud rate:** ${ctx.device.baudRate === 0 ? 'Auto' : `${ctx.device.baudRate.toLocaleString('en-US')} baud`}`)
    }
    const vidPid = formatVidPid(ctx.device.vid, ctx.device.pid)
    if (vidPid) lines.push(`- **USB VID:PID:** \`${vidPid}\``)
    if (ctx.device.serialNumber) lines.push(`- **USB serial:** \`${ctx.device.serialNumber}\``)
    if (ctx.device.paired != null) lines.push(`- **Paired serial:** ${ctx.device.paired ? 'yes' : 'no'}`)
    if (ctx.device.note) lines.push(`- **Note:** ${ctx.device.note}`)
  } else {
    lines.push(`- **Device:** ${ctx.deviceId ? `\`${ctx.deviceId}\` (not in device list)` : 'None selected'}`)
    lines.push(`- **Connected:** ${ctx.deviceConnected ? 'yes' : 'no'}`)
  }
  lines.push(`- **Remembered paired serial devices:** ${ctx.pairedSerialDevices.length}`)
  lines.push('')

  lines.push('## Paired Serial Issues')
  if (ctx.pairedSerialIssues.length === 0) {
    lines.push('- None')
  } else {
    for (const issue of ctx.pairedSerialIssues) {
      const vidPid = formatVidPid(issue.vid, issue.pid) ?? '—'
      lines.push(
        `- **${issue.name}** (\`${issue.reason}\`, port \`${issue.portName}\`, baud ${issue.baudRate}, VID:PID \`${vidPid}\`, SN \`${issue.serialNumber}\`): ${issue.message}`
      )
    }
  }
  lines.push('')

  lines.push('## Capture Config')
  lines.push(`- **Sample rate:** ${fmtRate(ctx.samplerate)} (${ctx.samplerate} Hz)`)
  lines.push(`- **Duration:** ${formatDurationSetting(ctx.duration, ctx.device?.maxSamples)}`)
  lines.push(
    `- **Effective sample limit:** ${ctx.effectiveSampleLimit > 0 ? `${ctx.effectiveSampleLimit.toLocaleString('en-US')} samples` : '0 (streaming)'}`
  )
  lines.push(`- **Armed channel triggers:** ${formatChannelTriggers(ctx.channels, true)}`)
  lines.push(`- **Pulse trigger:** ${formatPulseTrigger(ctx.pulseTrigger, ctx.channels, true)}`)
  lines.push(
    `- **Pre-trigger:** ${Math.round(ctx.pretrigger * 100)}% / ${fmtTime(ctx.pretriggerTime)}`
  )
  lines.push(
    `- **Voltage threshold:** ${ctx.voltageThreshold.toFixed(1)} V${ctx.device?.voltageThreshold ? '' : ' (not applicable)'}`
  )
  lines.push(
    `- **Glitch filter:** ${ctx.status.glitchFilter > 0 ? `< ${ctx.status.glitchFilter} samples` : 'Off (0)'}`
  )
  lines.push('')

  lines.push('## Live Engine Status')
  lines.push(`- **State:** \`${ctx.status.state}\``)
  lines.push(`- **Message:** ${ctx.status.message ? ctx.status.message : '(none)'}`)
  if (ctx.contextError && ctx.contextError !== ctx.status.message) {
    lines.push(`- **Context error:** ${ctx.contextError}`)
  }
  lines.push(`- **Samples:** ${ctx.status.samples.toLocaleString('en-US')}`)
  lines.push(`- **Channels:** ${ctx.status.channels}`)
  lines.push(`- **Capture ID:** ${ctx.status.captureId}`)
  if (ctx.status.trigger !== null) {
    lines.push(`- **Trigger sample:** ${ctx.status.trigger}`)
  }
  lines.push('')

  lines.push(`## Hardware / Serial Debug Trace (${ctx.hardwareTrace.length} events)`)
  if (ctx.hardwareTrace.length === 0) {
    lines.push('_No hardware trace events recorded._')
  } else {
    lines.push('```text')
    lines.push(...formatTraceLines(ctx.hardwareTrace))
    lines.push('```')
  }

  if (ctx.status.samples > 0 && ctx.engineDiagnosticReport?.trim()) {
    lines.push('')
    lines.push('---')
    lines.push('')
    lines.push(ctx.engineDiagnosticReport.trim())
  }

  return lines.join('\n')
}

function buildIssueUrl(params: Record<string, string>): string {
  const sp = new URLSearchParams()
  for (const [k, v] of Object.entries(params)) {
    if (v) sp.set(k, v)
  }
  return `${GITHUB_NEW_ISSUE_BASE_URL}?${sp.toString()}`
}

/**
 * Builds a strictly PII-sanitized diagnostic bundle for public GitHub issues:
 * - Explicitly omits `engineDiagnosticReport` (no captured waveforms or decoded protocol payloads).
 * - Scrubs home paths, emails, `user@host`, IPv4, MACs, USB serial numbers, and serial port suffixes/personal names.
 * - Pre-fills `.github/ISSUE_TEMPLATE/bug.yml` fields (`what`, `device`, `version`, `extra`) within the 6,000-char URL budget.
 */
export function buildGithubIssueBundle(ctx: DiagnosticContext): GithubIssueBundle {
  const knownSerials = collectKnownSerials(ctx)
  const scrub = (s: string) => scrubPiiText(s, knownSerials)

  const sanitizedDeviceName = ctx.device ? scrub(ctx.device.name) : 'None selected'
  const sanitizedDeviceId = ctx.device ? scrub(ctx.device.id) : ctx.deviceId ? scrub(ctx.deviceId) : null
  const sanitizedPort = ctx.device?.portName ? redactSerialPortName(ctx.device.portName) : null
  const sanitizedNote = ctx.device?.note ? scrub(ctx.device.note) : null
  const sanitizedStatusMsg = ctx.status.message ? scrub(ctx.status.message) : ''
  const sanitizedContextErr = ctx.contextError ? scrub(ctx.contextError) : ''
  const sanitizedTraceLines = formatTraceLines(ctx.hardwareTrace, scrub)

  const envSummaryLines = formatEnvLines(ctx.env)
  const deviceSummaryLines: string[] = []
  if (ctx.device) {
    deviceSummaryLines.push(`- **Name:** ${sanitizedDeviceName}`)
    deviceSummaryLines.push(`- **Device ID:** \`${sanitizedDeviceId}\``)
    deviceSummaryLines.push(`- **Driver:** \`${ctx.device.driver}\``)
    deviceSummaryLines.push(`- **Connected:** ${ctx.deviceConnected ? 'yes' : 'no'}`)
    deviceSummaryLines.push(`- **Channels:** ${ctx.device.channels}`)
    if (ctx.device.maxSamples != null && ctx.device.maxSamples > 0) {
      deviceSummaryLines.push(`- **Hardware buffer max:** ${ctx.device.maxSamples.toLocaleString('en-US')} samples`)
    }
    if (sanitizedPort) deviceSummaryLines.push(`- **Serial port:** \`${sanitizedPort}\``)
    if (ctx.device.baudRate != null) {
      deviceSummaryLines.push(
        `- **Baud rate:** ${ctx.device.baudRate === 0 ? 'Auto' : `${ctx.device.baudRate.toLocaleString('en-US')} baud`}`
      )
    }
    const vidPid = formatVidPid(ctx.device.vid, ctx.device.pid)
    if (vidPid) deviceSummaryLines.push(`- **USB VID:PID:** \`${vidPid}\``)
    if (ctx.device.serialNumber) {
      deviceSummaryLines.push(`- **USB serial:** \`${redactUsbSerial(ctx.device.serialNumber)}\``)
    }
    if (ctx.device.paired != null) {
      deviceSummaryLines.push(`- **Paired serial:** ${ctx.device.paired ? 'yes' : 'no'}`)
    }
    if (sanitizedNote) deviceSummaryLines.push(`- **Note:** ${sanitizedNote}`)
  } else {
    deviceSummaryLines.push(`- **Device:** ${sanitizedDeviceId ? `\`${sanitizedDeviceId}\` (not in device list)` : 'None selected'}`)
    deviceSummaryLines.push(`- **Connected:** ${ctx.deviceConnected ? 'yes' : 'no'}`)
  }
  deviceSummaryLines.push(`- **Remembered paired serial devices:** ${ctx.pairedSerialDevices.length}`)

  const issueLines: string[] = []
  if (ctx.pairedSerialIssues.length === 0) {
    issueLines.push('- None')
  } else {
    for (const issue of ctx.pairedSerialIssues) {
      const vidPid = formatVidPid(issue.vid, issue.pid) ?? '—'
      issueLines.push(
        `- **${scrub(issue.name)}** (\`${issue.reason}\`, port \`${redactSerialPortName(issue.portName)}\`, baud ${issue.baudRate}, VID:PID \`${vidPid}\`, SN \`${redactUsbSerial(issue.serialNumber)}\`): ${scrub(issue.message)}`
      )
    }
  }

  // Note: Omit custom user channel labels in public GitHub exports (use hardware indices D0..Dn).
  const configLines = [
    `- **Sample rate:** ${fmtRate(ctx.samplerate)} (${ctx.samplerate} Hz)`,
    `- **Duration:** ${formatDurationSetting(ctx.duration, ctx.device?.maxSamples)}`,
    `- **Effective sample limit:** ${ctx.effectiveSampleLimit > 0 ? `${ctx.effectiveSampleLimit.toLocaleString('en-US')} samples` : '0 (streaming)'}`,
    `- **Armed channel triggers:** ${formatChannelTriggers(ctx.channels, false)}`,
    `- **Pulse trigger:** ${formatPulseTrigger(ctx.pulseTrigger, ctx.channels, false)}`,
    `- **Pre-trigger:** ${Math.round(ctx.pretrigger * 100)}% / ${fmtTime(ctx.pretriggerTime)}`,
    `- **Voltage threshold:** ${ctx.voltageThreshold.toFixed(1)} V${ctx.device?.voltageThreshold ? '' : ' (not applicable)'}`,
    `- **Glitch filter:** ${ctx.status.glitchFilter > 0 ? `< ${ctx.status.glitchFilter} samples` : 'Off (0)'}`
  ]

  const statusLines = [
    `- **State:** \`${ctx.status.state}\``,
    `- **Message:** ${sanitizedStatusMsg || '(none)'}`
  ]
  if (sanitizedContextErr && sanitizedContextErr !== sanitizedStatusMsg) {
    statusLines.push(`- **Serial / UI error:** ${sanitizedContextErr}`)
  }
  statusLines.push(`- **Samples:** ${ctx.status.samples.toLocaleString('en-US')}`)
  statusLines.push(`- **Channels:** ${ctx.status.channels}`)
  statusLines.push(`- **Capture ID:** ${ctx.status.captureId}`)
  if (ctx.status.trigger !== null) {
    statusLines.push(`- **Trigger sample:** ${ctx.status.trigger}`)
  }

  const markdownSections = [
    '### Edgewise Debug Log (PII-Sanitized)',
    '',
    '#### Environment',
    ...envSummaryLines,
    '',
    '#### Active Device & Serial State',
    ...deviceSummaryLines,
    '',
    '#### Paired Serial Issues',
    ...issueLines,
    '',
    '#### Capture Config',
    ...configLines,
    '',
    '#### Live Engine Status',
    ...statusLines,
    '',
    `#### Hardware / Serial Debug Trace (${sanitizedTraceLines.length} events)`,
    ...(sanitizedTraceLines.length === 0
      ? ['_No hardware trace events recorded._']
      : ['```text', ...sanitizedTraceLines, '```']),
    '',
    '_Captured signal waveforms and decoded protocol payloads are intentionally omitted from this log._'
  ]
  const markdown = markdownSections.join('\n')

  const logFileContent = [
    '# Edgewise Sanitized Debug Log',
    '# Safe to attach to a public GitHub issue: host home paths, usernames, emails,',
    '# USB serial numbers, personal serial port names, and captured/decoded payloads',
    '# are redacted or excluded. Review before sharing.',
    '',
    markdown,
    ''
  ].join('\n')

  const primaryError = sanitizedContextErr || sanitizedStatusMsg || (ctx.pairedSerialIssues[0] ? scrub(ctx.pairedSerialIssues[0].message) : '')
  const shortDevice = ctx.device ? `${sanitizedDeviceName} (${ctx.device.driver})` : 'No device'
  const versionField = [
    ctx.env.appVersion?.trim() || 'unknown',
    ctx.env.osInfo?.trim() || ctx.env.platform?.trim() || 'unknown OS'
  ].join(', ')

  const title = primaryError
    ? `${ctx.status.state === 'error' || sanitizedContextErr ? 'Capture / device error' : 'Issue'} on ${sanitizedDeviceName}`.slice(0, 120)
    : `Bug report (${sanitizedDeviceName})`.slice(0, 120)

  const whatField = primaryError
    ? `Observed message:\n> ${primaryError}\n\nWhat I expected instead:\n`
    : 'Describe what happened and what you expected instead.\n'

  // Pre-fill exact `.github/ISSUE_TEMPLATE/bug.yml` `id:` fields (`what`, `device`, `version`, `extra`).
  const baseParams: Record<string, string> = {
    template: 'bug.yml',
    title,
    device: shortDevice,
    version: versionField,
    what: whatField
  }

  let githubIssueUrl = buildIssueUrl({ ...baseParams, extra: markdown })
  let truncatedInUrl = false

  if (githubIssueUrl.length > MAX_GITHUB_ISSUE_URL_LEN) {
    truncatedInUrl = true
    const buildTruncatedExtra = (tailCount: number) => {
      const shown = tailCount > 0 ? sanitizedTraceLines.slice(-tailCount) : []
      const omitted = Math.max(0, sanitizedTraceLines.length - shown.length)
      const parts = [
        '> **Note:** Full debug log exceeded URL length limits and was copied to clipboard (or attach the saved `.txt` log file).',
        '',
        '#### Summary',
        ...deviceSummaryLines.slice(0, 6),
        ...configLines.slice(0, 5),
        ...statusLines.slice(0, 4)
      ]
      if (shown.length > 0) {
        parts.push(
          '',
          `#### Recent Hardware Trace (last ${shown.length} of ${sanitizedTraceLines.length} events${omitted > 0 ? `; ${omitted} earlier omitted` : ''})`,
          '```text',
          ...shown,
          '```'
        )
      }
      return parts.join('\n')
    }

    // Binary-search / step down trace tail lines until strictly within MAX_GITHUB_ISSUE_URL_LEN.
    let bestUrl = ''
    let lo = 0
    let hi = sanitizedTraceLines.length
    while (lo <= hi) {
      const mid = Math.floor((lo + hi) / 2)
      const candidate = buildIssueUrl({ ...baseParams, extra: buildTruncatedExtra(mid) })
      if (candidate.length <= MAX_GITHUB_ISSUE_URL_LEN) {
        bestUrl = candidate
        lo = mid + 1
      } else {
        hi = mid - 1
      }
    }

    if (bestUrl) {
      githubIssueUrl = bestUrl
    } else {
      // Extreme fallback (e.g. very long error message in `what`): trim `extra` and then `what` to strictly fit.
      const minimalExtra =
        'Full sanitized debug log was copied to your clipboard — please paste it here or attach the saved `.txt` debug log file.'
      githubIssueUrl = buildIssueUrl({ ...baseParams, extra: minimalExtra })
      if (githubIssueUrl.length > MAX_GITHUB_ISSUE_URL_LEN) {
        const trimmedWhat = whatField.slice(0, 400)
        githubIssueUrl = buildIssueUrl({ ...baseParams, what: trimmedWhat, extra: minimalExtra })
      }
      if (githubIssueUrl.length > MAX_GITHUB_ISSUE_URL_LEN) {
        githubIssueUrl = buildIssueUrl({
          template: 'bug.yml',
          title: title.slice(0, 80),
          device: shortDevice.slice(0, 80),
          version: versionField.slice(0, 80),
          what: trimmedWhatFallback(primaryError),
          extra: minimalExtra
        })
      }
    }
  }

  const redactionsSummary = [
    'Captured waveforms & decoded protocol payloads excluded',
    'Host home paths scrubbed to <HOME>',
    'Emails, user@host, IPv4 & MAC addresses redacted',
    'USB serial numbers & serial port suffixes/personal names masked',
    'OS hostname, username & local file paths omitted'
  ]

  const cleanVer = (ctx.env.appVersion?.trim() || 'dev').replace(/[^A-Za-z0-9._-]/g, '')
  const defaultFilename = `edgewise-debug-log-${cleanVer}.txt`

  return {
    markdown,
    logFileContent,
    githubIssueUrl,
    truncatedInUrl,
    redactionsSummary,
    defaultFilename
  }
}

function trimmedWhatFallback(primaryError: string): string {
  const short = primaryError.slice(0, 200)
  return short ? `Observed message: ${short}` : 'Describe what happened.'
}
