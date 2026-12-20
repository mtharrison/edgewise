use super::{bit, class, fmt_value, Annotation, Format, ProtocolFrame};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CanConfig {
    pub channel: u8,
    pub bitrate: f64,
    pub sample_point: f64,
    pub invert: bool,
    pub format: Format,
}

impl Default for CanConfig {
    fn default() -> Self {
        CanConfig {
            channel: 0,
            bitrate: 500_000.0,
            sample_point: 0.75,
            invert: false,
            format: Format::Hex,
        }
    }
}

/// CAN 2.0 CRC-15 (polynomial 0x4599).
#[cfg(test)]
pub(crate) fn crc15(bits: &[bool]) -> u16 {
    let mut crc = 0u16;
    for &b in bits {
        let nxt = (b as u16) ^ ((crc >> 14) & 1);
        crc = (crc << 1) & 0x7FFF;
        if nxt != 0 {
            crc ^= 0x4599;
        }
    }
    crc
}

pub fn decode(c: &CanConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    decode_with_frames(c, s, cancel, out, &mut |_| {});
}

pub fn decode_with_frames(
    c: &CanConfig,
    s: &Snapshot,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
    fout: &mut dyn FnMut(ProtocolFrame),
) {
    let spb = s.meta.samplerate as f64 / c.bitrate;
    if spb < 4.0 || !spb.is_finite() {
        return;
    }
    let sp = c.sample_point.clamp(0.25, 0.9);
    let mask = channel_mask(c.channel);
    let level = |i: u64| bit(s, c.channel, i) ^ c.invert; // true = recessive (1), false = dominant (0)

    let mut pos = 0u64;
    let mut guard = 0u32;

    while let Some(e) = s.next_change(mask, pos) {
        guard += 1;
        if guard % 1024 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        pos = e;
        // SOF is a recessive -> dominant transition.
        if level(e) {
            continue;
        }
        let sof_mid = e + (spb * sp) as u64;
        if sof_mid >= s.len || level(sof_mid) {
            continue; // glitch
        }

        // Incremental CAN CRC-15 helper so we don't hold a Vec borrow across bit reads.
        struct CanReader<'a> {
            s: &'a Snapshot,
            ch: u8,
            invert: bool,
            mask: u64,
            spb: f64,
            sp: f64,
            bit_start: f64,
            last_raw: bool,
            run_val: bool,
            run_len: u8,
            crc: u16,
            stuff_error: Option<(u64, u64)>,
        }

        impl<'a> CanReader<'a> {
            fn level(&self, i: u64) -> bool {
                bit(self.s, self.ch, i) ^ self.invert
            }

            fn next_raw(&mut self) -> Option<(bool, u64, u64)> {
                let expected = self.bit_start + self.spb;
                if self.last_raw {
                    let win_lo = (self.bit_start + self.spb * 0.65) as u64;
                    let win_hi = (self.bit_start + self.spb * 1.35) as u64;
                    if win_lo < self.s.len {
                        if let Some(edge) = self.s.next_change(self.mask, win_lo) {
                            if edge <= win_hi && !self.level(edge) {
                                self.bit_start = edge as f64;
                            } else {
                                self.bit_start = expected;
                            }
                        } else {
                            self.bit_start = expected;
                        }
                    } else {
                        self.bit_start = expected;
                    }
                } else {
                    self.bit_start = expected;
                }
                let sample_at = (self.bit_start + self.spb * self.sp) as u64;
                let b_start = self.bit_start as u64;
                let b_end = (self.bit_start + self.spb) as u64;
                if sample_at >= self.s.len || b_end > self.s.len {
                    return None;
                }
                let v = self.level(sample_at);
                self.last_raw = v;
                Some((v, b_start, b_end))
            }

            fn read_bit(&mut self, destuff: bool, add_crc: bool) -> Option<(bool, u64, u64)> {
                loop {
                    let (v, bs, be) = self.next_raw()?;
                    if destuff {
                        if self.run_len == 5 {
                            if v == self.run_val {
                                self.stuff_error = Some((bs, be));
                                return None;
                            }
                            self.run_val = v;
                            self.run_len = 1;
                            continue;
                        }
                        if v == self.run_val {
                            self.run_len += 1;
                        } else {
                            self.run_val = v;
                            self.run_len = 1;
                        }
                    }
                    if add_crc {
                        let nxt = (v as u16) ^ ((self.crc >> 14) & 1);
                        self.crc = (self.crc << 1) & 0x7FFF;
                        if nxt != 0 {
                            self.crc ^= 0x4599;
                        }
                    }
                    return Some((v, bs, be));
                }
            }

            fn read_u32(&mut self, n: u8, destuff: bool, add_crc: bool) -> Option<(u32, u64, u64)> {
                let mut val = 0u32;
                let mut first_s = 0u64;
                let mut last_e = 0u64;
                for i in 0..n {
                    let (b, bs, be) = self.read_bit(destuff, add_crc)?;
                    if i == 0 {
                        first_s = bs;
                    }
                    last_e = be;
                    val = (val << 1) | (b as u32);
                }
                Some((val, first_s, last_e))
            }
        }

        // SOF is dominant (0), which shifts CRC from 0 -> 0.
        let mut rdr = CanReader {
            s,
            ch: c.channel,
            invert: c.invert,
            mask,
            spb,
            sp,
            bit_start: e as f64,
            last_raw: false,
            run_val: false,
            run_len: 1,
            crc: 0,
            stuff_error: None,
        };

        let sof_end = (e as f64 + spb) as u64;
        let mut fields: Vec<Annotation> = vec![Annotation {
            start: e,
            end: sof_end,
            row: 1,
            class: class::CONTROL,
            text: "SOF".into(),
        }];

        let parsed = (|| -> Option<()> {
            let (id_a, id_start, _) = rdr.read_u32(11, true, true)?;
            let (rtr_or_srr, _, _) = rdr.read_bit(true, true)?;
            let (ide, _, ide_end) = rdr.read_bit(true, true)?;

            let (id, extended, rtr, id_end) = if ide {
                let (id_b, _, idb_end) = rdr.read_u32(18, true, true)?;
                let (rtr, _, rtr_end) = rdr.read_bit(true, true)?;
                let (_r1, _, _) = rdr.read_bit(true, true)?;
                let (_r0, _, _) = rdr.read_bit(true, true)?;
                ((id_a << 18) | id_b, true, rtr, rtr_end.max(idb_end))
            } else {
                let (_r0, _, r0_end) = rdr.read_bit(true, true)?;
                (id_a, false, rtr_or_srr, r0_end.max(ide_end))
            };

            fields.push(Annotation {
                start: id_start,
                end: id_end,
                row: 1,
                class: class::ADDRESS,
                text: if extended {
                    format!("EXT 0x{id:08X}{}", if rtr { " RTR" } else { "" })
                } else {
                    format!("ID 0x{id:03X}{}", if rtr { " RTR" } else { "" })
                },
            });

            let (dlc_raw, dlc_s, dlc_e) = rdr.read_u32(4, true, true)?;
            let dlc = (dlc_raw as usize).min(8);
            fields.push(Annotation {
                start: dlc_s,
                end: dlc_e,
                row: 1,
                class: class::CONTROL,
                text: format!("DLC {dlc_raw}"),
            });

            let mut payload = Vec::with_capacity(dlc);
            if !rtr {
                for _ in 0..dlc {
                    let (byte, bs, be) = rdr.read_u32(8, true, true)?;
                    payload.push(byte as u8);
                    fields.push(Annotation {
                        start: bs,
                        end: be,
                        row: 1,
                        class: class::DATA,
                        text: fmt_value(byte, 8, c.format),
                    });
                }
            }

            let expected_crc = rdr.crc;
            let (rx_crc, crc_s, crc_e) = rdr.read_u32(15, true, false)?;
            let crc_ok = rx_crc as u16 == expected_crc;
            fields.push(Annotation {
                start: crc_s,
                end: crc_e,
                row: 1,
                class: if crc_ok { class::ACK } else { class::ERROR },
                text: if crc_ok {
                    format!("CRC 0x{rx_crc:04X}")
                } else {
                    format!("CRC 0x{rx_crc:04X} != 0x{expected_crc:04X}")
                },
            });

            // CRC delimiter (1 recessive), ACK slot (0=ACK, 1=NACK), ACK delimiter (1 recessive), EOF (7 recessive).
            let (crc_del, _, _) = rdr.read_bit(false, false)?;
            let (ack_slot, ack_s, ack_e) = rdr.read_bit(false, false)?;
            let (_ack_del, _, _) = rdr.read_bit(false, false)?;
            let acked = !ack_slot;
            fields.push(Annotation {
                start: ack_s,
                end: ack_e,
                row: 1,
                class: if acked { class::ACK } else { class::WARN },
                text: if acked { "ACK" } else { "NACK" }.into(),
            });

            // Consume up to 7 EOF bits (stop early if bus ends).
            let mut frame_end = ack_e;
            for _ in 0..7 {
                if let Some((_, _, be)) = rdr.read_bit(false, false) {
                    frame_end = be;
                } else {
                    break;
                }
            }

            let data_str = if rtr {
                "RTR".to_string()
            } else if payload.is_empty() {
                String::new()
            } else {
                payload.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
            };
            let id_str = if extended { format!("0x{id:08X}") } else { format!("0x{id:03X}") };
            let summary = if data_str.is_empty() {
                format!("{id_str} [{dlc_raw}]")
            } else {
                format!("{id_str} [{dlc_raw}] {data_str}")
            };

            let frame_cls = if !crc_ok || !crc_del {
                class::ERROR
            } else if !acked {
                class::WARN
            } else {
                class::DATA
            };
            out(Annotation { start: e, end: frame_end, row: 0, class: frame_cls, text: summary });
            fout(ProtocolFrame {
                start: e,
                end: frame_end,
                data: json!(["FRAME", {
                    "id": id,
                    "extended": extended,
                    "rtr": rtr,
                    "dlc": dlc_raw,
                    "data": payload,
                    "crcOk": crc_ok,
                    "ackOk": acked
                }]),
            });
            for f in fields {
                out(f);
            }
            if !crc_ok {
                out(Annotation {
                    start: crc_s,
                    end: crc_e,
                    row: 2,
                    class: class::ERROR,
                    text: format!("CRC mismatch (got 0x{rx_crc:04X}, expected 0x{expected_crc:04X})"),
                });
            }
            if !acked {
                out(Annotation { start: ack_s, end: ack_e, row: 2, class: class::WARN, text: "Missing ACK".into() });
            }
            pos = frame_end.saturating_sub(1);
            Some(())
        })();

        if parsed.is_none() {
            if let Some((se_s, se_e)) = rdr.stuff_error {
                out(Annotation { start: se_s, end: se_e, row: 2, class: class::ERROR, text: "Stuff error".into() });
                pos = se_e;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    pub(crate) fn build_can_frame(b: &mut Builder, ch: u8, spb: usize, id: u32, extended: bool, data: &[u8], ack: bool) {
        let mut raw_bits: Vec<bool> = Vec::new();
        raw_bits.push(false); // SOF
        if extended {
            let id_a = (id >> 18) & 0x7FF;
            let id_b = id & 0x3FFFF;
            for i in (0..11).rev() {
                raw_bits.push((id_a >> i) & 1 == 1);
            }
            raw_bits.push(true); // SRR
            raw_bits.push(true); // IDE
            for i in (0..18).rev() {
                raw_bits.push((id_b >> i) & 1 == 1);
            }
            raw_bits.push(false); // RTR
            raw_bits.push(false); // r1
            raw_bits.push(false); // r0
        } else {
            for i in (0..11).rev() {
                raw_bits.push((id >> i) & 1 == 1);
            }
            raw_bits.push(false); // RTR
            raw_bits.push(false); // IDE
            raw_bits.push(false); // r0
        }
        let dlc = data.len() as u32;
        for i in (0..4).rev() {
            raw_bits.push((dlc >> i) & 1 == 1);
        }
        for &byte in data {
            for i in (0..8).rev() {
                raw_bits.push((byte >> i) & 1 == 1);
            }
        }
        let crc = crc15(&raw_bits);
        for i in (0..15).rev() {
            raw_bits.push((crc >> i) & 1 == 1);
        }

        // Apply bit stuffing to SOF..CRC.
        let mut wire: Vec<bool> = Vec::new();
        let mut run_v = true;
        let mut run_n = 0u8;
        for &bit in &raw_bits {
            wire.push(bit);
            if run_n == 0 || bit != run_v {
                run_v = bit;
                run_n = 1;
            } else {
                run_n += 1;
            }
            if run_n == 5 {
                let stuff = !bit;
                wire.push(stuff);
                run_v = stuff;
                run_n = 1;
            }
        }
        // Unstuffed tail: CRC del (1), ACK (0 if ack), ACK del (1), 7x EOF (1), 3x IFS (1).
        wire.push(true);
        wire.push(!ack);
        wire.push(true);
        for _ in 0..10 {
            wire.push(true);
        }

        for bit in wire {
            b.set(ch, bit);
            b.hold(spb - 1);
        }
    }

    #[test]
    fn decodes_standard_and_extended_frames() {
        let mut b = Builder::new(1);
        build_can_frame(&mut b, 0, 20, 0x123, false, &[0xDE, 0xAD, 0xBE, 0xEF], true);
        build_can_frame(&mut b, 0, 20, 0x18DAF110, true, &[0x02, 0x01], false);
        let s = b.snap(10_000_000); // 20 samples/bit = 500 kbps
        let cfg = CanConfig { channel: 0, bitrate: 500_000.0, ..Default::default() };
        let mut got = vec![];
        decode(&cfg, &s, &AtomicBool::new(false), &mut |a| got.push(a));
        let frames: Vec<&Annotation> = got.iter().filter(|a| a.row == 0).collect();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].text, "0x123 [4] DE AD BE EF");
        assert_eq!(frames[0].class, class::DATA);
        assert_eq!(frames[1].text, "0x18DAF110 [2] 02 01");
        assert_eq!(frames[1].class, class::WARN); // NACK
        let errs: Vec<&str> = got.iter().filter(|a| a.row == 2).map(|a| a.text.as_str()).collect();
        assert_eq!(errs, ["Missing ACK"]);
    }
}
