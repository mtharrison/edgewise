import { contextBridge, ipcRenderer } from 'electron'

const bridge = {
  call: (method: string, ...args: unknown[]) => ipcRenderer.invoke('engine', method, args),
  openDialog: (): Promise<string | null> => ipcRenderer.invoke('dialog:open'),
  saveDialog: (kind: 'sr' | 'vcd' | 'csv' | 'json'): Promise<string | null> => ipcRenderer.invoke('dialog:save', kind),
  copyText: (text: string): Promise<void> => ipcRenderer.invoke('clipboard:write', text),
  openFirmwareFolder: () => ipcRenderer.invoke('firmware:open'),
  chooseFirmware: (file: string): Promise<boolean> => ipcRenderer.invoke('firmware:missing', file),
  installUsbDriver: (deviceId: string, deviceName: string, confirm?: boolean) =>
    ipcRenderer.invoke('winusb:install', deviceId, deviceName, confirm),
  confirmClear: (): Promise<boolean> => ipcRenderer.invoke('clear:confirm'),
  onMenu: (cb: (cmd: string) => void) => {
    const h = (_: unknown, cmd: string) => cb(cmd)
    ipcRenderer.on('menu', h)
    return () => ipcRenderer.removeListener('menu', h)
  },
  platform: process.platform
}

export type Bridge = typeof bridge
contextBridge.exposeInMainWorld('edgewise', bridge)
