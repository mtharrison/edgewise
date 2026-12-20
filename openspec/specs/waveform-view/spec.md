# waveform-view Specification

## Purpose
Shows captured signals and decoded protocol data on a zoomable timeline, with tools to navigate, measure and inspect them, even for captures with hundreds of millions of samples.
## Requirements
### Requirement: Waveform rendering
The waveform SHALL draw each visible channel as a digital trace. When several samples share one screen pixel, the trace SHALL show that pixel's starting level, and any pixel where the channel toggled SHALL be drawn as a solid vertical bar so no transition is hidden. When zoomed in past one sample per pixel, each sample SHALL be drawn as an exact step. High levels SHALL have a light fill. Time outside the capture SHALL be shaded.

#### Scenario: Narrow glitch while zoomed out
- **WHEN** a one-sample pulse occurs inside a range of thousands of samples that map to one pixel
- **THEN** that pixel shows a toggle bar on the channel

### Requirement: Rendering scales to large captures
Drawing a view and searching for edges SHALL take time proportional to the number of screen pixels or level changes, not the number of samples in the capture.

#### Scenario: Fit a long idle capture
- **WHEN** a capture of hundreds of millions of mostly idle samples is fitted to the window
- **THEN** it renders without noticeable delay

### Requirement: Zoom, pan and fit
The user SHALL be able to zoom around the pointer with the scroll wheel or trackpad pinch and with `+`/`=` and `-`, pan by dragging, with horizontal or shift-scroll, and with the left and right arrow keys (20% of the width per press), and fit the whole capture with `F` or Cmd/Ctrl+0. Zoom SHALL be limited to between 64 pixels per sample at most and, zoomed out, the whole capture plus 10 ms of empty time before its start and 10 ms after its end. Panning, and any navigation that moves the view, SHALL keep the view within 10 ms before the start and 10 ms after the end of the capture.

#### Scenario: Maximum zoom
- **WHEN** the user keeps zooming in
- **THEN** zoom stops at 64 pixels per sample

#### Scenario: Maximum zoom out
- **WHEN** the user keeps zooming out on a 100 ms capture
- **THEN** zoom stops with the view spanning from 10 ms before the capture start to 10 ms after the capture end

#### Scenario: Pan past the start
- **WHEN** the user drags or presses the left arrow key repeatedly while zoomed in near the capture start
- **THEN** the view stops with its left edge 10 ms before the capture start

#### Scenario: Pan past the end
- **WHEN** the user drags or presses the right arrow key repeatedly while zoomed in near the capture end
- **THEN** the view stops with its right edge 10 ms after the capture end

#### Scenario: Fit is unchanged
- **WHEN** the user presses `F` after zooming out fully
- **THEN** the whole capture fills the plot width with no empty time either side

### Requirement: Marquee zoom and keyboard paging
Dragging on the waveform canvas with Shift held or with the right mouse button SHALL display a translucent selection overlay with a live `Δt` readout, and releasing SHALL smoothly glide the view to frame that exact span within the normal zoom and pan limits while turning follow mode off. Pressing Escape while dragging SHALL cancel the marquee without zooming or clearing markers. Plain left-drag panning SHALL remain unchanged.

Keyboard navigation SHALL support full-page stepping (`PageUp`/`Shift+ArrowLeft` to pan left and `PageDown`/`Shift+ArrowRight` to pan right by ~85% of the viewport width, clamped to the view limits) and `T` to glide the view to center on the trigger point when present. All new shortcuts SHALL be listed in the Command Palette and SHALL respect input focus guards.

#### Scenario: Drag-select marquee zoom
- **WHEN** the user Shift-drags or right-drags across a 10 ms span on the waveform canvas and releases
- **THEN** a selection overlay with live `Δt` readout is shown during the drag, and releasing smoothly zooms so the plot frames that exact 10 ms span with follow mode off

#### Scenario: Full-page keyboard stepping
- **WHEN** the user presses `PageDown` or `Shift+ArrowRight` while zoomed in
- **THEN** the view pans right by ~85% of the viewport width and stops at 10 ms past the capture end

#### Scenario: Jump to trigger
- **WHEN** a capture has a trigger point and the user presses `T` after panning away
- **THEN** the view glides to center on the trigger point

### Requirement: Follow mode
The view SHALL fit the whole capture automatically after each status update while follow mode is on. Starting a capture or opening a file SHALL turn follow mode on; any manual zoom, pan, the `F` key, or navigation from the overview, edges or table SHALL turn it off.

