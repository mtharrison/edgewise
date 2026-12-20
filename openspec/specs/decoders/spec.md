# decoders Specification

## Purpose
Turns captured signals into readable protocol data (UART, I²C, SPI, CAN, 1-Wire, I²S, Parallel, WS2812, PWM) shown as labelled annotations on the waveform, in a searchable table, and in a live serial terminal, with automatic signal and protocol detection.
## Requirements
### Requirement: Decoder instances
The user SHALL be able to add any number of UART, I²C, SPI, CAN, 1-Wire, I²S, Parallel, WS2812 or PWM decoders, change their settings, hide or show their rows, and remove them. Each decoder SHALL produce annotations in named rows: UART "Data" and "Errors", I²C "Data" and "Events", SPI "MOSI" and "MISO", CAN "Frames", "Fields" and "Errors", 1-Wire "Data" and "Events", I²S "Left" and "Right", Parallel "Data", WS2812 "Pixels" and "Events", and PWM "Cycles". Each annotation SHALL have a start sample, end sample, row, class and text.

#### Scenario: Add a decoder
- **WHEN** the user adds an I²C decoder
- **THEN** it appears in the Analyzers panel with default settings, its two rows appear on the waveform, and it decodes the current capture

### Requirement: Annotation classes
Each annotation SHALL have one class: data, address, control, ack, warning or error. The UI SHALL colour annotations by class.

#### Scenario: NACK shown as warning
- **WHEN** an I²C byte is not acknowledged
- **THEN** its "NACK" annotation has the warning class

### Requirement: Value formats
Decoded values SHALL be shown in the decoder's chosen format: hex (`0x` and zero-padded to the word width), decimal, binary (zero-padded to the word width), or ASCII. ASCII SHALL show printable non-space characters directly without surrounding single quotes, space (`0x20`) as `SP`, newline, carriage return and tab as `\n`, `\r` and `\t`, and anything else as two-digit hex.

#### Scenario: ASCII control character
- **WHEN** a UART byte 0x0D is shown in ASCII format
- **THEN** its text is `\r`

### Requirement: UART decoding
The UART decoder SHALL decode one channel with configurable baud rate, 5–9 data bits, parity (none, even, odd), stop bits (1, 1.5, 2), bit order (LSB first by default) and inversion. It SHALL sample each bit at its centre, ignore a start edge whose line is no longer active half a bit later, and ignore a frame that would run past the end of the capture. A frame with a parity or stop-bit error SHALL be shown with the warning class on the Data row, plus an error-class "Parity error" or "Framing error" annotation on the Errors row. Decoding SHALL produce nothing if the sample rate is less than twice the baud rate.

#### Scenario: Decode text
- **WHEN** "Hi" is sent at 100 kbaud, 8N1, captured at 1 MHz, and decoded in ASCII format
- **THEN** the Data row reads `H`, `i`

#### Scenario: Missing stop bit
- **WHEN** a frame's stop bit is low
- **THEN** the byte is shown as a warning and the Errors row shows "Framing error"

### Requirement: I²C decoding
The I²C decoder SHALL decode configurable SCL and SDA channels. It SHALL mark start (`S`), repeated start (`Sr`) and stop (`P`) conditions on the Events row with the control class, sample SDA on SCL rising edges, and show each ACK or NACK on the Events row. The first byte after a start SHALL be shown as an address with "Read" or "Write" and the 7-bit address; later bytes SHALL be shown as data.

#### Scenario: Write transaction
- **WHEN** a write of 0x42 to address 0x50 is captured
- **THEN** the annotations read `S`, `Write 0x50`, `ACK`, `0x42`, `ACK`, `P`

### Requirement: SPI decoding
The SPI decoder SHALL decode a clock channel, optional MOSI, MISO and chip-select channels, chip-select polarity, CPOL and CPHA (modes 0–3), 1–32 bits per word, and bit order. It SHALL sample on the edge given by the mode, only while chip select is active (always, if no chip select is set), and SHALL restart word assembly on every chip-select change. Each completed word SHALL be shown on the MOSI row and the MISO row for whichever lines are set.

#### Scenario: Mode 0 byte
- **WHEN** a mode 0 transfer sends 0xA5 on MOSI and receives 0x3C on MISO with chip select active low
- **THEN** the MOSI row shows `0xA5` and the MISO row shows `0x3C`

### Requirement: Background decoding
Decoding SHALL run in the background without blocking the UI. Starting a new decode of the same decoder SHALL cancel the previous one, and removing a decoder SHALL cancel its decode. The UI SHALL re-run all decoders when the capture is replaced, when a capture finishes or fails, when a decoder's settings change, and about once per second during a running capture. While any decoder is busy, the status bar SHALL show "Decoding".

