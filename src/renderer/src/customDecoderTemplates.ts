/**
 * Clean-room MIT starter templates for Edgewise Custom Protocol Decoders (API v1).
 *
 * Works identically on Desktop (Node VM) and in `/viewer/` (lazy Web Worker)
 * with zero GPL dependencies.
 */

export interface CustomDecoderTemplate {
  id: string
  name: string
  shortLabel: string
  desc: string
  input: 'raw' | 'stacked'
  defaultChannels: string
  source: string
}

export const CUSTOM_DECODER_TEMPLATES: readonly CustomDecoderTemplate[] = [
  {
    id: 'pulse_width_custom',
    name: 'Pulse Width & Glitch Detector',
    shortLabel: 'Pulse Width',
    desc: 'Measures high pulse widths and highlights short runt/glitch pulses',
    input: 'raw',
    defaultChannels: '0',
    source: `// Edgewise Custom Protocol Decoder (API v1) — MIT License
module.exports = {
  meta: {
    apiVersion: 1,
    id: 'pulse_width_custom',
    name: 'Pulse Width (Custom)',
    description: 'Measures high pulses and flags pulses narrower than 2 µs as warnings.',
    input: 'raw',
    rows: ['Pulses', 'Summary']
  },
  decode(ctx) {
    const ch = ctx.selectedChannels[0] ?? 0
    const bit = 1n << BigInt(ch)
    const { transitions, initialValue, samplerate, totalSamples } = ctx.getTransitions([ch])
    let level = (initialValue & bit) !== 0n
    let start = level ? 0 : null
    let count = 0
    let glitches = 0

    for (const tr of transitions) {
      const next = (tr.value & bit) !== 0n
      if (next === level) continue
      if (next) {
        start = tr.sample
      } else if (start !== null) {
        const us = samplerate > 0 ? ((tr.sample - start) / samplerate) * 1e6 : tr.sample - start
        const isGlitch = us < 2
        if (isGlitch) glitches++
        ctx.emit({
          row: 'Pulses',
          start,
          end: tr.sample,
          kind: isGlitch ? 'warn' : 'data',
          text: \`\${us.toFixed(1)} µs\`
        })
        count++
        start = null
      }
      level = next
    }

    if (totalSamples > 0) {
      ctx.emit({
        row: 'Summary',
        start: 0,
        end: totalSamples,
        kind: glitches > 0 ? 'warn' : count > 0 ? 'ack' : 'control',
        text: \`\${count} pulse(s) on D\${ch}\${glitches > 0 ? \` · \${glitches} short (<2 µs)\` : ''}\`
      })
    }
  }
}
`
  },
  {
    id: 'edge_counter_custom',
    name: 'Edge & Frequency Counter',
    shortLabel: 'Edge Counter',
    desc: 'Counts edges in bursts and computes period/frequency annotations',
    input: 'raw',
    defaultChannels: '7',
    source: `// Edgewise Custom Protocol Decoder (API v1) — MIT License
module.exports = {
  meta: {
    apiVersion: 1,
    id: 'edge_counter_custom',
    name: 'Edge Counter (Custom)',
    description: 'Counts rising edges per cycle and summarizes frequency on the selected channel.',
    input: 'raw',
    rows: ['Cycles', 'Summary']
  },
  decode(ctx) {
    const ch = ctx.selectedChannels[0] ?? 0
    const bit = 1n << BigInt(ch)
    const { transitions, initialValue, samplerate, totalSamples } = ctx.getTransitions([ch])
    let level = (initialValue & bit) !== 0n
    let prevRise = null
    let rises = 0
    let falls = 0

    for (const tr of transitions) {
      const next = (tr.value & bit) !== 0n
      if (next === level) continue
      if (next) {
        rises++
        if (prevRise !== null) {
          const span = tr.sample - prevRise
          const freqHz = samplerate > 0 && span > 0 ? samplerate / span : 0
          const label = freqHz >= 1e6
            ? \`\${(freqHz / 1e6).toFixed(2)} MHz\`
            : freqHz >= 1e3
              ? \`\${(freqHz / 1e3).toFixed(1)} kHz\`
              : \`\${freqHz.toFixed(0)} Hz\`
          ctx.emit({
            row: 'Cycles',
            start: prevRise,
            end: tr.sample,
            kind: 'data',
            text: label
          })
        }
        prevRise = tr.sample
      } else {
        falls++
      }
      level = next
    }

    if (totalSamples > 0) {
      ctx.emit({
        row: 'Summary',
        start: 0,
        end: totalSamples,
        kind: rises + falls > 0 ? 'ack' : 'warn',
        text: \`D\${ch}: \${rises} rising · \${falls} falling\`
      })
    }
  }
}
`
  },
  {
    id: 'clocked_serial_template',
    name: 'Clocked Serial Protocol Template',
    shortLabel: 'Clocked Serial',
    desc: 'Starter 2-wire CLK + DATA MSB-first 8-bit frame decoder for niche/proprietary buses',
    input: 'raw',
    defaultChannels: '3,4',
    source: `// Edgewise Custom Protocol Decoder (API v1) — MIT License
// Starter template for proprietary or niche synchronous serial buses.
// Channel 0 = CLK (samples DATA on rising edge), Channel 1 = DATA.
module.exports = {
  meta: {
    apiVersion: 1,
    id: 'clocked_serial_template',
    name: 'Clocked Serial (Custom)',
    description: 'Samples DATA on CLK rising edges and packs MSB-first 8-bit words.',
    input: 'raw',
    rows: ['Words', 'Events']
  },
  decode(ctx) {
    const clkCh = ctx.selectedChannels[0] ?? 0
    const dataCh = ctx.selectedChannels[1] ?? (clkCh + 1)
    const clkBit = 1n << BigInt(clkCh)
    const dataBit = 1n << BigInt(dataCh)
    const { transitions, initialValue } = ctx.getTransitions([clkCh, dataCh])

    let prevClk = (initialValue & clkBit) !== 0n
    let byteVal = 0
    let bitCount = 0
    let wordStart = 0
    let words = 0

    for (const tr of transitions) {
      const clk = (tr.value & clkBit) !== 0n
      if (!prevClk && clk) {
        const bit = (tr.value & dataBit) !== 0n ? 1 : 0
        if (bitCount === 0) wordStart = tr.sample
        byteVal = (byteVal << 1) | bit
        bitCount++
        if (bitCount === 8) {
          const hex = '0x' + byteVal.toString(16).toUpperCase().padStart(2, '0')
          ctx.emit({ row: 'Words', start: wordStart, end: tr.sample, kind: 'data', text: hex })
          byteVal = 0
          bitCount = 0
          words++
        }
      }
      prevClk = clk
    }

    if (words > 0) {
      console.log(\`Decoded \${words} byte(s) on CLK=D\${clkCh}, DATA=D\${dataCh}\`)
      ctx.emit({
        row: 'Events',
        start: 0,
        end: ctx.totalSamples,
        kind: 'control',
        text: \`\${words} word(s) · CLK=D\${clkCh} DATA=D\${dataCh}\`
      })
    }
  }
}
`
  },
  {
    id: 'stacked_packets_custom',
    name: 'Stacked Frame Grouper',
    shortLabel: 'Stacked Packets',
    desc: 'Stacks onto any parent decoder and groups bursts by idle gap into packets',
    input: 'stacked',
    defaultChannels: '0',
    source: `// Edgewise Stacked Custom Decoder (API v1) — MIT License
// Select a parent decoder in "Stack on" to group its row-0 frames into packets.
module.exports = {
  meta: {
    apiVersion: 1,
    id: 'stacked_packets_custom',
    name: 'Packet Grouper (Custom)',
    description: 'Groups consecutive parent decoder frames separated by idle gaps into packets.',
    input: 'stacked',
    rows: ['Packets']
  },
  decode(ctx) {
    const frames = ctx.getParentFrames(10_000)
    if (frames.length === 0) return

    const gapSamples = Math.max(1, Math.round((ctx.samplerate || 1_000_000) * 0.0001))
    let group = [frames[0]]
    let pktIdx = 0

    const flush = () => {
      if (group.length === 0) return
      const start = group[0].start
      const end = group[group.length - 1].end
      const preview = group.slice(0, 4).map((f) => f.text).join(' ')
      const hasErr = group.some((f) => f.cls === ANN.error)
      ctx.emit({
        row: 'Packets',
        start,
        end,
        kind: hasErr ? 'error' : 'control',
        text: \`PKT #\${pktIdx++} (\${group.length}): \${preview}\`
      })
      group = []
    }

    for (let i = 1; i < frames.length; i++) {
      if (frames[i].start - group[group.length - 1].end > gapSamples) {
        flush()
      }
      group.push(frames[i])
    }
    flush()
  }
}
`
  }
]
