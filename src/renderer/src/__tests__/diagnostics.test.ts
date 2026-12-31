import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { validateAllowedExternalUrl } from '../../../main/external-url'
import {
  buildGithubIssueBundle,
  buildLocalDiagnosticReport,
  MAX_GITHUB_ISSUE_URL_LEN,
  redactSerialPortName,
  redactUsbSerial,
  scrubPiiText,
  type DiagnosticContext
} from '../diagnostics'
import type { DeviceInfo, HardwareTraceEvent, PairedSerialIssue, Status } from '../types'

const mockBridge = vi.hoisted(() => ({
  readOnly: false,
  chooseFirmware: vi.fn(),
  installUsbDriver: vi.fn(),
  installLinuxUdevRules: vi.fn(),
  confirmClear: vi.fn(),
  copyText: vi.fn(),
  saveDialog: vi.fn(),
  saveDebugLog: vi.fn(),
  openExternalUrl: vi.fn(),
  onMenu: vi.fn(() => () => {}),
  platform: 'darwin',
  appVersion: '1.0.0-beta.12',
  osInfo: 'darwin 24.3.0 (arm64)',
  electronVersion: '45.8.2'
}))

vi.mock('../api', () => ({
  bridge: mockBridge,
  engine: {
    listDevices: vi.fn(),
    rescanDevices: vi.fn(),
    listSerialPorts: vi.fn(),
    connectSerialDevice: vi.fn(),
    disconnectSerialDevice: vi.fn(),
    setPairedSerialDevices: vi.fn(),
    listPairedSerialIssues: vi.fn(),
    hardwareTrace: vi.fn(),
    diagnosticReport: vi.fn(),
    start: vi.fn(),
    stop: vi.fn(),
    status: vi.fn(),
    removeDecoder: vi.fn()
  }
}))

import { engine } from '../api'
import { copyDiagnosticReport, pollStatus, startCapture } from '../actions'
import { onKey } from '../App'
import { IssueReportDialog } from '../components/IssueReportModal'
import { StatusBarView } from '../components/StatusBar'
import { canCopyDiagnosticReport, TopBar } from '../components/TopBar'
import { makeChannels, useStore } from '../store'

const baseStatus: Status = {
  state: 'idle',
  message: '',
  samples: 0,
  samplerate: 1_200_000,
  channels: 24,
  trigger: null,
  captureId: 0,
  decoding: false,
  decodeGen: 0,
  pretriggerKept: null,
  glitchFilter: 0
}

const jtagulator: DeviceInfo = {
  id: 'sump:/dev/cu.usbserial-DN012345',
  name: 'JTAGulator',
  driver: 'sump',
  channels: 24,
  samplerates: [1_000, 100_000, 1_000_000, 1_200_000],
  defaultSamplerate: 1_200_000,
  note: 'OLS / SUMP on /dev/cu.usbserial-DN012345 (115200 baud · 1,024 samples)',
  missingFirmware: null,
  maxSamples: 1024,
  portName: '/dev/cu.usbserial-DN012345',
  baudRate: 115200,
  vid: 0x0403,
  pid: 0x6001,
  serialNumber: 'DN012345',
  paired: true
}

const sampleTrace: HardwareTraceEvent[] = [
  {
    tsMs: 120,
    subsystem: 'sump',
    event: 'OPEN',
    detail: 'port=/dev/cu.usbserial-DN012345 baud=115200 elapsed_ms=14 c_cflag=0x0000cb00->0x00008b00 hupcl_cleared=true'
  },
  {
    tsMs: 135,
    subsystem: 'sump',
    event: 'TX',
    detail: 'phase=id len=6 hex=00 00 00 00 00 02'
  },
  {
    tsMs: 150,
    subsystem: 'sump',
    event: 'RX',
    detail: 'phase=id rx=4/4 elapsed_ms=15 hex=31 41 4c 53'
  },
  {
    tsMs: 5160,
    subsystem: 'sump',
    event: 'TIMEOUT',
    detail: 'phase=samples rx=0/4096 elapsed_ms=5001 port=/dev/cu.usbserial-DN012345'
  },
  {
    tsMs: 5165,
    subsystem: 'sump',
    event: 'CLOSE',
    detail: 'port=/dev/cu.usbserial-DN012345 held_ms=5045 hupcl_cleared=true'
  }
]

