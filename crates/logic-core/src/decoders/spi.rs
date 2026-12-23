use super::{class, fmt_value, Annotation, Format, ProtocolFrame};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SpiConfig {
    pub clk: u8,
    pub mosi: Option<u8>,
    pub miso: Option<u8>,
    pub cs: Option<u8>,
    pub cs_active_low: bool,
    pub cpol: u8,
    pub cpha: u8,
    pub word_bits: u8,
    pub msb_first: bool,
    pub format: Format,
}

impl Default for SpiConfig {
    fn default() -> Self {
        SpiConfig {
            clk: 0,
            mosi: Some(1),
            miso: Some(2),
            cs: Some(3),
            cs_active_low: true,
            cpol: 0,
            cpha: 0,
            word_bits: 8,
            msb_first: true,
            format: Format::Hex,
        }
    }
}

pub fn decode(c: &SpiConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    decode_with_frames(c, s, cancel, out, &mut |_| {});
}

pub fn decode_with_frames(
    c: &SpiConfig,
    s: &Snapshot,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
    fout: &mut dyn FnMut(ProtocolFrame),
) {
    if c.mosi.is_none() && c.miso.is_none() {
        return;
    }
    let bits_per_word = c.word_bits.clamp(1, 32) as u32;
    let clk_m = channel_mask(c.clk);
    let cs_m = c.cs.map_or(0u64, channel_mask);
    let mask = clk_m | cs_m;
    let sample_on_rising = (c.cpol & 1) == (c.cpha & 1);
    let cs_active = |v: u64| cs_m == 0 || ((v & cs_m != 0) != c.cs_active_low);
    let get = |v: u64, ch: Option<u8>| ch.map(|ch| ((v & channel_mask(ch)) != 0) as u32);

    let mut prev = s.get(0);
    let mut ss_transfer: Option<u64> = None;
    if cs_m != 0 {
        let init_cs = if prev & cs_m != 0 { 1 } else { 0 };
        fout(ProtocolFrame { start: 0, end: 0, data: json!(["CS-CHANGE", null, init_cs]) });
        if cs_active(prev) {
            ss_transfer = Some(0);
        }
    } else {
        fout(ProtocolFrame { start: 0, end: 0, data: json!(["CS-CHANGE", null, null]) });
    }

    let mut pos = 0u64;
    let mut nbits = 0u32;
    let (mut mosi, mut miso) = (0u32, 0u32);
    let mut word_start = 0u64;
    let mut prev_bit_start = 0u64;
    let mut mosi_bits: Vec<[u64; 3]> = Vec::with_capacity(bits_per_word as usize);
    let mut miso_bits: Vec<[u64; 3]> = Vec::with_capacity(bits_per_word as usize);
    let mut mosi_bytes: Vec<[u64; 3]> = Vec::new();
    let mut miso_bytes: Vec<[u64; 3]> = Vec::new();
    let mut n = 0u32;

    while let Some(e) = s.next_change(mask, pos) {
        n += 1;
        if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let v = s.get(e);
        let changed = prev ^ v;
        let was = prev;
        prev = v;
        pos = e;
        if changed & cs_m != 0 {
            let old_cs = if was & cs_m != 0 { 1 } else { 0 };
            let new_cs = if v & cs_m != 0 { 1 } else { 0 };
            fout(ProtocolFrame { start: e, end: e, data: json!(["CS-CHANGE", old_cs, new_cs]) });
            if cs_active(v) {
                ss_transfer = Some(e);
                mosi_bytes.clear();
                miso_bytes.clear();
            } else if let Some(ss_t) = ss_transfer.take() {
                fout(ProtocolFrame {
                    start: ss_t,
                    end: e,
                    data: json!(["TRANSFER", mosi_bytes, miso_bytes]),
                });
                mosi_bytes.clear();
                miso_bytes.clear();
            }
            nbits = 0; // word boundary on any CS transition
            mosi_bits.clear();
            miso_bits.clear();
        }
        // SPI-3: Do not skip a sampling clock edge occurring on the same sample CS asserts.
        if changed & clk_m == 0 || !cs_active(v) {
            continue;
        }
        let rising = v & clk_m != 0;
        if rising != sample_on_rising {
            continue;
        }
        if nbits == 0 {
            word_start = e;
            mosi = 0;
            miso = 0;
            mosi_bits.clear();
            miso_bits.clear();
        } else {
            if let Some(last) = mosi_bits.last_mut() {
                last[2] = e;
            }
            if let Some(last) = miso_bits.last_mut() {
                last[2] = e;
            }
        }
        // SPI-1: Estimate final bit end from previous bit period (like spi/pd.py),
        // clamped to s.len, instead of scanning across idle gaps via next_change(clk_m, e).
        let est_es = if nbits > 0 {
            e.saturating_add(e.saturating_sub(prev_bit_start).max(1))
        } else {
            e
        };
        prev_bit_start = e;

        let shift = |acc: u32, b: u32| {
            if c.msb_first {
                acc << 1 | b
            } else {
                acc | b << nbits
            }
        };
        if let Some(b) = get(v, c.mosi) {
            mosi = shift(mosi, b);
            mosi_bits.push([b as u64, e, est_es]);
        }
        if let Some(b) = get(v, c.miso) {
            miso = shift(miso, b);
            miso_bits.push([b as u64, e, est_es]);
        }
        nbits += 1;
        if nbits == bits_per_word {
            let end = est_es.min(s.len);
            if let Some(last) = mosi_bits.last_mut() {
                last[2] = end;
            }
            if let Some(last) = miso_bits.last_mut() {
                last[2] = end;
            }
            let w = bits_per_word as u8;
            // SPI-2: Emit BITS (reversed order matching spi/pd.py insert(0, ...)) then DATA,
            // and accumulate TRANSFER bytes.
            let si_bits = if c.mosi.is_some() {
                let rev: Vec<[u64; 3]> = mosi_bits.iter().rev().copied().collect();
                json!(rev)
            } else {
                serde_json::Value::Null
            };
            let so_bits = if c.miso.is_some() {
                let rev: Vec<[u64; 3]> = miso_bits.iter().rev().copied().collect();
                json!(rev)
            } else {
                serde_json::Value::Null
            };
            fout(ProtocolFrame { start: word_start, end, data: json!(["BITS", si_bits, so_bits]) });
            fout(ProtocolFrame {
                start: word_start,
                end,
                data: json!(["DATA", c.mosi.map(|_| mosi), c.miso.map(|_| miso)]),
            });
            if c.mosi.is_some() {
                mosi_bytes.push([word_start, end, mosi as u64]);
                out(Annotation { start: word_start, end, row: 0, class: class::DATA, text: fmt_value(mosi, w, c.format) });
            }
            if c.miso.is_some() {
                miso_bytes.push([word_start, end, miso as u64]);
                out(Annotation { start: word_start, end, row: 1, class: class::ADDRESS, text: fmt_value(miso, w, c.format) });
            }
            nbits = 0;
            mosi_bits.clear();
            miso_bits.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    #[test]
    fn decodes_mode0() {
        // clk=0 mosi=1 miso=2 cs=3 (active low)
        let mut b = Builder::new(0b1000);
        b.set(3, false);
        b.hold(4);
        let (tx, rx) = (0xA5u8, 0x3Cu8);
        for i in (0..8).rev() {
            b.set(1, tx >> i & 1 == 1);
            b.set(2, rx >> i & 1 == 1);
            b.hold(3);
            b.set(0, true);
            b.hold(4);
            b.set(0, false);
            b.hold(3);
        }
        b.set(3, true);
        b.hold(10);
        let s = b.snap(1_000_000);
        let mut got = vec![];
        decode(&SpiConfig::default(), &s, &AtomicBool::new(false), &mut |a| got.push(a));
        let texts: Vec<_> = got.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(texts, ["0xA5", "0x3C"]);
    }

    #[test]
    fn mode3_estimates_end_without_idle_explosion_and_emits_bits_and_transfer() {
        // SPI-1 & SPI-2: Mode 3 (cpol=1, cpha=1) samples on rising edge returning to idle high.
        // A huge idle gap after the 8th bit must NOT explode the byte's end span.
        let mut b = Builder::new(0b1001); // CLK=1 (idle high), CS#=1 (deasserted)
        b.set(3, false); // CS# assert
        b.hold(10);
        for i in (0..8).rev() {
            b.set(0, false); // leading falling edge
            b.set(1, (0x5Au8 >> i) & 1 == 1);
            b.set(2, (0xC3u8 >> i) & 1 == 1);
            b.hold(4);
            b.set(0, true); // trailing rising edge (sample)
            b.hold(4);
        }
        b.hold(10_000); // huge idle gap while CLK stays high!
        b.set(3, true); // CS# deassert
        b.hold(20);
        let s = b.snap(1_000_000);
        let cfg = SpiConfig { cpol: 1, cpha: 1, ..Default::default() };
        let mut anns = vec![];
        let mut frames = vec![];
        decode_with_frames(&cfg, &s, &AtomicBool::new(false), &mut |a| anns.push(a), &mut |f| frames.push(f));
        assert_eq!(anns.len(), 2);
        assert_eq!(anns[0].text, "0x5A");
        assert_eq!(anns[1].text, "0xC3");
        // Byte duration should be ~8 bit periods (~80 samples), NOT >10,000 samples!
        assert!(anns[0].end - anns[0].start < 200, "span exploded: {}..{}", anns[0].start, anns[0].end);

        let tags: Vec<_> = frames.iter().filter_map(|f| f.data.get(0).and_then(|v| v.as_str())).collect();
        assert_eq!(tags, ["CS-CHANGE", "CS-CHANGE", "BITS", "DATA", "CS-CHANGE", "TRANSFER"]);
        let bits_f = &frames[2];
        assert_eq!(bits_f.data[1].as_array().unwrap().len(), 8);
        assert_eq!(bits_f.data[2].as_array().unwrap().len(), 8);
        let xfer_f = &frames[5];
        assert_eq!(xfer_f.data[1], json!([[anns[0].start, anns[0].end, 0x5A]]));
        assert_eq!(xfer_f.data[2], json!([[anns[1].start, anns[1].end, 0xC3]]));
    }

    #[test]
    fn samples_clock_edge_simultaneous_with_cs_assert() {
        // SPI-3: A sampling clock edge on the exact same sample CS# asserts must not be skipped.
        let mut b = Builder::new(0b1000); // CLK=0, CS#=1
        // Sample bit 7 (1) on the EXACT same sample CS# transitions 1->0 and CLK 0->1!
        let mut v = 0b0011u8; // CS#=0, MOSI=1, CLK=1
        b.samples.push(v);
        b.hold(4);
        b.set(0, false);
        b.hold(4);
        // Remaining 7 bits of 0x81 (0,0,0,0,0,0,1)
        for i in (0..7).rev() {
            v = ((0x81u8 >> i) & 1) << 1;
            b.samples.push(v);
            b.hold(3);
            b.set(0, true);
            b.hold(4);
            b.set(0, false);
            b.hold(3);
        }
        b.set(3, true);
        b.hold(10);
        let s = b.snap(1_000_000);
        let cfg = SpiConfig { miso: None, ..Default::default() };
        let mut anns = vec![];
        decode(&cfg, &s, &AtomicBool::new(false), &mut |a| anns.push(a));
        assert_eq!(anns.len(), 1);
        assert_eq!(anns[0].text, "0x81");
    }
}
