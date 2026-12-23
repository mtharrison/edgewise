// Records a smooth ~10-second 60 fps hero motion clip showing glide-zoom,
// panning, hover pulse measurement, and zoom into decoded protocol bursts.
//
// Outputs:
//   site/assets/hero-glide.mp4   (1440×940, 60 fps, H.264 yuv420p, +faststart)
//   site/assets/hero-glide.webm  (1440×940, 60 fps, VP9 yuv420p)
//   docs/media/hero-glide.gif    (960 px wide, palette-optimized README loop)
//   site/assets/screenshot.png   (matching 1440×940 poster frame)
//   docs/screenshot.png          (matching poster copy)
//
// Usage: node scripts/record-hero-motion.mjs [--no-build]
import { execFileSync, spawnSync } from 'node:child_process'
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

if (process.platform === 'linux' && !process.env.DISPLAY) {
  const r = spawnSync('xvfb-run', ['-a', '-s', '-screen 0 1600x1040x24', process.execPath, ...process.argv.slice(1)], { stdio: 'inherit' })
  process.exit(r.status ?? 1)
}

if (!existsSync('node_modules/electron/path.txt')) {
  execFileSync(process.execPath, ['node_modules/electron/install.js'], { stdio: 'inherit' })
}
if (!process.argv.includes('--no-build') && !existsSync('out/main/index.js')) {
  execFileSync('npm', ['run', 'build'], { stdio: 'inherit' })
}

const WIDTH = 1440
const HEIGHT = 940
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const fmtMB = (p) => `${(statSync(p).size / (1024 * 1024)).toFixed(2)} MB`

const { _electron: electron } = await import('playwright-core')
const app = await electron.launch({
  args: ['.', ...(process.env.CI ? ['--no-sandbox'] : [])],
  env: { ...process.env }
})

const tmpFramesDir = mkdtempSync(join(tmpdir(), 'edgewise-hero-'))

