import { describe, expect, it, vi } from 'vitest'

vi.mock('../api', () => ({
  bridge: {},
  engine: { render: vi.fn() }
}))

import { buildOverviewIndicators, hitOverviewIndicators, indicatorX } from './Overview'

describe('Overview indicator helpers', () => {
  it('collects trigger and unified markers in back-to-front draw order and filters out-of-range samples', () => {
    const items = buildOverviewIndicators(
      500,
      [
        { id: 'm1', badge: 'A', sample: 250, label: 'A', color: '#22d3ee' },
        { id: 'm2', badge: 'B', sample: 750, label: 'B', color: '#ff9f43' },
        { id: 'm3', badge: 'C', sample: 100, label: 'Start', color: '#a78bfa' },
        { id: 'm4', badge: 'D', sample: 1200, label: 'Out of range', color: '#4ade80' }
      ],
      1000
    )
    expect(items.map((i) => i.id)).toEqual(['trigger', 'marker:m1', 'marker:m2', 'marker:m3'])
    expect(items[0]).toMatchObject({ kind: 'trigger', badge: 'T', label: 'Trigger (T)' })
    expect(items[1]).toMatchObject({ kind: 'marker', badge: 'A', label: 'Marker A' })
    expect(items[2]).toMatchObject({ kind: 'marker', badge: 'B', label: 'Marker B' })
    expect(items[3]).toMatchObject({ kind: 'marker', badge: 'C', label: 'C · Start' })
  })

  it('returns empty list when capture has zero samples', () => {
    expect(buildOverviewIndicators(0, [{ id: 'm1', badge: 'A', sample: 0, label: 'A', color: '#22d3ee' }], 0)).toEqual([])
  })

  it('maps proportional horizontal positions cleanly across resize and capture growth', () => {
    expect(indicatorX(0, 1000, 800)).toBe(1)
    expect(indicatorX(250, 1000, 800)).toBe(200)
    expect(indicatorX(500, 1000, 800)).toBe(400)
    expect(indicatorX(1000, 1000, 800)).toBe(799)
    expect(indicatorX(250, 1000, 400)).toBe(100)
    expect(indicatorX(250, 2000, 800)).toBe(100)
  })

  it('hit-tests nearby indicators sorted by distance and priority', () => {
    const items = buildOverviewIndicators(
      500,
      [
        { id: 'm1', badge: 'A', sample: 502, label: 'A', color: '#22d3ee' },
        { id: 'm2', badge: 'B', sample: 800, label: 'B', color: '#ff9f43' },
        { id: 'm3', badge: 'C', sample: 500, label: 'Note', color: '#a78bfa' }
      ],
      1000
    )
    // At x = 400 (sample 500 on 800px width): marker C and trigger are 0px away (marker priority first), marker A is 1.6px away
    const hits = hitOverviewIndicators(items, 400, 1000, 800, 8)
    expect(hits.map((h) => h.id)).toEqual(['marker:m3', 'trigger', 'marker:m1'])
    expect(hitOverviewIndicators(items, 640, 1000, 800, 8).map((h) => h.id)).toEqual(['marker:m2'])
    expect(hitOverviewIndicators(items, 100, 1000, 800, 8)).toEqual([])
  })
})
