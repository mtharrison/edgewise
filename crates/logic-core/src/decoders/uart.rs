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
    Zero,
    One,
    Ignore,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UartConfig {
    pub channel: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx: Option<u8>,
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
            tx: None,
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

fn decode_channel(
    c: &UartConfig,
    s: &Snapshot,
    ch: u8,
    rxtx: u8,
    data_row: u8,
    err_row: u8,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
    fout: &mut dyn FnMut(u64, ProtocolFrame),
) {
    let spb = s.meta.samplerate as f64 / c.baud;
    if spb < 2.0 || c.data_bits == 0 || c.data_bits > 9 {
        return;
    }
    let mask = channel_mask(ch);
    let active = |i: u64| bit(s, ch, i) == c.invert; // start bit / break active level
    let par_bits = if c.parity == Parity::None { 0u32 } else { 1u32 };
    let frame_samples = ((1.0 + c.data_bits as f64 + par_bits as f64 + c.stop_bits) * spb).ceil() as u64;
    // UART-5: Sigrok-compatible rounded bit sample points (uart/pd.py get_sample_point + ceil).
    let sample_point = |start: u64, bitnum: u32| -> u64 {
        (start as f64 + (spb - 1.0) / 2.0 + (bitnum as f64) * spb).ceil() as u64
    };
    let half_floor = (spb / 2.0).floor() as u64;
    let half_ceil = (spb / 2.0).ceil() as u64;
    let half_int = (spb / 2.0) as u64;

    // Independent break detector scanning all edges on `ch` in lockstep.
    let mut break_cursor = 0u64;
    let mut break_start: Option<u64> = None;
    let mut last_frame_end: Option<u64> = None;
    let mut scan_breaks_up_to =
        |limit: u64, last_frame_end: &mut Option<u64>, fout: &mut dyn FnMut(u64, ProtocolFrame)| {
            while let Some(be) = s.next_change(mask, break_cursor) {
                if be > limit {
                    break;
                }
                break_cursor = be;
                if active(be) {
                    break_start = Some(be);
                } else if let Some(bs) = break_start.take() {
                    if be.saturating_sub(bs) >= frame_samples {
                        fout(be, ProtocolFrame { start: bs, end: be, data: json!(["BREAK", rxtx, 0]) });
                        *last_frame_end = Some(be);
                    }
                }
            }
        };

    let mut pos = 0u64;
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
        let s0 = sample_point(e, 0);
        if s0 >= s.len {
            break;
        }
        if !active(s0) {
            continue; // glitch
        }
        // UART-2: Decode the byte as long as all data bits fall inside the capture,
        // even if parity or stop bit extends past s.len.
        let last_data_at = sample_point(e, c.data_bits as u32);
        if last_data_at >= s.len {
            break;
        }
        scan_breaks_up_to(e, &mut last_frame_end, fout);

        if let Some(prev_end) = last_frame_end {
            if e.saturating_sub(prev_end) >= frame_samples {
                fout(e, ProtocolFrame { start: prev_end, end: e, data: json!(["IDLE", rxtx, 0]) });
            }
        }

        let start_ss = s0.saturating_sub(half_floor);
        let start_es = s0 + half_ceil;
        fout(s0, ProtocolFrame { start: start_ss, end: start_es, data: json!(["STARTBIT", rxtx, 0]) });

        let mut value = 0u32;
        let mut ones = 0u32;
        let mut bit_tuples: Vec<[u64; 3]> = Vec::with_capacity(c.data_bits as usize);
        let mut first_data_s = 0u64;
        for i in 0..c.data_bits {
            let si = sample_point(e, 1 + i as u32);
            if i == 0 {
                first_data_s = si;
            }
            let b = !active(si);
            ones += b as u32;
            let idx = if c.msb_first { c.data_bits - 1 - i } else { i };
            value |= (b as u32) << idx;
            bit_tuples.push([b as u64, si.saturating_sub(half_int), si + half_int]);
        }
        let data_ss = first_data_s.saturating_sub(half_floor);
        let data_es = last_data_at + half_ceil;
        fout(last_data_at, ProtocolFrame { start: data_ss, end: data_es, data: json!(["DATA", rxtx, [value, bit_tuples]]) });

        let mut parity_ok = true;
        let mut parity_span: Option<(u64, u64)> = None;
        let mut frame_end = data_es;
        let mut reached_eof = false;

        if c.parity != Parity::None {
            let sp = sample_point(e, 1 + c.data_bits as u32);
            if sp < s.len {
                let parity_val = !active(sp) as u32;
                let (ok, expected) = match c.parity {
                    Parity::None | Parity::Ignore => (true, parity_val),
                    Parity::Zero => (parity_val == 0, 0),
                    Parity::One => (parity_val == 1, 1),
                    Parity::Even => ((ones + parity_val) % 2 == 0, ones % 2),
                    Parity::Odd => ((ones + parity_val) % 2 == 1, (ones + 1) % 2),
                };
                parity_ok = ok;
                let p_ss = sp.saturating_sub(half_floor);
                let p_es = sp + half_ceil;
                parity_span = Some((p_ss, p_es));
                frame_end = p_es;
                if parity_ok {
                    fout(sp, ProtocolFrame { start: p_ss, end: p_es, data: json!(["PARITYBIT", rxtx, parity_val]) });
                } else {
                    fout(sp, ProtocolFrame { start: p_ss, end: p_es, data: json!(["PARITY ERROR", rxtx, [expected, parity_val]]) });
                }
            } else {
                reached_eof = true;
            }
        }

        let mut framing_ok = true;
        let mut stop_span: Option<(u64, u64)> = None;
        let mut next_pos = last_data_at;
        if !reached_eof && c.stop_bits > 0.0 {
            let s_stop = sample_point(e, 1 + c.data_bits as u32 + par_bits);
            if s_stop < s.len {
                let stop_val = !active(s_stop) as u32;
                framing_ok = stop_val == 1;
                let stop_ss = s_stop.saturating_sub(half_floor);
                let stop_es = s_stop + half_ceil;
                stop_span = Some((stop_ss, stop_es));
                frame_end = stop_es;
                if !framing_ok {
                    fout(s_stop, ProtocolFrame { start: stop_ss, end: stop_es, data: json!(["INVALID STOPBIT", rxtx, stop_val]) });
                }
                // UART-4: Always emit STOPBIT even after INVALID STOPBIT (matches uart/pd.py).
                fout(s_stop, ProtocolFrame { start: stop_ss, end: stop_es, data: json!(["STOPBIT", rxtx, stop_val]) });
                let valid = parity_ok && framing_ok;
                fout(s_stop, ProtocolFrame { start: e, end: frame_end, data: json!(["FRAME", rxtx, [value, valid]]) });
                last_frame_end = Some(frame_end);
                next_pos = s_stop;
            } else {
                reached_eof = true;
            }
        } else if !reached_eof {
            let end_sample = if c.parity != Parity::None {
                sample_point(e, 1 + c.data_bits as u32)
            } else {
                last_data_at
            };
            frame_end = end_sample + half_ceil;
            fout(end_sample, ProtocolFrame { start: e, end: frame_end, data: json!(["FRAME", rxtx, [value, parity_ok]]) });
            last_frame_end = Some(frame_end);
            next_pos = end_sample;
        }

        let valid = parity_ok && framing_ok;
        let ann_end = frame_end.min(s.len);
        out(Annotation {
            start: e,
            end: ann_end,
            row: data_row,
            class: if valid { class::DATA } else { class::WARN },
            text: fmt_value(value, c.data_bits, c.format),
        });
        // UART-3: Emit BOTH Parity error and Framing error when both occur on the same byte.
        if !parity_ok {
            let (ps, pe) = parity_span.unwrap_or((e, ann_end));
            out(Annotation {
                start: ps,
                end: pe.min(s.len),
                row: err_row,
                class: class::ERROR,
                text: "Parity error".into(),
            });
        }
        if !framing_ok {
            let (ss, se) = stop_span.unwrap_or((e, ann_end));
            out(Annotation {
                start: ss,
                end: se.min(s.len),
                row: err_row,
                class: class::ERROR,
                text: "Framing error".into(),
            });
        }

        if reached_eof {
            break;
        }
        scan_breaks_up_to(next_pos, &mut last_frame_end, fout);
        pos = next_pos;
    }

    scan_breaks_up_to(s.len, &mut last_frame_end, fout);
    if let Some(prev_end) = last_frame_end {
        if s.len.saturating_sub(prev_end) >= frame_samples {
            fout(s.len, ProtocolFrame { start: prev_end, end: s.len, data: json!(["IDLE", rxtx, 0]) });
        }
    }
}

