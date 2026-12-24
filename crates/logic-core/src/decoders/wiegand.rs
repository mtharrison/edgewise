//! Clean-room Wiegand access-control interface decoder.
//!
//! Implemented from the public Wiegand interface specification (SIA / HID H10301):
//! - Two data lines `D0` (DATA0) and `D1` (DATA1), normally active-low (idle HIGH,
//!   pulses LOW for 20–500 µs with ~1–2 ms inter-bit spacing).
//! - Frames are automatically delimited by an inter-pulse timeout (`bit_timeout_ms`).
//! - Built-in field extraction & parity verification:
//!   - **26-bit (H10301)**: P0 even parity (bits 0..=12), 8-bit Facility Code (bits 1..=8),
//!     16-bit Card Number (bits 9..=24), P25 odd parity (bits 13..=25).
//!   - **34-bit**: P0 even parity (bits 0..=16), 16-bit Facility Code (bits 1..=16),
//!     16-bit Card Number (bits 17..=32), P33 odd parity (bits 17..=33).
//!   - **Generic N-bit**: arbitrary-width raw hexadecimal display.

use super::{class, fmt_value, Annotation, Format};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WiegandConfig {
    pub d0: u8,
    pub d1: u8,
    /// True for standard open-collector Wiegand (idle HIGH, active-LOW pulses).
    pub active_low: bool,
    /// Inter-pulse silence threshold (ms) used to end a frame (default 25 ms).
    pub bit_timeout_ms: f64,
    pub format: Format,
}

impl Default for WiegandConfig {
    fn default() -> Self {
        WiegandConfig {
            d0: 0,
            d1: 1,
            active_low: true,
            bit_timeout_ms: 25.0,
            format: Format::Hex,
        }
    }
}

#[derive(Clone, Copy)]
struct BitPulse {
    val: u8,
    start: u64,
    end: u64,
    collision: bool,
}

fn bits_to_u32(bits: &[BitPulse]) -> u32 {
    let mut v = 0u32;
    for b in bits {
        v = (v << 1) | (b.val as u32);
    }
    v
}

fn bits_to_hex(bits: &[BitPulse]) -> String {
    if bits.is_empty() {
        return "0x0".into();
    }
    let hex_digits = bits.len().div_ceil(4);
    let pad = hex_digits * 4 - bits.len();
    let mut out = String::with_capacity(2 + hex_digits);
    out.push_str("0x");
    let mut nib = 0u8;
    let mut count = pad;
    for b in bits {
        nib = (nib << 1) | b.val;
        count += 1;
        if count == 4 {
            out.push(char::from_digit(nib as u32, 16).unwrap().to_ascii_uppercase());
            nib = 0;
            count = 0;
        }
    }
    out
}

fn count_ones(bits: &[BitPulse]) -> usize {
    bits.iter().filter(|b| b.val != 0).count()
}

