import { fmtTick, fmtTime, niceStep } from './format'
import { RULER_H, type Row } from './layout'
import { markerRulerTag, resolveMarkerRange } from './markers'
import type { ContractBracket, View } from './store'
import { adaptTraceColor, DARK_CANVAS_THEME, getCanvasTheme, type CanvasTheme } from './theme'
import {
  ANN,
  type Annotation,
  type BusSpan,
  type CausalRowKey,
  type CausalTrace,
  type Marker,
  type Measurement,
  type ScalarStateSpan
} from './types'

export const THEME = DARK_CANVAS_THEME

const CLASS_COLORS: Record<number, string> = {
  [ANN.ADDRESS]: '#ffb020',
  [ANN.CONTROL]: '#4dabf7',
  [ANN.ACK]: '#37b24d',
  [ANN.WARN]: '#fd7e14',
  [ANN.ERROR]: '#f03e3e'
}

const HEX_COLOR_RE = /^#([0-9A-Fa-f]{6})/

/** Annotation (or merged block) under the pointer while Cmd/Ctrl is held. */
export interface Highlight {
  decoder: number
  row: number
  start: number
  end: number
}

/** Burst of transitions on a channel under the pointer while Cmd/Ctrl is held. */
export interface Burst {
  channel: number
  start: number
  end: number
}

/** Active box/marquee zoom selection dragged on the waveform canvas. */
export interface Marquee {
  startSample: number
  endSample: number
}

export interface DiffSpanOverlay {
  channel: number
  startS: number
  endS: number
  kind: 'skew' | 'missingEdge' | 'extraEdge' | 'levelMismatch'
  skewNs: number | null
}

export type WaveData = Uint16Array | Uint32Array | BigUint64Array

const IS_LITTLE_ENDIAN = new Uint8Array(new Uint16Array([1]).buffer)[0] === 1

interface WaveView {
  words: Uint16Array | Uint32Array
  wordsPerField: 1 | 2
  maxCh: number
}

function toWaveView(data: WaveData): WaveView {
  if (data instanceof BigUint64Array) {
    return {
      words: new Uint32Array(data.buffer, data.byteOffset, data.byteLength >>> 2),
      wordsPerField: 2,
      maxCh: 64
    }
  }
  return {
    words: data,
    wordsPerField: 1,
    maxCh: data instanceof Uint16Array ? 16 : 32
  }
}

export interface Frame {
  view: View
  samplerate: number
  samples: number
  trigger: number | null
  rows: Row[]
  scrollY: number
  /** Either per-pixel (first, mask) pairs, or raw samples when zoomed in. */
  wave: { kind: 'lod'; data: WaveData; start: number; spp: number } | { kind: 'raw'; data: WaveData; first: number } | null
  annotations: Map<string, Annotation[]>
  markers: Marker[]
  markerRange?: [string, string] | null
  hover: { sample: number; channel: number | null } | null
  measurement: Measurement | null
  hoverChannel: number | null
  highlight: Highlight | null
  burst: Burst | null
  marquee?: Marquee | null
  ghostWave?: WaveData | null
  ghostBounds?: { startSample: number; endSample: number } | null
  diffSpans?: DiffSpanOverlay[] | null
  diffT0CurS?: number
  contractBracket?: ContractBracket | null
  causalTrace?: CausalTrace | null
  causalBottleneckHop?: number | null
  scalarStates?: Map<number, ScalarStateSpan[]> | null
  busSpans?: Map<number, BusSpan[]> | null
  analogWaves?: Map<number, { kind: 'lod'; data: Float32Array; start: number; spp: number } | { kind: 'raw'; data: Float32Array; first: number }> | null
}

export function annKey(id: number, row: number) {
  return `${id}:${row}`
}

