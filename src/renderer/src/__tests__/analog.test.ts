import { beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('../api', () => ({
  bridge: {
    platform: 'darwin',
    openDialog: vi.fn(),
    saveDialog: vi.fn(),
    copyText: vi.fn(),
    openFirmwareFolder: vi.fn(),
    chooseFirmware: vi.fn(),
    confirmClear: vi.fn(),
    onMenu: vi.fn(() => () => {})
  },
  engine: {
    status: vi.fn(),
    analogRender: vi.fn(),
    analogSamples: vi.fn(),
    analogValueAt: vi.fn(),
    analogRange: vi.fn()
  }
}))

import { showAllChannels, updateAnalogChannel } from '../actions'
import { analogTrackKey, layoutRows, rowTrackKey } from '../layout'
import { makeChannels, useStore } from '../store'
import type { AnalogChannel } from '../types'

describe('analog channel tracks (#131)', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    useStore.setState(useStore.getInitialState())
  })

  it('lays out visible analog channels below digital rows and respects custom trackOrder', () => {
    const chs = makeChannels(2, ['TX', 'RX'])
    const analog: AnalogChannel[] = [
      { index: 0, name: 'A0 (RC)', unit: 'V', samples: 1000, min: -0.05, max: 3.35, color: '#38bdf8', visible: true },
      { index: 1, name: 'A1 (Sine)', unit: 'V', samples: 1000, min: 0.15, max: 3.15, color: '#c084fc', visible: false }
    ]

    const rows = layoutRows(chs, [], { analogChannels: analog })
    expect(rows.map(rowTrackKey)).toEqual(['ch:0', 'ch:1', analogTrackKey(0)])

    const reordered = layoutRows(chs, [], {
      analogChannels: analog,
      trackOrder: [analogTrackKey(0), 'ch:0', 'ch:1']
    })
    expect(reordered.map(rowTrackKey)).toEqual([analogTrackKey(0), 'ch:0', 'ch:1'])
  })

  it('supports updating analog color/visibility and restoring hidden tracks via showAllChannels', () => {
    useStore.setState({
      analogChannels: [
        { index: 0, name: 'A0 (RC)', unit: 'V', samples: 100, min: 0, max: 3.3, color: '#38bdf8', visible: true }
      ]
    })
    updateAnalogChannel(0, { color: '#4ade80', visible: false })
    expect(useStore.getState().analogChannels[0].color).toBe('#4ade80')
    expect(useStore.getState().analogChannels[0].visible).toBe(false)

    showAllChannels()
    expect(useStore.getState().analogChannels[0].visible).toBe(true)
  })
})
