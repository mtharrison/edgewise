//! Clean-room Philips RC-6 infrared protocol decoder.
//!
//! Implemented from the public Philips RC-6 specification (36 kHz demodulated
//! baseband, half-bit unit t = 444.444 µs):
//! - Leader: 6t (2.667 ms) Mark + 2t (889 µs) Space
//! - Start Bit (SB): always `1` (1t Mark + 1t Space)
//! - Mode field: 3 normal bits M2..M0 (MSB-first, value 0..7)
//!   - Logical `1`: Mark (1t) followed by Space (1t)
//!   - Logical `0`: Space (1t) followed by Mark (1t)
//! - Trailer bit (TR): double-width bit (2t + 2t = 889 µs + 889 µs)
//!   - Mode 0: TR is the Toggle bit, followed by 8-bit Control/Address + 8-bit Information/Command.
//!   - Mode 6A (`Mode = 6`, `TR = 0`): OEM customer code (short 7-bit when MSB=0, or long 15-bit
//!     when MSB=1) followed by variable-length information/payload bits (commonly 16 bits).
//!   - Other modes (1..5, 6B, 7): generic payload hex decoding.
//! - Signal Free Time: >= 6t (2.667 ms) Space following the final bit.

use super::{class, fmt_value, Annotation, Format};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IrRc6Config {
    pub channel: u8,
    /// True for typical demodulating IR receivers (TSOP1736 / VS1838) whose output idles HIGH.
    pub active_low: bool,
    pub format: Format,
}

impl Default for IrRc6Config {
    fn default() -> Self {
        IrRc6Config {
            channel: 0,
            active_low: true,
            format: Format::Hex,
        }
    }
}

const UNIT_US: f64 = 444.444;
const LEADER_MARK_MIN_US: f64 = UNIT_US * 4.5; // ~2000 µs
const LEADER_MARK_MAX_US: f64 = UNIT_US * 7.5; // ~3333 µs
const LEADER_SPACE_MIN_US: f64 = UNIT_US * 1.3; // ~578 µs
const LEADER_SPACE_MAX_US: f64 = UNIT_US * 2.8; // ~1244 µs
const SFT_MIN_US: f64 = UNIT_US * 4.5; // ~2000 µs Signal Free Time
const UNIT_TOLERANCE: f64 = 0.45;

#[derive(Clone, Copy)]
struct Seg {
    mark: bool,
    start: u64,
    end: u64,
}

impl Seg {
    #[inline]
    fn dur_us(self, us_per_sample: f64) -> f64 {
        self.end.saturating_sub(self.start) as f64 * us_per_sample
    }
}

#[derive(Clone, Copy)]
struct Unit {
    mark: bool,
    start: u64,
    end: u64,
}

#[derive(Clone, Copy)]
struct DecodedBit {
    val: u8,
    start: u64,
    end: u64,
}

fn collect_segments(c: &IrRc6Config, s: &Snapshot, cancel: &AtomicBool) -> Option<Vec<Seg>> {
    let m = channel_mask(c.channel);
    let mut segs = Vec::new();
    let mut prev_high = (s.get(0) & m) != 0;
    let mut seg_start = 0u64;
    let mut pos = 0u64;
    let mut n = 0u32;

    while let Some(e) = s.next_change(m, pos) {
        n += 1;
        if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        if e > seg_start {
            segs.push(Seg {
                mark: prev_high != c.active_low,
                start: seg_start,
                end: e,
            });
        }
        prev_high = (s.get(e) & m) != 0;
        seg_start = e;
        pos = e;
    }
    if s.len > seg_start {
        segs.push(Seg {
            mark: prev_high != c.active_low,
            start: seg_start,
            end: s.len,
        });
    }
    Some(segs)
}

fn bits_to_u32(bits: &[DecodedBit]) -> u32 {
    let mut v = 0u32;
    for b in bits {
        v = (v << 1) | (b.val as u32);
    }
    v
}

