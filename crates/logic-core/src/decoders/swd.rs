//! Clean-room ARM ADIv5 Serial Wire Debug (SWD) protocol decoder.
//!
//! Implemented strictly from the public ARM Debug Interface v5 (ADIv5) wire
//! protocol specification:
//! - Line Reset (>= 50 consecutive SWCLK cycles with SWDIO = 1)
//! - JTAG-to-SWD (`0xE79E` LSB-first), SWD-to-JTAG (`0xE73C`), and
//!   SWD-to-Dormant (`0xE3BC`) switching sequences
//! - 8-bit LSB-first packet request (`Start=1`, `APnDP`, `RnW`, `A[2:3]`,
//!   even `Parity`, `Stop=0`, `Park=1`)
//! - Configurable turnaround (`Trn`, default 1 cycle), 3-bit LSB-first ACK
//!   (`OK=0b001`, `WAIT=0b010`, `FAULT=0b100`, `NO REPLY=0b111`)
//! - 32-bit LSB-first `WDATA`/`RDATA` with even parity check and dynamic
//!   `CTRL/STAT.ORUNDETECT` & `SELECT` DP/AP bank tracking
//! - Standard ADIv5 DP and MEM-AP register naming (`IDCODE`, `ABORT`,
//!   `CTRL/STAT`, `WCR`, `RESEND`, `SELECT`, `RDBUFF`, `TARGETSEL`, `CSW`,
//!   `TAR`, `DRW`, `BD0`–`BD3`, `CFG`, `BASE`, `IDR`).

use super::{bit, class, fmt_value, Annotation, Format, ProtocolFrame};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

/// JTAG-to-SWD 16-bit switching sequence, LSB-first (`0x79E7` MSB-first).
pub const SEQ_JTAG_TO_SWD: u16 = 0xE79E;
/// SWD-to-JTAG 16-bit switching sequence, LSB-first (`0x3CE7` MSB-first).
pub const SEQ_SWD_TO_JTAG: u16 = 0xE73C;
/// SWD-to-Dormant 16-bit switching sequence, LSB-first (`0x3DC7` MSB-first).
pub const SEQ_SWD_TO_DORMANT: u16 = 0xE3BC;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SwdConfig {
    pub swclk: u8,
    pub swdio: u8,
    /// Turnaround period in SWCLK cycles (1..=4, ADIv5 default = 1).
    pub turnaround: u8,
    pub format: Format,
}

impl Default for SwdConfig {
    fn default() -> Self {
        SwdConfig {
            swclk: 0,
            swdio: 1,
            turnaround: 1,
            format: Format::Hex,
        }
    }
}

#[derive(Clone, Copy)]
struct SwdCycle {
    rise: u64,
    bit: bool,
}

fn dp_reg_name(addr: u8, rnw: bool, ctrlsel: bool) -> &'static str {
    match (addr, rnw, ctrlsel) {
        (0x0, true, _) => "IDCODE",
        (0x0, false, _) => "ABORT",
        (0x4, _, false) => "CTRL/STAT",
        (0x4, _, true) => "WCR",
        (0x8, true, _) => "RESEND",
        (0x8, false, _) => "SELECT",
        (0xC, true, _) => "RDBUFF",
        (0xC, false, _) => "TARGETSEL",
        _ => "DP?",
    }
}

fn ap_reg_name(full_offset: u8) -> Option<&'static str> {
    match full_offset {
        0x00 => Some("CSW"),
        0x04 => Some("TAR"),
        0x0C => Some("DRW"),
        0x10 => Some("BD0"),
        0x14 => Some("BD1"),
        0x18 => Some("BD2"),
        0x1C => Some("BD3"),
        0xF4 => Some("CFG"),
        0xF8 => Some("BASE"),
        0xFC => Some("IDR"),
        _ => None,
    }
}

fn swd_reg_display(apndp: bool, rnw: bool, addr_off: u8, apbanksel: u8, ctrlsel: bool, select_seen: bool) -> String {
    if !apndp {
        dp_reg_name(addr_off, rnw, ctrlsel).to_string()
    } else if select_seen {
        let full = (apbanksel << 4) | (addr_off & 0x0C);
        match ap_reg_name(full) {
            Some(name) => name.to_string(),
            None => format!("0x{full:02X}"),
        }
    } else {
        match ap_reg_name(addr_off) {
            Some(name) => name.to_string(),
            None => format!("0x{addr_off:02X}"),
        }
    }
}