pub fn decode_with_frames(
    c: &UartConfig,
    s: &Snapshot,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
    fout: &mut dyn FnMut(ProtocolFrame),
) {
    if let Some(tx_ch) = c.tx {
        // UART-1: Decode RX (rxtx=0) and TX (rxtx=1) and merge ProtocolFrames in chronological emission order.
        let mut rx_frames: Vec<(u64, ProtocolFrame)> = Vec::new();
        let mut tx_frames: Vec<(u64, ProtocolFrame)> = Vec::new();
        decode_channel(c, s, c.channel, 0, 0, 1, cancel, out, &mut |t, f| rx_frames.push((t, f)));
        decode_channel(c, s, tx_ch, 1, 2, 3, cancel, out, &mut |t, f| tx_frames.push((t, f)));
        let (mut i, mut j) = (0usize, 0usize);
        while i < rx_frames.len() && j < tx_frames.len() {
            if rx_frames[i].0 <= tx_frames[j].0 {
                fout(rx_frames[i].1.clone());
                i += 1;
            } else {
                fout(tx_frames[j].1.clone());
                j += 1;
            }
        }
        for (_, f) in rx_frames.into_iter().skip(i) {
            fout(f);
        }
        for (_, f) in tx_frames.into_iter().skip(j) {
            fout(f);
        }
    } else {
        decode_channel(c, s, c.channel, 0, 0, 1, cancel, out, &mut |_, f| fout(f));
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

    #[test]
    fn dual_channel_rx_tx_and_backwards_compat_config() {
        // UART-1: JSON without `tx` deserializes cleanly; dual RX+TX emits rxtx=0 & rxtx=1 merged in order.
        let legacy: UartConfig = serde_json::from_str(r#"{"channel":2,"baud":9600}"#).unwrap();
        assert_eq!(legacy.channel, 2);
        assert_eq!(legacy.tx, None);

        let spb = 10;
        let mut b = Builder::new(0b11); // ch0=RX idle high, ch1=TX idle high
        let push_byte = |b: &mut Builder, ch: u8, byte: u8| {
            b.set(ch, false);
            b.hold(spb - 1);
            for i in 0..8 {
                b.set(ch, (byte >> i) & 1 == 1);
                b.hold(spb - 1);
            }
            b.set(ch, true);
            b.hold(spb * 2);
        };
        push_byte(&mut b, 1, b'A'); // TX sends 'A' first
        push_byte(&mut b, 0, b'O'); // RX replies 'O'
        let s = b.snap(1_000_000);
        let cfg = UartConfig { channel: 0, tx: Some(1), baud: 100_000.0, format: Format::Ascii, ..Default::default() };
        let mut anns = vec![];
        let mut frames = vec![];
        decode_with_frames(&cfg, &s, &AtomicBool::new(false), &mut |a| anns.push(a), &mut |f| frames.push(f));
        assert!(anns.iter().any(|a| a.row == 2 && a.text == "A"));
        assert!(anns.iter().any(|a| a.row == 0 && a.text == "O"));
        let data_frames: Vec<_> = frames
            .iter()
            .filter(|f| f.data.get(0).and_then(|v| v.as_str()) == Some("DATA"))
            .map(|f| (f.data[1].as_u64().unwrap(), f.data[2][0].as_u64().unwrap()))
            .collect();
        // TX 'A' (rxtx=1) came before RX 'O' (rxtx=0) in chronological order.
        assert_eq!(data_frames, [(1, b'A' as u64), (0, b'O' as u64)]);
    }

    #[test]
    fn decodes_final_byte_at_eof_when_stop_bit_past_end() {
        // UART-2: Capture ends right after last data bit, before stop bit.
        let spb = 10;
        let mut b = Builder::new(1);
        b.set(0, false); // start bit
        b.hold(spb - 1);
        for i in 0..8 {
            b.set(0, (b'd' >> i) & 1 == 1);
            b.hold(spb - 1);
        }
        // Only 2 samples after data bits (no full stop bit).
        b.set(0, true);
        b.hold(1);
        let s = b.snap(1_000_000);
        let cfg = UartConfig { baud: 100_000.0, format: Format::Ascii, ..Default::default() };
        let mut anns = vec![];
        let mut frames = vec![];
        decode_with_frames(&cfg, &s, &AtomicBool::new(false), &mut |a| anns.push(a), &mut |f| frames.push(f));
        assert_eq!(anns.len(), 1);
        assert_eq!(anns[0].text, "d");
        assert!(frames.iter().any(|f| f.data[0] == "DATA" && f.data[2][0] == b'd' as u64));
    }

    #[test]
    fn emits_both_parity_and_framing_errors_stopbit_after_invalid_and_break() {
        // UART-3 & UART-4: Both Parity error and Framing error on same byte, STOPBIT after INVALID STOPBIT,
        // and BREAK frame on extended low.
        let spb = 10;
        let mut b = Builder::new(1);
        // Byte 0x5E (7E1: 5 ones -> even parity bit should be 1, send 0 for Parity Error, plus stop bit 0 for Framing Error)
        b.set(0, false);
        b.hold(spb - 1);
        for i in 0..7 {
            b.set(0, (0x5Eu8 >> i) & 1 == 1);
            b.hold(spb - 1);
        }
        b.set(0, false); // bad even parity (0 instead of 1)
        b.hold(spb - 1);
        b.set(0, false); // bad stop bit (0 instead of 1)
        b.hold(spb - 1);
        b.set(0, true);
        b.hold(spb * 3);
        // Break condition: hold line low for 15 bit periods (> 10-bit frame length)
        b.set(0, false);
        b.hold(spb * 15);
        b.set(0, true);
        b.hold(spb * 3);

        let s = b.snap(1_000_000);
        let cfg = UartConfig {
            baud: 100_000.0,
            data_bits: 7,
            parity: Parity::Even,
            stop_bits: 1.0,
            format: Format::Hex,
            ..Default::default()
        };
        let mut anns = vec![];
        let mut frames = vec![];
        decode_with_frames(&cfg, &s, &AtomicBool::new(false), &mut |a| anns.push(a), &mut |f| frames.push(f));
        let err_texts: Vec<_> = anns.iter().filter(|a| a.row == 1).map(|a| a.text.as_str()).collect();
        assert!(err_texts.contains(&"Parity error"), "{err_texts:?}");
        assert!(err_texts.contains(&"Framing error"), "{err_texts:?}");

        let tags: Vec<_> = frames.iter().filter_map(|f| f.data.get(0).and_then(|v| v.as_str())).collect();
        let inv_idx = tags.iter().position(|&t| t == "INVALID STOPBIT").expect("missing INVALID STOPBIT");
        assert_eq!(tags.get(inv_idx + 1), Some(&"STOPBIT"), "STOPBIT must follow INVALID STOPBIT: {tags:?}");
        assert!(tags.contains(&"BREAK"), "missing BREAK frame: {tags:?}");
    }
}