/** Draws one frame. Coordinates are CSS pixels; ctx is pre-scaled by DPR. */
export function drawFrame(ctx: CanvasRenderingContext2D, w: number, h: number, dpr: number, f: Frame) {
  const theme = getCanvasTheme()
  const { view } = f
  const x = (s: number) => (s - view.start) / view.spp
  ctx.fillStyle = theme.bg
  ctx.fillRect(0, 0, w, h)

  // Time grid.
  const origin = f.trigger ?? 0
  const secPerPx = view.spp / f.samplerate
  const step = niceStep(secPerPx * 120)
  const t0 = (view.start - origin) / f.samplerate
  const t1 = t0 + w * secPerPx
  const ticks: number[] = []
  for (let t = Math.floor(t0 / step) * step; t <= t1 + step; t += step) ticks.push(t)
  const tx = (t: number) => x(t * f.samplerate + origin)

  ctx.save()
  ctx.beginPath()
  ctx.rect(0, RULER_H, w, h - RULER_H)
  ctx.clip()
  ctx.translate(0, RULER_H - f.scrollY)

  const visTop = f.scrollY
  const visBot = f.scrollY + Math.max(h - RULER_H, 0)

  // Row backgrounds (viewport-culled for 32/64-channel captures).
  for (let i = 0; i < f.rows.length; i++) {
    const r = f.rows[i]
    if (r.y + r.h < visTop || r.y > visBot) continue
    if (i % 2 === 1) {
      ctx.fillStyle = theme.rowAlt
      ctx.fillRect(0, r.y, w, r.h)
    }
  }
  const visH = Math.max(h - RULER_H, 0)
  ctx.lineWidth = 1
  for (const t of ticks) {
    for (let m = 0; m < 5; m++) {
      const px = Math.round(tx(t + (m * step) / 5)) + 0.5
      ctx.strokeStyle = m === 0 ? theme.gridMajor : theme.grid
      ctx.beginPath()
      ctx.moveTo(px, visTop)
      ctx.lineTo(px, visBot)
      ctx.stroke()
    }
  }

  // Samples outside the capture.
  const endX = x(f.samples)
  ctx.fillStyle = theme.outsideCapture
  if (x(0) > 0) ctx.fillRect(0, visTop, x(0), visH)
  if (endX < w) ctx.fillRect(endX, visTop, w - endX, visH)

  // Hovered pulse highlight.
  if (f.measurement && f.hoverChannel !== null) {
    const r = f.rows.find((r) => r.kind === 'channel' && r.ch.index === f.hoverChannel)
    if (r && r.y + r.h >= visTop && r.y <= visBot) {
      ctx.fillStyle = theme.hoverPulse
      const a = x(f.measurement.start)
      ctx.fillRect(a, r.y + 2, x(f.measurement.end) - a, r.h - 4)
    }
  }

  // Burst under the pointer.
  const burstRow = f.burst && f.rows.find((r) => r.kind === 'channel' && r.ch.index === f.burst!.channel)
  if (f.burst && burstRow?.kind === 'channel' && burstRow.y + burstRow.h >= visTop && burstRow.y <= visBot) {
    const x0 = Math.max(x(f.burst.start), -10)
    const x1 = Math.min(x(f.burst.end), w + 10)
    const bw = Math.max(x1 - x0, 1)
    const bc = adaptTraceColor(burstRow.ch.color, theme.mode)
    ctx.fillStyle = hexA(bc, 0.16)
    ctx.fillRect(x0, burstRow.y + 2, bw, burstRow.h - 4)
    ctx.strokeStyle = bc
    ctx.lineWidth = 1.5
    ctx.strokeRect(x0 + 0.75, burstRow.y + 2.75, Math.max(bw - 1.5, 0), burstRow.h - 5.5)
  }

  // Divergence highlight ribbons (Golden vs. Suspect).
  if (f.diffSpans && f.diffSpans.length > 0 && f.samplerate > 0) {
    const t0CurS = f.diffT0CurS ?? 0
    const chRowMap = new Map<number, Row>()
    for (const row of f.rows) {
      if (row.kind === 'channel' && row.y + row.h >= visTop && row.y <= visBot) chRowMap.set(row.ch.index, row)
    }
    for (const span of f.diffSpans) {
      const r = chRowMap.get(span.channel)
      if (!r) continue
      const x0 = x((t0CurS + span.startS) * f.samplerate)
      const x1 = x((t0CurS + span.endS) * f.samplerate)
      if (x1 < -4 || x0 > w + 4) continue
      const rx = Math.max(x0, -4)
      const rw = Math.max(Math.min(x1, w + 4) - rx, 3)
      const isCrit = span.kind === 'missingEdge' || span.kind === 'levelMismatch'
      ctx.fillStyle = isCrit ? 'rgba(255,85,119,0.16)' : 'rgba(255,176,32,0.14)'
      ctx.fillRect(rx, r.y + 2, rw, r.h - 4)
      ctx.fillStyle = isCrit ? 'rgba(255,85,119,0.75)' : 'rgba(255,176,32,0.70)'
      ctx.fillRect(rx, r.y + 2, rw, 2)
      ctx.fillRect(rx, r.y + r.h - 4, rw, 2)
    }
  }

  const waveView = f.wave ? toWaveView(f.wave.data) : null
  const ghostView = f.ghostWave && f.ghostWave.length >= 2 ? toWaveView(f.ghostWave) : null

  for (let rowIdx = 0; rowIdx < f.rows.length; rowIdx++) {
    const r = f.rows[rowIdx]
    if (r.y + r.h < visTop || r.y > visBot) continue
    if (r.kind === 'channel') {
      const traceColor = adaptTraceColor(r.ch.color, theme.mode)
      if (ghostView) drawGhostChannel(ctx, dpr, r.ch.index, traceColor, r.y, r.h, f, ghostView, theme)
      if (waveView) drawChannel(ctx, dpr, r.ch.index, traceColor, r.y, r.h, f, waveView, theme)
      const s4 = f.scalarStates?.get(r.ch.index)
      if (s4 && s4.length > 0) drawScalarFourState(ctx, w, r.y, r.h, s4, x, theme, rowIdx % 2 === 1)
    } else if (r.kind === 'bus') {
      const busColor = adaptTraceColor(r.bus.color, theme.mode)
      drawBusTrack(ctx, w, r.y, r.h, f.busSpans?.get(r.bus.id) ?? [], busColor, x, theme)
    } else if (r.kind === 'analog') {
      const aw = f.analogWaves?.get(r.analog.index) ?? null
      const color = adaptTraceColor(r.analog.color, theme.mode)
      drawAnalogTrack(ctx, w, dpr, r.y, r.h, r.analog.min, r.analog.max, r.analog.unit, color, f, aw, theme)
    } else {
      const hl = f.highlight?.decoder === r.dec.id && f.highlight.row === r.row ? f.highlight : null
      drawAnnotations(ctx, w, r.y, r.h, f.annotations.get(annKey(r.dec.id, r.row)) ?? [], r.dec.color, x, hl, theme)
    }
  }
  if (f.contractBracket) drawContractBracket(ctx, w, h, f.contractBracket, f, x, theme)
  if (f.causalTrace) drawCausalTrace(ctx, w, h, f.causalTrace, f.causalBottleneckHop ?? null, f, x, theme)
  ctx.restore()

  // Trigger, markers, active range band, cursor span the plot.
  const vline = (s: number, color: string, dash: number[] = []) => {
    const px = Math.round(x(s)) + 0.5
    if (px < 0 || px > w) return
    ctx.strokeStyle = color
    ctx.setLineDash(dash)
    ctx.beginPath()
    ctx.moveTo(px, RULER_H)
    ctx.lineTo(px, h)
    ctx.stroke()
    ctx.setLineDash([])
  }
  if (f.trigger !== null) vline(f.trigger, theme.trigger, [4, 3])
  const rangePair = resolveMarkerRange(f.markers, f.markerRange ?? null)
  if (rangePair) {
    const a = x(rangePair[0].sample)
    const b = x(rangePair[1].sample)
    ctx.fillStyle = theme.markerBand
    ctx.fillRect(Math.min(a, b), RULER_H, Math.abs(b - a), h - RULER_H)
  }
  const markerColor = (m: Marker) =>
    m.badge === 'A' ? theme.markerA : m.badge === 'B' ? theme.markerB : adaptTraceColor(m.color, theme.mode)
  for (const m of f.markers) vline(m.sample, markerColor(m))
  if (f.hover) vline(f.hover.sample, theme.cursor, [2, 3])

  if (f.marquee) {
    const mx0 = Math.max(0, Math.min(w, x(Math.min(f.marquee.startSample, f.marquee.endSample))))
    const mx1 = Math.max(0, Math.min(w, x(Math.max(f.marquee.startSample, f.marquee.endSample))))
    const mw = mx1 - mx0
    if (mw >= 1) {
      ctx.fillStyle = theme.marqueeFill
      ctx.fillRect(mx0, RULER_H, mw, h - RULER_H)
      ctx.fillStyle = theme.marqueeStroke
      ctx.fillRect(mx0, RULER_H, mw, 2)
      ctx.strokeStyle = theme.marqueeStroke
      ctx.lineWidth = 1.5
      ctx.setLineDash([4, 3])
      ctx.beginPath()
      const lx = Math.round(mx0) + 0.5
      const rx = Math.round(mx1) + 0.5
      ctx.moveTo(lx, RULER_H)
      ctx.lineTo(lx, h)
      ctx.moveTo(rx, RULER_H)
      ctx.lineTo(rx, h)
      ctx.stroke()
      ctx.setLineDash([])
    }
  }

  drawRuler(ctx, w, ticks, step, tx, f, x, theme)
}

