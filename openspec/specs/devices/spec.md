# devices Specification

## Purpose
Discovers the capture sources available to Edgewise and describes each one's channels, sample rates and readiness, including loading firmware onto FX2 boards that need it.

## Requirements

### Requirement: Device listing
The system SHALL list connected native boards (FX2, Saleae, Sipeed SLogic, Raspberry Pi Pico, dedicated OLS, and paired/connected SUMP serial analyzers), then sigrok devices, then the built-in demo device. Each entry SHALL report id, name, driver, channels, sample rates, default sample rate, and optional note; serial SUMP devices SHALL also report `maxSamples`, `portName`, `baudRate`, and optional USB identity (`vid`, `pid`, `serialNumber`, `paired`).

#### Scenario: No hardware connected
- **WHEN** devices are listed, no supported USB board is connected, and the sigrok scan found nothing or `sigrok-cli` is not installed
- **THEN** the list contains only the demo device

#### Scenario: Board connected
- **WHEN** a supported FX2 board is connected
- **THEN** it appears in the list before the demo device, with driver `fx2lafw`

#### Scenario: FX2 board and sigrok device connected
- **WHEN** an FX2 board is connected, `sigrok-cli` is installed, and the sigrok scan found the FX2 board and a DSLogic
- **THEN** the list is the FX2 board with driver `fx2lafw`, then the FX2 board and the DSLogic with driver `sigrok`, then the demo device

### Requirement: Demo device
The system SHALL provide an 8-channel demo device that streams a repeating 20 ms synthetic pattern in real time: UART at 115200 baud on D0, I²C at 400 kHz on D1 (SCL) and D2 (SDA), SPI at 2 MHz on D3 (clock), D4 (MOSI), D5 (MISO) and D6 (chip select, active low), and 10 kHz PWM with a sweeping duty cycle on D7. Its sample rates SHALL be 4, 8, 10, 20, 25, 50 and 100 MHz, with 20 MHz as the default.

#### Scenario: Demo pattern decodes
- **WHEN** the demo device is captured at 20 MHz and decoded with matching UART, I²C and SPI settings
- **THEN** the UART text begins "Hello", the I²C data reads `Write 0x50, 0x10, 0xDE, 0xAD, Write 0x50, 0x10, Read 0x50, 0xBE, 0xEF`, and the first SPI MISO words read `0xFF, 0xEF, 0x40, 0x18`

#### Scenario: Demo streams in real time
- **WHEN** a capture runs on the demo device
- **THEN** samples arrive at the selected sample rate in wall-clock time, in blocks of about 10 ms

### Requirement: Supported FX2 boards
The system SHALL recognise these boards by USB vendor and product id: Saleae Logic clone (0925:3881), Cypress FX2 (04b4:8613), sigrok FX2 LA 8ch (1d50:608c) and 16ch (1d50:608d), and CWAV USBee AX (08a9:0014), DX (08a9:0015), SX (08a9:0009) and ZX (08a9:0005). DX and the 16ch LA SHALL report 16 channels; the others SHALL report 8. FX2 boards SHALL offer sample rates from 20 kHz to 24 MHz (20k, 25k, 50k, 100k, 200k, 250k, 500k, 1M, 2M, 3M, 4M, 6M, 8M, 12M, 16M, 24M), defaulting to 24 MHz.

#### Scenario: Stable id across re-enumeration
- **WHEN** a board re-enumerates on the same physical USB port (for example after firmware upload)
- **THEN** its device id is unchanged

#### Scenario: Unsupported sample rate
- **WHEN** a capture is started on an FX2 board at a rate that cannot be derived from its 48 MHz or 30 MHz clock
- **THEN** the capture ends in state `error` with the message "Unsupported sample rate <rate>"

### Requirement: Firmware readiness note
For an FX2 board that is not yet running fx2lafw firmware, the device entry SHALL carry a note: "Firmware will be uploaded on first capture" if the matching `.fw` file was found, or "Needs <file> in a firmware folder" if it was not. When the file was not found, the device entry SHALL also report the missing file's name in a separate field, so the UI does not have to read the note. A board already running fx2lafw SHALL have no note and no missing file.

