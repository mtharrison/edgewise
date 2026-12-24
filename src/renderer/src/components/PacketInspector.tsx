import { useEffect, useMemo, useRef, useState } from 'react'
import { AlertTriangle, ChevronLeft, ChevronRight, Crosshair, Search, X } from 'lucide-react'
import { engine } from '../api'
import { frameSpan, jumpToSegment, setSegmentRule } from '../actions'
import { fmtTime } from '../format'
import {
  formatHexAsciiDump,
  formatHexSequence,
  getDecoderSegmentRule,
  parseHexByteSequence
} from '../packets'
import { get, set, useStore } from '../store'
import type {
  DecodedSegment,
  DecoderInst,
  DelimiterPosition,
  SegmentDetail,
  SegmentPage,
  SegmentRuleMode
} from '../types'

const AUTO_HINT: Record<string, string> = {
  uart: 'Lines & idle gaps',
  i2c: 'S … P transactions',
  spi: 'CS / transfer bursts',
  can: 'CAN frames',
  onewire: 'Reset sequences',
  ws2812: 'LED pixel frames',
  i2s: 'Audio bursts',
  parallel: 'Bus bursts',
  pwm: 'Cycle groups',
  timing: 'Timing bursts',
  usb_signalling: 'SOP … EOP packets',
  usb_packet: 'USB packets',
  usb_request: 'USB transfers & requests',
  jtag: 'TAP scan bursts',
  dcf77: 'Minute time frames',
  modbus_rtu: 'Modbus RTU frames',
  sdcard_spi: 'SD SPI commands & blocks',
  sdcard_sd: 'SD bus commands & blocks',
  dmx512: 'DMX512 packets',
  ir_nec: 'IR NEC frames',
  ir_rc5: 'IR RC-5 frames',
  ir_rc6: 'IR RC-6 frames',
  ps2: 'PS/2 scan code bursts',
  wiegand: 'Wiegand card frames',
  seven_segment: 'Display transitions',
  swd: 'SWD transactions',
  lin: 'LIN frames',
  mdio: 'MDIO frames'
}

const PAGE_WINDOW = 300

