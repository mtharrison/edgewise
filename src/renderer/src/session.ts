import { DECODER_DEFAULTS, decoderChannels } from './actions'
import { colorForBadge, nextMarkerBadge } from './markers'
import { DECODER_COLORS, makeChannels, PALETTE, type State } from './store'
import type {
  Channel,
  DecoderConfig,
  EdgewiseSession,
  Marker,
  PipelineSpec,
  PipelineStage,
  SegmentRule,
  SessionBookmark,
  SessionChannel,
  SessionDecoder,
  TimingContractRule,
  TriggerCondition
} from './types'

export const SESSION_SCHEMA_VERSION = 1

const TRIGGERS: (TriggerCondition | null)[] = [null, 'rising', 'falling', 'edge', 'high', 'low']
const HEX_COLOR_RE = /^#([0-9a-fA-F]{3}|[0-9a-fA-F]{4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$/

function validColor(c: unknown, fallback: string): string {
  return typeof c === 'string' && HEX_COLOR_RE.test(c.trim()) ? c.trim() : fallback
}

function validSample(v: unknown): number | null {
  return typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : null
}

/**
 * Snapshot only the allowlisted, capture-scoped workspace state for `edgewise.json`.
 * Never includes device IDs, local filesystem paths, credentials, or API keys.
 */
export function buildSessionFromState(
  s: Pick<State, 'status' | 'channels' | 'decoders' | 'markers' | 'segmentRules' | 'contracts' | 'pipeline'>
): EdgewiseSession {
  const sortedChannels: SessionChannel[] = [...s.channels]
    .sort((a, b) => a.index - b.index)
    .map((c) => ({
      index: c.index,
      name: c.name,
      color: c.color,
      visible: c.visible,
      trigger: c.trigger
    }))

  const channelOrder = s.channels.map((c) => c.index)

  const decoders: SessionDecoder[] = s.decoders.map((d) => ({
    id: d.id,
    name: d.name,
    color: d.color,
    visible: d.visible,
    config: { ...d.config }
  }))

  const markerA = s.markers.find((m) => m.badge === 'A')
  const markerB = s.markers.find((m) => m.badge === 'B')
  const bookmarks: SessionBookmark[] = s.markers
    .filter((m) => m.id !== markerA?.id && m.id !== markerB?.id)
    .map((m) => ({
      id: m.id,
      sample: Math.max(0, Math.round(m.sample)),
      label: m.label,
      color: m.color
    }))

  const segmentRules: SegmentRule[] = s.segmentRules.map((r) => ({
    decoderId: r.decoderId,
    rule:
      r.rule.mode === 'delimiter'
        ? { mode: 'delimiter', bytes: [...r.rule.bytes], position: r.rule.position }
        : { ...r.rule }
  }))

  const rules: TimingContractRule[] = s.contracts.rules.map((r) => ({ ...r }))
  const specs: PipelineSpec[] = s.pipeline.specs.map((sp) => ({
    id: sp.id,
    name: sp.name,
    matchPolicy: sp.matchPolicy,
    ...(sp.startSample !== undefined ? { startSample: sp.startSample } : {}),
    ...(sp.endSample !== undefined ? { endSample: sp.endSample } : {}),
    stages: sp.stages.map((st) => ({
      id: st.id,
      label: st.label,
      minDelayUs: st.minDelayUs,
      maxDelayUs: st.maxDelayUs,
      kind: { ...st.kind }
    }))
  }))

  return {
    version: SESSION_SCHEMA_VERSION,
    channels: sortedChannels,
    channelOrder,
    triggerSample: s.status.trigger,
    glitchFilter: s.status.glitchFilter,
    decoders,
    markers: {
      a: validSample(markerA?.sample ?? null),
      b: validSample(markerB?.sample ?? null)
    },
    bookmarks,
    segmentRules,
    timingContracts: {
      scope: s.contracts.scope === 'markers' ? 'markers' : 'full',
      rules
    },
    pipelineSpecs: {
      activeSpecId: s.pipeline.activeSpecId,
      specs
    }
  }
}

/**
 * Restores channel names, colors, visibility, triggers, and custom display order
 * from an `EdgewiseSession`, falling back to probe names from sigrok `metadata`.
 */
