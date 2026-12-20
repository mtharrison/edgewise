# Edgewise Hardware-in-the-Loop (HIL) Verification Harness

Repeatable physical-hardware verification harness designed for local pre-release checks and self-hosted nightly bench runners (never executed on GitHub's cloud-hosted runners).

It pairs a **$4 Raspberry Pi Pico** running deterministic signal-generator firmware ([`hil/pico-siggen/`](pico-siggen/README.md)) with an automated Node.js runner ([`hil/run-hil.mjs`](run-hil.mjs)) that drives the standalone `edgewise` CLI (`capture`, `decode`, `check`) across multiple sample rates and sustained-streaming stress runs.

## What it verifies

For every `(device, sampleRate)` test case in the sweep + sustained high-rate stress capture, `hil/run-hil.mjs` asserts:

1. **Zero premature stalls or dropped buffers (`edgewise capture`)**: non-zero exit on USB stalls/timeouts and exact `capturedSamples === requestedSamples` equality at every sample rate (e.g., `1 MHz`, `8 MHz`, `16 MHz`, `24 MHz` on FX2; `1 MHz`, `5 MHz`, `10 MHz`, `25 MS/s` on Saleae Logic 8; `1–16 MHz` on `sigrok-cli` analyzers).
2. **Exact decoded protocol payloads (`edgewise decode`)**:
   - **UART (`D0`)**: `EDGEWISE-HIL-OK` and `SEQ=0123456789` at 115200 8N1 with 0 framing errors.
   - **I²C (`D1`/`D2`)**: exact sequence `Write 0x50, 0x10, 0xDE, 0xAD, Write 0x50, 0x10, Read 0x50, 0xBE, 0xEF`.
   - **SPI (`D3`–`D6`)**: Mode 0 full-duplex MOSI (`0x9F 0x00 0x00 0x00`, `0xA5 0x5A 0x12 0x34`) and MISO (`0xFF 0xEF 0x40 0x18`, `0xCA 0xFE 0xBA 0xBE`).
   - **PWM (`D7`)**: continuous `10.0 kHz` at `25.0%` duty cycle.
3. **Strict timing contracts (`edgewise check --strict --fail-on-empty`)**:
   - SPI MOSI setup/hold, SPI CS setup/hold, I²C SDA setup, and I²C SCL low width (`hil/contracts/pico-siggen.json`), all engineered with >= 2.5 µs margin so `--strict` passes cleanly from `1 MHz` through `25 MS/s`.
4. **Summary reports**: console pass/fail table plus optional `--markdown` (for `$GITHUB_STEP_SUMMARY` or release checklists), `--junit`, and `--json` outputs.

## Bench setup

1. Build and flash the Pico firmware onto a Raspberry Pi Pico (RP2040) or Pico 2 (RP2350) following [`hil/pico-siggen/README.md`](pico-siggen/README.md).
2. Wire `GP0`–`GP7` and `GND` to analyzer channels `D0`–`D7` and `GND` (see wiring diagram in [`hil/pico-siggen/README.md`](pico-siggen/README.md#wiring-diagram)).
3. Build the standalone CLI:
   ```bash
   cargo build --release -p edgewise-cli
   ```

## Running the HIL suite

```bash
# Auto-detect the first connected physical analyzer (FX2 / Saleae Logic 8)
node hil/run-hil.mjs --markdown hil-reports/summary.md --junit hil-reports/hil.xml

# Target a specific analyzer family
node hil/run-hil.mjs --device fx2 --rates 1M,8M,16M,24M --sustained 2s
node hil/run-hil.mjs --device saleae --rates 1M,5M,10M,25M --sustained 2s

# Test every connected physical analyzer (including sigrok-cli boards such as SLogic / DSLogic)
node hil/run-hil.mjs --all-devices --rescan --out-dir hil-reports --markdown hil-reports/summary.md

# Self-test the full harness without physical hardware using the built-in demo device
node hil/run-hil.mjs --device demo --markdown hil-reports/demo-summary.md
```

On any failure, the failing `.sr` capture and per-rate JUnit XML are preserved so you can inspect the exact waveform directly in Edgewise.

## Self-hosted nightly CI

Copy [`docs/examples/edgewise-hil.yml`](../docs/examples/edgewise-hil.yml) to `.github/workflows/edgewise-hil.yml` and label a bench machine with `[self-hosted, edgewise-hil]`.