function drawRuler(
  ctx: CanvasRenderingContext2D,
  w: number,
  ticks: number[],
  step: number,
  tx: (t: number) => number,
  f: Frame,
  x: (s: number) => number,
  theme: CanvasTheme
) {
  ctx.fillStyle = theme.ruler
  ctx.fillRect(0, 0, w, RULER_H)
  if (f.marquee) {
    const mx0 = Math.max(0, Math.min(w, x(Math.min(f.marquee.startSample, f.marquee.endSample))))
    const mx1 = Math.max(0, Math.min(w, x(Math.max(f.marquee.startSample, f.marquee.endSample))))
    if (mx1 - mx0 >= 1) {
      ctx.fillStyle = theme.marqueeBar
      ctx.fillRect(mx0, 0, mx1 - mx0, RULER_H)
      ctx.fillStyle = theme.marqueeStroke
      ctx.fillRect(mx0, RULER_H - 2, mx1 - mx0, 2)
    }
  }
  ctx.fillStyle = theme.border
  ctx.fillRect(0, RULER_H - 1, w, 1)
  ctx.font = theme.font
  ctx.textBaseline = 'middle'
  for (const t of ticks) {
    const px = Math.round(tx(t)) + 0.5
    for (let m = 1; m < 5; m++) {
      const mx = Math.round(tx(t + (m * step) / 5)) + 0.5
      ctx.fillStyle = theme.rulerTickMinor
      ctx.fillRect(mx - 0.5, RULER_H - 5, 1, 4)
    }
    ctx.fillStyle = theme.rulerTickMajor
    ctx.fillRect(px - 0.5, RULER_H - 9, 1, 8)
    ctx.fillStyle = theme.rulerText
    ctx.fillText(fmtTick(t, step), px + 5, 12)
  }

  const flag = (s: number | null, label: string, color: string) => {
    if (s === null) return
    const px = Math.round(x(s))
    if (px < -60 || px > w + 60) return
    ctx.font = 'bold 10px -apple-system, Inter, sans-serif'
    const tw = ctx.measureText(label).width
    const bw = Math.max(18, Math.ceil(tw) + 10)
    ctx.fillStyle = color
    ctx.beginPath()
    ctx.roundRect(px - bw / 2, RULER_H - 17, bw, 15, 4)
    ctx.fill()
    ctx.fillStyle = theme.flagText
    ctx.textAlign = 'center'
    ctx.fillText(label, px, RULER_H - 9)
    ctx.textAlign = 'left'
    ctx.font = theme.font
  }
  const markerColor = (m: Marker) =>
    m.badge === 'A' ? theme.markerA : m.badge === 'B' ? theme.markerB : adaptTraceColor(m.color, theme.mode)
  flag(f.trigger, 'T', theme.trigger)
  for (const m of f.markers) {
    flag(m.sample, markerRulerTag(m), markerColor(m))
  }
}

function drawChannel(
  ctx: CanvasRenderingContext2D,
  dpr: number,
  ch: number,
  color: string,
  y: number,
  h: number,
  f: Frame,
  wv: WaveView,
  theme: CanvasTheme
) {
  const wave = f.wave
  if (!wave || ch < 0 || ch >= wv.maxCh) return
  const hi = y + 9
  const lo = y + h - 9
  const words = wv.words
  const wpf = wv.wordsPerField
  const wordOff = wpf === 2 ? (IS_LITTLE_ENDIAN ? (ch >= 32 ? 1 : 0) : ch >= 32 ? 0 : 1) : 0
  const bit = 1 << (ch & 31)
  ctx.lineWidth = 1.5
  ctx.strokeStyle = color
  ctx.lineJoin = 'miter'

  if (wave.kind === 'raw') {
    // Exact steps: one segment per sample, with merged high-fill runs.
    const { first } = wave
    const n = wave.data.length
    if (n === 0) return
    const invSpp = 1 / f.view.spp
    ctx.beginPath()
    let prevY = -1
    for (let i = 0; i < n; i++) {
      const x0 = (first + i - f.view.start) * invSpp
      const x1 = x0 + invSpp
      const yy = (words[i * wpf + wordOff] & bit) !== 0 ? hi : lo
      if (i === 0) ctx.moveTo(x0, yy)
      else if (yy !== prevY) ctx.lineTo(x0, yy)
      ctx.lineTo(x1, yy)
      prevY = yy
    }
    ctx.stroke()
    ctx.fillStyle = hexA(color, theme.traceFillAlpha)
    let runStart = -1
    for (let i = 0; i <= n; i++) {
      const high = i < n && (words[i * wpf + wordOff] & bit) !== 0
      if (high && runStart < 0) runStart = i
      if (!high && runStart >= 0) {
        const x0 = (first + runStart - f.view.start) * invSpp
        ctx.fillRect(x0, hi, (i - runStart) * invSpp, lo - hi)
        runStart = -1
      }
    }
    return
  }

  // Level-of-detail: one column per device pixel.
  const cols = wave.data.length >>> 1
  const colW = 1 / dpr
  const firstCol = Math.max(0, Math.floor((-f.view.start / f.view.spp) * dpr))
  const lastCol = Math.min(cols, Math.ceil(((f.samples - f.view.start) / f.view.spp) * dpr))
  if (lastCol <= firstCol) return

  const stride = wpf << 1
  const firstOff = wordOff
  const maskOff = wpf + wordOff

  // Soft fill under high runs.
  ctx.fillStyle = hexA(color, theme.traceFillAlpha)
  let runStart = -1
  for (let c = firstCol; c <= lastCol; c++) {
    const high = c < lastCol && (words[c * stride + firstOff] & bit) !== 0
    if (high && runStart < 0) runStart = c
    if (!high && runStart >= 0) {
      ctx.fillRect(runStart * colW, hi, (c - runStart) * colW, lo - hi)
      runStart = -1
    }
  }

  // Digital trace polyline.
  ctx.beginPath()
  let prevY = (words[firstCol * stride + firstOff] & bit) !== 0 ? hi : lo
  ctx.moveTo(firstCol * colW, prevY)
  let hasBusy = false
  for (let c = firstCol; c < lastCol; c++) {
    const base = c * stride
    const yy = (words[base + firstOff] & bit) !== 0 ? hi : lo
    if (yy !== prevY) {
      ctx.lineTo(c * colW, prevY)
      ctx.lineTo(c * colW, yy)
      prevY = yy
    }
    if ((words[base + maskOff] & bit) !== 0) hasBusy = true
  }
  ctx.lineTo(lastCol * colW, prevY)
  ctx.stroke()

  // Columns with toggles inside: merge adjacent busy columns into horizontal fill runs.
  if (hasBusy) {
    ctx.fillStyle = color
    let bStart = -1
    for (let c = firstCol; c <= lastCol; c++) {
      const tog = c < lastCol && (words[c * stride + maskOff] & bit) !== 0
      if (tog && bStart < 0) bStart = c
      if (!tog && bStart >= 0) {
        ctx.fillRect(bStart * colW, hi, (c - bStart) * colW, lo - hi)
        bStart = -1
      }
    }
  }
}

