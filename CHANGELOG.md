# Changelog

## v1.0.0-beta.12 — JTAGulator macOS HUPCL Fix, Triggered SUMP Capture & Built-In Diagnostics

Fixes the macOS/Unix `HUPCL` DTR-reset blackout on JTAGulator and other FTDI/Propeller OLS/SUMP boards, adds SUMP readiness retry and triggered SUMP re-arm captures, fixes UI error-hygiene gaps, and ships enriched `⌘⇧C` diagnostics with a raw hardware trace ring buffer and a PII-safe GitHub issue reporting flow (refs `#245`).

### OLS/SUMP Serial Hardware & Capture Engine (#252, refs #245)
- **Unix `HUPCL` DTR-Reset Fix (`crates/logic-core/src/devices/sump.rs`)**: Explicitly clears `libc::HUPCL` via `open_native()` + `tcgetattr`/`tcsetattr(TCSANOW)` (matching `libserialport`, gated behind Unix `feature = "hardware"` so `logic-wasm` stays clean) and verifies readback — preventing the `DTR#` deassertion pulse on `close()` that hard-reset JTAGulator into a ~2.6 s Propeller reboot blackout after every probe or capture. Also fixes `sump::open()`'s uncached fallback to probe with Auto baud (`115200` → `921600`).
- **SUMP `CMD_ID` Readiness Retry & Clear Timeout Diagnostics**: Polls `5×0x00` + `0x02` (`CMD_ID`) in a stoppable retry loop (`wait_for_sump_ready()`, up to ~3.5 s with live progress status on retry) before transmitting capture commands in `libsigrok` order (`0xC0..C2` → `0x80` → `0x81` → `0x82` → `0x01`), adds probe retries during explicit serial connection, and distinguishes readiness failures from post-`CMD_RUN` zero-byte timeouts.
- **Triggered SUMP Captures & Unmet-Trigger Surfacing**: Added `Driver::set_trigger_armed(bool)` so armed SUMP captures re-arm in a loop reusing the already-open serial port (zero reopen/`HUPCL` churn) until the trigger fires or capture is stopped, while keeping unarmed SUMP captures single-shot. When a triggered capture completes without firing (`0` samples, not manually stopped), `Engine::start()` now surfaces `"Trigger did not fire before capture ended"` in Desktop and CLI.
- **Raw Hardware Trace Ring Buffer & `EDGEWISE_SERIAL_LOG=1`**: Added a bounded (`96`-entry), monotonic, always-on in-memory hardware trace ring buffer (`Engine.hardwareTrace()`, stubbed `[]` in WASM) recording `OPEN`, `CLOSE`, `TX`, `RX`, `TIMEOUT`, `ERR`, `ACQ_START`, and `ACQ_END` with bounded hex previews (`<= 32 B` TX, `<= 16 B` RX; never bulk capture buffers), plus opt-in live stderr mirroring when `EDGEWISE_SERIAL_LOG=1` is set.

### UI Error Hygiene, Enriched Diagnostics & PII-Safe GitHub Issue Reporting (#252, refs #245)
- **UI Error & Capture Hygiene**: Reset `lastState` in `startCapture()` so consecutive fast errors never swallow error toasts; persistently display `status.message` in `StatusBar` for errors and unmet-trigger notices alongside a compact **"Report issue…"** button; and guard `Space` against `e.repeat` so holding Space does not immediately cancel a capture.
- **Enriched `⌘⇧C` Local Diagnostics**: Unblocked **Copy Diagnostic Report** (`⌘⇧C`) when `status.samples === 0` in Desktop mode so failing connections/captures can always be diagnosed with full environment metadata, device/serial state, paired serial issues, capture/trigger configuration, live engine status, raw `hardwareTrace()`, and optional signal/decoder analysis.
- **PII-Safe "Report Issue on GitHub" Flow (`IssueReportModal`)**: Accessible from `StatusBar`, `SerialConnectPopover` (probe errors & paired serial issues), Command Palette, and `Help → Report Issue with Debug Log…`, with a clear privacy banner, live sanitized preview, **Copy Log**, **Save Log (.txt)…**, and **Copy Log & Open GitHub Issue**. Strictly omits captured waveforms, decoded protocol payloads, and custom channel names; scrubs home paths, emails, `user@host`, IPv4/MAC addresses, USB serial numbers, and serial port suffixes / personal `/dev/cu.*` names across all fields and trace lines; allow-lists `openExternalUrl` strictly to `https://github.com/mtharrison/edgewise/...`; and pre-fills `.github/ISSUE_TEMPLATE/bug.yml` fields within a `<= 6000` char URL cap.

## v1.0.0-beta.11 — Native OLS/SUMP Serial Driver & Smooth Serial Device Discovery

