//! Chunked `f32` analog channel storage with per-chunk 4-level min/max mipmap summary trees.
//!
//! Mirrors the design of `capture.rs`: fixed 65,536-sample copy-on-write chunks so acquisition
//! threads append without blocking renderers, and readers query millions of samples in O(pixels).

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const MAX_ANALOG_CHANNELS: usize = 16;
const CHUNK_BITS: u32 = 16;
pub const ANALOG_CHUNK: usize = 1 << CHUNK_BITS; // 65,536 samples = 256 KB
const FAN_BITS: u32 = 4;
const FAN: usize = 1 << FAN_BITS; // 16
const LEVELS: usize = 4; // 16, 256, 4096, 65536 samples per node

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MinMax {
    pub min: f32,
    pub max: f32,
}

impl MinMax {
    #[inline]
    pub fn from_sample(v: f32) -> Option<Self> {
        v.is_finite().then_some(MinMax { min: v, max: v })
    }

    #[inline]
    pub fn join(self, other: Self) -> Self {
        MinMax {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }
}

#[inline]
fn join_opt(a: Option<MinMax>, b: Option<MinMax>) -> Option<MinMax> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.join(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

#[inline]
fn raw_minmax(data: &[f32], a: usize, b: usize) -> Option<MinMax> {
    let mut min = f32::INFINITY;
    let mut max = f32::NEG_INFINITY;
    let mut any = false;
    for &v in &data[a..b] {
        if v.is_finite() {
            if v < min {
                min = v;
            }
            if v > max {
                max = v;
            }
            any = true;
        }
    }
    any.then_some(MinMax { min, max })
}

#[derive(Clone)]
struct AnalogChunk {
    data: Vec<f32>,
    levels: [Vec<MinMax>; LEVELS],
    valid: [Vec<bool>; LEVELS],
}

impl AnalogChunk {
    fn new() -> Self {
        Self {
            data: Vec::with_capacity(ANALOG_CHUNK),
            levels: std::array::from_fn(|_| Vec::new()),
            valid: std::array::from_fn(|_| Vec::new()),
        }
    }

    fn append(&mut self, samples: &[f32]) -> usize {
        let old = self.data.len();
        let take = samples.len().min(ANALOG_CHUNK - old);
        if take == 0 {
            return 0;
        }
        self.data.extend_from_slice(&samples[..take]);
        self.rebuild(old, self.data.len());
        take
    }

    fn rebuild(&mut self, from: usize, to: usize) {
        if to == 0 || from >= to {
            return;
        }
        // Level 0: groups of FAN raw samples.
        let mut lo = from >> FAN_BITS;
        let mut hi = ((to - 1) >> FAN_BITS) + 1;
        if self.levels[0].len() < hi {
            self.levels[0].resize(hi, MinMax { min: 0.0, max: 0.0 });
            self.valid[0].resize(hi, false);
        }
        for idx in lo..hi {
            let a = idx << FAN_BITS;
            let b = (a + FAN).min(to);
            match raw_minmax(&self.data, a, b) {
                Some(mm) => {
                    self.levels[0][idx] = mm;
                    self.valid[0][idx] = true;
                }
                None => {
                    self.valid[0][idx] = false;
                }
            }
        }
        // Higher levels: groups of FAN nodes from previous level.
        for l in 1..LEVELS {
            lo >>= FAN_BITS;
            hi = ((hi - 1) >> FAN_BITS) + 1;
            if self.levels[l].len() < hi {
                self.levels[l].resize(hi, MinMax { min: 0.0, max: 0.0 });
                self.valid[l].resize(hi, false);
            }
            let prev_len = self.levels[l - 1].len();
            for idx in lo..hi {
                let a = idx << FAN_BITS;
                let b = (a + FAN).min(prev_len);
                let mut acc = None;
                for p in a..b {
                    if self.valid[l - 1][p] {
                        acc = join_opt(acc, Some(self.levels[l - 1][p]));
                    }
                }
                match acc {
                    Some(mm) => {
                        self.levels[l][idx] = mm;
                        self.valid[l][idx] = true;
                    }
                    None => {
                        self.valid[l][idx] = false;
                    }
                }
            }
        }
    }

    #[inline]
    fn span(level: usize) -> usize {
        1 << (FAN_BITS as usize * level)
    }

    #[inline]
    fn best_level_fwd(pos: usize, hi: usize) -> usize {
        let mut l = 0;
        while l < LEVELS {
            let s = Self::span(l + 1);
            if pos & (s - 1) != 0 || pos + s > hi {
                break;
            }
            l += 1;
        }
        l
    }

    fn summary(&self, a: usize, b: usize) -> Option<MinMax> {
        let b = b.min(self.data.len());
        if a >= b {
            return None;
        }
        let mut acc = None;
        let mut pos = a;
        while pos < b {
            let l = Self::best_level_fwd(pos, b);
            if l == 0 {
                // Fast scan up to the next FAN-aligned boundary or `b`.
                let next = ((pos >> FAN_BITS) + 1) << FAN_BITS;
                let end = next.min(b);
                acc = join_opt(acc, raw_minmax(&self.data, pos, end));
                pos = end;
            } else {
                let idx = pos >> (FAN_BITS as usize * l);
                if self.valid[l - 1][idx] {
                    acc = join_opt(acc, Some(self.levels[l - 1][idx]));
                }
                pos += Self::span(l);
            }
        }
        acc
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalogChannelMeta {
    pub index: usize,
    pub name: String,
    pub unit: String,
    pub samples: u64,
    pub min: Option<f32>,
    pub max: Option<f32>,
}

struct AnalogChannelState {
    name: String,
    unit: String,
    chunks: Vec<Arc<AnalogChunk>>,
    len: u64,
    global_min: f32,
    global_max: f32,
    has_finite: bool,
}

impl AnalogChannelState {
    fn new(name: String, unit: String) -> Self {
        Self {
            name,
            unit,
            chunks: Vec::new(),
            len: 0,
            global_min: f32::INFINITY,
            global_max: f32::NEG_INFINITY,
            has_finite: false,
        }
    }

    fn append(&mut self, mut samples: &[f32]) {
        for &v in samples {
            if v.is_finite() {
                if v < self.global_min {
                    self.global_min = v;
                }
                if v > self.global_max {
                    self.global_max = v;
                }
                self.has_finite = true;
            }
        }
        while !samples.is_empty() {
            if self.chunks.last().map_or(true, |c| c.data.len() == ANALOG_CHUNK) {
                self.chunks.push(Arc::new(AnalogChunk::new()));
            }
            let n = Arc::make_mut(self.chunks.last_mut().unwrap()).append(samples);
            self.len += n as u64;
            samples = &samples[n..];
        }
    }
}

/// Thread-safe growable collection of analog channels aligned with a digital `Capture`.
pub struct AnalogStore {
    channels: Mutex<Vec<AnalogChannelState>>,
}

impl Default for AnalogStore {
    fn default() -> Self {
        Self::new()
    }
}

impl AnalogStore {
    pub fn new() -> Self {
        Self {
            channels: Mutex::new(Vec::new()),
        }
    }

    pub fn with_channels(names: Vec<String>, unit: &str) -> Self {
        let chs = names
            .into_iter()
            .take(MAX_ANALOG_CHANNELS)
            .map(|n| AnalogChannelState::new(n, unit.to_string()))
            .collect();
        Self {
            channels: Mutex::new(chs),
        }
    }

    pub fn append(&self, channel: usize, samples: &[f32]) {
        let mut chs = self.channels.lock();
        if let Some(ch) = chs.get_mut(channel) {
            ch.append(samples);
        }
    }

    pub fn rename(&self, channel: usize, name: String) {
        let mut chs = self.channels.lock();
        if let Some(ch) = chs.get_mut(channel) {
            ch.name = name;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.channels.lock().is_empty()
    }

    pub fn channel_count(&self) -> usize {
        self.channels.lock().len()
    }

    pub fn snapshot(&self) -> AnalogSnapshot {
        let chs = self.channels.lock();
        AnalogSnapshot {
            channels: chs
                .iter()
                .map(|c| AnalogChannelSnap {
                    name: c.name.clone(),
                    unit: c.unit.clone(),
                    chunks: c.chunks.clone(),
                    len: c.len,
                    global_min: c.global_min,
                    global_max: c.global_max,
                    has_finite: c.has_finite,
                })
                .collect(),
        }
    }
}

#[derive(Clone)]
struct AnalogChannelSnap {
    name: String,
    unit: String,
    chunks: Vec<Arc<AnalogChunk>>,
    len: u64,
    global_min: f32,
    global_max: f32,
    has_finite: bool,
}

impl AnalogChannelSnap {
    #[inline]
    fn get(&self, i: u64) -> f32 {
        self.chunks[(i >> CHUNK_BITS) as usize].data[(i as usize) & (ANALOG_CHUNK - 1)]
    }

    fn summary(&self, a: u64, b: u64) -> Option<MinMax> {
        let b = b.min(self.len);
        if a >= b {
            return None;
        }
        let mut acc = None;
        let mut pos = a;
        while pos < b {
            let ci = (pos >> CHUNK_BITS) as usize;
            let base = (ci as u64) << CHUNK_BITS;
            let chunk = &self.chunks[ci];
            let la = (pos - base) as usize;
            let lb = ((b - base) as usize).min(chunk.data.len());
            acc = join_opt(acc, chunk.summary(la, lb));
            pos = base + lb as u64;
        }
        acc
    }
}

/// Immutable zero-copy snapshot of all analog channels at a point in time.
#[derive(Clone, Default)]
pub struct AnalogSnapshot {
    channels: Vec<AnalogChannelSnap>,
}

impl AnalogSnapshot {
    pub fn empty() -> Self {
        Self { channels: Vec::new() }
    }

    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }

    pub fn channel_len(&self, ch: usize) -> u64 {
        self.channels.get(ch).map_or(0, |c| c.len)
    }

    pub fn meta(&self) -> Vec<AnalogChannelMeta> {
        self.channels
            .iter()
            .enumerate()
            .map(|(index, c)| AnalogChannelMeta {
                index,
                name: c.name.clone(),
                unit: c.unit.clone(),
                samples: c.len,
                min: c.has_finite.then_some(c.global_min),
                max: c.has_finite.then_some(c.global_max),
            })
            .collect()
    }

    pub fn raw_chunks(&self, ch: usize) -> Vec<&[f32]> {
        let Some(c) = self.channels.get(ch) else {
            return Vec::new();
        };
        c.chunks.iter().map(|ck| ck.data.as_slice()).collect()
    }

    pub fn value_at(&self, ch: usize, sample: u64) -> Option<f32> {
        let c = self.channels.get(ch)?;
        if sample >= c.len {
            return None;
        }
        let v = c.get(sample);
        v.is_finite().then_some(v)
    }

    pub fn range(&self, ch: usize, start: u64, end: u64) -> Option<(f32, f32)> {
        let c = self.channels.get(ch)?;
        let mm = c.summary(start, end)?;
        Some((mm.min, mm.max))
    }

    pub fn samples(&self, ch: usize, start: u64, count: u64) -> Vec<f32> {
        let Some(c) = self.channels.get(ch) else {
            return Vec::new();
        };
        let end = start.saturating_add(count).min(c.len);
        if start >= end {
            return Vec::new();
        }
        let mut out = Vec::with_capacity((end - start) as usize);
        let mut pos = start;
        while pos < end {
            let ci = (pos >> CHUNK_BITS) as usize;
            let base = (ci as u64) << CHUNK_BITS;
            let chunk = &c.chunks[ci];
            let la = (pos - base) as usize;
            let lb = ((end - base) as usize).min(chunk.data.len());
            out.extend_from_slice(&chunk.data[la..lb]);
            pos = base + lb as u64;
        }
        out
    }

    /// Interleaved `(min, max)` pairs per pixel for `[start, start + spp * width)`.
    /// Empty / out-of-range pixels emit `(NaN, NaN)`.
    pub fn render(&self, ch: usize, start: f64, spp: f64, width: usize) -> Vec<f32> {
        let mut out = vec![f32::NAN; width * 2];
        let Some(c) = self.channels.get(ch) else {
            return out;
        };
        if c.len == 0 || width == 0 || spp <= 0.0 {
            return out;
        }
        let n = c.len;
        for px in 0..width {
            let a_f = start + px as f64 * spp;
            let b_f = start + (px + 1) as f64 * spp;
            if b_f <= 0.0 || a_f >= n as f64 {
                continue;
            }
            let a = (a_f.floor().max(0.0) as u64).min(n - 1);
            let b = (b_f.ceil().max(a as f64 + 1.0) as u64).min(n);
            if let Some(mm) = c.summary(a, b) {
                out[px * 2] = mm.min;
                out[px * 2 + 1] = mm.max;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mipmap_summary_matches_brute_force_across_chunks() {
        let store = AnalogStore::with_channels(vec!["A0".into()], "V");
        let n = ANALOG_CHUNK * 2 + 12_345;
        let mut all = Vec::with_capacity(n);
        for i in 0..n {
            let v = if i == 70_000 {
                f32::NAN
            } else {
                ((i as f32) * 0.0013).sin() * 2.5 + 1.65 + ((i % 997) as f32) * 0.0002
            };
            all.push(v);
        }
        // Append in odd-sized batches to exercise incremental rebuilds.
        let mut off = 0;
        let step = 1_337;
        while off < all.len() {
            let end = (off + step).min(all.len());
            store.append(0, &all[off..end]);
            off = end;
        }
        let snap = store.snapshot();
        assert_eq!(snap.channel_len(0), n as u64);

        let queries = [
            (0usize, 1),
            (0, 16),
            (5, 255),
            (10, 65_536),
            (65_530, 65_540),
            (69_995, 70_010),
            (12_345, 130_000),
            (0, n),
        ];
        for (a, b) in queries {
            let got = snap.range(0, a as u64, b as u64).unwrap();
            let mut bmin = f32::INFINITY;
            let mut bmax = f32::NEG_INFINITY;
            for &v in &all[a..b] {
                if v.is_finite() {
                    bmin = bmin.min(v);
                    bmax = bmax.max(v);
                }
            }
            assert!(
                (got.0 - bmin).abs() < 1e-6 && (got.1 - bmax).abs() < 1e-6,
                "range [{a},{b}): got {got:?}, want ({bmin},{bmax})"
            );
        }

        // Check render() envelope and value_at().
        let rendered = snap.render(0, 0.0, n as f64 / 200.0, 200);
        assert_eq!(rendered.len(), 400);
        assert!(rendered.iter().all(|v| v.is_finite()));
        assert!(snap.value_at(0, 70_000).is_none());
        assert!((snap.value_at(0, 42).unwrap() - all[42]).abs() < 1e-6);
        assert_eq!(snap.samples(0, 100, 10), &all[100..110]);
    }
}
