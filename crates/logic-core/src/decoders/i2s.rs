use super::{class, fmt_value, Annotation, Format};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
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

pub fn decode(c: &I2sConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    let word_bits = c.bits.clamp(4, 32) as usize;
    let sck_m = channel_mask(c.sck);
    let ws_m = channel_mask(c.ws);
    let sd_m = channel_mask(c.sd);

    let mut prev = s.get(0);
    let mut pos = 0u64;
    let mut n = 0u32;

    // Collect (edge_sample, ws_level, sd_bit) on every SCK rising edge, then frame by WS transitions.
    let mut prev_ws: Option<bool> = None;
    let mut active_ws = false;
    let mut in_frame = false;
    let mut skip_first = false;
    let mut bits_buf: Vec<(u64, u32)> = Vec::with_capacity(32);

    let emit_frame = |buf: &[(u64, u32)], ws: bool, end: u64, out: &mut dyn FnMut(Annotation)| {
        if buf.len() < word_bits {
            return;
        }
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
        let start = slice[0].0;
        let end = end.max(slice.last().unwrap().0 + 1);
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
                    // The very first rising edge after WS changes still carries the LSB of the previous word!
                    if in_frame {
                        bits_buf.push((e, sd));
                        emit_frame(&bits_buf, active_ws, e + 1, out);
                    }
                    bits_buf.clear();
                    active_ws = ws;
                    in_frame = true;
                    skip_first = false;
                } else {
                    if in_frame {
                        emit_frame(&bits_buf, active_ws, e, out);
                    }
                    bits_buf.clear();
                    active_ws = ws;
                    in_frame = true;
                    bits_buf.push((e, sd));
                }
                prev_ws = Some(ws);
                continue;
            }
        }
        prev_ws = Some(ws);
        if in_frame {
            if skip_first {
                skip_first = false;
            } else if bits_buf.len() < 64 {
                bits_buf.push((e, sd));
            }
        }
    }
    if in_frame {
        emit_frame(&bits_buf, active_ws, s.len, out);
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
}
