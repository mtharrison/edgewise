export type ThemeMode = 'dark' | 'light' | 'system'
export type ResolvedTheme = 'dark' | 'light'

export const THEME_STORAGE_KEY = 'edgewise.theme'

export function parseThemeMode(raw: string | null | undefined): ThemeMode {
  return raw === 'dark' || raw === 'light' || raw === 'system' ? raw : 'dark'
}

export function loadThemeMode(): ThemeMode {
  try {
    return parseThemeMode(typeof localStorage !== 'undefined' ? localStorage.getItem(THEME_STORAGE_KEY) : null)
  } catch {
    return 'dark'
  }
}

export function saveThemeMode(mode: ThemeMode): void {
  try {
    if (typeof localStorage !== 'undefined') localStorage.setItem(THEME_STORAGE_KEY, mode)
  } catch {}
}

export function systemPrefersLight(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return false
  return window.matchMedia('(prefers-color-scheme: light)').matches
}

export function resolveTheme(mode: ThemeMode, prefersLight = systemPrefersLight()): ResolvedTheme {
  if (mode === 'system') return prefersLight ? 'light' : 'dark'
  return mode
}

export function applyResolvedTheme(resolved: ResolvedTheme): void {
  if (typeof document === 'undefined') return
  document.documentElement.dataset.theme = resolved
  document.documentElement.style.colorScheme = resolved
}

const lightColorCache = new Map<string, string>()

function srgbLuminance(r: number, g: number, b: number): number {
  const lin = (c: number) => {
    const s = c / 255
    return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4)
  }
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

/**
 * Darkens high-luminance channel/decoder colors on Light backgrounds so traces
 * and decoded pills retain crisp WCAG-AA (>= 4.5:1) contrast on white without
 * mutating saved hues.
 */
