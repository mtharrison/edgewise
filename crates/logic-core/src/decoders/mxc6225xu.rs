//! Clean-room MIT MEMSIC MXC6225XU thermal accelerometer I²C stacked decoder.
//!
//! Implemented strictly from the MEMSIC MXC6225XU datasheet (7-bit I²C address
//! `0x15`, registers `0x00` XOUT, `0x01` YOUT, `0x02` STATUS, `0x04` DETECTION).

use super::{class, Annotation, ProtocolFrame};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

const MXC6225XU_ADDR: u8 = 0x15;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Mxc6225xuConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u32>,
}

fn orientation_desc(bits: u8) -> &'static str {
    match bits & 0x03 {
        0b00 => "vertical upright",
        0b01 => "horizontal right",
        0b10 => "vertical inverted",
        _ => "horizontal left",
    }
}

fn shake_desc(bits: u8) -> &'static str {
    match bits & 0x03 {
        0b00 => "none",
        0b01 => "shake +X",
        0b10 => "shake -X",
        _ => "shake Y / reserved",
    }
}

fn decode_reg(reg: u8, val: u8, is_write: bool, start: u64, end: u64, rows: &mut [Vec<Annotation>]) {
    let verb = if is_write { "Write" } else { "Read" };
    match reg {
        0x00 => {
            let signed = val as i8;
            let g = signed as f64 / 64.0;
            rows[0].push(Annotation {
                start,
                end,
                row: 0,
                class: class::DATA,
                text: format!("{verb} XOUT: {signed} ({g:+.3} g)"),
            });
        }
        0x01 => {
            let signed = val as i8;
            let g = signed as f64 / 64.0;
            rows[0].push(Annotation {
                start,
                end,
                row: 0,
                class: class::DATA,
                text: format!("{verb} YOUT: {signed} ({g:+.3} g)"),
            });
        }
        0x02 => {
            let int_bit = (val >> 7) & 1;
            let sh = (val >> 5) & 0x03;
            let tilt = (val >> 4) & 1;
            let ori = (val >> 2) & 0x03;
            let or_filt = val & 0x03;

            let int_msg = if int_bit == 0 {
                "Orientation unchanged and no shake event"
            } else {
                "Orientation changed or shake event"
            };
            let tilt_msg = if tilt == 0 { "valid" } else { "not valid (tilted)" };

            rows[0].push(Annotation {
                start,
                end,
                row: 0,
                class: if int_bit != 0 { class::WARN } else { class::DATA },
                text: format!(
                    "STATUS (0x{val:02X}): INT={int_bit}, SH={}, TILT={tilt}, ORI={}, OR={}",
                    shake_desc(sh),
                    orientation_desc(ori),
                    orientation_desc(or_filt),
                ),
            });
            rows[1].push(Annotation {
                start,
                end,
                row: 1,
                class: class::CONTROL,
                text: format!(
                    "INT={int_bit}: {int_msg}; SH={}; TILT={tilt}: {tilt_msg}; ORI={ori:02b} ({}); OR={or_filt:02b} ({})",
                    shake_desc(sh),
                    orientation_desc(ori),
                    orientation_desc(or_filt),
                ),
            });
        }
        0x04 => {
            let pd = (val >> 7) & 1;
            let shm = (val >> 6) & 1;
            let shth = match (val >> 4) & 0x03 {
                0 => "0.5g",
                1 => "1.0g",
                2 => "1.5g",
                _ => "2.0g",
            };
            let shc = match (val >> 2) & 0x03 {
                0 => "80ms",
                1 => "160ms",
                2 => "320ms",
                _ => "640ms",
            };
            let orc = match val & 0x03 {
                0 => "160ms",
                1 => "320ms",
                2 => "640ms",
                _ => "1280ms",
            };
            rows[0].push(Annotation {
                start,
                end,
                row: 0,
                class: class::CONTROL,
                text: format!("{verb} DETECTION (0x{val:02X}): PD={pd}, SHM={shm}, SHTH={shth}, SHC={shc}, ORC={orc}"),
            });
        }
        _ => {
            rows[0].push(Annotation {
                start,
                end,
                row: 0,
                class: class::WARN,
                text: format!("{verb} Reg 0x{reg:02X}: 0x{val:02X}"),
            });
        }
    }
}

