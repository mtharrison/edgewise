import { useEffect, useState } from 'react'
import { bridge, engine } from './api'
import {
  addBookmark,
  centerOn,
  clearMarkers,
  copyDiagnosticReport,
  exportDecoded,
  fit,
  initPairedSerialDevices,
  initSigrokHost,
  isBusy,
  jumpToTrigger,
  loadWebDemo,
  openDroppedFiles,
  openFile,
  openIssueReportModal,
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
import { IssueReportModal } from './components/IssueReportModal'
import { ScriptsModal } from './components/ScriptsModal'
import { Overview } from './components/Overview'
import { RightPanel } from './components/RightPanel'
import { SignalPickerModal } from './components/SignalPickerModal'
import { StatusBar } from './components/StatusBar'
import { LinuxUdevBanner, OverrunRetryBanner, PairedSerialIssueBanner, TopBar, WinUsbDriverBanner } from './components/TopBar'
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

export function onKey(e: KeyboardEvent) {
  const mod = bridge.platform === 'darwin' ? e.metaKey : e.ctrlKey
  if (mod && e.key.toLowerCase() === 'k') {
    e.preventDefault()
    set({ paletteOpen: !get().paletteOpen })
    return
  }
  if (bridge.readOnly && mod && e.key.toLowerCase() === 'o') {
    e.preventDefault()
    void openFile()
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
  if (get().paletteOpen || get().serialConnectOpen || get().simPicker || get().scriptsOpen || get().issueReportOpen) return
  const { plotWidth, hover, view, status } = get()
  const mid = hover?.x ?? plotWidth / 2
  switch (e.key) {
    case ' ':
      e.preventDefault()
      if (e.repeat) return
      if (!bridge.readOnly) toggleCapture()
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
  const [draggingFile, setDraggingFile] = useState(false)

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
    let timer: ReturnType<typeof setTimeout> | undefined
    if (bridge.readOnly) {
      void refreshDevices().then(() => loadWebDemo()).then(startSaving, startSaving)
    } else {
      void initSigrokHost()
      initPairedSerialDevices()
        .catch(() => {})
        .then(() => refreshDevices({ rescan: true }))
        .then(startSaving, startSaving)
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
    }
    window.addEventListener('keydown', onKey)

    let dragDepth = 0
    const isFileDrag = (e: DragEvent) => Array.from(e.dataTransfer?.types ?? []).includes('Files')
    const resetDrag = () => {
      dragDepth = 0
      setDraggingFile(false)
    }
    const onDragEnter = (e: DragEvent) => {
      if (!isFileDrag(e)) return
      e.preventDefault()
      dragDepth += 1
      setDraggingFile(true)
    }
    const onDragOver = (e: DragEvent) => {
      if (!isFileDrag(e)) return
      e.preventDefault()
      if (e.dataTransfer) e.dataTransfer.dropEffect = 'copy'
    }
    const onDragLeave = (e: DragEvent) => {
      if (!isFileDrag(e)) return
      dragDepth = Math.max(0, dragDepth - 1)
      if (dragDepth === 0) setDraggingFile(false)
    }
    const onDrop = (e: DragEvent) => {
      if (!isFileDrag(e)) return
      e.preventDefault()
      resetDrag()
      if (e.dataTransfer?.files?.length) void openDroppedFiles(e.dataTransfer.files)
    }
    window.addEventListener('dragenter', onDragEnter)
    window.addEventListener('dragover', onDragOver)
    window.addEventListener('dragleave', onDragLeave)
    window.addEventListener('drop', onDrop)
    window.addEventListener('dragend', resetDrag)
    window.addEventListener('blur', resetDrag)
    // Prevent horizontal trackpad/touch swipes from triggering browser Back/Forward navigation
    // (especially in Safari and when wheel events hit gutter/header/edges outside .plot).
    const onGlobalWheel = (e: WheelEvent) => {
      if (e.deltaX === 0) return
      let el = e.target as HTMLElement | null
      while (el && el !== document.body && el !== document.documentElement) {
        const overflowX = getComputedStyle(el).overflowX
        if ((overflowX === 'auto' || overflowX === 'scroll') && el.scrollWidth > el.clientWidth) {
          const canScrollLeft = e.deltaX < 0 && el.scrollLeft > 0
          const canScrollRight = e.deltaX > 0 && el.scrollLeft + el.clientWidth < el.scrollWidth - 1
          if (canScrollLeft || canScrollRight) return
        }
        el = el.parentElement
      }
      e.preventDefault()
    }
    if (bridge.readOnly) {
      window.addEventListener('wheel', onGlobalWheel, { passive: false })
    }

    const offMenu = bridge.onMenu((cmd) => {
      if (cmd === 'open') openFile()
      else if (cmd === 'save') saveFile('sr')
      else if (cmd === 'export') saveFile('vcd')
      else if (cmd === 'exportCsv') exportDecoded('csv', null)
      else if (cmd === 'exportJson') exportDecoded('json', null)
      else if (cmd === 'copyReport') copyDiagnosticReport()
      else if (cmd === 'reportIssue') openIssueReportModal()
      else if (cmd === 'autoDetect') runAutoDetect()
      else if (cmd === 'palette') set({ paletteOpen: !get().paletteOpen })
      else if (cmd === 'connectSerial') {
        if (!bridge.readOnly) set({ serialConnectOpen: true })
      } else if (cmd === 'toggle') {
        if (!bridge.readOnly) toggleCapture()
      } else if (cmd === 'fit') fit()
      else if (cmd === 'reset') resetSettings()
    })
    return () => {
      mq?.removeEventListener?.('change', onScheme)
      offSave()
      if (timer !== undefined) clearTimeout(timer)
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('dragenter', onDragEnter)
      window.removeEventListener('dragover', onDragOver)
      window.removeEventListener('dragleave', onDragLeave)
      window.removeEventListener('drop', onDrop)
      window.removeEventListener('dragend', resetDrag)
      window.removeEventListener('blur', resetDrag)
      if (bridge.readOnly) {
        window.removeEventListener('wheel', onGlobalWheel)
      }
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
        <PairedSerialIssueBanner />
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
      <IssueReportModal />
      {draggingFile && (
        <div className="file-drop-overlay" data-testid="file-drop-overlay" aria-hidden="true">
          <div className="file-drop-card">
            <div className="file-drop-title">
              {bridge.readOnly ? 'Drop capture to inspect locally' : 'Drop capture to open'}
            </div>
            <div className="file-drop-sub">
              {bridge.readOnly
                ? '.sr, .csv, .fst, .vcd, or .ghw — 100% local in your browser, nothing is uploaded'
                : '.sr, .csv, .fst, .vcd, or .ghw'}
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
