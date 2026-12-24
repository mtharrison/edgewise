//! Clean-room MIT Modbus RTU protocol decoder.
//!
//! Implemented strictly from the public Modbus over Serial Line Specification
//! and Implementation Guide V1.02 and Modbus Application Protocol Specification V1.1b3.
//!
//! Features:
//! - Configurable async serial framing (baud rate, parity, stop bits, polarity invert)
//!   supporting both single-line half-duplex RS-485 and dual-channel RX/TX captures.
//! - 3.5-character silent inter-frame delimiter (`frame_gap_chars`, default 3.5).
//! - Full ADU dissection: Slave Address (including Broadcast 0), Function Codes
//!   (`0x01`–`0x08`, `0x0B`, `0x0C`, `0x0F`, `0x10`, `0x11`, `0x14`–`0x17`, `0x2B`),
//!   Exception Responses (`0x80 | fc` with standard exception code names),
//!   request/response register & coil summaries, and CRC-16/Modbus (`0xA001` reflected)
//!   verification.

use super::{bit, class, uart::Parity, Annotation};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModbusRtuConfig {
    /// Primary serial channel (RX or half-duplex RS-485 bus).
    pub channel: u8,
    /// Optional separate TX channel (for full-duplex / split UART taps).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx: Option<u8>,
    /// Bit rate in bits/second (e.g. 9600, 19200, 38400, 115200).
    pub baud: f64,
    /// UART parity mode (Modbus V1.02 standard is Even with 1 stop bit, or None with 1/2 stop bits).
    pub parity: Parity,
    /// Stop bits (1.0, 1.5, or 2.0).
    pub stop_bits: f64,
    /// Invert line polarity (true for inverted RS-232 taps where idle is LOW).
    pub invert: bool,
    /// Inter-frame silence threshold in character times (Modbus V1.02 standard: 3.5).
    pub frame_gap_chars: f64,
}

impl Default for ModbusRtuConfig {
    fn default() -> Self {
        ModbusRtuConfig {
            channel: 0,
            tx: None,
            baud: 9600.0,
            parity: Parity::None,
            stop_bits: 1.0,
            invert: false,
            frame_gap_chars: 3.5,
        }
    }
}

/// Compute CRC-16/Modbus (polynomial 0xA001 reflected, init 0xFFFF, no final XOR).
/// On the wire, Modbus RTU transmits the low byte first, followed by the high byte.
pub fn crc16_modbus(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= b as u16;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xA001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

fn function_name(fc: u8) -> &'static str {
    match fc {
        0x01 => "Read Coils",
        0x02 => "Read Discrete Inputs",
        0x03 => "Read Holding Registers",
        0x04 => "Read Input Registers",
        0x05 => "Write Single Coil",
        0x06 => "Write Single Register",
        0x07 => "Read Exception Status",
        0x08 => "Diagnostics",
        0x0B => "Get Comm Event Counter",
        0x0C => "Get Comm Event Log",
        0x0F => "Write Multiple Coils",
        0x10 => "Write Multiple Registers",
        0x11 => "Report Server ID",
        0x14 => "Read File Record",
        0x15 => "Write File Record",
        0x16 => "Mask Write Register",
        0x17 => "Read/Write Multiple Registers",
        0x18 => "Read FIFO Queue",
        0x2B => "Encapsulated Interface Transport",
        _ => "Unknown Function",
    }
}

fn function_short_name(fc: u8) -> &'static str {
    match fc {
        0x01 => "Read Coils",
        0x02 => "Read Discrete",
        0x03 => "Read Holding Regs",
        0x04 => "Read Input Regs",
        0x05 => "Write Single Coil",
        0x06 => "Write Single Reg",
        0x07 => "Read Exception Status",
        0x08 => "Diagnostics",
        0x0B => "Event Counter",
        0x0C => "Event Log",
        0x0F => "Write Coils",
        0x10 => "Write Regs",
        0x11 => "Report Server ID",
        0x14 => "Read File",
        0x15 => "Write File",
        0x16 => "Mask Write Reg",
        0x17 => "Read/Write Regs",
        0x18 => "Read FIFO",
        0x2B => "MEI Transport",
        _ => "Func",
    }
}

fn exception_name(code: u8) -> &'static str {
    match code {
        0x01 => "Illegal Function",
        0x02 => "Illegal Data Address",
        0x03 => "Illegal Data Value",
        0x04 => "Server Device Failure",
        0x05 => "Acknowledge",
        0x06 => "Server Device Busy",
        0x08 => "Memory Parity Error",
        0x0A => "Gateway Path Unavailable",
        0x0B => "Gateway Target Failed to Respond",
        _ => "Unknown Exception",
    }
}

#[derive(Clone, Copy)]
struct SerialByte {
    start: u64,
    end: u64,
    value: u8,
    parity_ok: bool,
    framing_ok: bool,
}

