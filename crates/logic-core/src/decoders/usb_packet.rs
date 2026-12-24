//! Clean-room MIT USB 1.x / 2.0 packet-layer decoder stacked on `usb_signalling`,
//! implemented strictly from the public USB 2.0 Specification (Chapter 8: Protocol Layer).
//!
//! Consumes `"usb_signalling"` `ProtocolFrame`s (`SOP`, `BIT`, `EOP`, `RESET`,
//! `KEEP-ALIVE`, `STUFF BIT ERROR`), verifies SYNC, PID + complement check,
//! token ADDR/ENDP/FRAME fields, data payload grouping, and CRC5 / CRC16 checksums,
//! and emits `"usb_packet"` `ProtocolFrame`s for `usb_request`.

use super::{class, fmt_value, Annotation, Format, ProtocolFrame};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsbPacketConfig {
    pub parent_id: Option<u32>,
    pub format: Format,
}

/// USB 2.0 §8.3.5.1 CRC5 over an 11-bit token/SOF field (LSB-first).
/// Generator polynomial G(x) = x^5 + x^2 + 1 (reflected 0x14), init 0x1F, XOR-out 0x1F.
pub fn usb_crc5(val11: u16) -> u8 {
    let mut crc: u8 = 0x1F;
    for i in 0..11 {
        let bit = ((val11 >> i) & 1) as u8;
        if ((crc ^ bit) & 1) != 0 {
            crc = (crc >> 1) ^ 0x14;
        } else {
            crc >>= 1;
        }
    }
    crc ^ 0x1F
}

/// USB 2.0 §8.3.5.1 CRC5 over an arbitrary number of LSB-first bits (e.g. 19-bit SPLIT body).
pub fn usb_crc5_bits(bits: &[u8]) -> u8 {
    let mut crc: u8 = 0x1F;
    for &b in bits {
        let bit = b & 1;
        if ((crc ^ bit) & 1) != 0 {
            crc = (crc >> 1) ^ 0x14;
        } else {
            crc >>= 1;
        }
    }
    crc ^ 0x1F
}

/// USB 2.0 §8.3.5.2 CRC16 over packet payload bytes (LSB-first).
/// Generator polynomial G(x) = x^16 + x^15 + x^2 + 1 (reflected 0xA001), init 0xFFFF, XOR-out 0xFFFF.
pub fn usb_crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= byte as u16;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xA001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc ^ 0xFFFF
}

/// USB 2.0 Table 8-1 PID names indexed by the 4-bit PID value (`PID3..PID0`).
fn pid_name(pid_lo: u8) -> &'static str {
    match pid_lo & 0x0F {
        0x1 => "OUT",
        0x9 => "IN",
        0x5 => "SOF",
        0xD => "SETUP",
        0x3 => "DATA0",
        0xB => "DATA1",
        0x7 => "DATA2",
        0xF => "MDATA",
        0x2 => "ACK",
        0xA => "NAK",
        0xE => "STALL",
        0x6 => "NYET",
        0xC => "PRE",
        0x8 => "SPLIT",
        0x4 => "PING",
        0x0 => "EXT",
        _ => "UNKNOWN",
    }
}

#[inline]
fn bits_to_u32_le(bits: &[(u8, u64, u64)]) -> u32 {
    let mut v = 0u32;
    for (i, &(b, _, _)) in bits.iter().enumerate() {
        v |= ((b & 1) as u32) << i;
    }
    v
}

#[inline]
fn fmt_databyte(byte: u8, fmt: Format) -> String {
    match fmt {
        Format::Hex => format!("{byte:02X}"),
        other => fmt_value(byte as u32, 8, other),
    }
}

