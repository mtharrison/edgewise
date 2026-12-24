//! Clean-room PTB DCF77 longwave time signal decoder.
//!
//! Demodulates 1 Hz pulse-width-modulated DCF77 frames (~100 ms = 0, ~200 ms = 1,
//! 59th-second missing pulse = minute boundary), decodes BCD minute/hour/day/
//! weekday/month/year and timezone/announcement flags, and verifies even parity
//! bits P1 (minute), P2 (hour), and P3 (date).
//!
//! Walks signal edges strictly via `Snapshot::next_change` (the capture's 4-level
//! summary tree) so multi-hour, billion-sample captures decode in milliseconds
//! with constant working memory.

use super::{class, Annotation};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Dcf77Config {
    pub channel: u8,
}

impl Default for Dcf77Config {
    fn default() -> Self {
        Dcf77Config { channel: 0 }
    }
}

/// Pulse-width classification bounds (ms) accommodating real DCF77 AM receivers.
const BIT0_MIN_MS: f64 = 40.0;
const BIT0_MAX_MS: f64 = 160.0;
const BIT1_MAX_MS: f64 = 260.0;

/// Inter-pulse gap bounds (ms) for detecting the missing 59th-second minute marker.
const MINUTE_GAP_MIN_MS: f64 = 1700.0;
const MINUTE_GAP_MAX_MS: f64 = 2300.0;

/// Maximum phase deviation (ms) from the 1 Hz second grid once minute-synced.
const GRID_TOLERANCE_MS: f64 = 250.0;

/// Minimum spacing (ms) between valid unsynced ticks to reject intra-second RF glitches.
const UNSYNCED_MIN_STEP_MS: f64 = 750.0;

const WEEKDAYS: [&str; 8] = ["?", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 13] = [
    "?", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Clone, Copy)]
struct BitSample {
    val: u8,
    start: u64,
    end: u64,
}

fn decode_bcd(bits: &[Option<BitSample>; 60], spec: &[(usize, u32)]) -> Option<(u32, u64, u64)> {
    let mut sum = 0u32;
    let mut first_s = u64::MAX;
    let mut last_e = 0u64;
    for &(idx, weight) in spec {
        let b = bits[idx]?;
        if b.val != 0 {
            sum += weight;
        }
        first_s = first_s.min(b.start);
        last_e = last_e.max(b.end);
    }
    Some((sum, first_s, last_e))
}

fn check_even_parity(bits: &[Option<BitSample>; 60], range: std::ops::RangeInclusive<usize>) -> Option<bool> {
    let mut parity = 0u8;
    for idx in range {
        parity ^= bits[idx]?.val;
    }
    Some(parity == 0)
}

