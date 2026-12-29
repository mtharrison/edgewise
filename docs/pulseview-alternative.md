# PulseView Alternative & Migration Guide

Edgewise is an MIT-licensed, open-source logic analyzer built in Rust and Electron/React. It is designed as a drop-in, modern alternative to **PulseView** for everyday hardware debugging — while also opening **GTKWave** simulation waveforms (`.fst`, `.vcd`, `.ghw`) and running headless CI checks via the standalone `edgewise` CLI.

## Platform setup (macOS, Windows, Linux)

Prebuilt desktop installers and standalone CLI archives are published on [GitHub Releases](https://github.com/mtharrison/edgewise/releases).

### macOS (Apple Silicon & Intel)

- Download the native `arm64` (Apple Silicon) or `x64` (Intel) `.dmg` — no Rosetta, Homebrew Qt builds, or manual `libsigrok` compilation required.
- Native USB devices (FX2, Saleae Logic 8, Sipeed SLogic) talk directly through `nusb` with no kernel extensions.
- Raspberry Pi Pico (`sigrok-pico` / `gusmanb`) and OLS / SUMP serial boards (OpenBench Logic Sniffer, JTAGulator, Bus Pirate) connect over standard macOS USB serial ports.

### Windows (no Zadig required)

- Download the `.exe` NSIS installer.
- Edgewise includes an optional, allow-listed WinUSB driver installer helper (`crates/edgewise-winusb`, built on `libwdi`) that binds WinUSB only to known FX2 and Saleae VID:PIDs.
- You can run it during installation or from the in-app banner when a board needs WinUSB — no manual Zadig download or guessing which USB interface to replace.
- Edgewise's native FX2 driver enables WinUSB `RAW_IO` on bulk IN endpoints with a dedicated reader thread for drop-free captures.
- Windows installers, bundled binaries, and the standalone CLI are Authenticode code-signed (Certum Open Source, published as **Open Source Developer Matthew Thomas Harrison**) with RFC 3161 timestamping. While the newly issued certificate builds SmartScreen reputation, Edge or Windows Defender SmartScreen may still show a "not commonly downloaded" prompt — verify the publisher name and choose **Keep → Keep anyway** (or **More info → Run anyway**).

### Linux (`AppImage` & `.deb`)

- Download the `.AppImage` or `.deb` package.
- Linux needs a `udev` rule (a system setting that grants device access) before a normal user can open a USB analyzer. The `.deb` installs [one](../build/linux/60-edgewise.rules) in releases newer than beta 4. For the AppImage, the CLI or an older `.deb`, add it once, then replug the analyzer:

  ```bash
  curl -fsSL https://raw.githubusercontent.com/mtharrison/edgewise/main/build/linux/60-edgewise.rules | sudo tee /etc/udev/rules.d/60-edgewise.rules
  sudo udevadm control --reload-rules && sudo udevadm trigger
  ```

## Hardware compatibility: FX2, Saleae clones & sigrok devices

Edgewise supports the hardware most PulseView users already have on their bench:

- **$5 FX2 / "Saleae clone" boards (`CY7C68013A`, 8ch @ 24 MHz)**: Driven natively via `nusb` using sigrok's open `fx2lafw` firmware. The installers bundle `fx2lafw` (with its GPL-2.0-or-later license and source tarball), so bare boards upload firmware automatically on first capture. Edgewise checks its own firmware folder (`File → Open Firmware Folder`), then the bundled copy, then existing PulseView / `sigrok-firmware` locations.
- **Genuine Saleae Logic 8 (2nd gen, `21a9:1004`)**: Driven natively up to 25 MS/s on all 8 digital channels. Edgewise does not ship Saleae's firmware or FPGA bitstreams; on first capture it asks permission before copying them from your local Saleae Logic 2 installation. Close Saleae Logic 2 while capturing.
- **Raspberry Pi Pico**: Native USB CDC serial support for both `sigrok-pico` and `gusmanb/logicanalyzer` V6.0+ firmware.
- **OpenBench Logic Sniffer / SUMP Serial (JTAGulator, Bus Pirate & clones)**: Native clean-room MIT serial driver with zero `sigrok-cli` dependency. Dedicated OpenBench Logic Sniffer boards (`04d8:fc92`) auto-detect with zero clicks; for generic USB-serial boards (JTAGulator, Bus Pirate, clones), choose **Connect serial / SUMP device…** inside the Device dropdown (or pass `--device sump:<port>[@<baud>]` in `edgewise capture`) with Auto baud (`115200 → 921600`) and pair-once auto-reconnect by USB serial number — Edgewise never blind-probes unpaired serial devices.
- **Sipeed SLogic**: Native USB driver for **SLogic Combo 8** (up to 160 MS/s) and **SLogic16U3** (up to 800 MS/s over USB 3.0), including configurable `0.0–6.0 V` voltage threshold control in both the UI and CLI.
- **DSLogic, Kingst & other `sigrok-cli` analyzers**: Install [`sigrok-cli`](https://sigrok.org/wiki/Downloads) and Edgewise automatically discovers and captures from sigrok-supported hardware. FX2 boards appear both natively and via `sigrok-cli` so you can compare both paths.

## Reusing sigrok's 130+ Python decoders (without GPL contamination)

Edgewise gives you three decoder tiers:

1. **38 native clean-room Rust decoders (25 base + 13 stacked)** — 100% MIT-licensed, zero Python required, running natively in Desktop, standalone `edgewise` CLI, and the browser WASM [Web Viewer](https://edgewiselogic.dev/viewer/):
   - **Base (25):** UART, I²C, SPI, CAN 2.0A/B, 1-Wire, I²S, Parallel, WS2812, PWM, JTAG, DCF77, USB Signalling (LS/FS), SWD (ARM ADIv5), LIN (1.x/2.x), MDIO (IEEE 802.3 Clause 22/45), Modbus RTU, SD Card (SD Bus), DMX512, IR NEC, IR RC-5/RC-5X, IR RC-6, PS/2, Wiegand, 7-Segment Display, and Timing / Edge Counter / Jitter.
   - **Stacked (13):** USB Packet, USB Request, SPI Flash (`spiflash`), SD Card SPI (`sdcard_spi`), EDID (`edid`), I²C Filter (`i2cfilter`), JTAG STM32 (`jtag_stm32`), RTC-8564, MLX90614, MXC6225XU, Wii Nunchuk, PAN1321, and ADNS-5020/2051.
   - See the full [Supported Protocol Decoders table](../README.md#decoders--extensibility) for engine, stacking, auto-detect, and platform support.
2. **100% MIT Custom JavaScript decoders & scripts (Desktop & Web Viewer)** — write raw or stacked protocol decoders once using Edgewise's MIT Custom Decoder API v1 (`meta` + `decode(ctx)`): live-reloading in an isolated `node:vm` realm on Desktop and running in a lazy-loaded, locked-down Web Worker (0 KB eager load, 4 built-in MIT starter templates) inside `/viewer/` with zero GPL code (see [examples/scripts/README.md](../examples/scripts/README.md) and [docs/browser-niche-decoders.md](browser-niche-decoders.md)).
3. **130+ sigrok Python decoders (Desktop, optional external)** — executed via an out-of-process Python `sigrokdecode` API v3 host (`resources/sigrok-host`) communicating over NDJSON IPC with 64-channel transitions and preemptive cancellation. Because the Python worker runs in a separate process, **zero GPL code is linked into Edgewise's MIT-licensed `crates/logic-core`**. Both native Rust decoders and Python decoders support `OUTPUT_PYTHON` stacked frame chaining. They are not bundled: you need Python 3 and a sigrok decoder folder. Edgewise finds the ones from standard PulseView and sigrok installs, or choose one under **Analyzers → More → Folder…**.

## Opening and saving `.sr` sessions

Edgewise reads and writes standard sigrok `.sr` archives natively (`⌘O` / `⌘S`):

- **Opening PulseView captures**: Load any `.sr` file directly. Channel names, sample rate, and digital/analog sample streams import immediately.
- **Saving backward-compatible sessions**: When you save a `.sr` file in Edgewise, workspace state (markers, bookmarks, channel colors, ordering, decoder configs) is stored in an optional `edgewise.json` entry inside the `.sr` zip archive (scrubbed of local file paths and secrets). PulseView and `sigrok-cli` ignore unknown archive entries and open the capture cleanly.

## Replacing PulseView + GTKWave in one workflow

Many embedded and FPGA teams bounce between PulseView (for bench captures) and GTKWave (for Verilator, Icarus Verilog, GHDL, or cocotb simulations). Edgewise handles both in one interface:

- **Native RTL waveform loading**: Open `.fst`, `.vcd`, and `.ghw` files directly via `wellen`, browse `$scope` hierarchies lazily in the searchable **Signal Picker**, and inspect multi-bit vectors as beveled **bus diamonds** with **4-state `X` / `Z`** overlays.
- **Sim-vs-Hardware Diff**: Pin a `.fst`, `.vcd`, or `.ghw` simulation trace as a **Golden Reference** in the **Diff** tab, then compare a live hardware capture against it with translucent **Ghost Overlays**, edge-skew tolerances, and a **Myers Protocol Diff** that flags regressions like `ACK → NACK`.
- **Timing Contracts & CI gating**: Define setup, hold, handshake, and pulse-width bounds in `.edgewise/contracts.json`, verify them interactively on the waveform, and enforce the same contracts and diffs in GitHub Actions with the standalone [`edgewise` CLI](cli.md).