function drawGhostChannel(
  ctx: CanvasRenderingContext2D,
  dpr: number,
  ch: number,
  color: string,
  y: number,
  h: number,
  f: Frame,
  gv: WaveView,
  theme: CanvasTheme
) {
  const data = f.ghostWave
  if (!data || data.length < 2 || ch < 0 || ch >= gv.maxCh) return
  const cols = data.length >>> 1
  const colW = 1 / dpr
  const hi = y + 9
  const lo = y + h - 9
  const words = gv.words
  const wpf = gv.wordsPerField
  const wordOff = wpf === 2 ? (IS_LITTLE_ENDIAN ? (ch >= 32 ? 1 : 0) : ch >= 32 ? 0 : 1) : 0
  const stride = wpf << 1
  const firstOff = wordOff
  const maskOff = wpf + wordOff
  const bit = 1 << (ch & 31)

  const firstCol = f.ghostBounds
    ? Math.max(0, Math.floor(((f.ghostBounds.startSample - f.view.start) / f.view.spp) * dpr))
    : 0
  const lastCol = f.ghostBounds
    ? Math.min(cols, Math.ceil(((f.ghostBounds.endSample - f.view.start) / f.view.spp) * dpr))
    : cols
  if (lastCol <= firstCol) return

  ctx.fillStyle = hexA(color, theme.ghostFillAlpha)
  let runStart = -1
  for (let c = firstCol; c <= lastCol; c++) {
    const high = c < lastCol && (words[c * stride + firstOff] & bit) !== 0
    if (high && runStart < 0) runStart = c
    if (!high && runStart >= 0) {
      ctx.fillRect(runStart * colW, hi, (c - runStart) * colW, lo - hi)
      runStart = -1
    }
  }

  ctx.save()
  ctx.setLineDash([4, 3])
  ctx.lineWidth = 1.25
  ctx.strokeStyle = hexA(color, theme.ghostStrokeAlpha)
  ctx.lineJoin = 'miter'
  ctx.beginPath()
  let prevY = (words[firstCol * stride + firstOff] & bit) !== 0 ? hi : lo
  ctx.moveTo(firstCol * colW, prevY)
  let hasBusy = false
  for (let c = firstCol; c < lastCol; c++) {
    const base = c * stride
    const yy = (words[base + firstOff] & bit) !== 0 ? hi : lo
    if (yy !== prevY) {
      ctx.lineTo(c * colW, prevY)
      ctx.lineTo(c * colW, yy)
      prevY = yy
    }
    if ((words[base + maskOff] & bit) !== 0) hasBusy = true
  }
  ctx.lineTo(lastCol * colW, prevY)
  ctx.stroke()
  ctx.setLineDash([])

  if (hasBusy) {
    ctx.fillStyle = hexA(color, 0.25)
    let bStart = -1
    for (let c = firstCol; c <= lastCol; c++) {
      const tog = c < lastCol && (words[c * stride + maskOff] & bit) !== 0
      if (tog && bStart < 0) bStart = c
      if (!tog && bStart >= 0) {
        ctx.fillRect(bStart * colW, hi, (c - bStart) * colW, lo - hi)
        bStart = -1
      }
    }
  }
  ctx.restore()
}

function drawAnnotations(
  ctx: CanvasRenderingContext2D,
  w: number,
  y: number,
  h: number,
  anns: Annotation[],
  color: string,
  x: (s: number) => number,
  highlight: Highlight | null,
  theme: CanvasTheme
) {
  const top = y + 3
  const bh = h - 6
  ctx.font = theme.pillMono
  ctx.textBaseline = 'middle'
  ctx.textAlign = 'center'
  const baseColor = adaptTraceColor(color, theme.mode)
  for (const a of anns) {
    const x0 = Math.max(x(a.start), -10)
    const x1 = Math.min(x(a.end), w + 10)
    const isZeroWidth = a.start === a.end
    const bw = Math.max(x1 - x0, isZeroWidth ? 2 : 1)
    const lit = highlight !== null && a.start === highlight.start && a.end === highlight.end
    if (a.class === ANN.DENSE) {
      ctx.fillStyle = hexA(baseColor, lit ? theme.pillLitAlpha : theme.pillFillAlpha)
      ctx.fillRect(x0, top + 3, bw, bh - 6)
      if (lit) {
        ctx.strokeStyle = baseColor
        ctx.lineWidth = 1.5
        ctx.strokeRect(x0 + 0.75, top + 3.75, Math.max(bw - 1.5, 0), bh - 7.5)
      }
      continue
    }
    const swatchMatch = HEX_COLOR_RE.exec(a.text)
    const rawColor = swatchMatch ? swatchMatch[0] : (CLASS_COLORS[a.class] ?? color)
    const c = adaptTraceColor(rawColor, theme.mode)
    if (bw <= 2) {
      ctx.fillStyle = hexA(c, lit ? 0.95 : 0.75)
      ctx.fillRect(x0, top + 1, Math.max(bw, 2), bh - 2)
      if (lit) {
        ctx.strokeStyle = c
        ctx.lineWidth = 1.5
        ctx.strokeRect(x0 - 0.5, top + 0.5, Math.max(bw, 2) + 1, bh - 1)
      }
    } else {
      ctx.fillStyle = hexA(c, lit ? theme.pillLitAlpha : theme.pillFillAlpha)
      ctx.strokeStyle = lit ? c : hexA(c, theme.pillStrokeAlpha)
      ctx.lineWidth = lit ? 1.5 : 1
      ctx.beginPath()
      ctx.roundRect(x0 + 0.5, top + 0.5, bw - 1, bh - 1, Math.min(5, bw / 2))
      ctx.fill()
      if (bw > 3 || lit) ctx.stroke()
    }
    if (swatchMatch && bw > 22) {
      ctx.fillStyle = swatchMatch[0]
      ctx.beginPath()
      ctx.roundRect(x0 + 4, top + 4, 10, bh - 8, 2.5)
      ctx.fill()
      ctx.strokeStyle = theme.swatchBorder
      ctx.lineWidth = 0.75
      ctx.stroke()
      if (bw > 34) {
        ctx.fillStyle = theme.pillText
        ctx.fillText(fitText(ctx, a.text, bw - 24), x0 + 14 + (bw - 14) / 2, top + bh / 2 + 0.5)
      }
    } else if (bw > 14) {
      const padX = a.text.length === 1 ? 6 : 10
      ctx.fillStyle = theme.pillText
      ctx.fillText(fitText(ctx, a.text, bw - padX), x0 + bw / 2, top + bh / 2 + 0.5)
    }
  }
  ctx.textAlign = 'left'
}

const fitCache = new Map<string, number>()
function drawHatch(
  ctx: CanvasRenderingContext2D,
  x0: number,
  y0: number,
  bw: number,
  bh: number,
  strokeStyle: string,
  step = 7
) {
  ctx.strokeStyle = strokeStyle
  ctx.lineWidth = 1
  ctx.beginPath()
  const start = Math.floor((x0 - bh) / step) * step
  const end = x0 + bw + bh
  for (let px = start; px <= end; px += step) {
    ctx.moveTo(px, y0 + bh)
    ctx.lineTo(px + bh, y0)
  }
  ctx.stroke()
}