#### Scenario: Watch a capture grow
- **WHEN** a capture is running and the user has not zoomed or panned
- **THEN** the view keeps fitting the growing capture

### Requirement: Time ruler and grid
The waveform SHALL show a time ruler with labels on a 1-2-5 step of about 120 pixels, labelled with auto-scaled engineering units (s, ms, µs, ns, ps) matching the tick magnitude while preserving clear precision for the step, with four minor ticks between labels and matching grid lines. The trigger position, if any, SHALL be drawn as a dashed line with a "T" flag.

#### Scenario: Ruler precision
- **WHEN** the tick step is 200 µs and ticks lie at 2 ms and 2.2 ms
- **THEN** labels show `2 ms` and `2.2 ms` rather than `2000 µs` and `2200 µs`

### Requirement: Overview strip
An overview strip above the waveform SHALL show activity across the whole capture, with a bar per pixel sized by how many visible channels toggle there, a highlighted box for the visible window, and vertical color-coded indicator ticks for the trigger (`T`), active measurement markers (`A`, `B`, …), and named bookmarks at their proportional horizontal positions across the full capture. Indicators SHALL remain clearly visible inside and outside the viewport highlight box, stay aligned on window resize and live capture growth, and display a concise label and timestamp tooltip on hover. Clicking or dragging in the strip SHALL centre the view on that point.

#### Scenario: Jump from overview
- **WHEN** the user clicks near the end of the overview strip
- **THEN** the waveform view centres on that part of the capture

#### Scenario: Inspect trigger, markers and bookmarks in overview
- **WHEN** a capture has a trigger, markers A and B, and named bookmarks placed, and the user zooms in and hovers over an indicator tick in the overview strip
- **THEN** all indicators appear at their proportional positions inside and outside the viewport highlight box, and hovering an indicator displays its label and timestamp tooltip

### Requirement: Time markers
The user SHALL be able to place two or more unified measurement markers (`A`, `B`, `C`, `D`… or named markers) by clicking the ruler, pressing `A` or `B` at the pointer for quick two-marker placement, pressing `M` at the pointer, or clicking Add in the unified Markers tab, and move any marker by dragging near it on the ruler (holding Shift to snap to the nearest visible channel edge). Double-clicking the ruler, pressing Escape, or clicking Clear in the Markers tab SHALL remove all markers, and individual markers SHALL be deletable and editable in name. The unified Markers tab SHALL show a compact scrollable list of each marker's trigger-relative timestamp, editable name, click-to-glide navigation, an active scope pair selector (`Δ` and `1 / Δ`), and consecutive pairwise deltas (`A→B`, `B→C`, `C→D`…). The region between the active scoped marker pair SHALL be tinted on the waveform and overview strip.

#### Scenario: Measure intervals across multiple markers
- **WHEN** the user places four markers `A`, `B`, `C`, `D` on the ruler and opens the Markers tab
- **THEN** the Markers tab lists all four markers with editable names and trigger-relative timestamps, displays pairwise `Δ` and `1 / Δ` for `A→B`, `B→C`, and `C→D`, and allows selecting any pair to scope Range Stats and Timing Contracts

### Requirement: Edge navigation
Pressing `]` or `[` SHALL move to the next or previous transition on the channel under the pointer (or the first visible channel), starting from the pointer (or the centre of the view), and centre the view on it.

#### Scenario: Step through edges
- **WHEN** the pointer is over D2 and the user presses `]`
- **THEN** the view centres on D2's next transition

### Requirement: Hover pulse measurement
Hovering over a channel SHALL highlight the pulse under the pointer and show a tooltip with its level (High or Low) and width. When the pulse is bounded by transitions on both sides and followed by another transition, the tooltip SHALL also show the period, frequency and duty cycle.

#### Scenario: PWM duty cycle
- **WHEN** the user hovers a pulse on a 10 kHz PWM signal
- **THEN** the tooltip shows a 100 µs period, 10 kHz frequency and the duty cycle

### Requirement: Channel labels
Each channel SHALL show its colour, index (`D<n>`) and name. Double-clicking the name SHALL rename it (an empty name reverts to `D<n>`). Each label SHALL have a trigger button and a hide button, and the gutter SHALL offer "Show <n> hidden" when channels are hidden. Hidden channels SHALL be excluded from the waveform and the overview.

#### Scenario: Rename a channel
- **WHEN** the user double-clicks D0's name and types "TX"
- **THEN** D0 is labelled "TX" in the waveform, the decoder settings and saved files

