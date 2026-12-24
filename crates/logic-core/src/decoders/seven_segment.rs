//! Clean-room 7-segment LED display decoder.
//!
//! Decodes standard 7-segment patterns across channels A–G plus optional DP
//! (decimal point) with configurable common-cathode (active-high) or
//! common-anode (active-low) polarity, optional transition-skew debouncing,
//! hex digits `0`–`9` / `A`–`F`, `-`, blank, common letters, decimal-point
//! suffix, and raw hex pattern fallback.

use super::{class, Annotation};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SevenSegmentConfig {
    pub a: u8,
    pub b: u8,
    pub c: u8,
    pub d: u8,
    pub e: u8,
    pub f: u8,
    pub g: u8,
    pub dp: Option<u8>,
    /// `false` = common-cathode (active-high, default); `true` = common-anode (active-low).
    pub active_low: bool,
    /// Minimum stable interval in microseconds to ignore multi-pin transition skew (default 0).
    pub min_stable_us: f64,
}

impl Default for SevenSegmentConfig {
    fn default() -> Self {
        SevenSegmentConfig {
            a: 0,
            b: 1,
            c: 2,
            d: 3,
            e: 4,
            f: 5,
            g: 6,
            dp: None,
            active_low: false,
            min_stable_us: 0.0,
        }
    }
}

/// Bitmask layout: bit 0 = A (top), 1 = B (upper-right), 2 = C (lower-right),
/// 3 = D (bottom), 4 = E (lower-left), 5 = F (upper-left), 6 = G (middle).
fn decode_glyph(pat: u8) -> Option<&'static str> {
    match pat & 0x7F {
        0x00 => Some(""),     // blank
        0x3F => Some("0"),    // abcdef
        0x06 => Some("1"),    // bc
        0x5B => Some("2"),    // abdeg
        0x4F => Some("3"),    // abcdg
        0x66 => Some("4"),    // bcfg
        0x6D => Some("5"),    // acdfg
        0x7D => Some("6"),    // acdefg
        0x07 | 0x27 => Some("7"), // abc (standard) or abcf (hooked)
        0x7F => Some("8"),    // abcdefg
        0x6F | 0x67 => Some("9"), // abcdfg or abcfg
        0x77 => Some("A"),    // abcefg
        0x7C => Some("B"),    // cdefg (standard 7-seg lowercase b for hex B)
        0x39 => Some("C"),    // adef
        0x5E => Some("D"),    // bcdeg (standard 7-seg lowercase d for hex D)
        0x79 => Some("E"),    // adefg
        0x71 => Some("F"),    // aefg
        0x40 => Some("-"),    // g
        0x76 => Some("H"),    // bcefg
        0x74 => Some("h"),    // cefg
        0x38 => Some("L"),    // def
        0x73 => Some("P"),    // abefg
        0x3E => Some("U"),    // bcdef
        0x1C => Some("u"),    // cde
        0x5C => Some("o"),    // cdeg
        0x58 => Some("c"),    // deg
        0x50 => Some("r"),    // eg
        0x78 => Some("t"),    // defg
        0x54 => Some("n"),    // ceg
        0x1E => Some("J"),    // bcde
        0x6E => Some("y"),    // bcdfg
        0x08 => Some("_"),    // d
        0x48 => Some("="),    // dg
        _ => None,
    }
}

fn format_segments(pat: u8, dp: bool) -> String {
    const NAMES: [char; 7] = ['a', 'b', 'c', 'd', 'e', 'f', 'g'];
    let mut s = String::with_capacity(10);
    for (i, ch) in NAMES.iter().enumerate() {
        if (pat >> i) & 1 != 0 {
            s.push(*ch);
        }
    }
    if dp {
        if !s.is_empty() {
            s.push('+');
        }
        s.push_str("DP");
    }
    if s.is_empty() {
        "none".into()
    } else {
        s
    }
}

