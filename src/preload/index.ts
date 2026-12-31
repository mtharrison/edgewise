import { contextBridge, ipcRenderer, webUtils } from 'electron'

const appEnv = ipcRenderer.sendSync('app:env') as
  | { appVersion?: string; osInfo?: string; electronVersion?: string }
  | undefined

const bridge = {
  // Electron prefixes errors with "Error invoking remote method 'engine': Error: ". These messages are
  // shown to the user, so take it off.
  call: (method: string, ...args: unknown[]) =>
    ipcRenderer.invoke('engine', method, args).catch((e: Error) => {
      throw new Error(e.message.replace(/^Error invoking remote method '\w+': (\w*Error: )?/, ''))
    }),
  openDialog: (): Promise<string | null> => ipcRenderer.invoke('dialog:open'),
  registerDroppedFile: async (file: File): Promise<string> => {
    const filePath = webUtils.getPathForFile(file)
    if (!filePath) {
      throw new Error(`Could not resolve local path for "${file.name || 'dropped file'}".`)
    }
    return filePath
  },
  saveDialog: (kind: 'sr' | 'vcd' | 'csv' | 'json'): Promise<string | null> => ipcRenderer.invoke('dialog:save', kind),
  saveDebugLog: (defaultFilename: string, content: string): Promise<string | null> =>
    ipcRenderer.invoke('diagnostics:saveDebugLog', defaultFilename, content),
  openExternalUrl: (url: string): Promise<void> => ipcRenderer.invoke('external:openUrl', url),
  copyText: (text: string): Promise<void> => ipcRenderer.invoke('clipboard:write', text),
  openFirmwareFolder: () => ipcRenderer.invoke('firmware:open'),
  chooseFirmware: (file: string): Promise<boolean> => ipcRenderer.invoke('firmware:missing', file),
  installUsbDriver: (deviceId: string, deviceName: string, confirm?: boolean) =>
    ipcRenderer.invoke('winusb:install', deviceId, deviceName, confirm),
  installLinuxUdevRules: (deviceName: string, confirm?: boolean) =>
    ipcRenderer.invoke('linux-udev:install', deviceName, confirm),
  sigrokListDecoders: (forceRefresh?: boolean) => ipcRenderer.invoke('sigrok:listDecoders', forceRefresh),
  sigrokSetDecodersDir: (dir: string | null) => ipcRenderer.invoke('sigrok:setDecodersDir', dir),
  sigrokChooseDecodersDir: () => ipcRenderer.invoke('sigrok:chooseDecodersDir'),
  sigrokAddDecoder: (config: unknown, meta: unknown): Promise<number> => ipcRenderer.invoke('sigrok:addDecoder', config, meta),
  sigrokUpdateDecoder: (id: number, config: unknown): Promise<void> => ipcRenderer.invoke('sigrok:updateDecoder', id, config),
  sigrokRemoveDecoder: (id: number): Promise<void> => ipcRenderer.invoke('sigrok:removeDecoder', id),
  sigrokDecode: (id: number): Promise<{ ok: boolean; cancelled?: boolean; annotationCount: number; error?: string }> =>
    ipcRenderer.invoke('sigrok:decode', id),
  sigrokCancel: (id: number): Promise<void> => ipcRenderer.invoke('sigrok:cancel', id),
  pluginsChooseDecoderFile: (): Promise<{ path: string; source: string } | null> =>
    ipcRenderer.invoke('plugins:chooseDecoderFile'),
  pluginsReadFile: (filePath: string): Promise<string> => ipcRenderer.invoke('plugins:readFile', filePath),
  pluginsRunDecoder: (req: unknown) => ipcRenderer.invoke('plugins:runDecoder', req),
  pluginsRunScript: (req: unknown) => ipcRenderer.invoke('plugins:runScript', req),
  pluginsSaveExport: (artifact: unknown): Promise<string | null> => ipcRenderer.invoke('plugins:saveExport', artifact),
  pluginsLoadSynthesizedVcd: (vcdText: string) => ipcRenderer.invoke('plugins:loadSynthesizedVcd', vcdText),
  confirmClear: (): Promise<boolean> => ipcRenderer.invoke('clear:confirm'),
  onMenu: (cb: (cmd: string) => void) => {
    const h = (_: unknown, cmd: string) => cb(cmd)
    ipcRenderer.on('menu', h)
    return () => ipcRenderer.removeListener('menu', h)
  },
  platform: process.env.EDGEWISE_PLATFORM || process.platform,
  appVersion: appEnv?.appVersion ?? '',
  osInfo: appEnv?.osInfo ?? `${process.platform} (${process.arch})`,
  electronVersion: appEnv?.electronVersion ?? process.versions.electron ?? ''
}

export type Bridge = typeof bridge
contextBridge.exposeInMainWorld('edgewise', bridge)