pub fn decode_stacked(
    _c: &Mxc6225xuConfig,
    parent_frames: &[ProtocolFrame],
    cancel: &AtomicBool,
    rows: &mut [Vec<Annotation>],
    _out_frames: &mut Vec<ProtocolFrame>,
) {
    let mut addressed = false;
    let mut is_write = false;
    let mut expect_reg = false;
    let mut reg_ptr = 0u8;

    for (i, frame) in parent_frames.iter().enumerate() {
        if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(tag) = frame.data.get(0).and_then(|v| v.as_str()) else {
            continue;
        };

        match tag {
            "START" | "START REPEAT" | "STOP" => {
                addressed = false;
                expect_reg = false;
            }
            "ADDRESS WRITE" => {
                let addr = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                addressed = addr == MXC6225XU_ADDR;
                is_write = true;
                expect_reg = addressed;
            }
            "ADDRESS READ" => {
                let addr = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                addressed = addr == MXC6225XU_ADDR;
                is_write = false;
                expect_reg = false;
            }
            "DATA WRITE" if addressed && is_write => {
                let val = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                if expect_reg {
                    reg_ptr = val;
                    expect_reg = false;
                } else {
                    decode_reg(reg_ptr, val, true, frame.start, frame.end, rows);
                    reg_ptr = reg_ptr.wrapping_add(1);
                }
            }
            "DATA READ" if addressed && !is_write => {
                let val = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                decode_reg(reg_ptr, val, false, frame.start, frame.end, rows);
                reg_ptr = reg_ptr.wrapping_add(1);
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
    fn decodes_status_and_axis_registers() {
        let frames = vec![
            ProtocolFrame { start: 0, end: 0, data: json!(["START", null]) },
            ProtocolFrame { start: 10, end: 20, data: json!(["ADDRESS WRITE", 0x15]) },
            ProtocolFrame { start: 30, end: 40, data: json!(["DATA WRITE", 0x02]) },
            ProtocolFrame { start: 50, end: 50, data: json!(["START REPEAT", null]) },
            ProtocolFrame { start: 60, end: 70, data: json!(["ADDRESS READ", 0x15]) },
            ProtocolFrame { start: 80, end: 90, data: json!(["DATA READ", 0x1A]) },
            ProtocolFrame { start: 100, end: 100, data: json!(["STOP", null]) },
            // XOUT / YOUT sequential read
            ProtocolFrame { start: 110, end: 110, data: json!(["START", null]) },
            ProtocolFrame { start: 120, end: 130, data: json!(["ADDRESS WRITE", 0x15]) },
            ProtocolFrame { start: 140, end: 150, data: json!(["DATA WRITE", 0x00]) },
            ProtocolFrame { start: 160, end: 160, data: json!(["START REPEAT", null]) },
            ProtocolFrame { start: 170, end: 180, data: json!(["ADDRESS READ", 0x15]) },
            ProtocolFrame { start: 190, end: 200, data: json!(["DATA READ", 0x40]) }, // +64 = +1.000 g
            ProtocolFrame { start: 210, end: 220, data: json!(["DATA READ", 0xC0]) }, // -64 = -1.000 g
            ProtocolFrame { start: 230, end: 230, data: json!(["STOP", null]) },
        ];
        let mut rows = vec![Vec::new(), Vec::new()];
        let mut out = Vec::new();
        decode_stacked(&Mxc6225xuConfig::default(), &frames, &AtomicBool::new(false), &mut rows, &mut out);

        assert_eq!(rows[0].len(), 3);
        assert!(rows[0][0].text.contains("TILT=1") && rows[0][0].text.contains("vertical inverted"));
        assert!(rows[0][1].text.contains("XOUT: 64 (+1.000 g)"));
        assert!(rows[0][2].text.contains("YOUT: -64 (-1.000 g)"));
    }
}
