import { describe, expect, it } from 'vitest'
import { fmtTick } from './format'

describe('fmtTick', () => {
  it('auto-scales µs steps at ms magnitudes to human-friendly ms units', () => {
    const step = 200e-6
    expect(fmtTick(0, step)).toBe('0 µs')
    expect(fmtTick(200e-6, step)).toBe('200 µs')
    expect(fmtTick(800e-6, step)).toBe('800 µs')
    expect(fmtTick(1e-3, step)).toBe('1 ms')
    expect(fmtTick(2e-3, step)).toBe('2 ms')
    expect(fmtTick(2.2e-3, step)).toBe('2.2 ms')
    expect(fmtTick(20e-3, step)).toBe('20 ms')
    expect(fmtTick(20.2e-3, step)).toBe('20.2 ms')
  })

  it('auto-scales across ps -> ns -> µs -> ms -> s transitions', () => {
    // ps -> ns
    expect(fmtTick(500e-12, 100e-12)).toBe('500 ps')
    expect(fmtTick(1e-9, 200e-12)).toBe('1 ns')
    expect(fmtTick(1.2e-9, 200e-12)).toBe('1.2 ns')

    // ns -> µs
    expect(fmtTick(500e-9, 500e-9)).toBe('500 ns')
    expect(fmtTick(1e-6, 500e-9)).toBe('1 µs')
    expect(fmtTick(1.5e-6, 500e-9)).toBe('1.5 µs')
    expect(fmtTick(2e-6, 500e-9)).toBe('2 µs')

    // µs -> ms (fine step preserving multi-decimal precision)
    expect(fmtTick(999.9e-6, 100e-9)).toBe('999.9 µs')
    expect(fmtTick(1e-3, 100e-9)).toBe('1 ms')
    expect(fmtTick(20.02e-3, 20e-6)).toBe('20.02 ms')
    expect(fmtTick(100.001e-3, 1e-6)).toBe('100.001 ms')

    // ms -> s
    expect(fmtTick(800e-3, 200e-3)).toBe('800 ms')
    expect(fmtTick(1, 200e-3)).toBe('1 s')
    expect(fmtTick(1.5, 500e-3)).toBe('1.5 s')
    expect(fmtTick(1.5, 50e-3)).toBe('1.5 s')
    expect(fmtTick(1.55, 50e-3)).toBe('1.55 s')
  })

  it('handles negative pre-trigger timestamps and floating-point drift cleanly', () => {
    const step = 200e-6
    expect(fmtTick(-2e-3, step)).toBe('-2 ms')
    expect(fmtTick(-2.2e-3, step)).toBe('-2.2 ms')
    expect(fmtTick(-200e-6, step)).toBe('-200 µs')
    // Simulated accumulation drift near zero and near 1 ms
    expect(fmtTick(-1.0842021724855044e-19, step)).toBe('0 µs')
    expect(fmtTick(0.0002 * 5, step)).toBe('1 ms')
    expect(fmtTick(0.0009999999999999998, step)).toBe('1 ms')
    expect(fmtTick(0.0002 * 10, step)).toBe('2 ms')
    expect(fmtTick(0.0002 * 11, step)).toBe('2.2 ms')
    expect(fmtTick(0.0002 * 100, step)).toBe('20 ms')
  })

  it('handles non-finite values safely', () => {
    expect(fmtTick(NaN, 1e-3)).toBe('—')
    expect(fmtTick(Infinity, 1e-3)).toBe('—')
  })
})
