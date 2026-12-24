//! Clean-room MIT Nintendo Wii Nunchuk I²C extension controller stacked decoder.
//!
//! Implemented strictly from the public Wii Nunchuk I²C protocol specification
//! (7-bit I²C address `0x52`):
//! - Initialization writes (`[0x40, 0x00]`, `[0xF0, 0x55]`, `[0xFB, 0x00]`)
//! - Sample conversion / register pointer write (`[0x00]`)
//! - 6-byte controller state read:
//!   - Byte 0: Analog stick X (0..255)
//!   - Byte 1: Analog stick Y (0..255)
//!   - Bytes 2..4: Accelerometer X/Y/Z upper 8 bits `[9:2]`
//!   - Byte 5: Bit 0 = Z button (active low), Bit 1 = C button (active low),
//!     Bits `[3:2]` = Accel X `[1:0]`, Bits `[5:4]` = Accel Y `[1:0]`,
//!     Bits `[7:6]` = Accel Z `[1:0]`

use super::{class, Annotation, ProtocolFrame};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

const NUNCHUK_ADDR: u8 = 0x52;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NunchukConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u32>,
}

fn parse_i2c_bits(frame: &ProtocolFrame) -> Option<[[u64; 3]; 8]> {
    let arr = frame.data.get(1)?.as_array()?;
    if arr.len() != 8 {
        return None;
    }
    let mut out = [[0u64; 3]; 8];
    for (i, item) in arr.iter().enumerate() {
        let tup = item.as_array()?;
        if tup.len() < 3 {
            return None;
        }
        out[i] = [tup[0].as_u64()?, tup[1].as_u64()?, tup[2].as_u64()?];
    }
    Some(out)
}

fn bit_span(bits: Option<&[[u64; 3]; 8]>, msb: usize, lsb: usize, fallback: (u64, u64)) -> (u64, u64) {
    if let Some(b) = bits {
        let s = b[msb][1];
        let e = b[lsb][2];
        if s <= e {
            return (s, e);
        }
    }
    fallback
}

struct ReadByte {
    start: u64,
    end: u64,
    val: u8,
    bits: Option<[[u64; 3]; 8]>,
}

