import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { engine } from '../api'
import { clampView } from '../actions'
import { fmtTime } from '../format'
import { get, set, useStore } from '../store'
import { adaptTraceColor, getCanvasTheme, type CanvasTheme } from '../theme'
import type { Bookmark } from '../types'

export interface OverviewIndicator {
  id: string
  kind: 'trigger' | 'marker' | 'bookmark'
  badge: string | null
  label: string
  sample: number
  color: string
}

/** Collects in-range overview indicators ordered back-to-front (bookmarks, trigger, markers). */
export function buildOverviewIndicators(
  trigger: number | null,
  markers: { a: number | null; b: number | null },
  bookmarks: Bookmark[],
  samples: number,
  theme: CanvasTheme = getCanvasTheme()
): OverviewIndicator[] {
  if (samples <= 0) return []
  const out: OverviewIndicator[] = []
  const inRange = (s: number) => Number.isFinite(s) && s >= 0 && s <= samples

  for (const bm of bookmarks) {
    if (!inRange(bm.sample)) continue
    out.push({
      id: `bm:${bm.id}`,
      kind: 'bookmark',
      badge: null,
      label: bm.label.trim() || 'Bookmark',
      sample: bm.sample,
      color: adaptTraceColor(bm.color, theme.mode)
    })
  }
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
  if (markers.a !== null && inRange(markers.a)) {
    out.push({
      id: 'marker:a',
      kind: 'marker',
      badge: 'A',
      label: 'Marker A',
      sample: markers.a,
      color: theme.markerA
    })
  }
  if (markers.b !== null && inRange(markers.b)) {
    out.push({
      id: 'marker:b',
      kind: 'marker',
      badge: 'B',
      label: 'Marker B',
      sample: markers.b,
      color: theme.markerB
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
  const priority = (kind: OverviewIndicator['kind']) => (kind === 'marker' ? 0 : kind === 'trigger' ? 1 : 2)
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
  const bookmarks = useStore((s) => s.bookmarks)
  const resolvedTheme = useStore((s) => s.resolvedTheme)
  const theme = useMemo(() => getCanvasTheme(resolvedTheme), [resolvedTheme])
  const [size, setSize] = useState({ w: 0, h: 0 })
  const [hoverTip, setHoverTip] = useState<HoverTip | null>(null)

  const indicators = useMemo(
    () => buildOverviewIndicators(status.trigger, markers, bookmarks, status.samples, theme),
    [status.trigger, markers, bookmarks, status.samples, theme]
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

      // Subtle A-to-B span tint behind the viewport frame.
      if (markers.a !== null && markers.b !== null && markers.a >= 0 && markers.a <= n && markers.b >= 0 && markers.b <= n) {
        const ax = indicatorX(markers.a, n, w)
        const bx = indicatorX(markers.b, n, w)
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

        if (ind.badge) {
          // Compact top flag for Trigger (T) and measurement markers (A, B, ...).
          const bw = 12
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
        } else {
          // Bottom-anchored diamond for named Bookmarks so they stay distinct from top T/A/B flags.
          const cx = Math.max(4, Math.min(w - 4, Math.round(rawX)))
          const cy = h - 5
          const r = isHovered ? 4 : 3.5
          ctx.fillStyle = ind.color
          ctx.strokeStyle = isHovered ? theme.overviewHoverRing : theme.overviewHalo
          ctx.lineWidth = 1
          ctx.beginPath()
          ctx.moveTo(cx, cy - r)
          ctx.lineTo(cx + r, cy)
          ctx.lineTo(cx, cy + r)
          ctx.lineTo(cx - r, cy)
          ctx.closePath()
          ctx.fill()
          ctx.stroke()
        }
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
  }, [status.captureId, status.samples, status.trigger, view, plotWidth, channels, markers, bookmarks, indicators, hoveredIds, size.w, size.h, theme])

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