function drawScalarFourState(
  ctx: CanvasRenderingContext2D,
  w: number,
  y: number,
  h: number,
  spans: ScalarStateSpan[],
  x: (s: number) => number,
  theme: CanvasTheme,
  altBg: boolean
) {
  const hi = y + 9
  const lo = y + h - 9
  const mid = (hi + lo) / 2
  const dark = theme.mode === 'dark'
  const xStroke = dark ? '#ef4444' : '#dc2626'
  const xFill = dark ? 'rgba(239,68,68,0.22)' : 'rgba(220,38,38,0.16)'
  const xHatch = dark ? 'rgba(248,113,113,0.45)' : 'rgba(220,38,38,0.34)'
  const zStroke = dark ? '#f59e0b' : '#b45309'
  const zBand = dark ? 'rgba(245,158,11,0.14)' : 'rgba(217,119,6,0.12)'

  ctx.save()
  ctx.font = '600 11px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace'
  ctx.textAlign = 'center'
  ctx.textBaseline = 'middle'

  for (const sp of spans) {
    const rawX0 = x(sp.start)
    const rawX1 = x(sp.end)
    if (rawX1 < -2 || rawX0 > w + 2) continue
    const x0 = Math.max(rawX0, -2)
    const x1 = Math.min(rawX1, w + 2)
    const bw = Math.max(x1 - x0, 1.5)

    // Mask out the underlying 2-state rail so X / Z are visually unmistakable from 0 / 1.
    ctx.fillStyle = theme.bg
    ctx.fillRect(x0, hi - 2, bw, lo - hi + 4)
    if (altBg) {
      ctx.fillStyle = theme.rowAlt
      ctx.fillRect(x0, hi - 2, bw, lo - hi + 4)
    }

    if (sp.state === 'x') {
      ctx.fillStyle = xFill
      ctx.fillRect(x0, hi, bw, lo - hi)

      if (bw >= 4) {
        ctx.save()
        ctx.beginPath()
        ctx.rect(x0, hi, bw, lo - hi)
        ctx.clip()
        drawHatch(ctx, x0, hi, bw, lo - hi, xHatch, 7)
        ctx.restore()
      }

      ctx.strokeStyle = xStroke
      ctx.lineWidth = 1.5
      ctx.beginPath()
      ctx.moveTo(x0, hi)
      ctx.lineTo(x1, hi)
      ctx.moveTo(x0, lo)
      ctx.lineTo(x1, lo)
      ctx.stroke()

      if (bw >= 16) {
        const cx = (x0 + x1) / 2
        ctx.fillStyle = dark ? 'rgba(20,21,28,0.78)' : 'rgba(255,255,255,0.85)'
        ctx.beginPath()
        ctx.roundRect(cx - 7, mid - 7, 14, 14, 3)
        ctx.fill()
        ctx.fillStyle = xStroke
        ctx.fillText('X', cx, mid + 0.5)
      }
    } else {
      // High-impedance (Z): amber floating midline.
      ctx.fillStyle = zBand
      ctx.fillRect(x0, mid - 4, bw, 8)
      ctx.strokeStyle = zStroke
      ctx.lineWidth = 1.75
      ctx.beginPath()
      ctx.moveTo(x0, mid)
      ctx.lineTo(x1, mid)
      ctx.stroke()

      if (bw >= 16) {
        const cx = (x0 + x1) / 2
        ctx.fillStyle = dark ? 'rgba(20,21,28,0.82)' : 'rgba(255,255,255,0.88)'
        ctx.beginPath()
        ctx.roundRect(cx - 7, mid - 7, 14, 14, 3)
        ctx.fill()
        ctx.fillStyle = zStroke
        ctx.fillText('Z', cx, mid + 0.5)
      }
    }
  }
  ctx.restore()
}

function drawBusTrack(
  ctx: CanvasRenderingContext2D,
  w: number,
  y: number,
  h: number,
  spans: BusSpan[],
  color: string,
  x: (s: number) => number,
  theme: CanvasTheme
) {
  if (spans.length === 0) return
  const top = y + 5
  const bot = y + h - 5
  const bh = bot - top
  const mid = y + h / 2
  const dark = theme.mode === 'dark'
  const xStroke = dark ? '#ef4444' : '#dc2626'
  const xFill = dark ? 'rgba(239,68,68,0.20)' : 'rgba(220,38,38,0.14)'
  const xHatch = dark ? 'rgba(248,113,113,0.36)' : 'rgba(220,38,38,0.28)'
  const zStroke = dark ? '#f59e0b' : '#b45309'
  const zFill = dark ? 'rgba(245,158,11,0.16)' : 'rgba(217,119,6,0.12)'
  const normalFill = hexA(color, dark ? 0.14 : 0.1)

  ctx.save()
  ctx.font = theme.pillMono
  ctx.textAlign = 'center'
  ctx.textBaseline = 'middle'

  for (const sp of spans) {
    const rawX0 = x(sp.start)
    const rawX1 = x(sp.end)
    if (rawX1 < -4 || rawX0 > w + 4) continue
    const x0 = Math.max(rawX0, -4)
    const x1 = Math.min(rawX1, w + 4)
    const bw = Math.max(x1 - x0, 1.5)

    const stroke = sp.hasX ? xStroke : sp.hasZ ? zStroke : color

    if (sp.dense || bw < 4) {
      ctx.fillStyle = hexA(stroke, dark ? 0.45 : 0.35)
      ctx.fillRect(x0, top, bw, bh)
      ctx.fillStyle = stroke
      ctx.fillRect(x0, top, bw, 1.25)
      ctx.fillRect(x0, bot - 1.25, bw, 1.25)
      continue
    }

    const bevel = Math.min(5, bw / 3)
    ctx.beginPath()
    ctx.moveTo(x0, mid)
    ctx.lineTo(x0 + bevel, top)
    ctx.lineTo(x1 - bevel, top)
    ctx.lineTo(x1, mid)
    ctx.lineTo(x1 - bevel, bot)
    ctx.lineTo(x0 + bevel, bot)
    ctx.closePath()

    ctx.fillStyle = sp.hasX ? xFill : sp.hasZ ? zFill : normalFill
    ctx.fill()

    if (sp.hasX) {
      ctx.save()
      ctx.clip()
      drawHatch(ctx, x0, top, bw, bh, xHatch, 8)
      ctx.restore()
      // Rebuild path for clean outline stroke after clip restore.
      ctx.beginPath()
      ctx.moveTo(x0, mid)
      ctx.lineTo(x0 + bevel, top)
      ctx.lineTo(x1 - bevel, top)
      ctx.lineTo(x1, mid)
      ctx.lineTo(x1 - bevel, bot)
      ctx.lineTo(x0 + bevel, bot)
      ctx.closePath()
    }

    ctx.strokeStyle = stroke
    ctx.lineWidth = 1.25
    ctx.stroke()

    const maxTextW = bw - bevel * 2 - 8
    if (maxTextW >= 12 && sp.text) {
      const label = fitText(ctx, sp.text, maxTextW)
      if (label) {
        const cx = (x0 + x1) / 2
        if (sp.hasX) {
          const lw = ctx.measureText(label).width
          ctx.fillStyle = dark ? 'rgba(17,19,26,0.74)' : 'rgba(255,255,255,0.82)'
          ctx.beginPath()
          ctx.roundRect(cx - lw / 2 - 3, mid - 7, lw + 6, 14, 3)
          ctx.fill()
        }
        ctx.fillStyle = sp.hasX ? xStroke : sp.hasZ ? zStroke : theme.pillText
        ctx.fillText(label, cx, mid + 0.5)
      }
    }
  }
  ctx.restore()
}

function fmtVolt(v: number, unit: string): string {
  const abs = Math.abs(v)
  if (unit === 'V' && abs > 0 && abs < 0.1) return `${(v * 1000).toFixed(0)} mV`
  return `${v.toFixed(abs >= 10 ? 1 : 2)} ${unit}`
}

