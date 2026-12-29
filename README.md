<p align="center">
  <img src="docs/logo.svg" width="80" height="80" alt="Edgewise logo">
</p>

<h1 align="center">Edgewise</h1>

<p align="center">
  <strong>A modern, open-source logic analyzer and PulseView alternative.</strong><br>
  Rust core + Electron/React UI · Native FX2, Saleae Logic 8, Pico, SLogic &amp; sigrok hardware · 64ch + analog · 38 built-in MIT Rust decoders + MIT Custom JS (Desktop &amp; Web), plus sigrok's 130+ if installed · FST/VCD/GHW simulation · Standalone CLI.<br>
  <a href="https://edgewiselogic.dev/viewer/">Web Viewer</a> · <a href="#edgewise-vs-pulseview-saleae-logic-2--gtkwave">Comparison</a> · <a href="#switching-from-pulseview">Switching from PulseView</a> · <a href="#the-basics">The basics</a> · <a href="#advanced-features">Advanced features</a> · <a href="#decoders--extensibility">Protocols</a> · <a href="#cli--hil-verification">CLI &amp; HIL</a> · <a href="#getting-started">Getting started</a> · <a href="#hardware">Hardware</a>
</p>

![Edgewise 60 fps glide-zoom demo diving from a full mixed-signal capture into decoded UART, I²C, SPI, and PWM frames with synchronized analog voltage tracks](docs/media/hero-glide.gif)

## Will this work with my board?

