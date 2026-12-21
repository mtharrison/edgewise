# Edgewise Custom Decoder & Script API (v1)

Edgewise supports live-reload custom protocol decoders and user-triggered automation scripts written in JavaScript. Code runs inside an isolated Node `vm` realm in the main process with:

- **Zero host-realm objects or closures injected** (all capture data is pre-fetched as JSON)
- **Strict execution timeout** (default 5 s) and `codeGeneration: { strings: false, wasm: false }`
- **No `require`, `process`, filesystem, network, or child-process APIs**
- **Explicit user execution only** — scripts and custom decoders never auto-run when opening `.sr` or `.vcd` files (only run scripts you trust)

## Custom Decoder Contract (API v1)

Export `meta` and `decode(ctx)`:

```js
module.exports = {
  meta: {
    apiVersion: 1,
    id: 'my_decoder',
    name: 'My Decoder',
    description: 'Short description',
    input: 'raw', // 'raw' (channel transitions) | 'stacked' (parent decoder frames)
    rows: ['Frames', 'Summary']
  },
  decode(ctx) {
    // ctx.samplerate: number
    // ctx.totalSamples: number
    // ctx.channels: number
    // ctx.selectedChannels: number[]
    // ctx.options: Record<string, string | number | boolean>
    // ctx.getTransitions(channelIndices?) -> { samplerate, totalSamples, initialValue, truncated, transitions: [{ sample, value }] }
    // ctx.getParentFrames(limit?) -> [{ start, end, cls, text }]
    // ctx.emit({ row, start, end, kind, text })
    //   kind: 'data' | 'address' | 'control' | 'ack' | 'warn' | 'error'
  }
}
```

## User-Triggered Script API (v1)

Scripts have read-only access to the active capture and decoded frames, plus safe helpers:

- `console.log / info / warn / error(...)` — captured in the Scripts output pane
- `capture` — `{ samplerate, totalSamples, channels, durationS }`
- `decoders` — `[{ id, name, rows, getAnnotations(row?, limit?) }]`
- `getTransitions(channelIndices, maxTransitions?)`
- `exportFile(filename, content, encoding?)` — queues a file for explicit user Save dialog (UTF-8 string or `Uint8Array` / `'base64'`)
- `synthesizeVcd(vcdText)` — validates VCD text (`$timescale` + `$enddefinitions`) and loads it when the user clicks **Load Capture**

## Included Examples

- [`decoder-pulse-width.js`](./decoder-pulse-width.js) — raw-channel pulse width classifier (`Pulses`, `Summary`)
- [`decoder-stacked-frames.js`](./decoder-stacked-frames.js) — stacked decoder grouping parent frames into `Packets`
- [`script-export-json.js`](./script-export-json.js) — exports active decoded frames to JSON
- [`script-synth-vcd.js`](./script-synth-vcd.js) — synthesizes a 2-channel square-wave VCD test capture