fn emit_read_packet(bytes: &[ReadByte], rows: &mut [Vec<Annotation>]) {
    if bytes.is_empty() {
        return;
    }
    if bytes.len() >= 1 {
        rows[1].push(Annotation {
            start: bytes[0].start,
            end: bytes[0].end,
            row: 1,
            class: class::DATA,
            text: format!("Analog stick X: 0x{:02X} ({})", bytes[0].val, bytes[0].val),
        });
    }
    if bytes.len() >= 2 {
        rows[1].push(Annotation {
            start: bytes[1].start,
            end: bytes[1].end,
            row: 1,
            class: class::DATA,
            text: format!("Analog stick Y: 0x{:02X} ({})", bytes[1].val, bytes[1].val),
        });
    }
    if bytes.len() >= 3 {
        let hi = (bytes[2].val as u16) << 2;
        rows[1].push(Annotation {
            start: bytes[2].start,
            end: bytes[2].end,
            row: 1,
            class: class::DATA,
            text: format!("Accel X[9:2]: 0x{hi:03X}"),
        });
    }
    if bytes.len() >= 4 {
        let hi = (bytes[3].val as u16) << 2;
        rows[1].push(Annotation {
            start: bytes[3].start,
            end: bytes[3].end,
            row: 1,
            class: class::DATA,
            text: format!("Accel Y[9:2]: 0x{hi:03X}"),
        });
    }
    if bytes.len() >= 5 {
        let hi = (bytes[4].val as u16) << 2;
        rows[1].push(Annotation {
            start: bytes[4].start,
            end: bytes[4].end,
            row: 1,
            class: class::DATA,
            text: format!("Accel Z[9:2]: 0x{hi:03X}"),
        });
    }
    if bytes.len() >= 6 {
        let b5 = &bytes[5];
        let fb = (b5.start, b5.end);
        let z_pressed = (b5.val & 0x01) == 0;
        let c_pressed = (b5.val & 0x02) == 0;
        let ax_lo = (b5.val >> 2) & 0x03;
        let ay_lo = (b5.val >> 4) & 0x03;
        let az_lo = (b5.val >> 6) & 0x03;

        let (zs, ze) = bit_span(b5.bits.as_ref(), 0, 0, fb);
        let (cs, ce) = bit_span(b5.bits.as_ref(), 1, 1, fb);
        let (xs, xe) = bit_span(b5.bits.as_ref(), 3, 2, fb);
        let (ys, ye) = bit_span(b5.bits.as_ref(), 5, 4, fb);
        let (zzs, zze) = bit_span(b5.bits.as_ref(), 7, 6, fb);

        let z_str = if z_pressed { "pressed" } else { "not pressed" };
        let c_str = if c_pressed { "pressed" } else { "not pressed" };

        rows[1].push(Annotation { start: zs, end: ze, row: 1, class: class::CONTROL, text: format!("Z: {z_str}") });
        rows[1].push(Annotation { start: cs, end: ce, row: 1, class: class::CONTROL, text: format!("C: {c_str}") });
        rows[1].push(Annotation { start: xs, end: xe, row: 1, class: class::DATA, text: format!("Accel X[1:0]: 0x{ax_lo:X}") });
        rows[1].push(Annotation { start: ys, end: ye, row: 1, class: class::DATA, text: format!("Accel Y[1:0]: 0x{ay_lo:X}") });
        rows[1].push(Annotation { start: zzs, end: zze, row: 1, class: class::DATA, text: format!("Accel Z[1:0]: 0x{az_lo:X}") });

        let sx = bytes[0].val;
        let sy = bytes[1].val;
        let ax = ((bytes[2].val as u16) << 2) | (ax_lo as u16);
        let ay = ((bytes[3].val as u16) << 2) | (ay_lo as u16);
        let az = ((bytes[4].val as u16) << 2) | (az_lo as u16);

        rows[0].push(Annotation {
            start: bytes[0].start,
            end: b5.end,
            row: 0,
            class: class::ADDRESS,
            text: format!("Analog stick: {sx}/{sy}, accelerometer: {ax}/{ay}/{az}, Z: {z_str}, C: {c_str}"),
        });
    }
}

