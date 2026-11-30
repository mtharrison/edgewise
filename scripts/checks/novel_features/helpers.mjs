export function assert(cond, msg) {
  if (!cond) throw new Error(`FAIL: ${msg}`)
  console.log(`ok ${msg}`)
}

export function assertClose(actual, expected, tol, msg) {
  const ok = typeof actual === 'number' && Number.isFinite(actual) && Math.abs(actual - expected) <= tol
  if (!ok) {
    throw new Error(`FAIL: ${msg} (expected ${expected} ± ${tol}, got ${actual})`)
  }
  console.log(`ok ${msg} (${actual} ≈ ${expected})`)
}

export function normEnum(v) {
  return String(v ?? '')
    .trim()
    .replace(/[_-\s]/g, '')
    .toLowerCase()
}

const trackedEngineDecoderIds = new Set()

export async function callEngine(page, method, ...args) {
  const res = await page.evaluate(({ method, args }) => window.edgewise.call(method, ...args), { method, args })
  if (method === 'addDecoder' && typeof res === 'number') {
    trackedEngineDecoderIds.add(res)
  } else if (method === 'removeDecoder' && typeof args[0] === 'number') {
    trackedEngineDecoderIds.delete(args[0])
  }
  return res
}

export async function removeDecoders(page, ids = null) {
  const list = ids != null ? [...ids] : [...trackedEngineDecoderIds]
  for (const id of list) {
    if (id == null) continue
    await callEngine(page, 'removeDecoder', id).catch(() => {})
    trackedEngineDecoderIds.delete(id)
  }
  if (Array.isArray(ids)) ids.length = 0
}

export async function waitForAppReady(page) {
  await page.waitForSelector('#root > *', { timeout: 15_000 })
  await page.waitForFunction(() => !document.querySelector('button[title="Scanning for devices…"]'), null, {
    timeout: 15_000
  })
}

export async function clickMenu(app, topLabel, itemLabel) {
  const clicked = await app.evaluate(
    ({ Menu }, { topLabel, itemLabel }) => {
      const top = Menu.getApplicationMenu()?.items.find((i) => i.label === topLabel)
      const item = top?.submenu?.items.find((i) => i.label === itemLabel)
      if (!item) return false
      item.click()
      return true
    },
    { topLabel, itemLabel }
  )
  assert(clicked, `Menu item "${topLabel} -> ${itemLabel}" found and clicked`)
}

export async function waitForDecodeDone(page) {
  await page.waitForFunction(
    async () => {
      const s = await window.edgewise.call('status')
      return !s.decoding && !document.querySelector('.statusbar .spinner')
    },
    null,
    { timeout: 15_000 }
  )
}

export async function waitForContractsSettled(page, requireResult = true) {
  await page.waitForFunction(
    (needRes) => {
      const p = document.querySelector('[data-testid="contracts-panel"]')
      const btn = p?.querySelector('[data-testid="contracts-run-btn"]')
      const st = p?.querySelector('.diff-status')?.textContent ?? ''
      const settled = Boolean(
        p && btn && !btn.disabled && !p.querySelector('.diff-status.stale') && !/evaluating/i.test(st)
      )
      if (!settled) return false
      if (!needRes) return true
      const badges = [...p.querySelectorAll('[data-testid="contract-status-badge"]')].map(
        (e) => e.textContent?.trim() ?? ''
      )
      return Boolean(p.querySelector('[data-testid="contracts-error"]')) || badges.some((b) => b && b !== 'IDLE')
    },
    requireResult,
    { timeout: 10_000 }
  )
}

export async function waitForPipelineSettled(page, requireReport = true) {
  await page.waitForFunction(
    (needRep) => {
      const p = document.querySelector('[data-testid="pipeline-panel"]')
      const btn = p?.querySelector('[data-testid="pipeline-run-btn"]')
      const st = p?.querySelector('.diff-status')?.textContent ?? ''
      const settled = Boolean(
        p && btn && !btn.disabled && !p.querySelector('.diff-status.stale') && !/tracing/i.test(st)
      )
      if (!settled) return false
      if (!needRep) return true
      return Boolean(p.querySelector('[data-testid="pipeline-hop-stats"], [data-testid="pipeline-error"]'))
    },
    requireReport,
    { timeout: 10_000 }
  )
}

