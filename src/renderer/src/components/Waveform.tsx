import { memo, useCallback, useEffect, useMemo, useRef, useState, type ReactElement } from 'react'
import { ArrowDownRight, ArrowUpDown, ArrowUpRight, ChevronsDown, ChevronsUp, EyeOff, GripVertical, Rows3, Zap } from 'lucide-react'
import { bridge, engine } from '../api'
import {
  addMarker,
  clearMarkers,
  cycleTrigger,
  frameSpan,
  moveMarker,
  panBy,
  reorderTrack,
  resetTrackOrder,
  setDecoderPlacement,
  setReverseChannels,
  showAllChannels,
  updateChannel,
  zoomAt,
  zoomToSpan
} from '../actions'
import { annKey, drawFrame, type Burst, type Frame, type Highlight, type Marquee } from '../draw'
import { fmtFreq, fmtTime } from '../format'
import { CH_H, layoutRows, rowTrackKey, RULER_H, type Row } from '../layout'
import { getPrimaryMarkerSample } from '../markers'
import { get, PALETTE, set, useStore } from '../store'
import type { Annotation, Channel, TriggerCondition } from '../types'
import { annotationAt } from '../view'

const TRIGGER_ICON: Record<TriggerCondition, ReactElement> = {
  rising: <ArrowUpRight size={13} />,
  falling: <ArrowDownRight size={13} />,
  edge: <ArrowUpDown size={13} />,
  high: <ChevronsUp size={13} />,
  low: <ChevronsDown size={13} />
}

const TRIGGER_NAME: Record<TriggerCondition, string> = {
  rising: 'Rising',
  falling: 'Falling',
  edge: 'Any edge',
  high: 'High',
  low: 'Low'
}

const TRIGGER_HINT: Record<TriggerCondition, string> = {
  rising: 'fires when this channel goes from low to high',
  falling: 'fires when this channel goes from high to low',
  edge: 'fires when this channel changes in either direction',
  high: 'only fires while this channel is high',
  low: 'only fires while this channel is low'
}

const NO_TRIGGER_HINT = [
  'No trigger on this channel. Click to cycle through:',
  ...(Object.keys(TRIGGER_NAME) as TriggerCondition[]).map((c) => `${TRIGGER_NAME[c]}: ${TRIGGER_HINT[c]}`),
  'If no channel has a trigger, the capture starts straight away.'
]

const triggerHint = (c: TriggerCondition | null) =>
  c
    ? [`Trigger: ${TRIGGER_NAME[c]}, ${TRIGGER_HINT[c]}.`, 'All conditions set on channels must hold at once.', 'Click to change.']
    : NO_TRIGGER_HINT

// Cmd on macOS; Ctrl elsewhere (on macOS, Ctrl+click is a right-click).
const MOD_KEY = bridge.platform === 'darwin' ? 'Meta' : 'Control'
const isMod = (e: { metaKey: boolean; ctrlKey: boolean }) => (MOD_KEY === 'Meta' ? e.metaKey : e.ctrlKey)
const MOD_SYM = bridge.platform === 'darwin' ? '⌘' : 'Ctrl+'

// A burst's gaps are all shorter than this; the pointer may be this close outside one (CSS px).
const BURST_GAP_PX = 8
const HIT_PX = 2

