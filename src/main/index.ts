import { app, BrowserWindow, clipboard, dialog, ipcMain, Menu, shell } from 'electron'
import { createRequire } from 'module'
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'fs'
import { homedir, release } from 'os'
import { join } from 'path'
import { pathToFileURL } from 'url'
import { validateAllowedExternalUrl } from './external-url'
import { resolveWinusbHelperPath, runElevatedWinusbInstall, type WinUsbInstallResult } from './winusb'
import { installLinuxUdevRules, resolveUdevRulesPath, type LinuxUdevInstallResult } from './linux-udev'
import { SigrokHost, type SigrokDecoderConfig, type SigrokDecoderInfo } from './sigrok-host'
import {
  runCustomDecoder,
  runUserScript,
  type CustomDecoderRunRequest,
  type ScriptExportArtifact,
  type ScriptRunRequest
} from './custom-plugins'

// Dev hook: expose the DevTools protocol for automated UI checks.
if (process.env.EDGEWISE_CDP_PORT) app.commandLine.appendSwitch('remote-debugging-port', process.env.EDGEWISE_CDP_PORT)

const nativePath = app.isPackaged
  ? join(process.resourcesPath, 'native', 'logic.node')
  : join(app.getAppPath(), 'native', 'logic.node')
const { Engine } = createRequire(__filename)(nativePath)
const engine = new Engine()

// Methods the renderer may call. Everything else stays in the main process.
const ENGINE_METHODS = new Set([
  'listDevices', 'rescanDevices', 'listSerialPorts', 'connectSerialDevice', 'disconnectSerialDevice', 'setPairedSerialDevices', 'listPairedSerialIssues', 'hardwareTrace', 'sigrokStatus', 'start', 'stop', 'clear', 'setGlitchFilter', 'setSamplerate', 'status',
  'render', 'samples', 'analogRender', 'analogSamples', 'analogValueAt', 'analogRange', 'measure', 'findEdge', 'burstAt',
  'channelStats', 'autoDetect', 'autoDetectWithNames', 'detectUartBaud', 'findAnomalies', 'diagnosticReport',
  'addDecoder', 'updateDecoder', 'removeDecoder', 'decode', 'decoderRows', 'decoderBusy', 'decoderFrames',
  'annotations', 'annotationPage', 'annotationPageFiltered', 'annotationTerminal', 'annotationIndex', 'segmentPage', 'segmentDetail', 'exportAnnotations',
  'pinReference', 'loadReferenceFile', 'clearReference', 'referenceStatus', 'referenceRender', 'computeDiff',
  'suggestTimingContracts', 'evaluateTimingContracts',
  'suggestPipelines', 'tracePipeline',
  'load', 'loadSession', 'loadSrWithRate', 'save', 'exportVcd',
  'inspectSim', 'loadSim', 'simMeta', 'scalarStates', 'busSpans', 'busValueAt'
])

const userFirmwareDir = join(app.getPath('userData'), 'firmware')
const sigrokWorkerPath = app.isPackaged
  ? join(process.resourcesPath, 'sigrok-host', 'worker.py')
  : join(app.getAppPath(), 'resources', 'sigrok-host', 'worker.py')
const sigrokHost = new SigrokHost({
  workerScript: sigrokWorkerPath,
  userDataDir: app.getPath('userData'),
  resourcesDir: process.resourcesPath ?? null,
  appPath: app.getAppPath()
})

function firmwareDirs(): string[] {
  const dirs = [userFirmwareDir, join(process.resourcesPath ?? '', 'firmware')]
  // Reuse firmware shipped with PulseView if it is installed.
  try {
    for (const a of readdirSync('/Applications')) {
      if (/pulseview/i.test(a)) dirs.push(join('/Applications', a, 'Contents/share/sigrok-firmware'))
    }
  } catch {}
  dirs.push(
    '/opt/homebrew/share/sigrok-firmware',
    '/usr/local/share/sigrok-firmware',
    '/usr/share/sigrok-firmware',
    join(homedir(), '.local/share/sigrok-firmware')
  )
  return dirs.filter((d) => existsSync(d))
}

let win: BrowserWindow | null = null

/**
 * Asks for a folder holding the missing firmware `file` and copies its `.fw` files
 * into the user firmware folder, so later launches find them too. Resolves false if
 * the user cancels.
 */
