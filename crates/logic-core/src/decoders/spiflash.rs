//! Clean-room MIT JEDEC SPI NOR Flash stacked decoder.
//!
//! Implemented strictly from the JEDEC JESD216 SPI NOR Flash specification and
//! public Macronix MX25L1605D / Winbond / Micron / Spansion SPI Flash datasheets.
//!
//! Supports: `RDID` (0x9F), `REMS` (0x90), `RDP/RES` (0xAB), `WREN` (0x06),
//! `WRDI` (0x04), `RDSR` (0x05), `WRSR` (0x01), `READ` (0x03), `FAST_READ` (0x0B),
//! `PP` (0x02), `SE` (0x20), `BE32` (0x52), `BE` (0xD8), `CE` (0x60/0xC7),
//! `DP` (0xB9), `RDSFDP` (0x5A), and JEDEC manufacturer/device ID lookup.

use super::{class, Annotation, ProtocolFrame};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SpiFlashConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u32>,
    /// Optional chip hint (e.g. `"macronix_mx25l1605d"`). Leave empty for generic JEDEC lookup.
    pub chip: String,
}

fn jedec_manufacturer(id: u8) -> &'static str {
    match id {
        0x01 => "Spansion / Cypress",
        0x1C => "EON",
        0x1F => "Atmel / Adesto",
        0x20 => "Micron / ST",
        0x37 => "AMIC",
        0x9D => "ISSI",
        0xBF => "SST / Microchip",
        0xC2 => "Macronix",
        0xC8 => "GigaDevice",
        0xEF => "Winbond",
        _ => "Unknown",
    }
}

fn jedec_device_name(mfr: u8, mem_type: u8, cap: u8) -> Option<&'static str> {
    match (mfr, mem_type, cap) {
        (0xC2, 0x20, 0x13) => Some("Macronix MX25L4005"),
        (0xC2, 0x20, 0x14) => Some("Macronix MX25L8005"),
        (0xC2, 0x20, 0x15) => Some("Macronix MX25L1605D"),
        (0xC2, 0x20, 0x16) => Some("Macronix MX25L3205D"),
        (0xC2, 0x20, 0x17) => Some("Macronix MX25L6405D"),
        (0xC2, 0x20, 0x18) => Some("Macronix MX25L12805D"),
        (0xEF, 0x40, 0x14) => Some("Winbond W25Q80"),
        (0xEF, 0x40, 0x15) => Some("Winbond W25Q16"),
        (0xEF, 0x40, 0x16) => Some("Winbond W25Q32"),
        (0xEF, 0x40, 0x17) => Some("Winbond W25Q64"),
        (0xEF, 0x40, 0x18) => Some("Winbond W25Q128"),
        (0x20, 0x20, 0x15) => Some("ST M25P16"),
        (0x20, 0xBA, 0x18) => Some("Micron N25Q128A"),
        (0xC8, 0x40, 0x15) => Some("GigaDevice GD25Q16"),
        (0xC8, 0x40, 0x16) => Some("GigaDevice GD25Q32"),
        (0x01, 0x02, 0x16) => Some("Spansion S25FL064A"),
        _ => None,
    }
}

fn rems_device_name(mfr: u8, dev: u8) -> Option<&'static str> {
    match (mfr, dev) {
        (0xC2, 0x13) => Some("Macronix MX25L8005"),
        (0xC2, 0x14) => Some("Macronix MX25L1605D"),
        (0xC2, 0x15) => Some("Macronix MX25L3205D"),
        (0xC2, 0x16) => Some("Macronix MX25L6405D"),
        (0xEF, 0x14) => Some("Winbond W25Q16"),
        (0xEF, 0x15) => Some("Winbond W25Q32"),
        (0xEF, 0x16) => Some("Winbond W25Q64"),
        (0xEF, 0x17) => Some("Winbond W25Q128"),
        _ => None,
    }
}

fn res_device_name(dev: u8) -> Option<&'static str> {
    match dev {
        0x13 => Some("MX25L8005"),
        0x14 => Some("MX25L1605D"),
        0x15 => Some("MX25L3205D"),
        0x16 => Some("MX25L6405D"),
        _ => None,
    }
}

fn format_hex_preview(bytes: &[u8], max_shown: usize) -> String {
    let shown = bytes.len().min(max_shown);
    let mut s = bytes[..shown]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ");
    if bytes.len() > max_shown {
        s.push_str(&format!(" … (+{} more)", bytes.len() - max_shown));
    }
    s
}