fn even_parity_u32(v: u32) -> bool {
    (v.count_ones() & 1) != 0
}

fn cycle_end(cycles: &[SwdCycle], idx: usize, snap_len: u64, default_period: u64) -> u64 {
    let cur = cycles[idx].rise;
    let period = if idx > 0 {
        let prev_p = cur.saturating_sub(cycles[idx - 1].rise).max(1);
        if idx + 1 < cycles.len() {
            let next_p = cycles[idx + 1].rise.saturating_sub(cur).max(1);
            next_p.min(prev_p.saturating_mul(2))
        } else {
            prev_p
        }
    } else if idx + 1 < cycles.len() {
        cycles[idx + 1].rise.saturating_sub(cur).max(1)
    } else {
        default_period
    };
    cur.saturating_add(period).min(snap_len)
}

fn span_range(cycles: &[SwdCycle], start_idx: usize, end_idx_excl: usize, snap_len: u64, default_period: u64) -> (u64, u64) {
    let s = cycles[start_idx].rise;
    let last = end_idx_excl.saturating_sub(1).max(start_idx);
    let e = cycle_end(cycles, last, snap_len, default_period);
    (s, e.max(s.saturating_add(1).min(snap_len)))
}

pub fn decode_with_frames(
    c: &SwdConfig,
    s: &Snapshot,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
    fout: &mut dyn FnMut(ProtocolFrame),
) {
    if s.len < 2 {
        return;
    }
    let clk_m = channel_mask(c.swclk);
    let trn_cycles = c.turnaround.clamp(1, 4) as usize;

    // Collect all rising edges of SWCLK.
    // Per ARM ADIv5 Section B4.2.2:
    // - Host updates SWDIO while SWCLK is low (on falling edge); Target latches on rising edge.
    // - Target updates SWDIO on rising edge; Host latches on the next rising edge (or falling edge).
    // Sampling SWDIO immediately prior to each SWCLK rising edge (`e - 1`) captures both
    // Host->Target and Target->Host bits cleanly without clock-to-Q race at the rising edge.
    let init_clk_high = bit(s, c.swclk, 0);
    let init_dio_high = bit(s, c.swdio, 0);
    let initial_reset_bonus: usize = usize::from(init_clk_high && init_dio_high);

    let mut cycles: Vec<SwdCycle> = Vec::new();
    let mut prev_clk = init_clk_high;
    let mut pos = 0u64;
    let mut guard = 0u32;

    while let Some(e) = s.next_change(clk_m, pos) {
        guard += 1;
        if guard % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        pos = e;
        let cur_clk = bit(s, c.swclk, e);
        if !prev_clk && cur_clk {
            let sample_pos = e.saturating_sub(1);
            let dio = bit(s, c.swdio, sample_pos);
            cycles.push(SwdCycle { rise: e, bit: dio });
        }
        prev_clk = cur_clk;
    }

    if cycles.is_empty() {
        return;
    }

    let default_period = if cycles.len() >= 2 {
        cycles[1].rise.saturating_sub(cycles[0].rise).max(1)
    } else {
        1
    };

    let n = cycles.len();
    let mut i = 0usize;
    let mut resync = false;
    let mut resync_zeros = 0usize;

    // Tracked DP state (per ADIv5 SELECT & CTRL/STAT registers).
    let mut select_seen = false;
    let mut select_apbanksel: u8 = 0;
    let mut select_ctrlsel = false;
    let mut orundetect = false;

    let mut pkt_guard = 0u32;

    while i < n {
        pkt_guard += 1;
        if pkt_guard % 1024 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }

        // Idle cycle (SWDIO = 0); in resync mode require a sustained idle run (>= 8 zeros)
        // before re-arming error reporting so dummy WDATA bits after NO REPLY do not spam errors.
        if !cycles[i].bit {
            if resync {
                resync_zeros += 1;
                if resync_zeros >= 8 {
                    resync = false;
                    resync_zeros = 0;
                }
            }
            i += 1;
            continue;
        }
        resync_zeros = 0;

        // Check for Line Reset: >= 50 consecutive SWCLK cycles with SWDIO = 1.
        // Account for captures triggered mid-first-high-clock of an initial line reset.
        let mut ones_end = i;
        while ones_end < n && cycles[ones_end].bit {
            ones_end += 1;
        }
        let ones_len = ones_end - i;
        let effective_ones = ones_len + if i == 0 { initial_reset_bonus } else { 0 };
        if effective_ones >= 50 {
            let (rs, re) = span_range(&cycles, i, ones_end, s.len, default_period);
            let start = if i == 0 && initial_reset_bonus > 0 { 0 } else { rs };
            let txt = format!("Line Reset ({effective_ones} bits)");
            out(Annotation { start, end: re, row: 0, class: class::CONTROL, text: txt.clone() });
            out(Annotation { start, end: re, row: 1, class: class::CONTROL, text: txt });
            fout(ProtocolFrame { start, end: re, data: json!(["RESET", effective_ones]) });
            i = ones_end;
            resync = false;

            // Immediately after a Line Reset, check for 16-bit LSB-first switching sequence.
            if i + 16 <= n {
                let mut seq = 0u16;
                for k in 0..16 {
                    if cycles[i + k].bit {
                        seq |= 1u16 << k;
                    }
                }
                let sw_name = match seq {
                    SEQ_JTAG_TO_SWD => Some("JTAG→SWD"),
                    SEQ_SWD_TO_JTAG => Some("SWD→JTAG"),
                    SEQ_SWD_TO_DORMANT => Some("SWD→Dormant"),
                    _ => None,
                };
                if let Some(name) = sw_name {
                    let (ss, se) = span_range(&cycles, i, i + 16, s.len, default_period);
                    let label = format!("{name} (0x{seq:04X})");
                    out(Annotation { start: ss, end: se, row: 0, class: class::CONTROL, text: label.clone() });
                    out(Annotation { start: ss, end: se, row: 1, class: class::CONTROL, text: label });
                    fout(ProtocolFrame { start: ss, end: se, data: json!(["SWITCH", name, seq]) });
                    i += 16;
                }
            }
            continue;
        }

        // If waiting for resync after NO REPLY or invalid framing, scan forward silently
        // until a Line Reset (>= 50 ones), a sustained idle run, or a valid 8-bit SWD Request.
        if resync {
            let is_valid_req = |cand: usize| -> bool {
                if cand + 8 > n || !cycles[cand].bit {
                    return false;
                }
                let apndp = cycles[cand + 1].bit;
                let rnw = cycles[cand + 2].bit;
                let a2 = cycles[cand + 3].bit;
                let a3 = cycles[cand + 4].bit;
                let req_par = cycles[cand + 5].bit;
                let stop = cycles[cand + 6].bit;
                let park = cycles[cand + 7].bit;
                !stop && park && req_par == (apndp ^ rnw ^ a2 ^ a3)
            };
            if is_valid_req(i) {
                resync = false;
                continue;
            }
            if ones_end >= 1 && ones_end - 1 > i && is_valid_req(ones_end - 1) {
                resync = false;
                i = ones_end - 1;
                continue;
            }
            i = ones_end;
            continue;
        }

        // Candidate 8-bit SWD packet request starting at cycles[i] (Start = 1).
        if i + 8 > n {
            break;
        }
        let apndp = cycles[i + 1].bit;
        let rnw = cycles[i + 2].bit;
        let a2 = cycles[i + 3].bit;
        let a3 = cycles[i + 4].bit;
        let req_par = cycles[i + 5].bit;
        let stop = cycles[i + 6].bit;
        let park = cycles[i + 7].bit;
        let calc_par = apndp ^ rnw ^ a2 ^ a3;

        if stop || !park || req_par != calc_par {
            let (es, ee) = span_range(&cycles, i, i + 8, s.len, default_period);
            let msg = if stop {
                "Request Stop bit error (expected 0)"
            } else if !park {
                "Request Park bit error (expected 1)"
            } else {
                "Request parity error"
            };
            out(Annotation { start: es, end: ee, row: 0, class: class::ERROR, text: msg.into() });
            out(Annotation { start: es, end: ee, row: 2, class: class::ERROR, text: msg.into() });
            resync = true;
            i += 8;
            continue;
        }

        let addr_off = ((u8::from(a3) << 1) | u8::from(a2)) << 2;
        let reg_name = swd_reg_display(apndp, rnw, addr_off, select_apbanksel, select_ctrlsel, select_seen);
        let target_str = if apndp { "AP" } else { "DP" };
        let op_str = if rnw { "RD" } else { "WR" };

        // Emit Request field annotations on Row 1.
        let (f_s, f_e) = span_range(&cycles, i, i + 1, s.len, default_period);
        out(Annotation { start: f_s, end: f_e, row: 1, class: class::CONTROL, text: "Start".into() });
        let (f_s, f_e) = span_range(&cycles, i + 1, i + 2, s.len, default_period);
        out(Annotation { start: f_s, end: f_e, row: 1, class: class::ADDRESS, text: target_str.into() });
        let (f_s, f_e) = span_range(&cycles, i + 2, i + 3, s.len, default_period);
        out(Annotation { start: f_s, end: f_e, row: 1, class: class::CONTROL, text: op_str.into() });
        let (f_s, f_e) = span_range(&cycles, i + 3, i + 5, s.len, default_period);
        out(Annotation {
            start: f_s,
            end: f_e,
            row: 1,
            class: class::ADDRESS,
            text: format!("0x{addr_off:X} ({reg_name})"),
        });
        let (f_s, f_e) = span_range(&cycles, i + 5, i + 6, s.len, default_period);
        out(Annotation {
            start: f_s,
            end: f_e,
            row: 1,
            class: class::ACK,
            text: format!("Par {}", u8::from(req_par)),
        });
        let (f_s, f_e) = span_range(&cycles, i + 6, i + 7, s.len, default_period);
        out(Annotation { start: f_s, end: f_e, row: 1, class: class::CONTROL, text: "Stop".into() });
        let (f_s, f_e) = span_range(&cycles, i + 7, i + 8, s.len, default_period);
        out(Annotation { start: f_s, end: f_e, row: 1, class: class::CONTROL, text: "Park".into() });

        let pkt_start_idx = i;
        let mut cur = i + 8;

        // Turnaround (Host -> Target).
        if cur + trn_cycles + 3 > n {
            let (ps, pe) = span_range(&cycles, pkt_start_idx, n, s.len, default_period);
            out(Annotation {
                start: ps,
                end: pe,
                row: 0,
                class: class::WARN,
                text: format!("{target_str} {op_str} {reg_name} [TRUNCATED]"),
            });
            break;
        }
        let (ts, te) = span_range(&cycles, cur, cur + trn_cycles, s.len, default_period);
        out(Annotation { start: ts, end: te, row: 1, class: class::CONTROL, text: "Trn".into() });
        cur += trn_cycles;

        // 3-bit ACK (LSB-first).
        let ack = u8::from(cycles[cur].bit)
            | (u8::from(cycles[cur + 1].bit) << 1)
            | (u8::from(cycles[cur + 2].bit) << 2);
        let (as_, ae) = span_range(&cycles, cur, cur + 3, s.len, default_period);
        let (ack_label, ack_class) = match ack {
            0b001 => ("OK", class::ACK),
            0b010 => ("WAIT", class::WARN),
            0b100 => ("FAULT", class::ERROR),
            0b111 => ("NO REPLY", class::ERROR),
            _ => ("ERR", class::ERROR),
        };
        let ack_field_text = if ack_label == "ERR" {
            format!("ACK ERR (0b{ack:03b})")
        } else {
            format!("ACK {ack_label}")
        };
        out(Annotation { start: as_, end: ae, row: 1, class: ack_class, text: ack_field_text.clone() });
        if ack != 0b001 {
            out(Annotation { start: as_, end: ae, row: 2, class: ack_class, text: ack_field_text });
        }
        cur += 3;

        // Data phase: present on ACK == OK, and also on WAIT/FAULT when CTRL/STAT.ORUNDETECT == 1.
        let has_data_phase = ack == 0b001 || (orundetect && (ack == 0b010 || ack == 0b100));
        let mut data_val: Option<u32> = None;
        let mut data_par_ok: Option<bool> = None;

        if has_data_phase {
            if rnw {
                // Read: Target continues driving -> 32-bit RDATA + 1-bit Parity + Trn.
                if cur + 33 <= n {
                    let mut val = 0u32;
                    for k in 0..32 {
                        if cycles[cur + k].bit {
                            val |= 1u32 << k;
                        }
                    }
                    let dpar = cycles[cur + 32].bit;
                    let exp_par = even_parity_u32(val);
                    let pok = dpar == exp_par;
                    let (ds, de) = span_range(&cycles, cur, cur + 32, s.len, default_period);
                    let val_str = fmt_value(val, 32, c.format);
                    out(Annotation {
                        start: ds,
                        end: de,
                        row: 1,
                        class: if ack == 0b001 && pok { class::DATA } else { class::WARN },
                        text: format!("RDATA {val_str}"),
                    });
                    let (ps, pe) = span_range(&cycles, cur + 32, cur + 33, s.len, default_period);
                    out(Annotation {
                        start: ps,
                        end: pe,
                        row: 1,
                        class: if pok || ack != 0b001 { class::ACK } else { class::ERROR },
                        text: if pok { format!("Par {}", u8::from(dpar)) } else { "Par ERR".into() },
                    });
                    if ack == 0b001 && !pok {
                        out(Annotation {
                            start: ps,
                            end: pe,
                            row: 2,
                            class: class::ERROR,
                            text: format!("Data parity error (got {}, expected {})", u8::from(dpar), u8::from(exp_par)),
                        });
                    }
                    data_val = Some(val);
                    data_par_ok = Some(pok);
                    cur += 33;

                    // Trailing Turnaround (Target -> Host).
                    if cur + trn_cycles <= n {
                        let (t2s, t2e) = span_range(&cycles, cur, cur + trn_cycles, s.len, default_period);
                        out(Annotation { start: t2s, end: t2e, row: 1, class: class::CONTROL, text: "Trn".into() });
                        cur += trn_cycles;
                    }
                }
            } else {
                // Write: Trn (Target -> Host) + 32-bit WDATA + 1-bit Parity.
                if cur + trn_cycles + 33 <= n {
                    let (t2s, t2e) = span_range(&cycles, cur, cur + trn_cycles, s.len, default_period);
                    out(Annotation { start: t2s, end: t2e, row: 1, class: class::CONTROL, text: "Trn".into() });
                    cur += trn_cycles;

                    let mut val = 0u32;
                    for k in 0..32 {
                        if cycles[cur + k].bit {
                            val |= 1u32 << k;
                        }
                    }
                    let dpar = cycles[cur + 32].bit;
                    let exp_par = even_parity_u32(val);
                    let pok = dpar == exp_par;
                    let (ds, de) = span_range(&cycles, cur, cur + 32, s.len, default_period);
                    let val_str = fmt_value(val, 32, c.format);
                    out(Annotation {
                        start: ds,
                        end: de,
                        row: 1,
                        class: if ack == 0b001 && pok { class::DATA } else { class::WARN },
                        text: format!("WDATA {val_str}"),
                    });
                    let (ps, pe) = span_range(&cycles, cur + 32, cur + 33, s.len, default_period);
                    out(Annotation {
                        start: ps,
                        end: pe,
                        row: 1,
                        class: if pok || ack != 0b001 { class::ACK } else { class::ERROR },
                        text: if pok { format!("Par {}", u8::from(dpar)) } else { "Par ERR".into() },
                    });
                    if ack == 0b001 && !pok {
                        out(Annotation {
                            start: ps,
                            end: pe,
                            row: 2,
                            class: class::ERROR,
                            text: format!("Data parity error (got {}, expected {})", u8::from(dpar), u8::from(exp_par)),
                        });
                    }
                    data_val = Some(val);
                    data_par_ok = Some(pok);
                    cur += 33;

                    // Update tracked DP SELECT and CTRL/STAT.ORUNDETECT on successful writes.
                    if ack == 0b001 && pok && !apndp {
                        if addr_off == 0x8 {
                            select_seen = true;
                            select_apbanksel = ((val >> 4) & 0x0F) as u8;
                            select_ctrlsel = (val & 1) != 0;
                        } else if addr_off == 0x4 && !select_ctrlsel {
                            orundetect = (val & 1) != 0;
                        }
                    }
                }
            }
        } else if ack == 0b010 || ack == 0b100 {
            // WAIT or FAULT with ORUNDETECT=0: single turnaround back to Host, no data phase.
            if cur + trn_cycles <= n {
                let (t2s, t2e) = span_range(&cycles, cur, cur + trn_cycles, s.len, default_period);
                out(Annotation { start: t2s, end: t2e, row: 1, class: class::CONTROL, text: "Trn".into() });
                cur += trn_cycles;
            }
        } else {
            // NO REPLY (0b111) or invalid ACK: enter resync until idle 0 or Line Reset.
            resync = true;
        }

        // Emit transaction summary on Row 0 and structured ProtocolFrame.
        let (pkt_s, pkt_e) = span_range(&cycles, pkt_start_idx, cur, s.len, default_period);
        let summary = match (ack, data_val, data_par_ok) {
            (0b001, Some(val), Some(true)) => {
                format!("{target_str} {op_str} {reg_name} = {}", fmt_value(val, 32, c.format))
            }
            (0b001, Some(val), Some(false)) => {
                format!("{target_str} {op_str} {reg_name} = {} [PAR ERR]", fmt_value(val, 32, c.format))
            }
            (_, Some(val), _) => {
                format!("{target_str} {op_str} {reg_name} = {} [{ack_label}]", fmt_value(val, 32, c.format))
            }
            (_, None, _) => format!("{target_str} {op_str} {reg_name} [{ack_label}]"),
        };
        let pkt_class = match (ack, data_par_ok) {
            (0b001, Some(true)) => class::DATA,
            (0b001, Some(false)) => class::ERROR,
            (0b010, _) => class::WARN,
            _ => class::ERROR,
        };
        out(Annotation { start: pkt_s, end: pkt_e, row: 0, class: pkt_class, text: summary });
        fout(ProtocolFrame {
            start: pkt_s,
            end: pkt_e,
            data: json!([
                "PACKET",
                {
                    "target": target_str,
                    "op": op_str,
                    "addr": addr_off,
                    "reg": reg_name,
                    "ack": ack_label,
                    "data": data_val,
                    "parityOk": data_par_ok,
                }
            ]),
        });

        i = cur;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Capture;

    struct SwdBuilder {
        buf: Vec<u8>,
        sp_half: usize,
    }

    impl SwdBuilder {
        fn new(sp_half: usize) -> Self {
            Self { buf: Vec::new(), sp_half }
        }

        /// Clock one bit on SWDIO (ch1) with SWCLK (ch0).
        /// Host sets SWDIO while SWCLK is low; SWCLK rises then falls.
        fn bit(&mut self, dio: bool) {
            let d = if dio { 2u8 } else { 0u8 };
            self.buf.extend(std::iter::repeat(d).take(self.sp_half));
            self.buf.extend(std::iter::repeat(d | 1u8).take(self.sp_half));
        }

        fn bits_lsb(&mut self, val: u32, count: usize) {
            for k in 0..count {
                self.bit(((val >> k) & 1) != 0);
            }
        }

        fn line_reset(&mut self, n: usize) {
            for _ in 0..n {
                self.bit(true);
            }
        }

        fn idle(&mut self, n: usize) {
            for _ in 0..n {
                self.bit(false);
            }
        }

        fn request(&mut self, apndp: bool, rnw: bool, addr: u8, bad_parity: bool) {
            let a2 = ((addr >> 2) & 1) != 0;
            let a3 = ((addr >> 3) & 1) != 0;
            let par = (apndp ^ rnw ^ a2 ^ a3) ^ bad_parity;
            self.bit(true); // Start
            self.bit(apndp);
            self.bit(rnw);
            self.bit(a2);
            self.bit(a3);
            self.bit(par);
            self.bit(false); // Stop
            self.bit(true); // Park
        }

        fn read_pkt(&mut self, apndp: bool, addr: u8, ack: u8, data: Option<u32>, bad_dpar: bool) {
            self.request(apndp, true, addr, false);
            self.bit(true); // Trn
            self.bits_lsb(ack as u32, 3);
            if let Some(d) = data {
                self.bits_lsb(d, 32);
                self.bit(even_parity_u32(d) ^ bad_dpar);
                self.bit(true); // Trn
            } else if ack == 0b010 || ack == 0b100 {
                self.bit(true); // Trn
            }
        }

        fn write_pkt(&mut self, apndp: bool, addr: u8, ack: u8, data: Option<u32>, bad_dpar: bool) {
            self.request(apndp, false, addr, false);
            self.bit(true); // Trn
            self.bits_lsb(ack as u32, 3);
            if let Some(d) = data {
                self.bit(true); // Trn
                self.bits_lsb(d, 32);
                self.bit(even_parity_u32(d) ^ bad_dpar);
            } else if ack == 0b010 || ack == 0b100 {
                self.bit(true); // Trn
            }
        }

        fn into_snap(self) -> Snapshot {
            let cap = Capture::new(4_000_000, 2);
            cap.append(&self.buf);
            cap.snapshot()
        }
    }

    fn run_swd(snap: &Snapshot) -> (Vec<Vec<Annotation>>, Vec<ProtocolFrame>) {
        let cfg = SwdConfig::default();
        let cancel = AtomicBool::new(false);
        let mut rows = vec![Vec::new(); 3];
        let mut frames = Vec::new();
        decode_with_frames(
            &cfg,
            snap,
            &cancel,
            &mut |a| rows[a.row as usize].push(a),
            &mut |f| frames.push(f),
        );
        (rows, frames)
    }

    #[test]
    fn decodes_line_reset_switch_dp_and_ap_transactions() {
        let mut b = SwdBuilder::new(2);
        b.line_reset(50);
        b.bits_lsb(SEQ_JTAG_TO_SWD as u32, 16);
        b.line_reset(52);
        b.idle(2);
        // DP RD IDCODE -> 0x2BA01477
        b.read_pkt(false, 0x0, 0b001, Some(0x2BA0_1477), false);
        // DP WR ABORT -> 0x0000001E
        b.write_pkt(false, 0x0, 0b001, Some(0x0000_001E), false);
        // DP WR SELECT -> APBANKSEL = 0xF (0x000000F0)
        b.write_pkt(false, 0x8, 0b001, Some(0x0000_00F0), false);
        // AP RD IDR (0xFC) -> 0x04770021
        b.read_pkt(true, 0xC, 0b001, Some(0x0477_0021), false);
        // DP RD RDBUFF -> 0x04770021
        b.read_pkt(false, 0xC, 0b001, Some(0x0477_0021), false);
        b.idle(4);

        let (rows, frames) = run_swd(&b.into_snap());
        assert!(rows[2].is_empty(), "unexpected errors: {:?}", rows[2]);
        let texts: Vec<&str> = rows[0].iter().map(|a| a.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "Line Reset (50 bits)",
                "JTAG→SWD (0xE79E)",
                "Line Reset (52 bits)",
                "DP RD IDCODE = 0x2BA01477",
                "DP WR ABORT = 0x0000001E",
                "DP WR SELECT = 0x000000F0",
                "AP RD IDR = 0x04770021",
                "DP RD RDBUFF = 0x04770021",
            ]
        );
        assert_eq!(frames.len(), 8);
    }

    #[test]
    fn handles_wait_fault_overrun_parity_and_noreply_errors() {
        let mut b = SwdBuilder::new(2);
        b.idle(2);
        // Bad request parity
        b.request(false, true, 0x0, true);
        b.idle(4);
        // Read with bad data parity
        b.read_pkt(false, 0x0, 0b001, Some(0x0BB1_1477), true);
        // WAIT without overrun
        b.read_pkt(true, 0xC, 0b010, None, false);
        // Enable ORUNDETECT via DP WR CTRL/STAT = 0x50000001
        b.write_pkt(false, 0x4, 0b001, Some(0x5000_0001), false);
        // FAULT with overrun (still clocks 32-bit WDATA + parity!)
        b.write_pkt(true, 0xC, 0b100, Some(0xABBA_BEEB), false);
        // Next valid packet must stay perfectly synced!
        b.write_pkt(false, 0x0, 0b001, Some(0x0000_001E), false);
        // NO REPLY followed by 10 pull-up ones then idle zeros
        b.read_pkt(false, 0x0, 0b111, None, false);
        for _ in 0..10 {
            b.bit(true);
        }
        b.idle(2);
        // Clean packet after resync
        b.read_pkt(false, 0x0, 0b001, Some(0x1234_5678), false);
        b.idle(2);

        let (rows, _) = run_swd(&b.into_snap());
        let tx: Vec<&str> = rows[0].iter().map(|a| a.text.as_str()).collect();
        assert_eq!(
            tx,
            vec![
                "Request parity error",
                "DP RD IDCODE = 0x0BB11477 [PAR ERR]",
                "AP RD DRW [WAIT]",
                "DP WR CTRL/STAT = 0x50000001",
                "AP WR DRW = 0xABBABEEB [FAULT]",
                "DP WR ABORT = 0x0000001E",
                "DP RD IDCODE [NO REPLY]",
                "DP RD IDCODE = 0x12345678",
            ]
        );
        assert!(rows[2].iter().any(|e| e.text.contains("Request parity error")));
        assert!(rows[2].iter().any(|e| e.text.contains("Data parity error")));
        assert!(rows[2].iter().any(|e| e.text.contains("ACK WAIT")));
        assert!(rows[2].iter().any(|e| e.text.contains("ACK FAULT")));
        assert!(rows[2].iter().any(|e| e.text.contains("ACK NO REPLY")));
    }

    #[test]
    fn empty_and_short_captures_do_not_panic() {
        let cap = Capture::new(1_000_000, 2);
        let (rows, frames) = run_swd(&cap.snapshot());
        assert!(rows.iter().all(Vec::is_empty));
        assert!(frames.is_empty());

        cap.append(&[0u8, 1u8, 0u8]);
        let (rows2, _) = run_swd(&cap.snapshot());
        assert!(rows2[0].is_empty());
    }

    #[test]
    fn matches_public_dump_ftdi_noreply_batched_resync_and_leading_high_reset() {
        // Mirrors sigrok-dumps `swd/ftdi_openocd/init_noreply.sr`:
        // capture starts mid-first-high-clock of a 50-bit line reset (49 rising edges + sample 0 high),
        // followed by JTAG->SWD (0xE79E), 50-bit line reset, 2 idle zeros, DP RD IDCODE [NO REPLY],
        // 35 pull-up ones, then immediately DP WR ABORT [NO REPLY] with zero idle zeros between.
        let mut b = SwdBuilder::new(2);
        b.buf.extend([3u8, 3u8]); // sample 0 has SWCLK=1, SWDIO=1
        b.line_reset(49);
        b.bits_lsb(SEQ_JTAG_TO_SWD as u32, 16);
        b.line_reset(50);
        b.idle(2);
        b.read_pkt(false, 0x0, 0b111, None, false);
        for _ in 0..35 {
            b.bit(true); // 32 dummy RDATA + parity + trn + pull-up
        }
        // Immediately followed by DP WR ABORT [NO REPLY] + 1 Trn + 0x0000001E + par=0
        b.write_pkt(false, 0x0, 0b111, None, false);
        b.bit(true); // Trn
        b.bits_lsb(0x0000_001E, 32);
        b.bit(false); // parity of 0x1E (even = 0)
        b.idle(4);

        let (rows, _) = run_swd(&b.into_snap());
        let tx: Vec<&str> = rows[0].iter().map(|a| a.text.as_str()).collect();
        assert_eq!(
            tx,
            vec![
                "Line Reset (50 bits)",
                "JTAG→SWD (0xE79E)",
                "Line Reset (50 bits)",
                "DP RD IDCODE [NO REPLY]",
                "DP WR ABORT [NO REPLY]",
            ]
        );
        assert_eq!(rows[2].len(), 2);
        assert!(rows[2].iter().all(|e| e.text == "ACK NO REPLY"));
    }

    #[test]
    fn decodes_swd_to_jtag_switch_and_two_cycle_turnaround() {
        let mut b = SwdBuilder::new(2);
        b.line_reset(53);
        b.bits_lsb(SEQ_SWD_TO_JTAG as u32, 16);
        b.line_reset(53);
        b.bits_lsb(SEQ_JTAG_TO_SWD as u32, 16);
        b.line_reset(53);
        b.idle(2);
        // Custom 2-cycle turnaround read packet (DP RD IDCODE = 0x0BB11477)
        b.request(false, true, 0x0, false);
        b.bit(true);
        b.bit(true); // 2 Trn cycles
        b.bits_lsb(0b001, 3);
        b.bits_lsb(0x0BB1_1477, 32);
        b.bit(even_parity_u32(0x0BB1_1477));
        b.bit(true);
        b.bit(true); // 2 Trn cycles
        b.idle(2);

        let cfg = SwdConfig { turnaround: 2, ..SwdConfig::default() };
        let cancel = AtomicBool::new(false);
        let mut rows = vec![Vec::new(); 3];
        decode_with_frames(&cfg, &b.into_snap(), &cancel, &mut |a| rows[a.row as usize].push(a), &mut |_| {});
        assert!(rows[2].is_empty(), "unexpected errors: {:?}", rows[2]);
        assert_eq!(rows[0][1].text, "SWD→JTAG (0xE73C)");
        assert_eq!(rows[0][3].text, "JTAG→SWD (0xE79E)");
        assert_eq!(rows[0][5].text, "DP RD IDCODE = 0x0BB11477");
    }
}
