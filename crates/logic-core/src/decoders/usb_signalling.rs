//! Clean-room MIT USB 1.x / 2.0 Low-Speed (1.5 Mbps) and Full-Speed (12 Mbps)
//! physical-layer signalling decoder, implemented strictly from the public
//! USB 2.0 Specification (Chapter 7: Electrical).
//!
//! Recovers J/K/SE0/SE1 differential states, SOP/EOP/RESET/KEEP-ALIVE events,
//! DPLL bit clock, NRZI bit decoding, and bit-unstuffing / stuff-bit error
//! detection. Emits `"usb_signalling"` `ProtocolFrame`s for `usb_packet`.

use super::{class, Annotation, ProtocolFrame};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

const FS_BITRATE_HZ: f64 = 12_000_000.0;
const LS_BITRATE_HZ: f64 = 1_500_000.0;
/// USB 2.0 §7.1.7.5: Device detects Bus Reset when SE0 persists for >= 2.5 µs.
const RESET_MIN_SECS: f64 = 2.5e-6;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsbSignallingConfig {
    pub dp: u8,
    pub dm: u8,
    /// `"full-speed"`, `"low-speed"`, or `"auto"`.
    pub signalling: String,
}

impl Default for UsbSignallingConfig {
    fn default() -> Self {
        UsbSignallingConfig {
            dp: 0,
            dm: 1,
            signalling: "auto".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UsbSpeed {
    Full,
    Low,
}

impl UsbSpeed {
    fn bitrate(self) -> f64 {
        match self {
            UsbSpeed::Full => FS_BITRATE_HZ,
            UsbSpeed::Low => LS_BITRATE_HZ,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineState {
    J,
    K,
    Se0,
    Se1,
}

impl LineState {
    #[inline]
    fn from_pins(dp: bool, dm: bool, speed: UsbSpeed) -> Self {
        match (dp, dm) {
            (false, false) => LineState::Se0,
            (true, true) => LineState::Se1,
            (true, false) => match speed {
                UsbSpeed::Full => LineState::J,
                UsbSpeed::Low => LineState::K,
            },
            (false, true) => match speed {
                UsbSpeed::Full => LineState::K,
                UsbSpeed::Low => LineState::J,
            },
        }
    }

    #[inline]
    fn is_diff(self) -> bool {
        matches!(self, LineState::J | LineState::K)
    }

    #[inline]
    fn as_str(self) -> &'static str {
        match self {
            LineState::J => "J",
            LineState::K => "K",
            LineState::Se0 => "SE0",
            LineState::Se1 => "SE1",
        }
    }
}

#[inline]
fn read_state(s: &Snapshot, dp_m: u64, dm_m: u64, speed: UsbSpeed, idx: u64) -> LineState {
    let v = s.get(idx);
    LineState::from_pins((v & dp_m) != 0, (v & dm_m) != 0, speed)
}

/// Resolve `"full-speed"`, `"low-speed"`, or `"auto"` speed from the capture.
fn resolve_speed(c: &UsbSignallingConfig, s: &Snapshot, dp_m: u64, dm_m: u64) -> UsbSpeed {
    match c.signalling.trim().to_ascii_lowercase().as_str() {
        "full-speed" | "full_speed" | "fullspeed" | "fs" => return UsbSpeed::Full,
        "low-speed" | "low_speed" | "lowspeed" | "ls" => return UsbSpeed::Low,
        _ => {}
    }

    // Auto-detect from USB 2.0 §7.1.1 idle polarity (FS pulls D+ high, LS pulls D- high)
    // and minimum differential bit duration.
    let mask = dp_m | dm_m;
    let mut pos = 0u64;
    let mut dp_hi_samples = 0u64;
    let mut dm_hi_samples = 0u64;
    let mut min_diff_pulse = u64::MAX;
    let mut prev_v = s.get(0);
    let mut edges = 0u32;

    while let Some(e) = s.next_change(mask, pos) {
        let dur = e.saturating_sub(pos);
        let dp = (prev_v & dp_m) != 0;
        let dm = (prev_v & dm_m) != 0;
        if dp && !dm {
            dp_hi_samples = dp_hi_samples.saturating_add(dur);
            if dur >= 2 {
                min_diff_pulse = min_diff_pulse.min(dur);
            }
        } else if !dp && dm {
            dm_hi_samples = dm_hi_samples.saturating_add(dur);
            if dur >= 2 {
                min_diff_pulse = min_diff_pulse.min(dur);
            }
        }
        prev_v = s.get(e);
        pos = e;
        edges += 1;
        if edges >= 2000 {
            break;
        }
    }
    // Include trailing idle run if few edges occurred.
    let tail = s.len.saturating_sub(pos);
    let dp = (prev_v & dp_m) != 0;
    let dm = (prev_v & dm_m) != 0;
    if dp && !dm {
        dp_hi_samples = dp_hi_samples.saturating_add(tail);
    } else if !dp && dm {
        dm_hi_samples = dm_hi_samples.saturating_add(tail);
    }

    if dp_hi_samples > dm_hi_samples {
        UsbSpeed::Full
    } else if dm_hi_samples > dp_hi_samples {
        UsbSpeed::Low
    } else if min_diff_pulse < u64::MAX && s.meta.samplerate > 0 {
        let pulse_ns = (min_diff_pulse as f64) * 1e9 / (s.meta.samplerate as f64);
        if pulse_ns < 250.0 {
            UsbSpeed::Full
        } else {
            UsbSpeed::Low
        }
    } else {
        UsbSpeed::Full
    }
}

/// Find the first sample `> start` where the line leaves `target`, or `s.len`.
fn end_of_state(
    s: &Snapshot,
    mask: u64,
    dp_m: u64,
    dm_m: u64,
    speed: UsbSpeed,
    start: u64,
    target: LineState,
) -> u64 {
    let mut p = start;
    while let Some(e) = s.next_change(mask, p) {
        if read_state(s, dp_m, dm_m, speed, e) != target {
            return e;
        }
        p = e;
    }
    s.len
}

#[allow(dead_code)]
pub fn decode(c: &UsbSignallingConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    decode_with_frames(c, s, cancel, out, &mut |_| {});
}

pub fn decode_with_frames(
    c: &UsbSignallingConfig,
    s: &Snapshot,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
    fout: &mut dyn FnMut(ProtocolFrame),
) {
    if s.len < 2 || s.meta.samplerate == 0 {
        return;
    }
    let dp_m = channel_mask(c.dp);
    let dm_m = channel_mask(c.dm);
    let mask = dp_m | dm_m;

    let speed = resolve_speed(c, s, dp_m, dm_m);
    let bit_width = s.meta.samplerate as f64 / speed.bitrate();
    if !bit_width.is_finite() || bit_width < 1.5 {
        return;
    }

    // USB 2.0 §7.1.7.5: Reset >= 2.5 µs SE0 (strictly longer than 2-bit EOP).
    let reset_min_samples = ((s.meta.samplerate as f64) * RESET_MIN_SECS)
        .max(bit_width * 3.5)
        .ceil() as u64;
    // Allow 1-2 samples of D+/D- skew during differential transitions.
    let skew_tol = (bit_width * 0.35).floor().max(1.0) as u64;

    let mut pos = 0u64;
    let mut prev_stable = read_state(s, dp_m, dm_m, speed, 0);
    let mut guard = 0u32;

    // Handle a capture starting in a sustained Bus Reset (SE0).
    if prev_stable == LineState::Se0 {
        let se0_end = end_of_state(s, mask, dp_m, dm_m, speed, 0, LineState::Se0);
        if se0_end >= reset_min_samples {
            out(Annotation {
                start: 0,
                end: se0_end,
                row: 2,
                class: class::WARN,
                text: "RESET".into(),
            });
            fout(ProtocolFrame {
                start: 0,
                end: se0_end,
                data: json!(["RESET", null]),
            });
        }
        if se0_end >= s.len {
            return;
        }
        pos = se0_end;
        prev_stable = read_state(s, dp_m, dm_m, speed, pos);
    }

    while let Some(e) = s.next_change(mask, pos) {
        guard += 1;
        if guard % 2048 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }

        let st = read_state(s, dp_m, dm_m, speed, e);

        // Check for J -> K Start-Of-Packet (including through <= skew_tol SE0/SE1 skew).
        let sop_start: Option<u64> = if prev_stable == LineState::J {
            if st == LineState::K {
                Some(e)
            } else if matches!(st, LineState::Se0 | LineState::Se1) {
                let next_e = end_of_state(s, mask, dp_m, dm_m, speed, e, st);
                if next_e < s.len
                    && next_e.saturating_sub(e) <= skew_tol
                    && read_state(s, dp_m, dm_m, speed, next_e) == LineState::K
                {
                    Some(e)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        if let Some(sop) = sop_start {
            // Emit SOP event.
            out(Annotation {
                start: sop,
                end: sop,
                row: 2,
                class: class::CONTROL,
                text: "SOP".into(),
            });
            fout(ProtocolFrame {
                start: sop,
                end: sop,
                data: json!(["SOP", null]),
            });

            // Decode packet bits via DPLL + NRZI + bit-unstuffing until EOP/RESET/SE1/EOF.
            let mut bit_start = sop as f64;
            let mut prev_sym = LineState::J;
            let mut ones_count: u8 = 0;

            loop {
                guard += 1;
                if guard % 2048 == 0 && cancel.load(Ordering::Relaxed) {
                    return;
                }

                let bit_s = bit_start.round() as u64;
                let mid = (bit_start + 0.5 * bit_width).round() as u64;
                if mid >= s.len {
                    pos = s.len.saturating_sub(1);
                    prev_stable = read_state(s, dp_m, dm_m, speed, pos);
                    break;
                }

                let sym = read_state(s, dp_m, dm_m, speed, mid);
                match sym {
                    LineState::Se0 => {
                        let se0_end = end_of_state(s, mask, dp_m, dm_m, speed, mid, LineState::Se0);
                        let se0_dur = se0_end.saturating_sub(bit_s);

                        if se0_dur >= reset_min_samples {
                            // Sustained SE0 -> Bus Reset.
                            out(Annotation {
                                start: bit_s,
                                end: se0_end,
                                row: 1,
                                class: class::WARN,
                                text: "SE0".into(),
                            });
                            out(Annotation {
                                start: bit_s,
                                end: se0_end,
                                row: 2,
                                class: class::WARN,
                                text: "RESET".into(),
                            });
                            fout(ProtocolFrame {
                                start: bit_s,
                                end: se0_end,
                                data: json!(["RESET", null]),
                            });
                            pos = se0_end.min(s.len.saturating_sub(1));
                            prev_stable = read_state(s, dp_m, dm_m, speed, pos);
                            break;
                        }

                        // Standard USB EOP: ~2 bit times of SE0 followed by 1 bit time of J.
                        let se0_cells = ((se0_dur as f64) / bit_width).round().clamp(1.0, 4.0) as u64;
                        let cell_step = (se0_dur as f64) / (se0_cells as f64);
                        for i in 0..se0_cells {
                            let cs = bit_s + (i as f64 * cell_step).round() as u64;
                            let ce = if i + 1 == se0_cells {
                                se0_end
                            } else {
                                bit_s + ((i + 1) as f64 * cell_step).round() as u64
                            };
                            out(Annotation {
                                start: cs,
                                end: ce,
                                row: 1,
                                class: class::CONTROL,
                                text: "SE0".into(),
                            });
                        }

                        let mut eop_end = ((se0_end as f64) + bit_width).round() as u64;
                        eop_end = eop_end.min(s.len);
                        if se0_end < s.len {
                            let post_st = read_state(s, dp_m, dm_m, speed, se0_end);
                            if post_st == LineState::J {
                                // Clamp trailing J symbol to any earlier transition.
                                if let Some(next_ch) = s.next_change(mask, se0_end) {
                                    if next_ch < eop_end {
                                        eop_end = next_ch;
                                    }
                                }
                                out(Annotation {
                                    start: se0_end,
                                    end: eop_end,
                                    row: 1,
                                    class: class::CONTROL,
                                    text: "J".into(),
                                });
                            } else {
                                eop_end = se0_end;
                            }
                        } else {
                            eop_end = se0_end;
                        }

                        out(Annotation {
                            start: bit_s,
                            end: eop_end,
                            row: 2,
                            class: class::CONTROL,
                            text: "EOP".into(),
                        });
                        fout(ProtocolFrame {
                            start: bit_s,
                            end: eop_end,
                            data: json!(["EOP", null]),
                        });

                        // Resume searching from se0_end so back-to-back packets are never missed.
                        if se0_end >= s.len {
                            return;
                        }
                        pos = se0_end;
                        prev_stable = read_state(s, dp_m, dm_m, speed, pos);
                        break;
                    }
                    LineState::Se1 => {
                        let bit_e = (bit_start + bit_width).round() as u64;
                        let bit_e = bit_e.min(s.len);
                        out(Annotation {
                            start: bit_s,
                            end: bit_e,
                            row: 1,
                            class: class::ERROR,
                            text: "SE1".into(),
                        });
                        fout(ProtocolFrame {
                            start: bit_s,
                            end: bit_e,
                            data: json!(["SE1", null]),
                        });
                        pos = bit_e.min(s.len.saturating_sub(1));
                        prev_stable = read_state(s, dp_m, dm_m, speed, pos);
                        break;
                    }
                    LineState::J | LineState::K => {
                        // DPLL clock recovery: resynchronize to any clean edge near the next bit boundary.
                        let expected_next = bit_start + bit_width;
                        let win_lo = (bit_start + 0.55 * bit_width).floor() as u64;
                        let win_hi = (bit_start + 1.45 * bit_width).ceil() as u64;
                        let mut next_bit_start = expected_next;

                        let mut search_from = mid;
                        while let Some(edge) = s.next_change(mask, search_from) {
                            if edge > win_hi {
                                break;
                            }
                            if edge < win_lo {
                                search_from = edge;
                                continue;
                            }
                            let est = read_state(s, dp_m, dm_m, speed, edge);
                            if est == sym {
                                search_from = edge;
                                continue;
                            }
                            if est.is_diff() {
                                // Clean J <-> K transition: lock phase directly to this edge.
                                next_bit_start = edge as f64;
                                break;
                            }
                            // SE0 or SE1 at the boundary: check whether it is brief skew or real SE0/SE1.
                            let after = end_of_state(s, mask, dp_m, dm_m, speed, edge, est);
                            let dur = after.saturating_sub(edge);
                            if dur <= skew_tol && after < s.len {
                                let settled = read_state(s, dp_m, dm_m, speed, after);
                                if settled == sym {
                                    // Glitch back to same state; keep scanning.
                                    search_from = after;
                                    continue;
                                } else if settled.is_diff() {
                                    // Differential transition with 1-sample skew: lock to midpoint of skew.
                                    next_bit_start = ((edge + after) as f64) * 0.5;
                                    break;
                                }
                            }
                            // Sustained SE0 (EOP/RESET) or SE1: lock next cell start to this edge.
                            next_bit_start = edge as f64;
                            break;
                        }

                        let bit_e = (next_bit_start.round() as u64).min(s.len);
                        out(Annotation {
                            start: bit_s,
                            end: bit_e,
                            row: 1,
                            class: class::CONTROL,
                            text: sym.as_str().into(),
                        });

                        // NRZI decoding: transition = 0, no transition = 1.
                        let is_one = sym == prev_sym;
                        prev_sym = sym;

                        if ones_count == 6 {
                            // USB 2.0 §7.1.9: after 6 consecutive '1' bits, a stuffed '0' is mandatory.
                            ones_count = 0;
                            if !is_one {
                                out(Annotation {
                                    start: bit_s,
                                    end: bit_e,
                                    row: 0,
                                    class: class::CONTROL,
                                    text: "Stuff bit: 0".into(),
                                });
                            } else {
                                out(Annotation {
                                    start: bit_s,
                                    end: bit_e,
                                    row: 0,
                                    class: class::ERROR,
                                    text: "STUFF BIT ERROR".into(),
                                });
                                fout(ProtocolFrame {
                                    start: bit_s,
                                    end: bit_e,
                                    data: json!(["STUFF BIT ERROR", null]),
                                });
                            }
                        } else {
                            if is_one {
                                ones_count += 1;
                            } else {
                                ones_count = 0;
                            }
                            let bit_str = if is_one { "1" } else { "0" };
                            out(Annotation {
                                start: bit_s,
                                end: bit_e,
                                row: 0,
                                class: class::DATA,
                                text: bit_str.into(),
                            });
                            fout(ProtocolFrame {
                                start: bit_s,
                                end: bit_e,
                                data: json!(["BIT", bit_str]),
                            });
                        }

                        bit_start = next_bit_start;
                    }
                }
            }
            continue;
        }

        // Non-SOP transitions while idle: Bus Reset, Low-Speed Keep-Alive, or state tracking.
        match st {
            LineState::Se0 => {
                let se0_end = end_of_state(s, mask, dp_m, dm_m, speed, e, LineState::Se0);
                let dur = se0_end.saturating_sub(e);
                if dur >= reset_min_samples {
                    out(Annotation {
                        start: e,
                        end: se0_end,
                        row: 1,
                        class: class::WARN,
                        text: "SE0".into(),
                    });
                    out(Annotation {
                        start: e,
                        end: se0_end,
                        row: 2,
                        class: class::WARN,
                        text: "RESET".into(),
                    });
                    fout(ProtocolFrame {
                        start: e,
                        end: se0_end,
                        data: json!(["RESET", null]),
                    });
                } else if speed == UsbSpeed::Low
                    && prev_stable == LineState::J
                    && dur >= (bit_width * 0.8) as u64
                    && dur <= (bit_width * 3.2) as u64
                {
                    // USB 2.0 §7.1.7.3: Low-speed EOP keep-alive strobe (2 LS bit times SE0 + J).
                    let ka_end = ((se0_end as f64) + bit_width).round() as u64;
                    let ka_end = ka_end.min(s.len);
                    out(Annotation {
                        start: e,
                        end: se0_end,
                        row: 1,
                        class: class::CONTROL,
                        text: "SE0".into(),
                    });
                    out(Annotation {
                        start: e,
                        end: ka_end,
                        row: 2,
                        class: class::CONTROL,
                        text: "KEEP-ALIVE".into(),
                    });
                    fout(ProtocolFrame {
                        start: e,
                        end: ka_end,
                        data: json!(["KEEP-ALIVE", null]),
                    });
                }
                if se0_end >= s.len {
                    return;
                }
                pos = se0_end;
                prev_stable = read_state(s, dp_m, dm_m, speed, pos);
            }
            LineState::Se1 => {
                let se1_end = end_of_state(s, mask, dp_m, dm_m, speed, e, LineState::Se1);
                if se1_end.saturating_sub(e) > skew_tol {
                    out(Annotation {
                        start: e,
                        end: se1_end,
                        row: 1,
                        class: class::ERROR,
                        text: "SE1".into(),
                    });
                    fout(ProtocolFrame {
                        start: e,
                        end: se1_end,
                        data: json!(["SE1", null]),
                    });
                }
                if se1_end >= s.len {
                    return;
                }
                pos = se1_end;
                prev_stable = read_state(s, dp_m, dm_m, speed, pos);
            }
            LineState::J | LineState::K => {
                pos = e;
                prev_stable = st;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use crate::capture::{Capture, Snapshot};

    /// Synthesize a clean USB LS/FS differential waveform (D+ = ch `dp`, D- = ch `dm`)
    /// with NRZI encoding, bit-stuffing, SOP, and EOP.
    pub struct UsbWaveBuilder {
        pub dp: u8,
        pub dm: u8,
        pub low_speed: bool,
        pub samplerate: u64,
        pub samples: Vec<u8>,
        frac_acc: f64,
        cur_is_j: bool,
    }

    impl UsbWaveBuilder {
        pub fn new(dp: u8, dm: u8, low_speed: bool, samplerate: u64) -> Self {
            let mut b = Self {
                dp,
                dm,
                low_speed,
                samplerate,
                samples: Vec::new(),
                frac_acc: 0.0,
                cur_is_j: true,
            };
            b.push_idle_bits(16);
            b
        }

        fn bit_width(&self) -> f64 {
            let bitrate = if self.low_speed { 1_500_000.0 } else { 12_000_000.0 };
            self.samplerate as f64 / bitrate
        }

        fn level_j(&self) -> u8 {
            if self.low_speed { 1 << self.dm } else { 1 << self.dp }
        }

        fn level_k(&self) -> u8 {
            if self.low_speed { 1 << self.dp } else { 1 << self.dm }
        }

        fn push_bits(&mut self, val: u8, nbits: f64) {
            let target = self.frac_acc + nbits * self.bit_width();
            let count = target.round() as usize;
            self.frac_acc = target - count as f64;
            self.samples.extend(std::iter::repeat(val).take(count));
        }

        pub fn push_idle_bits(&mut self, nbits: usize) {
            let j = self.level_j();
            self.cur_is_j = true;
            self.push_bits(j, nbits as f64);
        }

        pub fn push_reset_us(&mut self, us: f64) {
            let count = ((self.samplerate as f64) * us * 1e-6).ceil() as usize;
            self.samples.extend(std::iter::repeat(0u8).take(count));
            self.cur_is_j = true;
            self.push_idle_bits(10);
        }

        pub fn push_keep_alive(&mut self) {
            self.push_bits(0u8, 2.0);
            let j = self.level_j();
            self.push_bits(j, 4.0);
            self.cur_is_j = true;
        }

        /// Encode a raw USB packet (SYNC `00000001` + `payload_bits` LSB-first) with NRZI + bit stuffing + EOP.
        pub fn push_packet_bits(&mut self, payload_bits: &[u8], inject_stuff_error: bool) {
            let mut all_bits = Vec::with_capacity(8 + payload_bits.len());
            all_bits.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]); // SYNC
            all_bits.extend_from_slice(payload_bits);

            self.cur_is_j = true;
            let mut ones = 0u8;
            for &b in &all_bits {
                if b == 0 {
                    self.cur_is_j = !self.cur_is_j;
                    ones = 0;
                } else {
                    ones += 1;
                }
                let lvl = if self.cur_is_j { self.level_j() } else { self.level_k() };
                self.push_bits(lvl, 1.0);
                if ones == 6 {
                    ones = 0;
                    if !inject_stuff_error {
                        self.cur_is_j = !self.cur_is_j;
                    }
                    let slvl = if self.cur_is_j { self.level_j() } else { self.level_k() };
                    self.push_bits(slvl, 1.0);
                }
            }
            // EOP: 2 bits SE0 + 1 bit J + inter-packet idle
            self.push_bits(0u8, 2.0);
            let j = self.level_j();
            self.push_bits(j, 4.0);
            self.cur_is_j = true;
        }

        pub fn push_token(&mut self, pid_lo: u8, val11: u16) {
            let mut bits = Vec::new();
            let pid_byte = (pid_lo & 0x0F) | (((!pid_lo) & 0x0F) << 4);
            for i in 0..8 {
                bits.push((pid_byte >> i) & 1);
            }
            for i in 0..11 {
                bits.push(((val11 >> i) & 1) as u8);
            }
            let crc = crate::decoders::usb_packet::usb_crc5(val11);
            for i in 0..5 {
                bits.push((crc >> i) & 1);
            }
            self.push_packet_bits(&bits, false);
        }

        pub fn push_data(&mut self, pid_lo: u8, data: &[u8]) {
            let mut bits = Vec::new();
            let pid_byte = (pid_lo & 0x0F) | (((!pid_lo) & 0x0F) << 4);
            for i in 0..8 {
                bits.push((pid_byte >> i) & 1);
            }
            for &byte in data {
                for i in 0..8 {
                    bits.push((byte >> i) & 1);
                }
            }
            let crc = crate::decoders::usb_packet::usb_crc16(data);
            for i in 0..16 {
                bits.push(((crc >> i) & 1) as u8);
            }
            self.push_packet_bits(&bits, false);
        }

        pub fn push_handshake(&mut self, pid_lo: u8) {
            let mut bits = Vec::new();
            let pid_byte = (pid_lo & 0x0F) | (((!pid_lo) & 0x0F) << 4);
            for i in 0..8 {
                bits.push((pid_byte >> i) & 1);
            }
            self.push_packet_bits(&bits, false);
        }

        pub fn snapshot(&self) -> Snapshot {
            let cap = Capture::new(self.samplerate, 8);
            cap.append(&self.samples);
            cap.snapshot()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_helpers::UsbWaveBuilder;
    use super::*;
    use crate::decoders::DecoderConfig;

    #[test]
    fn decodes_full_speed_sop_nrzi_bit_stuffing_eop_and_reset() {
        // Full-speed at 100 MHz (8.333 samples/bit)
        let mut w = UsbWaveBuilder::new(1, 0, false, 100_000_000);
        // 0xFF data forces bit stuffing (6 consecutive 1s -> stuff 0)
        w.push_data(0x3, &[0xFF, 0x00]);
        w.push_reset_us(4.0);
        let snap = w.snapshot();

        let cfg = DecoderConfig::UsbSignalling(UsbSignallingConfig {
            dp: 1,
            dm: 0,
            signalling: "auto".into(),
        });
        assert_eq!(cfg.output_protocol(), Some("usb_signalling"));
        let cancel = AtomicBool::new(false);
        let (rows, frames) = cfg.decode_with_frames(&snap, &cancel);

        assert!(rows[2].iter().any(|a| a.text == "SOP"), "missing SOP: {:?}", rows[2]);
        assert!(rows[2].iter().any(|a| a.text == "EOP"), "missing EOP: {:?}", rows[2]);
        assert!(rows[2].iter().any(|a| a.text == "RESET"), "missing RESET: {:?}", rows[2]);
        assert!(
            rows[0].iter().any(|a| a.text == "Stuff bit: 0"),
            "expected stuffed 0 bit on 0xFF payload: {:?}",
            rows[0]
        );

        let tags: Vec<&str> = frames
            .iter()
            .filter_map(|f| f.data.get(0).and_then(|v| v.as_str()))
            .collect();
        assert_eq!(tags.first().copied(), Some("SOP"));
        assert!(tags.contains(&"EOP"));
        assert!(tags.contains(&"RESET"));
        // SYNC(8) + PID(8) + 2 bytes(16) + CRC16(16) = 48 unstuffed BIT frames
        let bit_count = tags.iter().filter(|&&t| t == "BIT").count();
        assert_eq!(bit_count, 48);
    }

    #[test]
    fn detects_stuff_bit_error_and_low_speed_keep_alive() {
        let mut w = UsbWaveBuilder::new(0, 1, true, 24_000_000);
        w.push_keep_alive();
        // 7 consecutive 1s without stuffing -> STUFF BIT ERROR
        w.push_packet_bits(&[1, 1, 1, 1, 1, 1, 0, 0], true);
        let snap = w.snapshot();

        let cfg = DecoderConfig::UsbSignalling(UsbSignallingConfig {
            dp: 0,
            dm: 1,
            signalling: "low-speed".into(),
        });
        let cancel = AtomicBool::new(false);
        let (rows, frames) = cfg.decode_with_frames(&snap, &cancel);

        assert!(rows[2].iter().any(|a| a.text == "KEEP-ALIVE"), "missing KEEP-ALIVE: {:?}", rows[2]);
        assert!(
            rows[0].iter().any(|a| a.text == "STUFF BIT ERROR" && a.class == class::ERROR),
            "missing STUFF BIT ERROR: {:?}",
            rows[0]
        );
        assert!(frames.iter().any(|f| f.data.get(0).and_then(|v| v.as_str()) == Some("KEEP-ALIVE")));
        assert!(frames
            .iter()
            .any(|f| f.data.get(0).and_then(|v| v.as_str()) == Some("STUFF BIT ERROR")));
    }
}
