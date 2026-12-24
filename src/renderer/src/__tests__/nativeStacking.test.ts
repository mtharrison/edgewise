import { beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('../api', () => ({
  bridge: {
    platform: 'darwin',
    readOnly: false,
    call: vi.fn(),
    openDialog: vi.fn(),
    saveDialog: vi.fn(),
    copyText: vi.fn(),
    openFirmwareFolder: vi.fn(),
    chooseFirmware: vi.fn(),
    installUsbDriver: vi.fn(),
    installLinuxUdevRules: vi.fn(),
    confirmClear: vi.fn(),
    onMenu: vi.fn(() => () => {}),
    sigrokDecode: vi.fn(async () => ({ ok: true, annotationCount: 2 })),
    sigrokCancel: vi.fn(async () => {}),
    sigrokRemoveDecoder: vi.fn(async () => {})
  },
  engine: {
    listDevices: vi.fn(async () => []),
    rescanDevices: vi.fn(async () => []),
    sigrokStatus: vi.fn(async () => ({ found: false, path: null, version: null, download: null })),
    start: vi.fn(async () => {}),
    stop: vi.fn(async () => {}),
    clear: vi.fn(async () => {}),
    setGlitchFilter: vi.fn(async () => {}),
    setSamplerate: vi.fn(async () => {}),
    status: vi.fn(async () => ({
      state: 'done',
      message: '',
      samples: 1000,
      samplerate: 16_000_000,
      channels: 8,
      trigger: null,
      captureId: 2,
      decoding: false,
      decodeGen: 1,
      pretriggerKept: null,
      glitchFilter: 0
    })),
    addDecoder: vi.fn(),
    updateDecoder: vi.fn(async () => {}),
    removeDecoder: vi.fn(async () => {}),
    decode: vi.fn(async () => {}),
    decoderRows: vi.fn(async () => ['Frames']),
    decoderBusy: vi.fn(async () => false),
    decoderFrames: vi.fn(async () => ({ captureId: 1, samplerate: 1_000_000, totalSamples: 1000, busy: false, frames: [] }))
  }
}))

import { bridge, engine } from '../api'
import {
  addDecoder,
  addNativeStackedDecoder,
  decoderChannels,
  descendantDecoderIds,
  removeDecoder,
  runDecoderCascade,
  setCaptureSamplerate,
  topologicalDecoderLevels
} from '../actions'
import { layoutRows } from '../layout'
import { buildSessionFromState, parseSessionDecoder } from '../session'
import { fitToDevice, parseSaved, toSaved } from '../settings'
import { makeChannels, useStore } from '../store'
import {
  compatibleNativeStackedDecoders,
  isStackedConfig,
  NATIVE_DECODER_CATALOG,
  NATIVE_LOGIC_DECODERS,
  type DecoderInst,
  type NativeDecoderConfig,
  type NativeDecoderMeta,
  type SigrokDecoderInfo
} from '../types'

const MOCK_I2C_FILTER_META: NativeDecoderMeta = {
  kind: 'i2c', // reuse union key cleanly in test catalog
  name: 'I²C Filter',
  desc: 'Filter I²C frames by 7-bit address',
  inputs: ['i2c'],
  outputs: ['i2c'],
  defaults: { kind: 'i2c', scl: 0, sda: 1, format: 'hex' },
  fields: [],
  channelKeys: []
}

const MOCK_EDID_META: NativeDecoderMeta = {
  kind: 'uart', // distinct union key for test catalog
  name: 'EDID',
  desc: 'Display EDID parser stacked on I²C',
  inputs: ['i2c'],
  outputs: [],
  defaults: { kind: 'uart', channel: 0, baud: 115200, dataBits: 8, parity: 'none', stopBits: 1, invert: false, msbFirst: false, format: 'hex' },
  fields: [],
  channelKeys: []
}

const MOCK_SIGROK_META: SigrokDecoderInfo = {
  id: 'eeprom24xx',
  name: '24xx EEPROM',
  longname: 'I2C 24xx EEPROM',
  desc: 'EEPROM stacked on I2C',
  license: 'gplv2+',
  inputs: ['i2c'],
  outputs: [],
  tags: ['IC'],
  channels: [],
  optionalChannels: [],
  options: [],
  rows: ['Operations']
}

beforeEach(() => {
  vi.clearAllMocks()
  useStore.setState(useStore.getInitialState(), true)
})

describe('native-to-native stacked decoder infrastructure', () => {
  it('recognizes both native and sigrok stacked configs via isStackedConfig()', () => {
    const rawNative: NativeDecoderConfig = { kind: 'i2c', scl: 0, sda: 1, format: 'hex' }
    const nullParentNative: NativeDecoderConfig = { kind: 'i2c', scl: 0, sda: 1, format: 'hex', parentId: null }
    const stackedNative: NativeDecoderConfig = { kind: 'i2c', scl: 0, sda: 1, format: 'hex', parentId: 1 }
    const stackedSigrok = { kind: 'sigrok' as const, decoderId: 'eeprom24xx', channels: {}, options: {}, parentId: 1 }

    expect(isStackedConfig(rawNative)).toBe(false)
    expect(isStackedConfig(nullParentNative)).toBe(false)
    expect(isStackedConfig(stackedNative)).toBe(true)
    expect(isStackedConfig(stackedSigrok)).toBe(true)
  })

  it('derives logic decoders and compatible native stacked decoders from metadata catalog', () => {
    expect(NATIVE_LOGIC_DECODERS.length).toBe(25)
    expect(NATIVE_DECODER_CATALOG.length).toBe(38)
    expect(NATIVE_LOGIC_DECODERS.map((d) => d.kind)).toEqual(
      expect.arrayContaining(['swd', 'lin', 'mdio'])
    )
    const swdMeta = NATIVE_DECODER_CATALOG.find((m) => m.kind === 'swd')!
    const linMeta = NATIVE_DECODER_CATALOG.find((m) => m.kind === 'lin')!
    const mdioMeta = NATIVE_DECODER_CATALOG.find((m) => m.kind === 'mdio')!
    expect(swdMeta.outputs).toEqual(['swd'])
    expect(linMeta.outputs).toEqual(['lin'])
    expect(mdioMeta.outputs).toEqual(['mdio'])
    expect(swdMeta.summary?.(swdMeta.defaults, (i) => `D${i}`)).toBe('D0/D1')
    expect(linMeta.summary?.(linMeta.defaults, (i) => `D${i}`)).toBe('D0 · auto-baud')
    expect(linMeta.summary?.({ ...linMeta.defaults, baud: 19200 }, (i) => `D${i}`)).toBe('D0 · 19200 baud')
    expect(linMeta.fields.find((f) => f.key === 'baud')?.min).toBe(0)
    expect(mdioMeta.summary?.(mdioMeta.defaults, (i) => `D${i}`)).toBe('D0/D1')

    // Built-in 3-level USB stack compatibility: usb_signalling -> usb_packet -> usb_request
    const usbSigParent: DecoderInst = {
      id: 100,
      name: 'USB Signalling',
      color: '#7c6cff',
      config: { kind: 'usb_signalling', dp: 1, dm: 0, signalling: 'full-speed' },
      rows: ['Bits', 'Symbols', 'Events'],
      visible: true
    }
    const usbPktParent: DecoderInst = {
      id: 101,
      name: 'USB Packet',
      color: '#22d3ee',
      config: { kind: 'usb_packet', format: 'hex', parentId: 100 },
      rows: ['Packets', 'Fields', 'Errors'],
      visible: true
    }
    expect(compatibleNativeStackedDecoders(usbSigParent).map((m) => m.kind)).toEqual(['usb_packet'])
    expect(compatibleNativeStackedDecoders(usbPktParent).map((m) => m.kind)).toEqual(['usb_request'])
    const i2cParent: DecoderInst = {
      id: 1,
      name: 'I²C',
      color: '#7c6cff',
      config: { kind: 'i2c', scl: 1, sda: 2, format: 'hex' },
      rows: ['Data', 'Events'],
      visible: true
    }
    const spiParent: DecoderInst = {
      id: 3,
      name: 'SPI',
      color: '#51cf66',
      config: { kind: 'spi', clk: 0, mosi: 1, miso: 2, cs: 3, csActiveLow: true, cpol: 0, cpha: 0, wordBits: 8, msbFirst: true, format: 'hex' },
      rows: ['MOSI', 'MISO'],
      visible: true
    }
    const uartParent: DecoderInst = {
      id: 4,
      name: 'UART',
      color: '#ff9f43',
      config: { kind: 'uart', channel: 0, baud: 115200, dataBits: 8, parity: 'none', stopBits: 1, invert: false, msbFirst: false, format: 'ascii' },
      rows: ['Data', 'Errors'],
      visible: true
    }
    const pwmParent: DecoderInst = {
      id: 2,
      name: 'PWM',
      color: '#22d3ee',
      config: { kind: 'pwm', channel: 7, activeHigh: true },
      rows: ['Cycles'],
      visible: true
    }
    const i2cMatches = compatibleNativeStackedDecoders(i2cParent)
    expect(i2cMatches.map((m) => m.kind)).toEqual(['edid', 'i2cfilter', 'mlx90614', 'mxc6225xu', 'rtc8564', 'nunchuk'])
    const spiMatches = compatibleNativeStackedDecoders(spiParent)
    expect(spiMatches.map((m) => m.kind)).toEqual(['adns5020', 'sdcard_spi', 'spiflash'])
    const jtagParent: DecoderInst = {
      id: 5,
      name: 'JTAG',
      color: '#a78bfa',
      config: { kind: 'jtag', tck: 0, tms: 1, tdi: 2, tdo: 3, trst: null, srst: null, format: 'hex' },
      rows: ['TDI', 'TDO', 'States'],
      visible: true
    }
    expect(compatibleNativeStackedDecoders(jtagParent).map((m) => m.kind)).toEqual(['jtag_stm32'])
    const uartMatches = compatibleNativeStackedDecoders(uartParent)
    expect(uartMatches.map((m) => m.kind)).toEqual(['pan1321'])
    expect(compatibleNativeStackedDecoders(pwmParent)).toEqual([])
    const timingParent: DecoderInst = {
      id: 6,
      name: 'Timing',
      color: '#38bdf8',
      config: { kind: 'timing', data: 0, secondary: 1, edge: 'rising', avgWindow: 16, jitterWarnPct: 5 },
      rows: ['Delta / Freq', 'Edge Count', 'Jitter'],
      visible: true
    }
    expect(compatibleNativeStackedDecoders(timingParent)).toEqual([])
    expect(decoderChannels(timingParent.config)).toEqual([0, 1])
    expect(decoderChannels({ kind: 'timing', data: 3, secondary: null, edge: 'falling', avgWindow: 0, jitterWarnPct: null })).toEqual([3])

    // Verify industrial & storage decoders appear cleanly in catalog metadata
    const logicKinds = NATIVE_LOGIC_DECODERS.map((m) => m.kind)
    expect(logicKinds).toContain('modbus_rtu')
    expect(logicKinds).toContain('sdcard_sd')
    expect(logicKinds).toContain('dmx512')
    expect(NATIVE_DECODER_CATALOG.find((m) => m.kind === 'sdcard_spi')?.inputs).toEqual(['spi'])
  })

  it('adds timing decoder with channel clamping and formats single/dual-channel summaries', async () => {
    useStore.setState({ channels: makeChannels(2) })
    vi.mocked(engine.addDecoder).mockResolvedValueOnce(11)
    vi.mocked(engine.decoderRows).mockResolvedValueOnce(['Delta / Freq', 'Edge Count', 'Jitter'])

    const id = await addDecoder({ kind: 'timing', data: 5, secondary: 7, edge: 'both', avgWindow: 0, jitterWarnPct: 10 })
    expect(id).toBe(11)
    expect(engine.addDecoder).toHaveBeenCalledWith(
      expect.objectContaining({ kind: 'timing', data: 1, secondary: 1, edge: 'both', avgWindow: 0, jitterWarnPct: 10 })
    )
    const meta = NATIVE_DECODER_CATALOG.find((m) => m.kind === 'timing')!
    const chName = (idx: unknown) => `CH${idx}`
    expect(meta.summary!(meta.defaults, chName)).toBe('CH0 · rising')
    expect(meta.summary!({ ...meta.defaults, data: 0, secondary: 2, edge: 'falling' }, chName)).toBe('CH0→CH2 · falling')

    // Session parser round-trips optional secondary & jitterWarnPct and rejects out-of-range channels.
    const parsedDual = parseSessionDecoder(
      {
        id: 21,
        name: 'Timing',
        color: '#38bdf8',
        visible: true,
        config: { kind: 'timing', data: 0, secondary: 2, edge: 'both', avgWindow: 0, jitterWarnPct: 12.5 }
      },
      4,
      0
    )
    expect(parsedDual?.config).toEqual({
      kind: 'timing',
      data: 0,
      secondary: 2,
      edge: 'both',
      avgWindow: 0,
      jitterWarnPct: 12.5
    })
    const parsedSingle = parseSessionDecoder(
      {
        id: 22,
        name: 'Timing',
        color: '#38bdf8',
        visible: true,
        config: { kind: 'timing', data: 1, secondary: null, edge: 'rising', avgWindow: 16, jitterWarnPct: null }
      },
      4,
      1
    )
    expect(parsedSingle?.config).toEqual({
      kind: 'timing',
      data: 1,
      secondary: null,
      edge: 'rising',
      avgWindow: 16,
      jitterWarnPct: null
    })
    const parsedOob = parseSessionDecoder(
      {
        id: 23,
        name: 'Timing',
        color: '#38bdf8',
        visible: true,
        config: { kind: 'timing', data: 0, secondary: 9, edge: 'rising', avgWindow: 16, jitterWarnPct: null }
      },
      4,
      2
    )
    expect(parsedOob).toBeNull()
  })

  it('executes 3-level native-to-native and mixed native->sigrok cascades in strict topological order', async () => {
    const decoders: DecoderInst[] = [
      {
        id: 10,
        name: 'I²C',
        color: '#7c6cff',
        config: { kind: 'i2c', scl: 0, sda: 1, format: 'hex' },
        rows: ['Data', 'Events'],
        visible: true
      },
      {
        id: 20,
        name: 'I²C Filter',
        color: '#22d3ee',
        config: { kind: 'i2c', scl: 0, sda: 1, format: 'hex', parentId: 10 },
        rows: ['Filtered'],
        visible: true
      },
      {
        id: 30,
        name: 'EDID',
        color: '#ff9f43',
        config: { kind: 'uart', channel: 0, baud: 115200, dataBits: 8, parity: 'none', stopBits: 1, invert: false, msbFirst: false, format: 'hex', parentId: 20 },
        rows: ['Blocks'],
        visible: true
      },
      {
        id: 40,
        name: '24xx EEPROM',
        color: '#51cf66',
        config: { kind: 'sigrok', decoderId: 'eeprom24xx', channels: {}, options: {}, parentId: 20 },
        rows: ['Operations'],
        visible: true,
        sigrokMeta: MOCK_SIGROK_META
      }
    ]
    useStore.setState({ decoders })

    expect(descendantDecoderIds(10, decoders)).toEqual([20, 30, 40])
    const levels = topologicalDecoderLevels([10], decoders)
    expect(levels.map((lvl) => lvl.map((d) => d.id))).toEqual([[10], [20], [30, 40]])

    const callOrder: string[] = []
    vi.mocked(engine.decode).mockImplementation(async (id) => {
      callOrder.push(`native:${id}`)
    })
    vi.mocked(bridge.sigrokDecode!).mockImplementation(async (id) => {
      callOrder.push(`sigrok:${id}`)
      return { ok: true, annotationCount: 1 }
    })

    await runDecoderCascade([10])

    expect(callOrder[0]).toBe('native:10')
    expect(callOrder[1]).toBe('native:20')
    expect(new Set(callOrder.slice(2))).toEqual(new Set(['native:30', 'sigrok:40']))
  })

  it('adds native stacked decoder, lays out stackDepth rows, and cascades removal to descendants', async () => {
    const parent: DecoderInst = {
      id: 1,
      name: 'I²C',
      color: '#7c6cff',
      config: { kind: 'i2c', scl: 1, sda: 2, format: 'hex' },
      rows: ['Data', 'Events'],
      visible: true
    }
    useStore.setState({ channels: makeChannels(4), decoders: [parent] })
    vi.mocked(engine.addDecoder).mockResolvedValueOnce(2).mockResolvedValueOnce(3)
    vi.mocked(engine.decoderRows).mockResolvedValueOnce(['Filtered']).mockResolvedValueOnce(['EDID'])

    const id1 = await addNativeStackedDecoder(1, MOCK_I2C_FILTER_META)
    expect(id1).toBe(2)
    expect(engine.addDecoder).toHaveBeenCalledWith(expect.objectContaining({ parentId: 1 }))

    const id2 = await addNativeStackedDecoder(2, MOCK_EDID_META)
    expect(id2).toBe(3)
    expect(engine.addDecoder).toHaveBeenLastCalledWith(expect.objectContaining({ parentId: 2 }))

    const rows = layoutRows(useStore.getState().channels, useStore.getState().decoders)
    const decRows = rows.filter((r) => r.kind === 'decoder')
    expect(decRows.map((r) => [r.dec.id, r.stackDepth])).toEqual([
      [1, 0],
      [1, 0],
      [2, 1],
      [3, 2]
    ])

    removeDecoder(1)
    expect(useStore.getState().decoders).toEqual([])
    expect(engine.removeDecoder).toHaveBeenCalledWith(1)
    expect(engine.removeDecoder).toHaveBeenCalledWith(2)
    expect(engine.removeDecoder).toHaveBeenCalledWith(3)
  })

  it('round-trips native stacked decoders in saved settings and .sr session metadata', () => {
    const decoders: DecoderInst[] = [
      {
        id: 5,
        name: 'I²C',
        color: '#7c6cff',
        config: { kind: 'i2c', scl: 0, sda: 1, format: 'hex' },
        rows: ['Data', 'Events'],
        visible: true
      },
      {
        id: 9,
        name: 'I²C Filter',
        color: '#22d3ee',
        config: { kind: 'i2c', scl: 0, sda: 1, format: 'hex', parentId: 5 },
        rows: ['Filtered'],
        visible: true
      }
    ]
    const channels = makeChannels(4)

    // Settings round-trip (parentId -> parentIndex)
    const saved = toSaved({
      deviceId: 'demo',
      samplerate: 20_000_000,
      duration: 0.1,
      pretrigger: 0.1,
      pretriggerTime: 0.1,
      channels,
      decoders
    })
    expect(saved.decoders[1].parentIndex).toBe(0)
    const parsed = parseSaved(JSON.stringify(saved))!
    expect(parsed.decoders[1].parentIndex).toBe(0)
    const fitted = fitToDevice(parsed, [
      { id: 'demo', name: 'Demo', driver: 'demo', channels: 4, samplerates: [20_000_000], defaultSamplerate: 20_000_000, note: null, missingFirmware: null }
    ])!
    expect(fitted.decoders[1].parentIndex).toBe(0)

    // Session round-trip (preserves parentId on native stacked decoders)
    const session = buildSessionFromState({
      status: useStore.getState().status,
      channels,
      decoders,
      markers: [],
      segmentRules: [],
      contracts: useStore.getState().contracts,
      pipeline: useStore.getState().pipeline
    })
    const parsedChild = parseSessionDecoder(session.decoders[1], 4, 1)
    expect(parsedChild).not.toBeNull()
    expect(isStackedConfig(parsedChild!.config)).toBe(true)
    expect(parsedChild!.config.parentId).toBe(5)
  })

  it('overrides capture sample rate via setCaptureSamplerate and clears missingSamplerate flag', async () => {
    useStore.setState({
      missingSamplerate: true,
      status: {
        ...useStore.getState().status,
        state: 'done',
        samples: 1000,
        samplerate: 1_000_000,
        captureId: 1
      }
    })

    await setCaptureSamplerate(16_000_000)

    expect(engine.setSamplerate).toHaveBeenCalledWith(16_000_000)
    expect(useStore.getState().samplerate).toBe(16_000_000)
    expect(useStore.getState().missingSamplerate).toBe(false)
    expect(useStore.getState().status.samplerate).toBe(16_000_000)
  })

  it('registers IR NEC/RC-5/RC-6, PS/2, Wiegand, and 7-segment decoders with channel clamping and session roundtrip', async () => {
    const kinds = ['ir_nec', 'ir_rc5', 'ir_rc6', 'ps2', 'wiegand', 'seven_segment'] as const
    for (const k of kinds) {
      const meta = NATIVE_LOGIC_DECODERS.find((m) => m.kind === k)
      expect(meta, `missing catalog entry for ${k}`).toBeDefined()
      expect(meta!.inputs).toEqual(['logic'])
      expect(meta!.summary?.(meta!.defaults, (i) => `D${i}`)).toBeTruthy()
    }

    // Channel clamping when capture only has 4 channels (D0..D3)
    useStore.setState({ channels: makeChannels(4) })
    vi.mocked(engine.addDecoder).mockResolvedValue(42)
    vi.mocked(engine.decoderRows).mockResolvedValue(['Display', 'Segments'])

    await addDecoder({
      kind: 'seven_segment',
      a: 0,
      b: 1,
      c: 2,
      d: 3,
      e: 4,
      f: 5,
      g: 6,
      dp: 7,
      activeLow: true,
      minStableUs: 100
    })

    const added = vi.mocked(engine.addDecoder).mock.calls[0][0] as NativeDecoderConfig
    expect(added.kind).toBe('seven_segment')
    expect([added.a, added.b, added.c, added.d, added.e, added.f, added.g]).toEqual([0, 1, 2, 3, 3, 3, 3])
    expect(added.dp).toBeNull()
    expect(decoderChannels(added)).toEqual([0, 1, 2, 3, 3, 3, 3])

    // Session roundtrip preserves config for new decoder kinds
    const parsedNec = parseSessionDecoder(
      {
        id: 1,
        name: 'IR NEC',
        color: '#7c6cff',
        visible: true,
        config: { kind: 'ir_nec', channel: 0, activeLow: true, mode: 'extended', format: 'hex' }
      },
      4,
      1
    )
    expect(parsedNec?.config).toMatchObject({ kind: 'ir_nec', channel: 0, mode: 'extended' })
  })
})