fn flush_frame(c: &WiegandConfig, bits: &[BitPulse], out: &mut dyn FnMut(Annotation)) {
    if bits.is_empty() {
        return;
    }
    let start = bits[0].start;
    let end = bits.last().unwrap().end;
    let has_collision = bits.iter().any(|b| b.collision);

    for b in bits {
        out(Annotation {
            start: b.start,
            end: b.end,
            row: 2,
            class: if b.collision { class::ERROR } else { class::DATA },
            text: if b.collision {
                "ERR".into()
            } else if b.val != 0 {
                "1".into()
            } else {
                "0".into()
            },
        });
    }

    match bits.len() {
        26 => {
            let p_even_ok = count_ones(&bits[0..=12]) % 2 == 0;
            let p_odd_ok = count_ones(&bits[13..=25]) % 2 == 1;
            let fc = bits_to_u32(&bits[1..=8]);
            let card = bits_to_u32(&bits[9..=24]);
            let ok = p_even_ok && p_odd_ok && !has_collision;

            out(Annotation {
                start: bits[0].start,
                end: bits[0].end,
                row: 1,
                class: if p_even_ok { class::ACK } else { class::ERROR },
                text: format!("P_even={} ({})", bits[0].val, if p_even_ok { "OK" } else { "ERR" }),
            });
            out(Annotation {
                start: bits[1].start,
                end: bits[8].end,
                row: 1,
                class: class::ADDRESS,
                text: format!("Facility: {} ({fc})", fmt_value(fc, 8, c.format)),
            });
            out(Annotation {
                start: bits[9].start,
                end: bits[24].end,
                row: 1,
                class: class::DATA,
                text: format!("Card: {} ({card})", fmt_value(card, 16, c.format)),
            });
            out(Annotation {
                start: bits[25].start,
                end: bits[25].end,
                row: 1,
                class: if p_odd_ok { class::ACK } else { class::ERROR },
                text: format!("P_odd={} ({})", bits[25].val, if p_odd_ok { "OK" } else { "ERR" }),
            });
            out(Annotation {
                start,
                end,
                row: 0,
                class: if ok { class::DATA } else { class::ERROR },
                text: format!(
                    "W26 FC={} ({}) Card={} ({}){}",
                    fmt_value(fc, 8, c.format),
                    fc,
                    fmt_value(card, 16, c.format),
                    card,
                    if ok { "" } else { " [ERR]" }
                ),
            });
        }
        34 => {
            let p_even_ok = count_ones(&bits[0..=16]) % 2 == 0;
            let p_odd_ok = count_ones(&bits[17..=33]) % 2 == 1;
            let fc = bits_to_u32(&bits[1..=16]);
            let card = bits_to_u32(&bits[17..=32]);
            let ok = p_even_ok && p_odd_ok && !has_collision;

            out(Annotation {
                start: bits[0].start,
                end: bits[0].end,
                row: 1,
                class: if p_even_ok { class::ACK } else { class::ERROR },
                text: format!("P_even={} ({})", bits[0].val, if p_even_ok { "OK" } else { "ERR" }),
            });
            out(Annotation {
                start: bits[1].start,
                end: bits[16].end,
                row: 1,
                class: class::ADDRESS,
                text: format!("Facility: {} ({fc})", fmt_value(fc, 16, c.format)),
            });
            out(Annotation {
                start: bits[17].start,
                end: bits[32].end,
                row: 1,
                class: class::DATA,
                text: format!("Card: {} ({card})", fmt_value(card, 16, c.format)),
            });
            out(Annotation {
                start: bits[33].start,
                end: bits[33].end,
                row: 1,
                class: if p_odd_ok { class::ACK } else { class::ERROR },
                text: format!("P_odd={} ({})", bits[33].val, if p_odd_ok { "OK" } else { "ERR" }),
            });
            out(Annotation {
                start,
                end,
                row: 0,
                class: if ok { class::DATA } else { class::ERROR },
                text: format!(
                    "W34 FC={} ({}) Card={} ({}){}",
                    fmt_value(fc, 16, c.format),
                    fc,
                    fmt_value(card, 16, c.format),
                    card,
                    if ok { "" } else { " [ERR]" }
                ),
            });
        }
        n => {
            let raw_hex = bits_to_hex(bits);
            out(Annotation {
                start,
                end,
                row: 1,
                class: if has_collision { class::ERROR } else { class::DATA },
                text: format!("Raw ({n}b): {raw_hex}"),
            });
            out(Annotation {
                start,
                end,
                row: 0,
                class: if has_collision { class::ERROR } else { class::DATA },
                text: format!(
                    "{n}b: {raw_hex}{}",
                    if has_collision { " [COLLISION]" } else { "" }
                ),
            });
        }
    }
}

