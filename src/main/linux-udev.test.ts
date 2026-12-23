import { join } from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import {
  installLinuxUdevRules,
  isLinuxUsbPermissionError,
  LINUX_UDEV_INSTALL_SHELL,
  manualUdevCommand,
  resolveUdevRulesPath
} from './linux-udev'

describe('isLinuxUsbPermissionError', () => {
  it('matches Linux USB/serial permission errors', () => {
    expect(isLinuxUsbPermissionError('Opening device: Permission denied (os error 13)')).toBe(true)
    expect(isLinuxUsbPermissionError('EACCES: cannot open /dev/bus/usb/001/004')).toBe(true)
    expect(isLinuxUsbPermissionError('Insufficient permissions to claim USB interface')).toBe(true)
    expect(isLinuxUsbPermissionError('Operation not permitted')).toBe(true)
    expect(isLinuxUsbPermissionError('Access denied while opening Pico port')).toBe(true)
  })

  it('ignores unrelated errors', () => {
    expect(isLinuxUsbPermissionError('Device disconnected')).toBe(false)
    expect(isLinuxUsbPermissionError('USB stalled after 512 samples')).toBe(false)
  })
})

describe('resolveUdevRulesPath', () => {
  it('resolves packaged vs development rule paths', () => {
    expect(resolveUdevRulesPath(true, '/res', '/app')).toContain(join('res', 'linux', '60-edgewise.rules'))
    expect(resolveUdevRulesPath(false, '/res', '/app')).toContain(join('app', 'build', 'linux', '60-edgewise.rules'))
  })
})

describe('installLinuxUdevRules', () => {
  const sampleRules = 'SUBSYSTEM=="usb", ATTR{idVendor}=="0925", ATTR{idProduct}=="3881", TAG+="uaccess"\n'

  it('rejects non-Linux platforms without spawning pkexec', async () => {
    const spawn = vi.fn()
    const res = await installLinuxUdevRules({
      platform: 'darwin',
      rulesPath: '/app/build/linux/60-edgewise.rules',
      readRules: () => sampleRules,
      spawn
    })
    expect(res.status).toBe('unsupported')
    expect(spawn).not.toHaveBeenCalled()
  })

  it('reads rules as the normal user and pipes exact contents into pkexec stdin', async () => {
    const spawn = vi.fn(async (file: string, args: string[], stdinData: string) => {
      expect(file).toBe('pkexec')
      expect(args).toEqual(['/bin/sh', '-c', LINUX_UDEV_INSTALL_SHELL])
      expect(stdinData).toBe(sampleRules)
      return { code: 0, stderr: '' }
    })

    const res = await installLinuxUdevRules({
      platform: 'linux',
      rulesPath: '/tmp/.mount_Edgewise/resources/linux/60-edgewise.rules',
      readRules: () => sampleRules,
      spawn
    })
    expect(res).toEqual({ status: 'installed', message: 'Linux USB permissions installed.' })
    expect(spawn).toHaveBeenCalledTimes(1)
  })

  it('returns cancelled when the user dismisses the Polkit dialog', async () => {
    const res = await installLinuxUdevRules({
      platform: 'linux',
      rulesPath: '/rules',
      readRules: () => sampleRules,
      spawn: vi.fn(async () => ({ code: 126, stderr: 'Error executing command as another user: Request dismissed' }))
    })
    expect(res.status).toBe('cancelled')
  })

  it('returns no_pkexec with a fallback command when pkexec is missing', async () => {
    const res = await installLinuxUdevRules({
      platform: 'linux',
      rulesPath: '/rules',
      readRules: () => sampleRules,
      spawn: vi.fn(async () => ({ code: null, stderr: '', errorCode: 'ENOENT', errorMessage: 'spawn pkexec ENOENT' }))
    })
    expect(res.status).toBe('no_pkexec')
    expect(res.fallbackCommand).toBe(manualUdevCommand())
  })

  it('returns error with stderr and fallback command on non-zero failure', async () => {
    const res = await installLinuxUdevRules({
      platform: 'linux',
      rulesPath: '/rules',
      readRules: () => sampleRules,
      spawn: vi.fn(async () => ({ code: 1, stderr: 'install: read-only file system' }))
    })
    expect(res).toEqual({
      status: 'error',
      message: 'install: read-only file system',
      fallbackCommand: manualUdevCommand()
    })
  })
})
