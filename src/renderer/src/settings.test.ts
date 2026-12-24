import { describe, expect, it, vi } from 'vitest'
import type { DeviceInfo } from './types'

vi.mock('./api', () => ({ bridge: {}, engine: {} }))

import { DECODER_DEFAULTS } from './actions'
import { fitToDevice, parseSaved, toSaved, type Saved } from './settings'
import { makeChannels } from './store'

function device(id: string, overrides: Partial<DeviceInfo> = {}): DeviceInfo {
  return {
    id,
    name: id,
    driver: 'fx2lafw',
    channels: 8,
    samplerates: [1_000_000, 20_000_000, 24_000_000],
    defaultSamplerate: 20_000_000,
    note: null,
    missingFirmware: null,
    ...overrides
  }
}

const demo = device('demo', { driver: 'demo', samplerates: [1_000_000, 20_000_000], defaultSamplerate: 1_000_000 })
const board = device('fx2:0925:3881:1', { channels: 16 })

function customised(): Saved {
  const channels = makeChannels(16)
  channels[0] = { ...channels[0], name: 'TX', color: '#123456' }
  channels[2] = { ...channels[2], trigger: 'rising' }
  channels[7] = { ...channels[7], visible: false }
  return toSaved({
    deviceId: board.id,
    samplerate: 24_000_000,
    duration: 1,
    pretrigger: 0.3,
    pretriggerTime: 0.25,
    channels,
    decoders: [
      { id: 4, name: 'UART', color: '#fff', rows: ['RX'], visible: false, config: { ...DECODER_DEFAULTS.uart, baud: 9600 } },
      { id: 5, name: 'I²C', color: '#fff', rows: [], visible: true, config: { ...DECODER_DEFAULTS.i2c, scl: 11, sda: 12 } }
    ]
  })
}