Adds first-class, zero-dependency, clean-room MIT native support for **OpenBench Logic Sniffer (OLS) / SUMP-compatible serial logic analyzers** (including **JTAGulator** in Logic Analyzer / `PropSUMP` mode, OpenBench Logic Sniffer, Bus Pirate SUMP mode, and generic SUMP clones), zero-click OLS auto-detection, pair-once USB serial auto-reconnect, and Device menu serial discovery across Desktop and CLI (refs `#245`).

### Native OLS/SUMP Serial Logic Analyzer Support
- **Clean-Room MIT OLS/SUMP Rust Driver, N-API, CLI & Connect Serial Device UI (#247, refs #245)**:
  - **Native Rust Driver (`crates/logic-core/src/devices/sump.rs`)**: Built on `serialport` with zero GPL / `sigrok-cli` dependencies. Never blind-probes arbitrary unpaired FTDI/CP210x/CH340 serial adapters during background scans, preserves DTR/RTS on open (`preserve_dtr_on_open()`) so Parallax Propeller / FTDI boards like JTAGulator are not reset out of SUMP mode, protects active ports via `ActivePortGuard`, and filters macOS `/dev/tty.*` duplicates in favor of `/dev/cu.*`. Implements the full OLS/SUMP wire protocol: 5× `0x00` reset, `0x02` ID handshake (`1ALS` / `1SLO`), `0x04` TLV metadata parsing with generic SUMP fallback, 100 MHz clock divider (`0x80`), channel-group disable flags (`0x82`), read/delay counts (`0x81`), stage-0 immediate trigger setup (`0xC0..C2`), newest-first sample order reversal, 24-channel 3→4 byte LE packing, clean single-shot completion, and cancellation via 5× `0x00`.
  - **Electron IPC, UI, CLI & Docs**: Exposed `listSerialPorts`, async `connectSerialDevice`, and `disconnectSerialDevice` over N-API / Electron IPC (with read-only web viewer stubs), added hardware `maxSamples` duration capping (e.g. `853.3 µs · 1,024 max` on JTAGulator at 1.2 MS/s), added `--device sump:<port>[@<baud>]` capture support in `edgewise-cli`, and updated `openspec/specs/devices/spec.md`, `README.md`, `docs/cli.md`, `docs/pulseview-alternative.md`, and all three website locales (`site/`, `site/zh-hans/`, `site/zh-hant/`).
- **Smooth Serial Discovery: Zero-Click OLS Auto-Detect, Pair-Once Auto-Reconnect & Auto Baud (#248, refs #245)**:
  - **Zero-click dedicated OLS auto-detect (`04d8:fc92`)**: Automatically detects and probes OpenBench Logic Sniffer hardware during device scans with auto baud (`115200` → `921600`), cached per port/identity and respecting `ActivePortGuard` and Disconnect suppression, while still never blind-probing unpaired generic USB-serial chips.
  - **Pair once, auto-reconnect forever (by USB serial number)**: Added `setPairedSerialDevices` and `listPairedSerialIssues` across Rust/N-API/IPC to persist paired USB analyzers in `localStorage` and passively reconnect across OS port renames (`/dev/cu.*` / `COMx`), with **Disconnect**, **Forget**, and **Retry** actions plus an actionable TopBar banner (`PairedSerialIssueBanner`) when a plugged-in paired board is busy or not yet in SUMP mode.
  - **Device menu trigger, Auto baud & live `New` port badge**: Moved serial discovery cleanly into the Device dropdown (`<optgroup label="Serial / SUMP">`, removing the separate TopBar Plug icon), defaulted baud rate to **Auto (115200 → 921600)** with manual overrides, filtered Bluetooth / macOS debug-console / legacy Linux `/dev/ttyS*` clutter (`isUsb` USB-first sorting), and added live 1.5 s polling while the popover is open to highlight newly plugged-in cables with a **`New`** badge.

### Website, SEO & Repository Maintenance
- **Issue Chooser Cleanup (#246)**: Removed the dead GitHub Discussions contact link from `.github/ISSUE_TEMPLATE/config.yml` while keeping `blank_issues_enabled: false`, and updated `openspec/specs/dev-workflow/spec.md` accordingly.
- **Website SEO Metadata, WebSite Schema & Web Viewer Indexing (#244)**: Kept `WebSite` JSON-LD strictly on the root homepage (`https://edgewiselogic.dev/`), tightened `<meta name="description">` lengths across all locales and `/viewer/`, added canonical/OpenGraph/Twitter/icon metadata to `src/web/index.html` (zero telemetry), and added `/viewer/` to `site/sitemap.xml`.
- **Cookieless Cloudflare Analytics & Click Metrics (#243)**: Added cookieless Cloudflare Web Analytics and privacy-preserving download/CTA click metrics (`site/analytics.js` + `workers/site-metrics/`) to the `edgewiselogic.dev` marketing pages while keeping the in-browser WASM Web Viewer (`/viewer/`) completely telemetry-free.

## v1.0.0-beta.10 — 14 New Clean-Room MIT Rust Decoders & Zero-GPL Web Custom JS Plugins

Expands Edgewise's built-in clean-room MIT Rust decoder library from **24 → 38 decoders (25 base + 13 stacked)** across Desktop, standalone CLI, and WASM Web Viewer, and introduces a **100% MIT, zero-GPL Custom JS decoder Web Worker runtime** in `/viewer/` (closes `#220`).

### 14 New Clean-Room MIT Rust Protocol Decoders
- **SWD, LIN & MDIO Decoders (#240)**:
  - **SWD (`swd`)**: ARM ADIv5 Serial Wire Debug (`SWCLK`, `SWDIO`, configurable 1–4 turnaround cycles) with line reset (`>=50` cycles), `JTAG→SWD` (`0xE79E`)/`SWD→JTAG`/Dormant switches, DP/AP request parity/stop/park checks, ACK (`OK`/`WAIT`/`FAULT`/`NO REPLY`), 32-bit RDATA/WDATA + even parity, stateful `SELECT`/`CTRL/STAT.ORUNDETECT` tracking, and DP/MEM-AP register naming. Verified on 28/28 `sigrok-dumps` SWD captures.
  - **LIN (`lin`)**: LIN 1.x/2.x / ISO 17987 with Sync Break, `0x55` auto-baud or fixed baud, 6-bit ID + P0/P1 PID parity, 0–8 data bytes, Classic (1.x) & Enhanced (2.x) carry-around checksums, and diagnostic frames (`0x3C`/`0x3D`). Verified on 5/5 `sigrok-dumps` LIN captures.
  - **MDIO (`mdio`)**: IEEE Std 802.3 Clause 22 (`ST=01`, PHYAD/REGAD, MII register names) & Clause 45 (`ST=00`, Address/Write/Read/Post-Read-Inc, MMD device names & stateful per-`(PRTAD,DEVAD)` address tracking) with optional or strict 32-bit preamble. Verified on 6/6 `sigrok-dumps` MDIO captures.
- **Modbus RTU, SD Card (SPI & SD Bus) & DMX512 Decoders (#238)**:
  - **Modbus RTU (`modbus_rtu`)**: Half-duplex RS-485 or dual-channel RX/TX with configurable baud/parity/stop bits/inversion, 3.5-char inter-frame gap delimiter, Slave/Broadcast, FC01–FC2B, Exception responses, and CRC-16/Modbus (`0xA001`) validation. Verified on 7/7 `sigrok-dumps` captures (520/520 frames CRC-16 OK).
  - **SD Card SPI Mode (`sdcard_spi`)**: Native-to-native stacked decoder on `spi` supporting 6-byte CMD/ACMD tokens (`CMD0`/`8`/`17`/`24`/`55`/`ACMD41` etc.), CRC-7, R1/R1b/R2/R3/R7 responses, `0xFE`/`0xFC`/`0xFD` data tokens, dynamic `CMD16` & register block sizes, CRC-16-CCITT, data response tokens, and consolidated busy spans. Verified on 6/6 `sigrok-dumps` captures.
  - **SD Card SD Bus Mode (`sdcard_sd`)**: Native `CLK`/`CMD` + optional 1-bit/4-bit `DAT0`–`DAT3` decoding 48-bit CMD/responses, 136-bit R2 CID/CSD, CRC-7 & per-line CRC-16-CCITT, ACMD6 bus-width tracking, and `DAT0` busy spans. Verified on 14/14 `sigrok-dumps` captures (incl. 627M-sample traces).
  - **DMX512 (`dmx512`)**: ANSI E1.11 DMX512-A at 250 kbaud 8N2 (configurable & invertible) with Break, MAB, Start Code (`0x00` Dimmer, `0xCC` RDM, etc.), Slots 1–512, and framing error detection. Verified across 14 runs / 5 DMX interfaces.
- **IR (NEC / RC-5 / RC-6), PS/2, Wiegand & 7-Segment Decoders (#239)**:
  - **IR NEC (`ir_nec`)**, **IR RC-5 / RC-5X (`ir_rc5`)**, and **IR RC-6 (`ir_rc6`)**: Configurable polarity pulse-distance NEC (standard 8-bit, extended 16-bit & repeats), 889 µs Manchester RC-5/RC-5X with glitch recovery, and RC-6 Mode 0 & Mode 6A (short 7-bit & long 15-bit customer codes). Verified on 17/17 `sigrok-dumps` IR captures.
  - **PS/2 (`ps2`)**: IBM PS/2 11-bit frames with odd parity & stop-bit verification, host inhibit, Host-to-Device RTS + ACK/NACK, and keyboard Set 2 Make/Break (`0xF0`) & Extended (`0xE0`) key annotations. Verified on 2/2 `sigrok-dumps` captures.
  - **Wiegand (`wiegand`)**: Configurable-polarity D0/D1 pulse capture with collision detection, 26-bit H10301 & 34-bit even/odd parity + Facility Code / Card Number, and generic N-bit hex fallback. Verified on `sigrok-dumps` capture.
  - **7-Segment Display (`seven_segment`)**: Channels A–G + optional DP, common-cathode/common-anode polarity, min-stable filter, `0`–`9`/`A`–`F`/`-`/blank/DP suffix, and raw hex fallback. Verified on 5/5 `sigrok-dumps` captures.
- **Timing / Edge Counter / Jitter Decoder (#236)**:
  - **Timing (`timing`)**: Single-channel period/frequency (`Delta / Freq`), cumulative `Edge Count`, dual-channel `A→B` edge-to-edge skew, exact `u128` moving-window or all-time cycle-to-cycle & peak-to-peak `Jitter` statistics, and configurable `jitterWarnPct` outlier warnings. Verified on 4 `sigrok-dumps` captures.

### Zero-GPL Browser Strategy & Web Viewer Custom JS Runner
- **100% MIT Custom JS Decoder Web Worker & WASM External Bridge (#237)**: Exposed `WasmEngine` external decoder APIs (`addExternalDecoder`, `updateExternalDecoder`, `setExternalDecoderBusy`, `setExternalAnnotations`, `setExternalFrames`, `extractTransitions`) and added a lazy-loaded, locked-down Web Worker Custom JS Decoder API v1 runner in `/viewer/` (**0 KB** eager initial load, preemptive timeout termination, 4 built-in clean-room MIT starter templates, and **zero GPL / Pyodide dependencies**). Documented the zero-GPL two-tier MIT architecture in `docs/browser-niche-decoders.md`.

### Documentation & Website
- **Protocol Decoder Table & Zero-GPL Docs Update (#241, closes #220)**: Updated `README.md`, `docs/pulseview-alternative.md`, and all three website locales (`site/`, `site/zh-hans/`, `site/zh-hant/`) to **38 built-in clean-room MIT Rust decoders (25 base + 13 stacked)**, added all 14 new decoders and a `Custom JS (MIT)` filter pill, cleaned promoted protocols from external Sigrok Python example rows, and documented the zero-GPL MIT Custom JS strategy across Desktop and `/viewer/`.

## v1.0.0-beta.9 — Linux Saleae Logic 2.4.51+ AppImage Import Fix

### Hardware & Linux Fixes
- **Saleae Logic 2.4.51+ AppImage Firmware Extraction (#231)**: Fixed Linux Saleae Logic 8 firmware import failing on Logic 2.4.51+ AppImages, which package `libgraph_server_shared.so` under `usr/lib/logic/resources/linux-{x64,arm64}/` rather than `resources/linux*/`. Now tries `usr/lib/*/resources/linux*/libgraph_server_shared.so` and legacy `resources/linux*/libgraph_server_shared.so` before falling back to full `--appimage-extract` plus bounded recursive search, clears nested AppImage environment variables (`APPIMAGE`, `APPDIR`, `ARGV0`, `OWD`), adds `usr/lib/logic/resources/...` to running AppImage mount (`/tmp/.mount_Logic*`) and executable discovery, sorts AppImage versions numerically while ignoring unrelated `Logical-*.AppImage` files, and keeps the **Locate Logic 2…** picker available if auto-discovery hits an error.

### Documentation & Website
- **Signed Windows Build Docs (#230)**: Updated `README.md`, `docs/pulseview-alternative.md`, and all three website locales (`site/`, `site/zh-hans/`, `site/zh-hant/`) to reflect Authenticode-signed Windows installers, bundled binaries, and standalone CLI via Certum Open Source / SimplySign.

## v1.0.0-beta.8 — Signed Windows Installers & Full Protocol Decoder Table

### Packaging & Release Engineering
- **Windows Code Signing via Certum SimplySign (#189, closes #169)**: Wired `scripts/sign-windows.cjs` (`Le-Syl21/ssign` v0.1.13, SHA-256 verified) into `.github/workflows/release.yml` to Authenticode-sign and RFC 3161 timestamp `Edgewise.exe`, `Uninstall Edgewise.exe`, `edgewise-winusb.exe`, `logic.node`, the NSIS installer, and the standalone `edgewise.exe` CLI, with automated `Get-AuthenticodeSignature` verification on Windows release builds.

### Documentation & Website
- **Full Protocol Decoder Table (#228)**: Added a comprehensive 30-row protocol decoder table comparing built-in Rust (MIT), external Sigrok Python, and custom JS decoders to `README.md`, `docs/pulseview-alternative.md`, and the website (`site/`, `site/zh-hans/`, `site/zh-hant/`) with interactive filter pills, and updated all decoder counts to 24 built-in Rust decoders (12 base + 12 stacked).

## v1.0.0-beta.7 — 76/76 Native Rust Auto-Detect & Decode Parity (Zero Python)

Achieves **100% native clean-room MIT Rust parity** across all 76 `.sr` captures / 77 decoder runs in `sigrok-dumps-0.1.0` — no Python or `libsigrokdecode` required — plus native multi-level stacked decoding across the desktop app, CLI, and WASM web viewer.

### Native Stacked Decoder Infrastructure & Sample-Rate Override
- **Native-to-Native Stacked Decoders (#222)**: Extended `logic-core`, `logic-wasm`, `edgewise-cli`, and the renderer UI to chain native Rust decoders 2 and 3 levels deep (e.g. `i2c -> i2cfilter -> edid`, `usb_signalling -> usb_packet -> usb_request`) with topological scheduling, `ProtocolFrame` cascading, cycle/protocol validation, `.sr` session round-trip, and a centralized `NATIVE_DECODER_CATALOG`.
- **Sample-Rate Override (#222)**: Added `setCaptureSamplerate` and an inline `SamplerateOverrideChip` for web viewer captures and `.sr` files omitting `samplerate` metadata.

### 15 New Clean-Room MIT Rust Protocol Decoders
- **10 Small & Medium Stacked Decoders (#223)**: Added `i2cfilter` (7-bit address/direction filter for 3-level chains), `jtag_stm32` (STM32F10x / ARM CoreSight ADIv5 IR, IDCODE & DPACC/APACC/ABORT), `rtc8564` (Epson RTC-8564JE/NB), `mlx90614` (Melexis IR thermometer with °C/K conversion & CRC-8 PEC), `mxc6225xu` (MEMSIC thermal accelerometer), `nunchuk` (Wii Nunchuk stick, accel & buttons), `pan1321` (Panasonic Bluetooth SPP AT commands), `adns5020` (Avago ADNS-5020/2051 optical mouse sensor), `spiflash` (JEDEC SPI NOR Flash incl. MX25L1605D), and `edid` (VESA E-EDID 1.3/1.4 parser with PNP vendor lookup & checksum validation).
- **USB LS/FS 3-Layer Stack (#224)**: Added `usb_signalling` (differential `J`/`K`/`SE0`/`SE1`, `SOP`/`EOP`/`RESET`/`KEEP-ALIVE`, DPLL clock recovery, NRZI & bit-unstuffing), `usb_packet` (SYNC, PID complement, CRC5/CRC16 & payload grouping), and `usb_request` (control transfer state machine, USB 2.0 Chapter 9 standard requests, HID 1.11 class requests, and descriptor decoding including UTF-16LE strings & HID reports).
- **JTAG & DCF77 Base Decoders (#225)**: Added IEEE Std 1149.1 `jtag` (16-state TAP FSM, async `TRST#`, optional `SRST#`, arbitrary-width IR/DR shifting, and stacked `jtag_stm32` output) and PTB `dcf77` (summary-tree pulse-width demodulation, BCD calendar decoding & P1/P2/P3 parity verification — decoding 1.8B-sample captures in ~1.2–2.0 s).

### Native Auto-Detection & Verification Parity
- **76/76 Physical & Named Auto-Detect Parity (#221, #226)**:
  - Fixed `auto_detect` across all 52 originally-native captures (`i2c`, `i2s`, `spi` with/without CS, `uart` incl. `7E1`/`7O1`/`8E1`/`8O1` and startup-noise recovery, `1-Wire`, and `WS2812` false-positive suppression) (#221).
  - Added `detect_jtag()` (burst-start `TCK`/`RTCK` causality, TAP FSM scoring, `CAPTURE-IR` `..01` check), `detect_dcf77()` (summary-tree 1 Hz bimodal pulse & 2 s minute-gap detection), and `detect_usb()` (LS/FS CRC-verified alongside concurrent SPI) (#226).
  - Added backwards-compatible `auto_detect_with_names()` for soft probe-name tie-breaking strictly on electrically symmetric lines (`MOSI`/`MISO`, `RX`/`TX`, `TDI`/`TDO`, `DP`/`DM`, 0-lag `TCK`/`RTCK`) without overriding physical signal verification (e.g. swapped `sda`/`scl` labels) (#226).
  - Added stacked protocol fingerprinting (`suggestedStacks` / `SuggestedStack`) for `edid`, `nunchuk`, `mlx90614`, `rtc8564`, `mxc6225xu`, `spiflash`, `pan1321`, `jtag_stm32`, `usb_packet`/`usb_request`, and `adns5020` (#226).
  - Fixed duplicate `JTAG-DP/JTAG-DP` IDCODE string in `jtag_stm32` to `JTAG-DP/Rev 0x{version:X}` (#226).
  - Added `--native-only` mode to `scripts/verify-sigrok-dumps.mjs` verifying **77/77 native decode targets** and **76/76 physical & named auto-detect captures (0 false positives)** with zero Python (#226).

## v1.0.0-beta.6 — Web Viewer, Drag-and-Drop, CSV Import & Full Sigrok Parity

### Protocol Decoders & Sigrok Parity
- **Sigrok Python Host Full Parity (#211)**: Achieved 77/77 verbatim annotation parity (`11,640,039` annotations, `0` crashes, `0` truncations, `0` diffs) against `sigrok-cli` 0.7.2 / `libsigrokdecode` 0.5.3 across `sigrok-dumps-0.1.0`. Fixed `wait()` semantics (`skip: 0`, negative `skip`, level/no-edge conditions, first-char operator parsing), raw `(ss, es)` span preservation (with crisp 2 px tick rendering for zero-width annotations), `annotation_rows` fallbacks, pre-`start()` `SRD_CONF_SAMPLERATE` metadata, unassigned optional channels (`0xff`), option coercion, and `OUTPUT_PYTHON` rich-type serialization. Added `*Json` N-API bridge methods with token-checked `try/finally` busy cleanup, raised transition/annotation/Python-output caps (with explicit truncation propagation), raised the default decode timeout to 120 s, and added `scripts/verify-sigrok-dumps.mjs`.
- **Native I²C, I²S, SPI & UART Decoder Parity (#210)**: Brought all 52 native-covered `sigrok-dumps-0.1.0` captures to passing parity and 32/32 stacked `ProtocolFrame` runs to verbatim equality. Fixed I²C spurious leading `STOP`, 8th-edge byte/frame emission, and EOF clamping; added I²S `ProtocolFrame` output, `bits: 0` auto slot-width detection, and Philips word alignment; fixed SPI final bit-width estimation, `BITS`/`TRANSFER` frames, and CS-coincident clock edges; added UART dual-channel `tx` decoding, EOF byte handling, dual parity+framing errors, `BREAK`/`STOPBIT` emission, `Zero`/`One`/`Ignore` parity modes, and sigrok-compatible bit sampling points; hardened `decoders::query()` for zero-width and overlapping annotations.

### Capture Loading & CLI
- **`.sr` Streaming Loader & CLI Decode Parity (#209)**: Streamed `.sr` zip logic entries in `unitsize`-aligned 4 MiB chunks (cutting `dcf77_1800s.sr` peak RAM from ~3.8 GB to ~1.99 GB), clamped channel counts to `unitsize * 8`, validated `.sr` format `version` (`1`/`2`), and fell back to the first `[device ...]` section. Added `--samplerate <RATE>` override and missing-rate warnings to `edgewise decode`, probe-name / `D<n>` / index resolution in `--config` JSON across `decode`, `report`, and `diff`, and explicit exit-code-2 validation for out-of-range channel indices (76/76 `sigrok-dumps-0.1.0` archives load cleanly).
- **CSV Capture Import (#197)**: Added `.csv` import to both the desktop open dialog and the web viewer (Saleae Logic 2 transition-based ZOH, sigrok/PulseView uniform, DSView uniform, and analog oscilloscope midpoint-thresholded tracks).

### Desktop App & Web Viewer
- **Read-Only WASM Web Viewer (#197, #198)**: Added a 100%-local browser viewer at `edgewiselogic.dev/viewer/` compiled via `crates/logic-wasm` (no uploads), with the built-in 400k-sample mixed-signal demo, all 9 native Rust decoders, Auto-Detect, glide-zoom, measurements, markers, diff, contracts, and pipeline views, plus horizontal swipe-back navigation guards while scrubbing.
- **Drag-and-Drop Capture Opening (#200)**: Enabled OS file drag-and-drop onto the desktop window for `.sr`, `.csv`, `.fst`, `.vcd`, and `.ghw` captures with a visual drop overlay, multi-file selection of the first supported capture, unsupported-extension rejection that preserves the open capture, a `will-navigate` guard, and safe coexistence with gutter track reordering.

### Docs & Website
- **60 fps Hero Motion Clip & Site Updates (#196, #197, #201)**: Replaced the static hero screenshot on `edgewiselogic.dev` and `README.md` with a looping 60 fps glide-zoom clip (Pause/Play control and `prefers-reduced-motion` fallback), added a "Will this work with my board?" section and local-only callout, and split the GitHub Pages workflow into separate `build` and `deploy` jobs to prevent artifact races.
- **Chinese Site Localization (#212)**: Added Traditional (`zh-Hant`) and Simplified (`zh-Hans`) Chinese pages for `edgewiselogic.dev` and `pulseview-alternative.html` with mutual `hreflang` alternates, a 3-way `EN | 繁體 | 简体` switcher, localized OS-detected download labels, updated `sitemap.xml`, and recursive `stamp-site.mjs` version stamping.

## v1.0.0-beta.5 — Linux Packaging & Simulation Hardening

### Linux
- **AppImage Opens Without `libfuse2` (#188)**: Switched to the `1.0.3` AppImage launcher with FUSE built in so the Linux AppImage opens cleanly on Ubuntu 22.04, 24.04, and 26.04 desktops without installing `libfuse2`.
- **Out-of-the-Box USB Permissions (#181, #185 / #190)**: The `.deb` package installs `60-edgewise.rules` (covering FX2, Saleae Logic 8, Sipeed SLogic, and Raspberry Pi Pico analyzers) and reloads/triggers `udevadm` in its post-install hook so connected boards work immediately. AppImage builds bundle the same rules file and show a one-click **Grant USB access** banner (`pkexec` over stdin, offline) whenever opening a board fails with `Permission denied`.

### Reliability
- **Damaged Simulation Files (#183)**: Pre-validates FST section sizes and catches parser panics so damaged `.fst`, `.vcd`, and `.ghw` files show a clean error instead of crashing or clearing the current capture; strips Electron's IPC wrapper prefix from engine error notifications.

### Docs & Website
- **Signing, Decoder & Site Cleanup (#181, #182)**: Aligned README, site, and release notes with current Windows signing and sigrok Python decoder setup, and removed the Google Ads tag and cookie banner from `edgewiselogic.dev`.

## v1.0.0-beta.4 — Windows Installer Stall Fix

### Windows
- **Installer No Longer Waits on USB Drivers (#179)**: With "Install WinUSB drivers" ticked, the installer could appear stuck at around 90% while nine driver packages were set up. Driver setup now continues in the background after the installer finishes, starting with any board that is already plugged in.
- **Overlapping Driver Installs (#179)**: Using "Install USB driver" in the app while background setup is still running now waits its turn instead of failing.

### Docs & Website
- **Site Version & Search Results (#177, #178)**: The website's version now updates after each release, and its title, description and icons are set up for Google search results. The app itself is unaffected.

## v1.0.0-beta.3 — SPI Auto-Detect & Windows Installer Fixes

### Protocol Detection
- **SPI Without Chip Select (#170 / #173)**: Auto-detect now recognises an SPI clock and data line captured without a chip select, instead of reporting them as two UARTs. UART detection also rejects clock-like signals more strictly.

### Windows
- **Installer Naming (#169 / #171)**: Windows Security, the installer and uninstaller, and shortcuts now identify the app as **Edgewise** rather than showing the repository tagline.
- **No Console Pop-Up (#171)**: The WinUSB driver helper now runs hidden during installation and in-app driver setup.
- **Code-Signing Support (#171)**: The release workflow can now sign Windows binaries once signing credentials are configured.

### Docs & Website
- **Code Signing Attribution (#172)**: Added the SignPath Foundation notice to the README, website, and release notes.
- **Cookie Consent & Ads Measurement (#174, #175)**: Added Google Ads conversion tracking to `edgewiselogic.dev`, loaded only after the visitor accepts cookies. The app itself is unaffected.

## v1.0.0-beta.2 — Linux Saleae Fix, FX2 Overrun Retry & Zero-Copy Trigger

### Hardware & Capture Reliability
- **Linux Saleae Logic 2 Firmware Discovery & AppImage Import (#166)**: Expanded Linux auto-discovery to detect running AppImage mounts (`/tmp/.mount_Logic*`), `.AppImage` files in common directories, `PATH` binaries, `.desktop` launcher entries, and additional install paths, extracting `libgraph_server_shared.so` via `--appimage-extract` without requiring FUSE; added a **Locate Logic 2…** file picker fallback when auto-discovery misses.
- **FX2 Overrun Lower-Rate Retry (#72 / #165)**: When an FX2 board stops sending mid-capture, Edgewise now keeps the partial capture visible and shows an alert banner offering **Retry at `<next lower rate>`** (e.g. `Retry at 16 MHz` after `24 MHz`) using the same duration, triggers, and decoders.
- **Zero-Copy Pre-Trigger Hand-Over (#93)**: Kept the pre-trigger ring as ready-built capture chunks handed directly to the capture on trigger without copying, keeping single-block USB handling latency bounded even for large pre-trigger buffers.

### Dependencies & Docs
- **Toolchain & Dependency Updates (#94, #102, #156)**: Upgraded Electron 45, Vite 8, Vitest 5.1, TypeScript 7.1, `napi` 3, `zip` 9, `parking_lot` 0.13, `thiserror` 2, and GitHub Actions workflows.
- **Documentation & Landing Page (#157–#163)**: Added the `edgewiselogic.dev` landing & PulseView comparison site with OS auto-detection for downloads and refreshed README metadata.

## v1.0.0-beta.1 — Past Alpha (Beta) Release

Major beta release completing all 20 Past Alpha milestone issues (#115–#134):

### Hardware Reliability & Native Drivers
- **FX2 High-Speed Capture Reliability (#115)**: Upgraded `nusb` to 0.2.9 for WinUSB `RAW_IO` on Windows bulk IN endpoints, decoupled USB polling onto a dedicated `fx2-usb-reader` thread with recycled-buffer resubmission over a bounded `sync_channel(64)`, and tuned 512-byte-aligned transfer sizing.
- **Automated Windows WinUSB Setup (#116)**: Added standalone `crates/edgewise-winusb` (`libwdi`) helper strictly allow-listed to Edgewise's 9 supported FX2 + Saleae VID:PIDs, opt-in NSIS installer checkbox, UAC elevation flow, and in-app prompt banner with automatic rescan.
- **Native Raspberry Pi Pico Drivers (#117)**: Added USB CDC serial drivers for `sigrok-pico` and `gusmanb/logicanalyzer` V6.0+ via MPL-2.0 `serialport` v4 with probe caching, `ActivePortGuard`, RLE/binary unpacking, and clean disconnect handling.
- **Native Sipeed SLogic Support (#118)**: Added native `nusb` driver for SLogic Combo 8 (up to 160 MHz) and SLogic16U3 (up to 800 MHz USB 3.0 / capped USB 2.0) with configurable 0.0–6.0 V threshold DAC across engine, CLI, and UI.

### UI Shell, Ergonomics & Packet Inspection
- **Restrained Chrome & Light/Dark/System Themes (#119)**: Refined matte UI chrome, deduplicated StatusBar with subtle `Done` checkmark, and added tokenized Dark, Light, and System appearance themes with WCAG-AA canvas adaptation.
- **Decoded Legibility & Auto-Scaled Ruler (#120)**: Rendered unquoted ASCII decoded values (`H`, `i`, `SP`), enlarged `12.5px` monospace pill typography, and auto-scaled engineering ruler ticks (`ms` / `s`).
- **Overview Strip Indicators (#121)**: Displayed color-coded Trigger (`T`), measurement markers (`A`/`B`), and Bookmark diamonds on the overview strip with centered hover tooltips and resize sync.
- **Unified Multi-Marker System (#122)**: Unified Markers & Bookmarks into a single scalable 6-tab Inspector view supporting 2+ markers, inline rename, custom Scope pair selection (`B → D`), and consecutive pairwise deltas.
- **Decoder Row Ordering & Placement (#123)**: Added `Above signals` / `Below signals` placement, `Bottom-up` channel order, free gutter drag-reordering, and reload persistence.
- **Box/Marquee Zoom & Keyboard Paging (#124)**: Added `Shift`/right-drag cyan marquee zoom with live `Δt` / frequency HUD, `PageUp`/`PageDown` and `Shift+Arrow` paging, `T` trigger glide, and Command Palette entries.
- **Configurable Burst Segmentation & Packet Inspector (#125)**: Added deterministic Rust packet segmentation (`Auto`, `Idle gap`, and `Delimiter` modes), `Segment N of M` navigation (`{` / `}`), and synchronized Wireshark-style Hex+ASCII / decoded fields inspector.

### Session Persistence, Decoders & Scripting
- **MIT-Safe Sigrok Python Decoder Host (#126)**: Added out-of-process Python `sigrokdecode` API v3 worker over NDJSON IPC with 64-channel `<QQ`/`BigInt` transitions, preemptive cancellation, and isolated optional GPL decoder aggregation (zero GPL code linked into MIT `crates/logic-core`).
- **Stacked Protocol Decoders (#127)**: Added `OUTPUT_PYTHON`-compatible frame chaining across native Rust (`i2c`, `spi`, `uart`, `onewire_link`, `can`) and isolated Python decoders with topological cascade ordering and indented gutter grouping.
- **Backward-Compatible `.sr` Session State (#128)**: Embedded optional versioned `edgewise.json` workspace state inside standard sigrok v2 `.sr` archives with secret/path scrubbing and plain PulseView/`sigrok-cli` compatibility.
- **Custom Decoder & Scripts API v1 (#129)**: Added live-reload custom protocol decoders and user-triggered scripts executed inside an isolated blank `node:vm` realm with JSON-only boundary crossing.

### Capture Scale, Simulation, Analog & CI/HIL
- **32 & 64 Digital Channel Support (#130)**: Generalized storage, compact mipmap nodes, triggers, decoders, `.sr`/`.vcd`, CLI, and UI up to 64 digital channels with zero memory regression on 8ch/16ch captures and a filterable trigger popover.
- **Analog Channels & Mixed-Signal Capture (#131)**: Added chunked `f32` analog storage with 4-level min/max mipmap summaries, synchronized `Feeder::stage_analog` trigger alignment, `.sr` persistence, Demo RC/sine channels, and interactive voltage tracks.
- **Simulation Import with `wellen` (#132)**: Upgraded `.fst`/`.vcd`/`.ghw` loading with `$scope` hierarchy, lazy loading, searchable Signal Picker modal, beveled multi-bit bus diamonds, 4-state `X`/`Z` overlays, and Sim-vs-Hardware Diff pairing.
- **Standalone `edgewise` CLI (#133)**: Added `crates/edgewise-cli` wrapping `logic-core` with `capture`, `decode`, `check`, `diff`, `report`, and `devices` subcommands, JSON/CSV/JUnit/Markdown outputs, CI exit codes, and multi-OS release packaging.
- **Hardware-in-the-Loop (HIL) Verification Harness (#134)**: Added RP2040/RP2350 Pico C SDK signal-generator firmware (`hil/pico-siggen/`), multi-rate + sustained automated HIL runner (`hil/run-hil.mjs`), self-hosted bench workflow example, and Vitest verification suite.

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
