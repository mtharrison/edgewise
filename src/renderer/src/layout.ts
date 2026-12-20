import { decoderChannels } from './actions'
import type { DecoderPlacement } from './store'
import { isStackedConfig, type AnalogChannel, type BusTrack, type Channel, type DecoderInst } from './types'

export const RULER_H = 32
export const CH_H = 44
export const BUS_H = 38
export const ANALOG_H = 72
export const DEC_H = 30

export type Row =
  | { kind: 'channel'; ch: Channel; y: number; h: number }
  | { kind: 'bus'; bus: BusTrack; y: number; h: number }
  | { kind: 'analog'; analog: AnalogChannel; y: number; h: number }
  | { kind: 'decoder'; dec: DecoderInst; row: number; label: string; y: number; h: number; stackDepth: number }

export interface LayoutOptions {
  decoderPlacement?: DecoderPlacement
  reverseChannels?: boolean
  trackOrder?: string[]
  buses?: BusTrack[]
  analogChannels?: AnalogChannel[]
}

export function channelTrackKey(index: number): string {
  return `ch:${index}`
}

export function busTrackKey(id: number): string {
  return `bus:${id}`
}

export function analogTrackKey(index: number): string {
  return `an:${index}`
}

export function decoderTrackKey(decoderId: number, row: number): string {
  return `dec:${decoderId}:${row}`
}

export function rowTrackKey(r: Row): string {
  if (r.kind === 'channel') return channelTrackKey(r.ch.index)
  if (r.kind === 'bus') return busTrackKey(r.bus.id)
  if (r.kind === 'analog') return analogTrackKey(r.analog.index)
  return decoderTrackKey(r.dec.id, r.row)
}

type LayoutItem =
  | { key: string; kind: 'channel'; ch: Channel; h: number }
  | { key: string; kind: 'bus'; bus: BusTrack; h: number }
  | { key: string; kind: 'analog'; analog: AnalogChannel; h: number }
  | { key: string; kind: 'decoder'; dec: DecoderInst; row: number; label: string; h: number; stackDepth: number }

function computeStackDepth(d: DecoderInst, byId: Map<number, DecoderInst>): number {
  let depth = 0
  let cur: DecoderInst | undefined = d
  const seen = new Set<number>([d.id])
  while (cur && isStackedConfig(cur.config)) {
    const pid = cur.config.parentId
    if (seen.has(pid)) break
    const parent = byId.get(pid)
    if (!parent) break
    seen.add(pid)
    depth += 1
    cur = parent
  }
  return depth
}

function autoLayoutItems(
  channels: Channel[],
  decoders: DecoderInst[],
  buses: BusTrack[],
  analogChannels: AnalogChannel[],
  decoderPlacement: DecoderPlacement,
  reverseChannels: boolean
): LayoutItem[] {
  const items: LayoutItem[] = []
  const placed = new Set<number>()
  const ordered = reverseChannels ? [...channels].reverse() : channels
  const visible = ordered.filter((c) => c.visible)
  const visPos = new Map<number, number>(visible.map((c, pos) => [c.index, pos]))
  const lastVisiblePos = visible.length - 1

  const byId = new Map<number, DecoderInst>(decoders.map((d) => [d.id, d]))
  const childrenByParent = new Map<number, DecoderInst[]>()
  const rootDecoders: DecoderInst[] = []
  for (const d of decoders) {
    if (isStackedConfig(d.config) && byId.has(d.config.parentId) && d.config.parentId !== d.id) {
      const list = childrenByParent.get(d.config.parentId) ?? []
      list.push(d)
      childrenByParent.set(d.config.parentId, list)
    } else {
      rootDecoders.push(d)
    }
  }

  const pushOwnRows = (d: DecoderInst, depth: number) => {
    if (!d.visible) return
    d.rows.forEach((label, row) => {
      items.push({ key: decoderTrackKey(d.id, row), kind: 'decoder', dec: d, row, label, h: DEC_H, stackDepth: depth })
    })
  }

  const addDecoderTree = (d: DecoderInst, depth: number) => {
    if (placed.has(d.id)) return
    placed.add(d.id)
    const kids = childrenByParent.get(d.id) ?? []
    if (decoderPlacement === 'above') {
      // Stacked children sit directly above their parent so higher protocol layers sit on top.
      for (let i = kids.length - 1; i >= 0; i--) {
        addDecoderTree(kids[i], depth + 1)
      }
      pushOwnRows(d, depth)
    } else {
      // Stacked children sit directly beneath their parent.
      pushOwnRows(d, depth)
      for (const kid of kids) {
        addDecoderTree(kid, depth + 1)
      }
    }
  }

  const anchorOf = (d: DecoderInst): number => {
    const positions = decoderChannels(d.config)
      .map((i) => visPos.get(i))
      .filter((p): p is number => p !== undefined)
    if (decoderPlacement === 'above') {
      return positions.length ? Math.min(...positions) : 0
    }
    return positions.length ? Math.max(...positions) : lastVisiblePos
  }

  visible.forEach((ch, pos) => {
    if (decoderPlacement === 'above') {
      for (const d of rootDecoders) {
        if (placed.has(d.id)) continue
        if (anchorOf(d) === pos) addDecoderTree(d, 0)
      }
    }
    items.push({ key: channelTrackKey(ch.index), kind: 'channel', ch, h: CH_H })
    if (decoderPlacement === 'below') {
      for (const d of rootDecoders) {
        if (placed.has(d.id)) continue
        if (anchorOf(d) === pos) addDecoderTree(d, 0)
      }
    }
  })

  for (const d of rootDecoders) {
    if (!placed.has(d.id)) addDecoderTree(d, 0)
  }
  for (const d of decoders) {
    if (!placed.has(d.id)) addDecoderTree(d, computeStackDepth(d, byId))
  }
  for (const bus of buses) {
    if (bus.visible) items.push({ key: busTrackKey(bus.id), kind: 'bus', bus, h: BUS_H })
  }
  for (const analog of analogChannels) {
    if (analog.visible) items.push({ key: analogTrackKey(analog.index), kind: 'analog', analog, h: ANALOG_H })
  }
  return items
}