try {
  const page = await app.firstWindow()
  page.setDefaultTimeout(15_000)
  await page.waitForSelector('#root > *')

  await app.evaluate(
    ({ BrowserWindow }, { w, h }) => {
      const win = BrowserWindow.getAllWindows()[0]
      win.setContentSize(w, h)
      win.center()
    },
    { w: WIDTH, h: HEIGHT }
  )
  await sleep(300)

  // Force Dark theme for crisp hero contrast matching site default.
  await page.evaluate(() => {
    try {
      const raw = localStorage.getItem('edgewise-theme')
      if (raw !== 'dark') {
        localStorage.setItem('edgewise-theme', 'dark')
      }
      document.documentElement.dataset.theme = 'dark'
    } catch {}
  })

  // Select Demo device and capture a fresh mixed-signal trace (digital + analog).
  const device = page.locator('.field', { hasText: 'Device' }).locator('select')
  const demoVal = await device.locator('option', { hasText: 'Demo' }).first().getAttribute('value')
  if ((await device.inputValue()) !== demoVal) await device.selectOption(demoVal)

  // Reset any stale decoders/settings cleanly by clicking Start directly after verifying no duplicate decoders.
  await page.locator('.capture-btn').click()
  await page.waitForFunction(() => document.querySelector('.capture-btn')?.classList.contains('busy'))
  await page.waitForFunction(() => !document.querySelector('.capture-btn')?.classList.contains('busy'), null, {
    timeout: 30_000
  })
  await page.waitForFunction(() => !document.querySelector('.statusbar .spinner'), null, { timeout: 15_000 })

  // Run one-click Auto-Detect and click Add all so UART, I²C, SPI & PWM are all decoded & named.
  const existingDecoders = await page.locator('.dec-label').count()
  if (existingDecoders === 0) {
    await page.locator('.pill.accent', { hasText: 'Auto' }).click()
    const addAll = page.locator('button', { hasText: 'Add all' })
    await addAll.waitFor({ state: 'visible', timeout: 10_000 })
    await addAll.click()
    await page.waitForFunction(() => !document.querySelector('.statusbar .spinner'), null, { timeout: 20_000 })
    // Dismiss the Auto-Detect suggestion card so the right panel shows analyzers + decoded data cleanly.
    const closeAuto = page.locator('.detect-card button', { has: page.locator('svg') }).last()
    if (await closeAuto.isVisible().catch(() => false)) {
      await closeAuto.click().catch(() => {})
    }
    // Wait for toast ("Added 4 detected analyzers") to fade out before capturing poster/frame 0.
    await sleep(3200)
  }

  // Fit full capture and clear focus/hover so frame 0 matches the poster cleanly.
  await page.evaluate(() => {
    document.activeElement?.blur()
    // Ensure Auto-Detect banner is closed even if selector above didn't match.
    for (const btn of document.querySelectorAll('button[title="Dismiss"], button[aria-label="Dismiss"], .detect-head .icon-btn')) {
      btn.click()
    }
  })
  await page.keyboard.press('f')
  await page.mouse.move(10, 10)
  await sleep(500)

  // Capture exact matching poster PNGs.
  mkdirSync('site/assets', { recursive: true })
  mkdirSync('docs/media', { recursive: true })
  const posterPath = resolve('site/assets/screenshot.png')
  await page.screenshot({ path: posterPath })
  copyFileSync(posterPath, resolve('docs/screenshot.png'))
  console.log(`poster ${posterPath} (${fmtMB(posterPath)})`)

  // Start CDP screencast for silky-smooth frame capture.
  const cdp = await page.context().newCDPSession(page)
  const frames = []
  let frameWriteError = null
  const pendingWrites = []

  cdp.on('Page.screencastFrame', (evt) => {
    const { data, metadata, sessionId } = evt
    const idx = frames.length
    const filename = `frame_${String(idx).padStart(5, '0')}.jpg`
    const filePath = join(tmpFramesDir, filename)
    const ts = typeof metadata?.timestamp === 'number' ? metadata.timestamp : Date.now() / 1000
    frames.push({ filePath, ts })
    const buf = Buffer.from(data, 'base64')
    pendingWrites.push(
      Promise.resolve().then(() => {
        try {
          writeFileSync(filePath, buf)
        } catch (err) {
          frameWriteError = err
        }
      })
    )
    cdp.send('Page.screencastFrameAck', { sessionId }).catch(() => {})
  })

  await cdp.send('Page.startScreencast', {
    format: 'jpeg',
    quality: 96,
    everyNthFrame: 1,
    maxWidth: WIDTH,
    maxHeight: HEIGHT
  })

  const mod = (await app.evaluate(() => process.platform)) === 'darwin' ? 'Meta' : 'Control'
  const plot = await page.locator('.plot').boundingBox()
  if (!plot) throw new Error('Plot bounding box not found')

  const findRowY = async (regex, fallbackFrac) => {
    const labels = page.locator('.dec-label')
    const count = await labels.count()
    for (let i = 0; i < count; i++) {
      const text = await labels.nth(i).innerText()
      if (regex.test(text)) {
        const box = await labels.nth(i).boundingBox()
        if (box) return box.y + box.height / 2
      }
    }
    return plot.y + plot.height * fallbackFrac
  }

  const i2cY = await findRowY(/I²C|I2C|Data/i, 0.45)
  const uartY = await findRowY(/UART|TX|Data/i, 0.35)
  const pwmY = await findRowY(/PWM/i, 0.65)
  const midX = plot.x + plot.width * 0.5
  const burst1X = plot.x + plot.width * 0.42
  const burst2X = plot.x + plot.width * 0.62

  const cmdClick = async (x, y) => {
    await page.keyboard.down(mod)
    await page.mouse.move(x, y, { steps: 8 })
    await sleep(60)
    await page.mouse.click(x, y)
    await page.keyboard.up(mod)
  }

  const smoothWheel = async (x, y, deltaY, ticks, gapMs) => {
    await page.mouse.move(x, y, { steps: 6 })
    for (let i = 0; i < ticks; i++) {
      await page.mouse.wheel(0, deltaY)
      await sleep(gapMs)
    }
  }

  const smoothDrag = async (fromX, toX, y, steps, stepMs) => {
    await page.mouse.move(fromX, y, { steps: 6 })
    await page.mouse.down()
    for (let i = 1; i <= steps; i++) {
      const t = i / steps
      // Smooth ease-in-out drag
      const eased = t < 0.5 ? 2 * t * t : 1 - Math.pow(-2 * t + 2, 2) / 2
      await page.mouse.move(fromX + (toX - fromX) * eased, y)
      await sleep(stepMs)
    }
    await page.mouse.up()
  }

  // Choreographed ~10s sequence:
  // 0.0–0.8s: Hold full overview (matches poster frame)
  await sleep(800)

  // 0.8–2.4s: First Cmd-click van Wijk & Nuij glide-zoom into a decoded burst
  await cmdClick(burst1X, i2cY)
  await sleep(1550)

  // 2.4–4.2s: Smooth drag-pan across decoded packets, then hover PWM pulse measurement
  await smoothDrag(plot.x + plot.width * 0.64, plot.x + plot.width * 0.34, i2cY, 32, 28)
  await page.mouse.move(midX, pwmY, { steps: 10 })
  await sleep(650)

  // 4.2–5.5s: Smooth wheel zoom-out to show full capture with multiple bursts + analog curves
  await smoothWheel(midX, plot.y + plot.height * 0.45, 240, 10, 65)
  await page.keyboard.press('f')
  await sleep(450)

  // 5.5–7.1s: Second Cmd-click glide-zoom onto a UART/I²C burst on the left side
  await cmdClick(plot.x + plot.width * 0.21, uartY)
  await sleep(1550)

  // 7.1–8.5s: Smooth wheel zoom-in to microsecond edges & analog detail
  await smoothWheel(midX, plot.y + plot.height * 0.45, -180, 9, 65)
  await sleep(550)

  // 8.5–10.0s: Fit back to full capture for seamless loop back to frame 0
  await page.mouse.move(10, 10, { steps: 5 })
  await page.keyboard.press('f')
  await sleep(900)

  await cdp.send('Page.stopScreencast')
  await Promise.all(pendingWrites)
  if (frameWriteError) throw frameWriteError
  console.log(`captured ${frames.length} screencast frames`)

  if (frames.length < 40) {
    throw new Error(`Too few screencast frames captured (${frames.length}); check rendering/screencast performance`)
  }

  // Build ffmpeg concat manifest with exact screencast timestamp deltas.
  const concatLines = []
  let totalDur = 0
  for (let i = 0; i < frames.length; i++) {
    const nextTs = i + 1 < frames.length ? frames[i + 1].ts : frames[i].ts + 0.8
    const dur = Math.max(1 / 120, Math.min(1.5, nextTs - frames[i].ts))
    totalDur += dur
    concatLines.push(`file '${frames[i].filePath.replace(/'/g, "'\\''")}'`)
    concatLines.push(`duration ${dur.toFixed(6)}`)
  }
  // ffmpeg concat demuxer requires the last file listed twice without duration.
  concatLines.push(`file '${frames[frames.length - 1].filePath.replace(/'/g, "'\\''")}'`)
  const concatPath = join(tmpFramesDir, 'frames.txt')
  writeFileSync(concatPath, concatLines.join('\n') + '\n')
  console.log(`timeline duration: ${totalDur.toFixed(2)}s across ${frames.length} frames`)

  const mp4Path = resolve('site/assets/hero-glide.mp4')
  const webmPath = resolve('site/assets/hero-glide.webm')
  const gifPath = resolve('docs/media/hero-glide.gif')

  // Encode MP4 (H.264, 60 fps, faststart)
  execFileSync(
    'ffmpeg',
    [
      '-y', '-loglevel', 'error',
      '-f', 'concat', '-safe', '0', '-i', concatPath,
      '-vf', `scale=${WIDTH}:${HEIGHT}:flags=lanczos,fps=60`,
      '-c:v', 'libx264', '-preset', 'slow', '-crf', '23',
      '-pix_fmt', 'yuv420p', '-movflags', '+faststart', '-an',
      mp4Path
    ],
    { stdio: 'inherit' }
  )

  // Encode WebM (VP9, 60 fps)
  execFileSync(
    'ffmpeg',
    [
      '-y', '-loglevel', 'error',
      '-f', 'concat', '-safe', '0', '-i', concatPath,
      '-vf', `scale=${WIDTH}:${HEIGHT}:flags=lanczos,fps=60`,
      '-c:v', 'libvpx-vp9', '-crf', '33', '-b:v', '0',
      '-row-mt', '1', '-deadline', 'good', '-cpu-used', '2',
      '-pix_fmt', 'yuv420p', '-an',
      webmPath
    ],
    { stdio: 'inherit' }
  )

  // Encode compact README GIF (880 px wide, 14 fps, palette-optimized)
  const gifFilter =
    'scale=880:-1:flags=lanczos,fps=14,split[a][b];[a]palettegen=max_colors=96:stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle'
  execFileSync(
    'ffmpeg',
    [
      '-y', '-loglevel', 'error',
      '-f', 'concat', '-safe', '0', '-i', concatPath,
      '-vf', gifFilter, '-loop', '0',
      gifPath
    ],
    { stdio: 'inherit' }
  )

  for (const out of [mp4Path, webmPath, gifPath]) {
    const probe = execFileSync(
      'ffprobe',
      [
        '-v', 'error', '-select_streams', 'v:0',
        '-show_entries', 'stream=width,height,avg_frame_rate,nb_frames,duration',
        '-of', 'default=noprint_wrappers=1',
        out
      ],
      { encoding: 'utf8' }
    ).trim().replace(/\n/g, ' ')
    console.log(`${out} (${fmtMB(out)}) -> ${probe}`)
  }
} finally {
  await app.close().catch(() => {})
  rmSync(tmpFramesDir, { recursive: true, force: true })
}