function makeDiagnosticContext(overrides: Partial<DiagnosticContext> = {}): DiagnosticContext {
  const channels = makeChannels(24)
  channels[0].name = 'SECRET_UART_TX'
  channels[0].trigger = 'rising'
  return {
    env: {
      appVersion: '1.0.0-beta.12',
      osInfo: 'darwin 24.3.0 (arm64)',
      electronVersion: '45.8.2',
      platform: 'darwin',
      readOnly: false
    },
    device: jtagulator,
    deviceId: jtagulator.id,
    deviceConnected: true,
    pairedSerialDevices: [
      { vid: 0x0403, pid: 0x6001, serialNumber: 'DN012345', baudRate: 115200, name: 'JTAGulator' }
    ],
    pairedSerialIssues: [],
    samplerate: 1_200_000,
    duration: 0,
    effectiveSampleLimit: 1024,
    channels,
    pulseTrigger: null,
    pretrigger: 0.1,
    pretriggerTime: 0.1,
    voltageThreshold: 1.5,
    status: {
      ...baseStatus,
      state: 'error',
      message:
        'OLS/SUMP device on /dev/cu.usbserial-DN012345 accepted capture commands but sent no sample data before timeout.'
    },
    hardwareTrace: sampleTrace,
    engineDiagnosticReport: '## Decoded UART\nASCII: "SUPER_SECRET_PASSWORD_12345"\nToken: bearer_xyz_999',
    ...overrides
  }
}

describe('validateAllowedExternalUrl', () => {
  it('allows https://github.com/mtharrison/edgewise URLs', () => {
    const issueUrl = 'https://github.com/mtharrison/edgewise/issues/new?template=bug.yml&title=Test'
    expect(validateAllowedExternalUrl(issueUrl)).toBe(issueUrl)
    expect(validateAllowedExternalUrl('https://github.com/mtharrison/edgewise')).toBe(
      'https://github.com/mtharrison/edgewise'
    )
  })

  it('rejects disallowed protocols, hosts, credentials, ports, and path traversals', () => {
    const badUrls = [
      '',
      'not a url',
      'file:///etc/passwd',
      'javascript:alert(1)',
      'http://github.com/mtharrison/edgewise/issues/new',
      'https://evil.com/mtharrison/edgewise/issues/new',
      'https://github.com.evil.com/mtharrison/edgewise/issues/new',
      'https://github.com@evil.com/mtharrison/edgewise/issues/new',
      'https://user:pass@github.com/mtharrison/edgewise/issues/new',
      'https://github.com:8443/mtharrison/edgewise/issues/new',
      'https://github.com/otheruser/edgewise/issues/new',
      'https://github.com/mtharrison/edgewise-fork/issues/new',
      'https://github.com/mtharrison/edgewise/../../other/repo/issues/new'
    ]
    for (const url of badUrls) {
      expect(() => validateAllowedExternalUrl(url), `expected reject for: ${url}`).toThrow()
    }
  })
})

