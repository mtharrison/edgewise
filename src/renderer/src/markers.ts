import type { Marker } from './types'

/** Distinct high-contrast colors for unified measurement markers A, B, C, D, … */
export const MARKER_COLORS = [
  '#22d3ee', // A: cyan
  '#ff9f43', // B: orange
  '#a78bfa', // C: violet
  '#4ade80', // D: emerald
  '#f472b6', // E: pink
  '#facc15', // F: amber
  '#38bdf8', // G: sky
  '#fb7185' // H: rose
]

export interface MarkerDelta {
  from: Marker
  to: Marker
  dtSamples: number
  dtSec: number
  freqHz: number | null
}

/** Allocates the next available short badge: A..Z, then M27, M28, … */
export function nextMarkerBadge(markers: Marker[]): string {
  const used = new Set(markers.map((m) => m.badge.toUpperCase()))
  for (let i = 0; i < 26; i++) {
    const letter = String.fromCharCode(65 + i)
    if (!used.has(letter)) return letter
  }
  let n = 27
  while (used.has(`M${n}`)) n++
  return `M${n}`
}

/** Deterministic accent color for a marker badge (A -> cyan, B -> orange, C -> violet, …). */
export function colorForBadge(badge: string, fallbackIndex = 0): string {
  const upper = badge.toUpperCase()
  if (upper.length === 1 && upper >= 'A' && upper <= 'Z') {
    return MARKER_COLORS[(upper.charCodeAt(0) - 65) % MARKER_COLORS.length]
  }
  return MARKER_COLORS[fallbackIndex % MARKER_COLORS.length]
}

/** Returns markers sorted chronologically by sample position (tie-broken by badge). */
export function sortMarkersBySample(markers: Marker[]): Marker[] {
  return [...markers].sort((a, b) => a.sample - b.sample || a.badge.localeCompare(b.badge))
}

/**
 * Resolves the active marker pair used to scope Range Stats, Timing Contracts, and the shaded
 * waveform/overview range band:
 * 1. Explicit `markerRange` when both IDs exist and are distinct.
 * 2. Default pair `[A, B]` when markers with badges `'A'` and `'B'` both exist.
 * 3. Otherwise the first two markers in chronological order (when at least two exist).
 */
export function resolveMarkerRange(markers: Marker[], markerRange: [string, string] | null): [Marker, Marker] | null {
  if (markers.length < 2) return null
  if (markerRange) {
    const [fromId, toId] = markerRange
    if (fromId !== toId) {
      const from = markers.find((m) => m.id === fromId)
      const to = markers.find((m) => m.id === toId)
      if (from && to) return [from, to]
    }
  }
  const a = markers.find((m) => m.badge === 'A')
  const b = markers.find((m) => m.badge === 'B')
  if (a && b) return [a, b]
  const sorted = sortMarkersBySample(markers)
  return [sorted[0], sorted[1]]
}

/** Sample position of the primary anchor marker (Marker A if present, else first scoped/chronological marker). */
export function getPrimaryMarkerSample(markers: Marker[], markerRange: [string, string] | null = null): number | null {
  if (markers.length === 0) return null
  const a = markers.find((m) => m.badge === 'A')
  if (a) return a.sample
  const pair = resolveMarkerRange(markers, markerRange)
  if (pair) return pair[0].sample
  return sortMarkersBySample(markers)[0].sample
}

/** Computes Δt and 1/Δ between two markers. */
export function computePairDelta(from: Marker, to: Marker, samplerate: number): MarkerDelta {
  const dtSamples = Math.abs(to.sample - from.sample)
  const dtSec = samplerate > 0 ? dtSamples / samplerate : 0
  return {
    from,
    to,
    dtSamples,
    dtSec,
    freqHz: dtSec > 0 ? 1 / dtSec : null
  }
}

/** Computes consecutive pairwise deltas (M0→M1, M1→M2, …) across markers sorted by sample time. */
export function computeConsecutiveDeltas(markers: Marker[], samplerate: number): MarkerDelta[] {
  const sorted = sortMarkersBySample(markers)
  const out: MarkerDelta[] = []
  for (let i = 0; i + 1 < sorted.length; i++) {
    out.push(computePairDelta(sorted[i], sorted[i + 1], samplerate))
  }
  return out
}

/** Compact label for the ruler flag: just the badge ('A', 'B', …) or 'A: Name' when renamed. */
export function markerRulerTag(m: Marker): string {
  const label = m.label.trim()
  if (!label || label === m.badge) return m.badge
  const short = label.length > 9 ? `${label.slice(0, 8)}…` : label
  return `${m.badge}: ${short}`
}

/** Readable tooltip label for the overview strip. */
export function markerTooltipLabel(m: Marker): string {
  const label = m.label.trim()
  if (!label || label === m.badge) return `Marker ${m.badge}`
  return `${m.badge} · ${label}`
}