fn finalize_packet(
    c: &UsbPacketConfig,
    pkt_start: u64,
    pkt_end: u64,
    bits: &[(u8, u64, u64)],
    had_stuff_error: bool,
    rows: &mut [Vec<Annotation>],
    frames: &mut Vec<ProtocolFrame>,
) {
    if bits.len() < 8 {
        rows[2].push(Annotation {
            start: pkt_start,
            end: pkt_end,
            row: 2,
            class: class::ERROR,
            text: format!("Truncated packet ({} bits)", bits.len()),
        });
        return;
    }

    // 1. SYNC field (8 bits: 00000001 for LS/FS).
    let sync_bits = &bits[0..8];
    let sync_start = sync_bits[0].1;
    let sync_end = sync_bits[7].2;
    let sync_str: String = sync_bits.iter().map(|&(b, _, _)| if b != 0 { '1' } else { '0' }).collect();
    let sync_ok = sync_str == "00000001";
    rows[1].push(Annotation {
        start: sync_start,
        end: sync_end,
        row: 1,
        class: if sync_ok { class::CONTROL } else { class::ERROR },
        text: format!("SYNC: {sync_str}"),
    });
    if !sync_ok {
        rows[2].push(Annotation {
            start: sync_start,
            end: sync_end,
            row: 2,
            class: class::ERROR,
            text: format!("Invalid SYNC: {sync_str}"),
        });
    }

    if bits.len() < 16 {
        rows[2].push(Annotation {
            start: pkt_start,
            end: pkt_end,
            row: 2,
            class: class::ERROR,
            text: format!("Missing PID ({} bits)", bits.len()),
        });
        return;
    }

    // 2. PID field (4-bit PID + 4-bit bitwise complement).
    let pid_bits = &bits[8..16];
    let pid_start = pid_bits[0].1;
    let pid_end = pid_bits[7].2;
    let pid_lo = bits_to_u32_le(&pid_bits[0..4]) as u8;
    let pid_hi = bits_to_u32_le(&pid_bits[4..8]) as u8;
    let pid_ok = pid_hi == (!pid_lo & 0x0F);

    if !pid_ok {
        let raw_pid = pid_lo | (pid_hi << 4);
        rows[1].push(Annotation {
            start: pid_start,
            end: pid_end,
            row: 1,
            class: class::ERROR,
            text: format!("PID: INVALID (0x{raw_pid:02X})"),
        });
        rows[2].push(Annotation {
            start: pid_start,
            end: pid_end,
            row: 2,
            class: class::ERROR,
            text: format!("PID complement error (0x{pid_lo:X} vs ~0x{pid_hi:X})"),
        });
        rows[0].push(Annotation {
            start: pkt_start,
            end: pkt_end,
            row: 0,
            class: class::ERROR,
            text: format!("INVALID PID 0x{raw_pid:02X}"),
        });
        return;
    }

    let pname = pid_name(pid_lo);
    rows[1].push(Annotation {
        start: pid_start,
        end: pid_end,
        row: 1,
        class: class::CONTROL,
        text: format!("PID: {pname}"),
    });

    let rem = &bits[16..];
    match pid_lo {
        // Token packets: OUT, IN, SETUP, PING (ADDR[7] + ENDP[4] + CRC5[5])
        0x1 | 0x9 | 0xD | 0x4 => {
            if rem.len() != 16 {
                rows[2].push(Annotation {
                    start: pkt_start,
                    end: pkt_end,
                    row: 2,
                    class: class::ERROR,
                    text: format!("{pname}: expected 16 body bits, got {}", rem.len()),
                });
                rows[0].push(Annotation {
                    start: pkt_start,
                    end: pkt_end,
                    row: 0,
                    class: class::ERROR,
                    text: format!("{pname} (truncated)"),
                });
                return;
            }
            let addr = bits_to_u32_le(&rem[0..7]) as u8;
            let ep = bits_to_u32_le(&rem[7..11]) as u8;
            let crc_got = bits_to_u32_le(&rem[11..16]) as u8;
            let val11 = ((ep as u16) << 7) | (addr as u16);
            let crc_exp = usb_crc5(val11);
            let crc_ok = crc_got == crc_exp && !had_stuff_error;

            rows[1].push(Annotation {
                start: rem[0].1,
                end: rem[6].2,
                row: 1,
                class: class::ADDRESS,
                text: format!("Address: {addr}"),
            });
            rows[1].push(Annotation {
                start: rem[7].1,
                end: rem[10].2,
                row: 1,
                class: class::ADDRESS,
                text: format!("Endpoint: {ep}"),
            });
            rows[1].push(Annotation {
                start: rem[11].1,
                end: rem[15].2,
                row: 1,
                class: if crc_got == crc_exp { class::ACK } else { class::ERROR },
                text: format!("CRC5: 0x{crc_got:02X}"),
            });
            if crc_got != crc_exp {
                rows[2].push(Annotation {
                    start: rem[11].1,
                    end: rem[15].2,
                    row: 2,
                    class: class::ERROR,
                    text: format!("CRC5 mismatch: got 0x{crc_got:02X}, expected 0x{crc_exp:02X}"),
                });
            }

            rows[0].push(Annotation {
                start: pkt_start,
                end: pkt_end,
                row: 0,
                class: if crc_ok { class::ADDRESS } else { class::ERROR },
                text: format!("{pname} ADDR {addr} EP {ep}"),
            });
            frames.push(ProtocolFrame {
                start: pkt_start,
                end: pkt_end,
                data: json!(["PACKET", {
                    "pid": pname,
                    "addr": addr,
                    "ep": ep,
                    "crc5": crc_got,
                    "crc_ok": crc_ok,
                }]),
            });
        }

        // SOF token: FRAME[11] + CRC5[5]
        0x5 => {
            if rem.len() != 16 {
                rows[2].push(Annotation {
                    start: pkt_start,
                    end: pkt_end,
                    row: 2,
                    class: class::ERROR,
                    text: format!("SOF: expected 16 body bits, got {}", rem.len()),
                });
                rows[0].push(Annotation {
                    start: pkt_start,
                    end: pkt_end,
                    row: 0,
                    class: class::ERROR,
                    text: "SOF (truncated)".into(),
                });
                return;
            }
            let frame_num = bits_to_u32_le(&rem[0..11]) as u16;
            let crc_got = bits_to_u32_le(&rem[11..16]) as u8;
            let crc_exp = usb_crc5(frame_num);
            let crc_ok = crc_got == crc_exp && !had_stuff_error;

            rows[1].push(Annotation {
                start: rem[0].1,
                end: rem[10].2,
                row: 1,
                class: class::DATA,
                text: format!("Frame: {frame_num}"),
            });
            rows[1].push(Annotation {
                start: rem[11].1,
                end: rem[15].2,
                row: 1,
                class: if crc_got == crc_exp { class::ACK } else { class::ERROR },
                text: format!("CRC5: 0x{crc_got:02X}"),
            });
            if crc_got != crc_exp {
                rows[2].push(Annotation {
                    start: rem[11].1,
                    end: rem[15].2,
                    row: 2,
                    class: class::ERROR,
                    text: format!("CRC5 mismatch: got 0x{crc_got:02X}, expected 0x{crc_exp:02X}"),
                });
            }

            rows[0].push(Annotation {
                start: pkt_start,
                end: pkt_end,
                row: 0,
                class: if crc_ok { class::CONTROL } else { class::ERROR },
                text: format!("SOF {frame_num}"),
            });
            frames.push(ProtocolFrame {
                start: pkt_start,
                end: pkt_end,
                data: json!(["PACKET", {
                    "pid": "SOF",
                    "frame": frame_num,
                    "crc5": crc_got,
                    "crc_ok": crc_ok,
                }]),
            });
        }

        // Data packets: DATA0, DATA1, DATA2, MDATA (N*8 payload bits + CRC16[16])
        0x3 | 0xB | 0x7 | 0xF => {
            if rem.len() < 16 || (rem.len() - 16) % 8 != 0 {
                rows[2].push(Annotation {
                    start: pkt_start,
                    end: pkt_end,
                    row: 2,
                    class: class::ERROR,
                    text: format!("{pname}: invalid payload bit length ({} bits)", rem.len()),
                });
                rows[0].push(Annotation {
                    start: pkt_start,
                    end: pkt_end,
                    row: 0,
                    class: class::ERROR,
                    text: format!("{pname} (malformed)"),
                });
                return;
            }
            let data_bits_len = rem.len() - 16;
            let nbytes = data_bits_len / 8;
            let mut payload = Vec::with_capacity(nbytes);
            for i in 0..nbytes {
                let slice = &rem[i * 8..(i + 1) * 8];
                let byte = bits_to_u32_le(slice) as u8;
                payload.push(byte);
                rows[1].push(Annotation {
                    start: slice[0].1,
                    end: slice[7].2,
                    row: 1,
                    class: class::DATA,
                    text: format!("Databyte: {}", fmt_databyte(byte, c.format)),
                });
            }

            let crc_slice = &rem[data_bits_len..];
            let crc_got = bits_to_u32_le(crc_slice) as u16;
            let crc_exp = usb_crc16(&payload);
            let crc_ok = crc_got == crc_exp && !had_stuff_error;

            rows[1].push(Annotation {
                start: crc_slice[0].1,
                end: crc_slice[15].2,
                row: 1,
                class: if crc_got == crc_exp { class::ACK } else { class::ERROR },
                text: format!("CRC16: 0x{crc_got:04X}"),
            });
            if crc_got != crc_exp {
                rows[2].push(Annotation {
                    start: crc_slice[0].1,
                    end: crc_slice[15].2,
                    row: 2,
                    class: class::ERROR,
                    text: format!("CRC16 mismatch: got 0x{crc_got:04X}, expected 0x{crc_exp:04X}"),
                });
            }

            let summary = if payload.is_empty() {
                format!("{pname} []")
            } else {
                let hex_str = payload
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("{pname} [ {hex_str} ]")
            };
            rows[0].push(Annotation {
                start: pkt_start,
                end: pkt_end,
                row: 0,
                class: if crc_ok { class::DATA } else { class::ERROR },
                text: summary,
            });
            frames.push(ProtocolFrame {
                start: pkt_start,
                end: pkt_end,
                data: json!(["PACKET", {
                    "pid": pname,
                    "data": payload,
                    "crc16": crc_got,
                    "crc_ok": crc_ok,
                }]),
            });
        }

        // Handshake packets: ACK, NAK, STALL, NYET (0 body bits)
        0x2 | 0xA | 0xE | 0x6 => {
            if !rem.is_empty() {
                rows[2].push(Annotation {
                    start: pkt_start,
                    end: pkt_end,
                    row: 2,
                    class: class::WARN,
                    text: format!("{pname}: unexpected {} trailing bits", rem.len()),
                });
            }
            let cls = match pid_lo {
                0x2 => class::ACK,
                0xE => class::ERROR,
                _ => class::CONTROL,
            };
            rows[0].push(Annotation {
                start: pkt_start,
                end: pkt_end,
                row: 0,
                class: cls,
                text: pname.into(),
            });
            frames.push(ProtocolFrame {
                start: pkt_start,
                end: pkt_end,
                data: json!(["PACKET", {
                    "pid": pname,
                    "crc_ok": !had_stuff_error && rem.is_empty(),
                }]),
            });
        }

        // SPLIT special packet: HubAddr[7] + SC[1] + Port[7] + S[1] + E[1] + ET[2] + CRC5[5] = 24 bits
        0x8 => {
            if rem.len() == 24 {
                let hub_addr = bits_to_u32_le(&rem[0..7]) as u8;
                let sc = rem[7].0;
                let port = bits_to_u32_le(&rem[8..15]) as u8;
                let s_bit = rem[15].0;
                let e_bit = rem[16].0;
                let et = bits_to_u32_le(&rem[17..19]) as u8;
                let crc_got = bits_to_u32_le(&rem[19..24]) as u8;
                let raw19: Vec<u8> = rem[0..19].iter().map(|&(b, _, _)| b).collect();
                let crc_exp = usb_crc5_bits(&raw19);
                let crc_ok = crc_got == crc_exp && !had_stuff_error;

                rows[1].push(Annotation {
                    start: rem[0].1,
                    end: rem[6].2,
                    row: 1,
                    class: class::ADDRESS,
                    text: format!("Hub: {hub_addr}"),
                });
                rows[1].push(Annotation {
                    start: rem[8].1,
                    end: rem[14].2,
                    row: 1,
                    class: class::ADDRESS,
                    text: format!("Port: {port}"),
                });
                rows[1].push(Annotation {
                    start: rem[19].1,
                    end: rem[23].2,
                    row: 1,
                    class: if crc_got == crc_exp { class::ACK } else { class::ERROR },
                    text: format!("CRC5: 0x{crc_got:02X}"),
                });
                if crc_got != crc_exp {
                    rows[2].push(Annotation {
                        start: rem[19].1,
                        end: rem[23].2,
                        row: 2,
                        class: class::ERROR,
                        text: format!("CRC5 mismatch: got 0x{crc_got:02X}, expected 0x{crc_exp:02X}"),
                    });
                }
                let sc_str = if sc == 0 { "SSPLIT" } else { "CSPLIT" };
                rows[0].push(Annotation {
                    start: pkt_start,
                    end: pkt_end,
                    row: 0,
                    class: if crc_ok { class::CONTROL } else { class::ERROR },
                    text: format!("{sc_str} HUB {hub_addr} PORT {port}"),
                });
                frames.push(ProtocolFrame {
                    start: pkt_start,
                    end: pkt_end,
                    data: json!(["PACKET", {
                        "pid": "SPLIT",
                        "hub_addr": hub_addr,
                        "sc": sc,
                        "port": port,
                        "s": s_bit,
                        "e": e_bit,
                        "et": et,
                        "crc5": crc_got,
                        "crc_ok": crc_ok,
                    }]),
                });
            } else {
                rows[2].push(Annotation {
                    start: pkt_start,
                    end: pkt_end,
                    row: 2,
                    class: class::ERROR,
                    text: format!("SPLIT: expected 24 body bits, got {}", rem.len()),
                });
                rows[0].push(Annotation {
                    start: pkt_start,
                    end: pkt_end,
                    row: 0,
                    class: class::ERROR,
                    text: "SPLIT (truncated)".into(),
                });
            }
        }

        // PRE / ERR / EXT
        _ => {
            rows[0].push(Annotation {
                start: pkt_start,
                end: pkt_end,
                row: 0,
                class: class::CONTROL,
                text: pname.into(),
            });
            frames.push(ProtocolFrame {
                start: pkt_start,
                end: pkt_end,
                data: json!(["PACKET", {
                    "pid": pname,
                    "crc_ok": !had_stuff_error,
                }]),
            });
        }
    }
}

