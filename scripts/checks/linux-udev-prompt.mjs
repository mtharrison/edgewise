// Linux udev USB permission banner & one-click pkexec setup (issue #185):
// EDGEWISE_PLATFORM=linux node scripts/ui.mjs scripts/checks/linux-udev-prompt.mjs
const expect = (ok, what) => {
  if (!ok) throw new Error(what)
  console.log(`ok ${what}`)
}

export default async ({ page, app, shot }) => {
  await app.evaluate(({ ipcMain }) => {
    const realEngine = ipcMain._invokeHandlers.get('engine')
    const realLinuxUdev = ipcMain._invokeHandlers.get('linux-udev:install')
    const st = (globalThis.__linuxUdevCheck = {
      permissionGranted: false,
      installs: [],
      starts: [],
      realEngine,
      realLinuxUdev
    })

    const fakeBoard = () => ({
      id: 'fx2:0925:3881:77',
      name: 'Saleae Logic (FX2 clone)',
      driver: 'fx2lafw',
      channels: 8,
      samplerates: [1_000_000, 12_000_000, 24_000_000],
      defaultSamplerate: 24_000_000,
      note: null,
      missingFirmware: null
    })

    ipcMain._invokeHandlers.set('engine', async (e, method, args) => {
      if (method === 'listDevices' || method === 'rescanDevices') {
        const list = await realEngine(e, method, args)
        return [fakeBoard(), ...list]
      }
      if (method === 'start') {
        st.starts.push(args[0])
        if (!st.permissionGranted) {
          throw new Error('Opening device: Permission denied (os error 13)')
        }
        return realEngine(e, 'start', [{ ...args[0], deviceId: 'demo', samplerate: 20_000_000 }])
      }
      return realEngine(e, method, args)
    })

    ipcMain._invokeHandlers.set('linux-udev:install', async (_e, deviceName, confirm) => {
      st.installs.push({ deviceName, confirm })
      st.permissionGranted = true
      return { status: 'installed', message: 'Linux USB permissions installed.' }
    })
  })

  try {
    await page.locator('.icon-btn[title="Rescan devices"]').click()
    const deviceSelect = page.locator('.field', { hasText: 'Device' }).locator('select')
    await page.waitForFunction(
      () => Array.from(document.querySelectorAll('select option')).some((o) => o.value === 'fx2:0925:3881:77'),
      null,
      { timeout: 10_000 }
    )
    await deviceSelect.selectOption('fx2:0925:3881:77')

    // First Start attempt fails with Permission denied -> banner appears with one-click Grant USB access.
    await page.locator('.capture-btn').click()
    const banner = page.locator('[data-testid="linux-udev-banner"]')
    const grantBtn = page.locator('[data-testid="linux-udev-grant-btn"]')
    await banner.waitFor({ state: 'visible', timeout: 5_000 })
    expect(await grantBtn.isVisible(), 'One-click "Grant USB access" button is shown')
    await shot('linux-udev-banner')

    // Click Grant USB access -> installs via pkexec IPC stub, rescans, clears banner.
    await grantBtn.click()
    await banner.waitFor({ state: 'hidden', timeout: 5_000 })
    const afterGrant = await app.evaluate(() => ({
      installs: globalThis.__linuxUdevCheck.installs,
      permissionGranted: globalThis.__linuxUdevCheck.permissionGranted
    }))
    expect(afterGrant.installs.length === 1, 'linux-udev:install invoked once')
    expect(afterGrant.installs[0].confirm === false, 'banner launches pkexec directly without extra dialog')
    expect(afterGrant.permissionGranted === true, 'udev rules installed')

    // Next Start attempt succeeds immediately without restart.
    await page.locator('.capture-btn').click()
    await page.waitForFunction(() => document.querySelector('.statusbar')?.innerText.includes('Done'), null, {
      timeout: 15_000
    })
    console.log('ok capture succeeded after granting USB access')
  } finally {
    await app.evaluate(({ ipcMain }) => {
      const st = globalThis.__linuxUdevCheck
      if (!st) return
      ipcMain._invokeHandlers.set('engine', st.realEngine)
      ipcMain._invokeHandlers.set('linux-udev:install', st.realLinuxUdev)
      delete globalThis.__linuxUdevCheck
    })
  }
}
