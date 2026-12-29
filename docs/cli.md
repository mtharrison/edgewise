# Edgewise CLI

The standalone `edgewise` CLI (`crates/edgewise-cli`) wraps Edgewise's pure-Rust `logic-core` engine with **zero Electron or Node.js runtime dependency**. Commit `.edgewise/contracts.json` and golden `.sr` / `.vcd` captures to firmware or FPGA repositories to gate pull requests on timing margins, edge skew, and protocol regressions (such as `ACK → NACK` breaks).

## Installation

### Prebuilt binaries (GitHub Releases)

Every GitHub Release attaches standalone archives alongside the desktop installers:

- `edgewise-cli-macos-arm64.tar.gz` (Apple Silicon macOS)
- `edgewise-cli-macos-x64.tar.gz` (Intel macOS)
- `edgewise-cli-linux-x64.tar.gz` (Linux x86_64)
- `edgewise-cli-windows-x64.zip` (Windows x86_64)

### Build from source

```bash
cargo build --release -p edgewise-cli
./target/release/edgewise --help
```

## Exit codes

| Exit code | Meaning |
|---:|---|
| `0` | Success (all checks/diffs passed) |
| `1` | Verification gate failed (timing contract failure, quantization warning under `--strict`, capture divergence/regression, or `--fail-on-error`) |
| `2` | Operational or input error (missing file, malformed JSON, invalid arguments, device error, timeout, or premature short capture) |

## Subcommands

### `edgewise devices`

List connected native USB/serial hardware (FX2, Saleae Logic 8, Raspberry Pi Pico, Sipeed SLogic, connected OLS/SUMP serial devices), optional `sigrok-cli` analyzers (`--rescan`), and the built-in `demo` generator:

```bash
edgewise devices
edgewise devices --rescan --format json
```

### `edgewise capture`

Acquire digital samples headlessly to `.sr` (sigrok session) or `.vcd`:

```bash
edgewise capture \
  --device auto \
  --rate 20MHz \
  --duration 25ms \
  --trigger D0=falling \
  --channels TX,SCL,SDA,SCK,MOSI,MISO,CS,PWM \
  -o capture.sr \
  --json
```

Key flags:
- `--device <id|auto>`: exact device ID (e.g. `demo`, `fx2:...`, `saleae:...`, `sump:/dev/cu.usbserial-...@115200`, `sigrok:...`), driver prefix (`fx2`, `saleae`), or `auto` (picks the first ready physical device, falling back to `demo` unless `--no-demo` is passed). For native OLS / SUMP serial boards (JTAGulator, OpenBench Logic Sniffer, Bus Pirate), pass `--device sump:<port>` or `--device sump:<port>@<baud>` (default `115200`).
- `--rate <hz>`: accepts integers or units (`20000000`, `20M`, `20MHz`, `25 MS/s`, `500kHz`).
- `--duration <dur>` or `--samples <n>`: capture length (`20ms`, `500us`, `1s`, or exact sample count).
- `--trigger <spec>`: repeatable, comma-separated `<ch>=<cond>` (`rising`, `falling`, `edge`, `high`, `low`), e.g. `--trigger D5=high,D6=rising`.
- `--pulse-trigger <ch>:<high|low>:<less|greater>:<dur>`: optional glitch/timeout trigger.
- `--firmware-dir <dir>`: extra search folder for FX2/Saleae firmware (also honors `EDGEWISE_FIRMWARE_DIR` and standard OS Edgewise/sigrok firmware paths).
- Exits non-zero on USB stalls, timeouts, or captures delivering fewer than the requested number of samples.

### `edgewise decode`

Decode `.sr` or `.vcd` captures using automatic protocol detection or explicit JSON decoder configs:

```bash
# Auto-detect all protocols -> JSON (default) or CSV
edgewise decode capture.sr --auto-detect --format json
edgewise decode capture.vcd --auto-detect --format csv -o decoded.csv

# Explicit decoder config file or inline JSON
edgewise decode capture.sr --config .edgewise/decoders.json --format json
edgewise decode capture.sr --config '{"kind":"uart","channel":0,"baud":115200,"format":"ascii"}'
```

Add `--fail-on-error` to exit `1` if any decoded annotation has class `warning` or `error`.

### `edgewise check`

Evaluate declarative timing contracts (`.edgewise/contracts.json`) against a `.sr` or `.vcd` capture:

```bash
# Generate starter contracts from auto-detected protocols
edgewise check golden.sr --suggest -o .edgewise/contracts.json

# Run CI timing gate with JUnit XML and Markdown summary
edgewise check capture.sr \
  --contracts .edgewise/contracts.json \
  --strict \
  --junit reports/timing-contracts.xml \
  --markdown
```

- Exits `1` if any rule has failed pairs (`TooShort` / `TooLong`) or unpaired edges.
- With `--strict`, also exits `1` on sample-rate quantization warnings or marginal pairs within `±1` sample period.
- Channels in `contracts.json` can be numeric indices (`0`–`15`) or case-insensitive channel names from the capture (`"MOSI"`, `"SCK"`, `"CS"`, `"D0"`). See [docs/examples/contracts.json](examples/contracts.json).

### `edgewise diff`

Compare a suspect capture against a golden reference (`.sr` or `.vcd`), running both structural edge diffing and Myers protocol diffing:

```bash
edgewise diff golden.sr suspect.sr --tol-ns 50 --markdown
edgewise diff golden.vcd suspect.vcd --tol-ns 100 --per-burst-resync --junit reports/diff.xml
```

- Exits `1` on any edge divergence (skew, missing/extra edge, level mismatch), protocol hunk change, or status regression (`ACK → NACK`).
- Pass `--regressions-only` to fail only on protocol status regressions, or `--no-decode` for structural edge diff only.

### `edgewise report`

Print Edgewise's structured Markdown diagnostic report (capture metadata, per-channel signal stats, reconstructed protocol summaries, and detected anomalies):

```bash
edgewise report capture.sr --markdown
edgewise report capture.vcd --format json
```

## GitHub Actions CI example

Copy [docs/examples/edgewise-ci.yml](examples/edgewise-ci.yml) into `.github/workflows/edgewise-ci.yml` in your firmware or FPGA repository and commit `.edgewise/contracts.json` (see [docs/examples/contracts.json](examples/contracts.json)).

## Hardware-in-the-Loop (HIL) bench verification

For physical analyzer verification (FX2, Saleae Logic 8, `sigrok-cli`) driven by a Raspberry Pi Pico signal generator, see [`hil/README.md`](../hil/README.md) and the self-hosted bench workflow example [`docs/examples/edgewise-hil.yml`](examples/edgewise-hil.yml).
