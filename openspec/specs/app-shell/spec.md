# app-shell Specification

## Purpose
Provides the desktop app around the engine: the window, menus, keyboard shortcuts, status bar and notifications, and the restricted bridge through which the UI reaches the engine.

## Requirements

### Requirement: Restricted engine bridge
The UI SHALL reach the engine only through an allow-list of methods: list devices, rescan devices, `sigrok-cli` status, start, stop, clear, set glitch filter, status, render, samples, measure, find edge, burst at, channel stats, auto detect, detect UART baud, find anomalies, diagnostic report, add, update and remove decoders, decode, decoder rows, annotations, annotation page, filtered annotation page, annotation terminal, annotation index, segment page, segment detail, export annotations, load, save and export VCD. Any other method name SHALL be rejected with "Unknown engine method <name>". File dialogs, clipboard copy, opening the firmware folder and confirming a clear SHALL be separate, dedicated calls.

#### Scenario: Disallowed call
- **WHEN** the UI calls an engine method that is not on the allow-list
- **THEN** the call fails with "Unknown engine method <name>" and nothing runs

### Requirement: Menus
The File menu SHALL offer Open… (Cmd/Ctrl+O), Save As… (Cmd/Ctrl+S), Export VCD… (Cmd/Ctrl+E), Export Decoded CSV…, Export Decoded JSON…, Copy Diagnostic Report (Cmd/Ctrl+Shift+C) and Open Firmware Folder. The Capture menu SHALL offer Start / Stop (Cmd/Ctrl+R), Auto-Detect Protocols (Cmd/Ctrl+Shift+A), Command Palette… (Cmd/Ctrl+K), Zoom to Fit (Cmd/Ctrl+0) and Reset Capture Settings. Standard Edit, View and Window menus SHALL be present, plus the app menu on macOS.

#### Scenario: Open firmware folder
- **WHEN** the user chooses File → Open Firmware Folder
- **THEN** the app's user firmware folder opens in the system file manager

#### Scenario: Reset from the Capture menu
- **WHEN** the user opens the Capture menu
- **THEN** it lists Start / Stop, Zoom to Fit and Reset Capture Settings

### Requirement: Keyboard shortcuts
Space SHALL start or stop a capture. Shortcuts SHALL be ignored while typing in a text field, select or text area, and plain-key shortcuts SHALL be ignored while Cmd or Ctrl is held. The status bar SHALL list the main shortcuts.

#### Scenario: Typing a channel name
- **WHEN** the user types a space while renaming a channel
- **THEN** the space goes into the name and no capture starts

### Requirement: Top bar
The top bar SHALL offer a device picker with a rescan button, a sample-rate picker limited to the device's rates, a duration picker (1 ms, 10 ms, 100 ms, 500 ms, 1 s, 2 s, 5 s, 10 s, 30 s, or Until stopped) showing each option's sample count, the trigger chip, the glitch filter chip, the selected device's note, an appearance theme switcher (Dark, Light, System), a command palette button, a diagnostic report button, an open-file button, a clear button, and a restrained high-contrast capture button. These capture pickers SHALL be disabled while a capture is in progress. The capture button SHALL show Start, Stop, Armed while waiting for a trigger, or the progress message while starting, and SHALL fill in proportion to progress towards the sample limit.

#### Scenario: Progress fill
- **WHEN** a 1 s capture is half complete
- **THEN** the capture button is half filled

### Requirement: Device selection
On launch, and every 3 seconds while no capture is in progress, the UI SHALL refresh the device list. If the selected device disappears, the first listed device SHALL be selected. Selecting a device SHALL keep the current sample rate if the device supports it, and otherwise use the device's default rate. It SHALL reset the channel list if the channel count differs.

#### Scenario: Board plugged in
- **WHEN** an FX2 board is plugged in while the demo device is selected
- **THEN** the board appears in the device picker within about 3 seconds and the demo stays selected

### Requirement: Status bar and notifications
The status bar SHALL show the acquisition state (Ready, Starting, Waiting for trigger, Capturing, Done with a subtle neutral/muted completion indicator, Error), and, once samples exist, the sample count and time per grid division without duplicating the top bar's sample rate or duration controls. Errors from actions and failed captures SHALL appear as a notification in the status bar for 4 seconds.

