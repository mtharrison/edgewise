//! Clean-room MIT USB 1.x / 2.0 transaction, control-transfer, standard/HID
//! request, and descriptor decoder stacked on `usb_packet`.
//!
//! Implemented strictly from the public USB 2.0 Specification (Chapters 8 & 9)
//! and USB Device Class Definition for Human Interface Devices (HID) v1.11.

use super::{class, Annotation, ProtocolFrame};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsbRequestConfig {
    pub parent_id: Option<u32>,
}

#[derive(Clone, Debug)]
struct Packet {
    pid: String,
    addr: u8,
    ep: u8,
    data: Vec<u8>,
    crc_ok: bool,
    start: u64,
    end: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenKind {
    Setup,
    In,
    Out,
}

#[derive(Clone, Debug)]
struct PendingTx {
    kind: TokenKind,
    addr: u8,
    ep: u8,
    start: u64,
    end: u64,
    data: Option<Vec<u8>>,
    crc_ok: bool,
}

#[derive(Clone, Copy, Debug)]
struct SetupPacket {
    bm_request_type: u8,
    b_request: u8,
    w_value: u16,
    w_index: u16,
    w_length: u16,
}

impl SetupPacket {
    fn parse(data: &[u8]) -> Option<Self> {
        if data.len() != 8 {
            return None;
        }
        Some(SetupPacket {
            bm_request_type: data[0],
            b_request: data[1],
            w_value: u16::from_le_bytes([data[2], data[3]]),
            w_index: u16::from_le_bytes([data[4], data[5]]),
            w_length: u16::from_le_bytes([data[6], data[7]]),
        })
    }

    #[inline]
    fn is_in(self) -> bool {
        (self.bm_request_type & 0x80) != 0
    }

    #[inline]
    fn req_type(self) -> u8 {
        (self.bm_request_type >> 5) & 0x03
    }

    #[inline]
    fn recipient(self) -> u8 {
        self.bm_request_type & 0x1F
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CtrlStage {
    Data,
    Status,
}

#[derive(Clone, Debug)]
struct CtrlTransfer {
    addr: u8,
    ep: u8,
    setup: SetupPacket,
    stage: CtrlStage,
    start: u64,
    end: u64,
    data: Vec<u8>,
}

#[derive(Clone, Debug)]
enum EndpointState {
    PendingBulk { dir_in: bool, first_start: u64 },
    Control(CtrlTransfer),
}

fn format_hex_bytes(data: &[u8]) -> String {
    if data.is_empty() {
        return "[]".into();
    }
    let inner = data.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
    format!("[ {inner} ]")
}

fn descriptor_type_name(dt: u8) -> &'static str {
    match dt {
        0x01 => "DEVICE",
        0x02 => "CONFIGURATION",
        0x03 => "STRING",
        0x04 => "INTERFACE",
        0x05 => "ENDPOINT",
        0x06 => "DEVICE_QUALIFIER",
        0x07 => "OTHER_SPEED_CONFIG",
        0x08 => "INTERFACE_POWER",
        0x09 => "OTG",
        0x0A => "DEBUG",
        0x0B => "INTERFACE_ASSOCIATION",
        0x21 => "HID",
        0x22 => "HID_REPORT",
        0x23 => "HID_PHYSICAL",
        _ => "UNKNOWN",
    }
}

fn usb_class_name(cls: u8) -> &'static str {
    match cls {
        0x00 => "Interface",
        0x01 => "Audio",
        0x02 => "CDC",
        0x03 => "HID",
        0x05 => "Physical",
        0x06 => "Image",
        0x07 => "Printer",
        0x08 => "Mass Storage",
        0x09 => "Hub",
        0x0A => "CDC-Data",
        0x0E => "Video",
        0xEF => "Misc",
        0xFE => "App-Specific",
        0xFF => "Vendor-Specific",
        _ => "Class",
    }
}

fn feature_selector_name(sel: u16) -> &'static str {
    match sel {
        0 => "ENDPOINT_HALT",
        1 => "DEVICE_REMOTE_WAKEUP",
        2 => "TEST_MODE",
        _ => "FEATURE",
    }
}

fn format_bcd(bcd: u16) -> String {
    let maj = (bcd >> 8) & 0xFF;
    let min_hi = (bcd >> 4) & 0x0F;
    let min_lo = bcd & 0x0F;
    format!("{maj:X}.{min_hi:X}{min_lo:X}")
}

