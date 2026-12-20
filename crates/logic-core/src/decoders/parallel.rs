use super::{class, fmt_value, Annotation, Format};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ClkEdge {
    #[default]
    Rising,
    Falling,
    Both,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ParallelConfig {
    /// Comma-separated or JSON array of channels, LSB first.
    pub channels: Vec<u8>,
    pub clk: Option<u8>,
    pub clk_edge: ClkEdge,
    pub enable: Option<u8>,
    pub enable_active_low: bool,
    pub format: Format,
}

impl Default for ParallelConfig {
    fn default() -> Self {
        ParallelConfig {
            channels: vec![0, 1, 2, 3, 4, 5, 6, 7],
            clk: None,
            clk_edge: ClkEdge::Rising,
            enable: None,
            enable_active_low: true,
            format: Format::Hex,
        }
    }
}

pub fn decode(c: &ParallelConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    if c.channels.is_empty() || c.channels.len() > 32 {
        return;
    }
    let width = c.channels.len() as u8;
    let en_m = c.enable.map_or(0u64, channel_mask);
    let enabled = |v: u64| en_m == 0 || ((v & en_m != 0) != c.enable_active_low);
    let read_bus = |v: u64| -> u32 {
        let mut acc = 0u32;
        for (i, &ch) in c.channels.iter().enumerate() {
            if (v & channel_mask(ch)) != 0 {
                acc |= 1 << i;
            }
        }
        acc
    };

    if let Some(clk) = c.clk {
        let clk_m = channel_mask(clk);
        let mut prev = s.get(0);
        let mut pos = 0u64;
        let mut n = 0u32;
        let mut pending: Option<(u64, u32)> = None;
        while let Some(e) = s.next_change(clk_m, pos) {
            n += 1;
            if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                return;
            }
            let v = s.get(e);
            let rising = (prev & clk_m == 0) && (v & clk_m != 0);
            let falling = (prev & clk_m != 0) && (v & clk_m == 0);
            prev = v;
            pos = e;
            let hit = match c.clk_edge {
                ClkEdge::Rising => rising,
                ClkEdge::Falling => falling,
                ClkEdge::Both => rising || falling,
            };
            if !hit {
                continue;
            }
            if let Some((ps, pv)) = pending.take() {
                out(Annotation { start: ps, end: e, row: 0, class: class::DATA, text: fmt_value(pv, width, c.format) });
            }
            if enabled(v) {
                pending = Some((e, read_bus(v)));
            }
        }
        if let Some((ps, pv)) = pending {
            out(Annotation { start: ps, end: s.len, row: 0, class: class::DATA, text: fmt_value(pv, width, c.format) });
        }
    } else {
        // Unclocked parallel bus: emit span for every bus value change while enabled.
        let mut mask = en_m;
        for &ch in &c.channels {
            mask |= channel_mask(ch);
        }
        let mut v0 = s.get(0);
        let mut span_start = 0u64;
        let mut pos = 0u64;
        let mut n = 0u32;
        while let Some(e) = s.next_change(mask, pos) {
            n += 1;
            if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                return;
            }
            let v1 = s.get(e);
            if enabled(v0) && e > span_start {
                out(Annotation {
                    start: span_start,
                    end: e,
                    row: 0,
                    class: class::DATA,
                    text: fmt_value(read_bus(v0), width, c.format),
                });
            }
            v0 = v1;
            span_start = e;
            pos = e;
        }
        if enabled(v0) && s.len > span_start {
            out(Annotation {
                start: span_start,
                end: s.len,
                row: 0,
                class: class::DATA,
                text: fmt_value(read_bus(v0), width, c.format),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    #[test]
    fn decodes_clocked_4bit_bus() {
        let mut b = Builder::new(0);
        // D0..D3 = data nibble, D4 = clock
        for nib in [0xAu8, 0x5u8, 0xFu8] {
            for bit in 0..4 {
                b.set(bit, (nib >> bit) & 1 == 1);
            }
            b.hold(4);
            b.set(4, true);
            b.hold(5);
            b.set(4, false);
            b.hold(5);
        }
        let s = b.snap(1_000_000);
        let cfg = ParallelConfig { channels: vec![0, 1, 2, 3], clk: Some(4), ..Default::default() };
        let mut got = vec![];
        decode(&cfg, &s, &AtomicBool::new(false), &mut |a| got.push(a));
        let texts: Vec<&str> = got.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(texts, ["0xA", "0x5", "0xF"]);
    }
}
