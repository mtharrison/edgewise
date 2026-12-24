#!/usr/bin/env node
/**
 * Differential verification harness for Edgewise's Sigrok protocol decoder host
 * against upstream `sigrok-dumps-0.1.0` (76 `.sr` files / 77 decoder runs) and
 * `sigrok-cli` using the bundled `sigrok-decoders/decoders` directory.
 *
 * Usage:
 *   node scripts/verify-sigrok-dumps.mjs [--dumps-dir <dir>] [--decoders-dir <dir>]
 *                                        [--sigrok-cli <bin>] [--filter <substr>]
 *                                        [--native] [--native-only] [--json <report.json>]
 */
import { execFileSync, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, join, resolve } from 'node:path'
import { createInterface } from 'node:readline'
import { fileURLToPath } from 'node:url'
import { SigrokHost } from '../src/main/sigrok-host.ts'

const __dirname = dirname(fileURLToPath(import.meta.url))
const REPO_ROOT = resolve(__dirname, '..')
const require = createRequire(import.meta.url)

const DUMPS_VERSION = '0.1.0'
const DUMPS_URL = `https://sigrok.org/download/source/sigrok-dumps/sigrok-dumps-${DUMPS_VERSION}.tar.gz`
const DUMPS_SHA256 = '4d46c356abe8f369f967aae92c662a05aa80240a552cce438c23ad2f75ece33d'

/**
 * Complete manifest of all 76 `.sr` files / 77 decoder runs in sigrok-dumps-0.1.0.
 * `samplerate` overrides `.sr` archives that omit samplerate metadata per their README.
 */
