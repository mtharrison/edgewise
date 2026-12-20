// Example Edgewise custom decoder (API v1): Pulse-width classifier
// Reads raw transitions on the selected channel (default D0) and classifies
// high pulses into named rows: "Pulses" and "Summary".

module.exports = {
  meta: {
    apiVersion: 1,
    id: 'pulse_width_demo',
    name: 'Pulse Width (Custom)',
    description: 'Classifies high pulses on the selected channel into short/normal/long annotations.',
    input: 'raw',
    rows: ['Pulses', 'Summary']
  },
  decode(ctx) {
    const ch = ctx.selectedChannels[0] ?? 0
    const bit = 1n << BigInt(ch)
    const { transitions, initialValue, samplerate, totalSamples } = ctx.getTransitions([ch])

    let level = (initialValue & bit) !== 0n
    let pulseStart = level ? 0 : null
    let count = 0

    for (const tr of transitions) {
      const nextLevel = (tr.value & bit) !== 0n
      if (nextLevel === level) continue
      if (nextLevel) {
        pulseStart = tr.sample
      } else if (pulseStart !== null) {
        const width = tr.sample - pulseStart
        const us = samplerate > 0 ? (width / samplerate) * 1e6 : width
        const kind = us < 2 ? 'warn' : 'data'
        ctx.emit({
          row: 'Pulses',
          start: pulseStart,
          end: tr.sample,
          kind,
          text: `${us.toFixed(1)} µs`
        })
        count++
        pulseStart = null
      }
      level = nextLevel
    }

    if (totalSamples > 0) {
      ctx.emit({
        row: 'Summary',
        start: 0,
        end: totalSamples,
        kind: count > 0 ? 'ack' : 'warn',
        text: `${count} pulse${count === 1 ? '' : 's'} on D${ch}`
      })
    }
  }
}