**Test a real capture right now — no install required:** open the read-only [**Edgewise Web Viewer**](https://edgewiselogic.dev/viewer/) and drop in a file exported from your current tool (or explore the preloaded mixed-signal demo):

- **`.sr`** — PulseView, `sigrok-cli`, Edgewise
- **`.csv`** — Saleae Logic 2, DSView, KingstVIS, oscilloscopes (transition-based, uniform digital, and analog voltage exports)
- **`.vcd` / `.fst` / `.ghw`** — Saleae export, Verilator, Icarus Verilog, GHDL, cocotb

> **100% local — nothing leaves your browser.**  
> The Web Viewer runs Edgewise's Rust engine locally via WebAssembly. **Zero uploads, zero servers, zero telemetry** — safe for proprietary hardware, NDA firmware, and offline captures.

**Live USB &amp; serial board support (Desktop App):**
- **Native (plug-and-play):** `$5` FX2 / Saleae clones (`fx2lafw` bundled + auto WinUSB on Windows, no Zadig), genuine Saleae Logic 8, Raspberry Pi Pico (`sigrok-pico` / `gusmanb`), Sipeed SLogic (up to 800 MS/s), and OLS / SUMP serial analyzers (zero-click auto-detect for dedicated OpenBench Logic Sniffer `04d8:fc92`, plus pair-once auto-reconnect for JTAGulator, Bus Pirate &amp; clones via **Connect serial / SUMP device…** in the Device menu)
- **Via `sigrok-cli`:** DreamSourceLab DSLogic, Kingst LA series &amp; other `libsigrok` boards

## Why

Saleae's Logic 2 sets the bar for logic analyzer software: fast, polished, a pleasure to use. It only works with Saleae hardware.

PulseView is the open alternative, and the sigrok project behind it is a huge achievement. It supports a vast range of hardware, and Edgewise builds on its work, including the open `fx2lafw` firmware and out-of-process Python decoders. But the interface shows its age, and it can struggle with large captures.

Edgewise goes beyond both: a restrained, hardware-agnostic instrument that scales to **64 digital channels + mixed-signal analog tracks**, speaks natively to **$5 FX2 boards, genuine Saleae Logic 8, Raspberry Pi Pico (`sigrok-pico` / `gusmanb`), Sipeed SLogic (up to 800 MS/s), OLS / SUMP serial devices (OpenBench Logic Sniffer, JTAGulator, Bus Pirate), and `sigrok-cli` analyzers**, opens **RTL simulations (`.fst`, `.vcd`, `.ghw`)**, and ships a **standalone Rust CLI** for CI gating and Hardware-in-the-Loop (HIL) bench testing.

## Edgewise vs. PulseView, Saleae Logic 2 & GTKWave

| Capability | Edgewise | PulseView | Saleae Logic 2 | GTKWave |
|---|---|---|---|---|
| **Hardware support** | Native FX2 (`fx2lafw`), Saleae Logic 8, Raspberry Pi Pico, Sipeed SLogic, OLS / SUMP serial (JTAGulator, Bus Pirate, clones) + `sigrok-cli` (DSLogic, Kingst, etc.) | Broad `libsigrok` hardware support | Saleae hardware only | Offline simulation files only |
| **Protocol decoders** | 38 built-in clean-room MIT Rust (25 base + 13 stacked, Desktop/CLI/Web) + MIT Custom JS plugins (Desktop `node:vm` &amp; lazy Web Worker in `/viewer/`); also runs sigrok's 130+ Python decoders (stacked) from an existing desktop sigrok/PulseView install | 130+ sigrok Python decoders (stacked) | Built-in C++ + Python High-Level Analyzers | External transaction filters |
| **Windows / macOS / Linux setup** | Prebuilt installers (Apple Silicon + Intel macOS, Windows, Linux); bundled `fx2lafw` + automated `libwdi` WinUSB (no Zadig) | Manual Zadig driver setup on Windows; older macOS builds | Polished installers with bundled drivers | Package managers / manual macOS builds |
| **Large-capture performance** | 60 fps Rust 32-ary mipmap summary trees + smooth camera glide | Qt software canvas; can slow down on deep captures | Fast GPU-accelerated canvas | Fast native C/GTK for large RTL dumps |
| **Channels** | Up to 64 digital channels + synchronized analog tracks | Digital + analog via `libsigrok` | Digital + analog on Saleae devices | Arbitrary RTL signals & multi-bit buses |
| **Simulation & files** | `.sr` (PulseView/sigrok), `.csv` (Saleae/DSView/Kingst/scopes), `.fst`, `.vcd`, `.ghw` (4-state `X`/`Z`, bus diamonds, `$scope` picker) | `.sr`, `.vcd`, CSV/raw | `.sal`, CSV/VCD export | `.fst`, `.vcd`, `.ghw`, `.lxt2` |
| **Engineering verification** | Capture Diff (incl. Sim-vs-Hardware), Timing Contracts, Pipeline Tracer, standalone Rust CLI for CI/HIL | Manual inspection + separate `sigrok-cli` | Python gRPC automation API | Visual inspection / Tcl scripts |
| **Themes** | Dark, Light & System (WCAG-AA canvas) | OS / Qt theme | Dark / Light | Configurable classic palette |
| **License** | MIT | GPL-3.0+ | Proprietary | GPL-2.0+ |

## Switching from PulseView

- **Open `.sr` captures directly**: Press `⌘O` / `Ctrl+O` to load existing PulseView and `sigrok-cli` session files natively with full channel names and sample rates.
- **Reuse sigrok's 130+ Python decoders**: Run the `sigrokdecode` API v3 decoders from your PulseView or sigrok install — including stacked protocol chains — out-of-process alongside Edgewise's 38 built-in clean-room MIT Rust decoders and MIT Custom JS plugins. They are not bundled: you need Python 3 and a sigrok decoder folder. Edgewise finds the ones from standard PulseView and sigrok installs, or choose one under **Analyzers → More → Folder…**.
- **Plug in your existing hardware with zero Zadig**: Bare `$5` FX2 boards work with bundled `fx2lafw` firmware and an automated, allow-listed Windows WinUSB installer (`libwdi`), or a [one-time USB rule on Linux](#linux-usb-access); Raspberry Pi Pico, Sipeed SLogic, Saleae Logic 8, OLS / SUMP serial analyzers (zero-click auto-detect for dedicated OLS `04d8:fc92`, and pair-once auto-reconnect for JTAGulator, Bus Pirate & clones via **Connect serial / SUMP device…** in the Device dropdown), and `sigrok-cli` analyzers (DSLogic, Kingst) are supported too.
- **Save backward-compatible `.sr` sessions**: Edgewise embeds its workspace state (markers, colors, decoders, layout) in an optional `edgewise.json` entry inside the `.sr` archive, so files still open cleanly in PulseView and `sigrok-cli`.

See the [PulseView Alternative & Migration Guide](docs/pulseview-alternative.md) for platform setup (macOS Apple Silicon, Windows without Zadig, Linux), FX2/Saleae clone notes, and replacing PulseView + GTKWave in one workflow.

## The basics

### Hardware Setup, Live Capture & Triggers

Pick a device (native FX2 with bundled firmware, native Saleae Logic 8, Raspberry Pi Pico, Sipeed SLogic with configurable 0.0–6.0 V threshold, native OLS / SUMP serial devices — auto-detected for dedicated OLS or paired once via **Connect serial / SUMP device…** inside the Device dropdown — any `sigrok-cli` analyzer, or the built-in mixed-signal Demo device), set sample rate and duration (fixed or **Until stopped** with configurable pre-trigger history), and arm edge, level, or pulse-width triggers right from the TopBar (with a filterable trigger popover for up to 64 channels) or by clicking any channel's inline trigger icon to cycle `Rising ↑`, `Falling ↓`, `Any edge ↕`, `High ▔`, or `Low ▁`. Press `Space` to stream live captures straight onto the trigger marker `T`.

![Configuring capture settings and pre-trigger, cycling inline per-channel triggers, and streaming a live triggered capture onto marker T](docs/media/basics-capture-triggers.gif)

### Instant Pulse Measurements, Unified Markers & Overview Strip

Hover over any digital pulse to read its **High/Low width, Period, Frequency, and Duty Cycle** — or hover any analog track for instant voltage readouts against scaled gridlines. Click the auto-scaled engineering ruler (`ns` / `µs` / `ms` / `s`) to place **2+ unified Markers** (hold `Shift` to snap to nearby edges), rename them inline, inspect consecutive pairwise deltas, and select any custom scope pair (e.g. `B → D`) in the Inspector. Color-coded Trigger (`T`), measurement markers, and Bookmark diamonds appear directly on the top Overview strip with hover tooltips.

![Annotated view of instant hover pulse measurements on PWM and edge-snapped A and B markers with live delta and frequency readouts](docs/media/basics-measure-markers.png)

### Smooth Navigation, Marquee Zoom & Keyboard Paging

Scroll to zoom, drag to pan, `Shift`-drag or right-drag a cyan **box/marquee zoom** region with live `Δt` / frequency HUD, press `PageUp`/`PageDown` or `Shift+Arrow` to page across long traces, `T` to glide to the trigger, or `F` to fit the whole capture. Hold `⌘` (or `Ctrl`) and click any signal burst or decoded packet for a smooth van Wijk & Nuij camera glide backed by per-chunk 32-ary Rust summary trees so zooming across millions of samples stays at 60 fps.

![Smooth van Wijk and Nuij camera glide diving from a 100 ms overview straight into decoded I²C and SPI transactions](docs/media/glide-zoom.gif)

### Restrained Chrome, Themes, Channel Ordering & Full-Session `.sr` Files

Switch between **Dark, Light, and System** themes with WCAG-AA canvas adaptation and clean, unquoted decoded pills (`H`, `i`, `SP`). Organize up to 64 digital channels and analog tracks freely: click any color bar to cycle colors, double-click labels to rename inline, reorder channels or decoder rows via drag-and-drop, place decoders **Above** or **Below** signals, or toggle **Bottom-up** channel order. Saving a `.sr` archive embeds optional versioned `edgewise.json` workspace state (markers, decoders, colors, layout — scrubbed of secrets/paths) while staying 100% backward-compatible with PulseView and `sigrok-cli`.

![Cycling channel waveform colors, renaming a channel inline, dragging to reorder channels, and opening or saving .sr and .vcd files](docs/media/basics-channels-workspace.gif)

## Advanced features

### One-Click Signal Intelligence (`⌘⇧A`), Burst Segmentation & Packet Inspector

Click **Auto** (or press `⌘⇧A`) to profile every channel in Rust in milliseconds — automatically identifying UART (with auto-baud, `8N1`/`8E1`/`8O1`/`7E1`/`7O1` & ASCII/Hex detection), I²C (`SCL`/`SDA` pairs + clock rate), SPI (`CLK`/`MOSI`/`MISO`/`CS` + CPOL/CPHA mode), I²S, JTAG, DCF77, USB LS/FS, CAN 2.0, 1-Wire, WS2812, and PWM/Clock with confidence scores, soft probe-name tie-breaking (immune to swapped labels), and stacked protocol suggestions (`edid`, `spiflash`, `nunchuk`, `mlx90614`, `rtc8564`, `mxc6225xu`, `pan1321`, `adns5020`, `jtag_stm32`, `usb_packet`/`usb_request`).

Inspect decoded traffic in three synchronized views:
- **Live Serial Terminal**: timestamped ASCII, Hex, or Split lines — click any line to glide straight to that burst.
- **Configurable Burst Segmentation (`Segment N of M`)**: deterministic Rust segmentation (`Auto`, `Idle gap`, or `Delimiter` mode) with `{` / `}` navigation.
- **Packet Inspector**: Wireshark-style synchronized Hex + ASCII and decoded field breakdown per frame or burst.

![One-click Auto-Detect identifying UART, I²C, SPI and PWM in milliseconds, renaming channels, and gliding from the Live Serial Terminal to decoded UART frames](docs/media/auto-detect.gif)

### Decoders & Extensibility

Edgewise combines three layers of protocol decoding without compromising speed or MIT licensing (see [docs/browser-niche-decoders.md](docs/browser-niche-decoders.md) for our zero-GPL browser &amp; long-tail plugin strategy):

1. **38 Built-in Clean-Room Rust Protocol Decoders (25 Base + 13 Stacked)** — 100% MIT-licensed, zero Python required, running natively in **Desktop, standalone CLI, and the browser WASM Web Viewer** with instant search, trigger-relative `.csv` / `.json` export, live inline RGB swatches for WS2812, hardware-accurate CAN 2.0 CRC-15 & bit-stuff verification, real-world `sigrok-dumps` capture validation, and verified **76/76 auto-detect & 77/77 native decode parity** across the entire `sigrok-dumps-0.1.0` suite:

![Multi-protocol VCD capture decoded natively in Rust showing WS2812 live RGB swatches, CAN 2.0A/2.0B with CRC-15 verification, 1-Wire Overdrive ROM commands, SPI, and PWM](docs/media/decoders-ws2812-can.png)

| Protocol | Engine | Layer / Stacks on | Runs in | Auto-Detect | Capabilities |
|---|---|---|---|---|---|
| **UART** (`uart`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | Yes | Auto-baud, 5–9 data bits, `none`/`even`/`odd`/`zero`/`one`/`ignore` parity, stop bits, MSB/LSB, inverted, dual RX/TX, ASCII/Hex/Split Terminal |
| **I²C** (`i2c`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | Yes | 7-bit addressing, Read/Write, Repeated Start, ACK/NACK event & error highlighting |
| **SPI** (`spi`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | Yes | 3/4-wire, CPOL/CPHA modes 0–3, configurable word size, dual MOSI/MISO rows, `BITS` & `TRANSFER` frames |
| **CAN 2.0A / 2.0B** (`can`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | Yes | 11-bit & 29-bit extended IDs, bit-destuffing, resync, live CRC-15, ACK/NACK & stuff-error flags |
| **1-Wire** (`onewire`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | Yes | Standard & Overdrive speeds, Reset & Presence pulses, ROM commands (`Skip ROM`, `Match ROM`, etc.) |
| **I²S Stereo Audio** (`i2s`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | Yes | Philips I²S, Left- & Right-justified, 8–32 bit or auto slot width, signed/unsigned Left & Right channels |
| **Parallel Bus** (`parallel`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | 2–32 bit configurable bus, clocked (rising/falling/both) or async change-driven, optional Enable |
| **WS2812 / NeoPixel** (`ws2812`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | Yes | GRB, RGB, GRBW, RGBW decoding with live inline RGB color swatches on waveform & table |
| **PWM** (`pwm`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | Yes | Per-cycle duty-cycle percentage and frequency annotations |
| **JTAG** (`jtag`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | Yes | IEEE 1149.1 16-state TAP FSM, `TRST#`/`SRST#`, arbitrary-width IR/DR TDI/TDO scans |
| **DCF77** (`dcf77`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | Yes | PTB 77.5 kHz longwave 1 Hz pulse-width demodulation, BCD date/time/TZ, P1–P3 even parity |
| **USB Signalling** (`usb_signalling`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | Yes | USB 1.x/2.0 LS/FS differential D+/D− J/K/SE0/SE1, SOP/EOP/reset, DPLL, NRZI & bit unstuffing |
| **SWD (ARM ADIv5)** (`swd`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | Line reset (`>=50` cycles), `JTAG→SWD` (`0xE79E`)/`SWD→JTAG`/Dormant switches, DP/AP requests, ACK (`OK`/`WAIT`/`FAULT`), 32-bit RDATA/WDATA + parity & DP/MEM-AP register names |
| **LIN (1.x / 2.x)** (`lin`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | Sync Break (`>=13` bits), `0x55` auto-baud or fixed baud, 6-bit ID + P0/P1 PID parity, 0–8 data bytes, Classic (1.x) & Enhanced (2.x) checksums & diagnostic frames (`0x3C`/`0x3D`) |
| **MDIO (IEEE 802.3)** (`mdio`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | Clause 22 (`ST=01`, PHYAD/REGAD, MII register names) & Clause 45 (`ST=00`, Address/Write/Read/Post-Read-Inc, MMD device names & stateful address tracking), optional/strict preamble |
| **Modbus RTU** (`modbus_rtu`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | RS-485 half-duplex or dual RX/TX, configurable baud/parity/stop bits/invert, 3.5-char gap framing, Slave/Broadcast, FC01–FC2B, Exception responses & CRC-16/Modbus (`0xA001`) |
| **SD Card (SD Bus)** (`sdcard_sd`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | Native CLK/CMD + optional 1-bit/4-bit DAT0–DAT3, 48-bit CMD & R1/R1b/R3/R6/R7, 136-bit R2 (CID/CSD), CRC-7 & per-line CRC-16-CCITT, ACMD6 width tracking & DAT0 busy |
| **DMX512** (`dmx512`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | ANSI E1.11 DMX512-A at 250 kbaud 8N2 (configurable & invertible), Break (`>=88 µs`), MAB (`>=8 µs`), Start Code (`0x00` Dimmer, `0xCC` RDM, etc.), Slots 1–512 & framing errors |
| **IR NEC** (`ir_nec`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | 9 ms AGC + 4.5 ms/2.25 ms leader, 32-bit LSB-first pulse-distance, standard 8-bit (`addr`/`~addr`) & extended 16-bit NEC, repeat frames, polarity & complement check |
| **IR RC-5 / RC-5X** (`ir_rc5`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | Philips RC-5 / RC-5X 889 µs Manchester bi-phase, S1/S2 field bit (7-bit extended cmd), toggle, 5-bit address, 6/7-bit command & glitch/Manchester error recovery |
| **IR RC-6** (`ir_rc6`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | Philips RC-6 2.667 ms leader, double-width trailer bit, Mode 0 & Mode 6A (short 7-bit & long 15-bit customer codes) plus generic mode fallback |
| **PS/2** (`ps2`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | IBM PS/2 11-bit frames (odd parity & stop-bit check), host inhibit, Host-to-Device RTS + ACK/NACK, keyboard Set 2 Make/Break (`0xF0`) & Extended (`0xE0`) key annotations |
| **Wiegand** (`wiegand`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | D0/D1 pulse capture with configurable polarity & timeout, 26-bit H10301 & 34-bit even/odd parity + Facility Code / Card Number, collision detection & generic N-bit hex |
| **7-Segment Display** (`seven_segment`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | Channels A–G + optional DP, common-cathode or common-anode polarity, min-stable filter, `0`–`9`, `A`–`F`, `-`, blank, DP suffix & raw hex fallback |
| **Timing / Edge / Jitter** (`timing`) | Built-in Rust (MIT) | Base (`logic`) | Desktop, CLI, Web | — | Cumulative edge counter, period/frequency (`Delta / Freq`), dual-channel `A→B` skew, cycle-to-cycle & peak-to-peak jitter (moving window or all-time) & outlier warnings |
| **USB Packet** (`usb_packet`) | Built-in Rust (MIT) | Stacked (`usb_signalling`) | Desktop, CLI, Web | Suggested | SYNC, PID decode & complement check, ADDR/ENDP/FRAME, payload grouping, CRC-5 & CRC-16 |
| **USB Request** (`usb_request`) | Built-in Rust (MIT) | Stacked (`usb_packet`) | Desktop, CLI, Web | Suggested | SETUP/IN/OUT transactions, control transfers, standard USB & HID requests & descriptors |
| **SPI Flash** (`spiflash`) | Built-in Rust (MIT) | Stacked (`spi`) | Desktop, CLI, Web | Suggested | JEDEC SPI NOR opcodes (`RDID`, `REMS`, `RDSR`, `WREN`, `READ`, `PP`, `SE`/`BE`/`CE`), status bits & chip ID lookup |
| **SD Card (SPI Mode)** (`sdcard_spi`) | Built-in Rust (MIT) | Stacked (`spi`) | Desktop, CLI, Web | — | 6-byte CMD/ACMD tokens (`CMD0`/`8`/`17`/`24`/`55`/`ACMD41`), CRC-7, R1/R1b/R2/R3/R7 responses, `0xFE`/`0xFC`/`0xFD` data blocks with CRC-16-CCITT & consolidated busy spans |
| **EDID** (`edid`) | Built-in Rust (MIT) | Stacked (`i2c`) | Desktop, CLI, Web | Suggested | VESA E-EDID 1.3/1.4 header, PNP vendor ID lookup, display params, chromaticity, timings & checksum |
| **I²C Filter** (`i2cfilter`) | Built-in Rust (MIT) | Stacked (`i2c → i2c`) | Desktop, CLI, Web | Suggested | Filter & re-emit I²C frames by 7-bit address and direction (e.g. `i2c → i2cfilter → edid` / `mxc6225xu`) |
| **JTAG STM32** (`jtag_stm32`) | Built-in Rust (MIT) | Stacked (`jtag`) | Desktop, CLI, Web | Suggested | STM32F10x IR/DR commands, `IDCODE` lookup & ARM ADIv5 `DPACC`/`APACC` |
| **RTC-8564** (`rtc8564`) | Built-in Rust (MIT) | Stacked (`i2c`) | Desktop, CLI, Web | Suggested | Epson RTC-8564JE/NB BCD time/calendar, alarm, timer & control registers |
| **MLX90614** (`mlx90614`) | Built-in Rust (MIT) | Stacked (`i2c`) | Desktop, CLI, Web | Suggested | Melexis MLX90614 SMBus/I²C RAM/EEPROM, °C/Kelvin conversion & PEC verification |
| **MXC6225XU** (`mxc6225xu`) | Built-in Rust (MIT) | Stacked (`i2c`) | Desktop, CLI, Web | Suggested | MEMSIC MXC6225XU accelerometer X/Y, orientation, shake & status register decoding |
| **Wii Nunchuk** (`nunchuk`) | Built-in Rust (MIT) | Stacked (`i2c`) | Desktop, CLI, Web | Suggested | Nintendo Wii Nunchuk init sequence, joystick X/Y, 10-bit accelerometer & C/Z buttons |
| **PAN1321** (`pan1321`) | Built-in Rust (MIT) | Stacked (`uart`) | Desktop, CLI, Web | Suggested | Panasonic PAN1321 Bluetooth SPP dual-channel RX/TX AT commands & device replies |
| **ADNS-5020 / 2051** (`adns5020`) | Built-in Rust (MIT) | Stacked (`spi`) | Desktop, CLI, Web | Suggested | Avago ADNS-5020 / ADNS-2051 optical mouse sensor registers (`Product_ID`, `Motion`, `Delta_X`/`Y`) |
| **Custom user decoders** | Custom JS (MIT) | Base & Stacked | Desktop, Web | — | Live-reloading JavaScript protocol decoders (API v1, zero GPL): isolated `node:vm` on Desktop + lazy-loaded locked-down Web Worker (0 KB eager load, 4 built-in MIT templates) in `/viewer/` |
| **Debug & CPU buses** (`avr_isp`, `avr_pdi`, `arm_itm`, `arm_etmv3`, `arm_tpiu`, `z80`, `mcs48`, `lpc`, `jtag_ejtag`, `swim`, …) | Sigrok Python (external) | Base & Stacked | Desktop + Python 3 | — | 130+ upstream `libsigrokdecode` decoders run out-of-process over NDJSON IPC (zero GPL in `logic-core`) |
| **Automotive & industrial** (`flexray`, `gpib`, `ieee488`, `dali`, `ssi32`, `stepper_motor`, …) | Sigrok Python (external) | Base & Stacked | Desktop + Python 3 | — | Fieldbus, power-meter, motor & instrumentation decoders via installed sigrok / PulseView |
| **RF & wireless** (`cec`, `ook`, `ook_oregon`, `nrf24l01`, `cc1101`, `rfm12`, `mrf24j40`, `em4100`, `t55xx`, …) | Sigrok Python (external) | Base & Stacked | Desktop + Python 3 | — | Sub-GHz transceivers, HDMI-CEC, RFID & on-off keying decoders |
| **Storage, display & peripherals** (`usb_power_delivery`, `eeprom24xx`, `eeprom93xx`, `ds1307`, `ds2408`, `ds28ea00`, `lm75`, `max7219`, `st7735`, `nes_gamepad`, `midi`, `spdif`, `tdm_audio`, `ac97`, …) | Sigrok Python (external) | Base & Stacked | Desktop + Python 3 | — | EEPROM memories, sensors, displays, audio, USB-PD & game-controller stacks |
| **Line codes & signal analysis** (`guess_bitrate`, `graycode`, `miller`, `morse`, `signature`, …) | Sigrok Python (external) | Base & Stacked | Desktop + Python 3 | — | Bitrate estimation, Gray/Miller/Morse & signature analysis decoders |

2. **100% MIT Custom JS Decoders & Scripts (Desktop & Web Viewer)**: Write custom raw or stacked protocol decoders and user-triggered automation scripts using Edgewise's MIT Custom Decoder API v1 (`meta` + `decode(ctx)`). On Desktop they run with live reload inside an isolated blank `node:vm` realm; in the browser [Web Viewer](https://edgewiselogic.dev/viewer/) they run inside a **lazy-loaded, locked-down Web Worker** with **0 KB** eager initial bundle overhead, preemptive timeout termination, and 4 built-in MIT starter templates — 100% offline with zero external runtime downloads and zero GPL code. See [examples/scripts/README.md](examples/scripts/README.md) and [docs/browser-niche-decoders.md](docs/browser-niche-decoders.md).
3. **MIT-Safe Sigrok Python Decoder Host (Desktop, Optional External)**: On Desktop, Edgewise can also run the 130+ decoders from an existing sigrok or PulseView install (not bundled; needs Python 3) via an out-of-process Python `sigrokdecode` API v3 worker (`resources/sigrok-host`) over NDJSON IPC with 64-channel transitions and preemptive cancellation — keeping zero GPL code linked into MIT `crates/logic-core` and adding zero new GPL dependencies. Both native Rust decoders and isolated Python decoders support **`OUTPUT_PYTHON` stacked frame chaining** with topological cascade ordering and indented gutter grouping.

### Simulation & Sim-vs-Hardware Diff

Open **`.fst`**, **`.vcd`**, and **`.ghw`** simulation waveforms from Verilator, Icarus Verilog, GHDL, and cocotb natively via `wellen`:
- Browse `$scope` hierarchies lazily with the searchable **Signal Picker** modal.
- View multi-bit vectors as beveled **bus diamonds** and inspect **4-state `X` / `Z`** overlays directly on the canvas.
- **Pin any simulation trace as a Golden Reference** in the **Diff** tab to compare real hardware captures directly against RTL simulation.

### Cross-Capture Diff & Ghost Waveform Overlay

Pin the current capture — or load any `.sr`, `.vcd`, `.fst`, or `.ghw` file — as a **Golden Reference** in the **Diff** tab without replacing your active trace. Edgewise aligns captures by Trigger, First Edge, or Marker `A` across matching channel names or indices (even across different sample rates), renders the reference as a translucent **Ghost Overlay** behind live waveforms, flags edge skew, missing/extra edges, and level mismatches with configurable tolerance and optional per-burst resync, and runs a **Myers Protocol Diff** on decoded streams with collapsed unchanged runs, timing deltas (`Δµs`), and automatic status-regression flags (such as `ACK → NACK`).

![Cross-Capture Diff showing translucent ghost waveform overlays on I²C SCL/SDA and Myers protocol diff highlighting an ACK to NACK regression](docs/media/capture-diff.png)

### Declarative Timing Contracts & Margin Audits

Define cross-channel or single-channel **setup, hold, handshake, and pulse-width** contracts in the **Contracts** tab — with `min`/`max` bounds, edge polarity, optional qualifier gating (such as `CS ↓ → CLK ↑` while `CS` is low), and full-capture or custom marker-pair scoping. Click **Auto-Suggest** to generate contracts straight from active decoders, get automatic **quantization guardrails** when sample-rate resolution (`±1 sample`) makes a margin check marginal, and inspect min/p5/median/p95/max latency, histograms, click-to-glide violations, and live pass/fail **timing brackets** drawn directly on the waveform.

![Declarative Timing Contracts showing a failing 50 ns SPI CS-to-CLK setup bracket on the waveform, sample-rate quantization warning, margin stats, and latency histogram](docs/media/timing-contracts.png)

### Multi-Bus Pipeline Tracer

Trace end-to-end causality across an entire board in the **Pipeline** tab by chaining 2–5 stages across decoded protocols (UART bursts, I²C `S..Sr..P` transactions, SPI, CAN, 1-Wire, I²S, Parallel, WS2812), GPIO edges, and PWM duty-cycle shifts with **Strict FIFO** or **Nearest-Preceding** matching. Use **Auto-Template** to build pipelines from active analyzers, inspect per-hop and end-to-end latency percentiles (`p50`/`p95`/`p99`), surface stalled or clipped hops, and visualize **causal latency arcs** directly across channels with automatic bottleneck highlighting (`★`).

![Multi-Bus Pipeline Tracer rendering causal latency arcs across UART, I²C, SPI, and PWM with per-hop deltas, bottleneck highlighting, and complete vs stalled chains](docs/media/bus-pipeline.png)

### Non-Destructive Glitch Filter, Anomaly Hunter & Command Palette (`⌘K`)

- **Non-Destructive Glitch Filter & Pulse-Width Trigger**: Suppress narrow noise spikes (`< 2` to `< 20` samples) across every channel and decoder without modifying raw capture memory, or arm captures on pulses narrower than (`<`) or wider than (`>`) `100 ns` to `10 ms`.
- **Anomaly Hunter & Scoped Range Stats**: Automatically indexes protocol errors, I²C NACKs, CAN CRC/stuff errors, runt glitches, and clock dropouts in the **Issues** tab; view per-channel edge counts, frequency, duty cycle, and pulse widths in **Stats** scoped to any marker pair.
- **Command Palette (`⌘K`) & AI Diagnostic Reports (`⌘⇧C`)**: Jump to any analyzer, filter, theme, or export from the keyboard, or copy a structured Markdown diagnostic digest straight into bug reports, PRs, or AI debugging sessions.

![Non-destructive digital glitch filter removing 100 ns runt spikes on TX and CLK, realigning UART decoding, and clearing 17 detected issues without altering raw capture data](docs/media/glitch-filter.gif)

## CLI & HIL verification

### Standalone `edgewise` CLI

`crates/edgewise-cli` wraps `logic-core` with **zero Electron or Node.js runtime dependency** so firmware and FPGA repos can gate pull requests on hardware captures or simulation traces:

- `edgewise devices` — list connected native USB/serial analyzers and `sigrok-cli` devices.
- `edgewise capture` — headless acquisition to `.sr` or `.vcd` with triggers and sample-count verification.
- `edgewise decode` — auto-detect or explicit JSON protocol decoding to JSON/CSV (`--fail-on-error`).
- `edgewise check` — evaluate declarative timing contracts (`.edgewise/contracts.json`) with `--strict`, JUnit XML, and Markdown reports.
- `edgewise diff` — structural edge + Myers protocol diff against golden captures with JUnit/Markdown output.
- `edgewise report` — generate structured Markdown or JSON diagnostic reports.

Full flags, exit codes, and GitHub Actions examples: [docs/cli.md](docs/cli.md).

### Hardware-in-the-Loop (HIL) Bench Harness

[`hil/`](hil/README.md) pairs a **$4 Raspberry Pi Pico** running deterministic signal-generator firmware (`hil/pico-siggen/`) with an automated runner (`hil/run-hil.mjs`) that sweeps sample rates and sustained high-rate streaming across physical analyzers, asserting zero dropped samples, exact UART/I²C/SPI/PWM payloads, and strict timing contracts.

## Getting started

Download prebuilt desktop installers for macOS (Apple Silicon & Intel `.dmg`), Linux (`AppImage` / `.deb`), Windows (`.exe`), and standalone `edgewise` CLI archives from [GitHub Releases](https://github.com/mtharrison/edgewise/releases), or build from source:

```bash
npm install
npm run dev      # builds the Rust addon, then launches the app
npm test         # Rust (logic-core, edgewise-cli, edgewise-winusb) + Vitest unit tests
```

### Linux USB access

Linux only lets root open most USB devices until a udev rule (a system setting that grants device access) says otherwise. The `.deb` installs [one](build/linux/60-edgewise.rules) in releases newer than beta 4. For the AppImage, the CLI or an older `.deb`, add it once, then replug the analyzer:

```bash
curl -fsSL https://raw.githubusercontent.com/mtharrison/edgewise/main/build/linux/60-edgewise.rules | sudo tee /etc/udev/rules.d/60-edgewise.rules
sudo udevadm control --reload-rules && sudo udevadm trigger
```

### Windows code signing

Windows installers, bundled binaries (`Edgewise.exe`, `Uninstall Edgewise.exe`, `edgewise-winusb.exe`, `logic.node`), and the standalone `edgewise.exe` CLI are Authenticode code-signed with a Certum Open Source Code Signing certificate (published as **Open Source Developer Matthew Thomas Harrison**) and RFC 3161 timestamped. While the newly issued certificate builds SmartScreen reputation, Edge or Windows Defender SmartScreen may still show a "not commonly downloaded" prompt — verify the publisher name and choose **Keep → Keep anyway** (or **More info → Run anyway**).

To try a pull request without disturbing your checkout, `npm run pr 41` checks it out in a reusable worktree next to this one (`../edgewise-review`), lists what its description says still needs checking by hand, and launches it. `npm run pr clean` removes the worktree.

`node scripts/ui.mjs [check.mjs]` builds and launches the app under Playwright, runs each check script against it, and saves screenshots and GIFs to `ui-checks/`. CI and agent workflows use it to verify the running app; the script header gives the API.

Needs Rust (rustup) and Node 20+.

## Layout

- `crates/logic-core`: 64-channel digital + `f32` analog sample storage with per-chunk 32-ary summary trees, edge/burst search, signal intelligence (`analyze`), cross-capture diff (`diff`), timing contracts (`contracts`), bus pipeline tracer (`pipeline`), deterministic burst segmentation, 38 clean-room MIT native decoders (25 base + 13 stacked), `wellen` `.fst`/`.vcd`/`.ghw` loader, `.sr` (with `edgewise.json` session state) & `.vcd` I/O, and native drivers (`fx2lafw`, Saleae Logic 8, Raspberry Pi Pico, Sipeed SLogic, OLS / SUMP serial, demo generator, `sigrok-cli` fallback)
- `crates/edgewise-cli`: standalone headless `edgewise` CLI binary (`capture`, `decode`, `check`, `diff`, `report`, `devices`) with JSON/CSV/JUnit/Markdown CI outputs — see [docs/cli.md](docs/cli.md)
- `crates/edgewise-winusb`: allow-listed Windows WinUSB driver installer helper (`libwdi`) for FX2 and Saleae VID:PIDs
- `crates/logic-node`: N-API binding, copied to `native/logic.node` by `scripts/build-native.mjs`
- `resources/sigrok-host`: MIT-safe out-of-process Python `sigrokdecode` API v3 worker over NDJSON IPC for sigrok's 130+ decoders (not bundled) & stacked decoders
- `src/main`: Electron main process; owns the engine, isolated `node:vm` custom decoder/script host, and whitelisted IPC surface
- `src/renderer`: React UI; canvas waveform & analog renderer fed by per-pixel data from Rust
- `examples/scripts`: Custom JS decoder and user-triggered automation script API v1 examples — see [examples/scripts/README.md](examples/scripts/README.md)
- `hil`: Raspberry Pi Pico signal-generator firmware (`hil/pico-siggen/`) and automated HIL verification runner (`hil/run-hil.mjs`) — see [hil/README.md](hil/README.md)

## Hardware

- **FX2 (`fx2lafw`)**: Native `nusb 0.2` USB driver using WinUSB `RAW_IO` on Windows bulk IN endpoints and a dedicated USB reader thread for drop-free high-speed captures. Bare boards need no separate firmware download thanks to bundled `fx2lafw` firmware (shipped with its GPL-2.0-or-later license and source tarball). On Windows, Edgewise includes an optional, allow-listed `libwdi` WinUSB setup helper (`crates/edgewise-winusb`) available in the NSIS installer and via an in-app prompt banner.
- **Saleae Logic 8 (2nd gen, `21a9:1004`)**: Driven natively up to 25 MS/s on all 8 digital channels. Edgewise does not bundle Saleae's FX2 firmware or FPGA bitstreams (Xilinx Spartan-6 or Lattice ECP5); on first capture it asks before copying them from an installed copy of Saleae Logic 2 into the app's firmware folder. Those files remain covered by the [Saleae Software License Agreement](https://www.saleae.com/support/community-contact/license). Close Saleae Logic 2 while capturing.
- **Raspberry Pi Pico**: Native USB CDC serial drivers (MPL-2.0 `serialport`) for both `sigrok-pico` and `gusmanb/logicanalyzer` V6.0+ firmware.
- **OLS / SUMP Serial (OpenBench Logic Sniffer, JTAGulator, Bus Pirate & clones)**: Clean-room MIT native serial driver (`serialport`, no `sigrok-cli` required). Dedicated OpenBench Logic Sniffer boards (`04d8:fc92`) auto-detect with zero clicks; for generic USB-serial boards (JTAGulator, Bus Pirate, clones), pick **Connect serial / SUMP device…** inside the Device dropdown (or run `edgewise capture --device sump:<port>[@<baud>]` in the CLI) with Auto baud (`115200 → 921600`) and pair-once auto-reconnect by USB serial number — Edgewise never blind-probes unpaired serial ports.
- **Sipeed SLogic**: Native `nusb` driver for **SLogic Combo 8** (up to 160 MS/s) and **SLogic16U3** (up to 800 MS/s over USB 3.0) with configurable `0.0–6.0 V` voltage threshold DAC across the UI and CLI.
- **`sigrok-cli` fallback**: With [sigrok-cli](https://sigrok.org/wiki/Downloads) installed, Edgewise also lists and captures from sigrok-supported analyzers (DSLogic, Kingst, and more). FX2 boards are offered both natively and via `sigrok-cli` so the two paths can be compared.

## Code Signing

macOS builds are signed and notarized. Windows builds are Authenticode code-signed (Certum Open Source); see [Windows code signing](#windows-code-signing).

## License

MIT

Edgewise is an independent project. It is not affiliated with, sponsored by or endorsed by Saleae, Inc. "Saleae" and "Logic" are trademarks of Saleae, Inc., used here only to identify compatible hardware and software.