const MANIFEST = [
  // dcf77 (6)
  { rel: 'dcf77/pollin_dcf1_module/dcf77_120s.sr', pArg: 'dcf77:data=DATA' },
  { rel: 'dcf77/pollin_dcf1_module/dcf77_1800s.sr', pArg: 'dcf77:data=DATA' },
  { rel: 'dcf77/pollin_dcf1_module/dcf77_20s.sr', pArg: 'dcf77:data=DATA' },
  { rel: 'dcf77/pollin_dcf1_module/dcf77_480s.sr', pArg: 'dcf77:data=DATA' },
  { rel: 'dcf77/pollin_dcf1_module/dcf77_480s_interrupted.sr', pArg: 'dcf77:data=DATA' },
  { rel: 'dcf77/pollin_dcf1_module/dcf77_480s_pon_interrupted.sr', pArg: 'dcf77:data=DATA' },

  // i2c (26)
  { rel: 'i2c/a2_dummy_write/a2_dummy_write.sr', pArg: 'i2c:scl=SCL:sda=SDA' },
  { rel: 'i2c/edid/samsung_le46b620r3p.sr', pArg: 'i2c:scl=sda:sda=scl,i2cfilter:address=80,edid' },
  { rel: 'i2c/edid/samsung_syncmaster203b.sr', pArg: 'i2c:scl=scl:sda=sda,i2cfilter:address=80,edid' },
  { rel: 'i2c/edid/samsung_syncmaster245b.sr', pArg: 'i2c:scl=sda:sda=scl,i2cfilter:address=80,edid' },
  { rel: 'i2c/gigabyte_6vle-vxl_i2c/gigabyte_6vle_vxl_i2c.sr', pArg: 'i2c:scl=0:sda=3' },
  { rel: 'i2c/melexis_mlx90614/melexis_mlx90614_3600s_24deg.sr', pArg: 'i2c:scl=5:sda=7,mlx90614' },
  { rel: 'i2c/melexis_mlx90614/melexis_mlx90614_5s_24deg.sr', pArg: 'i2c:scl=5:sda=7,mlx90614' },
  { rel: 'i2c/melexis_mlx90614/melexis_mlx90614_60s_26deg_34deg.sr', pArg: 'i2c:scl=5:sda=7,mlx90614' },
  { rel: 'i2c/rtc_epson_8564je/rtc_epson_8564je.sr', pArg: 'i2c:scl=SCL:sda=SDA,rtc8564' },
  { rel: 'i2c/trekstor_ebr30_a/trekstor_ebr30_a_i2c_0x15.sr', pArg: 'i2c:scl=SCL:sda=SDA,i2cfilter:address=21,mxc6225xu' },
  { rel: 'i2c/trekstor_ebr30_a/trekstor_ebr30_a_i2c_120s.sr', pArg: 'i2c:scl=SCL:sda=SDA,i2cfilter:address=21,mxc6225xu' },
  { rel: 'i2c/trekstor_ebr30_a/trekstor_ebr30_a_i2c_30s.sr', pArg: 'i2c:scl=SCL:sda=SDA,i2cfilter:address=21,mxc6225xu' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_data_bottom.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_data_button_c.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_data_button_z.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_data_idle.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_data_left.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_data_right.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_data_top.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_init.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_init_reg_3xdata.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_orientation_horizontal_left.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_orientation_horizontal_right.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_orientation_vertical_bottom.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_orientation_vertical_top.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },
  { rel: 'i2c/wii_nunchuk/wii_nunchuk_set_reg.sr', pArg: 'i2c:scl=SCL:sda=SDA,nunchuk' },

  // i2s (1)
  { rel: 'i2s/2ch-16bit-16khz/2ch-16bit-16khz.sr', pArg: 'i2s:sck=CLOCK:ws=FRAME:sd=DATA', samplerate: 16_000_000 },

  // jtag (17)
  { rel: 'jtag/glyn_tonga2/glyn_tonga2_idle.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST:rtck=RTCK' },
  { rel: 'jtag/glyn_tonga2/glyn_tonga2_init.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST:rtck=RTCK' },
  { rel: 'jtag/glyn_tonga2/glyn_tonga2_irscan_drscan.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST:rtck=RTCK' },
  { rel: 'jtag/glyn_tonga2/glyn_tonga2_reset.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST:rtck=RTCK' },
  { rel: 'jtag/keil_mcb2140/keil_mcb2140_idle.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST:rtck=RTCK' },
  { rel: 'jtag/keil_mcb2140/keil_mcb2140_init.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST:rtck=RTCK' },
  { rel: 'jtag/keil_mcb2140/keil_mcb2140_irscan_drscan.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST:rtck=RTCK' },
  { rel: 'jtag/keil_mcb2140/keil_mcb2140_reset.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST:rtck=RTCK' },
  { rel: 'jtag/olimex_stm32-h103/olimex_stm32-h103_cmd_reg_10s.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST,jtag_stm32' },
  { rel: 'jtag/olimex_stm32-h103/olimex_stm32-h103_cmd_reset_10s.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST,jtag_stm32' },
  { rel: 'jtag/olimex_stm32-h103/olimex_stm32-h103_cmd_stm32f1x_mdw_10s.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST,jtag_stm32' },
  { rel: 'jtag/olimex_stm32-h103/olimex_stm32-h103_cmd_stm32f1x_options_read_0_10s.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST,jtag_stm32' },
  { rel: 'jtag/olimex_stm32-h103/olimex_stm32-h103_flash_fancyblink.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST,jtag_stm32' },
  { rel: 'jtag/olimex_stm32-h103/olimex_stm32-h103_idle.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST,jtag_stm32' },
  { rel: 'jtag/olimex_stm32-h103/olimex_stm32-h103_init_10s.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST,jtag_stm32' },
  { rel: 'jtag/olimex_stm32-h103/olimex_stm32-h103_init_reset_init_10s.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST,jtag_stm32' },
  { rel: 'jtag/olimex_stm32-h103/olimex_stm32-h103_irscan_drscan.sr', pArg: 'jtag:trst=TRST:tdi=TDI:tms=TMS:tck=TCK:tdo=TDO:srst=RST,jtag_stm32' },

  // mouse_sensors (1)
  { rel: 'mouse_sensors/avago_adns_2051/avago_adns_2051.sr', pArg: 'spi:clk=7:mosi=6:cpol=1:cpha=1,adns5020', samplerate: 4_000_000 },

  // spi (4)
  { rel: 'spi/mx25l1605d/mx25l1605d_erase.sr', pArg: 'spi:cs=CS#:miso=MISO:clk=SCLK:mosi=MOSI,spiflash:chip=macronix_mx25l1605d' },
  { rel: 'spi/mx25l1605d/mx25l1605d_probe.sr', pArg: 'spi:cs=CS#:miso=MISO:clk=SCLK:mosi=MOSI,spiflash:chip=macronix_mx25l1605d' },
  { rel: 'spi/mx25l1605d/mx25l1605d_read.sr', pArg: 'spi:cs=CS#:miso=MISO:clk=SCLK:mosi=MOSI,spiflash:chip=macronix_mx25l1605d' },
  { rel: 'spi/mx25l1605d/mx25l1605d_write.sr', pArg: 'spi:cs=CS#:miso=MISO:clk=SCLK:mosi=MOSI,spiflash:chip=macronix_mx25l1605d' },

  // uart (19)
  { rel: 'uart/hello_world/7e1/hello_world_7e1_115200.sr', pArg: 'uart:tx=TX:baudrate=115200:data_bits=7:parity=even:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/7o1/hello_world_7o1_115200.sr', pArg: 'uart:tx=TX:baudrate=115200:data_bits=7:parity=odd:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/8e1/hello_world_8e1_115200.sr', pArg: 'uart:tx=TX:baudrate=115200:data_bits=8:parity=even:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/8n1/hello_world_8n1_115200.sr', pArg: 'uart:tx=TX:baudrate=115200:data_bits=8:parity=none:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/8n1/hello_world_8n1_1200.sr', pArg: 'uart:tx=TX:baudrate=1200:data_bits=8:parity=none:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/8n1/hello_world_8n1_19200.sr', pArg: 'uart:tx=TX:baudrate=19200:data_bits=8:parity=none:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/8n1/hello_world_8n1_230400.sr', pArg: 'uart:tx=TX:baudrate=230400:data_bits=8:parity=none:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/8n1/hello_world_8n1_2400.sr', pArg: 'uart:tx=TX:baudrate=2400:data_bits=8:parity=none:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/8n1/hello_world_8n1_38400.sr', pArg: 'uart:tx=TX:baudrate=38400:data_bits=8:parity=none:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/8n1/hello_world_8n1_460800.sr', pArg: 'uart:tx=TX:baudrate=460800:data_bits=8:parity=none:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/8n1/hello_world_8n1_4800.sr', pArg: 'uart:tx=TX:baudrate=4800:data_bits=8:parity=none:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/8n1/hello_world_8n1_57600.sr', pArg: 'uart:tx=TX:baudrate=57600:data_bits=8:parity=none:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/8n1/hello_world_8n1_921600.sr', pArg: 'uart:tx=TX:baudrate=921600:data_bits=8:parity=none:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/8n1/hello_world_8n1_9600.sr', pArg: 'uart:tx=TX:baudrate=9600:data_bits=8:parity=none:stop_bits=1.0:format=ascii' },
  { rel: 'uart/hello_world/8o1/hello_world_8o1_115200.sr', pArg: 'uart:tx=TX:baudrate=115200:data_bits=8:parity=odd:stop_bits=1.0:format=ascii' },
  { rel: 'uart/panasonic_pan1321/panasonic_pan1321_error.sr', pArg: 'uart:tx=TX:rx=RX:baudrate=115200:data_bits=8:parity=none:stop_bits=1.0:format=ascii,pan1321' },
  { rel: 'uart/panasonic_pan1321/panasonic_pan1321_init.sr', pArg: 'uart:tx=TX:rx=RX:baudrate=115200:data_bits=8:parity=none:stop_bits=1.0:format=ascii,pan1321' },
  { rel: 'uart/panasonic_pan1321/panasonic_pan1321_init_triggered.sr', pArg: 'uart:tx=TX:rx=RX:baudrate=115200:data_bits=8:parity=none:stop_bits=1.0:format=ascii,pan1321' },
  { rel: 'uart/trekstor_ebr30_a/trekstor_ebr30_a_uart.sr', pArg: 'uart:tx=TX:baudrate=115200:data_bits=8:parity=none:stop_bits=1.0:format=ascii' },

  // usb (2 files, 3 runs)
  { rel: 'usb/hid/lisa_m_usbhid/lisa_m_usb_spi.sr', pArg: 'spi:cs=SPI_NCS:clk=SPI_SCK:mosi=SPI_MOSI:miso=SPI_MISO' },
  { rel: 'usb/hid/lisa_m_usbhid/lisa_m_usb_spi.sr', pArg: 'usb_signalling:dp=USB_DP:dm=USB_DM:signalling=full-speed,usb_packet:signalling=full-speed,usb_request' },
  { rel: 'usb/hid/olimex_stm32-h103_usb_hid/olimex_stm32-h103_usb_hid.sr', pArg: 'usb_signalling:dp=DP:dm=DM:signalling=full-speed,usb_packet:signalling=full-speed,usb_request' }
]

