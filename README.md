<p align="center">
  <img src="docs/logo.svg" width="80" height="80" alt="Edgewise logo">
</p>

<h1 align="center">Edgewise</h1>

<p align="center">
  A modern logic analyzer with signal intelligence, capture diffing, timing contracts, and bus pipeline tracing. Electron + React UI, Rust core.<br>
  <a href="#the-basics">The basics</a> · <a href="#advanced-features">Advanced features</a> · <a href="#9-native-rust-protocol-decoders">Decoders</a> · <a href="#getting-started">Getting started</a> · <a href="#hardware">Hardware</a>
</p>

![Edgewise after one-click Auto-Detect on the demo capture, decoding UART, I²C, SPI and PWM with the live serial terminal](docs/screenshot.png)

## Why

Saleae's Logic 2 sets the bar for logic analyzer software: fast, polished, a pleasure to use. It only works with Saleae hardware.

PulseView is the open alternative, and the sigrok project behind it is a huge achievement. It supports a vast range of hardware, and Edgewise builds on its work, including the open `fx2lafw` firmware. But the interface shows its age, and it can struggle with large captures.

Edgewise goes beyond both: a polished, hardware-agnostic analyzer that nails the everyday fundamentals — bringing a faster, smarter workflow to a $5 FX2 board, a genuine Saleae Logic 8, or any `sigrok-cli` analyzer (DSLogic, Kingst, OLS, Sipeed SLogic, and more).

## The basics

### Hardware Setup, Live Capture & Triggers

Pick a device (native FX2 with bundled firmware, native Saleae Logic 8, any `sigrok-cli` analyzer, or the built-in Demo device), set sample rate (up to 100 MS/s) and duration (fixed or **Until stopped** with configurable pre-trigger history), and arm edge or level triggers right from the TopBar or by clicking any channel's inline trigger icon to cycle `Rising ↑`, `Falling ↓`, `Any edge ↕`, `High ▔`, or `Low ▁`. Press `Space` to stream live captures straight onto the trigger marker `T`.

![Configuring capture settings and pre-trigger, cycling inline per-channel triggers, and streaming a live triggered capture onto marker T](docs/media/basics-capture-triggers.gif)

### Instant Pulse Measurements & Edge-Snapped `A → B` Markers

Hover over any pulse on any channel to immediately read its **High/Low width, Period, Frequency, and Duty Cycle** — zero setup required. Click the timeline ruler to place `A` and `B` markers (hold `Shift` to snap cleanly to nearby signal edges) for live sub-microsecond `Δ A → B` and `1 / Δ` frequency readouts.

![Annotated view of instant hover pulse measurements on PWM and edge-snapped A and B markers with live delta and frequency readouts](docs/media/basics-measure-markers.png)

### Smooth Navigation & `⌘`-Click Glide Zoom

Scroll to zoom, drag to pan, press `F` to fit the whole capture, or jump via the top overview strip. Hold `⌘` (or `Ctrl`) and click any signal burst or decoded packet for a silky van Wijk & Nuij camera glide from a full capture straight down to microsecond edges — backed by per-chunk 32-ary Rust summary trees so zooming across millions of samples stays at 60 fps.

![Smooth van Wijk and Nuij camera glide diving from a 100 ms overview straight into decoded I²C and SPI transactions](docs/media/glide-zoom.gif)

### Channel Organization & `.sr` / `.vcd` Files

Keep busy captures tidy: click any channel's color bar to cycle waveform colors, double-click any label to rename it inline, hide unused pins, and drag channels to reorder them into logical groups — every customization persists across launches. Open and save `.sr` sessions (PulseView/sigrok) and import or export `.vcd` files (Verilator, GTKWave, Saleae) natively (`⌘O` / `⌘S` / `⌘E`).

![Cycling channel waveform colors, renaming a channel inline, dragging to reorder channels, and opening or saving .sr and .vcd files](docs/media/basics-channels-workspace.gif)

