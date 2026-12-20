use super::{bit, class, Annotation};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Ws2812Order {
    #[default]
    Grb,
    Rgb,
    Grbw,
    Rgbw,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ws2812Config {
    pub channel: u8,
    pub order: Ws2812Order,
    /// High-pulse threshold in nanoseconds distinguishing bit '0' from bit '1'.
    pub threshold_ns: f64,
}

impl Default for Ws2812Config {
    fn default() -> Self {
        Ws2812Config { channel: 0, order: Ws2812Order::Grb, threshold_ns: 550.0 }
    }
}

pub fn decode(c: &Ws2812Config, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    let rate = s.meta.samplerate as f64;
    if rate < 2_000_000.0 {
        return;
    }
    let thresh = (c.threshold_ns * 1e-9 * rate).max(1.0);
    let min_pulse = (100e-9 * rate).max(1.0);
    let max_pulse = (2000e-9 * rate).max(4.0);
    let reset_gap = (45e-6 * rate) as u64;
    let bits_per_pixel = match c.order {
        Ws2812Order::Grb | Ws2812Order::Rgb => 24usize,
        Ws2812Order::Grbw | Ws2812Order::Rgbw => 32usize,
    };

    let mask = channel_mask(c.channel);
    let mut pos = 0u64;
    let mut n = 0u32;
    let mut acc = 0u32;
    let mut nbits = 0usize;
    let mut px_start = 0u64;
    let mut last_fall: Option<u64> = None;

    while let Some(rise) = s.next_change(mask, pos) {
        n += 1;
        if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        pos = rise;
        if !bit(s, c.channel, rise) {
            continue;
        }
        if let Some(lf) = last_fall {
            if rise - lf >= reset_gap {
                out(Annotation { start: lf, end: rise, row: 1, class: class::CONTROL, text: "Reset".into() });
                nbits = 0;
                acc = 0;
            }
        }
        let Some(fall) = s.next_change(mask, rise) else {
            break;
        };
        pos = fall;
        last_fall = Some(fall);
        let high_len = (fall - rise) as f64;
        if high_len < min_pulse || high_len > max_pulse {
            nbits = 0;
            acc = 0;
            continue;
        }
        if nbits == 0 {
            px_start = rise;
            acc = 0;
        }
        let b = (high_len >= thresh) as u32;
        acc = (acc << 1) | b;
        nbits += 1;
        if nbits == bits_per_pixel {
            let text = match c.order {
                Ws2812Order::Grb => {
                    let g = (acc >> 16) & 0xFF;
                    let r = (acc >> 8) & 0xFF;
                    let b = acc & 0xFF;
                    format!("#{r:02X}{g:02X}{b:02X}")
                }
                Ws2812Order::Rgb => {
                    let r = (acc >> 16) & 0xFF;
                    let g = (acc >> 8) & 0xFF;
                    let b = acc & 0xFF;
                    format!("#{r:02X}{g:02X}{b:02X}")
                }
                Ws2812Order::Grbw => {
                    let g = (acc >> 24) & 0xFF;
                    let r = (acc >> 16) & 0xFF;
                    let b = (acc >> 8) & 0xFF;
                    let w = acc & 0xFF;
                    format!("#{r:02X}{g:02X}{b:02X} W:{w:02X}")
                }
                Ws2812Order::Rgbw => {
                    let r = (acc >> 24) & 0xFF;
                    let g = (acc >> 16) & 0xFF;
                    let b = (acc >> 8) & 0xFF;
                    let w = acc & 0xFF;
                    format!("#{r:02X}{g:02X}{b:02X} W:{w:02X}")
                }
            };
            out(Annotation { start: px_start, end: fall, row: 0, class: class::DATA, text });
            nbits = 0;
            acc = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    #[test]
    fn decodes_grb_pixels() {
        // 20 MHz => 50 ns/sample. T0H = 350 ns (7), T0L = 900 ns (18); T1H = 800 ns (16), T1L = 450 ns (9).
        let mut b = Builder::new(0);
        // Send pixel RGB = #FF8020 => GRB = 0x80, 0xFF, 0x20.
        let grb: u32 = 0x80_FF_20;
        for i in (0..24).rev() {
            let bit = (grb >> i) & 1 == 1;
            b.set(0, true);
            b.hold(if bit { 15 } else { 6 });
            b.set(0, false);
            b.hold(if bit { 8 } else { 17 });
        }
        b.hold(1200); // 60 us reset
        let s = b.snap(20_000_000);
        let mut got = vec![];
        decode(&Ws2812Config::default(), &s, &AtomicBool::new(false), &mut |a| got.push(a));
        let texts: Vec<&str> = got.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(texts, ["#FF8020"]);
    }
}