function drawAnalogTrack(
  ctx: CanvasRenderingContext2D,
  w: number,
  dpr: number,
  y: number,
  h: number,
  metaMin: number | null,
  metaMax: number | null,
  unit: string,
  color: string,
  f: Frame,
  aw: { kind: 'lod'; data: Float32Array; start: number; spp: number } | { kind: 'raw'; data: Float32Array; first: number } | null,
  theme: CanvasTheme
) {
  const pad = 8
  const top = y + pad
  const bot = y + h - pad
  const ph = Math.max(bot - top, 1)

  // Determine vertical range (padded slightly around signal extrema).
  let vmin = metaMin ?? -1
  let vmax = metaMax ?? 1
  if (aw) {
    let dmin = Infinity
    let dmax = -Infinity
    for (let i = 0; i < aw.data.length; i++) {
      const v = aw.data[i]
      if (Number.isFinite(v)) {
        if (v < dmin) dmin = v
        if (v > dmax) dmax = v
      }
    }
    if (Number.isFinite(dmin) && Number.isFinite(dmax)) {
      vmin = dmin
      vmax = dmax
    }
  }
  if (!Number.isFinite(vmin) || !Number.isFinite(vmax) || vmax - vmin < 1e-6) {
    const mid = Number.isFinite(vmin) ? vmin : 0
    vmin = mid - 0.5
    vmax = mid + 0.5
  }
  const margin = (vmax - vmin) * 0.1
  vmin -= margin
  vmax += margin
  const span = vmax - vmin
  const vy = (v: number) => bot - ((v - vmin) / span) * ph

  // Subtle horizontal voltage gridlines (top, mid, bottom) + zero line if in range.
  ctx.save()
  ctx.lineWidth = 1
  ctx.strokeStyle = theme.gridMajor
  for (const frac of [0, 0.5, 1]) {
    const py = Math.round(top + ph * frac) + 0.5
    ctx.beginPath()
    ctx.moveTo(0, py)
    ctx.lineTo(w, py)
    ctx.stroke()
  }
  if (vmin < 0 && vmax > 0) {
    const zy = Math.round(vy(0)) + 0.5
    ctx.strokeStyle = theme.rulerTickMajor
    ctx.setLineDash([3, 3])
    ctx.beginPath()
    ctx.moveTo(0, zy)
    ctx.lineTo(w, zy)
    ctx.stroke()
    ctx.setLineDash([])
  }

  // Draw waveform envelope (LOD) or crisp raw polyline.
  if (aw && aw.data.length > 0) {
    if (aw.kind === 'raw') {
      const invSpp = 1 / f.view.spp
      ctx.strokeStyle = color
      ctx.lineWidth = 1.6
      ctx.lineJoin = 'round'
      ctx.beginPath()
      let started = false
      for (let i = 0; i < aw.data.length; i++) {
        const v = aw.data[i]
        if (!Number.isFinite(v)) {
          started = false
          continue
        }
        const px = (aw.first + i - f.view.start) * invSpp
        const py = vy(v)
        if (!started) {
          ctx.moveTo(px, py)
          started = true
        } else {
          ctx.lineTo(px, py)
        }
      }
      ctx.stroke()
    } else {
      const cols = aw.data.length >>> 1
      const colW = 1 / dpr
      // Translucent min/max vertical envelope fill for dense zoomed-out signals.
      ctx.fillStyle = hexA(color, theme.mode === 'dark' ? 0.34 : 0.28)
      for (let c = 0; c < cols; c++) {
        const lo = aw.data[c * 2]
        const hi = aw.data[c * 2 + 1]
        if (!Number.isFinite(lo) || !Number.isFinite(hi)) continue
        const y0 = vy(hi)
        const y1 = vy(lo)
        ctx.fillRect(c * colW, y0, Math.max(colW, 1), Math.max(y1 - y0, 1.4))
      }
      // Crisp centerline trace.
      ctx.strokeStyle = color
      ctx.lineWidth = 1.25
      ctx.beginPath()
      let started = false
      for (let c = 0; c < cols; c++) {
        const lo = aw.data[c * 2]
        const hi = aw.data[c * 2 + 1]
        if (!Number.isFinite(lo) || !Number.isFinite(hi)) {
          started = false
          continue
        }
        const px = (c + 0.5) * colW
        const py = vy((lo + hi) * 0.5)
        if (!started) {
          ctx.moveTo(px, py)
          started = true
        } else {
          ctx.lineTo(px, py)
        }
      }
      ctx.stroke()
    }
  }

  // Voltage scale labels along the left edge.
  ctx.font = '500 10px "SF Mono", "JetBrains Mono", ui-monospace, monospace'
  ctx.textBaseline = 'top'
  ctx.textAlign = 'left'
  const topLbl = fmtVolt(vmax, unit)
  const botLbl = fmtVolt(vmin, unit)
  ctx.fillStyle = theme.overlayPillBg
  const twTop = ctx.measureText(topLbl).width + 6
  const twBot = ctx.measureText(botLbl).width + 6
  ctx.fillRect(4, top + 1, twTop, 13)
  ctx.fillRect(4, bot - 14, twBot, 13)
  ctx.fillStyle = theme.rulerText
  ctx.fillText(topLbl, 7, top + 2.5)
  ctx.fillText(botLbl, 7, bot - 12.5)

  // Subtle row divider.
  ctx.strokeStyle = theme.border
  ctx.lineWidth = 1
  ctx.beginPath()
  ctx.moveTo(0, y + h - 0.5)
  ctx.lineTo(w, y + h - 0.5)
  ctx.stroke()
  ctx.restore()
}

function fitText(ctx: CanvasRenderingContext2D, s: string, max: number): string {
  if (max <= 0) return ''
  const key = `${ctx.font}\0${s}`
  let wd = fitCache.get(key)
  if (wd === undefined) {
    wd = ctx.measureText(s).width
    if (fitCache.size > 5000) fitCache.clear()
    fitCache.set(key, wd)
  }
  if (wd <= max) return s
  const n = Math.floor((max / wd) * s.length) - 1
  return n > 0 ? s.slice(0, n) + '…' : ''
}

function hexA(hex: string, a: number) {
  const n = parseInt(hex.slice(1), 16)
  return `rgba(${n >> 16},${(n >> 8) & 255},${n & 255},${a})`
}