export function PacketInspector({ dec }: { dec: DecoderInst }) {
  const table = useStore((s) => s.table)
  const segmentRules = useStore((s) => s.segmentRules)
  const decodeGen = useStore((s) => s.status.decodeGen)
  const decoding = useStore((s) => s.status.decoding)
  const rate = useStore((s) => s.status.samplerate)
  const trigger = useStore((s) => s.status.trigger)

  const rule = useMemo(() => getDecoderSegmentRule(segmentRules, dec.id), [segmentRules, dec.id])
  const ruleKey = useMemo(() => JSON.stringify(rule), [rule])

  const [pktQuery, setPktQuery] = useState('')
  const [page, setPage] = useState<SegmentPage>({ total: 0, totalAll: 0, items: [] })
  const [detail, setDetail] = useState<SegmentDetail | null>(null)
  const [detailTab, setDetailTab] = useState<'all' | 'hex' | 'fields'>('all')
  const [jumpText, setJumpText] = useState('1')

  // Local controlled drafts for idle gap & delimiter inputs so typing stays fluid.
  const [gapUnit, setGapUnit] = useState<'us' | 'ms'>('us')
  const [gapDraft, setGapDraft] = useState('500')
  const [delimDraft, setDelimDraft] = useState('0x0A')
  const [delimError, setDelimError] = useState<string | null>(null)

  const listRef = useRef<HTMLDivElement>(null)

  // Reset search when switching decoders.
  useEffect(() => {
    setPktQuery('')
  }, [dec.id])

  // Sync draft inputs when switching decoders or when the rule mode changes externally (e.g. .sr load).
  useEffect(() => {
    if (rule.mode === 'idleGap') {
      if (rule.gapUs >= 1000 && rule.gapUs % 100 === 0) {
        setGapUnit('ms')
        setGapDraft(String(rule.gapUs / 1000))
      } else {
        setGapUnit('us')
        setGapDraft(String(rule.gapUs))
      }
      setDelimError(null)
    } else if (rule.mode === 'delimiter') {
      setDelimDraft(formatHexSequence(rule.bytes))
      setDelimError(null)
    } else {
      setDelimError(null)
    }
  }, [dec.id, rule.mode])

  const activeIndex = page.totalAll > 0 ? Math.max(1, Math.min(page.totalAll, table.segmentIndex)) : 0

  useEffect(() => {
    setJumpText(activeIndex > 0 ? String(activeIndex) : '0')
  }, [activeIndex])

  // Fetch master list page (automatically windowed around activeIndex for huge traces).
  const pageOffset = useMemo(() => {
    if (pktQuery.trim().length > 0 || table.segmentIndex <= PAGE_WINDOW - 50) return 0
    return Math.max(0, table.segmentIndex - Math.floor(PAGE_WINDOW / 2))
  }, [pktQuery, table.segmentIndex])

  useEffect(() => {
    let live = true
    engine.segmentPage(dec.id, rule, pageOffset, PAGE_WINDOW, pktQuery).then((p) => {
      if (!live) return
      setPage(p)
      const cur = get().table
      const clamped = p.totalAll > 0 ? Math.max(1, Math.min(p.totalAll, cur.segmentIndex)) : 1
      if (cur.segmentTotal !== p.totalAll || cur.segmentIndex !== clamped) {
        set({ table: { ...cur, decoder: dec.id, segmentIndex: clamped, segmentTotal: p.totalAll } })
      }
    })
    return () => {
      live = false
    }
  }, [dec.id, ruleKey, pageOffset, pktQuery, decodeGen])

  // Fetch synchronized detail for activeIndex.
  useEffect(() => {
    if (page.totalAll === 0 || activeIndex === 0) {
      setDetail(null)
      return
    }
    let live = true
    engine.segmentDetail(dec.id, rule, activeIndex).then((d) => {
      if (live) setDetail(d)
    })
    return () => {
      live = false
    }
  }, [dec.id, ruleKey, activeIndex, page.totalAll, decodeGen])

  // Keep selected segment row scrolled into view in the master list.
  useEffect(() => {
    if (!listRef.current || activeIndex <= 0) return
    const rowEl = listRef.current.querySelector<HTMLElement>(`[data-segment-index="${activeIndex}"]`)
    rowEl?.scrollIntoView({ block: 'nearest' })
  }, [activeIndex, page.items.length])

  const origin = trigger ?? 0
  const hexRows = useMemo(
    () => (detail ? formatHexAsciiDump(detail.segment.bytes, 8) : []),
    [detail]
  )

  const selectSegment = (seg: DecodedSegment) => {
    set({
      table: {
        ...get().table,
        decoder: dec.id,
        segmentIndex: seg.index,
        segmentTotal: page.totalAll
      }
    })
    frameSpan(seg.start, seg.end)
  }

  const commitJump = () => {
    if (page.totalAll === 0) {
      setJumpText('0')
      return
    }
    const parsed = parseInt(jumpText.trim(), 10)
    if (!Number.isFinite(parsed)) {
      setJumpText(String(activeIndex))
      return
    }
    const clamped = Math.max(1, Math.min(page.totalAll, parsed))
    setJumpText(String(clamped))
    void jumpToSegment(clamped)
  }

  const onModeChange = (mode: SegmentRuleMode['mode']) => {
    if (mode === 'auto') {
      setSegmentRule(dec.id, { mode: 'auto' })
    } else if (mode === 'idleGap') {
      const gapUs = 500
      setGapUnit('us')
      setGapDraft('500')
      setSegmentRule(dec.id, { mode: 'idleGap', gapUs })
    } else {
      setDelimDraft('0x0A')
      setDelimError(null)
      setSegmentRule(dec.id, { mode: 'delimiter', bytes: [0x0a], position: 'end' })
    }
  }

  const applyIdleGap = (rawValue: string, unit: 'us' | 'ms') => {
    setGapDraft(rawValue)
    const num = Number(rawValue)
    if (!Number.isFinite(num) || num <= 0) return
    const gapUs = Math.max(0.1, unit === 'ms' ? num * 1000 : num)
    setSegmentRule(dec.id, { mode: 'idleGap', gapUs })
  }

  const onUnitChange = (nextUnit: 'us' | 'ms') => {
    setGapUnit(nextUnit)
    const num = Number(gapDraft)
    if (Number.isFinite(num) && num > 0) {
      const gapUs = Math.max(0.1, nextUnit === 'ms' ? num * 1000 : num)
      setSegmentRule(dec.id, { mode: 'idleGap', gapUs })
    }
  }

  const applyDelimiter = (rawText: string, pos: DelimiterPosition) => {
    setDelimDraft(rawText)
    const parsed = parseHexByteSequence(rawText)
    setDelimError(parsed.error)
    if (!parsed.error && parsed.bytes.length > 0) {
      setSegmentRule(dec.id, { mode: 'delimiter', bytes: parsed.bytes, position: pos })
    }
  }

  const onDelimiterPositionChange = (pos: DelimiterPosition) => {
    const parsed = parseHexByteSequence(delimDraft)
    if (!parsed.error && parsed.bytes.length > 0) {
      setSegmentRule(dec.id, { mode: 'delimiter', bytes: parsed.bytes, position: pos })
    } else if (rule.mode === 'delimiter') {
      setSegmentRule(dec.id, { mode: 'delimiter', bytes: rule.bytes, position: pos })
    }
  }

  const filtering = pktQuery.trim().length > 0

  return (
    <div className="pkt-inspector" data-testid="packet-inspector">
      {/* Segmentation rule configuration bar */}
      <div className="pkt-rule-bar" data-testid="segment-rule-bar">
        <div className="pkt-rule-row">
          <span className="pkt-rule-lbl">Split</span>
          <select
            className="pkt-rule-select"
            data-testid="segment-rule-mode"
            value={rule.mode}
            onChange={(e) => onModeChange(e.target.value as SegmentRuleMode['mode'])}
          >
            <option value="auto">Auto</option>
            <option value="idleGap">Idle gap</option>
            <option value="delimiter">Delimiter</option>
          </select>

          {rule.mode === 'auto' && (
            <span className="pkt-rule-hint muted">{AUTO_HINT[dec.config.kind] ?? 'Protocol framing'}</span>
          )}

          {rule.mode === 'idleGap' && (
            <div className="pkt-rule-params">
              <span className="muted mono">&gt;</span>
              <input
                className="pkt-gap-input mono"
                data-testid="segment-gap-input"
                type="number"
                min="0.1"
                step="any"
                value={gapDraft}
                onChange={(e) => applyIdleGap(e.target.value, gapUnit)}
                onBlur={() => {
                  if (rule.mode === 'idleGap') {
                    setGapDraft(String(gapUnit === 'ms' ? rule.gapUs / 1000 : rule.gapUs))
                  }
                }}
              />
              <select
                className="pkt-unit-select"
                data-testid="segment-gap-unit"
                value={gapUnit}
                onChange={(e) => onUnitChange(e.target.value as 'us' | 'ms')}
              >
                <option value="us">µs</option>
                <option value="ms">ms</option>
              </select>
            </div>
          )}

          {rule.mode === 'delimiter' && (
            <div className="pkt-rule-params">
              <input
                className={`pkt-delim-input mono ${delimError ? 'err' : ''}`}
                data-testid="segment-delim-input"
                type="text"
                placeholder="0x0A or AA 55"
                value={delimDraft}
                onChange={(e) => applyDelimiter(e.target.value, rule.position)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') applyDelimiter(delimDraft, rule.position)
                }}
              />
              <select
                className="pkt-pos-select"
                data-testid="segment-delim-pos"
                value={rule.position}
                onChange={(e) => onDelimiterPositionChange(e.target.value as DelimiterPosition)}
              >
                <option value="end">End</option>
                <option value="start">Start</option>
              </select>
            </div>
          )}
        </div>
        {delimError && (
          <div className="pkt-rule-err" data-testid="segment-rule-error">
            {delimError}
          </div>
        )}
      </div>

      {/* Segment N of M navigation bar + filter */}
      <div className="pkt-nav-bar" data-testid="segment-nav">
        <div className="pkt-stepper">
          <button
            className="icon-btn"
            data-testid="segment-prev"
            title="Previous segment ({)"
            disabled={activeIndex <= 1 || page.totalAll === 0}
            onClick={() => void jumpToSegment(activeIndex - 1)}
          >
            <ChevronLeft size={13} />
          </button>
          <span className="pkt-step-lbl">Segment</span>
          <input
            className="pkt-jump-input mono"
            data-testid="segment-jump-input"
            aria-label="Segment number"
            type="text"
            inputMode="numeric"
            disabled={page.totalAll === 0}
            value={jumpText}
            onChange={(e) => setJumpText(e.target.value)}
            onFocus={(e) => e.currentTarget.select()}
            onBlur={commitJump}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault()
                commitJump()
              } else if (e.key === 'Escape') {
                setJumpText(activeIndex > 0 ? String(activeIndex) : '0')
                e.currentTarget.blur()
              }
            }}
          />
          <span className="pkt-step-of mono muted" data-testid="segment-of">
            of {page.totalAll.toLocaleString()}
          </span>
          <button
            className="icon-btn"
            data-testid="segment-next"
            title="Next segment (})"
            disabled={activeIndex >= page.totalAll || page.totalAll === 0}
            onClick={() => void jumpToSegment(activeIndex + 1)}
          >
            <ChevronRight size={13} />
          </button>
        </div>

        <div className="pkt-search-wrap">
          <Search size={11} className="search-icon" />
          <input
            className="pkt-search-input"
            data-testid="segment-search"
            placeholder="Filter…"
            value={pktQuery}
            onChange={(e) => setPktQuery(e.target.value)}
          />
          {pktQuery && (
            <button className="icon-btn" title="Clear filter" onClick={() => setPktQuery('')}>
              <X size={10} />
            </button>
          )}
        </div>
      </div>

      {/* Master-detail split */}
      {page.totalAll === 0 ? (
        <div className="hint">{decoding ? 'Decoding segments…' : 'No decoded packets yet.'}</div>
      ) : (
        <div className="pkt-split">
          <div className="pkt-list" ref={listRef} data-testid="segment-list">
            {filtering && (
              <div className="pkt-filter-note muted mono">
                Showing {page.total} of {page.totalAll} matching “{pktQuery.trim()}”
              </div>
            )}
            {page.items.length === 0 ? (
              <div className="hint">No packets match this filter.</div>
            ) : (
              page.items.map((seg) => {
                const isSelected = seg.index === activeIndex
                return (
                  <div
                    key={seg.index}
                    className={`pkt-row ${isSelected ? 'on' : ''} ${seg.hasError ? 'err' : ''}`}
                    data-testid="segment-row"
                    data-segment-index={seg.index}
                    onClick={() => selectSegment(seg)}
                  >
                    <span className="pkt-row-idx mono muted">#{seg.index}</span>
                    <span className="pkt-row-ts mono muted">{fmtTime((seg.start - origin) / rate, 6)}</span>
                    <span className="pkt-row-sum mono" title={seg.summary}>
                      {seg.summary}
                    </span>
                    <span className="pkt-row-meta">
                      {seg.hasError && <AlertTriangle size={11} className="pkt-err-icon" />}
                      <span className="pkt-byte-pill mono">
                        {seg.byteCount > 0 ? `${seg.byteCount}B` : `${seg.itemCount}`}
                      </span>
                    </span>
                  </div>
                )
              })
            )}
          </div>

          {detail && (
            <div className="pkt-detail" data-testid="segment-detail">
              <div className="pkt-detail-head">
                <span className="pkt-detail-title mono" data-testid="segment-detail-title">
                  #{detail.segment.index}
                </span>
                <span className="pkt-proto-pill">{detail.segment.protocol}</span>
                {detail.segment.hasError && <span className="pkt-err-pill">Error</span>}
                <span className="spacer" />
                <div className="pkt-detail-tabs">
                  {(['all', 'hex', 'fields'] as const).map((tab) => (
                    <button
                      key={tab}
                      className={`tab ${detailTab === tab ? 'on' : ''}`}
                      data-testid={`detail-tab-${tab}`}
                      onClick={() => setDetailTab(tab)}
                    >
                      {tab === 'all' ? 'All' : tab === 'hex' ? 'Hex' : `Fields (${detail.fields.length})`}
                    </button>
                  ))}
                </div>
                <button
                  className="icon-btn"
                  title="Frame segment on waveform"
                  onClick={() => frameSpan(detail.segment.start, detail.segment.end)}
                >
                  <Crosshair size={12} />
                </button>
              </div>

              <div className="pkt-meta" data-testid="segment-meta">
                <div className="pkt-meta-cell">
                  <span className="pkt-meta-k">Start</span>
                  <span className="pkt-meta-v mono" data-testid="segment-meta-start">
                    {fmtTime((detail.segment.start - origin) / rate, 6)}
                  </span>
                </div>
                <div className="pkt-meta-cell">
                  <span className="pkt-meta-k">Dur</span>
                  <span className="pkt-meta-v mono" data-testid="segment-meta-dur">
                    {fmtTime(detail.segment.durationS, 4)}
                  </span>
                </div>
                <div className="pkt-meta-cell">
                  <span className="pkt-meta-k">Gap</span>
                  <span className="pkt-meta-v mono" data-testid="segment-meta-gap">
                    {detail.segment.gapBeforeS !== null ? fmtTime(detail.segment.gapBeforeS, 4) : '—'}
                  </span>
                </div>
                <div className="pkt-meta-cell">
                  <span className="pkt-meta-k">Bytes</span>
                  <span className="pkt-meta-v mono" data-testid="segment-meta-bytes">
                    {detail.segment.byteCount}
                    {detail.segment.bytesTruncated ? '+' : ''}
                  </span>
                </div>
              </div>

              <div className="pkt-detail-body">
                {(detailTab === 'all' || detailTab === 'hex') && (
                  <div className="pkt-section">
                    <div className="pkt-subhead">
                      <span>Hex + ASCII</span>
                      <span className="mono muted">
                        {detail.segment.byteCount} byte{detail.segment.byteCount === 1 ? '' : 's'}
                      </span>
                    </div>
                    {hexRows.length === 0 ? (
                      <div className="pkt-empty-note muted">No raw payload bytes in this segment.</div>
                    ) : (
                      <div className="pkt-hex-dump mono" data-testid="segment-hex-dump">
                        {hexRows.map((row) => (
                          <div key={row.offset} className="pkt-hex-row">
                            <span className="pkt-hex-off">{row.offset}</span>
                            <span className="pkt-hex-bytes">
                              {Array.from({ length: 8 }, (_, idx) => (
                                <span key={idx} className={idx < row.hex.length ? 'pkt-hb' : 'pkt-hb empty'}>
                                  {row.hex[idx] ?? '  '}
                                </span>
                              ))}
                            </span>
                            <span className="pkt-hex-ascii">{row.ascii}</span>
                          </div>
                        ))}
                        {detail.segment.bytesTruncated && (
                          <div className="pkt-trunc-note muted">
                            Showing first {detail.segment.bytes.length} of {detail.segment.byteCount} bytes.
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                )}

                {(detailTab === 'all' || detailTab === 'fields') && (
                  <div className="pkt-section">
                    <div className="pkt-subhead">
                      <span>Decoded fields</span>
                      <span className="mono muted">
                        {detail.fields.length}
                        {detail.fieldsTruncated ? '+' : ''}
                      </span>
                    </div>
                    <div className="pkt-fields" data-testid="segment-fields">
                      {detail.fields.length === 0 ? (
                        <div className="pkt-empty-note muted">No annotations in this segment.</div>
                      ) : (
                        detail.fields.map((f, i) => (
                          <div
                            key={`${f.row}-${f.start}-${i}`}
                            className={`pkt-field-row cls-${f.class}`}
                            data-testid="segment-field-row"
                            onClick={() => frameSpan(f.start, f.end)}
                          >
                            <span className="pkt-field-lane">{f.rowLabel}</span>
                            <span className="pkt-field-ts mono muted">{fmtTime((f.start - origin) / rate, 6)}</span>
                            <span className="pkt-field-val mono value">{f.text}</span>
                          </div>
                        ))
                      )}
                    </div>
                  </div>
                )}
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  )
}
