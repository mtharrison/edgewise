//! Clean-room LIN 1.x / 2.x (Local Interconnect Network) bus decoder.
//!
//! Implemented strictly from the public LIN 2.2A / ISO 17987 specification:
//! - Sync Break (>= 13 nominal dominant bits transmitted, >= 11 bits receiver
//!   detection) + Break Delimiter (>= 1 recessive bit)
//! - Sync Byte (`0x55`) with LIN 2.2A auto-baud measurement (5 falling edges =
//!   8 bit periods) or configurable fixed baud rate
//! - Protected Identifier (6-bit Frame ID `0x00`..`0x3F` + P0/P1 parity check)
//! - 0–8 data bytes (8N1 LSB-first UART framing with stop-bit validation)
//! - Classic (LIN 1.x & diagnostic/reserved IDs `0x3C`..`0x3F`) and Enhanced
//!   (LIN 2.x IDs `0x00`..`0x3B`) carry-around inverted 8-bit checksums
//! - Diagnostic Master Request (`0x3C`) and Slave Response (`0x3D`) tagging.

use super::{bit, class, fmt_value, Annotation, Format, ProtocolFrame};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LinVersion {
    /// Auto-detect Classic vs Enhanced checksum (IDs 0x3C–0x3F always Classic;
    /// 0x00–0x3B try Enhanced first, then Classic).
    #[default]
    Auto,
    /// LIN 1.x (Classic checksum on all frames).
    #[serde(rename = "1")]
    V1,
    /// LIN 2.x (Enhanced checksum on 0x00–0x3B, Classic on 0x3C–0x3F).
    #[serde(rename = "2")]
    V2,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LinConfig {
    pub channel: u8,
    /// Nominal baud rate in bps; 0 = auto-baud from Sync Byte (`0x55`).
    pub baud: f64,
    pub version: LinVersion,
    pub invert: bool,
    pub format: Format,
}

impl Default for LinConfig {
    fn default() -> Self {
        LinConfig {
            channel: 0,
            baud: 0.0,
            version: LinVersion::Auto,
            invert: false,
            format: Format::Hex,
        }
    }
}

/// Compute LIN 2-bit PID parity `(P1 << 1) | P0` for a 6-bit frame ID.
/// - `P0 = ID0 ^ ID1 ^ ID2 ^ ID4`
/// - `P1 = !(ID1 ^ ID3 ^ ID4 ^ ID5) & 1`
pub fn pid_parity(id: u8) -> u8 {
    let id = id & 0x3F;
    let p0 = ((id >> 0) ^ (id >> 1) ^ (id >> 2) ^ (id >> 4)) & 1;
    let p1 = (!((id >> 1) ^ (id >> 3) ^ (id >> 4) ^ (id >> 5))) & 1;
    (p1 << 1) | p0
}

/// Encode a 6-bit frame ID into its 8-bit Protected Identifier (PID).
#[cfg(test)]
pub fn make_pid(id: u8) -> u8 {
    let id = id & 0x3F;
    (pid_parity(id) << 6) | id
}

/// LIN carry-around modulo-255 inverted 8-bit checksum.
fn checksum_bytes(pid: Option<u8>, data: &[u8]) -> u8 {
    let mut sum: u16 = 0;
    if let Some(p) = pid {
        sum += p as u16;
        if sum >= 256 {
            sum -= 255;
        }
    }
    for &b in data {
        sum += b as u16;
        if sum >= 256 {
            sum -= 255;
        }
    }
    !(sum as u8)
}

/// LIN 1.x Classic checksum (over data bytes only).
pub fn checksum_classic(data: &[u8]) -> u8 {
    checksum_bytes(None, data)
}

/// LIN 2.x Enhanced checksum (over PID + data bytes).
pub fn checksum_enhanced(pid: u8, data: &[u8]) -> u8 {
    checksum_bytes(Some(pid), data)
}

#[derive(Clone, Copy)]
struct UartByte {
    start: u64,
    end: u64,
    value: u8,
    stop_ok: bool,
    next_cursor: u64,
}

/// Minimum dominant pulse width (in bit periods) recognized as a LIN Sync Break.
/// LIN 2.2A requires >= 13 Tbit transmitted and >= 11 Tbit receiver detection,
/// while a `0x00` UART byte holds the bus dominant for 9 Tbit.
const BREAK_MIN_BITS: f64 = 10.5;

fn try_autobaud_sync_0x55(
    s: &Snapshot,
    mask: u64,
    is_dom: &impl Fn(u64) -> bool,
    break_start: u64,
    break_end: u64,
) -> Option<(f64, UartByte)> {
    // Expect recessive Break Delimiter, then 5 falling / 5 rising edges of 0x55:
    // Start(0), D0(1), D1(0), D2(1), D3(0), D4(1), D5(0), D6(1), D7(0), Stop(1).
    let mut falls = [0u64; 5];
    let mut rises = [0u64; 5];
    let mut cur = break_end;
    for k in 0..5 {
        let f = s.next_change(mask, cur)?;
        if !is_dom(f) {
            return None;
        }
        falls[k] = f;
        let r = s.next_change(mask, f)?;
        if is_dom(r) {
            return None;
        }
        rises[k] = r;
        cur = r;
    }

    let span8 = falls[4].saturating_sub(falls[0]) as f64;
    let spb = span8 / 8.0;
    if spb < 2.0 || !spb.is_finite() {
        return None;
    }

    // Verify all 5 low pulses and 4 high pulses are within tolerance of 1 Tbit
    // (allows asymmetric LIN transceiver slew rates while rejecting non-0x55 bytes).
    let lo_min = spb * 0.55;
    let lo_max = spb * 1.45;
    for k in 0..5 {
        let low_w = rises[k].saturating_sub(falls[k]) as f64;
        if low_w < lo_min || low_w > lo_max {
            return None;
        }
        if k < 4 {
            let high_w = falls[k + 1].saturating_sub(rises[k]) as f64;
            if high_w < lo_min || high_w > lo_max {
                return None;
            }
        }
    }

    // Check Break Delimiter (>= ~0.65 Tbit, <= 25 Tbit) and Break width (>= 10.5 Tbit).
    let delim = falls[0].saturating_sub(break_end) as f64;
    let break_w = break_end.saturating_sub(break_start) as f64;
    if delim < spb * 0.60 || delim > spb * 25.0 || break_w < spb * BREAK_MIN_BITS {
        return None;
    }

    // Check Stop bit stays recessive past mid-stop.
    let stop_mid = (falls[0] as f64 + 9.5 * spb).round() as u64;
    if stop_mid >= s.len || is_dom(stop_mid) {
        return None;
    }
    let sync_end = ((falls[0] as f64 + 10.0 * spb).round() as u64).min(s.len);
    Some((
        spb,
        UartByte {
            start: falls[0],
            end: sync_end,
            value: 0x55,
            stop_ok: true,
            next_cursor: stop_mid,
        },
    ))
}

fn read_uart_byte(
    s: &Snapshot,
    is_dom: &impl Fn(u64) -> bool,
    start_edge: u64,
    spb: f64,
) -> Option<UartByte> {
    let start_mid = (start_edge as f64 + 0.5 * spb).round() as u64;
    if start_mid >= s.len || !is_dom(start_mid) {
        return None;
    }
    let last_data = (start_edge as f64 + 8.5 * spb).round() as u64;
    if last_data >= s.len {
        return None;
    }
    let mut val = 0u8;
    for b in 0..8 {
        let sp = (start_edge as f64 + (1.5 + b as f64) * spb).round() as u64;
        if !is_dom(sp) {
            val |= 1u8 << b;
        }
    }
    let stop_mid = (start_edge as f64 + 9.5 * spb).round() as u64;
    let (stop_ok, next_cursor) = if stop_mid < s.len {
        (!is_dom(stop_mid), stop_mid)
    } else {
        (true, last_data)
    };
    let end = ((start_edge as f64 + 10.0 * spb).round() as u64).min(s.len);
    Some(UartByte {
        start: start_edge,
        end,
        value: val,
        stop_ok,
        next_cursor,
    })
}

fn id_kind_label(id: u8) -> Option<&'static str> {
    match id {
        0x3C => Some("Diag Master Req"),
        0x3D => Some("Diag Slave Resp"),
        0x3E | 0x3F => Some("Reserved"),
        _ => None,
    }
}

