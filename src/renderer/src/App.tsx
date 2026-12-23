import { useEffect } from 'react'
import { bridge, engine } from './api'
import {
  addBookmark,
  centerOn,
  clearMarkers,
  copyDiagnosticReport,
  exportDecoded,
  fit,
  initSigrokHost,
  isBusy,
  jumpToTrigger,
  openFile,
  pageBy,
  panBy,
  pollStatus,
  refreshDevices,
  resetSettings,
  restoreSettings,
  runAutoDetect,
  saveFile,
  setNamedMarker,
  stepSegment,
  toggleCapture,
  zoomAt
} from './actions'
import { CommandPalette } from './components/CommandPalette'
import { ScriptsModal } from './components/ScriptsModal'
import { Overview } from './components/Overview'
import { RightPanel } from './components/RightPanel'
import { SignalPickerModal } from './components/SignalPickerModal'
import { StatusBar } from './components/StatusBar'
import { LinuxUdevBanner, OverrunRetryBanner, TopBar, WinUsbDriverBanner } from './components/TopBar'
import { Waveform } from './components/Waveform'
import { load, save, toSaved } from './settings'
import { get, set, syncSystemTheme, useStore } from './store'

async function jumpEdge(forward: boolean) {
  const { hover, channels, view, plotWidth } = get()
  const ch = hover?.channel ?? channels.find((c) => c.visible)?.index
  if (ch === undefined) return
  const from = hover?.sample ?? view.start + (view.spp * plotWidth) / 2
  const edge = await engine.findEdge(ch, Math.round(from), forward)
  if (edge === null) return
  centerOn(edge)
  const v = get().view
  set({ hover: { sample: edge, channel: ch, x: (edge - v.start) / v.spp, y: hover?.y ?? 0 } })
}

function onKey(e: KeyboardEvent) {
  const mod = bridge.platform === 'darwin' ? e.metaKey : e.ctrlKey
  if (mod && e.key.toLowerCase() === 'k') {
    e.preventDefault()
    set({ paletteOpen: !get().paletteOpen })
    return
  }
  if (mod && e.shiftKey && e.key.toLowerCase() === 'a') {
    e.preventDefault()
    runAutoDetect()
    return
  }
  if (mod && e.shiftKey && e.key.toLowerCase() === 'c') {
    e.preventDefault()
    copyDiagnosticReport()
    return
  }
  const t = e.target as HTMLElement | null
  if (t?.closest('input, select, textarea') || t?.isContentEditable || e.metaKey || e.ctrlKey || e.altKey) return
  if (get().paletteOpen || get().simPicker || get().scriptsOpen) return
  const { plotWidth, hover, view, status } = get()
  const mid = hover?.x ?? plotWidth / 2
  switch (e.key) {
    case ' ':
      e.preventDefault()
      toggleCapture()
      break
    case 'f':
      set({ follow: false })
      fit()
      break
    case '=':
    case '+':
      zoomAt(0.5, mid)
      break
    case '-':
      zoomAt(2, mid)
      break
    case 'ArrowLeft':
      if (e.shiftKey) {
        e.preventDefault()
        pageBy(-1)
      } else {
        panBy(-plotWidth * 0.2)
      }
      break
    case 'ArrowRight':
      if (e.shiftKey) {
        e.preventDefault()
        pageBy(1)
      } else {
        panBy(plotWidth * 0.2)
      }
      break
    case 'PageUp':
      e.preventDefault()
      pageBy(-1)
      break
    case 'PageDown':
      e.preventDefault()
      pageBy(1)
      break
    case 't':
    case 'T':
      jumpToTrigger()
      break
    case 'a':
    case 'A':
      if (hover) setNamedMarker('A', hover.sample)
      break
    case 'b':
    case 'B':
      if (hover) setNamedMarker('B', hover.sample)
      break
    case 'm':
    case 'M':
      if (status.samples > 0) addBookmark(hover?.sample ?? view.start + (view.spp * plotWidth) / 2)
      break
    case 'Escape':
      clearMarkers()
      break
    case '[':
      jumpEdge(false)
      break
    case ']':
      jumpEdge(true)
      break
    case '{':
      e.preventDefault()
      void stepSegment(-1)
      break
    case '}':
      e.preventDefault()
      void stepSegment(1)
      break
  }
}

export function App() {
  useEffect(() => {
    syncSystemTheme()
    const mq = typeof window.matchMedia === 'function' ? window.matchMedia('(prefers-color-scheme: light)') : null
    const onScheme = () => syncSystemTheme()
    mq?.addEventListener?.('change', onScheme)

    // Save only once the saved settings are restored, so start-up defaults never overwrite them.
    let offSave = () => {}
    const startSaving = () => {
      let last = JSON.stringify(toSaved(get()))
      offSave = useStore.subscribe((s) => {
        const saved = toSaved(s)
        const text = JSON.stringify(saved)
        if (text === last) return
        last = text
        save(saved)
      })
    }
    restoreSettings(load())
    void initSigrokHost()
    refreshDevices({ rescan: true }).then(startSaving, startSaving)
    let timer: ReturnType<typeof setTimeout>
    let lastScan = performance.now()
    const tick = async () => {
      try {
        await pollStatus()
        const s = get().status
        if (!isBusy(s) && performance.now() - lastScan > 3000) {
          lastScan = performance.now()
          refreshDevices()
        }
      } finally {
        const s = get().status
        timer = setTimeout(tick, isBusy(s) || s.decoding ? 50 : 400)
      }
    }
    tick()
    window.addEventListener('keydown', onKey)
    const offMenu = bridge.onMenu((cmd) => {
      if (cmd === 'open') openFile()
      else if (cmd === 'save') saveFile('sr')
      else if (cmd === 'export') saveFile('vcd')
      else if (cmd === 'exportCsv') exportDecoded('csv', null)
      else if (cmd === 'exportJson') exportDecoded('json', null)
      else if (cmd === 'copyReport') copyDiagnosticReport()
      else if (cmd === 'autoDetect') runAutoDetect()
      else if (cmd === 'palette') set({ paletteOpen: !get().paletteOpen })
      else if (cmd === 'toggle') toggleCapture()
      else if (cmd === 'fit') fit()
      else if (cmd === 'reset') resetSettings()
    })
    return () => {
      mq?.removeEventListener?.('change', onScheme)
      offSave()
      clearTimeout(timer)
      window.removeEventListener('keydown', onKey)
      offMenu()
    }
  }, [])

  return (
    <div className="app">
      <div className="app-header">
        <TopBar />
        <WinUsbDriverBanner />
        <LinuxUdevBanner />
        <OverrunRetryBanner />
      </div>
      <Overview />
      <main className="main">
        <Waveform />
        <RightPanel />
      </main>
      <StatusBar />
      <CommandPalette />
      <SignalPickerModal />
      <ScriptsModal />
    </div>
  )
}