#### Scenario: Live decode
- **WHEN** a capture is running with a UART decoder added
- **THEN** new UART frames appear roughly every second without stopping the capture

#### Scenario: Settings change
- **WHEN** the user changes a decoder's baud rate
- **THEN** that decoder re-runs on the current capture and its annotations update

### Requirement: Annotation queries
The system SHALL return a row's annotations that overlap a sample range, capped at a limit. Annotations narrower than a given minimum width SHALL be merged with close neighbours into textless "dense" blocks. The system SHALL also return a row's annotations by page (offset and count, with the total), and the index of the first annotation ending at or after a sample.

#### Scenario: Zoomed out on busy traffic
- **WHEN** the view is zoomed out so that many annotations are narrower than 3 screen pixels
- **THEN** they are drawn as merged dense blocks instead of individual boxes


### Requirement: Additional protocol decoders
The system SHALL decode CAN 2.0A/2.0B frames (11-bit and 29-bit IDs, bit destuffing, DLC, payload, CRC-15 verification, ACK/NACK and stuff/CRC errors), 1-Wire (standard and overdrive Reset, Presence, ROM commands and bytes), I²S stereo audio (Philips, left-justified and right-justified 8–32 bit signed or unsigned samples), Parallel buses (2–16 channels, clocked or asynchronous, with optional enable), WS2812 / NeoPixel LED strips (GRB, RGB, GRBW, RGBW hex colours with reset markers), and PWM (per-cycle duty cycle percentage and frequency).

#### Scenario: CAN frame with CRC verification
- **WHEN** a 500 kbps standard CAN frame with ID 0x123 and payload DE AD BE EF is captured and decoded
- **THEN** the Frames row shows `0x123 [4] DE AD BE EF` with the data class and no errors on the Errors row

#### Scenario: WS2812 pixel color
- **WHEN** a GRB pixel carrying green 0x80, red 0xFF, blue 0x20 is decoded
- **THEN** the Pixels row shows `#FF8020` and the waveform renders a matching color swatch inside the annotation

### Requirement: Automatic protocol and baud detection
The system SHALL analyse the current capture to automatically detect active protocols (UART with baud rate and ASCII/Hex format, I²C SCL/SDA pairs, SPI mode and pins, CAN bitrate, 1-Wire, WS2812, and PWM/Clock) and present them with confidence scores and one-click actions to add one or all detected analyzers and apply suggested channel names. UART analyzer cards SHALL also offer an Auto-baud action that detects the baud rate of the selected channel.

#### Scenario: Auto-detect on demo capture
- **WHEN** the user captures from the demo device and triggers Auto-Detect
- **THEN** UART (115200 baud on D0), I²C (D1/D2), SPI (D3–D6) and PWM (D7) are detected and can be added in one click

### Requirement: Search, filtering and terminal view
The Decoded data panel SHALL support case-insensitive substring search and class filtering (All, Errors, Address, Data) over a decoder row, showing match counts and next/previous jump controls. It SHALL also offer a Terminal view that reconstructs decoded byte streams into timestamped ASCII, Hex or split lines where clicking a line glides the waveform to that line's span.

#### Scenario: Filter decoded rows to errors
- **WHEN** the user selects the Errors filter on an I²C Events row containing NACKs
- **THEN** only warning and error rows are listed, with their original indices preserved

#### Scenario: Terminal view reconstructs UART text
- **WHEN** the user switches the UART Data row to Terminal view after a demo capture
- **THEN** timestamped lines reading `Hello from Edgewise!` and `temp=23.5C` appear, and clicking a line glides the view to that burst

### Requirement: Out-of-process sigrok Python decoder host
The system SHALL run sigrok Python protocol decoders (API v3) inside an isolated out-of-process Python worker communicating over a versioned IPC protocol, with zero GPL code statically or dynamically linked into `crates/logic-core`. The Analyzers panel SHALL allow browsing, searching, adding, and configuring discovered sigrok decoders alongside Edgewise's native Rust decoders, dynamically rendering required and optional channel pickers and typed decoder options from decoder metadata, as well as choosing an existing local sigrok decoder directory. Annotations produced by sigrok decoders SHALL render on the waveform canvas, populate the Decoded Data table, search, and CSV/JSON exports, and cancel in-flight runs cleanly when decoder settings, captures, or decoder membership change. Any bundled GPL decoder aggregation SHALL be isolated from the MIT core alongside its license and upstream source pointers.

#### Scenario: Browse, add, and decode with a sigrok Python decoder
- **WHEN** the user opens the Analyzers browser, searches for a sigrok decoder, adds it, and assigns capture channels
- **THEN** the isolated Python worker decodes the capture over versioned IPC and annotations appear on the waveform canvas, in the Decoded Data table, and in CSV/JSON exports

