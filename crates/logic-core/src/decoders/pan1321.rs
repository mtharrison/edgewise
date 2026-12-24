//! Clean-room MIT Panasonic PAN1321 Bluetooth SPP AT command stacked decoder.
//!
//! Implemented strictly from the Panasonic PAN1321 Bluetooth AT Command Set
//! specification (eBlue SPP AT commands and responses over dual-channel UART).
//!
//! Consumes `"uart"` `ProtocolFrame`s (`["DATA", rxtx, [value, bit_tuples]]`)
//! where `rxtx = 1` is Host TX (AT commands) and `rxtx = 0` is Device RX
//! (module responses).

use super::{class, Annotation, ProtocolFrame};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Pan1321Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u32>,
}

#[derive(Default)]
struct LineBuf {
    bytes: Vec<u8>,
    start: Option<u64>,
    end: u64,
}

impl LineBuf {
    fn push(&mut self, b: u8, start: u64, end: u64) -> Option<(u64, u64, String)> {
        if self.start.is_none() {
            self.start = Some(start);
        }
        self.end = end;
        self.bytes.push(b);

        if self.bytes.len() >= 2 && self.bytes[self.bytes.len() - 2] == b'\r' && b == b'\n' {
            let s = self.start.take().unwrap_or(start);
            let e = self.end;
            let raw = &self.bytes[..self.bytes.len() - 2];
            let text: String = raw
                .iter()
                .map(|&ch| if (0x20..=0x7E).contains(&ch) { ch as char } else { '?' })
                .collect();
            self.bytes.clear();
            if !text.is_empty() {
                return Some((s, e, text));
            }
        }
        None
    }
}

fn decode_host_command(line: &str) -> (u8, String) {
    if line == "AT+JRES" {
        return (class::CONTROL, "Reset device (AT+JRES)".into());
    }
    if let Some(args) = line.strip_prefix("AT+JSEC=") {
        let parts: Vec<&str> = args.split(',').collect();
        if parts.len() >= 5 {
            let pin = parts[4];
            return (class::DATA, format!("Set Bluetooth PIN to \"{pin}\""));
        }
        return (class::DATA, format!("Set security: {args}"));
    }
    if let Some(args) = line.strip_prefix("AT+JSLN=") {
        if let Some((_, name)) = args.split_once(',') {
            return (class::DATA, format!("Set Bluetooth name to \"{name}\""));
        }
        return (class::DATA, format!("Set local name: {args}"));
    }
    if let Some(arg) = line.strip_prefix("AT+JAAC=") {
        let desc = match arg.trim() {
            "1" => "Auto-accept new connections",
            "0" => "Disable auto-accept connections",
            _ => "Set auto-accept",
        };
        return (class::CONTROL, desc.into());
    }
    if let Some(arg) = line.strip_prefix("AT+JDIS=") {
        let mode = match arg.trim() {
            "0" => "non-discoverable / non-connectable",
            "1" => "inquiry scan only",
            "2" => "page scan only",
            "3" => "discoverable & connectable",
            other => return (class::WARN, format!("Set discoverability mode: {other}")),
        };
        return (class::CONTROL, format!("Set discoverability: {mode} (AT+JDIS={arg})"));
    }
    if let Some(args) = line.strip_prefix("AT+JRLS=") {
        return (class::CONTROL, format!("Register local SDP service: {args}"));
    }
    if line == "AT+JSCR" {
        return (class::CONTROL, "Enable SPP stream mode (AT+JSCR)".into());
    }
    if let Some(args) = line.strip_prefix("AT+JCCR=") {
        return (class::CONTROL, format!("Create connection: {args}"));
    }
    if line == "AT+JINF" || line == "AT+JRBD" {
        return (class::CONTROL, format!("Query device info ({line})"));
    }
    (class::WARN, format!("Unsupported command: {line}"))
}

