//! Clean-room MIT DMX512-A (ANSI E1.11) protocol decoder.
//!
//! Implemented strictly from the public ANSI E1.11 – 2008 (R2018) Entertainment
//! Technology — USITT DMX512-A Asynchronous Serial Digital Data Transmission Standard.
//!
//! Features:
//! - Configurable bit rate (standard 250 kbaud) and polarity inversion (for DMX− taps).
//! - Break detection (standard >= 88 µs; also tolerates shorter >= 12-bit breaks
//!   with a warning so slightly out-of-spec transmitters still decode).
//! - Mark After Break (MAB) detection (standard >= 8 µs; tolerates DMX512/1986
//!   >= 4 µs with a warning).
//! - 8N2 framing (1 start bit, 8 LSB-first data bits, 2 stop bits) with stop-bit
//!   framing error detection.
//! - Start Code identification (`0x00` Null/Dimmer, `0x17` Text, `0x55` Test,
//!   `0xCC` RDM, `0xCF` SIP, or Alternate Start Code) and Slots 1..512 decoding.

use super::{bit, class, fmt_value, Annotation, Format};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Dmx512Config {
    /// DMX512 data line (DMX+ for normal polarity, or DMX− with `invert: true`).
    pub channel: u8,
    /// Bit rate in bits/second (ANSI E1.11 standard: 250000).
    pub baud: f64,
    /// Invert signal polarity (set true when probing DMX− instead of DMX+).
    pub invert: bool,
    /// Display format for channel slot values (default Decimal 0–255).
    pub format: Format,
}

impl Default for Dmx512Config {
    fn default() -> Self {
        Dmx512Config {
            channel: 0,
            baud: 250_000.0,
            invert: false,
            format: Format::Dec,
        }
    }
}

fn start_code_name(sc: u8) -> &'static str {
    match sc {
        0x00 => "Dimmer",
        0x17 => "Text",
        0x55 => "Test",
        0xCC => "RDM",
        0xCF => "SIP",
        _ => "ASC",
    }
}

fn format_packet_summary(
    sc: u8,
    slots: &[u8],
    has_framing_err: bool,
    short_break: bool,
    short_mab: bool,
) -> String {
    let sc_name = start_code_name(sc);
    let mut parts = vec![format!("DMX512 · SC 0x{sc:02X} ({sc_name}) · {} slots", slots.len())];

    if sc == 0x00 && !slots.is_empty() {
        let non_zero: Vec<(usize, u8)> = slots
            .iter()
            .enumerate()
            .filter_map(|(i, &v)| if v != 0 { Some((i + 1, v)) } else { None })
            .collect();
        if non_zero.is_empty() {
            parts.push("all 0".into());
        } else {
            let preview: Vec<String> = non_zero
                .iter()
                .take(6)
                .map(|(ch, v)| format!("Ch{ch}={v}"))
                .collect();
            if non_zero.len() > 6 {
                parts.push(format!("{} active [{}, …]", non_zero.len(), preview.join(", ")));
            } else {
                parts.push(format!("[{}]", preview.join(", ")));
            }
        }
    } else if !slots.is_empty() {
        let preview = slots
            .iter()
            .take(8)
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(" ");
        parts.push(if slots.len() > 8 {
            format!("[{preview} …]")
        } else {
            format!("[{preview}]")
        });
    }

    let mut flags = Vec::new();
    if short_break {
        flags.push("short break");
    }
    if short_mab {
        flags.push("short MAB");
    }
    if has_framing_err {
        flags.push("framing err");
    }
    if !flags.is_empty() {
        parts.push(format!("({})", flags.join(", ")));
    }
    parts.join(" · ")
}

