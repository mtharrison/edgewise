//! Software trigger: holds a pre-trigger ring until the condition matches,
//! then forwards everything into the capture up to the sample limit.
//! Supports multi-channel edge/level conditions AND optional pulse-width
//! (glitch `< duration` or timeout `> duration`) triggering.

use crate::capture::{channel_mask, read_sample, Capture};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Condition {
    Rising,
    Falling,
    Edge,
    High,
    Low,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TriggerTerm {
    pub channel: u8,
    pub condition: Condition,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PulseMode {
    Less,
    Greater,
}

/// Trigger on a high or low pulse narrower than (`less`) or wider than (`greater`) `duration_s`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PulseTrigger {
    pub channel: u8,
    pub high: bool,
    pub mode: PulseMode,
    pub duration_s: f64,
}

#[derive(Default, Clone, Copy)]
struct Masks {
    high: u64,
    low: u64,
    rising: u64,
    falling: u64,
    edge: u64,
}

impl Masks {
    fn from(terms: &[TriggerTerm]) -> Masks {
        let mut m = Masks::default();
        for t in terms {
            let b = channel_mask(t.channel);
            if b == 0 {
                continue;
            }
            match t.condition {
                Condition::High => m.high |= b,
                Condition::Low => m.low |= b,
                Condition::Rising => m.rising |= b,
                Condition::Falling => m.falling |= b,
                Condition::Edge => m.edge |= b,
            }
        }
        m
    }

    #[inline]
    fn matches(&self, prev: u64, v: u64) -> bool {
        v & self.high == self.high
            && !v & self.low == self.low
            && !prev & v & self.rising == self.rising
            && prev & !v & self.falling == self.falling
            && (prev ^ v) & self.edge == self.edge
    }
}

struct PulseState {
    mask: u64,
    high: bool,
    mode: PulseMode,
    threshold: u64,
    in_pulse: bool,
    run: u64,
    saw_idle: bool,
}

impl PulseState {
    fn new(p: &PulseTrigger, samplerate: u64) -> PulseState {
        let threshold = (p.duration_s.max(0.0) * samplerate as f64).round().max(1.0) as u64;
        PulseState {
            mask: channel_mask(p.channel),
            high: p.high,
            mode: p.mode,
            threshold,
            in_pulse: false,
            run: 0,
            saw_idle: false,
        }
    }

    #[inline]
    fn step(&mut self, v: u64) -> bool {
        if self.mask == 0 {
            return false;
        }
        let active = (v & self.mask != 0) == self.high;
        if active {
            if !self.in_pulse {
                if self.saw_idle || self.mode == PulseMode::Greater {
                    self.in_pulse = true;
                    self.run = 1;
                }
            } else {
                self.run += 1;
            }
            self.mode == PulseMode::Greater && self.in_pulse && self.run >= self.threshold
        } else {
            self.saw_idle = true;
            if self.in_pulse {
                let hit = self.mode == PulseMode::Less && self.run >= 1 && self.run < self.threshold;
                self.in_pulse = false;
                self.run = 0;
                return hit;
            }
            false
        }
    }
}

/// Most memory the pre-trigger ring may use when there is no sample limit.
pub const PRETRIGGER_CAP_BYTES: u64 = 64 * 1024 * 1024;

/// Samples to keep before the trigger for `time` seconds (clamped to 0–1 s)
/// at `samplerate` with `unit` bytes per sample, and whether the memory cap cut it.
pub fn pretrigger_samples(time: f64, samplerate: u64, unit: usize) -> (u64, bool) {
    let want = (time.clamp(0.0, 1.0) * samplerate as f64).round() as u64;
    let cap = PRETRIGGER_CAP_BYTES / unit as u64;
    (want.min(cap), want > cap)
}

pub struct Feeder {
    capture: Arc<Capture>,
    unit: usize,
    limit: u64,
    written: u64,
    masks: Option<Masks>,
    pulse: Option<PulseState>,
    pre_bytes: usize,
    ring: VecDeque<u8>,
    prev: Option<u64>,
    trigger_at: Option<u64>,
}

impl Feeder {
    /// `pre` is the fraction of `limit` kept before the trigger point;
    /// with no limit, `pre_unlimited` samples are kept instead.
    pub fn new(capture: Arc<Capture>, unit: usize, limit: u64, terms: &[TriggerTerm], pre: f64, pre_unlimited: u64) -> Feeder {
        Self::with_pulse(capture, unit, limit, terms, None, pre, pre_unlimited)
    }

    pub fn with_pulse(
        capture: Arc<Capture>,
        unit: usize,
        limit: u64,
        terms: &[TriggerTerm],
        pulse: Option<&PulseTrigger>,
        pre: f64,
        pre_unlimited: u64,
    ) -> Feeder {
        let rate = capture.snapshot().meta.samplerate;
        let masks = (!terms.is_empty()).then(|| Masks::from(terms));
        let pulse = pulse.map(|p| PulseState::new(p, rate));
        let pre_samples = if limit == 0 { pre_unlimited } else { (limit as f64 * pre.clamp(0.0, 0.99)) as u64 };
        Feeder {
            capture,
            unit,
            limit,
            written: 0,
            masks,
            pulse,
            pre_bytes: pre_samples as usize * unit,
            ring: VecDeque::new(),
            prev: None,
            trigger_at: None,
        }
    }

    /// Samples kept before the trigger, once it has fired.
    pub fn trigger_at(&self) -> Option<u64> {
        self.trigger_at
    }

    pub fn armed(&self) -> bool {
        self.masks.is_some() || self.pulse.is_some()
    }

    #[inline]
    fn sample(&self, data: &[u8], i: usize) -> u64 {
        read_sample(data, self.unit, i)
    }

    fn write(&mut self, data: &[u8]) -> bool {
        let room = if self.limit == 0 { u64::MAX } else { self.limit - self.written };
        let n = ((data.len() / self.unit) as u64).min(room) as usize;
        self.capture.append(&data[..n * self.unit]);
        self.written += n as u64;
        self.limit == 0 || self.written < self.limit
    }

    /// Returns false once the capture is complete.
    pub fn push(&mut self, data: &[u8]) -> bool {
        if !self.armed() {
            return self.write(data);
        }
        let n = data.len() / self.unit;
        for i in 0..n {
            let v = self.sample(data, i);
            let mask_ok = match self.masks {
                Some(m) => match self.prev {
                    Some(p) => m.matches(p, v),
                    None => (m.rising | m.falling | m.edge) == 0 && m.matches(v, v),
                },
                None => true,
            };
            let pulse_ok = match self.pulse.as_mut() {
                Some(ps) => ps.step(v),
                None => true,
            };
            self.prev = Some(v);
            if mask_ok && pulse_ok {
                self.masks = None;
                self.pulse = None;
                let pre: Vec<u8> = self.ring.drain(..).collect();
                let cut = i * self.unit;
                let mut head = pre;
                head.extend_from_slice(&data[..cut]);
                let skip = head.len().saturating_sub(self.pre_bytes);
                let head = &head[skip..];
                let at = (head.len() / self.unit) as u64;
                self.trigger_at = Some(at);
                self.capture.set_trigger(Some(at));
                return self.write(head) && self.write(&data[cut..]);
            }
        }
        self.ring.extend(&data[..n * self.unit]);
        let excess = self.ring.len().saturating_sub(self.pre_bytes);
        self.ring.drain(..excess);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rising_trigger_keeps_pretrigger() {
        let cap = Arc::new(Capture::new(1000, 8));
        let terms = [TriggerTerm { channel: 2, condition: Condition::Rising }];
        let mut f = Feeder::new(cap.clone(), 1, 100, &terms, 0.1, 0);
        let mut data = vec![0u8; 500];
        for (i, x) in data.iter_mut().enumerate().skip(300) {
            *x = 4 | (i as u8 & 1);
        }
        assert!(f.push(&data[..250]));
        assert!(!f.push(&data[250..]));
        let s = cap.snapshot();
        assert_eq!(s.len, 100);
        assert_eq!(s.meta.trigger, Some(10));
        assert_eq!(s.get(9), 0);
        assert_eq!(s.get(10) & 4, 4);
    }

    #[test]
    fn pulse_less_triggers_on_glitch() {
        let cap = Arc::new(Capture::new(1_000_000, 8));
        // Trigger on high pulse < 5 us (< 5 samples).
        let pt = PulseTrigger { channel: 0, high: true, mode: PulseMode::Less, duration_s: 5e-6 };
        let mut f = Feeder::with_pulse(cap.clone(), 1, 100, &[], Some(&pt), 0.1, 0);
        let mut data = vec![0u8; 300];
        // Normal 10-sample pulse at 20..30 (should NOT trigger).
        data[20..30].fill(1);
        // 2-sample glitch at 100..102 (SHOULD trigger at sample 102).
        data[100..102].fill(1);
        assert!(!f.push(&data));
        let s = cap.snapshot();
        assert_eq!(s.meta.trigger, Some(10));
        // 2 samples before trigger should be high (100, 101 -> indices 8, 9), trigger index 10 is low.
        assert_eq!(s.get(7), 0);
        assert_eq!(s.get(8), 1);
        assert_eq!(s.get(9), 1);
        assert_eq!(s.get(10), 0);
    }

    #[test]
    fn pulse_greater_triggers_on_timeout() {
        let cap = Arc::new(Capture::new(1_000_000, 8));
        // Trigger when low for >= 20 us (20 samples).
        let pt = PulseTrigger { channel: 0, high: false, mode: PulseMode::Greater, duration_s: 20e-6 };
        let mut f = Feeder::with_pulse(cap.clone(), 1, 100, &[], Some(&pt), 0.2, 0);
        let mut data = vec![1u8; 300];
        // Short 5-sample low pulse at 10..15.
        data[10..15].fill(0);
        // Long 40-sample low pulse at 50..90 -> fires at sample 69 (20th low sample).
        data[50..90].fill(0);
        assert!(!f.push(&data));
        let s = cap.snapshot();
        assert_eq!(s.meta.trigger, Some(20));
        assert_eq!(s.get(20), 0);
    }

    #[test]
    fn pretrigger_time_to_samples() {
        assert_eq!(pretrigger_samples(0.1, 1_000_000, 1), (100_000, false));
        assert_eq!(pretrigger_samples(0.1, 24_000_000, 1), (2_400_000, false));
        assert_eq!(pretrigger_samples(1.0, 24_000_000, 2), (24_000_000, false));
        assert_eq!(pretrigger_samples(0.0, 24_000_000, 1), (0, false));
        assert_eq!(pretrigger_samples(5.0, 1_000_000, 1), (1_000_000, false));
        // 1 s at 100 MHz with 16 channels wants 200 MB.
        assert_eq!(pretrigger_samples(1.0, 100_000_000, 2), (PRETRIGGER_CAP_BYTES / 2, true));
        assert_eq!(pretrigger_samples(0.5, 200_000_000, 1), (PRETRIGGER_CAP_BYTES, true));
    }

    #[test]
    fn until_stopped_keeps_pretrigger_time() {
        let cap = Arc::new(Capture::new(10_000, 8));
        let terms = [TriggerTerm { channel: 0, condition: Condition::Rising }];
        let (pre, _) = pretrigger_samples(0.1, 10_000, 1);
        let mut f = Feeder::new(cap.clone(), 1, 0, &terms, 0.1, pre);
        // 500 ms low, then high.
        let mut data = vec![0u8; 6000];
        data[5000..].fill(1);
        for chunk in data.chunks(700) {
            assert!(f.push(chunk));
        }
        let s = cap.snapshot();
        assert_eq!(f.trigger_at(), Some(1000));
        assert_eq!(s.meta.trigger, Some(1000));
        assert_eq!(s.len, 2000);
        assert_eq!(s.get(999), 0);
        assert_eq!(s.get(1000), 1);
    }

    #[test]
    fn triggers_work_for_24_32_and_64_channel_captures() {
        // 24-channel (unitsize = 4): rising on D23 while D20 is high.
        let cap24 = Arc::new(Capture::new(1_000_000, 24));
        let terms24 = [
            TriggerTerm { channel: 23, condition: Condition::Rising },
            TriggerTerm { channel: 20, condition: Condition::High },
        ];
        let mut f24 = Feeder::new(cap24.clone(), 4, 80, &terms24, 0.25, 0);
        let mut raw24 = Vec::with_capacity(400 * 4);
        for i in 0..400usize {
            let mut w = 0u32;
            if i == 50 {
                w |= 1 << 23; // D20 low -> must NOT trigger
            }
            if i >= 200 {
                w |= 1 << 20;
            }
            if i >= 250 {
                w |= 1 << 23; // D23 rises while D20 high -> fires!
            }
            raw24.extend_from_slice(&w.to_le_bytes());
        }
        assert!(!f24.push(&raw24));
        let s24 = cap24.snapshot();
        assert_eq!(s24.meta.unitsize, 4);
        assert_eq!(s24.len, 80);
        assert_eq!(s24.meta.trigger, Some(20));
        assert_eq!(s24.get(19) & (1u64 << 23), 0);
        assert_ne!(s24.get(20) & (1u64 << 23), 0);
        assert_ne!(s24.get(20) & (1u64 << 20), 0);

        // 32-channel (unitsize = 4): pulse-width glitch trigger on D31.
        let cap32 = Arc::new(Capture::new(1_000_000, 32));
        let pt32 = PulseTrigger { channel: 31, high: true, mode: PulseMode::Less, duration_s: 5e-6 };
        let mut f32 = Feeder::with_pulse(cap32.clone(), 4, 100, &[], Some(&pt32), 0.1, 0);
        let mut raw32 = Vec::with_capacity(300 * 4);
        for i in 0..300usize {
            let w = if (20..32).contains(&i) || (120..123).contains(&i) { 1u32 << 31 } else { 0 };
            raw32.extend_from_slice(&w.to_le_bytes());
        }
        assert!(!f32.push(&raw32));
        let s32 = cap32.snapshot();
        assert_eq!(s32.meta.trigger, Some(10));
        assert_ne!(s32.get(9) & (1u64 << 31), 0);
        assert_eq!(s32.get(10) & (1u64 << 31), 0);

        // 64-channel (unitsize = 8): rising on D63 + high on D32 + low on D0.
        let cap64 = Arc::new(Capture::new(1_000_000, 64));
        let terms64 = [
            TriggerTerm { channel: 63, condition: Condition::Rising },
            TriggerTerm { channel: 32, condition: Condition::High },
            TriggerTerm { channel: 0, condition: Condition::Low },
        ];
        let mut f64 = Feeder::new(cap64.clone(), 8, 100, &terms64, 0.2, 0);
        let mut raw64 = Vec::with_capacity(300 * 8);
        for i in 0..300usize {
            let mut w = 0u64;
            if i >= 100 {
                w |= 1u64 << 32;
            }
            if i == 120 {
                w |= (1u64 << 63) | 1u64; // D0 is high -> must NOT trigger
            }
            if i >= 180 {
                w |= 1u64 << 63; // D63 rises while D32=1, D0=0 -> fires!
            }
            raw64.extend_from_slice(&w.to_le_bytes());
        }
        assert!(!f64.push(&raw64));
        let s64 = cap64.snapshot();
        assert_eq!(s64.meta.unitsize, 8);
        assert_eq!(s64.len, 100);
        assert_eq!(s64.meta.trigger, Some(20));
        assert_eq!(s64.get(19) & (1u64 << 63), 0);
        assert_ne!(s64.get(20) & (1u64 << 63), 0);
        assert_ne!(s64.get(20) & (1u64 << 32), 0);
        assert_eq!(s64.get(20) & 1, 0);

        // Pre-trigger cap scales cleanly with unitsize 4 and 8.
        assert_eq!(pretrigger_samples(1.0, 100_000_000, 4), (PRETRIGGER_CAP_BYTES / 4, true));
        assert_eq!(pretrigger_samples(1.0, 100_000_000, 8), (PRETRIGGER_CAP_BYTES / 8, true));
    }
}