function drawContractBracket(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  b: ContractBracket,
  f: Frame,
  x: (s: number) => number,
  theme: CanvasTheme
) {
  const srcRow = f.rows.find((r): r is Extract<Row, { kind: 'channel' }> => r.kind === 'channel' && r.ch.index === b.srcCh)
  const dstRow = f.rows.find((r): r is Extract<Row, { kind: 'channel' }> => r.kind === 'channel' && r.ch.index === b.dstCh)
  if (!srcRow && !dstRow) return

  const srcMid = srcRow ? srcRow.y + srcRow.h / 2 : dstRow!.y + dstRow!.h / 2
  const dstMid = dstRow ? dstRow.y + dstRow.h / 2 : srcRow!.y + srcRow!.h / 2
  const topY = Math.min(srcRow?.y ?? dstRow!.y, dstRow?.y ?? srcRow!.y)
  const botY = Math.max(srcRow ? srcRow.y + srcRow.h : dstRow!.y + dstRow!.h, dstRow ? dstRow.y + dstRow.h : srcRow!.y + srcRow!.h)
  const visTop = f.scrollY
  const visBot = f.scrollY + Math.max(h - RULER_H, 1)
  if (botY < visTop || topY > visBot) return

  const dimY =
    srcRow && dstRow && srcRow.ch.index === dstRow.ch.index
      ? srcRow.y + 10
      : Math.min(Math.max((srcMid + dstMid) / 2, visTop + 16), visBot - 16)

  const color = adaptTraceColor(b.status === 'fail' ? '#ff5577' : b.status === 'marginal' ? '#ffb020' : '#37d67a', theme.mode)
  const xSrc = x(b.srcSample)
  const xDst = b.dstSample !== null ? x(b.dstSample) : null
  if (!Number.isFinite(xSrc) || (xDst !== null && !Number.isFinite(xDst))) return

  ctx.save()
  ctx.font = theme.mono
  const tw = ctx.measureText(b.label).width
  const pillW = tw + 12
  const pillH = 16

  if (xDst === null) {
    if (xSrc < -24 || xSrc > w + 24) {
      ctx.restore()
      return
    }
    const anchorRow = srcRow ?? dstRow!
    ctx.strokeStyle = color
    ctx.lineWidth = 1.5
    ctx.setLineDash([3, 2])
    ctx.beginPath()
    ctx.moveTo(xSrc, anchorRow.y + 6)
    ctx.lineTo(xSrc, anchorRow.y + anchorRow.h - 6)
    ctx.stroke()
    ctx.setLineDash([])

    ctx.fillStyle = color
    ctx.beginPath()
    ctx.arc(xSrc, anchorRow.y + anchorRow.h / 2, 3, 0, Math.PI * 2)
    ctx.fill()

    const px = Math.min(Math.max(xSrc - pillW / 2, 6), Math.max(6, w - pillW - 6))
    const py = Math.min(Math.max(anchorRow.y + 2, visTop + 2), Math.max(visTop + 2, visBot - pillH - 2))
    ctx.fillStyle = theme.overlayPillBg
    ctx.strokeStyle = color
    ctx.lineWidth = 1
    ctx.beginPath()
    ctx.roundRect(px, py, pillW, pillH, 5)
    ctx.fill()
    ctx.stroke()
    ctx.fillStyle = color
    ctx.textAlign = 'center'
    ctx.textBaseline = 'middle'
    ctx.fillText(b.label, px + pillW / 2, py + pillH / 2 + 0.5)
    ctx.restore()
    return
  }

  const xMin = Math.min(xSrc, xDst)
  const xMax = Math.max(xSrc, xDst)
  if (xMax < -12 || xMin > w + 12) {
    ctx.restore()
    return
  }

  ctx.strokeStyle = color
  ctx.lineWidth = 1.25
  ctx.setLineDash([3, 2])
  if (srcRow && xSrc >= -4 && xSrc <= w + 4) {
    ctx.beginPath()
    ctx.moveTo(xSrc, srcMid)
    ctx.lineTo(xSrc, dimY)
    ctx.stroke()
  }
  if (dstRow && xDst >= -4 && xDst <= w + 4) {
    ctx.beginPath()
    ctx.moveTo(xDst, dstMid)
    ctx.lineTo(xDst, dimY)
    ctx.stroke()
  }
  ctx.setLineDash([])

  ctx.fillStyle = color
  if (srcRow && xSrc >= -4 && xSrc <= w + 4) {
    ctx.beginPath()
    ctx.arc(xSrc, srcMid, 2.5, 0, Math.PI * 2)
    ctx.fill()
  }
  if (dstRow && xDst >= -4 && xDst <= w + 4) {
    ctx.beginPath()
    ctx.arc(xDst, dstMid, 2.5, 0, Math.PI * 2)
    ctx.fill()
  }

  const cx0 = Math.max(xMin, 0)
  const cx1 = Math.min(xMax, w)
  if (cx1 >= cx0) {
    ctx.lineWidth = 1.5
    ctx.beginPath()
    ctx.moveTo(cx0, dimY)
    ctx.lineTo(cx1, dimY)
    ctx.stroke()
  }

  const span = xMax - xMin
  if (span >= 10) {
    if (xMin >= 0 && xMin <= w) {
      ctx.beginPath()
      ctx.moveTo(xMin + 4.5, dimY - 3)
      ctx.lineTo(xMin, dimY)
      ctx.lineTo(xMin + 4.5, dimY + 3)
      ctx.stroke()
    }
    if (xMax >= 0 && xMax <= w) {
      ctx.beginPath()
      ctx.moveTo(xMax - 4.5, dimY - 3)
      ctx.lineTo(xMax, dimY)
      ctx.lineTo(xMax - 4.5, dimY + 3)
      ctx.stroke()
    }
  } else {
    if (xMin >= 0 && xMin <= w) {
      ctx.beginPath()
      ctx.moveTo(xMin, dimY - 4)
      ctx.lineTo(xMin, dimY + 4)
      ctx.stroke()
    }
    if (xMax >= 0 && xMax <= w && span > 0.5) {
      ctx.beginPath()
      ctx.moveTo(xMax, dimY - 4)
      ctx.lineTo(xMax, dimY + 4)
      ctx.stroke()
    }
  }

  const centerX = Math.min(Math.max((xMin + xMax) / 2, pillW / 2 + 6), Math.max(pillW / 2 + 6, w - pillW / 2 - 6))
  const px = centerX - pillW / 2
  const py = Math.min(Math.max(dimY - pillH - 5, visTop + 2), Math.max(visTop + 2, visBot - pillH - 2))
  ctx.fillStyle = theme.overlayPillBg
  ctx.strokeStyle = color
  ctx.lineWidth = 1
  ctx.beginPath()
  ctx.roundRect(px, py, pillW, pillH, 5)
  ctx.fill()
  ctx.stroke()
  ctx.fillStyle = color
  ctx.textAlign = 'center'
  ctx.textBaseline = 'middle'
  ctx.fillText(b.label, centerX, py + pillH / 2 + 0.5)
  ctx.restore()
}

function resolveCausalRow(rows: Row[], key: CausalRowKey): Row | null {
  if (key.kind === 'channel') {
    return rows.find((r) => r.kind === 'channel' && r.ch.index === key.channel) ?? null
  }
  return (
    rows.find((r) => r.kind === 'decoder' && r.dec.id === key.decoderId && r.row === key.row) ??
    rows.find((r) => r.kind === 'decoder' && r.dec.id === key.decoderId) ??
    null
  )
}

