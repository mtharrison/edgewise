//! Clean-room MIT I²C address & direction filter decoder.
//!
//! Consumes structured `"i2c"` `ProtocolFrame`s, filters transactions by 7-bit
//! slave address and transfer direction (`"both"`, `"read"`, `"write"`), and
//! re-emits matching `"i2c"` frames so downstream I²C stacked decoders (such as
//! `edid` or `mxc6225xu`) can run on a shared multi-device bus.

use super::{class, Annotation, ProtocolFrame};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct I2cFilterConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u32>,
    /// 7-bit I²C target address (`0` matches any address).
    pub address: u8,
    /// Transfer direction filter: `"both"`, `"read"`, or `"write"`.
    pub direction: String,
}

impl Default for I2cFilterConfig {
    fn default() -> Self {
        Self {
            parent_id: None,
            address: 0,
            direction: "both".into(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DirFilter {
    Both,
    Read,
    Write,
}

impl DirFilter {
    fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "read" | "r" => Self::Read,
            "write" | "w" => Self::Write,
            _ => Self::Both,
        }
    }

    fn matches(self, is_read: bool) -> bool {
        match self {
            Self::Both => true,
            Self::Read => is_read,
            Self::Write => !is_read,
        }
    }
}

pub fn decode_stacked(
    c: &I2cFilterConfig,
    parent_frames: &[ProtocolFrame],
    cancel: &AtomicBool,
    rows: &mut [Vec<Annotation>],
    out_frames: &mut Vec<ProtocolFrame>,
) {
    let target_addr = c.address & 0x7F;
    let dir_filter = DirFilter::from_str(&c.direction);

    // Buffered frames between START/START REPEAT and the ADDRESS frame.
    let mut pending: Vec<ProtocolFrame> = Vec::new();
    let mut segment_matched = false;
    let mut packet_emitted = false;

    for (i, frame) in parent_frames.iter().enumerate() {
        if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(tag) = frame.data.get(0).and_then(|v| v.as_str()) else {
            continue;
        };

        match tag {
            "START" => {
                pending.clear();
                pending.push(frame.clone());
                segment_matched = false;
                packet_emitted = false;
            }
            "START REPEAT" => {
                pending.clear();
                if packet_emitted {
                    pending.push(frame.clone());
                } else {
                    // Previous segment was filtered out; promote Sr to START if this segment matches.
                    pending.push(ProtocolFrame {
                        start: frame.start,
                        end: frame.end,
                        data: json!(["START", null]),
                    });
                }
                segment_matched = false;
            }
            "ADDRESS READ" | "ADDRESS WRITE" => {
                let is_read = tag == "ADDRESS READ";
                let addr = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                let addr_ok = target_addr == 0 || addr == target_addr;
                let dir_ok = dir_filter.matches(is_read);
                if addr_ok && dir_ok {
                    segment_matched = true;
                    packet_emitted = true;
                    out_frames.extend(pending.drain(..));
                    out_frames.push(frame.clone());
                    let rw = if is_read { "Read" } else { "Write" };
                    rows[0].push(Annotation {
                        start: frame.start,
                        end: frame.end,
                        row: 0,
                        class: class::ADDRESS,
                        text: format!("{rw} 0x{addr:02X}"),
                    });
                } else {
                    pending.clear();
                    segment_matched = false;
                }
            }
            "BITS" => {
                if segment_matched {
                    out_frames.push(frame.clone());
                } else if !pending.is_empty() {
                    // BITS preceding ADDRESS READ/WRITE belong to the address byte.
                    pending.push(frame.clone());
                }
            }
            "DATA READ" | "DATA WRITE" => {
                if segment_matched {
                    out_frames.push(frame.clone());
                    if let Some(val) = frame.data.get(1).and_then(|v| v.as_u64()) {
                        rows[0].push(Annotation {
                            start: frame.start,
                            end: frame.end,
                            row: 0,
                            class: class::DATA,
                            text: format!("0x{:02X}", val as u8),
                        });
                    }
                }
            }
            "ACK" | "NACK" => {
                if segment_matched {
                    out_frames.push(frame.clone());
                }
            }
            "STOP" => {
                if packet_emitted {
                    out_frames.push(frame.clone());
                }
                pending.clear();
                segment_matched = false;
                packet_emitted = false;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(start: u64, end: u64, data: serde_json::Value) -> ProtocolFrame {
        ProtocolFrame { start, end, data }
    }

    #[test]
    fn filters_by_address_and_direction() {
        let input = vec![
            mk(10, 10, json!(["START", null])),
            mk(11, 20, json!(["ADDRESS WRITE", 0x15])),
            mk(21, 22, json!(["ACK", null])),
            mk(23, 30, json!(["DATA WRITE", 0x02])),
            mk(31, 32, json!(["ACK", null])),
            mk(35, 35, json!(["STOP", null])),
            mk(40, 40, json!(["START", null])),
            mk(41, 50, json!(["ADDRESS WRITE", 0x50])),
            mk(51, 52, json!(["ACK", null])),
            mk(53, 60, json!(["DATA WRITE", 0x00])),
            mk(61, 62, json!(["ACK", null])),
            mk(65, 65, json!(["START REPEAT", null])),
            mk(66, 75, json!(["ADDRESS READ", 0x50])),
            mk(76, 77, json!(["ACK", null])),
            mk(78, 85, json!(["DATA READ", 0xAB])),
            mk(86, 87, json!(["NACK", null])),
            mk(90, 90, json!(["STOP", null])),
        ];

        // Address 0x50, both directions
        let cfg = I2cFilterConfig { parent_id: Some(0), address: 0x50, direction: "both".into() };
        let mut rows = vec![Vec::new()];
        let mut out = Vec::new();
        decode_stacked(&cfg, &input, &AtomicBool::new(false), &mut rows, &mut out);
        let tags: Vec<&str> = out.iter().map(|f| f.data[0].as_str().unwrap()).collect();
        assert_eq!(
            tags,
            ["START", "ADDRESS WRITE", "ACK", "DATA WRITE", "ACK", "START REPEAT", "ADDRESS READ", "ACK", "DATA READ", "NACK", "STOP"]
        );
        let texts: Vec<&str> = rows[0].iter().map(|a| a.text.as_str()).collect();
        assert_eq!(texts, ["Write 0x50", "0x00", "Read 0x50", "0xAB"]);

        // Address 0x50, read only: Sr promoted to START since preceding write segment was filtered out
        let cfg_r = I2cFilterConfig { parent_id: Some(0), address: 0x50, direction: "read".into() };
        let mut rows_r = vec![Vec::new()];
        let mut out_r = Vec::new();
        decode_stacked(&cfg_r, &input, &AtomicBool::new(false), &mut rows_r, &mut out_r);
        let tags_r: Vec<&str> = out_r.iter().map(|f| f.data[0].as_str().unwrap()).collect();
        assert_eq!(tags_r, ["START", "ADDRESS READ", "ACK", "DATA READ", "NACK", "STOP"]);
    }
}