export function restoreSessionChannels(probeNames: string[], session: EdgewiseSession): Channel[] {
  const n = probeNames.length
  const defaults = makeChannels(n, probeNames)
  const byIdx = new Map<number, SessionChannel>()
  for (const ch of session.channels ?? []) {
    if (Number.isInteger(ch.index) && ch.index >= 0 && ch.index < n && !byIdx.has(ch.index)) {
      byIdx.set(ch.index, ch)
    }
  }

  const list: Channel[] = defaults.map((def, i) => {
    const saved = byIdx.get(i)
    if (!saved) return def
    return {
      index: i,
      name: typeof saved.name === 'string' && saved.name.trim() ? saved.name : def.name,
      color: validColor(saved.color, PALETTE[i % PALETTE.length]),
      visible: typeof saved.visible === 'boolean' ? saved.visible : true,
      trigger: TRIGGERS.includes(saved.trigger) ? saved.trigger : null
    }
  })

  const seen = new Set<number>()
  const ordered: Channel[] = []
  for (const idx of session.channelOrder ?? []) {
    if (Number.isInteger(idx) && idx >= 0 && idx < n && !seen.has(idx)) {
      seen.add(idx)
      ordered.push(list[idx])
    }
  }
  for (const ch of list) {
    if (!seen.has(ch.index)) ordered.push(ch)
  }
  return ordered
}

const isObj = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v)

/** Validates a saved decoder configuration against known native & sigrok decoder schemas and channel count. */
export function parseSessionDecoder(raw: SessionDecoder, channelCount: number, idx: number): SessionDecoder | null {
  if (!isObj(raw) || !isObj(raw.config)) return null
  const rawCfg = raw.config as unknown as Record<string, unknown>
  const kind = rawCfg.kind
  if (kind === 'sigrok') {
    const decoderId = rawCfg.decoderId
    if (typeof decoderId !== 'string' || !decoderId.trim()) return null
    const channels: Record<string, number | null> = {}
    if (isObj(rawCfg.channels)) {
      for (const [k, val] of Object.entries(rawCfg.channels)) {
        if (val === null) channels[k] = null
        else if (typeof val === 'number' && Number.isInteger(val) && val >= 0 && val < channelCount) {
          channels[k] = val
        }
      }
    }
    const options: Record<string, string | number> = {}
    if (isObj(rawCfg.options)) {
      for (const [k, val] of Object.entries(rawCfg.options)) {
        if (typeof val === 'string' || (typeof val === 'number' && Number.isFinite(val))) {
          options[k] = val
        }
      }
    }
    const parentId =
      typeof rawCfg.parentId === 'number' && Number.isInteger(rawCfg.parentId) && rawCfg.parentId >= 0
        ? rawCfg.parentId
        : null
    return {
      id: typeof raw.id === 'number' && Number.isInteger(raw.id) ? raw.id : idx + 1,
      name: typeof raw.name === 'string' && raw.name.trim() ? raw.name.trim() : decoderId.trim(),
      color: validColor(raw.color, DECODER_COLORS[idx % DECODER_COLORS.length]),
      visible: typeof raw.visible === 'boolean' ? raw.visible : true,
      config: {
        kind: 'sigrok',
        decoderId: decoderId.trim(),
        channels,
        options,
        ...(parentId !== null ? { parentId } : {})
      }
    }
  }
  if (typeof kind !== 'string' || !(kind in DECODER_DEFAULTS)) return null
  const defaults = DECODER_DEFAULTS[kind as keyof typeof DECODER_DEFAULTS]
  const config: Record<string, string | number | boolean | number[] | null | undefined> = { ...defaults }
  for (const [k, val] of Object.entries(raw.config)) {
    if (k === 'parentId') {
      if (typeof val === 'number' && Number.isInteger(val) && val >= 0) {
        config.parentId = val
      }
      continue
    }
    if (!(k in defaults)) continue
    const def = defaults[k]
    if (Array.isArray(def)) {
      if (Array.isArray(val) && val.every((n) => typeof n === 'number' && Number.isInteger(n) && n >= 0)) {
        config[k] = val as number[]
      }
      continue
    }
    const ok =
      typeof val === typeof def ||
      (val === null && typeof def === 'number') ||
      (def === null && typeof val === 'number')
    if (ok) config[k] = val as string | number | boolean | null
  }
  const typedConfig = config as DecoderConfig
  if (!decoderChannels(typedConfig).every((ch) => ch >= 0 && ch < channelCount)) return null
  return {
    id: typeof raw.id === 'number' && Number.isInteger(raw.id) ? raw.id : idx + 1,
    name: typeof raw.name === 'string' && raw.name.trim() ? raw.name.trim() : '',
    color: validColor(raw.color, DECODER_COLORS[idx % DECODER_COLORS.length]),
    visible: typeof raw.visible === 'boolean' ? raw.visible : true,
    config: typedConfig
  }
}

