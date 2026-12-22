import { execFile } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { existsSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

export type WinUsbInstallStatus =
  | 'installed'
  | 'already_installed'
  | 'cancelled'
  | 'not_found'
  | 'unsupported'
  | 'needs_admin'
  | 'error'

export interface WinUsbInstallResult {
  status: WinUsbInstallStatus
  message: string
}

/**
 * Strict VID:PID allow-list matching `crates/edgewise-winusb` (`fx2lafw` +
 * `saleae`). Edgewise never invokes libwdi for unknown or non-analyzer devices.
 */
export const SUPPORTED_WINUSB_VID_PIDS = new Set<string>([
  '0925:3881', // Saleae Logic (FX2 clone)
  '04b4:8613', // Cypress FX2
  '1d50:608c', // sigrok FX2 LA (8ch)
  '1d50:608d', // sigrok FX2 LA (16ch)
  '08a9:0014', // CWAV USBee AX
  '08a9:0015', // CWAV USBee DX
  '08a9:0009', // CWAV USBee SX
  '08a9:0005', // CWAV USBee ZX
  '21a9:1004' // Saleae Logic 8
])

export interface ParsedAnalyzerId {
  driver: 'fx2' | 'saleae'
  vid: string
  pid: string
}

/**
 * Parses an Edgewise native USB device id (`fx2:<vid>:<pid>:<port>` or
 * `saleae:<vid>:<pid>:<port>`) and validates it against the supported analyzer
 * VID:PID allow-list. Returns null for demo, sigrok, malformed, or unsupported ids.
 */
export function parseAnalyzerDeviceId(deviceId: string): ParsedAnalyzerId | null {
  const parts = deviceId.split(':')
  if (parts.length !== 4) return null
  const [driver, rawVid, rawPid] = parts
  if (driver !== 'fx2' && driver !== 'saleae') return null
  const vid = rawVid.toLowerCase()
  const pid = rawPid.toLowerCase()
  if (!/^[0-9a-f]{4}$/.test(vid) || !/^[0-9a-f]{4}$/.test(pid)) return null
  if (!SUPPORTED_WINUSB_VID_PIDS.has(`${vid}:${pid}`)) return null
  return { driver, vid, pid }
}

/**
 * True when an acquisition/open error message indicates a missing Windows WinUSB
 * driver binding rather than a transient hardware failure.
 */
export function isMissingWinusbErrorMessage(message: string): boolean {
  const low = message.toLowerCase()
  return (
    low.includes('windows winusb driver') ||
    low.includes('incompatible driver is installed') ||
    low.includes('winusb driver may not be correctly installed')
  )
}

export function resolveWinusbHelperPath(isPackaged: boolean, resourcesPath: string, appPath: string): string {
  return isPackaged
    ? join(resourcesPath, 'native', 'edgewise-winusb.exe')
    : join(appPath, 'native', 'edgewise-winusb.exe')
}

export interface ExecResult {
  code: number
  stderr: string
}

export type ExecRunner = (
  file: string,
  args: string[],
  env: NodeJS.ProcessEnv
) => Promise<ExecResult>

const defaultExec: ExecRunner = (file, args, env) =>
  new Promise((resolve) => {
    execFile(file, args, { env, windowsHide: true, timeout: 180_000 }, (err, _stdout, stderr) => {
      if (!err) {
        resolve({ code: 0, stderr: String(stderr ?? '') })
        return
      }
      const rawCode = (err as NodeJS.ErrnoException & { code?: number | string }).code
      const code = typeof rawCode === 'number' ? rawCode : 1
      resolve({ code, stderr: String(stderr || err.message || '') })
    })
  })

export const ELEVATED_PS_SCRIPT = [
  "$statusArg = '\"' + ($env:EDGEWISE_WINUSB_STATUS -replace '\"', '\\\"') + '\"'",
  "$argList = @('--vid', $env:EDGEWISE_WINUSB_VID, '--pid', $env:EDGEWISE_WINUSB_PID, '--status-file', $statusArg)",
  'try {',
  '  $p = Start-Process -FilePath $env:EDGEWISE_WINUSB_HELPER -ArgumentList $argList -Verb RunAs -Wait -PassThru -WindowStyle Hidden',
  '  exit $p.ExitCode',
  '} catch [System.ComponentModel.Win32Exception] {',
  '  if ($_.Exception.NativeErrorCode -eq 1223) { exit 1223 }',
  '  Write-Error $_.Exception.Message',
  '  exit 1',
  '}'
].join('; ')

export interface RunWinUsbOptions {
  platform?: NodeJS.Platform
  helperPath: string
  helperExists?: (path: string) => boolean
  exec?: ExecRunner
  statusFilePath?: string
}

/**
 * Runs the bundled `edgewise-winusb.exe` helper with Windows UAC elevation
 * (`-Verb RunAs`) for a validated supported analyzer device id.
 */
export async function runElevatedWinusbInstall(
  deviceId: string,
  opts: RunWinUsbOptions
): Promise<WinUsbInstallResult> {
  const platform = opts.platform ?? process.platform
  if (platform !== 'win32') {
    return { status: 'unsupported', message: 'WinUSB driver installation is only needed on Windows.' }
  }

  const parsed = parseAnalyzerDeviceId(deviceId)
  if (!parsed) {
    return {
      status: 'unsupported',
      message: 'Refusing to modify USB drivers for an unsupported or non-analyzer device.'
    }
  }

  const checkExists = opts.helperExists ?? existsSync
  if (!checkExists(opts.helperPath)) {
    return {
      status: 'error',
      message: `Windows WinUSB helper was not found at ${opts.helperPath}. Reinstall Edgewise or build native binaries on Windows.`
    }
  }

  const statusFile =
    opts.statusFilePath ?? join(tmpdir(), `edgewise-winusb-${process.pid}-${randomBytes(6).toString('hex')}.json`)
  const runner = opts.exec ?? defaultExec

  try {
    const res = await runner(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-WindowStyle', 'Hidden', '-Command', ELEVATED_PS_SCRIPT],
      {
        ...process.env,
        EDGEWISE_WINUSB_HELPER: opts.helperPath,
        EDGEWISE_WINUSB_VID: parsed.vid,
        EDGEWISE_WINUSB_PID: parsed.pid,
        EDGEWISE_WINUSB_STATUS: statusFile
      }
    )

    if (res.code === 1223 || /canceled by the user/i.test(res.stderr)) {
      return { status: 'cancelled', message: 'USB driver installation was cancelled.' }
    }

    if (existsSync(statusFile)) {
      try {
        const raw = JSON.parse(readFileSync(statusFile, 'utf8')) as Partial<WinUsbInstallResult>
        if (raw.status && typeof raw.message === 'string') {
          return { status: raw.status, message: raw.message }
        }
      } catch {
        // Fall through to exit-code interpretation.
      }
    }

    if (res.code === 0) {
      return {
        status: 'installed',
        message: `Installed WinUSB driver for ${parsed.vid}:${parsed.pid}.`
      }
    }
    if (res.code === 5) {
      return { status: 'cancelled', message: 'USB driver installation was cancelled.' }
    }
    if (res.code === 4) {
      return {
        status: 'needs_admin',
        message: 'Administrator approval is required to install the Windows WinUSB driver.'
      }
    }
    if (res.code === 3) {
      return {
        status: 'not_found',
        message: `Analyzer ${parsed.vid}:${parsed.pid} is not connected. Plug it in and try again.`
      }
    }
    if (res.code === 2) {
      return {
        status: 'unsupported',
        message: `Refusing to modify USB driver for unsupported device ${parsed.vid}:${parsed.pid}.`
      }
    }
    return {
      status: 'error',
      message: res.stderr.trim() || `WinUSB driver installation failed (exit code ${res.code}).`
    }
  } finally {
    try {
      rmSync(statusFile, { force: true })
    } catch {}
  }
}