describe('PII redaction helpers', () => {
  it('redacts USB serial numbers safely', () => {
    expect(redactUsbSerial('DN012345')).toBe('***2345')
    expect(redactUsbSerial('A50285BI')).toBe('***85BI')
    expect(redactUsbSerial('JT01')).toBe('<redacted>')
    expect(redactUsbSerial('123')).toBe('<redacted>')
    expect(redactUsbSerial('')).toBe('<none>')
    expect(redactUsbSerial(undefined)).toBe('<none>')
  })

  it('redacts serial port paths while keeping generic OS ports intact', () => {
    expect(redactSerialPortName('/dev/cu.usbserial-DN012345')).toBe('/dev/cu.usbserial-***2345')
    expect(redactSerialPortName('/dev/cu.usbmodem14201')).toBe('/dev/cu.usbmodem***4201')
    expect(redactSerialPortName('/dev/cu.usbserial-JT01')).toBe('/dev/cu.usbserial-<redacted>')
    expect(redactSerialPortName('/dev/cu.MattsPhone')).toBe('/dev/cu.<redacted>')
    expect(redactSerialPortName('/dev/tty.Pauls-AirPods')).toBe('/dev/tty.<redacted>')
    expect(redactSerialPortName('/dev/serial/by-id/usb-FTDI_FT232R_DN012345-if00-port0')).toBe(
      '/dev/serial/by-id/<redacted>'
    )
    expect(redactSerialPortName('/dev/ttyUSB0')).toBe('/dev/ttyUSB0')
    expect(redactSerialPortName('/dev/ttyACM0')).toBe('/dev/ttyACM0')
    expect(redactSerialPortName('COM5')).toBe('COM5')
  })

  it('scrubs home paths, emails, user@host, IPv4, MACs, and preserves hex trace payloads', () => {
    const raw = [
      'mac=/Users/matt/projects/edgewise/capture.sr',
      'priv=/private/Users/alice.smith/Desktop/file.vcd',
      'linux=/home/paul_young/.local/share/edgewise',
      'win1=C:\\Users\\Paul Young\\AppData\\Local\\edgewise.log',
      'win2=D:/Users/bob/trace.sr',
      'email=paul.young@company.example.com',
      'ssh=matt@Matts-MacBook-Pro',
      'ip=192.168.1.42 mac=aa:bb:cc:dd:ee:ff',
      'port=/dev/cu.MattsPhone. usb=/dev/cu.usbserial-DN012345',
      'diag=c_cflag=0x0000cb00->0x00008b00 hex=00 00 00 00 00 02 vid=0x0403:0x6001 ver=1.0.0-beta.12'
    ].join('\n')

    const scrubbed = scrubPiiText(raw, ['DN012345'])
    expect(scrubbed).not.toContain('matt')
    expect(scrubbed).not.toContain('alice.smith')
    expect(scrubbed).not.toContain('paul_young')
    expect(scrubbed).not.toContain('Paul Young')
    expect(scrubbed).not.toContain('bob')
    expect(scrubbed).not.toContain('company.example.com')
    expect(scrubbed).not.toContain('MacBook-Pro')
    expect(scrubbed).not.toContain('192.168.1.42')
    expect(scrubbed).not.toContain('aa:bb:cc:dd:ee:ff')
    expect(scrubbed).not.toContain('MattsPhone')
    expect(scrubbed).not.toContain('DN012345')

    expect(scrubbed).toContain('mac=<HOME>/projects/edgewise/capture.sr')
    expect(scrubbed).toContain('priv=<HOME>/Desktop/file.vcd')
    expect(scrubbed).toContain('linux=<HOME>/.local/share/edgewise')
    expect(scrubbed).toContain('win1=<HOME>\\AppData\\Local\\edgewise.log')
    expect(scrubbed).toContain('win2=<HOME>/trace.sr')
    expect(scrubbed).toContain('email=<redacted-email>')
    expect(scrubbed).toContain('ssh=<redacted-user>@<redacted-host>')
    expect(scrubbed).toContain('ip=<redacted-ip> mac=<redacted-mac>')
    expect(scrubbed).toContain('port=/dev/cu.<redacted>. usb=/dev/cu.usbserial-***2345')
    // Technical diagnostic content must remain intact:
    expect(scrubbed).toContain('c_cflag=0x0000cb00->0x00008b00')
    expect(scrubbed).toContain('hex=00 00 00 00 00 02')
    expect(scrubbed).toContain('vid=0x0403:0x6001')
    expect(scrubbed).toContain('ver=1.0.0-beta.12')
  })
})

