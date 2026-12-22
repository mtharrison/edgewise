//! Signal intelligence: per-channel range statistics, automatic protocol &
//! baud detection, non-destructive glitch filtering, anomaly hunting, and
//! structured diagnostic report generation.

use crate::capture::{channel_mask, Capture, Snapshot};
use crate::decoders::{
    self, can, class, i2c, onewire, spi, uart, ws2812, Annotation, CanConfig, DecoderConfig, Format, I2cConfig,
    OneWireConfig, PwmConfig, SpiConfig, UartConfig, Ws2812Config, Ws2812Order,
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

/// Collect up to `limit` edge indices for one channel.
fn collect_edges(snap: &Snapshot, ch: u8, limit: usize) -> Vec<u64> {
    let mask = channel_mask(ch);
    let mut out = Vec::new();
    let mut pos = 0u64;
    while out.len() < limit {
        let Some(e) = snap.next_change(mask, pos) else { break };
        out.push(e);
        pos = e;
    }
    out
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

    // Determine likely polarity from idle state (level before first edge / majority of gaps).
    let invert_list: Vec<bool> = match force_invert {
        Some(inv) => vec![inv],
        None => {
            let idle_high = (snap.get(0) >> ch) & 1 == 1;
            if idle_high { vec![false, true] } else { vec![true, false] }
        }
    };

    let mut best: Option<(i64, UartConfig, u8, String)> = None;
    for invert in invert_list {
        for &(baud, is_std) in &candidates {
            let cfg = UartConfig { channel: ch, baud, invert, format: Format::Hex, ..Default::default() };
            let cancel = AtomicBool::new(false);
            let mut frames = 0usize;
            let mut errors = 0usize;
            let mut printable = 0usize;
            let mut distinct = HashSet::new();
            let mut byte_counts = [0usize; 256];
            let mut preview_bytes = Vec::new();

            uart::decode(&cfg, snap, &cancel, &mut |a| {
                if a.row == 0 {
                    frames += 1;
                    if a.class == class::WARN {
                        errors += 1;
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
            // Reject constant periodic signals (like clocks/PWM) producing only 1 repeated byte value,
            // or bursty clocks producing mostly alternating 0x55 ('U') / 0xAA bytes.
            if distinct.len() <= 1 && frames >= 6 {
                continue;
            }
            let alt_frames = byte_counts[0x55] + byte_counts[0xAA];
            if ok_frames >= 6 && alt_frames * 100 >= ok_frames * 75 {
                continue;
            }
            // Check how well the UART frames explain the channel's edges (start-bit alignment).
            let ascii_ratio = printable as f64 / ok_frames.max(1) as f64;
            let use_ascii = ascii_ratio >= 0.75;
            let mut score = (ok_frames as i64) * 10 - (errors as i64) * 60;
            if is_std {
                score += 80;
            }
            if use_ascii {
                score += 60;
            }
            if distinct.len() >= 4 {
                score += 40;
            }
            if !invert {
                score += 10;
            }

            let conf = (70 + if is_std { 12 } else { 0 } + if errors == 0 { 10 } else { 0 } + if use_ascii { 7 } else { 0 })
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
                    format!("{ok_frames} frames · 8N1")
                } else {
                    format!("{ok_frames} frames · \"{s}\"")
                }
            } else {
                format!("{ok_frames} frames · 8N1")
            };

            if best.as_ref().map_or(true, |b| score > b.0) {
                best = Some((score, final_cfg, conf, detail));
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
                    if in_frame && bits > 1 {
                        mid_byte_breaks += 1;
                    }
                    if !sda1 {
                        in_frame = true;
                        bits = 0;
                    } else {
                        if in_frame && bits <= 1 {
                            clean_stops += 1;
                        }
                        in_frame = false;
                        bits = 0;
                    }
                    continue;
                }
                if !scl0 && scl1 {
                    scl_rising_total += 1;
                    if in_frame {
                        scl_rising_in_frame += 1;
                        bits = (bits + 1) % 9;
                    }
                }
            }

            // Require strict I2C framing discipline: virtually zero mid-byte SDA-while-SCL-high violations,
            // >= 85% of SCL rising edges inside valid frames, and at least one clean byte-aligned Stop.
            if clean_stops == 0
                || scl_rising_in_frame < 9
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

fn detect_spi(snap: &Snapshot, active: &[u8], edge_map: &[Vec<u64>], claimed: &mut [bool]) -> Vec<DetectedProtocol> {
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
        // Determine whether CS is active-low or active-high from idle level at sample 0.
        let cs_idle_high = (snap.get(0) >> cs) & 1 == 1;
        let cs_active_low = cs_idle_high;
        let is_cs_active = |sample: u64| ((snap.get(sample) >> cs) & 1 == 1) != cs_active_low;

        // Build CS-active intervals.
        let mut windows: Vec<(u64, u64)> = Vec::new();
        let mut win_start: Option<u64> = None;
        for &e in cs_edges {
            if is_cs_active(e) {
                win_start = Some(e);
            } else if let Some(s0) = win_start.take() {
                if e > s0 {
                    windows.push((s0, e));
                }
            }
        }
        if windows.is_empty() {
            continue;
        }

        // Check each other unclaimed channel as potential CLK.
        for &clk in &unclaimed {
            if clk == cs {
                continue;
            }
            let clk_edges = &edge_map[clk as usize];
            if clk_edges.len() < 16 {
                continue;
            }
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
                } else {
                    outside += 1;
                }
            }
            if inside < 16 || outside * 20 > inside {
                continue; // CLK must toggle almost exclusively during CS active
            }
            // In SPI, each CS window typically has a multiple of 16 edges (8 clock pulses per byte).
            let active_wins: Vec<usize> = per_win.into_iter().filter(|&n| n >= 16).collect();
            if active_wins.is_empty() {
                continue;
            }
            let mult16 = active_wins.iter().filter(|&&n| n % 16 == 0).count();
            if mult16 * 2 < active_wins.len() {
                continue;
            }

            // Estimate CLK frequency from median short half-period.
            let mut clk_w: Vec<u64> = clk_edges.windows(2).map(|w| w[1] - w[0]).collect();
            clk_w.sort_unstable();
            let half = clk_w[clk_w.len() / 4].max(1);
            let hz = rate / (2.0 * half as f64);

            // CPOL = clock level when CS is inactive.
            let cpol = ((snap.get(0) >> clk) & 1) as u8;

            // Find MOSI / MISO channels: unclaimed channels whose edges happen inside CS windows.
            let mut data_chs: Vec<u8> = Vec::new();
            for &dch in &unclaimed {
                if dch == cs || dch == clk {
                    continue;
                }
                let de = &edge_map[dch as usize];
                if de.is_empty() {
                    continue;
                }
                let mut d_in = 0usize;
                let mut d_out = 0usize;
                let mut wj = 0usize;
                for &e in de {
                    while wj < windows.len() && windows[wj].1 < e {
                        wj += 1;
                    }
                    if wj < windows.len() && e + half >= windows[wj].0 && e <= windows[wj].1 + half {
                        d_in += 1;
                    } else {
                        d_out += 1;
                    }
                }
                if d_in >= 2 && d_out * 10 <= d_in {
                    data_chs.push(dch);
                }
            }
            if data_chs.is_empty() {
                continue;
            }

            // Estimate CPHA: check whether data changes closer to trailing or leading clock edges.
            let first_data = data_chs[0];
            let mut near_leading = 0usize;
            let mut near_trailing = 0usize;
            let clk_m = channel_mask(clk);
            for &de in edge_map[first_data as usize].iter().take(128) {
                if let Some(ce) = snap.prev_change(clk_m, de).filter(|&ce| de - ce <= half / 2 + 1) {
                    let rising = (snap.get(ce) & clk_m) != 0;
                    let is_leading = rising == (cpol == 0);
                    if is_leading {
                        near_leading += 1;
                    } else {
                        near_trailing += 1;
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
            let score = (words as i64) * 20 + (data_chs.len() as i64) * 50 + (mult16 as i64) * 30;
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
    found.extend(detect_spi_without_cs(snap, active, edge_map, claimed));
    found
}

fn detect_spi_without_cs(
    snap: &Snapshot,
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
        if clk_edges.len() < 16 {
            continue;
        }
        let mut widths: Vec<u64> = clk_edges.windows(2).map(|w| w[1] - w[0]).collect();
        widths.sort_unstable();
        let half = widths[widths.len() / 4].max(1);
        let gap_thresh = half.saturating_mul(3).max(half + 2);

        // Segment clock edges into contiguous bursts separated by idle gaps.
        let mut bursts: Vec<&[u64]> = Vec::new();
        let mut b_start = 0usize;
        for i in 1..clk_edges.len() {
            if clk_edges[i] - clk_edges[i - 1] > gap_thresh {
                bursts.push(&clk_edges[b_start..i]);
                b_start = i;
            }
        }
        bursts.push(&clk_edges[b_start..]);

        // Measure full-period regularity and duty-cycle sanity within bursts.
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
            continue;
        }
        periods.sort_unstable();
        let med_p = periods[periods.len() / 2].max(2);
        let p_tol = (med_p / 5).max(2);
        let regular_p = periods.iter().filter(|&&p| p.abs_diff(med_p) <= p_tol).count();
        if regular_p * 100 < periods.len() * 85 {
            continue;
        }
        // Clock duty cycle should be roughly symmetric (25%..75%), rejecting narrow-pulse signals.
        let sym_w = in_burst_widths.iter().filter(|&&w| w * 4 >= med_p && w * 4 <= med_p * 3).count();
        if sym_w * 100 < in_burst_widths.len() * 80 {
            continue;
        }

        let hz = rate / med_p as f64;
        let clk_m = 1u64 << clk;
        let burst_windows: Vec<(u64, u64)> = bursts
            .iter()
            .filter(|b| b.len() >= 2)
            .map(|b| (*b.first().unwrap(), *b.last().unwrap()))
            .collect();
        if burst_windows.is_empty() {
            continue;
        }
        let has_gaps = burst_windows.len() > 1;
        let byte_aligned = has_gaps
            && bursts.iter().filter(|b| b.len() >= 16 && b.len() % 16 == 0).count() * 2 >= burst_windows.len();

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

        // Find unclaimed channels whose transitions are phase-locked to one polarity of CLK.
        let mut data_chs: Vec<(u8, bool)> = Vec::new();
        for &dch in &rem {
            if dch == clk {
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

        if data_chs.is_empty() {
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
            }
        });
        if pixels == 0 {
            continue;
        }
        // Verify rising-to-rising period inside bursts is tightly clustered around 1.25 us (0.8-2.0 us).
        let rate = snap.meta.samplerate as f64;
        let mut good_periods = 0usize;
        let mut checked = 0usize;
        let edges = &edge_map[ch as usize];
        for i in (0..edges.len().saturating_sub(2)).step_by(2) {
            let p_us = (edges[i + 2] - edges[i]) as f64 / rate * 1e6;
            if p_us < 20.0 {
                checked += 1;
                if (0.8..=2.0).contains(&p_us) {
                    good_periods += 1;
                }
            }
        }
        if checked >= 20 && good_periods * 10 >= checked * 8 {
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
        if resets >= 1 && presences >= 1 {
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
    protocols.extend(detect_spi(snap, &active, &edge_map, &mut claimed));
    protocols.extend(detect_ws2812(snap, &active, &edge_map, &mut claimed));
    protocols.extend(detect_onewire(snap, &active, &edge_map, &mut claimed));
    protocols.extend(detect_can(snap, &active, &edge_map, &mut claimed));

    // UART on remaining active channels that aren't pure clocks/PWM.
    for &ch in &active {
        if claimed[ch as usize] {
            continue;
        }
        if matches!(channels[ch as usize].activity_kind.as_str(), "Clock" | "PWM") {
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
}