export async function resetSettings(page, app) {
  await clickMenu(app, 'Capture', 'Reset Capture Settings')
  await page.waitForTimeout(250)
}

export async function clearAllDecoders(page) {
  // Remove any remaining analyzer cards via UI remove button or engine fallback if needed.
  const cards = page.locator('.section', { hasText: 'Analyzers' }).locator('.card')
  while ((await cards.count()) > 0) {
    const rm = cards.first().locator('button[title*="Remove"], button[title*="Delete"], .icon-btn').last()
    if ((await rm.count()) > 0) {
      await rm.click()
      await page.waitForTimeout(100)
    } else {
      break
    }
  }
}

export async function selectDemoAndCapture(page, durationVal = '0.1') {
  const device = page.locator('.field', { hasText: 'Device' }).locator('select')
  const demo = await device.locator('option', { hasText: 'Demo' }).first().getAttribute('value')
  assert(Boolean(demo), 'Demo device option exists')
  if ((await device.inputValue()) !== demo) {
    await device.selectOption(demo)
  }
  await page.locator('.field', { hasText: 'Duration' }).locator('select').selectOption({ value: String(durationVal) })
  await page.locator('.capture-btn').click()
  await page.waitForFunction(() => document.querySelector('.capture-btn')?.classList.contains('busy'), null, {
    timeout: 10_000
  })
  await page.waitForFunction(() => !document.querySelector('.capture-btn')?.classList.contains('busy'), null, {
    timeout: 25_000
  })
  await waitForDecodeDone(page)
  const st = await callEngine(page, 'status')
  assert(st.samples > 0, `Demo capture collected ${st.samples} samples @ ${st.samplerate} Hz`)
  return st
}

export async function runAutoDetectAndAddAll(page) {
  const analyzers = page.locator('.section', { hasText: 'Analyzers' })
  await analyzers.locator('.pill.accent', { hasText: 'Auto' }).click()
  await page.waitForSelector('.detect-panel .detect-item', { timeout: 10_000 })
  const labels = await page.locator('.detect-panel .detect-label').allInnerTexts()
  await page.locator('.detect-panel .pill.accent', { hasText: 'Add all' }).click()
  await page.waitForTimeout(250)
  await waitForDecodeDone(page)
  const dismiss = page.locator('.detect-panel button[title="Dismiss"]')
  if ((await dismiss.count()) > 0) await dismiss.click()
  return labels
}

/**
 * Temporarily stubs Electron main-process dialog handlers (open, save, messageBox)
 * and ALWAYS restores the originals in `finally`.
 */
export async function withStubbedDialogs(app, { openPath = null, savePath = null, confirmResponse = 0 } = {}, fn) {
  await app.evaluate(
    ({ dialog }, opts) => {
      globalThis.__edgewiseDialogBackup = {
        showOpenDialog: dialog.showOpenDialog,
        showSaveDialog: dialog.showSaveDialog,
        showMessageBox: dialog.showMessageBox
      }
      globalThis.__edgewiseDialogStub = { ...opts }
      dialog.showOpenDialog = async () => {
        const p = globalThis.__edgewiseDialogStub.openPath
        return p ? { canceled: false, filePaths: [p] } : { canceled: true, filePaths: [] }
      }
      dialog.showSaveDialog = async () => {
        const p = globalThis.__edgewiseDialogStub.savePath
        return p ? { canceled: false, filePath: p } : { canceled: true, filePath: '' }
      }
      dialog.showMessageBox = async () => ({ response: globalThis.__edgewiseDialogStub.confirmResponse ?? 0 })
    },
    { openPath, savePath, confirmResponse }
  )
  const setPaths = (next) =>
    app.evaluate((_, next) => {
      Object.assign(globalThis.__edgewiseDialogStub, next)
    }, next)
  try {
    return await fn({ setPaths })
  } finally {
    await app.evaluate(({ dialog }) => {
      const b = globalThis.__edgewiseDialogBackup
      if (b) {
        dialog.showOpenDialog = b.showOpenDialog
        dialog.showSaveDialog = b.showSaveDialog
        dialog.showMessageBox = b.showMessageBox
        delete globalThis.__edgewiseDialogBackup
        delete globalThis.__edgewiseDialogStub
      }
    })
  }
}