pub fn decode_stacked(
    _c: &NunchukConfig,
    parent_frames: &[ProtocolFrame],
    cancel: &AtomicBool,
    rows: &mut [Vec<Annotation>],
    _out_frames: &mut Vec<ProtocolFrame>,
) {
    let mut addressed = false;
    let mut is_write = false;
    let mut tx_start = 0u64;
    let mut write_bytes: Vec<(u64, u64, u8)> = Vec::new();
    let mut read_bytes: Vec<ReadByte> = Vec::new();
    let mut last_bits: Option<[[u64; 3]; 8]> = None;

    let flush = |addressed: &mut bool,
                 is_write: bool,
                 tx_start: u64,
                 tx_end: u64,
                 write_bytes: &mut Vec<(u64, u64, u8)>,
                 read_bytes: &mut Vec<ReadByte>,
                 rows: &mut [Vec<Annotation>]| {
        if *addressed {
            if is_write && !write_bytes.is_empty() {
                let end = tx_end.max(write_bytes.last().map_or(tx_start, |b| b.1));
                let vals: Vec<u8> = write_bytes.iter().map(|b| b.2).collect();
                let (cls, msg) = match vals.as_slice() {
                    [0x40, 0x00] | [0xF0, 0x55] | [0xFB, 0x00] => (class::CONTROL, "Initialize Nunchuk".to_string()),
                    [reg] => (class::CONTROL, format!("Set register: 0x{reg:02X}")),
                    _ => (
                        class::DATA,
                        format!(
                            "Write {} bytes: {}",
                            vals.len(),
                            vals.iter().map(|v| format!("0x{v:02X}")).collect::<Vec<_>>().join(" ")
                        ),
                    ),
                };
                rows[0].push(Annotation { start: tx_start, end, row: 0, class: cls, text: msg });
            } else if !is_write && !read_bytes.is_empty() {
                emit_read_packet(read_bytes, rows);
            }
        }
        *addressed = false;
        write_bytes.clear();
        read_bytes.clear();
    };

    for (i, frame) in parent_frames.iter().enumerate() {
        if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(tag) = frame.data.get(0).and_then(|v| v.as_str()) else {
            continue;
        };

        match tag {
            "START" | "START REPEAT" => {
                flush(&mut addressed, is_write, tx_start, frame.start, &mut write_bytes, &mut read_bytes, rows);
                tx_start = frame.start;
                last_bits = None;
            }
            "STOP" => {
                flush(&mut addressed, is_write, tx_start, frame.end, &mut write_bytes, &mut read_bytes, rows);
                last_bits = None;
            }
            "BITS" => {
                last_bits = parse_i2c_bits(frame);
            }
            "ADDRESS WRITE" => {
                let addr = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                addressed = addr == NUNCHUK_ADDR;
                is_write = true;
                last_bits = None;
            }
            "ADDRESS READ" => {
                let addr = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                addressed = addr == NUNCHUK_ADDR;
                is_write = false;
                last_bits = None;
            }
            "DATA WRITE" if addressed && is_write => {
                let val = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                last_bits = None;
                write_bytes.push((frame.start, frame.end, val));
                rows[1].push(Annotation {
                    start: frame.start,
                    end: frame.end,
                    row: 1,
                    class: class::DATA,
                    text: format!("Nunchuk write: 0x{val:02X}"),
                });
            }
            "DATA READ" if addressed && !is_write => {
                let val = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                read_bytes.push(ReadByte {
                    start: frame.start,
                    end: frame.end,
                    val,
                    bits: last_bits.take(),
                });
                if read_bytes.len() == 6 {
                    emit_read_packet(&read_bytes, rows);
                    read_bytes.clear();
                }
            }
            _ => {}
        }
    }

    flush(&mut addressed, is_write, tx_start, tx_start, &mut write_bytes, &mut read_bytes, rows);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_init_and_6byte_sensor_report() {
        let frames = vec![
            // Init [0x40, 0x00]
            ProtocolFrame { start: 0, end: 0, data: json!(["START", null]) },
            ProtocolFrame { start: 10, end: 20, data: json!(["ADDRESS WRITE", 0x52]) },
            ProtocolFrame { start: 30, end: 40, data: json!(["DATA WRITE", 0x40]) },
            ProtocolFrame { start: 50, end: 60, data: json!(["DATA WRITE", 0x00]) },
            ProtocolFrame { start: 70, end: 70, data: json!(["STOP", null]) },
            // 6-byte read: 75 7F 70 56 9F ED -> stick 117/127, accel 451/346/639, Z not pressed, C pressed
            ProtocolFrame { start: 100, end: 100, data: json!(["START", null]) },
            ProtocolFrame { start: 110, end: 120, data: json!(["ADDRESS READ", 0x52]) },
            ProtocolFrame { start: 130, end: 140, data: json!(["DATA READ", 0x75]) },
            ProtocolFrame { start: 150, end: 160, data: json!(["DATA READ", 0x7F]) },
            ProtocolFrame { start: 170, end: 180, data: json!(["DATA READ", 0x70]) },
            ProtocolFrame { start: 190, end: 200, data: json!(["DATA READ", 0x56]) },
            ProtocolFrame { start: 210, end: 220, data: json!(["DATA READ", 0x9F]) },
            ProtocolFrame { start: 230, end: 240, data: json!(["DATA READ", 0xED]) },
            ProtocolFrame { start: 250, end: 250, data: json!(["STOP", null]) },
        ];
        let mut rows = vec![Vec::new(), Vec::new()];
        let mut out = Vec::new();
        decode_stacked(&NunchukConfig::default(), &frames, &AtomicBool::new(false), &mut rows, &mut out);

        assert_eq!(rows[0][0].text, "Initialize Nunchuk");
        assert_eq!(
            rows[0][1].text,
            "Analog stick: 117/127, accelerometer: 451/346/639, Z: not pressed, C: pressed"
        );
    }
}
