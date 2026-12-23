# capture-files Specification

## Purpose
Moves captures in and out of Edgewise: opening and saving sigrok session (`.sr`) files for use with PulseView and sigrok tools, and exporting VCD for waveform viewers.
## Requirements
### Requirement: Open sigrok sessions
The system SHALL open a `.sr` file and replace the current capture with its contents. It SHALL read the sample rate, channel count, sample width (unitsize) and channel names from the file's metadata, defaulting to 1 MHz, 8 channels, 1 byte and `D<n>` names when missing. It SHALL keep at most 64 channels. Opening SHALL stop any running capture and leave the state `done`. When the `.sr` archive contains a supported versioned `edgewise.json` entry, opening SHALL automatically restore the saved workspace state (channel names, colors, order, visibility, active decoders and configs, markers, bookmarks, segment rules, timing contracts, pipeline specs, trigger sample, and glitch filter) with decoder ID references remapped cleanly. Opening a plain PulseView or `sigrok-cli` `.sr` archive without `edgewise.json` (or with an unreadable/unsupported `edgewise.json`) SHALL continue to succeed with zero errors, adopting the file's probe names and fitting the view.

#### Scenario: Round trip
- **WHEN** a 3,000,000-sample 24 MHz capture with named channels is saved as `.sr` and opened again
- **THEN** the sample rate, sample count, sample values and channel names are identical

#### Scenario: Full session round trip
- **WHEN** a capture with customized channel colors, visibility, display order, active decoders, markers, bookmarks, segment rules, timing contracts, and pipeline specs is saved as `.sr` and opened again
- **THEN** the complete workspace state is restored automatically and all decoders re-run on the capture

#### Scenario: Plain sigrok session without edgewise.json
- **WHEN** a `.sr` file created by PulseView or `sigrok-cli` without an `edgewise.json` entry is opened
- **THEN** the capture opens with zero errors using the probe names from `metadata` and fits the view

#### Scenario: Unreadable file
- **WHEN** the user opens a file that is not a valid `.sr` archive
- **THEN** a notification shows "Opening <path>: <reason>" and the current capture is unchanged

### Requirement: Save sigrok sessions
The system SHALL save the current capture as a sigrok session, format version 2, with the standard `version`, `metadata`, and `logic-1-*` ZIP entries (sample rate, channel count, unitsize and current channel names) so that PulseView and `sigrok-cli` can open it cleanly. It SHALL also write a versioned `edgewise.json` entry inside the `.sr` ZIP containing channel names, colors, order, visibility, active decoders and configs, markers, bookmarks, segment rules, timing contracts, and pipeline specs. No secrets, local filesystem paths, or user API keys SHALL ever be written into `edgewise.json`. Saving SHALL be refused with "Nothing captured yet" when the capture is empty. On success, the UI SHALL show "Saved <filename>".

#### Scenario: Save with renamed channels
- **WHEN** the user renames D0 to "TX" and saves
- **THEN** the file's first channel is named "TX" in both `metadata` and `edgewise.json`

#### Scenario: PulseView and sigrok-cli compatibility
- **WHEN** Edgewise saves a capture as `.sr`
- **THEN** the ZIP archive contains standard `version` (`2`), `metadata`, and `logic-1-*` entries alongside `edgewise.json`

#### Scenario: Secrets and local paths are never persisted
- **WHEN** session metadata contains API key tokens, secret fields, or local filesystem paths
- **THEN** none of those secrets or local paths are written into `edgewise.json`

### Requirement: Export VCD
The system SHALL export the current capture as a Value Change Dump with a 1 ps timescale, one 1-bit wire per channel named after its label (spaces replaced by underscores), the initial value of every channel at time 0, one entry for each later sample where any channel changes (listing only the channels that changed), and a final timestamp at the end of the capture. Export SHALL be refused with "Nothing captured yet" when the capture is empty.

#### Scenario: Export timing
- **WHEN** a capture at 1 MHz has a single change at sample 5
- **THEN** the VCD has entries at `#0` and `#5000000`, and a final timestamp for the capture's length

### Requirement: File dialogs
Open SHALL use native file dialogs filtered to `.sr` (sigrok session) and simulation waveform formats (`.fst`, `.vcd`, `.ghw`). Save SHALL use native file dialogs filtered to `.sr` or `.vcd`, with a default save name of `capture.sr` or `capture.vcd`. Cancelling a dialog SHALL do nothing.