pub fn decode(c: &Dmx512Config, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    if !c.baud.is_finite() || c.baud <= 0.0 || s.meta.samplerate == 0 {
        return;
    }
    let spb = s.meta.samplerate as f64 / c.baud;
    if spb < 1.5 {
        return;
    }
    let mask = channel_mask(c.channel);
    let rate = s.meta.samplerate as f64;
    let is_space = |i: u64| bit(s, c.channel, i) == c.invert; // SPACE = low (start/break)

    // Standard DMX512-A: Break >= 88 us (22 bits @ 250 kbaud), MAB >= 8 us (2 bits).
    // A valid 8N2 slot of 0x00 is 9 low bits (36 us), so any low pulse >= 12 bits
    // cannot be a valid slot and is treated as a Break (warning if < 22 bits).
    let min_sync_break = (12.0 * spb).floor().max(1.0) as u64;
    let spec_break = (22.0 * spb - 0.5).max(1.0);
    let min_sync_mab = (1.0 * spb - 0.5).max(1.0); // DMX512/1986 >= 4 us
    let spec_mab = (2.0 * spb - 0.5).max(1.0);     // DMX512-A >= 8 us

    let sample_point = |start: u64, bitnum: u32| -> u64 {
        (start as f64 + (spb - 1.0) / 2.0 + (bitnum as f64) * spb).ceil() as u64
    };
    let half_ceil = (spb / 2.0).ceil() as u64;

    // Helper: find next Break (SPACE pulse >= min_sync_break) starting from `cursor`.
    let find_next_break = |mut cursor: u64| -> Option<(u64, u64)> {
        if cursor >= s.len {
            return None;
        }
        // If already in SPACE at `cursor`, inspect this low pulse first.
        if is_space(cursor) {
            let brk_end = s.next_change(mask, cursor).unwrap_or(s.len);
            if brk_end.saturating_sub(cursor) >= min_sync_break {
                return Some((cursor, brk_end));
            }
            cursor = brk_end;
        }
        while let Some(e) = s.next_change(mask, cursor) {
            cursor = e;
            if !is_space(e) {
                continue;
            }
            let brk_end = s.next_change(mask, e).unwrap_or(s.len);
            if brk_end.saturating_sub(e) >= min_sync_break {
                return Some((e, brk_end));
            }
            cursor = brk_end;
        }
        None
    };

    let mut cursor = 0u64;
    let mut iters = 0u32;

    while let Some((brk_start, brk_end)) = find_next_break(cursor) {
        iters += 1;
        if iters % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        if brk_end >= s.len {
            break;
        }

        let brk_samples = brk_end - brk_start;
        let brk_us = brk_samples as f64 * 1e6 / rate;
        let short_break = (brk_samples as f64) < spec_break;

        out(Annotation {
            start: brk_start,
            end: brk_end,
            row: 1,
            class: if short_break { class::WARN } else { class::CONTROL },
            text: if short_break {
                format!("Break ({brk_us:.1} µs <88 µs)")
            } else {
                format!("Break ({brk_us:.1} µs)")
            },
        });
        if short_break {
            out(Annotation {
                start: brk_start,
                end: brk_end,
                row: 2,
                class: class::WARN,
                text: format!("Short Break: {brk_us:.1} µs (spec >= 88 µs)"),
            });
        }

        // Mark After Break (MAB): MARK from brk_end until next falling edge (SPACE).
        let Some(mab_end) = s.next_change(mask, brk_end) else {
            break;
        };
        let mab_samples = mab_end.saturating_sub(brk_end);
        let mab_us = mab_samples as f64 * 1e6 / rate;

        if (mab_samples as f64) < min_sync_mab {
            out(Annotation {
                start: brk_end,
                end: mab_end,
                row: 2,
                class: class::ERROR,
                text: format!("MAB too short: {mab_us:.1} µs"),
            });
            cursor = mab_end;
            continue;
        }

        let short_mab = (mab_samples as f64) < spec_mab;
        out(Annotation {
            start: brk_end,
            end: mab_end,
            row: 1,
            class: if short_mab { class::WARN } else { class::CONTROL },
            text: if short_mab {
                format!("MAB ({mab_us:.1} µs <8 µs)")
            } else {
                format!("MAB ({mab_us:.1} µs)")
            },
        });
        if short_mab {
            out(Annotation {
                start: brk_end,
                end: mab_end,
                row: 2,
                class: class::WARN,
                text: format!("Short MAB: {mab_us:.1} µs (DMX512-A >= 8 µs)"),
            });
        }

        // Decode Start Code (slot 0) + up to 512+ channel slots until next Break or EOF.
        let mut slot_pos = mab_end;
        let mut start_code: Option<u8> = None;
        let mut slots: Vec<u8> = Vec::new();
        let mut pkt_end = mab_end;
        let mut has_framing_err = false;
        let next_break_cursor;

        loop {
            if slots.len() % 64 == 0 && cancel.load(Ordering::Relaxed) {
                return;
            }
            // Locate start bit falling edge (SPACE).
            let slot_start = if is_space(slot_pos) {
                slot_pos
            } else if let Some(e) = s.next_change(mask, slot_pos) {
                e
            } else {
                next_break_cursor = s.len;
                break;
            };

            if !is_space(slot_start) {
                slot_pos = slot_start;
                continue;
            }

            // Check if this SPACE pulse is actually the next packet's Break!
            let next_mark = s.next_change(mask, slot_start).unwrap_or(s.len);
            if next_mark.saturating_sub(slot_start) >= min_sync_break {
                next_break_cursor = slot_start;
                break;
            }

            let s0 = sample_point(slot_start, 0);
            let s_stop2 = sample_point(slot_start, 10);
            if s_stop2 >= s.len {
                next_break_cursor = s.len;
                break;
            }
            if !is_space(s0) {
                slot_pos = next_mark;
                continue;
            }

            let mut byte = 0u8;
            for bit_i in 0..8u8 {
                let si = sample_point(slot_start, 1 + bit_i as u32);
                if !is_space(si) {
                    byte |= 1u8 << bit_i;
                }
            }
            let stop1_ok = !is_space(sample_point(slot_start, 9));
            let stop2_ok = !is_space(s_stop2);
            let framing_ok = stop1_ok && stop2_ok;
            let slot_end = (s_stop2 + half_ceil).min(s.len);
            pkt_end = slot_end;

            if !framing_ok {
                has_framing_err = true;
                out(Annotation {
                    start: sample_point(slot_start, 9).min(s.len),
                    end: slot_end,
                    row: 2,
                    class: class::ERROR,
                    text: if start_code.is_none() {
                        "Framing error in Start Code".into()
                    } else {
                        format!("Framing error in Slot {}", slots.len() + 1)
                    },
                });
            }

            if start_code.is_none() {
                start_code = Some(byte);
                out(Annotation {
                    start: slot_start,
                    end: slot_end,
                    row: 1,
                    class: if framing_ok { class::ADDRESS } else { class::WARN },
                    text: format!("SC: 0x{byte:02X} ({})", start_code_name(byte)),
                });
            } else {
                let ch_num = slots.len() + 1;
                slots.push(byte);
                let val_str = fmt_value(byte as u32, 8, c.format);
                let cls = if !framing_ok || ch_num > 512 {
                    class::WARN
                } else {
                    class::DATA
                };
                out(Annotation {
                    start: slot_start,
                    end: slot_end,
                    row: 1,
                    class: cls,
                    text: format!("Ch {ch_num}: {val_str}"),
                });
                if ch_num == 513 {
                    out(Annotation {
                        start: slot_start,
                        end: slot_end,
                        row: 2,
                        class: class::WARN,
                        text: "Packet exceeds 512 DMX512 slots".into(),
                    });
                }
            }

            // Advance past Stop bit 2 center so next_change finds the next start bit edge.
            slot_pos = s_stop2;
            if slots.len() >= 1024 {
                next_break_cursor = slot_pos;
                break;
            }
        }

        if let Some(sc) = start_code {
            let pkt_cls = if has_framing_err {
                class::ERROR
            } else if short_break || short_mab || slots.len() > 512 {
                class::WARN
            } else {
                class::DATA
            };
            out(Annotation {
                start: brk_start,
                end: pkt_end,
                row: 0,
                class: pkt_cls,
                text: format_packet_summary(sc, &slots, has_framing_err, short_break, short_mab),
            });
        }

        cursor = next_break_cursor;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    fn emit_dmx_slot(b: &mut Builder, ch: u8, byte: u8, spb: usize, bad_stop2: bool, invert: bool) {
        let lvl = |mark: bool| if invert { !mark } else { mark };
        // Start bit (SPACE)
        b.set(ch, lvl(false));
        b.hold(spb - 1);
        for i in 0..8 {
            b.set(ch, lvl(((byte >> i) & 1) == 1));
            b.hold(spb - 1);
        }
        // Stop bit 1 (MARK)
        b.set(ch, lvl(true));
        b.hold(spb - 1);
        // Stop bit 2 (MARK unless bad_stop2)
        b.set(ch, lvl(!bad_stop2));
        b.hold(spb - 1);
        b.set(ch, lvl(true));
        b.hold(spb); // small inter-slot mark
    }

    fn emit_dmx_packet(
        b: &mut Builder,
        ch: u8,
        brk_us: usize,
        mab_us: usize,
        sc: u8,
        slots: &[u8],
        bad_stop_idx: Option<usize>,
        invert: bool,
    ) {
        // 1 MHz sample rate => 1 sample = 1 us, spb = 4 samples @ 250 kbaud
        let lvl = |mark: bool| if invert { !mark } else { mark };
        b.set(ch, lvl(true));
        b.hold(40);
        // Break (SPACE)
        b.set(ch, lvl(false));
        b.hold(brk_us.saturating_sub(1));
        // MAB (MARK)
        b.set(ch, lvl(true));
        b.hold(mab_us.saturating_sub(1));
        // Start Code
        emit_dmx_slot(b, ch, sc, 4, false, invert);
        for (i, &val) in slots.iter().enumerate() {
            emit_dmx_slot(b, ch, val, 4, bad_stop_idx == Some(i), invert);
        }
        b.set(ch, lvl(true));
        b.hold(40);
    }

    #[test]
    fn decodes_valid_dimmer_and_rdm_packets() {
        let mut b = Builder::new(0x01);
        emit_dmx_packet(&mut b, 0, 100, 16, 0x00, &[255, 128, 0, 85], None, false);
        emit_dmx_packet(&mut b, 0, 120, 12, 0xCC, &[0x01, 0x18, 0xFF], None, false);

        let snap = b.snap(1_000_000);
        let cfg = Dmx512Config::default();
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let pkts: Vec<&Annotation> = anns.iter().filter(|a| a.row == 0).collect();
        let slots: Vec<&Annotation> = anns.iter().filter(|a| a.row == 1).collect();
        let errs: Vec<&Annotation> = anns.iter().filter(|a| a.row == 2).collect();

        assert_eq!(pkts.len(), 2, "{pkts:?}");
        assert!(pkts[0].text.contains("SC 0x00 (Dimmer)") && pkts[0].text.contains("4 slots") && pkts[0].text.contains("Ch1=255") && pkts[0].text.contains("Ch4=85"));
        assert!(pkts[1].text.contains("SC 0xCC (RDM)") && pkts[1].text.contains("3 slots"));
        assert!(errs.is_empty(), "{errs:?}");
        assert!(slots.iter().any(|a| a.text.contains("Break (100.0 µs)")));
        assert!(slots.iter().any(|a| a.text.contains("MAB (16.0 µs)")));
        assert!(slots.iter().any(|a| a.text == "Ch 1: 255"));
        assert!(slots.iter().any(|a| a.text == "Ch 2: 128"));
    }

    #[test]
    fn detects_framing_error_short_break_short_mab_and_inverted_polarity() {
        let mut b = Builder::new(0x00); // inverted DMX− idle low
        // Short break (64 us < 88 us), short DMX512/1986 MAB (4 us < 8 us), bad stop bit on slot 2
        emit_dmx_packet(&mut b, 0, 64, 4, 0x00, &[10, 20, 30], Some(1), true);

        let snap = b.snap(1_000_000);
        let cfg = Dmx512Config { channel: 0, baud: 250_000.0, invert: true, format: Format::Hex };
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let pkts: Vec<&Annotation> = anns.iter().filter(|a| a.row == 0).collect();
        let errs: Vec<&Annotation> = anns.iter().filter(|a| a.row == 2).collect();
        assert_eq!(pkts.len(), 1);
        assert_eq!(pkts[0].class, class::ERROR);
        assert!(pkts[0].text.contains("short break") && pkts[0].text.contains("short MAB") && pkts[0].text.contains("framing err"));
        assert!(errs.iter().any(|e| e.text.contains("Short Break")));
        assert!(errs.iter().any(|e| e.text.contains("Short MAB")));
        assert!(errs.iter().any(|e| e.text.contains("Framing error in Slot 2")));
        assert!(anns.iter().any(|a| a.row == 1 && a.text == "Ch 1: 0x0A"));
    }

    #[test]
    fn decodes_at_500khz_2x_oversampling_and_flags_over_512_slots() {
        // 500 kHz sample rate @ 250 kbaud => spb = 2 (matching dmx4all 500khz_all_85.sr)
        let mut b = Builder::new(0x01);
        b.hold(20);
        b.set(0, false);
        b.hold(48); // 98 us break @ 500 kHz
        b.set(0, true);
        b.hold(10); // 22 us MAB @ 500 kHz
        emit_dmx_slot(&mut b, 0, 0x00, 2, false, false); // Start Code 0x00
        for ch in 1..=513usize {
            let v = if ch == 1 || ch == 101 { 85u8 } else { 0u8 };
            emit_dmx_slot(&mut b, 0, v, 2, false, false);
        }
        b.hold(20);

        let snap = b.snap(500_000);
        let cfg = Dmx512Config::default();
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let pkts: Vec<&Annotation> = anns.iter().filter(|a| a.row == 0).collect();
        let errs: Vec<&Annotation> = anns.iter().filter(|a| a.row == 2).collect();
        assert_eq!(pkts.len(), 1);
        assert!(pkts[0].text.contains("513 slots") && pkts[0].text.contains("Ch1=85") && pkts[0].text.contains("Ch101=85"));
        assert!(errs.iter().any(|e| e.text.contains("exceeds 512")));
    }
}