fn summarize_setup(setup: SetupPacket) -> String {
    match setup.req_type() {
        // USB 2.0 Table 9-4 Standard Device Requests
        0 => match setup.b_request {
            0x00 => {
                let rec = match setup.recipient() {
                    0 => "DEV",
                    1 => "IFACE",
                    2 => "EP",
                    _ => "OTHER",
                };
                format!("GET STATUS ({rec} {})", setup.w_index)
            }
            0x01 => format!(
                "CLEAR FEATURE {} (idx={})",
                feature_selector_name(setup.w_value),
                setup.w_index
            ),
            0x03 => format!(
                "SET FEATURE {} (idx={})",
                feature_selector_name(setup.w_value),
                setup.w_index
            ),
            0x05 => format!("SET ADDRESS {}", setup.w_value),
            0x06 => {
                let dt = (setup.w_value >> 8) as u8;
                let idx = (setup.w_value & 0xFF) as u8;
                let dname = descriptor_type_name(dt);
                if dt == 0x03 {
                    format!("GET DESCRIPTOR {dname} #{idx} (lang=0x{:04X}, len={})", setup.w_index, setup.w_length)
                } else {
                    format!("GET DESCRIPTOR {dname} #{idx} (len={})", setup.w_length)
                }
            }
            0x07 => {
                let dt = (setup.w_value >> 8) as u8;
                let idx = (setup.w_value & 0xFF) as u8;
                format!("SET DESCRIPTOR {} #{idx} (len={})", descriptor_type_name(dt), setup.w_length)
            }
            0x08 => "GET CONFIGURATION".into(),
            0x09 => format!("SET CONFIGURATION {}", setup.w_value),
            0x0A => format!("GET INTERFACE {}", setup.w_index),
            0x0B => format!("SET INTERFACE {} alt={}", setup.w_index, setup.w_value),
            0x0C => format!("SYNCH FRAME ep={}", setup.w_index),
            other => format!(
                "STD REQ 0x{other:02X} val=0x{:04X} idx=0x{:04X} len={}",
                setup.w_value, setup.w_index, setup.w_length
            ),
        },
        // Class-specific requests (USB HID 1.11 §7.2)
        1 => match setup.b_request {
            0x01 => {
                let rtype = match (setup.w_value >> 8) as u8 {
                    1 => "Input",
                    2 => "Output",
                    3 => "Feature",
                    _ => "Unknown",
                };
                let rid = (setup.w_value & 0xFF) as u8;
                format!("HID GET_REPORT ({rtype} id={rid}, iface={}, len={})", setup.w_index, setup.w_length)
            }
            0x02 => format!("HID GET_IDLE (id={}, iface={})", setup.w_value & 0xFF, setup.w_index),
            0x03 => format!("HID GET_PROTOCOL (iface={})", setup.w_index),
            0x09 => {
                let rtype = match (setup.w_value >> 8) as u8 {
                    1 => "Input",
                    2 => "Output",
                    3 => "Feature",
                    _ => "Unknown",
                };
                let rid = (setup.w_value & 0xFF) as u8;
                format!("HID SET_REPORT ({rtype} id={rid}, iface={}, len={})", setup.w_index, setup.w_length)
            }
            0x0A => {
                let dur = (setup.w_value >> 8) as u8;
                let rid = (setup.w_value & 0xFF) as u8;
                format!("HID SET_IDLE (dur={dur}, id={rid}, iface={})", setup.w_index)
            }
            0x0B => {
                let proto = match setup.w_value {
                    0 => "Boot",
                    1 => "Report",
                    _ => "Other",
                };
                format!("HID SET_PROTOCOL ({proto}, iface={})", setup.w_index)
            }
            other => format!(
                "CLASS REQ 0x{other:02X} val=0x{:04X} idx=0x{:04X} len={}",
                setup.w_value, setup.w_index, setup.w_length
            ),
        },
        // Vendor-specific requests
        2 => format!(
            "VENDOR REQ 0x{:02X} val=0x{:04X} idx=0x{:04X} len={}",
            setup.b_request, setup.w_value, setup.w_index, setup.w_length
        ),
        _ => format!(
            "RESERVED REQ 0x{:02X} val=0x{:04X} idx=0x{:04X}",
            setup.b_request, setup.w_value, setup.w_index
        ),
    }
}