## Advanced features

### One-Click Signal Intelligence (`⌘⇧A`) & Live Serial Terminal

Click **Auto** (or press `⌘⇧A`) to profile every channel in Rust in milliseconds — automatically identifying UART (with auto-baud & ASCII/Hex detection), I²C (`SCL`/`SDA` pairs + clock rate), SPI (`CLK`/`MOSI`/`MISO`/`CS` + CPOL/CPHA mode), CAN 2.0, 1-Wire, WS2812, and PWM/Clock with confidence scores. **Add all** applies suggested pin names and decodes everything in parallel, while the timestamped **Live Serial Terminal** (ASCII / Hex / Split) lets you click any line to glide straight to that burst on the waveform.

![One-click Auto-Detect identifying UART, I²C, SPI and PWM in milliseconds, renaming channels, and gliding from the Live Serial Terminal to decoded UART frames](docs/media/auto-detect.gif)

### 9 Native Rust Protocol Decoders

Every decoder runs natively in Rust with instant search and trigger-relative `.csv` / `.json` export — including **live RGB color swatches** rendered directly inside WS2812 waveform pills and table rows, and **hardware-accurate CAN 2.0 CRC-15 & bit-stuff verification**.

![Multi-protocol VCD capture decoded natively in Rust showing WS2812 live RGB swatches, CAN 2.0A/2.0B with CRC-15 verification, 1-Wire Overdrive ROM commands, SPI, and PWM](docs/media/decoders-ws2812-can.png)

| Protocol | Capabilities |
|---|---|
| **UART** | Auto-baud detection, 5–9 data bits, parity, stop bits, MSB/LSB, inverted, ASCII/Hex/Split Terminal |
| **I²C** | 7-bit addressing, Read/Write, Repeated Start, ACK/NACK event & error highlighting |
| **SPI** | 3/4-wire, CPOL/CPHA modes 0–3, configurable word size, dual MOSI/MISO rows |
| **CAN 2.0A / 2.0B** | 11-bit & 29-bit extended IDs, bit-destuffing, resync, live CRC-15, ACK/NACK & stuff-error flags |
| **1-Wire** | Standard & Overdrive speeds, Reset & Presence pulses, ROM commands (`Skip ROM`, `Match ROM`, etc.) |
| **I²S Stereo Audio** | Philips I²S, Left- & Right-justified, 8–32 bit depth, signed/unsigned Left & Right channels |
| **Parallel Bus** | 2–16 bit configurable bus, clocked (rising/falling/both) or async change-driven, optional Enable |
| **WS2812 / NeoPixel** | GRB, RGB, GRBW, RGBW decoding with live inline RGB color swatches on waveform & table |
| **PWM** | Per-cycle duty-cycle percentage and frequency annotations |

### Cross-Capture Diff & Ghost Waveform Overlay

Pin the current capture — or load any `.sr` / `.vcd` file — as a **Golden Reference** in the **Diff** tab without replacing your active trace. Edgewise aligns captures by Trigger, First Edge, or Marker `A` across matching channel names or indices (even across different sample rates), renders the reference as a translucent **Ghost Overlay** behind live waveforms, flags edge skew, missing/extra edges, and level mismatches with configurable tolerance and optional per-burst resync, and runs a **Myers Protocol Diff** on decoded streams with collapsed unchanged runs, timing deltas (`Δµs`), and automatic status-regression flags (such as `ACK → NACK`).

![Cross-Capture Diff showing translucent ghost waveform overlays on I²C SCL/SDA and Myers protocol diff highlighting an ACK to NACK regression](docs/media/capture-diff.png)

### Declarative Timing Contracts & Margin Audits

