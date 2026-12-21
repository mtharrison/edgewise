# acquisition Specification

## Purpose
Runs a capture from a selected device into memory, reports its progress and state, and keeps whatever data was captured when a device fails.

## Requirements

### Requirement: Start a capture
Starting a capture SHALL take a device id, a sample rate, a sample limit (0 meaning run until stopped), optional trigger terms, a pre-trigger fraction (default 0.1) used when there is a sample limit, and a pre-trigger time in seconds (default 0.1) used when there is none. Starting SHALL stop any capture already running, and SHALL replace the current capture with a new, empty one sized to the device's channel count.

#### Scenario: Unknown device
- **WHEN** a capture is started with a device id that matches no driver
- **THEN** the start fails with "Unknown device <id>"

#### Scenario: New capture replaces old
- **WHEN** a capture is started while previous data is shown
- **THEN** the previous data is discarded and the capture id increases

#### Scenario: Pre-trigger time omitted
- **WHEN** a triggered capture with no sample limit is started without a pre-trigger time
- **THEN** it keeps 100 ms of signal before the trigger, within the memory cap

### Requirement: Acquisition states
The acquisition SHALL report exactly one of these states: `idle` (nothing captured since launch or since the capture was cleared), `starting` (device opening), `waiting` (armed, waiting for a trigger), `running` (samples being stored), `done` (finished or stopped), or `error` (the device failed).

#### Scenario: Untriggered capture
- **WHEN** a capture without trigger terms receives its first data
- **THEN** the state becomes `running`

#### Scenario: Triggered capture
- **WHEN** a capture with trigger terms receives its first data
- **THEN** the state becomes `waiting`, and becomes `running` when the trigger fires

### Requirement: Sample limit
With a non-zero sample limit, the capture SHALL store exactly that many samples and then finish in state `done`. With a limit of 0, the capture SHALL run until stopped.

#### Scenario: Limit reached
- **WHEN** a capture with a limit of N samples has stored N samples
- **THEN** acquisition ends and the state is `done` with N samples

### Requirement: Stop a capture
Stopping SHALL end the acquisition, wait for the device to release, keep all samples captured so far, and leave the state `done`. Closing the last window SHALL also stop any running capture.

#### Scenario: Stop during an open-ended capture
- **WHEN** the user stops a capture that has no sample limit
- **THEN** the captured samples remain viewable and the state is `done`

### Requirement: Status reporting
The system SHALL report, on request: the state, a progress or error message, the number of stored samples, the sample rate, the channel count, the trigger sample position if any, a capture id that changes whenever the capture is replaced, whether any decoder is busy, and a decode generation counter that increases each time a decode completes.

#### Scenario: Live sample count
- **WHEN** status is requested repeatedly during a running capture
- **THEN** the sample count increases between requests

### Requirement: Keep data on device failure
If an FX2 board or a sigrok device stops sending data for 1 second after it has started sending, or is disconnected, the acquisition SHALL end in state `error` with a message, and the samples captured so far SHALL be kept.

#### Scenario: Device stalls
- **WHEN** an FX2 board stops streaming mid-capture
- **THEN** the state is `error`, the message says "Device stopped sending after <n> samples", notes that captured data was kept, and suggests another cable, USB port or a lower sample rate

#### Scenario: Device unplugged
- **WHEN** the board is unplugged during a capture
- **THEN** the state is `error` with the message "Device disconnected" and the captured samples remain

#### Scenario: Sigrok device goes silent
- **WHEN** a sigrok device has sent samples and then sends nothing for 1 second
- **THEN** `sigrok-cli` is ended, the state is `error`, the message says "Device stopped sending after <n> samples" and notes that captured data was kept, and the captured samples remain viewable

#### Scenario: Sigrok device unplugged
- **WHEN** a sigrok device is unplugged during a capture
- **THEN** the state is `error` with a message and the captured samples remain viewable

### Requirement: Channel storage
The system SHALL store up to 64 digital channels, one bit per channel per sample, packing samples into 1, 2, 4, or 8 bytes (`unitsize`) according to channel count with zero extra per-sample or mipmap memory overhead for 8-channel and 16-channel captures. Samples SHALL be addressable by index from 0 to the stored count minus one.

#### Scenario: 16-channel device
- **WHEN** a 16-channel board is captured
- **THEN** all 16 channels are stored with `unitsize = 2` and displayed

#### Scenario: 32-channel and 64-channel captures
- **WHEN** a 24-, 32-, or 64-channel capture is stored
- **THEN** all channels are stored with `unitsize` of 4 (for 17–32 channels) or 8 (for 33–64 channels), with full summary trees, edge search, triggers, and scrollable rendering

### Requirement: Clear a capture
Clearing SHALL discard the current capture's samples, replace it with an empty capture, set the state to `idle` with no message, and change the capture id. Clearing SHALL NOT start a capture or open a device. It SHALL be ignored while a capture is `starting`, `waiting` or `running`.

#### Scenario: Clear after a finished capture
- **WHEN** a capture has finished in state `done` with samples, and it is cleared
- **THEN** the state is `idle`, the sample count is 0, the capture id has increased, and no device is opened

#### Scenario: Clear after a device failure
- **WHEN** a capture ended in state `error` with samples kept, and it is cleared
- **THEN** the state is `idle` with no message and the sample count is 0

#### Scenario: Clear during a capture
- **WHEN** clearing is requested while a capture is running
- **THEN** nothing changes and the capture keeps running

### Requirement: Mixed-signal analog channel storage and persistence
The system SHALL support synchronized chunked `f32` analog channels with per-chunk 4-level min/max mipmap summary trees alongside digital captures. Analog channel metadata and raw little-endian `f32` chunks (`total analog`, `analog<n>`, `analog-1-<ch>-<chunk>`) SHALL round-trip cleanly in sigrok v2 `.sr` archives, and the Demo device SHALL stream synchronized analog waveforms alongside its digital channels.

#### Scenario: Mixed-signal demo capture
- **WHEN** the user captures from the Demo device
- **THEN** synchronized analog channels (`A0 (RC)` and `A1 (Sine)`) are acquired alongside the 8 digital channels and exposed in `status.analogChannels`

#### Scenario: Sigrok session analog round trip
- **WHEN** a mixed-signal capture with analog channels is saved as `.sr` and reopened
- **THEN** all analog channel names, sample counts, and `f32` sample values are preserved identically