export async function openFileViaUi(page, app, filePath) {
  const prevStatus = await callEngine(page, 'status')
  const prevCaptureId = prevStatus?.captureId ?? -1
  return withStubbedDialogs(app, { openPath: filePath }, async () => {
    const openBtn = page.locator('button[title^="Open capture"]')
    if ((await openBtn.count()) > 0) {
      await openBtn.click()
    } else {
      await clickMenu(app, 'File', 'Open…')
    }
    await page.waitForFunction(
      async (prevId) => {
        const s = await window.edgewise.call('status')
        if (!s || s.captureId === prevId || s.decoding || !(s.samples > 0)) return false
        return !document.querySelector('.statusbar .spinner') && !document.querySelector('.empty-title')
      },
      prevCaptureId,
      { timeout: 15_000 }
    )
    // Allow openFile() post-load UI sync (pollStatus, fit, channels, toast) and any triggered decoders to settle.
    await page.waitForTimeout(100)
    await waitForDecodeDone(page)
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))))
    const st = await callEngine(page, 'status')
    assert(
      st.captureId !== prevCaptureId && st.samples > 0,
      `Loaded file ${filePath} (captureId ${prevCaptureId} -> ${st.captureId}, ${st.samples} samples @ ${st.samplerate} Hz)`
    )
    return st
  })
}

export function getInspectorSection(page) {
  return page.locator('aside.right section.section', { has: page.locator('.tabs') }).first()
}

export async function openInspectorTab(page, label) {
  const sec = getInspectorSection(page)
  const tab = sec.locator('.tabs button.tab').filter({ hasText: new RegExp(`^\\s*${label}(?:$|\\s|\\d)`, 'i') })
  assert((await tab.count()) === 1, `Inspector tab "${label}" exists`)
  await tab.click()
  await page.waitForTimeout(150)
  return sec
}

export async function runCommandPalette(page, query, itemMatch = null) {
  const mod = (await page.evaluate(() => navigator.platform || '').catch(() => '')) || ''
  const isMac = process.platform === 'darwin' || /mac/i.test(mod)
  await page.evaluate(() => document.activeElement?.blur())
  await page.keyboard.press(`${isMac ? 'Meta' : 'Control'}+k`)
  const input = page.locator('.palette-input')
  await input.waitFor({ state: 'visible', timeout: 5_000 })
  await input.fill(query)
  await page.waitForTimeout(150)
  const items = page.locator('.palette-item')
  const count = await items.count()
  assert(count > 0, `Command Palette returned >= 1 item for "${query}"`)
  if (itemMatch) {
    const target = items.filter({ hasText: itemMatch }).first()
    assert((await target.count()) > 0, `Command Palette item matching ${itemMatch} found`)
    await target.click()
  } else {
    await items.first().click()
  }
  await page.waitForSelector('.palette-input', { state: 'detached', timeout: 5_000 })
}

