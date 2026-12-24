//! Clean-room NEC infrared remote control protocol decoder.
//!
//! Implemented from the public NEC IR pulse-distance specification (38 kHz
//! demodulated baseband, unit T = 562.5 µs):
//! - Leader burst: 9.0 ms (16T) mark + 4.5 ms (8T) space for data frames,
//!   or 9.0 ms mark + 2.25 ms (4T) space + 562.5 µs stop mark for repeat frames.
//! - 32 data bits transmitted LSB-first:
//!   - Logical 0: 562.5 µs mark + 562.5 µs space (1.125 ms total period)
//!   - Logical 1: 562.5 µs mark + 1.6875 ms space (2.25 ms total period)
//!   - Followed by a 562.5 µs trailing stop mark.
//! - Standard NEC: 8-bit address, inverted ~address, 8-bit command, inverted ~command.
//! - Extended NEC: 16-bit LSB-first address (addr_lo, addr_hi), 8-bit command, ~command.

use super::{class, fmt_value, Annotation, Format};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NecMode {
    /// Automatically choose Standard 8-bit NEC when `addr_lo == !addr_hi`,
    /// otherwise Extended 16-bit NEC.
    #[default]
    Auto,
    /// Strict Standard NEC (8-bit address + inverted complement check).
    Standard,
    /// Extended NEC (16-bit address without address complement check).
    Extended,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IrNecConfig {
    pub channel: u8,
    /// True for typical demodulating IR receivers (TSOP / VS1838) whose output idles HIGH.
    pub active_low: bool,
    pub mode: NecMode,
    pub format: Format,
}

impl Default for IrNecConfig {
    fn default() -> Self {
        IrNecConfig {
            channel: 0,
            active_low: true,
            mode: NecMode::Auto,
            format: Format::Hex,
        }
    }
}

/// Timing bounds in microseconds, sized to tolerate real IR receivers (TSOP pulse stretching
/// and inexpensive ceramic-resonator remotes).
const LEADER_MARK_MIN_US: f64 = 6_500.0;
const LEADER_MARK_MAX_US: f64 = 11_500.0;
const DATA_SPACE_MIN_US: f64 = 3_200.0;
const DATA_SPACE_MAX_US: f64 = 5_800.0;
const REPEAT_SPACE_MIN_US: f64 = 1_500.0;
const REPEAT_SPACE_MAX_US: f64 = 3_000.0;

const BIT_MARK_MIN_US: f64 = 250.0;
const BIT_MARK_MAX_US: f64 = 1_000.0;
const BIT_SPACE_MIN_US: f64 = 200.0;
const BIT0_PERIOD_MIN_US: f64 = 750.0;
const BIT_PERIOD_SPLIT_US: f64 = 1_650.0;
const BIT1_PERIOD_MAX_US: f64 = 2_900.0;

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
struct DecodedBit {
    val: u8,
    start: u64,
    end: u64,
}

fn collect_segments(c: &IrNecConfig, s: &Snapshot, cancel: &AtomicBool) -> Option<Vec<Seg>> {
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

pub fn decode(c: &IrNecConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    if s.len < 2 || s.meta.samplerate == 0 {
        return;
    }
    let us_per_sample = 1e6 / s.meta.samplerate as f64;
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
        if !(LEADER_MARK_MIN_US..=LEADER_MARK_MAX_US).contains(&lm_us) {
            i += 1;
            continue;
        }
        let ls_us = lead_space.dur_us(us_per_sample);

        // Repeat frame: 9 ms mark + 2.25 ms space + 562.5 µs stop mark
        if (REPEAT_SPACE_MIN_US..=REPEAT_SPACE_MAX_US).contains(&ls_us) {
            if let Some(stop_seg) = segs.get(i + 2).copied() {
                let sm_us = stop_seg.dur_us(us_per_sample);
                if stop_seg.mark && (BIT_MARK_MIN_US..=BIT_MARK_MAX_US).contains(&sm_us) {
                    out(Annotation {
                        start: lead_mark.start,
                        end: lead_space.end,
                        row: 1,
                        class: class::CONTROL,
                        text: "Leader (Repeat)".into(),
                    });
                    out(Annotation {
                        start: stop_seg.start,
                        end: stop_seg.end,
                        row: 1,
                        class: class::CONTROL,
                        text: "Stop".into(),
                    });
                    out(Annotation {
                        start: lead_mark.start,
                        end: stop_seg.end,
                        row: 0,
                        class: class::CONTROL,
                        text: "Repeat".into(),
                    });
                    i += 3;
                    continue;
                }
            }
            i += 2;
            continue;
        }

        // Standard / Extended data frame: 9 ms mark + 4.5 ms space + 32 pulse-distance bits + stop mark
        if !(DATA_SPACE_MIN_US..=DATA_SPACE_MAX_US).contains(&ls_us) {
            i += 1;
            continue;
        }

        let mut bits: Vec<DecodedBit> = Vec::with_capacity(32);
        let mut j = i + 2;
        while bits.len() < 32 && j + 1 < segs.len() {
            let bm = segs[j];
            let bs = segs[j + 1];
            if !bm.mark || bs.mark {
                break;
            }
            let bm_us = bm.dur_us(us_per_sample);
            let bs_us = bs.dur_us(us_per_sample);
            if !(BIT_MARK_MIN_US..=BIT_MARK_MAX_US).contains(&bm_us) || bs_us < BIT_SPACE_MIN_US {
                break;
            }
            let period_us = bm_us + bs_us;
            let bit_val = if (BIT0_PERIOD_MIN_US..=BIT_PERIOD_SPLIT_US).contains(&period_us) {
                0u8
            } else if period_us > BIT_PERIOD_SPLIT_US && period_us <= BIT1_PERIOD_MAX_US {
                1u8
            } else {
                break;
            };
            bits.push(DecodedBit {
                val: bit_val,
                start: bm.start,
                end: bs.end,
            });
            j += 2;
        }

        out(Annotation {
            start: lead_mark.start,
            end: lead_space.end,
            row: 1,
            class: class::CONTROL,
            text: "Leader".into(),
        });

        for b in &bits {
            out(Annotation {
                start: b.start,
                end: b.end,
                row: 2,
                class: class::DATA,
                text: if b.val != 0 { "1".into() } else { "0".into() },
            });
        }

        if bits.len() < 32 {
            let end = bits.last().map_or(lead_space.end, |b| b.end);
            out(Annotation {
                start: lead_mark.start,
                end,
                row: 0,
                class: class::ERROR,
                text: format!("Truncated ({}/32 bits)", bits.len()),
            });
            i = j.max(i + 2);
            continue;
        }

        // Trailing stop burst (emit frame immediately even if stop burst reaches EOF)
        let mut frame_end = bits[31].end;
        let mut next_i = j;
        if let Some(stop_seg) = segs.get(j).copied() {
            let sm_us = stop_seg.dur_us(us_per_sample);
            if stop_seg.mark && (BIT_MARK_MIN_US..=BIT_MARK_MAX_US).contains(&sm_us) {
                out(Annotation {
                    start: stop_seg.start,
                    end: stop_seg.end,
                    row: 1,
                    class: class::CONTROL,
                    text: "Stop".into(),
                });
                frame_end = stop_seg.end;
                next_i = j + 1;
            }
        }

        let byte_of = |offset: usize| -> u8 {
            let mut v = 0u8;
            for k in 0..8 {
                if bits[offset + k].val != 0 {
                    v |= 1 << k;
                }
            }
            v
        };
        let b0 = byte_of(0);
        let b1 = byte_of(8);
        let b2 = byte_of(16);
        let b3 = byte_of(24);

        let addr_inv_ok = (b0 ^ b1) == 0xFF;
        let cmd_inv_ok = (b2 ^ b3) == 0xFF;
        let is_extended = match c.mode {
            NecMode::Standard => false,
            NecMode::Extended => true,
            NecMode::Auto => !addr_inv_ok,
        };

        let addr_ok = is_extended || addr_inv_ok;
        let frame_ok = addr_ok && cmd_inv_ok;

        if is_extended {
            let ext_addr = ((b1 as u32) << 8) | (b0 as u32);
            out(Annotation {
                start: bits[0].start,
                end: bits[15].end,
                row: 1,
                class: class::ADDRESS,
                text: format!(
                    "ExtAddr: {} ({}, {})",
                    fmt_value(ext_addr, 16, c.format),
                    fmt_value(b0 as u32, 8, c.format),
                    fmt_value(b1 as u32, 8, c.format),
                ),
            });
        } else {
            out(Annotation {
                start: bits[0].start,
                end: bits[7].end,
                row: 1,
                class: class::ADDRESS,
                text: format!("Addr: {}", fmt_value(b0 as u32, 8, c.format)),
            });
            out(Annotation {
                start: bits[8].start,
                end: bits[15].end,
                row: 1,
                class: if addr_inv_ok { class::ACK } else { class::ERROR },
                text: format!(
                    "~Addr: {} ({})",
                    fmt_value(b1 as u32, 8, c.format),
                    if addr_inv_ok { "OK" } else { "ERR" }
                ),
            });
        }

        out(Annotation {
            start: bits[16].start,
            end: bits[23].end,
            row: 1,
            class: class::DATA,
            text: format!("Cmd: {}", fmt_value(b2 as u32, 8, c.format)),
        });
        out(Annotation {
            start: bits[24].start,
            end: bits[31].end,
            row: 1,
            class: if cmd_inv_ok { class::ACK } else { class::ERROR },
            text: format!(
                "~Cmd: {} ({})",
                fmt_value(b3 as u32, 8, c.format),
                if cmd_inv_ok { "OK" } else { "ERR" }
            ),
        });

        let summary = if is_extended {
            let ext_addr = ((b1 as u32) << 8) | (b0 as u32);
            format!(
                "ExtAddr {} Cmd {}{}",
                fmt_value(ext_addr, 16, c.format),
                fmt_value(b2 as u32, 8, c.format),
                if frame_ok { "" } else { " [ERR]" }
            )
        } else {
            format!(
                "Addr {} Cmd {}{}",
                fmt_value(b0 as u32, 8, c.format),
                fmt_value(b2 as u32, 8, c.format),
                if frame_ok { "" } else { " [ERR]" }
            )
        };
        out(Annotation {
            start: lead_mark.start,
            end: frame_end,
            row: 0,
            class: if frame_ok { class::DATA } else { class::ERROR },
            text: summary,
        });

        i = next_i;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    /// Sample rate 100 kHz => 1 sample = 10 µs.
    const RATE: u64 = 100_000;

    fn push_us(b: &mut Builder, ch: u8, active: bool, active_low: bool, us: usize) {
        b.set(ch, active != active_low);
        b.hold((us / 10).max(1));
    }

    fn emit_nec_frame(b: &mut Builder, ch: u8, active_low: bool, bytes: [u8; 4]) {
        push_us(b, ch, true, active_low, 9_000);
        push_us(b, ch, false, active_low, 4_500);
        for byte in bytes {
            for bit in 0..8 {
                push_us(b, ch, true, active_low, 560);
                let space_us = if (byte >> bit) & 1 != 0 { 1_690 } else { 560 };
                push_us(b, ch, false, active_low, space_us);
            }
        }
        push_us(b, ch, true, active_low, 560);
        push_us(b, ch, false, active_low, 20_000);
    }

    fn emit_nec_repeat(b: &mut Builder, ch: u8, active_low: bool) {
        push_us(b, ch, true, active_low, 9_000);
        push_us(b, ch, false, active_low, 2_250);
        push_us(b, ch, true, active_low, 560);
        push_us(b, ch, false, active_low, 20_000);
    }

    #[test]
    fn decodes_standard_nec_and_repeat_frames() {
        let mut b = Builder::new(1); // idle high (active-low)
        b.hold(500);
        emit_nec_frame(&mut b, 0, true, [0x40, !0x40, 0x44, !0x44]);
        emit_nec_repeat(&mut b, 0, true);
        let snap = b.snap(RATE);
        let mut anns = Vec::new();
        decode(&IrNecConfig::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].text, "Addr 0x40 Cmd 0x44");
        assert_eq!(frames[0].class, class::DATA);
        assert_eq!(frames[1].text, "Repeat");
        assert_eq!(frames[1].class, class::CONTROL);
        assert_eq!(anns.iter().filter(|a| a.row == 2).count(), 32);
    }

    #[test]
    fn decodes_active_high_polarity() {
        let mut b = Builder::new(0); // idle low (active-high)
        b.hold(500);
        emit_nec_frame(&mut b, 0, false, [0x00, 0xFF, 0x15, 0xEA]);
        let snap = b.snap(RATE);
        let cfg = IrNecConfig { active_low: false, ..Default::default() };
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].text, "Addr 0x00 Cmd 0x15");
        assert_eq!(frames[0].class, class::DATA);
    }

    #[test]
    fn decodes_extended_16bit_nec_and_flags_standard_mode_error() {
        let mut b = Builder::new(1);
        b.hold(500);
        emit_nec_frame(&mut b, 0, true, [0x41, 0xEA, 0x48, !0x48]);
        let snap = b.snap(RATE);

        // Auto mode detects extended 16-bit address (LSB-first: 0xEA41)
        let mut anns_auto = Vec::new();
        decode(&IrNecConfig::default(), &snap, &AtomicBool::new(false), &mut |a| anns_auto.push(a));
        let f_auto: Vec<_> = anns_auto.iter().filter(|a| a.row == 0).collect();
        assert_eq!(f_auto.len(), 1);
        assert_eq!(f_auto[0].text, "ExtAddr 0xEA41 Cmd 0x48");
        assert_eq!(f_auto[0].class, class::DATA);

        // Strict Standard mode flags ~Addr complement error
        let cfg_std = IrNecConfig { mode: NecMode::Standard, ..Default::default() };
        let mut anns_std = Vec::new();
        decode(&cfg_std, &snap, &AtomicBool::new(false), &mut |a| anns_std.push(a));
        let f_std: Vec<_> = anns_std.iter().filter(|a| a.row == 0).collect();
        assert_eq!(f_std.len(), 1);
        assert_eq!(f_std[0].text, "Addr 0x41 Cmd 0x48 [ERR]");
        assert_eq!(f_std[0].class, class::ERROR);
    }

    #[test]
    fn flags_command_complement_error_and_truncated_frame() {
        let mut b = Builder::new(1);
        b.hold(500);
        // Bad ~Cmd byte (0x00 instead of !0x44)
        emit_nec_frame(&mut b, 0, true, [0x40, !0x40, 0x44, 0x00]);
        // Truncated frame (only 4 bits after leader)
        push_us(&mut b, 0, true, true, 9_000);
        push_us(&mut b, 0, false, true, 4_500);
        for _ in 0..4 {
            push_us(&mut b, 0, true, true, 560);
            push_us(&mut b, 0, false, true, 560);
        }
        push_us(&mut b, 0, false, true, 20_000);
        let snap = b.snap(RATE);
        let mut anns = Vec::new();
        decode(&IrNecConfig::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].class, class::ERROR);
        assert!(frames[0].text.contains("[ERR]"), "{}", frames[0].text);
        assert_eq!(frames[1].class, class::ERROR);
        assert!(frames[1].text.contains("Truncated"), "{}", frames[1].text);
    }

    #[test]
    fn handles_empty_and_idle_captures_without_panic() {
        let mut b = Builder::new(1);
        b.hold(100);
        let snap = b.snap(RATE);
        let mut anns = Vec::new();
        decode(&IrNecConfig::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));
        assert!(anns.is_empty());

        let zero_snap = b.snap(0);
        decode(&IrNecConfig::default(), &zero_snap, &AtomicBool::new(false), &mut |a| anns.push(a));
        assert!(anns.is_empty());
    }

    #[test]
    fn tolerates_tsop_mark_stretch_and_emits_final_frame_before_eof() {
        // Mimics real Joy-IT / TSOP capture: 9.10 ms leader, stretched ~625 µs mark / ~492 µs space,
        // and final frame stop mark ending right at EOF with no repeat or follow-up frame.
        let mut b = Builder::new(1);
        b.hold(200);
        push_us(&mut b, 0, true, true, 9_100);
        push_us(&mut b, 0, false, true, 4_480);
        for byte in [0x00u8, 0xFF, 0x15, 0xEA] {
            for bit in 0..8 {
                push_us(&mut b, 0, true, true, 620);
                let space_us = if (byte >> bit) & 1 != 0 { 1_620 } else { 510 };
                push_us(&mut b, 0, false, true, space_us);
            }
        }
        push_us(&mut b, 0, true, true, 600); // Stop mark right at EOF!
        let snap = b.snap(RATE);

        let mut anns = Vec::new();
        decode(&IrNecConfig::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));
        let frames: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].text, "Addr 0x00 Cmd 0x15");
        assert_eq!(frames[0].class, class::DATA);

        // Forced Extended mode treats even complementary address bytes as 16-bit extended address.
        let mut ext_anns = Vec::new();
        let ext_cfg = IrNecConfig { mode: NecMode::Extended, ..Default::default() };
        decode(&ext_cfg, &snap, &AtomicBool::new(false), &mut |a| ext_anns.push(a));
        let ext_frames: Vec<_> = ext_anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(ext_frames[0].text, "ExtAddr 0xFF00 Cmd 0x15");
    }
}
