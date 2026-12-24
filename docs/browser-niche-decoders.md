# Browser Strategy for Long-Tail & Niche Protocol Decoders

This document records Edgewise's architectural decision for supporting the long tail of niche, domain-specific, and proprietary protocol decoders in the browser `/viewer/` WebAssembly app while advancing Edgewise's goal of remaining **100% MIT-licensed and free of GPL dependencies**.

## Decision: Zero-GPL, Two-Tier MIT Architecture

Edgewise **explicitly rejects** adding Pyodide or downloading GPL `libsigrokdecode` Python decoders in `/viewer/`. Instead, Edgewise standardizes on a **100% MIT, two-tier decoder architecture** that works uniformly across Desktop, the standalone `edgewise` CLI, and the browser `/viewer/`:

| Tier | Runtime | License | Scope | Desktop / CLI | Browser `/viewer/` |
| --- | --- | --- | --- | --- | --- |
| **Tier 1: Built-in Native Decoders** | Clean-room Rust (`crates/logic-core`) | **100% MIT** | High-demand everyday buses & widely used stacked protocols (UART, I²C, SPI, CAN, 1-Wire, I²S, Parallel, WS2812, PWM, JTAG, USB, SWD, LIN, MDIO, Modbus, SD, DMX512, IR, etc.) | Native Rust (multi-threaded) | WebAssembly (`crates/logic-wasm`) |
| **Tier 2: Long-Tail & Proprietary Plugins** | Sandboxed Custom JS Decoder API v1 (`meta` + `decode(ctx)`) | **100% MIT** | Niche protocols, vendor-specific framing, rapid bench prototyping, custom stacked packet groupers | Isolated `node:vm` realm (`src/main/custom-plugins.ts`) | Lazy-loaded, locked-down Web Worker (`src/web/custom-decoder-host.ts`) |
| **Future Tier 2b (Optional)** | MIT WASM Component Plugins | **100% MIT** | Compute-heavy third-party decoders needing near-native throughput | `WasmEngine` / `Engine` external decoder bridge | Same external decoder bridge |

Legacy desktop `sigrok-host` (`src/main/sigrok-host.ts` — out-of-process Python execution) remains temporarily intact on desktop for backward compatibility during transition, with **zero new GPL dependencies** added anywhere and a clean deprecation path as native clean-room Rust decoders and MIT Custom JS plugins cover user workflows.

---

## Why Pyodide + GPL `libsigrokdecode` Was Rejected

During evaluation of issue #220, we assessed running upstream `libsigrokdecode` Python decoders inside `/viewer/` via lazy-loaded Pyodide (CPython compiled to WebAssembly). We rejected that approach for four concrete reasons:

1. **Zero-GPL Licensing Direction**: Edgewise aims to eliminate GPL dependencies rather than expand them. Shipping, caching, or orchestrating on-demand downloads of GPLv2+/GPLv3 `pd.py` packages introduces ongoing licensing boundary friction, source-distribution maintenance, and attribution complexity inside an otherwise pure-MIT browser app.
2. **Download & Memory Overhead**: Even when lazy-loaded, a Pyodide CPython WASM runtime + standard library imposes a **~10–15 MB** cold download and **40–80 MB** of worker RAM before decoding a single byte. By contrast, Edgewise's Custom JS Web Worker adds **0 KB** to the initial `/viewer/` load and **< 6 KB** (gzipped) when lazily opened.
3. **Cold-Start Latency & Offline Reliability**: Initializing CPython in WASM takes 1–3 seconds and depends on external CDN availability unless self-hosted. A browser Web Worker starts in **< 10 ms** and operates **100% offline** with zero external network calls—preserving Edgewise Web Viewer's *"Local only · never uploaded"* privacy guarantee.
4. **Cross-Platform Plugin Parity**: Writing custom/niche decoders against Edgewise's documented MIT Custom Decoder API v1 (`examples/scripts/README.md`) means the exact same `.js` file runs unchanged on both Edgewise Desktop (`node:vm`) and `/viewer/` (Web Worker).

---

## Web Viewer Architecture (`crates/logic-wasm` + Lazy Web Worker)

### 1. External Decoder Bridge in `crates/logic-wasm` (100% MIT)

`WasmEngine` exposes the same external decoder primitives as desktop `crates/logic-node`:

- `addExternalDecoder(kind, name, rowNamesJson)`
- `updateExternalDecoder(id, name, rowNamesJson)`
- `setExternalDecoderBusy(id, busy)`
- `setExternalAnnotations(id, rowsJson)`
- `setExternalFrames(id, framesJson)`
- `extractTransitions(channelMask, maxTransitions)` — returns packed interleaved `[sample, value, ...]` `BigUint64Array` records preserving full 64-channel bitmasks (`channels 0..63`) for zero-copy `ArrayBuffer` transfer to the Web Worker.

Because external annotations live directly inside `logic_core::engine::Engine`, custom JS decoders automatically participate in waveform canvas rendering, dense zoom merging, Decoded Data table filtering/search, Packets / Segments inspection, and diagnostic reports.

### 2. Zero Eager Bundle & Runtime Overhead

- `src/web/bridge.ts` imports `./custom-decoder-host` via dynamic `import()` only when the user explicitly clicks **Run Decoder**, **Load .js…**, or **Run Script**.
- `WebCustomDecoderHost` instantiates the ES module Web Worker (`src/web/custom-decoder-worker.ts`) lazily on the first run—**0 KB** of worker host/runtime code is fetched and **0 Web Workers** are created on initial `/viewer/` page load.

### 3. Security & Fault Isolation

Custom JS decoders and scripts in `/viewer/` match the desktop safety posture:

- **Manual execution only**: Custom decoders never auto-execute when opening `.sr`, `.csv`, `.fst`, `.vcd`, or `.ghw` files.
- **Locked-down Web Worker scope**: Before evaluating user code, `custom-decoder-worker.ts` captures private closure references for host IPC and neutralizes/shadows `fetch`, `XMLHttpRequest`, `WebSocket`, `EventSource`, `importScripts`, `indexedDB`, `caches`, `navigator`, `BroadcastChannel`, `Worker`, `SharedWorker`, `postMessage`, `addEventListener`, `close`, `self`, `window`, `document`, `require`, and `process`.
- **Preemptive timeout termination**: Each run enforces a strict `timeoutMs` (default 5 s, clamped to 50 ms–30 s). If user code hangs or enters an infinite loop, `WebCustomDecoderHost` immediately calls `worker.terminate()`, clears the decoder busy flag, reports a timeout error, and lazily spawns a fresh clean worker on the next run.
- **Line-accurate error reporting**: Runtime and syntax errors report user-relative line and column numbers inline in the editor without disturbing the waveform or WASM engine.

### 4. Built-in MIT Starter Templates

Under **Analyzers → More → Custom JS (Web Worker)** and in the **Custom Decoders & Scripts** modal, `/viewer/` ships four clean-room MIT API v1 starter templates so users can immediately inspect niche signals or adapt a working template:

- **Pulse Width & Glitch Detector** (`raw`)
- **Edge & Frequency Counter** (`raw`)
- **Clocked Serial Protocol Template** (`raw`, 2-wire CLK + DATA)
- **Stacked Frame Grouper** (`stacked`, attaches to any parent decoder)

---

## Promotion Criteria: Custom JS Plugin → Clean-Room MIT Rust

When a niche protocol proves broadly valuable, Edgewise promotes it from a Tier 2 Custom JS plugin into Tier 1 (`crates/logic-core/src/decoders/`) when it meets four criteria:

1. **Clear user demand**: Repeated requests or widespread bench/embedded/industrial adoption.
2. **Public specification**: Clean-room implementation is possible strictly from open standards, RFCs, or vendor datasheets (never ported from GPL code).
3. **Verifiable test vectors**: Synthetic edge-case unit tests plus real-world captures confirming bit-exact framing, CRC/parity, and error handling.
4. **Native value-add**: Benefits from multi-million-sample native Rust throughput, `edgewise` CLI headless CI support, auto-detection, or structured `ProtocolFrame` stacking.

---

## Desktop `sigrok-host` Deprecation Path

1. **Phase 1 (Current — Issue #220)**: Expand clean-room MIT Rust decoders across common everyday buses (debug/automotive, industrial/storage, IR/peripherals, timing) and ship the 100% MIT Custom JS Web Worker runner in `/viewer/`. Do not introduce any new GPL dependencies.
2. **Phase 2 (MIT Plugin Ecosystem)**: Grow curated clean-room MIT Custom JS decoder examples/templates shared identically between Desktop and `/viewer/`, and evaluate optional MIT WASM plugin support over the existing external decoder bridge.
3. **Phase 3 (Optional Sunset)**: Once native MIT Rust decoders and MIT Custom JS plugins cover practical user needs, move legacy desktop `sigrok-host` to an optional external integration or retire it cleanly with migration notes.