async function chooseFirmware(file: string): Promise<boolean> {
  if (file.startsWith('saleae-logic8')) return importSaleaeFirmware()
  let detail = 'Download sigrok-firmware-fx2lafw, then choose the folder that contains the .fw files.'
  for (;;) {
    const r = await dialog.showMessageBox(win!, {
      type: 'warning',
      message: `Firmware ${file} not found`,
      detail,
      buttons: ['Choose Folder…', 'Cancel'],
      defaultId: 0,
      cancelId: 1
    })
    if (r.response !== 0) return false
    const pick = await dialog.showOpenDialog(win!, { properties: ['openDirectory'] })
    if (pick.canceled || !pick.filePaths[0]) return false
    const dir = pick.filePaths[0]
    if (!existsSync(join(dir, file))) {
      detail = `${dir} doesn't contain ${file}. Choose the folder from sigrok-firmware-fx2lafw that contains the .fw files.`
      continue
    }
    for (const f of readdirSync(dir)) {
      if (f.endsWith('.fw')) copyFileSync(join(dir, f), join(userFirmwareDir, f))
    }
    engine.setFirmwareDirs(firmwareDirs())
    return true
  }
}

/**
 * Asks before copying Saleae's Logic 8 firmware out of an installed Saleae Logic 2
 * into the user firmware folder. Nothing is read from Logic 2 unless the user
 * agrees here. Resolves false if the user cancels or the import fails.
 */
async function importSaleaeFirmware(): Promise<boolean> {
  if (!win) return false
  const r = await dialog.showMessageBox(win, {
    type: 'question',
    message: 'Import Saleae Logic 8 firmware from Saleae Logic 2?',
    detail:
      'The Logic 8 needs firmware that Edgewise does not include. Edgewise can copy it from ' +
      'the copy of Saleae Logic 2 installed on this computer into its own firmware folder.\n\n' +
      'Those files belong to Saleae and are governed by the Saleae Software License Agreement. ' +
      'Review the license to confirm your use is permitted before continuing.\n\n' +
      'Edgewise is not affiliated with or endorsed by Saleae.',
    buttons: ['Import', 'Cancel', 'View License'],
    defaultId: 1,
    cancelId: 1
  })
  if (r.response === 2) {
    shell.openExternal('https://www.saleae.com/support/community-contact/license')
    return importSaleaeFirmware()
  }
  if (r.response !== 0) return false
  try {
    mkdirSync(userFirmwareDir, { recursive: true })
    engine.setFirmwareDirs(firmwareDirs())
    engine.importSaleaeFirmware()
    return true
  } catch (e) {
    const msg = String((e as Error).message ?? e)
    const notFound = msg.includes("wasn't found")
    const locateHint =
      process.platform === 'linux'
        ? 'Locate your Saleae Logic 2 AppImage (e.g. Logic-2.x-linux-x64.AppImage), the Logic executable, or libgraph_server_shared.so to import the firmware.'
        : 'Locate your Saleae Logic 2 application or libgraph_server_shared library to import the firmware.'
    const locate = await dialog.showMessageBox(win, {
      type: notFound ? 'warning' : 'error',
      message: notFound
        ? "Saleae Logic 2 wasn't found automatically"
        : 'Could not import Saleae Logic 8 firmware',
      detail: notFound ? locateHint : `${msg}\n\n${locateHint}`,
      buttons: ['Locate Logic 2…', 'Cancel'],
      defaultId: 0,
      cancelId: 1
    })
    if (locate.response !== 0) return false
    const pick = await dialog.showOpenDialog(win, {
      title: 'Locate Saleae Logic 2',
      properties: process.platform === 'darwin' ? ['openFile', 'openDirectory'] : ['openFile'],
      filters: [
        { name: 'Saleae Logic 2 (AppImage / library)', extensions: ['AppImage', 'appimage', 'so', 'dylib', 'dll'] },
        { name: 'All Files', extensions: ['*'] }
      ]
    })
    if (pick.canceled || !pick.filePaths[0]) return false
    try {
      engine.importSaleaeFirmware(pick.filePaths[0])
      return true
    } catch (e2) {
      dialog.showErrorBox('Could not import Saleae Logic 8 firmware', String((e2 as Error).message ?? e2))
      return false
    }
  }
}