### Requirement: Decoder rows on the waveform
Each visible decoder's rows SHALL default to being placed directly under the bottommost visible channel it reads (or at the end if none are visible), and users SHALL be able to toggle decoder row placement to Above signals (directly above the topmost visible channel each decoder reads), optionally reverse channel order (bottom-up), and drag decoder rows in the gutter to reorder them freely relative to channels and other decoders. Decoder placement, channel order reversal, and custom interleaved track order SHALL be persisted in remembered settings. Waveform rendering, Cmd/Ctrl+click hit-testing, hover tooltips, timing contract brackets, and causal trace arcs SHALL stay aligned to the reordered row Y-coordinates. Annotations SHALL be drawn as coloured boxes with text that is truncated with an ellipsis to fit, and without text when narrower than about 14 pixels.

#### Scenario: I²C rows placement
- **WHEN** an I²C decoder reads D1 and D2 with default Below signals placement
- **THEN** its Data and Events rows appear directly under D2

#### Scenario: Decodes above signals
- **WHEN** the user switches decoder row placement to Above signals with an I²C decoder on D1 and D2
- **THEN** its Data and Events rows appear directly above D1 and stay there across reloads

#### Scenario: Custom dragged decoder row order
- **WHEN** the user drags a decoder row above D0 in the gutter
- **THEN** that decoder row moves above D0 in both the gutter and waveform canvas, hit-testing stays aligned, and the custom order persists across reloads

### Requirement: Stacked decoder row grouping
When a decoder is stacked onto a parent decoder, its rows SHALL default to grouping directly beneath its parent decoder's rows when decoder placement is Below signals (or directly above when placement is Above signals), recursively for multi-stage stacks, with an indented `↳` indicator in the gutter so protocol hierarchy stays visually clear.

#### Scenario: Stacked child grouped beneath parent
- **WHEN** `eeprom24xx` is stacked onto an I²C decoder with default Below signals placement
- **THEN** `eeprom24xx`'s rows appear immediately beneath I²C's rows with a `↳` indicator in the gutter

### Requirement: Zoom to an annotation
While Cmd (macOS) or Ctrl (Windows and Linux) is held, the annotation on a decoder row under the pointer SHALL be highlighted, including when the key is pressed or released without moving the pointer. Cmd/Ctrl+click on an annotation SHALL zoom and pan the view so that the annotation is centred and fills the plot width except for a small margin on each side, within the normal zoom limits, and SHALL turn follow mode off. When the annotation is a merged block of narrow annotations, the whole block SHALL be framed. Cmd/Ctrl+click where there is no annotation SHALL change nothing. A modified click SHALL NOT start a pan or select a row in the decoded-data table.

#### Scenario: Frame a byte
- **WHEN** the user holds Cmd over a UART annotation and clicks
- **THEN** that annotation is centred and spans nearly the whole plot width, and follow mode is off

#### Scenario: Highlight follows the modifier key
- **WHEN** the pointer rests on an annotation and the user presses Cmd without moving
- **THEN** the annotation is highlighted, and the highlight clears when Cmd is released

#### Scenario: Frame a packet from far out
- **WHEN** the view is zoomed out so a burst of UART bytes is drawn as one merged block, and the user Cmd+clicks it
- **THEN** the view frames the whole burst, showing its individual bytes

#### Scenario: Empty space
- **WHEN** the user Cmd+clicks a decoder row where there is no annotation
- **THEN** the view does not change

#### Scenario: Very short annotation
- **WHEN** the user Cmd+clicks an annotation only a few samples long
- **THEN** the view zooms in as far as the zoom limit allows and centres it

#### Scenario: Plain click unchanged
- **WHEN** the user clicks an annotation without Cmd
- **THEN** the view does not zoom and the annotation is selected in the decoded-data table, as before

### Requirement: Zoom to a burst
While Cmd (macOS) or Ctrl (Windows and Linux) is held, the burst under the pointer on a channel row SHALL be highlighted, including when the key is pressed or released without moving the pointer. A burst SHALL be a run of transitions on that channel in which every gap between consecutive transitions is shorter than an idle threshold of a few pixels at the current zoom. The pointer is on a burst when it lies between its first and last transition, or within a couple of pixels of them. Cmd/Ctrl+click on a burst SHALL zoom and pan the view so that the burst is centred and fills the plot width except for the same margin used for annotations, within the normal zoom limits, and SHALL turn follow mode off. Cmd/Ctrl+click on a channel row where there is no burst SHALL change nothing. A modified click on a channel row SHALL NOT start a pan. Decoder rows SHALL keep the behaviour of "Zoom to an annotation".