export function adaptTraceColor(hex: string, resolved: ResolvedTheme): string {
  if (resolved !== 'light' || !/^#[0-9a-fA-F]{6}$/.test(hex)) return hex
  const cached = lightColorCache.get(hex)
  if (cached) return cached
  const r = parseInt(hex.slice(1, 3), 16)
  const g = parseInt(hex.slice(3, 5), 16)
  const b = parseInt(hex.slice(5, 7), 16)
  // Target relative luminance <= 0.17 gives >= 4.7:1 contrast against pure white (#ffffff).
  if (srgbLuminance(r, g, b) <= 0.17) {
    lightColorCache.set(hex, hex)
    return hex
  }
  const minC = Math.min(r, g, b)
  const baseR = r - minC * 0.25
  const baseG = g - minC * 0.25
  const baseB = b - minC * 0.25
  let lo = 0.2
  let hi = 1.0
  for (let i = 0; i < 10; i++) {
    const mid = (lo + hi) / 2
    const lr = Math.max(0, Math.min(255, Math.round(baseR * mid)))
    const lg = Math.max(0, Math.min(255, Math.round(baseG * mid)))
    const lb = Math.max(0, Math.min(255, Math.round(baseB * mid)))
    if (srgbLuminance(lr, lg, lb) > 0.165) hi = mid
    else lo = mid
  }
  const clamp = (c: number) => Math.max(0, Math.min(255, Math.round(c * lo)))
  const out = `#${clamp(baseR).toString(16).padStart(2, '0')}${clamp(baseG).toString(16).padStart(2, '0')}${clamp(baseB).toString(16).padStart(2, '0')}`
  lightColorCache.set(hex, out)
  return out
}

export interface CanvasTheme {
  mode: ResolvedTheme
  bg: string
  rowAlt: string
  grid: string
  gridMajor: string
  ruler: string
  rulerText: string
  rulerTickMinor: string
  rulerTickMajor: string
  border: string
  outsideCapture: string
  hoverPulse: string
  cursor: string
  markerA: string
  markerB: string
  markerBand: string
  trigger: string
  flagText: string
  marqueeFill: string
  marqueeStroke: string
  marqueeBar: string
  pillFillAlpha: number
  pillLitAlpha: number
  pillStrokeAlpha: number
  pillText: string
  swatchBorder: string
  overlayPillBg: string
  traceFillAlpha: number
  ghostFillAlpha: number
  ghostStrokeAlpha: number
  overviewBarRgb: string
  overviewRangeBand: string
  overviewViewportFill: string
  overviewViewportStroke: string
  overviewHalo: string
  overviewHoverRing: string
  font: string
  mono: string
  pillMono: string
}

const SHARED_FONTS = {
  font: '11px -apple-system, BlinkMacSystemFont, "SF Pro Text", Inter, sans-serif',
  mono: '11px "SF Mono", "JetBrains Mono", ui-monospace, monospace',
  pillMono: '500 12.5px "SF Mono", "JetBrains Mono", ui-monospace, monospace'
}

export const DARK_CANVAS_THEME: CanvasTheme = {
  mode: 'dark',
  bg: '#0c0d11',
  rowAlt: 'rgba(255,255,255,0.018)',
  grid: 'rgba(255,255,255,0.045)',
  gridMajor: 'rgba(255,255,255,0.085)',
  ruler: '#111318',
  rulerText: '#82899b',
  rulerTickMinor: 'rgba(255,255,255,0.12)',
  rulerTickMajor: 'rgba(255,255,255,0.26)',
  border: 'rgba(255,255,255,0.08)',
  outsideCapture: 'rgba(0,0,0,0.35)',
  hoverPulse: 'rgba(255,255,255,0.06)',
  cursor: 'rgba(255,255,255,0.36)',
  markerA: '#22d3ee',
  markerB: '#ff9f43',
  markerBand: 'rgba(76,124,243,0.10)',
  trigger: '#ef476f',
  flagText: '#0a0b0f',
  marqueeFill: 'rgba(34,211,238,0.14)',
  marqueeStroke: '#22d3ee',
  marqueeBar: 'rgba(34,211,238,0.28)',
  pillFillAlpha: 0.28,
  pillLitAlpha: 0.46,
  pillStrokeAlpha: 0.9,
  pillText: '#f8fafc',
  swatchBorder: 'rgba(255,255,255,0.4)',
  overlayPillBg: 'rgba(17,19,24,0.94)',
  traceFillAlpha: 0.09,
  ghostFillAlpha: 0.035,
  ghostStrokeAlpha: 0.42,
  overviewBarRgb: '76,124,243',
  overviewRangeBand: 'rgba(76,124,243,0.16)',
  overviewViewportFill: 'rgba(255,255,255,0.08)',
  overviewViewportStroke: 'rgba(255,255,255,0.45)',
  overviewHalo: 'rgba(12,13,17,0.8)',
  overviewHoverRing: '#ffffff',
  ...SHARED_FONTS
}

export const LIGHT_CANVAS_THEME: CanvasTheme = {
  mode: 'light',
  bg: '#ffffff',
  rowAlt: 'rgba(15,23,42,0.025)',
  grid: 'rgba(15,23,42,0.055)',
  gridMajor: 'rgba(15,23,42,0.12)',
  ruler: '#f4f5f8',
  rulerText: '#4b5563',
  rulerTickMinor: 'rgba(15,23,42,0.18)',
  rulerTickMajor: 'rgba(15,23,42,0.36)',
  border: 'rgba(15,23,42,0.12)',
  outsideCapture: 'rgba(15,23,42,0.05)',
  hoverPulse: 'rgba(15,23,42,0.055)',
  cursor: 'rgba(15,23,42,0.42)',
  markerA: '#0284c7',
  markerB: '#d97706',
  markerBand: 'rgba(29,95,214,0.08)',
  trigger: '#c81e45',
  flagText: '#ffffff',
  marqueeFill: 'rgba(2,132,199,0.12)',
  marqueeStroke: '#0284c7',
  marqueeBar: 'rgba(2,132,199,0.22)',
  pillFillAlpha: 0.14,
  pillLitAlpha: 0.26,
  pillStrokeAlpha: 0.72,
  pillText: '#111827',
  swatchBorder: 'rgba(15,23,42,0.25)',
  overlayPillBg: 'rgba(255,255,255,0.96)',
  traceFillAlpha: 0.085,
  ghostFillAlpha: 0.04,
  ghostStrokeAlpha: 0.48,
  overviewBarRgb: '29,95,214',
  overviewRangeBand: 'rgba(29,95,214,0.12)',
  overviewViewportFill: 'rgba(15,23,42,0.07)',
  overviewViewportStroke: 'rgba(15,23,42,0.42)',
  overviewHalo: 'rgba(255,255,255,0.88)',
  overviewHoverRing: '#111827',
  ...SHARED_FONTS
}

let activeResolvedTheme: ResolvedTheme = resolveTheme(loadThemeMode())
applyResolvedTheme(activeResolvedTheme)

export function getActiveResolvedTheme(): ResolvedTheme {
  return activeResolvedTheme
}

export function setActiveResolvedTheme(resolved: ResolvedTheme): void {
  activeResolvedTheme = resolved
  applyResolvedTheme(resolved)
}

export function getCanvasTheme(resolved: ResolvedTheme = activeResolvedTheme): CanvasTheme {
  return resolved === 'light' ? LIGHT_CANVAS_THEME : DARK_CANVAS_THEME
}
