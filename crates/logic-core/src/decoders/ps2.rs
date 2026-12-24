//! Clean-room IBM PS/2 synchronous serial protocol decoder.
//!
//! Implemented from the public IBM PS/2 Hardware Interface Technical Reference:
//! - Open-collector CLK and DATA lines (both idle HIGH, clock 10–16.7 kHz).
//! - Device-to-Host frame (11 bits sampled on falling CLK edges):
//!   Start (0), 8 data bits LSB-first, Odd parity bit, Stop (1).
//! - Host Inhibit: Host holds CLK LOW >= 100 µs with DATA HIGH.
//! - Host-to-Device frame (Request-to-Send): Host holds CLK LOW >= 100 µs, pulls DATA LOW,
//!   and releases CLK; device clocks in 8 data bits + odd parity + stop (1) on rising CLK
//!   edges, then pulls DATA LOW for an ACK bit on the final clock pulse. Also recognizes
//!   an optional 12th falling-edge ACK bit when present on simplified host-to-device waveforms.
//! - Keyboard Scan Code Set 2 annotations for common Make/Break (`0xF0`) and Extended (`0xE0`) keys.

use super::{class, fmt_value, Annotation, Format};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ps2Config {
    pub clk: u8,
    pub data: u8,
    pub format: Format,
}

impl Default for Ps2Config {
    fn default() -> Self {
        Ps2Config {
            clk: 0,
            data: 1,
            format: Format::Hex,
        }
    }
}

/// Host inhibit threshold (IBM PS/2 spec: >= 100 µs; normal clock low half-period is 30–50 µs).
const INHIBIT_MIN_US: f64 = 90.0;
/// Inter-bit timeout resetting an incomplete frame (normal PS/2 bit period is 60–100 µs).
const FRAME_TIMEOUT_US: f64 = 2_000.0;

#[derive(Clone, Copy)]
struct ClkPulse {
    fall: u64,
    rise: u64,
    data_fall: bool,
    data_rise: bool,
}

impl ClkPulse {
    #[inline]
    fn low_us(self, us_per_sample: f64) -> f64 {
        self.rise.saturating_sub(self.fall) as f64 * us_per_sample
    }
}

fn set2_key_name(code: u8, extended: bool) -> Option<&'static str> {
    if extended {
        return match code {
            0x11 => Some("RAlt"),
            0x14 => Some("RCtrl"),
            0x1F => Some("LGUI"),
            0x27 => Some("RGUI"),
            0x2F => Some("Apps"),
            0x4A => Some("KP /"),
            0x5A => Some("KP Enter"),
            0x69 => Some("End"),
            0x6B => Some("Left"),
            0x6C => Some("Home"),
            0x70 => Some("Insert"),
            0x71 => Some("Delete"),
            0x72 => Some("Down"),
            0x74 => Some("Right"),
            0x75 => Some("Up"),
            0x7A => Some("PgDn"),
            0x7D => Some("PgUp"),
            _ => None,
        };
    }
    match code {
        0x01 => Some("F9"),
        0x03 => Some("F5"),
        0x04 => Some("F3"),
        0x05 => Some("F1"),
        0x06 => Some("F2"),
        0x07 => Some("F12"),
        0x09 => Some("F10"),
        0x0A => Some("F8"),
        0x0B => Some("F6"),
        0x0C => Some("F4"),
        0x0D => Some("Tab"),
        0x0E => Some("`"),
        0x11 => Some("LAlt"),
        0x12 => Some("LShift"),
        0x14 => Some("LCtrl"),
        0x15 => Some("Q"),
        0x16 => Some("1"),
        0x1A => Some("Z"),
        0x1B => Some("S"),
        0x1C => Some("A"),
        0x1D => Some("W"),
        0x1E => Some("2"),
        0x21 => Some("C"),
        0x22 => Some("X"),
        0x23 => Some("D"),
        0x24 => Some("E"),
        0x25 => Some("4"),
        0x26 => Some("3"),
        0x29 => Some("Space"),
        0x2A => Some("V"),
        0x2B => Some("F"),
        0x2C => Some("T"),
        0x2D => Some("R"),
        0x2E => Some("5"),
        0x31 => Some("N"),
        0x32 => Some("B"),
        0x33 => Some("H"),
        0x34 => Some("G"),
        0x35 => Some("Y"),
        0x36 => Some("6"),
        0x3A => Some("M"),
        0x3B => Some("J"),
        0x3C => Some("U"),
        0x3D => Some("7"),
        0x3E => Some("8"),
        0x41 => Some(","),
        0x42 => Some("K"),
        0x43 => Some("I"),
        0x44 => Some("O"),
        0x45 => Some("0"),
        0x46 => Some("9"),
        0x49 => Some("."),
        0x4A => Some("/"),
        0x4B => Some("L"),
        0x4C => Some(";"),
        0x4D => Some("P"),
        0x4E => Some("-"),
        0x52 => Some("'"),
        0x54 => Some("["),
        0x55 => Some("="),
        0x58 => Some("CapsLock"),
        0x59 => Some("RShift"),
        0x5A => Some("Enter"),
        0x5B => Some("]"),
        0x5D => Some("\\"),
        0x66 => Some("Backspace"),
        0x76 => Some("Esc"),
        0x78 => Some("F11"),
        0x7E => Some("ScrollLock"),
        0x83 => Some("F7"),
        _ => None,
    }
}