async function readCanvasSample(page) {
  return page.evaluate(() => {
    const canvas = document.querySelector('.plot canvas')
    if (!canvas) return { width: 0, height: 0, nonBgCount: 0, hash: 0, nonBgPixels: [] }
    const w = canvas.width
    const h = canvas.height
    if (w === 0 || h === 0) return { width: w, height: h, nonBgCount: 0, hash: 0 }
    // Read via a temporary software scratch canvas so Chromium never triggers
    // mid-test GPU->CPU de-acceleration (which shifts 1-LSB alpha rounding) on the live canvas.
    const tmp = document.createElement('canvas')
    tmp.width = w
    tmp.height = h
    const ctx = tmp.getContext('2d', { willReadFrequently: true })
    if (!ctx) return { width: w, height: h, nonBgCount: 0, hash: 0 }
    ctx.drawImage(canvas, 0, 0)
    const data = ctx.getImageData(0, 0, w, h).data
    // Background THEME.bg is #0a0b0f => (10, 11, 15).
    let nonBgCount = 0
    let hash = 2166136261
    for (let i = 0; i < data.length; i += 4) {
      const r = data[i]
      const g = data[i + 1]
      const b = data[i + 2]
      const a = data[i + 3]
      const isBg = Math.abs(r - 10) <= 4 && Math.abs(g - 11) <= 4 && Math.abs(b - 15) <= 4
      if (!isBg && a > 0) nonBgCount++
      hash ^= r
      hash = Math.imul(hash, 16777619)
      hash ^= g
      hash = Math.imul(hash, 16777619)
      hash ^= b
      hash = Math.imul(hash, 16777619)
    }
    return { width: w, height: h, nonBgCount, hash: hash >>> 0 }
  })
}

export async function waitForCanvasSettled(page, timeoutMs = 5_000) {
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))))
  const deadline = Date.now() + timeoutMs
  let prev = await readCanvasSample(page)
  while (Date.now() < deadline) {
    await page.waitForTimeout(100)
    const cur = await readCanvasSample(page)
    if (
      prev.width > 0 &&
      prev.height > 0 &&
      prev.nonBgCount > 0 &&
      cur.nonBgCount > 0 &&
      cur.hash === prev.hash &&
      cur.nonBgCount === prev.nonBgCount
    ) {
      return cur
    }
    prev = cur
  }
  throw new Error(
    `FAIL: Canvas did not settle within ${timeoutMs}ms (last size=${prev.width}x${prev.height}, nonBg=${prev.nonBgCount}, hash=${prev.hash})`
  )
}

export async function sampleCanvasState(page) {
  await page.waitForTimeout(120)
  return readCanvasSample(page)
}

export function assertCanvasChanged(before, after, msg) {
  assert(before.width > 0 && before.height > 0, `${msg}: canvas has non-zero size (${before.width}x${before.height})`)
  const changed = before.hash !== after.hash || before.nonBgCount !== after.nonBgCount
  assert(changed, `${msg} (hash ${before.hash} -> ${after.hash}, nonBg ${before.nonBgCount} -> ${after.nonBgCount})`)
}

export async function getPerDivText(page) {
  return page.evaluate(
    () => [...document.querySelectorAll('.statusbar .mono')].find((e) => e.textContent?.endsWith('/ div'))?.textContent ?? ''
  )
}

export async function getViewWindowSignature(page) {
  return page.evaluate(() => {
    const perDiv = [...document.querySelectorAll('.statusbar .mono')].find((e) => e.textContent?.endsWith('/ div'))?.textContent ?? ''
    const canvas = document.querySelector('.plot canvas')
    const w = canvas?.width ?? 0
    const h = canvas?.height ?? 0
    let hash = 0
    if (canvas && w > 0 && h > 0) {
      const sh = Math.min(h, 40)
      const tmp = document.createElement('canvas')
      tmp.width = w
      tmp.height = sh
      const ctx = tmp.getContext('2d', { willReadFrequently: true })
      if (ctx) {
        ctx.drawImage(canvas, 0, 0, w, sh, 0, 0, w, sh)
        const d = ctx.getImageData(0, 0, w, sh).data
        for (let i = 0; i < d.length; i += 4) hash = ((hash << 5) - hash + d[i] + d[i + 1] + d[i + 2]) | 0
      }
    }
    return { perDiv, rulerHash: hash }
  })
}

