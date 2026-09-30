# trigger Specification

## Purpose
Lets a capture wait for a specific signal condition before storing data, while keeping a configurable amount of signal from just before that moment.

## Requirements

### Requirement: Trigger conditions
Each channel SHALL accept at most one trigger condition: `rising` (low to high), `falling` (high to low), `edge` (either transition), `high` (level is high) or `low` (level is low). A capture with no conditions SHALL start storing immediately.

#### Scenario: No trigger
- **WHEN** a capture starts with no trigger conditions
- **THEN** samples are stored from the first data received and no trigger position is recorded

### Requirement: All conditions must match
When several channels have conditions, the trigger SHALL fire on the first sample where every condition holds at once, comparing that sample with the one before it.

#### Scenario: Edge plus level
- **WHEN** D0 is set to `rising` and D1 to `high`
- **THEN** the trigger fires only on a D0 rising edge that occurs while D1 is high

#### Scenario: Level-only trigger on first sample
- **WHEN** only level conditions are set and the very first sample already satisfies them
- **THEN** the trigger fires on that first sample

### Requirement: Pre-trigger retention
While waiting, the system SHALL keep the most recent samples in a buffer. With a sample limit, the buffer SHALL hold the pre-trigger fraction of the limit (clamped to between 0 and 0.99). With no limit, the buffer SHALL hold the pre-trigger time's worth of samples at the capture's sample rate (clamped to between 0 and 1 s), up to a fixed memory cap. When the pre-trigger time would need more memory than the cap at the capture's sample rate and channel count, the buffer SHALL hold as many samples as the cap allows, and when the trigger fires the app SHALL tell the user how much time before the trigger was kept. When the trigger fires, the buffered samples SHALL become the start of the capture, and the trigger position SHALL be recorded as the index of the triggering sample.

#### Scenario: 10% pre-trigger
- **WHEN** a capture with a 100-sample limit and 0.1 pre-trigger triggers on a rising edge
- **THEN** the capture holds 100 samples, the trigger position is 10, sample 9 is before the edge, and sample 10 is after it

#### Scenario: Fewer samples than the buffer
- **WHEN** the trigger fires before the buffer has filled
- **THEN** all buffered samples are kept and the trigger position equals their count

#### Scenario: Pre-trigger time until stopped
- **WHEN** a capture with no sample limit and a 100 ms pre-trigger time triggers after more than 100 ms of signal
- **THEN** the trigger position is the number of samples in 100 ms at the capture's sample rate, at 1 MHz and at 24 MHz alike, and no "kept" message is shown

#### Scenario: Pre-trigger time over the memory cap
- **WHEN** a capture with no sample limit has a pre-trigger time that needs more memory than the cap at its sample rate, and triggers after more than that time of signal
- **THEN** the capture keeps as many samples before the trigger as the cap allows, and the app shows a message saying how much time before the trigger it kept

### Requirement: Trigger as time origin
When a trigger position exists, times shown in the ruler, the timing panel and the decoded-data table SHALL be relative to it, so samples before the trigger have negative times.

#### Scenario: Negative pre-trigger time
- **WHEN** the cursor is on a sample before the trigger
- **THEN** its time is shown as negative

### Requirement: Trigger editing in the UI
The user SHALL be able to set each channel's condition from a trigger popover that lists all five conditions, and SHALL be able to cycle a channel's condition from its label through none, rising, falling, any edge, high and low, returning to none after low. When a channel has a condition, its trigger button SHALL show the condition's name ("Rising", "Falling", "Any edge", "High" or "Low") next to its icon. Each condition's icon SHALL differ from the icon shown when no condition is set. Hovering the trigger button SHALL show a tooltip that explains what the current condition means; when no condition is set, the tooltip SHALL list every condition with what it means. The popover SHALL offer a pre-trigger slider and a "Clear trigger" action. With a timed duration, the slider SHALL set a percentage from 0% to 90% in 5% steps (default 10%) and SHALL be labelled as a percentage. With the duration set to "Until stopped", the slider SHALL set a time from 0 to 1 s in 10 ms steps (default 100 ms) and SHALL be labelled as a time. The percentage and the time SHALL be separate settings: changing one SHALL NOT change the other, and switching between a timed duration and "Until stopped" SHALL show each mode's own value. The trigger chip SHALL summarise the active conditions, joined by "&".

