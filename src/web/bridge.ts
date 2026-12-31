import initWasm, { WasmEngine } from '@edgewise-wasm'
import { validateAllowedExternalUrl } from '../main/external-url'
import type { WebCustomDecoderHost, WebEnginePluginBridge } from './custom-decoder-host'

function isMac(): boolean {
  return typeof navigator !== 'undefined' && /mac/i.test(navigator.platform || navigator.userAgent)
}

function parseJson<T>(raw: string): T {
  return JSON.parse(raw) as T
}

function createHiddenFileInput(accept = '.sr,.csv,.fst,.vcd,.ghw', testId = 'web-file-input'): HTMLInputElement {
  const existing = document.querySelector<HTMLInputElement>(`input[data-testid="${testId}"]`)
  if (existing) return existing
  const input = document.createElement('input')
  input.type = 'file'
  input.accept = accept
  input.setAttribute('data-testid', testId)
  input.style.position = 'fixed'
  input.style.width = '1px'
  input.style.height = '1px'
  input.style.opacity = '0'
  input.style.pointerEvents = 'none'
  document.body.appendChild(input)
  return input
}

export async function installWebBridge(): Promise<void> {
  await initWasm()
  const wasm = new WasmEngine()
  const files = new Map<string, { label: string; bytes: Uint8Array }>()
  let nextFileId = 1

  const registerFile = async (file: File): Promise<string> => {
    const bytes = new Uint8Array(await file.arrayBuffer())
    const key = file.name || `capture-${nextFileId++}.sr`
    // Store under the bare filename so inspectSim().path matches loadSimSelection()
    files.set(key, { label: key, bytes })
    return key
  }

  const getFile = (path: string): { label: string; bytes: Uint8Array } => {
    const entry = files.get(path)
    if (!entry) {
      throw new Error(`File "${path}" is no longer in browser memory. Please import it again.`)
    }
    return entry
  }

  const fileInput = createHiddenFileInput()
  const pluginFileInput = createHiddenFileInput('.js,.mjs,text/javascript,application/javascript', 'web-plugin-file-input')

  // Lazy-loaded 100% MIT custom JS decoder Web Worker host: 0 KB fetched and
  // 0 workers created until the user explicitly runs a custom decoder or script.
  let customHostPromise: Promise<WebCustomDecoderHost> | null = null
  const pluginBridge: WebEnginePluginBridge = {
    status: () => parseJson(wasm.status()),
    extractTransitions: (channelMask, maxTransitions) =>
      wasm.extractTransitions(channelMask.toString(), maxTransitions),
    annotationPage: (id, row, offset, limit) => parseJson(wasm.annotationPage(id, row, offset, limit)),
    addExternalDecoder: (kind, name, rowNames) => wasm.addExternalDecoder(kind, name, JSON.stringify(rowNames)),
    updateExternalDecoder: (id, name, rowNames) => wasm.updateExternalDecoder(id, name, JSON.stringify(rowNames)),
    setExternalDecoderBusy: (id, busy) => wasm.setExternalDecoderBusy(id, busy),
    setExternalAnnotations: (id, rows) => wasm.setExternalAnnotations(id, JSON.stringify(rows))
  }
  const getCustomHost = (): Promise<WebCustomDecoderHost> => {
    if (!customHostPromise) {
      customHostPromise = import('./custom-decoder-host').then(
        ({ WebCustomDecoderHost }) => new WebCustomDecoderHost(pluginBridge)
      )
    }
    return customHostPromise
  }

  const choosePluginDecoderFile = (): Promise<{ path: string; source: string } | null> =>
    new Promise((resolve) => {
      let settled = false
      const finish = (value: { path: string; source: string } | null) => {
        if (settled) return
        settled = true
        pluginFileInput.removeEventListener('change', onChange)
        pluginFileInput.removeEventListener('cancel', onCancel)
        resolve(value)
      }
      const onChange = () => {
        const file = pluginFileInput.files?.[0]
        pluginFileInput.value = ''
        if (!file) {
          finish(null)
          return
        }
        file.text().then(
          (source) => finish({ path: file.name || 'custom-decoder.js', source }),
          () => finish(null)
        )
      }
      const onCancel = () => finish(null)
      pluginFileInput.addEventListener('change', onChange, { once: true })
      pluginFileInput.addEventListener('cancel', onCancel, { once: true })
      pluginFileInput.click()
    })

  const openDialog = (): Promise<string | null> =>
    new Promise((resolve) => {
      let settled = false
      const finish = (value: string | null) => {
        if (settled) return
        settled = true
        fileInput.removeEventListener('change', onChange)
        fileInput.removeEventListener('cancel', onCancel)
        resolve(value)
      }
      const onChange = () => {
        const file = fileInput.files?.[0]
        fileInput.value = ''
        if (!file) {
          finish(null)
          return
        }
        registerFile(file).then(finish, () => finish(null))
      }
      const onCancel = () => finish(null)
      fileInput.addEventListener('change', onChange, { once: true })
      fileInput.addEventListener('cancel', onCancel, { once: true })
      fileInput.click()
    })

  const onMenuListeners = new Set<(cmd: string) => void>()

  const call = async (method: string, ...args: unknown[]): Promise<any> => {
    switch (method) {
      case 'listDevices':
        return parseJson(wasm.listDevices())
      case 'rescanDevices':
        return parseJson(wasm.rescanDevices())
      case 'listSerialPorts':
        return []
      case 'connectSerialDevice':
        throw new Error('Serial hardware capture is available in the Edgewise desktop app.')
      case 'disconnectSerialDevice':
        return false
      case 'setPairedSerialDevices':
        return
      case 'listPairedSerialIssues':
        return []
      case 'hardwareTrace':
        return []
      case 'sigrokStatus':
        return { available: false, path: null, version: null }
      case 'start':
        wasm.start(JSON.stringify(args[0]))
        return
      case 'stop':
        wasm.stop()
        return
      case 'clear':
        wasm.clear()
        return
      case 'setGlitchFilter':
        wasm.setGlitchFilter(Number(args[0] ?? 0))
        return
      case 'setSamplerate':
        wasm.setSamplerate(Number(args[0] ?? 0))
        return
      case 'status':
        return parseJson(wasm.status())
      case 'render':
        return wasm.render(Number(args[0]), Number(args[1]), Number(args[2]))
      case 'samples':
        return wasm.samples(Number(args[0]), Number(args[1]))
      case 'analogRender':
        return wasm.analogRender(Number(args[0]), Number(args[1]), Number(args[2]), Number(args[3]))
      case 'analogSamples':
        return wasm.analogSamples(Number(args[0]), Number(args[1]), Number(args[2]))
      case 'analogValueAt':
        return wasm.analogValueAt(Number(args[0]), Number(args[1])) ?? null
      case 'analogRange':
        return parseJson(wasm.analogRange(Number(args[0]), Number(args[1]), Number(args[2])))
      case 'measure':
        return parseJson(wasm.measure(Number(args[0]), Number(args[1])))
      case 'findEdge':
        return wasm.findEdge(Number(args[0]), Number(args[1]), Boolean(args[2])) ?? null
      case 'burstAt':
        return parseJson(wasm.burstAt(Number(args[0]), Number(args[1]), Number(args[2]), Number(args[3])))
      case 'channelStats':
        return parseJson(wasm.channelStats(Number(args[0]), Number(args[1])))
      case 'autoDetect':
        return parseJson(wasm.autoDetect())
      case 'autoDetectWithNames':
        return parseJson(wasm.autoDetectWithNames(JSON.stringify(args[0] ?? [])))
      case 'detectUartBaud':
        return wasm.detectUartBaud(Number(args[0]), Boolean(args[1])) ?? null
      case 'findAnomalies':
        return parseJson(wasm.findAnomalies(JSON.stringify(args[0] ?? []), Number(args[1] ?? 0), Number(args[2] ?? 200)))
      case 'diagnosticReport':
        return wasm.diagnosticReport(JSON.stringify(args[0] ?? []))
      case 'addDecoder':
        return wasm.addDecoder(JSON.stringify(args[0]))
      case 'updateDecoder':
        wasm.updateDecoder(Number(args[0]), JSON.stringify(args[1]))
        return
      case 'removeDecoder':
        wasm.removeDecoder(Number(args[0]))
        return
      case 'decode':
        wasm.decode(Number(args[0]))
        return
      case 'decoderRows':
        return parseJson(wasm.decoderRows(JSON.stringify(args[0])))
      case 'decoderBusy':
        return wasm.decoderBusy(Number(args[0]))
      case 'decoderFrames':
        return parseJson(wasm.decoderFrames(Number(args[0])))
      case 'addExternalDecoder':
        return wasm.addExternalDecoder(String(args[0] ?? 'custom'), String(args[1] ?? 'Custom'), JSON.stringify(args[2] ?? ['Data']))
      case 'updateExternalDecoder':
        wasm.updateExternalDecoder(Number(args[0]), String(args[1] ?? 'Custom'), JSON.stringify(args[2] ?? ['Data']))
        return
      case 'setExternalDecoderBusy':
        wasm.setExternalDecoderBusy(Number(args[0]), Boolean(args[1]))
        return
      case 'setExternalAnnotations':
        wasm.setExternalAnnotations(Number(args[0]), JSON.stringify(args[1] ?? []))
        return
      case 'setExternalFrames':
        wasm.setExternalFrames(Number(args[0]), JSON.stringify(args[1] ?? []))
        return
      case 'extractTransitions': {
        const mask = args[0] != null ? String(args[0]) : '0'
        const maxT = args[1] != null ? Number(args[1]) : undefined
        return wasm.extractTransitions(mask, maxT)
      }
      case 'annotations':
        return parseJson(
          wasm.annotations(
            Number(args[0]),
            Number(args[1]),
            Number(args[2]),
            Number(args[3]),
            Number(args[4]),
            Number(args[5])
          )
        )
      case 'annotationPage':
        return parseJson(wasm.annotationPage(Number(args[0]), Number(args[1]), Number(args[2]), Number(args[3])))
      case 'annotationPageFiltered':
        return parseJson(
          wasm.annotationPageFiltered(
            Number(args[0]),
            Number(args[1]),
            Number(args[2]),
            Number(args[3]),
            String(args[4] ?? ''),
            String(args[5] ?? '')
          )
        )
      case 'annotationTerminal':
        return parseJson(wasm.annotationTerminal(Number(args[0]), Number(args[1]), Number(args[2])))
      case 'annotationIndex':
        return wasm.annotationIndex(Number(args[0]), Number(args[1]), Number(args[2]))
      case 'segmentPage':
        return parseJson(
          wasm.segmentPage(
            Number(args[0]),
            args[1] != null ? JSON.stringify(args[1]) : undefined,
            Number(args[2]),
            Number(args[3]),
            String(args[4] ?? '')
          )
        )
      case 'segmentDetail':
        return parseJson(
          wasm.segmentDetail(Number(args[0]), args[1] != null ? JSON.stringify(args[1]) : undefined, Number(args[2]))
        )
      case 'loadSession': {
        const entry = getFile(String(args[0]))
        return parseJson(wasm.loadSessionBytes(entry.bytes, entry.label))
      }
      case 'loadSrWithRate': {
        const entry = getFile(String(args[0]))
        const rate = args[1] != null ? Number(args[1]) : undefined
        return parseJson(wasm.loadSrWithRate(entry.bytes, entry.label, rate))
      }
      case 'load': {
        const entry = getFile(String(args[0]))
        const loaded = parseJson<{ names: string[] }>(wasm.loadSessionBytes(entry.bytes, entry.label))
        return loaded.names
      }
      case 'inspectSim': {
        const entry = getFile(String(args[0]))
        return parseJson(wasm.inspectSimBytes(entry.bytes, entry.label))
      }
      case 'loadSim': {
        const entry = getFile(String(args[0]))
        const selected = args[1] != null ? JSON.stringify(args[1]) : undefined
        return parseJson(wasm.loadSimBytes(entry.bytes, entry.label, selected))
      }
      case 'simMeta':
        return parseJson(wasm.simMeta())
      case 'scalarStates':
        return parseJson(
          wasm.scalarStates(Number(args[0]), Number(args[1]), Number(args[2]), Number(args[3]), Number(args[4]))
        )
      case 'busSpans':
        return parseJson(
          wasm.busSpans(
            Number(args[0]),
            Number(args[1]),
            Number(args[2]),
            Number(args[3]),
            String(args[4] ?? 'hex'),
            Number(args[5])
          )
        )
      case 'busValueAt':
        return parseJson(wasm.busValueAt(Number(args[0]), Number(args[1]), String(args[2] ?? 'hex')))
      case 'pinReference':
        return parseJson(wasm.pinReference(args[0] != null ? Number(args[0]) : undefined, JSON.stringify(args[1] ?? [])))
      case 'loadReferenceFile': {
        const entry = getFile(String(args[0]))
        const selected = args[1] != null ? JSON.stringify(args[1]) : undefined
        return parseJson(wasm.loadReferenceBytes(entry.bytes, entry.label, selected))
      }
      case 'clearReference':
        wasm.clearReference()
        return
      case 'referenceStatus':
        return parseJson(wasm.referenceStatus())
      case 'referenceRender':
        return (
          wasm.referenceRender(
            Number(args[0]),
            Number(args[1]),
            Number(args[2]),
            String(args[3] ?? 'trigger'),
            args[4] != null ? Number(args[4]) : undefined,
            JSON.stringify(args[5] ?? [])
          ) ?? null
        )
      case 'computeDiff':
        return parseJson(
          wasm.computeDiff(
            String(args[0] ?? 'trigger'),
            args[1] != null ? Number(args[1]) : undefined,
            Number(args[2] ?? 0),
            JSON.stringify(args[3] ?? []),
            Boolean(args[4])
          )
        )
      case 'suggestTimingContracts':
        return parseJson(wasm.suggestTimingContracts())
      case 'evaluateTimingContracts':
        return parseJson(
          wasm.evaluateTimingContracts(
            JSON.stringify(args[0] ?? []),
            args[1] != null ? Number(args[1]) : undefined,
            args[2] != null ? Number(args[2]) : undefined
          )
        )
      case 'suggestPipelines':
        return parseJson(wasm.suggestPipelines(JSON.stringify(args[0] ?? [])))
      case 'tracePipeline':
        return parseJson(wasm.tracePipeline(JSON.stringify(args[0])))
      case 'exportAnnotations':
      case 'save':
      case 'exportVcd':
        throw new Error('File export is available in the Edgewise desktop app.')
      default:
        throw new Error(`Unsupported web viewer call: ${method}`)
    }
  }

  window.edgewise = {
    readOnly: true,
    registerDroppedFile: registerFile,
    call,
    openDialog,
    saveDialog: async () => null,
    saveDebugLog: async (defaultFilename: string, content: string) => {
      const filename = defaultFilename?.trim() || 'edgewise-debug-log.txt'
      const blob = new Blob([content], { type: 'text/plain;charset=utf-8' })
      const url = URL.createObjectURL(blob)
      try {
        const a = document.createElement('a')
        a.href = url
        a.download = filename
        document.body.appendChild(a)
        a.click()
        a.remove()
      } finally {
        setTimeout(() => URL.revokeObjectURL(url), 1000)
      }
      return filename
    },
    openExternalUrl: async (url: string) => {
      const safeUrl = validateAllowedExternalUrl(url)
      window.open(safeUrl, '_blank', 'noopener,noreferrer')
    },
    copyText: async (text: string) => {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text)
      }
    },
    openFirmwareFolder: async () => {},
    chooseFirmware: async () => false,
    installUsbDriver: async () => ({ status: 'cancelled', message: 'Not available in web viewer' }),
    installLinuxUdevRules: async () => ({ status: 'cancelled', message: 'Not available in web viewer' }),
    pluginsChooseDecoderFile: choosePluginDecoderFile,
    pluginsRunDecoder: async (req) => {
      const host = await getCustomHost()
      return host.runCustomDecoder(req)
    },
    pluginsRunScript: async (req) => {
      const host = await getCustomHost()
      return host.runUserScript(req)
    },
    pluginsSaveExport: async (artifact) => {
      let blobPart: BlobPart
      if (artifact.encoding === 'base64') {
        const bin = atob(artifact.content)
        const bytes = new Uint8Array(bin.length)
        for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i)
        blobPart = bytes
      } else {
        blobPart = artifact.content
      }
      const blob = new Blob([blobPart], { type: 'application/octet-stream' })
      const url = URL.createObjectURL(blob)
      try {
        const a = document.createElement('a')
        a.href = url
        a.download = artifact.filename || 'export.txt'
        document.body.appendChild(a)
        a.click()
        a.remove()
      } finally {
        setTimeout(() => URL.revokeObjectURL(url), 1000)
      }
      return artifact.filename || 'export.txt'
    },
    pluginsLoadSynthesizedVcd: async (vcdText) => {
      if (typeof vcdText !== 'string' || !vcdText.includes('$timescale') || !vcdText.includes('$enddefinitions')) {
        throw new Error('Invalid VCD capture text')
      }
      const bytes = new TextEncoder().encode(vcdText)
      return parseJson(wasm.loadSessionBytes(bytes, 'synthesized.vcd'))
    },
    confirmClear: async () => window.confirm('Clear the current capture?'),
    onMenu: (cb) => {
      onMenuListeners.add(cb)
      return () => {
        onMenuListeners.delete(cb)
      }
    },
    platform: isMac() ? 'darwin' : 'linux',
    appVersion: 'web',
    osInfo: isMac() ? 'web (macOS)' : 'web',
    electronVersion: ''
  }
}