Define cross-channel or single-channel **setup, hold, handshake, and pulse-width** contracts in the **Contracts** tab — with `min`/`max` bounds, edge polarity, optional qualifier gating (such as `CS ↓ → CLK ↑` while `CS` is low), and full-capture or `Markers A → B` scoping. Click **Auto-Suggest** to generate contracts straight from active decoders, get automatic **quantization guardrails** when sample-rate resolution (`±1 sample`) makes a margin check marginal, and inspect min/p5/median/p95/max latency, histograms, click-to-glide violations, and live pass/fail **timing brackets** drawn directly on the waveform.

![Declarative Timing Contracts showing a failing 50 ns SPI CS-to-CLK setup bracket on the waveform, sample-rate quantization warning, margin stats, and latency histogram](docs/media/timing-contracts.png)

### Multi-Bus Pipeline Tracer

Trace end-to-end causality across an entire board in the **Pipeline** tab by chaining 2–5 stages across decoded protocols (UART bursts, I²C `S..Sr..P` transactions, SPI, CAN, 1-Wire, I²S, Parallel, WS2812), GPIO edges, and PWM duty-cycle shifts with **Strict FIFO** or **Nearest-Preceding** matching. Use **Auto-Template** to build pipelines from active analyzers, inspect per-hop and end-to-end latency percentiles (`p50`/`p95`/`p99`), surface stalled or clipped hops, and visualize **causal latency arcs** directly across channels with automatic bottleneck highlighting (`★`).

![Multi-Bus Pipeline Tracer rendering causal latency arcs across UART, I²C, SPI, and PWM with per-hop deltas, bottleneck highlighting, and complete vs stalled chains](docs/media/bus-pipeline.png)

### Non-Destructive Glitch Filter & Pulse-Width Trigger

Suppress narrow noise spikes (`< 2` to `< 20` samples) across every channel and protocol decoder in real time without modifying raw capture memory — toggle right back to `Off` at any moment. Pair it with the **Pulse-Width / Glitch Trigger** to arm captures on pulses narrower than (`<`) or wider than (`>`) `100 ns` to `10 ms`, standalone or combined with edge/level triggers.

![Non-destructive digital glitch filter removing 100 ns runt spikes on TX and CLK, realigning UART decoding, and clearing 17 detected issues without altering raw capture data](docs/media/glitch-filter.gif)

### Anomaly Hunter, Scoped Range Stats (`A → B`), Bookmarks & Instant Error Filter

Edgewise automatically indexes protocol errors, I²C NACKs, CAN CRC/stuff errors, runt glitches, and clock dropouts in the **Issues** tab — click any entry to glide straight to it. Switch to **Stats** for per-channel edge counts, frequency, duty cycle, and minimum pulse widths automatically scoped to `Markers A → B` (or the full capture), drop unlimited named **Bookmarks** (`M`), and filter decoded data instantaneously in Rust (`All`, `Errors`, `Addr`, `Data`, or substring).

![Annotated view of edge-snapped A and B markers, named I²C NACK bookmark, automatic Issues anomaly hunter, per-channel Range Stats scoped to A to B, and instant Errors table filtering](docs/media/timing-anomalies.png)

### Keyboard-First Command Palette (`⌘K`) & AI Diagnostic Reports (`⌘⇧C`)

Jump to any analyzer, glitch filter, view, or export without leaving the keyboard via the fuzzy-search **Command Palette** (`⌘K`). Press `⌘⇧C` (or run **Copy AI / Diagnostic Report**) to copy a structured Markdown digest containing capture metadata, per-channel signal stats, reconstructed protocol traffic, and every detected anomaly — ready to paste straight into bug reports, PRs, or AI debugging sessions.

![Command Palette fuzzy-searching for Copy AI Diagnostic Report and generating a structured Markdown summary with signal stats, reconstructed UART text, and detected I²C NACK anomalies](docs/media/command-palette.gif)

## Getting started