pub fn decode(c: &WiegandConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    if s.len < 2 || s.meta.samplerate == 0 {
        return;
    }
    let m0 = channel_mask(c.d0);
    let m1 = channel_mask(c.d1);
    let mask = m0 | m1;
    let timeout_ms = if c.bit_timeout_ms.is_finite() {
        c.bit_timeout_ms.clamp(0.1, 5_000.0)
    } else {
        25.0
    };
    let timeout_samples = (timeout_ms * 1e-3 * s.meta.samplerate as f64).round().max(1.0) as u64;

    let active_of = |v: u64, ch_m: u64| -> bool { ((v & ch_m) != 0) != c.active_low };

    let v_init = s.get(0);
    let mut prev0 = active_of(v_init, m0);
    let mut prev1 = active_of(v_init, m1);

    let mut frame: Vec<BitPulse> = Vec::new();
    let mut open_bit: Option<(u8, u64, bool)> = None; // (val, start, collision)
    let mut pos = 0u64;
    let mut edges = 0u32;

    while let Some(e) = s.next_change(mask, pos) {
        edges += 1;
        if edges % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let v = s.get(e);
        let a0 = active_of(v, m0);
        let a1 = active_of(v, m1);

        let d0_start = !prev0 && a0;
        let d1_start = !prev1 && a1;

        // Close active pulse when both lines return idle (or on transition)
        if let Some((val, p_start, mut coll)) = open_bit {
            if a0 && a1 {
                coll = true;
                open_bit = Some((val, p_start, coll));
            } else if !a0 && !a1 {
                frame.push(BitPulse { val, start: p_start, end: e, collision: coll });
                open_bit = None;
            } else if (val == 0 && d1_start) || (val == 1 && d0_start) {
                // Opposite line went active before the first finished -> collision
                open_bit = Some((val, p_start, true));
            }
        }

        // Open new pulse when entering active from idle
        if open_bit.is_none() && (d0_start || d1_start) {
            if let Some(last) = frame.last() {
                if e.saturating_sub(last.end) > timeout_samples {
                    flush_frame(c, &frame, out);
                    frame.clear();
                }
            }
            if d0_start && d1_start {
                open_bit = Some((0, e, true));
            } else if d0_start {
                open_bit = Some((0, e, false));
            } else {
                open_bit = Some((1, e, false));
            }
        }

        prev0 = a0;
        prev1 = a1;
        pos = e;
    }

    if let Some((val, p_start, coll)) = open_bit {
        frame.push(BitPulse { val, start: p_start, end: s.len, collision: coll });
    }
    flush_frame(c, &frame, out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    /// Sample rate 20 kHz => 1 sample = 50 µs.
    const RATE: u64 = 20_000;

    fn emit_wiegand_bits(b: &mut Builder, d0: u8, d1: u8, active_low: bool, bits: &[u8]) {
        let idle = active_low;
        let act = !active_low;
        for &bit in bits {
            if bit == 0 {
                b.set(d0, act);
                b.hold(4); // 200 µs pulse
                b.set(d0, idle);
            } else {
                b.set(d1, act);
                b.hold(4);
                b.set(d1, idle);
            }
            b.hold(36); // 1.8 ms inter-bit gap
        }
    }

    fn make_w26(fc: u8, card: u16) -> Vec<u8> {
        let mut body = Vec::with_capacity(24);
        for k in (0..8).rev() {
            body.push((fc >> k) & 1);
        }
        for k in (0..16).rev() {
            body.push(((card >> k) & 1) as u8);
        }
        let p_even = (body[..12].iter().map(|&x| x as usize).sum::<usize>() % 2) as u8;
        let p_odd = if body[12..].iter().map(|&x| x as usize).sum::<usize>() % 2 == 0 { 1 } else { 0 };
        let mut out = Vec::with_capacity(26);
        out.push(p_even);
        out.extend(body);
        out.push(p_odd);
        out
    }

    fn make_w34(fc: u16, card: u16) -> Vec<u8> {
        let mut body = Vec::with_capacity(32);
        for k in (0..16).rev() {
            body.push(((fc >> k) & 1) as u8);
        }
        for k in (0..16).rev() {
            body.push(((card >> k) & 1) as u8);
        }
        let p_even = (body[..16].iter().map(|&x| x as usize).sum::<usize>() % 2) as u8;
        let p_odd = if body[16..].iter().map(|&x| x as usize).sum::<usize>() % 2 == 0 { 1 } else { 0 };
        let mut out = Vec::with_capacity(34);
        out.push(p_even);
        out.extend(body);
        out.push(p_odd);
        out
    }

    #[test]
    fn decodes_26bit_34bit_and_generic_nbit_frames() {
        let mut b = Builder::new(0b11);
        b.hold(1_000);
        // 26-bit H10301: FC=0x12 (18), Card=0x3456 (13398)
        emit_wiegand_bits(&mut b, 0, 1, true, &make_w26(0x12, 0x3456));
        b.hold(2_000); // 100 ms gap (> 25 ms timeout)
        // 34-bit: FC=0x4532 (17714), Card=0x0488 (1160)
        emit_wiegand_bits(&mut b, 0, 1, true, &make_w34(0x4532, 0x0488));
        b.hold(2_000);
        // Generic 8-bit keypad press: 0xA5
        emit_wiegand_bits(&mut b, 0, 1, true, &[1, 0, 1, 0, 0, 1, 0, 1]);
        b.hold(1_000);

        let snap = b.snap(RATE);
        let mut anns = Vec::new();
        decode(&WiegandConfig::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].text, "W26 FC=0x12 (18) Card=0x3456 (13398)");
        assert_eq!(frames[0].class, class::DATA);
        assert_eq!(frames[1].text, "W34 FC=0x4532 (17714) Card=0x0488 (1160)");
        assert_eq!(frames[1].class, class::DATA);
        assert_eq!(frames[2].text, "8b: 0xA5");
        assert_eq!(frames[2].class, class::DATA);
    }

    #[test]
    fn flags_wiegand_parity_and_collision_errors_and_active_high() {
        // Active-high 26-bit frame with corrupted trailing odd parity
        let mut w26_bad = make_w26(0xAB, 0x1234);
        w26_bad[25] ^= 1;
        let mut b = Builder::new(0b00);
        b.hold(500);
        emit_wiegand_bits(&mut b, 0, 1, false, &w26_bad);
        b.hold(2_000);
        // Simultaneous D0 + D1 collision pulse
        b.set(0, true);
        b.set(1, true);
        b.hold(4);
        b.set(0, false);
        b.set(1, false);
        b.hold(500);

        let snap = b.snap(RATE);
        let cfg = WiegandConfig { active_low: false, ..Default::default() };
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].class, class::ERROR);
        assert!(frames[0].text.contains("[ERR]"));
        assert_eq!(frames[1].class, class::ERROR);
        assert!(frames[1].text.contains("[COLLISION]"));
    }

    #[test]
    fn flags_34bit_parity_errors_and_decodes_wide_37bit_generic_hex() {
        let mut w34_bad = make_w34(0x1234, 0x5678);
        w34_bad[0] ^= 1; // Corrupt leading even parity
        let mut b = Builder::new(0b11);
        b.hold(500);
        emit_wiegand_bits(&mut b, 0, 1, true, &w34_bad);
        b.hold(2_000);
        // 37-bit generic card: 0x1A_BCDE_F012 (37 bits: 1_1010_1011_1100_1101_1110_1111_0000_0001_0010)
        let val37: u64 = 0x1A_BCDE_F012;
        let bits37: Vec<u8> = (0..37).rev().map(|k| ((val37 >> k) & 1) as u8).collect();
        emit_wiegand_bits(&mut b, 0, 1, true, &bits37);
        b.hold(500);

        let snap = b.snap(RATE);
        let mut anns = Vec::new();
        decode(&WiegandConfig::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));
        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].class, class::ERROR);
        assert!(frames[0].text.contains("[ERR]"));
        assert_eq!(frames[1].text, "37b: 0x1ABCDEF012");
        assert_eq!(frames[1].class, class::DATA);
    }
}
