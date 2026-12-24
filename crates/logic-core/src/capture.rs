//! Append-only sample storage with per-chunk mipmaps.
//!
//! Samples are packed as 1, 2, 4, or 8 bytes (`unitsize`), one bit per channel
//! (up to 64 digital channels). Storage is split into fixed-size chunks. Full
//! chunks are immutable and shared via `Arc`, so readers take a cheap
//! [`Snapshot`] and never block the acquisition thread for longer than a chunk
//! append.
//!
//! Each chunk carries a 4-level summary tree (fan-out 32) stored at the exact
//! sample word width (`u8`, `u16`, `u32`, or `u64`) so 8-channel and 16-channel
//! captures pay zero extra memory overhead. A node records the first sample,
//! last sample, and a mask of channels that toggled inside it, letting
//! rendering and edge search skip millions of idle samples.

use crate::analog::{AnalogSnapshot, AnalogStore};
use parking_lot::Mutex;
use std::ops::{BitOr, BitOrAssign, BitXor};
use std::sync::Arc;

pub const CHUNK_BITS: u32 = 20;
pub const CHUNK: usize = 1 << CHUNK_BITS;
pub const MAX_CHANNELS: usize = 64;
const FAN_BITS: u32 = 5;
const LEVELS: usize = 4; // 32^4 == 2^20 == CHUNK

/// Compact storage width in bytes (1, 2, 4, or 8) for `channels` digital channels.
#[inline]
pub fn unitsize_for_channels(channels: usize) -> usize {
    match channels {
        0..=8 => 1,
        9..=16 => 2,
        17..=32 => 4,
        _ => 8,
    }
}

/// Single-channel bitmask for `channel` in `0..64`, or `0` if out of range.
#[inline]
pub fn channel_mask(channel: u8) -> u64 {
    if (channel as usize) < MAX_CHANNELS {
        1u64 << channel
    } else {
        0
    }
}

/// Bitmask covering channels `0..channels` (clamped at 64).
#[inline]
pub fn all_channels_mask(channels: usize) -> u64 {
    match channels {
        0 => 0,
        1..=63 => (1u64 << channels) - 1,
        _ => u64::MAX,
    }
}

/// Decode sample `i` from a packed little-endian byte slice with `unitsize` in `{1, 2, 4, 8}`.
#[inline]
pub fn read_sample(data: &[u8], unitsize: usize, i: usize) -> u64 {
    match unitsize {
        1 => data[i] as u64,
        2 => {
            let o = 2 * i;
            u16::from_le_bytes([data[o], data[o + 1]]) as u64
        }
        4 => {
            let o = 4 * i;
            u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]) as u64
        }
        8 => {
            let o = 8 * i;
            u64::from_le_bytes([
                data[o],
                data[o + 1],
                data[o + 2],
                data[o + 3],
                data[o + 4],
                data[o + 5],
                data[o + 6],
                data[o + 7],
            ])
        }
        u => {
            let o = u * i;
            let mut bytes = [0u8; 8];
            let n = u.min(8);
            bytes[..n].copy_from_slice(&data[o..o + n]);
            u64::from_le_bytes(bytes)
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Node {
    pub first: u64,
    pub last: u64,
    /// Bits that toggled between consecutive samples inside the range.
    pub mask: u64,
}

impl Node {
    #[inline]
    fn leaf(v: u64) -> Node {
        Node { first: v, last: v, mask: 0 }
    }
    #[inline]
    pub fn join(self, b: Node) -> Node {
        Node { first: self.first, last: b.last, mask: self.mask | b.mask | (self.last ^ b.first) }
    }
}

#[inline]
fn join_opt(a: Option<Node>, b: Node) -> Option<Node> {
    Some(match a {
        Some(a) => a.join(b),
        None => b,
    })
}

/// Compact per-width summary node stored inside each chunk's mipmap tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CompactNode<T> {
    first: T,
    last: T,
    mask: T,
}

trait Word: Copy + Default + BitOr<Output = Self> + BitXor<Output = Self> + BitOrAssign {
    fn read_at(data: &[u8], i: usize) -> Self;
    fn to_u64(self) -> u64;
}

impl Word for u8 {
    #[inline]
    fn read_at(data: &[u8], i: usize) -> Self {
        data[i]
    }
    #[inline]
    fn to_u64(self) -> u64 {
        self as u64
    }
}

impl Word for u16 {
    #[inline]
    fn read_at(data: &[u8], i: usize) -> Self {
        let o = 2 * i;
        u16::from_le_bytes([data[o], data[o + 1]])
    }
    #[inline]
    fn to_u64(self) -> u64 {
        self as u64
    }
}

impl Word for u32 {
    #[inline]
    fn read_at(data: &[u8], i: usize) -> Self {
        let o = 4 * i;
        u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]])
    }
    #[inline]
    fn to_u64(self) -> u64 {
        self as u64
    }
}

impl Word for u64 {
    #[inline]
    fn read_at(data: &[u8], i: usize) -> Self {
        let o = 8 * i;
        u64::from_le_bytes([
            data[o],
            data[o + 1],
            data[o + 2],
            data[o + 3],
            data[o + 4],
            data[o + 5],
            data[o + 6],
            data[o + 7],
        ])
    }
    #[inline]
    fn to_u64(self) -> u64 {
        self
    }
}

impl<T: Word> CompactNode<T> {
    #[inline]
    fn join(self, b: Self) -> Self {
        CompactNode {
            first: self.first,
            last: b.last,
            mask: self.mask | b.mask | (self.last ^ b.first),
        }
    }