#### Scenario: Set from popover
- **WHEN** the user picks "Any edge" for D3 in the trigger popover
- **THEN** the chip shows D3's condition and the next capture waits for any D3 transition

#### Scenario: Cycle from channel label
- **WHEN** a channel has no trigger condition and the user clicks its trigger button six times
- **THEN** its condition becomes rising, falling, any edge, high, low and then none again, in that order

#### Scenario: Any edge reachable from channel label
- **WHEN** a channel's condition is falling and the user clicks its trigger button once
- **THEN** its condition becomes any edge and the trigger chip shows it

#### Scenario: Trigger button names the condition
- **WHEN** a channel's condition is any edge
- **THEN** its trigger button shows the text "Any edge" next to the icon

#### Scenario: Any edge icon differs from no trigger
- **WHEN** a channel's condition is any edge
- **THEN** its trigger button shows an up-down arrow icon, not the ⚡ shown when no condition is set

#### Scenario: Tooltip explains the condition
- **WHEN** a channel's condition is rising and the user hovers its trigger button
- **THEN** the tooltip says the trigger fires when the channel goes from low to high

#### Scenario: Tooltip explains every condition when none is set
- **WHEN** a channel has no trigger condition and the user hovers its trigger button
- **THEN** the tooltip lists Rising, Falling, Any edge, High and Low, each with what it means

#### Scenario: Pre-trigger in time until stopped
- **WHEN** the duration is "Until stopped" and the user opens the trigger popover with default settings
- **THEN** the Pre-trigger slider is labelled "100 ms" and ranges from 0 to 1 s

#### Scenario: Pre-trigger as a percentage for timed captures
- **WHEN** the duration is 100 ms and the user opens the trigger popover with default settings
- **THEN** the Pre-trigger slider is labelled "10%" and ranges from 0% to 90%

#### Scenario: Each mode keeps its own pre-trigger
- **WHEN** the user sets 30% pre-trigger with a 1 s duration, switches to "Until stopped" and sets 500 ms, then switches back to 1 s
- **THEN** the slider shows 30%, and switching to "Until stopped" again shows 500 ms

### Requirement: Pulse-width and glitch trigger
The trigger popover SHALL offer an optional pulse-width trigger on a channel, firing when a high or low pulse is narrower than (`<`) or wider than (`>`) a chosen duration. It MAY be used alone or combined with edge and level trigger terms, and SHALL preserve pre-trigger samples in the same way.

#### Scenario: Trigger on a short glitch
- **WHEN** a pulse-width trigger is set to D0 High < 5 µs and a 10 µs pulse is followed by a 2 µs glitch
- **THEN** the trigger ignores the 10 µs pulse and fires at the end of the 2 µs glitch

### Requirement: Trigger hand-over keeps up with the device
When the trigger fires, moving the pre-trigger samples into the capture SHALL NOT hold up handling of the device's data for longer than a fixed bound, however large the pre-trigger buffer is. On the development Mac, handling a single block of device data SHALL take no more than 10 ms at the moment the trigger fires. Memory used by the pre-trigger samples SHALL stay within the pre-trigger buffer's own size plus a small fixed margin, both while waiting and when the trigger fires; the samples SHALL NOT be copied a second time.

#### Scenario: Large pre-trigger at 24 MHz
- **WHEN** a 10 s capture at 24 MHz with 8 channels and 90% pre-trigger triggers 5 s after it starts
- **THEN** no single block of device data takes more than 10 ms to handle on the development Mac, and the capture's samples and trigger position are the same as before this change

#### Scenario: No second copy at the trigger point
- **WHEN** a capture with a 216 MB pre-trigger buffer triggers after the buffer has filled
- **THEN** peak memory used by the pre-trigger samples stays within 216 MB plus the fixed margin

#### Scenario: Saved file after a large pre-trigger
- **WHEN** a capture that kept pre-trigger samples is saved and reopened
- **THEN** the reopened capture starts at the first kept pre-trigger sample and has the same samples