#### Scenario: Firmware file missing
- **WHEN** a bare FX2 board is listed and its firmware file is in none of the firmware folders
- **THEN** its note names the missing `.fw` file
- **AND** its missing-firmware field holds the same file name

#### Scenario: Firmware file found
- **WHEN** a bare FX2 board is listed and its firmware file is in a firmware folder
- **THEN** its note is "Firmware will be uploaded on first capture" and its missing-firmware field is empty

### Requirement: Firmware folders
The system SHALL search for firmware, in order, in: the app's user firmware folder (created at startup), the app's bundled firmware folder, the `sigrok-firmware` folder inside any installed PulseView app in `/Applications`, `/opt/homebrew/share/sigrok-firmware`, `/usr/local/share/sigrok-firmware`, `/usr/share/sigrok-firmware`, and `~/.local/share/sigrok-firmware`. Folders that do not exist SHALL be ignored. When more than one folder holds the file a board needs, the system SHALL use the one found first in this order.

#### Scenario: PulseView installed
- **WHEN** PulseView is installed in `/Applications` with its bundled firmware
- **THEN** Edgewise can upload firmware to a bare board without the user copying any files

#### Scenario: User firmware takes precedence
- **WHEN** the user firmware folder and the bundled firmware folder both hold the file a bare board needs
- **THEN** the firmware uploaded to the board is the copy from the user firmware folder

### Requirement: Firmware upload
When a capture starts on a board without fx2lafw firmware, the system SHALL upload the matching firmware to the board's RAM, report "Uploading firmware…" as progress, wait up to 5 seconds for the board to re-enumerate, and then continue the capture. Only fx2lafw firmware major version 1 SHALL be accepted. If the matching firmware file is in none of the firmware folders when the engine starts the capture (for example, it was removed after the device list), the capture SHALL fail with "Firmware <file> not found."

#### Scenario: Upload succeeds
- **WHEN** a capture starts on a bare board whose firmware file is available
- **THEN** the status message shows "Uploading firmware…" and the capture proceeds once the board re-enumerates

#### Scenario: Firmware file removed after listing
- **WHEN** the engine starts a capture on a bare board whose firmware file is in none of the firmware folders
- **THEN** the capture ends in state `error` with the message "Firmware <file> not found."

#### Scenario: Board does not come back
- **WHEN** the board does not re-enumerate within 5 seconds after upload
- **THEN** the capture fails with "Device did not re-enumerate after firmware upload"

#### Scenario: Wrong firmware version
- **WHEN** the board reports an fx2lafw major version other than 1
- **THEN** the capture fails with "Unsupported fx2lafw firmware version <major>.x"

### Requirement: Choose firmware folder on start
When the user starts a capture on a board whose device entry reports a missing firmware file, the app SHALL NOT start the capture yet. It SHALL show a dialog titled "Firmware <file> not found" that says to download sigrok-firmware-fx2lafw and choose the folder containing the `.fw` files, with the buttons Choose Folder… and Cancel. Choose Folder… SHALL open a folder picker. If the chosen folder contains the missing file, the app SHALL copy every `.fw` file in that folder into the app's user firmware folder, search the firmware folders again, re-list the devices and start the capture. If it does not, the dialog SHALL show again and name the folder and the missing file. Cancel in either the dialog or the folder picker SHALL leave the capture not started, with no error.

#### Scenario: Chosen folder has the firmware
- **WHEN** the user starts a capture on a bare board whose firmware file is missing, chooses Choose Folder…, and picks a folder that contains the file
- **THEN** the folder's `.fw` files are copied into the user firmware folder, the board's missing-firmware field is empty after the re-list, and the capture starts
- **AND** on the next launch the board is listed with "Firmware will be uploaded on first capture"

#### Scenario: Chosen folder lacks the firmware
- **WHEN** the user picks a folder that does not contain the missing file
- **THEN** nothing is copied and the dialog shows again, naming the folder and the file

#### Scenario: Cancel
- **WHEN** the user chooses Cancel in the dialog or closes the folder picker without choosing
- **THEN** no capture starts and no error is shown

#### Scenario: Firmware already available
- **WHEN** the user starts a capture on a device with no missing firmware file
- **THEN** no dialog is shown and the capture starts as usual