    #[inline]
    fn widen(self) -> Node {
        Node {
            first: self.first.to_u64(),
            last: self.last.to_u64(),
            mask: self.mask.to_u64(),
        }
    }
}

fn alloc_levels<T>() -> [Vec<CompactNode<T>>; LEVELS] {
    std::array::from_fn(|l| Vec::with_capacity(CHUNK >> (FAN_BITS as usize * (l + 1))))
}

fn raw_compact<T: Word>(data: &[u8], a: usize, b: usize) -> CompactNode<T> {
    let mut prev = T::read_at(data, a);
    let first = prev;
    let mut mask = T::default();
    for i in a + 1..b {
        let v = T::read_at(data, i);
        mask |= prev ^ v;
        prev = v;
    }
    CompactNode { first, last: prev, mask }
}

fn rebuild_typed<T: Word>(levels: &mut [Vec<CompactNode<T>>; LEVELS], data: &[u8], old: usize, new: usize) {
    let mut lo = old;
    let mut hi = new; // exclusive, in units of the level below
    for l in 0..LEVELS {
        let shift = FAN_BITS;
        let first_node = lo >> shift;
        let last_node = (hi - 1) >> shift;
        let lvl_len = last_node + 1;
        if levels[l].len() < lvl_len {
            levels[l].resize(lvl_len, CompactNode::default());
        }
        for j in first_node..=last_node {
            let a = j << shift;
            let b = ((j + 1) << shift).min(hi);
            let node = if l == 0 {
                raw_compact::<T>(data, a, b)
            } else {
                let below = &levels[l - 1];
                let mut n = below[a];
                for c in &below[a + 1..b] {
                    n = n.join(*c);
                }
                n
            };
            levels[l][j] = node;
        }
        lo = first_node;
        hi = lvl_len;
    }
}

#[derive(Clone)]
enum Levels {
    U8([Vec<CompactNode<u8>>; LEVELS]),
    U16([Vec<CompactNode<u16>>; LEVELS]),
    U32([Vec<CompactNode<u32>>; LEVELS]),
    U64([Vec<CompactNode<u64>>; LEVELS]),
}

impl Levels {
    fn new(unitsize: usize) -> Levels {
        match unitsize {
            1 => Levels::U8(alloc_levels()),
            2 => Levels::U16(alloc_levels()),
            4 => Levels::U32(alloc_levels()),
            _ => Levels::U64(alloc_levels()),
        }
    }

    #[inline]
    fn get(&self, level_idx: usize, node_idx: usize) -> Node {
        match self {
            Levels::U8(lv) => lv[level_idx][node_idx].widen(),
            Levels::U16(lv) => lv[level_idx][node_idx].widen(),
            Levels::U32(lv) => lv[level_idx][node_idx].widen(),
            Levels::U64(lv) => lv[level_idx][node_idx].widen(),
        }
    }

    fn rebuild(&mut self, data: &[u8], old: usize, new: usize) {
        match self {
            Levels::U8(lv) => rebuild_typed::<u8>(lv, data, old, new),
            Levels::U16(lv) => rebuild_typed::<u16>(lv, data, old, new),
            Levels::U32(lv) => rebuild_typed::<u32>(lv, data, old, new),
            Levels::U64(lv) => rebuild_typed::<u64>(lv, data, old, new),
        }
    }

    #[cfg(test)]
    fn allocated_bytes(&self) -> usize {
        match self {
            Levels::U8(lv) => lv.iter().map(|v| v.capacity() * std::mem::size_of::<CompactNode<u8>>()).sum(),
            Levels::U16(lv) => lv.iter().map(|v| v.capacity() * std::mem::size_of::<CompactNode<u16>>()).sum(),
            Levels::U32(lv) => lv.iter().map(|v| v.capacity() * std::mem::size_of::<CompactNode<u32>>()).sum(),
            Levels::U64(lv) => lv.iter().map(|v| v.capacity() * std::mem::size_of::<CompactNode<u64>>()).sum(),
        }
    }
}

#[derive(Clone)]
pub struct Chunk {
    unitsize: usize,
    len: usize,
    data: Vec<u8>,
    /// levels[l] summarises spans of 32^(l+1) samples at the chunk's native word width.
    levels: Levels,
}

impl Chunk {
    fn new(unitsize: usize) -> Chunk {
        Chunk {
            unitsize,
            len: 0,
            data: Vec::with_capacity(CHUNK * unitsize),
            levels: Levels::new(unitsize),
        }
    }

