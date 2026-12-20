import { describe, expect, it, vi } from 'vitest'

vi.mock('../api', () => ({
  bridge: {},
  engine: { render: vi.fn() }
}))

import { buildOverviewIndicators, hitOverviewIndicators, indicatorX } from './Overview'

describe('Overview indicator helpers', () => {
  it('collects bookmarks, trigger, and markers in back-to-front draw order and filters out-of-range samples', () => {
    const items = buildOverviewIndicators(
      500,
      { a: 250, b: 750 },
      [
        { id: 'b1', sample: 100, label: 'Start', color: '#37d67a' },
        { id: 'b2', sample: 1200, label: 'Out of range', color: '#ff0000' }
      ],
      1000
    )
    expect(items.map((i) => i.id)).toEqual(['bm:b1', 'trigger', 'marker:a', 'marker:b'])
    expect(items[0]).toMatchObject({ kind: 'bookmark', badge: null, label: 'Start' })
    expect(items[1]).toMatchObject({ kind: 'trigger', badge: 'T', label: 'Trigger (T)' })
    expect(items[2]).toMatchObject({ kind: 'marker', badge: 'A', label: 'Marker A' })
    expect(items[3]).toMatchObject({ kind: 'marker', badge: 'B', label: 'Marker B' })
  })

  it('returns empty list when capture has zero samples', () => {
    expect(buildOverviewIndicators(0, { a: 0, b: 0 }, [], 0)).toEqual([])
  })

  it('maps proportional horizontal positions cleanly across resize and capture growth', () => {
    expect(indicatorX(0, 1000, 800)).toBe(1)
    expect(indicatorX(250, 1000, 800)).toBe(200)
    expect(indicatorX(500, 1000, 800)).toBe(400)
    expect(indicatorX(1000, 1000, 800)).toBe(799)
    // Window resize to 400px preserves exact proportion
    expect(indicatorX(250, 1000, 400)).toBe(100)
    // Live capture growth to 2000 samples shifts indicator proportionally left
    expect(indicatorX(250, 2000, 800)).toBe(100)
  })

  it('hit-tests nearby indicators sorted by distance and priority', () => {
    const items = buildOverviewIndicators(
      500,
      { a: 502, b: 800 },
      [{ id: 'b1', sample: 500, label: 'Note', color: '#37d67a' }],
      1000
    )
    // At x = 400 (sample 500 on 800px width): trigger & bookmark are 0px away, marker A is 1.6px away
    const hits = hitOverviewIndicators(items, 400, 1000, 800, 8)
    expect(hits.map((h) => h.id)).toEqual(['trigger', 'bm:b1', 'marker:a'])
    // At x = 640 (sample 800): only marker B matches
    expect(hitOverviewIndicators(items, 640, 1000, 800, 8).map((h) => h.id)).toEqual(['marker:b'])
    // Far away: empty
    expect(hitOverviewIndicators(items, 100, 1000, 800, 8)).toEqual([])
  })
})