pub fn decode_with_frames(
    c: &LinConfig,
    s: &Snapshot,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
    fout: &mut dyn FnMut(ProtocolFrame),
) {
    if s.len < 2 {
        return;
    }
    let fixed_spb = if c.baud > 0.0 && c.baud.is_finite() {
        let spb = s.meta.samplerate as f64 / c.baud;
        if spb < 2.0 || !spb.is_finite() {
            return;
        }
        Some(spb)
    } else {
        None
    };

    let mask = channel_mask(c.channel);
    let is_dom = |i: u64| bit(s, c.channel, i) == c.invert;

    let mut last_spb: Option<f64> = fixed_spb;
    let mut pos = 0u64;
    let mut guard = 0u32;

    while let Some(e) = s.next_change(mask, pos) {
        guard += 1;
        if guard % 2048 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        pos = e;
        if !is_dom(e) {
            continue;
        }

        // Find end of this dominant pulse.
        let Some(b_end) = s.next_change(mask, e) else {
            break;
        };
        let b_start = e;
        let break_w = b_end.saturating_sub(b_start) as f64;

        // 1. Detect Sync Break + Sync Byte (either via auto-baud 0x55 lock or fixed/known baud).
        let (spb, sync_byte_opt, cursor_after_sync) = if let Some((auto_spb, sync_b)) =
            try_autobaud_sync_0x55(s, mask, &is_dom, b_start, b_end)
        {
            // When a fixed baud is configured, ensure auto-baud matches within +-15%
            // (otherwise fall back to fixed_spb so mismatched fixed baud flags properly).
            if let Some(fspb) = fixed_spb {
                if (auto_spb - fspb).abs() / fspb <= 0.15 {
                    last_spb = Some(auto_spb);
                    (auto_spb, Some(sync_b), sync_b.next_cursor)
                } else if break_w >= fspb * BREAK_MIN_BITS {
                    let sync_opt = read_next_lin_byte(s, mask, &is_dom, b_end, fspb, 25.0);
                    let next_cur = sync_opt.map_or(b_end, |b| b.next_cursor);
                    (fspb, sync_opt, next_cur)
                } else {
                    pos = b_end;
                    continue;
                }
            } else {
                last_spb = Some(auto_spb);
                (auto_spb, Some(sync_b), sync_b.next_cursor)
            }
        } else if let Some(known_spb) = fixed_spb.or(last_spb) {
            if break_w >= known_spb * BREAK_MIN_BITS {
                let sync_opt = read_next_lin_byte(s, mask, &is_dom, b_end, known_spb, 25.0);
                let next_cur = sync_opt.map_or(b_end, |b| b.next_cursor);
                (known_spb, sync_opt, next_cur)
            } else {
                pos = b_end;
                continue;
            }
        } else {
            pos = b_end;
            continue;
        };

        let break_bits = break_w / spb;
        let measured_baud = (s.meta.samplerate as f64 / spb).round();
        out(Annotation {
            start: b_start,
            end: b_end,
            row: 1,
            class: class::CONTROL,
            text: format!("Break ({break_bits:.1}T)"),
        });

        // Validate Sync Byte. If capture ends before a Sync byte can complete, stop cleanly.
        let Some(sync_b) = sync_byte_opt else {
            if b_end.saturating_add((11.0 * spb).ceil() as u64) >= s.len {
                break;
            }
            let msg = "Missing Sync byte";
            out(Annotation { start: b_start, end: b_end, row: 0, class: class::ERROR, text: msg.into() });
            out(Annotation { start: b_start, end: b_end, row: 2, class: class::ERROR, text: msg.into() });
            pos = b_end;
            continue;
        };
        if sync_b.value != 0x55 || !sync_b.stop_ok {
            let msg = format!("Invalid sync byte (0x{:02X} != 0x55)", sync_b.value);
            out(Annotation { start: sync_b.start, end: sync_b.end, row: 1, class: class::ERROR, text: format!("Sync ERR 0x{:02X}", sync_b.value) });
            out(Annotation { start: sync_b.start, end: sync_b.end, row: 2, class: class::ERROR, text: msg.clone() });
            out(Annotation { start: b_start, end: sync_b.end, row: 0, class: class::ERROR, text: msg });
            pos = cursor_after_sync;
            continue;
        }
        out(Annotation {
            start: sync_b.start,
            end: sync_b.end,
            row: 1,
            class: class::CONTROL,
            text: format!("Sync 0x55 ({} bps)", measured_baud as u64),
        });

        // 2. Read PID byte.
        let Some(pid_b) = read_next_lin_byte(s, mask, &is_dom, cursor_after_sync, spb, 25.0) else {
            let msg = "Incomplete header (missing PID)";
            out(Annotation { start: b_start, end: sync_b.end, row: 0, class: class::ERROR, text: msg.into() });
            out(Annotation { start: sync_b.start, end: sync_b.end, row: 2, class: class::ERROR, text: msg.into() });
            pos = cursor_after_sync;
            continue;
        };

        let pid = pid_b.value;
        let id = pid & 0x3F;
        let rx_par = (pid >> 6) & 0x03;
        let exp_par = pid_parity(id);
        let pid_ok = rx_par == exp_par;
        let mut frame_has_err = !pid_ok || !pid_b.stop_ok;

        let pid_text = if let Some(diag) = id_kind_label(id) {
            format!("PID 0x{pid:02X} (ID 0x{id:02X} {diag}, P={rx_par})")
        } else {
            format!("PID 0x{pid:02X} (ID 0x{id:02X}, P={rx_par})")
        };
        out(Annotation {
            start: pid_b.start,
            end: pid_b.end,
            row: 1,
            class: if pid_ok { class::ADDRESS } else { class::ERROR },
            text: pid_text,
        });
        if !pid_ok {
            out(Annotation {
                start: pid_b.start,
                end: pid_b.end,
                row: 2,
                class: class::ERROR,
                text: format!("PID parity error (got P={rx_par}, expected {exp_par})"),
            });
        }
        if !pid_b.stop_ok {
            out(Annotation {
                start: pid_b.start,
                end: pid_b.end,
                row: 2,
                class: class::ERROR,
                text: "Framing error (PID stop bit)".into(),
            });
        }

        // 3. Collect response bytes (up to 9 bytes = 8 data + 1 checksum, or detect overflow).
        let mut resp: Vec<UartByte> = Vec::with_capacity(9);
        let mut cur = pid_b.next_cursor;
        while resp.len() < 12 {
            let Some(rb) = read_next_lin_byte(s, mask, &is_dom, cur, spb, 45.0) else {
                break;
            };
            cur = rb.next_cursor;
            if !rb.stop_ok {
                frame_has_err = true;
                out(Annotation {
                    start: rb.start,
                    end: rb.end,
                    row: 2,
                    class: class::ERROR,
                    text: "Framing error (stop bit)".into(),
                });
            }
            resp.push(rb);
        }

        let frame_end = resp.last().map_or(pid_b.end, |b| b.end);
        let is_diag = matches!(id, 0x3C | 0x3D);
        let force_classic = id >= 0x3C;

        let (data_bytes, checksum_val, checksum_type, checksum_ok, frame_summary, frame_class) =
            if resp.is_empty() {
                let prefix = match id_kind_label(id) {
                    Some(lbl) => format!("{lbl} 0x{id:02X}"),
                    None => format!("ID 0x{id:02X}"),
                };
                let summary = if frame_has_err {
                    format!("{prefix} (No response, ERR)")
                } else {
                    format!("{prefix} (No response)")
                };
                let cls = if frame_has_err { class::ERROR } else { class::CONTROL };
                (Vec::new(), None, None, None, summary, cls)
            } else if resp.len() == 1 {
                let b0 = resp[0];
                out(Annotation {
                    start: b0.start,
                    end: b0.end,
                    row: 1,
                    class: class::WARN,
                    text: format!("Byte {}", fmt_value(b0.value as u32, 8, c.format)),
                });
                out(Annotation {
                    start: b0.start,
                    end: b0.end,
                    row: 2,
                    class: class::ERROR,
                    text: "Incomplete response (missing checksum)".into(),
                });
                let summary = format!("ID 0x{id:02X} [Incomplete]");
                (vec![b0.value], None, None, None, summary, class::ERROR)
            } else {
                let too_many = resp.len() > 9;
                if too_many {
                    frame_has_err = true;
                    out(Annotation {
                        start: resp[9].start,
                        end: frame_end,
                        row: 2,
                        class: class::ERROR,
                        text: format!("Response exceeds 8 data bytes ({} bytes)", resp.len() - 1),
                    });
                }
                let data_slice = &resp[..resp.len() - 1];
                let cs_b = resp[resp.len() - 1];
                let data_vals: Vec<u8> = data_slice.iter().map(|b| b.value).collect();

                for (idx, db) in data_slice.iter().enumerate() {
                    out(Annotation {
                        start: db.start,
                        end: db.end,
                        row: 1,
                        class: class::DATA,
                        text: format!("D{idx}: {}", fmt_value(db.value as u32, 8, c.format)),
                    });
                }

                let cs_classic = checksum_classic(&data_vals);
                let cs_enhanced = checksum_enhanced(pid, &data_vals);
                let (cs_ok, cs_kind, expected_cs) = if force_classic {
                    (cs_b.value == cs_classic, "classic", cs_classic)
                } else {
                    match c.version {
                        LinVersion::V1 => (cs_b.value == cs_classic, "classic", cs_classic),
                        LinVersion::V2 => (cs_b.value == cs_enhanced, "enhanced", cs_enhanced),
                        LinVersion::Auto => {
                            if cs_b.value == cs_enhanced {
                                (true, "enhanced", cs_enhanced)
                            } else if cs_b.value == cs_classic {
                                (true, "classic", cs_classic)
                            } else {
                                (false, "enhanced", cs_enhanced)
                            }
                        }
                    }
                };

                if !cs_ok {
                    frame_has_err = true;
                    out(Annotation {
                        start: cs_b.start,
                        end: cs_b.end,
                        row: 1,
                        class: class::ERROR,
                        text: format!("CS 0x{:02X} (ERR)", cs_b.value),
                    });
                    let err_txt = if matches!(c.version, LinVersion::Auto) && !force_classic {
                        format!(
                            "Checksum error (got 0x{:02X}, expected Enh 0x{cs_enhanced:02X} / Cls 0x{cs_classic:02X})",
                            cs_b.value
                        )
                    } else {
                        format!("Checksum error (got 0x{:02X}, expected 0x{expected_cs:02X})", cs_b.value)
                    };
                    out(Annotation {
                        start: cs_b.start,
                        end: cs_b.end,
                        row: 2,
                        class: class::ERROR,
                        text: err_txt,
                    });
                } else {
                    let kind_tag = if cs_kind == "classic" { "Cls" } else { "Enh" };
                    out(Annotation {
                        start: cs_b.start,
                        end: cs_b.end,
                        row: 1,
                        class: class::ACK,
                        text: format!("CS 0x{:02X} ({kind_tag} OK)", cs_b.value),
                    });
                }

                let hex_bytes = data_vals
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                let prefix = match id_kind_label(id) {
                    Some(lbl) => format!("{lbl} 0x{id:02X}"),
                    None => format!("ID 0x{id:02X}"),
                };
                let suffix = if frame_has_err { " [ERR]" } else { "" };
                let summary = format!("{prefix} [{}] {hex_bytes}{suffix}", data_vals.len());
                let cls = if frame_has_err {
                    class::ERROR
                } else if is_diag {
                    class::CONTROL
                } else {
                    class::DATA
                };
                (
                    data_vals,
                    Some(cs_b.value),
                    Some(cs_kind),
                    Some(cs_ok),
                    summary,
                    cls,
                )
            };

        out(Annotation {
            start: b_start,
            end: frame_end,
            row: 0,
            class: frame_class,
            text: frame_summary,
        });
        fout(ProtocolFrame {
            start: b_start,
            end: frame_end,
            data: json!([
                "FRAME",
                {
                    "id": id,
                    "pid": pid,
                    "pidOk": pid_ok,
                    "diagnostic": is_diag,
                    "data": data_bytes,
                    "checksum": checksum_val,
                    "checksumType": checksum_type,
                    "checksumOk": checksum_ok,
                    "baud": measured_baud as u64,
                }
            ]),
        });

        pos = cur;
    }
}

