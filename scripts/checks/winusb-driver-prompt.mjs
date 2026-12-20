// Windows WinUSB driver setup prompt (issue #116):
// node scripts/ui.mjs scripts/checks/winusb-driver-prompt.mjs
//
// Stubs a Windows FX2 clone missing WinUSB so the banner and one-click
// "Install USB driver" flow can be verified end-to-end in the built Electron app.
const expect = (ok, what) => {
  if (!ok) throw new Error(what)
  console.log(`ok ${what}`)
}

export default async ({ page, app, shot }) => {
  await app.evaluate(({ ipcMain }) => {
    const realEngine = ipcMain._invokeHandlers.get('engine')
    const realWinusb = ipcMain._invokeHandlers.get('winusb:install')
    const st = (globalThis.__winusbCheck = {
      needsDriver: true,
      installs: [],
      starts: [],
      realEngine,
      realWinusb
    })

    const fakeBoard = () => ({
      id: 'fx2:0925:3881:42',
      name: 'Saleae Logic (FX2 clone)',
      driver: 'fx2lafw',
      channels: 8,
      samplerates: [1_000_000, 12_000_000, 24_000_000],
      defaultSamplerate: 24_000_000,
      note: st.needsDriver ? 'Needs Windows WinUSB driver' : null,
      missingFirmware: null,
      needsWinusbDriver: st.needsDriver
    })

    ipcMain._invokeHandlers.set('engine', async (e, method, args) => {
      if (method === 'listDevices' || method === 'rescanDevices') {
        const list = await realEngine(e, method, args)
        return [fakeBoard(), ...list]
      }
      if (method === 'start') {
        st.starts.push(args[0])
        // Forward to demo device so the real engine starts cleanly without FX2 hardware.
        return realEngine(e, 'start', [{ ...args[0], deviceId: 'demo', samplerate: 20_000_000 }])
      }
      return realEngine(e, method, args)
    })

    ipcMain._invokeHandlers.set('winusb:install', async (_e, deviceId, deviceName, confirm) => {
      st.installs.push({ deviceId, deviceName, confirm })
      st.needsDriver = false
      return { status: 'installed', message: `Installed WinUSB driver for ${deviceName}.` }
    })
  })

  try {
    // Trigger a rescan so the stubbed FX2 board appears in the picker.
    await page.locator('.icon-btn[title="Rescan devices"]').click()
    const deviceSelect = page.locator('.field', { hasText: 'Device' }).locator('select')
    await page.waitForFunction(
      () => Array.from(document.querySelectorAll('select option')).some((o) => o.value === 'fx2:0925:3881:42'),
      null,
      { timeout: 10_000 }
    )
    await deviceSelect.selectOption('fx2:0925:3881:42')

    const banner = page.locator('.winusb-banner')
    const installBtn = page.locator('.winusb-install-btn')
    await banner.waitFor({ state: 'visible', timeout: 5_000 })
    expect(await banner.isVisible(), 'WinUSB driver prompt banner is shown for board missing WinUSB')
    expect((await installBtn.innerText()).includes('Install USB driver'), 'One-click "Install USB driver" button is shown')
    await shot('winusb-driver-prompt')

    // Click the one-click "Install USB driver" action.
    await installBtn.click()
    await banner.waitFor({ state: 'hidden', timeout: 5_000 })
    const afterOneClick = await app.evaluate(() => ({
      installs: globalThis.__winusbCheck.installs,
      needsDriver: globalThis.__winusbCheck.needsDriver
    }))
    expect(afterOneClick.installs.length === 1, 'winusb:install invoked once by banner button')
    expect(afterOneClick.installs[0].deviceId === 'fx2:0925:3881:42', 'scoped to selected FX2 device id')
    expect(afterOneClick.installs[0].confirm === false, 'banner button launches UAC helper directly without double dialog')
    expect(afterOneClick.needsDriver === false, 'driver bound and device rescanned automatically')

    // Now test clicking Start directly while missing WinUSB -> prompts with confirm=true, rescans, and starts capture.
    await app.evaluate(() => {
      globalThis.__winusbCheck.needsDriver = true
    })
    await page.locator('.icon-btn[title="Rescan devices"]').click()
    await banner.waitFor({ state: 'visible', timeout: 5_000 })

    await page.locator('.capture-btn').click()
    await banner.waitFor({ state: 'hidden', timeout: 5_000 })
    await page.waitForFunction(() => document.querySelector('.statusbar')?.innerText.includes('Done'), null, {
      timeout: 15_000
    })

    const afterStart = await app.evaluate(() => ({
      installs: globalThis.__winusbCheck.installs,
      starts: globalThis.__winusbCheck.starts
    }))
    expect(afterStart.installs.length === 2 && afterStart.installs[1].confirm === true, 'Start prompts with confirm=true')
    expect(afterStart.starts.length === 1 && afterStart.starts[0].deviceId === 'fx2:0925:3881:42', 'capture starts automatically after driver install without restart')
    await shot('winusb-driver-installed-captured')
  } finally {
    await app.evaluate(({ ipcMain }) => {
      const st = globalThis.__winusbCheck
      if (!st) return
      ipcMain._invokeHandlers.set('engine', st.realEngine)
      ipcMain._invokeHandlers.set('winusb:install', st.realWinusb)
      delete globalThis.__winusbCheck
    })
  }
}
