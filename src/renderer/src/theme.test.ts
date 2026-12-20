import { describe, expect, it } from 'vitest'
import { adaptTraceColor, getCanvasTheme, parseThemeMode, resolveTheme } from './theme'

function relativeLuminance(hex: string): number {
  const ch = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255
    return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4)
  })
  return 0.2126 * ch[0] + 0.7152 * ch[1] + 0.0722 * ch[2]
}

function contrastRatio(hexA: string, hexB: string): number {
  const l1 = relativeLuminance(hexA)
  const l2 = relativeLuminance(hexB)
  return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05)
}

describe('theme utilities', () => {
  it('parses theme modes safely with dark default', () => {
    expect(parseThemeMode('dark')).toBe('dark')
    expect(parseThemeMode('light')).toBe('light')
    expect(parseThemeMode('system')).toBe('system')
    expect(parseThemeMode(null)).toBe('dark')
    expect(parseThemeMode('sepia')).toBe('dark')
  })

  it('resolves explicit and system themes accurately', () => {
    expect(resolveTheme('dark', true)).toBe('dark')
    expect(resolveTheme('light', false)).toBe('light')
    expect(resolveTheme('system', true)).toBe('light')
    expect(resolveTheme('system', false)).toBe('dark')
  })

  it('adapts bright channel palette colors for high WCAG contrast on white light-theme canvas', () => {
    const palette = ['#ff6b9a', '#ff9f43', '#ffd43b', '#51cf66', '#22d3ee', '#4dabf7', '#9775fa', '#f783ac']
    for (const c of palette) {
      expect(adaptTraceColor(c, 'dark')).toBe(c)
      const light = adaptTraceColor(c, 'light')
      expect(contrastRatio(light, '#ffffff')).toBeGreaterThanOrEqual(4.5)
    }
  })

  it('provides high-contrast ruler and pill tokens for both dark and light canvas themes', () => {
    const dark = getCanvasTheme('dark')
    const light = getCanvasTheme('light')
    expect(contrastRatio(dark.pillText, dark.bg)).toBeGreaterThanOrEqual(12)
    expect(contrastRatio(light.pillText, light.bg)).toBeGreaterThanOrEqual(14)
    expect(contrastRatio(dark.rulerText, dark.ruler)).toBeGreaterThanOrEqual(4.5)
    expect(contrastRatio(light.rulerText, light.ruler)).toBeGreaterThanOrEqual(6)
    expect(contrastRatio(light.flagText, light.markerA)).toBeGreaterThanOrEqual(4.0)
    expect(contrastRatio(light.flagText, light.trigger)).toBeGreaterThanOrEqual(5.0)
  })
})