export function Waveform() {
  const channels = useStore((s) => s.channels)
  const decoders = useStore((s) => s.decoders)
  const decoderPlacement = useStore((s) => s.decoderPlacement)
  const reverseChannels = useStore((s) => s.reverseChannels)
  const trackOrder = useStore((s) => s.trackOrder)
  const rows = useMemo(
    () => layoutRows(channels, decoders, { decoderPlacement, reverseChannels, trackOrder }),
    [channels, decoders, decoderPlacement, reverseChannels, trackOrder]
  )
  const totalH = (rows.at(-1)?.y ?? 0) + (rows.at(-1)?.h ?? 0)

  const canvasRef = useRef<HTMLCanvasElement>(null)
  const plotRef = useRef<HTMLDivElement>(null)
  const gutterRef = useRef<HTMLDivElement>(null)
  const layoutBtnRef = useRef<HTMLButtonElement>(null)
  const layoutMenuRef = useRef<HTMLDivElement>(null)
  const size = useRef({ w: 0, h: 0, dpr: 1 })
  const rowsRef = useRef<Row[]>(rows)
  const scrollRef = useRef(0)
  rowsRef.current = rows

  const [dragKey, setDragKey] = useState<string | null>(null)
  const dragKeyRef = useRef<string | null>(null)
  const [dropTarget, setDropTarget] = useState<string | null>(null)
  const [layoutOpen, setLayoutOpen] = useState(false)

  useEffect(() => {
    if (!layoutOpen) return
    const close = (e: MouseEvent) => {
      const target = e.target as Node
      if (layoutMenuRef.current?.contains(target) || layoutBtnRef.current?.contains(target)) return
      setLayoutOpen(false)
    }
    const onEsc = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setLayoutOpen(false)
    }
    window.addEventListener('mousedown', close)
    window.addEventListener('keydown', onEsc)
    return () => {
      window.removeEventListener('mousedown', close)
      window.removeEventListener('keydown', onEsc)
    }
  }, [layoutOpen])

  // ---- zoom-to-annotation: modifier state and the annotation under the pointer ----
  const modRef = useRef(false)
  const pointer = useRef<{ x: number; y: number } | null>(null)
  const highlightRef = useRef<Highlight | null>(null)
  const [highlight, setHighlight] = useState<Highlight | null>(null)
  const burstRef = useRef<Burst | null>(null)
  const [burst, setBurst] = useState<Burst | null>(null)
  const burstReq = useRef({ busy: false, again: false })
  const marqueeRef = useRef<Marquee | null>(null)
  const [marquee, setMarquee] = useState<Marquee | null>(null)

  // ---- drawing: coalesced to one frame, one engine round-trip in flight ----
  const draw = useRef({ pending: false, busy: false, again: false })
  const cache = useRef<{
    waveKey: string
    wave: Frame['wave']
    annKey: string
    anns: Map<string, Annotation[]>
    refKey: string
    ghostWave: BigUint64Array | null
  }>({
    waveKey: '',
    wave: null,
    annKey: '',
    anns: new Map(),
    refKey: '',
    ghostWave: null
  })

  const render = useCallback(async () => {
    const d = draw.current
    d.pending = false
    if (d.busy) {
      d.again = true
      return
    }
    const canvas = canvasRef.current
    const { w, h, dpr } = size.current
    if (!canvas || w === 0) return
    d.busy = true
    try {
      const st = get()
      const { view, status, diff, markers } = st
      const vis = rowsRef.current
      const cols = Math.ceil(w * dpr)
      const c = cache.current

      const waveKey = `${status.captureId}:${status.samples}:${view.start}:${view.spp}:${cols}`
      const end = view.start + w * view.spp
      const decRows = vis.filter((r): r is Extract<Row, { kind: 'decoder' }> => r.kind === 'decoder')
      const annK = `${waveKey}:${status.decodeGen}:${decRows.map((r) => annKey(r.dec.id, r.row)).join(',')}`

      const chNames = Array.from({ length: st.channels.length }, (_, i) => `D${i}`)
      for (const ch of st.channels) {
        if (ch.index >= 0 && ch.index < chNames.length) chNames[ch.index] = ch.name
      }
      const refActive = Boolean(diff.reference && diff.ghostOverlay && status.samples > 0 && status.samplerate > 0)
      const primaryMarker = getPrimaryMarkerSample(markers, st.markerRange)
      const markerAKey = diff.anchor === 'markerA' ? (primaryMarker !== null ? Math.round(primaryMarker) : 'null') : '-'
      const refKey = refActive
        ? `${waveKey}:${diff.reference!.sourceLabel}:${diff.reference!.samples}:${diff.reference!.markerA ?? 'null'}:${diff.anchor}:${markerAKey}:${chNames.join(',')}`
        : 'off'

      const wavePromise =
        waveKey === c.waveKey
          ? null
          : status.samples === 0
            ? Promise.resolve<Frame['wave']>(null)
            : view.spp >= 1
              ? engine
                  .render(view.start, view.spp / dpr, cols)
                  .then((data): Frame['wave'] => ({ kind: 'lod', data, start: view.start, spp: view.spp }))
              : (() => {
                  const first = Math.max(0, Math.floor(view.start))
                  return engine
                    .samples(first, Math.ceil(w * view.spp) + 2)
                    .then((data): Frame['wave'] => ({ kind: 'raw', data, first }))
                })()

      const annsPromise =
        annK === c.annKey
          ? null
          : Promise.all(decRows.map((r) => engine.annotations(r.dec.id, r.row, view.start, end, view.spp * 3, 4000)))

      const refPromise = !refActive
        ? null
        : refKey === c.refKey
          ? null
          : engine
              .referenceRender(
                view.start / status.samplerate,
                view.spp / dpr / status.samplerate,
                cols,
                diff.anchor,
                primaryMarker !== null ? Math.round(primaryMarker) : null,
                chNames
              )
              .catch(() => null)

      if (wavePromise !== null || annsPromise !== null || refPromise !== null) {
        const [nextWave, nextAnns, nextRef] = await Promise.all([wavePromise, annsPromise, refPromise])
        if (wavePromise !== null) {
          c.wave = nextWave
          c.waveKey = waveKey
        }
        if (annsPromise !== null && nextAnns !== null) {
          c.anns = new Map(decRows.map((r, i) => [annKey(r.dec.id, r.row), nextAnns[i]]))
          c.annKey = annK
        }
        if (!refActive) {
          c.ghostWave = null
          c.refKey = 'off'
        } else if (refPromise !== null) {
          c.ghostWave = nextRef
          c.refKey = refKey
        }
      } else if (!refActive) {
        c.ghostWave = null
        c.refKey = 'off'
      }

      if (gutterRef.current) scrollRef.current = gutterRef.current.scrollTop

      const hl = hitTest()
      const prev = highlightRef.current
      if (hl?.decoder !== prev?.decoder || hl?.row !== prev?.row || hl?.start !== prev?.start || hl?.end !== prev?.end) {
        highlightRef.current = hl
        setHighlight(hl)
      }
      updateBurst()

      const ghostBounds =
        refActive && diff.reference && diff.report
          ? {
              startSample: (diff.report.t0CurS - diff.report.t0RefS) * status.samplerate,
              endSample: (diff.report.t0CurS - diff.report.t0RefS + diff.reference.durationS) * status.samplerate
            }
          : null

      const activeCausalTrace =
        st.pipeline.selectedTraceId !== null && st.pipeline.report
          ? st.pipeline.report.traces.find((t) => t.id === st.pipeline.selectedTraceId) ?? null
          : null

      const ctx = canvas.getContext('2d')!
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
      drawFrame(ctx, w, h, dpr, {
        view,
        samplerate: status.samplerate,
        samples: status.samples,
        trigger: status.trigger,
        rows: vis,
        scrollY: scrollRef.current,
        wave: c.wave,
        annotations: c.anns,
        markers: st.markers,
        markerRange: st.markerRange,
        hover: st.hover,
        measurement: st.measurement,
        hoverChannel: st.hover?.channel ?? null,
        highlight: hl,
        burst: burstRef.current,
        marquee: marqueeRef.current,
        ghostWave: refActive ? c.ghostWave : null,
        ghostBounds,
        diffSpans: refActive && diff.report ? diff.report.divergenceSpans : null,
        diffT0CurS: diff.report?.t0CurS ?? 0,
        contractBracket: st.contracts.bracket,
        causalTrace: activeCausalTrace,
        causalBottleneckHop: st.pipeline.report?.bottleneckHopIndex ?? null
      })
    } finally {
      d.busy = false
      if (d.again) {
        d.again = false
        requestDraw()
      }
    }
  }, [])

  const requestDraw = useCallback(() => {
    if (draw.current.pending) return
    draw.current.pending = true
    requestAnimationFrame(render)
  }, [render])

  useEffect(() => useStore.subscribe(requestDraw), [requestDraw])
  useEffect(requestDraw, [rows, requestDraw])

  // ---- sizing ----
  useEffect(() => {
    const el = plotRef.current!
    const ro = new ResizeObserver(() => {
      const r = el.getBoundingClientRect()
      const dpr = window.devicePixelRatio || 1
      size.current = { w: r.width, h: r.height, dpr }
      const cv = canvasRef.current!
      cv.width = Math.round(r.width * dpr)
      cv.height = Math.round(r.height * dpr)
      set({ plotWidth: r.width })
      requestDraw()
    })
    ro.observe(el)
    return () => ro.disconnect()
  }, [requestDraw])

  // ---- hover measurement (one request in flight, latest wins) ----
  const meas = useRef<{ busy: boolean; next: [number, number] | null }>({ busy: false, next: null })
  const measure = useCallback(async (ch: number, sample: number) => {
    const m = meas.current
    if (m.busy) {
      m.next = [ch, sample]
      return
    }
    m.busy = true
    try {
      set({ measurement: await engine.measure(ch, sample) })
    } finally {
      m.busy = false
      if (m.next) {
        const [c, s] = m.next
        m.next = null
        measure(c, s)
      }
    }
  }, [])

  const rowAt = (y: number): Row | undefined => {
    const yy = y - RULER_H + scrollRef.current
    return rowsRef.current.find((r) => yy >= r.y && yy < r.y + r.h)
  }

  /** Annotation under the pointer while the modifier is held, from the last drawn annotations. */
  const hitTest = (): Highlight | null => {
    const p = pointer.current
    if (!modRef.current || !p || p.y < RULER_H) return null
    const row = rowAt(p.y)
    if (row?.kind !== 'decoder') return null
    const { view } = get()
    const anns = cache.current.anns.get(annKey(row.dec.id, row.row)) ?? []
    const a = annotationAt(anns, view.start + p.x * view.spp, HIT_PX * view.spp)
    return a && { decoder: row.dec.id, row: row.row, start: a.start, end: a.end }
  }

  /** Channel and sample under the pointer while the modifier is held over a channel row. */
  const burstTarget = () => {
    const p = pointer.current
    if (!modRef.current || !p || p.y < RULER_H) return null
    const row = rowAt(p.y)
    if (row?.kind !== 'channel') return null
    const { view } = get()
    const sample = view.start + p.x * view.spp
    return sample < 0 ? null : { channel: row.ch.index, sample, spp: view.spp }
  }

  const findBurst = async (t: { channel: number; sample: number; spp: number }): Promise<Burst | null> => {
    const r = await engine.burstAt(t.channel, t.sample, BURST_GAP_PX * t.spp, HIT_PX * t.spp)
    return r && { channel: t.channel, ...r }
  }

  /** Refreshes the burst highlight; one engine request in flight, latest wins. */
  const updateBurst = async () => {
    const q = burstReq.current
    if (q.busy) {
      q.again = true
      return
    }
    const t = burstTarget()
    let next: Burst | null = null
    if (t) {
      q.busy = true
      try {
        next = await findBurst(t)
      } finally {
        q.busy = false
      }
      if (q.again) {
        q.again = false
        updateBurst()
        return
      }
    }
    const prev = burstRef.current
    if (next?.channel !== prev?.channel || next?.start !== prev?.start || next?.end !== prev?.end) {
      burstRef.current = next
      setBurst(next)
      requestDraw()
    }
  }

  /** Snap a sample position to the nearest visible-channel edge within 10 px when Shift is held. */
  const snapToEdge = async (sample: number, spp: number): Promise<number> => {
    const { channels, status } = get()
    if (status.samples === 0) return sample
    const visible = channels.filter((c) => c.visible)
    const maxDist = Math.max(10 * spp, 2)
    let best = sample
    let bestDist = maxDist
    const checks = await Promise.all(
      visible.flatMap((c) => [engine.findEdge(c.index, sample, false), engine.findEdge(c.index, sample, true)])
    )
    for (const e of checks) {
      if (e === null) continue
      const d = Math.abs(e - sample)
      if (d < bestDist) {
        bestDist = d
        best = e
      }
    }
    return best
  }

  // Pressing or releasing the modifier updates the highlight without moving the pointer.
  // Escape while dragging a marquee cancels it without clearing markers.
  useEffect(() => {
    const cancelMarquee = () => {
      if (drag.current?.kind !== 'marquee' && !marqueeRef.current) return false
      drag.current = null
      marqueeRef.current = null
      setMarquee(null)
      requestDraw()
      return true
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.type === 'keydown' && e.key === 'Escape' && cancelMarquee()) {
        e.preventDefault()
        e.stopImmediatePropagation()
        return
      }
      if (e.key !== MOD_KEY) return
      modRef.current = e.type === 'keydown'
      requestDraw()
    }
    const onBlur = () => {
      modRef.current = false
      cancelMarquee()
      requestDraw()
    }
    window.addEventListener('keydown', onKey, true)
    window.addEventListener('keyup', onKey)
    window.addEventListener('blur', onBlur)
    return () => {
      window.removeEventListener('keydown', onKey, true)
      window.removeEventListener('keyup', onKey)
      window.removeEventListener('blur', onBlur)
    }
  }, [requestDraw])

  // ---- pointer interaction ----
  const drag = useRef<{ kind: 'pan' | 'marker' | 'marquee'; markerId?: string; x0: number; last: number; moved: boolean } | null>(
    null
  )

  const local = (e: { clientX: number; clientY: number }) => {
    const r = plotRef.current!.getBoundingClientRect()
    return { x: e.clientX - r.left, y: e.clientY - r.top }
  }

  const onPointerDown = (e: React.PointerEvent) => {
    if (e.button !== 0 && e.button !== 2) return
    const { x, y } = local(e)
    const { view, markers, status } = get()
    pointer.current = { x, y }
    modRef.current = isMod(e)
    const row = y >= RULER_H ? rowAt(y) : undefined
    if (e.button === 0 && modRef.current && row?.kind === 'decoder') {
      // Modified click frames the annotation; it never pans or selects a table row.
      const hit = hitTest()
      if (hit) frameSpan(hit.start, hit.end)
      return
    }
    if (e.button === 0 && modRef.current && row?.kind === 'channel') {
      // Modified click frames the burst, queried fresh at the click; it never pans.
      const t = burstTarget()
      if (t) findBurst(t).then((b) => b && frameSpan(b.start, b.end))
      return
    }
    const isMarquee = y >= RULER_H && status.samples > 0 && (e.button === 2 || (e.button === 0 && e.shiftKey))
    if (isMarquee) {
      e.preventDefault()
      ;(e.target as Element).setPointerCapture(e.pointerId)
      if (get().hover || get().measurement) set({ hover: null, measurement: null })
      const cx = Math.min(Math.max(x, 0), size.current.w)
      const startSample = view.start + cx * view.spp
      const next: Marquee = { startSample, endSample: startSample }
      marqueeRef.current = next
      setMarquee(next)
      drag.current = { kind: 'marquee', x0: cx, last: cx, moved: false }
      requestDraw()
      return
    }
    if (e.button !== 0) return
    ;(e.target as Element).setPointerCapture(e.pointerId)
    if (y < RULER_H) {
      let nearestId: string | null = null
      let nearestDist = 9
      for (const m of markers) {
        const dist = Math.abs((m.sample - view.start) / view.spp - x)
        if (dist < nearestDist) {
          nearestDist = dist
          nearestId = m.id
        }
      }
      const raw = view.start + x * view.spp
      const markerId = nearestId ?? addMarker(raw, { silent: true }).id
      if (nearestId) moveMarker(markerId, raw)
      if (e.shiftKey) {
        snapToEdge(raw, view.spp).then((snapped) => moveMarker(markerId, snapped))
      }
      drag.current = { kind: 'marker', markerId, x0: x, last: x, moved: false }
    } else {
      drag.current = { kind: 'pan', x0: x, last: x, moved: false }
    }
  }

  const onPointerMove = (e: React.PointerEvent) => {
    const { x, y } = local(e)
    const { view } = get()
    const sample = view.start + x * view.spp
    pointer.current = { x, y }
    modRef.current = isMod(e)
    const dr = drag.current
    if (dr) {
      if (dr.kind === 'marquee') {
        const cx = Math.min(Math.max(x, 0), size.current.w)
        if (Math.abs(cx - dr.x0) >= 4) dr.moved = true
        const cur = marqueeRef.current
        if (cur) {
          const next: Marquee = { startSample: cur.startSample, endSample: view.start + cx * view.spp }
          marqueeRef.current = next
          setMarquee(next)
          requestDraw()
        }
        dr.last = cx
        return
      }
      if (Math.abs(x - dr.x0) > 3) dr.moved = true
      if (dr.kind === 'pan') panBy(dr.last - x)
      else if (dr.markerId) {
        moveMarker(dr.markerId, sample)
        if (e.shiftKey) {
          const id = dr.markerId
          snapToEdge(sample, view.spp).then((snapped) => moveMarker(id, snapped))
        }
      }
      dr.last = x
      return
    }
    const row = y >= RULER_H ? rowAt(y) : undefined
    const channel = row?.kind === 'channel' ? row.ch.index : null
    set({ hover: { sample, channel, x, y } })
    if (channel !== null) measure(channel, Math.floor(sample))
    else if (get().measurement) set({ measurement: null })
  }

  const onPointerUp = async (e: React.PointerEvent) => {
    const dr = drag.current
    drag.current = null
    if (dr?.kind === 'marquee') {
      const m = marqueeRef.current
      marqueeRef.current = null
      setMarquee(null)
      requestDraw()
      if (dr.moved && m && Math.abs(m.endSample - m.startSample) > 0) {
        zoomToSpan(m.startSample, m.endSample)
      }
      return
    }
    if (!dr || dr.moved || dr.kind !== 'pan') return
    // Click on an annotation row focuses the data table.
    const { x, y } = local(e)
    const row = rowAt(y)
    if (row?.kind === 'decoder') {
      const sample = get().view.start + x * get().view.spp
      const index = await engine.annotationIndex(row.dec.id, row.row, sample)
      set({ table: { ...get().table, decoder: row.dec.id, row: row.row, focus: index, mode: 'table', query: '', classFilter: 'all' } })
    }
  }

  const onPointerCancel = () => {
    const dr = drag.current
    drag.current = null
    if (dr?.kind === 'marquee' || marqueeRef.current) {
      marqueeRef.current = null
      setMarquee(null)
      requestDraw()
    }
  }

  const onWheel = (e: React.WheelEvent) => {
    const { x } = local(e)
    if (get().measurement) set({ measurement: null })
    if (e.altKey && gutterRef.current) {
      gutterRef.current.scrollTop += e.deltaY
      return
    }
    const horizontal = Math.abs(e.deltaX) > Math.abs(e.deltaY)
    if (horizontal || e.shiftKey) panBy(horizontal ? e.deltaX : e.deltaY)
    else {
      const k = e.ctrlKey ? 0.012 : 0.0025 // pinch deltas are small
      zoomAt(Math.exp(e.deltaY * k), x)
    }
  }

  // Wheel needs a non-passive listener to stop the page from scrolling.
  useEffect(() => {
    const el = plotRef.current!
    const stop = (e: WheelEvent) => e.preventDefault()
    el.addEventListener('wheel', stop, { passive: false })
    return () => el.removeEventListener('wheel', stop)
  }, [])

  const hidden = channels.filter((c) => !c.visible)
  const layoutActive = decoderPlacement === 'above' || reverseChannels || trackOrder.length > 0
  const rowKeys = rows.map(rowTrackKey)
  const dragIdx = dragKey ? rowKeys.indexOf(dragKey) : -1

  const beginDrag = useCallback((key: string, e: React.DragEvent) => {
    dragKeyRef.current = key
    setDragKey(key)
    e.dataTransfer.effectAllowed = 'move'
    e.dataTransfer.setData('text/plain', key)
  }, [])

  const onTrackDragOver = useCallback((key: string, e: React.DragEvent) => {
    e.preventDefault()
    e.dataTransfer.dropEffect = 'move'
    if (dragKeyRef.current) setDropTarget(key)
  }, [])

  const endDrag = useCallback(() => {
    dragKeyRef.current = null
    setDragKey(null)
    setDropTarget(null)
  }, [])

  const handleDrop = useCallback(
    (targetKey: string, e: React.DragEvent) => {
      e.preventDefault()
      const from = dragKeyRef.current || e.dataTransfer.getData('text/plain')
      if (from && from !== targetKey) reorderTrack(from, targetKey)
      endDrag()
    },
    [endDrag]
  )

  return (
    <div className="wave">
      <div
        className="gutter"
        ref={gutterRef}
        onScroll={(e) => {
          scrollRef.current = e.currentTarget.scrollTop
          requestDraw()
        }}
      >
        <div className="gutter-head" style={{ height: RULER_H }}>
          <span>Channels</span>
          <div className="gutter-head-actions">
            {hidden.length > 0 && (
              <button className="link" onClick={showAllChannels}>
                Show {hidden.length} hidden
              </button>
            )}
            <button
              ref={layoutBtnRef}
              className={`icon-btn gutter-layout-btn ${layoutActive ? 'on' : ''}`}
              title="Track layout & decoder placement"
              aria-label="Track layout"
              aria-expanded={layoutOpen}
              onClick={() => setLayoutOpen((v) => !v)}
            >
              <Rows3 size={13} />
            </button>
          </div>
        </div>
        <div style={{ height: totalH + 40, position: 'relative' }}>
          {rows.map((r, idx) => {
            const key = rowTrackKey(r)
            const isTarget = dropTarget === key && dragKey !== key
            const dropPos: 'none' | 'before' | 'after' = !isTarget
              ? 'none'
              : dragIdx >= 0 && dragIdx < idx
                ? 'after'
                : 'before'
            return r.kind === 'channel' ? (
              <ChannelLabel
                key={key}
                trackKey={key}
                ch={r.ch}
                top={r.y}
                isDragging={dragKey === key}
                dropPos={dropPos}
                onDragStart={beginDrag}
                onDragOver={onTrackDragOver}
                onDrop={handleDrop}
                onDragEnd={endDrag}
              />
            ) : (
              <div
                key={key}
                data-track-key={key}
                className={`dec-label ${dragKey === key ? 'dragging' : ''} ${dropPos === 'before' ? 'drop-target' : dropPos === 'after' ? 'drop-target-after' : ''}`}
                style={{ top: r.y, height: r.h }}
                draggable
                title="Drag to reorder"
                onDragStart={(e) => beginDrag(key, e)}
                onDragOver={(e) => {
                  e.preventDefault()
                  e.dataTransfer.dropEffect = 'move'
                  if (dragKeyRef.current) setDropTarget(key)
                }}
                onDrop={(e) => handleDrop(key, e)}
                onDragEnd={endDrag}
              >
                <span className="dec-grip" aria-hidden="true">
                  <GripVertical size={11} />
                </span>
                <span className="dot" style={{ background: r.dec.color }} />
                <span className="dec-name">{r.dec.name}</span>
                <span className="dec-row">{r.label}</span>
              </div>
            )
          })}
        </div>
      </div>
      {layoutOpen && (
        <div className="popover layout-menu" ref={layoutMenuRef}>
          <div className="popover-title">Track layout</div>
          <div className="layout-row">
            <span className="layout-label">Decoder rows</span>
            <div className="layout-seg" role="group" aria-label="Decoder row placement">
              <button
                className={decoderPlacement === 'below' ? 'on' : ''}
                onClick={() => setDecoderPlacement('below')}
              >
                Below signals
              </button>
              <button
                className={decoderPlacement === 'above' ? 'on' : ''}
                onClick={() => setDecoderPlacement('above')}
              >
                Above signals
              </button>
            </div>
          </div>
          <div className="layout-row">
            <span className="layout-label">Channel order</span>
            <div className="layout-seg" role="group" aria-label="Channel order">
              <button className={!reverseChannels ? 'on' : ''} onClick={() => setReverseChannels(false)}>
                Top-down
              </button>
              <button className={reverseChannels ? 'on' : ''} onClick={() => setReverseChannels(true)}>
                Bottom-up
              </button>
            </div>
          </div>
          <div className="layout-foot">
            <span className="muted">Drag any channel or decoder row in the gutter to reorder.</span>
            {trackOrder.length > 0 && (
              <button className="link" onClick={resetTrackOrder}>
                Reset order
              </button>
            )}
          </div>
        </div>
      )}
      <div
        className="plot"
        ref={plotRef}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerCancel}
        onContextMenu={(e) => e.preventDefault()}
        onPointerLeave={() => {
          pointer.current = null
          if (!drag.current) set({ hover: null, measurement: null })
          requestDraw()
        }}
        onDoubleClick={(e) => local(e).y < RULER_H && clearMarkers()}
        onWheel={onWheel}
        style={marquee ? { cursor: 'zoom-in' } : highlight || burst ? { cursor: 'pointer' } : undefined}
      >
        <canvas ref={canvasRef} />
        <MarqueeHud marquee={marquee} />
        <HoverTip />
        <EmptyState />
      </div>
    </div>
  )
}

