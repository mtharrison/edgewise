import { describe, expect, it } from 'vitest'
import {
  colorForBadge,
  computeConsecutiveDeltas,
  computePairDelta,
  getPrimaryMarkerSample,
  markerRulerTag,
  markerTooltipLabel,
  nextMarkerBadge,
  resolveMarkerRange,
  sortMarkersBySample
} from './markers'
import type { Marker } from './types'

const mk = (badge: string, sample: number, label = badge): Marker => ({
  id: `id-${badge}`,
  badge,
  label,
  sample,
  color: colorForBadge(badge)
})

describe('unified marker helpers', () => {
  it('allocates sequential badges A..Z then M27+', () => {
    expect(nextMarkerBadge([])).toBe('A')
    expect(nextMarkerBadge([mk('A', 10)])).toBe('B')
    expect(nextMarkerBadge([mk('A', 10), mk('B', 20)])).toBe('C')
    // Reuses gaps after deletion.
    expect(nextMarkerBadge([mk('A', 10), mk('C', 30)])).toBe('B')

    const all26 = Array.from({ length: 26 }, (_, i) => mk(String.fromCharCode(65 + i), i * 10))
    expect(nextMarkerBadge(all26)).toBe('M27')
    expect(nextMarkerBadge([...all26, mk('M27', 300)])).toBe('M28')
  })

  it('computes consecutive pairwise deltas across 4+ markers in chronological order', () => {
    // Pass markers out of sample order to confirm sorting.
    const list = [mk('C', 4000), mk('A', 1000), mk('D', 9000), mk('B', 2000)]
    const sorted = sortMarkersBySample(list)
    expect(sorted.map((m) => m.badge)).toEqual(['A', 'B', 'C', 'D'])

    const deltas = computeConsecutiveDeltas(list, 1_000_000) // 1 MHz -> 1 µs/sample
    expect(deltas).toHaveLength(3)
    expect(deltas.map((d) => `${d.from.badge}->${d.to.badge}`)).toEqual(['A->B', 'B->C', 'C->D'])
    expect(deltas[0].dtSec).toBeCloseTo(1e-3)
    expect(deltas[0].freqHz).toBeCloseTo(1000)
    expect(deltas[1].dtSec).toBeCloseTo(2e-3)
    expect(deltas[1].freqHz).toBeCloseTo(500)
    expect(deltas[2].dtSec).toBeCloseTo(5e-3)
    expect(deltas[2].freqHz).toBeCloseTo(200)
  })

  it('resolves default A->B pair, custom selected pair, and fallbacks after deletion', () => {
    const a = mk('A', 100)
    const b = mk('B', 200)
    const c = mk('C', 500)
    const d = mk('D', 900)

    expect(resolveMarkerRange([a], null)).toBeNull()
    expect(resolveMarkerRange([a, b, c, d], null)?.map((m) => m.badge)).toEqual(['A', 'B'])
    expect(resolveMarkerRange([a, b, c, d], [b.id, d.id])?.map((m) => m.badge)).toEqual(['B', 'D'])

    // If selected pair is broken (marker deleted), falls back to A->B or first two chronological markers.
    expect(resolveMarkerRange([a, b, c], [b.id, d.id])?.map((m) => m.badge)).toEqual(['A', 'B'])
    expect(resolveMarkerRange([c, d], null)?.map((m) => m.badge)).toEqual(['C', 'D'])

    // Pair delta works regardless of order.
    const bd = computePairDelta(d, b, 100_000)
    expect(bd.dtSamples).toBe(700)
    expect(bd.dtSec).toBeCloseTo(7e-3)
  })

  it('picks primary anchor marker and formats ruler/tooltip tags cleanly', () => {
    const a = mk('A', 300, 'A')
    const b = mk('B', 100, 'CS Low')
    const c = mk('C', 500, 'VeryLongMarkerLabel')

    expect(getPrimaryMarkerSample([b, a])).toBe(300)
    expect(getPrimaryMarkerSample([b, c])).toBe(100)
    expect(getPrimaryMarkerSample([])).toBeNull()

    expect(markerRulerTag(a)).toBe('A')
    expect(markerRulerTag(b)).toBe('B: CS Low')
    expect(markerRulerTag(c)).toBe('C: VeryLong…')

    expect(markerTooltipLabel(a)).toBe('Marker A')
    expect(markerTooltipLabel(b)).toBe('B · CS Low')
  })
})