fn decode_serial_bytes(
    c: &ModbusRtuConfig,
    s: &Snapshot,
    ch: u8,
    err_row: u8,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
) -> Vec<SerialByte> {
    let mut bytes = Vec::new();
    if !c.baud.is_finite() || c.baud <= 0.0 {
        return bytes;
    }
    let spb = s.meta.samplerate as f64 / c.baud;
    if spb < 2.0 {
        return bytes;
    }
    let mask = channel_mask(ch);
    let active = |i: u64| bit(s, ch, i) == c.invert; // start bit active level
    let par_bits = if c.parity == Parity::None { 0u32 } else { 1u32 };
    let sample_point = |start: u64, bitnum: u32| -> u64 {
        (start as f64 + (spb - 1.0) / 2.0 + (bitnum as f64) * spb).ceil() as u64
    };
    let half_floor = (spb / 2.0).floor() as u64;
    let half_ceil = (spb / 2.0).ceil() as u64;

    let mut pos = 0u64;
    let mut n = 0u32;
    while let Some(e) = s.next_change(mask, pos) {
        n += 1;
        if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return bytes;
        }
        pos = e;
        if !active(e) {
            continue;
        }
        let s0 = sample_point(e, 0);
        if s0 >= s.len {
            break;
        }
        if !active(s0) {
            continue; // glitch on start bit
        }
        let last_data_at = sample_point(e, 8);
        if last_data_at >= s.len {
            break;
        }

        let mut value = 0u8;
        let mut ones = 0u32;
        for i in 0..8u8 {
            let si = sample_point(e, 1 + i as u32);
            let b = !active(si);
            ones += b as u32;
            if b {
                value |= 1u8 << i;
            }
        }

        let mut parity_ok = true;
        let mut frame_end = last_data_at + half_ceil;
        let mut reached_eof = false;

        if c.parity != Parity::None {
            let sp = sample_point(e, 9);
            if sp < s.len {
                let parity_val = !active(sp) as u32;
                parity_ok = match c.parity {
                    Parity::None | Parity::Ignore => true,
                    Parity::Zero => parity_val == 0,
                    Parity::One => parity_val == 1,
                    Parity::Even => (ones + parity_val) % 2 == 0,
                    Parity::Odd => (ones + parity_val) % 2 == 1,
                };
                frame_end = sp + half_ceil;
                if !parity_ok {
                    out(Annotation {
                        start: sp.saturating_sub(half_floor),
                        end: (sp + half_ceil).min(s.len),
                        row: err_row,
                        class: class::ERROR,
                        text: "UART Parity error".into(),
                    });
                }
            } else {
                reached_eof = true;
            }
        }

        let mut framing_ok = true;
        let mut next_pos = last_data_at;
        if !reached_eof && c.stop_bits > 0.0 {
            let s_stop = sample_point(e, 9 + par_bits);
            if s_stop < s.len {
                let stop_val = !active(s_stop);
                framing_ok = stop_val;
                frame_end = (s_stop as f64 + (c.stop_bits - 0.5).max(0.5) * spb).ceil() as u64;
                if !framing_ok {
                    out(Annotation {
                        start: s_stop.saturating_sub(half_floor),
                        end: (s_stop + half_ceil).min(s.len),
                        row: err_row,
                        class: class::ERROR,
                        text: "UART Framing error".into(),
                    });
                }
                next_pos = s_stop;
            } else {
                reached_eof = true;
            }
        } else if !reached_eof && c.parity != Parity::None {
            next_pos = sample_point(e, 9);
        }

        bytes.push(SerialByte {
            start: e,
            end: frame_end.min(s.len),
            value,
            parity_ok,
            framing_ok,
        });

        if reached_eof {
            break;
        }
        pos = next_pos;
    }

    bytes
}

struct PendingReq {
    slave: u8,
    fc: u8,
    expected_resp_bytes: Option<usize>,
}

fn format_hex_bytes(bytes: &[u8], max_shown: usize) -> String {
    let shown = bytes.len().min(max_shown);
    let mut s = bytes[..shown]
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    if bytes.len() > max_shown {
        s.push_str(&format!(" … (+{}B)", bytes.len() - max_shown));
    }
    s
}

fn format_regs_preview(data: &[u8], max_shown: usize) -> String {
    let n = data.len() / 2;
    let shown = n.min(max_shown);
    let mut parts = Vec::with_capacity(shown + 1);
    for i in 0..shown {
        let reg = u16::from_be_bytes([data[i * 2], data[i * 2 + 1]]);
        parts.push(format!("0x{reg:04X}"));
    }
    if n > max_shown {
        parts.push(format!("… (+{} more)", n - max_shown));
    }
    parts.join(", ")
}

