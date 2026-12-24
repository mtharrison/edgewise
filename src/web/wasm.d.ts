declare module '@edgewise-wasm' {
  export default function initWasm(module_or_path?: unknown): Promise<unknown>

  export class WasmEngine {
    constructor()
    free(): void
    listDevices(): string
    rescanDevices(): string
    start(opts_json: string): void
    stop(): void
    clear(): void
    setGlitchFilter(min_samples: number): void
    setSamplerate(rate: number): void
    status(): string
    render(start: number, spp: number, width: number): BigUint64Array
    samples(start: number, count: number): BigUint64Array
    analogRender(channel: number, start: number, spp: number, width: number): Float32Array
    analogSamples(channel: number, start: number, count: number): Float32Array
    analogValueAt(channel: number, sample: number): number | undefined
    analogRange(channel: number, start: number, end: number): string
    measure(channel: number, sample: number): string
    findEdge(channel: number, from: number, forward: boolean): number | undefined
    burstAt(channel: number, sample: number, max_gap: number, tolerance: number): string
    channelStats(start: number, end: number): string
    autoDetect(): string
    autoDetectWithNames(channel_names_json: string): string
    detectUartBaud(channel: number, invert: boolean): number | undefined
    findAnomalies(channel_names_json: string, glitch_max_samples: number, limit: number): string
    diagnosticReport(channel_names_json: string): string
    addDecoder(config_json: string): number
    updateDecoder(id: number, config_json: string): void
    removeDecoder(id: number): void
    decode(id: number): void
    decoderRows(config_json: string): string
    decoderBusy(id: number): boolean
    decoderFrames(id: number): string
    addExternalDecoder(kind: string, name: string, row_names_json: string): number
    updateExternalDecoder(id: number, name: string, row_names_json: string): void
    setExternalDecoderBusy(id: number, busy: boolean): void
    setExternalAnnotations(id: number, rows_json: string): void
    setExternalFrames(id: number, frames_json: string): void
    extractTransitions(
      channel_mask: string,
      max_transitions?: number
    ): {
      captureId: number
      samplerate: number
      totalSamples: number
      channels: number
      initialValue: string
      truncated: boolean
      transitionCount: number
      data: BigUint64Array
    }
    annotations(id: number, row: number, start: number, end: number, min_width: number, limit: number): string
    annotationPage(id: number, row: number, offset: number, limit: number): string
    annotationPageFiltered(
      id: number,
      row: number,
      offset: number,
      limit: number,
      query: string,
      class_filter: string
    ): string
    annotationTerminal(id: number, row: number, max_lines: number): string
    annotationIndex(id: number, row: number, sample: number): number
    segmentPage(id: number, rule_json: string | undefined, offset: number, limit: number, query: string): string
    segmentDetail(id: number, rule_json: string | undefined, index: number): string
    loadSessionBytes(bytes: Uint8Array, label: string): string
    loadSrWithRate(bytes: Uint8Array, label: string, samplerate?: number): string
    inspectSimBytes(bytes: Uint8Array, label: string): string
    loadSimBytes(bytes: Uint8Array, label: string, selected_vars_json?: string): string
    simMeta(): string
    scalarStates(channel: number, start: number, end: number, min_width: number, limit: number): string
    busSpans(bus_id: number, start: number, end: number, min_width: number, format: string, limit: number): string
    busValueAt(bus_id: number, sample: number, format: string): string
    pinReference(marker_a: number | undefined, channel_names_json: string): string
    loadReferenceBytes(bytes: Uint8Array, label: string, selected_vars_json?: string): string
    clearReference(): void
    referenceStatus(): string
    referenceRender(
      start_s: number,
      spp_s: number,
      width: number,
      anchor: string,
      cur_marker_a: number | undefined,
      cur_channels_json: string
    ): BigUint64Array | undefined
    computeDiff(
      anchor: string,
      cur_marker_a: number | undefined,
      tol_ns: number,
      cur_channels_json: string,
      per_burst_resync?: boolean
    ): string
    suggestTimingContracts(): string
    evaluateTimingContracts(rules_json: string, start_sample?: number, end_sample?: number): string
    suggestPipelines(channel_names_json: string): string
    tracePipeline(spec_json: string): string
  }
}