pub fn decode_stacked(
    c: &UsbPacketConfig,
    parent_frames: &[ProtocolFrame],
    cancel: &AtomicBool,
    rows: &mut [Vec<Annotation>],
    frames: &mut Vec<ProtocolFrame>,
) {
    let mut in_packet = false;
    let mut pkt_start = 0u64;
    let mut bits: Vec<(u8, u64, u64)> = Vec::with_capacity(560);
    let mut had_stuff_error = false;

    for (idx, f) in parent_frames.iter().enumerate() {
        if idx % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(tag) = f.data.get(0).and_then(|v| v.as_str()) else {
            continue;
        };
        match tag {
            "SOP" => {
                in_packet = true;
                pkt_start = f.start;
                bits.clear();
                had_stuff_error = false;
            }
            "BIT" => {
                if !in_packet {
                    continue;
                }
                let val = match f.data.get(1) {
                    Some(serde_json::Value::String(s)) => u8::from(s == "1"),
                    Some(serde_json::Value::Number(n)) => u8::from(n.as_u64().unwrap_or(0) != 0),
                    Some(serde_json::Value::Bool(b)) => u8::from(*b),
                    _ => continue,
                };
                bits.push((val, f.start, f.end));
            }
            "STUFF BIT ERROR" => {
                if in_packet {
                    had_stuff_error = true;
                    rows[2].push(Annotation {
                        start: f.start,
                        end: f.end,
                        row: 2,
                        class: class::ERROR,
                        text: "Stuff bit error".into(),
                    });
                }
            }
            "EOP" => {
                if in_packet {
                    finalize_packet(c, pkt_start, f.end, &bits, had_stuff_error, rows, frames);
                    in_packet = false;
                    bits.clear();
                    had_stuff_error = false;
                }
            }
            "RESET" => {
                in_packet = false;
                bits.clear();
                had_stuff_error = false;
                frames.push(ProtocolFrame {
                    start: f.start,
                    end: f.end,
                    data: json!(["RESET", null]),
                });
            }
            "KEEP-ALIVE" => {
                in_packet = false;
                bits.clear();
                had_stuff_error = false;
                frames.push(ProtocolFrame {
                    start: f.start,
                    end: f.end,
                    data: json!(["KEEP-ALIVE", null]),
                });
            }
            "SE1" => {
                if in_packet {
                    rows[2].push(Annotation {
                        start: f.start,
                        end: f.end,
                        row: 2,
                        class: class::ERROR,
                        text: "Illegal SE1 in packet".into(),
                    });
                    in_packet = false;
                    bits.clear();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::usb_signalling::{test_helpers::UsbWaveBuilder, UsbSignallingConfig};
    use crate::decoders::DecoderConfig;

    #[test]
    fn verifies_usb20_crc5_and_crc16_vectors() {
        // USB 2.0 §8.3.5 known-good test vectors
        assert_eq!(usb_crc5(770), 0x1A);
        assert_eq!(usb_crc5(771), 0x05);
        assert_eq!(usb_crc5((1 << 7) | 2), 0x03);
        assert_eq!(usb_crc5(1128), 0x02);
        assert_eq!(usb_crc16(&[0x00, 0xFA, 0x00, 0x00]), 0xEADF);
        assert_eq!(usb_crc16(&[0x00, 0x01, 0x00, 0x00]), 0x1BAE);
    }

    #[test]
    fn decodes_sof_in_data_ack_and_detects_bad_crc_and_bad_pid() {
        let mut w = UsbWaveBuilder::new(1, 0, false, 100_000_000);
        // Valid SOF 770, IN ADDR 2 EP 1, DATA0 [00 FA 00 00], ACK
        w.push_token(0x5, 770);
        w.push_token(0x9, (1 << 7) | 2);
        w.push_data(0x3, &[0x00, 0xFA, 0x00, 0x00]);
        w.push_handshake(0x2);
        // Corrupted PID complement: 0x03 with check 0x03 instead of 0x0C
        w.push_packet_bits(&[1, 1, 0, 0, 1, 1, 0, 0], false);
        // Corrupted CRC5 on IN ADDR 2 EP 1 (flip lowest CRC5 bit)
        {
            let mut bits = Vec::new();
            let pid_byte = 0x9u8 | ((!0x9u8 & 0xF) << 4);
            for i in 0..8 {
                bits.push((pid_byte >> i) & 1);
            }
            let val11 = (1u16 << 7) | 2;
            for i in 0..11 {
                bits.push(((val11 >> i) & 1) as u8);
            }
            let bad_crc = usb_crc5(val11) ^ 1;
            for i in 0..5 {
                bits.push((bad_crc >> i) & 1);
            }
            w.push_packet_bits(&bits, false);
        }

        let snap = w.snapshot();
        let cancel = AtomicBool::new(false);
        let sig_cfg = DecoderConfig::UsbSignalling(UsbSignallingConfig {
            dp: 1,
            dm: 0,
            signalling: "full-speed".into(),
        });
        let (_, sig_frames) = sig_cfg.decode_with_frames(&snap, &cancel);

        let pkt_cfg = DecoderConfig::UsbPacket(UsbPacketConfig {
            parent_id: Some(1),
            format: Format::Hex,
        });
        assert!(pkt_cfg.is_stacked());
        assert_eq!(pkt_cfg.input_protocol(), Some("usb_signalling"));
        assert_eq!(pkt_cfg.output_protocol(), Some("usb_packet"));

        let (rows, pkt_frames) = pkt_cfg.decode_stacked(snap.meta.samplerate, snap.len, &sig_frames, &cancel);
        let summaries: Vec<&str> = rows[0].iter().map(|a| a.text.as_str()).collect();
        assert_eq!(summaries[0], "SOF 770");
        assert_eq!(summaries[1], "IN ADDR 2 EP 1");
        assert_eq!(summaries[2], "DATA0 [ 00 FA 00 00 ]");
        assert_eq!(summaries[3], "ACK");
        assert!(summaries[4].starts_with("INVALID PID"));
        assert_eq!(summaries[5], "IN ADDR 2 EP 1");
        assert_eq!(rows[0][5].class, class::ERROR);

        assert!(rows[2].iter().any(|a| a.text.contains("PID complement error")));
        assert!(rows[2].iter().any(|a| a.text.contains("CRC5 mismatch")));
        // 5 valid-PID packets emitted as ProtocolFrames (invalid PID is dropped)
        assert_eq!(pkt_frames.len(), 5);
    }
}