const ChannelLabel = memo(function ChannelLabel({
  trackKey,
  ch,
  top,
  isDragging,
  dropPos,
  onDragStart,
  onDragOver,
  onDrop,
  onDragEnd
}: {
  trackKey: string
  ch: Channel
  top: number
  isDragging: boolean
  dropPos: 'none' | 'before' | 'after'
  onDragStart: (key: string, e: React.DragEvent) => void
  onDragOver: (key: string, e: React.DragEvent) => void
  onDrop: (key: string, e: React.DragEvent) => void
  onDragEnd: () => void
}) {
  const [editing, setEditing] = useState(false)
  // Drawn by us rather than a native `title`, which Electron doesn't reliably show.
  const [tip, setTip] = useState<{ left: number; top?: number; bottom?: number } | null>(null)
  const hint = triggerHint(ch.trigger)

  const cycleColor = (e: React.MouseEvent) => {
    e.stopPropagation()
    const i = PALETTE.indexOf(ch.color)
    updateChannel(ch.index, { color: PALETTE[(i + 1) % PALETTE.length] })
  }

  return (
    <div
      data-track-key={trackKey}
      className={`ch-label ${isDragging ? 'dragging' : ''} ${dropPos === 'before' ? 'drop-target' : dropPos === 'after' ? 'drop-target-after' : ''}`}
      style={{ top, height: CH_H }}
      draggable={!editing}
      onDragStart={(e) => onDragStart(trackKey, e)}
      onDragOver={(e) => onDragOver(trackKey, e)}
      onDrop={(e) => onDrop(trackKey, e)}
      onDragEnd={onDragEnd}
    >
      <span className="ch-bar clickable" style={{ background: ch.color }} onClick={cycleColor} title="Click to change color" />
      <span className="ch-index">D{ch.index}</span>
      {editing ? (
        <input
          autoFocus
          className="ch-input"
          defaultValue={ch.name}
          onBlur={(e) => {
            updateChannel(ch.index, { name: e.target.value.trim() || `D${ch.index}` })
            setEditing(false)
          }}
          onKeyDown={(e) => (e.key === 'Enter' || e.key === 'Escape') && (e.target as HTMLInputElement).blur()}
        />
      ) : (
        <span className="ch-name" onDoubleClick={() => setEditing(true)} title="Double-click to rename · Drag to reorder">
          {ch.name}
        </span>
      )}
      <span className="ch-actions">
        <button
          className={`icon-btn trig ${ch.trigger ? 'on' : ''}`}
          aria-label={hint.join(' ')}
          onMouseEnter={(e) => {
            // Anchor to the label's right edge so the tip stays put as the button resizes.
            const r = e.currentTarget.closest('.ch-label')!.getBoundingClientRect()
            const below = r.top < window.innerHeight / 2
            setTip({ left: r.right + 8, ...(below ? { top: r.top } : { bottom: window.innerHeight - r.bottom }) })
          }}
          onMouseLeave={() => setTip(null)}
          onClick={() => cycleTrigger(ch.index)}
        >
          {ch.trigger ? (
            <>
              {TRIGGER_ICON[ch.trigger]}
              <span>{TRIGGER_NAME[ch.trigger]}</span>
            </>
          ) : (
            <Zap size={13} />
          )}
        </button>
        <button className="icon-btn" title="Hide channel" onClick={() => updateChannel(ch.index, { visible: false })}>
          <EyeOff size={13} />
        </button>
      </span>
      {tip && (
        <div className="trig-tip" role="tooltip" style={tip}>
          {hint.map((line) => (
            <div key={line}>{line}</div>
          ))}
        </div>
      )}
    </div>
  )
})

