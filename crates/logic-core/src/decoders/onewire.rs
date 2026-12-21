use super::{bit, class, fmt_value, Annotation, Format, ProtocolFrame};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OneWireConfig {
    pub channel: u8,
    pub overdrive: bool,
    pub format: Format,
}

impl Default for OneWireConfig {
    fn default() -> Self {
        OneWireConfig { channel: 0, overdrive: false, format: Format::Hex }
    }
}

fn rom_command(byte: u8) -> Option<&'static str> {
    match byte {
        0x33 => Some("Read ROM"),
        0x55 => Some("Match ROM"),
        0xCC => Some("Skip ROM"),
        0xF0 => Some("Search ROM"),
        0xEC => Some("Alarm Search"),
        0x3C => Some("Overdrive Skip"),
        0x69 => Some("Overdrive Match"),
        _ => None,
    }
}

pub fn decode(c: &OneWireConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    decode_with_frames(c, s, cancel, out, &mut |_| {});
}

pub fn decode_with_frames(
    c: &OneWireConfig,
    s: &Snapshot,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
    fout: &mut dyn FnMut(ProtocolFrame),
) {
    let rate = s.meta.samplerate as f64;
    if rate < 50_000.0 {
        return;
    }
    let scale = if c.overdrive { 0.125 } else { 1.0 };
    let us = |u: f64| ((u * 1e-6) * rate).round().max(1.0) as u64;

    let reset_min = us(360.0 * scale);
    let presence_wait_max = us(120.0 * scale);
    let presence_min = us(40.0 * scale);
    let presence_max = us(350.0 * scale);
    let sample_delay = us(15.0 * scale);
    let slot_max = us(160.0 * scale);

    let mask = channel_mask(c.channel);
    let mut pos = 0u64;
    let mut n = 0u32;
    let mut expect_rom_cmd = false;
    let mut bit_idx = 0u8;
    let mut byte_val = 0u32;
    let mut byte_start = 0u64;

    while let Some(fall) = s.next_change(mask, pos) {
        n += 1;
        if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        pos = fall;
        if bit(s, c.channel, fall) {
            continue; // only trigger on falling edge
        }
        let Some(rise) = s.next_change(mask, fall) else {
            break;
        };
        let low_len = rise - fall;

        if low_len >= reset_min {
            bit_idx = 0;
            byte_val = 0;
            out(Annotation { start: fall, end: rise, row: 1, class: class::CONTROL, text: "Reset".into() });
            // Look for presence pulse after bus rises.
            if let Some(p_fall) = s.next_change(mask, rise) {
                if p_fall - rise <= presence_wait_max {
                    if let Some(p_rise) = s.next_change(mask, p_fall) {
                        let plen = p_rise - p_fall;
                        if plen >= presence_min && plen <= presence_max {
                            out(Annotation { start: p_fall, end: p_rise, row: 1, class: class::ACK, text: "Presence".into() });
                            fout(ProtocolFrame { start: fall, end: p_rise, data: json!(["RESET/PRESENCE", true]) });
                            expect_rom_cmd = true;
                            pos = p_rise;
                            continue;
                        }
                    }
                }
            }
            let np_end = (rise + presence_wait_max).min(s.len);
            out(Annotation { start: rise, end: np_end, row: 1, class: class::WARN, text: "No presence".into() });
            fout(ProtocolFrame { start: fall, end: np_end, data: json!(["RESET/PRESENCE", false]) });
            expect_rom_cmd = false;
            pos = rise;
            continue;
        }

        // Data bit time slot (LSB first).
        if low_len > slot_max {
            bit_idx = 0;
            pos = rise;
            continue;
        }
        if bit_idx == 0 {
            byte_start = fall;
            byte_val = 0;
        }
        let sample_at = (fall + sample_delay).min(s.len - 1);
        let b = bit(s, c.channel, sample_at) as u32;
        fout(ProtocolFrame { start: fall, end: rise.max(sample_at + 1), data: json!(["BIT", b]) });
        byte_val |= b << bit_idx;
        bit_idx += 1;
        pos = rise;

        if bit_idx == 8 {
            let byte_end = rise.max(sample_at + 1);
            if expect_rom_cmd {
                let text = match rom_command(byte_val as u8) {
                    Some(name) => format!("{name} ({})", fmt_value(byte_val, 8, c.format)),
                    None => fmt_value(byte_val, 8, c.format),
                };
                out(Annotation { start: byte_start, end: byte_end, row: 0, class: class::ADDRESS, text });
                expect_rom_cmd = false;
            } else {
                out(Annotation { start: byte_start, end: byte_end, row: 0, class: class::DATA, text: fmt_value(byte_val, 8, c.format) });
            }
            bit_idx = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    #[test]
    fn decodes_reset_presence_and_bytes() {
        // 1 MHz => 1 sample = 1 us.
        let mut b = Builder::new(1);
        // Reset: 480 us low, 30 us high, Presence: 100 us low, 100 us high.
        b.set(0, false);
        b.hold(479);
        b.set(0, true);
        b.hold(29);
        b.set(0, false);
        b.hold(99);
        b.set(0, true);
        b.hold(99);
        // Send 0xCC (Skip ROM) then 0x44 (Convert T), LSB first.
        for byte in [0xCCu8, 0x44u8] {
            for i in 0..8 {
                let bit = (byte >> i) & 1 == 1;
                b.set(0, false);
                if bit {
                    b.hold(5); // 6 us low for '1'
                    b.set(0, true);
                    b.hold(59);
                } else {
                    b.hold(59); // 60 us low for '0'
                    b.set(0, true);
                    b.hold(9);
                }
            }
        }
        let s = b.snap(1_000_000);
        let mut got = vec![];
        decode(&OneWireConfig::default(), &s, &AtomicBool::new(false), &mut |a| got.push(a));
        let texts: Vec<&str> = got.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(texts, ["Reset", "Presence", "Skip ROM (0xCC)", "0x44"]);
    }
}