#### Scenario: Capture error
- **WHEN** a capture ends in the `error` state with a message
- **THEN** the message appears as a notification in the status bar

### Requirement: Empty state
With no samples and no running capture, the waveform SHALL show "No capture yet" (or "Waiting for trigger…" while armed) and a hint to press Space to start or Cmd+O to open a `.sr` file. This includes after the capture is cleared.

#### Scenario: First launch
- **WHEN** the app starts
- **THEN** the waveform shows "No capture yet" with the start and open hints

#### Scenario: After a clear
- **WHEN** the user clears a capture
- **THEN** the waveform shows "No capture yet" with the start and open hints

### Requirement: Automation hook for development
When the `EDGEWISE_CDP_PORT` environment variable is set, the app SHALL expose the Chrome DevTools Protocol on that port so automated UI checks can drive it.

#### Scenario: Automated UI check
- **WHEN** the app is launched with `EDGEWISE_CDP_PORT=9333`
- **THEN** a DevTools client can connect on port 9333

### Requirement: Remembered capture settings
The app SHALL remember the capture settings whenever they change and restore them the next time it launches. The remembered settings SHALL be the selected device, sample rate, duration, pre-trigger percentage, "Until stopped" pre-trigger time, each channel's name, colour, visibility and trigger condition, and the decoders with their settings and visibility. If the remembered device is connected at launch (or, for an FX2 board, a board of the same model), it SHALL be selected; otherwise the first listed device SHALL be selected. The other settings SHALL be kept where they still apply to the selected device: the sample rate only if the device supports it (otherwise the device's default rate), channel settings only for channels the device has (other channels get default settings), and decoders only if every channel they read exists on the device. A remembered pre-trigger percentage or time outside its slider's range SHALL be replaced by its default. Opening a `.sr` file SHALL still take channel names from the file. If the saved settings are missing or unreadable, the app SHALL start with the default settings.

#### Scenario: Restart with the same board
- **WHEN** the user selects a board, sets 24 MHz, 1 s, 30% pre-trigger, renames D0 to "TX", hides D7, sets a rising trigger on D2, adds a UART decoder on D0 at 9600 baud, and restarts the app with the board still connected
- **THEN** the board is selected with 24 MHz, 1 s and 30% pre-trigger, D0 is named "TX", D7 is hidden, D2 has a rising trigger, and a UART decoder on D0 at 9600 baud is listed in the Analyzers panel

#### Scenario: Restart with an "Until stopped" pre-trigger time
- **WHEN** the user sets "Until stopped" with a 250 ms pre-trigger time and restarts the app
- **THEN** the duration is "Until stopped" and the Pre-trigger slider shows 250 ms

#### Scenario: Remembered device not connected
- **WHEN** the app restarts and the remembered board is not connected, and the demo device is the first listed device
- **THEN** the demo device is selected, the remembered sample rate is kept if the demo device supports it and the demo device's default rate is used otherwise, and the channel names, trigger conditions and decoders that fit its channels are restored

#### Scenario: Fewer channels than remembered
- **WHEN** settings were remembered with a 16-channel device and the app restarts with only an 8-channel device available
- **THEN** D0–D7 keep their remembered settings, and a decoder that reads D12 is not restored

#### Scenario: Opening a file after restore
- **WHEN** remembered channel names have been restored and the user opens a `.sr` file with its own channel names
- **THEN** the channel labels show the file's channel names

#### Scenario: Unreadable saved settings
- **WHEN** the saved settings cannot be read
- **THEN** the app starts with the default settings and no error is shown

