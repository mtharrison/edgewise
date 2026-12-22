import { mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import {
  ELEVATED_PS_SCRIPT,
  isMissingWinusbErrorMessage,
  parseAnalyzerDeviceId,
  resolveWinusbHelperPath,
  runElevatedWinusbInstall,
  SUPPORTED_WINUSB_VID_PIDS
} from './winusb'

describe('parseAnalyzerDeviceId', () => {
  it('accepts all supported FX2 and Saleae Logic 8 ids', () => {
    expect(parseAnalyzerDeviceId('fx2:0925:3881:1a2b')).toEqual({ driver: 'fx2', vid: '0925', pid: '3881' })
    expect(parseAnalyzerDeviceId('fx2:1D50:608D:9')).toEqual({ driver: 'fx2', vid: '1d50', pid: '608d' })
    expect(parseAnalyzerDeviceId('saleae:21a9:1004:deadbeef')).toEqual({ driver: 'saleae', vid: '21a9', pid: '1004' })
    expect(SUPPORTED_WINUSB_VID_PIDS.size).toBe(9)
  })

  it('rejects unknown VID:PIDs, demo, sigrok, and malformed ids', () => {
    expect(parseAnalyzerDeviceId('fx2:0403:6001:1')).toBeNull()
    expect(parseAnalyzerDeviceId('saleae:21a9:9999:1')).toBeNull()
    expect(parseAnalyzerDeviceId('demo')).toBeNull()
    expect(parseAnalyzerDeviceId('sigrok:fx2lafw:1.2')).toBeNull()
    expect(parseAnalyzerDeviceId('fx2:0925:3881')).toBeNull()
  })
})

describe('isMissingWinusbErrorMessage', () => {
  it('detects missing WinUSB driver messages', () => {
    expect(
      isMissingWinusbErrorMessage(
        'Saleae Logic (FX2 clone) needs the Windows WinUSB driver before Edgewise can capture from it.'
      )
    ).toBe(true)
    expect(isMissingWinusbErrorMessage('Claiming interface: incompatible driver is installed for this device')).toBe(true)
    expect(isMissingWinusbErrorMessage('Device disconnected')).toBe(false)
  })
})

describe('resolveWinusbHelperPath', () => {
  it('resolves packaged vs development helper paths', () => {
    expect(resolveWinusbHelperPath(true, '/res', '/app')).toContain(join('res', 'native', 'edgewise-winusb.exe'))
    expect(resolveWinusbHelperPath(false, '/res', '/app')).toContain(join('app', 'native', 'edgewise-winusb.exe'))
  })
})

describe('runElevatedWinusbInstall', () => {
  it('rejects non-Windows platforms and unknown VID:PIDs without spawning anything', async () => {
    const exec = vi.fn()
    const macRes = await runElevatedWinusbInstall('fx2:0925:3881:1', {
      platform: 'darwin',
      helperPath: 'C:\\edgewise\\native\\edgewise-winusb.exe',
      helperExists: () => true,
      exec
    })
    expect(macRes.status).toBe('unsupported')
    expect(exec).not.toHaveBeenCalled()

    const badDev = await runElevatedWinusbInstall('fx2:1234:5678:1', {
      platform: 'win32',
      helperPath: 'C:\\edgewise\\native\\edgewise-winusb.exe',
      helperExists: () => true,
      exec
    })
    expect(badDev.status).toBe('unsupported')
    expect(exec).not.toHaveBeenCalled()
  })

  it('parses structured status file from elevated helper (installed & already_installed no-op)', async () => {
    const statusPath = join(tmpdir(), `edgewise-winusb-ut-${process.pid}-1.json`)
    const exec = vi.fn(async (_file, _args, env) => {
      expect(env.EDGEWISE_WINUSB_VID).toBe('0925')
      expect(env.EDGEWISE_WINUSB_PID).toBe('3881')
      writeFileSync(
        env.EDGEWISE_WINUSB_STATUS!,
        JSON.stringify({ status: 'already_installed', message: 'Saleae Logic (FX2 clone) is already using WinUSB.' })
      )
      return { code: 0, stderr: '' }
    })

    const res = await runElevatedWinusbInstall('fx2:0925:3881:1', {
      platform: 'win32',
      helperPath: 'C:\\edgewise\\native\\edgewise-winusb.exe',
      helperExists: () => true,
      statusFilePath: statusPath,
      exec
    })

    expect(res).toEqual({
      status: 'already_installed',
      message: 'Saleae Logic (FX2 clone) is already using WinUSB.'
    })
  })

  it('maps Windows UAC cancellation (error 1223) cleanly to cancelled', async () => {
    const exec = vi.fn(async () => ({ code: 1223, stderr: '' }))
    const res = await runElevatedWinusbInstall('saleae:21a9:1004:1', {
      platform: 'win32',
      helperPath: 'C:\\edgewise\\native\\edgewise-winusb.exe',
      helperExists: () => true,
      exec
    })
    expect(res.status).toBe('cancelled')
  })

  it('quotes statusFilePath containing spaces for Windows PowerShell 5.1 Start-Process', async () => {
    const spacedDir = join(tmpdir(), `edgewise winusb space ${process.pid}`)
    mkdirSync(spacedDir, { recursive: true })
    const statusPath = join(spacedDir, 'status report.json')
    try {
      const exec = vi.fn(async (_file, args, env) => {
        const script = args[args.length - 1]
        expect(script).toBe(ELEVATED_PS_SCRIPT)
        expect(script).toContain("$statusArg = '\"' + ($env:EDGEWISE_WINUSB_STATUS -replace '\"', '\\\"') + '\"'")
        expect(script).toContain("'--status-file', $statusArg")
        expect(script).toContain('-WindowStyle Hidden')
        expect(env.EDGEWISE_WINUSB_STATUS).toBe(statusPath)
        writeFileSync(
          statusPath,
          JSON.stringify({ status: 'installed', message: 'Installed WinUSB driver for Saleae Logic (FX2 clone).' })
        )
        return { code: 0, stderr: '' }
      })

      const res = await runElevatedWinusbInstall('fx2:0925:3881:1', {
        platform: 'win32',
        helperPath: 'C:\\Program Files\\Edgewise\\resources\\native\\edgewise-winusb.exe',
        helperExists: () => true,
        statusFilePath: statusPath,
        exec
      })
      expect(res.status).toBe('installed')
    } finally {
      rmSync(spacedDir, { recursive: true, force: true })
    }
  })
})