describe('parseSaved', () => {
  it('round-trips every remembered field', () => {
    const saved = customised()
    const back = parseSaved(JSON.stringify(saved))
    expect(back).toEqual(saved)
    expect(back?.channels[0]).toEqual({ name: 'TX', color: '#123456', visible: true, trigger: null })
    expect(back?.channels[2]?.trigger).toBe('rising')
    expect(back?.channels[7]?.visible).toBe(false)
    expect(back?.decoders[0]).toEqual({ visible: false, config: { ...DECODER_DEFAULTS.uart, baud: 9600 } })
  })

  it('returns null for missing, unreadable or unknown-version data', () => {
    expect(parseSaved(null)).toBeNull()
    expect(parseSaved('')).toBeNull()
    expect(parseSaved('{not json')).toBeNull()
    expect(parseSaved('[]')).toBeNull()
    expect(parseSaved(JSON.stringify({ ...customised(), version: 2 }))).toBeNull()
  })

  it('replaces an invalid duration and pre-trigger with the defaults', () => {
    const back = parseSaved(JSON.stringify({ ...customised(), duration: 3, pretrigger: 0.95 }))
    expect(back?.duration).toBe(0.1)
    expect(back?.pretrigger).toBe(0.1)
  })

  it('keeps the "Until stopped" pre-trigger time, replacing a missing or out-of-range one with 100 ms', () => {
    expect(parseSaved(JSON.stringify(customised()))?.pretriggerTime).toBe(0.25)
    expect(parseSaved(JSON.stringify({ ...customised(), pretriggerTime: 1 }))?.pretriggerTime).toBe(1)
    expect(parseSaved(JSON.stringify({ ...customised(), pretriggerTime: 1.5 }))?.pretriggerTime).toBe(0.1)
    expect(parseSaved(JSON.stringify({ ...customised(), pretriggerTime: -0.1 }))?.pretriggerTime).toBe(0.1)
    expect(parseSaved(JSON.stringify({ ...customised(), pretriggerTime: '0.5' }))?.pretriggerTime).toBe(0.1)
    const { pretriggerTime: _, ...old } = customised()
    expect(parseSaved(JSON.stringify(old))?.pretriggerTime).toBe(0.1)
  })

  it('drops decoders of unknown kind and fills missing fields from the defaults', () => {
    const text = JSON.stringify({
      ...customised(),
      decoders: [{ config: { kind: 'unknown-proto' }, visible: true }, { config: { kind: 'uart', baud: 9600 } }]
    })
    expect(parseSaved(text)?.decoders).toEqual([{ visible: true, config: { ...DECODER_DEFAULTS.uart, baud: 9600 } }])
  })

  it('round-trips all 9 decoders including parallel channel arrays and custom channel order', () => {
    const channels = makeChannels(8)
    const reordered = [channels[2], channels[0], channels[1], ...channels.slice(3)]
    const saved = toSaved({
      deviceId: demo.id,
      samplerate: 20_000_000,
      duration: 0.1,
      pretrigger: 0.1,
      pretriggerTime: 0.1,
      channels: reordered,
      decoders: [
        { id: 1, name: 'CAN', color: '#fff', rows: [], visible: true, config: { ...DECODER_DEFAULTS.can, bitrate: 250000 } },
        { id: 2, name: '1-Wire', color: '#fff', rows: [], visible: true, config: { ...DECODER_DEFAULTS.onewire, overdrive: true } },
        { id: 3, name: 'I²S', color: '#fff', rows: [], visible: true, config: { ...DECODER_DEFAULTS.i2s, bits: 24 } },
        { id: 4, name: 'Parallel', color: '#fff', rows: [], visible: true, config: { ...DECODER_DEFAULTS.parallel, channels: [0, 1, 2, 3], clk: 4 } },
        { id: 5, name: 'WS2812', color: '#fff', rows: [], visible: true, config: { ...DECODER_DEFAULTS.ws2812, order: 'rgb' } },
        { id: 6, name: 'PWM', color: '#fff', rows: [], visible: true, config: { ...DECODER_DEFAULTS.pwm, channel: 7 } },
        { id: 7, name: 'Timing', color: '#fff', rows: [], visible: true, config: { ...DECODER_DEFAULTS.timing, data: 1, secondary: 2, edge: 'both', avgWindow: 0, jitterWarnPct: 7.5 } }
      ]
    })
    const back = parseSaved(JSON.stringify(saved))!
    expect(back).toEqual(saved)
    expect(back.channelOrder).toEqual([2, 0, 1, 3, 4, 5, 6, 7])
    const fitted = fitToDevice(back, [demo])!
    expect(fitted.channels.map((c) => c.index)).toEqual([2, 0, 1, 3, 4, 5, 6, 7])
    expect(fitted.decoders).toHaveLength(7)
    expect(fitted.decoders[3].config).toMatchObject({ kind: 'parallel', channels: [0, 1, 2, 3], clk: 4 })
    expect(fitted.decoders[6].config).toMatchObject({ kind: 'timing', data: 1, secondary: 2, edge: 'both', avgWindow: 0, jitterWarnPct: 7.5 })
  })

  it('round-trips decoderPlacement, reverseChannels and remaps trackOrder when fitting to fewer channels', () => {
    const saved = toSaved({
      deviceId: board.id,
      samplerate: 20_000_000,
      duration: 0.1,
      pretrigger: 0.1,
      pretriggerTime: 0.1,
      channels: makeChannels(16),
      decoderPlacement: 'above',
      reverseChannels: true,
      trackOrder: ['dec:11:0', 'ch:0', 'dec:22:0', 'dec:22:1', 'ch:12'],
      decoders: [
        { id: 11, name: 'I²C', color: '#fff', rows: ['Data'], visible: true, config: { ...DECODER_DEFAULTS.i2c, scl: 11, sda: 12 } },
        { id: 22, name: 'UART', color: '#fff', rows: ['Data', 'Errors'], visible: true, config: { ...DECODER_DEFAULTS.uart, channel: 0 } }
      ]
    })
    expect(saved.decoderPlacement).toBe('above')
    expect(saved.reverseChannels).toBe(true)
    expect(saved.trackOrder).toEqual(['d:0:0', 'c:0', 'd:1:0', 'd:1:1', 'c:12'])

    const back = parseSaved(JSON.stringify(saved))!
    expect(back).toEqual(saved)

    // Fitting to 8-channel demo drops decoder 0 (on D11/D12) and ch 12, remapping decoder 1 -> index 0.
    const fitted = fitToDevice(back, [demo])!
    expect(fitted.decoderPlacement).toBe('above')
    expect(fitted.reverseChannels).toBe(true)
    expect(fitted.decoders).toHaveLength(1)
    expect(fitted.trackOrder).toEqual(['c:0', 'd:0:0', 'd:0:1'])
  })
})

