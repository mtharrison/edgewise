//! Clean-room MIT Timing / Edge Counter / Jitter analysis decoder.
//!
//! Measures single-channel consecutive-edge intervals (period & instantaneous
//! frequency), optional dual-channel cross-signal edge-to-edge delay / skew
//! (`A→B`), cumulative edge counts (`#1`, `#2`, ...), cycle-to-cycle jitter,
//! deviation from a moving-window or all-time running average, peak-to-peak
//! jitter, and configurable percentage outlier warnings.

use super::{class, Annotation};
use crate::capture::{channel_mask, Snapshot, MAX_CHANNELS};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};

/// Edge polarity to count and measure.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TimingEdge {
    #[default]
    Rising,
    Falling,
    Both,
}

impl TimingEdge {
    #[inline]
    fn matches(self, rising: bool) -> bool {
        match self {
            TimingEdge::Rising => rising,
            TimingEdge::Falling => !rising,
            TimingEdge::Both => true,
        }
    }
}

fn default_avg_window() -> u32 {
    16
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TimingConfig {
    /// Primary digital channel to measure (`data`, with `"channel"` alias for CLI ergonomics).
    #[serde(alias = "channel")]
    pub data: u8,
    /// Optional secondary channel for cross-channel `A→B` edge-to-edge delay / skew measurement.
    pub secondary: Option<u8>,
    /// Edge polarity to match (`"rising"`, `"falling"`, or `"both"`).
    pub edge: TimingEdge,
    /// Moving-average window size in intervals (`0` = all-time running statistics).
    #[serde(default = "default_avg_window")]
    pub avg_window: u32,
    /// Optional percentage deviation threshold above which intervals are flagged as warnings.
    pub jitter_warn_pct: Option<f64>,
}

impl Default for TimingConfig {
    fn default() -> Self {
        TimingConfig {
            data: 0,
            secondary: None,
            edge: TimingEdge::Rising,
            avg_window: default_avg_window(),
            jitter_warn_pct: None,
        }
    }
}

fn fmt_scaled(val: f64, unit: &str) -> String {
    if val >= 100.0 {
        format!("{val:.1} {unit}")
    } else if val >= 10.0 {
        format!("{val:.2} {unit}")
    } else {
        format!("{val:.3} {unit}")
    }
}

/// Formats a non-negative duration in human-readable `ns` / `µs` / `ms` / `s` units.
pub fn fmt_duration(secs: f64) -> String {
    let abs = secs.abs();
    if !abs.is_finite() || abs < 1e-15 {
        "0 ns".into()
    } else if abs >= 1.0 {
        fmt_scaled(abs, "s")
    } else if abs >= 1e-3 {
        fmt_scaled(abs * 1e3, "ms")
    } else if abs >= 1e-6 {
        fmt_scaled(abs * 1e6, "µs")
    } else {
        fmt_scaled(abs * 1e9, "ns")
    }
}

/// Formats a signed duration delta (`+10.00 ns`, `-5.000 ns`, or `0 ns`).
pub fn fmt_signed_duration(secs: f64) -> String {
    if !secs.is_finite() || secs.abs() < 1e-15 {
        "0 ns".into()
    } else if secs > 0.0 {
        format!("+{}", fmt_duration(secs))
    } else {
        format!("-{}", fmt_duration(secs.abs()))
    }
}

/// Formats a frequency in human-readable `Hz` / `kHz` / `MHz` / `GHz` units.
pub fn fmt_freq(hz: f64) -> String {
    if !hz.is_finite() || hz <= 0.0 {
        "0 Hz".into()
    } else if hz >= 1e9 {
        fmt_scaled(hz / 1e9, "GHz")
    } else if hz >= 1e6 {
        fmt_scaled(hz / 1e6, "MHz")
    } else if hz >= 1e3 {
        fmt_scaled(hz / 1e3, "kHz")
    } else {
        fmt_scaled(hz, "Hz")
    }
}

fn fmt_signed_pct(pct: f64) -> String {
    if !pct.is_finite() || pct.abs() < 0.05 {
        "0.0%".into()
    } else if pct > 0.0 {
        format!("+{pct:.1}%")
    } else {
        format!("{pct:.1}%")
    }
}

/// Exact integer-sample running & moving-window interval statistics tracker.
///
/// Uses `u128` sample sums and O(1) amortized monotonic min/max deques so long
/// captures suffer zero floating-point accumulation drift and zero per-edge
/// linear scans regardless of `avg_window`.
struct IntervalStats {
    window_limit: usize, // 0 => all-time running stats
    total_count: u64,
    total_sum_samples: u128,
    session_min: u64,
    session_max: u64,
    prev_dt: Option<u64>,
    max_abs_c2c: u64,
    outliers: u64,
    // Moving-window structures (used only when window_limit > 0)
    win_buf: VecDeque<u64>,
    win_sum_samples: u128,
    min_dq: VecDeque<(u64, u64)>, // (seq, val), strictly non-decreasing
    max_dq: VecDeque<(u64, u64)>, // (seq, val), strictly non-increasing
}

struct JitterSample {
    c2c_s: f64,
    baseline_avg_s: f64,
    dev_s: f64,
    dev_pct: f64,
    pk_pk_s: f64,
    is_outlier: bool,
}

impl IntervalStats {
    fn new(avg_window: u32) -> Self {
        let window_limit = avg_window as usize;
        let init_cap = window_limit.min(4096);
        IntervalStats {
            window_limit,
            total_count: 0,
            total_sum_samples: 0,
            session_min: u64::MAX,
            session_max: 0,
            prev_dt: None,
            max_abs_c2c: 0,
            outliers: 0,
            win_buf: VecDeque::with_capacity(init_cap),
            win_sum_samples: 0,
            min_dq: VecDeque::with_capacity(init_cap.min(256)),
            max_dq: VecDeque::with_capacity(init_cap.min(256)),
        }
    }

    fn current_avg_samples(&self) -> f64 {
        if self.window_limit > 0 {
            if self.win_buf.is_empty() {
                0.0
            } else {
                self.win_sum_samples as f64 / self.win_buf.len() as f64
            }
        } else if self.total_count == 0 {
            0.0
        } else {
            self.total_sum_samples as f64 / self.total_count as f64
        }
    }

    fn active_pk_pk_samples(&self) -> u64 {
        if self.window_limit > 0 {
            match (self.min_dq.front(), self.max_dq.front()) {
                (Some(&(_, lo)), Some(&(_, hi))) => hi.saturating_sub(lo),
                _ => 0,
            }
        } else if self.total_count == 0 {
            0
        } else {
            self.session_max.saturating_sub(self.session_min)
        }
    }

    /// Records `dt_samples` and, once at least two intervals have been observed,
    /// returns jitter metrics computed against the preceding window/running baseline.
    fn record(
        &mut self,
        dt_samples: u64,
        rate: f64,
        warn_pct: Option<f64>,
    ) -> Option<JitterSample> {
        let prev_dt = self.prev_dt;
        let baseline_avg_samples = self.current_avg_samples();

        // Update session-wide statistics.
        let seq = self.total_count;
        self.total_count += 1;
        self.total_sum_samples += dt_samples as u128;
        if dt_samples < self.session_min {
            self.session_min = dt_samples;
        }
        if dt_samples > self.session_max {
            self.session_max = dt_samples;
        }
        self.prev_dt = Some(dt_samples);

        // Update moving window statistics if bounded.
        if self.window_limit > 0 {
            if self.win_buf.len() == self.window_limit {
                if let Some(old) = self.win_buf.pop_front() {
                    self.win_sum_samples -= old as u128;
                }
            }
            self.win_buf.push_back(dt_samples);
            self.win_sum_samples += dt_samples as u128;

            while self.min_dq.back().is_some_and(|&(_, v)| v >= dt_samples) {
                self.min_dq.pop_back();
            }
            self.min_dq.push_back((seq, dt_samples));

            while self.max_dq.back().is_some_and(|&(_, v)| v <= dt_samples) {
                self.max_dq.pop_back();
            }
            self.max_dq.push_back((seq, dt_samples));

            let lim = self.window_limit as u64;
            if seq >= lim {
                let min_valid_seq = seq + 1 - lim;
                while self.min_dq.front().is_some_and(|&(s, _)| s < min_valid_seq) {
                    self.min_dq.pop_front();
                }
                while self.max_dq.front().is_some_and(|&(s, _)| s < min_valid_seq) {
                    self.max_dq.pop_front();
                }
            }
        }

        let prev = prev_dt?;
        let c2c_samples = dt_samples as i128 - prev as i128;
        let abs_c2c = c2c_samples.unsigned_abs() as u64;
        if abs_c2c > self.max_abs_c2c {
            self.max_abs_c2c = abs_c2c;
        }

        let dt_s = dt_samples as f64 / rate;
        let c2c_s = c2c_samples as f64 / rate;
        let baseline_avg_s = baseline_avg_samples / rate;
        let dev_s = dt_s - baseline_avg_s;
        let dev_pct = if baseline_avg_s > 0.0 {
            (dev_s / baseline_avg_s) * 100.0
        } else {
            0.0
        };
        let pk_pk_s = self.active_pk_pk_samples() as f64 / rate;

        let is_outlier = match warn_pct {
            Some(th) => {
                if baseline_avg_s > 0.0 {
                    dev_pct.abs() > th
                } else {
                    dt_samples > 0
                }
            }
            None => false,
        };
        if is_outlier {
            self.outliers += 1;
        }

        Some(JitterSample {
            c2c_s,
            baseline_avg_s,
            dev_s,
            dev_pct,
            pk_pk_s,
            is_outlier,
        })
    }

    fn format_summary(&self, rate: f64, dual_channel: bool) -> String {
        let avg_samples = self.total_sum_samples as f64 / self.total_count as f64;
        let avg_s = avg_samples / rate;
        let min_s = self.session_min as f64 / rate;
        let max_s = self.session_max as f64 / rate;
        let pk_pk_s = self.session_max.saturating_sub(self.session_min) as f64 / rate;
        let max_c2c_s = self.max_abs_c2c as f64 / rate;

        let avg_part = if !dual_channel && avg_s > 0.0 {
            format!("{} ({})", fmt_duration(avg_s), fmt_freq(1.0 / avg_s))
        } else {
            fmt_duration(avg_s)
        };
        let mut s = format!(
            "Summary: n={} · avg {} · min {} · max {} · pk-pk {} · max |c2c| {}",
            self.total_count,
            avg_part,
            fmt_duration(min_s),
            fmt_duration(max_s),
            fmt_duration(pk_pk_s),
            fmt_duration(max_c2c_s),
        );
        if self.outliers > 0 {
            s.push_str(&format!(" · {} warn", self.outliers));
        }
        s
    }
}

fn emit_interval(
    start: u64,
    end: u64,
    dt_samples: u64,
    rate: f64,
    dual_channel: bool,
    warn_pct: Option<f64>,
    stats: &mut IntervalStats,
    out: &mut dyn FnMut(Annotation),
) {
    let dt_s = dt_samples as f64 / rate;
    let jitter = stats.record(dt_samples, rate, warn_pct);
    let is_outlier = jitter.as_ref().is_some_and(|j| j.is_outlier);

    // Row 0: Delta / Freq
    let row0_text = if dual_channel {
        format!("A→B {}", fmt_duration(dt_s))
    } else if dt_samples > 0 {
        format!("{} · {}", fmt_duration(dt_s), fmt_freq(rate / dt_samples as f64))
    } else {
        "0 ns".into()
    };
    out(Annotation {
        start,
        end,
        row: 0,
        class: if is_outlier { class::WARN } else { class::DATA },
        text: row0_text,
    });

    // Row 2: Jitter (emitted once >= 2 intervals have been observed)
    if let Some(j) = jitter {
        let dev_part = if j.baseline_avg_s > 0.0 {
            format!("{} ({})", fmt_signed_duration(j.dev_s), fmt_signed_pct(j.dev_pct))
        } else {
            fmt_signed_duration(j.dev_s)
        };
        let prefix = if j.is_outlier { "WARN " } else { "" };
        out(Annotation {
            start,
            end,
            row: 2,
            class: if j.is_outlier { class::WARN } else { class::DATA },
            text: format!(
                "{prefix}c2c {} · dev {} · pk-pk {}",
                fmt_signed_duration(j.c2c_s),
                dev_part,
                fmt_duration(j.pk_pk_s),
            ),
        });
    }
}

pub fn decode(c: &TimingConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    let rate = s.meta.samplerate as f64;
    if s.len < 2 || rate <= 0.0 || (c.data as usize) >= MAX_CHANNELS {
        return;
    }
    let secondary = match c.secondary {
        Some(sec) if (sec as usize) >= MAX_CHANNELS => return,
        Some(sec) if sec != c.data => Some(sec),
        _ => None,
    };

    let warn_pct = c.jitter_warn_pct.filter(|&v| v.is_finite() && v > 0.0);
    let mut stats = IntervalStats::new(c.avg_window);
    let mask_a = channel_mask(c.data);
    let mut edge_count = 0u64;
    let mut prev_edge_a: Option<u64> = None;
    let mut last_interval_end = 0u64;
    let mut iters = 0u32;

    if let Some(sec_ch) = secondary {
        // Dual-channel mode: count matching edges on `data` and measure forward
        // A→B edge-to-edge delay to the next matching edge on `secondary`.
        let mask_b = channel_mask(sec_ch);
        let mask = mask_a | mask_b;
        let mut prev = s.get(0);
        let mut pos = 0u64;
        let mut pending_a: Option<u64> = None;

        while let Some(e) = s.next_change(mask, pos) {
            iters += 1;
            if iters % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                return;
            }
            let cur = s.get(e);
            let diff = prev ^ cur;
            let a_hit = (diff & mask_a) != 0 && c.edge.matches((cur & mask_a) != 0);
            let b_hit = (diff & mask_b) != 0 && c.edge.matches((cur & mask_b) != 0);
            prev = cur;
            pos = e;

            if a_hit {
                if let Some(pa) = prev_edge_a {
                    out(Annotation {
                        start: pa,
                        end: e,
                        row: 1,
                        class: class::CONTROL,
                        text: format!("#{edge_count}"),
                    });
                }
                edge_count += 1;
                prev_edge_a = Some(e);

                if b_hit {
                    // Simultaneous matching edge on A and B: zero-sample skew.
                    pending_a = None;
                    last_interval_end = e;
                    emit_interval(e, e, 0, rate, true, warn_pct, &mut stats, out);
                } else {
                    pending_a = Some(e);
                }
            } else if b_hit {
                if let Some(t_a) = pending_a.take() {
                    let dt_samples = e.saturating_sub(t_a);
                    last_interval_end = e;
                    emit_interval(t_a, e, dt_samples, rate, true, warn_pct, &mut stats, out);
                }
            }
        }
    } else {
        // Single-channel mode: consecutive matching edges on `data`.
        let mut prev = s.get(0);
        let mut pos = 0u64;

        while let Some(e) = s.next_change(mask_a, pos) {
            iters += 1;
            if iters % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                return;
            }
            let cur = s.get(e);
            let rising = (prev & mask_a) == 0 && (cur & mask_a) != 0;
            prev = cur;
            pos = e;

            if !c.edge.matches(rising) {
                continue;
            }
            if let Some(pa) = prev_edge_a {
                out(Annotation {
                    start: pa,
                    end: e,
                    row: 1,
                    class: class::CONTROL,
                    text: format!("#{edge_count}"),
                });
                let dt_samples = e.saturating_sub(pa);
                last_interval_end = e;
                emit_interval(pa, e, dt_samples, rate, false, warn_pct, &mut stats, out);
            }
            edge_count += 1;
            prev_edge_a = Some(e);
        }
    }

    // Close the final cumulative edge counter annotation.
    if let Some(last_a) = prev_edge_a {
        out(Annotation {
            start: last_a,
            end: s.len,
            row: 1,
            class: class::CONTROL,
            text: format!("#{edge_count}"),
        });
    }

    // Emit a non-overlapping trailing session summary on Row 2 when >= 2 intervals exist.
    if stats.total_count >= 2 {
        out(Annotation {
            start: last_interval_end,
            end: s.len.max(last_interval_end),
            row: 2,
            class: if stats.outliers > 0 { class::WARN } else { class::CONTROL },
            text: stats.format_summary(rate, secondary.is_some()),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Capture;
    use crate::decoders::testutil::Builder;

    fn run(cfg: &TimingConfig, s: &Snapshot) -> [Vec<Annotation>; 3] {
        let mut rows = [Vec::new(), Vec::new(), Vec::new()];
        decode(cfg, s, &AtomicBool::new(false), &mut |a| {
            rows[a.row as usize].push(a);
        });
        rows
    }

    /// Builds a single-channel waveform on `ch` whose rising edges occur at
    /// successive periods given in `periods` samples (each cycle 50% high / 50% low).
    fn clock_from_periods(rate: u64, periods: &[usize]) -> Snapshot {
        let mut b = Builder::new(0);
        for &p in periods {
            let hi = (p / 2).max(1);
            let lo = p.saturating_sub(hi).max(1);
            b.set(0, true);
            b.hold(hi - 1);
            b.set(0, false);
            b.hold(lo - 1);
        }
        // Final rising edge to close the last period.
        b.set(0, true);
        b.hold(10);
        b.snap(rate)
    }

    #[test]
    fn formats_durations_and_frequencies_across_scales() {
        assert_eq!(fmt_duration(0.0), "0 ns");
        assert_eq!(fmt_duration(5e-9), "5.000 ns");
        assert_eq!(fmt_duration(83.333333e-9), "83.33 ns");
        assert_eq!(fmt_duration(250e-9), "250.0 ns");
        assert_eq!(fmt_duration(1e-6), "1.000 µs");
        assert_eq!(fmt_duration(16e-6), "16.00 µs");
        assert_eq!(fmt_duration(500e-6), "500.0 µs");
        assert_eq!(fmt_duration(1e-3), "1.000 ms");
        assert_eq!(fmt_duration(1.25), "1.250 s");

        assert_eq!(fmt_signed_duration(0.0), "0 ns");
        assert_eq!(fmt_signed_duration(-0.0), "0 ns");
        assert_eq!(fmt_signed_duration(12.5e-9), "+12.50 ns");
        assert_eq!(fmt_signed_duration(-2.5e-6), "-2.500 µs");

        assert_eq!(fmt_freq(1.0), "1.000 Hz");
        assert_eq!(fmt_freq(50.0), "50.00 Hz");
        assert_eq!(fmt_freq(10_000.0), "10.00 kHz");
        assert_eq!(fmt_freq(62_500.0), "62.50 kHz");
        assert_eq!(fmt_freq(115_200.0), "115.2 kHz");
        assert_eq!(fmt_freq(1_000_000.0), "1.000 MHz");
        assert_eq!(fmt_freq(12_000_000.0), "12.00 MHz");
        assert_eq!(fmt_freq(1_250_000_000.0), "1.250 GHz");
    }

    #[test]
    fn constant_clock_rising_edge_has_exact_period_freq_and_zero_jitter() {
        // 10 MHz sample rate, period = 10 samples => 1.000 µs, 1.000 MHz.
        let s = clock_from_periods(10_000_000, &[10, 10, 10, 10]);
        let [delta, edges, jitter] = run(&TimingConfig::default(), &s);

        assert_eq!(
            delta.iter().map(|a| a.text.as_str()).collect::<Vec<_>>(),
            [
                "1.000 µs · 1.000 MHz",
                "1.000 µs · 1.000 MHz",
                "1.000 µs · 1.000 MHz",
                "1.000 µs · 1.000 MHz",
            ]
        );
        assert!(delta.iter().all(|a| a.class == class::DATA));

        assert_eq!(
            edges.iter().map(|a| a.text.as_str()).collect::<Vec<_>>(),
            ["#1", "#2", "#3", "#4", "#5"]
        );
        assert!(edges.iter().all(|a| a.class == class::CONTROL));

        // 4 intervals => 3 per-interval jitter annotations + 1 trailing summary.
        assert_eq!(jitter.len(), 4);
        for j in &jitter[..3] {
            assert_eq!(j.text, "c2c 0 ns · dev 0 ns (0.0%) · pk-pk 0 ns");
            assert_eq!(j.class, class::DATA);
        }
        assert_eq!(
            jitter[3].text,
            "Summary: n=4 · avg 1.000 µs (1.000 MHz) · min 1.000 µs · max 1.000 µs · pk-pk 0 ns · max |c2c| 0 ns"
        );
        assert_eq!(jitter[3].class, class::CONTROL);
    }

    #[test]
    fn falling_and_both_edge_modes_match_exact_edges() {
        // 1 MHz sample rate: 30 µs high, 70 µs low (period = 100 µs, 10 kHz).
        let mut b = Builder::new(0);
        for _ in 0..3 {
            b.set(0, true);
            b.hold(29);
            b.set(0, false);
            b.hold(69);
        }
        let s = b.snap(1_000_000);

        // Falling edges: 3 falling edges => 2 full periods of 100.0 µs.
        let cfg_fall = TimingConfig { edge: TimingEdge::Falling, ..Default::default() };
        let [delta_f, edges_f, jitter_f] = run(&cfg_fall, &s);
        assert_eq!(
            delta_f.iter().map(|a| a.text.as_str()).collect::<Vec<_>>(),
            ["100.0 µs · 10.00 kHz", "100.0 µs · 10.00 kHz"]
        );
        assert_eq!(edges_f.iter().map(|a| a.text.as_str()).collect::<Vec<_>>(), ["#1", "#2", "#3"]);
        assert_eq!(jitter_f[0].text, "c2c 0 ns · dev 0 ns (0.0%) · pk-pk 0 ns");

        // Both edges: 6 edges (R, F, R, F, R, F) => alternating 30 µs / 70 µs intervals.
        let cfg_both = TimingConfig { edge: TimingEdge::Both, ..Default::default() };
        let [delta_b, edges_b, jitter_b] = run(&cfg_both, &s);
        assert_eq!(
            delta_b.iter().map(|a| a.text.as_str()).collect::<Vec<_>>(),
            [
                "30.00 µs · 33.33 kHz",
                "70.00 µs · 14.29 kHz",
                "30.00 µs · 33.33 kHz",
                "70.00 µs · 14.29 kHz",
                "30.00 µs · 33.33 kHz",
            ]
        );
        assert_eq!(
            edges_b.iter().map(|a| a.text.as_str()).collect::<Vec<_>>(),
            ["#1", "#2", "#3", "#4", "#5", "#6"]
        );
        assert!(jitter_b.last().unwrap().text.contains("min 30.00 µs · max 70.00 µs · pk-pk 40.00 µs · max |c2c| 40.00 µs"));
    }

    #[test]
    fn jittery_clock_reports_min_max_avg_c2c_and_outlier_warnings() {
        // 1 MHz sample rate: 4 normal 100 µs cycles, then one 120 µs (+20%) outlier, then 100 µs.
        let s = clock_from_periods(1_000_000, &[100, 100, 100, 100, 120, 100]);
        let cfg = TimingConfig {
            avg_window: 0, // all-time running stats
            jitter_warn_pct: Some(10.0),
            ..Default::default()
        };
        let [delta, _edges, jitter] = run(&cfg, &s);

        assert_eq!(delta.len(), 6);
        // Only interval index 4 (the 120 µs cycle) exceeds 10% deviation from the 100 µs baseline.
        assert_eq!(delta[0].class, class::DATA);
        assert_eq!(delta[1].class, class::DATA);
        assert_eq!(delta[2].class, class::DATA);
        assert_eq!(delta[3].class, class::DATA);
        assert_eq!(delta[4].class, class::WARN);
        assert_eq!(delta[4].text, "120.0 µs · 8.333 kHz");
        assert_eq!(delta[5].class, class::DATA);

        // Jitter row has 5 per-interval entries (indices 0..5 correspond to intervals 1..6) + summary.
        assert_eq!(jitter.len(), 6);
        assert_eq!(jitter[3].class, class::WARN);
        assert_eq!(jitter[3].text, "WARN c2c +20.00 µs · dev +20.00 µs (+20.0%) · pk-pk 20.00 µs");
        // Recovery cycle: c2c = -20 µs, dev from 104 µs avg = -4 µs (-3.8%), below 10% threshold.
        assert_eq!(jitter[4].class, class::DATA);
        assert!(jitter[4].text.starts_with("c2c -20.00 µs · dev -4.000 µs (-3.8%)"));
        // Session summary reflects min 100 µs, max 120 µs, pk-pk 20 µs, max |c2c| 20 µs, 1 warn.
        let summary = &jitter[5];
        assert_eq!(summary.class, class::WARN);
        assert!(summary.text.contains("n=6"), "{}", summary.text);
        assert!(summary.text.contains("min 100.0 µs · max 120.0 µs · pk-pk 20.00 µs · max |c2c| 20.00 µs · 1 warn"), "{}", summary.text);
    }

    #[test]
    fn moving_avg_window_adapts_after_frequency_step_unlike_all_time() {
        // 1 MHz sample rate: 4 cycles @ 100 µs, then 6 cycles @ 200 µs.
        let s = clock_from_periods(1_000_000, &[100, 100, 100, 100, 200, 200, 200, 200, 200, 200]);

        let cfg_win = TimingConfig { avg_window: 4, ..Default::default() };
        let [_, _, jitter_win] = run(&cfg_win, &s);
        // By the last interval (interval #10, jitter index 8), the 4-cycle window holds [200, 200, 200, 200].
        assert_eq!(jitter_win[8].text, "c2c 0 ns · dev 0 ns (0.0%) · pk-pk 0 ns");
        // Session summary still reports full session min/max/pk-pk across the step.
        assert!(jitter_win.last().unwrap().text.contains("min 100.0 µs · max 200.0 µs · pk-pk 100.0 µs"));

        let cfg_all = TimingConfig { avg_window: 0, ..Default::default() };
        let [_, _, jitter_all] = run(&cfg_all, &s);
        // With all-time stats, interval #10 still has non-zero deviation and 100 µs pk-pk.
        assert!(jitter_all[8].text.contains("pk-pk 100.0 µs"), "{}", jitter_all[8].text);
        assert!(!jitter_all[8].text.contains("dev 0 ns"), "{}", jitter_all[8].text);
    }

    #[test]
    fn dual_channel_skew_measures_positive_and_zero_delay_with_jitter() {
        // 100 MHz sample rate (10 ns/sample).
        // Pair 1: A rises at +10, B rises at +15 (50 ns)
        // Pair 2: A rises at +30, B rises at +35 (50 ns)
        // Pair 3: A rises at +50, B rises at +58 (80 ns -> +60% outlier vs 50 ns baseline)
        // Pair 4: A & B rise simultaneously at +70 (0 ns)
        let mut buf = vec![0u8; 100];
        let pulse = |buf: &mut [u8], ch: u8, start: usize, len: usize| {
            for v in &mut buf[start..start + len] {
                *v |= 1 << ch;
            }
        };
        pulse(&mut buf, 0, 10, 4);
        pulse(&mut buf, 1, 15, 4);

        pulse(&mut buf, 0, 30, 4);
        pulse(&mut buf, 1, 35, 4);

        pulse(&mut buf, 0, 50, 4);
        pulse(&mut buf, 1, 58, 4);

        pulse(&mut buf, 0, 70, 4);
        pulse(&mut buf, 1, 70, 4);

        let cap = Capture::new(100_000_000, 2);
        cap.append(&buf);
        let snap = cap.snapshot();

        let cfg = TimingConfig {
            data: 0,
            secondary: Some(1),
            edge: TimingEdge::Rising,
            avg_window: 16,
            jitter_warn_pct: Some(25.0),
        };
        let [delta, edges, jitter] = run(&cfg, &snap);

        assert_eq!(
            delta.iter().map(|a| a.text.as_str()).collect::<Vec<_>>(),
            ["A→B 50.00 ns", "A→B 50.00 ns", "A→B 80.00 ns", "A→B 0 ns"]
        );
        assert_eq!(delta[0].class, class::DATA);
        assert_eq!(delta[1].class, class::DATA);
        assert_eq!(delta[2].class, class::WARN);
        assert_eq!(delta[3].class, class::WARN); // 0 ns vs 60 ns avg = -100% > 25%

        assert_eq!(edges.iter().map(|a| a.text.as_str()).collect::<Vec<_>>(), ["#1", "#2", "#3", "#4"]);
        assert_eq!(jitter.len(), 4); // 3 per-pair jitter entries + 1 summary
        assert_eq!(jitter[0].text, "c2c 0 ns · dev 0 ns (0.0%) · pk-pk 0 ns");
        assert!(jitter[1].text.starts_with("WARN c2c +30.00 ns · dev +30.00 ns (+60.0%) · pk-pk 30.00 ns"));
        assert!(jitter[3].text.contains("n=4 · avg 45.00 ns · min 0 ns · max 80.00 ns · pk-pk 80.00 ns · max |c2c| 80.00 ns · 2 warn"), "{}", jitter[3].text);
    }

    #[test]
    fn handles_empty_single_edge_two_edge_zero_rate_and_same_secondary() {
        // Empty / 1-sample / zero samplerate traces never panic and emit nothing.
        let empty = Capture::new(1_000_000, 2).snapshot();
        let [d, e, j] = run(&TimingConfig::default(), &empty);
        assert!(d.is_empty() && e.is_empty() && j.is_empty());

        let zero_rate = clock_from_periods(0, &[10, 10]);
        let [d, e, j] = run(&TimingConfig::default(), &zero_rate);
        assert!(d.is_empty() && e.is_empty() && j.is_empty());

        // Constant flat line (0 edges).
        let flat = Builder::new(0).snap(1_000_000);
        let [d, e, j] = run(&TimingConfig::default(), &flat);
        assert!(d.is_empty() && e.is_empty() && j.is_empty());

        // Single rising edge => 1 edge count annotation, 0 intervals, 0 jitter.
        let mut b1 = Builder::new(0);
        b1.set(0, true);
        b1.hold(20);
        let [d, e, j] = run(&TimingConfig::default(), &b1.snap(1_000_000));
        assert!(d.is_empty());
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].text, "#1");
        assert!(j.is_empty());

        // Two rising edges => 1 interval, 2 edge counts, 0 jitter.
        let s2 = clock_from_periods(1_000_000, &[50]);
        let [d, e, j] = run(&TimingConfig::default(), &s2);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].text, "50.00 µs · 20.00 kHz");
        assert_eq!(e.len(), 2);
        assert!(j.is_empty());

        // secondary == Some(data) gracefully falls back to single-channel mode.
        let s3 = clock_from_periods(1_000_000, &[50, 50]);
        let cfg_same = TimingConfig { data: 0, secondary: Some(0), ..Default::default() };
        let [d, _, _] = run(&cfg_same, &s3);
        assert_eq!(d.iter().map(|a| a.text.as_str()).collect::<Vec<_>>(), ["50.00 µs · 20.00 kHz", "50.00 µs · 20.00 kHz"]);

        // Out-of-range channel index returns cleanly without panicking.
        let cfg_oob = TimingConfig { data: 99, ..Default::default() };
        let [d, e, j] = run(&cfg_oob, &s3);
        assert!(d.is_empty() && e.is_empty() && j.is_empty());
    }

    #[test]
    fn replicates_1mhz_clock_at_12mhz_quantization_jitter_and_non_overlapping_rows() {
        // Matches real-world 1 MHz clock sampled at 12 MHz with ±1 sample quantization (11/12/13 samples).
        let s = clock_from_periods(12_000_000, &[12, 12, 11, 13, 12, 12, 12]);
        let [delta, edges, jitter] = run(&TimingConfig { avg_window: 0, ..Default::default() }, &s);
        assert_eq!(delta.len(), 7);
        assert_eq!(edges.len(), 8);
        assert_eq!(jitter.len(), 7); // 6 per-interval + 1 summary
        let summary = &jitter[6].text;
        assert!(summary.contains("avg 1.000 µs (1.000 MHz)"), "{summary}");
        assert!(summary.contains("min 916.7 ns · max 1.083 µs · pk-pk 166.7 ns"), "{summary}");

        // Verify all rows are strictly ordered and non-overlapping.
        for row in [&delta, &edges, &jitter] {
            for w in row.windows(2) {
                assert!(w[0].end <= w[1].start, "overlapping annotations: {:?} vs {:?}", w[0], w[1]);
            }
        }
    }

    #[test]
    fn non_positive_or_nan_threshold_disables_warnings_and_zero_baseline_warns_cleanly() {
        let s = clock_from_periods(1_000_000, &[100, 100, 100, 200]);
        for bad in [Some(0.0), Some(-5.0), Some(f64::NAN), Some(f64::INFINITY)] {
            let cfg = TimingConfig { jitter_warn_pct: bad, ..Default::default() };
            let [d, _, j] = run(&cfg, &s);
            assert!(d.iter().all(|a| a.class == class::DATA));
            assert!(j.iter().all(|a| a.class != class::WARN));
        }

        // Dual-channel: two 0 ns pairs followed by a 50 ns skew pair with warning enabled.
        let mut buf = vec![0u8; 80];
        for start in [10usize, 30] {
            for v in &mut buf[start..start + 4] {
                *v |= 0b11;
            }
        }
        for v in &mut buf[50..54] {
            *v |= 0b01;
        }
        for v in &mut buf[55..59] {
            *v |= 0b10;
        }
        let cap = Capture::new(100_000_000, 2);
        cap.append(&buf);
        let cfg = TimingConfig {
            data: 0,
            secondary: Some(1),
            jitter_warn_pct: Some(5.0),
            ..Default::default()
        };
        let [d, _, j] = run(&cfg, &cap.snapshot());
        assert_eq!(d[2].class, class::WARN);
        assert_eq!(j[1].class, class::WARN);
        assert!(!j[1].text.contains("inf") && !j[1].text.contains("NaN"), "{}", j[1].text);
    }

    #[test]
    fn integrates_with_bursts_diff_and_never_false_positives_in_auto_detect() {
        use crate::capture::MAX_CHANNELS;
        use crate::decoders::DecoderConfig;
        use crate::session::SegmentRuleMode;

        let s = clock_from_periods(10_000_000, &[10, 10, 10, 12, 10]);
        let cfg = DecoderConfig::Timing(TimingConfig {
            data: 0,
            secondary: Some(1),
            edge: TimingEdge::Rising,
            avg_window: 16,
            jitter_warn_pct: Some(10.0),
        });

        // Diff helpers: primary_channel, decoder_label, remap_channels
        assert_eq!(crate::diff::primary_channel(&cfg), Some(0));
        let names = vec!["CLK".to_string(), "DATA".to_string()];
        assert_eq!(crate::diff::decoder_label(&cfg, &names), "Timing · CLK→DATA");
        let mut map = [None; MAX_CHANNELS];
        map[0] = Some(3);
        map[1] = Some(4);
        let remapped = crate::diff::remap_channels(&cfg, &map).expect("remap succeeds");
        match remapped {
            DecoderConfig::Timing(c) => assert_eq!((c.data, c.secondary), (3, Some(4))),
            other => panic!("expected Timing, got {other:?}"),
        }

        // Bursts segmentation works on Timing annotations.
        let single = DecoderConfig::Timing(TimingConfig::default());
        let rows = single.decode(&s, &AtomicBool::new(false));
        let segs = crate::bursts::segment_decoder(1, &single, &rows, s.meta.samplerate, &SegmentRuleMode::Auto);
        assert!(!segs.is_empty());

        // Auto-detect must never emit false-positive Timing suggestions.
        let detected = crate::analyze::auto_detect(&s);
        assert!(detected.protocols.iter().all(|p| p.kind != "timing"));
    }
}