    #[inline]
    pub fn get(&self, i: usize) -> u64 {
        read_sample(&self.data, self.unitsize, i)
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Append raw bytes; returns how many samples were consumed.
    fn append(&mut self, bytes: &[u8]) -> usize {
        let room = CHUNK - self.len;
        let n = (bytes.len() / self.unitsize).min(room);
        if n == 0 {
            return 0;
        }
        let old = self.len;
        self.data.extend_from_slice(&bytes[..n * self.unitsize]);
        self.len += n;
        self.levels.rebuild(&self.data, old, self.len);
        n
    }

    fn raw_node(&self, a: usize, b: usize) -> Node {
        match self.unitsize {
            1 => raw_compact::<u8>(&self.data, a, b).widen(),
            2 => raw_compact::<u16>(&self.data, a, b).widen(),
            4 => raw_compact::<u32>(&self.data, a, b).widen(),
            _ => raw_compact::<u64>(&self.data, a, b).widen(),
        }
    }

    #[inline]
    fn span(level: usize) -> usize {
        1 << (FAN_BITS as usize * level)
    }

    /// Largest level (<= maxl) whose node starts at `pos` and is fully inside [.., hi).
    #[inline]
    fn best_level_fwd(pos: usize, hi: usize, maxl: usize) -> usize {
        let mut l = 0;
        while l < maxl {
            let s = Self::span(l + 1);
            if pos & (s - 1) != 0 || pos + s > hi {
                break;
            }
            l += 1;
        }
        l
    }

    #[inline]
    fn node(&self, level: usize, pos: usize) -> Node {
        if level == 0 {
            Node::leaf(self.get(pos))
        } else {
            self.levels.get(level - 1, pos >> (FAN_BITS as usize * level))
        }
    }

    /// Summary of samples [a, b), local indices, a < b <= len.
    pub fn summary(&self, a: usize, b: usize) -> Node {
        let mut acc: Option<Node> = None;
        let mut pos = a;
        while pos < b {
            let l = Self::best_level_fwd(pos, b, LEVELS);
            if l == 0 {
                // Run of raw samples until the next aligned boundary.
                let end = ((pos | 31) + 1).min(b);
                acc = join_opt(acc, self.raw_node(pos, end));
                pos = end;
            } else {
                acc = join_opt(acc, self.node(l, pos));
                pos += Self::span(l);
            }
        }
        acc.unwrap()
    }

    /// First local i in [lo, len) where (s[i] ^ s[i-1]) & mask != 0.
    /// `prev` is the value of the sample before `lo`.
    fn find_fwd(&self, mask: u64, lo: usize, mut prev: u64) -> Option<usize> {
        let mut pos = lo;
        let mut maxl = LEVELS;
        while pos < self.len {
            let l = Self::best_level_fwd(pos, self.len, maxl);
            let n = self.node(l, pos);
            if ((n.first ^ prev) | n.mask) & mask == 0 {
                prev = n.last;
                pos += Self::span(l);
            } else if l == 0 {
                return Some(pos);
            } else {
                maxl = l - 1;
            }
        }
        None
    }

    /// Largest local i in [1, cur] with an edge between i-1 and i, where the
    /// value at index `cur` is `carry` (it may live in the next chunk).
    fn find_back(&self, mask: u64, cur: usize, mut carry: u64) -> Option<usize> {
        let mut cur = cur;
        let mut maxl = LEVELS;
        while cur > 0 {
            let mut l = 0;
            while l < maxl {
                let s = Self::span(l + 1);
                if cur & (s - 1) != 0 || cur < s {
                    break;
                }
                l += 1;
            }
            let start = cur - Self::span(l);
            let n = self.node(l, start);
            if ((n.last ^ carry) | n.mask) & mask == 0 {
                carry = n.first;
                cur = start;
            } else if l == 0 {
                return Some(cur);
            } else {
                maxl = l - 1;
            }
        }
        None
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct CaptureMeta {
    pub samplerate: u64,
    pub channels: usize,
    pub unitsize: usize,
    pub trigger: Option<u64>,
}

/// Append `bytes` to a chunk list, building summaries as it goes; returns the
/// number of samples added. Shared by [`Capture`] and the trigger's pre-trigger ring.
pub fn append_chunks(chunks: &mut Vec<Arc<Chunk>>, unitsize: usize, mut bytes: &[u8]) -> u64 {
    let mut added = 0;
    while bytes.len() >= unitsize {
        if chunks.last().map_or(true, |c| c.len == CHUNK) {
            chunks.push(Arc::new(Chunk::new(unitsize)));
        }
        // Clones the tail chunk only if a reader currently holds it.
        let n = Arc::make_mut(chunks.last_mut().unwrap()).append(bytes);
        added += n as u64;
        bytes = &bytes[n * unitsize..];
    }
    added
}

struct State {
    meta: CaptureMeta,
    chunks: Vec<Arc<Chunk>>,
    /// Local index in chunk 0 of sample 0; earlier samples there are not part of the capture.
    origin: usize,
    len: u64,
    analog: Arc<AnalogStore>,
}

/// Shared, growable capture. Cheap to snapshot from any thread.
pub struct Capture {
    state: Mutex<State>,
}

impl Capture {
    pub fn new(samplerate: u64, channels: usize) -> Capture {
        let channels = channels.min(MAX_CHANNELS);
        let unitsize = unitsize_for_channels(channels);
        Capture {
            state: Mutex::new(State {
                meta: CaptureMeta { samplerate, channels, unitsize, trigger: None },
                chunks: Vec::new(),
                origin: 0,
                len: 0,
                analog: Arc::new(AnalogStore::new()),
            }),
        }
    }

    pub fn set_analog_channels(&self, names: Vec<String>, unit: &str) {
        self.state.lock().analog = Arc::new(AnalogStore::with_channels(names, unit));
    }

    pub fn append_analog(&self, channel: usize, samples: &[f32]) {
        let analog = self.state.lock().analog.clone();
        analog.append(channel, samples);
    }

    pub fn analog_snapshot(&self) -> AnalogSnapshot {
        self.state.lock().analog.snapshot()
    }

    pub fn append(&self, bytes: &[u8]) {
        let mut st = self.state.lock();
        let unitsize = st.meta.unitsize;
        st.len += append_chunks(&mut st.chunks, unitsize, bytes);
    }

    /// Replace an empty capture's contents with ready-built chunks, without
    /// copying samples. Sample 0 is local index `origin` of the first chunk;
    /// everything from there to the end of the last chunk becomes the capture.
    pub fn adopt(&self, mut chunks: Vec<Arc<Chunk>>, mut origin: usize) {
        // Drop leading chunks that hold no kept sample, so chunk 0 is never empty.
        let skip = chunks
            .iter()
            .take_while(|c| {
                let whole = origin >= c.len;
                if whole {
                    origin -= c.len;
                }
                whole
            })
            .count();
        chunks.drain(..skip);
        if chunks.is_empty() {
            origin = 0;
        }
        let mut st = self.state.lock();
        assert!(st.chunks.is_empty(), "adopt needs an empty capture");
        debug_assert!(chunks.iter().all(|c| c.unitsize == st.meta.unitsize));
        debug_assert!(chunks.iter().rev().skip(1).all(|c| c.len == CHUNK), "only the last chunk may be partial");
        st.len = chunks.iter().map(|c| c.len as u64).sum::<u64>() - origin as u64;
        st.chunks = chunks;
        st.origin = origin;
    }

    pub fn set_trigger(&self, at: Option<u64>) {
        self.state.lock().meta.trigger = at;
    }

    pub fn set_samplerate(&self, rate: u64) {
        if rate > 0 {
            self.state.lock().meta.samplerate = rate;
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let st = self.state.lock();
        Snapshot {
            meta: st.meta.clone(),
            chunks: st.chunks.clone(),
            origin: st.origin as u64,
            len: st.len,
            analog: st.analog.snapshot(),
        }
    }

    pub fn len(&self) -> u64 {
        self.state.lock().len
    }
}

/// Immutable view of a capture at a point in time.
///
/// Sample indices are 0-based; internally sample `i` is stored at position
/// `i + origin` of the chunk list ("physical" index).
#[derive(Clone)]
pub struct Snapshot {
    pub meta: CaptureMeta,
    chunks: Vec<Arc<Chunk>>,
    origin: u64,
    pub len: u64,
    pub analog: AnalogSnapshot,
}

impl Snapshot {
    pub fn empty() -> Snapshot {
        Snapshot {
            meta: CaptureMeta::default(),
            chunks: Vec::new(),
            origin: 0,
            len: 0,
            analog: AnalogSnapshot::empty(),
        }
    }

    #[inline]
    pub fn get(&self, i: u64) -> u64 {
        let p = i + self.origin;
        self.chunks[(p >> CHUNK_BITS) as usize].get((p as usize) & (CHUNK - 1))
    }

    /// Summary of [a, b), clipped to the capture.
    pub fn summary(&self, a: u64, b: u64) -> Option<Node> {
        let b = b.min(self.len);
        if a >= b {
            return None;
        }
        let (a, b) = (a + self.origin, b + self.origin);
        let mut acc = None;
        let mut pos = a;
        while pos < b {
            let ci = (pos >> CHUNK_BITS) as usize;
            let base = (ci as u64) << CHUNK_BITS;
            let chunk = &self.chunks[ci];
            let la = (pos - base) as usize;
            let lb = ((b - base) as usize).min(chunk.len);
            acc = join_opt(acc, chunk.summary(la, lb));
            pos = base + lb as u64;
        }
        acc
    }

    /// Smallest i > from with (s[i] ^ s[i-1]) & mask != 0.
    pub fn next_change(&self, mask: u64, from: u64) -> Option<u64> {
        let start = from + 1;
        if start >= self.len || mask == 0 {
            return None;
        }
        let mut prev = self.get(from);
        let start = start + self.origin;
        let mut ci = (start >> CHUNK_BITS) as usize;
        let mut lo = (start as usize) & (CHUNK - 1);
        while ci < self.chunks.len() {
            let c = &self.chunks[ci];
            if let Some(i) = c.find_fwd(mask, lo, prev) {
                return Some(((ci as u64) << CHUNK_BITS) + i as u64 - self.origin);
            }
            prev = c.get(c.len - 1);
            lo = 0;
            ci += 1;
        }
        None
    }

    /// Largest i <= from (i >= 1) with (s[i] ^ s[i-1]) & mask != 0.
    pub fn prev_change(&self, mask: u64, from: u64) -> Option<u64> {
        if self.len == 0 || mask == 0 {
            return None;
        }
        let from = from.min(self.len - 1);
        let mut carry = self.get(from);
        let from = from + self.origin;
        let mut ci = (from >> CHUNK_BITS) as isize;
        let mut cur = (from as usize) & (CHUNK - 1);
        while ci >= 0 {
            let c = &self.chunks[ci as usize];
            if let Some(i) = c.find_back(mask, cur, carry) {
                // An edge at or before the origin involves samples outside the capture.
                let p = ((ci as u64) << CHUNK_BITS) + i as u64;
                return (p > self.origin).then(|| p - self.origin);
            }
            carry = c.get(0);
            ci -= 1;
            if ci >= 0 {
                cur = self.chunks[ci as usize].len; // checks the pair across the boundary too
            }
        }
        None
    }

    /// First and last transition of the burst at `sample`: a run of transitions
    /// whose consecutive gaps are all < `max_gap`. The pointer may be up to
    /// `tolerance` samples outside the burst (clamped below `max_gap`, so the
    /// nearest transition decides). A lone transition is not a burst.
    /// Each end stops extending after `budget` steps.
    pub fn burst_at(&self, mask: u64, sample: u64, max_gap: u64, tolerance: u64, budget: usize) -> Option<(u64, u64)> {
        if self.len == 0 || max_gap < 2 || mask == 0 {
            return None;
        }
        let tolerance = tolerance.min(max_gap - 1);
        let near = |a: u64, b: u64| b - a < max_gap;
        let p = self.prev_change(mask, sample);
        let n = self.next_change(mask, sample);
        // A neighbouring pair of transitions to grow from.
        let (mut first, mut last) = match (p, n) {
            (Some(p), Some(n)) if near(p, n) => (p, n),
            _ => {
                let left = p
                    .filter(|&p| sample - p <= tolerance)
                    .and_then(|p| self.prev_change(mask, p - 1).filter(|&q| near(q, p)).map(|q| (sample - p, q, p)));
                let right = n
                    .filter(|&n| n - sample <= tolerance)
                    .and_then(|n| self.next_change(mask, n).filter(|&r| near(n, r)).map(|r| (n - sample, n, r)));
                match (left, right) {
                    (Some(l), Some(r)) => if l.0 <= r.0 { (l.1, l.2) } else { (r.1, r.2) },
                    (Some(l), None) => (l.1, l.2),
                    (None, Some(r)) => (r.1, r.2),
                    (None, None) => return None,
                }
            }
        };
        // Grow each end by jumping to the furthest transition within max_gap.
        for _ in 0..budget {
            match self.prev_change(mask, last + max_gap - 1) {
                Some(e) if e > last => last = e,
                _ => break,
            }
        }
        for _ in 0..budget {
            match self.next_change(mask, first.saturating_sub(max_gap)) {
                Some(e) if e < first => first = e,
                _ => break,
            }
        }
        Some((first, last))
    }

    /// Per-pixel (first, mask) pairs for `width` pixels starting at sample
    /// `start`, `spp` samples per pixel. Each pixel's range includes the first
    /// sample of the next pixel so boundary transitions are not lost.
    /// Pixels outside the capture get mask 0 and first 0.
    pub fn render(&self, start: f64, spp: f64, width: usize) -> Vec<u64> {
        let mut out = vec![0u64; width * 2];
        let len = self.len as f64;
        for px in 0..width {
            let a = (start + px as f64 * spp).floor();
            let b = (start + (px + 1) as f64 * spp).floor();
            if b < 0.0 || a >= len {
                continue;
            }
            let a = a.max(0.0) as u64;
            let b = (b.max(a as f64 + 1.0) as u64 + 1).min(self.len);
            if let Some(n) = self.summary(a, b) {
                out[px * 2] = n.first;
                out[px * 2 + 1] = n.mask;
            }
        }
        out
    }

    pub fn samples(&self, start: u64, count: u64) -> Vec<u64> {
        let end = (start + count).min(self.len);
        (start.min(end)..end).map(|i| self.get(i)).collect()
    }

    /// Iterate raw byte slices covering [0, len), chunk by chunk.
    pub fn raw_chunks(&self) -> impl Iterator<Item = &[u8]> {
        let unit = self.meta.unitsize;
        let skip = self.origin as usize * unit;
        self.chunks.iter().enumerate().map(move |(i, c)| &c.data[if i == 0 { skip } else { 0 }..c.len * unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap_from(samples: &[u8]) -> Snapshot {
        let c = Capture::new(1_000_000, 8);
        for part in samples.chunks(77_777) {
            c.append(part);
        }
        c.snapshot()
    }

    /// Origins tried by the brute-force tests: none, mid-chunk, and near the
    /// end of chunk 0 so the data crosses into chunk 1 almost at once.
    const ORIGINS: [usize; 3] = [0, 12_345, CHUNK - 3];

    /// Like `cap_from`, but the capture starts `origin` samples into its first
    /// chunk. The samples before it toggle every bit, so any that leak into
    /// results show up as extra edges.
    fn cap_with_origin(samples: &[u8], origin: usize) -> Snapshot {
        let mut chunks = Vec::new();
        let junk: Vec<u8> = (0..origin).map(|i| if (origin - i) % 2 == 1 { !samples[0] } else { samples[0] }).collect();
        for part in junk.chunks(77_777).chain(samples.chunks(77_777)) {
            append_chunks(&mut chunks, 1, part);
        }
        let c = Capture::new(1_000_000, 8);
        c.adopt(chunks, origin);
        c.snapshot()
    }

    #[test]
    fn adopt_keeps_samples_after_origin() {
        let data: Vec<u8> = (0..CHUNK + 500).map(|i| (i % 251) as u8).collect();
        for origin in [0, 1, 700, CHUNK - 1, CHUNK, CHUNK + 20] {
            let mut chunks = Vec::new();
            append_chunks(&mut chunks, 1, &data);
            let c = Capture::new(1_000_000, 8);
            c.adopt(chunks, origin);
            let s = c.snapshot();
            assert_eq!(s.len as usize, data.len() - origin, "origin {origin}");
            assert_eq!(s.samples(0, 5), data[origin..origin + 5].iter().map(|&v| v as u64).collect::<Vec<_>>());
            assert_eq!(s.get(s.len - 1), *data.last().unwrap() as u64);
            let raw: Vec<u8> = s.raw_chunks().flatten().copied().collect();
            assert_eq!(raw, data[origin..], "origin {origin}");
            // Appending carries on from the adopted tail chunk.
            c.append(&[9, 9]);
            let s = c.snapshot();
            assert_eq!(s.len as usize, data.len() - origin + 2);
            assert_eq!(s.get(s.len - 1), 9);
            assert_eq!(s.summary(s.len - 3, s.len).unwrap().first, *data.last().unwrap() as u64);
        }
        // Everything before the origin: the capture ends up empty.
        let mut chunks = Vec::new();
        append_chunks(&mut chunks, 1, &data[..300]);
        let c = Capture::new(1_000_000, 8);
        c.adopt(chunks, 300);
        assert_eq!(c.len(), 0);
        c.append(&[1, 2]);
        assert_eq!(c.snapshot().samples(0, 2), vec![1, 2]);
    }

    #[test]
    fn render_with_origin_matches_plain() {
        let mut seed = 3;
        let data: Vec<u8> = (0..CHUNK + 9000).map(|_| (lcg(&mut seed) % 1000 == 0) as u8).collect();
        let want = cap_from(&data).render(-10.5, 713.25, 1600);
        for origin in ORIGINS {
            assert_eq!(cap_with_origin(&data, origin).render(-10.5, 713.25, 1600), want, "origin {origin}");
        }
    }

    fn lcg(seed: &mut u64) -> u64 {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *seed >> 33
    }

    #[test]
    fn summary_matches_brute_force() {
        let mut seed = 7;
        // Sparse toggles so higher levels are exercised.
        let mut v = 0u8;
        let data: Vec<u8> = (0..(CHUNK * 2 + 12345))
            .map(|_| {
                if lcg(&mut seed) % 5000 == 0 {
                    v ^= 1 << (lcg(&mut seed) % 8);
                }
                v
            })
            .collect();
        for origin in ORIGINS {
            let s = cap_with_origin(&data, origin);
            assert_eq!(s.len as usize, data.len());
            for _ in 0..300 {
                let a = lcg(&mut seed) as usize % data.len();
                let b = a + 1 + lcg(&mut seed) as usize % (data.len() - a);
                let mut mask = 0u8;
                for w in data[a..b].windows(2) {
                    mask |= w[0] ^ w[1];
                }
                let n = s.summary(a as u64, b as u64).unwrap();
                assert_eq!(n.first, data[a] as u64);
                assert_eq!(n.last, data[b - 1] as u64);
                assert_eq!(n.mask, mask as u64, "range {a}..{b} origin {origin}");
            }
            let mut mask = 0u8;
            for w in data.windows(2) {
                mask |= w[0] ^ w[1];
            }
            assert_eq!(s.summary(0, s.len).unwrap().mask, mask as u64, "whole capture, origin {origin}");
        }
    }

    #[test]
    fn edge_search_matches_brute_force() {
        let mut seed = 99;
        let mut v = 0u8;
        let data: Vec<u8> = (0..(CHUNK + CHUNK / 2))
            .map(|_| {
                if lcg(&mut seed) % 20000 == 0 {
                    v ^= 1 << (lcg(&mut seed) % 3);
                }
                v
            })
            .collect();
        // Force an edge exactly at a chunk boundary.
        let mut data = data;
        let flip = data[CHUNK - 1] ^ 4;
        for x in &mut data[CHUNK..] {
            *x = (*x & !4) | (flip & 4);
        }
        let first_edge = |mask: u64| (1..data.len()).find(|&i| (data[i] ^ data[i - 1]) as u64 & mask != 0).map(|i| i as u64);
        for origin in ORIGINS {
            let s = cap_with_origin(&data, origin);
            for mask in [1u64, 2, 4, 7] {
                for _ in 0..200 {
                    let from = lcg(&mut seed) % data.len() as u64;
                    let brute_next = (from as usize + 1..data.len())
                        .find(|&i| (data[i] ^ data[i - 1]) as u64 & mask != 0)
                        .map(|i| i as u64);
                    assert_eq!(s.next_change(mask, from), brute_next, "next from {from} mask {mask} origin {origin}");
                    let brute_prev = (1..=from as usize)
                        .rev()
                        .find(|&i| (data[i] ^ data[i - 1]) as u64 & mask != 0)
                        .map(|i| i as u64);
                    assert_eq!(s.prev_change(mask, from), brute_prev, "prev from {from} mask {mask} origin {origin}");
                }
                // Searching back past the first edge must not find the samples before the origin.
                let e = first_edge(mask).unwrap();
                assert_eq!(s.prev_change(mask, e - 1), None, "before first edge, origin {origin}");
                assert_eq!(s.prev_change(mask, 0), None);
                assert_eq!(s.next_change(mask, 0), Some(e));
            }
            assert_eq!(s.next_change(4, CHUNK as u64 - 1), Some(CHUNK as u64));
            assert_eq!(s.prev_change(4, CHUNK as u64), Some(CHUNK as u64));
        }
    }

    /// Reference burst search over a plain edge list.
    fn brute_burst(edges: &[u64], sample: u64, max_gap: u64, tol: u64) -> Option<(u64, u64)> {
        let mut runs = Vec::new();
        let mut i = 0;
        while i < edges.len() {
            let mut j = i;
            while j + 1 < edges.len() && edges[j + 1] - edges[j] < max_gap {
                j += 1;
            }
            if j > i {
                runs.push((edges[i], edges[j]));
            }
            i = j + 1;
        }
        let dist = |&(a, b): &(u64, u64)| if sample < a { a - sample } else { sample.saturating_sub(b) };
        let mut best: Option<(u64, u64)> = None;
        for r in runs {
            let d = dist(&r);
            if d <= tol && best.map_or(true, |b| d < dist(&b)) {
                best = Some(r);
            }
        }
        best
    }

    #[test]
    fn burst_matches_brute_force() {
        let mut seed = 5;
        let mut v = 0u8;
        // Bursts of fast toggles on bit 0 separated by long idle stretches; noise on bit 1.
        let mut in_burst = false;
        let data: Vec<u8> = (0..(CHUNK + CHUNK / 4))
            .map(|_| {
                if lcg(&mut seed) % if in_burst { 3000 } else { 20_000 } == 0 {
                    in_burst = !in_burst;
                }
                if lcg(&mut seed) % if in_burst { 40 } else { 200_000 } == 0 {
                    v ^= 1;
                }
                if lcg(&mut seed) % 50 == 0 {
                    v ^= 2;
                }
                v
            })
            .collect();
        let edges: Vec<u64> = (1..data.len()).filter(|&i| (data[i] ^ data[i - 1]) & 1 != 0).map(|i| i as u64).collect();
        for origin in ORIGINS {
            let s = cap_with_origin(&data, origin);
            let mut hits = 0;
            for _ in 0..2000 {
                // Bias pointers towards edges so the tolerance and gap cases are exercised.
                let e = edges[lcg(&mut seed) as usize % edges.len()];
                let sample = (e + lcg(&mut seed) % 400).saturating_sub(200).min(data.len() as u64 - 1);
                let max_gap = 2 + lcg(&mut seed) % 300;
                let tol = lcg(&mut seed) % max_gap;
                let want = brute_burst(&edges, sample, max_gap, tol);
                hits += want.is_some() as usize;
                assert_eq!(s.burst_at(1, sample, max_gap, tol, usize::MAX), want, "sample {sample} gap {max_gap} tol {tol} origin {origin}");
            }
            assert!(hits > 500, "too few bursts exercised: {hits}");
        }
    }

    /// Idle, burst of 4 edges at 1000..1030, idle, lone edge at 5000, idle.
    fn simple_burst() -> Snapshot {
        let mut data = vec![0u8; 10_000];
        for (i, x) in data.iter_mut().enumerate() {
            let toggles = [1000, 1010, 1020, 1030, 5000].iter().filter(|&&t| i >= t).count();
            *x = (toggles % 2) as u8 | 2 * ((i / 7) % 2) as u8; // bit 1 toggles every 7 samples
        }
        cap_from(&data)
    }

    #[test]
    fn burst_cases() {
        let s = simple_burst();
        let b = Some((1000, 1030));
        assert_eq!(s.burst_at(1, 1010, 50, 0, 100), b, "on a transition");
        assert_eq!(s.burst_at(1, 1015, 50, 0, 100), b, "in a short gap");
        assert_eq!(s.burst_at(1, 3000, 50, 0, 100), None, "idle stretch");
        assert_eq!(s.burst_at(1, 995, 50, 5, 100), b, "within tolerance before");
        assert_eq!(s.burst_at(1, 1035, 50, 5, 100), b, "within tolerance after");
        assert_eq!(s.burst_at(1, 994, 50, 5, 100), None, "just outside tolerance");
        assert_eq!(s.burst_at(1, 5000, 50, 5, 100), None, "lone transition");
        assert_eq!(s.burst_at(1, 1015, 10, 0, 100), None, "gaps not shorter than max_gap");
        assert_eq!(s.burst_at(1, 1015, 11, 0, 100), b);
        assert_eq!(s.burst_at(1, 1015, 50, 0, 1), Some((1000, 1030)), "one jump covers the burst");
        assert_eq!(s.burst_at(2, 3000, 8, 0, 10_000), Some((7, 9996)), "other channel");
    }

    #[test]
    fn burst_at_capture_edges() {
        let data: Vec<u8> = (0..1000).map(|i| ((i / 3) % 2) as u8).collect();
        let s = cap_from(&data);
        assert_eq!(s.burst_at(1, 3, 5, 0, 1000), Some((3, 999)));
        assert_eq!(s.burst_at(1, 0, 5, 0, 1000), None, "before the first transition");
        assert_eq!(s.burst_at(1, 999, 5, 0, 1000), Some((3, 999)));
        assert_eq!(s.burst_at(1, 5000, 5, 0, 1000), None, "past the end");
        assert_eq!(Snapshot::empty().burst_at(1, 0, 5, 0, 1000), None);
    }

    #[test]
    fn burst_stops_at_budget() {
        // A clock toggling every 4 samples for the whole capture.
        let data: Vec<u8> = (0..100_000).map(|i| ((i / 4) % 2) as u8).collect();
        let s = cap_from(&data);
        let (a, b) = s.burst_at(1, 50_000, 10, 0, 3).unwrap();
        assert!(a < 50_000 && a > 49_900 && b > 50_000 && b < 50_100, "{a}..{b}");
        assert_eq!(s.burst_at(1, 50_000, 10, 0, usize::MAX), Some((4, 99_996)));
    }

    #[test]
    fn zero_memory_regression_for_8_and_16_channels() {
        assert_eq!(unitsize_for_channels(1), 1);
        assert_eq!(unitsize_for_channels(8), 1);
        assert_eq!(unitsize_for_channels(9), 2);
        assert_eq!(unitsize_for_channels(16), 2);
        assert_eq!(unitsize_for_channels(17), 4);
        assert_eq!(unitsize_for_channels(24), 4);
        assert_eq!(unitsize_for_channels(32), 4);
        assert_eq!(unitsize_for_channels(33), 8);
        assert_eq!(unitsize_for_channels(64), 8);

        assert_eq!(std::mem::size_of::<CompactNode<u8>>(), 3);
        assert_eq!(std::mem::size_of::<CompactNode<u16>>(), 6);
        assert_eq!(std::mem::size_of::<CompactNode<u32>>(), 12);
        assert_eq!(std::mem::size_of::<CompactNode<u64>>(), 24);

        let total_nodes = (CHUNK >> 5) + (CHUNK >> 10) + (CHUNK >> 15) + (CHUNK >> 20);
        let c8 = Chunk::new(1);
        let c16 = Chunk::new(2);
        let c32 = Chunk::new(4);
        let c64 = Chunk::new(8);
        // 8-channel mipmap uses 3 bytes/node (half the previous u16 6-byte node size);
        // 16-channel mipmap uses 6 bytes/node (exact zero regression).
        assert_eq!(c8.data.capacity(), CHUNK);
        assert_eq!(c8.levels.allocated_bytes(), total_nodes * 3);
        assert_eq!(c16.data.capacity(), CHUNK * 2);
        assert_eq!(c16.levels.allocated_bytes(), total_nodes * 6);
        assert_eq!(c32.data.capacity(), CHUNK * 4);
        assert_eq!(c32.levels.allocated_bytes(), total_nodes * 12);
        assert_eq!(c64.data.capacity(), CHUNK * 8);
        assert_eq!(c64.levels.allocated_bytes(), total_nodes * 24);
    }

    #[test]
    fn summary_edge_and_burst_search_for_24_32_and_64_channels() {
        for (channels, want_unit, test_bits) in [
            (24usize, 4usize, &[0u8, 15, 16, 23][..]),
            (32usize, 4usize, &[0u8, 16, 24, 31][..]),
            (64usize, 8usize, &[0u8, 23, 31, 32, 47, 63][..]),
        ] {
            let mut seed = 1000 + channels as u64;
            let n = CHUNK + 20_000;
            let mut v = 0u64;
            let mut samples = Vec::with_capacity(n);
            let mut raw = Vec::with_capacity(n * want_unit);
            for i in 0..n {
                if i == CHUNK {
                    // Force a transition right on the chunk boundary on the highest channel.
                    v ^= 1u64 << (channels - 1);
                } else if lcg(&mut seed) % 10_000 == 0 {
                    let b = test_bits[lcg(&mut seed) as usize % test_bits.len()];
                    v ^= 1u64 << b;
                }
                samples.push(v);
                raw.extend_from_slice(&v.to_le_bytes()[..want_unit]);
            }

            let cap = Capture::new(10_000_000, channels);
            for part in raw.chunks(55_555 * want_unit) {
                cap.append(part);
            }
            let snap = cap.snapshot();
            assert_eq!(snap.meta.channels, channels);
            assert_eq!(snap.meta.unitsize, want_unit);
            assert_eq!(snap.len as usize, n);

            // Summary tree matches brute force across chunk boundaries.
            for _ in 0..80 {
                let a = lcg(&mut seed) as usize % n;
                let b = a + 1 + (lcg(&mut seed) as usize % (n - a)).min(150_000);
                let mut mask = 0u64;
                for w in samples[a..b].windows(2) {
                    mask |= w[0] ^ w[1];
                }
                let node = snap.summary(a as u64, b as u64).unwrap();
                assert_eq!(node.first, samples[a], "ch={channels} first {a}..{b}");
                assert_eq!(node.last, samples[b - 1], "ch={channels} last {a}..{b}");
                assert_eq!(node.mask, mask, "ch={channels} mask {a}..{b}");
            }

            // Edge search on highest channel crosses chunk boundary cleanly.
            let top_mask = 1u64 << (channels - 1);
            assert_eq!(snap.next_change(top_mask, CHUNK as u64 - 1), Some(CHUNK as u64));
            assert_eq!(snap.prev_change(top_mask, CHUNK as u64), Some(CHUNK as u64));

            for &b in test_bits {
                let m = 1u64 << b;
                for _ in 0..25 {
                    let from = lcg(&mut seed) % n as u64;
                    let brute_next = (from as usize + 1..n)
                        .find(|&i| (samples[i] ^ samples[i - 1]) & m != 0)
                        .map(|i| i as u64);
                    assert_eq!(snap.next_change(m, from), brute_next, "ch={channels} bit={b} next from {from}");
                    let brute_prev = (1..=from as usize)
                        .rev()
                        .find(|&i| (samples[i] ^ samples[i - 1]) & m != 0)
                        .map(|i| i as u64);
                    assert_eq!(snap.prev_change(m, from), brute_prev, "ch={channels} bit={b} prev from {from}");
                }
            }

            // Render & samples preserve high bits.
            let lod = snap.render(0.0, n as f64 / 64.0, 64);
            assert_eq!(lod.len(), 128);
            let combined_mask = lod.iter().skip(1).step_by(2).fold(0u64, |a, &b| a | b);
            assert!(combined_mask & top_mask != 0, "ch={channels} render missed top bit");
            assert_eq!(snap.samples(CHUNK as u64 - 1, 2), vec![samples[CHUNK - 1], samples[CHUNK]]);
        }

        // Burst search on channel 63 (bit 63).
        let cap = Capture::new(1_000_000, 64);
        let mut raw = vec![0u8; 4_000 * 8];
        let b63 = 1u64 << 63;
        let b31 = 1u64 << 31;
        let mut cur = 0u64;
        for i in 0..4_000usize {
            if matches!(i, 500 | 510 | 520 | 530) {
                cur ^= b63;
            }
            if i % 5 == 0 {
                cur ^= b31;
            }
            raw[i * 8..(i + 1) * 8].copy_from_slice(&cur.to_le_bytes());
        }
        cap.append(&raw);
        let snap = cap.snapshot();
        assert_eq!(snap.burst_at(b63, 515, 25, 0, 100), Some((500, 530)));
        assert_eq!(snap.burst_at(b63, 2000, 25, 0, 100), None);
    }
}
