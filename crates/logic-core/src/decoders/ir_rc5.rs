//! Clean-room Philips RC-5 / RC-5X infrared protocol decoder.
//!
//! Implemented from the public Philips RC-5 specification (36 kHz demodulated
//! baseband, Manchester bi-phase encoding, half-bit T = 888.889 µs / bit = 1.778 ms):
//! - Logical `1`: Space (T) followed by Mark (T) (idle -> active mid-bit transition)
//! - Logical `0`: Mark (T) followed by Space (T) (active -> idle mid-bit transition)
//! - 14-bit MSB-first frame:
//!   - S1 (bit 0): Start bit 1 (always `1`; its mid-bit transition is the first edge of a frame)
//!   - S2 / Field (bit 1): Always `1` in original RC-5; inverted 7th command bit (`!cmd[6]`) in RC-5X
//!   - Toggle (bit 2): Flips on each distinct keypress
//!   - Address (bits 3..=7): 5-bit system/device address (`0..31`)
//!   - Command (bits 8..=13): 6-bit command (`0..63`), or 7-bit (`0..127`) with RC-5X field bit

use super::{class, fmt_value, Annotation, Format};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IrRc5Config {
    pub channel: u8,
    /// True for typical demodulating IR receivers (TSOP / IRRX) whose output idles HIGH.
    pub active_low: bool,
    /// Enable RC-5X extended command decoding (S2/field bit supplies inverted command bit 6).
    pub extended: bool,
    pub format: Format,
}

impl Default for IrRc5Config {
    fn default() -> Self {
        IrRc5Config {
            channel: 0,
            active_low: true,
            extended: true,
            format: Format::Hex,
        }
    }
}

const HALF_BIT_US: f64 = 888.889;
const SINGLE_MIN_US: f64 = HALF_BIT_US * 0.55; // ~489 µs
const SINGLE_MAX_US: f64 = HALF_BIT_US * 1.45; // ~1289 µs
const DOUBLE_MAX_US: f64 = HALF_BIT_US * 2.55; // ~2267 µs
const IDLE_GAP_US: f64 = HALF_BIT_US * 3.0; // ~2667 µs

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
struct HalfBit {
    mark: bool,
    start: u64,
    end: u64,
}