/// Decode USB 2.0 §9.6 and HID 1.11 §6.2 descriptors into human-readable summary lines.
fn decode_descriptor_details(desc_type: u8, desc_index: u8, data: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    match desc_type {
        // Device Descriptor (USB 2.0 Table 9-8, 18 bytes)
        0x01 if data.len() >= 8 => {
            let bcd_usb = u16::from_le_bytes([data[2], data[3]]);
            let cls = data[4];
            let sub = data[5];
            let proto = data[6];
            let max_pkt0 = data[7];
            if data.len() >= 18 {
                let vid = u16::from_le_bytes([data[8], data[9]]);
                let pid = u16::from_le_bytes([data[10], data[11]]);
                let bcd_dev = u16::from_le_bytes([data[12], data[13]]);
                let num_cfg = data[17];
                out.push(format!(
                    "Device: USB {} VID=0x{vid:04X} PID=0x{pid:04X} rev={} Class={:02X}/{:02X}/{:02X} MaxPkt0={max_pkt0} Cfgs={num_cfg}",
                    format_bcd(bcd_usb),
                    format_bcd(bcd_dev),
                    cls,
                    sub,
                    proto
                ));
            } else {
                out.push(format!(
                    "Device (partial {}B): USB {} Class={:02X}/{:02X}/{:02X} MaxPkt0={max_pkt0}",
                    data.len(),
                    format_bcd(bcd_usb),
                    cls,
                    sub,
                    proto
                ));
            }
        }
        // Configuration Descriptor + subordinate Interface / HID / Endpoint descriptors (USB 2.0 Table 9-10..13)
        0x02 => {
            let mut off = 0usize;
            while off + 2 <= data.len() {
                let len = data[off] as usize;
                let dt = data[off + 1];
                if len < 2 || off + len > data.len() {
                    break;
                }
                let blk = &data[off..off + len];
                match dt {
                    0x02 if len >= 9 => {
                        let total_len = u16::from_le_bytes([blk[2], blk[3]]);
                        let n_if = blk[4];
                        let cfg_val = blk[5];
                        let attr = blk[7];
                        let max_ma = (blk[8] as u16) * 2;
                        let pwr = if (attr & 0x40) != 0 { "Self" } else { "Bus" };
                        let rw = if (attr & 0x20) != 0 { ", RemoteWake" } else { "" };
                        out.push(format!(
                            "Config {cfg_val}: {n_if} iface(s), total={total_len}B, {pwr}-powered{rw}, {max_ma}mA"
                        ));
                    }
                    0x04 if len >= 9 => {
                        let if_num = blk[2];
                        let alt = blk[3];
                        let n_ep = blk[4];
                        let cls = blk[5];
                        let sub = blk[6];
                        let proto = blk[7];
                        out.push(format!(
                            "Iface {if_num} (alt {alt}): {} ({cls:02X}/{sub:02X}/{proto:02X}), {n_ep} EP(s)",
                            usb_class_name(cls)
                        ));
                    }
                    0x05 if len >= 7 => {
                        let ep_addr = blk[2];
                        let ep_num = ep_addr & 0x0F;
                        let dir = if (ep_addr & 0x80) != 0 { "IN" } else { "OUT" };
                        let xfer = match blk[3] & 0x03 {
                            0 => "Control",
                            1 => "Isochronous",
                            2 => "Bulk",
                            _ => "Interrupt",
                        };
                        let max_pkt = u16::from_le_bytes([blk[4], blk[5]]) & 0x07FF;
                        let interval = blk[6];
                        out.push(format!(
                            "EP {ep_num} {dir} {xfer} MaxPkt={max_pkt} Interval={interval}ms"
                        ));
                    }
                    0x21 if len >= 9 => {
                        let bcd_hid = u16::from_le_bytes([blk[2], blk[3]]);
                        let country = blk[4];
                        let n_desc = blk[5];
                        let rpt_type = blk[6];
                        let rpt_len = u16::from_le_bytes([blk[7], blk[8]]);
                        out.push(format!(
                            "HID {}: country={country}, {n_desc} desc(s), {}={rpt_len}B",
                            format_bcd(bcd_hid),
                            descriptor_type_name(rpt_type)
                        ));
                    }
                    _ => {
                        out.push(format!("Desc {} (0x{dt:02X}, {len}B)", descriptor_type_name(dt)));
                    }
                }
                off += len;
            }
        }
        // String Descriptor (USB 2.0 Table 9-15 & 9-16)
        0x03 if data.len() >= 2 => {
            let blen = (data[0] as usize).min(data.len());
            if desc_index == 0 {
                let mut langs = Vec::new();
                let mut i = 2;
                while i + 2 <= blen {
                    langs.push(format!("0x{:04X}", u16::from_le_bytes([data[i], data[i + 1]])));
                    i += 2;
                }
                out.push(format!("LANGIDs: {}", langs.join(", ")));
            } else {
                let mut units = Vec::new();
                let mut i = 2;
                while i + 2 <= blen {
                    units.push(u16::from_le_bytes([data[i], data[i + 1]]));
                    i += 2;
                }
                let text = String::from_utf16_lossy(&units);
                out.push(format!("String #{desc_index}: \"{text}\""));
            }
        }
        // Device Qualifier Descriptor (USB 2.0 Table 9-9)
        0x06 if data.len() >= 10 => {
            let bcd_usb = u16::from_le_bytes([data[2], data[3]]);
            out.push(format!(
                "Device Qualifier: USB {} Class={:02X}/{:02X}/{:02X} MaxPkt0={} Cfgs={}",
                format_bcd(bcd_usb),
                data[4],
                data[5],
                data[6],
                data[7],
                data[8]
            ));
        }
        // HID Report Descriptor (HID 1.11 §6.2.2)
        0x22 if !data.is_empty() => {
            let preview_len = data.len().min(12);
            let hex = data[..preview_len]
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ");
            let ellipsis = if data.len() > preview_len { " …" } else { "" };
            out.push(format!("HID Report Descriptor ({}B): [ {hex}{ellipsis} ]", data.len()));
        }
        _ => {}
    }
    out
}