### Requirement: Finding sigrok-cli
The system SHALL look for a `sigrok-cli` executable in this order: the directories on `PATH`, `/opt/homebrew/bin`, `/usr/local/bin`, and on Windows `Program Files\sigrok\sigrok-cli`. If a `sigrok-cli` path has been given to the engine, the system SHALL use only that path and SHALL NOT search. For the executable it finds, the system SHALL record its version and the hardware drivers it reports. On request, the system SHALL report either the path and version of the `sigrok-cli` in use, or that none was found together with the address of sigrok's download page. If no working `sigrok-cli` is found, the device list SHALL be exactly what it would be without this feature.

#### Scenario: sigrok-cli on PATH
- **WHEN** `sigrok-cli` 0.7.2 is installed on `PATH`
- **THEN** the reported status gives its path and version 0.7.2

#### Scenario: Path given to the engine
- **WHEN** a path to a vendor build of `sigrok-cli` is given to the engine and another `sigrok-cli` is on `PATH`
- **THEN** the given build is the one used and reported

#### Scenario: sigrok-cli not installed
- **WHEN** no `sigrok-cli` can be found or run
- **THEN** the device list is unchanged and the reported status says it was not found and gives the download page

### Requirement: Native Sipeed SLogic analyzers
Edgewise SHALL natively detect connected Sipeed SLogic Combo 8 (`359f:3000` and legacy `359f:0300`, 8ch up to 160 MHz) and SLogic16U3 (`359f:3031`, 16ch up to 800 MHz on USB 3.0) boards via `nusb` without requiring `sigrok-cli`. Captures SHALL configure the appropriate channel tier, stream bulk IN transfers cleanly with sample unpacking, and stop cleanly.

#### Scenario: SLogic16U3 on USB 3.0 vs USB 2.0
- **WHEN** a Sipeed SLogic16U3 is connected on USB 3.0 vs USB 2.0
- **THEN** USB 3.0 advertises rates up to 800 MHz (default 100 MHz), while USB 2.0 caps rates to the 320 Mbit/s link budget (up to 80 MHz, default 20 MHz)