async function installWinusbDriver(
  deviceId: string,
  deviceName: string,
  confirmPrompt = false
): Promise<WinUsbInstallResult> {
  if (confirmPrompt && win) {
    const r = await dialog.showMessageBox(win, {
      type: 'question',
      message: `Install Windows USB driver for ${deviceName}?`,
      detail:
        'Edgewise needs Windows\' built-in WinUSB driver to open this logic analyzer.\n\n' +
        'Edgewise will run its bundled WinUSB helper with administrator approval (UAC) strictly for this supported analyzer — no Zadig required. Devices already bound to WinUSB are skipped safely.',
      buttons: ['Install USB driver', 'Cancel'],
      defaultId: 0,
      cancelId: 1
    })
    if (r.response !== 0) {
      return { status: 'cancelled', message: 'USB driver installation was cancelled.' }
    }
  }
  const helperPath = resolveWinusbHelperPath(app.isPackaged, process.resourcesPath ?? '', app.getAppPath())
  return runElevatedWinusbInstall(deviceId, { helperPath })
}

async function installLinuxUdevHandler(
  deviceName: string,
  confirmPrompt = false
): Promise<LinuxUdevInstallResult> {
  if (confirmPrompt && win) {
    const r = await dialog.showMessageBox(win, {
      type: 'question',
      message: `Grant Linux USB access for ${deviceName}?`,
      detail:
        'Linux requires a udev rule so non-root users can open USB logic analyzers.\n\n' +
        'Edgewise will install its bundled 60-edgewise.rules into /etc/udev/rules.d/ using administrator approval (pkexec) and reload udev rules immediately.',
      buttons: ['Grant USB access', 'Cancel'],
      defaultId: 0,
      cancelId: 1
    })
    if (r.response !== 0) {
      return { status: 'cancelled', message: 'USB permission setup was cancelled.' }
    }
  }
  const rulesPath = resolveUdevRulesPath(app.isPackaged, process.resourcesPath ?? '', app.getAppPath())
  return installLinuxUdevRules({ rulesPath })
}

function send(cmd: string) {
  win?.webContents.send('menu', cmd)
}

function buildMenu() {
  const isMac = process.platform === 'darwin'
  const template: Electron.MenuItemConstructorOptions[] = [
    ...(isMac ? [{ role: 'appMenu' as const }] : []),
    {
      label: 'File',
      submenu: [
        { label: 'Open…', accelerator: 'CmdOrCtrl+O', click: () => send('open') },
        { label: 'Save As…', accelerator: 'CmdOrCtrl+S', click: () => send('save') },
        { label: 'Export VCD…', accelerator: 'CmdOrCtrl+E', click: () => send('export') },
        { type: 'separator' },
        { label: 'Export Decoded CSV…', click: () => send('exportCsv') },
        { label: 'Export Decoded JSON…', click: () => send('exportJson') },
        { label: 'Copy Diagnostic Report', accelerator: 'CmdOrCtrl+Shift+C', click: () => send('copyReport') },
        { type: 'separator' },
        { label: 'Open Firmware Folder', click: () => shell.openPath(userFirmwareDir) },
        { type: 'separator' },
        isMac ? { role: 'close' } : { role: 'quit' }
      ]
    },
    { role: 'editMenu' },
    {
      label: 'Capture',
      submenu: [
        { label: 'Start / Stop', accelerator: 'CmdOrCtrl+R', click: () => send('toggle') },
        { label: 'Connect Serial Device…', click: () => send('connectSerial') },
        { label: 'Auto-Detect Protocols', accelerator: 'CmdOrCtrl+Shift+A', click: () => send('autoDetect') },
        { label: 'Command Palette…', accelerator: 'CmdOrCtrl+K', click: () => send('palette') },
        { label: 'Zoom to Fit', accelerator: 'CmdOrCtrl+0', click: () => send('fit') },
        { type: 'separator' },
        { label: 'Reset Capture Settings', click: () => send('reset') }
      ]
    },
    { role: 'viewMenu' },
    { role: 'windowMenu' },
    {
      label: 'Help',
      role: 'help',
      submenu: [{ label: 'Report Issue with Debug Log…', click: () => send('reportIssue') }]
    }
  ]
  Menu.setApplicationMenu(Menu.buildFromTemplate(template))
}

function createWindow() {
  win = new BrowserWindow({
    width: 1480,
    height: 920,
    minWidth: 960,
    minHeight: 600,
    show: false,
    backgroundColor: '#0a0b0f',
    titleBarStyle: process.platform === 'darwin' ? 'hiddenInset' : 'default',
    trafficLightPosition: { x: 16, y: 18 },
    webPreferences: { preload: join(__dirname, '../preload/index.js') }
  })
  win.once('ready-to-show', () => win?.show())
  win.on('closed', () => (win = null))
  win.webContents.on('will-navigate', (event, url) => {
    const devUrl = process.env.ELECTRON_RENDERER_URL
    if (devUrl && url.startsWith(devUrl)) return
    const rendererFile = pathToFileURL(join(__dirname, '../renderer/index.html')).href
    if (url === rendererFile || url.startsWith(`${rendererFile}#`)) return
    event.preventDefault()
  })
  if (process.env.ELECTRON_RENDERER_URL) win.loadURL(process.env.ELECTRON_RENDERER_URL)
  else win.loadFile(join(__dirname, '../renderer/index.html'))
}

