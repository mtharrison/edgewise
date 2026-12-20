// Pure view maths, kept free of store and bridge imports so it can be unit tested.

export interface ViewRange {
  start: number
  spp: number
}

/** Fraction of the plot width a framed range spans; the rest is split as margins. */
export const FRAME_SPAN = 0.9

/** Fraction of the plot width panned per full-page keyboard step. */
export const PAGE_STEP_FRACTION = 0.85

/** Empty time, in seconds, the view may show before the capture start and after its end. */
export const VIEW_MARGIN_S = 0.01

/**
 * Clamps zoom to 64 px per sample in and, out, to the capture plus VIEW_MARGIN_S either side, and
 * keeps the view within VIEW_MARGIN_S of the capture. A non-positive sample rate means no margin.
 */
export function clampViewTo(start: number, spp: number, samples: number, plotWidth: number, samplerate: number): ViewRange {
  const n = Math.max(samples, 1)
  const margin = samplerate > 0 ? VIEW_MARGIN_S * samplerate : 0
  spp = Math.min(Math.max(spp, 1 / 64), (n + 2 * margin) / plotWidth)
  const visible = spp * plotWidth
  start = Math.min(Math.max(start, -margin), n + margin - visible)
  return { start, spp }
}

/** View that centres [start, end] and spans `spanFraction` of the plot width (before clamping). */
export function frameRange(start: number, end: number, plotWidth: number, spanFraction = FRAME_SPAN): ViewRange {
  const lo = Math.min(start, end)
  const hi = Math.max(start, end)
  const spp = Math.max(hi - lo, 0) / (plotWidth * spanFraction)
  const clamped = Math.max(spp, 1 / 64)
  return { start: (lo + hi) / 2 - (plotWidth / 2) * clamped, spp: clamped }
}

/** View that frames [start, end] across the exact plot width (100%, before clamping). */
export function frameExactRange(start: number, end: number, plotWidth: number): ViewRange {
  return frameRange(start, end, plotWidth, 1)
}

/** Pans by one full page (PAGE_STEP_FRACTION of the viewport width), clamped to view limits. */
export function pagePan(
  view: ViewRange,
  direction: -1 | 1,
  samples: number,
  plotWidth: number,
  samplerate: number
): ViewRange {
  const deltaSamples = direction * plotWidth * PAGE_STEP_FRACTION * view.spp
  return clampViewTo(view.start + deltaSamples, view.spp, samples, plotWidth, samplerate)
}

/** The annotation (or merged block) covering `sample`, within `tolerance` samples; the nearest wins. */
export function annotationAt<T extends { start: number; end: number }>(anns: T[], sample: number, tolerance: number): T | null {
  let best: T | null = null
  let bestDist = Infinity
  for (const a of anns) {
    const dist = sample < a.start ? a.start - sample : sample > a.end ? sample - a.end : 0
    if (dist <= tolerance && dist < bestDist) {
      best = a
      bestDist = dist
      if (dist === 0) break
    }
  }
  return best
}

const RHO = Math.SQRT2

/**
 * Smooth zoom-and-pan path from `a` to `b` (van Wijk & Nuij, "Smooth and efficient zooming
 * and panning"). A long pan zooms out on the way so both ends stay in sight. `at(t)` gives the
 * view `t` (0..1) along the path; `length` is its perceived length, used to pick a duration.
 */
export function viewPath(a: ViewRange, b: ViewRange, plotWidth: number) {
  const w0 = a.spp * plotWidth
  const w1 = b.spp * plotWidth
  const c0 = a.start + w0 / 2
  const dx = b.start + w1 / 2 - c0
  const toView = (center: number, width: number): ViewRange => ({ start: center - width / 2, spp: width / plotWidth })

  if (Math.abs(dx) < 1e-9 * Math.max(w0, w1)) {
    const length = Math.log(w1 / w0) / RHO
    return { length: Math.abs(length), at: (t: number) => toView(c0 + t * dx, w0 * Math.exp(RHO * t * length)) }
  }
  const d = Math.abs(dx)
  const r = (w: number, sign: number) => {
    const bb = (w1 * w1 - w0 * w0 + sign * RHO ** 4 * d * d) / (2 * w * RHO ** 2 * d)
    return Math.log(Math.sqrt(bb * bb + 1) - bb)
  }
  const r0 = r(w0, 1)
  const length = (r(w1, -1) - r0) / RHO
  return {
    length,
    at: (t: number) => {
      const s = t * length
      const u = (w0 / (RHO ** 2 * d)) * (Math.cosh(r0) * Math.tanh(RHO * s + r0) - Math.sinh(r0))
      return toView(c0 + u * dx, (w0 * Math.cosh(r0)) / Math.cosh(RHO * s + r0))
    }
  }
}
