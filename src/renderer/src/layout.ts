import { decoderChannels } from './actions'
import type { Channel, DecoderInst } from './types'

export const RULER_H = 32
export const CH_H = 44
export const DEC_H = 30

export type Row =
  | { kind: 'channel'; ch: Channel; y: number; h: number }
  | { kind: 'decoder'; dec: DecoderInst; row: number; label: string; y: number; h: number }

/** Visible rows, top to bottom. Decoder rows sit under the last visible channel they read. */
export function layoutRows(channels: Channel[], decoders: DecoderInst[]): Row[] {
  const rows: Row[] = []
  let y = 0
  const placed = new Set<number>()
  const visible = channels.filter((c) => c.visible)
  const visPos = new Map<number, number>(visible.map((c, pos) => [c.index, pos]))
  const lastVisiblePos = visible.length - 1
  const addDecoder = (d: DecoderInst) => {
    placed.add(d.id)
    d.rows.forEach((label, row) => {
      rows.push({ kind: 'decoder', dec: d, row, label, y, h: DEC_H })
      y += DEC_H
    })
  }
  visible.forEach((ch, pos) => {
    rows.push({ kind: 'channel', ch, y, h: CH_H })
    y += CH_H
    for (const d of decoders) {
      if (!d.visible || placed.has(d.id)) continue
      const positions = decoderChannels(d.config)
        .map((i) => visPos.get(i))
        .filter((p): p is number => p !== undefined)
      const last = positions.length ? Math.max(...positions) : -1
      if (last === pos || (last === -1 && pos === lastVisiblePos)) addDecoder(d)
    }
  })
  for (const d of decoders) if (d.visible && !placed.has(d.id)) addDecoder(d)
  return rows
}
