# Changelog

## v0.6.0 — Native Saleae Logic 8 Support

Adds native Rust USB driver support for the genuine **Saleae Logic 8** (2nd gen, `21a9:1004`):
- **Native Logic 8 Capture**: Uploads FX2LP firmware on cold boot, runs the encrypted LFSR command handshake, reads the hardware revision from EEPROM, programs the matching Xilinx Spartan-6 or Lattice ECP5 FPGA bitstream, and streams 8-channel digital captures at up to 25 MS/s directly into Edgewise's triggers, decoders, and Auto-Detect pipeline.
- **Opt-In Firmware Import**: Edgewise does not include Saleae's firmware or bitstreams. Starting a capture with an unconfigured Logic 8 prompts before copying firmware from an installed copy of Saleae Logic 2 (or a user-supplied `libgraph_server_shared` library in the firmware folder) with a link to the Saleae Software License Agreement.
- **Exclusive-Access Guidance**: Both the Saleae and `fx2lafw` drivers now instruct closing Saleae Logic 2 when the device is already claimed by another process.

## v0.5.1 — Hardening & Reliability

Patch release hardening edge cases across Capture Diff, Timing Contracts, and Bus Pipeline Tracer:
- **Capture Diff**: Enforce half-open `[s_min, s_max)` overlap bounds with floating-point epsilon tolerance so edges sitting on exact overlap boundaries do not trigger false divergences; prevent pinning a Golden Reference while decoders are still running.
- **Timing Contracts**: Ignore unqualified simultaneous source transitions at target sample `d` (such as SPI `CS` deassertion coinciding with a data edge) so valid qualified pairs are not flagged `Unpaired`.
- **Bus Pipeline Tracer**: Replace monotonic `StrictFifo` cursor sweep with union-find `next_free` + `partition_point` matching so stalled long bursts or overlapping multi-row anchors never starve later pipeline matches.
- **Renderer Stability**: Add single-flight request deduplication, generation-token gating, stale-result clearing on error, and auto-refresh error-retry guards across the `Diff`, `Contracts`, and `Pipeline` inspector tabs.
- **E2E & Regression Coverage**: Deterministic canvas/panel settle predicates, offscreen readback helpers, and expanded Rust (99) + Vitest (90) test suites.

## v0.5.0 — Capture Diff, Timing Contracts & Bus Pipeline Tracer

Major release introducing three cross-capture and cross-protocol analysis capabilities in Rust, plus a redesigned visual README showcase.

### Cross-Capture Diff (`Diff` tab)
- **Golden vs. Suspect Reference Alignment**: Pin the current capture (or load any `.sr` / `.vcd` file) as a Golden Reference without replacing the active trace; align by Trigger, First Edge, or Marker A across matching channel names or indices — even across different sample rates.
- **Ghost Waveform Overlay & Structural Divergence Spans**: Render the reference trace as a translucent ghost overlay directly behind live waveforms, highlighting edge skew, missing/extra edges, and level mismatches with configurable tolerance and optional per-burst resync.
- **Myers Protocol Diff**: Diff decoded protocol streams between Golden and Suspect captures with collapsed unchanged runs, timing deltas (`Δµs`), and automatic status-regression flags (e.g. ACK → NACK).

### Declarative Timing Contracts (`Contracts` tab)
- **Setup, Hold, Handshake & Pulse Rules**: Define cross-channel or single-channel timing assertions (`min` / `max` bounds, optional qualifier gating for SPI/I²C frames, and edge polarity).
- **Auto-Suggest & Quantization Guardrails**: Automatically suggest sensible timing contracts from active signals and warn when sample-rate quantization makes a margin check marginal.
- **Margin Stats, Histograms & Waveform Brackets**: View min/median/p95/max latency, 16-bin latency histograms, up to 500 click-to-glide violations, and live pass/fail timing brackets drawn directly on the waveform.

### Bus Pipeline Tracer (`Pipeline` tab)
- **Multi-Hop Causal Stitching**: Chain 2–5 stages across decoded protocols (UART burst text, I²C `S..Sr..P` transactions, SPI, CAN, 1-Wire, I²S, Parallel, WS2812), GPIO edges, and PWM duty-cycle shifts with Strict FIFO or Nearest-Preceding matching policies.
- **End-to-End Latency & Bottleneck Attribution**: Auto-suggest multi-bus pipelines, inspect per-hop and end-to-end latency percentiles, surface stalled/unmatched hops, and render causal latency arcs directly over the waveform.

### Documentation & Cleanup
- **Remotion Visual README Tour**: Added annotated, zoomed GIFs and Retina stills covering both **The basics** (capture/triggers, instant pulse measurements & `A → B` markers, `⌘`-click glide zoom, channel organization & `.sr`/`.vcd`) and **Advanced features** (Auto-Detect & Live Serial Terminal, 9 native decoders with WS2812 RGB swatches & CAN 2.0, Glitch Filter, Anomaly Hunter & Range Stats, Command Palette & AI Diagnostic Reports).
- **Repo Hygiene**: Removed temporary `my-video/` template and `-/` test fixture directories.

## v0.4.0 — Signal Intelligence & Pro Analysis Release