fn decode_adu(
    frame: &[SerialByte],
    frame_row: u8,
    field_row: u8,
    err_row: u8,
    last_req: &mut Option<PendingReq>,
    out: &mut dyn FnMut(Annotation),
) {
    if frame.is_empty() {
        return;
    }
    let f_start = frame[0].start;
    let f_end = frame.last().unwrap().end;
    let raw: Vec<u8> = frame.iter().map(|b| b.value).collect();
    let serial_err = frame.iter().any(|b| !b.parity_ok || !b.framing_ok);

    if frame.len() < 4 {
        let hex = format_hex_bytes(&raw, 8);
        out(Annotation {
            start: f_start,
            end: f_end,
            row: frame_row,
            class: class::ERROR,
            text: format!("Short Modbus frame ({}B): {hex}", frame.len()),
        });
        out(Annotation {
            start: f_start,
            end: f_end,
            row: err_row,
            class: class::ERROR,
            text: format!("Frame too short ({} bytes, minimum 4)", frame.len()),
        });
        return;
    }

    let slave = raw[0];
    let fc = raw[1];
    let payload = &raw[2..raw.len() - 2];
    let payload_bytes = &frame[2..frame.len() - 2];
    let crc_lo = raw[raw.len() - 2];
    let crc_hi = raw[raw.len() - 1];
    let got_crc = u16::from_le_bytes([crc_lo, crc_hi]);
    let calc_crc = crc16_modbus(&raw[..raw.len() - 2]);
    let crc_ok = got_crc == calc_crc;

    let slave_str = if slave == 0 {
        "Broadcast (0)".to_string()
    } else {
        format!("Slave {slave}")
    };

    // Field 1: Slave Address
    out(Annotation {
        start: frame[0].start,
        end: frame[0].end,
        row: field_row,
        class: class::ADDRESS,
        text: if slave == 0 {
            "Addr: 0x00 (Broadcast)".into()
        } else {
            format!("Addr: 0x{slave:02X} (Slave {slave})")
        },
    });

    // Field 2: Function Code / Exception
    let is_exception = (fc & 0x80) != 0;
    let base_fc = fc & 0x7F;
    out(Annotation {
        start: frame[1].start,
        end: frame[1].end,
        row: field_row,
        class: if is_exception { class::ERROR } else { class::CONTROL },
        text: if is_exception {
            format!("FC 0x{fc:02X}: Exception ({})", function_name(base_fc))
        } else {
            format!("FC 0x{fc:02X}: {}", function_name(fc))
        },
    });

    // Field 3: Payload dissection + human-readable frame summary
    let mut frame_class = if !crc_ok || serial_err {
        class::ERROR
    } else if is_exception {
        class::WARN
    } else {
        class::DATA
    };

    let pdu_summary = if is_exception {
        *last_req = None;
        if let Some(&exc_code) = payload.first() {
            let exc_name = exception_name(exc_code);
            out(Annotation {
                start: payload_bytes[0].start,
                end: payload_bytes[0].end,
                row: field_row,
                class: class::ERROR,
                text: format!("Exception 0x{exc_code:02X}: {exc_name}"),
            });
            out(Annotation {
                start: f_start,
                end: f_end,
                row: err_row,
                class: class::WARN,
                text: format!("Modbus Exception FC0x{base_fc:02X}: {exc_name} (0x{exc_code:02X})"),
            });
            format!("FC{base_fc:02X} Exception: {exc_name} (0x{exc_code:02X})")
        } else {
            frame_class = class::ERROR;
            format!("FC{base_fc:02X} Exception (missing code)")
        }
    } else {
        match fc {
            0x01 | 0x02 => {
                // Read Coils / Read Discrete Inputs
                // Request: 4B payload [start_hi, start_lo, qty_hi, qty_lo]
                // Response: 1 + N bytes [byte_count, coil_bytes...]
                let matches_pending_resp = last_req.as_ref().is_some_and(|r| {
                    r.slave == slave
                        && r.fc == fc
                        && payload.len() >= 2
                        && payload[0] as usize + 1 == payload.len()
                        && r.expected_resp_bytes.map_or(true, |exp| exp == payload[0] as usize)
                });
                let is_resp = if payload.len() >= 2 && (payload[0] as usize) + 1 == payload.len() {
                    payload.len() != 4 || matches_pending_resp
                } else {
                    false
                };

                if is_resp {
                    *last_req = None;
                    let bc = payload[0] as usize;
                    let data = &payload[1..];
                    out(Annotation {
                        start: payload_bytes[0].start,
                        end: payload_bytes[0].end,
                        row: field_row,
                        class: class::CONTROL,
                        text: format!("Byte Count: {bc}"),
                    });
                    if !data.is_empty() {
                        out(Annotation {
                            start: payload_bytes[1].start,
                            end: payload_bytes.last().unwrap().end,
                            row: field_row,
                            class: class::DATA,
                            text: format!("Bits: {}", format_hex_bytes(data, 16)),
                        });
                    }
                    format!("FC{fc:02X} Resp [{bc}B: {}]", format_hex_bytes(data, 8))
                } else if payload.len() == 4 {
                    let start_addr = u16::from_be_bytes([payload[0], payload[1]]);
                    let qty = u16::from_be_bytes([payload[2], payload[3]]);
                    out(Annotation {
                        start: payload_bytes[0].start,
                        end: payload_bytes[1].end,
                        row: field_row,
                        class: class::ADDRESS,
                        text: format!("Start: 0x{start_addr:04X}"),
                    });
                    out(Annotation {
                        start: payload_bytes[2].start,
                        end: payload_bytes[3].end,
                        row: field_row,
                        class: class::DATA,
                        text: format!("Qty: {qty}"),
                    });
                    if crc_ok && slave != 0 {
                        *last_req = Some(PendingReq {
                            slave,
                            fc,
                            expected_resp_bytes: Some((qty as usize).div_ceil(8)),
                        });
                    }
                    format!("FC{fc:02X} {} @0x{start_addr:04X} ×{qty}", function_short_name(fc))
                } else {
                    format!("FC{fc:02X} {} [{}]", function_short_name(fc), format_hex_bytes(payload, 8))
                }
            }
            0x03 | 0x04 => {
                // Read Holding Registers / Read Input Registers
                // Request: 4B payload [start_hi, start_lo, qty_hi, qty_lo]
                // Response: 1 + 2*N bytes [byte_count, reg0_hi, reg0_lo, ...] (byte_count is always even)
                let is_resp = payload.len() >= 3
                    && (payload[0] as usize) + 1 == payload.len()
                    && (payload[0] % 2 == 0);
                if is_resp {
                    *last_req = None;
                    let bc = payload[0] as usize;
                    let reg_count = bc / 2;
                    let data = &payload[1..];
                    out(Annotation {
                        start: payload_bytes[0].start,
                        end: payload_bytes[0].end,
                        row: field_row,
                        class: class::CONTROL,
                        text: format!("Byte Count: {bc} ({reg_count} reg{})", if reg_count == 1 { "" } else { "s" }),
                    });
                    let emit_individual = reg_count.min(16);
                    for i in 0..emit_individual {
                        let reg = u16::from_be_bytes([data[i * 2], data[i * 2 + 1]]);
                        out(Annotation {
                            start: payload_bytes[1 + i * 2].start,
                            end: payload_bytes[2 + i * 2].end,
                            row: field_row,
                            class: class::DATA,
                            text: format!("Reg[{i}]: 0x{reg:04X} ({reg})"),
                        });
                    }
                    if reg_count > emit_individual {
                        out(Annotation {
                            start: payload_bytes[1 + emit_individual * 2].start,
                            end: payload_bytes.last().unwrap().end,
                            row: field_row,
                            class: class::DATA,
                            text: format!("… +{} more regs", reg_count - emit_individual),
                        });
                    }
                    format!(
                        "FC{fc:02X} Resp [{reg_count} reg{}: {}]",
                        if reg_count == 1 { "" } else { "s" },
                        format_regs_preview(data, 6)
                    )
                } else if payload.len() == 4 {
                    let start_addr = u16::from_be_bytes([payload[0], payload[1]]);
                    let qty = u16::from_be_bytes([payload[2], payload[3]]);
                    out(Annotation {
                        start: payload_bytes[0].start,
                        end: payload_bytes[1].end,
                        row: field_row,
                        class: class::ADDRESS,
                        text: format!("Start: 0x{start_addr:04X}"),
                    });
                    out(Annotation {
                        start: payload_bytes[2].start,
                        end: payload_bytes[3].end,
                        row: field_row,
                        class: class::DATA,
                        text: format!("Qty: {qty}"),
                    });
                    if crc_ok && slave != 0 {
                        *last_req = Some(PendingReq {
                            slave,
                            fc,
                            expected_resp_bytes: Some((qty as usize) * 2),
                        });
                    }
                    format!("FC{fc:02X} {} @0x{start_addr:04X} ×{qty}", function_short_name(fc))
                } else {
                    format!("FC{fc:02X} {} [{}]", function_short_name(fc), format_hex_bytes(payload, 8))
                }
            }
            0x05 => {
                // Write Single Coil (Req & Resp identical echo)
                *last_req = None;
                if payload.len() == 4 {
                    let addr = u16::from_be_bytes([payload[0], payload[1]]);
                    let val = u16::from_be_bytes([payload[2], payload[3]]);
                    let state = match val {
                        0xFF00 => "ON",
                        0x0000 => "OFF",
                        _ => "INVALID",
                    };
                    out(Annotation {
                        start: payload_bytes[0].start,
                        end: payload_bytes[1].end,
                        row: field_row,
                        class: class::ADDRESS,
                        text: format!("Coil: 0x{addr:04X}"),
                    });
                    out(Annotation {
                        start: payload_bytes[2].start,
                        end: payload_bytes[3].end,
                        row: field_row,
                        class: if state == "INVALID" { class::WARN } else { class::DATA },
                        text: format!("Value: {state} (0x{val:04X})"),
                    });
                    format!("FC05 Write Coil @0x{addr:04X} = {state}")
                } else {
                    format!("FC05 Write Coil [{}]", format_hex_bytes(payload, 8))
                }
            }
            0x06 => {
                // Write Single Register (Req & Resp identical echo)
                *last_req = None;
                if payload.len() == 4 {
                    let addr = u16::from_be_bytes([payload[0], payload[1]]);
                    let val = u16::from_be_bytes([payload[2], payload[3]]);
                    out(Annotation {
                        start: payload_bytes[0].start,
                        end: payload_bytes[1].end,
                        row: field_row,
                        class: class::ADDRESS,
                        text: format!("Reg: 0x{addr:04X}"),
                    });
                    out(Annotation {
                        start: payload_bytes[2].start,
                        end: payload_bytes[3].end,
                        row: field_row,
                        class: class::DATA,
                        text: format!("Value: 0x{val:04X} ({val})"),
                    });
                    format!("FC06 Write Reg @0x{addr:04X} = 0x{val:04X}")
                } else {
                    format!("FC06 Write Reg [{}]", format_hex_bytes(payload, 8))
                }
            }
            0x0F => {
                // Write Multiple Coils
                // Request: [start(2), qty(2), byte_count(1), data(bc)]
                // Response: [start(2), qty(2)]
                *last_req = None;
                if payload.len() >= 5 && (payload[4] as usize) + 5 == payload.len() {
                    let start_addr = u16::from_be_bytes([payload[0], payload[1]]);
                    let qty = u16::from_be_bytes([payload[2], payload[3]]);
                    let bc = payload[4] as usize;
                    let data = &payload[5..];
                    out(Annotation {
                        start: payload_bytes[0].start,
                        end: payload_bytes[1].end,
                        row: field_row,
                        class: class::ADDRESS,
                        text: format!("Start: 0x{start_addr:04X}"),
                    });
                    out(Annotation {
                        start: payload_bytes[2].start,
                        end: payload_bytes[3].end,
                        row: field_row,
                        class: class::DATA,
                        text: format!("Qty: {qty}"),
                    });
                    out(Annotation {
                        start: payload_bytes[4].start,
                        end: payload_bytes[4].end,
                        row: field_row,
                        class: class::CONTROL,
                        text: format!("Byte Count: {bc}"),
                    });
                    if !data.is_empty() {
                        out(Annotation {
                            start: payload_bytes[5].start,
                            end: payload_bytes.last().unwrap().end,
                            row: field_row,
                            class: class::DATA,
                            text: format!("Coils: {}", format_hex_bytes(data, 16)),
                        });
                    }
                    format!("FC0F Write Coils @0x{start_addr:04X} ×{qty} [{}]", format_hex_bytes(data, 6))
                } else if payload.len() == 4 {
                    let start_addr = u16::from_be_bytes([payload[0], payload[1]]);
                    let qty = u16::from_be_bytes([payload[2], payload[3]]);
                    out(Annotation {
                        start: payload_bytes[0].start,
                        end: payload_bytes[1].end,
                        row: field_row,
                        class: class::ADDRESS,
                        text: format!("Start: 0x{start_addr:04X}"),
                    });
                    out(Annotation {
                        start: payload_bytes[2].start,
                        end: payload_bytes[3].end,
                        row: field_row,
                        class: class::DATA,
                        text: format!("Qty: {qty}"),
                    });
                    format!("FC0F Resp @0x{start_addr:04X} ×{qty}")
                } else {
                    format!("FC0F Write Coils [{}]", format_hex_bytes(payload, 8))
                }
            }
            0x10 => {
                // Write Multiple Registers
                // Request: [start(2), qty(2), byte_count(1), data(bc)]
                // Response: [start(2), qty(2)]
                *last_req = None;
                if payload.len() >= 5 && (payload[4] as usize) + 5 == payload.len() {
                    let start_addr = u16::from_be_bytes([payload[0], payload[1]]);
                    let qty = u16::from_be_bytes([payload[2], payload[3]]);
                    let bc = payload[4] as usize;
                    let data = &payload[5..];
                    out(Annotation {
                        start: payload_bytes[0].start,
                        end: payload_bytes[1].end,
                        row: field_row,
                        class: class::ADDRESS,
                        text: format!("Start: 0x{start_addr:04X}"),
                    });
                    out(Annotation {
                        start: payload_bytes[2].start,
                        end: payload_bytes[3].end,
                        row: field_row,
                        class: class::DATA,
                        text: format!("Qty: {qty}"),
                    });
                    out(Annotation {
                        start: payload_bytes[4].start,
                        end: payload_bytes[4].end,
                        row: field_row,
                        class: class::CONTROL,
                        text: format!("Byte Count: {bc}"),
                    });
                    let reg_count = data.len() / 2;
                    for i in 0..reg_count.min(16) {
                        let reg = u16::from_be_bytes([data[i * 2], data[i * 2 + 1]]);
                        out(Annotation {
                            start: payload_bytes[5 + i * 2].start,
                            end: payload_bytes[6 + i * 2].end,
                            row: field_row,
                            class: class::DATA,
                            text: format!("Reg[{i}]: 0x{reg:04X} ({reg})"),
                        });
                    }
                    format!(
                        "FC10 Write Regs @0x{start_addr:04X} ×{qty} [{}]",
                        format_regs_preview(data, 6)
                    )
                } else if payload.len() == 4 {
                    let start_addr = u16::from_be_bytes([payload[0], payload[1]]);
                    let qty = u16::from_be_bytes([payload[2], payload[3]]);
                    out(Annotation {
                        start: payload_bytes[0].start,
                        end: payload_bytes[1].end,
                        row: field_row,
                        class: class::ADDRESS,
                        text: format!("Start: 0x{start_addr:04X}"),
                    });
                    out(Annotation {
                        start: payload_bytes[2].start,
                        end: payload_bytes[3].end,
                        row: field_row,
                        class: class::DATA,
                        text: format!("Qty: {qty}"),
                    });
                    format!("FC10 Resp @0x{start_addr:04X} ×{qty}")
                } else {
                    format!("FC10 Write Regs [{}]", format_hex_bytes(payload, 8))
                }
            }
            0x08 if payload.len() >= 2 => {
                *last_req = None;
                let sub = u16::from_be_bytes([payload[0], payload[1]]);
                out(Annotation {
                    start: payload_bytes[0].start,
                    end: payload_bytes[1].end,
                    row: field_row,
                    class: class::CONTROL,
                    text: format!("Sub-function: 0x{sub:04X}"),
                });
                if payload.len() > 2 {
                    out(Annotation {
                        start: payload_bytes[2].start,
                        end: payload_bytes.last().unwrap().end,
                        row: field_row,
                        class: class::DATA,
                        text: format!("Data: {}", format_hex_bytes(&payload[2..], 12)),
                    });
                }
                format!("FC08 Diagnostics sub=0x{sub:04X}")
            }
            0x16 if payload.len() == 6 => {
                *last_req = None;
                let addr = u16::from_be_bytes([payload[0], payload[1]]);
                let and_m = u16::from_be_bytes([payload[2], payload[3]]);
                let or_m = u16::from_be_bytes([payload[4], payload[5]]);
                out(Annotation {
                    start: payload_bytes[0].start,
                    end: payload_bytes[1].end,
                    row: field_row,
                    class: class::ADDRESS,
                    text: format!("Reg: 0x{addr:04X}"),
                });
                out(Annotation {
                    start: payload_bytes[2].start,
                    end: payload_bytes[3].end,
                    row: field_row,
                    class: class::DATA,
                    text: format!("AND: 0x{and_m:04X}"),
                });
                out(Annotation {
                    start: payload_bytes[4].start,
                    end: payload_bytes[5].end,
                    row: field_row,
                    class: class::DATA,
                    text: format!("OR: 0x{or_m:04X}"),
                });
                format!("FC16 Mask Write @0x{addr:04X} AND=0x{and_m:04X} OR=0x{or_m:04X}")
            }
            _ => {
                *last_req = None;
                if !payload.is_empty() {
                    out(Annotation {
                        start: payload_bytes[0].start,
                        end: payload_bytes.last().unwrap().end,
                        row: field_row,
                        class: class::DATA,
                        text: format!("Data: {}", format_hex_bytes(payload, 16)),
                    });
                }
                if payload.is_empty() {
                    format!("FC{fc:02X} {}", function_short_name(fc))
                } else {
                    format!("FC{fc:02X} {} [{}]", function_short_name(fc), format_hex_bytes(payload, 8))
                }
            }
        }
    };

    // Field 4: CRC-16/Modbus (wire order: low byte, high byte)
    let crc_start = frame[frame.len() - 2].start;
    let crc_end = frame[frame.len() - 1].end;
    if crc_ok {
        out(Annotation {
            start: crc_start,
            end: crc_end,
            row: field_row,
            class: class::ACK,
            text: format!("CRC16: 0x{got_crc:04X} (OK)"),
        });
    } else {
        out(Annotation {
            start: crc_start,
            end: crc_end,
            row: field_row,
            class: class::ERROR,
            text: format!("CRC16: 0x{got_crc:04X} (ERR, exp 0x{calc_crc:04X})"),
        });
        out(Annotation {
            start: crc_start,
            end: crc_end,
            row: err_row,
            class: class::ERROR,
            text: format!("CRC-16 mismatch: got 0x{got_crc:04X}, expected 0x{calc_crc:04X}"),
        });
    }

    let crc_tag = if crc_ok {
        "CRC OK".to_string()
    } else {
        format!("CRC ERR got 0x{got_crc:04X} exp 0x{calc_crc:04X}")
    };
    out(Annotation {
        start: f_start,
        end: f_end,
        row: frame_row,
        class: frame_class,
        text: format!("{slave_str} · {pdu_summary} ({crc_tag})"),
    });
}