fn flush_minute(bits: &[Option<BitSample>; 60], out: &mut dyn FnMut(Annotation)) {
    // Bit 0: start of minute (always 0 per PTB spec)
    if let Some(b0) = bits[0] {
        let ok = b0.val == 0;
        out(Annotation {
            start: b0.start,
            end: b0.end,
            row: 1,
            class: if ok { class::CONTROL } else { class::ERROR },
            text: if ok { "Start (0)".into() } else { "Start ERR (1)".into() },
        });
    }

    // Bits 1..=14: Meteotime weather / civil warning bits
    if let (Some(first), Some(last)) = (
        (1..=14).find_map(|i| bits[i]),
        (1..=14).rev().find_map(|i| bits[i]),
    ) {
        let mut s = String::with_capacity(14);
        for i in (1..=14).rev() {
            s.push(match bits[i] {
                Some(b) if b.val != 0 => '1',
                Some(_) => '0',
                None => '?',
            });
        }
        out(Annotation {
            start: first.start,
            end: last.end,
            row: 1,
            class: class::CONTROL,
            text: format!("Civil: {s}"),
        });
    }

    // Bit 15: Call / reserve antenna bit
    if let Some(b) = bits[15] {
        if b.val != 0 {
            out(Annotation {
                start: b.start,
                end: b.end,
                row: 1,
                class: class::WARN,
                text: "Call".into(),
            });
        }
    }

    // Bit 16: Summer time (DST) change announcement
    let dst_announce = bits[16].is_some_and(|b| b.val != 0);
    if let Some(b) = bits[16] {
        if b.val != 0 {
            out(Annotation {
                start: b.start,
                end: b.end,
                row: 1,
                class: class::WARN,
                text: "DST announce".into(),
            });
        }
    }

    // Bits 17 (Z1 = CEST) and 18 (Z2 = CET)
    let tz_label = match (bits[17], bits[18]) {
        (Some(z1), Some(z2)) => {
            let (txt, cls) = match (z1.val, z2.val) {
                (1, 0) => ("CEST", class::CONTROL),
                (0, 1) => ("CET", class::CONTROL),
                _ => ("TZ ERR", class::ERROR),
            };
            out(Annotation {
                start: z1.start,
                end: z2.end,
                row: 1,
                class: cls,
                text: txt.into(),
            });
            Some(txt)
        }
        _ => None,
    };

    // Bit 19: Leap second announcement
    let leap_announce = bits[19].is_some_and(|b| b.val != 0);
    if let Some(b) = bits[19] {
        if b.val != 0 {
            out(Annotation {
                start: b.start,
                end: b.end,
                row: 1,
                class: class::WARN,
                text: "Leap sec".into(),
            });
        }
    }

    // Bit 20: Start of encoded time (always 1 per PTB spec)
    if let Some(b20) = bits[20] {
        let ok = b20.val == 1;
        out(Annotation {
            start: b20.start,
            end: b20.end,
            row: 1,
            class: if ok { class::CONTROL } else { class::ERROR },
            text: if ok { "Time start (1)".into() } else { "Time start ERR (0)".into() },
        });
    }

    // Minutes (bits 21..=27) + P1 (bit 28)
    let minute = decode_bcd(
        bits,
        &[(21, 1), (22, 2), (23, 4), (24, 8), (25, 10), (26, 20), (27, 40)],
    );
    if let Some((m, ss, es)) = minute {
        out(Annotation {
            start: ss,
            end: es,
            row: 1,
            class: if m <= 59 { class::DATA } else { class::ERROR },
            text: format!("Min: {m:02}"),
        });
    }
    let p1_ok = check_even_parity(bits, 21..=28);
    if let (Some(ok), Some(b)) = (p1_ok, bits[28]) {
        out(Annotation {
            start: b.start,
            end: b.end,
            row: 1,
            class: if ok { class::ACK } else { class::ERROR },
            text: if ok { "P1 OK".into() } else { "P1 ERR".into() },
        });
    }

    // Hours (bits 29..=34) + P2 (bit 35)
    let hour = decode_bcd(bits, &[(29, 1), (30, 2), (31, 4), (32, 8), (33, 10), (34, 20)]);
    if let Some((h, ss, es)) = hour {
        out(Annotation {
            start: ss,
            end: es,
            row: 1,
            class: if h <= 23 { class::DATA } else { class::ERROR },
            text: format!("Hour: {h:02}"),
        });
    }
    let p2_ok = check_even_parity(bits, 29..=35);
    if let (Some(ok), Some(b)) = (p2_ok, bits[35]) {
        out(Annotation {
            start: b.start,
            end: b.end,
            row: 1,
            class: if ok { class::ACK } else { class::ERROR },
            text: if ok { "P2 OK".into() } else { "P2 ERR".into() },
        });
    }

    // Day of month (bits 36..=41)
    let day = decode_bcd(bits, &[(36, 1), (37, 2), (38, 4), (39, 8), (40, 10), (41, 20)]);
    if let Some((d, ss, es)) = day {
        out(Annotation {
            start: ss,
            end: es,
            row: 1,
            class: if (1..=31).contains(&d) { class::DATA } else { class::ERROR },
            text: format!("Day: {d:02}"),
        });
    }

    // Day of week (bits 42..=44): 1 = Monday .. 7 = Sunday
    let dow = decode_bcd(bits, &[(42, 1), (43, 2), (44, 4)]);
    if let Some((w, ss, es)) = dow {
        let name = WEEKDAYS.get(w as usize).copied().unwrap_or("?");
        out(Annotation {
            start: ss,
            end: es,
            row: 1,
            class: if (1..=7).contains(&w) { class::DATA } else { class::ERROR },
            text: format!("Weekday: {name} ({w})"),
        });
    }

    // Month (bits 45..=49)
    let month = decode_bcd(bits, &[(45, 1), (46, 2), (47, 4), (48, 8), (49, 10)]);
    if let Some((mo, ss, es)) = month {
        let name = MONTHS.get(mo as usize).copied().unwrap_or("?");
        out(Annotation {
            start: ss,
            end: es,
            row: 1,
            class: if (1..=12).contains(&mo) { class::DATA } else { class::ERROR },
            text: format!("Month: {name} ({mo:02})"),
        });
    }

    // Year (bits 50..=57) + P3 (bit 58)
    let year = decode_bcd(
        bits,
        &[(50, 1), (51, 2), (52, 4), (53, 8), (54, 10), (55, 20), (56, 40), (57, 80)],
    );
    if let Some((y, ss, es)) = year {
        out(Annotation {
            start: ss,
            end: es,
            row: 1,
            class: if y <= 99 { class::DATA } else { class::ERROR },
            text: format!("Year: 20{y:02}"),
        });
    }
    let p3_ok = check_even_parity(bits, 36..=58);
    if let (Some(ok), Some(b)) = (p3_ok, bits[58]) {
        out(Annotation {
            start: b.start,
            end: b.end,
            row: 1,
            class: if ok { class::ACK } else { class::ERROR },
            text: if ok { "P3 OK".into() } else { "P3 ERR".into() },
        });
    }

    // Row 0: Full minute timestamp summary
    let frame_span = bits
        .iter()
        .flatten()
        .fold(None, |acc: Option<(u64, u64)>, b| match acc {
            None => Some((b.start, b.end)),
            Some((lo, hi)) => Some((lo.min(b.start), hi.max(b.end))),
        });

    if let (Some((f_start, f_end)), Some((h, _, _)), Some((mi, _, _))) = (frame_span, hour, minute) {
        let mut errs = Vec::new();
        if p1_ok == Some(false) {
            errs.push("P1");
        }
        if p2_ok == Some(false) {
            errs.push("P2");
        }
        if p3_ok == Some(false) {
            errs.push("P3");
        }
        let range_err = mi > 59
            || h > 23
            || day.is_some_and(|(d, _, _)| !(1..=31).contains(&d))
            || month.is_some_and(|(mo, _, _)| !(1..=12).contains(&mo))
            || year.is_some_and(|(y, _, _)| y > 99)
            || dow.is_some_and(|(w, _, _)| !(1..=7).contains(&w))
            || tz_label == Some("TZ ERR");

        let mut summary = String::new();
        if let (Some((y, _, _)), Some((mo, _, _)), Some((d, _, _))) = (year, month, day) {
            summary.push_str(&format!("20{y:02}-{mo:02}-{d:02} "));
        }
        if let Some((w, _, _)) = dow {
            if let Some(&name) = WEEKDAYS.get(w as usize) {
                if name != "?" {
                    summary.push_str(name);
                    summary.push(' ');
                }
            }
        }
        summary.push_str(&format!("{h:02}:{mi:02}"));
        if let Some(tz) = tz_label {
            if tz != "TZ ERR" {
                summary.push(' ');
                summary.push_str(tz);
            }
        }
        if dst_announce {
            summary.push_str(" [DST]");
        }
        if leap_announce {
            summary.push_str(" [Leap]");
        }
        if !errs.is_empty() {
            summary.push_str(&format!(" [{} ERR]", errs.join("/")));
        } else if range_err {
            summary.push_str(" [INVALID]");
        }

        let cls = if !errs.is_empty() || range_err {
            class::ERROR
        } else if p1_ok == Some(true) && p2_ok == Some(true) && p3_ok == Some(true) {
            class::DATA
        } else {
            class::WARN
        };
        out(Annotation { start: f_start, end: f_end, row: 0, class: cls, text: summary });
    }
}