function parseArgs(argv) {
  const opts = {
    dumpsDir: null,
    decodersDir: join(REPO_ROOT, 'sigrok-decoders', 'decoders'),
    sigrokCli: 'sigrok-cli',
    filter: null,
    native: false,
    nativeOnly: false,
    jsonOut: null
  }
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i]
    if (a === '--dumps-dir') opts.dumpsDir = resolve(argv[++i])
    else if (a === '--decoders-dir') opts.decodersDir = resolve(argv[++i])
    else if (a === '--sigrok-cli') opts.sigrokCli = argv[++i]
    else if (a === '--filter') opts.filter = argv[++i]
    else if (a === '--native') opts.native = true
    else if (a === '--native-only') opts.nativeOnly = true
    else if (a === '--json') opts.jsonOut = resolve(argv[++i])
    else if (a === '--help' || a === '-h') {
      console.log(
        'Usage: node scripts/verify-sigrok-dumps.mjs [--dumps-dir <dir>] [--decoders-dir <dir>] [--sigrok-cli <bin>] [--filter <substr>] [--native] [--native-only] [--json <file>]'
      )
      process.exit(0)
    } else {
      throw new Error(`Unknown argument: ${a}`)
    }
  }
  return opts
}

async function ensureDumpsDir(explicitDir) {
  if (explicitDir) {
    if (!existsSync(explicitDir)) {
      throw new Error(`--dumps-dir does not exist: ${explicitDir}`)
    }
    return explicitDir
  }
  const cacheDir = join(REPO_ROOT, '.cache', `sigrok-dumps-${DUMPS_VERSION}`)
  const stampFile = join(cacheDir, '.stamp')
  const expectedStamp = `${DUMPS_VERSION} ${DUMPS_SHA256}\n`
  if (existsSync(stampFile) && readFileSync(stampFile, 'utf8') === expectedStamp) {
    return cacheDir
  }
  console.log(`Downloading ${DUMPS_URL} ...`)
  const res = await fetch(DUMPS_URL)
  if (!res.ok) throw new Error(`Failed to fetch ${DUMPS_URL}: HTTP ${res.status}`)
  const data = Buffer.from(await res.arrayBuffer())
  const actual = createHash('sha256').update(data).digest('hex')
  if (actual !== DUMPS_SHA256) {
    throw new Error(`SHA-256 mismatch for sigrok-dumps-${DUMPS_VERSION}: got ${actual}, expected ${DUMPS_SHA256}`)
  }
  rmSync(cacheDir, { recursive: true, force: true })
  mkdirSync(cacheDir, { recursive: true })
  const tgzPath = join(cacheDir, `sigrok-dumps-${DUMPS_VERSION}.tar.gz`)
  writeFileSync(tgzPath, data)
  execFileSync('tar', ['-xzf', tgzPath, '--strip-components=1', '-C', cacheDir], { stdio: 'inherit' })
  writeFileSync(stampFile, expectedStamp)
  return cacheDir
}

function resolveSigrokCli(bin) {
  const candidates = [bin, '/opt/homebrew/bin/sigrok-cli', '/usr/local/bin/sigrok-cli', '/usr/bin/sigrok-cli']
  for (const c of candidates) {
    try {
      execFileSync(c, ['-V'], { stdio: 'ignore' })
      return c
    } catch {}
  }
  throw new Error(`sigrok-cli not found (tried: ${candidates.join(', ')})`)
}

/** Parse `-P` argument into [{ decoderId, params: [[k, v], ...] }]. */
function parsePArg(pArg) {
  return pArg.split(',').map((part) => {
    const tokens = part.split(':')
    const decoderId = tokens[0]
    const params = []
    for (let i = 1; i < tokens.length; i++) {
      const eq = tokens[i].indexOf('=')
      if (eq > 0) params.push([tokens[i].slice(0, eq), tokens[i].slice(eq + 1)])
    }
    return { decoderId, params }
  })
}