export async function dropMarkerA(page, fracX = 0.25) {
  const box = await page.locator('.plot').boundingBox()
  assert(Boolean(box), '.plot boundingBox exists to drop Marker A')
  await page.mouse.click(box.x + box.width * fracX, box.y + 12)
  await page.waitForTimeout(150)
}

export async function getChannelNames(page) {
  const names = await page.locator('.ch-label .ch-name').allInnerTexts()
  if (names.length > 0) return names
  const st = await callEngine(page, 'status')
  return Array.from({ length: st.channels || 8 }, (_, i) => `D${i}`)
}

export async function clickPanelButton(container, regex, desc) {
  const btn = container
    .locator('button, [role="button"]')
    .filter({ hasText: regex })
    .first()
  if ((await btn.count()) > 0) {
    await btn.click()
    await container.page().waitForTimeout(150)
    return btn
  }
  const byTitle = container.locator('button[title]').filter({ hasText: regex }).first()
  assert((await byTitle.count()) > 0, `${desc} button found (${regex})`)
  await byTitle.click()
  await container.page().waitForTimeout(150)
  return byTitle
}

export async function expectAsyncThrows(fn, desc) {
  let threw = false
  try {
    await fn()
  } catch (err) {
    threw = true
    console.log(`ok ${desc} threw expected error: ${err?.message ?? err}`)
  }
  assert(threw, `${desc} must reject/throw`)
}

/**
 * Locate a clickable violation row inside ContractsPanel without matching toolbar/filter buttons
 * (e.g., "Clear", "Add", "Run", "Suggest").
 */
export async function findContractViolationRow(contractsSec) {
  const specific = contractsSec
    .locator(
      '[data-testid*="violation-row"], [data-testid*="violation-item"], [data-testid^="contract-violation-"], .violation-row, .contract-violation, tbody tr'
    )
    .filter({ hasText: /too\s*short|too\s*long|short|long|\b50(?:\.\d+)?\s*ns\b|\b800(?:\.\d+)?\s*ns\b|-300(?:\.\d+)?/i })
    .first()
  if ((await specific.count()) > 0) return specific

  return contractsSec
    .locator(
      'tr, [role="listitem"], button:not(.tab):not([data-testid="contract-suggest-btn"]):not([data-testid="contract-eval-btn"]):not([data-testid="contract-add-btn"]):not([data-testid="contract-save-btn"]):not([data-testid="contract-submit-btn"]), [role="button"]'
    )
    .filter({ hasText: /too\s*short|too\s*long|\b50(?:\.\d+)?\s*ns\b|\b800(?:\.\d+)?\s*ns\b|-300(?:\.\d+)?\s*ns/i })
    .filter({ hasNotText: /^(?:clear|add|run|eval|suggest|auto|save|create|submit|apply|reset|all)\b/i })
    .first()
}

/**
 * Locate a clickable causal trace row inside PipelinePanel without matching generic buttons
 * containing "us" (e.g., "Bus", "Use", "Custom", "Focus", "Pause", "Status").
 */
export async function findPipelineTraceRow(pipeSec) {
  const specific = pipeSec
    .locator(
      '[data-testid*="trace-row"], [data-testid*="trace-item"], [data-testid^="pipeline-trace-"]:not([data-testid="pipeline-trace-btn"]), .trace-row, .pipeline-trace, tbody tr'
    )
    .filter({ hasText: /complete|stalled|clipped|µs|\d\s*(?:us|ms)\b|#\d+/i })
    .first()
  if ((await specific.count()) > 0) return specific

  return pipeSec
    .locator(
      'tr, [role="listitem"], button:not(.tab):not([data-testid="pipeline-suggest-btn"]):not([data-testid="pipeline-trace-btn"]), [role="button"]'
    )
    .filter({ hasText: /complete|stalled|clipped|µs|\d\s*(?:us|ms)\b|#\d+/i })
    .filter({ hasNotText: /^(?:auto|suggest|trace|run|add|clear|remove|delete|reset|bus|use|custom|focus|pause|status)\b/i })
    .first()
}