fn format_status_bits(sr: u8) -> String {
    let wip = sr & 1;
    let wel = (sr >> 1) & 1;
    let bp = (sr >> 2) & 0x0F;
    let qe = (sr >> 6) & 1;
    let srwd = (sr >> 7) & 1;
    let wip_s = if wip != 0 {
        "Write operation in progress"
    } else {
        "No write operation in progress"
    };
    format!("SR=0x{sr:02X}: {wip_s} (WIP={wip}, WEL={wel}, BP=0x{bp:X}, QE={qe}, SRWD={srwd})")
}

struct SpiByte {
    start: u64,
    end: u64,
    mosi: u8,
    miso: u8,
}

fn decode_transaction(tx: &[SpiByte], rows: &mut [Vec<Annotation>]) {
    if tx.is_empty() {
        return;
    }
    let cmd = tx[0].mosi;
    let tx_start = tx[0].start;
    let tx_end = tx.last().unwrap().end;

    match cmd {
        0x06 => {
            rows[0].push(Annotation {
                start: tx_start,
                end: tx[0].end,
                row: 0,
                class: class::CONTROL,
                text: "Command: Write enable (WREN)".into(),
            });
        }
        0x04 => {
            rows[0].push(Annotation {
                start: tx_start,
                end: tx[0].end,
                row: 0,
                class: class::CONTROL,
                text: "Command: Write disable (WRDI)".into(),
            });
        }
        0x60 | 0xC7 => {
            rows[0].push(Annotation {
                start: tx_start,
                end: tx[0].end,
                row: 0,
                class: class::WARN,
                text: "Command: Chip erase (CE)".into(),
            });
        }
        0xB9 => {
            rows[0].push(Annotation {
                start: tx_start,
                end: tx[0].end,
                row: 0,
                class: class::CONTROL,
                text: "Command: Deep power-down (DP)".into(),
            });
        }
        0x05 => {
            // Read Status Register (1 command byte + 1..N MISO status bytes)
            let last_sr = tx.last().filter(|_| tx.len() >= 2).map(|b| b.miso);
            let summary = match last_sr {
                Some(sr) => format!("Command: Read status register (RDSR) -> 0x{sr:02X}"),
                None => "Command: Read status register (RDSR)".into(),
            };
            rows[0].push(Annotation {
                start: tx_start,
                end: tx_end,
                row: 0,
                class: class::CONTROL,
                text: summary,
            });
            for b in &tx[1..] {
                rows[1].push(Annotation {
                    start: b.start,
                    end: b.end,
                    row: 1,
                    class: if (b.miso & 1) != 0 { class::WARN } else { class::DATA },
                    text: format_status_bits(b.miso),
                });
            }
        }
        0x01 => {
            // Write Status Register
            rows[0].push(Annotation {
                start: tx_start,
                end: tx_end,
                row: 0,
                class: class::CONTROL,
                text: "Command: Write status register (WRSR)".into(),
            });
            if tx.len() >= 2 {
                rows[1].push(Annotation {
                    start: tx[1].start,
                    end: tx[1].end,
                    row: 1,
                    class: class::DATA,
                    text: format_status_bits(tx[1].mosi),
                });
            }
        }
        0x9F => {
            // Read Identification (RDID): MISO[1]=Mfr, MISO[2]=MemType, MISO[3]=Capacity
            if tx.len() >= 4 {
                let mfr = tx[1].miso;
                let mem = tx[2].miso;
                let cap = tx[3].miso;
                let dev = jedec_device_name(mfr, mem, cap)
                    .map(String::from)
                    .unwrap_or_else(|| format!("{} (0x{mfr:02X} 0x{mem:02X} 0x{cap:02X})", jedec_manufacturer(mfr)));
                rows[0].push(Annotation {
                    start: tx_start,
                    end: tx[3].end,
                    row: 0,
                    class: class::ADDRESS,
                    text: format!("Read identification (RDID): Device = {dev}"),
                });
                rows[1].push(Annotation {
                    start: tx[1].start,
                    end: tx[1].end,
                    row: 1,
                    class: class::DATA,
                    text: format!("Manufacturer ID: 0x{mfr:02x} ({})", jedec_manufacturer(mfr)),
                });
                rows[1].push(Annotation {
                    start: tx[2].start,
                    end: tx[2].end,
                    row: 1,
                    class: class::DATA,
                    text: format!("Memory type: 0x{mem:02x}"),
                });
                rows[1].push(Annotation {
                    start: tx[3].start,
                    end: tx[3].end,
                    row: 1,
                    class: class::DATA,
                    text: format!("Device ID: 0x{cap:02x}"),
                });
            } else {
                rows[0].push(Annotation {
                    start: tx_start,
                    end: tx_end,
                    row: 0,
                    class: class::CONTROL,
                    text: "Command: Read identification (RDID)".into(),
                });
            }
        }
        0x90 => {
            // REMS: cmd, dummy, dummy, ADD (0=mfr first, 1=dev first), ID1, ID2
            if tx.len() >= 6 {
                let add = tx[3].mosi;
                let (mfr, dev) = if (add & 1) == 0 {
                    (tx[4].miso, tx[5].miso)
                } else {
                    (tx[5].miso, tx[4].miso)
                };
                let name = rems_device_name(mfr, dev)
                    .map(String::from)
                    .unwrap_or_else(|| format!("{} (0x{mfr:02X} 0x{dev:02X})", jedec_manufacturer(mfr)));
                rows[0].push(Annotation {
                    start: tx_start,
                    end: tx[5].end,
                    row: 0,
                    class: class::ADDRESS,
                    text: format!("Read electronic manufacturer & device ID (REMS): Device = {name}"),
                });
                rows[1].push(Annotation {
                    start: tx[4].start,
                    end: tx[5].end,
                    row: 1,
                    class: class::DATA,
                    text: format!("Manufacturer ID: 0x{mfr:02x}, Device ID: 0x{dev:02x}"),
                });
            } else {
                rows[0].push(Annotation {
                    start: tx_start,
                    end: tx_end,
                    row: 0,
                    class: class::CONTROL,
                    text: "Command: Read electronic manufacturer & device ID (REMS)".into(),
                });
            }
        }
        0xAB => {
            // RDP / RES: cmd (+ optional 3 dummy bytes + 1 electronic ID byte)
            if tx.len() >= 5 {
                let dev = tx[4].miso;
                let name = res_device_name(dev)
                    .map(String::from)
                    .unwrap_or_else(|| format!("0x{dev:02X}"));
                rows[0].push(Annotation {
                    start: tx_start,
                    end: tx[4].end,
                    row: 0,
                    class: class::ADDRESS,
                    text: format!("Release from deep powerdown / Read electronic ID (RDP/RES): Device = {name}"),
                });
                rows[1].push(Annotation {
                    start: tx[4].start,
                    end: tx[4].end,
                    row: 1,
                    class: class::DATA,
                    text: format!("Device ID: {name} (0x{dev:02x})"),
                });
            } else {
                rows[0].push(Annotation {
                    start: tx_start,
                    end: tx_end,
                    row: 0,
                    class: class::CONTROL,
                    text: "Command: Release from deep powerdown (RDP/RES)".into(),
                });
            }
        }
        0x03 | 0x0B | 0x5A => {
            // READ (0x03), FAST_READ (0x0B), RDSFDP (0x5A)
            let has_dummy = cmd != 0x03;
            let name = match cmd {
                0x03 => "Read data (READ)",
                0x0B => "Fast read (FAST_READ)",
                _ => "Read SFDP (RDSFDP)",
            };
            if tx.len() >= 4 {
                let addr = ((tx[1].mosi as u32) << 16) | ((tx[2].mosi as u32) << 8) | (tx[3].mosi as u32);
                rows[1].push(Annotation {
                    start: tx[1].start,
                    end: tx[3].end,
                    row: 1,
                    class: class::ADDRESS,
                    text: format!("Address: 0x{addr:06x}"),
                });
                let data_idx = if has_dummy { 5 } else { 4 };
                if tx.len() > data_idx {
                    let data_bytes: Vec<u8> = tx[data_idx..].iter().map(|b| b.miso).collect();
                    rows[1].push(Annotation {
                        start: tx[data_idx].start,
                        end: tx_end,
                        row: 1,
                        class: class::DATA,
                        text: format!("Data ({} bytes)", data_bytes.len()),
                    });
                    rows[0].push(Annotation {
                        start: tx_start,
                        end: tx_end,
                        row: 0,
                        class: class::DATA,
                        text: format!(
                            "{name} (addr 0x{addr:06x}, {} bytes): {}",
                            data_bytes.len(),
                            format_hex_preview(&data_bytes, 32)
                        ),
                    });
                } else {
                    rows[0].push(Annotation {
                        start: tx_start,
                        end: tx_end,
                        row: 0,
                        class: class::CONTROL,
                        text: format!("{name} (addr 0x{addr:06x})"),
                    });
                }
            } else {
                rows[0].push(Annotation {
                    start: tx_start,
                    end: tx_end,
                    row: 0,
                    class: class::CONTROL,
                    text: format!("Command: {name}"),
                });
            }
        }
        0x02 => {
            // Page Program (PP)
            if tx.len() >= 4 {
                let addr = ((tx[1].mosi as u32) << 16) | ((tx[2].mosi as u32) << 8) | (tx[3].mosi as u32);
                rows[1].push(Annotation {
                    start: tx[1].start,
                    end: tx[3].end,
                    row: 1,
                    class: class::ADDRESS,
                    text: format!("Address: 0x{addr:06x}"),
                });
                let data_bytes: Vec<u8> = tx[4..].iter().map(|b| b.mosi).collect();
                if !data_bytes.is_empty() {
                    rows[1].push(Annotation {
                        start: tx[4].start,
                        end: tx_end,
                        row: 1,
                        class: class::DATA,
                        text: format!("Data ({} bytes)", data_bytes.len()),
                    });
                }
                rows[0].push(Annotation {
                    start: tx_start,
                    end: tx_end,
                    row: 0,
                    class: class::DATA,
                    text: format!(
                        "Page program (addr 0x{addr:06x}, {} bytes): {}",
                        data_bytes.len(),
                        format_hex_preview(&data_bytes, 32)
                    ),
                });
            } else {
                rows[0].push(Annotation {
                    start: tx_start,
                    end: tx_end,
                    row: 0,
                    class: class::CONTROL,
                    text: "Command: Page program (PP)".into(),
                });
            }
        }
        0x20 | 0x52 | 0xD8 => {
            // Sector Erase (0x20), Block Erase 32K (0x52), Block Erase 64K (0xD8)
            let name = match cmd {
                0x20 => "Sector erase (SE)",
                0x52 => "Block erase 32K (BE32)",
                _ => "Block erase (BE)",
            };
            if tx.len() >= 4 {
                let addr = ((tx[1].mosi as u32) << 16) | ((tx[2].mosi as u32) << 8) | (tx[3].mosi as u32);
                rows[0].push(Annotation {
                    start: tx_start,
                    end: tx[3].end,
                    row: 0,
                    class: class::WARN,
                    text: format!("{name}: addr 0x{addr:06x}"),
                });
                rows[1].push(Annotation {
                    start: tx[1].start,
                    end: tx[3].end,
                    row: 1,
                    class: class::ADDRESS,
                    text: format!("Address: 0x{addr:06x}"),
                });
            } else {
                rows[0].push(Annotation {
                    start: tx_start,
                    end: tx_end,
                    row: 0,
                    class: class::WARN,
                    text: format!("Command: {name}"),
                });
            }
        }
        other => {
            rows[0].push(Annotation {
                start: tx_start,
                end: tx[0].end,
                row: 0,
                class: class::WARN,
                text: format!("Unknown command: 0x{other:02x}"),
            });
        }
    }
}