const SAVE_FILTERS: Record<'sr' | 'vcd' | 'csv' | 'json', { defaultPath: string; name: string; ext: string }> = {
  sr: { defaultPath: 'capture.sr', name: 'sigrok session', ext: 'sr' },
  vcd: { defaultPath: 'capture.vcd', name: 'Value Change Dump', ext: 'vcd' },
  csv: { defaultPath: 'decoded.csv', name: 'CSV (Decoded Protocol Data)', ext: 'csv' },
  json: { defaultPath: 'decoded.json', name: 'JSON (Decoded Protocol Data)', ext: 'json' }
}

app.whenReady().then(() => {
  mkdirSync(userFirmwareDir, { recursive: true })
  engine.setFirmwareDirs(firmwareDirs())
  // Until #58 adds a setting for it; unset means search PATH and the usual folders.
  engine.setSigrokPath(process.env.EDGEWISE_SIGROK_CLI || null)

  ipcMain.on('app:env', (event) => {
    event.returnValue = {
      appVersion: app.getVersion(),
      osInfo: `${process.platform} ${release()} (${process.arch})`,
      electronVersion: process.versions.electron ?? ''
    }
  })
  ipcMain.handle('engine', (_e, method: string, args: unknown[]) => {
    if (!ENGINE_METHODS.has(method)) throw new Error(`Unknown engine method ${method}`)
    return engine[method](...args)
  })
  ipcMain.handle('diagnostics:saveDebugLog', async (_e, defaultFilename: string, content: string) => {
    if (!win) return null
    if (typeof content !== 'string') throw new Error('Invalid debug log content')
    const safeName =
      typeof defaultFilename === 'string' && defaultFilename.trim()
        ? defaultFilename.replace(/[\\/:*?"<>|]/g, '-').trim()
        : 'edgewise-debug-log.txt'
    const r = await dialog.showSaveDialog(win, {
      title: 'Save Edgewise Debug Log',
      defaultPath: safeName,
      filters: [
        { name: 'Debug Log', extensions: ['txt', 'log'] },
        { name: 'All Files', extensions: ['*'] }
      ]
    })
    if (r.canceled || !r.filePath) return null
    writeFileSync(r.filePath, content, 'utf8')
    return r.filePath
  })
  ipcMain.handle('external:openUrl', async (_e, url: string) => {
    const safeUrl = validateAllowedExternalUrl(url)
    await shell.openExternal(safeUrl)
  })
  ipcMain.handle('dialog:open', async () => {
    const r = await dialog.showOpenDialog(win!, {
      filters: [
        { name: 'Captures & Simulations', extensions: ['sr', 'fst', 'vcd', 'ghw', 'csv'] },
        { name: 'Simulation Waveforms (FST / VCD / GHW)', extensions: ['fst', 'vcd', 'ghw'] },
        { name: 'CSV Waveform Export', extensions: ['csv'] },
        { name: 'sigrok session', extensions: ['sr'] }
      ],
      properties: ['openFile']
    })
    return r.canceled ? null : r.filePaths[0]
  })
  ipcMain.handle('dialog:save', async (_e, kind: 'sr' | 'vcd' | 'csv' | 'json') => {
    const f = SAVE_FILTERS[kind] ?? SAVE_FILTERS.sr
    const r = await dialog.showSaveDialog(win!, {
      defaultPath: f.defaultPath,
      filters: [{ name: f.name, extensions: [f.ext] }]
    })
    return r.canceled ? null : r.filePath
  })
  ipcMain.handle('clipboard:write', (_e, text: string) => clipboard.writeText(text))
  ipcMain.handle('firmware:open', () => shell.openPath(userFirmwareDir))
  ipcMain.handle('firmware:missing', (_e, file: string) => chooseFirmware(file))
  ipcMain.handle('winusb:install', (_e, deviceId: string, deviceName: string, confirm?: boolean) =>
    installWinusbDriver(deviceId, deviceName, Boolean(confirm))
  )
  ipcMain.handle('linux-udev:install', (_e, deviceName: string, confirm?: boolean) =>
    installLinuxUdevHandler(deviceName, Boolean(confirm))
  )
  ipcMain.handle('sigrok:listDecoders', (_e, forceRefresh?: boolean) => sigrokHost.listDecoders(Boolean(forceRefresh)))
  ipcMain.handle('sigrok:setDecodersDir', (_e, dir: string | null) => {
    sigrokHost.setCustomDir(dir)
    return sigrokHost.listDecoders(true)
  })
  ipcMain.handle('sigrok:chooseDecodersDir', async () => {
    if (!win) return null
    const pick = await dialog.showOpenDialog(win, {
      title: 'Choose sigrok protocol decoders folder',
      properties: ['openDirectory']
    })
    if (pick.canceled || !pick.filePaths[0]) return null
    sigrokHost.setCustomDir(pick.filePaths[0])
    return sigrokHost.listDecoders(true)
  })
  ipcMain.handle('sigrok:addDecoder', (_e, config: SigrokDecoderConfig, meta: SigrokDecoderInfo) =>
    sigrokHost.addEngineInstance(engine, config, meta)
  )
  ipcMain.handle('sigrok:updateDecoder', (_e, id: number, config: SigrokDecoderConfig) =>
    sigrokHost.updateEngineInstance(engine, id, config)
  )
  ipcMain.handle('sigrok:removeDecoder', (_e, id: number) => sigrokHost.removeEngineInstance(engine, id))
  ipcMain.handle('sigrok:decode', (_e, id: number) => sigrokHost.decodeEngineInstance(engine, id))
  ipcMain.handle('sigrok:cancel', (_e, id: number) => sigrokHost.cancelEngineInstance(engine, id))
  ipcMain.handle('plugins:chooseDecoderFile', async () => {
    if (!win) return null
    const pick = await dialog.showOpenDialog(win, {
      title: 'Open custom protocol decoder (.js)',
      filters: [{ name: 'JavaScript decoder', extensions: ['js', 'mjs'] }],
      properties: ['openFile']
    })
    if (pick.canceled || !pick.filePaths[0]) return null
    const filePath = pick.filePaths[0]
    return { path: filePath, source: readFileSync(filePath, 'utf8') }
  })
  ipcMain.handle('plugins:readFile', (_e, filePath: string) => {
    if (typeof filePath !== 'string' || !filePath) throw new Error('Invalid file path')
    return readFileSync(filePath, 'utf8')
  })
  ipcMain.handle('plugins:runDecoder', (_e, req: CustomDecoderRunRequest) => runCustomDecoder(engine, req))
  ipcMain.handle('plugins:runScript', (_e, req: ScriptRunRequest) => runUserScript(engine, req))
  ipcMain.handle('plugins:saveExport', async (_e, artifact: ScriptExportArtifact) => {
    if (!win) return null
    const r = await dialog.showSaveDialog(win, {
      defaultPath: artifact.filename || 'export.txt'
    })
    if (r.canceled || !r.filePath) return null
    if (artifact.encoding === 'base64') {
      writeFileSync(r.filePath, Buffer.from(artifact.content, 'base64'))
    } else {
      writeFileSync(r.filePath, artifact.content, 'utf8')
    }
    return r.filePath
  })
  ipcMain.handle('plugins:loadSynthesizedVcd', (_e, vcdText: string) => {
    if (typeof vcdText !== 'string' || !vcdText.includes('$timescale') || !vcdText.includes('$enddefinitions')) {
      throw new Error('Invalid VCD capture text')
    }
    const tmpPath = join(app.getPath('temp'), `edgewise-synth-${Date.now()}.vcd`)
    writeFileSync(tmpPath, vcdText, 'utf8')
    const names = engine.load(tmpPath)
    return { names: Array.isArray(names) ? names : [], session: null }
  })
  ipcMain.handle('clear:confirm', async () => {
    const r = await dialog.showMessageBox(win!, {
      type: 'question',
      message: 'Clear the capture?',
      detail: 'The captured samples will be discarded.',
      buttons: ['Clear', 'Cancel'],
      defaultId: 1,
      cancelId: 1
    })
    return r.response === 0
  })

  buildMenu()
  createWindow()
  app.on('activate', () => BrowserWindow.getAllWindows().length === 0 && createWindow())
})

app.on('before-quit', () => {
  sigrokHost.dispose()
})

app.on('window-all-closed', () => {
  engine.stop()
  sigrokHost.dispose()
  if (process.platform !== 'darwin') app.quit()
})