/// Read the next 8N1 UART byte starting after `from_pos`, stopping if the idle gap
/// exceeds `max_gap_bits * spb` or if the next dominant pulse is a Sync Break.
fn read_next_lin_byte(
    s: &Snapshot,
    mask: u64,
    is_dom: &impl Fn(u64) -> bool,
    from_pos: u64,
    spb: f64,
    max_gap_bits: f64,
) -> Option<UartByte> {
    let mut scan = from_pos;
    let max_gap_samples = (max_gap_bits * spb).ceil() as u64;
    while let Some(e) = s.next_change(mask, scan) {
        if e.saturating_sub(from_pos) > max_gap_samples {
            return None;
        }
        scan = e;
        if !is_dom(e) {
            continue;
        }
        // Check if this dominant pulse is actually a new Sync Break (>= BREAK_MIN_BITS).
        let low_end = s.next_change(mask, e).unwrap_or(s.len);
        if (low_end.saturating_sub(e) as f64) >= spb * BREAK_MIN_BITS {
            return None;
        }
        // Reject tiny glitches shorter than half a bit time.
        if (low_end.saturating_sub(e) as f64) < spb * 0.5 {
            scan = low_end;
            continue;
        }
        return read_uart_byte(s, is_dom, e, spb);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Capture;

    struct LinBuilder {
        buf: Vec<u8>,
        spb: usize,
    }

    impl LinBuilder {
        fn new(spb: usize) -> Self {
            Self { buf: vec![1u8; spb * 4], spb }
        }

        fn push(&mut self, high: bool, samples: usize) {
            self.buf.extend(std::iter::repeat(u8::from(high)).take(samples));
        }

        fn sync_break(&mut self, bits: usize, delim_bits: usize) {
            self.push(false, self.spb * bits);
            self.push(true, self.spb * delim_bits);
        }

        fn byte(&mut self, b: u8) {
            self.push(false, self.spb); // start
            for k in 0..8 {
                self.push(((b >> k) & 1) != 0, self.spb);
            }
            self.push(true, self.spb); // stop
        }

        fn frame_v2(&mut self, id: u8, data: &[u8]) {
            let pid = make_pid(id);
            let cs = if id >= 0x3C {
                checksum_classic(data)
            } else {
                checksum_enhanced(pid, data)
            };
            self.sync_break(14, 2);
            self.byte(0x55);
            self.push(true, self.spb);
            self.byte(pid);
            self.push(true, self.spb * 2);
            for &d in data {
                self.byte(d);
                self.push(true, self.spb);
            }
            self.byte(cs);
            self.push(true, self.spb * 8);
        }

        fn frame_v1(&mut self, id: u8, data: &[u8]) {
            let pid = make_pid(id);
            let cs = checksum_classic(data);
            self.sync_break(13, 1);
            self.byte(0x55);
            self.byte(pid);
            for &d in data {
                self.byte(d);
            }
            self.byte(cs);
            self.push(true, self.spb * 8);
        }

        fn into_snap(self, samplerate: u64) -> Snapshot {
            let cap = Capture::new(samplerate, 1);
            cap.append(&self.buf);
            cap.snapshot()
        }
    }

    fn run_lin(snap: &Snapshot, cfg: LinConfig) -> (Vec<Vec<Annotation>>, Vec<ProtocolFrame>) {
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
    fn pid_parity_and_checksum_math_matches_spec() {
        assert_eq!(make_pid(0x01), 0xC1);
        assert_eq!(make_pid(0x23), 0xA3);
        assert_eq!(make_pid(0x3C), 0x3C);
        assert_eq!(make_pid(0x3D), 0x7D);
        assert_eq!(checksum_enhanced(0xC1, &[0x11, 0x11]), 0x1C);
        assert_eq!(checksum_enhanced(0xA3, &[0x11, 0x22]), 0x29);
        assert_eq!(checksum_classic(&[0x11, 0x22]), 0xCC);
        // Carry wraparound check: 0xFF + 0x02 = 0x101 -> 0x02 -> !0x02 = 0xFD
        assert_eq!(checksum_classic(&[0xFF, 0x02]), 0xFD);
    }

    #[test]
    fn decodes_lin2_lin1_and_diagnostic_frames_with_autobaud() {
        // 19200 bps @ 1.92 MHz -> 100 samples/bit
        let mut b = LinBuilder::new(100);
        b.frame_v2(0x01, &[0x11, 0x11]); // Enhanced checksum 0x1C
        b.frame_v1(0x10, &[0xAA, 0x55]); // Classic checksum
        b.frame_v2(0x3C, &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]); // Diag Master Req (Classic!)
        b.frame_v2(0x3D, &[0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80]); // Diag Slave Resp (Classic!)
        let snap = b.into_snap(1_920_000);

        let (rows, frames) = run_lin(&snap, LinConfig::default());
        assert!(rows[2].is_empty(), "unexpected errors: {:?}", rows[2]);
        assert_eq!(rows[0].len(), 4);
        assert_eq!(rows[0][0].text, "ID 0x01 [2] 11 11");
        assert_eq!(rows[0][1].text, "ID 0x10 [2] AA 55");
        assert_eq!(rows[0][2].text, "Diag Master Req 0x3C [8] 01 02 03 04 05 06 07 08");
        assert_eq!(rows[0][3].text, "Diag Slave Resp 0x3D [8] 10 20 30 40 50 60 70 80");
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[2].data[1]["diagnostic"], json!(true));
        assert_eq!(frames[2].data[1]["checksumType"], json!("classic"));
    }

    #[test]
    fn flags_pid_parity_checksum_and_missing_pid_errors() {
        let mut b = LinBuilder::new(50);
        // 1. Missing PID (Break + Sync only)
        b.sync_break(14, 2);
        b.byte(0x55);
        b.push(true, 50 * 4);
        // 2. Header-only (no slave response)
        b.sync_break(14, 2);
        b.byte(0x55);
        b.byte(make_pid(0x23));
        b.push(true, 50 * 4);
        // 3. Corrupted PID parity + corrupted checksum
        b.sync_break(14, 2);
        b.byte(0x55);
        b.byte(make_pid(0x05) ^ 0x80); // flip P1
        b.byte(0xDE);
        b.byte(0xAD);
        b.byte(0x00); // wrong checksum
        b.push(true, 50 * 8);
        let snap = b.into_snap(960_000);

        let (rows, _) = run_lin(&snap, LinConfig { version: LinVersion::V2, ..LinConfig::default() });
        assert_eq!(rows[0].len(), 3);
        assert_eq!(rows[0][0].text, "Incomplete header (missing PID)");
        assert_eq!(rows[0][1].text, "ID 0x23 (No response)");
        assert!(rows[0][2].text.contains("[ERR]"));
        assert!(rows[2].iter().any(|e| e.text.contains("missing PID")));
        assert!(rows[2].iter().any(|e| e.text.contains("PID parity error")));
        assert!(rows[2].iter().any(|e| e.text.contains("Checksum error")));
    }

    #[test]
    fn handles_0x00_data_bytes_without_false_break_and_empty_capture() {
        let mut b = LinBuilder::new(50);
        b.frame_v2(0x23, &[0x00, 0x00]); // 0x00 holds dominant for 9 Tbit (< 10.5 Tbit break)
        let snap = b.into_snap(960_000);
        let (rows, _) = run_lin(&snap, LinConfig::default());
        assert!(rows[2].is_empty(), "unexpected errors: {:?}", rows[2]);
        assert_eq!(rows[0].len(), 1);
        assert_eq!(rows[0][0].text, "ID 0x23 [2] 00 00");

        let empty = Capture::new(1_000_000, 1);
        let (erows, eframes) = run_lin(&empty.snapshot(), LinConfig::default());
        assert!(erows.iter().all(Vec::is_empty));
        assert!(eframes.is_empty());
    }

    #[test]
    fn handles_asymmetric_slew_eof_truncation_bad_sync_and_inverted_bus() {
        // 1. Asymmetric slew matching sigrok-dumps `single_frame.sr` (low=1.05T, high=0.95T)
        //    plus a trailing break cut off at capture EOF (matching `stress.sr`).
        let mut buf: Vec<u8> = vec![1u8; 400];
        let push = |buf: &mut Vec<u8>, high: bool, n: usize| {
            buf.extend(std::iter::repeat(u8::from(high)).take(n));
        };
        // Break 14T (1400 samples @ spb=100) + 3.2T delimiter (320 samples)
        push(&mut buf, false, 1400);
        push(&mut buf, true, 320);
        // Sync 0x55 with asymmetric slew (105 low, 95 high)
        for _ in 0..4 {
            push(&mut buf, false, 105);
            push(&mut buf, true, 95);
        }
        push(&mut buf, false, 105);
        push(&mut buf, true, 300); // stop + inter-byte gap
        // PID 0xC1, Data 0x11, 0x11, CS 0x1C
        for &byte in &[0xC1u8, 0x11, 0x11, 0x1C] {
            push(&mut buf, false, 100);
            for bit_i in 0..8 {
                push(&mut buf, ((byte >> bit_i) & 1) != 0, 100);
            }
            push(&mut buf, true, 200);
        }
        // Trailing break cut off mid-sync at EOF (must NOT emit bogus error)
        push(&mut buf, false, 1500);
        push(&mut buf, true, 200);
        push(&mut buf, false, 100);
        push(&mut buf, true, 100);

        let cap = Capture::new(1_920_000, 1);
        cap.append(&buf);
        let (rows, _) = run_lin(&cap.snapshot(), LinConfig::default());
        assert!(rows[2].is_empty(), "unexpected errors on asymmetric/EOF capture: {:?}", rows[2]);
        assert_eq!(rows[0].len(), 1);
        assert_eq!(rows[0][0].text, "ID 0x01 [2] 11 11");

        // 2. Fixed baud detects corrupted sync byte (0x54 != 0x55)
        let mut bad = LinBuilder::new(50);
        bad.sync_break(14, 2);
        bad.byte(0x54); // corrupted sync
        bad.push(true, 400);
        let (brows, _) = run_lin(&bad.into_snap(960_000), LinConfig { baud: 19200.0, ..LinConfig::default() });
        assert!(brows[2].iter().any(|e| e.text.contains("Invalid sync byte")));

        // 3. Inverted bus polarity
        let mut inv = LinBuilder::new(50);
        inv.frame_v2(0x23, &[0x11, 0x22]);
        let inv_buf: Vec<u8> = inv.buf.into_iter().map(|v| v ^ 1).collect();
        let cap_inv = Capture::new(960_000, 1);
        cap_inv.append(&inv_buf);
        let (irows, _) = run_lin(&cap_inv.snapshot(), LinConfig { invert: true, ..LinConfig::default() });
        assert!(irows[2].is_empty());
        assert_eq!(irows[0].len(), 1);
        assert_eq!(irows[0][0].text, "ID 0x23 [2] 11 22");
    }
}