fn bits_to_hex(bits: &[DecodedBit]) -> String {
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

fn fmt_bits_value(bits: &[DecodedBit], format: Format) -> String {
    if bits.len() <= 32 {
        fmt_value(bits_to_u32(bits), bits.len() as u8, format)
    } else {
        bits_to_hex(bits)
    }
}

pub fn decode(c: &IrRc6Config, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    if s.len < 2 || s.meta.samplerate == 0 {
        return;
    }
    let us_per_sample = 1e6 / s.meta.samplerate as f64;
    let unit_samples = (UNIT_US * 1e-6 * s.meta.samplerate as f64).round().max(1.0) as u64;
    let Some(segs) = collect_segments(c, s, cancel) else {
        return;
    };

    let mut i = 0usize;
    while i + 1 < segs.len() {
        if i % 1024 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let lead_mark = segs[i];
        let lead_space = segs[i + 1];
        if !lead_mark.mark || lead_space.mark {
            i += 1;
            continue;
        }
        let lm_us = lead_mark.dur_us(us_per_sample);
        let ls_us = lead_space.dur_us(us_per_sample);
        if !(LEADER_MARK_MIN_US..=LEADER_MARK_MAX_US).contains(&lm_us)
            || !(LEADER_SPACE_MIN_US..=LEADER_SPACE_MAX_US).contains(&ls_us)
        {
            i += 1;
            continue;
        }

        // Collect 1t units until Signal Free Time (>= 4.5t Space) or EOF.
        let mut units: Vec<Unit> = Vec::with_capacity(96);
        let mut j = i + 2;
        let mut timing_err = false;
        let mut sft_seg: Option<Seg> = None;

        while j < segs.len() {
            let seg = segs[j];
            let d = seg.dur_us(us_per_sample);
            if !seg.mark && d >= SFT_MIN_US {
                sft_seg = Some(seg);
                j += 1;
                break;
            }
            let k_f = (d / UNIT_US).round();
            let k = k_f as usize;
            if !(1..=3).contains(&k) || (d - k_f * UNIT_US).abs() > UNIT_TOLERANCE * UNIT_US {
                timing_err = true;
                break;
            }
            let span = seg.end.saturating_sub(seg.start);
            for u in 0..k {
                let u_start = seg.start + (span * u as u64) / k as u64;
                let u_end = seg.start + (span * (u as u64 + 1)) / k as u64;
                units.push(Unit {
                    mark: seg.mark,
                    start: u_start,
                    end: u_end.max(u_start),
                });
            }
            j += 1;
            if units.len() > 256 {
                timing_err = true;
                break;
            }
        }

        // If the final bit was `1` (Mark + Space), its trailing 1t Space merges into SFT.
        if !timing_err && units.len() % 2 == 1 {
            let (sp_start, sp_end) = match sft_seg {
                Some(seg) => (seg.start, seg.start.saturating_add(unit_samples).min(seg.end)),
                None => (s.len, s.len),
            };
            units.push(Unit {
                mark: false,
                start: sp_start,
                end: sp_end,
            });
        }

        out(Annotation {
            start: lead_mark.start,
            end: lead_space.end,
            row: 1,
            class: class::CONTROL,
            text: "Leader".into(),
        });

        if timing_err || units.len() < 12 {
            let err_end = units.last().map_or(lead_space.end, |u| u.end);
            out(Annotation {
                start: lead_mark.start,
                end: err_end,
                row: 0,
                class: class::ERROR,
                text: if timing_err {
                    "RC-6 timing error".into()
                } else {
                    "Truncated RC-6 header".into()
                },
            });
            i = j.max(i + 2);
            continue;
        }

        let decode_normal = |u0: Unit, u1: Unit| -> Option<DecodedBit> {
            match (u0.mark, u1.mark) {
                (true, false) => Some(DecodedBit { val: 1, start: u0.start, end: u1.end }),
                (false, true) => Some(DecodedBit { val: 0, start: u0.start, end: u1.end }),
                _ => None,
            }
        };

        // Header: SB (units 0..2), M2..M0 (units 2..8), double-width TR (units 8..12)
        let sb = decode_normal(units[0], units[1]);
        let m2 = decode_normal(units[2], units[3]);
        let m1 = decode_normal(units[4], units[5]);
        let m0 = decode_normal(units[6], units[7]);
        let tr: Option<DecodedBit> = match (units[8].mark, units[9].mark, units[10].mark, units[11].mark) {
            (true, true, false, false) => Some(DecodedBit {
                val: 1,
                start: units[8].start,
                end: units[11].end,
            }),
            (false, false, true, true) => Some(DecodedBit {
                val: 0,
                start: units[8].start,
                end: units[11].end,
            }),
            _ => None,
        };

        let (Some(sb), Some(m2), Some(m1), Some(m0), Some(tr)) = (sb, m2, m1, m0, tr) else {
            out(Annotation {
                start: lead_mark.start,
                end: units.last().unwrap().end,
                row: 0,
                class: class::ERROR,
                text: "RC-6 header/trailer error".into(),
            });
            i = j;
            continue;
        };

        let mode = (m2.val << 2) | (m1.val << 1) | m0.val;

        // Decode payload bits from units[12..]
        let mut payload: Vec<DecodedBit> = Vec::with_capacity((units.len() - 12) / 2);
        let mut payload_err = false;
        let mut idx = 12usize;
        while idx + 1 < units.len() {
            if let Some(bit) = decode_normal(units[idx], units[idx + 1]) {
                payload.push(bit);
            } else {
                payload_err = true;
                break;
            }
            idx += 2;
        }

        // Emit header bit annotations on Row 2
        for b in [sb, m2, m1, m0, tr] {
            out(Annotation {
                start: b.start,
                end: b.end,
                row: 2,
                class: class::CONTROL,
                text: if b.val != 0 { "1".into() } else { "0".into() },
            });
        }
        for b in &payload {
            out(Annotation {
                start: b.start,
                end: b.end,
                row: 2,
                class: class::DATA,
                text: if b.val != 0 { "1".into() } else { "0".into() },
            });
        }

        // Emit header field annotations on Row 1
        out(Annotation {
            start: sb.start,
            end: sb.end,
            row: 1,
            class: if sb.val == 1 { class::CONTROL } else { class::ERROR },
            text: format!("SB={}", sb.val),
        });
        out(Annotation {
            start: m2.start,
            end: m0.end,
            row: 1,
            class: class::CONTROL,
            text: format!("Mode {mode}"),
        });
        let tr_label = if mode == 0 {
            format!("Toggle={}", tr.val)
        } else if mode == 6 {
            format!("TR={} ({})", tr.val, if tr.val == 0 { "6A" } else { "6B" })
        } else {
            format!("TR={}", tr.val)
        };
        out(Annotation {
            start: tr.start,
            end: tr.end,
            row: 1,
            class: class::CONTROL,
            text: tr_label,
        });

        let frame_end = payload.last().map_or(tr.end, |b| b.end);

        if payload_err || sb.val != 1 {
            out(Annotation {
                start: lead_mark.start,
                end: frame_end,
                row: 0,
                class: class::ERROR,
                text: if sb.val != 1 {
                    "RC-6 bad start bit".into()
                } else {
                    format!("RC-6 Mode {mode} Manchester error")
                },
            });
            i = j;
            continue;
        }

        match (mode, tr.val) {
            // Mode 0: 8-bit Control/Address + 8-bit Information/Command
            (0, toggle) => {
                if payload.len() != 16 {
                    out(Annotation {
                        start: lead_mark.start,
                        end: frame_end,
                        row: 0,
                        class: class::ERROR,
                        text: format!("M0 invalid length ({} bits)", payload.len()),
                    });
                } else {
                    let ctrl = bits_to_u32(&payload[0..8]);
                    let info = bits_to_u32(&payload[8..16]);
                    out(Annotation {
                        start: payload[0].start,
                        end: payload[7].end,
                        row: 1,
                        class: class::ADDRESS,
                        text: format!("Ctrl: {}", fmt_value(ctrl, 8, c.format)),
                    });
                    out(Annotation {
                        start: payload[8].start,
                        end: payload[15].end,
                        row: 1,
                        class: class::DATA,
                        text: format!("Info: {}", fmt_value(info, 8, c.format)),
                    });
                    out(Annotation {
                        start: lead_mark.start,
                        end: frame_end,
                        row: 0,
                        class: class::DATA,
                        text: format!(
                            "M0 Addr {} Cmd {} (T={toggle})",
                            fmt_value(ctrl, 8, c.format),
                            fmt_value(info, 8, c.format)
                        ),
                    });
                }
            }
            // Mode 6A (Mode 6, TR = 0): Short (7-bit) or Long (15-bit) Customer Code + Info
            (6, 0) => {
                let long_cust = payload.first().is_some_and(|b| b.val == 1);
                let cust_len = if long_cust { 16 } else { 8 };
                if payload.len() < cust_len {
                    out(Annotation {
                        start: lead_mark.start,
                        end: frame_end,
                        row: 0,
                        class: class::ERROR,
                        text: format!("M6A truncated ({} bits)", payload.len()),
                    });
                } else {
                    let cust_id = bits_to_u32(&payload[1..cust_len]);
                    let cust_bits = (cust_len - 1) as u8;
                    let info_slice = &payload[cust_len..];
                    out(Annotation {
                        start: payload[0].start,
                        end: payload[cust_len - 1].end,
                        row: 1,
                        class: class::ADDRESS,
                        text: format!(
                            "Customer: {} ({cust_bits}b)",
                            fmt_value(cust_id, cust_bits, c.format)
                        ),
                    });
                    let info_str = if info_slice.is_empty() {
                        String::new()
                    } else {
                        let s = fmt_bits_value(info_slice, c.format);
                        out(Annotation {
                            start: info_slice[0].start,
                            end: info_slice.last().unwrap().end,
                            row: 1,
                            class: class::DATA,
                            text: format!("Info: {s} ({}b)", info_slice.len()),
                        });
                        s
                    };
                    let summary = if info_str.is_empty() {
                        format!("M6A Cust {}", fmt_value(cust_id, cust_bits, c.format))
                    } else {
                        format!(
                            "M6A Cust {} Info {info_str}",
                            fmt_value(cust_id, cust_bits, c.format)
                        )
                    };
                    out(Annotation {
                        start: lead_mark.start,
                        end: frame_end,
                        row: 0,
                        class: class::DATA,
                        text: summary,
                    });
                }
            }
            // Other RC-6 modes (1..5, 6B, 7)
            (m_id, tr_val) => {
                let data_str = fmt_bits_value(&payload, c.format);
                if !payload.is_empty() {
                    out(Annotation {
                        start: payload[0].start,
                        end: payload.last().unwrap().end,
                        row: 1,
                        class: class::DATA,
                        text: format!("Data: {data_str} ({}b)", payload.len()),
                    });
                }
                let mode_tag = if m_id == 6 && tr_val == 1 {
                    "M6B".to_string()
                } else {
                    format!("M{m_id} TR={tr_val}")
                };
                out(Annotation {
                    start: lead_mark.start,
                    end: frame_end,
                    row: 0,
                    class: class::DATA,
                    text: format!("{mode_tag} Data {data_str}"),
                });
            }
        }

        i = j;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    /// Sample rate 1 MHz => 1 sample = 1 µs, unit t = 444 samples.
    const RATE: u64 = 1_000_000;
    const T: usize = 444;

    fn push_rc6_bit(b: &mut Builder, ch: u8, active_low: bool, val: u8, width_t: usize) {
        if val != 0 {
            // 1 = Mark then Space
            b.set(ch, !active_low);
            b.hold(T * width_t);
            b.set(ch, active_low);
            b.hold(T * width_t);
        } else {
            // 0 = Space then Mark
            b.set(ch, active_low);
            b.hold(T * width_t);
            b.set(ch, !active_low);
            b.hold(T * width_t);
        }
    }

    fn emit_rc6(b: &mut Builder, ch: u8, active_low: bool, mode: u8, tr: u8, payload: &[u8]) {
        // Leader: 6t mark + 2t space
        b.set(ch, !active_low);
        b.hold(T * 6);
        b.set(ch, active_low);
        b.hold(T * 2);
        // SB = 1
        push_rc6_bit(b, ch, active_low, 1, 1);
        // M2, M1, M0
        push_rc6_bit(b, ch, active_low, (mode >> 2) & 1, 1);
        push_rc6_bit(b, ch, active_low, (mode >> 1) & 1, 1);
        push_rc6_bit(b, ch, active_low, mode & 1, 1);
        // Double-width trailer TR (2t + 2t)
        push_rc6_bit(b, ch, active_low, tr & 1, 2);
        // Payload
        for &bit in payload {
            push_rc6_bit(b, ch, active_low, bit, 1);
        }
        // Signal Free Time (>= 6t)
        b.set(ch, active_low);
        b.hold(T * 20);
    }

    fn to_bits(val: u32, count: usize) -> Vec<u8> {
        (0..count).rev().map(|k| ((val >> k) & 1) as u8).collect()
    }

    #[test]
    fn decodes_rc6_mode0_active_low_and_active_high() {
        for active_low in [true, false] {
            let mut b = Builder::new(if active_low { 1 } else { 0 });
            b.hold(5_000);
            let mut p1 = to_bits(0x04, 8);
            p1.extend(to_bits(0x0C, 8)); // Power (ends in 0)
            emit_rc6(&mut b, 0, active_low, 0, 1, &p1);
            let mut p2 = to_bits(0x04, 8);
            p2.extend(to_bits(0x01, 8)); // Button 1 (ends in 1 -> Space merges into SFT)
            emit_rc6(&mut b, 0, active_low, 0, 0, &p2);
            let snap = b.snap(RATE);

            let cfg = IrRc6Config { active_low, ..Default::default() };
            let mut anns = Vec::new();
            decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));
            let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
            assert_eq!(frames.len(), 2, "active_low={active_low}");
            assert_eq!(frames[0].text, "M0 Addr 0x04 Cmd 0x0C (T=1)");
            assert_eq!(frames[1].text, "M0 Addr 0x04 Cmd 0x01 (T=0)");
            assert!(frames.iter().all(|f| f.class == class::DATA));
        }
    }

    #[test]
    fn decodes_rc6_mode6a_short_and_long_customer_codes() {
        let mut b = Builder::new(1);
        b.hold(5_000);
        // Mode 6A long customer code (bit0=1 -> 15-bit customer 0x0046, 16-bit info 0x800C)
        let mut long_p = to_bits(0x8046, 16);
        long_p.extend(to_bits(0x800C, 16));
        emit_rc6(&mut b, 0, true, 6, 0, &long_p);

        // Mode 6A short customer code (bit0=0 -> 7-bit customer 0x25, 16-bit info 0x1234)
        let mut short_p = to_bits(0x25, 8);
        short_p.extend(to_bits(0x1234, 16));
        emit_rc6(&mut b, 0, true, 6, 0, &short_p);

        let snap = b.snap(RATE);
        let mut anns = Vec::new();
        decode(&IrRc6Config::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));
        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].text, "M6A Cust 0x0046 Info 0x800C");
        assert_eq!(frames[1].text, "M6A Cust 0x25 Info 0x1234");
    }

    #[test]
    fn flags_invalid_trailer_and_manchester_errors() {
        let mut b = Builder::new(1);
        b.hold(5_000);
        // Leader + SB=1 + Mode=0 + corrupted trailer (normal 1t+1t instead of 2t+2t)
        b.set(0, false);
        b.hold(T * 6);
        b.set(0, true);
        b.hold(T * 2);
        push_rc6_bit(&mut b, 0, true, 1, 1);
        push_rc6_bit(&mut b, 0, true, 0, 1);
        push_rc6_bit(&mut b, 0, true, 0, 1);
        push_rc6_bit(&mut b, 0, true, 0, 1);
        // Invalid trailer pattern: 1t mark, 1t space, 1t mark, 1t space
        push_rc6_bit(&mut b, 0, true, 1, 1);
        push_rc6_bit(&mut b, 0, true, 1, 1);
        b.set(0, true);
        b.hold(T * 20);

        let snap = b.snap(RATE);
        let mut anns = Vec::new();
        decode(&IrRc6Config::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));
        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].class, class::ERROR);
    }

    #[test]
    fn decodes_mode6b_generic_payload_and_flags_truncated_header() {
        let mut b = Builder::new(1);
        b.hold(5_000);
        // Mode 6B (mode=6, tr=1) with 20-bit payload 0xABCDE
        emit_rc6(&mut b, 0, true, 6, 1, &to_bits(0xABCDE, 20));
        // Leader followed by truncated header (only SB=1 and 1 mode bit before SFT)
        b.set(0, false);
        b.hold(T * 6);
        b.set(0, true);
        b.hold(T * 2);
        push_rc6_bit(&mut b, 0, true, 1, 1);
        push_rc6_bit(&mut b, 0, true, 0, 1);
        b.set(0, true);
        b.hold(T * 20);

        let snap = b.snap(RATE);
        let mut anns = Vec::new();
        decode(&IrRc6Config::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));
        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].text, "M6B Data 0xABCDE");
        assert_eq!(frames[0].class, class::DATA);
        assert_eq!(frames[1].text, "Truncated RC-6 header");
        assert_eq!(frames[1].class, class::ERROR);
    }
}