### Requirement: Programmable logic voltage threshold
When a connected device advertises a programmable input voltage threshold range (such as SLogic16U3's 0.0–6.0 V in 0.1 V steps), the TopBar SHALL display a Threshold selector, persist the selected voltage across launches, and pass it to the device driver when starting captures.

#### Scenario: Threshold persisted across launches
- **WHEN** a user selects 1.8 V on a SLogic16U3 and restarts Edgewise
- **THEN** the Threshold selector restores 1.8 V and configures the SLogic16U3 threshold DAC accordingly on the next capture

### Requirement: Sigrok scan
The system SHALL scan through `sigrok-cli` only for the sigrok drivers on an allow-list of logic-analyzer drivers that the found `sigrok-cli` also reports. The allow-list SHALL contain `fx2lafw`, so an FX2 board is offered both through its native driver and through `sigrok-cli`, and the user can choose either. The allow-list SHALL NOT contain sigrok's `demo` driver. A comma-separated list of driver names in the `EDGEWISE_SIGROK_DRIVERS` environment variable SHALL be added to the allow-list. The scan SHALL run at launch and when the user asks for a rescan, and never as part of the regular device refresh. Its result SHALL be kept and reused by every device listing until the next scan. A driver whose scan takes longer than 10 seconds SHALL be treated as having found nothing, and the rest of the scan SHALL still complete.

#### Scenario: FX2 board connected with sigrok-cli installed
- **WHEN** an FX2 board is connected and a scan runs
- **THEN** the board appears twice: once with driver `fx2lafw` and once with driver `sigrok`, and a capture can be started on either

#### Scenario: FX2 board connected without sigrok-cli
- **WHEN** an FX2 board is connected and no `sigrok-cli` is found
- **THEN** the board appears exactly once, with driver `fx2lafw`

#### Scenario: Regular refresh
- **WHEN** the device list refreshes on its 3-second interval
- **THEN** `sigrok-cli` is not run, and the sigrok devices from the last scan are listed

#### Scenario: Demo driver added for a check
- **WHEN** the app is launched with `EDGEWISE_SIGROK_DRIVERS=demo` and `sigrok-cli` installed
- **THEN** sigrok's demo device is listed through the fallback

#### Scenario: Slow serial driver
- **WHEN** one allow-listed driver has not finished scanning after 10 seconds
- **THEN** that driver contributes no devices, and devices found by the other drivers are listed

### Requirement: Sigrok device entries
Each device found by the sigrok scan SHALL be listed with an id that names the sigrok driver and, if sigrok reports one, the connection, so the same device gets the same id on every scan. The entry SHALL have the device description sigrok reports as its display name, driver `sigrok`, the note "via sigrok-cli <version>", a channel count equal to its number of logic channels, and the sample rates sigrok reports for it. When sigrok reports a range of rates instead of a list, the entry SHALL offer the rates in that range from the series 1, 2, 5 × 10ⁿ Hz, plus the range's upper end. The default sample rate SHALL be the highest offered rate that is no more than 24 MHz, or the lowest offered rate if every rate is higher. A device with more than 64 logic channels SHALL be listed with 64 channels and SHALL capture its first 64, and its note SHALL say that only the first 64 channels are captured. Analog channels SHALL be ignored.

#### Scenario: DSLogic found
- **WHEN** the scan finds a DSLogic Plus on USB connection 1.7 with `sigrok-cli` 0.7.2
- **THEN** it is listed with driver `sigrok`, 16 channels, the sample rates sigrok reports, and the note "via sigrok-cli 0.7.2"

#### Scenario: Stable id across scans
- **WHEN** the same sigrok device is found by two scans on the same connection
- **THEN** both scans give it the same id

#### Scenario: Device with analog channels
- **WHEN** the scan finds sigrok's demo device, which has 8 logic and 5 analog channels
- **THEN** it is listed with 8 channels

#### Scenario: Rate range
- **WHEN** sigrok reports that a device supports any rate from 1 kHz to 50 MHz
- **THEN** the entry offers 1 kHz, 2 kHz, 5 kHz, 10 kHz, … 10 MHz, 20 MHz and 50 MHz, and defaults to 20 MHz

### Requirement: Capture through sigrok-cli
Starting a capture on a sigrok device SHALL run `sigrok-cli` for that device with its logic channels and the chosen sample rate, and stream its samples into the capture as they arrive. Sample limit, software trigger and pre-trigger SHALL behave as they do for other devices. Lines that `sigrok-cli` writes to its log while starting, such as firmware upload, SHALL be shown as the progress message. Stopping, or reaching the sample limit, SHALL end `sigrok-cli` and return within about 1 second, keeping every sample received. If `sigrok-cli` exits before sending any samples, the capture SHALL end in state `error` with the last line it logged. If it sends no samples within 10 seconds of starting, the capture SHALL end in state `error` with "sigrok-cli sent no data".

#### Scenario: Timed capture
- **WHEN** a 100 ms capture at 1 MHz runs on a sigrok device
- **THEN** it ends in state `done` with 100 000 samples

#### Scenario: Stop an open-ended capture
- **WHEN** the user stops an open-ended capture on a sigrok device
- **THEN** the capture is in state `done` within about 1 second and the samples captured so far remain viewable

#### Scenario: Triggered capture
- **WHEN** a 100 000-sample capture on a sigrok device has a rising-edge trigger on D0 and a pre-trigger of 10%
- **THEN** the state is `waiting` until D0 rises, and the capture ends in `done` with 100 000 samples and the trigger at the first rising edge of D0, preceded by up to 10 000 samples

#### Scenario: sigrok-cli fails to open the device
- **WHEN** `sigrok-cli` logs an error and exits without sending samples
- **THEN** the capture ends in state `error` and the message is that logged line

### Requirement: Bundled fx2lafw firmware
Every installer (macOS, Linux and Windows) SHALL ship, in the app's bundled firmware folder, the `.fw` files from one pinned sigrok-firmware-fx2lafw release, including a file for every FX2 board the app supports. The same folder SHALL hold fx2lafw's license text, the complete source release that matches the shipped `.fw` files, and a note naming the release and naming that bundled source release as the firmware's source. Building an installer SHALL fail if the downloaded binary or source release does not match the pinned one, or if the bundled firmware folder lacks any of these files.

#### Scenario: Fresh install with a bare board
- **WHEN** the app is installed on a machine with no sigrok firmware anywhere, its user firmware folder is empty, and a bare Saleae clone is plugged in
- **THEN** the board is listed with "Firmware will be uploaded on first capture" and no missing firmware file
- **AND** the first capture shows "Uploading firmware…" and succeeds without any dialog or user step

#### Scenario: License and source ship with the firmware
- **WHEN** a user opens the bundled firmware folder of an installed app
- **THEN** it contains fx2lafw's license text and the source release that matches the shipped `.fw` files
- **AND** it contains a note naming that bundled source release as the firmware's source, so getting the source needs no network access

#### Scenario: Download does not match the pinned release
- **WHEN** an installer is built and the downloaded firmware binary release or source release does not match the pinned release
- **THEN** the build fails and no installer is produced

### Requirement: Automated Windows WinUSB driver setup
On Windows, Edgewise SHALL bundle a `libwdi`-based WinUSB provisioning helper (`edgewise-winusb.exe`) scoped strictly to Edgewise's supported FX2 and Saleae analyzer VID:PIDs, and the Windows NSIS installer SHALL offer an opt-in checkbox to provision WinUSB for those analyzers during installation. When Edgewise detects a supported FX2 or Saleae board on Windows that lacks a WinUSB driver binding, the UI SHALL display a clear prompt with a one-click "Install USB driver" action (requesting UAC elevation) instead of a raw OS error, rescan automatically after installation, and allow capturing without restarting the app or running Zadig. Attempting driver installation for a board already bound to WinUSB SHALL be a safe no-op, and unknown or non-analyzer USB devices SHALL be refused.

#### Scenario: Missing WinUSB driver on Windows
- **WHEN** a supported FX2 or Saleae board is connected on Windows without a WinUSB driver binding
- **THEN** the device entry reports that it needs the WinUSB driver and the UI displays an "Install USB driver" prompt instead of a raw OS error

#### Scenario: One-click driver installation and automatic rescan
- **WHEN** the user clicks "Install USB driver" and approves UAC elevation
- **THEN** Edgewise binds WinUSB for that supported VID:PID, automatically rescans devices until the board is ready, and allows capturing without restarting the app

#### Scenario: Already bound to WinUSB is a safe no-op
- **WHEN** driver installation is requested for a supported board that is already bound to WinUSB
- **THEN** the helper makes no driver changes and exits cleanly

#### Scenario: Non-analyzer USB device refused
- **WHEN** driver installation is requested for a VID:PID not in Edgewise's supported analyzer list
- **THEN** the helper refuses the request without modifying any driver

### Requirement: Native Raspberry Pi Pico drivers
The system SHALL natively detect and capture from Raspberry Pi Pico and Pico 2 logic analyzer boards running `sigrok-pico` or `gusmanb/logicanalyzer` (V6.0+) firmware over USB CDC serial without requiring `sigrok-cli` or Windows WinUSB driver installation. Candidate USB CDC serial ports SHALL be probed non-destructively, cached across periodic device refreshes, and never probed while actively capturing; unrelated USB serial adapters SHALL NOT be probed. Both drivers SHALL support selecting valid sample rates, fixed-duration and until-stopped captures, Edgewise software triggers, and clean cancellation. Unplugging a Pico board mid-capture SHALL report a clear disconnect error and preserve all samples received before disconnect.

#### Scenario: sigrok-pico board auto-detected
- **WHEN** a Raspberry Pi Pico running `sigrok-pico` firmware is connected over USB CDC serial and answers the identify probe with `SRPICO,A031D21,02`
- **THEN** it is listed before sigrok and demo devices with driver `sigrok-pico`, 21 digital channels, sample rates from 5 kHz to 120 MHz, and `needs_winusb_driver` set to `false`

#### Scenario: gusmanb Pico board auto-detected
- **WHEN** a Raspberry Pi Pico or Pico 2 running `gusmanb/logicanalyzer` V6.0+ firmware is connected over USB CDC serial (`1209:3020` or Pico CDC) and answers the framed identify command with its version, `FREQ`, `BLASTFREQ`, `BUFFER`, and `CHANNELS` lines
- **THEN** it is listed before sigrok and demo devices with driver `gusmanb`, its reported digital channel count, its supported sample rates, and `needs_winusb_driver` set to `false`

#### Scenario: Capture and clean stop without sigrok-cli
- **WHEN** a user starts a fixed-duration, until-stopped, or triggered capture on a native `sigrok-pico` or `gusmanb` Pico device without `sigrok-cli` installed
- **THEN** samples are decoded into Edgewise's packed digital storage format, Edgewise triggers function as on other native devices, and stopping ends the capture cleanly while leaving the device ready for the next capture

#### Scenario: Mid-capture disconnect preserves samples
- **WHEN** a `sigrok-pico` or `gusmanb` Pico board is unplugged after streaming samples mid-capture
- **THEN** the capture ends in state `error` with a clear disconnect message stating that captured data was kept, and all samples received before disconnect remain in the capture

#### Scenario: Non-analyzer serial port ignored
- **WHEN** a non-Pico USB serial adapter (such as FTDI or CP210x) or a RP2040 board not running `sigrok-pico` or `gusmanb` firmware is connected
- **THEN** it does not appear in the device list

### Requirement: Native OLS / SUMP serial logic analyzers
The system SHALL provide a native serial driver (`sump`) for OLS/SUMP logic analyzers without requiring `sigrok-cli`. Automatic scanning SHALL probe only dedicated OpenBench Logic Sniffer (`04d8:fc92`) ports and user-paired USB `(vid, pid, serialNumber)` ports (cached and guarding active captures), and SHALL NEVER blind-probe unpaired generic serial adapters or pulse DTR/RTS on open or close (on Unix, `HUPCL` SHALL be cleared via `tcgetattr`/`tcsetattr` so closing the port does not drop DTR and reset FTDI/Propeller boards such as JTAGulator). Manual connect and uncached `sump:<port>` opens SHALL support auto baud (`0` → `115200`, then `921600`) and filtered USB-first serial port listing. Before transmitting capture commands (`0xC0..C2` → `0x80` → `0x81` → `0x82` → `0x01`), capture startup SHALL verify SUMP readiness via a stoppable `5×0x00` + `0x02` (`CMD_ID`) retry loop and distinguish readiness failure from zero-byte post-`CMD_RUN` timeouts. When a software trigger is armed, SUMP captures SHALL re-arm across shots reusing the same open serial handle until the trigger fires and fills or the capture is stopped; unarmed captures SHALL remain single-shot. If any single-shot driver finishes cleanly with an armed software trigger and zero samples (not manually stopped), the engine SHALL finish in state `done` with `"Trigger did not fire before capture ended"`.

#### Scenario: Arbitrary USB-UART adapters are never blind-probed
- **WHEN** an unpaired FTDI (`0403:6001`), CP210x, or CH340 serial adapter is plugged in and devices are listed or refreshed automatically
- **THEN** Edgewise does not open or send any probe bytes to that serial port, and it does not appear in the device list until the user explicitly connects or pairs it

#### Scenario: Dedicated OpenBench Logic Sniffer auto-detected zero-click
- **WHEN** a dedicated OpenBench Logic Sniffer (`04d8:fc92`) is connected over USB serial
- **THEN** `devices::list` automatically probes it with auto baud (`115200` → `921600`), caches the result across periodic refreshes without re-probing idle or active ports, and lists it with `vid: 0x04d8` and `pid: 0xfc92`

#### Scenario: Paired USB serial analyzer auto-reconnects across port renames
- **WHEN** a user pairs a USB serial SUMP device by `(vid, pid, serialNumber)` via `setPairedSerialDevices` and later replugs it under a different OS port name (e.g. `COM5` → `COM7`)
- **THEN** Edgewise matches the device by `(vid, pid, serialNumber)`, automatically probes only that matched port, and registers it with `paired: true`

#### Scenario: Unresponsive or busy paired device reports actionable issue
- **WHEN** a paired USB serial device is physically present but fails to open (`busy` or `open_failed`) or does not reply to SUMP (`no_sump_response`)
- **THEN** `listPairedSerialIssues` reports an actionable issue naming the device and port, caches the failure across periodic refreshes, retries immediately on `rescanDevices`, and clears the issue once connected, unplugged, or forgotten

#### Scenario: Auto baud falls back from 115200 to 921600
- **WHEN** `connectSerialDevice(portName, 0)` is called on a SUMP device running at 921600 baud
- **THEN** Edgewise probes `115200` first, falls back to `921600`, and returns the matched `baudRate: 921600` on `DeviceInfo`

#### Scenario: Serial port listing filters system noise and marks USB ports
- **WHEN** `listSerialPorts` enumerates host serial ports
- **THEN** Bluetooth ports, macOS `/dev/tty.*`, `/dev/cu.Bluetooth-*`, `/dev/cu.debug-console`, `/dev/cu.wlan-debug`, and bare unknown Linux `/dev/ttyS*` ports are filtered out, and USB serial ports appear first with `isUsb: true`

#### Scenario: Unix SUMP open clears HUPCL to prevent DTR reset on close
- **WHEN** Edgewise opens a SUMP serial port on macOS or Linux
- **THEN** it opens with `preserve_dtr_on_open()`, clears `HUPCL` in `termios.c_cflag` via `tcgetattr`/`tcsetattr(TCSANOW)` without toggling DTR/RTS, and records the `OPEN` and `CLOSE` events with `hupcl_cleared` in the hardware trace

#### Scenario: JTAGulator PropSUMP handshake and metadata parsing
- **WHEN** the user connects a serial port at 115200 baud that answers `0x02` with `"1ALS"` and `0x04` with JTAGulator metadata (`name="JTAGulator"`, `sample_memory=3072`, `max_samplerate=1_200_000`, `probes=24`, `protocol_version=2`)
- **THEN** the device is registered with id `sump:<port>`, driver `sump`, 24 channels, `maxSamples` of 1024, sample rates up to and including 1.2 MHz, and a note naming the port, baud rate, and sample buffer depth

#### Scenario: Legacy SUMP device without metadata falls back cleanly
- **WHEN** a connected serial port answers `0x02` with `"1ALS"` or `"1SLO"` and sends no response to `0x04`
- **THEN** the device registers as `"SUMP Logic Analyzer"` with 32 channels, rates up to 100 MHz, and `maxSamples` of 4096

#### Scenario: Unresponsive or non-SUMP port fails with actionable error
- **WHEN** the user connects a serial port that times out or returns bytes other than `"1ALS"` or `"1SLO"`
- **THEN** connection fails with a clear error message advising the user to verify the device is in Logic Analyzer / SUMP mode and check the baud rate, and no device is registered

#### Scenario: Capture readiness retry recovers after board boot and distinguishes timeout causes
- **WHEN** a SUMP board is initially silent after port open and replies `"1ALS"` on a subsequent readiness poll
- **THEN** Edgewise reports `"Waiting for <name> (SUMP ready)…"` while polling, proceeds to capture once ready, and if `CMD_ID` never arrives reports `"OLS/SUMP device on <port> did not respond to SUMP ID after opening port (it may have reset or exited SUMP mode)."` distinct from zero-byte post-`CMD_RUN` timeouts (`"OLS/SUMP device on <port> accepted capture commands but sent no sample data before timeout."`)

#### Scenario: Single-shot 24-channel capture reverses samples and packs 3-to-4 bytes
- **WHEN** an unarmed capture runs on a 24-channel SUMP device
- **THEN** Edgewise verifies SUMP readiness, sends `0xC0..C2`, `0x80`, `0x81`, `0x82` (`flags0 = 0x20`), and `0x01`, reverses the newest-first 3-byte chunks into oldest-first 4-byte little-endian samples with the upper byte zeroed, delivers the single buffered shot, and finishes in state `done`

#### Scenario: Triggered SUMP capture re-arms on the same open port until triggered
- **WHEN** a capture with an armed channel or pulse trigger runs on a SUMP device and the first shot does not match the trigger
- **THEN** Edgewise reports `"Waiting for trigger on <name>…"` and re-arms subsequent SUMP shots reusing the same open port handle without closing/reopening until the trigger fires and fills the requested samples or the user stops the capture

#### Scenario: Unmet trigger on a finished capture surfaces an explicit message
- **WHEN** a driver finishes `Ok(())` with zero captured samples while a software trigger is still armed and the user did not stop the capture
- **THEN** the engine transitions to state `done` with message `"Trigger did not fire before capture ended"`

#### Scenario: Capture cancellation uses reset and never sends Ctrl-X
- **WHEN** an in-progress SUMP capture is cancelled before all bytes arrive
- **THEN** Edgewise sends 5× `0x00` reset bytes (never `0x18`), stops reading cleanly, and releases the active port guard

#### Scenario: Disconnect suppresses auto-reconnect and Forget clears state
- **WHEN** `disconnectSerialDevice` is called on a connected paired or OLS analyzer
- **THEN** it returns `true` and stays disconnected across refreshes until replug, explicit connect, or rescan; removing the entry from `setPairedSerialDevices` (Forget) immediately clears it from paired devices, cache, connected list, and issues

#### Scenario: CLI capture targets a SUMP serial port directly
- **WHEN** `edgewise capture --device sump:<port>[@<baud>]` is invoked
- **THEN** the CLI parses the port and optional baud rate (defaulting to 115200), probes and connects the SUMP device directly without scanning `sigrok-cli`, and caps the capture sample count to the device's hardware buffer depth

### Requirement: Hardware debug trace ring buffer
The system SHALL maintain an always-on, zero-disk-I/O, fixed-capacity (`96` entries) in-memory hardware/serial debug trace ring buffer with monotonic millisecond timestamps (`tsMs`, no wall-clock or timezone) and structured `subsystem`, `event` (`OPEN`, `CLOSE`, `TX`, `RX`, `TIMEOUT`, `ERR`, `ACQ_START`, `ACQ_END`), and `detail` fields exposed via `Engine::hardware_trace` (`hardwareTrace()` in N-API and returning an empty list on WASM). Hex previews in `detail` SHALL be strictly bounded (`<= 32` bytes for `TX`, `<= 16` bytes for `RX`) so bulk captured sample payloads are never logged. When `EDGEWISE_SERIAL_LOG=1` (or `true`) is set, trace events SHALL also be mirrored live to stderr.

#### Scenario: Ring buffer bounds capacity and hex previews
- **WHEN** more than 96 hardware trace events are recorded or a 3,072-byte SUMP sample buffer is received
- **THEN** `hardwareTrace()` retains only the newest 96 events in monotonic `tsMs` order and truncates `RX` hex previews to at most 16 bytes (`TX` to at most 32 bytes)

#### Scenario: WASM build exposes empty hardware trace cleanly
- **WHEN** `logic-wasm` is compiled for `wasm32-unknown-unknown` and `hardwareTrace()` is called
- **THEN** the crate compiles without Unix `libc` or hardware serial dependencies and returns an empty JSON array `[]`

### Requirement: Linux USB device permissions
On Linux, the `.deb` package SHALL install Edgewise's udev rule and reload/trigger udev rules in its post-install hook so connected analyzers work immediately. AppImage builds SHALL bundle the same rule; on a USB/serial permission error, Edgewise SHALL offer a **Grant USB access** action that pipes the bundled rule to `pkexec` over stdin and rescans, falling back to copying the manual command if `pkexec` is unavailable.

#### Scenario: Debian package activates udev rules immediately
- **WHEN** the `.deb` package is installed on a Linux system with `udevadm`
- **THEN** its post-install hook reloads udev rules and triggers `usb` and `tty` events so connected analyzers are accessible without replugging

#### Scenario: One-click USB access setup on Linux AppImage
- **WHEN** opening a native analyzer on Linux fails with a permission error and the user clicks **Grant USB access** and approves the Polkit prompt
- **THEN** Edgewise installs `/etc/udev/rules.d/60-edgewise.rules` from its bundled rules over stdin, reloads and triggers udev rules, rescans automatically, and clears the banner

#### Scenario: Polkit unavailable falls back cleanly
- **WHEN** the user clicks **Grant USB access** on a Linux system where `pkexec` is not installed
- **THEN** the banner offers a one-click copy button for the manual udev setup command and a **Rescan** button