pub fn decode(c: &Dcf77Config, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    let rate = s.meta.samplerate as f64;
    if rate <= 0.0 {
        return;
    }
    let mask = channel_mask(c.channel);

    let mut pos = 0u64;
    let mut n = 0u32;
    let mut prev_high = (s.get(0) & mask) != 0;
    // Ignore a truncated pulse already high at sample 0.
    let mut rise: Option<u64> = None;

    let mut synced = false;
    let mut minute_origin = 0.0f64;
    let mut last_valid_rise: Option<u64> = None;
    let mut last_valid_fall: Option<u64> = None;
    let mut last_sec: Option<usize> = None;
    let mut bits: [Option<BitSample>; 60] = [None; 60];

    while let Some(e) = s.next_change(mask, pos) {
        n += 1;
        if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let high = (s.get(e) & mask) != 0;
        pos = e;
        if high == prev_high {
            continue;
        }
        prev_high = high;

        if high {
            rise = Some(e);
            continue;
        }

        let Some(r) = rise.take() else {
            continue;
        };
        let dur_ms = (e - r) as f64 * 1000.0 / rate;
        let bit_val = if (BIT0_MIN_MS..=BIT0_MAX_MS).contains(&dur_ms) {
            0u8
        } else if dur_ms > BIT0_MAX_MS && dur_ms <= BIT1_MAX_MS {
            1u8
        } else {
            out(Annotation {
                start: r,
                end: e,
                row: 2,
                class: class::WARN,
                text: format!("Invalid ({dur_ms:.0}ms)"),
            });
            continue;
        };

        let dt_prev_ms = last_valid_rise.map(|p| (r - p) as f64 * 1000.0 / rate);
        let is_minute_gap = dt_prev_ms.is_some_and(|dt| (MINUTE_GAP_MIN_MS..=MINUTE_GAP_MAX_MS).contains(&dt));

        if !synced {
            if is_minute_gap {
                if let Some(pf) = last_valid_fall {
                    if pf < r {
                        out(Annotation {
                            start: pf,
                            end: r,
                            row: 1,
                            class: class::CONTROL,
                            text: "Minute mark".into(),
                        });
                    }
                }
                synced = true;
                minute_origin = r as f64;
                bits = [None; 60];
                bits[0] = Some(BitSample { val: bit_val, start: r, end: e });
                last_sec = Some(0);
                last_valid_rise = Some(r);
                last_valid_fall = Some(e);
                out(Annotation {
                    start: r,
                    end: e,
                    row: 2,
                    class: class::DATA,
                    text: format!("0:{bit_val}"),
                });
            } else if dt_prev_ms.is_some_and(|dt| dt < UNSYNCED_MIN_STEP_MS) {
                out(Annotation {
                    start: r,
                    end: e,
                    row: 2,
                    class: class::WARN,
                    text: "Glitch".into(),
                });
            } else {
                last_valid_rise = Some(r);
                last_valid_fall = Some(e);
                out(Annotation {
                    start: r,
                    end: e,
                    row: 2,
                    class: class::CONTROL,
                    text: format!("?:{bit_val}"),
                });
            }
            continue;
        }

        // Synced: place pulse onto the 1 Hz second grid from `minute_origin`.
        let elapsed_s = (r as f64 - minute_origin) / rate;
        let sec_est = elapsed_s.round() as i64;
        let err_ms = (elapsed_s - sec_est as f64).abs() * 1000.0;

        // Long dropout / RF interruption -> flush partial minute and re-acquire sync.
        if elapsed_s > 62.5 {
            flush_minute(&bits, out);
            bits = [None; 60];
            synced = false;
            last_sec = None;
            last_valid_rise = Some(r);
            last_valid_fall = Some(e);
            out(Annotation {
                start: r,
                end: e,
                row: 2,
                class: class::CONTROL,
                text: format!("?:{bit_val}"),
            });
            continue;
        }

        // Minute boundary reached (normal 60 s cycle, or 61 s leap-second cycle).
        let leap_announced = bits[19].is_some_and(|b| b.val != 0);
        let minute_len = if leap_announced { 61 } else { 60 };
        let starts_new_minute = (is_minute_gap && (sec_est >= minute_len - 1 || last_sec.is_some_and(|s| s >= 58)))
            || (sec_est == minute_len && err_ms <= GRID_TOLERANCE_MS);

        if starts_new_minute {
            flush_minute(&bits, out);
            if let Some(pf) = last_valid_fall {
                if pf < r {
                    out(Annotation {
                        start: pf,
                        end: r,
                        row: 1,
                        class: class::CONTROL,
                        text: "Minute mark".into(),
                    });
                }
            }
            bits = [None; 60];
            minute_origin = r as f64;
            bits[0] = Some(BitSample { val: bit_val, start: r, end: e });
            last_sec = Some(0);
            last_valid_rise = Some(r);
            last_valid_fall = Some(e);
            out(Annotation {
                start: r,
                end: e,
                row: 2,
                class: class::DATA,
                text: format!("0:{bit_val}"),
            });
            continue;
        }

        // Reject off-grid intra-second RF glitches without advancing bit index.
        if err_ms > GRID_TOLERANCE_MS || sec_est < 0 || sec_est >= 60 {
            out(Annotation {
                start: r,
                end: e,
                row: 2,
                class: class::WARN,
                text: "Glitch".into(),
            });
            continue;
        }

        let sec = sec_est as usize;
        if bits[sec].is_some() {
            out(Annotation {
                start: r,
                end: e,
                row: 2,
                class: class::WARN,
                text: "Glitch".into(),
            });
            continue;
        }

        bits[sec] = Some(BitSample { val: bit_val, start: r, end: e });
        last_sec = Some(sec);
        last_valid_rise = Some(r);
        last_valid_fall = Some(e);
        // Gentle phase tracking so crystal oscillator drift does not accumulate over 60 s.
        let implied_origin = r as f64 - sec as f64 * rate;
        minute_origin += 0.1 * (implied_origin - minute_origin);

        out(Annotation {
            start: r,
            end: e,
            row: 2,
            class: class::DATA,
            text: format!("{sec}:{bit_val}"),
        });
    }

    if synced {
        flush_minute(&bits, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Capture;

    /// Build a synthetic DCF77 capture at `rate` Hz (e.g. 1_000 Hz = 1 ms/sample).
    fn build_dcf77_frame(
        minute: u8,
        hour: u8,
        day: u8,
        weekday: u8,
        month: u8,
        year: u8,
        cest: bool,
        dst_announce: bool,
        leap_announce: bool,
        corrupt_p1: bool,
    ) -> [u8; 59] {
        let mut bits = [0u8; 59];
        bits[0] = 0; // start of minute
        bits[16] = u8::from(dst_announce);
        bits[17] = u8::from(cest);
        bits[18] = u8::from(!cest);
        bits[19] = u8::from(leap_announce);
        bits[20] = 1; // start of encoded time

        let write_bcd = |bits: &mut [u8; 59], val: u8, start: usize, ones_bits: usize, tens_bits: usize| {
            let ones = val % 10;
            let tens = val / 10;
            for i in 0..ones_bits {
                bits[start + i] = (ones >> i) & 1;
            }
            for i in 0..tens_bits {
                bits[start + ones_bits + i] = (tens >> i) & 1;
            }
        };
        write_bcd(&mut bits, minute, 21, 4, 3);
        bits[28] = (21..=27).fold(0u8, |acc, i| acc ^ bits[i]) ^ u8::from(corrupt_p1);

        write_bcd(&mut bits, hour, 29, 4, 2);
        bits[35] = (29..=34).fold(0u8, |acc, i| acc ^ bits[i]);

        write_bcd(&mut bits, day, 36, 4, 2);
        for i in 0..3 {
            bits[42 + i] = (weekday >> i) & 1;
        }
        write_bcd(&mut bits, month, 45, 4, 1);
        write_bcd(&mut bits, year, 50, 4, 4);
        bits[58] = (36..=57).fold(0u8, |acc, i| acc ^ bits[i]);
        bits
    }

    fn emit_pulse(buf: &mut Vec<u8>, bit: u8, ms_per_sample: usize) {
        let high_n = (if bit != 0 { 200 } else { 100 }) / ms_per_sample;
        let low_n = (1000 / ms_per_sample) - high_n;
        buf.extend(std::iter::repeat(1u8).take(high_n));
        buf.extend(std::iter::repeat(0u8).take(low_n));
    }

    #[test]
    fn decodes_valid_dcf77_minute_with_parity_ok() {
        // 1 kHz sample rate (1 sample = 1 ms) for fast unit tests.
        let mut samples = Vec::new();
        samples.extend(std::iter::repeat(0u8).take(500));
        // One pre-minute pulse + missing 59th second (2000 ms gap) to establish minute sync.
        emit_pulse(&mut samples, 0, 1);
        samples.extend(std::iter::repeat(0u8).take(1000)); // missing 59th pulse

        // 2012-01-10 Tue 01:32 CET
        let bits = build_dcf77_frame(32, 1, 10, 2, 1, 12, false, false, false, false);
        for &b in &bits {
            emit_pulse(&mut samples, b, 1);
        }
        samples.extend(std::iter::repeat(0u8).take(1000)); // 59th second missing pulse
        emit_pulse(&mut samples, 0, 1); // next minute bit 0

        let cap = Capture::new(1_000, 1);
        cap.append(&samples);
        let snap = cap.snapshot();
        let mut anns = Vec::new();
        decode(&Dcf77Config { channel: 0 }, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let time_rows: Vec<&Annotation> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(time_rows.len(), 1);
        assert_eq!(time_rows[0].text, "2012-01-10 Tue 01:32 CET");
        assert_eq!(time_rows[0].class, class::DATA);

        let field_texts: Vec<&str> = anns.iter().filter(|a| a.row == 1).map(|a| a.text.as_str()).collect();
        assert!(field_texts.contains(&"P1 OK"));
        assert!(field_texts.contains(&"P2 OK"));
        assert!(field_texts.contains(&"P3 OK"));
        assert!(field_texts.contains(&"CET"));
        assert!(field_texts.contains(&"Min: 32"));
        assert!(field_texts.contains(&"Hour: 01"));
        assert!(field_texts.contains(&"Year: 2012"));
    }

    #[test]
    fn detects_parity_error_and_cest_dst_leap_flags_and_rejects_glitches() {
        let mut samples = Vec::new();
        samples.extend(std::iter::repeat(0u8).take(200));
        emit_pulse(&mut samples, 1, 1);
        samples.extend(std::iter::repeat(0u8).take(1000));

        // 2026-07-15 Wed 14:45 CEST with DST + Leap flags and corrupted P1 parity
        let bits = build_dcf77_frame(45, 14, 15, 3, 7, 26, true, true, true, true);
        for (i, &b) in bits.iter().enumerate() {
            if i == 10 {
                // Inject a 45 ms off-grid RF glitch 500 ms into second 10
                let high_n = if b != 0 { 200 } else { 100 };
                samples.extend(std::iter::repeat(1u8).take(high_n));
                samples.extend(std::iter::repeat(0u8).take(500 - high_n));
                samples.extend(std::iter::repeat(1u8).take(45)); // glitch!
                samples.extend(std::iter::repeat(0u8).take(455));
            } else {
                emit_pulse(&mut samples, b, 1);
            }
        }
        samples.extend(std::iter::repeat(0u8).take(1000));

        let cap = Capture::new(1_000, 1);
        cap.append(&samples);
        let snap = cap.snapshot();
        let mut anns = Vec::new();
        decode(&Dcf77Config { channel: 0 }, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let time_rows: Vec<&Annotation> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(time_rows.len(), 1);
        assert_eq!(time_rows[0].text, "2026-07-15 Wed 14:45 CEST [DST] [Leap] [P1 ERR]");
        assert_eq!(time_rows[0].class, class::ERROR);
        assert!(anns.iter().any(|a| a.row == 2 && a.text == "Glitch"));
    }
}