function drawCausalTrace(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  trace: CausalTrace,
  bottleneckHop: number | null,
  f: Frame,
  x: (s: number) => number,
  theme: CanvasTheme
) {
  if (!trace.events.length) return
  const visTop = f.scrollY
  const visBot = f.scrollY + Math.max(h - RULER_H, 1)

  ctx.save()
  ctx.font = theme.mono

  // 1. Highlight each resolved event span and draw endpoint nodes.
  for (let i = 0; i < trace.events.length; i++) {
    const ev = trace.events[i]
    const r = resolveCausalRow(f.rows, ev.rowKey)
    if (!r) continue
    if (r.y + r.h < visTop || r.y > visBot) continue
    const sx0 = x(ev.startSample)
    const sx1 = x(ev.endSample)
    if (!Number.isFinite(sx0) || !Number.isFinite(sx1)) continue
    const isTerminalStall = trace.status === 'stalled' && i === trace.events.length - 1
    const isTerminalClip = trace.status === 'clipped' && i === trace.events.length - 1
    const nodeColor = adaptTraceColor(isTerminalStall ? '#ff5577' : isTerminalClip ? '#ffb020' : '#22d3ee', theme.mode)
    if (sx1 >= -12 && sx0 <= w + 12) {
      const rx = Math.max(sx0, -4)
      const rw = Math.max(Math.min(sx1, w + 4) - rx, 3)
      ctx.fillStyle = isTerminalStall
        ? 'rgba(255,85,119,0.22)'
        : isTerminalClip
          ? 'rgba(255,176,32,0.18)'
          : 'rgba(34,211,238,0.16)'
      ctx.fillRect(rx, r.y + 3, rw, r.h - 6)
    }
    const midY = r.y + r.h / 2
    const dotSample =
      i < trace.events.length - 1 || isTerminalStall || isTerminalClip
        ? (ev.anchorSample ?? ev.endSample)
        : ev.endSample
    const dotX = x(dotSample)
    if (Number.isFinite(dotX) && dotX >= -8 && dotX <= w + 8) {
      ctx.fillStyle = nodeColor
      ctx.beginPath()
      ctx.arc(dotX, midY, 3.2, 0, Math.PI * 2)
      ctx.fill()
    }
  }

  // 2. Draw cross-track Bezier arcs and inline +Δt pills between consecutive resolved events.
  for (let i = 1; i < trace.events.length; i++) {
    const prev = trace.events[i - 1]
    const curr = trace.events[i]
    const prevRow = resolveCausalRow(f.rows, prev.rowKey)
    const currRow = resolveCausalRow(f.rows, curr.rowKey)
    if (!prevRow || !currRow) continue

    const x0 = x(prev.anchorSample ?? prev.endSample)
    const x1 = x(curr.startSample)
    if (!Number.isFinite(x0) || !Number.isFinite(x1)) continue
    if (Math.max(x0, x1) < -12 || Math.min(x0, x1) > w + 12) continue

    const y0 = prevRow.y + prevRow.h / 2
    const y1 = currRow.y + currRow.h / 2
    if (Math.max(y0, y1) < visTop - 20 || Math.min(y0, y1) > visBot + 20) continue

    const hopIdx = i - 1
    const isBottleneck = bottleneckHop !== null && hopIdx === bottleneckHop
    const color = adaptTraceColor(isBottleneck ? '#ffb020' : '#22d3ee', theme.mode)
    const dx = Math.max(Math.abs(x1 - x0) * 0.45, 24)

    ctx.strokeStyle = color
    ctx.lineWidth = isBottleneck ? 2 : 1.5
    ctx.beginPath()
    ctx.moveTo(x0, y0)
    ctx.bezierCurveTo(x0 + dx, y0, x1 - dx, y1, x1, y1)
    ctx.stroke()

    if (x1 >= -6 && x1 <= w + 6) {
      ctx.fillStyle = color
      ctx.beginPath()
      ctx.moveTo(x1, y1)
      ctx.lineTo(x1 - 5.5, y1 - 3.2)
      ctx.lineTo(x1 - 5.5, y1 + 3.2)
      ctx.closePath()
      ctx.fill()
    }

    if (curr.deltaFromPrevUs !== null && Number.isFinite(curr.deltaFromPrevUs)) {
      const dtLabel = `+${fmtTime(curr.deltaFromPrevUs * 1e-6, 3)}${isBottleneck ? ' ★' : ''}`
      const tw = ctx.measureText(dtLabel).width
      const pillW = tw + 10
      const pillH = 15
      const midX = (x0 + x1) / 2
      const midY = (y0 + y1) / 2
      const cx = Math.min(Math.max(midX, pillW / 2 + 6), Math.max(pillW / 2 + 6, w - pillW / 2 - 6))
      const px = cx - pillW / 2
      const py = Math.min(Math.max(midY - pillH / 2, visTop + 2), Math.max(visTop + 2, visBot - pillH - 2))
      ctx.fillStyle = theme.overlayPillBg
      ctx.strokeStyle = color
      ctx.lineWidth = 1
      ctx.beginPath()
      ctx.roundRect(px, py, pillW, pillH, 4)
      ctx.fill()
      ctx.stroke()
      ctx.fillStyle = color
      ctx.textAlign = 'center'
      ctx.textBaseline = 'middle'
      ctx.fillText(dtLabel, cx, py + pillH / 2 + 0.5)
    }
  }

  // 3. Draw terminal stalled/clipped stub if trace ended prematurely.
  if (trace.status === 'stalled' || trace.status === 'clipped') {
    const lastEv = trace.events[trace.events.length - 1]
    const lastRow = resolveCausalRow(f.rows, lastEv.rowKey)
    if (lastRow && lastRow.y + lastRow.h >= visTop && lastRow.y <= visBot) {
      const lx = x(lastEv.anchorSample ?? lastEv.endSample)
      if (Number.isFinite(lx) && lx >= -24 && lx <= w - 12) {
        const ly = lastRow.y + lastRow.h / 2
        const color = adaptTraceColor(trace.status === 'stalled' ? '#ff5577' : '#ffb020', theme.mode)
        const stubEnd = Math.min(w - 8, lx + 28)
        ctx.strokeStyle = color
        ctx.lineWidth = 1.5
        ctx.setLineDash([3, 2])
        ctx.beginPath()
        ctx.moveTo(lx, ly)
        ctx.lineTo(stubEnd, ly)
        ctx.stroke()
        ctx.setLineDash([])

        const tag = trace.status === 'stalled' ? 'STALL' : 'CLIP'
        const tw = ctx.measureText(tag).width
        const pillW = tw + 10
        const pillH = 15
        const px = Math.min(Math.max(stubEnd + 4, 6), Math.max(6, w - pillW - 6))
        const py = Math.min(Math.max(ly - pillH / 2, visTop + 2), Math.max(visTop + 2, visBot - pillH - 2))
        ctx.fillStyle = theme.overlayPillBg
        ctx.strokeStyle = color
        ctx.lineWidth = 1
        ctx.beginPath()
        ctx.roundRect(px, py, pillW, pillH, 4)
        ctx.fill()
        ctx.stroke()
        ctx.fillStyle = color
        ctx.textAlign = 'center'
        ctx.textBaseline = 'middle'
        ctx.fillText(tag, px + pillW / 2, py + pillH / 2 + 0.5)
      }
    }
  }

  ctx.restore()
}