fn emit_control_transfer(ctrl: &CtrlTransfer, status: &str, cls: u8, rows: &mut [Vec<Annotation>]) {
    let summary = summarize_setup(ctrl.setup);
    let text = if ctrl.data.is_empty() {
        format!("{summary} : {status}")
    } else if ctrl.setup.req_type() == 0 && ctrl.setup.b_request == 0x06 {
        // For GET_DESCRIPTOR, keep row 0 concise and place full decoded fields on row 1.
        format!("{summary} ({}B) : {status}", ctrl.data.len())
    } else {
        format!("{summary} {} : {status}", format_hex_bytes(&ctrl.data))
    };
    rows[0].push(Annotation {
        start: ctrl.start,
        end: ctrl.end,
        row: 0,
        class: cls,
        text,
    });

    if cls == class::ERROR {
        rows[2].push(Annotation {
            start: ctrl.start,
            end: ctrl.end,
            row: 2,
            class: class::ERROR,
            text: format!("Control transfer {status} on ADDR {} EP {}", ctrl.addr, ctrl.ep),
        });
    }

    // Emit structured descriptor / request details on row 1.
    if ctrl.setup.req_type() == 0 && ctrl.setup.b_request == 0x06 && !ctrl.data.is_empty() {
        let dt = (ctrl.setup.w_value >> 8) as u8;
        let idx = (ctrl.setup.w_value & 0xFF) as u8;
        let details = decode_descriptor_details(dt, idx, &ctrl.data);
        if !details.is_empty() {
            rows[1].push(Annotation {
                start: ctrl.start,
                end: ctrl.end,
                row: 1,
                class: class::DATA,
                text: details.join(" | "),
            });
        }
    } else if ctrl.setup.req_type() == 0 && ctrl.setup.b_request == 0x00 && ctrl.data.len() == 2 {
        let st = u16::from_le_bytes([ctrl.data[0], ctrl.data[1]]);
        rows[1].push(Annotation {
            start: ctrl.start,
            end: ctrl.end,
            row: 1,
            class: class::DATA,
            text: format!("Status: 0x{st:04X}"),
        });
    } else if ctrl.setup.req_type() == 0 && ctrl.setup.b_request == 0x08 && ctrl.data.len() == 1 {
        rows[1].push(Annotation {
            start: ctrl.start,
            end: ctrl.end,
            row: 1,
            class: class::DATA,
            text: format!("Active Config: {}", ctrl.data[0]),
        });
    }
}

