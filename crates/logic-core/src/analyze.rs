//! Signal intelligence: per-channel range statistics, automatic protocol &
//! baud detection, non-destructive glitch filtering, anomaly hunting, and
//! structured diagnostic report generation.

use crate::capture::{channel_mask, Capture, Snapshot};
use crate::decoders::{
    self, can, class, i2c, i2s, onewire, spi, uart, ws2812, Annotation, CanConfig, DecoderConfig, Format, I2cConfig,
    I2sConfig, I2sVariant, OneWireConfig, Parity, PwmConfig, SpiConfig, UartConfig, Ws2812Config, Ws2812Order,
};
use serde::Serialize;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_STATS_EDGES: usize = 500_000;
const MAX_DETECT_EDGES: usize = 4_000;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelStats {
    pub channel: u8,
    pub initial_high: bool,
    pub edges: u64,
    pub rising: u64,
    pub falling: u64,
    pub min_high_s: Option<f64>,
    pub mean_high_s: Option<f64>,
    pub max_high_s: Option<f64>,
    pub min_low_s: Option<f64>,
    pub mean_low_s: Option<f64>,
    pub max_low_s: Option<f64>,
    pub min_period_s: Option<f64>,
    pub mean_period_s: Option<f64>,
    pub max_period_s: Option<f64>,
    pub freq_hz: Option<f64>,
    pub duty_pct: Option<f64>,
    pub activity_kind: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestedName {
    pub channel: u8,
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedProtocol {
    pub kind: String,
    pub label: String,
    pub detail: String,
    pub confidence: u8,
    pub channels: Vec<u8>,
    pub suggested_names: Vec<SuggestedName>,
    pub config: DecoderConfig,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoDetectResult {
    pub channels: Vec<ChannelStats>,
    pub protocols: Vec<DetectedProtocol>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Anomaly {
    pub kind: String,
    pub source: String,
    pub channel: Option<u8>,
    pub decoder_id: Option<u32>,
    pub start: u64,
    pub end: u64,
    pub message: String,
}

/// Compute per-channel timing & edge statistics inside sample range `[start, end)`.
pub fn channel_stats(snap: &Snapshot, start: u64, end: u64) -> Vec<ChannelStats> {
    let ch_count = snap.meta.channels;
    if snap.len == 0 || ch_count == 0 {
        return vec![];
    }
    let lo = start.min(snap.len - 1);
    let hi = end.min(snap.len).max(lo + 1);
    let rate = snap.meta.samplerate.max(1) as f64;
    let mut out = Vec::with_capacity(ch_count);

    for ch in 0..ch_count {
        let mask = channel_mask(ch as u8);
        if mask == 0 {
            continue;
        }
        let initial_high = snap.get(lo) & mask != 0;
        let mut cur_high = initial_high;
        let mut pos = lo;
        let mut edges = 0u64;
        let mut rising = 0u64;
        let mut falling = 0u64;

        let mut prev_edge: Option<u64> = None;
        let mut prev_rising: Option<u64> = None;

        let (mut min_h, mut max_h, mut sum_h, mut cnt_h) = (u64::MAX, 0u64, 0u128, 0u64);
        let (mut min_l, mut max_l, mut sum_l, mut cnt_l) = (u64::MAX, 0u64, 0u128, 0u64);
        let (mut min_p, mut max_p, mut sum_p, mut cnt_p) = (u64::MAX, 0u64, 0u128, 0u64);
        let mut total_high_span = 0u128;
        let mut last_t = lo;
        let mut truncated = false;

        while let Some(e) = snap.next_change(mask, pos) {
            if e >= hi {
                break;
            }
            if edges as usize >= MAX_STATS_EDGES {
                truncated = true;
                break;
            }
            if cur_high {
                total_high_span += (e - last_t) as u128;
            }
            if let Some(pe) = prev_edge {
                let w = e - pe;
                if cur_high {
                    min_h = min_h.min(w);
                    max_h = max_h.max(w);
                    sum_h += w as u128;
                    cnt_h += 1;
                } else {
                    min_l = min_l.min(w);
                    max_l = max_l.max(w);
                    sum_l += w as u128;
                    cnt_l += 1;
                }
            }
            cur_high = !cur_high;
            edges += 1;
            if cur_high {
                rising += 1;
                if let Some(pr) = prev_rising {
                    let p = e - pr;
                    min_p = min_p.min(p);
                    max_p = max_p.max(p);
                    sum_p += p as u128;
                    cnt_p += 1;
                }
                prev_rising = Some(e);
            } else {
                falling += 1;
            }
            prev_edge = Some(e);
            last_t = e;
            pos = e;
        }
        let end_span = if truncated { last_t } else { hi };
        if !truncated && cur_high {
            total_high_span += end_span.saturating_sub(last_t) as u128;
        }

        let to_s = |v: u64| v as f64 / rate;
        let mean_h = (cnt_h > 0).then(|| (sum_h as f64 / cnt_h as f64) / rate);
        let mean_l = (cnt_l > 0).then(|| (sum_l as f64 / cnt_l as f64) / rate);
        let mean_p = (cnt_p > 0).then(|| (sum_p as f64 / cnt_p as f64) / rate);
        let freq_hz = mean_p.filter(|&p| p > 0.0).map(|p| 1.0 / p);
        let span = end_span.saturating_sub(lo).max(1);
        let duty_pct = if edges == 0 {
            Some(if initial_high { 100.0 } else { 0.0 })
        } else {
            Some((total_high_span as f64 / span as f64) * 100.0)
        };

        let activity_kind = if edges == 0 {
            if initial_high { "Idle High" } else { "Idle Low" }.into()
        } else if edges <= 3 {
            "Pulse".into()
        } else if cnt_p >= 3 && max_p as f64 <= min_p as f64 * 1.06 {
            // Very regular period.
            if cnt_h >= 2 && max_h as f64 > min_h as f64 * 1.15 {
                "PWM".into()
            } else {
                "Clock".into()
            }
        } else {
            "Data / Burst".into()
        };

        out.push(ChannelStats {
            channel: ch as u8,
            initial_high,
            edges,
            rising,
            falling,
            min_high_s: (cnt_h > 0).then(|| to_s(min_h)),
            mean_high_s: mean_h,
            max_high_s: (cnt_h > 0).then(|| to_s(max_h)),
            min_low_s: (cnt_l > 0).then(|| to_s(min_l)),
            mean_low_s: mean_l,
            max_low_s: (cnt_l > 0).then(|| to_s(max_l)),
            min_period_s: (cnt_p > 0).then(|| to_s(min_p)),
            mean_period_s: mean_p,
            max_period_s: (cnt_p > 0).then(|| to_s(max_p)),
            freq_hz,
            duty_pct,
            activity_kind,
            truncated,
        });
    }
    out
}

/// Collect up to `limit` edge indices for one channel starting after `start_pos`.
fn collect_edges_from(snap: &Snapshot, ch: u8, start_pos: u64, limit: usize) -> Vec<u64> {
    let mask = channel_mask(ch);
    let mut out = Vec::new();
    if snap.len == 0 || mask == 0 {
        return out;
    }
    let mut pos = start_pos.min(snap.len - 1);
    while out.len() < limit {
        let Some(e) = snap.next_change(mask, pos) else { break };
        out.push(e);
        pos = e;
    }
    out
}

/// Collect up to `limit` edge indices for one channel.
fn collect_edges(snap: &Snapshot, ch: u8, limit: usize) -> Vec<u64> {
    collect_edges_from(snap, ch, 0, limit)
}

fn fmt_freq_short(hz: f64) -> String {
    if hz >= 1e6 {
        format!("{:.2} MHz", hz / 1e6)
    } else if hz >= 1e3 {
        format!("{:.1} kHz", hz / 1e3)
    } else {
        format!("{:.0} Hz", hz)
    }
}

fn fmt_baud_short(baud: f64) -> String {
    if baud >= 1e6 && (baud / 1e6 - (baud / 1e6).round()).abs() < 0.01 {
        format!("{} Mbaud", (baud / 1e6).round() as u64)
    } else {
        format!("{} baud", baud.round() as u64)
    }
}

const STANDARD_BAUDS: &[f64] = &[
    300.0, 1200.0, 2400.0, 4800.0, 9600.0, 19200.0, 38400.0, 57600.0, 74880.0, 115200.0, 230400.0, 460800.0, 500000.0,
    921600.0, 1_000_000.0, 2_000_000.0, 3_000_000.0,
];

/// Estimate the UART baud rate on a channel using pulse-width histogram + framing verification.
pub fn detect_uart_baud(snap: &Snapshot, ch: u8, invert: bool) -> Option<f64> {
    let edges = collect_edges(snap, ch, 1500);
    detect_uart_with_edges(snap, ch, &edges, Some(invert)).map(|(cfg, _, _)| cfg.baud)
}

fn detect_uart_with_edges(
    snap: &Snapshot,
    ch: u8,
    edges: &[u64],
    force_invert: Option<bool>,
) -> Option<(UartConfig, u8, String)> {
    if let Some(res) = detect_uart_on_window(snap, ch, edges, 0, force_invert) {
        return Some(res);
    }

    // Retry on a later edge window if a leading power-on noise / oscillation burst
    // tripped the uniform-1T clock filter or obscured the true UART baud rate.
    if edges.len() >= 32 {
        let mut widths: Vec<u64> = edges.windows(2).map(|w| w[1] - w[0]).filter(|&w| w >= 2).collect();
        if widths.len() >= 16 {
            widths.sort_unstable();
            let p10 = widths[widths.len() / 10].max(2);
            let gap_thresh = p10.saturating_mul(25).max(50);

            // Candidate 1: right after the first large idle gap leaving >= 16 edges.
            let mut split_candidates: Vec<usize> = Vec::new();
            if let Some(idx) = (1..edges.len().saturating_sub(16))
                .find(|&i| edges[i] - edges[i - 1] >= gap_thresh)
            {
                split_candidates.push(idx);
            }
            // Candidate 2: right after the largest idle gap in the prefix leaving >= 16 edges.
            if let Some((idx, gap)) = (1..edges.len().saturating_sub(16))
                .map(|i| (i, edges[i] - edges[i - 1]))
                .max_by_key(|&(_, g)| g)
            {
                if gap >= gap_thresh && !split_candidates.contains(&idx) {
                    split_candidates.push(idx);
                }
            }
            for idx in split_candidates {
                let min_start = edges[idx].saturating_sub(1);
                if let Some(res) = detect_uart_on_window(snap, ch, &edges[idx..], min_start, force_invert) {
                    return Some(res);
                }
            }
        }
    }

    // If the initial edge buffer was truncated by MAX_DETECT_EDGES (e.g. long leading noise),
    // also probe a later slice of edges starting after the initial window.
    if edges.len() >= MAX_DETECT_EDGES {
        let last_e = *edges.last().unwrap();
        let later = collect_edges_from(snap, ch, last_e, MAX_DETECT_EDGES);
        if later.len() >= 16 {
            if let Some(res) = detect_uart_on_window(snap, ch, &later, last_e, force_invert) {
                return Some(res);
            }
        }
    }

    None
}

fn detect_uart_on_window(
    snap: &Snapshot,
    ch: u8,
    edges: &[u64],
    min_start: u64,
    force_invert: Option<bool>,
) -> Option<(UartConfig, u8, String)> {
    if edges.len() < 8 {
        return None;
    }
    let rate = snap.meta.samplerate as f64;
    let mut widths: Vec<u64> = edges.windows(2).map(|w| w[1] - w[0]).filter(|&w| w >= 2).collect();
    if widths.len() < 6 {
        return None;
    }
    widths.sort_unstable();
    // Ignore isolated 1-2 sample glitches if the 10th percentile is much larger.
    let p10 = widths[widths.len() / 10];
    let min_w = *widths.iter().find(|&&w| w * 2 >= p10).unwrap_or(&widths[0]);
    if min_w < 2 {
        return None;
    }
    // Reject bursty or continuous square-wave clocks (e.g. SPI SCK) where nearly every
    // non-gap pulse is a single bit width (1T), which otherwise decodes as repeated 0x55 ('U').
    let in_burst: Vec<u64> = widths.iter().copied().filter(|&w| w <= min_w.saturating_mul(3)).collect();
    if in_burst.len() >= 14 {
        let med_w = in_burst[in_burst.len() / 2];
        let tol = (med_w / 4).max(2);
        let uniform_1t = in_burst.iter().filter(|&&w| w.abs_diff(med_w) <= tol).count();
        if uniform_1t * 100 >= in_burst.len() * 92 {
            return None;
        }
    }
    let est1 = rate / min_w as f64;
    let est2 = rate / p10 as f64;

    let mut candidates: Vec<(f64, bool)> = Vec::new();
    let mut push_cand = |b: f64, std_baud: bool| {
        if b < 150.0 || b > rate / 2.5 {
            return;
        }
        if !candidates.iter().any(|&(x, _)| (x - b).abs() / b < 0.015) {
            candidates.push((b, std_baud));
        }
    };

    for &sb in STANDARD_BAUDS {
        let r1 = (sb - est1).abs() / sb;
        let r2 = (sb - est2).abs() / sb;
        let r3 = (sb - est1 * 2.0).abs() / sb;
        if r1 < 0.15 || r2 < 0.15 || r3 < 0.08 {
            push_cand(sb, true);
        }
    }
    // Also add exact measured baud as fallback for custom rates (e.g. 100000 baud in tests).
    push_cand(est1.round(), false);

    // Determine likely idle level from long inter-frame gaps (more reliable than sample 0
    // when a capture starts mid-byte or after a power-on transient).
    let long_thresh = min_w.saturating_mul(4);
    let mut idle_hi_gaps = 0u128;
    let mut idle_lo_gaps = 0u128;
    for pair in edges.windows(2) {
        let gap = pair[1] - pair[0];
        if gap >= long_thresh {
            if (snap.get(pair[0]) >> ch) & 1 == 1 {
                idle_hi_gaps += gap as u128;
            } else {
                idle_lo_gaps += gap as u128;
            }
        }
    }
    let likely_idle_high = if idle_hi_gaps + idle_lo_gaps > 0 {
        idle_hi_gaps >= idle_lo_gaps
    } else {
        (snap.get(min_start.min(snap.len - 1)) >> ch) & 1 == 1
    };

    let invert_list: Vec<bool> = match force_invert {
        Some(inv) => vec![inv],
        None => {
            if likely_idle_high { vec![false, true] } else { vec![true, false] }
        }
    };

    const FRAMINGS: &[(u8, Parity, &str)] = &[
        (8, Parity::None, "8N1"),
        (8, Parity::Even, "8E1"),
        (8, Parity::Odd, "8O1"),
        (7, Parity::Even, "7E1"),
        (7, Parity::Odd, "7O1"),
    ];

    let mut best: Option<(i64, UartConfig, u8, String)> = None;
    for invert in invert_list {
        for &(baud, is_std) in &candidates {
            let mut perfect_8n1 = false;
            for &(data_bits, parity, framing_str) in FRAMINGS {
                if perfect_8n1 {
                    break;
                }
                let cfg = UartConfig {
                    channel: ch,
                    baud,
                    data_bits,
                    parity,
                    stop_bits: 1.0,
                    invert,
                    format: Format::Hex,
                    ..Default::default()
                };
                let cancel = AtomicBool::new(false);
                let mut seen_total = 0usize;
                let mut frames = 0usize;
                let mut errors = 0usize;
                let mut leading_errors = 0usize;
                let mut printable = 0usize;
                let mut distinct = HashSet::new();
                let mut byte_counts = [0usize; 256];
                let mut preview_bytes = Vec::new();

                uart::decode(&cfg, snap, &cancel, &mut |a| {
                    if a.row == 0 {
                        seen_total += 1;
                        if seen_total >= 8000 {
                            cancel.store(true, Ordering::Relaxed);
                            return;
                        }
                        if a.start < min_start {
                            return;
                        }
                        frames += 1;
                        if a.class == class::WARN {
                            errors += 1;
                            if frames <= 3 {
                                leading_errors += 1;
                            }
                        } else if let Some(hex) = a.text.strip_prefix("0x") {
                            if let Ok(b) = u8::from_str_radix(hex, 16) {
                                distinct.insert(b);
                                byte_counts[b as usize] += 1;
                                if matches!(b, 0x20..=0x7E | b'\r' | b'\n' | b'\t') {
                                    printable += 1;
                                }
                                if preview_bytes.len() < 28 {
                                    preview_bytes.push(b);
                                }
                            }
                        }
                        if frames >= 200 {
                            cancel.store(true, Ordering::Relaxed);
                        }
                    }
                });

                if frames < 2 {
                    continue;
                }
                let ok_frames = frames - errors;
                let err_ratio = errors as f64 / frames as f64;
                if err_ratio > 0.12 || ok_frames < 2 {
                    continue;
                }
                // Tighten non-standard baud acceptance so tiny bursts (e.g. JTAG TMS with 10 edges / 3 frames)
                // don't falsely decode at an arbitrary measured baud rate.
                if !is_std && (ok_frames < 6 || distinct.len() < 3 || edges.len() < 20) {
                    continue;
                }
                // Reject constant periodic signals (like clocks/PWM) producing only 1 repeated byte value,
                // or bursty clocks producing mostly alternating 0x55 ('U') / 0xAA bytes.
                if distinct.len() <= 1 && frames >= 6 {
                    continue;
                }
                let alt_frames = byte_counts[0x55] + byte_counts[0xAA];
                if ok_frames >= 6 && alt_frames * 100 >= ok_frames * 75 {
                    continue;
                }

                let steady_errors = errors - leading_errors;
                let steady_err_rate = steady_errors as f64 / frames.max(1) as f64;
                let ascii_ratio = printable as f64 / ok_frames.max(1) as f64;
                let use_ascii = ascii_ratio >= 0.75;

                let mut score = (ok_frames.min(100) as i64) * 5
                    - (leading_errors as i64) * 10
                    - (steady_errors as i64) * 80
                    - (steady_err_rate * 400.0) as i64;
                if is_std {
                    score += 100;
                }
                score += (ascii_ratio * 220.0) as i64;
                if use_ascii {
                    score += 140;
                }
                if distinct.len() >= 4 {
                    score += 40;
                }
                if invert != likely_idle_high {
                    score += 70;
                }
                if !invert {
                    score += 30;
                }
                if data_bits == 8 && parity == Parity::None {
                    score += 25;
                }

                let conf = (70
                    + if is_std { 12 } else { 0 }
                    + if steady_errors == 0 { 10 } else { 0 }
                    + if use_ascii { 7 } else { 0 })
                .min(99) as u8;
                let mut final_cfg = cfg;
                final_cfg.format = if use_ascii { Format::Ascii } else { Format::Hex };
                let detail = if use_ascii {
                    let s: String = preview_bytes
                        .iter()
                        .take_while(|&&b| b != b'\r' && b != b'\n')
                        .filter(|&&b| (0x20..=0x7E).contains(&b))
                        .map(|&b| b as char)
                        .collect();
                    if s.is_empty() {
                        format!("{ok_frames} frames · {framing_str}")
                    } else {
                        format!("{ok_frames} frames · {framing_str} · \"{s}\"")
                    }
                } else {
                    format!("{ok_frames} frames · {framing_str}")
                };

                if best.as_ref().map_or(true, |b| score > b.0) {
                    best = Some((score, final_cfg, conf, detail));
                }
                if data_bits == 8
                    && parity == Parity::None
                    && is_std
                    && !invert
                    && errors == 0
                    && ok_frames >= 20
                    && ascii_ratio >= 0.90
                {
                    perfect_8n1 = true;
                }
            }
        }
    }
    best.map(|(_, cfg, conf, detail)| (cfg, conf, detail))
}

fn detect_i2c(snap: &Snapshot, active: &[u8], edge_map: &[Vec<u64>], claimed: &mut [bool]) -> Vec<DetectedProtocol> {
    let mut found = Vec::new();
    let rate = snap.meta.samplerate as f64;
    let mut candidates: Vec<(i64, u8, u8, DetectedProtocol)> = Vec::new();

    for &scl in active {
        if edge_map[scl as usize].len() < 18 {
            continue;
        }
        // I2C SCL idles high (either starts high or ends high).
        let scl_start_hi = (snap.get(0) >> scl) & 1 == 1;
        let scl_end_hi = (snap.get(snap.len - 1) >> scl) & 1 == 1;
        if !scl_start_hi && !scl_end_hi {
            continue;
        }
        let scl_m = channel_mask(scl);

        for &sda in active {
            if sda == scl || edge_map[sda as usize].len() < 4 {
                continue;
            }
            let sda_start_hi = (snap.get(0) >> sda) & 1 == 1;
            let sda_end_hi = (snap.get(snap.len - 1) >> sda) & 1 == 1;
            if !sda_start_hi && !sda_end_hi {
                continue;
            }
            let sda_m = channel_mask(sda);
            let mask = scl_m | sda_m;

            // Physical I2C integrity check over the first ~4000 combined edges:
            // 1) SDA must not toggle while SCL is high mid-byte (bits != 0).
            // 2) Almost all SCL rising edges must belong to framed 9-bit I2C bytes.
            let mut prev = snap.get(0);
            let mut pos = 0u64;
            let mut in_frame = false;
            let mut bits = 0u32;
            let mut frame_clocks = 0usize;
            let mut empty_frames = 0usize;
            let mut scl_rising_total = 0usize;
            let mut scl_rising_in_frame = 0usize;
            let mut mid_byte_breaks = 0usize;
            let mut clean_stops = 0usize;
            let mut checked_edges = 0usize;

            while let Some(e) = snap.next_change(mask, pos) {
                checked_edges += 1;
                if checked_edges > 4000 {
                    break;
                }
                let v = snap.get(e);
                let (scl0, scl1) = (prev & scl_m != 0, v & scl_m != 0);
                let (sda0, sda1) = (prev & sda_m != 0, v & sda_m != 0);
                prev = v;
                pos = e;

                if scl0 && scl1 && sda0 != sda1 {
                    // Valid Sr / P transitions happen right after the 9th clock (bits == 0)
                    // plus the setup rising edge of SCL (bits == 1). Anything in 2..=8 is mid-byte.
                    if !sda1 {
                        if in_frame {
                            if frame_clocks == 0 {
                                empty_frames += 1;
                            } else if bits > 1 {
                                mid_byte_breaks += 1;
                            }
                        }
                        in_frame = true;
                        bits = 0;
                        frame_clocks = 0;
                    } else {
                        if in_frame {
                            if frame_clocks < 9 {
                                empty_frames += 1;
                            } else if bits <= 1 {
                                clean_stops += 1;
                            } else {
                                mid_byte_breaks += 1;
                            }
                        }
                        in_frame = false;
                        bits = 0;
                        frame_clocks = 0;
                    }
                    continue;
                }
                if !scl0 && scl1 {
                    scl_rising_total += 1;
                    if in_frame {
                        scl_rising_in_frame += 1;
                        frame_clocks += 1;
                        bits = (bits + 1) % 9;
                    }
                }
            }

            // Require strict I2C framing discipline: virtually zero mid-byte SDA-while-SCL-high violations,
            // >= 85% of SCL rising edges inside valid frames, at least one clean byte-aligned Stop
            // that actually clocked >= 1 full byte (>= 9 SCL rises), and not dominated by empty S->P pulses.
            if clean_stops == 0
                || scl_rising_in_frame < 9
                || empty_frames > clean_stops
                || mid_byte_breaks * 20 > clean_stops
                || scl_rising_in_frame * 100 < scl_rising_total * 85
            {
                continue;
            }

            let cfg = I2cConfig { scl, sda, format: Format::Hex };
            let cancel = AtomicBool::new(false);
            let mut starts = 0usize;
            let mut stops = 0usize;
            let mut addrs = Vec::new();
            let mut data_bytes = 0usize;
            let mut acks = 0usize;
            let mut nacks = 0usize;
            let mut total_anns = 0usize;

            i2c::decode(&cfg, snap, &cancel, &mut |a| {
                total_anns += 1;
                if a.row == 1 {
                    match a.text.as_str() {
                        "S" | "Sr" => starts += 1,
                        "P" => stops += 1,
                        "ACK" => acks += 1,
                        "NACK" => nacks += 1,
                        _ => {}
                    }
                } else if a.class == class::ADDRESS {
                    if !addrs.contains(&a.text) && addrs.len() < 4 {
                        addrs.push(a.text.clone());
                    }
                } else {
                    data_bytes += 1;
                }
                if total_anns >= 600 {
                    cancel.store(true, Ordering::Relaxed);
                }
            });

            if starts == 0 || stops == 0 || addrs.is_empty() || acks == 0 {
                continue;
            }
            let bytes = addrs.len() + data_bytes;

            // Estimate SCL frequency from median short period on SCL.
            let mut scl_widths: Vec<u64> = edge_map[scl as usize].windows(2).map(|w| w[1] - w[0]).collect();
            scl_widths.sort_unstable();
            let half = scl_widths[scl_widths.len() / 4].max(1);
            let hz = rate / (2.0 * half as f64);

            let score = (acks as i64) * 30 + (stops as i64) * 25 + (bytes as i64) * 15 - (nacks as i64) * 5;
            let conf = (84 + (acks.min(10) as u8) + if mid_byte_breaks == 0 { 5 } else { 0 }).min(99);
            let addr_list = addrs
                .iter()
                .map(|s| s.split_whitespace().last().unwrap_or(s))
                .collect::<HashSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .join(", ");
            candidates.push((
                score,
                scl,
                sda,
                DetectedProtocol {
                    kind: "i2c".into(),
                    label: format!("I²C · {}", fmt_freq_short(hz)),
                    detail: format!("SCL D{scl}, SDA D{sda} · addr {addr_list}"),
                    confidence: conf,
                    channels: vec![scl, sda],
                    suggested_names: vec![
                        SuggestedName { channel: scl, name: "SCL".into() },
                        SuggestedName { channel: sda, name: "SDA".into() },
                    ],
                    config: DecoderConfig::I2c(cfg),
                },
            ));
        }
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, scl, sda, proto) in candidates {
        if claimed[scl as usize] || claimed[sda as usize] {
            continue;
        }
        claimed[scl as usize] = true;
        claimed[sda as usize] = true;
        found.push(proto);
    }
    found
}

fn detect_i2s(
    snap: &Snapshot,
    stats: &[ChannelStats],
    active: &[u8],
    edge_map: &[Vec<u64>],
    claimed: &mut [bool],
) -> Vec<DetectedProtocol> {
    let mut found = Vec::new();
    let rem: Vec<u8> = active.iter().copied().filter(|&c| !claimed[c as usize]).collect();
    if rem.len() < 3 {
        return found;
    }
    let rate = snap.meta.samplerate as f64;
    let mut best_matches: Vec<(i64, Vec<u8>, DetectedProtocol)> = Vec::new();

    for &sck in &rem {
        let sck_edges = &edge_map[sck as usize];
        if sck_edges.len() < 32 {
            continue;
        }
        let mut sck_periods: Vec<u64> = sck_edges.windows(3).map(|w| w[2] - w[0]).collect();
        let sck_halfs: Vec<u64> = sck_edges.windows(2).map(|w| w[1] - w[0]).collect();
        if sck_periods.len() < 16 || sck_halfs.len() < 31 {
            continue;
        }
        sck_periods.sort_unstable();
        let med_p = sck_periods[sck_periods.len() / 2].max(2);
        let p_tol = (med_p / 5).max(2);
        let regular_p = sck_periods.iter().filter(|&&p| p.abs_diff(med_p) <= p_tol).count();
        if regular_p * 100 < sck_periods.len() * 85 {
            continue;
        }
        // I2S SCK is continuous (not bursty SPI with long idle gaps) and roughly symmetric.
        let gaps = sck_halfs.iter().filter(|&&w| w > med_p.saturating_mul(2)).count();
        if gaps * 50 > sck_halfs.len() {
            continue;
        }
        let sym_w = sck_halfs.iter().filter(|&&w| w * 4 >= med_p && w * 4 <= med_p * 3).count();
        if sym_w * 100 < sck_halfs.len() * 80 {
            continue;
        }

        let sck_first = sck_edges[0];
        let sck_last = *sck_edges.last().unwrap();
        let edge_tol = (med_p / 4).max(2);

        for &ws in &rem {
            if ws == sck {
                continue;
            }
            let ws_edges = &edge_map[ws as usize];
            if ws_edges.len() < 3 {
                continue;
            }
            let mut ws_periods: Vec<u64> = ws_edges.windows(3).map(|w| w[2] - w[0]).collect();
            let ws_halfs: Vec<u64> = ws_edges.windows(2).map(|w| w[1] - w[0]).collect();
            if ws_periods.is_empty() || ws_halfs.len() < 2 {
                continue;
            }
            ws_periods.sort_unstable();
            let ws_med_p = ws_periods[ws_periods.len() / 2].max(2);
            let ws_p_tol = (ws_med_p / 10).max(2);
            let ws_reg = ws_periods.iter().filter(|&&p| p.abs_diff(ws_med_p) <= ws_p_tol).count();
            if ws_reg * 100 < ws_periods.len() * 85 {
                continue;
            }
            // WS must have ~50% duty cycle (equal Left and Right half-frames).
            let ws_half_exp = ws_med_p / 2;
            let ws_h_tol = (ws_half_exp / 8).max(2);
            let ws_sym = ws_halfs.iter().filter(|&&h| h.abs_diff(ws_half_exp) <= ws_h_tol).count();
            if ws_sym * 100 < ws_halfs.len() * 80 {
                continue;
            }

            // WS full period must be a standard stereo I2S multiple of SCK period: 2 * {8, 12, 16, 24, 32}.
            let ratio = ws_med_p as f64 / med_p as f64;
            let Some(&mult) = [16u64, 24, 32, 48, 64]
                .iter()
                .find(|&&m| (ratio - m as f64).abs() <= (m as f64 * 0.04).max(0.5))
            else {
                continue;
            };

            // Verify WS edges within SCK's sampled span align to SCK edges and each WS half-period
            // spans ~mult/2 SCK cycles (= mult SCK edges).
            let ws_in_range: Vec<u64> = ws_edges
                .iter()
                .copied()
                .filter(|&e| e >= sck_first.saturating_sub(edge_tol) && e <= sck_last + edge_tol)
                .collect();
            if ws_in_range.len() < 2 {
                continue;
            }
            let mut ws_aligned = 0usize;
            for &we in ws_in_range.iter().take(128) {
                let idx = sck_edges.partition_point(|&ce| ce < we);
                let lo = idx.saturating_sub(2);
                let hi = (idx + 2).min(sck_edges.len());
                let min_d = sck_edges[lo..hi].iter().map(|&ce| we.abs_diff(ce)).min().unwrap_or(u64::MAX);
                if min_d <= edge_tol {
                    ws_aligned += 1;
                }
            }
            let ws_checked = ws_in_range.len().min(128);
            if ws_aligned * 100 < ws_checked * 80 {
                continue;
            }
            // Count actual SCK edges inside each WS half-period covered by sck_edges.
            let mut slot_ok = 0usize;
            let mut slot_total = 0usize;
            for pair in ws_in_range.windows(2).take(64) {
                if pair[0] >= sck_first && pair[1] <= sck_last {
                    let i0 = sck_edges.partition_point(|&ce| ce < pair[0]);
                    let i1 = sck_edges.partition_point(|&ce| ce < pair[1]);
                    let count = i1.saturating_sub(i0) as u64;
                    slot_total += 1;
                    if count.abs_diff(mult) <= 4 {
                        slot_ok += 1;
                    }
                }
            }
            if slot_total >= 1 && slot_ok * 100 < slot_total * 80 {
                continue;
            }

            // Look for SD channel(s) aligned with SCK.
            for &sd in &rem {
                if sd == sck || sd == ws {
                    continue;
                }
                if stats[sd as usize].activity_kind == "Clock" {
                    continue;
                }
                let sd_edges = &edge_map[sd as usize];
                let sd_in_range: Vec<u64> = sd_edges
                    .iter()
                    .copied()
                    .filter(|&e| e >= sck_first.saturating_sub(edge_tol) && e <= sck_last + edge_tol)
                    .collect();
                if sd_in_range.len() < 4 || sd_in_range.len() > sck_edges.len() {
                    continue;
                }
                let mut sd_aligned = 0usize;
                let sd_checked = sd_in_range.len().min(256);
                for &de in sd_in_range.iter().take(sd_checked) {
                    let idx = sck_edges.partition_point(|&ce| ce < de);
                    let lo = idx.saturating_sub(2);
                    let hi = (idx + 2).min(sck_edges.len());
                    let min_d = sck_edges[lo..hi].iter().map(|&ce| de.abs_diff(ce)).min().unwrap_or(u64::MAX);
                    if min_d <= edge_tol {
                        sd_aligned += 1;
                    }
                }
                if sd_aligned * 100 < sd_checked * 75 {
                    continue;
                }

                // Confirm with i2s::decode using bits=0 (auto slot width).
                let cfg = I2sConfig {
                    sck,
                    ws,
                    sd,
                    bits: 0,
                    variant: I2sVariant::Philips,
                    signed: true,
                    ws_high_right: true,
                    format: Format::Hex,
                };
                let cancel = AtomicBool::new(false);
                let mut left = 0usize;
                let mut right = 0usize;
                i2s::decode(&cfg, snap, &cancel, &mut |a| {
                    if a.row == 0 {
                        left += 1;
                    } else if a.row == 1 {
                        right += 1;
                    }
                    if left + right >= 64 {
                        cancel.store(true, Ordering::Relaxed);
                    }
                });
                let words = left + right;
                if words < 2 || left == 0 || right == 0 {
                    continue;
                }

                let slot_bits = mult / 2;
                let ws_hz = rate / ws_med_p as f64;
                let chs = vec![sck, ws, sd];
                let names = vec![
                    SuggestedName { channel: sck, name: "SCK".into() },
                    SuggestedName { channel: ws, name: "WS".into() },
                    SuggestedName { channel: sd, name: "SD".into() },
                ];
                let score = (words as i64) * 30 + (sd_aligned as i64) * 5 + (ws_aligned as i64) * 10;
                best_matches.push((
                    score,
                    chs.clone(),
                    DetectedProtocol {
                        kind: "i2s".into(),
                        label: format!("I²S · {slot_bits}-bit · {}", fmt_freq_short(ws_hz)),
                        detail: format!("{words} words · SCK D{sck}, WS D{ws}, SD D{sd}"),
                        confidence: 95,
                        channels: chs,
                        suggested_names: names,
                        config: DecoderConfig::I2s(cfg),
                    },
                ));
            }
        }
    }

    best_matches.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, chs, proto) in best_matches {
        if chs.iter().any(|&c| claimed[c as usize]) {
            continue;
        }
        for c in chs {
            claimed[c as usize] = true;
        }
        found.push(proto);
    }
    found
}

/// Check whether `clk_edges` looks like a regular (continuous or bursty) digital clock
/// with symmetric duty cycle (25%..75%). Returns `(med_period, p_tol, burst_windows)`.
fn analyze_clock_signal(clk_edges: &[u64]) -> Option<(u64, u64, Vec<(u64, u64)>, Vec<&[u64]>)> {
    if clk_edges.len() < 16 {
        return None;
    }
    let mut widths: Vec<u64> = clk_edges.windows(2).map(|w| w[1] - w[0]).collect();
    widths.sort_unstable();
    let half = widths[widths.len() / 4].max(1);
    let gap_thresh = half.saturating_mul(3).max(half + 2);

    let mut bursts: Vec<&[u64]> = Vec::new();
    let mut b_start = 0usize;
    for i in 1..clk_edges.len() {
        if clk_edges[i] - clk_edges[i - 1] > gap_thresh {
            bursts.push(&clk_edges[b_start..i]);
            b_start = i;
        }
    }
    bursts.push(&clk_edges[b_start..]);

    let mut periods: Vec<u64> = Vec::new();
    let mut in_burst_widths: Vec<u64> = Vec::new();
    for b in &bursts {
        for w in b.windows(2) {
            in_burst_widths.push(w[1] - w[0]);
        }
        for w in b.windows(3) {
            periods.push(w[2] - w[0]);
        }
    }
    if periods.len() < 7 || in_burst_widths.len() < 15 {
        return None;
    }
    periods.sort_unstable();
    let med_p = periods[periods.len() / 2].max(2);
    let p_tol = (med_p / 5).max(2);
    let regular_p = periods.iter().filter(|&&p| p.abs_diff(med_p) <= p_tol).count();
    if regular_p * 100 < periods.len() * 85 {
        return None;
    }
    let sym_w = in_burst_widths.iter().filter(|&&w| w * 4 >= med_p && w * 4 <= med_p * 3).count();
    if sym_w * 100 < in_burst_widths.len() * 80 {
        return None;
    }
    let burst_windows: Vec<(u64, u64)> = bursts
        .iter()
        .filter(|b| b.len() >= 2)
        .map(|b| (*b.first().unwrap(), *b.last().unwrap()))
        .collect();
    if burst_windows.is_empty() {
        return None;
    }
    Some((med_p, p_tol, burst_windows, bursts))
}

/// Returns true if another unclaimed channel is a twin/echo clock running at the same rate
/// and burst windows as `clk` (e.g. JTAG TCK + RTCK).
fn has_twin_clock_channel(
    clk: u8,
    clk_edges: &[u64],
    med_p: u64,
    p_tol: u64,
    burst_windows: &[(u64, u64)],
    candidates: &[u8],
    edge_map: &[Vec<u64>],
) -> bool {
    let clk_last = *clk_edges.last().unwrap();
    let has_gaps = burst_windows.len() > 1;
    candidates.iter().any(|&och| {
        if och == clk {
            return false;
        }
        let oe = &edge_map[och as usize];
        let o_in: Vec<u64> = oe.iter().copied().filter(|&e| e <= clk_last + med_p).collect();
        if o_in.len() * 100 < clk_edges.len() * 80 || o_in.len() * 100 > clk_edges.len() * 125 {
            return false;
        }
        if has_gaps {
            let mut inside = 0usize;
            let mut wi = 0usize;
            for &e in &o_in {
                while wi < burst_windows.len() && burst_windows[wi].1 + med_p < e {
                    wi += 1;
                }
                if wi < burst_windows.len()
                    && e + med_p >= burst_windows[wi].0
                    && e <= burst_windows[wi].1 + med_p
                {
                    inside += 1;
                }
            }
            inside * 100 >= o_in.len() * 80
        } else {
            let mut op: Vec<u64> = o_in.windows(3).map(|w| w[2] - w[0]).collect();
            if op.len() < 7 {
                return false;
            }
            op.sort_unstable();
            let o_med = op[op.len() / 2];
            o_med.abs_diff(med_p) <= p_tol
        }
    })
}

/// Returns true if `ch` is a synchronous data/control line phase-locked to an unclaimed
/// clock channel on the same capture (such as JTAG TMS/TDI/TDO locked to TCK),
/// so it must not be misclassified as asynchronous UART.
fn is_clock_locked_sync_line(
    snap: &Snapshot,
    ch: u8,
    unclaimed: &[u8],
    edge_map: &[Vec<u64>],
) -> bool {
    let de = &edge_map[ch as usize];
    if de.len() < 4 {
        return false;
    }
    let mut ch_widths: Vec<u64> = de.windows(2).map(|w| w[1] - w[0]).filter(|&w| w >= 1).collect();
    if ch_widths.is_empty() {
        return false;
    }
    ch_widths.sort_unstable();
    let ch_p10 = ch_widths[ch_widths.len() / 10].max(1);

    for &clk in unclaimed {
        if clk == ch {
            continue;
        }
        let clk_edges = &edge_map[clk as usize];
        let Some((med_p, _p_tol, burst_windows, _)) = analyze_clock_signal(clk_edges) else {
            continue;
        };
        // Minimum pulse width on a synchronous line is on the order of the companion clock period.
        if ch_p10 * 2 < med_p || ch_p10 > med_p.saturating_mul(6) {
            continue;
        }
        let clk_last = *clk_edges.last().unwrap();
        let in_range: Vec<u64> = de.iter().copied().filter(|&e| e <= clk_last + med_p).collect();
        if in_range.len() < 4 || in_range.len() > clk_edges.len() * 3 / 4 + 4 {
            continue;
        }
        if burst_windows.len() > 1 {
            let mut d_in = 0usize;
            let mut wi = 0usize;
            for &e in &in_range {
                while wi < burst_windows.len() && burst_windows[wi].1 + med_p < e {
                    wi += 1;
                }
                if wi < burst_windows.len()
                    && e + med_p >= burst_windows[wi].0
                    && e <= burst_windows[wi].1 + med_p
                {
                    d_in += 1;
                }
            }
            if d_in * 100 < in_range.len() * 85 {
                continue;
            }
        }
        let clk_m = channel_mask(clk);
        let edge_tol = (med_p / 4).max(2);
        let mut near_rising = 0usize;
        let mut near_falling = 0usize;
        let mut unaligned = 0usize;
        let checked = in_range.len().min(200);
        for &e in in_range.iter().take(checked) {
            let idx = clk_edges.partition_point(|&ce| ce < e);
            let lo = idx.saturating_sub(2);
            let hi = (idx + 2).min(clk_edges.len());
            let mut d_rise = u64::MAX;
            let mut d_fall = u64::MAX;
            for &ce in &clk_edges[lo..hi] {
                let dist = e.abs_diff(ce);
                if (snap.get(ce) & clk_m) != 0 {
                    d_rise = d_rise.min(dist);
                } else {
                    d_fall = d_fall.min(dist);
                }
            }
            if d_rise <= edge_tol && d_rise < d_fall {
                near_rising += 1;
            } else if d_fall <= edge_tol && d_fall < d_rise {
                near_falling += 1;
            } else {
                unaligned += 1;
            }
        }
        let total = near_rising + near_falling + unaligned;
        if total < 4 {
            continue;
        }
        let (dom, other) = if near_rising >= near_falling {
            (near_rising, near_falling)
        } else {
            (near_falling, near_rising)
        };
        if dom * 100 >= total * 75 && dom >= other * 2 {
            return true;
        }
    }
    false
}

fn detect_spi(
    snap: &Snapshot,
    stats: &[ChannelStats],
    active: &[u8],
    edge_map: &[Vec<u64>],
    claimed: &mut [bool],
) -> Vec<DetectedProtocol> {
    let mut found = Vec::new();
    let rate = snap.meta.samplerate as f64;

    // Look for candidate CS channels (active low or active high) that cleanly bracket a clock channel's bursts.
    let unclaimed: Vec<u8> = active.iter().copied().filter(|&c| !claimed[c as usize]).collect();
    if unclaimed.len() < 2 {
        return found;
    }

    let mut best_matches: Vec<(i64, Vec<u8>, DetectedProtocol)> = Vec::new();

    for &cs in &unclaimed {
        let cs_edges = &edge_map[cs as usize];
        if cs_edges.len() < 2 || cs_edges.len() > 2000 {
            continue;
        }
        let cs_m = channel_mask(cs);
        let cs_truncated = cs_edges.len() >= MAX_DETECT_EDGES;

        // Test both CS polarities (never derive CS polarity solely from snap.get(0),
        // because captures can start mid-transaction with CS# already asserted low).
        for cs_active_low in [true, false] {
            let is_cs_active = |sample: u64| ((snap.get(sample) >> cs) & 1 == 1) != cs_active_low;

            // Build CS-active intervals: (start, end, is_complete).
            let mut windows: Vec<(u64, u64, bool)> = Vec::new();
            let mut win_start: Option<(u64, bool)> = if is_cs_active(0) { Some((0, false)) } else { None };
            for &e in cs_edges {
                if is_cs_active(e) {
                    win_start = Some((e, true));
                } else if let Some((s0, started_inside)) = win_start.take() {
                    if e > s0 {
                        windows.push((s0, e, started_inside));
                    }
                }
            }
            if let Some((s0, _)) = win_start {
                if !cs_truncated && snap.len > s0 + 1 {
                    windows.push((s0, snap.len - 1, false));
                }
            }
            if windows.is_empty() {
                continue;
            }
            let last_win_end = windows.last().unwrap().1;

            // Check each other unclaimed channel as potential CLK.
            for &clk in &unclaimed {
                if clk == cs {
                    continue;
                }
                let clk_edges = &edge_map[clk as usize];
                let Some((med_p, p_tol, clk_burst_windows, _)) = analyze_clock_signal(clk_edges) else {
                    continue;
                };
                // Reject twin/echo clock pairs (e.g. JTAG TCK + RTCK).
                if has_twin_clock_channel(clk, clk_edges, med_p, p_tol, &clk_burst_windows, &unclaimed, edge_map) {
                    continue;
                }
                let clk_m = channel_mask(clk);
                let clk_last = *clk_edges.last().unwrap();

                // Estimate CLK half-period early so boundary tolerance handles quantization.
                let half = (med_p / 2).max(1);
                let hz = rate / med_p as f64;

                // Count how many CLK edges lie inside CS-active windows vs outside.
                let mut inside = 0usize;
                let mut outside = 0usize;
                let mut per_win = vec![0usize; windows.len()];
                let mut wi = 0usize;
                for &e in clk_edges {
                    while wi < windows.len() && windows[wi].1 < e {
                        wi += 1;
                    }
                    if wi < windows.len() && e >= windows[wi].0 && e <= windows[wi].1 {
                        inside += 1;
                        per_win[wi] += 1;
                    } else if cs_truncated && e > last_win_end {
                        if is_cs_active(e) {
                            inside += 1;
                        } else {
                            outside += 1;
                        }
                    } else {
                        outside += 1;
                    }
                }
                if inside < 16 || outside * 20 > inside {
                    continue; // CLK must toggle almost exclusively during CS active
                }

                // Require at least one complete CS-active window (where CS both asserts and deasserts)
                // containing >= 16 CLK edges; this rejects reset lines (TRST/RST) that stay high
                // forever in a single unclosed trailing window after a boot pulse.
                let complete_active_wins: Vec<usize> = per_win
                    .iter()
                    .enumerate()
                    .filter(|&(i, &n)| n >= 16 && windows[i].2)
                    .map(|(_, &n)| n)
                    .collect();
                if complete_active_wins.is_empty() {
                    continue;
                }
                let mult16 = complete_active_wins.iter().filter(|&&n| n % 16 == 0).count();
                if mult16 * 2 < complete_active_wins.len() {
                    continue;
                }

                // CPOL = clock idle level while CS is INACTIVE (majority vote across CS-inactive gaps,
                // NOT snap.get(0) which can be mid-transaction or trigger-high).
                let mut cpol_hi = 0usize;
                let mut cpol_lo = 0usize;
                let mut vote_cpol = |s: u64| {
                    if s < snap.len && !is_cs_active(s) {
                        if (snap.get(s) >> clk) & 1 == 1 {
                            cpol_hi += 1;
                        } else {
                            cpol_lo += 1;
                        }
                    }
                };
                if windows[0].0 > 1 {
                    vote_cpol(windows[0].0 / 2);
                }
                for pair in windows.windows(2) {
                    if pair[1].0 > pair[0].1 + 1 {
                        vote_cpol(pair[0].1 + (pair[1].0 - pair[0].1) / 2);
                    }
                }
                if snap.len > last_win_end + 2 {
                    vote_cpol(last_win_end + (snap.len - 1 - last_win_end) / 2);
                }
                let cpol = if cpol_hi + cpol_lo > 0 {
                    u8::from(cpol_hi > cpol_lo)
                } else {
                    ((snap.get(0) >> clk) & 1) as u8
                };

                // Find MOSI / MISO channels: unclaimed non-Clock channels whose edges happen inside
                // CS-active windows and near local CLK edges (using the summary tree so late-starting
                // channels past MAX_DETECT_EDGES on CLK are still recovered).
                let cs_edge_tol = half.saturating_mul(2).max(4);
                let clk_near_tol = half.saturating_mul(6).max(16);
                let mut data_chs: Vec<u8> = Vec::new();
                for &dch in &unclaimed {
                    if dch == cs || dch == clk {
                        continue;
                    }
                    if stats[dch as usize].activity_kind == "Clock" {
                        continue;
                    }
                    let de = &edge_map[dch as usize];
                    if de.is_empty() {
                        continue;
                    }
                    // Reject another clock-rate channel as SPI data (SPI data changes <= 1x per CLK cycle).
                    let in_clk_span = de.iter().filter(|&&e| e <= clk_last + med_p).count();
                    if in_clk_span > clk_edges.len() * 3 / 4 + 4 {
                        continue;
                    }
                    let mut d_in = 0usize;
                    let mut d_out = 0usize;
                    let mut wj = 0usize;
                    for &e in de {
                        while wj < windows.len() && windows[wj].1 + cs_edge_tol < e {
                            wj += 1;
                        }
                        let in_win = if wj < windows.len()
                            && e + cs_edge_tol >= windows[wj].0
                            && e <= windows[wj].1 + cs_edge_tol
                        {
                            true
                        } else if cs_truncated && e > last_win_end {
                            is_cs_active(e)
                                || snap.prev_change(cs_m, e).is_some_and(|p| e - p <= cs_edge_tol)
                                || snap.next_change(cs_m, e).is_some_and(|n| n - e <= cs_edge_tol)
                        } else {
                            false
                        };
                        if in_win {
                            d_in += 1;
                        } else {
                            d_out += 1;
                        }
                    }
                    if d_in < 2 || d_out * 10 > d_in {
                        continue;
                    }
                    // Verify data transitions occur near actual CLK edges via summary tree
                    // (works even when dch starts after CLK's 4000th edge).
                    let mut near_clk = 0usize;
                    let probe_limit = de.len().min(64);
                    for &e in de.iter().take(probe_limit) {
                        let prev_ok = snap.prev_change(clk_m, e).is_some_and(|ce| e - ce <= clk_near_tol);
                        let next_ok = snap.next_change(clk_m, e).is_some_and(|ce| ce - e <= clk_near_tol);
                        if prev_ok || next_ok {
                            near_clk += 1;
                        }
                    }
                    if near_clk >= 2 && near_clk * 2 >= probe_limit.min(d_in) {
                        data_chs.push(dch);
                    }
                }
                // Standard SPI has 1 or 2 data lines (MOSI / MISO); 3+ synchronous lines inside
                // a long active-high reset window indicates a TAP/parallel bus such as JTAG (TDI+TMS+TDO).
                if data_chs.is_empty() || data_chs.len() >= 3 {
                    continue;
                }

                // Order data channels so MOSI (drives command bytes earliest in CS-active windows)
                // precedes MISO (often responds in later bytes).
                if data_chs.len() >= 2 {
                    let probe_wins: Vec<(u64, u64)> = windows
                        .iter()
                        .enumerate()
                        .filter(|&(i, w)| w.2 && per_win[i] >= 16)
                        .map(|(_, w)| (w.0, w.1))
                        .take(32)
                        .collect();
                    let wins_to_check: Vec<(u64, u64)> = if !probe_wins.is_empty() {
                        probe_wins
                    } else {
                        windows.iter().map(|w| (w.0, w.1)).take(32).collect()
                    };
                    // Compute pairwise "earlier inside CS windows" wins for each data channel.
                    let first_in_win: Vec<Vec<Option<u64>>> = data_chs
                        .iter()
                        .map(|&dch| {
                            let dm = channel_mask(dch);
                            wins_to_check
                                .iter()
                                .map(|&(s0, s1)| {
                                    let start_q = s0.saturating_sub(1);
                                    snap.next_change(dm, start_q).filter(|&e| e <= s1)
                                })
                                .collect()
                        })
                        .collect();
                    let mut rank_scores = vec![0i64; data_chs.len()];
                    for a in 0..data_chs.len() {
                        for b in (a + 1)..data_chs.len() {
                            let mut a_earlier = 0i64;
                            let mut b_earlier = 0i64;
                            for wi_idx in 0..wins_to_check.len() {
                                match (first_in_win[a][wi_idx], first_in_win[b][wi_idx]) {
                                    (Some(ea), Some(eb)) if ea < eb => a_earlier += 1,
                                    (Some(ea), Some(eb)) if eb < ea => b_earlier += 1,
                                    (Some(_), None) => a_earlier += 1,
                                    (None, Some(_)) => b_earlier += 1,
                                    _ => {}
                                }
                            }
                            if a_earlier > b_earlier {
                                rank_scores[a] += 1;
                            } else if b_earlier > a_earlier {
                                rank_scores[b] += 1;
                            }
                        }
                    }
                    let mut indexed: Vec<(usize, u8)> = data_chs.iter().copied().enumerate().collect();
                    indexed.sort_by(|&(ia, ca), &(ib, cb)| {
                        rank_scores[ib]
                            .cmp(&rank_scores[ia])
                            .then_with(|| edge_map[ca as usize].first().cmp(&edge_map[cb as usize].first()))
                            .then_with(|| ca.cmp(&cb))
                    });
                    data_chs = indexed.into_iter().map(|(_, c)| c).collect();
                }

                // Estimate CPHA across all detected data channels: check whether data changes
                // closer to trailing or leading clock edges (handling med_p <= 4 quantization).
                let mut near_leading = 0usize;
                let mut near_trailing = 0usize;
                let cpha_tol = (half / 2 + 1).max(2);
                for &dch in &data_chs {
                    for &de in edge_map[dch as usize].iter().take(128) {
                        let prev_c = snap.prev_change(clk_m, de).map(|ce| (de - ce, ce));
                        let next_c = snap.next_change(clk_m, de).map(|ce| (ce - de, ce));
                        let nearest = match (prev_c, next_c) {
                            (Some((dp, cp)), Some((dn, cn))) => {
                                if dp <= dn { Some((dp, cp)) } else { Some((dn, cn)) }
                            }
                            (Some(p), None) => Some(p),
                            (None, Some(n)) => Some(n),
                            (None, None) => None,
                        };
                        if let Some((dist, ce)) = nearest {
                            if dist <= cpha_tol {
                                let rising = (snap.get(ce) & clk_m) != 0;
                                let is_leading = rising == (cpol == 0);
                                if is_leading {
                                    near_leading += 1;
                                } else {
                                    near_trailing += 1;
                                }
                            }
                        }
                    }
                }
                let cpha = if near_leading > near_trailing * 2 { 1u8 } else { 0u8 };

                let mosi = data_chs.first().copied();
                let miso = data_chs.get(1).copied();
                let cfg = SpiConfig {
                    clk,
                    mosi,
                    miso,
                    cs: Some(cs),
                    cs_active_low,
                    cpol,
                    cpha,
                    word_bits: 8,
                    msb_first: true,
                    format: Format::Hex,
                };

                let cancel = AtomicBool::new(false);
                let mut words = 0usize;
                spi::decode(&cfg, snap, &cancel, &mut |a| {
                    if a.row == 0 {
                        words += 1;
                        if words >= 400 {
                            cancel.store(true, Ordering::Relaxed);
                        }
                    }
                });
                if words == 0 {
                    continue;
                }

                let mut chs = vec![clk];
                let mut names = vec![SuggestedName { channel: clk, name: "SCK".into() }];
                if let Some(m) = mosi {
                    chs.push(m);
                    names.push(SuggestedName { channel: m, name: "MOSI".into() });
                }
                if let Some(m) = miso {
                    chs.push(m);
                    names.push(SuggestedName { channel: m, name: "MISO".into() });
                }
                chs.push(cs);
                names.push(SuggestedName { channel: cs, name: "CS".into() });

                let mode = cpol * 2 + cpha;
                let score = (words as i64) * 20
                    + (data_chs.len().min(2) as i64) * 50
                    + (mult16 as i64) * 30
                    + if outside == 0 { 40 } else { 0 }
                    + if cs_active_low { 5 } else { 0 };
                let conf = (88 + (data_chs.len().min(2) as u8 * 4) + if outside == 0 { 4 } else { 0 }).min(99);
                best_matches.push((
                    score,
                    chs.clone(),
                    DetectedProtocol {
                        kind: "spi".into(),
                        label: format!("SPI Mode {mode} · {}", fmt_freq_short(hz)),
                        detail: format!("{words} bytes · CLK D{clk}, CS D{cs}"),
                        confidence: conf,
                        channels: chs,
                        suggested_names: names,
                        config: DecoderConfig::Spi(cfg),
                    },
                ));
            }
        }
    }

    best_matches.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, chs, proto) in best_matches {
        if chs.iter().any(|&c| claimed[c as usize]) {
            continue;
        }
        for c in chs {
            claimed[c as usize] = true;
        }
        found.push(proto);
    }

    // Second pass: detect CS-less SPI (periodic clock bursts or continuous clock paired with
    // edge-synchronized data channel(s)) on any remaining unclaimed channels.
    found.extend(detect_spi_without_cs(snap, stats, active, edge_map, claimed));
    found
}

fn detect_spi_without_cs(
    snap: &Snapshot,
    stats: &[ChannelStats],
    active: &[u8],
    edge_map: &[Vec<u64>],
    claimed: &mut [bool],
) -> Vec<DetectedProtocol> {
    let mut found = Vec::new();
    let rem: Vec<u8> = active.iter().copied().filter(|&c| !claimed[c as usize]).collect();
    if rem.len() < 2 {
        return found;
    }
    let rate = snap.meta.samplerate as f64;
    let mut best_matches: Vec<(i64, Vec<u8>, DetectedProtocol)> = Vec::new();

    for &clk in &rem {
        let clk_edges = &edge_map[clk as usize];
        let Some((med_p, p_tol, burst_windows, bursts)) = analyze_clock_signal(clk_edges) else {
            continue;
        };

        let hz = rate / med_p as f64;
        let clk_m = channel_mask(clk);
        let has_gaps = burst_windows.len() > 1;
        let aligned_bursts = bursts.iter().filter(|b| b.len() >= 16 && b.len() % 16 == 0).count();
        let byte_aligned = has_gaps && aligned_bursts * 100 >= burst_windows.len() * 80;
        // Bursty CS-less SPI shifts whole bytes per burst; reject non-byte-aligned burst patterns
        // (such as JTAG IR/DR scans which shift arbitrary TAP bit lengths).
        if has_gaps && !byte_aligned {
            continue;
        }

        // Determine CPOL from idle level between bursts (or sample 0 if continuous).
        let cpol = if has_gaps {
            let mut idle_hi = 0usize;
            let mut idle_lo = 0usize;
            for &(_, end_e) in &burst_windows {
                if (snap.get(end_e) & clk_m) != 0 {
                    idle_hi += 1;
                } else {
                    idle_lo += 1;
                }
            }
            u8::from(idle_hi > idle_lo)
        } else {
            u8::from((snap.get(0) & clk_m) != 0)
        };

        let clk_last = *clk_edges.last().unwrap();
        let edge_tol = if med_p >= 6 { (med_p / 5).max(1) } else { 1 };

        // Reject twin/echo clock pairs (e.g. JTAG TCK + RTCK running at the same clock rate
        // across the same burst windows — SPI data lines toggle at <= 50% of SCK's edge count).
        if has_twin_clock_channel(clk, clk_edges, med_p, p_tol, &burst_windows, &rem, edge_map) {
            continue;
        }

        // Find unclaimed non-Clock channels whose transitions are phase-locked to one polarity of CLK.
        // Also count total burst-synchronized lines to reject 3+-line synchronous TAP/parallel buses (JTAG).
        let mut data_chs: Vec<(u8, bool)> = Vec::new();
        let mut burst_sync_lines = 0usize;
        for &dch in &rem {
            if dch == clk {
                continue;
            }
            if stats[dch as usize].activity_kind == "Clock" {
                continue;
            }
            let de = &edge_map[dch as usize];
            let in_range: Vec<u64> = de.iter().copied().filter(|&e| e <= clk_last + med_p).collect();
            if in_range.len() < 4 || in_range.len() > clk_edges.len() * 3 / 4 + 4 {
                continue;
            }

            if has_gaps {
                let mut d_in = 0usize;
                let mut wi = 0usize;
                for &e in &in_range {
                    while wi < burst_windows.len() && burst_windows[wi].1 + med_p < e {
                        wi += 1;
                    }
                    if wi < burst_windows.len()
                        && e + med_p >= burst_windows[wi].0
                        && e <= burst_windows[wi].1 + med_p
                    {
                        d_in += 1;
                    }
                }
                if d_in * 100 < in_range.len() * 85 {
                    continue;
                }
                burst_sync_lines += 1;
            }

            let mut near_rising = 0usize;
            let mut near_falling = 0usize;
            let mut unaligned = 0usize;
            for &e in in_range.iter().take(256) {
                let idx = clk_edges.partition_point(|&ce| ce < e);
                let lo = idx.saturating_sub(2);
                let hi = (idx + 2).min(clk_edges.len());
                let mut d_rise = u64::MAX;
                let mut d_fall = u64::MAX;
                for &ce in &clk_edges[lo..hi] {
                    let dist = e.abs_diff(ce);
                    if (snap.get(ce) & clk_m) != 0 {
                        d_rise = d_rise.min(dist);
                    } else {
                        d_fall = d_fall.min(dist);
                    }
                }
                if d_rise <= edge_tol && d_rise < d_fall {
                    near_rising += 1;
                } else if d_fall <= edge_tol && d_fall < d_rise {
                    near_falling += 1;
                } else {
                    unaligned += 1;
                }
            }
            let checked = near_rising + near_falling + unaligned;
            if checked < 4 {
                continue;
            }
            let (dominant, other, shift_on_rising) = if near_rising >= near_falling {
                (near_rising, near_falling, true)
            } else {
                (near_falling, near_rising, false)
            };
            if dominant * 100 >= checked * 75 && dominant >= other * 2 {
                data_chs.push((dch, shift_on_rising));
            }
        }

        // SPI has at most 2 data lines (MOSI + MISO); 3+ synchronous lines on a burst clock
        // without CS indicates a TAP/parallel bus such as JTAG (TDI + TMS + TDO).
        if data_chs.is_empty() || data_chs.len() >= 3 || burst_sync_lines >= 3 {
            continue;
        }

        let rising_votes = data_chs.iter().filter(|&&(_, r)| r).count();
        let shift_on_rising = rising_votes * 2 >= data_chs.len();
        let shift_is_leading = shift_on_rising == (cpol == 0);
        let cpha = u8::from(shift_is_leading);

        let mosi = data_chs.first().map(|&(c, _)| c);
        let miso = data_chs.get(1).map(|&(c, _)| c);
        let cfg = SpiConfig {
            clk,
            mosi,
            miso,
            cs: None,
            cs_active_low: true,
            cpol,
            cpha,
            word_bits: 8,
            msb_first: true,
            format: Format::Hex,
        };

        let cancel = AtomicBool::new(false);
        let mut words = 0usize;
        spi::decode(&cfg, snap, &cancel, &mut |a| {
            if a.row == 0 {
                words += 1;
                if words >= 400 {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
        });
        if words == 0 {
            continue;
        }

        let mut chs = vec![clk];
        let mut names = vec![SuggestedName { channel: clk, name: "SCK".into() }];
        if let Some(m) = mosi {
            chs.push(m);
            names.push(SuggestedName { channel: m, name: "MOSI".into() });
        }
        if let Some(m) = miso {
            chs.push(m);
            names.push(SuggestedName { channel: m, name: "MISO".into() });
        }

        let mode = cpol * 2 + cpha;
        let score = (words as i64) * 20 + (data_chs.len() as i64) * 50 + if byte_aligned { 60 } else { 0 };
        let conf = (82 + (data_chs.len().min(2) as u8 * 4) + if byte_aligned { 4 } else { 0 }).min(94);
        best_matches.push((
            score,
            chs.clone(),
            DetectedProtocol {
                kind: "spi".into(),
                label: format!("SPI Mode {mode} · {}", fmt_freq_short(hz)),
                detail: format!("{words} bytes · CLK D{clk} (no CS)"),
                confidence: conf,
                channels: chs,
                suggested_names: names,
                config: DecoderConfig::Spi(cfg),
            },
        ));
    }

    best_matches.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, chs, proto) in best_matches {
        if chs.iter().any(|&c| claimed[c as usize]) {
            continue;
        }
        for c in chs {
            claimed[c as usize] = true;
        }
        found.push(proto);
    }
    found
}

fn detect_ws2812(snap: &Snapshot, active: &[u8], edge_map: &[Vec<u64>], claimed: &mut [bool]) -> Vec<DetectedProtocol> {
    let mut found = Vec::new();
    if snap.meta.samplerate < 4_000_000 {
        return found;
    }
    for &ch in active {
        if claimed[ch as usize] || edge_map[ch as usize].len() < 48 {
            continue;
        }
        // WS2812 idles low.
        if (snap.get(0) >> ch) & 1 != 0 {
            continue;
        }
        let cfg = Ws2812Config { channel: ch, order: Ws2812Order::Grb, threshold_ns: 550.0 };
        let cancel = AtomicBool::new(false);
        let mut pixels = 0usize;
        let mut resets = 0usize;
        let mut first_hex = String::new();
        ws2812::decode(&cfg, snap, &cancel, &mut |a| {
            if a.row == 0 {
                if first_hex.is_empty() {
                    first_hex = a.text.clone();
                }
                pixels += 1;
                if pixels >= 64 {
                    cancel.store(true, Ordering::Relaxed);
                }
            } else if a.row == 1 && a.text == "Reset" {
                resets += 1;
            }
        });
        if pixels == 0 {
            continue;
        }
        // Verify rising-to-rising period inside bursts is tightly clustered around 1.25 us (0.8-2.0 us),
        // and reject continuous ~50% duty-cycle square waves (e.g. 1 MHz JTAG RTCK): real WS2812 bits
        // have asymmetric T0H (~28% duty) and T1H (~64% duty) pulses, never a uniform 50% clock.
        let rate = snap.meta.samplerate as f64;
        let mut good_periods = 0usize;
        let mut checked = 0usize;
        let mut short_highs = 0usize;
        let mut long_highs = 0usize;
        let mut mid_duty = 0usize;
        let edges = &edge_map[ch as usize];
        for i in (0..edges.len().saturating_sub(2)).step_by(2) {
            let p_samples = edges[i + 2] - edges[i];
            let p_us = p_samples as f64 / rate * 1e6;
            if p_us < 20.0 {
                checked += 1;
                if (0.8..=2.0).contains(&p_us) {
                    good_periods += 1;
                    let high_samples = edges[i + 1] - edges[i];
                    let high_ns = high_samples as f64 / rate * 1e9;
                    let duty = high_samples as f64 / p_samples as f64;
                    if (0.44..=0.54).contains(&duty) {
                        mid_duty += 1;
                    } else if high_ns < cfg.threshold_ns && duty < 0.44 {
                        short_highs += 1;
                    } else if high_ns >= cfg.threshold_ns && duty > 0.54 {
                        long_highs += 1;
                    }
                }
            }
        }
        let bimodal = short_highs >= 4 && long_highs >= 4;
        let clean_asym_with_reset = resets >= 1 && (short_highs + long_highs) * 10 >= good_periods * 8;
        if checked >= 20
            && good_periods * 10 >= checked * 8
            && mid_duty * 10 <= good_periods * 5
            && (bimodal || clean_asym_with_reset)
        {
            claimed[ch as usize] = true;
            found.push(DetectedProtocol {
                kind: "ws2812".into(),
                label: "WS2812 / NeoPixel".into(),
                detail: format!("D{ch} · {pixels} pixels ({first_hex}…)"),
                confidence: 94,
                channels: vec![ch],
                suggested_names: vec![SuggestedName { channel: ch, name: "LED".into() }],
                config: DecoderConfig::Ws2812(cfg),
            });
        }
    }
    found
}

fn detect_onewire(snap: &Snapshot, active: &[u8], edge_map: &[Vec<u64>], claimed: &mut [bool]) -> Vec<DetectedProtocol> {
    let mut found = Vec::new();
    for &ch in active {
        if claimed[ch as usize] || edge_map[ch as usize].len() < 4 {
            continue;
        }
        if (snap.get(0) >> ch) & 1 == 0 {
            continue; // 1-Wire idles high
        }
        let cfg = OneWireConfig { channel: ch, overdrive: false, format: Format::Hex };
        let cancel = AtomicBool::new(false);
        let mut resets = 0usize;
        let mut presences = 0usize;
        let mut bytes = 0usize;
        onewire::decode(&cfg, snap, &cancel, &mut |a| {
            if a.row == 1 {
                if a.text == "Reset" {
                    resets += 1;
                } else if a.text == "Presence" {
                    presences += 1;
                }
            } else {
                bytes += 1;
            }
            if resets + bytes >= 100 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        if resets >= 1
            && presences >= 1
            && (bytes >= 1 || (resets <= 2 && edge_map[ch as usize].len() <= 8))
        {
            claimed[ch as usize] = true;
            found.push(DetectedProtocol {
                kind: "onewire".into(),
                label: "1-Wire".into(),
                detail: format!("D{ch} · {resets} reset, {presences} presence, {bytes} bytes"),
                confidence: 96,
                channels: vec![ch],
                suggested_names: vec![SuggestedName { channel: ch, name: "1W".into() }],
                config: DecoderConfig::OneWire(cfg),
            });
        }
    }
    found
}

fn detect_can(snap: &Snapshot, active: &[u8], edge_map: &[Vec<u64>], claimed: &mut [bool]) -> Vec<DetectedProtocol> {
    let mut found = Vec::new();
    const CAN_RATES: &[f64] = &[1_000_000.0, 500_000.0, 250_000.0, 125_000.0];
    let rate = snap.meta.samplerate as f64;

    for &ch in active {
        if claimed[ch as usize] || edge_map[ch as usize].len() < 12 {
            continue;
        }
        let mut widths: Vec<u64> = edge_map[ch as usize].windows(2).map(|w| w[1] - w[0]).filter(|&w| w >= 2).collect();
        if widths.is_empty() {
            continue;
        }
        widths.sort_unstable();
        let est = rate / widths[widths.len() / 20].max(1) as f64;

        for &br in CAN_RATES {
            if (br - est).abs() / br > 0.25 && (br - est * 2.0).abs() / br > 0.25 {
                continue;
            }
            let cfg = CanConfig { channel: ch, bitrate: br, ..Default::default() };
            let cancel = AtomicBool::new(false);
            let mut valid_crc_frames = 0usize;
            let mut first_frame = String::new();
            can::decode(&cfg, snap, &cancel, &mut |a| {
                if a.row == 0 && a.class != class::ERROR {
                    valid_crc_frames += 1;
                    if first_frame.is_empty() {
                        first_frame = a.text.clone();
                    }
                    if valid_crc_frames >= 20 {
                        cancel.store(true, Ordering::Relaxed);
                    }
                }
            });
            if valid_crc_frames >= 1 {
                claimed[ch as usize] = true;
                found.push(DetectedProtocol {
                    kind: "can".into(),
                    label: format!("CAN · {} kbps", (br / 1000.0) as u64),
                    detail: format!("D{ch} · {valid_crc_frames} valid CRC frames ({first_frame})"),
                    confidence: 99,
                    channels: vec![ch],
                    suggested_names: vec![SuggestedName { channel: ch, name: "CAN".into() }],
                    config: DecoderConfig::Can(cfg),
                });
                break;
            }
        }
    }
    found
}

fn detect_pwm(stats: &[ChannelStats], claimed: &mut [bool]) -> Vec<DetectedProtocol> {
    let mut found = Vec::new();
    for st in stats {
        let ch = st.channel;
        if claimed[ch as usize] {
            continue;
        }
        if st.activity_kind == "PWM" || st.activity_kind == "Clock" {
            let Some(hz) = st.freq_hz else { continue };
            let duty_str = match (st.min_high_s, st.max_high_s, st.mean_period_s) {
                (Some(mn), Some(mx), Some(p)) if p > 0.0 => {
                    let d0 = (mn / p * 100.0).clamp(0.0, 100.0);
                    let d1 = (mx / p * 100.0).clamp(0.0, 100.0);
                    if (d1 - d0) > 2.0 {
                        format!("{d0:.0}%–{d1:.0}% duty")
                    } else {
                        format!("{:.1}% duty", st.duty_pct.unwrap_or(50.0))
                    }
                }
                _ => format!("{:.1}% duty", st.duty_pct.unwrap_or(50.0)),
            };
            claimed[ch as usize] = true;
            found.push(DetectedProtocol {
                kind: "pwm".into(),
                label: format!("{} · {}", st.activity_kind, fmt_freq_short(hz)),
                detail: format!("D{ch} · {duty_str}"),
                confidence: 96,
                channels: vec![ch],
                suggested_names: vec![SuggestedName {
                    channel: ch,
                    name: if st.activity_kind == "Clock" { "CLK" } else { "PWM" }.into(),
                }],
                config: DecoderConfig::Pwm(PwmConfig { channel: ch, active_high: true }),
            });
        }
    }
    found
}

/// Automatically characterize every channel and detect protocols with ready-to-add decoder configs.
pub fn auto_detect(snap: &Snapshot) -> AutoDetectResult {
    let channels = channel_stats(snap, 0, snap.len);
    if snap.len < 4 || channels.is_empty() {
        return AutoDetectResult { channels, protocols: vec![] };
    }
    let ch_count = snap.meta.channels;
    let active: Vec<u8> = channels.iter().filter(|c| c.edges >= 2).map(|c| c.channel).collect();
    let mut edge_map = vec![Vec::new(); ch_count];
    for &ch in &active {
        edge_map[ch as usize] = collect_edges(snap, ch, MAX_DETECT_EDGES);
    }

    let mut claimed = vec![false; ch_count];
    let mut protocols = Vec::new();

    // Multi-channel buses first (highest specificity), then single-wire protocols, then PWM/Clock.
    protocols.extend(detect_i2c(snap, &active, &edge_map, &mut claimed));
    protocols.extend(detect_i2s(snap, &channels, &active, &edge_map, &mut claimed));
    protocols.extend(detect_spi(snap, &channels, &active, &edge_map, &mut claimed));
    protocols.extend(detect_ws2812(snap, &active, &edge_map, &mut claimed));
    protocols.extend(detect_onewire(snap, &active, &edge_map, &mut claimed));
    protocols.extend(detect_can(snap, &active, &edge_map, &mut claimed));

    // UART on remaining active channels that aren't pure clocks/PWM or synchronous lines
    // phase-locked to an unclaimed companion clock (e.g. JTAG TMS/TDI/TDO locked to TCK).
    let unclaimed_for_uart: Vec<u8> = active.iter().copied().filter(|&c| !claimed[c as usize]).collect();
    for &ch in &unclaimed_for_uart {
        if claimed[ch as usize] {
            continue;
        }
        if matches!(channels[ch as usize].activity_kind.as_str(), "Clock" | "PWM") {
            continue;
        }
        if is_clock_locked_sync_line(snap, ch, &unclaimed_for_uart, &edge_map) {
            continue;
        }
        if let Some((cfg, conf, detail)) = detect_uart_with_edges(snap, ch, &edge_map[ch as usize], None) {
            claimed[ch as usize] = true;
            let baud_label = fmt_baud_short(cfg.baud);
            protocols.push(DetectedProtocol {
                kind: "uart".into(),
                label: format!("UART · {baud_label}"),
                detail: format!("D{ch} · {detail}"),
                confidence: conf,
                channels: vec![ch],
                suggested_names: vec![SuggestedName { channel: ch, name: "TX".into() }],
                config: DecoderConfig::Uart(cfg),
            });
        }
    }

    protocols.extend(detect_pwm(&channels, &mut claimed));
    protocols.sort_by_key(|p| p.channels.first().copied().unwrap_or(255));
    AutoDetectResult { channels, protocols }
}

/// Non-destructively create a filtered copy of `snap` where pulses strictly
/// narrower than `min_samples` on any channel are suppressed.
pub fn glitch_filter(snap: &Snapshot, min_samples: u64) -> Capture {
    let cap = Capture::new(snap.meta.samplerate, snap.meta.channels);
    cap.set_trigger(snap.meta.trigger);
    if snap.len == 0 {
        return cap;
    }
    let ch_count = snap.meta.channels;
    let unit = snap.meta.unitsize;

    // Collect glitch intervals (start, end, bit_mask) using the O(log N) summary tree.
    let mut glitches: Vec<(u64, u64, u64)> = Vec::new();
    if min_samples > 1 {
        for ch in 0..ch_count {
            let mask = channel_mask(ch as u8);
            if mask == 0 {
                continue;
            }
            let mut pos = 0u64;
            while let Some(e1) = snap.next_change(mask, pos) {
                if let Some(e2) = snap.next_change(mask, e1) {
                    if e2 - e1 < min_samples {
                        glitches.push((e1, e2, mask));
                        pos = e2;
                        continue;
                    }
                    pos = e1;
                } else {
                    break;
                }
            }
        }
    }
    glitches.sort_by_key(|g| g.0);

    let mut gi = 0usize;
    let mut active: Vec<(u64, u64)> = Vec::new(); // (end, mask)
    let mut base = 0u64;
    let mut scratch = Vec::new();

    for raw in snap.raw_chunks() {
        let n_samples = (raw.len() / unit) as u64;
        let chunk_end = base + n_samples;
        // Fast path: if no glitch touches this chunk, append unchanged!
        let touches = !active.is_empty() || (gi < glitches.len() && glitches[gi].0 < chunk_end);
        if !touches {
            cap.append(raw);
            base = chunk_end;
            continue;
        }
        scratch.clear();
        scratch.extend_from_slice(raw);

        // Apply active glitches carried from prior chunk and new ones starting inside this chunk.
        let mut i = 0;
        while i < active.len() {
            let (end, mask) = active[i];
            let local_end = end.min(chunk_end) - base;
            xor_span(&mut scratch, unit, 0, local_end as usize, mask);
            if end <= chunk_end {
                active.swap_remove(i);
            } else {
                i += 1;
            }
        }
        while gi < glitches.len() && glitches[gi].0 < chunk_end {
            let (gs, ge, mask) = glitches[gi];
            gi += 1;
            let local_s = (gs - base) as usize;
            let local_e = (ge.min(chunk_end) - base) as usize;
            xor_span(&mut scratch, unit, local_s, local_e, mask);
            if ge > chunk_end {
                active.push((ge, mask));
            }
        }
        cap.append(&scratch);
        base = chunk_end;
    }
    cap
}

fn xor_span(buf: &mut [u8], unit: usize, a: usize, b: usize, mask: u64) {
    let bytes = mask.to_le_bytes();
    match unit {
        1 => {
            let m = bytes[0];
            for byte in &mut buf[a..b] {
                *byte ^= m;
            }
        }
        2 => {
            for i in a..b {
                buf[2 * i] ^= bytes[0];
                buf[2 * i + 1] ^= bytes[1];
            }
        }
        4 => {
            for i in a..b {
                let o = 4 * i;
                buf[o] ^= bytes[0];
                buf[o + 1] ^= bytes[1];
                buf[o + 2] ^= bytes[2];
                buf[o + 3] ^= bytes[3];
            }
        }
        _ => {
            for i in a..b {
                let o = 8 * i;
                for k in 0..8 {
                    buf[o + k] ^= bytes[k];
                }
            }
        }
    }
}

/// Scan the capture for protocol errors/warnings, glitches/runt pulses, and clock dropouts.
pub fn find_anomalies(
    snap: &Snapshot,
    decoder_rows: &[(u32, String, Vec<Vec<Annotation>>)],
    channel_names: &[String],
    glitch_max_samples: u64,
    limit: usize,
) -> Vec<Anomaly> {
    let mut out = Vec::new();
    let rate = snap.meta.samplerate.max(1) as f64;

    // 1. Protocol errors & warnings across all decoders.
    for (id, name, rows) in decoder_rows {
        for r in rows {
            for a in r {
                if a.class == class::ERROR || a.class == class::WARN {
                    out.push(Anomaly {
                        kind: if a.class == class::ERROR { "error" } else { "warning" }.into(),
                        source: name.clone(),
                        channel: None,
                        decoder_id: Some(*id),
                        start: a.start,
                        end: a.end,
                        message: a.text.clone(),
                    });
                    if out.len() >= limit * 2 {
                        break;
                    }
                }
            }
        }
    }

    // 2. Glitches / runt pulses & clock dropouts on every active channel.
    if snap.len >= 4 {
        for ch in 0..snap.meta.channels {
            let mask = channel_mask(ch as u8);
            if mask == 0 {
                continue;
            }
            let ch_name = channel_names.get(ch).cloned().unwrap_or_else(|| format!("D{ch}"));
            let edges = collect_edges(snap, ch as u8, 20_000);
            if edges.len() < 3 {
                continue;
            }
            let mut widths: Vec<u64> = edges.windows(2).map(|w| w[1] - w[0]).collect();
            let mut sorted_w = widths.clone();
            sorted_w.sort_unstable();
            let median_w = sorted_w[sorted_w.len() / 2].max(1);

            // Explicit glitch threshold or conservative automatic runt-pulse threshold (<= 2 samples when median >= 20).
            let glitch_thresh = if glitch_max_samples > 0 {
                glitch_max_samples
            } else if median_w >= 20 {
                (median_w / 12).clamp(1, 3)
            } else {
                0
            };

            if glitch_thresh > 0 {
                let mut ch_glitches = 0usize;
                for (w, pair) in widths.iter().zip(edges.windows(2)) {
                    if *w <= glitch_thresh {
                        let ns = (*w as f64 / rate) * 1e9;
                        let dur = if ns >= 1000.0 { format!("{:.2} µs", ns / 1000.0) } else { format!("{ns:.0} ns") };
                        out.push(Anomaly {
                            kind: "glitch".into(),
                            source: ch_name.clone(),
                            channel: Some(ch as u8),
                            decoder_id: None,
                            start: pair[0],
                            end: pair[1],
                            message: format!("Runt pulse {dur} ({w} samp)"),
                        });
                        ch_glitches += 1;
                        if ch_glitches >= 25 {
                            break;
                        }
                    }
                }
            }

            // Clock dropout / period outlier detection on continuous clocks:
            // require >= 92% of cycles tightly clustered around median, no huge
            // inter-burst idle gaps (> 6x median), and rare outliers (<= 5% of cycles)
            // so bursty clocks like I2C SCL and SPI SCK never trigger false positives.
            let mut rising_edges = Vec::new();
            for &e in &edges {
                if snap.get(e) & mask != 0 {
                    rising_edges.push(e);
                }
            }
            if rising_edges.len() >= 12 {
                widths.clear();
                widths.extend(rising_edges.windows(2).map(|w| w[1] - w[0]));
                let mut sp = widths.clone();
                sp.sort_unstable();
                let med_p = sp[sp.len() / 2].max(1);
                let max_p = *sp.last().unwrap_or(&med_p);
                let tight = widths
                    .iter()
                    .filter(|&&p| (p as f64 - med_p as f64).abs() <= med_p as f64 * 0.08)
                    .count();
                let outlier_count = widths
                    .iter()
                    .filter(|&&p| (p as f64) > med_p as f64 * 1.45 || (p as f64) < med_p as f64 * 0.55)
                    .count();
                if tight * 100 >= widths.len() * 92
                    && max_p <= med_p.saturating_mul(6)
                    && outlier_count > 0
                    && outlier_count * 20 <= widths.len()
                {
                    let mut dropouts = 0usize;
                    for (&p, pair) in widths.iter().zip(rising_edges.windows(2)) {
                        if (p as f64) > med_p as f64 * 1.45 || (p as f64) < med_p as f64 * 0.55 {
                            let got_us = p as f64 / rate * 1e6;
                            let exp_us = med_p as f64 / rate * 1e6;
                            out.push(Anomaly {
                                kind: "jitter".into(),
                                source: ch_name.clone(),
                                channel: Some(ch as u8),
                                decoder_id: None,
                                start: pair[0],
                                end: pair[1],
                                message: format!("Period anomaly: {got_us:.2} µs (expected {exp_us:.2} µs)"),
                            });
                            dropouts += 1;
                            if dropouts >= 15 {
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    out.sort_by_key(|a| a.start);
    out.truncate(limit);
    out
}

/// Generate a concise, information-dense Markdown diagnostic report suitable for
/// bug reports, engineering notes, or pasting into an AI assistant.
pub fn diagnostic_report(
    snap: &Snapshot,
    channel_names: &[String],
    decoders: &[(u32, String, Vec<String>, Vec<Vec<Annotation>>)],
    glitch_filter_samples: u64,
) -> String {
    let mut md = String::new();
    let rate = snap.meta.samplerate.max(1) as f64;
    let dur_ms = (snap.len as f64 / rate) * 1e3;
    let origin = snap.meta.trigger.unwrap_or(0) as f64;

    md.push_str("# Edgewise Capture Diagnostic Report\n\n");
    md.push_str(&format!(
        "- **Samples:** {} ({:.3} ms @ {})\n",
        snap.len,
        dur_ms,
        fmt_freq_short(rate)
    ));
    md.push_str(&format!("- **Channels:** {}\n", snap.meta.channels));
    if let Some(t) = snap.meta.trigger {
        md.push_str(&format!("- **Trigger:** sample {} ({:.3} ms)\n", t, (t as f64 / rate) * 1e3));
    }
    if glitch_filter_samples > 0 {
        md.push_str(&format!("- **Glitch filter:** < {} samples suppressed\n", glitch_filter_samples));
    }

    let stats = channel_stats(snap, 0, snap.len);
    md.push_str("\n## Signal Summary\n\n| Ch | Name | Type | Edges | Freq | Duty | Min Pulse |\n|---|---|---|---:|---:|---:|---:|\n");
    for st in &stats {
        let name = channel_names.get(st.channel as usize).cloned().unwrap_or_else(|| format!("D{}", st.channel));
        let freq = st.freq_hz.map(fmt_freq_short).unwrap_or_else(|| "—".into());
        let duty = st.duty_pct.map(|d| format!("{d:.1}%")).unwrap_or_else(|| "—".into());
        let min_p = match (st.min_high_s, st.min_low_s) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
        .map(|s| {
            if s >= 1e-3 {
                format!("{:.2} ms", s * 1e3)
            } else if s >= 1e-6 {
                format!("{:.2} µs", s * 1e6)
            } else {
                format!("{:.0} ns", s * 1e9)
            }
        })
        .unwrap_or_else(|| "—".into());
        md.push_str(&format!(
            "| D{} | {} | {} | {} | {} | {} | {} |\n",
            st.channel, name, st.activity_kind, st.edges, freq, duty, min_p
        ));
    }

    if !decoders.is_empty() {
        md.push_str("\n## Decoded Protocols\n");
        for (_id, name, row_names, rows) in decoders {
            let total: usize = rows.iter().map(|r| r.len()).sum();
            md.push_str(&format!("\n### {name} ({total} annotations)\n"));
            if let Some(first_row) = rows.first() {
                if !first_row.is_empty() {
                    let lines = decoders::terminal_lines(first_row, snap.meta.samplerate, 20);
                    md.push_str("```\n");
                    for l in &lines {
                        let ts_ms = (l.start as f64 - origin) / rate * 1e3;
                        md.push_str(&format!("{ts_ms:>9.3} ms  {}\n", l.text));
                    }
                    if lines.len() >= 20 {
                        md.push_str("... (truncated)\n");
                    }
                    md.push_str("```\n");
                }
            }
            for (rname, r) in row_names.iter().zip(rows.iter()) {
                let errs: Vec<&Annotation> = r.iter().filter(|a| a.class == class::ERROR || a.class == class::WARN).collect();
                if !errs.is_empty() {
                    md.push_str(&format!("- **{rname} warnings/errors:** {} (first: `{}` at {:.3} ms)\n",
                        errs.len(),
                        errs[0].text,
                        (errs[0].start as f64 - origin) / rate * 1e3
                    ));
                }
            }
        }
    }

    let simple_decs: Vec<(u32, String, Vec<Vec<Annotation>>)> =
        decoders.iter().map(|(id, name, _, rows)| (*id, name.clone(), rows.clone())).collect();
    let anomalies = find_anomalies(snap, &simple_decs, channel_names, 0, 20);
    if !anomalies.is_empty() {
        md.push_str(&format!("\n## Anomalies ({})\n\n", anomalies.len()));
        for a in &anomalies {
            let ts_ms = (a.start as f64 - origin) / rate * 1e3;
            md.push_str(&format!("- `[{:>9.3} ms]` **{}** ({}) — {}\n", ts_ms, a.kind.to_uppercase(), a.source, a.message));
        }
    }

    md
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::can::tests::build_can_frame;
    use crate::decoders::testutil::Builder;
    use crate::devices::demo;

    #[test]
    fn auto_detect_identifies_all_four_demo_protocols() {
        let rate = 20_000_000;
        let cap = Capture::new(rate, 8);
        // Append 2 loops (40 ms) of demo pattern.
        let pat = demo::pattern_for_test(rate);
        cap.append(&pat);
        cap.append(&pat);
        let snap = cap.snapshot();
        let res = auto_detect(&snap);

        let kinds: Vec<&str> = res.protocols.iter().map(|p| p.kind.as_str()).collect();
        assert!(kinds.contains(&"uart"), "expected uart in {kinds:?}");
        assert!(kinds.contains(&"i2c"), "expected i2c in {kinds:?}");
        assert!(kinds.contains(&"spi"), "expected spi in {kinds:?}");
        assert!(kinds.contains(&"pwm"), "expected pwm in {kinds:?}");

        let uart = res.protocols.iter().find(|p| p.kind == "uart").unwrap();
        assert_eq!(uart.channels, vec![0]);
        if let DecoderConfig::Uart(u) = &uart.config {
            assert_eq!(u.baud, 115200.0);
            assert_eq!(u.format, Format::Ascii);
        } else {
            panic!("not uart");
        }

        let i2c = res.protocols.iter().find(|p| p.kind == "i2c").unwrap();
        assert_eq!(i2c.channels, vec![1, 2]);

        let spi = res.protocols.iter().find(|p| p.kind == "spi").unwrap();
        assert_eq!(spi.channels[0], 3); // CLK
        assert!(spi.channels.contains(&6)); // CS

        let pwm = res.protocols.iter().find(|p| p.kind == "pwm").unwrap();
        assert_eq!(pwm.channels, vec![7]);
    }

    #[test]
    fn auto_detect_identifies_can() {
        let mut b = Builder::new(1);
        build_can_frame(&mut b, 0, 20, 0x321, false, &[0x11, 0x22, 0x33], true);
        build_can_frame(&mut b, 0, 20, 0x456, false, &[0xAA, 0xBB], true);
        let snap = b.snap(10_000_000);
        let res = auto_detect(&snap);
        assert!(res.protocols.iter().any(|p| p.kind == "can"), "{:?}", res.protocols);
    }

    #[test]
    fn auto_detect_identifies_csless_spi_clock_and_miso_not_two_uarts() {
        // Reproduce issue #170: ~37.44 kHz SPI clock on D0 (half-period ≈ 1/74880 s)
        // and synchronized MISO on D1 with no CS line probed.
        let rate = 2_000_000u64;
        let half = 27usize; // 2 MHz / (2 * 27) ≈ 37.04 kHz (half-period ≈ 74.1 kHz, snaps to 74880 baud)
        let mut b = Builder::new(0);
        b.hold(200);
        let payload: &[u8] = &[0x7B, 0x35, 0x73, 0x30, 0xA5, 0x3C, 0x5A, 0xF0];
        for _burst in 0..12 {
            for &byte in payload {
                for bit in (0..8).rev() {
                    // Mode 0: data shifts on falling edge (before rising sample edge).
                    b.set(1, (byte >> bit) & 1 == 1);
                    b.hold(half);
                    b.set(0, true);
                    b.hold(half);
                    b.set(0, false);
                }
            }
            b.set(1, false);
            b.hold(half * 20); // idle gap between bursts
        }
        let snap = b.snap(rate);
        let res = auto_detect(&snap);

        assert!(
            res.protocols.iter().all(|p| p.kind != "uart"),
            "SPI clock/MISO must not be classified as UART: {:?}",
            res.protocols
        );
        let spi = res
            .protocols
            .iter()
            .find(|p| p.kind == "spi")
            .unwrap_or_else(|| panic!("expected SPI, got {:?}", res.protocols));
        assert_eq!(spi.channels, vec![0, 1]);
        if let DecoderConfig::Spi(cfg) = &spi.config {
            assert_eq!(cfg.clk, 0);
            assert_eq!(cfg.mosi, Some(1));
            assert_eq!(cfg.cs, None);
            assert_eq!(cfg.cpol, 0);
            assert_eq!(cfg.cpha, 0);
        } else {
            panic!("expected SpiConfig");
        }
    }

    #[test]
    fn auto_detect_rejects_standalone_bursty_spi_clock_as_uart() {
        let rate = 2_000_000u64;
        let half = 27usize; // ~74880 half-cycles/sec
        let mut b = Builder::new(0);
        b.hold(200);
        for _burst in 0..16 {
            for _ in 0..16 {
                b.set(0, true);
                b.hold(half);
                b.set(0, false);
                b.hold(half);
            }
            b.hold(half * 18);
        }
        let snap = b.snap(rate);
        let res = auto_detect(&snap);
        assert!(
            res.protocols.iter().all(|p| p.kind != "uart"),
            "standalone bursty clock must not be classified as UART: {:?}",
            res.protocols
        );
    }

    #[test]
    fn auto_detect_keeps_two_independent_uarts_separate() {
        let rate = 1_000_000u64;
        let total = 40_000usize;
        let mut samples = vec![0b11u8; total]; // both D0 and D1 idle high

        let write_uart = |buf: &mut [u8], ch: u8, bit_samples: usize, start: usize, bytes: &[u8]| {
            let mask = 1u8 << ch;
            let mut pos = start;
            for &byte in bytes {
                // start bit (0)
                for s in buf.iter_mut().skip(pos).take(bit_samples) {
                    *s &= !mask;
                }
                pos += bit_samples;
                // 8 data bits LSB first
                for bit in 0..8 {
                    let hi = (byte >> bit) & 1 == 1;
                    for s in buf.iter_mut().skip(pos).take(bit_samples) {
                        if hi {
                            *s |= mask;
                        } else {
                            *s &= !mask;
                        }
                    }
                    pos += bit_samples;
                }
                // stop bit (1) + small inter-byte idle
                pos += bit_samples * 2;
            }
        };

        // D0: 115200 baud (~9 samples/bit), D1: 38400 baud (~26 samples/bit)
        write_uart(&mut samples, 0, 9, 50, b"Hello Edgewise UART0!\r\n");
        write_uart(&mut samples, 1, 26, 137, b"Status OK 1234\r\n");

        let cap = Capture::new(rate, 2);
        cap.append(&samples);
        let snap = cap.snapshot();
        let res = auto_detect(&snap);

        let uarts: Vec<_> = res.protocols.iter().filter(|p| p.kind == "uart").collect();
        assert_eq!(uarts.len(), 2, "expected 2 UARTs, got {:?}", res.protocols);
        assert!(res.protocols.iter().all(|p| p.kind != "spi"), "{:?}", res.protocols);
    }

    #[test]
    fn glitch_filter_suppresses_narrow_pulses_and_keeps_valid_ones() {
        let mut data = vec![0u8; 200];
        // 2-sample glitch on ch0 at 20..22
        data[20] = 1;
        data[21] = 1;
        // 10-sample real pulse on ch0 at 60..70
        for x in &mut data[60..70] {
            *x = 1;
        }
        let cap = Capture::new(1_000_000, 8);
        cap.append(&data);
        let filtered = glitch_filter(&cap.snapshot(), 4).snapshot();
        assert_eq!(filtered.get(20) & 1, 0, "glitch removed");
        assert_eq!(filtered.get(21) & 1, 0, "glitch removed");
        assert_eq!(filtered.get(60) & 1, 1, "real pulse kept");
        assert_eq!(filtered.get(69) & 1, 1, "real pulse kept");
    }

    #[test]
    fn anomalies_detect_runt_pulse_and_clock_dropout() {
        let mut data = vec![0u8; 5000];
        // Regular 100-sample clock on ch0 with one dropped cycle (200 samples) and a 1-sample glitch on ch1.
        let mut i = 0usize;
        let mut cycle = 0usize;
        while i + 200 < data.len() {
            let period = if cycle == 15 { 200 } else { 100 };
            for k in 0..50 {
                data[i + k] |= 1;
            }
            i += period;
            cycle += 1;
        }
        // Put steady 60-sample pulses on ch1 plus one 1-sample glitch.
        for j in (100..4000).step_by(120) {
            for k in 0..60 {
                data[j + k] |= 2;
            }
        }
        data[50] |= 2; // 1-sample glitch

        let cap = Capture::new(10_000_000, 8);
        cap.append(&data);
        let anoms = find_anomalies(&cap.snapshot(), &[], &[], 0, 50);
        assert!(anoms.iter().any(|a| a.kind == "jitter" && a.channel == Some(0)), "{anoms:?}");
        assert!(anoms.iter().any(|a| a.kind == "glitch" && a.channel == Some(1)), "{anoms:?}");
    }

    #[test]
    fn auto_detect_identifies_i2s_not_csless_spi() {
        // Philips I2S: SCK on D0, WS (SCK/32 => 16-bit stereo) on D1, SD on D2.
        let mut b = Builder::new(0);
        let half = 6usize;
        let words: &[(u16, u16)] = &[
            (0x1234, 0xABCD),
            (0x5678, 0xEF01),
            (0x2468, 0x1357),
            (0x7FFF, 0x8001),
        ];
        let mut clk_bit = |ws: bool, sd: bool| {
            b.set(0, false);
            b.set(1, ws);
            b.set(2, sd);
            b.hold(half);
            b.set(0, true);
            b.hold(half);
        };
        clk_bit(true, false);
        for &(l, r) in words {
            clk_bit(false, false); // WS 1->0 (prev LSB)
            for i in (1..16).rev() {
                clk_bit(false, (l >> i) & 1 == 1);
            }
            clk_bit(true, (l & 1) == 1); // WS 0->1 (Left LSB)
            for i in (1..16).rev() {
                clk_bit(true, (r >> i) & 1 == 1);
            }
            clk_bit(false, (r & 1) == 1); // WS 1->0 (Right LSB)
        }
        clk_bit(false, false);
        let snap = b.snap(16_000_000);
        let res = auto_detect(&snap);

        assert!(res.protocols.iter().all(|p| p.kind != "spi"), "I2S must not be misdetected as SPI: {:?}", res.protocols);
        let i2s = res
            .protocols
            .iter()
            .find(|p| p.kind == "i2s")
            .unwrap_or_else(|| panic!("expected I2S, got {:?}", res.protocols));
        assert_eq!(i2s.channels, vec![0, 1, 2]);
        if let DecoderConfig::I2s(cfg) = &i2s.config {
            assert_eq!((cfg.sck, cfg.ws, cfg.sd, cfg.bits), (0, 1, 2, 0));
        } else {
            panic!("expected I2sConfig");
        }
    }

    #[test]
    fn auto_detect_i2c_rejects_empty_start_stop_pulses() {
        // Reproduce mx25l1605d_erase false I2C: D0 (CS#) pulses low/high many times while D1 (MISO)
        // stays high (producing empty S->P pairs with 0 SCL clocks), plus a few slow D1 edges.
        let mut b = Builder::new(0b11); // D0=1, D1=1
        for i in 0..40 {
            b.hold(40);
            b.set(0, false); // looks like Start while D1=1
            if i == 10 {
                // One bogus slow 9-edge sequence on D1 while D0=0
                for _ in 0..9 {
                    b.set(1, false);
                    b.hold(20);
                    b.set(1, true);
                    b.hold(20);
                }
            } else {
                b.hold(30);
            }
            b.set(0, true); // looks like Stop while D1=1 (empty S->P!)
            b.hold(40);
        }
        let snap = b.snap(1_000_000);
        let res = auto_detect(&snap);
        assert!(
            res.protocols.iter().all(|p| p.kind != "i2c"),
            "empty S->P pulses must not trigger I2C: {:?}",
            res.protocols
        );
    }

    #[test]
    fn auto_detect_spi_cs_starting_low_cpol_and_late_miso() {
        // Reproduce mx25l1605d_{probe,read,write}:
        // D0 = CS# (active low, starts LOW at sample 0), D1 = MISO (starts toggling late after >4000 SCLK edges),
        // D2 = SCLK (Mode 0, CPOL=0 when CS# inactive, but starts HIGH at sample 0), D3 = MOSI.
        let mut b = Builder::new(0b0100); // CS#=0 (active!), MISO=0, SCLK=1 (trigger glitch!), MOSI=0
        b.hold(2);
        b.set(2, false); // SCLK drops to idle 0
        b.hold(20);
        b.set(0, true); // CS# goes inactive high
        b.hold(60);

        // 300 transactions x 2 bytes = 4800 clock cycles (9600 SCLK edges > MAX_DETECT_EDGES=4000).
        // MOSI drives command byte 0x9F in byte 0 on every transaction; MISO only starts responding after tx 260!
        for tx in 0..300usize {
            b.set(0, false); // CS# assert
            b.hold(6);
            let mosi_bytes = [0x9Fu8, 0x00u8];
            let miso_bytes = if tx >= 260 { [0x00u8, 0xC2u8] } else { [0x00u8, 0x00u8] };
            for byte_idx in 0..2 {
                for bit in (0..8).rev() {
                    b.set(3, (mosi_bytes[byte_idx] >> bit) & 1 == 1);
                    b.set(1, (miso_bytes[byte_idx] >> bit) & 1 == 1);
                    b.hold(2);
                    b.set(2, true);
                    b.hold(2);
                    b.set(2, false);
                }
            }
            b.hold(6);
            b.set(0, true); // CS# deassert
            b.hold(40);
        }
        let snap = b.snap(25_000_000);
        let res = auto_detect(&snap);

        assert!(res.protocols.iter().all(|p| p.kind != "uart"), "CS# must not become UART: {:?}", res.protocols);
        let spi = res
            .protocols
            .iter()
            .find(|p| p.kind == "spi")
            .unwrap_or_else(|| panic!("expected SPI, got {:?}", res.protocols));
        if let DecoderConfig::Spi(cfg) = &spi.config {
            assert_eq!(cfg.cs, Some(0));
            assert!(cfg.cs_active_low, "expected cs_active_low=true");
            assert_eq!(cfg.clk, 2);
            assert_eq!(cfg.mosi, Some(3), "MOSI should precede MISO: {cfg:?}");
            assert_eq!(cfg.miso, Some(1), "late-starting MISO must be recovered: {cfg:?}");
            assert_eq!((cfg.cpol, cfg.cpha), (0, 0), "expected Mode 0: {cfg:?}");
        } else {
            panic!("expected SpiConfig");
        }
    }

    fn build_uart_capture(
        rate: u64,
        baud: f64,
        data_bits: u8,
        parity: Parity,
        payload: &[u8],
        leading_prefix_samples: &[u8],
    ) -> Snapshot {
        let spb = (rate as f64 / baud).round() as usize;
        let mut samples = Vec::new();
        samples.extend_from_slice(leading_prefix_samples);
        // Idle high before start
        if leading_prefix_samples.is_empty() {
            samples.resize(spb * 4, 1);
        }
        for &byte in payload {
            // Start bit (0)
            samples.extend(std::iter::repeat_n(0u8, spb));
            let mut ones = 0u32;
            for i in 0..data_bits {
                let bit = (byte >> i) & 1;
                ones += bit as u32;
                samples.extend(std::iter::repeat_n(bit, spb));
            }
            match parity {
                Parity::None => {}
                Parity::Even => {
                    let p = (ones % 2) as u8;
                    samples.extend(std::iter::repeat_n(p, spb));
                }
                Parity::Odd => {
                    let p = ((ones + 1) % 2) as u8;
                    samples.extend(std::iter::repeat_n(p, spb));
                }
                _ => {}
            }
            // Stop bit (1) + 1 bit idle
            samples.extend(std::iter::repeat_n(1u8, spb * 2));
        }
        let cap = Capture::new(rate, 1);
        cap.append(&samples);
        cap.snapshot()
    }

    #[test]
    fn auto_detect_uart_9600_not_hijacked_by_onewire_and_real_onewire_still_detected() {
        // 9600 baud UART has 104 us/bit: 0x00 / 0xF0 bytes create 400+ us low pulses + 200 us low pulses
        // that look like 1-Wire Reset + Presence with 0 bytes.
        let msg = b"Hello World! 0123456789 \r\nHello World! 0123456789 \r\nHello World!\r\n";
        let snap = build_uart_capture(1_000_000, 9600.0, 8, Parity::None, msg, &[]);
        let res = auto_detect(&snap);
        assert!(res.protocols.iter().all(|p| p.kind != "onewire"), "9600 UART hijacked by 1-Wire: {:?}", res.protocols);
        let uart = res.protocols.iter().find(|p| p.kind == "uart").expect("expected 9600 UART");
        if let DecoderConfig::Uart(cfg) = &uart.config {
            assert_eq!(cfg.baud, 9600.0);
            assert!(!cfg.invert);
            assert_eq!(cfg.format, Format::Ascii);
        } else {
            panic!("expected UartConfig");
        }

        // Genuine 1-Wire capture with Reset + Presence + 2 bytes must still detect as 1-Wire.
        let mut b = Builder::new(1);
        b.hold(100);
        b.set(0, false);
        b.hold(480);
        b.set(0, true);
        b.hold(30);
        b.set(0, false);
        b.hold(100);
        b.set(0, true);
        b.hold(100);
        for byte in [0xCCu8, 0x44u8] {
            for i in 0..8 {
                let bit = (byte >> i) & 1 == 1;
                b.set(0, false);
                if bit {
                    b.hold(6);
                    b.set(0, true);
                    b.hold(60);
                } else {
                    b.hold(60);
                    b.set(0, true);
                    b.hold(10);
                }
            }
        }
        let ow_snap = b.snap(1_000_000);
        let ow_res = auto_detect(&ow_snap);
        assert!(ow_res.protocols.iter().any(|p| p.kind == "onewire"), "expected 1-Wire: {:?}", ow_res.protocols);
    }

    #[test]
    fn auto_detect_uart_parity_modes_7e1_7o1_8e1_8o1() {
        let msg = b"Hello World! Edgewise UART parity test 1234567890.\r\nHello World!\r\n";
        let cases = [
            (7u8, Parity::Even, "7E1"),
            (7u8, Parity::Odd, "7O1"),
            (8u8, Parity::Even, "8E1"),
            (8u8, Parity::Odd, "8O1"),
        ];
        for (bits, parity, tag) in cases {
            let snap = build_uart_capture(2_000_000, 115200.0, bits, parity, msg, &[]);
            let res = auto_detect(&snap);
            let uart = res
                .protocols
                .iter()
                .find(|p| p.kind == "uart")
                .unwrap_or_else(|| panic!("expected UART {tag}, got {:?}", res.protocols));
            assert!(uart.detail.contains(tag), "expected detail to contain {tag}, got {}", uart.detail);
            if let DecoderConfig::Uart(cfg) = &uart.config {
                assert_eq!(cfg.baud, 115200.0, "{tag}");
                assert_eq!(cfg.data_bits, bits, "{tag}");
                assert_eq!(cfg.parity, parity, "{tag}");
                assert!(!cfg.invert, "{tag}");
                assert_eq!(cfg.format, Format::Ascii, "{tag}");
            } else {
                panic!("expected UartConfig");
            }
        }
    }

    #[test]
    fn auto_detect_uart_startup_framing_errors_preserve_non_inverted_polarity() {
        // Prepend a mid-byte low/high fragment that causes 2 startup framing errors on invert=false
        // at 38400 baud, followed by clean ASCII traffic.
        let spb = (1_000_000f64 / 38400.0).round() as usize; // 26 samples/bit
        let mut prefix = Vec::new();
        // Two bad-stop-bit startup frames (start=0, data=0, stop=0!)
        for _ in 0..2 {
            prefix.extend(std::iter::repeat_n(0u8, spb * 10));
            prefix.extend(std::iter::repeat_n(1u8, spb));
        }
        prefix.extend(std::iter::repeat_n(1u8, spb * 3));
        let msg = b"Hello World!\r\nHello World!\r\nHello World!\r\nHello World!\r\n";
        let snap = build_uart_capture(1_000_000, 38400.0, 8, Parity::None, msg, &prefix);
        let res = auto_detect(&snap);
        let uart = res.protocols.iter().find(|p| p.kind == "uart").expect("expected 38400 UART");
        if let DecoderConfig::Uart(cfg) = &uart.config {
            assert_eq!(cfg.baud, 38400.0);
            assert!(!cfg.invert, "startup framing errors must not flip polarity to invert=true");
            assert_eq!(cfg.format, Format::Ascii);
        } else {
            panic!("expected UartConfig");
        }
    }

    #[test]
    fn auto_detect_uart_recovers_after_leading_noise_burst() {
        // Reproduce trekstor_ebr30_a_uart: 2500-edge leading 200 kHz oscillation burst (2-3 sample half-periods),
        // followed by a long idle-high gap and 115200 8N1 ASCII UART.
        let mut prefix = Vec::new();
        for i in 0..2500 {
            let level = (i & 1) as u8;
            let w = if i % 3 == 0 { 3 } else { 2 };
            prefix.extend(std::iter::repeat_n(level, w));
        }
        prefix.extend(std::iter::repeat_n(1u8, 25_000)); // 25 ms idle high gap
        let msg = b"HELLO! BOOT0 is starting!\r\nDRAM init OK\r\n";
        let snap = build_uart_capture(1_000_000, 115200.0, 8, Parity::None, msg, &prefix);
        let res = auto_detect(&snap);
        let uart = res
            .protocols
            .iter()
            .find(|p| p.kind == "uart")
            .unwrap_or_else(|| panic!("expected 115200 UART after leading noise, got {:?}", res.protocols));
        if let DecoderConfig::Uart(cfg) = &uart.config {
            assert_eq!(cfg.baud, 115200.0);
            assert!(!cfg.invert);
            assert_eq!(cfg.format, Format::Ascii);
        } else {
            panic!("expected UartConfig");
        }
    }

    #[test]
    fn auto_detect_rejects_jtag_patterns_and_50pct_square_wave_ws2812_while_keeping_real_ws2812() {
        // Synthetic JTAG capture @ 4 MHz:
        // D0=TRST (1 reset pulse then high), D1=TDI, D2=TMS, D3=TCK (1 MHz bursts), D4=TDO, D6=RTCK (1 MHz 50% echo).
        let mut b = Builder::new(0b0000_0001); // TRST=1
        b.hold(40);
        b.set(0, false); // TRST pulse low
        b.hold(20);
        b.set(0, true);
        b.hold(80);
        // 8 JTAG scan bursts of 19 TCK cycles (38 edges, non-byte-aligned) with TDI/TMS/TDO + 1 MHz 50% RTCK.
        let tms_pat: u32 = 0b0010_0000_0000_0110_110;
        let tdi_pat: u32 = 0b0101_1001_0011_0100_101;
        let tdo_pat: u32 = 0b1010_0110_1100_1011_010;
        for _ in 0..8 {
            for bit in 0..19 {
                let mut v = 0b0000_0001u8; // TRST=1, TCK=0, RTCK=0
                if (tdi_pat >> bit) & 1 == 1 { v |= 1 << 1; }
                if (tms_pat >> bit) & 1 == 1 { v |= 1 << 2; }
                if (tdo_pat >> bit) & 1 == 1 { v |= 1 << 4; }
                b.samples.push(v);
                b.hold(1); // 2 samples = 500 ns low (1 MHz @ 4 MHz, exact 50% duty)
                let v_hi = v | (1 << 3) | (1 << 6); // TCK=1, RTCK=1
                b.samples.push(v_hi);
                b.hold(1); // 2 samples = 500 ns high
            }
            b.samples.push(0b0000_0001u8); // TRST=1, all others low
            b.hold(200); // idle gap
        }
        let jtag_snap = b.snap(4_000_000);
        let jtag_res = auto_detect(&jtag_snap);
        assert!(
            jtag_res.protocols.is_empty(),
            "JTAG must produce 0 false positives (no SPI, WS2812, or UART): {:?}",
            jtag_res.protocols
        );

        // Short 10-edge non-standard burst (like JTAG TMS at 1.33 Mbaud) must not decode as UART.
        let mut tb = Builder::new(0);
        for &(hi, len) in &[(true, 3), (false, 3), (true, 6), (false, 3), (true, 3), (false, 30), (true, 3), (false, 6), (true, 3), (false, 30)] {
            tb.set(0, hi);
            tb.hold(len - 1);
        }
        let tms_snap = tb.snap(4_000_000);
        assert!(
            auto_detect(&tms_snap).protocols.is_empty(),
            "short 10-edge non-standard burst must not decode as UART"
        );

        // Real WS2812 @ 20 MHz with bimodal T0H/T1H pulses must still be detected.
        let mut wb = Builder::new(0);
        wb.hold(200);
        for &grb in &[0x80_FF_20u32, 0x10_40_F0u32, 0xAA_55_0Fu32] {
            for i in (0..24).rev() {
                let bit = (grb >> i) & 1 == 1;
                wb.set(0, true);
                wb.hold(if bit { 15 } else { 6 }); // 800 ns vs 350 ns
                wb.set(0, false);
                wb.hold(if bit { 8 } else { 17 }); // 450 ns vs 900 ns
            }
        }
        wb.hold(1200); // 60 us reset
        let ws_snap = wb.snap(20_000_000);
        let ws_res = auto_detect(&ws_snap);
        assert!(
            ws_res.protocols.iter().any(|p| p.kind == "ws2812"),
            "real WS2812 must still be detected: {:?}",
            ws_res.protocols
        );
    }
}