fn decode_channel_frames(
    c: &ModbusRtuConfig,
    s: &Snapshot,
    ch: u8,
    frame_row: u8,
    field_row: u8,
    err_row: u8,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
) {
    let bytes = decode_serial_bytes(c, s, ch, err_row, cancel, out);
    if bytes.is_empty() {
        return;
    }

    let par_bits = if c.parity == Parity::None { 0.0 } else { 1.0 };
    let char_bits = 1.0 + 8.0 + par_bits + c.stop_bits.max(0.0);
    let spb = s.meta.samplerate as f64 / c.baud;
    let gap_chars = if c.frame_gap_chars.is_finite() && c.frame_gap_chars > 0.0 {
        c.frame_gap_chars
    } else {
        3.5
    };
    let gap_samples = (gap_chars * char_bits * spb).round().max(1.0) as u64;

    let mut cur: Vec<SerialByte> = Vec::new();
    let mut last_req: Option<PendingReq> = None;

    for b in bytes {
        if let Some(prev) = cur.last() {
            if b.start.saturating_sub(prev.end) >= gap_samples {
                decode_adu(&cur, frame_row, field_row, err_row, &mut last_req, out);
                cur.clear();
            }
        }
        cur.push(b);
    }
    if !cur.is_empty() {
        decode_adu(&cur, frame_row, field_row, err_row, &mut last_req, out);
    }
}