/**
 * Visible rows, top to bottom.
 *
 * Without a custom `trackOrder`, decoder rows sit directly below the last visible channel they read
 * (default) or above the first visible channel they read (`decoderPlacement: 'above'`), optionally
 * with reversed bottom-up channel order (`reverseChannels: true`), followed by visible multi-bit
 * simulation bus tracks and synchronized analog tracks.
 *
 * When a custom `trackOrder` is provided, visible rows follow that interleaved order and any newly
 * added or previously unplaced rows are inserted next to their automatic anchor.
 */
export function layoutRows(channels: Channel[], decoders: DecoderInst[], opts: LayoutOptions = {}): Row[] {
  const decoderPlacement = opts.decoderPlacement ?? 'below'
  const reverseChannels = opts.reverseChannels ?? false
  const trackOrder = opts.trackOrder ?? []
  const buses = opts.buses ?? []
  const analogChannels = opts.analogChannels ?? []

  const auto = autoLayoutItems(channels, decoders, buses, analogChannels, decoderPlacement, reverseChannels)

  let orderedItems: LayoutItem[]
  if (trackOrder.length === 0) {
    orderedItems = auto
  } else {
    const byKey = new Map<string, LayoutItem>(auto.map((item) => [item.key, item]))
    const keys: string[] = []
    const seen = new Set<string>()

    for (const k of trackOrder) {
      if (byKey.has(k) && !seen.has(k)) {
        seen.add(k)
        keys.push(k)
      }
    }

    for (let i = 0; i < auto.length; i++) {
      const item = auto[i]
      if (seen.has(item.key)) continue
      let insertAt = keys.length
      if (item.kind === 'decoder') {
        const prevSibling = item.row > 0 ? keys.indexOf(decoderTrackKey(item.dec.id, item.row - 1)) : -1
        if (prevSibling >= 0) {
          insertAt = prevSibling + 1
        } else if (isStackedConfig(item.dec.config)) {
          const parentPrefix = `dec:${item.dec.config.parentId}:`
          const parentPositions = keys
            .map((k, idx) => (k.startsWith(parentPrefix) ? idx : -1))
            .filter((p) => p >= 0)
          if (parentPositions.length > 0) {
            insertAt = decoderPlacement === 'above' ? Math.min(...parentPositions) : Math.max(...parentPositions) + 1
          } else {
            insertAt = decoderPlacement === 'above' ? 0 : keys.length
          }
        } else {
          const chPositions = decoderChannels(item.dec.config)
            .map((ch) => keys.indexOf(channelTrackKey(ch)))
            .filter((p) => p >= 0)
          if (chPositions.length > 0) {
            insertAt = decoderPlacement === 'above' ? Math.min(...chPositions) : Math.max(...chPositions) + 1
          } else {
            insertAt = decoderPlacement === 'above' ? 0 : keys.length
          }
        }
      } else {
        // Place an unrecorded channel/bus/analog row right after its nearest preceding automatic sibling if present.
        let found = false
        for (let j = i - 1; j >= 0; j--) {
          const pos = keys.indexOf(auto[j].key)
          if (pos >= 0) {
            insertAt = pos + 1
            found = true
            break
          }
        }
        if (!found) insertAt = 0
      }
      keys.splice(insertAt, 0, item.key)
      seen.add(item.key)
    }

    orderedItems = keys.map((k) => byKey.get(k)!)
  }

  const rows: Row[] = []
  let y = 0
  for (const item of orderedItems) {
    if (item.kind === 'channel') {
      rows.push({ kind: 'channel', ch: item.ch, y, h: CH_H })
    } else if (item.kind === 'bus') {
      rows.push({ kind: 'bus', bus: item.bus, y, h: BUS_H })
    } else if (item.kind === 'analog') {
      rows.push({ kind: 'analog', analog: item.analog, y, h: ANALOG_H })
    } else {
      rows.push({
        kind: 'decoder',
        dec: item.dec,
        row: item.row,
        label: item.label,
        y,
        h: DEC_H,
        stackDepth: item.stackDepth
      })
    }
    y += item.h
  }
  return rows
}