Download prebuilt installers for macOS (Apple Silicon & Intel `.dmg`), Linux (`AppImage` / `.deb`), and Windows (`.exe`) from [GitHub Releases](https://github.com/mtharrison/edgewise/releases), or build from source:

```bash
npm install
npm run dev      # builds the Rust addon, then launches the app
npm test         # Rust + Vitest unit tests
```

To try a pull request without disturbing your checkout, `npm run pr 41` checks it out in a reusable worktree next to this one (`../edgewise-review`), lists what its description says still needs checking by hand, and launches it. `npm run pr clean` removes the worktree.

`node scripts/ui.mjs [check.mjs]` builds and launches the app under Playwright, runs each check script against it, and saves screenshots and GIFs to `ui-checks/`. CI and the agent workflows use it to see the app running; the script header gives the API. `scripts/pr-media.sh <PR> <files>` publishes those files to the `pr-media` branch and prints Markdown to embed them in the PR.

Needs Rust (rustup) and Node 20+.

## Layout

- `crates/logic-core`: sample storage with per-chunk 32-ary summary trees, edge/burst search, signal intelligence (`analyze`), cross-capture diff (`diff`), timing contracts (`contracts`), bus pipeline tracer (`pipeline`), 9 native decoders (UART, I²C, SPI, CAN, 1-Wire, I²S, Parallel, WS2812, PWM), edge/level & pulse-width triggers, `.sr` & `.vcd` load/export, decoded CSV/JSON export, and devices (demo generator, native `fx2lafw` & Saleae Logic 8 USB drivers via `nusb`, `sigrok-cli` fallback)
- `crates/edgewise-cli`: standalone headless `edgewise` CLI binary (`capture`, `decode`, `check`, `diff`, `report`, `devices`) with JSON/CSV/JUnit/Markdown CI outputs and zero Electron/Node dependency — see [docs/cli.md](docs/cli.md)
- `crates/logic-node`: N-API binding, copied to `native/logic.node` by `scripts/build-native.mjs`
- `src/main`: Electron main process; owns the engine, exposes a whitelisted IPC surface
- `src/renderer`: React UI; canvas waveform fed by per-pixel (first, toggle-mask) data from Rust

## Hardware

FX2-based boards running sigrok's `fx2lafw` firmware. If the board has no firmware yet, Edgewise uploads it. The installers ship the firmware in a bundled firmware folder, with its license (GPL-2.0-or-later) and source tarball, so a bare board works with no setup. Edgewise looks for the `.fw` files first in the app's firmware folder (File → Open Firmware Folder), then in the bundled copy, installed PulseView bundles and the usual `sigrok-firmware` locations, so a file in the app's firmware folder takes precedence.

Genuine **Saleae Logic 8** (2nd gen, `21a9:1004`) is driven natively too. Edgewise does not include Saleae's FX2 firmware or FPGA bitstreams (Xilinx Spartan-6 or Lattice ECP5, chosen by the hardware revision in the board's EEPROM). The first time you capture, it asks before copying them from your installed copy of Saleae Logic 2 into the app's firmware folder; nothing is copied unless you agree. Those files remain Saleae's and are covered by the [Saleae Software License Agreement](https://www.saleae.com/support/community-contact/license), so check that it allows this. Saleae Logic 2 itself must be closed while Edgewise captures, because macOS gives one app exclusive access to the device. Digital capture runs at up to 25 MS/s on all 8 channels; analog capture is not supported.

With [sigrok-cli](https://sigrok.org/wiki/Downloads) installed, Edgewise also lists the logic analyzers it finds through sigrok's own drivers (DSLogic, Kingst, OLS, Sipeed SLogic and others) and captures through `sigrok-cli`. An FX2 board is offered both ways, "via sigrok-cli" in the picker, so the two paths can be compared.

## License

MIT

Edgewise is an independent project. It is not affiliated with, sponsored by or endorsed by Saleae, Inc. "Saleae" and "Logic" are trademarks of Saleae, Inc., used here only to identify compatible hardware and software.
