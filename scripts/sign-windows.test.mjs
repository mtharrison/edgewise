import { createRequire } from 'node:module'
import { describe, expect, it, vi } from 'vitest'

const require = createRequire(import.meta.url)
const signWindows = require('./sign-windows.cjs')
const { buildSsignArgs, DEFAULT_TIMESTAMP_URL, sign } = signWindows

describe('buildSsignArgs', () => {
  it('builds args with timestamp, name, site, and file while keeping credentials out of argv', () => {
    const env = {
      CERTUM_EMAIL: 'dev@example.com',
      CERTUM_OTP: 'JBSWY3DPEHPK3PXP',
      CERTUM_CARD: '1234567890',
      CERTUM_CERT_SERIAL: 'DEADBEEF'
    }
    const { bin, args } = buildSsignArgs(
      { path: 'dist/win-unpacked/Edgewise.exe', name: 'Edgewise', site: 'https://edgewiselogic.dev' },
      env
    )

    expect(bin).toBe('ssign')
    expect(args).toEqual([
      '--timestamp-url',
      DEFAULT_TIMESTAMP_URL,
      '-n',
      'Edgewise',
      '-u',
      'https://edgewiselogic.dev',
      'dist/win-unpacked/Edgewise.exe'
    ])
    const joined = args.join(' ')
    expect(joined).not.toContain(env.CERTUM_EMAIL)
    expect(joined).not.toContain(env.CERTUM_OTP)
    expect(joined).not.toContain(env.CERTUM_CARD)
    expect(joined).not.toContain(env.CERTUM_CERT_SERIAL)
  })

  it('respects custom SSIGN_BIN and CERTUM_TIMESTAMP_URL', () => {
    const { bin, args } = buildSsignArgs(
      { path: 'target/release/edgewise.exe' },
      {
        CERTUM_EMAIL: 'dev@example.com',
        CERTUM_TOKEN: '123456',
        SSIGN_BIN: 'C:\\temp\\ssign.exe',
        CERTUM_TIMESTAMP_URL: 'https://timestamp.example.test/'
      }
    )

    expect(bin).toBe('C:\\temp\\ssign.exe')
    expect(args).toEqual([
      '--timestamp-url',
      'https://timestamp.example.test/',
      'target/release/edgewise.exe'
    ])
  })

  it('throws clear errors when required config or env vars are missing', () => {
    expect(() => buildSsignArgs({ path: '' }, { CERTUM_EMAIL: 'a@b.com', CERTUM_OTP: 'SEED' })).toThrow(/file path/i)
    expect(() => buildSsignArgs({ path: 'app.exe' }, { CERTUM_OTP: 'SEED' })).toThrow(/CERTUM_EMAIL/)
    expect(() => buildSsignArgs({ path: 'app.exe' }, { CERTUM_EMAIL: 'a@b.com' })).toThrow(/CERTUM_OTP or CERTUM_TOKEN/)
  })
})

describe('sign', () => {
  it('skips non-sha256 passes without invoking ssign', async () => {
    const execFile = vi.fn()
    const res = await sign(
      { path: 'app.exe', hash: 'sha1' },
      { env: { CERTUM_EMAIL: 'a@b.com', CERTUM_OTP: 'SEED' }, execFile }
    )

    expect(res).toEqual({ skipped: true, reason: 'non-sha256' })
    expect(execFile).not.toHaveBeenCalled()
  })

  it('invokes ssign for sha256 and when hash is omitted', async () => {
    const env = { CERTUM_EMAIL: 'a@b.com', CERTUM_OTP: 'SEED', SSIGN_BIN: '/opt/ssign' }
    const execFile = vi.fn((_bin, _args, _opts, cb) => cb(null, '', ''))

    const r1 = await sign({ path: 'a.exe', name: 'Edgewise', hash: 'sha256' }, { env, execFile })
    const r2 = await sign({ path: 'b.exe' }, { env, execFile })

    expect(r1).toEqual({ skipped: false, path: 'a.exe' })
    expect(r2).toEqual({ skipped: false, path: 'b.exe' })
    expect(execFile).toHaveBeenCalledTimes(2)
    expect(execFile.mock.calls[0][0]).toBe('/opt/ssign')
    expect(execFile.mock.calls[0][2]).toMatchObject({ env, windowsHide: true })
  })

  it('surfaces ssign failures loudly with file path and stderr', async () => {
    const env = { CERTUM_EMAIL: 'a@b.com', CERTUM_OTP: 'SEED' }
    const execFile = vi.fn((_bin, _args, _opts, cb) => cb(new Error('exit 1'), '', 'invalid OTP code'))

    await expect(sign({ path: 'dist/Edgewise.exe', hash: 'sha256' }, { env, execFile })).rejects.toThrow(
      'Failed to sign dist/Edgewise.exe: invalid OTP code'
    )
  })
})