pub fn decode(c: &SevenSegmentConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    if s.len == 0 {
        return;
    }
    let seg_masks = [
        channel_mask(c.a),
        channel_mask(c.b),
        channel_mask(c.c),
        channel_mask(c.d),
        channel_mask(c.e),
        channel_mask(c.f),
        channel_mask(c.g),
    ];
    let dp_mask = c.dp.map(channel_mask);
    let mut all_mask = 0u64;
    for m in seg_masks {
        all_mask |= m;
    }
    if let Some(dm) = dp_mask {
        all_mask |= dm;
    }

    let min_stable_samples = if s.meta.samplerate > 0 && c.min_stable_us.is_finite() && c.min_stable_us > 0.0 {
        (c.min_stable_us * 1e-6 * s.meta.samplerate as f64).round().max(1.0) as u64
    } else {
        1u64
    };

    let read_state = |v: u64| -> (u8, bool) {
        let mut pat = 0u8;
        for (i, &m) in seg_masks.iter().enumerate() {
            let active = ((v & m) != 0) != c.active_low;
            if active {
                pat |= 1 << i;
            }
        }
        let dp = dp_mask.is_some_and(|dm| ((v & dm) != 0) != c.active_low);
        (pat, dp)
    };

    let mut emit_span = |start: u64, end: u64, pat: u8, dp: bool| {
        if end.saturating_sub(start) < min_stable_samples {
            return;
        }
        let (cls, text) = match decode_glyph(pat) {
            Some("") => {
                if dp {
                    (class::DATA, ".".to_string())
                } else {
                    (class::CONTROL, "blank".to_string())
                }
            }
            Some(sym) => {
                let mut t = sym.to_string();
                if dp {
                    t.push('.');
                }
                (class::DATA, t)
            }
            None => {
                let mut t = format!("0x{pat:02X}");
                if dp {
                    t.push('.');
                }
                (class::WARN, t)
            }
        };
        out(Annotation { start, end, row: 0, class: cls, text });
        out(Annotation {
            start,
            end,
            row: 1,
            class: class::CONTROL,
            text: format_segments(pat, dp),
        });
    };

    let (mut cur_pat, mut cur_dp) = read_state(s.get(0));
    let mut span_start = 0u64;
    let mut pos = 0u64;
    let mut n = 0u32;

    while let Some(e) = s.next_change(all_mask, pos) {
        n += 1;
        if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let (next_pat, next_dp) = read_state(s.get(e));
        if next_pat != cur_pat || next_dp != cur_dp {
            emit_span(span_start, e, cur_pat, cur_dp);
            cur_pat = next_pat;
            cur_dp = next_dp;
            span_start = e;
        }
        pos = e;
    }
    emit_span(span_start, s.len, cur_pat, cur_dp);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Capture;

    const HEX_PATS: [u8; 16] = [
        0x3F, 0x06, 0x5B, 0x4F, 0x66, 0x6D, 0x7D, 0x07,
        0x7F, 0x6F, 0x77, 0x7C, 0x39, 0x5E, 0x79, 0x71,
    ];

    fn push_pattern(buf: &mut Vec<u8>, pat: u8, dp: bool, active_low: bool, hold: usize) {
        let mut word = (pat & 0x7F) | if dp { 0x80 } else { 0 };
        if active_low {
            word = !word;
        }
        buf.extend(std::iter::repeat(word).take(hold));
    }

    #[test]
    fn decodes_hex_digits_minus_blank_dp_and_raw_fallback() {
        let mut buf = Vec::new();
        for (i, &p) in HEX_PATS.iter().enumerate() {
            push_pattern(&mut buf, p, i % 2 == 1, false, 10);
        }
        push_pattern(&mut buf, 0x40, false, false, 10); // '-'
        push_pattern(&mut buf, 0x00, false, false, 10); // blank
        push_pattern(&mut buf, 0x00, true, false, 10);  // '.' (DP only)
        push_pattern(&mut buf, 0x4E, false, false, 10); // raw fallback 0x4E
        let cap = Capture::new(1_000_000, 8);
        cap.append(&buf);
        let snap = cap.snapshot();

        let cfg = SevenSegmentConfig { dp: Some(7), ..Default::default() };
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let disp: Vec<&str> = anns.iter().filter(|a| a.row == 0).map(|a| a.text.as_str()).collect();
        assert_eq!(
            disp,
            [
                "0", "1.", "2", "3.", "4", "5.", "6", "7.",
                "8", "9.", "A", "B.", "C", "D.", "E", "F.",
                "-", "blank", ".", "0x4E"
            ]
        );
        let raw_ann = anns.iter().find(|a| a.row == 0 && a.text == "0x4E").unwrap();
        assert_eq!(raw_ann.class, class::WARN);
    }

    #[test]
    fn decodes_common_anode_active_low_and_filters_transition_skew() {
        let mut buf = Vec::new();
        push_pattern(&mut buf, 0x3F, true, true, 100);  // '0.' (100 µs at 1 MHz)
        push_pattern(&mut buf, 0x36, false, true, 1);   // 1 µs multi-pin skew glitch
        push_pattern(&mut buf, 0x06, false, true, 100); // '1'
        let cap = Capture::new(1_000_000, 8);
        cap.append(&buf);
        let snap = cap.snapshot();

        let cfg = SevenSegmentConfig {
            dp: Some(7),
            active_low: true,
            min_stable_us: 10.0,
            ..Default::default()
        };
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let disp: Vec<&str> = anns.iter().filter(|a| a.row == 0).map(|a| a.text.as_str()).collect();
        assert_eq!(disp, ["0.", "1"]);
    }

    #[test]
    fn handles_empty_capture_and_no_dp_channel() {
        let empty = Capture::new(1_000_000, 7).snapshot();
        let mut anns = Vec::new();
        decode(&SevenSegmentConfig::default(), &empty, &AtomicBool::new(false), &mut |a| anns.push(a));
        assert!(anns.is_empty());

        // Without DP configured, high bit 7 is ignored and does not add '.'
        let mut buf = Vec::new();
        push_pattern(&mut buf, 0x77, true, false, 10); // 'A' with bit 7 set, dp=None
        let cap = Capture::new(1_000_000, 8);
        cap.append(&buf);
        decode(&SevenSegmentConfig::default(), &cap.snapshot(), &AtomicBool::new(false), &mut |a| anns.push(a));
        let disp: Vec<&str> = anns.iter().filter(|a| a.row == 0).map(|a| a.text.as_str()).collect();
        assert_eq!(disp, ["A"]);
    }
}
