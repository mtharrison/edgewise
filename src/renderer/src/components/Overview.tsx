import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { engine } from '../api'
import { clampView } from '../actions'
import { fmtTime } from '../format'
import { markerTooltipLabel, resolveMarkerRange } from '../markers'
import { get, set, useStore } from '../store'
import { adaptTraceColor, getCanvasTheme, type CanvasTheme } from '../theme'
import type { Marker } from '../types'

export interface OverviewIndicator {
  id: string
  kind: 'trigger' | 'marker'
  badge: string
  label: string
  sample: number
  color: string
}

/** Collects in-range overview indicators ordered back-to-front (trigger, then unified markers). */
export function buildOverviewIndicators(
  trigger: number | null,
  markers: Marker[],
  samples: number,
  theme: CanvasTheme = getCanvasTheme()
): OverviewIndicator[] {
  if (samples <= 0) return []
  const out: OverviewIndicator[] = []
  const inRange = (s: number) => Number.isFinite(s) && s >= 0 && s <= samples

  if (trigger !== null && inRange(trigger)) {
    out.push({
      id: 'trigger',
      kind: 'trigger',
      badge: 'T',
      label: 'Trigger (T)',
      sample: trigger,
      color: theme.trigger
    })
  }
  for (const m of markers) {
    if (!inRange(m.sample)) continue
    const color =
      m.badge === 'A' ? theme.markerA : m.badge === 'B' ? theme.markerB : adaptTraceColor(m.color, theme.mode)
    out.push({
      id: `marker:${m.id}`,
      kind: 'marker',
      badge: m.badge,
      label: markerTooltipLabel(m),
      sample: m.sample,
      color
    })
  }
  return out
}

/** Maps a sample index to its proportional horizontal pixel coordinate inside the overview canvas. */
export function indicatorX(sample: number, samples: number, width: number): number {
  if (samples <= 0 || width <= 0) return 0
  return Math.max(1, Math.min(width - 1, (sample / samples) * width))
}

/** Returns overview indicators within `radius` CSS pixels of `mouseX`, nearest first. */
export function hitOverviewIndicators(
  indicators: OverviewIndicator[],
  mouseX: number,
  samples: number,
  width: number,
  radius = 8
): OverviewIndicator[] {
  if (samples <= 0 || width <= 0) return []
  const priority = (kind: OverviewIndicator['kind']) => (kind === 'marker' ? 0 : 1)
  return indicators
    .map((ind) => ({ ind, dist: Math.abs(indicatorX(ind.sample, samples, width) - mouseX) }))
    .filter((entry) => entry.dist <= radius)
    .sort((a, b) => a.dist - b.dist || priority(a.ind.kind) - priority(b.ind.kind))
    .map((entry) => entry.ind)
}

interface HoverTip {
  left: number
  top: number
  items: { id: string; label: string; time: string; color: string }[]
}

const IS_LITTLE_ENDIAN = new Uint8Array(new Uint16Array([1]).buffer)[0] === 1

function popcnt32(x: number): number {
  x = x - ((x >>> 1) & 0x55555555)
  x = (x & 0x33333333) + ((x >>> 2) & 0x33333333)
  return (((x + (x >>> 4)) & 0x0f0f0f0f) * 0x01010101) >>> 24
}

