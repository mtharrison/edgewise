# Edgewise HIL Pico Signal Generator Firmware

Deterministic 8-channel logic signal generator for a **$4 Raspberry Pi Pico (RP2040)** or **Pico 2 (RP2350)**. No external pull-up resistors, I²C slave chips, or SPI peripherals are required — all 8 channels are driven push-pull at 3.3 V CMOS logic levels with crystal-locked timing.

## Signal specification (50 ms repeating super-frame)

Every protocol interval and setup/hold margin is >= 2.5 µs so captures decode cleanly and pass `edgewise check --strict` across **all sample rates from 1 MHz up to 25 MS/s**.

| Pico GPIO | Physical Pin | Analyzer Ch | Signal | Protocol & Timing Spec | Expected Decoded Payload |
|---|---|---|---|---|---|
| `GP0` | Pin 1 | `D0` (`TX`) | UART TX | 115200 baud, 8N1 (`uart0`) | `EDGEWISE-HIL-OK` and `SEQ=0123456789` |
| `GP1` | Pin 2 | `D1` (`SCL`) | I²C SCL | 50 kHz (`q = 5 µs`, SCL high = 10 µs) | — |
| `GP2` | Pin 4 | `D2` (`SDA`) | I²C SDA | 50 kHz, 5 µs SDA→SCL setup | `Write 0x50`, `0x10`, `0xDE`, `0xAD`, `Write 0x50`, `0x10`, `Read 0x50`, `0xBE`, `0xEF` |
| `GP3` | Pin 5 | `D3` (`SCK`) | SPI SCK | 50 kHz, Mode 0 (`CPOL=0`, `CPHA=0`, 50% duty) | — |
| `GP4` | Pin 6 | `D4` (`MOSI`) | SPI MOSI | 5 µs setup, 15 µs hold from SCK rise | Frame 1: `0x9F 0x00 0x00 0x00`; Frame 2: `0xA5 0x5A 0x12 0x34` |
| `GP5` | Pin 7 | `D5` (`MISO`) | SPI MISO | Driven in lockstep with MOSI | Frame 1: `0xFF 0xEF 0x40 0x18`; Frame 2: `0xCA 0xFE 0xBA 0xBE` |
| `GP6` | Pin 9 | `D6` (`CS`) | SPI CS_N | Active low, 15 µs CS→SCK setup, 10 µs hold | Brackets both 4-byte SPI frames |
| `GP7` | Pin 10 | `D7` (`PWM`) | PWM Out | 10.0 kHz hardware PWM, 25.0% duty (25 µs / 100 µs) | `25.0% · 10.0 kHz` |
| `GND` | Pin 3 / Pin 8 | `GND` | Ground | Common reference | Required! |

Onboard LED (`GP25` on Pico) blinks at 1 Hz as a live bench heartbeat.

## Wiring diagram

```
  Raspberry Pi Pico (3.3 V CMOS)             Logic Analyzer (FX2 / Saleae Logic 8 / SLogic)
  ┌───────────────────────────┐              ┌────────────────────────────────────────────┐
  │ Pin  1 (GP0 / UART0 TX)   ├─────────────►│ D0  (CH0 / TX)                             │
  │ Pin  2 (GP1 / I2C SCL)    ├─────────────►│ D1  (CH1 / SCL)                            │
  │ Pin  3 (GND)              ├──────────────┤ GND (common ground — keep lead short!)     │
  │ Pin  4 (GP2 / I2C SDA)    ├─────────────►│ D2  (CH2 / SDA)                            │
  │ Pin  5 (GP3 / SPI SCK)    ├─────────────►│ D3  (CH3 / SCK)                            │
  │ Pin  6 (GP4 / SPI MOSI)   ├─────────────►│ D4  (CH4 / MOSI)                           │
  │ Pin  7 (GP5 / SPI MISO)   ├─────────────►│ D5  (CH5 / MISO)                           │
  │ Pin  8 (GND)              ├──────────────┤ GND (optional second ground return)        │
  │ Pin  9 (GP6 / SPI CS_N)   ├─────────────►│ D6  (CH6 / CS)                             │
  │ Pin 10 (GP7 / PWM)        ├─────────────►│ D7  (CH7 / PWM)                            │
  └───────────────────────────┘              └────────────────────────────────────────────┘
```

### Analyzer-specific wiring notes

- **FX2 8-ch clone (`0925:3881`, `04b4:8613`, `1d50:608c`)**: Connect `CH0`–`CH7` directly to `GP0`–`GP7` and connect `GND` to Pico Pin 3 (or Pin 8). Keep jumper wires <= 15 cm for clean 24 MHz edges.
- **Saleae Logic 8 (`21a9:1004`)**: Connect `CH0`–`CH7` to `GP0`–`GP7` and connect at least two black `GND` leads to Pico Pins 3 and 8 to minimize crosstalk at 25 MS/s. Logic 8 digital thresholds accept 3.3 V CMOS directly.
- **Sipeed SLogic / Pico-LA (`sigrok-cli`)**: Connect `D0`–`D7` to `GP0`–`GP7` and share `GND` (3.3 V logic compatible).
- **Power**: Power the Pico from any USB port (on the bench host or a hub); no USB serial console is opened (`pico_enable_stdio_usb 0`), so it will never interfere with analyzer USB enumeration.

## Building and flashing (`.uf2`)

Prerequisites: `cmake`, `ninja` (or `make`), `arm-none-eabi-gcc`, and a checkout of [`pico-sdk`](https://github.com/raspberrypi/pico-sdk).

```bash
export PICO_SDK_PATH=/path/to/pico-sdk

# For Raspberry Pi Pico (RP2040):
cmake -S hil/pico-siggen -B hil/pico-siggen/build -DPICO_BOARD=pico
cmake --build hil/pico-siggen/build -j

# For Raspberry Pi Pico 2 (RP2350):
# cmake -S hil/pico-siggen -B hil/pico-siggen/build -DPICO_BOARD=pico2
```

Flash by holding **BOOTSEL** while plugging the Pico into USB, then copy the built UF2 onto the `RPI-RP2` (or `RP2350`) mass-storage drive:

```bash
cp hil/pico-siggen/build/edgewise_hil_siggen.uf2 /Volumes/RPI-RP2/
```

The Pico reboots immediately and begins blinking its onboard LED at 1 Hz while outputting all 8 signals continuously.