/** Build tid -> rowIndex mapping for a decoder from `sigrok-cli -P <id> --show`. */
const rowMapCache = new Map()
function getSigrokTidToRowMap(sigrokCli, decodersDir, decoderId) {
  if (rowMapCache.has(decoderId)) return rowMapCache.get(decoderId)
  const out = execFileSync(sigrokCli, ['-P', decoderId, '--show'], {
    encoding: 'utf8',
    env: { ...process.env, SIGROKDECODE_DIR: decodersDir }
  })
  const lines = out.split(/\r?\n/)
  const annClasses = [] // [{ id, desc }]
  const annRows = [] // [{ id, desc }]
  let section = null
  for (const line of lines) {
    if (line.startsWith('Annotation classes:')) {
      section = 'classes'
      continue
    }
    if (line.startsWith('Annotation rows:')) {
      section = 'rows'
      continue
    }
    if (/^[A-Z][A-Za-z0-9 ]+:$/.test(line)) {
      section = null
      continue
    }
    if (section === 'classes' && line.startsWith('- ')) {
      const rest = line.slice(2)
      const colon = rest.indexOf(': ')
      if (colon > 0) annClasses.push({ id: rest.slice(0, colon), desc: rest.slice(colon + 2) })
    } else if (section === 'rows' && line.startsWith('- ')) {
      const m = /^- ([^\s(]+)\s+\((.+)\):/.exec(line)
      if (m) annRows.push({ id: m[1], desc: m[2] })
    }
  }

  const map = new Map()
  if (annRows.length > 0) {
    annRows.forEach((r, idx) => {
      map.set(r.desc, idx)
      map.set(r.id, idx)
    })
  } else {
    annClasses.forEach((c, idx) => {
      map.set(c.id, idx)
      map.set(c.desc, idx)
    })
  }
  rowMapCache.set(decoderId, map)
  return map
}

/** Stream `sigrok-cli` `--protocol-decoder-samplenum` and `--protocol-decoder-jsontrace` in parallel. */
async function runSigrokCli(sigrokCli, decodersDir, srPath, pArg) {
  const env = { ...process.env, SIGROKDECODE_DIR: decodersDir }

  const runSamplenum = () =>
    new Promise((resolvePromise, rejectPromise) => {
      const child = spawn(sigrokCli, ['-i', srPath, '-P', pArg, '--protocol-decoder-samplenum'], {
        env,
        stdio: ['ignore', 'pipe', 'pipe']
      })
      const items = []
      let stderr = ''
      child.stderr.on('data', (d) => {
        stderr += d.toString('utf8')
      })
      const rl = createInterface({ input: child.stdout, crlfDelay: Infinity })
      rl.on('line', (line) => {
        const m = /^(\d+)-(\d+)\s+([A-Za-z0-9_]+-\d+):\s?(.*)$/.exec(line)
        if (m) {
          const pdId = m[3].replace(/-\d+$/, '')
          items.push({ start: Number(m[1]), end: Number(m[2]), pdId, text: m[4] })
        } else if (items.length > 0) {
          // Multi-line annotation text continuation (e.g. mxc6225xu).
          items[items.length - 1].text += '\n' + line
        }
      })
      child.on('error', rejectPromise)
      child.on('close', (code) => {
        if (code !== 0) rejectPromise(new Error(`sigrok-cli samplenum exited ${code}: ${stderr.trim()}`))
        else resolvePromise(items)
      })
    })

  const runJsontrace = () =>
    new Promise((resolvePromise, rejectPromise) => {
      const child = spawn(sigrokCli, ['-i', srPath, '-P', pArg, '--protocol-decoder-jsontrace'], {
        env,
        stdio: ['ignore', 'pipe', 'pipe']
      })
      const items = []
      let stderr = ''
      let pendingB = null
      child.stderr.on('data', (d) => {
        stderr += d.toString('utf8')
      })
      const flushB = (buf) => {
        // sigrok-cli 0.7.2 formats jsontrace via raw printf (unescaped quotes/newlines in name, raw `inf` ts).
        const m = /^\{"ph": "B", "ts": [^,]+, "pid": "([^"]+)", "tid": "([^"]+)", "name": "([\s\S]*)"\},?$/.exec(buf)
        if (!m) return
        const pdId = m[1].replace(/-\d+$/, '')
        items.push({ pdId, tid: m[2], text: m[3] })
      }
      const rl = createInterface({ input: child.stdout, crlfDelay: Infinity })
      rl.on('line', (line) => {
        if (pendingB !== null) {
          pendingB += '\n' + line
          if (pendingB.endsWith('"},') || pendingB.endsWith('"}')) {
            flushB(pendingB)
            pendingB = null
          }
          return
        }
        if (!line.startsWith('{"ph": "B"')) return
        if (line.endsWith('"},') || line.endsWith('"}')) {
          flushB(line)
        } else {
          pendingB = line
        }
      })
      child.on('error', rejectPromise)
      child.on('close', (code) => {
        if (code !== 0) rejectPromise(new Error(`sigrok-cli jsontrace exited ${code}: ${stderr.trim()}`))
        else resolvePromise(items)
      })
    })

  const [samplenum, jsontrace] = await Promise.all([runSamplenum(), runJsontrace()])
  if (samplenum.length !== jsontrace.length) {
    throw new Error(
      `sigrok-cli internal mismatch: samplenum=${samplenum.length} vs jsontrace=${jsontrace.length}`
    )
  }

  // Group by decoderId -> rowIdx -> [{start, end, row, text}]
  const byDecoder = new Map()
  for (let i = 0; i < samplenum.length; i++) {
    const s = samplenum[i]
    const j = jsontrace[i]
    if (s.pdId !== j.pdId || s.text !== j.text) {
      throw new Error(
        `sigrok-cli alignment mismatch at #${i}: samplenum=(${s.pdId},${s.text}) vs jsontrace=(${j.pdId},${j.text})`
      )
    }
    const tidMap = getSigrokTidToRowMap(sigrokCli, decodersDir, s.pdId)
    const rowIdx = tidMap.get(j.tid)
    if (rowIdx === undefined) {
      throw new Error(`Unknown jsontrace tid "${j.tid}" for decoder "${s.pdId}"`)
    }
    let rows = byDecoder.get(s.pdId)
    if (!rows) {
      rows = []
      byDecoder.set(s.pdId, rows)
    }
    while (rows.length <= rowIdx) rows.push([])
    rows[rowIdx].push({ start: s.start, end: s.end, row: rowIdx, text: s.text })
  }

  // Stable-sort each row by (start, end) to match Engine::set_external_annotations ordering.
  for (const rows of byDecoder.values()) {
    for (const r of rows) {
      r.sort((a, b) => a.start - b.start || a.end - b.end)
    }
  }
  return { byDecoder, total: samplenum.length }
}

/** Read all stored annotations for a decoder instance back out of Rust `Engine`. */
function readAllEngineAnnotations(engine, instId, rowCount) {
  const rows = []
  for (let r = 0; r < rowCount; r++) {
    const rowItems = []
    let offset = 0
    const pageSize = 100_000
    while (true) {
      const page = engine.annotationPage(instId, r, offset, pageSize)
      for (const item of page.items) {
        rowItems.push({ start: item.start, end: item.end, row: r, text: item.text })
      }
      offset += page.items.length
      if (offset >= page.total || page.items.length === 0) break
    }
    rows.push(rowItems)
  }
  return rows
}

function diffDecoderRows(expectedRows, actualRows) {
  const maxRows = Math.max(expectedRows.length, actualRows.length)
  let totalDiffs = 0
  const samples = []
  for (let r = 0; r < maxRows; r++) {
    const exp = expectedRows[r] ?? []
    const act = actualRows[r] ?? []
    const len = Math.max(exp.length, act.length)
    for (let i = 0; i < len; i++) {
      const e = exp[i]
      const a = act[i]
      if (!e || !a || e.start !== a.start || e.end !== a.end || e.row !== a.row || e.text !== a.text) {
        totalDiffs++
        if (samples.length < 5) {
          samples.push({
            row: r,
            index: i,
            expected: e ?? null,
            actual: a ?? null
          })
        }
      }
    }
  }
  return { totalDiffs, samples }
}

function makeEngineProxy(engine, samplerateOverride) {
  if (!samplerateOverride) return engine
  return new Proxy(engine, {
    get(target, prop, receiver) {
      if (prop === 'extractTransitions') {
        return (mask, maxTransitions) => {
          const s = target.extractTransitions(mask, maxTransitions)
          return { ...s, samplerate: samplerateOverride }
        }
      }
      if (prop === 'decoderFramesJson') {
        return (id) => {
          const parsed = JSON.parse(target.decoderFramesJson(id))
          parsed.samplerate = samplerateOverride
          return JSON.stringify(parsed)
        }
      }
      if (prop === 'decoderFrames') {
        return (id) => {
          const f = target.decoderFrames(id)
          return { ...f, samplerate: samplerateOverride }
        }
      }
      const val = Reflect.get(target, prop, receiver)
      return typeof val === 'function' ? val.bind(target) : val
    }
  })
}

function buildNativeConfig(stage0, channels) {
  const opts = Object.fromEntries(stage0.params)
  if (stage0.decoderId === 'i2c') {
    return { kind: 'i2c', scl: channels.scl, sda: channels.sda, format: 'hex' }
  }
  if (stage0.decoderId === 'spi') {
    return {
      kind: 'spi',
      clk: channels.clk,
      mosi: channels.mosi ?? null,
      miso: channels.miso ?? null,
      cs: channels.cs ?? null,
      cpol: Number(opts.cpol ?? 0),
      cpha: Number(opts.cpha ?? 0),
      wordBits: Number(opts.wordsize ?? 8),
      msbFirst: (opts.bitorder ?? 'msb-first') !== 'lsb-first',
      csActiveLow: (opts.cs_polarity ?? 'active-low') !== 'active-high',
      format: 'hex'
    }
  }
  if (stage0.decoderId === 'uart') {
    return {
      kind: 'uart',
      channel: channels.rx ?? channels.tx ?? 0,
      ...(channels.tx != null ? { tx: channels.tx } : {}),
      baud: Number(opts.baudrate ?? 115200),
      dataBits: Number(opts.data_bits ?? 8),
      parity: opts.parity ?? 'none',
      stopBits: Number(opts.stop_bits ?? 1),
      invert: opts.invert_rx === 'yes' || opts.invert_tx === 'yes',
      format: opts.format === 'ascii' ? 'ascii' : 'hex'
    }
  }
  return null
}

function resolveChannelIndex(loadedNames, spec, rel) {
  let chIdx = loadedNames.indexOf(spec)
  if (chIdx < 0 && /^\d+$/.test(spec)) chIdx = Number(spec)
  if (chIdx < 0) {
    throw new Error(`Channel "${spec}" not found in [${loadedNames.join(', ')}] for ${rel}`)
  }
  return chIdx
}

const NATIVE_STAGE_CHANNEL_KEYS = {
  dcf77: new Set(['data']),
  i2c: new Set(['scl', 'sda']),
  i2s: new Set(['sck', 'ws', 'sd']),
  jtag: new Set(['tck', 'tms', 'tdi', 'tdo', 'trst', 'srst', 'rtck']),
  spi: new Set(['clk', 'mosi', 'miso', 'cs']),
  uart: new Set(['rx', 'tx']),
  usb_signalling: new Set(['dp', 'dm'])
}

function parseNativeStageParams(stage, loadedNames, rel) {
  const chKeys = NATIVE_STAGE_CHANNEL_KEYS[stage.decoderId] ?? new Set()
  const channels = {}
  const options = {}
  for (const [k, v] of stage.params) {
    if (chKeys.has(k)) {
      channels[k] = resolveChannelIndex(loadedNames, v, rel)
    } else {
      options[k] = v
    }
  }
  return { channels, options }
}

function buildNativeStageConfig(stage, loadedNames, rel, parentId) {
  const { channels, options } = parseNativeStageParams(stage, loadedNames, rel)
  switch (stage.decoderId) {
    case 'dcf77':
      return { kind: 'dcf77', channel: channels.data }
    case 'i2c':
      return { kind: 'i2c', scl: channels.scl, sda: channels.sda, format: 'hex' }
    case 'i2s':
      return {
        kind: 'i2s',
        sck: channels.sck,
        ws: channels.ws,
        sd: channels.sd,
        bits: 0,
        variant: 'philips',
        signed: true,
        wsHighRight: true,
        format: 'hex'
      }
    case 'jtag':
      return {
        kind: 'jtag',
        tck: channels.tck,
        tms: channels.tms,
        tdi: channels.tdi ?? null,
        tdo: channels.tdo ?? null,
        trst: channels.trst ?? null,
        srst: channels.srst ?? null,
        format: 'hex'
      }
    case 'spi':
      return {
        kind: 'spi',
        clk: channels.clk,
        mosi: channels.mosi ?? null,
        miso: channels.miso ?? null,
        cs: channels.cs ?? null,
        cpol: Number(options.cpol ?? 0),
        cpha: Number(options.cpha ?? 0),
        wordBits: Number(options.wordsize ?? 8),
        msbFirst: (options.bitorder ?? 'msb-first') !== 'lsb-first',
        csActiveLow: (options.cs_polarity ?? 'active-low') !== 'active-high',
        format: 'hex'
      }
    case 'uart': {
      const hasBoth = channels.rx != null && channels.tx != null
      return {
        kind: 'uart',
        channel: channels.rx ?? channels.tx ?? 0,
        ...(hasBoth ? { tx: channels.tx } : {}),
        baud: Number(options.baudrate ?? 115200),
        dataBits: Number(options.data_bits ?? 8),
        parity: options.parity ?? 'none',
        stopBits: Number(options.stop_bits ?? 1),
        invert: options.invert_rx === 'yes' || options.invert_tx === 'yes',
        format: options.format === 'ascii' ? 'ascii' : 'hex'
      }
    }
    case 'usb_signalling':
      return {
        kind: 'usb_signalling',
        dp: channels.dp,
        dm: channels.dm,
        signalling: options.signalling ?? 'auto'
      }
    case 'i2cfilter':
      return {
        kind: 'i2cfilter',
        parentId,
        address: Number(options.address ?? 0),
        direction: options.direction ?? 'both'
      }
    case 'edid':
      return { kind: 'edid', parentId }
    case 'mlx90614':
      return { kind: 'mlx90614', parentId }
    case 'rtc8564':
      return { kind: 'rtc8564', parentId }
    case 'mxc6225xu':
      return { kind: 'mxc6225xu', parentId }
    case 'nunchuk':
      return { kind: 'nunchuk', parentId }
    case 'jtag_stm32':
      return { kind: 'jtag_stm32', parentId }
    case 'adns5020':
      return { kind: 'adns5020', parentId }
    case 'spiflash':
      return { kind: 'spiflash', parentId, chip: options.chip ?? '' }
    case 'pan1321':
      return { kind: 'pan1321', parentId }
    case 'usb_packet':
      return { kind: 'usb_packet', parentId, format: 'hex' }
    case 'usb_request':
      return { kind: 'usb_request', parentId }
    default:
      throw new Error(`No native Rust decoder mapping for "${stage.decoderId}"`)
  }
}

function verifyAutoDetectForCapture(rel, fileRuns, loadedNames, autoRes, checkNames) {
  const issues = []
  const expectedKinds = new Set(fileRuns.map((r) => parsePArg(r.pArg)[0].decoderId))
  const detected = autoRes.protocols ?? []

  // 1. Zero false positives: every detected protocol kind must be expected for this capture.
  const fps = detected.filter((p) => !expectedKinds.has(p.kind))
  if (fps.length > 0) {
    issues.push(`FP(${fps.map((p) => `${p.kind}@D${p.channels.join(',')}`).join('; ')})`)
  }

  // 2. Every expected protocol target must be detected with physically accurate pin assignments.
  let targetsMatched = 0
  for (const run of fileRuns) {
    const stage0 = parsePArg(run.pArg)[0]
    const { channels, options } = parseNativeStageParams(stage0, loadedNames, rel)
    const matching = detected.filter((p) => p.kind === stage0.decoderId)
    if (matching.length === 0) {
      issues.push(`MISSING(${stage0.decoderId})`)
      continue
    }

    let pinOk = false
    if (stage0.decoderId === 'i2c') {
      pinOk = matching.some((p) => p.config.scl === channels.scl && p.config.sda === channels.sda)
    } else if (stage0.decoderId === 'spi') {
      pinOk = matching.some(
        (p) =>
          p.config.clk === channels.clk &&
          (channels.cs == null || p.config.cs === channels.cs) &&
          (!checkNames || channels.mosi == null || p.config.mosi === channels.mosi) &&
          (!checkNames || channels.miso == null || p.config.miso === channels.miso)
      )
    } else if (stage0.decoderId === 'i2s') {
      pinOk = matching.some(
        (p) => p.config.sck === channels.sck && p.config.ws === channels.ws && p.config.sd === channels.sd
      )
    } else if (stage0.decoderId === 'jtag') {
      pinOk = matching.some(
        (p) =>
          p.config.tck === channels.tck &&
          p.config.tms === channels.tms &&
          (!checkNames || channels.tdi == null || p.config.tdi === channels.tdi) &&
          (!checkNames || channels.tdo == null || p.config.tdo === channels.tdo)
      )
    } else if (stage0.decoderId === 'dcf77') {
      pinOk = matching.some((p) => p.config.channel === channels.data)
    } else if (stage0.decoderId === 'usb_signalling') {
      pinOk = matching.some(
        (p) =>
          p.config.dp === channels.dp &&
          p.config.dm === channels.dm &&
          (!options.signalling || p.config.signalling === options.signalling)
      )
    } else if (stage0.decoderId === 'uart') {
      const expBaud = Number(options.baudrate ?? 115200)
      const expChs = [channels.tx, channels.rx].filter((c) => c != null)
      pinOk = expChs.every((ch) =>
        matching.some((p) => p.config.channel === ch && Math.abs(p.config.baud - expBaud) / expBaud < 0.03)
      )
    } else {
      pinOk = true
    }

    if (pinOk) {
      targetsMatched++
    } else {
      issues.push(
        `PIN_MISMATCH(${stage0.decoderId}: got ${JSON.stringify(matching.map((m) => m.config))}, exp ${JSON.stringify(channels)})`
      )
    }
  }

  return {
    ok: issues.length === 0 && targetsMatched === fileRuns.length,
    targetsMatched,
    targetsTotal: fileRuns.length,
    fpCount: fps.length,
    issues
  }
}

async function runNativeOnly(opts, Engine, dumpsDir) {
  const runs = opts.filter
    ? MANIFEST.filter((r) => r.rel.includes(opts.filter) || r.pArg.includes(opts.filter))
    : MANIFEST

  // Group manifest targets by unique `.sr` file (76 unique files / 77 decoder targets).
  const runsByFile = new Map()
  for (const r of runs) {
    let list = runsByFile.get(r.rel)
    if (!list) {
      list = []
      runsByFile.set(r.rel, list)
    }
    list.push(r)
  }

  console.log(
    `Verifying ${runs.length}/${MANIFEST.length} native Rust decoder runs & ${runsByFile.size} unique captures (ZERO Python, --native-only)`
  )

  const tSuite0 = Date.now()
  let decodePass = 0
  let autoPass = 0
  let autoNamedPass = 0
  let totalTargetsMatched = 0
  let totalTargets = 0
  let totalFps = 0
  let totalNamedFps = 0
  const byCategory = new Map()
  const checkedFiles = new Set()
  const results = []

  for (let idx = 0; idx < runs.length; idx++) {
    const run = runs[idx]
    const srPath = join(dumpsDir, run.rel)
    if (!existsSync(srPath)) {
      throw new Error(`Missing dump file: ${srPath}`)
    }
    const stages = parsePArg(run.pArg)
    const engine = new Engine()
    const loadedNames = engine.load(srPath)
    if (run.samplerate) {
      engine.setSamplerate(run.samplerate)
    }

    const t0 = Date.now()
    let decodeError = null
    const stageCounts = []
    const addedIds = []

    try {
      let parentId = null
      for (const st of stages) {
        const cfg = buildNativeStageConfig(st, loadedNames, run.rel, parentId)
        const id = engine.addDecoder(cfg)
        addedIds.push(id)
        engine.decode(id)
        const deadline = Date.now() + 60_000
        while (engine.decoderBusy(id)) {
          if (Date.now() > deadline) throw new Error(`Native decoder ${st.decoderId} timed out`)
          await new Promise((r) => setTimeout(r, 5))
        }
        const rowNames = engine.decoderRows(cfg)
        let anns = 0
        for (let r = 0; r < rowNames.length; r++) {
          anns += engine.annotationPage(id, r, 0, 1).total
        }
        if (anns === 0) {
          throw new Error(`Native decoder ${st.decoderId} emitted 0 annotations`)
        }
        stageCounts.push(`${st.decoderId}:${anns}`)
        parentId = id
      }
    } catch (err) {
      decodeError = err instanceof Error ? err.message : String(err)
    }

    const decodeMs = Date.now() - t0
    const decodeOk = !decodeError
    if (decodeOk) decodePass++

    for (let i = addedIds.length - 1; i >= 0; i--) {
      engine.removeDecoder(addedIds[i])
    }

    let autoSummary = ''
    let autoReport = null
    if (!checkedFiles.has(run.rel)) {
      checkedFiles.add(run.rel)
      const fileRuns = runsByFile.get(run.rel)
      const cat = run.rel.split('/')[0]
      if (!byCategory.has(cat)) {
        byCategory.set(cat, { files: 0, pass: 0, namedPass: 0, targets: 0, targetsPass: 0, fps: 0 })
      }
      const catStats = byCategory.get(cat)
      catStats.files++
      catStats.targets += fileRuns.length
      totalTargets += fileRuns.length

      const autoRaw = await engine.autoDetect()
      const autoNamed = await engine.autoDetectWithNames(loadedNames)
      const rawCheck = verifyAutoDetectForCapture(run.rel, fileRuns, loadedNames, autoRaw, false)
      const namedCheck = verifyAutoDetectForCapture(run.rel, fileRuns, loadedNames, autoNamed, true)

      if (rawCheck.ok) {
        autoPass++
        catStats.pass++
      }
      if (namedCheck.ok) {
        autoNamedPass++
        catStats.namedPass++
      }
      totalTargetsMatched += namedCheck.targetsMatched
      catStats.targetsPass += namedCheck.targetsMatched
      totalFps += rawCheck.fpCount
      totalNamedFps += namedCheck.fpCount
      catStats.fps += rawCheck.fpCount + namedCheck.fpCount

      const stacks = autoNamed.protocols
        .flatMap((p) => (p.suggestedStacks ?? []).map((s) => s.kind))
        .join(',')
      const stackTag = stacks ? ` stacks=[${stacks}]` : ''
      if (rawCheck.ok && namedCheck.ok) {
        autoSummary = ` | Auto:PASS(${autoNamed.protocols.map((p) => p.kind).join('+')}${stackTag})`
      } else {
        autoSummary = ` | Auto:FAIL(raw:${rawCheck.issues.join(',') || 'ok'}; named:${namedCheck.issues.join(',') || 'ok'})`
      }
      autoReport = { rawCheck, namedCheck, detected: autoNamed.protocols.map((p) => ({ kind: p.kind, channels: p.channels, stacks: (p.suggestedStacks ?? []).map((s) => s.kind) })) }
    }

    const tag = decodeOk ? 'PASS' : 'FAIL'
    console.log(
      `[${String(idx + 1).padStart(2, '0')}/${runs.length}] ${tag} ${run.rel} (${stages.map((s) => s.decoderId).join('->')}) ${decodeMs}ms ${decodeError ? 'ERROR: ' + decodeError : stageCounts.join(', ')}${autoSummary}`
    )

    results.push({
      index: idx + 1,
      rel: run.rel,
      pArg: run.pArg,
      decodeOk,
      decodeMs,
      decodeError,
      stageCounts,
      autoReport
    })
  }

  const totalElapsedS = ((Date.now() - tSuite0) / 1000).toFixed(1)
  console.log('\nCategory Auto-Detect Breakdown:')
  for (const [cat, st] of [...byCategory.entries()].sort((a, b) => a[0].localeCompare(b[0]))) {
    console.log(
      `  ${cat.padEnd(15)} captures=${st.pass}/${st.files} (named=${st.namedPass}/${st.files}) targets=${st.targetsPass}/${st.targets} FPs=${st.fps}`
    )
  }
  console.log(`\nSummary (native-only, ZERO Python, ${totalElapsedS}s):`)
  console.log(`  Native decode targets: ${decodePass}/${runs.length} PASS`)
  console.log(`  Auto-detect (physical): ${autoPass}/${runsByFile.size} captures PASS (${totalFps} FPs)`)
  console.log(
    `  Auto-detect (named):    ${autoNamedPass}/${runsByFile.size} captures PASS, ${totalTargetsMatched}/${totalTargets} protocol targets (${totalNamedFps} FPs)`
  )

  if (opts.jsonOut) {
    writeFileSync(
      opts.jsonOut,
      JSON.stringify(
        {
          mode: 'native-only',
          decodePass,
          totalRuns: runs.length,
          uniqueFiles: runsByFile.size,
          autoPass,
          autoNamedPass,
          totalTargetsMatched,
          totalTargets,
          totalFps,
          totalNamedFps,
          results
        },
        null,
        2
      )
    )
    console.log(`Wrote JSON report to ${opts.jsonOut}`)
  }

  const allOk =
    decodePass === runs.length &&
    autoPass === runsByFile.size &&
    autoNamedPass === runsByFile.size &&
    totalTargetsMatched === totalTargets &&
    totalFps === 0 &&
    totalNamedFps === 0
  process.exitCode = allOk ? 0 : 1
}

async function main() {
  const opts = parseArgs(process.argv.slice(2))
  const nativePath = join(REPO_ROOT, 'native', 'logic.node')
  if (!existsSync(nativePath)) {
    throw new Error(`Native addon missing: ${nativePath} (run "npm run native")`)
  }
  const { Engine } = require(nativePath)
  const dumpsDir = await ensureDumpsDir(opts.dumpsDir)

  if (opts.nativeOnly) {
    await runNativeOnly(opts, Engine, dumpsDir)
    return
  }

  if (!existsSync(opts.decodersDir)) {
    throw new Error(`Sigrok decoders dir missing: ${opts.decodersDir} (run "npm run fetch:sigrok-decoders")`)
  }
  const sigrokCli = resolveSigrokCli(opts.sigrokCli)

  const workerScript = join(REPO_ROOT, 'resources', 'sigrok-host', 'worker.py')
  const host = new SigrokHost({
    workerScript,
    dirs: [opts.decodersDir],
    includeSystemDirs: false
  })

  try {
    const catalog = await host.listDecoders()
    if (!catalog.available || catalog.decoders.length === 0) {
      throw new Error(`SigrokHost failed to list decoders: ${catalog.error}`)
    }
    const metaById = new Map(catalog.decoders.map((d) => [d.id, d]))

    const runs = opts.filter
      ? MANIFEST.filter((r) => r.rel.includes(opts.filter) || r.pArg.includes(opts.filter))
      : MANIFEST

    console.log(
      `Verifying ${runs.length}/${MANIFEST.length} sigrok-dumps runs (Pass A${opts.native ? ' + Pass C --native' : ''}) against ${sigrokCli}`
    )

    const results = []
    let passACount = 0
    let passCCount = 0
    let passCTotal = 0
    const tSuite0 = Date.now()

    for (let idx = 0; idx < runs.length; idx++) {
      const run = runs[idx]
      const srPath = join(dumpsDir, run.rel)
      if (!existsSync(srPath)) {
        throw new Error(`Missing dump file: ${srPath}`)
      }
      const stages = parsePArg(run.pArg)
      const engine = new Engine()
      const loadedNames = engine.load(srPath)
      const bridge = makeEngineProxy(engine, run.samplerate)

      const t0 = Date.now()
      const refPromise = runSigrokCli(sigrokCli, opts.decodersDir, srPath, run.pArg)

      // Pass A: Real Edgewise Engine + SigrokHost.decodeEngineInstance
      const stageInstances = []
      let passAError = null
      let truncated = false
      let parentId = null

      try {
        for (const st of stages) {
          const meta = metaById.get(st.decoderId)
          if (!meta) throw new Error(`Decoder "${st.decoderId}" missing from SigrokHost catalog`)
          const chIds = new Set([...meta.channels, ...meta.optionalChannels].map((c) => c.id))
          const channels = {}
          const options = {}
          for (const [k, v] of st.params) {
            if (chIds.has(k)) {
              let chIdx = loadedNames.indexOf(v)
              if (chIdx < 0 && /^\d+$/.test(v)) chIdx = Number(v)
              if (chIdx < 0) {
                throw new Error(`Channel "${v}" not found in [${loadedNames.join(', ')}] for ${run.rel}`)
              }
              channels[k] = chIdx
            } else {
              options[k] = v
            }
          }
          const instId = host.addEngineInstance(
            bridge,
            {
              kind: 'sigrok',
              decoderId: st.decoderId,
              channels,
              options,
              ...(parentId != null ? { parentId } : {})
            },
            meta
          )
          const outcome = await host.decodeEngineInstance(bridge, instId)
          if (!outcome.ok) {
            throw new Error(`decodeEngineInstance(${st.decoderId}) failed: ${outcome.error}`)
          }
          if (outcome.truncated) truncated = true
          if (engine.decoderBusy(instId)) {
            throw new Error(`Decoder ${st.decoderId} left stuck busy=true`)
          }
          stageInstances.push({ st, meta, instId, channels, annotationCount: outcome.annotationCount })
          parentId = instId
        }
      } catch (err) {
        passAError = err instanceof Error ? err.message : String(err)
      }

      const ewElapsedMs = Date.now() - t0
      const ref = await refPromise

      let totalDiffs = 0
      let firstDiff = null
      let ewTotalAnns = 0

      if (!passAError) {
        for (const sInst of stageInstances) {
          const actualRows = readAllEngineAnnotations(engine, sInst.instId, Math.max(1, sInst.meta.rows.length))
          const expectedRows = ref.byDecoder.get(sInst.st.decoderId) ?? []
          for (const r of actualRows) ewTotalAnns += r.length
          const d = diffDecoderRows(expectedRows, actualRows)
          if (d.totalDiffs > 0) {
            totalDiffs += d.totalDiffs
            if (!firstDiff) firstDiff = { decoder: sInst.st.decoderId, samples: d.samples }
          }
        }
      }

      for (const sInst of stageInstances) {
        host.removeEngineInstance(bridge, sInst.instId)
      }

      const passAOk = !passAError && !truncated && totalDiffs === 0 && ewTotalAnns === ref.total
      if (passAOk) passACount++

      // Optional Pass C (--native): Native Rust base -> engine.decoderFramesJson -> Sigrok stacked
      let passCResult = null
      if (opts.native && stages.length > 1) {
        const baseMeta = metaById.get(stages[0].decoderId)
        const baseChIds = new Set([...baseMeta.channels, ...baseMeta.optionalChannels].map((c) => c.id))
        const baseChannels = {}
        for (const [k, v] of stages[0].params) {
          if (baseChIds.has(k)) {
            let chIdx = loadedNames.indexOf(v)
            if (chIdx < 0 && /^\d+$/.test(v)) chIdx = Number(v)
            baseChannels[k] = chIdx
          }
        }
        const nativeCfg = buildNativeConfig(stages[0], baseChannels)
        if (nativeCfg) {
          passCTotal++
          try {
            const natId = engine.addDecoder(nativeCfg)
            engine.decode(natId)
            const deadline = Date.now() + 60_000
            while (engine.decoderBusy(natId)) {
              if (Date.now() > deadline) throw new Error('Native base decoder timed out')
              await new Promise((r) => setTimeout(r, 10))
            }
            let curParent = natId
            const stackedInsts = []
            for (let si = 1; si < stages.length; si++) {
              const st = stages[si]
              const meta = metaById.get(st.decoderId)
              const options = Object.fromEntries(st.params)
              const childId = host.addEngineInstance(
                bridge,
                { kind: 'sigrok', decoderId: st.decoderId, channels: {}, options, parentId: curParent },
                meta
              )
              const outcome = await host.decodeEngineInstance(bridge, childId)
              if (!outcome.ok) throw new Error(`Stacked ${st.decoderId} failed: ${outcome.error}`)
              stackedInsts.push({ st, meta, childId })
              curParent = childId
            }
            let cDiffs = 0
            let cSample = null
            for (const ci of stackedInsts) {
              const actualRows = readAllEngineAnnotations(engine, ci.childId, Math.max(1, ci.meta.rows.length))
              const expectedRows = ref.byDecoder.get(ci.st.decoderId) ?? []
              const d = diffDecoderRows(expectedRows, actualRows)
              if (d.totalDiffs > 0) {
                cDiffs += d.totalDiffs
                if (!cSample) cSample = { decoder: ci.st.decoderId, samples: d.samples }
              }
              host.removeEngineInstance(bridge, ci.childId)
            }
            engine.removeDecoder(natId)
            passCResult = { ok: cDiffs === 0, diffs: cDiffs, sample: cSample }
            if (cDiffs === 0) passCCount++
          } catch (err) {
            passCResult = { ok: false, error: err instanceof Error ? err.message : String(err) }
          }
        }
      }

      const tag = passAOk ? 'PASS' : 'FAIL'
      const cTag = passCResult ? (passCResult.ok ? ' | PassC:PASS' : ` | PassC:FAIL(${passCResult.error ?? passCResult.diffs + ' diffs'})`) : ''
      const detail = passAError
        ? `ERROR: ${passAError}`
        : truncated
          ? `TRUNCATED (${ewTotalAnns}/${ref.total})`
          : totalDiffs > 0
            ? `${totalDiffs} DIFFS (${ewTotalAnns}/${ref.total}) ${JSON.stringify(firstDiff)}`
            : `${ewTotalAnns} anns`
      console.log(
        `[${String(idx + 1).padStart(2, '0')}/${runs.length}] ${tag} ${run.rel} (${stages.map((s) => s.decoderId).join('->')}) ${ewElapsedMs}ms ${detail}${cTag}`
      )

      results.push({
        index: idx + 1,
        rel: run.rel,
        pArg: run.pArg,
        passAOk,
        truncated,
        ewElapsedMs,
        ewTotalAnns,
        refTotalAnns: ref.total,
        totalDiffs,
        firstDiff,
        passAError,
        passCResult
      })
    }

    const totalElapsedS = ((Date.now() - tSuite0) / 1000).toFixed(1)
    console.log(`\nSummary: Pass A ${passACount}/${runs.length} EXACT verbatim (${totalElapsedS}s)`)
    if (opts.native) {
      console.log(`Summary: Pass C (--native) ${passCCount}/${passCTotal} EXACT verbatim`)
    }

    if (opts.jsonOut) {
      writeFileSync(opts.jsonOut, JSON.stringify({ passACount, totalRuns: runs.length, passCCount, passCTotal, results }, null, 2))
      console.log(`Wrote JSON report to ${opts.jsonOut}`)
    }

    const allOk = passACount === runs.length && (!opts.native || passCCount === passCTotal)
    process.exitCode = allOk ? 0 : 1
  } finally {
    host.dispose()
  }
}

main().catch((err) => {
  console.error(err)
  process.exit(1)
})
