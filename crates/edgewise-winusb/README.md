# edgewise-winusb

Standalone Windows helper binary used by Edgewise and its Windows NSIS installer to bind Microsoft's built-in **WinUSB** driver for Edgewise's supported USB logic analyzers (Cypress FX2 / `fx2lafw` clones and Saleae Logic 8) without requiring users to run Zadig manually.

## Safety guarantees

- **Strict VID:PID allow-list:** Refuses any USB device whose VID:PID is not in Edgewise's hardcoded list of supported logic analyzers. Unknown or non-analyzer USB devices are never modified.
- **Safe no-op when already bound:** Devices already bound to `WinUSB` are skipped cleanly with exit code `0`.

## Usage

```text
edgewise-winusb --vid <hex> --pid <hex> [--prestage] [--status-file <path>]
edgewise-winusb --install-all [--prestage] [--status-file <path>]
edgewise-winusb --check --vid <hex> --pid <hex> [--status-file <path>]
edgewise-winusb --list-supported
```

## Licensing note

This standalone helper binary links [`libwdi`](https://github.com/pbatard/libwdi) (LGPLv3) on Windows via [`wdi-rs`](https://github.com/piersfinlayson/wdi-rs). It is built and distributed as a separate executable (`resources/native/edgewise-winusb.exe`), separate from Edgewise's MIT-licensed `logic-core` and `logic-node` crates.
