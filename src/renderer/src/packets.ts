import type { SegmentRule, SegmentRuleMode } from './types'

export const MAX_DELIMITER_BYTES = 16

export interface ParsedHexSequence {
  bytes: number[]
  error: string | null
}

/**
 * Parse a user-entered delimiter sequence into bytes.
 * Accepts space/comma-separated hex tokens (`0x0A`, `AA 55`, `0d,0a`),
 * contiguous even-length hex (`0xAA55`, `AA55`), and common escapes (`\n`, `\r`, `\t`).
 */
export function parseHexByteSequence(input: string): ParsedHexSequence {
  const trimmed = input.trim()
  if (!trimmed) {
    return { bytes: [], error: 'Enter 1–16 hex bytes (e.g. 0x0A or AA 55)' }
  }
  const tokens = trimmed.split(/[\s,;]+/).filter(Boolean)
  const bytes: number[] = []

  for (const raw of tokens) {
    if (raw === '\\n') {
      bytes.push(0x0a)
      continue
    }
    if (raw === '\\r') {
      bytes.push(0x0d)
      continue
    }
    if (raw === '\\t') {
      bytes.push(0x09)
      continue
    }
    const hex = raw.replace(/^0[xX]/, '')
    if (!hex || !/^[0-9a-fA-F]+$/.test(hex)) {
      return { bytes: [], error: `Invalid hex token "${raw}"` }
    }
    if (hex.length <= 2) {
      bytes.push(parseInt(hex, 16))
    } else if (hex.length % 2 === 0) {
      for (let i = 0; i < hex.length; i += 2) {
        bytes.push(parseInt(hex.slice(i, i + 2), 16))
      }
    } else {
      return { bytes: [], error: `Odd hex length in "${raw}"` }
    }
    if (bytes.length > MAX_DELIMITER_BYTES) {
      return { bytes: [], error: `Maximum ${MAX_DELIMITER_BYTES} delimiter bytes` }
    }
  }

  if (bytes.length === 0) {
    return { bytes: [], error: 'Enter 1–16 hex bytes (e.g. 0x0A or AA 55)' }
  }
  return { bytes, error: null }
}

export function formatHexSequence(bytes: number[]): string {
  return bytes.map((b) => `0x${(b & 0xff).toString(16).toUpperCase().padStart(2, '0')}`).join(' ')
}

export interface HexDumpRow {
  offset: string
  hex: string[]
  ascii: string
}

/** Format raw bytes into Wireshark-style offset / hex / ASCII dump rows. */
export function formatHexAsciiDump(bytes: number[], bytesPerRow = 8): HexDumpRow[] {
  const width = Math.max(1, bytesPerRow)
  const rows: HexDumpRow[] = []
  for (let off = 0; off < bytes.length; off += width) {
    const slice = bytes.slice(off, off + width)
    const hex = slice.map((b) => (b & 0xff).toString(16).toUpperCase().padStart(2, '0'))
    let ascii = ''
    for (const b of slice) {
      ascii += b >= 0x20 && b <= 0x7e ? String.fromCharCode(b) : '·'
    }
    rows.push({
      offset: off.toString(16).toUpperCase().padStart(4, '0'),
      hex,
      ascii
    })
  }
  return rows
}

export function getDecoderSegmentRule(rules: SegmentRule[], decoderId: number): SegmentRuleMode {
  return rules.find((r) => r.decoderId === decoderId)?.rule ?? { mode: 'auto' }
}

export function describeSegmentRule(rule: SegmentRuleMode): string {
  if (rule.mode === 'auto') return 'Auto'
  if (rule.mode === 'idleGap') {
    return rule.gapUs >= 1000 ? `Gap > ${(rule.gapUs / 1000).toFixed(rule.gapUs % 1000 === 0 ? 0 : 2)} ms` : `Gap > ${rule.gapUs} µs`
  }
  const pos = rule.position === 'start' ? 'Start' : 'End'
  return `${pos} ${formatHexSequence(rule.bytes)}`
}