describe('fitToDevice', () => {
  it('selects the remembered device with its settings', () => {
    const fitted = fitToDevice(customised(), [demo, board])!
    expect(fitted.deviceId).toBe(board.id)
    expect(fitted.samplerate).toBe(24_000_000)
    expect(fitted.channels).toHaveLength(16)
    expect(fitted.channels[0]).toMatchObject({ index: 0, name: 'TX', color: '#123456' })
    expect(fitted.decoders).toHaveLength(2)
  })

  it('selects the same FX2 model on another port', () => {
    expect(fitToDevice(customised(), [demo, device('fx2:0925:3881:7', { channels: 16 })])?.deviceId).toBe('fx2:0925:3881:7')
  })

  it('falls back to the first device and its default rate when the remembered one is absent', () => {
    const fitted = fitToDevice(customised(), [demo])!
    expect(fitted.deviceId).toBe(demo.id)
    expect(fitted.samplerate).toBe(demo.defaultSamplerate)
  })

  it('keeps the remembered rate on a fallback device that supports it', () => {
    expect(fitToDevice({ ...customised(), samplerate: 20_000_000 }, [demo])?.samplerate).toBe(20_000_000)
  })

  it('keeps D0–D7 and drops a decoder on D12 when only 8 channels exist', () => {
    const fitted = fitToDevice(customised(), [demo])!
    expect(fitted.channels).toHaveLength(8)
    expect(fitted.channels.map((c) => c.name)).toEqual(['TX', 'D1', 'D2', 'D3', 'D4', 'D5', 'D6', 'D7'])
    expect(fitted.channels[2].trigger).toBe('rising')
    expect(fitted.channels[7].visible).toBe(false)
    expect(fitted.decoders.map((d) => d.config.kind)).toEqual(['uart'])
  })

  it('returns null with no devices listed', () => {
    expect(fitToDevice(customised(), [])).toBeNull()
  })

  it('persists and clamps SLogic16U3 voltageThreshold across launches and port changes', () => {
    const slogic16 = device('slogic:359f:3031:a1', {
      name: 'Sipeed SLogic16U3',
      driver: 'slogic',
      channels: 16,
      samplerates: [5_000_000, 100_000_000, 200_000_000, 400_000_000, 800_000_000],
      defaultSamplerate: 100_000_000,
      voltageThreshold: { min: 0.0, max: 6.0, step: 0.1, default: 1.5 }
    })

    const saved = toSaved({
      deviceId: slogic16.id,
      samplerate: 200_000_000,
      duration: 0.1,
      pretrigger: 0.1,
      pretriggerTime: 0.1,
      voltageThreshold: 1.8,
      channels: makeChannels(16),
      decoders: []
    })
    expect(saved.voltageThreshold).toBe(1.8)

    const back = parseSaved(JSON.stringify(saved))!
    expect(back.voltageThreshold).toBe(1.8)

    // Replugged on a different USB port: reselects the same SLogic model and restores 1.8 V.
    const moved = { ...slogic16, id: 'slogic:359f:3031:b2' }
    const fitted = fitToDevice(back, [demo, moved])!
    expect(fitted.deviceId).toBe('slogic:359f:3031:b2')
    expect(fitted.samplerate).toBe(200_000_000)
    expect(fitted.voltageThreshold).toBe(1.8)

    // Invalid or out-of-range persisted threshold falls back to device default (1.5 V).
    const bad = parseSaved(JSON.stringify({ ...saved, voltageThreshold: 9.5 }))!
    expect(bad.voltageThreshold).toBeUndefined()
    expect(fitToDevice(bad, [slogic16])?.voltageThreshold).toBe(1.5)
  })
})