/** Whole-capture activity strip with the visible window and trigger/marker/bookmark ticks. */
export function Overview() {
  const ref = useRef<HTMLCanvasElement>(null)
  const data = useRef<{ key: string; cols: BigUint64Array | null }>({ key: '', cols: null })
  const status = useStore((s) => s.status)
  const view = useStore((s) => s.view)
  const plotWidth = useStore((s) => s.plotWidth)
  const channels = useStore((s) => s.channels)
  const markers = useStore((s) => s.markers)
  const markerRange = useStore((s) => s.markerRange)
  const resolvedTheme = useStore((s) => s.resolvedTheme)
  const theme = useMemo(() => getCanvasTheme(resolvedTheme), [resolvedTheme])
  const [size, setSize] = useState({ w: 0, h: 0 })
  const [hoverTip, setHoverTip] = useState<HoverTip | null>(null)

  const indicators = useMemo(
    () => buildOverviewIndicators(status.trigger, markers, status.samples, theme),
    [status.trigger, markers, status.samples, theme]
  )

  const hoveredIds = useMemo(() => new Set(hoverTip?.items.map((i) => i.id) ?? []), [hoverTip])

  useEffect(() => {
    const cv = ref.current
    if (!cv) return
    const syncSize = () => {
      const w = Math.round(cv.clientWidth)
      const h = Math.round(cv.clientHeight)
      setSize((prev) => (prev.w === w && prev.h === h ? prev : { w, h }))
    }
    syncSize()
    const ro = new ResizeObserver(syncSize)
    ro.observe(cv)
    window.addEventListener('resize', syncSize)
    return () => {
      ro.disconnect()
      window.removeEventListener('resize', syncSize)
    }
  }, [])

  useEffect(() => {
    const cv = ref.current
    if (!cv) return
    const dpr = window.devicePixelRatio || 1
    const w = cv.clientWidth
    const h = cv.clientHeight
    if (w <= 0 || h <= 0) return
    const bw = Math.round(w * dpr)
    const bhCanvas = Math.round(h * dpr)
    if (cv.width !== bw || cv.height !== bhCanvas) {
      cv.width = bw
      cv.height = bhCanvas
    }
    let cancelled = false
    const paint = () => {
      const ctx = cv.getContext('2d')
      if (!ctx) return
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
      ctx.clearRect(0, 0, w, h)
      const n = status.samples
      const cols = data.current.cols
      if (n <= 0) return

      if (cols) {
        let maskLo = 0
        let maskHi = 0
        let visCount = 0
        for (const c of channels) {
          if (!c.visible) continue
          visCount++
          if (c.index >= 0 && c.index < 32) maskLo |= 1 << c.index
          else if (c.index >= 32 && c.index < 64) maskHi |= 1 << (c.index - 32)
        }
        const denom = Math.max(visCount, 8)
        const u32 = new Uint32Array(cols.buffer, cols.byteOffset, cols.byteLength >>> 2)
        const loOff = IS_LITTLE_ENDIAN ? 2 : 3
        const hiOff = IS_LITTLE_ENDIAN ? 3 : 2
        const count = cols.length >>> 1
        for (let i = 0; i < count; i++) {
          const base = i << 2
          const bits = popcnt32(u32[base + loOff] & maskLo) + popcnt32(u32[base + hiOff] & maskHi)
          if (!bits) continue
          const frac = Math.min(1, bits / denom)
          const bh = 3 + frac * (h - 8)
          ctx.fillStyle = `rgba(${theme.overviewBarRgb},${0.32 + 0.6 * frac})`
          ctx.fillRect(i / dpr, (h - bh) / 2, 1 / dpr, bh)
        }
      }

      // Subtle active marker range span tint behind the viewport frame.
      const rangePair = resolveMarkerRange(markers, markerRange)
      if (
        rangePair &&
        rangePair[0].sample >= 0 &&
        rangePair[0].sample <= n &&
        rangePair[1].sample >= 0 &&
        rangePair[1].sample <= n
      ) {
        const ax = indicatorX(rangePair[0].sample, n, w)
        const bx = indicatorX(rangePair[1].sample, n, w)
        const left = Math.min(ax, bx)
        const spanW = Math.max(Math.abs(bx - ax), 1)
        ctx.fillStyle = theme.overviewRangeBand
        ctx.fillRect(left, 1, spanW, h - 2)
      }

      // Current viewport highlight box.
      const x0 = (view.start / n) * w
      const x1 = ((view.start + view.spp * plotWidth) / n) * w
      const vx = Math.max(0, x0)
      const vw = Math.max(3, Math.min(w, x1) - vx)
      ctx.fillStyle = theme.overviewViewportFill
      ctx.strokeStyle = theme.overviewViewportStroke
      ctx.lineWidth = 1
      ctx.beginPath()
      ctx.roundRect(vx + 0.5, 1.5, Math.max(1, vw - 1), h - 3, 4)
      ctx.fill()
      ctx.stroke()

      // Draw Trigger, Marker, and Bookmark indicators on top so they remain vivid inside & outside the viewport box.
      for (const ind of indicators) {
        const rawX = indicatorX(ind.sample, n, w)
        const px = Math.round(rawX) + 0.5
        const isHovered = hoveredIds.has(ind.id)

        // Contrast halo behind line so ticks pop over both busy activity bars and the viewport border.
        ctx.strokeStyle = theme.overviewHalo
        ctx.lineWidth = isHovered ? 3.5 : 3
        ctx.beginPath()
        ctx.moveTo(px, 1)
        ctx.lineTo(px, h - 1)
        ctx.stroke()

        // Color-coded vertical indicator tick.
        ctx.strokeStyle = ind.color
        ctx.lineWidth = isHovered ? 2 : 1.5
        if (ind.kind === 'trigger') ctx.setLineDash([3, 2])
        ctx.beginPath()
        ctx.moveTo(px, 1)
        ctx.lineTo(px, h - 1)
        ctx.stroke()
        ctx.setLineDash([])

        // Compact top flag for Trigger (T) and unified markers (A, B, C, D, …).
        const bw = ind.badge.length > 1 ? Math.max(14, ind.badge.length * 6 + 6) : 12
        const bh = 11
        const bx = Math.max(1, Math.min(w - bw - 1, Math.round(rawX - bw / 2)))
        const by = 1
        ctx.fillStyle = ind.color
        ctx.strokeStyle = isHovered ? theme.overviewHoverRing : theme.overviewHalo
        ctx.lineWidth = 1
        ctx.beginPath()
        ctx.roundRect(bx + 0.5, by + 0.5, bw - 1, bh - 1, 2.5)
        ctx.fill()
        ctx.stroke()

        ctx.fillStyle = theme.flagText
        ctx.font = '700 8.5px -apple-system, BlinkMacSystemFont, "SF Pro Text", Inter, sans-serif'
        ctx.textAlign = 'center'
        ctx.textBaseline = 'middle'
        ctx.fillText(ind.badge, bx + bw / 2, by + bh / 2 + 0.5)
        ctx.textAlign = 'left'
      }
    }

    const key = `${status.captureId}:${status.samples}:${cv.width}`
    if (key !== data.current.key && status.samples > 0) {
      data.current.key = key
      engine.render(0, status.samples / cv.width, cv.width).then((d) => {
        data.current.cols = d
        if (!cancelled) paint()
      })
    } else if (status.samples === 0) {
      data.current.key = ''
      data.current.cols = null
    }
    paint()
    return () => {
      cancelled = true
    }
  }, [status.captureId, status.samples, status.trigger, view, plotWidth, channels, markers, markerRange, indicators, hoveredIds, size.w, size.h, theme])

  const jump = (e: React.PointerEvent) => {
    if (e.buttons !== 1) return
    const r = ref.current!.getBoundingClientRect()
    const { status, view, plotWidth } = get()
    if (status.samples <= 0 || r.width <= 0) return
    const center = ((e.clientX - r.left) / r.width) * status.samples
    set({ view: clampView(center - (view.spp * plotWidth) / 2, view.spp), follow: false })
  }

  const updateHover = useCallback(
    (e: React.PointerEvent) => {
      if (e.buttons !== 0) {
        setHoverTip(null)
        return
      }
      const cv = ref.current
      if (!cv || status.samples <= 0 || indicators.length === 0) {
        setHoverTip(null)
        return
      }
      const r = cv.getBoundingClientRect()
      const mx = e.clientX - r.left
      const hits = hitOverviewIndicators(indicators, mx, status.samples, r.width, 8)
      if (hits.length === 0) {
        setHoverTip(null)
        return
      }
      const origin = status.trigger ?? 0
      const rate = status.samplerate > 0 ? status.samplerate : 1
      const items = hits.slice(0, 4).map((ind) => ({
        id: ind.id,
        label: ind.label,
        time: fmtTime((ind.sample - origin) / rate, 5),
        color: ind.color
      }))
      const anchorX = r.left + indicatorX(hits[0].sample, status.samples, r.width)
      const left = Math.max(96, Math.min(window.innerWidth - 96, anchorX))
      setHoverTip({ left, top: r.bottom + 6, items })
    },
    [indicators, status.samples, status.trigger, status.samplerate]
  )

  return (
    <div className="overview">
      <canvas
        ref={ref}
        onPointerDown={(e) => {
          setHoverTip(null)
          ;(e.target as Element).setPointerCapture(e.pointerId)
          jump(e)
        }}
        onPointerMove={(e) => {
          if (e.buttons === 1) jump(e)
          else updateHover(e)
        }}
        onPointerLeave={() => setHoverTip(null)}
      />
      {hoverTip && (
        <div
          className="overview-tip"
          role="tooltip"
          style={{
            position: 'fixed',
            left: hoverTip.left,
            top: hoverTip.top,
            transform: 'translateX(-50%)',
            pointerEvents: 'none',
            zIndex: 60,
            background: 'var(--surface-popover)',
            border: '1px solid var(--border-2)',
            borderRadius: 6,
            padding: '5px 8px',
            boxShadow: 'var(--shadow-popover)',
            display: 'flex',
            flexDirection: 'column',
            gap: 3,
            whiteSpace: 'nowrap'
          }}
        >
          {hoverTip.items.map((item) => (
            <div key={item.id} style={{ display: 'flex', alignItems: 'center', gap: 6, fontSize: 11.5 }}>
              <span
                style={{
                  width: 7,
                  height: 7,
                  borderRadius: '50%',
                  background: item.color,
                  flexShrink: 0
                }}
              />
              <span style={{ color: 'var(--text)', fontWeight: 500 }}>{item.label}</span>
              <span className="mono" style={{ color: 'var(--text-2)', marginLeft: 'auto', paddingLeft: 6 }}>
                {item.time}
              </span>
            </div>
          ))}
        </div>
      )}
    </div>
  )
}