#### Scenario: Preemptive cancellation on settings or capture change
- **WHEN** a sigrok decoder is decoding a capture and the user changes an option or replaces the capture
- **THEN** the in-flight worker decode is cancelled cleanly so stale annotations never overwrite the new run

### Requirement: Configurable packet segmentation and Wireshark-style inspector
The Decoded data panel SHALL offer a first-class Packets / Segments mode powered deterministically by the Rust engine (with no external AI or API key dependency). Users SHALL be able to configure segmentation rules per decoder: Auto (protocol framing such as I²C `S…P` transactions, SPI transfers, UART bursts/lines, CAN frames, 1-Wire reset sequences, and WS2812 frames), Idle gap (`> duration` in µs or ms), or Delimiter byte / hex sequence (single or multi-byte sequence configured as Start or End boundary). A navigation bar SHALL display `Segment N of M` with Previous / Next controls, direct segment-number jump, and `{` / `}` keyboard shortcuts that glide the waveform to the selected segment. Selecting a segment in the master list SHALL immediately synchronize a detail pane showing Start, Duration, Gap, and Byte count metadata, a Wireshark-style raw Hex + ASCII dump, and individual decoded fields/annotations that glide the waveform when clicked.

#### Scenario: Step and jump through UART packets
- **WHEN** the user switches a decoded UART analyzer to Packets / Segments mode and steps via Next, `{` / `}`, or direct segment jump
- **THEN** the navigation bar updates `Segment N of M`, the waveform glides to that segment, and the synchronized detail pane updates its Hex + ASCII dump, timing metadata, and decoded fields

#### Scenario: Re-segment with idle gap and hex delimiter rules
- **WHEN** the user switches a decoder's split rule from Auto to Idle gap or Delimiter (Start or End hex sequence)
- **THEN** the engine deterministically re-segments the decoded stream and updates the packet list and `Segment N of M` count immediately

### Requirement: Live-reload custom protocol decoders and scripts runner
The system SHALL expose a documented, versioned JavaScript plugin API (v1) executed inside an isolated Node `vm` realm with zero host-realm objects or closures injected (`Object.create(null)` + `codeGeneration: { strings: false, wasm: false }`), strict timeout enforcement, and no filesystem, `require`, `process`, or child-process APIs. Custom protocol decoders SHALL be able to read raw channel transitions or stack on a parent decoder's structured annotations, emit typed annotations across named rows, be loaded from a local `.js` file or edited in-app, and live-reload against the active capture without restarting Edgewise. The system SHALL also provide a user-triggered Scripts runner with safe APIs to read decoded frames, queue custom file exports for explicit save confirmation, and synthesize VCD test captures, and SHALL never auto-execute scripts when opening external capture files. Runtime errors in custom decoders or scripts SHALL be caught cleanly and reported inline with line and message context.

#### Scenario: Live-reload a custom decoder and catch runtime errors cleanly
- **WHEN** a user runs or edits a custom JS decoder against the active capture and introduces a runtime error
- **THEN** valid runs install or update the external decoder annotations immediately in-place, and failing runs report the error message and line number without crashing the renderer or engine

### Requirement: Stacked protocol decoders
The system SHALL support chaining higher-level protocol decoders onto the structured protocol frame outputs (`OUTPUT_PYTHON`-compatible frames) of compatible parent decoders. Native Rust I²C, SPI, UART, 1-Wire, and CAN decoders and out-of-process sigrok Python decoders SHALL emit structured protocol frames alongside visual annotations. When a parent decoder has compatible stacked decoders available in the catalog, its analyzer card SHALL offer a picker to attach one or more stacked child decoders (including multi-stage stacks where an intermediate stacked decoder feeds another stacked decoder). Stacked decoders SHALL expose their own options without requiring raw channel re-assignment, SHALL automatically re-run in strict topological order after their parent completes (cancelling stale downstream runs) whenever the capture or a parent decoder's settings change, and SHALL be persisted with remapped parent references in saved settings and `.sr` session metadata.

#### Scenario: Stack a sigrok decoder onto a native Rust decoder
- **WHEN** the user adds a native I²C decoder and clicks Stack to attach `eeprom24xx`
- **THEN** `eeprom24xx` consumes the native I²C decoder's structured protocol frames inside the isolated Python worker and renders its annotations on the waveform canvas and in the Decoded Data table

#### Scenario: Cascade parent option changes in topological order
- **WHEN** a parent decoder feeds a multi-stage stack and the user modifies the parent's configuration or replaces the capture
- **THEN** stale downstream runs are cancelled and the stack re-runs parent before child in topological order
