//! Clean-room MIT STM32F10x JTAG stacked decoder.
//!
//! Implemented strictly from STMicroelectronics RM0008 (STM32F10x Reference
//! Manual, Section 31 "Debug support (DBG)"), ARM CoreSight ADIv5 Architecture
//! Specification (IHI 0031), and IEEE 1149.1 / JEDEC JEP106.
//!
//! Consumes `"jtag"` `ProtocolFrame`s:
//! - `["NEW STATE", "<STATE>"]`
//! - `["IR TDI", "<msb-bits>"]`
//! - `["IR TDO", "<msb-bits>"]`
//! - `["DR TDI", "<msb-bits>"]`
//! - `["DR TDO", "<msb-bits>"]`

use super::{class, Annotation, ProtocolFrame};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JtagStm32Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u32>,
}

/// STM32F10x Cortex-M3 JTAG-DP 4-bit IR instructions (ARM ADIv5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum M3Ir {
    Abort,
    DpAcc,
    ApAcc,
    IdCode,
    Bypass,
    Unknown(u8),
}

impl M3Ir {
    fn from_bits(val: u8) -> Self {
        match val & 0x0F {
            0b1000 => Self::Abort,
            0b1010 => Self::DpAcc,
            0b1011 => Self::ApAcc,
            0b1110 => Self::IdCode,
            0b1111 => Self::Bypass,
            other => Self::Unknown(other),
        }
    }

    fn name(self) -> String {
        match self {
            Self::Abort => "ABORT".into(),
            Self::DpAcc => "DPACC".into(),
            Self::ApAcc => "APACC".into(),
            Self::IdCode => "IDCODE".into(),
            Self::Bypass => "BYPASS".into(),
            Self::Unknown(v) => format!("0x{v:X}"),
        }
    }
}

/// STM32F10x Boundary-Scan 5-bit IR instructions (ST RM0008 Table 198).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BsIr {
    Extest,
    IdCode,
    SamplePreload,
    Bypass,
    Unknown(u8),
}

impl BsIr {
    fn from_bits(val: u8) -> Self {
        match val & 0x1F {
            0b00000 => Self::Extest,
            0b00001 => Self::IdCode,
            0b00010 => Self::SamplePreload,
            0b11111 => Self::Bypass,
            other => Self::Unknown(other),
        }
    }

    fn name(self) -> String {
        match self {
            Self::Extest => "EXTEST".into(),
            Self::IdCode => "IDCODE".into(),
            Self::SamplePreload => "SAMPLE/PRELOAD".into(),
            Self::Bypass => "BYPASS".into(),
            Self::Unknown(v) => format!("0x{v:02X}"),
        }
    }
}

/// Parse an MSB-first binary string slice into a `u64`.
fn parse_bits_u64(s: &str) -> Option<u64> {
    if s.is_empty() || s.len() > 64 {
        return None;
    }
    let mut v = 0u64;
    for b in s.bytes() {
        v = (v << 1)
            | match b {
                b'0' => 0,
                b'1' => 1,
                _ => return None,
            };
    }
    Some(v)
}

/// Public JEDEC JEP106 manufacturer lookup for STM32 / ARM JTAG IDCODEs.
fn jep106_manufacturer(cont: u8, id: u8) -> &'static str {
    match (cont, id) {
        (0x4, 0x3B) => "ARM Ltd.",
        (0x0, 0x20) => "STMicroelectronics",
        _ => "Unknown",
    }
}

/// Decode a 32-bit IEEE 1149.1 / ARM / STM32 IDCODE value into a descriptive string.
fn decode_idcode_fields(idcode: u32, start: u64, end: u64, rows: &mut [Vec<Annotation>]) {
    let cont = ((idcode >> 8) & 0x0F) as u8;
    let ident = ((idcode >> 1) & 0x7F) as u8;
    let part = ((idcode >> 12) & 0xFFFF) as u16;
    let version = ((idcode >> 28) & 0x0F) as u8;
    let mfr = jep106_manufacturer(cont, ident);

    let (part_str, ver_str) = match (cont, ident, part) {
        (0x4, 0x3B, 0xBA00) => ("JTAG-DP".to_string(), format!("Rev 0x{version:X}")),
        (0x0, 0x20, 0x6410) => ("STM32F10x Medium-density".to_string(), format!("Rev 0x{version:X}")),
        (0x0, 0x20, 0x6412) => ("STM32F10x Low-density".to_string(), format!("Rev 0x{version:X}")),
        (0x0, 0x20, 0x6414) => ("STM32F10x High-density".to_string(), format!("Rev 0x{version:X}")),
        (0x0, 0x20, 0x6418) => ("STM32F10x Connectivity".to_string(), format!("Rev 0x{version:X}")),
        (0x0, 0x20, 0x6420) => ("STM32F10x Value line".to_string(), format!("Rev 0x{version:X}")),
        (0x0, 0x20, 0x6430) => ("STM32F10x XL-density".to_string(), format!("Rev 0x{version:X}")),
        _ => (format!("0x{part:04X}"), format!("0x{version:X}")),
    };

    rows[1].push(Annotation {
        start,
        end,
        row: 1,
        class: class::DATA,
        text: format!("IDCODE: 0x{idcode:08x} ({mfr}: {part_str}/{ver_str})"),
    });
    rows[2].push(Annotation {
        start,
        end,
        row: 2,
        class: class::ADDRESS,
        text: format!("Manufacturer: {mfr} (cont=0x{cont:x}, id=0x{ident:02x}), Part: {part_str}, Version: {ver_str}"),
    });
}

