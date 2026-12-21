// Example Edgewise stacked custom decoder (API v1): Frame Grouper
// Stacks on top of any parent decoder's row 0 annotations and groups consecutive
// frames separated by small gaps into labeled "Packets".

module.exports = {
  meta: {
    apiVersion: 1,
    id: 'stacked_packets_demo',
    name: 'Packet Grouper (Stacked)',
    description: 'Groups parent decoder frames into packets separated by idle gaps.',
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
        text: `PKT #${pktIdx++} (${group.length}): ${preview}`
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
