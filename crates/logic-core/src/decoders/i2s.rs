use super::{class, fmt_value, Annotation, Format, ProtocolFrame};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum I2sVariant {
    #[default]
    Philips,
    Left,
    Right,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct I2sConfig {
    pub sck: u8,
    pub ws: u8,
    pub sd: u8,
    /// Bits per word (`0` = auto-detect slot width per WS half-period like sigrok `i2s`).
    pub bits: u8,
    pub variant: I2sVariant,
    pub signed: bool,
    pub ws_high_right: bool,
    pub format: Format,
}

impl Default for I2sConfig {
    fn default() -> Self {
        I2sConfig {
            sck: 0,
            ws: 1,
            sd: 2,
            bits: 16,
            variant: I2sVariant::Philips,
            signed: true,
            ws_high_right: true,
            format: Format::Hex,
        }
    }
}

fn fmt_sample(val: u32, bits: u8, signed: bool, f: Format) -> String {
    if signed && f == Format::Dec {
        let shift = 32 - bits.clamp(1, 32);
        let s = ((val << shift) as i32) >> shift;
        return s.to_string();
    }
    fmt_value(val, bits, f)
}

#[allow(dead_code)]
pub fn decode(c: &I2sConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    decode_with_frames(c, s, cancel, out, &mut |_| {});
}

pub fn decode_with_frames(
    c: &I2sConfig,
    s: &Snapshot,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
    fout: &mut dyn FnMut(ProtocolFrame),
) {
    let auto_bits = c.bits == 0;
    let fixed_word_bits = c.bits.clamp(4, 32) as usize;
    let sck_m = channel_mask(c.sck);
    let ws_m = channel_mask(c.ws);
    let sd_m = channel_mask(c.sd);

    let mut prev = s.get(0);
    let mut pos = 0u64;
    let mut n = 0u32;

    // Collect (edge_sample, sd_bit) on every SCK rising edge, then frame by WS transitions.
    let mut prev_ws: Option<bool> = None;
    let mut active_ws = false;
    let mut in_frame = false;
    let mut frame_start = 0u64;
    let mut bits_buf: Vec<(u64, u32)> = Vec::with_capacity(32);

    let emit_frame = |buf: &[(u64, u32)],
                      ws: bool,
                      start: u64,
                      end: u64,
                      out: &mut dyn FnMut(Annotation),
                      fout: &mut dyn FnMut(ProtocolFrame)| {
        let word_bits = if auto_bits {
            if buf.is_empty() {
                return;
            }
            buf.len().min(32)
        } else {
            if buf.len() < fixed_word_bits {
                return;
            }
            fixed_word_bits
        };
        let slice = match c.variant {
            I2sVariant::Right => &buf[buf.len() - word_bits..],
            I2sVariant::Philips | I2sVariant::Left => &buf[..word_bits],
        };
        let mut val = 0u32;
        for &(_, b) in slice {
            val = (val << 1) | b;
        }
        let is_right = ws == c.ws_high_right;
        let row = if is_right { 1 } else { 0 };
        let cls = if is_right { class::ADDRESS } else { class::DATA };
        let ch_label = if is_right { "R" } else { "L" };
        let end = end.max(start);
        fout(ProtocolFrame { start, end, data: json!(["DATA", [ch_label, val]]) });
        out(Annotation {
            start,
            end,
            row,
            class: cls,
            text: fmt_sample(val, word_bits as u8, c.signed, c.format),
        });
    };

    while let Some(e) = s.next_change(sck_m, pos) {
        n += 1;
        if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let v = s.get(e);
        let rising = (prev & sck_m == 0) && (v & sck_m != 0);
        prev = v;
        pos = e;
        if !rising {
            continue;
        }
        let ws = v & ws_m != 0;
        let sd = (v & sd_m != 0) as u32;

        if let Some(pws) = prev_ws {
            if ws != pws {
                // WS changed since previous rising edge.
                if c.variant == I2sVariant::Philips {
                    // The very first rising edge after WS changes still carries the LSB of the previous word.
                    // Align frame start/end to the SCK falling edge following each WS-flip rising edge (matches i2s/pd.py).
                    let boundary = s.next_change(sck_m, e).unwrap_or(e.saturating_add(1).min(s.len));
                    if in_frame {
                        bits_buf.push((e, sd));
                        emit_frame(&bits_buf, active_ws, frame_start, boundary, out, fout);
                    }
                    bits_buf.clear();
                    active_ws = ws;
                    in_frame = true;
                    frame_start = boundary;
                } else {
                    if in_frame {
                        emit_frame(&bits_buf, active_ws, frame_start, e, out, fout);
                    }
                    bits_buf.clear();
                    active_ws = ws;
                    in_frame = true;
                    frame_start = e;
                    bits_buf.push((e, sd));
                }
                prev_ws = Some(ws);
                continue;
            }
        }
        prev_ws = Some(ws);
        if in_frame && bits_buf.len() < 64 {
            bits_buf.push((e, sd));
        }
    }
    if in_frame && !auto_bits {
        emit_frame(&bits_buf, active_ws, frame_start, s.len, out, fout);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    #[test]
    fn decodes_philips_16bit_stereo() {
        // sck=0, ws=1 (0=Left, 1=Right), sd=2
        let mut b = Builder::new(0);
        let mut clk_bit = |ws: bool, sd: bool| {
            b.set(0, false);
            b.set(1, ws);
            b.set(2, sd);
            b.hold(3);
            b.set(0, true);
            b.hold(3);
        };
        // Pre-idle clock with WS=1 so first transition to WS=0 starts Left frame.
        clk_bit(true, false);
        // Philips I2S: 1 dummy/prev-LSB clock on WS change, then 16 data bits (MSB first) where bit 0 arrives on next WS edge.
        let left: u16 = 0x1234;
        let right: u16 = 0xFFFF; // -1 signed
        clk_bit(false, false); // transition WS 1->0 (prev LSB)
        for i in (1..16).rev() {
            clk_bit(false, (left >> i) & 1 == 1);
        }
        clk_bit(true, (left & 1) == 1); // WS 0->1 carries Left LSB!
        for i in (1..16).rev() {
            clk_bit(true, (right >> i) & 1 == 1);
        }
        clk_bit(false, (right & 1) == 1); // WS 1->0 carries Right LSB!

        let s = b.snap(1_000_000);
        let cfg = I2sConfig { format: Format::Dec, signed: true, ..Default::default() };
        let mut got = vec![];
        decode(&cfg, &s, &AtomicBool::new(false), &mut |a| got.push(a));
        let left_vals: Vec<&str> = got.iter().filter(|a| a.row == 0).map(|a| a.text.as_str()).collect();
        let right_vals: Vec<&str> = got.iter().filter(|a| a.row == 1).map(|a| a.text.as_str()).collect();
        assert_eq!(left_vals, ["4660"]); // 0x1234
        assert_eq!(right_vals, ["-1"]);
    }

    #[test]
    fn auto_detects_slot_width_emits_protocol_frames_and_aligns_ws_edges() {
        // I2S-1, I2S-2, I2S-3: bits=0 auto-detects 32-bit slots, emits ["DATA", ["L"|"R", val]],
        // and tiles word spans seamlessly on SCK falling edges after WS flips.
        let mut b = Builder::new(0);
        let mut clk_bit = |ws: bool, sd: bool| {
            b.set(0, false);
            b.set(1, ws);
            b.set(2, sd);
            b.hold(3);
            b.set(0, true);
            b.hold(3);
        };
        let left: u32 = 0xF678_0000;
        let right: u32 = 0xFFFD_0000;
        clk_bit(true, false);
        clk_bit(false, false); // WS 1->0 starts Left
        for i in (1..32).rev() {
            clk_bit(false, (left >> i) & 1 == 1);
        }
        clk_bit(true, (left & 1) == 1); // WS 0->1 carries Left LSB
        for i in (1..32).rev() {
            clk_bit(true, (right >> i) & 1 == 1);
        }
        clk_bit(false, (right & 1) == 1); // WS 1->0 carries Right LSB
        b.set(0, false); // closing SCK falling edge
        b.hold(5);

        let s = b.snap(16_000_000);
        let cfg = I2sConfig { bits: 0, format: Format::Hex, ..Default::default() };
        let mut anns = vec![];
        let mut frames = vec![];
        decode_with_frames(&cfg, &s, &AtomicBool::new(false), &mut |a| anns.push(a), &mut |f| frames.push(f));
        assert_eq!(anns.len(), 2);
        assert_eq!(anns[0].row, 0);
        assert_eq!(anns[0].text, "0xF6780000");
        assert_eq!(anns[1].row, 1);
        assert_eq!(anns[1].text, "0xFFFD0000");
        // Adjacent Philips I2S frames tile seamlessly at SCK falling edges.
        assert_eq!(anns[0].end, anns[1].start);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].data, json!(["DATA", ["L", left]]));
        assert_eq!(frames[1].data, json!(["DATA", ["R", right]]));
        assert_eq!((frames[0].start, frames[0].end), (anns[0].start, anns[0].end));
        assert_eq!((frames[1].start, frames[1].end), (anns[1].start, anns[1].end));
    }
}
