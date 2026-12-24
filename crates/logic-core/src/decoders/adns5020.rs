//! Clean-room MIT Avago ADNS-5020 / ADNS-2051 optical mouse sensor SPI stacked decoder.
//!
//! Implemented strictly from the Avago ADNS-5020 and ADNS-2051 datasheets:
//! half-duplex 2-wire synchronous serial (SCLK + SDIO) carrying 2-byte register
//! transactions `[bit 7 = W/R#, bits 6..0 = address]` followed by 8-bit data.

use super::{class, Annotation, ProtocolFrame};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Adns5020Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u32>,
}

fn reg_name(addr: u8) -> Option<&'static str> {
    match addr {
        0x00 => Some("Product_ID"),
        0x01 => Some("Revision_ID"),
        0x02 => Some("Motion"),
        0x03 => Some("Delta_X"),
        0x04 => Some("Delta_Y"),
        0x05 => Some("SQUAL"),
        0x06 => Some("Shutter_Upper"),
        0x07 => Some("Shutter_Lower"),
        0x08 => Some("Maximum_Pixel"),
        0x09 => Some("Pixel_Sum"),
        0x0A => Some("Minimum_Pixel"),
        0x0B => Some("Pixel_Grab"),
        0x0D => Some("Mouse_Control"),
        0x3A => Some("Chip_Reset"),
        0x3F => Some("Inv_Rev_ID"),
        0x63 => Some("Motion_Burst"),
        _ => None,
    }
}

pub fn decode_stacked(
    _c: &Adns5020Config,
    parent_frames: &[ProtocolFrame],
    cancel: &AtomicBool,
    rows: &mut [Vec<Annotation>],
    _out_frames: &mut Vec<ProtocolFrame>,
) {
    // Pending address byte: (start, is_write, reg_addr)
    let mut pending: Option<(u64, bool, u8)> = None;

    for (i, frame) in parent_frames.iter().enumerate() {
        if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(tag) = frame.data.get(0).and_then(|v| v.as_str()) else {
            continue;
        };

        match tag {
            "CS-CHANGE" => {
                // If CS deasserts (transitions to 1), reset any partial pair.
                if frame.data.get(2).and_then(|v| v.as_u64()) == Some(1) {
                    pending = None;
                }
            }
            "DATA" => {
                // Half-duplex SDIO is typically captured on MOSI; fall back to MISO if MOSI is absent.
                let byte = frame
                    .data
                    .get(1)
                    .and_then(|v| v.as_u64())
                    .or_else(|| frame.data.get(2).and_then(|v| v.as_u64()));
                let Some(val) = byte.map(|v| (v & 0xFF) as u8) else {
                    continue;
                };

                if let Some((start, is_write, addr)) = pending.take() {
                    let text = match reg_name(addr) {
                        Some(name) => match addr {
                            0x03 | 0x04 => {
                                let signed = val as i8;
                                format!("{name}: {val} ({signed:+})")
                            }
                            _ => format!("{name}: {val}"),
                        },
                        None => format!("Reserved 0x{addr:02X}: 0x{val:02X}"),
                    };
                    let (row, cls) = if is_write {
                        (1u8, class::ADDRESS)
                    } else {
                        (0u8, if reg_name(addr).is_some() { class::DATA } else { class::WARN })
                    };
                    rows[row as usize].push(Annotation {
                        start,
                        end: frame.end,
                        row,
                        class: cls,
                        text,
                    });
                } else {
                    let is_write = (val & 0x80) != 0;
                    let addr = val & 0x7F;
                    pending = Some((frame.start, is_write, addr));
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
    fn decodes_register_reads_and_writes() {
        let frames = vec![
            // Read Motion (0x02) -> 128
            ProtocolFrame { start: 10, end: 20, data: json!(["DATA", 0x02, null]) },
            ProtocolFrame { start: 30, end: 40, data: json!(["DATA", 0x80, null]) },
            // Read Delta_Y (0x04) -> 255 (-1)
            ProtocolFrame { start: 50, end: 60, data: json!(["DATA", 0x04, null]) },
            ProtocolFrame { start: 70, end: 80, data: json!(["DATA", 0xFF, null]) },
            // Write Chip_Reset (0x3A | 0x80 = 0xBA) <- 0x5A
            ProtocolFrame { start: 90, end: 100, data: json!(["DATA", 0xBA, null]) },
            ProtocolFrame { start: 110, end: 120, data: json!(["DATA", 0x5A, null]) },
        ];
        let mut rows = vec![Vec::new(), Vec::new()];
        let mut out = Vec::new();
        decode_stacked(&Adns5020Config::default(), &frames, &AtomicBool::new(false), &mut rows, &mut out);

        assert_eq!(rows[0].len(), 2);
        assert_eq!(rows[0][0].text, "Motion: 128");
        assert_eq!(rows[0][1].text, "Delta_Y: 255 (-1)");
        assert_eq!(rows[1].len(), 1);
        assert_eq!(rows[1][0].text, "Chip_Reset: 90");
    }
}
