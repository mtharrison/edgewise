use super::{class, fmt_value, Annotation, Format, ProtocolFrame};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct I2cConfig {
    pub scl: u8,
    pub sda: u8,
    pub format: Format,
}

impl Default for I2cConfig {
    fn default() -> Self {
        I2cConfig { scl: 0, sda: 1, format: Format::Hex }
    }
}

pub fn decode(c: &I2cConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    decode_with_frames(c, s, cancel, out, &mut |_| {});
}

pub fn decode_with_frames(
    c: &I2cConfig,
    s: &Snapshot,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
    fout: &mut dyn FnMut(ProtocolFrame),
) {
    let scl_m = channel_mask(c.scl);
    let sda_m = channel_mask(c.sda);
    let mask = scl_m | sda_m;
    let next_edge = |e: u64| s.next_change(mask, e).unwrap_or(e.saturating_add(1).min(s.len));

    let mut prev = s.get(0);
    let mut pos = 0u64;
    let mut in_frame = false;
    let mut first_byte = false;
    let mut expect_ack = false;
    let mut is_read = false;
    let mut bits = 0u32;
    let mut value = 0u32;
    let mut byte_start = 0u64;
    let mut bitwidth = 1u64;
    let mut byte_bits: Vec<[u64; 3]> = Vec::with_capacity(8);
    let mut n = 0u32;
    let mut last_edge = 0u64;

    while let Some(e) = s.next_change(mask, pos) {
        n += 1;
        if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let v = s.get(e);
        let (scl0, scl1) = (prev & scl_m != 0, v & scl_m != 0);
        let (sda0, sda1) = (prev & sda_m != 0, v & sda_m != 0);
        prev = v;
        pos = e;
        let since = e - last_edge;
        last_edge = e;

        if scl0 && scl1 && sda0 != sda1 {
            // I2C-1: Ignore SDA rising while SCL=1 when not in a frame (matches i2c/pd.py FIND START).
            if sda1 && !in_frame {
                continue;
            }
            let (text, start, py_cmd) = if !sda1 {
                if in_frame {
                    ("Sr", true, "START REPEAT")
                } else {
                    ("S", true, "START")
                }
            } else {
                ("P", false, "STOP")
            };
            // A stop is followed by idle bus, so mirror the setup time instead of spanning the gap.
            // I2C-4: Clamp STOP end to s.len.
            let end = if start {
                next_edge(e)
            } else {
                e.saturating_add(since.max(1)).min(s.len)
            };
            out(Annotation { start: e, end, row: 1, class: class::CONTROL, text: text.into() });
            fout(ProtocolFrame { start: e, end: e, data: json!([py_cmd, null]) });
            in_frame = start;
            first_byte = start;
            expect_ack = false;
            if !start {
                is_read = false;
            }
            bits = 0;
            value = 0;
            byte_bits.clear();
            continue;
        }
        if !in_frame || scl0 || !scl1 {
            continue;
        }
        // SCL rising edge: sample ACK/NACK or next data/address bit.
        if expect_ack {
            let ack = !sda1;
            let ack_end = e.saturating_add(bitwidth);
            out(Annotation {
                start: e,
                end: ack_end.min(s.len),
                row: 1,
                class: if ack { class::ACK } else { class::WARN },
                text: if ack { "ACK" } else { "NACK" }.into(),
            });
            fout(ProtocolFrame { start: e, end: ack_end, data: json!([if ack { "ACK" } else { "NACK" }, null]) });
            expect_ack = false;
            continue;
        }
        if bits == 0 {
            byte_start = e;
            byte_bits.clear();
        }
        if let Some(prev_bit) = byte_bits.last_mut() {
            prev_bit[2] = e;
        }
        byte_bits.push([sda1 as u64, e, e]);
        value = value << 1 | sda1 as u32;
        bits += 1;
        if bits < 8 {
            continue;
        }
        // I2C-2: Emit the 8-bit byte on the 8th clock edge (estimating end from bit width like i2c/pd.py)
        // instead of waiting for the 9th ACK edge.
        bitwidth = byte_bits[6][2].saturating_sub(byte_bits[6][1]).max(1);
        let byte_end = e.saturating_add(bitwidth);
        byte_bits[7][2] = byte_end;
        let lsb_bits: Vec<[u64; 3]> = byte_bits.iter().rev().copied().collect();
        fout(ProtocolFrame { start: byte_start, end: byte_end, data: json!(["BITS", lsb_bits]) });

        let (cls, text, py_cmd, py_val) = if first_byte {
            is_read = value & 1 == 1;
            let rw = if is_read { "Read" } else { "Write" };
            let cmd = if is_read { "ADDRESS READ" } else { "ADDRESS WRITE" };
            (class::ADDRESS, format!("{} {}", rw, fmt_value(value >> 1, 7, c.format)), cmd, value >> 1)
        } else {
            let cmd = if is_read { "DATA READ" } else { "DATA WRITE" };
            (class::DATA, fmt_value(value, 8, c.format), cmd, value)
        };
        out(Annotation { start: byte_start, end: byte_end, row: 0, class: cls, text });
        fout(ProtocolFrame { start: byte_start, end: byte_end, data: json!([py_cmd, py_val]) });
        first_byte = false;
        expect_ack = true;
        bits = 0;
        value = 0;
        byte_bits.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    #[test]
    fn decodes_write() {
        // scl = ch0, sda = ch1, both idle high.
        let mut b = Builder::new(0b11);
        b.set(1, false); // start
        b.hold(5);
        for byte in [0xA0u8, 0x42] {
            for i in (0..9).rev() {
                b.set(0, false);
                let bitv = if i == 0 { false } else { byte >> (i - 1) & 1 == 1 };
                b.set(1, bitv);
                b.hold(4);
                b.set(0, true);
                b.hold(5);
            }
        }
        b.set(0, false);
        b.set(1, false);
        b.hold(3);
        b.set(0, true);
        b.hold(3);
        b.set(1, true); // stop
        b.hold(10);
        let s = b.snap(1_000_000);
        let mut got = vec![];
        decode(&I2cConfig::default(), &s, &AtomicBool::new(false), &mut |a| got.push(a));
        let texts: Vec<_> = got.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(texts, ["S", "Write 0x50", "ACK", "0x42", "ACK", "P"]);
    }

    #[test]
    fn ignores_spurious_stop_outside_frame() {
        // I2C-1: SDA rising while SCL=1 before any START must be ignored.
        let mut b = Builder::new(0b01); // SCL=1, SDA=0 (idle)
        b.hold(5);
        b.set(1, true); // SDA rises while SCL=1 outside frame -> NOT a STOP
        b.hold(10);
        // Now a valid START -> STOP
        b.set(1, false);
        b.hold(5);
        b.set(1, true);
        b.hold(5);
        let s = b.snap(1_000_000);
        let mut anns = vec![];
        let mut frames = vec![];
        decode_with_frames(&I2cConfig::default(), &s, &AtomicBool::new(false), &mut |a| anns.push(a), &mut |f| frames.push(f));
        let texts: Vec<_> = anns.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(texts, ["S", "P"]);
        let tags: Vec<_> = frames.iter().filter_map(|f| f.data.get(0).and_then(|v| v.as_str())).collect();
        assert_eq!(tags, ["START", "STOP"]);
    }

    #[test]
    fn emits_final_byte_at_eof_without_ack_and_estimates_bitwidth() {
        // I2C-2: 8th clock edge emits byte immediately without waiting for 9th ACK edge,
        // and does not stretch end across a clock-stretch gap before ACK.
        let mut b = Builder::new(0b11);
        b.set(1, false); // START
        b.hold(5);
        // Byte 1: 0xA0 (Write 0x50), followed by a long 50-sample stretch before ACK
        for i in (0..8).rev() {
            b.set(0, false);
            b.set(1, (0xA0u8 >> i) & 1 == 1);
            b.hold(4);
            b.set(0, true);
            b.hold(5);
        }
        b.set(0, false);
        b.set(1, false);
        b.hold(60); // clock stretch before ACK!
        b.set(0, true); // ACK rising edge
        b.hold(5);
        // Byte 2: 0x66 with NO 9th ACK clock before EOF!
        for i in (0..8).rev() {
            b.set(0, false);
            b.set(1, (0x66u8 >> i) & 1 == 1);
            b.hold(4);
            b.set(0, true);
            b.hold(2);
        }
        let s = b.snap(1_000_000);
        let mut anns = vec![];
        let mut frames = vec![];
        decode_with_frames(&I2cConfig::default(), &s, &AtomicBool::new(false), &mut |a| anns.push(a), &mut |f| frames.push(f));
        let data_anns: Vec<_> = anns.iter().filter(|a| a.row == 0).collect();
        assert_eq!(data_anns.len(), 2);
        assert_eq!(data_anns[0].text, "Write 0x50");
        assert_eq!(data_anns[1].text, "0x66");
        // Byte 1 end must NOT be stretched by the 60-sample clock stretch before ACK.
        let ack_ann = anns.iter().find(|a| a.text == "ACK").unwrap();
        assert!(data_anns[0].end < ack_ann.start - 40, "byte end {} stretched to ack {}", data_anns[0].end, ack_ann.start);
        assert!(frames.iter().any(|f| f.data == json!(["DATA WRITE", 0x66])));
    }

    #[test]
    fn smbus_wakeup_stop_mid_address_resets_and_clamps_stop_end() {
        // I2C-3 & I2C-4: Aborted START..STOP resets for next frame, and STOP end is clamped to s.len.
        let mut b = Builder::new(0b11);
        b.set(1, false); // START (SMBus wake-up pulse)
        b.hold(10);
        b.set(1, true); // STOP with 0 data bits
        b.hold(10);
        // Real transaction: Write 0x5A, byte 0x07
        b.set(1, false);
        b.hold(5);
        for byte in [0xB4u8, 0x07] {
            for i in (0..9).rev() {
                b.set(0, false);
                let bitv = if i == 0 { false } else { byte >> (i - 1) & 1 == 1 };
                b.set(1, bitv);
                b.hold(4);
                b.set(0, true);
                b.hold(5);
            }
        }
        b.set(0, false);
        b.set(1, false);
        b.hold(50); // long setup before STOP
        b.set(0, true);
        b.hold(50);
        b.set(1, true); // STOP right at EOF (only 2 samples remaining)
        b.hold(2);
        let s = b.snap(1_000_000);
        let mut anns = vec![];
        decode(&I2cConfig::default(), &s, &AtomicBool::new(false), &mut |a| anns.push(a));
        let texts: Vec<_> = anns.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(texts, ["S", "P", "S", "Write 0x5A", "ACK", "0x07", "ACK", "P"]);
        let last_p = anns.last().unwrap();
        assert!(last_p.end <= s.len, "STOP end {} exceeded s.len {}", last_p.end, s.len);
    }
}