describe('buildLocalDiagnosticReport & buildGithubIssueBundle', () => {
  it('builds complete local report with trace and optional engine analysis', () => {
    const withSamples = buildLocalDiagnosticReport(
      makeDiagnosticContext({
        status: { ...baseStatus, state: 'done', samples: 1024 }
      })
    )
    expect(withSamples).toContain('# Edgewise Diagnostic Report')
    expect(withSamples).toContain('Edgewise 1.0.0-beta.12')
    expect(withSamples).toContain('/dev/cu.usbserial-DN012345')
    expect(withSamples).toContain('Effective sample limit:** 1,024 samples')
    expect(withSamples).toContain('hupcl_cleared=true')
    expect(withSamples).toContain('SUPER_SECRET_PASSWORD_12345')

    const withoutSamples = buildLocalDiagnosticReport(
      makeDiagnosticContext({
        status: { ...baseStatus, state: 'error', samples: 0, message: 'No response' }
      })
    )
    expect(withoutSamples).toContain('## Hardware / Serial Debug Trace (5 events)')
    expect(withoutSamples).not.toContain('SUPER_SECRET_PASSWORD_12345')
  })

  it('builds strictly PII-sanitized GitHub issue bundle excluding decoded payloads and pre-filling bug.yml fields', () => {
    const issue: PairedSerialIssue = {
      vid: 0x0403,
      pid: 0x6001,
      serialNumber: 'DN012345',
      portName: '/dev/cu.MattsPhone',
      baudRate: 115200,
      name: 'JTAGulator',
      reason: 'open_failed',
      message: 'Failed opening /dev/cu.MattsPhone for /Users/matt/dev (contact matt@example.com)'
    }
    const ctx = makeDiagnosticContext({
      pairedSerialIssues: [issue],
      contextError: 'Probe failed at /Users/matt/work on /dev/cu.usbserial-DN012345 (10.0.0.5)'
    })
    const bundle = buildGithubIssueBundle(ctx)

    // Verify zero PII or captured/decoded payloads leak anywhere across markdown, log file, and URL:
    const combined = `${bundle.markdown}\n${bundle.logFileContent}\n${decodeURIComponent(bundle.githubIssueUrl)}`
    expect(combined).not.toContain('SUPER_SECRET_PASSWORD_12345')
    expect(combined).not.toContain('bearer_xyz_999')
    expect(combined).not.toContain('SECRET_UART_TX')
    expect(combined).not.toContain('DN012345')
    expect(combined).not.toContain('MattsPhone')
    expect(combined).not.toContain('/Users/matt')
    expect(combined).not.toContain('matt@example.com')
    expect(combined).not.toContain('10.0.0.5')

    // Verify expected redacted diagnostic facts remain useful:
    expect(bundle.markdown).toContain('/dev/cu.usbserial-***2345')
    expect(bundle.markdown).toContain('/dev/cu.<redacted>')
    expect(bundle.markdown).toContain('***2345')
    expect(bundle.markdown).toContain('<HOME>/dev')
    expect(bundle.markdown).toContain('<redacted-email>')
    expect(bundle.markdown).toContain('c_cflag=0x0000cb00->0x00008b00 hupcl_cleared=true')
    expect(bundle.markdown).toContain('D0: rising')

    // Verify URL allow-list and `.github/ISSUE_TEMPLATE/bug.yml` field IDs (`what`, `device`, `version`, `extra`):
    expect(() => validateAllowedExternalUrl(bundle.githubIssueUrl)).not.toThrow()
    expect(bundle.githubIssueUrl.length).toBeLessThanOrEqual(MAX_GITHUB_ISSUE_URL_LEN)
    const parsed = new URL(bundle.githubIssueUrl)
    expect(parsed.searchParams.get('template')).toBe('bug.yml')
    expect(parsed.searchParams.get('title')).toContain('JTAGulator')
    expect(parsed.searchParams.get('device')).toBe('JTAGulator (sump)')
    expect(parsed.searchParams.get('version')).toBe('1.0.0-beta.12, darwin 24.3.0 (arm64)')
    expect(parsed.searchParams.get('what')).toContain('/dev/cu.usbserial-***2345')
    expect(parsed.searchParams.get('extra')).toContain('hupcl_cleared=true')
    expect(bundle.truncatedInUrl).toBe(false)
  })

  it('caps GitHub issue URL strictly at 6000 chars when trace is large while keeping full trace in logFileContent', () => {
    const hugeTrace: HardwareTraceEvent[] = Array.from({ length: 96 }, (_, i) => ({
      tsMs: i * 100,
      subsystem: 'sump',
      event: i % 2 === 0 ? 'TX' : 'RX',
      detail: `seq=${i} port=/dev/cu.usbserial-DN012345 phase=capture_shot_${i} hex=00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f`
    }))
    const bundle = buildGithubIssueBundle(makeDiagnosticContext({ hardwareTrace: hugeTrace }))
    expect(bundle.truncatedInUrl).toBe(true)
    expect(bundle.githubIssueUrl.length).toBeLessThanOrEqual(MAX_GITHUB_ISSUE_URL_LEN)
    expect(() => validateAllowedExternalUrl(bundle.githubIssueUrl)).not.toThrow()

    // Full log file preserves all 96 events (sanitized), while URL instructs user to paste/attach:
    expect(bundle.logFileContent).toContain('seq=0 ')
    expect(bundle.logFileContent).toContain('seq=95 ')
    expect(bundle.logFileContent).not.toContain('DN012345')

    const parsed = new URL(bundle.githubIssueUrl)
    const extra = parsed.searchParams.get('extra') ?? ''
    expect(extra).toContain('copied to clipboard')
    expect(extra).toContain('seq=95 ')
  })
})