struct KeySet2State {
    extended: bool,
    break_next: bool,
}

impl KeySet2State {
    fn new() -> Self {
        KeySet2State { extended: false, break_next: false }
    }

    fn describe(&mut self, byte: u8) -> Option<(u8, String)> {
        if byte == 0xE0 {
            self.extended = true;
            return Some((class::CONTROL, "Extended (0xE0)".into()));
        }
        if byte == 0xF0 {
            self.break_next = true;
            return Some((class::CONTROL, "Break (0xF0)".into()));
        }
        let ext = std::mem::take(&mut self.extended);
        let brk = std::mem::take(&mut self.break_next);
        if let Some(key) = set2_key_name(byte, ext) {
            let prefix = if brk { "Break" } else { "Make" };
            let ext_tag = if ext { "Ext " } else { "" };
            return Some((class::DATA, format!("{prefix} {ext_tag}{key}")));
        }
        if !ext && !brk {
            return match byte {
                0xAA => Some((class::ACK, "BAT OK".into())),
                0xFA => Some((class::ACK, "ACK".into())),
                0xFE => Some((class::WARN, "Resend".into())),
                0xEE => Some((class::CONTROL, "Echo".into())),
                _ => None,
            };
        }
        if brk {
            return Some((class::CONTROL, format!("Break 0x{byte:02X}")));
        }
        Some((class::CONTROL, format!("Ext 0x{byte:02X}")))
    }

    fn reset(&mut self) {
        self.extended = false;
        self.break_next = false;
    }
}

fn collect_clk_pulses(c: &Ps2Config, s: &Snapshot, cancel: &AtomicBool) -> Option<Vec<ClkPulse>> {
    let clk_m = channel_mask(c.clk);
    let dat_m = channel_mask(c.data);
    let mut pulses = Vec::new();
    let mut prev_clk = (s.get(0) & clk_m) != 0;
    let mut fall_pos: Option<(u64, bool)> = None;
    let mut pos = 0u64;
    let mut n = 0u32;

    while let Some(e) = s.next_change(clk_m, pos) {
        n += 1;
        if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let v = s.get(e);
        let clk = (v & clk_m) != 0;
        let dat = (v & dat_m) != 0;
        if prev_clk && !clk {
            fall_pos = Some((e, dat));
        } else if !prev_clk && clk {
            if let Some((fp, df)) = fall_pos.take() {
                pulses.push(ClkPulse {
                    fall: fp,
                    rise: e,
                    data_fall: df,
                    data_rise: dat,
                });
            }
        }
        prev_clk = clk;
        pos = e;
    }
    if let Some((fp, df)) = fall_pos {
        pulses.push(ClkPulse {
            fall: fp,
            rise: s.len,
            data_fall: df,
            data_rise: (s.get(s.len.saturating_sub(1)) & dat_m) != 0,
        });
    }
    Some(pulses)
}