### Requirement: Reset capture settings
The Capture menu SHALL offer Reset Capture Settings. Choosing it SHALL select the first listed device and set 20 MHz if the device supports it (otherwise the device's default rate), a 100 ms duration, 10% pre-trigger, a 100 ms "Until stopped" pre-trigger time, `D<n>` channel names with default colours, all channels visible, no trigger conditions and no decoders, and SHALL replace the remembered settings with these defaults. It SHALL be ignored while a capture is in progress and SHALL NOT change the current capture.

#### Scenario: Reset after customising
- **WHEN** the user has renamed channels, set a trigger and added decoders, then chooses Capture → Reset Capture Settings and restarts the app
- **THEN** the channels are named `D0`, `D1`, …, no trigger is set, no decoders are listed, and duration is 100 ms, both right after the reset and after the restart

#### Scenario: Reset restores the "Until stopped" pre-trigger time
- **WHEN** the user has set a 700 ms "Until stopped" pre-trigger time and chooses Capture → Reset Capture Settings
- **THEN** switching the duration to "Until stopped" shows a 100 ms pre-trigger

### Requirement: Device scanning
At launch, and when the user presses the rescan button, the UI SHALL ask for a full device scan, which includes the sigrok scan, and SHALL use the resulting list as a device refresh. The regular 3-second refresh SHALL only list devices and SHALL NOT start a sigrok scan. The app SHALL stay responsive while a scan runs, and the rescan button SHALL be disabled until the scan finishes. At launch, remembered capture settings SHALL be fitted to the list from the full scan, so a remembered sigrok device that is connected is selected. When the app is started with the `EDGEWISE_SIGROK_CLI` environment variable set, its value SHALL be given to the engine as the `sigrok-cli` path.

#### Scenario: Rescan finds a new sigrok device
- **WHEN** a DSLogic is plugged in with `sigrok-cli` installed and the user presses the rescan button
- **THEN** the DSLogic appears in the device picker once the scan finishes, and the selected device does not change

#### Scenario: Sigrok device plugged in without a rescan
- **WHEN** a DSLogic is plugged in and the user does not press rescan
- **THEN** it does not appear on the 3-second refresh

#### Scenario: Remembered sigrok device at launch
- **WHEN** the app restarts with a remembered sigrok device still connected
- **THEN** that device is selected after the launch scan, with its remembered settings

#### Scenario: Window stays responsive during a slow scan
- **WHEN** a rescan takes several seconds
- **THEN** the waveform can still be panned and zoomed, and the rescan button is disabled until the scan finishes

### Requirement: Clear the capture
The top bar SHALL offer a Clear button next to the capture button. It SHALL be an icon-only button styled like the open-file button, so it is less prominent than the capture button, with a "Clear capture" tooltip. It SHALL be disabled while a capture is in progress and when there are no samples. Pressing it SHALL open a confirmation dialog titled "Clear the capture?" that says the captured samples will be discarded, with Clear and Cancel buttons, where Cancel is the default. Choosing Clear SHALL clear the capture: the waveform SHALL show the empty state, the status bar SHALL show Ready with no sample count, and the time markers, hover measurement and decoder annotations SHALL be removed. The capture settings, channel settings and configured decoders SHALL be kept. Choosing Cancel SHALL change nothing.

#### Scenario: Clear after a demo capture
- **WHEN** the user captures from the demo device, presses Clear and chooses Clear in the dialog
- **THEN** the waveform shows "No capture yet", the status bar shows Ready with no sample count, and no new capture starts

#### Scenario: Cancel the clear
- **WHEN** the user presses Clear and chooses Cancel
- **THEN** the capture, markers and status bar are unchanged

#### Scenario: Decoders survive a clear
- **WHEN** a UART decoder is configured, a capture shows its annotations, and the user clears the capture
- **THEN** the decoder is still listed in the Analyzers panel with its settings, and no annotations are shown

#### Scenario: Nothing to clear
- **WHEN** the app has just launched with no capture, or a capture is in progress
- **THEN** the Clear button is disabled

### Requirement: Command palette
Pressing Cmd/Ctrl+K or clicking the command icon in the top bar SHALL open a keyboard-searchable command palette providing quick access to auto-detection, adding any protocol analyzer, glitch filtering, inspector tabs, bookmarks, file/export actions, diagnostic report copy, appearance theme switching and capture controls.

#### Scenario: Run an action from the command palette
- **WHEN** the user presses Cmd/Ctrl+K, types "PWM" and presses Enter
- **THEN** the command palette closes and a PWM analyzer is added

### Requirement: Appearance theme
The app SHALL let the user switch between Dark, Light, and System themes from the top bar and the command palette, persist the chosen theme across launches, follow OS color-scheme changes while in System mode, and maintain clear contrast across waveforms, decoded pills, gridlines, overview strip, and inspector panels in both Dark and Light themes.

#### Scenario: Switch to Light theme and persist across restart
- **WHEN** the user selects Light in the top-bar appearance switcher and relaunches the app
- **THEN** the UI and waveform canvas render with the Light palette both immediately and after restart