function MarqueeHud({ marquee }: { marquee: Marquee | null }) {
  const view = useStore((s) => s.view)
  const plotWidth = useStore((s) => s.plotWidth)
  const rate = useStore((s) => s.status.samplerate)
  if (!marquee || rate <= 0) return null
  const lo = Math.min(marquee.startSample, marquee.endSample)
  const hi = Math.max(marquee.startSample, marquee.endSample)
  const x0 = Math.max(0, Math.min(plotWidth, (lo - view.start) / view.spp))
  const x1 = Math.max(0, Math.min(plotWidth, (hi - view.start) / view.spp))
  if (x1 - x0 < 4) return null
  const dt = (hi - lo) / rate
  const midX = Math.min(Math.max((x0 + x1) / 2, 92), Math.max(92, plotWidth - 92))
  return (
    <div className="marquee-hud" style={{ left: midX, top: RULER_H + 8 }}>
      <span className="marquee-dt">Δt {fmtTime(dt, 4)}</span>
      {dt > 0 && <span className="marquee-freq">{fmtFreq(1 / dt, 4)}</span>}
    </div>
  )
}

function HoverTip() {
  const hover = useStore((s) => s.hover)
  const m = useStore((s) => s.measurement)
  const rate = useStore((s) => s.status.samplerate)
  if (!hover || !m || hover.channel === null) return null
  const width = (m.end - m.start) / rate
  const period = m.period ? m.period / rate : null
  return (
    <div className="hover-tip" style={{ left: hover.x + 14, top: hover.y + 14 }}>
      <div>
        <b>{m.high ? 'High' : 'Low'}</b> {fmtTime(width)}
      </div>
      {period && (
        <>
          <div>
            <span className="muted">Period</span> {fmtTime(period)}
          </div>
          <div>
            <span className="muted">Freq</span> {fmtFreq(1 / period)}
          </div>
          <div>
            <span className="muted">Duty</span> {(((m.highTime ?? 0) / (m.period ?? 1)) * 100).toFixed(1)}%
          </div>
        </>
      )}
    </div>
  )
}

function EmptyState() {
  const samples = useStore((s) => s.status.samples)
  const state = useStore((s) => s.status.state)
  if (samples > 0 || state === 'running') return null
  return (
    <div className="empty">
      <div className="empty-title">{state === 'waiting' ? 'Waiting for trigger…' : 'No capture yet'}</div>
      <div className="empty-sub">
        Press <kbd>Space</kbd> to start, <kbd>{MOD_SYM}O</kbd> to open a .sr or .vcd file, or <kbd>{MOD_SYM}K</kbd> for commands
      </div>
    </div>
  )
}