pub fn decode_stacked(
    _c: &SpiFlashConfig,
    parent_frames: &[ProtocolFrame],
    cancel: &AtomicBool,
    rows: &mut [Vec<Annotation>],
    _out_frames: &mut Vec<ProtocolFrame>,
) {
    let mut tx: Vec<SpiByte> = Vec::new();
    let mut cs_seen = false;
    let mut cs_active = true;

    for (i, frame) in parent_frames.iter().enumerate() {
        if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(tag) = frame.data.get(0).and_then(|v| v.as_str()) else {
            continue;
        };

        match tag {
            "CS-CHANGE" => {
                if let Some(new_cs) = frame.data.get(2).and_then(|v| v.as_u64()) {
                    cs_seen = true;
                    if new_cs == 0 {
                        // CS# asserted: start fresh transaction
                        if !tx.is_empty() {
                            decode_transaction(&tx, rows);
                            tx.clear();
                        }
                        cs_active = true;
                    } else {
                        // CS# deasserted: finish transaction
                        if !tx.is_empty() {
                            decode_transaction(&tx, rows);
                            tx.clear();
                        }
                        cs_active = false;
                    }
                }
            }
            "DATA" => {
                if cs_seen && !cs_active {
                    continue;
                }
                let mosi = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                let miso = frame.data.get(2).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                tx.push(SpiByte { start: frame.start, end: frame.end, mosi, miso });
            }
            _ => {}
        }
    }

    if !tx.is_empty() {
        decode_transaction(&tx, rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_rdid_wren_pp_rdsr_read_se() {
        let frames = vec![
            // RDID -> Macronix MX25L1605D (C2 20 15)
            ProtocolFrame { start: 0, end: 0, data: json!(["CS-CHANGE", 1, 0]) },
            ProtocolFrame { start: 10, end: 20, data: json!(["DATA", 0x9F, 0x00]) },
            ProtocolFrame { start: 21, end: 30, data: json!(["DATA", 0x00, 0xC2]) },
            ProtocolFrame { start: 31, end: 40, data: json!(["DATA", 0x00, 0x20]) },
            ProtocolFrame { start: 41, end: 50, data: json!(["DATA", 0x00, 0x15]) },
            ProtocolFrame { start: 55, end: 55, data: json!(["CS-CHANGE", 0, 1]) },
            // WREN
            ProtocolFrame { start: 60, end: 60, data: json!(["CS-CHANGE", 1, 0]) },
            ProtocolFrame { start: 65, end: 75, data: json!(["DATA", 0x06, 0x00]) },
            ProtocolFrame { start: 80, end: 80, data: json!(["CS-CHANGE", 0, 1]) },
            // SE @ 0x019000
            ProtocolFrame { start: 90, end: 90, data: json!(["CS-CHANGE", 1, 0]) },
            ProtocolFrame { start: 95, end: 105, data: json!(["DATA", 0x20, 0x00]) },
            ProtocolFrame { start: 106, end: 115, data: json!(["DATA", 0x01, 0x00]) },
            ProtocolFrame { start: 116, end: 125, data: json!(["DATA", 0x90, 0x00]) },
            ProtocolFrame { start: 126, end: 135, data: json!(["DATA", 0x00, 0x00]) },
            ProtocolFrame { start: 140, end: 140, data: json!(["CS-CHANGE", 0, 1]) },
            // RDSR -> WIP=1 (0x03)
            ProtocolFrame { start: 150, end: 150, data: json!(["CS-CHANGE", 1, 0]) },
            ProtocolFrame { start: 155, end: 165, data: json!(["DATA", 0x05, 0x00]) },
            ProtocolFrame { start: 166, end: 175, data: json!(["DATA", 0x00, 0x03]) },
            ProtocolFrame { start: 180, end: 180, data: json!(["CS-CHANGE", 0, 1]) },
            // READ @ 0x117C00 -> "Hi"
            ProtocolFrame { start: 190, end: 190, data: json!(["CS-CHANGE", 1, 0]) },
            ProtocolFrame { start: 195, end: 205, data: json!(["DATA", 0x03, 0x00]) },
            ProtocolFrame { start: 206, end: 215, data: json!(["DATA", 0x11, 0x00]) },
            ProtocolFrame { start: 216, end: 225, data: json!(["DATA", 0x7C, 0x00]) },
            ProtocolFrame { start: 226, end: 235, data: json!(["DATA", 0x00, 0x00]) },
            ProtocolFrame { start: 236, end: 245, data: json!(["DATA", 0x00, 0x48]) },
            ProtocolFrame { start: 246, end: 255, data: json!(["DATA", 0x00, 0x69]) },
            ProtocolFrame { start: 260, end: 260, data: json!(["CS-CHANGE", 0, 1]) },
        ];
        let mut rows = vec![Vec::new(), Vec::new()];
        let mut out = Vec::new();
        decode_stacked(
            &SpiFlashConfig { parent_id: Some(0), chip: "macronix_mx25l1605d".into() },
            &frames,
            &AtomicBool::new(false),
            &mut rows,
            &mut out,
        );

        assert!(rows[0][0].text.contains("Macronix MX25L1605D"));
        assert!(rows[0][1].text.contains("WREN"));
        assert!(rows[0][2].text.contains("0x019000"));
        assert!(rows[0][3].text.contains("RDSR"));
        assert!(rows[1].iter().any(|a| a.text.contains("Write operation in progress")));
        assert!(rows[0][4].text.contains("0x117c00") && rows[0][4].text.contains("48 69"));
    }
}