export function restoreSessionUnifiedMarkers(session: EdgewiseSession): Marker[] {
  const out: Marker[] = []
  const a = validSample(session.markers?.a)
  if (a !== null) {
    out.push({ id: 'session-a', badge: 'A', label: 'A', sample: a, color: colorForBadge('A') })
  }
  const b = validSample(session.markers?.b)
  if (b !== null) {
    out.push({ id: 'session-b', badge: 'B', label: 'B', sample: b, color: colorForBadge('B') })
  }
  for (const [i, bm] of (session.bookmarks ?? []).entries()) {
    if (!bm || typeof bm.id !== 'string' || !bm.id.trim()) continue
    if (typeof bm.sample !== 'number' || !Number.isFinite(bm.sample) || bm.sample < 0) continue
    const badge = nextMarkerBadge(out)
    out.push({
      id: bm.id,
      badge,
      sample: Math.round(bm.sample),
      label: typeof bm.label === 'string' && bm.label.trim() ? bm.label : `Mark ${i + 1}`,
      color: validColor(bm.color, colorForBadge(badge, out.length))
    })
  }
  return out
}

export function remapSegmentRules(rules: SegmentRule[] | undefined, decoderIdMap: Map<number, number>): SegmentRule[] {
  const out: SegmentRule[] = []
  const seen = new Set<number>()
  for (const entry of rules ?? []) {
    const mappedId = decoderIdMap.get(entry.decoderId)
    if (mappedId === undefined || seen.has(mappedId)) continue
    const r = entry.rule
    if (!r) continue
    if (r.mode === 'auto') {
      seen.add(mappedId)
      out.push({ decoderId: mappedId, rule: { mode: 'auto' } })
    } else if (r.mode === 'idleGap' && typeof r.gapUs === 'number' && Number.isFinite(r.gapUs) && r.gapUs > 0) {
      seen.add(mappedId)
      out.push({ decoderId: mappedId, rule: { mode: 'idleGap', gapUs: r.gapUs } })
    } else if (
      r.mode === 'delimiter' &&
      Array.isArray(r.bytes) &&
      r.bytes.length > 0 &&
      r.bytes.every((b) => typeof b === 'number' && Number.isInteger(b) && b >= 0 && b <= 255)
    ) {
      seen.add(mappedId)
      out.push({
        decoderId: mappedId,
        rule: { mode: 'delimiter', bytes: [...r.bytes], position: r.position === 'start' ? 'start' : 'end' }
      })
    }
  }
  return out
}

export function filterTimingContracts(rules: TimingContractRule[] | undefined, channelCount: number): TimingContractRule[] {
  const out: TimingContractRule[] = []
  for (const r of rules ?? []) {
    if (!r || typeof r.id !== 'string' || !r.id.trim()) continue
    if (r.sourceCh < 0 || r.sourceCh >= channelCount || r.targetCh < 0 || r.targetCh >= channelCount) continue
    const qualifierCh =
      r.qualifierCh !== null && r.qualifierCh >= 0 && r.qualifierCh < channelCount ? r.qualifierCh : null
    out.push({ ...r, qualifierCh })
  }
  return out
}

export function remapPipelineSpecs(
  specs: PipelineSpec[] | undefined,
  activeSpecId: string | null | undefined,
  decoderIdMap: Map<number, number>,
  channelCount: number
): { specs: PipelineSpec[]; activeSpecId: string | null } {
  const restored: PipelineSpec[] = []
  for (const sp of specs ?? []) {
    if (!sp || typeof sp.id !== 'string' || !sp.id.trim() || !Array.isArray(sp.stages) || sp.stages.length < 2) {
      continue
    }
    const stages: PipelineStage[] = []
    let valid = true
    for (const st of sp.stages) {
      if (!st || !st.kind) {
        valid = false
        break
      }
      if (st.kind.kind === 'decoder') {
        const mapped = decoderIdMap.get(st.kind.decoderId)
        if (mapped === undefined) {
          valid = false
          break
        }
        stages.push({ ...st, kind: { ...st.kind, decoderId: mapped } })
      } else if (st.kind.kind === 'pwmDutyShift') {
        const mapped = decoderIdMap.get(st.kind.decoderId)
        if (mapped === undefined) {
          valid = false
          break
        }
        stages.push({ ...st, kind: { ...st.kind, decoderId: mapped } })
      } else if (st.kind.kind === 'gpioEdge') {
        if (st.kind.channel < 0 || st.kind.channel >= channelCount) {
          valid = false
          break
        }
        stages.push({ ...st, kind: { ...st.kind } })
      } else {
        valid = false
        break
      }
    }
    if (valid && stages.length >= 2) {
      restored.push({ ...sp, stages })
    }
  }
  const active =
    activeSpecId && restored.some((sp) => sp.id === activeSpecId) ? activeSpecId : (restored[0]?.id ?? null)
  return { specs: restored, activeSpecId: active }
}
