const TIME_UNITS: [number, string][] = [
  [1, 's'],
  [1e-3, 'ms'],
  [1e-6, 'µs'],
  [1e-9, 'ns'],
  [1e-12, 'ps']
]

function trim(s: string) {
  return s.includes('.') ? s.replace(/\.?0+$/, '') : s
}

export function fmtTime(sec: number, sig = 4): string {
  if (!isFinite(sec)) return '—'
  const a = Math.abs(sec)
  if (a === 0) return '0 s'
  for (const [mult, unit] of TIME_UNITS) {
    if (a >= mult * 0.9999) {
      const v = sec / mult
      return `${trim(v.toPrecision(sig))} ${unit}`
    }
  }
  return `${trim((sec / 1e-12).toPrecision(sig))} ps`
}

/**
 * Label for a ruler tick, auto-scaled to human-friendly engineering units
 * (e.g. `2 ms`, `2.2 ms`, `20 ms`, `1.5 s` rather than `2000 µs`, `20000 µs`)
 * while preserving clear precision for the tick step.
 */
export function fmtTick(sec: number, step: number): string {
  if (!isFinite(sec)) return '—'
  const safeStep = isFinite(step) && step > 0 ? step : Math.abs(sec) || 1
  const a = Math.abs(sec)
  const zero = a < safeStep * 1e-6
  const ref = zero ? safeStep : a
  let idx = TIME_UNITS.findIndex(([m]) => ref >= m * (1 - 1e-9))
  if (idx < 0) idx = TIME_UNITS.length - 1
  if (zero) return `0 ${TIME_UNITS[idx][1]}`
  const formatAt = (i: number) => {
    const [mult, label] = TIME_UNITS[i]
    const decimals = Math.min(12, Math.max(0, Math.ceil(-Math.log10(safeStep / mult) - 1e-9)))
    const raw = (sec / mult).toFixed(decimals)
    return { num: Number(raw), s: trim(raw), label }
  }
  let res = formatAt(idx)
  if (Math.abs(res.num) >= 1000 && idx > 0) res = formatAt(idx - 1)
  return `${res.s === '-0' ? '0' : res.s} ${res.label}`
}

export function fmtFreq(hz: number, sig = 4): string {
  if (!isFinite(hz) || hz <= 0) return '—'
  if (hz >= 1e9) return `${trim((hz / 1e9).toPrecision(sig))} GHz`
  if (hz >= 1e6) return `${trim((hz / 1e6).toPrecision(sig))} MHz`
  if (hz >= 1e3) return `${trim((hz / 1e3).toPrecision(sig))} kHz`
  return `${trim(hz.toPrecision(sig))} Hz`
}

export function fmtRate(hz: number): string {
  return fmtFreq(hz, 6).replace('Hz', 'S/s').replace(/^(\S+) S\/s$/, '$1 S/s')
}

export function fmtCount(n: number): string {
  if (n >= 1e9) return `${trim((n / 1e9).toFixed(2))}G`
  if (n >= 1e6) return `${trim((n / 1e6).toFixed(2))}M`
  if (n >= 1e3) return `${trim((n / 1e3).toFixed(1))}k`
  return String(n)
}

/** 1-2-5 sequence step at or above `x`. */
export function niceStep(x: number): number {
  const p = Math.pow(10, Math.floor(Math.log10(x)))
  const m = x / p
  return (m <= 1 ? 1 : m <= 2 ? 2 : m <= 5 ? 5 : 10) * p
}