#### Scenario: Frame a burst
- **WHEN** a channel with no decoder shows a burst of data between long idle stretches, and the user holds Cmd over the burst and clicks
- **THEN** the burst is centred and spans nearly the whole plot width, and follow mode is off

#### Scenario: Highlight follows the modifier key
- **WHEN** the pointer rests on a burst and the user presses Cmd without moving
- **THEN** the whole burst is highlighted, and the highlight clears when Cmd is released

#### Scenario: Pointer in a short gap inside a burst
- **WHEN** the pointer is over a gap between two transitions of a burst, and the gap is shorter than the idle threshold
- **THEN** the whole burst is highlighted, as if the pointer were on a transition

#### Scenario: Idle stretch
- **WHEN** the user Cmd+clicks a channel row on a stretch with no transitions within the idle threshold
- **THEN** the view does not change and no pan starts

#### Scenario: Single isolated transition
- **WHEN** the user Cmd+clicks next to a transition whose neighbours on both sides are further away than the idle threshold
- **THEN** the view does not change

#### Scenario: Refine after framing
- **WHEN** the user has framed a burst and its bytes are now separated by gaps wider than the idle threshold, and the user Cmd+clicks one byte
- **THEN** the view frames that byte

#### Scenario: Very short burst
- **WHEN** the user Cmd+clicks a burst only a few samples long
- **THEN** the view zooms in as far as the zoom limit allows and centres it

#### Scenario: Decoder rows unchanged
- **WHEN** the user Cmd+clicks an annotation on a decoder row
- **THEN** the annotation is framed as before

### Requirement: Glide when framing with Cmd/Ctrl+click
When Cmd/Ctrl+click frames an annotation (per "Zoom to an annotation") or a burst (per "Zoom to a burst"), the view SHALL move to the framed position as one continuous zoom and pan over a fraction of a second, passing through intermediate zoom levels rather than changing in a single frame. Longer moves SHALL take longer, but no move SHALL take more than about half a second, and the motion SHALL slow down as it arrives. When the target is far from the current view, the path SHALL zoom out on the way and back in, so that the start and the target are both briefly in sight. The view SHALL end exactly where the instant jump would have put it, within the normal zoom and pan limits. Follow mode SHALL turn off when the move starts.

Any other change to the view during the move, whether scroll or pinch zoom, dragging, keyboard zoom or pan, fit, or another navigation, SHALL stop the move at once and apply from the view as it is at that moment. A new Cmd/Ctrl+click during the move SHALL start a new move from the current view to the new target.

When the operating system's reduce-motion setting is on, Cmd/Ctrl+click SHALL change the view in a single step to the same framed position.

All other view changes (`F` and Cmd/Ctrl+0 fit, clicking a decoded-data table row, clicking the overview strip, edge navigation, `+`/`=` and `-`, scroll and pinch zoom, dragging, arrow keys, and follow mode during a live capture) SHALL remain instant.

#### Scenario: Glide into a packet
- **WHEN** the view is zoomed out and the user Cmd+clicks a decoded packet
- **THEN** the time-per-division readout passes through several intermediate values over a fraction of a second, and the view ends with the packet framed exactly as an instant jump would frame it

#### Scenario: Glide into a burst
- **WHEN** the user Cmd+clicks a burst on a channel row
- **THEN** the view glides to frame the burst, ending at the same position as an instant jump

#### Scenario: Far-off target
- **WHEN** the user Cmd+clicks a target whose framed view lies many screen widths from the current one
- **THEN** the view zooms out partway through the move and back in as it arrives

#### Scenario: User input takes over
- **WHEN** a glide is in progress and the user scrolls, drags, presses a zoom key or presses `F`
- **THEN** the glide stops immediately and the user's action applies from the view as it was at that moment, with no further animated frames

#### Scenario: Second Cmd+click during a glide
- **WHEN** a glide is in progress and the user Cmd+clicks another annotation
- **THEN** a new glide starts from the current view towards the new annotation

#### Scenario: Reduce motion
- **WHEN** the operating system's reduce-motion setting is on and the user Cmd+clicks an annotation
- **THEN** the view jumps to frame it in a single step, ending at the same position a glide would

#### Scenario: Already framed
- **WHEN** the user Cmd+clicks an annotation that is already framed exactly
- **THEN** the view does not change