describe('UI error hygiene, Space repeat guard, and unblocked Copy Diagnostic Report', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mockBridge.readOnly = false
    useStore.setState({
      ...useStore.getInitialState(),
      devices: [jtagulator],
      deviceId: jtagulator.id,
      deviceConnected: true,
      samplerate: 1_200_000,
      duration: 0,
      channels: makeChannels(24),
      status: { ...baseStatus }
    })
  })

  it('allows Copy Diagnostic Report (⌘⇧C) in desktop mode even when status.samples === 0', async () => {
    vi.mocked(engine.hardwareTrace).mockResolvedValueOnce(sampleTrace)
    await copyDiagnosticReport()
    expect(engine.diagnosticReport).not.toHaveBeenCalled()
    expect(mockBridge.copyText).toHaveBeenCalledTimes(1)
    const copied = mockBridge.copyText.mock.calls[0][0] as string
    expect(copied).toContain('# Edgewise Diagnostic Report')
    expect(copied).toContain('JTAGulator')
    expect(copied).toContain('hupcl_cleared=true')
    expect(useStore.getState().toast).toBe('Copied diagnostic report to clipboard')
  })

  it('keeps Copy Diagnostic Report blocked in readOnly web viewer when samples === 0', async () => {
    mockBridge.readOnly = true
    await copyDiagnosticReport()
    expect(mockBridge.copyText).not.toHaveBeenCalled()
    expect(useStore.getState().toast).toBe('Nothing captured yet')
  })

  it('enables TopBar Copy Diagnostic Report in desktop mode at 0 samples (with device or error) and disables in web viewer at 0 samples', () => {
    expect(
      canCopyDiagnosticReport({
        readOnly: false,
        samples: 0,
        deviceId: jtagulator.id,
        statusState: 'idle',
        pairedSerialIssuesCount: 0
      })
    ).toBe(true)
    expect(
      canCopyDiagnosticReport({
        readOnly: false,
        samples: 0,
        deviceId: null,
        statusState: 'error',
        pairedSerialIssuesCount: 0
      })
    ).toBe(true)
    expect(
      canCopyDiagnosticReport({
        readOnly: false,
        samples: 0,
        deviceId: null,
        statusState: 'idle',
        pairedSerialIssuesCount: 0
      })
    ).toBe(false)
    expect(
      canCopyDiagnosticReport({
        readOnly: true,
        samples: 0,
        deviceId: jtagulator.id,
        statusState: 'error',
        pairedSerialIssuesCount: 1
      })
    ).toBe(false)
    expect(
      canCopyDiagnosticReport({
        readOnly: true,
        samples: 100,
        deviceId: null,
        statusState: 'done',
        pairedSerialIssuesCount: 0
      })
    ).toBe(true)

    // In readOnly web viewer with initial 0 samples, TopBar renders Copy Diagnostic Report disabled.
    mockBridge.readOnly = true
    const webHtml = renderToStaticMarkup(createElement(TopBar))
    const webMatch = webHtml.match(/<button[^>]*title="Copy diagnostic report[^"]*"[^>]*>/)
    expect(webMatch?.[0]).toBeTruthy()
    expect(webMatch?.[0]).toContain('disabled=""')
  })

  it('does not swallow toast(s.message) on consecutive fast capture errors', async () => {
    const err1 = 'OLS/SUMP device on /dev/cu.usbserial-DN012345 did not respond to SUMP ID.'
    const err2 = 'OLS/SUMP device on /dev/cu.usbserial-DN012345 sent no sample data before timeout.'
    vi.mocked(engine.start).mockResolvedValue(undefined)

    // First capture fails immediately to state='error' (poll never sees 'starting').
    vi.mocked(engine.status).mockResolvedValueOnce({
      ...baseStatus,
      state: 'error',
      message: err1,
      captureId: 1
    })
    await startCapture()
    expect(useStore.getState().toast).toBe(err1)

    // Clear toast as if 4s elapsed, then start a second capture that ALSO fails immediately.
    useStore.setState({ toast: null })
    vi.mocked(engine.status).mockResolvedValueOnce({
      ...baseStatus,
      state: 'error',
      message: err2,
      captureId: 2
    })
    await startCapture()
    expect(useStore.getState().toast).toBe(err2)

    // Even if a backend error kept the same captureId, resetting lastState in startCapture still surfaces it.
    useStore.setState({ toast: null })
    vi.mocked(engine.status).mockResolvedValueOnce({
      ...baseStatus,
      state: 'error',
      message: err2,
      captureId: 2
    })
    await startCapture()
    expect(useStore.getState().toast).toBe(err2)

    // Subsequent idle poll with same error state & same captureId does NOT re-toast.
    useStore.setState({ toast: null })
    vi.mocked(engine.status).mockResolvedValueOnce({
      ...baseStatus,
      state: 'error',
      message: err2,
      captureId: 2
    })
    await pollStatus()
    expect(useStore.getState().toast).toBeNull()
  })

  it('ignores repeated Space keydown events so holding Space does not cancel a capture', () => {
    vi.mocked(engine.start).mockResolvedValue(undefined)
    vi.mocked(engine.stop).mockResolvedValue(undefined)
    vi.mocked(engine.status).mockResolvedValue({ ...baseStatus, state: 'starting', captureId: 1 })

    useStore.setState({ status: { ...baseStatus, state: 'starting' } })

    const repeatPrevent = vi.fn()
    onKey({
      key: ' ',
      repeat: true,
      metaKey: false,
      ctrlKey: false,
      altKey: false,
      shiftKey: false,
      target: null,
      preventDefault: repeatPrevent
    } as unknown as KeyboardEvent)
    expect(repeatPrevent).toHaveBeenCalledTimes(1)
    expect(engine.stop).not.toHaveBeenCalled()

    const pressPrevent = vi.fn()
    onKey({
      key: ' ',
      repeat: false,
      metaKey: false,
      ctrlKey: false,
      altKey: false,
      shiftKey: false,
      target: null,
      preventDefault: pressPrevent
    } as unknown as KeyboardEvent)
    expect(pressPrevent).toHaveBeenCalledTimes(1)
    expect(engine.stop).toHaveBeenCalledTimes(1)
  })

  it('renders persistent error message, unmet-trigger notice, and Report issue… button in StatusBar', () => {
    const view = { start: 0, spp: 100 }
    const errMsg = 'OLS/SUMP device on /dev/cu.usbserial-DN012345 sent no sample data before timeout.'
    const errHtml = renderToStaticMarkup(
      createElement(StatusBarView, {
        status: { ...baseStatus, state: 'error', message: errMsg },
        view,
        toast: errMsg,
        onReportIssue: () => {}
      })
    )
    expect(errHtml).toContain('data-testid="statusbar-message"')
    expect(errHtml).toContain('sent no sample data before timeout.')
    expect(errHtml).toContain('data-testid="statusbar-report-issue-btn"')
    expect(errHtml).toContain('Report issue…')
    // Identical error toast is not duplicated alongside the persistent error text:
    expect(errHtml).not.toContain('class="toast"')

    const unmetHtml = renderToStaticMarkup(
      createElement(StatusBarView, {
        status: {
          ...baseStatus,
          state: 'done',
          samples: 0,
          message: 'Trigger did not fire before capture ended'
        },
        view,
        toast: null,
        onReportIssue: () => {}
      })
    )
    expect(unmetHtml).toContain('data-testid="statusbar-message"')
    expect(unmetHtml).toContain('Trigger did not fire before capture ended')
    expect(unmetHtml).toContain('data-testid="statusbar-report-issue-btn"')

    const normalDoneHtml = renderToStaticMarkup(
      createElement(StatusBarView, {
        status: { ...baseStatus, state: 'done', samples: 1024, message: '' },
        view,
        toast: null,
        onReportIssue: () => {}
      })
    )
    expect(normalDoneHtml).not.toContain('data-testid="statusbar-message"')
    expect(normalDoneHtml).not.toContain('data-testid="statusbar-report-issue-btn"')
  })

  it('renders IssueReportDialog with privacy banner, sanitized preview, and all action buttons', () => {
    const bundle = buildGithubIssueBundle(makeDiagnosticContext())
    const html = renderToStaticMarkup(
      createElement(IssueReportDialog, {
        bundle,
        traceCount: sampleTrace.length,
        loading: false,
        copied: false,
        saving: false,
        opening: false,
        onRefresh: () => {},
        onCopyLog: () => {},
        onSaveLog: () => {},
        onCopyAndOpenGithub: () => {},
        onClose: () => {}
      })
    )
    expect(html).toContain('data-testid="issue-report-modal"')
    expect(html).toContain('data-testid="issue-privacy-banner"')
    expect(html).toContain('data-testid="issue-log-preview"')
    expect(html).toContain('data-testid="issue-copy-log-btn"')
    expect(html).toContain('data-testid="issue-save-log-btn"')
    expect(html).toContain('data-testid="issue-open-github-btn"')
    expect(html).toContain('/dev/cu.usbserial-***2345')
    expect(html).not.toContain('DN012345')
    expect(html).not.toContain('SUPER_SECRET_PASSWORD_12345')
  })
})