Major release bringing capabilities that surpass both Saleae Logic 2 and PulseView while remaining open, hardware-agnostic, and Rust-fast.

### Signal Intelligence (Unique to Edgewise)
- **One-Click Auto-Detect Protocols (`⌘⇧A` / `Ctrl+Shift+A`)**: Analyses the capture's summary tree in Rust in milliseconds to automatically identify UART (with baud rate and ASCII vs Hex detection), I²C (SCL/SDA pairs + clock rate), SPI (CLK/MOSI/MISO/CS + CPOL/CPHA mode), CAN 2.0 (bitrate + CRC-15 verification), 1-Wire, WS2812 / NeoPixel, and PWM/Clock channels with confidence scores and one-click "Add all" (including suggested channel names).
- **UART Auto-Baud**: Click **Auto** right on any UART analyzer card to lock onto standard or custom baud rates automatically.
- **Anomaly & Glitch Hunter (`Issues` tab)**: Automatically scans the capture for protocol errors (UART framing/parity errors, I²C NACKs, CAN CRC/stuff errors), runt pulses/glitches, and clock period dropouts — click any issue to glide straight to it on the waveform.
- **One-Click AI / Diagnostic Report (`⌘⇧C`)**: Copies a structured Markdown summary of capture metadata, per-channel signal stats, reconstructed protocol traffic, and detected anomalies to the clipboard — ready for bug reports, PRs, or AI debugging sessions.

### 6 New Native Rust Protocol Decoders (9 Built-In)
- **CAN 2.0A / 2.0B**: 11-bit and 29-bit extended IDs, RTR, DLC, data payload, full bit-destuffing, hardware-accurate resynchronization, live CRC-15 verification, ACK/NACK, and Stuff/CRC error annotations.
- **1-Wire**: Standard and Overdrive speeds, Reset & Presence detection, ROM command decoding (`Skip ROM`, `Match ROM`, `Search ROM`, `Read ROM`, `Alarm Search`), and data bytes.
- **I²S Stereo Audio**: Philips I²S, Left-justified and Right-justified alignments, 8–32 bit depth, signed/unsigned Left and Right channel decoding.
- **Parallel Bus**: Configurable 2–16 bit channel selection, clocked (rising/falling/both) or asynchronous change-driven decoding, and optional Enable pin.
- **WS2812 / NeoPixel**: GRB, RGB, GRBW and RGBW pixel decoding with **live RGB color swatches** rendered directly inside waveform annotations and decoded table rows.
- **PWM**: Per-cycle duty cycle percentage and frequency annotations.

### Decoded Data Superpowers
- **Fast Rust Search & Class Filtering**: Case-insensitive substring search and quick filter chips (`All`, `Errors`, `Addr`, `Data`) with match counts and Prev/Next jump controls that glide straight to matching frames.
- **Live Serial Terminal View**: Switch the Decoded Data panel from Table to Terminal mode to read UART and byte streams as clean timestamped ASCII, Hex, or Split lines — click any line to glide the waveform to that exact burst.
- **Export Decoded Data**: Export one or all active decoders to **CSV** or **JSON** with trigger-relative timestamps.

### Pro Timing, Filtering, Triggers & Workflow
- **Per-Channel Range Statistics (`Stats` tab)**: Edge counts (rising/falling), frequency, duty cycle, and pulse widths automatically scoped to `Markers A → B` (or the full capture).
- **Unlimited Named Bookmarks (`M` / `Marks` tab)** & **Shift-to-Edge-Snap Markers**: Drop editable named bookmarks on the timeline and snap A/B markers cleanly to nearby signal edges by holding `Shift`.
- **Non-Destructive Digital Glitch Filter**: Suppress narrow glitches (`< 2 / 3 / 5 / 10 / 20` samples) across the capture and all decoders while keeping raw capture data intact for instant toggle back to `Off`.
- **Pulse-Width / Glitch Trigger**: Trigger captures on high or low pulses narrower than (`<`) or wider than (`>`) a selected duration (`100 ns` to `10 ms`), standalone or combined with edge/level triggers.
- **Open `.vcd` Files**: Import IEEE 1364 Value Change Dump files from RTL simulators (Verilator, Icarus Verilog, cocotb, GTKWave) or Saleae alongside `.sr` sessions.
- **Channel Ergonomics & Command Palette (`⌘K`)**: Drag-to-reorder channels (persisted across launches), click any channel colour bar to cycle its colour, logo pulse animation while capturing, and a keyboard-first fuzzy-search Command Palette.

## v0.3.0
- Trace clearing (#90), sane zoom limits (#89), and smooth van Wijk & Nuij glide when `⌘`-clicking packets/bursts (#91).

## v0.2.0
- Bundled `fx2lafw` firmware so bare FX2 boards work on first run (#83), Sipeed SLogic scanning via `sigrok-cli` (#68), and pre-trigger time support in "Until stopped" mode (#78).

## v0.1.1
- Offered FX2 boards via both native driver and `sigrok-cli` (#66), improved `sigrok-cli` error reporting (#65).

## v0.1.0
- Initial release with Rust core, FX2 native driver, demo device, UART/I²C/SPI decoders, `.sr` load/save, and `.vcd` export.
