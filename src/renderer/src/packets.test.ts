import { describe, expect, it } from 'vitest'
import {
  describeSegmentRule,
  formatHexAsciiDump,
  formatHexSequence,
  getDecoderSegmentRule,
  parseHexByteSequence
} from './packets'

describe('packets helpers', () => {
  it('parses single, multi-byte, contiguous, and escaped hex delimiter sequences', () => {
    expect(parseHexByteSequence('0x0A')).toEqual({ bytes: [0x0a], error: null })
    expect(parseHexByteSequence('AA 55')).toEqual({ bytes: [0xaa, 0x55], error: null })
    expect(parseHexByteSequence('0x0d, 0x0a')).toEqual({ bytes: [0x0d, 0x0a], error: null })
    expect(parseHexByteSequence('0xAA55')).toEqual({ bytes: [0xaa, 0x55], error: null })
    expect(parseHexByteSequence('\\r \\n')).toEqual({ bytes: [0x0d, 0x0a], error: null })
    expect(parseHexByteSequence('a')).toEqual({ bytes: [0x0a], error: null })
  })

  it('rejects empty, malformed, odd-length, or overly long delimiter sequences', () => {
    expect(parseHexByteSequence('   ').error).toBeTruthy()
    expect(parseHexByteSequence('0xZZ').error).toBeTruthy()
    expect(parseHexByteSequence('ABC').error).toBeTruthy()
    expect(parseHexByteSequence('00 '.repeat(17)).error).toBeTruthy()
  })

  it('formats canonical hex sequences and Wireshark-style hex + ASCII dump rows', () => {
    expect(formatHexSequence([0x0a, 0xaa, 0x55])).toBe('0x0A 0xAA 0x55')
    const bytes = Array.from(Buffer.from('Hello!\r\nAB', 'ascii'))
    const rows = formatHexAsciiDump(bytes, 8)
    expect(rows).toEqual([
      {
        offset: '0000',
        hex: ['48', '65', '6C', '6C', '6F', '21', '0D', '0A'],
        ascii: 'Hello!··'
      },
      {
        offset: '0008',
        hex: ['41', '42'],
        ascii: 'AB'
      }
    ])
  })

  it('resolves per-decoder rules and concise labels', () => {
    const rules = [{ decoderId: 2, rule: { mode: 'idleGap' as const, gapUs: 500 } }]
    expect(getDecoderSegmentRule(rules, 1)).toEqual({ mode: 'auto' })
    expect(getDecoderSegmentRule(rules, 2)).toEqual({ mode: 'idleGap', gapUs: 500 })
    expect(describeSegmentRule({ mode: 'auto' })).toBe('Auto')
    expect(describeSegmentRule({ mode: 'idleGap', gapUs: 500 })).toBe('Gap > 500 µs')
    expect(describeSegmentRule({ mode: 'idleGap', gapUs: 2500 })).toBe('Gap > 2.50 ms')
    expect(describeSegmentRule({ mode: 'delimiter', bytes: [0xaa, 0x55], position: 'start' })).toBe(
      'Start 0xAA 0x55'
    )
  })
})