fn collect_segments(c: &IrRc5Config, s: &Snapshot, cancel: &AtomicBool) -> Option<Vec<Seg>> {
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

fn skip_to_idle(segs: &[Seg], mut idx: usize, us_per_sample: f64) -> (usize, u64) {
    let mut end = segs.get(idx).map_or(0, |s| s.end);
    while idx < segs.len() {
        let seg = segs[idx];
        if !seg.mark && seg.dur_us(us_per_sample) >= IDLE_GAP_US {
            return (idx + 1, end);
        }
        end = seg.end;
        idx += 1;
    }
    (idx, end)
}

pub fn decode(c: &IrRc5Config, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    if s.len < 2 || s.meta.samplerate == 0 {
        return;
    }
    let us_per_sample = 1e6 / s.meta.samplerate as f64;
    let half_samples = (HALF_BIT_US * 1e-6 * s.meta.samplerate as f64).round().max(1.0) as u64;
    let Some(segs) = collect_segments(c, s, cancel) else {
        return;
    };

    let mut i = 0usize;
    while i < segs.len() {
        if i % 1024 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let first = segs[i];
        if !first.mark {
            i += 1;
            continue;
        }
        // Must follow an idle space (or start of capture) before synchronizing on S1 mid-bit.
        if i > 0 {
            let prev = segs[i - 1];
            if prev.mark || prev.dur_us(us_per_sample) < IDLE_GAP_US {
                i += 1;
                continue;
            }
        }

        let s1_start = first.start.saturating_sub(half_samples);
        let mut halves: Vec<HalfBit> = Vec::with_capacity(28);
        // Implicit leading Space half-bit of S1 = 1
        halves.push(HalfBit {
            mark: false,
            start: s1_start,
            end: first.start,
        });

        let mut j = i;
        let mut timing_err = false;
        let mut trailing_idle_ok = false;

        while halves.len() < 28 && j < segs.len() {
            let seg = segs[j];
            let d = seg.dur_us(us_per_sample);

            // Final 28th half-bit when last bit is `0` (Mark -> Space) merges into inter-frame idle.
            if halves.len() == 27 && !seg.mark && d >= SINGLE_MIN_US {
                let end_28 = seg.start.saturating_add(half_samples).min(seg.end);
                halves.push(HalfBit {
                    mark: false,
                    start: seg.start,
                    end: end_28,
                });
                let rem_us = seg.end.saturating_sub(end_28) as f64 * us_per_sample;
                trailing_idle_ok = rem_us >= IDLE_GAP_US * 0.7 || j + 1 == segs.len();
                j += 1;
                break;
            }

            if (SINGLE_MIN_US..=SINGLE_MAX_US).contains(&d) {
                halves.push(HalfBit {
                    mark: seg.mark,
                    start: seg.start,
                    end: seg.end,
                });
                j += 1;
            } else if d > SINGLE_MAX_US && d <= DOUBLE_MAX_US {
                let mid = seg.start + seg.end.saturating_sub(seg.start) / 2;
                halves.push(HalfBit {
                    mark: seg.mark,
                    start: seg.start,
                    end: mid,
                });
                if halves.len() < 28 {
                    halves.push(HalfBit {
                        mark: seg.mark,
                        start: mid,
                        end: seg.end,
                    });
                }
                j += 1;
            } else {
                timing_err = true;
                break;
            }
        }

        // If frame ended on Mark (28th half-bit = Mark => bit 13 == 1), check idle gap follows.
        if !timing_err && halves.len() == 28 && !trailing_idle_ok {
            trailing_idle_ok = match segs.get(j) {
                None => true,
                Some(next) => !next.mark && (next.dur_us(us_per_sample) >= IDLE_GAP_US * 0.7 || j + 1 == segs.len()),
            };
        }

        if timing_err || halves.len() < 28 || !trailing_idle_ok {
            let (next_idx, err_end) = skip_to_idle(&segs, j.max(i + 1), us_per_sample);
            // Report corrupted bursts (skip tiny isolated 1-pulse noise spikes < 3 segments).
            if next_idx.saturating_sub(i) >= 3 || halves.len() >= 4 {
                let reason = if timing_err {
                    "Framing / glitch error"
                } else if halves.len() < 28 {
                    "Incomplete RC-5 frame"
                } else {
                    "Trailing pulse error"
                };
                out(Annotation {
                    start: first.start,
                    end: err_end.max(first.end),
                    row: 0,
                    class: class::ERROR,
                    text: reason.into(),
                });
            }
            i = next_idx;
            continue;
        }

        // Decode 14 Manchester bi-phase bit pairs: Space->Mark = 1, Mark->Space = 0
        let mut bits = [0u8; 14];
        let mut spans = [(0u64, 0u64); 14];
        let mut manchester_err = false;
        for k in 0..14 {
            let h0 = halves[k * 2];
            let h1 = halves[k * 2 + 1];
            spans[k] = (h0.start, h1.end);
            match (h0.mark, h1.mark) {
                (false, true) => bits[k] = 1,
                (true, false) => bits[k] = 0,
                _ => {
                    manchester_err = true;
                }
            }
        }

        if manchester_err {
            out(Annotation {
                start: halves[0].start,
                end: halves[27].end,
                row: 0,
                class: class::ERROR,
                text: "Manchester error".into(),
            });
            i = j;
            continue;
        }

        for k in 0..14 {
            out(Annotation {
                start: spans[k].0,
                end: spans[k].1,
                row: 2,
                class: class::DATA,
                text: if bits[k] != 0 { "1".into() } else { "0".into() },
            });
        }

        let s1 = bits[0];
        let s2 = bits[1];
        let toggle = bits[2];
        let mut addr = 0u32;
        for &b in &bits[3..8] {
            addr = (addr << 1) | (b as u32);
        }
        let mut cmd6 = 0u32;
        for &b in &bits[8..14] {
            cmd6 = (cmd6 << 1) | (b as u32);
        }
        let cmd = if c.extended {
            (((1 - s2) as u32) << 6) | cmd6
        } else {
            cmd6
        };
        let cmd_bits = if c.extended && s2 == 0 { 7 } else { 6 };

        out(Annotation {
            start: spans[0].0,
            end: spans[0].1,
            row: 1,
            class: class::CONTROL,
            text: format!("S1={s1}"),
        });
        let s2_class = if !c.extended && s2 == 0 {
            class::WARN
        } else {
            class::CONTROL
        };
        let s2_text = if c.extended {
            format!("Field={s2} (Cmd6={})", 1 - s2)
        } else if s2 == 1 {
            "S2=1".into()
        } else {
            "S2=0 (RC-5X)".into()
        };
        out(Annotation {
            start: spans[1].0,
            end: spans[1].1,
            row: 1,
            class: s2_class,
            text: s2_text,
        });
        out(Annotation {
            start: spans[2].0,
            end: spans[2].1,
            row: 1,
            class: class::CONTROL,
            text: format!("T={toggle}"),
        });
        out(Annotation {
            start: spans[3].0,
            end: spans[7].1,
            row: 1,
            class: class::ADDRESS,
            text: format!("Addr: {}", fmt_value(addr, 5, c.format)),
        });
        out(Annotation {
            start: spans[8].0,
            end: spans[13].1,
            row: 1,
            class: class::DATA,
            text: format!("Cmd: {}", fmt_value(cmd, cmd_bits, c.format)),
        });

        let prefix = if c.extended && s2 == 0 { "RC5X " } else { "" };
        out(Annotation {
            start: spans[0].0,
            end: spans[13].1,
            row: 0,
            class: class::DATA,
            text: format!(
                "{prefix}Addr {} Cmd {} (T={toggle})",
                fmt_value(addr, 5, c.format),
                fmt_value(cmd, cmd_bits, c.format)
            ),
        });

        i = j;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    /// Sample rate 100 kHz => 1 sample = 10 µs, half-bit T = 89 samples (890 µs).
    const RATE: u64 = 100_000;
    const HALF: usize = 89;

    fn emit_rc5(b: &mut Builder, ch: u8, active_low: bool, s2: u8, toggle: u8, addr: u8, cmd6: u8) {
        let mut bits = [0u8; 14];
        bits[0] = 1; // S1
        bits[1] = s2 & 1;
        bits[2] = toggle & 1;
        for k in 0..5 {
            bits[3 + k] = (addr >> (4 - k)) & 1;
        }
        for k in 0..6 {
            bits[8 + k] = (cmd6 >> (5 - k)) & 1;
        }
        for bit in bits {
            if bit == 1 {
                // Space then Mark
                b.set(ch, active_low);
                b.hold(HALF);
                b.set(ch, !active_low);
                b.hold(HALF);
            } else {
                // Mark then Space
                b.set(ch, !active_low);
                b.hold(HALF);
                b.set(ch, active_low);
                b.hold(HALF);
            }
        }
        b.set(ch, active_low);
        b.hold(2_000); // 20 ms inter-frame idle
    }

    #[test]
    fn decodes_standard_and_extended_rc5_frames() {
        let mut b = Builder::new(1);
        b.hold(1_000);
        emit_rc5(&mut b, 0, true, 1, 1, 5, 1); // VCR1, button 1
        emit_rc5(&mut b, 0, true, 1, 0, 5, 12); // VCR1, standby
        emit_rc5(&mut b, 0, true, 0, 1, 0x1A, 0x05); // RC-5X: cmd = 64 + 5 = 0x45
        let snap = b.snap(RATE);

        let mut anns = Vec::new();
        decode(&IrRc5Config::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].text, "Addr 0x05 Cmd 0x01 (T=1)");
        assert_eq!(frames[1].text, "Addr 0x05 Cmd 0x0C (T=0)");
        assert_eq!(frames[2].text, "RC5X Addr 0x1A Cmd 0x45 (T=1)");
        assert!(frames.iter().all(|f| f.class == class::DATA));
        assert_eq!(anns.iter().filter(|a| a.row == 2).count(), 42);
    }

    #[test]
    fn decodes_active_high_polarity() {
        let mut b = Builder::new(0);
        b.hold(1_000);
        emit_rc5(&mut b, 0, false, 1, 0, 0x00, 0x02);
        let snap = b.snap(RATE);
        let cfg = IrRc5Config { active_low: false, ..Default::default() };
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].text, "Addr 0x00 Cmd 0x02 (T=0)");
    }

    #[test]
    fn detects_corrupted_glitch_packet_and_recovers() {
        let mut b = Builder::new(1);
        b.hold(1_000);
        emit_rc5(&mut b, 0, true, 1, 0, 5, 1);
        // Inject a bogus packet with short glitches
        for _ in 0..4 {
            b.set(0, false);
            b.hold(HALF);
            b.set(0, true);
            b.hold(HALF);
        }
        b.set(0, false);
        b.hold(15); // 150 µs glitch
        b.set(0, true);
        b.hold(20);
        b.set(0, false);
        b.hold(HALF);
        b.set(0, true);
        b.hold(2_000);
        // Followed by another valid packet
        emit_rc5(&mut b, 0, true, 1, 1, 5, 2);
        let snap = b.snap(RATE);

        let mut anns = Vec::new();
        decode(&IrRc5Config::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));
        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].text, "Addr 0x05 Cmd 0x01 (T=0)");
        assert_eq!(frames[1].class, class::ERROR);
        assert_eq!(frames[2].text, "Addr 0x05 Cmd 0x02 (T=1)");
    }

    #[test]
    fn non_extended_mode_warns_on_s2_zero_and_handles_zero_rate() {
        let mut b = Builder::new(1);
        b.hold(1_000);
        emit_rc5(&mut b, 0, true, 0, 1, 0x05, 0x05);
        let snap = b.snap(RATE);
        let cfg = IrRc5Config { extended: false, ..Default::default() };
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));
        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].text, "Addr 0x05 Cmd 0x05 (T=1)");
        assert!(anns.iter().any(|a| a.row == 1 && a.class == class::WARN && a.text.contains("RC-5X")));

        let mut empty = Vec::new();
        decode(&cfg, &b.snap(0), &AtomicBool::new(false), &mut |a| empty.push(a));
        assert!(empty.is_empty());
    }
}