fn process_transaction(
    tx: PendingTx,
    handshake: Option<&str>,
    tx_end: u64,
    endpoints: &mut HashMap<(u8, u8), EndpointState>,
    rows: &mut [Vec<Annotation>],
) {
    let key = (tx.addr, tx.ep);
    let hs = handshake.unwrap_or("NONE");

    if !tx.crc_ok {
        rows[2].push(Annotation {
            start: tx.start,
            end: tx_end,
            row: 2,
            class: class::ERROR,
            text: format!("CRC error in transaction on ADDR {} EP {}", tx.addr, tx.ep),
        });
    }

    match tx.kind {
        TokenKind::Setup => {
            // Flush any previous incomplete control transfer on this endpoint.
            if let Some(EndpointState::Control(prev)) = endpoints.remove(&key) {
                emit_control_transfer(&prev, "INCOMPLETE", class::WARN, rows);
            }
            if hs != "ACK" {
                rows[2].push(Annotation {
                    start: tx.start,
                    end: tx_end,
                    row: 2,
                    class: class::ERROR,
                    text: format!("SETUP without ACK ({hs}) on ADDR {} EP {}", tx.addr, tx.ep),
                });
                return;
            }
            let Some(data) = tx.data.as_deref() else {
                rows[2].push(Annotation {
                    start: tx.start,
                    end: tx_end,
                    row: 2,
                    class: class::ERROR,
                    text: "SETUP missing DATA0 payload".into(),
                });
                return;
            };
            let Some(setup) = SetupPacket::parse(data) else {
                rows[2].push(Annotation {
                    start: tx.start,
                    end: tx_end,
                    row: 2,
                    class: class::ERROR,
                    text: format!("SETUP expected 8 bytes, got {}", data.len()),
                });
                return;
            };
            let stage = if setup.w_length > 0 {
                CtrlStage::Data
            } else {
                CtrlStage::Status
            };
            endpoints.insert(
                key,
                EndpointState::Control(CtrlTransfer {
                    addr: tx.addr,
                    ep: tx.ep,
                    setup,
                    stage,
                    start: tx.start,
                    end: tx_end,
                    data: Vec::new(),
                }),
            );
        }

        TokenKind::In | TokenKind::Out => {
            let is_in = tx.kind == TokenKind::In;

            // Check if an active Control transfer owns this endpoint.
            if matches!(endpoints.get(&key), Some(EndpointState::Control(_))) {
                let Some(EndpointState::Control(mut ctrl)) = endpoints.remove(&key) else {
                    unreachable!();
                };
                let data_dir_in = ctrl.setup.is_in();
                let status_dir_in = !data_dir_in;

                // Determine whether this transaction belongs to Data or Status stage.
                let in_status_stage = ctrl.stage == CtrlStage::Status || is_in == status_dir_in;

                if in_status_stage && is_in == status_dir_in {
                    match hs {
                        "NAK" => {
                            // Device not yet ready for Status ZLP; keep waiting.
                            ctrl.stage = CtrlStage::Status;
                            endpoints.insert(key, EndpointState::Control(ctrl));
                        }
                        "ACK" => {
                            ctrl.end = tx_end;
                            emit_control_transfer(&ctrl, "ACK", class::ACK, rows);
                        }
                        "STALL" => {
                            ctrl.end = tx_end;
                            emit_control_transfer(&ctrl, "STALL", class::ERROR, rows);
                        }
                        other => {
                            ctrl.end = tx_end;
                            emit_control_transfer(&ctrl, other, class::WARN, rows);
                        }
                    }
                    return;
                } else if ctrl.stage == CtrlStage::Data && is_in == data_dir_in {
                    match hs {
                        "NAK" => {
                            endpoints.insert(key, EndpointState::Control(ctrl));
                        }
                        "ACK" | "NYET" => {
                            if let Some(d) = tx.data {
                                ctrl.data.extend_from_slice(&d);
                            }
                            ctrl.end = tx_end;
                            if ctrl.data.len() >= ctrl.setup.w_length as usize {
                                ctrl.stage = CtrlStage::Status;
                            }
                            endpoints.insert(key, EndpointState::Control(ctrl));
                        }
                        "STALL" => {
                            ctrl.end = tx_end;
                            emit_control_transfer(&ctrl, "STALL", class::ERROR, rows);
                        }
                        other => {
                            ctrl.end = tx_end;
                            emit_control_transfer(&ctrl, other, class::WARN, rows);
                        }
                    }
                    return;
                } else {
                    // Unexpected direction: flush old control transfer and fall through.
                    emit_control_transfer(&ctrl, "INCOMPLETE", class::WARN, rows);
                }
            }

            // Bulk / Interrupt / Isochronous transfer handling.
            let dir_str = if is_in { "in" } else { "out" };
            let first_start = match endpoints.remove(&key) {
                Some(EndpointState::PendingBulk { dir_in, first_start }) if dir_in == is_in => first_start,
                _ => tx.start,
            };

            match hs {
                "NAK" => {
                    // Remember the first polled token start until ACK/STALL completes the transfer.
                    endpoints.insert(
                        key,
                        EndpointState::PendingBulk {
                            dir_in: is_in,
                            first_start,
                        },
                    );
                }
                "ACK" | "NYET" => {
                    let payload = tx.data.unwrap_or_default();
                    rows[0].push(Annotation {
                        start: first_start,
                        end: tx_end,
                        row: 0,
                        class: class::DATA,
                        text: format!("BULK {dir_str}: {} : {hs}", format_hex_bytes(&payload)),
                    });
                }
                "STALL" => {
                    rows[0].push(Annotation {
                        start: first_start,
                        end: tx_end,
                        row: 0,
                        class: class::ERROR,
                        text: format!("BULK {dir_str}: STALL"),
                    });
                    rows[2].push(Annotation {
                        start: first_start,
                        end: tx_end,
                        row: 2,
                        class: class::ERROR,
                        text: format!("BULK {dir_str} STALL on ADDR {} EP {}", tx.addr, tx.ep),
                    });
                }
                "NONE" => {
                    // Isochronous (token + data, no handshake)
                    if let Some(payload) = tx.data {
                        rows[0].push(Annotation {
                            start: first_start,
                            end: tx_end,
                            row: 0,
                            class: class::DATA,
                            text: format!("ISO {dir_str}: {}", format_hex_bytes(&payload)),
                        });
                    }
                }
                other => {
                    let payload = tx.data.unwrap_or_default();
                    rows[0].push(Annotation {
                        start: first_start,
                        end: tx_end,
                        row: 0,
                        class: class::WARN,
                        text: format!("BULK {dir_str}: {} : {other}", format_hex_bytes(&payload)),
                    });
                }
            }
        }
    }
}

