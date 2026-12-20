use super::{bit, class, fmt_value, Annotation, Format, ProtocolFrame};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Parity {
    #[default]
    None,
    Even,
    Odd,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UartConfig {
    pub channel: u8,
    pub baud: f64,
    pub data_bits: u8,
    pub parity: Parity,
    pub stop_bits: f64,
    pub invert: bool,
    pub msb_first: bool,
    pub format: Format,
}

impl Default for UartConfig {
    fn default() -> Self {
        UartConfig {
            channel: 0,
            baud: 115200.0,
            data_bits: 8,
            parity: Parity::None,
            stop_bits: 1.0,
            invert: false,
            msb_first: false,
            format: Format::Hex,
        }
    }
}

pub fn decode(c: &UartConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    decode_with_frames(c, s, cancel, out, &mut |_| {});
}

pub fn decode_with_frames(
    c: &UartConfig,
    s: &Snapshot,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
    fout: &mut dyn FnMut(ProtocolFrame),
) {
    let spb = s.meta.samplerate as f64 / c.baud;
    if spb < 2.0 || c.data_bits == 0 || c.data_bits > 9 {
        return;
    }
    let mask = channel_mask(c.channel);
    let active = |i: u64| bit(s, c.channel, i) == c.invert; // start bit level
    let par_bits = if c.parity == Parity::None { 0.0 } else { 1.0 };
    let frame_samples = ((1.0 + c.data_bits as f64 + par_bits + c.stop_bits) * spb).ceil() as u64;
    let at = |start: u64, bits: f64| start + (spb * bits) as u64;
    let mut pos = 0u64;
    let mut last_frame_end: Option<u64> = None;
    let mut n = 0u32;
    while let Some(e) = s.next_change(mask, pos) {
        n += 1;
        if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        pos = e;
        if !active(e) {
            continue;
        }
        let mid = at(e, 0.5);
        let frame_end = at(e, 1.0 + c.data_bits as f64 + par_bits + c.stop_bits);
        if frame_end >= s.len {
            return;
        }
        if !active(mid) {
            continue; // glitch
        }
        if let Some(prev_end) = last_frame_end {
            if e.saturating_sub(prev_end) >= frame_samples {
                fout(ProtocolFrame { start: prev_end, end: e, data: json!(["IDLE", 0, 0]) });
            }
        }
        let mut value = 0u32;
        let mut ones = 0;
        let mut bit_tuples: Vec<[u64; 3]> = Vec::with_capacity(c.data_bits as usize);
        for i in 0..c.data_bits {
            let b_ss = at(e, 1.0 + i as f64);
            let b_es = at(e, 2.0 + i as f64);
            let b = !active(at(e, 1.5 + i as f64));
            ones += b as u32;
            let idx = if c.msb_first { c.data_bits - 1 - i } else { i };
            value |= (b as u32) << idx;
            bit_tuples.push([b as u64, b_ss, b_es]);
        }
        let mut parity_ok = true;
        let mut parity_val = 0u32;
        if c.parity != Parity::None {
            parity_val = !active(at(e, 1.5 + c.data_bits as f64)) as u32;
            let total = ones + parity_val;
            parity_ok = if c.parity == Parity::Even { total % 2 == 0 } else { total % 2 == 1 };
        }
        let stop_at = at(e, 1.5 + c.data_bits as f64 + par_bits);
        let framing_ok = !active(stop_at);
        let valid = parity_ok && framing_ok;
        out(Annotation {
            start: e,
            end: frame_end,
            row: 0,
            class: if valid { class::DATA } else { class::WARN },
            text: fmt_value(value, c.data_bits, c.format),
        });
        if !valid {
            out(Annotation {
                start: e,
                end: frame_end,
                row: 1,
                class: class::ERROR,
                text: if !framing_ok { "Framing error" } else { "Parity error" }.into(),
            });
        }

        // Sigrok OUTPUT_PYTHON compatible sequence for UART (rxtx=0).
        let start_end = at(e, 1.0);
        fout(ProtocolFrame { start: e, end: start_end, data: json!(["STARTBIT", 0, 0]) });
        let data_ss = at(e, 1.0);
        let data_es = at(e, 1.0 + c.data_bits as f64);
        fout(ProtocolFrame { start: data_ss, end: data_es, data: json!(["DATA", 0, [value, bit_tuples]]) });
        if c.parity != Parity::None {
            let p_ss = data_es;
            let p_es = at(e, 2.0 + c.data_bits as f64);
            if parity_ok {
                fout(ProtocolFrame { start: p_ss, end: p_es, data: json!(["PARITYBIT", 0, parity_val]) });
            } else {
                let expected = if c.parity == Parity::Even { ones % 2 } else { (ones + 1) % 2 };
                fout(ProtocolFrame { start: p_ss, end: p_es, data: json!(["PARITY ERROR", 0, [expected, parity_val]]) });
            }
        }
        let stop_ss = at(e, 1.0 + c.data_bits as f64 + par_bits);
        fout(ProtocolFrame {
            start: stop_ss,
            end: frame_end,
            data: json!([if framing_ok { "STOPBIT" } else { "INVALID STOPBIT" }, 0, if framing_ok { 1 } else { 0 }]),
        });
        fout(ProtocolFrame { start: e, end: frame_end, data: json!(["FRAME", 0, [value, valid]]) });

        last_frame_end = Some(frame_end);
        pos = stop_at;
    }
    if let Some(prev_end) = last_frame_end {
        if s.len.saturating_sub(prev_end) >= frame_samples {
            fout(ProtocolFrame { start: prev_end, end: s.len, data: json!(["IDLE", 0, 0]) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    #[test]
    fn decodes_bytes() {
        let spb = 10;
        let mut b = Builder::new(1);
        for &byte in b"Hi" {
            b.set(0, false);
            b.hold(spb - 1);
            for i in 0..8 {
                b.set(0, byte >> i & 1 == 1);
                b.hold(spb - 1);
            }
            b.set(0, true);
            b.hold(spb * 3);
        }
        let s = b.snap(1_000_000);
        let cfg = UartConfig { baud: 100_000.0, format: Format::Ascii, ..Default::default() };
        let mut got = vec![];
        decode(&cfg, &s, &AtomicBool::new(false), &mut |a| got.push(a));
        let texts: Vec<_> = got.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(texts, ["H", "i"]);
    }
}