pub fn decode(c: &ModbusRtuConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    if let Some(tx_ch) = c.tx {
        decode_channel_frames(c, s, c.channel, 0, 1, 4, cancel, out);
        decode_channel_frames(c, s, tx_ch, 2, 3, 4, cancel, out);
    } else {
        decode_channel_frames(c, s, c.channel, 0, 1, 2, cancel, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    fn emit_uart_byte(
        b: &mut Builder,
        ch: u8,
        byte: u8,
        spb: usize,
        parity: Parity,
        stop_bits: usize,
        invert: bool,
    ) {
        let level = |logic_high: bool| if invert { !logic_high } else { logic_high };
        // Start bit (logic 0)
        b.set(ch, level(false));
        b.hold(spb - 1);
        let mut ones = 0u32;
        for i in 0..8 {
            let bit = ((byte >> i) & 1) == 1;
            ones += bit as u32;
            b.set(ch, level(bit));
            b.hold(spb - 1);
        }
        match parity {
            Parity::Even => {
                b.set(ch, level(ones % 2 == 1));
                b.hold(spb - 1);
            }
            Parity::Odd => {
                b.set(ch, level(ones % 2 == 0));
                b.hold(spb - 1);
            }
            _ => {}
        }
        b.set(ch, level(true));
        b.hold(spb * stop_bits - 1);
    }

    fn emit_modbus_frame(
        b: &mut Builder,
        ch: u8,
        pdu_with_addr: &[u8],
        spb: usize,
        parity: Parity,
        stop_bits: usize,
        invert: bool,
        corrupt_crc: bool,
    ) {
        let mut crc = crc16_modbus(pdu_with_addr);
        if corrupt_crc {
            crc ^= 0x00FF;
        }
        let mut full = pdu_with_addr.to_vec();
        full.push((crc & 0xFF) as u8);
        full.push((crc >> 8) as u8);
        for &byte in &full {
            emit_uart_byte(b, ch, byte, spb, parity, stop_bits, invert);
        }
        // 5-character silent gap (> 3.5 char T3.5)
        b.hold(spb * 55);
    }

    #[test]
    fn crc16_modbus_matches_standard_vectors() {
        // Known Modbus RTU vectors from real captures & spec
        assert_eq!(crc16_modbus(&[0x01, 0x03, 0x00, 0x63, 0x00, 0x01]), 0x1474);
        assert_eq!(crc16_modbus(&[0x01, 0x03, 0x02, 0x02, 0x01]), 0xE478);
        assert_eq!(crc16_modbus(&[0xF7, 0x03, 0x00, 0x00, 0x00, 0x02]), 0x9DD0);
        assert_eq!(crc16_modbus(b"123456789"), 0x4B37);
    }

    #[test]
    fn decodes_request_response_write_and_exception_frames() {
        // 1 MHz sample rate, 100 kbaud -> spb = 10, 8E1
        let spb = 10;
        let mut b = Builder::new(0x01); // ch0 idle high
        // 1) FC03 Read Holding Registers: Slave 1, @0x0063, qty 2
        emit_modbus_frame(&mut b, 0, &[0x01, 0x03, 0x00, 0x63, 0x00, 0x02], spb, Parity::Even, 1, false, false);
        // 2) FC03 Response: Slave 1, 4 bytes = [0x1234, 0xABCD]
        emit_modbus_frame(&mut b, 0, &[0x01, 0x03, 0x04, 0x12, 0x34, 0xAB, 0xCD], spb, Parity::Even, 1, false, false);
        // 3) FC06 Write Single Register: Broadcast 0, @0x0010 = 0x0042
        emit_modbus_frame(&mut b, 0, &[0x00, 0x06, 0x00, 0x10, 0x00, 0x42], spb, Parity::Even, 1, false, false);
        // 4) FC10 Write Multiple Registers Request: Slave 5, @0x0100, qty 2, 4 bytes
        emit_modbus_frame(
            &mut b,
            0,
            &[0x05, 0x10, 0x01, 0x00, 0x00, 0x02, 0x04, 0x00, 0x0A, 0x01, 0x02],
            spb,
            Parity::Even,
            1,
            false,
            false,
        );
        // 5) Exception response: Slave 1, FC03 | 0x80 = 0x83, Illegal Data Address (0x02)
        emit_modbus_frame(&mut b, 0, &[0x01, 0x83, 0x02], spb, Parity::Even, 1, false, false);

        let snap = b.snap(1_000_000);
        let cfg = ModbusRtuConfig {
            channel: 0,
            tx: None,
            baud: 100_000.0,
            parity: Parity::Even,
            stop_bits: 1.0,
            invert: false,
            frame_gap_chars: 3.5,
        };
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let frames: Vec<&Annotation> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 5, "frames: {frames:?}");
        assert!(frames[0].text.contains("Slave 1") && frames[0].text.contains("FC03") && frames[0].text.contains("0x0063") && frames[0].text.contains("CRC OK"));
        assert!(frames[1].text.contains("FC03 Resp") && frames[1].text.contains("0x1234") && frames[1].text.contains("0xABCD") && frames[1].text.contains("CRC OK"));
        assert!(frames[2].text.contains("Broadcast (0)") && frames[2].text.contains("FC06") && frames[2].text.contains("0x0042"));
        assert!(frames[3].text.contains("Slave 5") && frames[3].text.contains("FC10") && frames[3].text.contains("0x000A") && frames[3].text.contains("0x0102"));
        assert!(frames[4].text.contains("Exception") && frames[4].text.contains("Illegal Data Address") && frames[4].text.contains("CRC OK"));
        assert_eq!(frames[4].class, class::WARN);

        let errs: Vec<&Annotation> = anns.iter().filter(|a| a.row == 2).collect();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].text.contains("Illegal Data Address"));
    }

    #[test]
    fn flags_crc_error_and_supports_inverted_dual_channel() {
        let spb = 10;
        // Inverted RS-232 idle = 0 on ch0 (RX) and ch1 (TX)
        let mut b = Builder::new(0x00);
        // TX (ch1): valid FC01 Read Coils
        emit_modbus_frame(&mut b, 1, &[0x01, 0x01, 0x00, 0x03, 0x00, 0x01], spb, Parity::Even, 1, true, false);
        // RX (ch0): corrupted CRC response
        emit_modbus_frame(&mut b, 0, &[0x01, 0x01, 0x01, 0x01], spb, Parity::Even, 1, true, true);

        let snap = b.snap(1_000_000);
        let cfg = ModbusRtuConfig {
            channel: 0,
            tx: Some(1),
            baud: 100_000.0,
            parity: Parity::Even,
            stop_bits: 1.0,
            invert: true,
            frame_gap_chars: 3.5,
        };
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let tx_frames: Vec<&Annotation> = anns.iter().filter(|a| a.row == 2).collect();
        let rx_frames: Vec<&Annotation> = anns.iter().filter(|a| a.row == 0).collect();
        let errs: Vec<&Annotation> = anns.iter().filter(|a| a.row == 4).collect();
        assert_eq!(tx_frames.len(), 1);
        assert!(tx_frames[0].text.contains("FC01") && tx_frames[0].text.contains("CRC OK"));
        assert_eq!(rx_frames.len(), 1);
        assert_eq!(rx_frames[0].class, class::ERROR);
        assert!(rx_frames[0].text.contains("CRC ERR"));
        assert!(errs.iter().any(|e| e.text.contains("CRC-16 mismatch")));
    }

    #[test]
    fn decodes_fc05_fc0f_fc16_short_frame_and_public_dump_vectors() {
        // Exact frame vectors verified against public sigrok-dumps (flowmeter Slave 247 & wizmodbus Slave 1)
        let spb = 10;
        let mut b = Builder::new(0x01);
        // Flowmeter: F7 03 00 00 00 02 (CRC 0x9DD0 -> wire D0 9D)
        emit_modbus_frame(&mut b, 0, &[0xF7, 0x03, 0x00, 0x00, 0x00, 0x02], spb, Parity::None, 1, false, false);
        // Flowmeter resp: F7 03 04 00 00 00 03
        emit_modbus_frame(&mut b, 0, &[0xF7, 0x03, 0x04, 0x00, 0x00, 0x00, 0x03], spb, Parity::None, 1, false, false);
        // FC05 Write Single Coil ON
        emit_modbus_frame(&mut b, 0, &[0x01, 0x05, 0x00, 0xAC, 0xFF, 0x00], spb, Parity::None, 1, false, false);
        // FC0F Write Multiple Coils (10 coils = 2 bytes)
        emit_modbus_frame(&mut b, 0, &[0x01, 0x0F, 0x00, 0x13, 0x00, 0x0A, 0x02, 0xCD, 0x01], spb, Parity::None, 1, false, false);
        // FC16 Mask Write Register
        emit_modbus_frame(&mut b, 0, &[0x01, 0x16, 0x00, 0x04, 0x00, 0xF2, 0x00, 0x25], spb, Parity::None, 1, false, false);
        // Short truncated frame (2 bytes) -> error
        emit_uart_byte(&mut b, 0, 0x01, spb, Parity::None, 1, false);
        emit_uart_byte(&mut b, 0, 0x03, spb, Parity::None, 1, false);
        b.hold(spb * 55);

        let snap = b.snap(1_000_000);
        let cfg = ModbusRtuConfig {
            channel: 0,
            tx: None,
            baud: 100_000.0,
            parity: Parity::None,
            stop_bits: 1.0,
            invert: false,
            frame_gap_chars: 3.5,
        };
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let frames: Vec<&Annotation> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 6, "{frames:?}");
        assert!(frames[0].text.contains("Slave 247") && frames[0].text.contains("0x0000") && frames[0].text.contains("CRC OK"));
        assert!(frames[1].text.contains("Slave 247") && frames[1].text.contains("0x0003") && frames[1].text.contains("CRC OK"));
        assert!(frames[2].text.contains("FC05 Write Coil") && frames[2].text.contains("= ON"));
        assert!(frames[3].text.contains("FC0F Write Coils") && frames[3].text.contains("×10"));
        assert!(frames[4].text.contains("FC16 Mask Write") && frames[4].text.contains("AND=0x00F2") && frames[4].text.contains("OR=0x0025"));
        assert_eq!(frames[5].class, class::ERROR);
        assert!(frames[5].text.contains("Short Modbus frame (2B)"));
    }
}
