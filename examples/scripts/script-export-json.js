// Example Edgewise user-triggered script (API v1): Export decoded frames as JSON
const payload = {
  capture,
  exportedDecoders: decoders.map((d) => ({
    id: d.id,
    name: d.name,
    rows: d.rows,
    frames: d.rows.map((rowName, idx) => ({
      row: rowName,
      items: d.getAnnotations(idx, 5_000)
    }))
  }))
}

const totalFrames = payload.exportedDecoders.reduce(
  (sum, d) => sum + d.frames.reduce((rSum, r) => rSum + r.items.length, 0),
  0
)

console.log(`Prepared JSON export with ${payload.exportedDecoders.length} decoder(s), ${totalFrames} frame(s).`)
exportFile('decoded-frames.json', JSON.stringify(payload, null, 2))
