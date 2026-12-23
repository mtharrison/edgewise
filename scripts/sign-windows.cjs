'use strict'

const { execFile: nodeExecFile } = require('node:child_process')

const DEFAULT_TIMESTAMP_URL = 'http://time.certum.pl/'
const DEFAULT_SITE = 'https://edgewiselogic.dev'
const SIGN_TIMEOUT_MS = 180_000

/**
 * Builds the `ssign` command and argument list without ever placing
 * Certum credentials (`CERTUM_EMAIL`, `CERTUM_OTP`, `CERTUM_TOKEN`,
 * `CERTUM_CARD`, `CERTUM_CERT_SERIAL`) on the command line.
 */
function buildSsignArgs(config, env = process.env) {
  const filePath = config && typeof config.path === 'string' ? config.path.trim() : ''
  if (!filePath) {
    throw new Error('Windows signing config is missing a non-empty file path')
  }

  const email = typeof env.CERTUM_EMAIL === 'string' ? env.CERTUM_EMAIL.trim() : ''
  if (!email) {
    throw new Error('CERTUM_EMAIL must be set for Certum SimplySign code signing')
  }

  const otp = typeof env.CERTUM_OTP === 'string' ? env.CERTUM_OTP.trim() : ''
  const token = typeof env.CERTUM_TOKEN === 'string' ? env.CERTUM_TOKEN.trim() : ''
  if (!otp && !token) {
    throw new Error('CERTUM_OTP or CERTUM_TOKEN must be set for Certum SimplySign code signing')
  }

  const timestampUrl =
    (typeof env.CERTUM_TIMESTAMP_URL === 'string' ? env.CERTUM_TIMESTAMP_URL.trim() : '') ||
    DEFAULT_TIMESTAMP_URL
  const bin = (typeof env.SSIGN_BIN === 'string' ? env.SSIGN_BIN.trim() : '') || 'ssign'

  const args = ['--timestamp-url', timestampUrl]
  if (config.name) args.push('-n', String(config.name))
  if (config.site) args.push('-u', String(config.site))
  args.push(filePath)

  return { bin, args }
}

function defaultExec(execImpl, bin, args, env) {
  return new Promise((resolve, reject) => {
    execImpl(bin, args, { env, windowsHide: true, timeout: SIGN_TIMEOUT_MS }, (err, stdout, stderr) => {
      if (err) {
        reject({ err, stdout: String(stdout ?? ''), stderr: String(stderr ?? '') })
        return
      }
      resolve({ stdout: String(stdout ?? ''), stderr: String(stderr ?? '') })
    })
  })
}

/**
 * Custom Windows code-signing hook for `electron-builder` (and direct CLI use).
 * Authenticode-signs PE binaries using `Le-Syl21/ssign` with a Certum SimplySign
 * cloud certificate.
 */
async function sign(config, opts = {}) {
  // electron-builder invokes custom sign hooks twice by default (sha1, then sha256).
  // Sign once with SHA-256 + RFC 3161 timestamp.
  if (config && config.hash && String(config.hash).toLowerCase() !== 'sha256') {
    return { skipped: true, reason: 'non-sha256' }
  }

  const env = opts.env ?? process.env
  const { bin, args } = buildSsignArgs(config, env)
  const execImpl = opts.execFile ?? nodeExecFile

  try {
    await defaultExec(execImpl, bin, args, env)
  } catch (failure) {
    const rawDetail =
      (failure && typeof failure.stderr === 'string' && failure.stderr.trim()) ||
      (failure && failure.err && failure.err.message) ||
      String(failure)
    throw new Error(`Failed to sign ${config.path}: ${rawDetail}`)
  }

  return { skipped: false, path: config.path }
}

sign.sign = sign
sign.default = sign
sign.buildSsignArgs = buildSsignArgs
sign.DEFAULT_TIMESTAMP_URL = DEFAULT_TIMESTAMP_URL

module.exports = sign

if (require.main === module) {
  const files = process.argv.slice(2).filter(Boolean)
  if (files.length === 0) {
    console.error('Usage: node scripts/sign-windows.cjs <file> [file...]')
    process.exit(1)
  }
  ;(async () => {
    for (const file of files) {
      await sign({ path: file, name: 'Edgewise', site: DEFAULT_SITE, hash: 'sha256' })
      console.log(`Signed ${file}`)
    }
  })().catch((err) => {
    console.error(err instanceof Error ? err.message : String(err))
    process.exit(1)
  })
}
