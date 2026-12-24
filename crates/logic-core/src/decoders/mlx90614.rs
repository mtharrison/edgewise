//! Clean-room MIT Melexis MLX90614 infrared thermometer SMBus/I²C stacked decoder.
//!
//! Implemented strictly from the Melexis MLX90614 family datasheet:
//! - RAM access (`0x00`..`0x1F`), including `Ta` (`0x06`), `Tobj1` (`0x07`), `Tobj2` (`0x08`)
//! - EEPROM access (`0x20`..`0x3F`)
//! - Temperature scaling: `T(K) = raw * 0.02`, `T(°C) = T(K) - 273.15`
//! - SMBus CRC-8 PEC verification (polynomial `x^8 + x^2 + x + 1` = `0x07`)

use super::{class, Annotation, ProtocolFrame};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Mlx90614Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u32>,
}

/// SMBus CRC-8 (PEC) with polynomial `x^8 + x^2 + x + 1` (`0x07`).
fn smbus_crc8(bytes: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &b in bytes {
        crc ^= b;
        for _ in 0..8 {
            if crc & 0x80 != 0 {
                crc = (crc << 1) ^ 0x07;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn cmd_name(cmd: u8) -> (&'static str, bool) {
    match cmd {
        0x04 => ("RAM Raw IR Ch1", false),
        0x05 => ("RAM Raw IR Ch2", false),
        0x06 => ("RAM Ta (Ambient)", true),
        0x07 => ("RAM Tobj1", true),
        0x08 => ("RAM Tobj2", true),
        0x00..=0x1F => ("RAM", false),
        0x20 => ("EEPROM Tomax", true),
        0x21 => ("EEPROM Tomin", true),
        0x22 => ("EEPROM PWMCTRL", false),
        0x23 => ("EEPROM Ta range", false),
        0x24 => ("EEPROM Emissivity", false),
        0x25 => ("EEPROM Config1", false),
        0x2E => ("EEPROM SMBus Addr", false),
        0x3C..=0x3F => ("EEPROM ID", false),
        0x20..=0x3F => ("EEPROM", false),
        0xF0 => ("Read Flags", false),
        0xFF => ("Enter Sleep", false),
        _ => ("Unknown Cmd", false),
    }
}

#[derive(Default)]
struct TxState {
    addr1: Option<u8>,
    addr1_rw: u8,
    cmd: Option<(u64, u64, u8)>,
    saw_sr: bool,
    addr2: Option<u8>,
    addr2_rw: u8,
    data: Vec<(u64, u64, u8)>,
}

impl TxState {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn finish(&mut self, rows: &mut [Vec<Annotation>]) {
        let Some((cmd_s, cmd_e, cmd)) = self.cmd else {
            self.reset();
            return;
        };
        let (label, is_temp) = cmd_name(cmd);

        if self.data.len() >= 2 {
            let (lsb_s, _, lsb) = self.data[0];
            let (_, msb_e, msb) = self.data[1];
            let raw = u16::from_le_bytes([lsb, msb]);

            if is_temp {
                let temp_err = (raw & 0x8000) != 0;
                let kelvin = (raw & 0x7FFF) as f64 * 0.02;
                let celsius = kelvin - 273.15;
                let cls = if temp_err { class::ERROR } else { class::DATA };
                rows[0].push(Annotation {
                    start: lsb_s,
                    end: msb_e,
                    row: 0,
                    class: cls,
                    text: format!("Temperature: {celsius:.2} °C"),
                });
                rows[1].push(Annotation {
                    start: lsb_s,
                    end: msb_e,
                    row: 1,
                    class: cls,
                    text: format!("Temperature: {kelvin:.2} K"),
                });
            }

            let op = if self.saw_sr { "Read" } else { "Write" };
            rows[2].push(Annotation {
                start: cmd_s,
                end: msb_e,
                row: 2,
                class: class::ADDRESS,
                text: format!("{op} {label} (0x{cmd:02X}): 0x{raw:04X}"),
            });

            if self.data.len() >= 3 {
                let (pec_s, pec_e, pec) = self.data[2];
                let expected = if self.saw_sr {
                    let a1 = (self.addr1.unwrap_or(0) << 1) | self.addr1_rw;
                    let a2 = (self.addr2.unwrap_or(0) << 1) | self.addr2_rw;
                    smbus_crc8(&[a1, cmd, a2, lsb, msb])
                } else {
                    let a1 = (self.addr1.unwrap_or(0) << 1) | self.addr1_rw;
                    smbus_crc8(&[a1, cmd, lsb, msb])
                };
                let ok = pec == expected;
                rows[2].push(Annotation {
                    start: pec_s,
                    end: pec_e,
                    row: 2,
                    class: if ok { class::ACK } else { class::WARN },
                    text: if ok {
                        format!("PEC: 0x{pec:02X} (OK)")
                    } else {
                        format!("PEC: 0x{pec:02X} (expected 0x{expected:02X})")
                    },
                });
            }
        } else {
            rows[2].push(Annotation {
                start: cmd_s,
                end: cmd_e,
                row: 2,
                class: class::CONTROL,
                text: format!("{label} (0x{cmd:02X})"),
            });
        }
        self.reset();
    }
}

pub fn decode_stacked(
    _c: &Mlx90614Config,
    parent_frames: &[ProtocolFrame],
    cancel: &AtomicBool,
    rows: &mut [Vec<Annotation>],
    _out_frames: &mut Vec<ProtocolFrame>,
) {
    let mut tx = TxState::default();

    for (i, frame) in parent_frames.iter().enumerate() {
        if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(tag) = frame.data.get(0).and_then(|v| v.as_str()) else {
            continue;
        };

        match tag {
            "START" => {
                tx.reset();
            }
            "START REPEAT" => {
                tx.saw_sr = true;
            }
            "ADDRESS WRITE" => {
                let addr = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                if tx.saw_sr {
                    tx.addr2 = Some(addr);
                    tx.addr2_rw = 0;
                } else {
                    tx.addr1 = Some(addr);
                    tx.addr1_rw = 0;
                }
            }
            "ADDRESS READ" => {
                let addr = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                if tx.saw_sr {
                    tx.addr2 = Some(addr);
                    tx.addr2_rw = 1;
                } else {
                    tx.addr1 = Some(addr);
                    tx.addr1_rw = 1;
                }
            }
            "DATA WRITE" | "DATA READ" => {
                let val = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                if tx.cmd.is_none() && !tx.saw_sr {
                    tx.cmd = Some((frame.start, frame.end, val));
                } else if tx.cmd.is_some() {
                    tx.data.push((frame.start, frame.end, val));
                }
            }
            "STOP" => {
                tx.finish(rows);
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
    fn decodes_temperature_and_verifies_pec() {
        // Read Tobj1 (cmd 0x07) from slave 0x5A: raw 0x3A27 = 14887 -> 297.74 K / 24.59 °C
        let pec = smbus_crc8(&[0x5A << 1, 0x07, (0x5A << 1) | 1, 0x27, 0x3A]);
        let frames = vec![
            ProtocolFrame { start: 0, end: 0, data: json!(["START", null]) },
            ProtocolFrame { start: 10, end: 20, data: json!(["ADDRESS WRITE", 0x5A]) },
            ProtocolFrame { start: 30, end: 40, data: json!(["DATA WRITE", 0x07]) },
            ProtocolFrame { start: 50, end: 50, data: json!(["START REPEAT", null]) },
            ProtocolFrame { start: 60, end: 70, data: json!(["ADDRESS READ", 0x5A]) },
            ProtocolFrame { start: 80, end: 90, data: json!(["DATA READ", 0x27]) },
            ProtocolFrame { start: 100, end: 110, data: json!(["DATA READ", 0x3A]) },
            ProtocolFrame { start: 120, end: 130, data: json!(["DATA READ", pec]) },
            ProtocolFrame { start: 140, end: 140, data: json!(["STOP", null]) },
        ];
        let mut rows = vec![Vec::new(), Vec::new(), Vec::new()];
        let mut out = Vec::new();
        decode_stacked(&Mlx90614Config::default(), &frames, &AtomicBool::new(false), &mut rows, &mut out);

        assert_eq!(rows[0][0].text, "Temperature: 24.59 °C");
        assert_eq!(rows[1][0].text, "Temperature: 297.74 K");
        assert!(rows[2].iter().any(|a| a.text.contains("(OK)")));
    }
}