fn decode_device_reply(line: &str) -> (u8, String) {
    if line == "ROK" {
        return (class::ACK, "Device initialized (ROK)".into());
    }
    if line == "OK" {
        return (class::ACK, "Device acknowledged command (OK)".into());
    }
    if let Some(code) = line.strip_prefix("ERR=") {
        return (class::ERROR, format!("Device error code {code}"));
    }
    if let Some(args) = line.strip_prefix("+RCOI=") {
        return (class::ADDRESS, format!("Connection indication: {args}"));
    }
    if let Some(args) = line.strip_prefix("+RCCR=") {
        return (class::ADDRESS, format!("Connection confirmation: {args}"));
    }
    if let Some(args) = line.strip_prefix("+RDAI=") {
        return (class::DATA, format!("Data indication: {args}"));
    }
    (class::WARN, format!("Unknown reply: {line}"))
}

pub fn decode_stacked(
    _c: &Pan1321Config,
    parent_frames: &[ProtocolFrame],
    cancel: &AtomicBool,
    rows: &mut [Vec<Annotation>],
    _out_frames: &mut Vec<ProtocolFrame>,
) {
    let mut rx_buf = LineBuf::default();
    let mut tx_buf = LineBuf::default();

    for (i, frame) in parent_frames.iter().enumerate() {
        if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(tag) = frame.data.get(0).and_then(|v| v.as_str()) else {
            continue;
        };
        if tag != "DATA" {
            continue;
        }
        let Some(rxtx) = frame.data.get(1).and_then(|v| v.as_u64()) else {
            continue;
        };
        let Some(val) = frame
            .data
            .get(2)
            .and_then(|v| v.get(0))
            .and_then(|v| v.as_u64())
        else {
            continue;
        };
        let byte = (val & 0xFF) as u8;

        if rxtx == 1 {
            if let Some((start, end, line)) = tx_buf.push(byte, frame.start, frame.end) {
                let (cls, text) = decode_host_command(&line);
                rows[0].push(Annotation { start, end, row: 0, class: cls, text });
            }
        } else if rxtx == 0 {
            if let Some((start, end, line)) = rx_buf.push(byte, frame.start, frame.end) {
                let (cls, text) = decode_device_reply(&line);
                rows[1].push(Annotation { start, end, row: 1, class: cls, text });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn uart_str(rxtx: u8, s: &str, base: &mut u64) -> Vec<ProtocolFrame> {
        s.bytes()
            .map(|b| {
                let st = *base;
                *base += 10;
                ProtocolFrame { start: st, end: st + 8, data: json!(["DATA", rxtx, [b, []]]) }
            })
            .collect()
    }

    #[test]
    fn decodes_host_at_commands_and_device_replies() {
        let mut t = 100u64;
        let mut frames = Vec::new();
        frames.extend(uart_str(0, "ROK\r\n", &mut t));
        frames.extend(uart_str(1, "AT+JSEC=1,1,2,04,7777\r\n", &mut t));
        frames.extend(uart_str(0, "OK\r\n", &mut t));
        frames.extend(uart_str(1, "AT+JSLN=21,MyCoolBluetoothDevice\r\n", &mut t));
        frames.extend(uart_str(0, "ERR=-1\r\n", &mut t));

        let mut rows = vec![Vec::new(), Vec::new()];
        let mut out = Vec::new();
        decode_stacked(&Pan1321Config::default(), &frames, &AtomicBool::new(false), &mut rows, &mut out);

        assert_eq!(rows[0].len(), 2);
        assert!(rows[0][0].text.contains("7777"));
        assert!(rows[0][1].text.contains("MyCoolBluetoothDevice"));
        assert_eq!(rows[1].len(), 3);
        assert!(rows[1][0].text.contains("ROK"));
        assert!(rows[1][1].text.contains("OK"));
        assert!(rows[1][2].text.contains("-1"));
        assert_eq!(rows[1][2].class, class::ERROR);
    }
}
