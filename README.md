<p align="center">
  <img src="docs/logo.svg" width="80" height="80" alt="Edgewise logo">
</p>

<h1 align="center">Edgewise</h1>

<p align="center">A modern logic analyzer with signal intelligence. Electron + React UI, Rust core.</p>

![Edgewise v0.4.0 after one-click Auto-Detect on the demo capture, decoding UART, I²C, SPI and PWM with the live serial terminal](docs/screenshot.png)

## Why

Saleae's Logic 2 sets the bar for logic analyzer software: fast, polished, a pleasure to use. It only works with Saleae hardware.

PulseView is the open alternative, and the sigrok project behind it is a huge achievement. It supports a vast range of hardware, and Edgewise builds on its work, including the open fx2lafw firmware. But the interface shows its age, and it can struggle with large captures.

Edgewise goes beyond both: a polished, hardware-agnostic analyzer that gives a $5 FX2 board — or DSLogic, Kingst, OLS, and Sipeed SLogic — a faster, smarter workflow than proprietary tools:

- **One-click Signal Intelligence (`⌘⇧A`)**: Automatically profiles every channel and detects active protocols (UART with auto-baud & ASCII/Hex detection, I²C SCL/SDA, SPI mode & pins, CAN 2.0, 1-Wire, WS2812, PWM/Clock) in milliseconds — zero manual guesswork.
- **9 Native Rust Protocol Decoders**: UART (with Auto-Baud), I²C, SPI, CAN 2.0A/2.0B (with CRC-15 & stuff-error verification), 1-Wire, I²S Stereo Audio, Parallel Bus (2–16 bit clocked or async), WS2812 / NeoPixel (with live RGB color swatches rendered directly on the waveform), and PWM.
- **Searchable Protocol Table + Live Serial Terminal**: Rust-side instant substring & error filtering with match navigation, plus a live timestamped Terminal view (ASCII / Hex / Split) where clicking any line glides straight to that burst on the waveform.
- **Per-Channel Range Stats, Anomaly Hunter & Unlimited Bookmarks**: Edge counts, frequency, duty cycle, and pulse widths across `A → B` or the full capture; automatic detection of protocol errors, NACKs, runt glitches and clock dropouts; unlimited named bookmarks (`M`) and Shift-to-edge-snap markers.
- **Non-Destructive Glitch Filter & Pulse-Width Trigger**: Suppress narrow noise pulses without altering raw capture memory, and trigger on glitches (`< duration`) or bus timeouts (`> duration`).
- **Full Interoperability & AI-Ready Diagnostics**: Open and save `.sr` (PulseView/sigrok), open and export `.vcd` (GTKWave/Verilator/Saleae), export decoded protocols to `.csv` and `.json`, and copy a structured Markdown diagnostic report (`⌘⇧C`) for bug reports or AI debugging.
- **Keyboard-First UX**: Smooth van Wijk & Nuij zoom-and-pan glides (`⌘`-click packets or bursts), drag-to-reorder channels, custom channel colours, and a fuzzy-search Command Palette (`⌘K`).

## Getting started

```bash
npm install
npm run dev      # builds the Rust addon, then launches the app
npm test         # Rust + Vitest unit tests
```

To try a pull request without disturbing your checkout, `npm run pr 41` checks it out in a reusable worktree next to this one (`../edgewise-review`), lists what its description says still needs checking by hand, and launches it. `npm run pr clean` removes the worktree.

`node scripts/ui.mjs [check.mjs]` builds and launches the app under Playwright, runs each check script against it, and saves screenshots and GIFs to `ui-checks/`. CI and the agent workflows use it to see the app running; the script header gives the API. `scripts/pr-media.sh <PR> <files>` publishes those files to the `pr-media` branch and prints Markdown to embed them in the PR.

Needs Rust (rustup) and Node 20+.

## Layout

- `crates/logic-core`: sample storage with per-chunk 32-ary summary trees, edge/burst search, signal intelligence (`analyze`), 9 native decoders (UART, I²C, SPI, CAN, 1-Wire, I²S, Parallel, WS2812, PWM), edge/level & pulse-width triggers, `.sr` & `.vcd` load/export, decoded CSV/JSON export, devices (demo generator, native fx2lafw USB driver via `nusb`, `sigrok-cli` fallback)
- `crates/logic-node`: N-API binding, copied to `native/logic.node` by `scripts/build-native.mjs`
- `src/main`: Electron main process; owns the engine, exposes a whitelisted IPC surface
- `src/renderer`: React UI; canvas waveform fed by per-pixel (first, toggle-mask) data from Rust

## Hardware

FX2-based boards running sigrok's `fx2lafw` firmware. If the board has no firmware yet, Edgewise uploads it. The installers ship the firmware in a bundled firmware folder, with its license (GPL-2.0-or-later) and source tarball, so a bare board works with no setup. Edgewise looks for the `.fw` files first in the app's firmware folder (File → Open Firmware Folder), then in the bundled copy, installed PulseView bundles and the usual `sigrok-firmware` locations, so a file in the app's firmware folder takes precedence.

With [sigrok-cli](https://sigrok.org/wiki/Downloads) installed, Edgewise also lists the logic analyzers it finds through sigrok's own drivers (DSLogic, Kingst, OLS, Sipeed SLogic and others) and captures through `sigrok-cli`. An FX2 board is offered both ways, "via sigrok-cli" in the picker, so the two paths can be compared.

## License

MIT