pub fn decode(c: &Ps2Config, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    if s.len < 2 {
        return;
    }
    let has_rate = s.meta.samplerate > 0;
    let us_per_sample = if has_rate {
        1e6 / s.meta.samplerate as f64
    } else {
        0.0
    };
    let Some(pulses) = collect_clk_pulses(c, s, cancel) else {
        return;
    };
    if pulses.is_empty() {
        return;
    }

    let is_inhibit = |p: ClkPulse| -> bool { has_rate && p.low_us(us_per_sample) >= INHIBIT_MIN_US };
    let timed_out = |a: ClkPulse, b: ClkPulse| -> bool {
        has_rate && (b.fall.saturating_sub(a.rise) as f64 * us_per_sample) > FRAME_TIMEOUT_US
    };

    let mut ks = KeySet2State::new();
    let mut i = 0usize;

    while i < pulses.len() {
        if i % 1024 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let p0 = pulses[i];

        // Case 1: Host Inhibit or Host-to-Device Request-to-Send (CLK held low >= 90 µs)
        if is_inhibit(p0) {
            if !p0.data_rise {
                // Host pulled DATA low before releasing CLK => Host-to-Device Request-to-Send!
                out(Annotation {
                    start: p0.fall,
                    end: p0.rise,
                    row: 1,
                    class: class::CONTROL,
                    text: "RTS (H->D)".into(),
                });
                ks.reset();
                // Expect 11 device-generated clock pulses: 8 data + odd parity + stop (sampled on rising edge) + ACK (0)
                let mut count = 0usize;
                while count < 11 && i + 1 + count < pulses.len() {
                    let cur = pulses[i + 1 + count];
                    let prev = if count == 0 { p0 } else { pulses[i + count] };
                    if timed_out(prev, cur) || is_inhibit(cur) {
                        break;
                    }
                    count += 1;
                }
                if count < 11 {
                    let end = if count > 0 { pulses[i + count].rise } else { p0.rise };
                    out(Annotation {
                        start: p0.fall,
                        end,
                        row: 0,
                        class: class::ERROR,
                        text: format!("H->D incomplete ({count}/11)"),
                    });
                    i += 1 + count;
                    continue;
                }
                let frame = &pulses[i + 1..i + 12];
                let mut byte = 0u8;
                for b in 0..8 {
                    let bit = frame[b].data_rise;
                    if bit {
                        byte |= 1 << b;
                    }
                    out(Annotation {
                        start: frame[b].fall,
                        end: frame[b].rise,
                        row: 2,
                        class: class::DATA,
                        text: if bit { "1".into() } else { "0".into() },
                    });
                }
                let parity = frame[8].data_rise;
                let parity_ok = (byte.count_ones() + parity as u32) % 2 == 1;
                let stop = frame[9].data_rise;
                let stop_ok = stop;
                let ack = !frame[10].data_fall; // device drives DATA low for ACK

                out(Annotation {
                    start: frame[8].fall,
                    end: frame[8].rise,
                    row: 2,
                    class: if parity_ok { class::ACK } else { class::ERROR },
                    text: format!("P={} ({})", parity as u8, if parity_ok { "OK" } else { "ERR" }),
                });
                out(Annotation {
                    start: frame[9].fall,
                    end: frame[9].rise,
                    row: 2,
                    class: if stop_ok { class::CONTROL } else { class::ERROR },
                    text: if stop_ok { "Stop=1".into() } else { "Stop=0 ERR".into() },
                });
                out(Annotation {
                    start: frame[10].fall,
                    end: frame[10].rise,
                    row: 2,
                    class: if ack { class::ACK } else { class::ERROR },
                    text: if ack { "ACK=0".into() } else { "NACK=1".into() },
                });

                let mut errs = Vec::new();
                if !parity_ok {
                    errs.push("Parity error");
                }
                if !stop_ok {
                    errs.push("Stop error");
                }
                if !ack {
                    errs.push("NACK");
                }
                let frame_ok = errs.is_empty();
                out(Annotation {
                    start: frame[0].fall,
                    end: frame[10].rise,
                    row: 0,
                    class: if frame_ok { class::DATA } else { class::ERROR },
                    text: fmt_value(byte as u32, 8, c.format),
                });
                out(Annotation {
                    start: frame[0].fall,
                    end: frame[10].rise,
                    row: 1,
                    class: if frame_ok { class::ACK } else { class::ERROR },
                    text: if frame_ok {
                        "H->D ACK".into()
                    } else {
                        format!("H->D {}", errs.join(", "))
                    },
                });
                i += 12;
                continue;
            } else {
                // Host Inhibit (CLK low >= 90 µs, DATA high)
                out(Annotation {
                    start: p0.fall,
                    end: p0.rise,
                    row: 1,
                    class: class::CONTROL,
                    text: "Inhibit".into(),
                });
                i += 1;
                continue;
            }
        }

        // Case 2: Device-to-Host (or falling-edge framed) 11-bit frame
        // Count consecutive non-inhibit pulses within timeout (up to 11).
        let mut count = 1usize;
        while count < 11 && i + count < pulses.len() {
            let prev = pulses[i + count - 1];
            let cur = pulses[i + count];
            if timed_out(prev, cur) || is_inhibit(cur) {
                break;
            }
            count += 1;
        }

        // Ignore lone stray high-DATA glitch pulse (e.g. controller starting inhibit).
        if p0.data_fall && count < 11 {
            i += 1;
            continue;
        }

        if count < 11 {
            let end = pulses[i + count - 1].rise;
            out(Annotation {
                start: p0.fall,
                end,
                row: 0,
                class: class::ERROR,
                text: format!("Incomplete ({count}/11 bits)"),
            });
            ks.reset();
            i += count;
            continue;
        }

        let frame = &pulses[i..i + 11];
        let start_ok = !frame[0].data_fall;
        let mut byte = 0u8;
        for b in 0..8 {
            if frame[1 + b].data_fall {
                byte |= 1 << b;
            }
        }
        let parity = frame[9].data_fall;
        let parity_ok = (byte.count_ones() + parity as u32) % 2 == 1;
        let stop_ok = frame[10].data_fall;

        // Check for optional 12th falling-edge ACK bit (DATA=0) immediately following Stop=1
        // and followed by idle (not the start bit of another back-to-back 11-bit frame).
        let mut ack_pulse: Option<ClkPulse> = None;
        if let Some(&p11) = pulses.get(i + 11) {
            let avg_period = frame[10].fall.saturating_sub(frame[0].fall) / 10;
            let gap_11 = p11.fall.saturating_sub(frame[10].fall);
            let close_after_stop = avg_period > 0 && gap_11 <= avg_period.saturating_mul(3);
            let idle_after_11 = match pulses.get(i + 12) {
                None => true,
                Some(&p12) => {
                    is_inhibit(p12)
                        || p12.fall.saturating_sub(p11.fall) > avg_period.saturating_mul(4).max(1)
                }
            };
            if !is_inhibit(p11) && close_after_stop && !p11.data_fall && idle_after_11 {
                ack_pulse = Some(p11);
            }
        }

        // Emit Row 2 bit annotations
        out(Annotation {
            start: frame[0].fall,
            end: frame[0].rise,
            row: 2,
            class: if start_ok { class::CONTROL } else { class::ERROR },
            text: if start_ok { "Start=0".into() } else { "Start=1 ERR".into() },
        });
        for b in 0..8 {
            let bit = frame[1 + b].data_fall;
            out(Annotation {
                start: frame[1 + b].fall,
                end: frame[1 + b].rise,
                row: 2,
                class: class::DATA,
                text: if bit { "1".into() } else { "0".into() },
            });
        }
        out(Annotation {
            start: frame[9].fall,
            end: frame[9].rise,
            row: 2,
            class: if parity_ok { class::ACK } else { class::ERROR },
            text: format!("P={} ({})", parity as u8, if parity_ok { "OK" } else { "ERR" }),
        });
        out(Annotation {
            start: frame[10].fall,
            end: frame[10].rise,
            row: 2,
            class: if stop_ok { class::CONTROL } else { class::ERROR },
            text: if stop_ok { "Stop=1".into() } else { "Stop=0 ERR".into() },
        });
        if let Some(ap) = ack_pulse {
            out(Annotation {
                start: ap.fall,
                end: ap.rise,
                row: 2,
                class: class::ACK,
                text: "ACK=0".into(),
            });
        }

        let frame_start = frame[0].fall;
        let frame_end = ack_pulse.map_or(frame[10].rise, |ap| ap.rise);
        let mut errs = Vec::new();
        if !start_ok {
            errs.push("Start error");
        }
        if !parity_ok {
            errs.push("Parity error");
        }
        if !stop_ok {
            errs.push("Stop error");
        }

        let frame_ok = errs.is_empty();
        let data_class = if !frame_ok {
            class::ERROR
        } else if byte == 0xF0 || byte == 0xE0 {
            class::CONTROL
        } else {
            class::DATA
        };
        out(Annotation {
            start: frame_start,
            end: frame_end,
            row: 0,
            class: data_class,
            text: fmt_value(byte as u32, 8, c.format),
        });

        if !frame_ok {
            ks.reset();
            out(Annotation {
                start: frame_start,
                end: frame_end,
                row: 1,
                class: class::ERROR,
                text: errs.join(", "),
            });
        } else if ack_pulse.is_some() {
            ks.reset();
            out(Annotation {
                start: frame_start,
                end: frame_end,
                row: 1,
                class: class::ACK,
                text: "H->D ACK".into(),
            });
        } else if let Some((ev_cls, ev_txt)) = ks.describe(byte) {
            out(Annotation {
                start: frame_start,
                end: frame_end,
                row: 1,
                class: ev_cls,
                text: ev_txt,
            });
        }

        i += if ack_pulse.is_some() { 12 } else { 11 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    /// Sample rate 1 MHz => 1 sample = 1 µs. PS/2 clock half-period = 40 µs (~12.5 kHz).
    const RATE: u64 = 1_000_000;
    const HALF_CLK: usize = 40;

    fn odd_parity(byte: u8) -> bool {
        byte.count_ones() % 2 == 0
    }

    fn emit_d2h_raw(b: &mut Builder, clk: u8, dat: u8, start: bool, byte: u8, parity: bool, stop: bool) {
        let mut bits = [false; 11];
        bits[0] = start;
        for k in 0..8 {
            bits[1 + k] = ((byte >> k) & 1) != 0;
        }
        bits[9] = parity;
        bits[10] = stop;
        for bit in bits {
            b.set(dat, bit);
            b.set(clk, true);
            b.hold(HALF_CLK);
            b.set(clk, false);
            b.hold(HALF_CLK);
        }
        b.set(clk, true);
        b.set(dat, true);
    }

    fn emit_d2h(b: &mut Builder, clk: u8, dat: u8, byte: u8) {
        emit_d2h_raw(b, clk, dat, false, byte, odd_parity(byte), true);
    }

    #[test]
    fn decodes_keyboard_set2_make_break_extended_and_inhibit() {
        let mut b = Builder::new(0b11); // CLK=0, DATA=1 both idle high
        b.hold(500);
        // Make 'A' (0x1C), Inhibit, Break 'A' (0xF0, 0x1C), Extended Make 'Up' (0xE0, 0x75)
        emit_d2h(&mut b, 0, 1, 0x1C);
        b.hold(50);
        // Host inhibit: CLK low 300 µs with DATA high
        b.set(0, false);
        b.hold(300);
        b.set(0, true);
        b.hold(500);

        emit_d2h(&mut b, 0, 1, 0xF0);
        b.hold(500);
        emit_d2h(&mut b, 0, 1, 0x1C);
        b.hold(500);
        emit_d2h(&mut b, 0, 1, 0xE0);
        b.hold(500);
        emit_d2h(&mut b, 0, 1, 0x75);
        b.hold(500);

        let snap = b.snap(RATE);
        let mut anns = Vec::new();
        decode(&Ps2Config::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let data: Vec<&str> = anns.iter().filter(|a| a.row == 0).map(|a| a.text.as_str()).collect();
        assert_eq!(data, ["0x1C", "0xF0", "0x1C", "0xE0", "0x75"]);

        let events: Vec<&str> = anns.iter().filter(|a| a.row == 1).map(|a| a.text.as_str()).collect();
        assert_eq!(
            events,
            ["Make A", "Inhibit", "Break (0xF0)", "Break A", "Extended (0xE0)", "Make Ext Up"]
        );
    }

    #[test]
    fn decodes_host_to_device_rts_with_ack() {
        let mut b = Builder::new(0b11);
        b.hold(500);
        // Host RTS: CLK low 150 µs, pull DATA low during inhibit, release CLK
        b.set(0, false);
        b.hold(120);
        b.set(1, false);
        b.hold(30);
        b.set(0, true);
        b.hold(50);

        // Device clocks 8 data bits (0xED = Set LEDs) + odd parity + stop(1) sampled on rising edge
        let byte = 0xEDu8;
        let mut tx_bits = Vec::new();
        for k in 0..8 {
            tx_bits.push(((byte >> k) & 1) != 0);
        }
        tx_bits.push(odd_parity(byte));
        tx_bits.push(true); // Stop
        for bit in tx_bits {
            b.set(0, false);
            b.hold(15);
            b.set(1, bit);
            b.hold(25);
            b.set(0, true);
            b.hold(40);
        }
        // Device ACK: pull DATA low and clock 11th pulse
        b.set(1, false);
        b.hold(10);
        b.set(0, false);
        b.hold(40);
        b.set(0, true);
        b.hold(20);
        b.set(1, true);
        b.hold(500);

        let snap = b.snap(RATE);
        let mut anns = Vec::new();
        decode(&Ps2Config::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let data: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(data.len(), 1);
        assert_eq!(data[0].text, "0xED");
        assert_eq!(data[0].class, class::DATA);
        let events: Vec<&str> = anns.iter().filter(|a| a.row == 1).map(|a| a.text.as_str()).collect();
        assert_eq!(events, ["RTS (H->D)", "H->D ACK"]);
    }

    #[test]
    fn decodes_falling_edge_12bit_ack_frame() {
        let mut b = Builder::new(0b11);
        b.hold(500);
        emit_d2h(&mut b, 0, 1, 0xF4);
        // 12th pulse with DATA=0 (ACK) followed by idle
        b.set(1, false);
        b.set(0, true);
        b.hold(HALF_CLK);
        b.set(0, false);
        b.hold(HALF_CLK);
        b.set(0, true);
        b.set(1, true);
        b.hold(1_000);

        let snap = b.snap(RATE);
        let mut anns = Vec::new();
        decode(&Ps2Config::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));
        let data: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(data.len(), 1);
        assert_eq!(data[0].text, "0xF4");
        assert!(anns.iter().any(|a| a.row == 2 && a.text == "ACK=0"));
    }

    #[test]
    fn flags_parity_stop_and_start_errors() {
        let mut b = Builder::new(0b11);
        b.hold(500);
        // Bad parity
        emit_d2h_raw(&mut b, 0, 1, false, 0x1C, !odd_parity(0x1C), true);
        b.hold(500);
        // Bad stop bit
        emit_d2h_raw(&mut b, 0, 1, false, 0x1B, odd_parity(0x1B), false);
        b.hold(500);
        // Bad start bit
        emit_d2h_raw(&mut b, 0, 1, true, 0x23, odd_parity(0x23), true);
        b.hold(500);

        let snap = b.snap(RATE);
        let mut anns = Vec::new();
        decode(&Ps2Config::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let data: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(data.len(), 3);
        assert!(data.iter().all(|a| a.class == class::ERROR));

        let errs: Vec<&str> = anns.iter().filter(|a| a.row == 1).map(|a| a.text.as_str()).collect();
        assert_eq!(errs, ["Parity error", "Stop error", "Start error"]);
    }

    #[test]
    fn flags_incomplete_frame_and_h2d_nack() {
        let mut b = Builder::new(0b11);
        b.hold(500);
        // Incomplete 5-clock frame followed by 3 ms timeout
        for bit in [false, true, false, true, false] {
            b.set(1, bit);
            b.set(0, true);
            b.hold(HALF_CLK);
            b.set(0, false);
            b.hold(HALF_CLK);
        }
        b.set(0, true);
        b.set(1, true);
        b.hold(3_000);

        // Host-to-device RTS with NACK (DATA stays high on 11th pulse)
        b.set(0, false);
        b.hold(120);
        b.set(1, false);
        b.hold(30);
        b.set(0, true);
        b.hold(50);
        let byte = 0xFFu8;
        let mut tx = Vec::new();
        for k in 0..8 {
            tx.push(((byte >> k) & 1) != 0);
        }
        tx.push(odd_parity(byte));
        tx.push(true); // Stop
        for bit in tx {
            b.set(0, false);
            b.hold(15);
            b.set(1, bit);
            b.hold(25);
            b.set(0, true);
            b.hold(40);
        }
        // NACK: DATA stays high during 11th pulse
        b.set(1, true);
        b.set(0, false);
        b.hold(40);
        b.set(0, true);
        b.hold(500);

        let snap = b.snap(RATE);
        let mut anns = Vec::new();
        decode(&Ps2Config::default(), &snap, &AtomicBool::new(false), &mut |a| anns.push(a));
        let data: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(data.len(), 2);
        assert_eq!(data[0].class, class::ERROR);
        assert!(data[0].text.contains("Incomplete"));
        assert_eq!(data[1].class, class::ERROR);
        assert_eq!(data[1].text, "0xFF");
        assert!(anns.iter().any(|a| a.row == 1 && a.text.contains("NACK")));
    }
}