#### Scenario: Cancel save
- **WHEN** the user cancels the save dialog
- **THEN** no file is written and no notification is shown

### Requirement: Open simulation waveforms via wellen (FST, VCD, GHW)
The system SHALL integrate `wellen` to open `.fst`, `.vcd`, and `.ghw` simulation waveforms with full `$scope` hierarchy metadata, lazy loading only selected signals, up to 64 1-bit scalar pins plus multi-bit bus tracks, and 4-state (`0`, `1`, `X`, `Z`) value preservation. For small flat files, smart defaults SHALL load immediately; for wide or multi-scope files, a searchable Signal Picker modal SHALL let the user browse the `$scope` tree and choose scalar pins and multi-bit vectors (and reopen it later for the active simulation). Scalar simulation pins SHALL work seamlessly with Auto-Detect, protocol decoders, Timing Contracts, and Cross-Capture Diff (including loading `.fst`/`.vcd`/`.ghw` traces directly as a Golden Reference for Sim-vs-Hardware Diff).

#### Scenario: VCD round trip
- **WHEN** a capture is exported to `.vcd` and opened again
- **THEN** the signal names, channel count and signal transitions match the exported capture

#### Scenario: Signal Picker on hierarchical FST simulation
- **WHEN** a user opens a multi-scope `.fst` or `.vcd` simulation with more than 16 signals
- **THEN** the Signal Picker modal opens showing the `$scope` hierarchy, search filter, and smart defaults, and lazily loads only the user's selected scalar pins and multi-bit buses

#### Scenario: Sim-vs-Hardware Diff with FST Golden Reference
- **WHEN** a user loads a `.fst` simulation as a Golden Reference and diffs it against a live hardware capture with matching leaf pin names
- **THEN** scalar simulation pins align automatically with hardware channels and report timing skew or edge divergences

#### Scenario: Damaged simulation file
- **WHEN** a user opens a `.fst` or `.vcd` file that is damaged or has content the reader can't handle, or loads one as a Golden Reference
- **THEN** a notification shows "Opening <path>: <reason>", the app stays open, and the current capture and reference are unchanged

### Requirement: Export decoded protocol data and diagnostic reports
The system SHALL export decoded annotations from one or all active analyzers to CSV (`index,start_s,end_s,duration_s,decoder,row,class,value`) or JSON, and SHALL provide a one-click Copy Diagnostic Report action that copies a structured Markdown summary of capture metadata, per-channel signal stats, decoded protocol summaries and anomalies to the clipboard.

#### Scenario: Export decoded CSV
- **WHEN** the user exports decoded annotations as CSV after decoding a capture
- **THEN** a CSV file is written with trigger-relative timestamps and all decoded values

### Requirement: Drag-and-drop capture open
The desktop app SHALL allow users to drag and drop supported capture and simulation files (`.sr`, `.csv`, `.fst`, `.vcd`, `.ghw`) onto the window to open them. While dragging files over the window, the app SHALL display a visual drop overlay. Dropping a supported file SHALL open it using the same loading path as Open (including `.sr` session restore and the Signal Picker for wide or hierarchical simulation files). Dropping an unsupported file SHALL show an error notification, keep any currently loaded capture unchanged, and prevent the window from navigating away from the app. Dragging channel, bus, analog, or decoder tracks in the waveform gutter to reorder SHALL NOT show the file-drop overlay or interfere with OS file drops.

#### Scenario: Drop a supported capture or simulation file
- **WHEN** a user drags a `.sr`, `.csv`, `.fst`, `.vcd`, or `.ghw` file over the desktop window and drops it
- **THEN** a drop overlay is visible while hovering, hides on drop, and the file opens in the workspace (showing the Signal Picker first when required for simulation files)

#### Scenario: Drop an unsupported file
- **WHEN** a user drops a file whose extension is not `.sr`, `.csv`, `.fst`, `.vcd`, or `.ghw` onto the desktop window
- **THEN** an error notification explains the unsupported file type, the existing capture remains loaded, and the window does not navigate

#### Scenario: Track drag-to-reorder does not conflict with file drop
- **WHEN** a user drags a channel, bus, analog, or decoder track row in the gutter to reorder it
- **THEN** the track reorders without showing the file-drop overlay, and dropping an OS file over the gutter still opens the file instead of reordering tracks