#### Scenario: Other view changes stay instant
- **WHEN** the user presses `F`, clicks a decoded-data table row, clicks the overview strip, jumps to an edge, or presses `+` or `-`
- **THEN** the view changes in a single step, as before

### Requirement: Decoded-data table
A table SHALL list one decoder row's annotations with index, time and value, show the total row count (or "decoding…" while busy), and let the user switch decoder and row. It SHALL load only the visible part so that very long lists scroll smoothly. Clicking a table entry SHALL centre the waveform on that annotation, zooming in if it would be narrower than 24 pixels. Clicking an annotation on the waveform SHALL select and scroll to it in the table.

#### Scenario: Jump from table
- **WHEN** the user clicks a table entry
- **THEN** the waveform centres on that annotation and the entry is highlighted


### Requirement: Per-channel range statistics, anomaly hunter and unified markers
The Inspector SHALL unify Markers and Bookmarks into a single Markers tab alongside Stats, Issues, Diff, Contracts and Pipeline. The Stats tab SHALL display per-channel edge count, frequency, duty cycle and minimum pulse width over the active scoped marker pair when two or more markers are set, or the full capture otherwise. The Issues tab SHALL list detected protocol errors, warnings, runt pulses and clock period dropouts across the capture, and clicking an issue SHALL glide the view to its span. Holding Shift while placing or dragging any marker on the ruler SHALL snap to the nearest visible channel edge.

#### Scenario: Range statistics between selected markers
- **WHEN** the user places markers `A`, `B`, `C` around a capture, selects `B → C` as the scope pair, and opens the Stats tab
- **THEN** the Stats tab reports scope `Markers B → C` and shows the edge count, frequency and duty cycle for every channel in that span

#### Scenario: Jump to a detected anomaly
- **WHEN** a capture contains an I²C NACK or runt pulse and the user clicks it in the Issues tab
- **THEN** the waveform glides to frame that event

### Requirement: Non-destructive digital glitch filter
The top bar SHALL provide a Filter control that suppresses pulses narrower than a chosen sample threshold across the capture without modifying the raw samples, re-running active decoders and restoring the original raw capture when set back to Off.

#### Scenario: Filter out narrow glitches
- **WHEN** the user selects `< 3 samples` in the Filter popover on a noisy capture and later switches back to Off
- **THEN** pulses narrower than 3 samples disappear while active and reappear unchanged when turned Off

### Requirement: Channel ordering and colour customisation
The user SHALL be able to drag channel labels in the gutter to reorder channels and click a channel's colour bar to cycle its colour. Custom channel order SHALL be persisted in remembered settings.

#### Scenario: Reorder channels
- **WHEN** the user drags D3 onto D0 in the channel gutter
- **THEN** D3 moves above D0 in the gutter and waveform and keeps its position after restart

### Requirement: Multi-bit bus tracks and 4-state X/Z rendering
Simulation multi-bit vectors SHALL render as dedicated bus tracks with beveled diamond/trapezoid value spans, an inline per-bus radix selector (`Hex`, `Dec`, `Signed`, `Bin`, `ASCII`), `$scope` hover readouts, and dense transition coalescing when zoomed out. Scalar digital channels and multi-bit bus spans containing 4-state logic SHALL visibly distinguish `X` (unknown, red hatched band) and `Z` (high-impedance, amber floating midline) from standard `0` and `1` logic levels in both Dark and Light themes.

#### Scenario: Switch bus display radix
- **WHEN** a user loads an `.fst` simulation containing an 8-bit data bus and changes its gutter radix selector from `Hex` to `ASCII` or `Signed`
- **THEN** the bus diamond labels update immediately to display formatted ASCII or signed integer values

#### Scenario: Distinguish 4-state X and Z values
- **WHEN** a simulation contains scalar or bus intervals driven to `X` (unknown) or `Z` (high-impedance)
- **THEN** `X` intervals render as red hatched spans and `Z` intervals render as amber midline spans visibly distinct from `0` and `1`

### Requirement: Analog waveform tracks
The waveform view SHALL render analog channels as first-class tracks synchronized with digital zoom, pan, markers, and overview activity, displaying horizontal voltage gridlines, auto-scaled `V`/`mV` scale labels, min/max envelope rendering when zoomed out, raw polyline rendering when zoomed in, gutter range labels, color cycling, drag-to-reorder, and live hover voltage readout tooltips.

#### Scenario: Mixed-signal waveform display
- **WHEN** a capture contains synchronized digital and analog channels
- **THEN** analog tracks render below digital rows with voltage scale labels, live min/max waveform envelopes, and cursor hover voltage readouts