fn parse_packet_frame(f: &ProtocolFrame) -> Option<Packet> {
    let tag = f.data.get(0).and_then(|v| v.as_str())?;
    if tag != "PACKET" {
        return None;
    }
    let obj = f.data.get(1)?.as_object()?;
    let pid = obj.get("pid")?.as_str()?.to_string();
    let addr = obj.get("addr").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
    let ep = obj.get("ep").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
    let crc_ok = obj.get("crc_ok").and_then(|v| v.as_bool()).unwrap_or(true);
    let data = obj
        .get("data")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_u64().map(|n| n as u8))
                .collect()
        })
        .unwrap_or_default();
    Some(Packet {
        pid,
        addr,
        ep,
        data,
        crc_ok,
        start: f.start,
        end: f.end,
    })
}

pub fn decode_stacked(
    _c: &UsbRequestConfig,
    parent_frames: &[ProtocolFrame],
    cancel: &AtomicBool,
    rows: &mut [Vec<Annotation>],
) {
    let mut pending_tx: Option<PendingTx> = None;
    let mut endpoints: HashMap<(u8, u8), EndpointState> = HashMap::new();

    for (idx, f) in parent_frames.iter().enumerate() {
        if idx % 2048 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(tag) = f.data.get(0).and_then(|v| v.as_str()) else {
            continue;
        };

        if tag == "RESET" {
            // Bus reset aborts any in-flight transaction / control transfer.
            pending_tx = None;
            endpoints.clear();
            rows[0].push(Annotation {
                start: f.start,
                end: f.end,
                row: 0,
                class: class::WARN,
                text: "BUS RESET".into(),
            });
            continue;
        }

        let Some(pkt) = parse_packet_frame(f) else {
            continue;
        };

        match pkt.pid.as_str() {
            // SOF / PRE / SPLIT / EXT / PING do not interrupt ongoing endpoint transfers.
            "SOF" | "PRE" | "SPLIT" | "EXT" | "PING" => {}

            "SETUP" | "IN" | "OUT" => {
                // If an earlier token+data had no handshake (e.g. Isochronous), flush it first.
                if let Some(prev) = pending_tx.take() {
                    if prev.data.is_some() {
                        let end = prev.end;
                        process_transaction(prev, None, end, &mut endpoints, rows);
                    }
                }
                let kind = match pkt.pid.as_str() {
                    "SETUP" => TokenKind::Setup,
                    "IN" => TokenKind::In,
                    _ => TokenKind::Out,
                };
                pending_tx = Some(PendingTx {
                    kind,
                    addr: pkt.addr,
                    ep: pkt.ep,
                    start: pkt.start,
                    end: pkt.end,
                    data: None,
                    crc_ok: pkt.crc_ok,
                });
            }

            "DATA0" | "DATA1" | "DATA2" | "MDATA" => {
                if let Some(ref mut tx) = pending_tx {
                    tx.data = Some(pkt.data);
                    tx.end = pkt.end;
                    tx.crc_ok &= pkt.crc_ok;
                } else {
                    rows[2].push(Annotation {
                        start: pkt.start,
                        end: pkt.end,
                        row: 2,
                        class: class::WARN,
                        text: format!("Orphan {} packet without token", pkt.pid),
                    });
                }
            }

            "ACK" | "NAK" | "STALL" | "NYET" => {
                if let Some(tx) = pending_tx.take() {
                    process_transaction(tx, Some(&pkt.pid), pkt.end, &mut endpoints, rows);
                } else {
                    rows[2].push(Annotation {
                        start: pkt.start,
                        end: pkt.end,
                        row: 2,
                        class: class::WARN,
                        text: format!("Orphan {} handshake without token", pkt.pid),
                    });
                }
            }

            _ => {}
        }
    }

    // Flush any remaining no-handshake Isochronous transaction at EOF.
    if let Some(prev) = pending_tx.take() {
        if prev.data.is_some() {
            let end = prev.end;
            process_transaction(prev, None, end, &mut endpoints, rows);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::usb_packet::UsbPacketConfig;
    use crate::decoders::usb_signalling::{test_helpers::UsbWaveBuilder, UsbSignallingConfig};
    use crate::decoders::{DecoderConfig, Format};

    fn run_3_layer(w: &UsbWaveBuilder) -> (Vec<Vec<Annotation>>, Vec<Vec<Annotation>>, Vec<Vec<Annotation>>) {
        let snap = w.snapshot();
        let cancel = AtomicBool::new(false);
        let sig_cfg = DecoderConfig::UsbSignalling(UsbSignallingConfig {
            dp: w.dp,
            dm: w.dm,
            signalling: if w.low_speed { "low-speed" } else { "full-speed" }.into(),
        });
        let (sig_rows, sig_frames) = sig_cfg.decode_with_frames(&snap, &cancel);

        let pkt_cfg = DecoderConfig::UsbPacket(UsbPacketConfig {
            parent_id: Some(1),
            format: Format::Hex,
        });
        let (pkt_rows, pkt_frames) = pkt_cfg.decode_stacked(snap.meta.samplerate, snap.len, &sig_frames, &cancel);

        let req_cfg = DecoderConfig::UsbRequest(UsbRequestConfig { parent_id: Some(2) });
        assert!(req_cfg.is_stacked());
        assert_eq!(req_cfg.input_protocol(), Some("usb_packet"));
        let (req_rows, _) = req_cfg.decode_stacked(snap.meta.samplerate, snap.len, &pkt_frames, &cancel);
        (sig_rows, pkt_rows, req_rows)
    }

    #[test]
    fn decodes_control_enumeration_descriptors_and_hid_requests() {
        let mut w = UsbWaveBuilder::new(1, 0, false, 100_000_000);
        let tok0 = 0u16; // ADDR 0 EP 0

        // 1. GET_DESCRIPTOR DEVICE (18 bytes) with NAK retry during data stage
        w.push_token(0xD, tok0); // SETUP
        w.push_data(0x3, &[0x80, 0x06, 0x00, 0x01, 0x00, 0x00, 0x12, 0x00]); // DATA0
        w.push_handshake(0x2); // ACK
        w.push_token(0x9, tok0); // IN -> NAK retry
        w.push_handshake(0xA); // NAK
        let dev_desc: [u8; 18] = [
            0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, // USB 2.00, MaxPkt0=64
            0x83, 0x04, 0x10, 0x57, 0x00, 0x02, 0x01, 0x02, // VID=0x0483 PID=0x5710 rev=2.00
            0x03, 0x01, // 1 configuration
        ];
        w.push_token(0x9, tok0); // IN
        w.push_data(0xB, &dev_desc); // DATA1
        w.push_handshake(0x2); // ACK
        w.push_token(0x1, tok0); // OUT status ZLP
        w.push_data(0xB, &[]); // DATA1 []
        w.push_handshake(0x2); // ACK

        // 2. SET_ADDRESS 2 (no-data control transfer)
        w.push_token(0xD, tok0);
        w.push_data(0x3, &[0x00, 0x05, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00]);
        w.push_handshake(0x2);
        w.push_token(0x9, tok0); // IN status ZLP
        w.push_data(0xB, &[]);
        w.push_handshake(0x2);

        // 3. GET_DESCRIPTOR CONFIGURATION (Config + Interface + HID + Endpoint = 34 bytes)
        let tok2 = 2u16; // ADDR 2 EP 0
        let cfg_desc: [u8; 34] = [
            // Config (9B): total=34, 1 iface, val=1, bus-powered, 100mA
            0x09, 0x02, 0x22, 0x00, 0x01, 0x01, 0x00, 0x80, 0x32,
            // Interface (9B): iface 0, alt 0, 1 EP, HID (03/01/02)
            0x09, 0x04, 0x00, 0x00, 0x01, 0x03, 0x01, 0x02, 0x00,
            // HID (9B): HID 1.11, country=0, 1 desc, Report desc = 74B
            0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x4A, 0x00,
            // Endpoint (7B): EP 1 IN, Interrupt, MaxPkt=4, Interval=10ms
            0x07, 0x05, 0x81, 0x03, 0x04, 0x00, 0x0A,
        ];
        w.push_token(0xD, tok2);
        w.push_data(0x3, &[0x80, 0x06, 0x00, 0x02, 0x00, 0x00, 0x22, 0x00]);
        w.push_handshake(0x2);
        w.push_token(0x9, tok2);
        w.push_data(0xB, &cfg_desc);
        w.push_handshake(0x2);
        w.push_token(0x1, tok2);
        w.push_data(0xB, &[]);
        w.push_handshake(0x2);

        // 4. SET_CONFIGURATION 1
        w.push_token(0xD, tok2);
        w.push_data(0x3, &[0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]);
        w.push_handshake(0x2);
        w.push_token(0x9, tok2);
        w.push_data(0xB, &[]);
        w.push_handshake(0x2);

        // 5. HID SET_IDLE (Class request 0x0A)
        w.push_token(0xD, tok2);
        w.push_data(0x3, &[0x21, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
        w.push_handshake(0x2);
        w.push_token(0x9, tok2);
        w.push_data(0xB, &[]);
        w.push_handshake(0x2);

        // 6. Bulk/Interrupt IN transfer with NAK retry on ADDR 2 EP 1
        let tok2_ep1 = (1u16 << 7) | 2;
        let bulk_nak_start = w.samples.len() as u64;
        w.push_token(0x9, tok2_ep1);
        w.push_handshake(0xA); // NAK
        let bulk_ack_start = w.samples.len() as u64;
        w.push_token(0x9, tok2_ep1);
        w.push_data(0x3, &[0x00, 0xFA, 0x00, 0x00]);
        w.push_handshake(0x2); // ACK

        let (_, _, req_rows) = run_3_layer(&w);
        let reqs: Vec<&str> = req_rows[0].iter().map(|a| a.text.as_str()).collect();
        assert_eq!(reqs.len(), 6, "unexpected requests: {reqs:?}");
        assert!(reqs[0].contains("GET DESCRIPTOR DEVICE #0 (len=18) (18B) : ACK"), "got {}", reqs[0]);
        assert_eq!(reqs[1], "SET ADDRESS 2 : ACK");
        assert!(reqs[2].contains("GET DESCRIPTOR CONFIGURATION #0 (len=34) (34B) : ACK"), "got {}", reqs[2]);
        assert_eq!(reqs[3], "SET CONFIGURATION 1 : ACK");
        assert_eq!(reqs[4], "HID SET_IDLE (dur=0, id=0, iface=0) : ACK");
        assert_eq!(reqs[5], "BULK in: [ 00 FA 00 00 ] : ACK");
        assert!(
            req_rows[0][5].start >= bulk_nak_start && req_rows[0][5].start < bulk_ack_start,
            "BULK transfer should span from first NAK-retried token ({bulk_nak_start}..{bulk_ack_start}), got {}",
            req_rows[0][5].start
        );

        let descs: Vec<&str> = req_rows[1].iter().map(|a| a.text.as_str()).collect();
        assert_eq!(descs.len(), 2, "unexpected descriptors: {descs:?}");
        assert!(descs[0].contains("VID=0x0483 PID=0x5710"));
        assert!(descs[1].contains("Config 1:"));
        assert!(descs[1].contains("Iface 0 (alt 0): HID"));
        assert!(descs[1].contains("HID 1.11:"));
        assert!(descs[1].contains("EP 1 IN Interrupt MaxPkt=4 Interval=10ms"));
    }

    #[test]
    fn decodes_string_descriptor_utf16le_and_langid() {
        let mut w = UsbWaveBuilder::new(1, 0, false, 100_000_000);
        let tok = 2u16;
        // String #0 (LANGID = 0x0409)
        w.push_token(0xD, tok);
        w.push_data(0x3, &[0x80, 0x06, 0x00, 0x03, 0x00, 0x00, 0x04, 0x00]);
        w.push_handshake(0x2);
        w.push_token(0x9, tok);
        w.push_data(0xB, &[0x04, 0x03, 0x09, 0x04]);
        w.push_handshake(0x2);
        w.push_token(0x1, tok);
        w.push_data(0xB, &[]);
        w.push_handshake(0x2);

        // String #1 ("USB")
        w.push_token(0xD, tok);
        w.push_data(0x3, &[0x80, 0x06, 0x01, 0x03, 0x09, 0x04, 0x08, 0x00]);
        w.push_handshake(0x2);
        w.push_token(0x9, tok);
        w.push_data(0xB, &[0x08, 0x03, b'U', 0, b'S', 0, b'B', 0]);
        w.push_handshake(0x2);
        w.push_token(0x1, tok);
        w.push_data(0xB, &[]);
        w.push_handshake(0x2);

        let (_, _, req_rows) = run_3_layer(&w);
        assert_eq!(req_rows[1].len(), 2);
        assert_eq!(req_rows[1][0].text, "LANGIDs: 0x0409");
        assert_eq!(req_rows[1][1].text, "String #1: \"USB\"");
    }
}
