import { describe, expect, it, vi } from 'vitest'

vi.mock('../api', () => ({
  bridge: { platform: 'darwin' },
  engine: {}
}))

import { drawFrame, type Frame } from '../draw'
import { CH_H, layoutRows } from '../layout'
import { makeChannels } from '../store'

function mockCanvasCtx() {
  const fillRects: [number, number, number, number][] = []
  const lineTos: [number, number][] = []
  const moveTos: [number, number][] = []
  const ctx = {
    fillStyle: '',
    strokeStyle: '',
    lineWidth: 1,
    lineJoin: 'miter',
    font: '',
    textBaseline: 'middle',
    textAlign: 'left',
    save: vi.fn(),
    restore: vi.fn(),
    beginPath: vi.fn(),
    closePath: vi.fn(),
    rect: vi.fn(),
    clip: vi.fn(),
    translate: vi.fn(),
    moveTo: vi.fn((x: number, y: number) => moveTos.push([x, y])),
    lineTo: vi.fn((x: number, y: number) => lineTos.push([x, y])),
    stroke: vi.fn(),
    fill: vi.fn(),
    fillRect: vi.fn((x: number, y: number, w: number, h: number) => fillRects.push([x, y, w, h])),
    strokeRect: vi.fn(),
    roundRect: vi.fn(),
    arc: vi.fn(),
    bezierCurveTo: vi.fn(),
    setLineDash: vi.fn(),
    fillText: vi.fn(),
    measureText: vi.fn((s: string) => ({ width: s.length * 6 }))
  } as unknown as CanvasRenderingContext2D
  return { ctx, fillRects, lineTos, moveTos }
}

describe('32- and 64-channel waveform rendering and layout', () => {
  it('draws 64-channel BigUint64Array LOD waveforms including bits 31, 32, and 63', () => {
    const channels = makeChannels(64)
    const rows = layoutRows(channels, [])
    expect(rows).toHaveLength(64)

    // 4 pixel columns: toggle on D0, D31, D32, D63
    const b0 = 1n << 0n
    const b31 = 1n << 31n
    const b32 = 1n << 32n
    const b63 = 1n << 63n
    const lod = new BigUint64Array([
      0n, 0n,
      b0 | b31 | b32 | b63, 0n,
      b0 | b31 | b32 | b63, b31 | b63,
      0n, 0n
    ])

    // Scroll to the bottom so D60..D63 are in viewport (viewport height 300px, CH_H=44)
    const scrollY = 58 * CH_H
    const mock = mockCanvasCtx()
    const frame: Frame = {
      view: { start: 0, spp: 2 },
      samplerate: 10_000_000,
      samples: 1000,
      trigger: null,
      rows,
      scrollY,
      wave: { kind: 'lod', data: lod, start: 0, spp: 2 },
      annotations: new Map(),
      markers: { a: null, b: null },
      bookmarks: [],
      hover: null,
      measurement: null,
      hoverChannel: null,
      highlight: null,
      burst: null,
      ghostWave: lod,
      ghostBounds: { startSample: 0, endSample: 1000 }
    }

    drawFrame(mock.ctx, 800, 300, 1, frame)

    // Row 63 is at y = 63 * 44 = 2772; hi = y + 9 = 2781, lo = y + 35 = 2807.
    const row63Y = 63 * CH_H
    const row63Hi = row63Y + 9
    const row63Lo = row63Y + CH_H - 9
    expect(mock.lineTos.some(([, y]) => y === row63Hi)).toBe(true)
    expect(mock.lineTos.some(([, y]) => y === row63Lo)).toBe(true)
    // High-fill and busy toggle bar drawn on D63.
    expect(mock.fillRects.some(([, y, , h]) => y === row63Hi && h === row63Lo - row63Hi)).toBe(true)

    // Viewport culling: D0 (y = 0) should NOT be drawn when scrolled to D58..D63.
    expect(mock.lineTos.some(([, y]) => y === 9)).toBe(false)
  })

  it('draws 64-channel BigUint64Array raw sample waveforms cleanly for D31, D32, and D63', () => {
    const channels = makeChannels(64)
    const rows = layoutRows(channels, [])
    const b31 = 1n << 31n
    const b32 = 1n << 32n
    const b63 = 1n << 63n
    const raw = new BigUint64Array([0n, b31 | b32, b32 | b63, b63, 0n])

    // Check D31 and D32 in mid-scroll viewport.
    const mockMid = mockCanvasCtx()
    drawFrame(mockMid.ctx, 800, 300, 1, {
      view: { start: 0, spp: 0.25 },
      samplerate: 10_000_000,
      samples: 100,
      trigger: null,
      rows,
      scrollY: 30 * CH_H,
      wave: { kind: 'raw', data: raw, first: 0 },
      annotations: new Map(),
      markers: { a: null, b: null },
      bookmarks: [],
      hover: null,
      measurement: null,
      hoverChannel: null,
      highlight: null,
      burst: null
    })

    const d31Hi = 31 * CH_H + 9
    const d32Hi = 32 * CH_H + 9
    expect(mockMid.lineTos.some(([, y]) => y === d31Hi)).toBe(true)
    expect(mockMid.lineTos.some(([, y]) => y === d32Hi)).toBe(true)
    expect(mockMid.fillRects.some(([, y]) => y === d31Hi)).toBe(true)
    expect(mockMid.fillRects.some(([, y]) => y === d32Hi)).toBe(true)
  })

  it('places decoder rows under high-numbered channels in 64-channel layouts', () => {
    const channels = makeChannels(64)
    const rows = layoutRows(channels, [
      {
        id: 1,
        name: 'SPI',
        color: '#7c6cff',
        config: { kind: 'spi', clk: 48, mosi: 49, miso: 50, cs: 63 },
        rows: ['MOSI', 'MISO'],
        visible: true
      }
    ])
    expect(rows).toHaveLength(66)
    expect(rows[63].kind).toBe('channel')
    expect(rows[64].kind).toBe('decoder')
    expect(rows[65].kind).toBe('decoder')
  })
})