fn dp_reg_name(a: u8) -> &'static str {
    match a & 0x03 {
        0 => "Reserved (00)",
        1 => "DP CTRL/STAT",
        2 => "DP SELECT",
        3 => "DP RDBUFF",
        _ => "?",
    }
}

fn dp_ack_name(ack: u8) -> &'static str {
    match ack & 0x07 {
        0b001 => "WAIT",
        0b010 => "OK/FAULT",
        _ => "Reserved",
    }
}

pub fn decode_stacked(
    _c: &JtagStm32Config,
    parent_frames: &[ProtocolFrame],
    cancel: &AtomicBool,
    rows: &mut [Vec<Annotation>],
    _out_frames: &mut Vec<ProtocolFrame>,
) {
    // Per IEEE 1149.1 & ST RM0008, TAPs load IDCODE on Test-Logic-Reset.
    let mut bs_ir = BsIr::Bypass;
    let mut m3_ir = M3Ir::IdCode;

    for (i, frame) in parent_frames.iter().enumerate() {
        if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(tag) = frame.data.get(0).and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(payload) = frame.data.get(1).and_then(|v| v.as_str()) else {
            continue;
        };

        match tag {
            "NEW STATE" => {
                if payload == "TEST-LOGIC-RESET" {
                    bs_ir = BsIr::IdCode;
                    m3_ir = M3Ir::IdCode;
                }
            }
            "IR TDI" => {
                // STM32F10x chain order (TDI -> BS[5] -> M3[4] -> TDO):
                // In MSB-first bit string of length 9: bits [0..5] = BS TAP, bits [5..9] = M3 TAP.
                if payload.len() == 9 {
                    if let (Some(bs_val), Some(m3_val)) = (parse_bits_u64(&payload[0..5]), parse_bits_u64(&payload[5..9])) {
                        bs_ir = BsIr::from_bits(bs_val as u8);
                        m3_ir = M3Ir::from_bits(m3_val as u8);
                        let mid = frame.start + (frame.end.saturating_sub(frame.start) * 4) / 9;
                        rows[0].push(Annotation {
                            start: frame.start,
                            end: frame.end,
                            row: 0,
                            class: class::CONTROL,
                            text: format!("IR: {}", m3_ir.name()),
                        });
                        rows[2].push(Annotation {
                            start: frame.start,
                            end: mid.max(frame.start),
                            row: 2,
                            class: class::CONTROL,
                            text: format!("IR (M3 TAP): {}", m3_ir.name()),
                        });
                        rows[2].push(Annotation {
                            start: mid.max(frame.start),
                            end: frame.end,
                            row: 2,
                            class: class::CONTROL,
                            text: format!("IR (BS TAP): {}", bs_ir.name()),
                        });
                    }
                } else if payload.len() == 4 {
                    // Single M3 TAP without BS TAP in chain
                    if let Some(m3_val) = parse_bits_u64(payload) {
                        bs_ir = BsIr::Bypass;
                        m3_ir = M3Ir::from_bits(m3_val as u8);
                        rows[0].push(Annotation {
                            start: frame.start,
                            end: frame.end,
                            row: 0,
                            class: class::CONTROL,
                            text: format!("IR: {}", m3_ir.name()),
                        });
                    }
                }
            }
            "DR TDI" => {
                // Extract the M3 TAP's 35-bit DPACC/APACC/ABORT request when BS TAP is BYPASS (36 bits)
                // or standalone M3 TAP (35 bits).
                let m3_slice = match (bs_ir, payload.len()) {
                    (BsIr::Bypass, 36) => Some(&payload[1..36]),
                    (_, 35) => Some(payload),
                    _ => None,
                };
                if let Some(bits35) = m3_slice {
                    if let Some(raw) = parse_bits_u64(bits35) {
                        match m3_ir {
                            M3Ir::DpAcc | M3Ir::ApAcc => {
                                let data = ((raw >> 3) & 0xFFFF_FFFF) as u32;
                                let addr = ((raw >> 1) & 0x03) as u8;
                                let rnw = (raw & 1) != 0;
                                let addr_str = if m3_ir == M3Ir::DpAcc {
                                    dp_reg_name(addr).to_string()
                                } else {
                                    format!("{addr:02b}")
                                };
                                let req = if rnw { "Read request" } else { "Write request" };
                                rows[1].push(Annotation {
                                    start: frame.start,
                                    end: frame.end,
                                    row: 1,
                                    class: class::DATA,
                                    text: format!("New transaction: DATA: 0x{data:x}, A: {addr_str}, RnW: {req}"),
                                });
                            }
                            M3Ir::Abort => {
                                let dapabort = (raw & 1) != 0;
                                rows[1].push(Annotation {
                                    start: frame.start,
                                    end: frame.end,
                                    row: 1,
                                    class: class::WARN,
                                    text: format!("ABORT: DAPABORT={}", if dapabort { 1 } else { 0 }),
                                });
                            }
                            _ => {}
                        }
                    }
                }
            }
            "DR TDO" => {
                match (m3_ir, bs_ir, payload.len()) {
                    // M3 IDCODE (32 bits LSB) + BS BYPASS (1 bit MSB) = 33 bits
                    (M3Ir::IdCode, BsIr::Bypass, 33) => {
                        if let Some(v) = parse_bits_u64(&payload[1..33]) {
                            decode_idcode_fields(v as u32, frame.start, frame.end, rows);
                        }
                    }
                    // Standalone 32-bit IDCODE
                    (M3Ir::IdCode, _, 32) => {
                        if let Some(v) = parse_bits_u64(payload) {
                            decode_idcode_fields(v as u32, frame.start, frame.end, rows);
                        }
                    }
                    // M3 BYPASS (1 bit LSB) + BS IDCODE (32 bits MSB) = 33 bits
                    (M3Ir::Bypass, BsIr::IdCode, 33) => {
                        if let Some(v) = parse_bits_u64(&payload[0..32]) {
                            decode_idcode_fields(v as u32, frame.start, frame.end, rows);
                        }
                    }
                    // Both IDCODEs (BS MSB 32 bits + M3 LSB 32 bits = 64 bits)
                    (M3Ir::IdCode, BsIr::IdCode, 64) => {
                        if let Some(m3_id) = parse_bits_u64(&payload[32..64]) {
                            decode_idcode_fields(m3_id as u32, frame.start, frame.end, rows);
                        }
                        if let Some(bs_id) = parse_bits_u64(&payload[0..32]) {
                            decode_idcode_fields(bs_id as u32, frame.start, frame.end, rows);
                        }
                    }
                    // DPACC / APACC response (BS BYPASS 1 bit MSB + M3 35 bits LSB = 36 bits, or 35 bits)
                    (M3Ir::DpAcc | M3Ir::ApAcc, BsIr::Bypass, 36) | (M3Ir::DpAcc | M3Ir::ApAcc, _, 35) => {
                        let bits35 = if payload.len() == 36 { &payload[1..36] } else { payload };
                        if let Some(raw) = parse_bits_u64(bits35) {
                            let data = ((raw >> 3) & 0xFFFF_FFFF) as u32;
                            let ack = (raw & 0x07) as u8;
                            let ack_s = dp_ack_name(ack);
                            let cls = if ack == 0b010 { class::ACK } else { class::WARN };
                            rows[2].push(Annotation {
                                start: frame.start,
                                end: frame.end,
                                row: 2,
                                class: cls,
                                text: format!("Previous transaction result: DATA: 0x{data:x}, ACK: {ack_s}"),
                            });
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_stm32_ir_idcode_and_dpacc() {
        let frames = vec![
            // IR = 0b11111 (BS BYPASS) | 0b1110 (M3 IDCODE)
            ProtocolFrame { start: 100, end: 136, data: json!(["IR TDI", "111111110"]) },
            // DR TDO = 0 (BS BYPASS) | 0x3ba00477 (ARM JTAG-DP IDCODE)
            ProtocolFrame {
                start: 200,
                end: 342,
                data: json!(["DR TDO", "000111011101000000000010001110111"]),
            },
            // IR = BS BYPASS (11111) | M3 DPACC (1010)
            ProtocolFrame { start: 400, end: 436, data: json!(["IR TDI", "111111010"]) },
            // DR TDI: BS=0, DATA=0x0, A=01 (DP CTRL/STAT), RnW=1 (Read) -> 35-bit value = 0b011 = 3
            ProtocolFrame {
                start: 500,
                end: 644,
                data: json!(["DR TDI", "000000000000000000000000000000000011"]),
            },
            // DR TDO: BS=0, DATA=0x411fc231, ACK=010 (OK/FAULT)
            ProtocolFrame {
                start: 500,
                end: 644,
                data: json!(["DR TDO", format!("0{:032b}010", 0x411fc231u32)]),
            },
        ];
        let mut rows = vec![Vec::new(), Vec::new(), Vec::new()];
        let mut out = Vec::new();
        decode_stacked(&JtagStm32Config::default(), &frames, &AtomicBool::new(false), &mut rows, &mut out);

        assert_eq!(rows[0][0].text, "IR: IDCODE");
        assert_eq!(rows[0][1].text, "IR: DPACC");
        assert!(rows[1][0].text.contains("0x3ba00477"));
        assert!(rows[1][0].text.contains("ARM Ltd."));
        assert!(!rows[1][0].text.contains("JTAG-DP/JTAG-DP"));
        assert!(rows[1][0].text.contains("JTAG-DP/Rev 0x3"));
        assert!(rows[1][1].text.contains("DP CTRL/STAT"));
        assert!(rows[1][1].text.contains("Read request"));
        assert!(rows[2].iter().any(|a| a.text.contains("0x411fc231") && a.text.contains("OK/FAULT")));
    }
}
