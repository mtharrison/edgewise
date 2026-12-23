import { spawn as nodeSpawn, type ChildProcess } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

export type LinuxUdevInstallStatus = 'installed' | 'cancelled' | 'no_pkexec' | 'unsupported' | 'error'

export interface LinuxUdevInstallResult {
  status: LinuxUdevInstallStatus
  message: string
  fallbackCommand?: string
}

export const LINUX_UDEV_DEST = '/etc/udev/rules.d/60-edgewise.rules'
export const LINUX_UDEV_INSTALL_SHELL =
  'install -m 0644 /dev/stdin /etc/udev/rules.d/60-edgewise.rules && udevadm control --reload-rules && udevadm trigger --subsystem-match=usb --subsystem-match=tty'

const RULES_URL = 'https://raw.githubusercontent.com/mtharrison/edgewise/main/build/linux/60-edgewise.rules'
const PKEXEC_TIMEOUT_MS = 120_000

export function isLinuxUsbPermissionError(message: string): boolean {
  const low = message.toLowerCase()
  return (
    low.includes('permission denied') ||
    low.includes('eacces') ||
    low.includes('insufficient permissions') ||
    low.includes('operation not permitted') ||
    low.includes('access denied')
  )
}

export function resolveUdevRulesPath(isPackaged: boolean, resourcesPath: string, appPath: string): string {
  return isPackaged
    ? join(resourcesPath, 'linux', '60-edgewise.rules')
    : join(appPath, 'build', 'linux', '60-edgewise.rules')
}

export function manualUdevCommand(): string {
  return (
    `curl -fsSL ${RULES_URL} | sudo tee ${LINUX_UDEV_DEST} && ` +
    'sudo udevadm control --reload-rules && sudo udevadm trigger'
  )
}

export interface SpawnResult {
  code: number | null
  stderr: string
  errorCode?: string
  errorMessage?: string
}

export type SpawnRunner = (file: string, args: string[], stdinData: string) => Promise<SpawnResult>

const defaultSpawn: SpawnRunner = (file, args, stdinData) =>
  new Promise((resolve) => {
    let settled = false
    const finish = (res: SpawnResult) => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      resolve(res)
    }

    let child: ChildProcess
    try {
      child = nodeSpawn(file, args, { stdio: ['pipe', 'ignore', 'pipe'] })
    } catch (e) {
      const err = e as NodeJS.ErrnoException
      finish({ code: null, stderr: '', errorCode: err.code, errorMessage: err.message })
      return
    }

    let stderr = ''
    child.stderr?.setEncoding('utf8')
    child.stderr?.on('data', (chunk: string) => {
      stderr += chunk
    })

    const timer = setTimeout(() => {
      child.kill('SIGTERM')
      finish({ code: null, stderr: stderr || 'Timed out waiting for administrator approval.' })
    }, PKEXEC_TIMEOUT_MS)

    child.on('error', (err: NodeJS.ErrnoException) => {
      finish({ code: null, stderr, errorCode: err.code, errorMessage: err.message })
    })

    child.on('close', (code) => {
      finish({ code, stderr })
    })

    child.stdin?.on('error', () => {
      // Child exited before consuming stdin; close handler reports the exit code.
    })
    child.stdin?.end(stdinData, 'utf8')
  })

export interface InstallLinuxUdevOptions {
  platform?: NodeJS.Platform
  rulesPath: string
  readRules?: (path: string) => string
  spawn?: SpawnRunner
}

/**
 * Installs Edgewise's udev rule to `/etc/udev/rules.d/60-edgewise.rules` via `pkexec`
 * and reloads/triggers udev rules so non-root users can open USB analyzers immediately.
 *
 * The rules file is read as the normal user and piped over stdin because root cannot
 * traverse a user-owned AppImage FUSE mount (`/tmp/.mount_*`).
 */
export async function installLinuxUdevRules(opts: InstallLinuxUdevOptions): Promise<LinuxUdevInstallResult> {
  const platform = opts.platform ?? process.platform
  if (platform !== 'linux') {
    return { status: 'unsupported', message: 'Linux udev setup is only needed on Linux.' }
  }

  const readRules = opts.readRules ?? ((p: string) => readFileSync(p, 'utf8'))
  let rulesContent: string
  try {
    rulesContent = readRules(opts.rulesPath)
  } catch (e) {
    return {
      status: 'error',
      message: `Could not read bundled udev rules at ${opts.rulesPath}: ${String((e as Error).message ?? e)}`,
      fallbackCommand: manualUdevCommand()
    }
  }
  if (!rulesContent.trim()) {
    return {
      status: 'error',
      message: `Bundled udev rules file at ${opts.rulesPath} is empty.`,
      fallbackCommand: manualUdevCommand()
    }
  }

  const runner = opts.spawn ?? defaultSpawn
  const res = await runner('pkexec', ['/bin/sh', '-c', LINUX_UDEV_INSTALL_SHELL], rulesContent)

  if (res.errorCode === 'ENOENT') {
    return {
      status: 'no_pkexec',
      message: 'Polkit (pkexec) is not available on this system. Run the setup command in a terminal, then click Rescan.',
      fallbackCommand: manualUdevCommand()
    }
  }
  if (res.errorCode || res.errorMessage) {
    return {
      status: 'error',
      message: res.errorMessage || 'Failed to launch pkexec.',
      fallbackCommand: manualUdevCommand()
    }
  }
  if (res.code === 0) {
    return { status: 'installed', message: 'Linux USB permissions installed.' }
  }
  if (res.code === 126 || (res.code === 127 && /dismissed|not authorized|cancel/i.test(res.stderr))) {
    return { status: 'cancelled', message: 'USB permission setup was cancelled.' }
  }

  return {
    status: 'error',
    message: res.stderr.trim() || 'Failed to install Linux udev rules.',
    fallbackCommand: manualUdevCommand()
  }
}
