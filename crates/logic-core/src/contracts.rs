//! Cross-channel timing contract & setup/hold / handshake verifier (Feature F2).

use crate::capture::{channel_mask, Snapshot, MAX_CHANNELS};
use crate::decoders::{ClkEdge, DecoderConfig};
use serde::{Deserialize, Serialize};

pub const MAX_CONTRACT_EDGES: usize = 500_000;
pub const MAX_VIOLATIONS: usize = 500;
pub const HISTOGRAM_BINS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EdgeKind {
    Rising,
    Falling,
    Any,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TargetSearch {
    Next,
    Prev,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingContractRule {
    pub id: String,
    pub name: String,
    pub source_ch: u8,
    pub source_edge: EdgeKind,
    pub target_ch: u8,
    pub target_edge: EdgeKind,
    pub search: TargetSearch,
    #[serde(default)]
    pub qualifier_ch: Option<u8>,
    #[serde(default)]
    pub qualifier_high: bool,
    #[serde(default)]
    pub min_ns: Option<f64>,
    #[serde(default)]
    pub max_ns: Option<f64>,
    #[serde(default)]
    pub timeout_ns: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ViolationKind {
    TooShort,
    TooLong,
    Marginal,
    Unpaired,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingViolation {
    pub src_sample: u64,
    pub dst_sample: Option<u64>,
    pub delta_ns: Option<f64>,
    pub margin_ns: Option<f64>,
    pub kind: ViolationKind,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingSamplePair {
    pub src_sample: u64,
    pub dst_sample: u64,
    pub delta_ns: f64,
    pub margin_ns: f64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistogramBin {
    pub start_ns: f64,
    pub end_ns: f64,
    pub count: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingContractResult {
    pub rule_id: String,
    pub rule_name: String,
    pub source_ch: u8,
    pub target_ch: u8,
    pub total_pairs: u64,
    pub passed: u64,
    pub failed: u64,
    pub marginal: u64,
    pub unpaired: u64,
    pub quantum_ns: f64,
    pub quantization_warning: Option<String>,
    pub min_ns: Option<f64>,
    pub p5_ns: Option<f64>,
    pub median_ns: Option<f64>,
    pub p95_ns: Option<f64>,
    pub max_ns: Option<f64>,
    pub worst_margin_ns: Option<f64>,
    pub worst_pair: Option<TimingSamplePair>,
    pub histogram_bins: Vec<HistogramBin>,
    pub violations: Vec<TimingViolation>,
    pub truncated: bool,
}

fn empty_result(rule: &TimingContractRule, quantum_ns: f64, warning: Option<String>) -> TimingContractResult {
    TimingContractResult {
        rule_id: rule.id.clone(),
        rule_name: rule.name.clone(),
        source_ch: rule.source_ch,
        target_ch: rule.target_ch,
        total_pairs: 0,
        passed: 0,
        failed: 0,
        marginal: 0,
        unpaired: 0,
        quantum_ns,
        quantization_warning: warning,
        min_ns: None,
        p5_ns: None,
        median_ns: None,
        p95_ns: None,
        max_ns: None,
        worst_margin_ns: None,
        worst_pair: None,
        histogram_bins: Vec::new(),
        violations: Vec::new(),
        truncated: false,
    }
}

fn sanitize_bound(v: Option<f64>) -> (Option<f64>, bool) {
    match v {
        None => (None, false),
        Some(x) if x.is_finite() && x >= 0.0 => (Some(x), false),
        Some(_) => (None, true),
    }
}

fn bound_quantization_warning(
    min_ns: Option<f64>,
    max_ns: Option<f64>,
    invalid_bound: bool,
    inverted_bounds: bool,
    quantum_ns: f64,
) -> Option<String> {
    if invalid_bound {
        return Some("Rule contains an invalid (negative or non-finite) timing bound; ignored.".into());
    }
    if inverted_bounds {
        return Some("Minimum timing bound exceeds maximum timing bound; no value can satisfy both.".into());
    }
    if quantum_ns <= 0.0 {
        return None;
    }
    let tightest_bound = match (min_ns, max_ns) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    if let Some(b) = tightest_bound {
        if b < quantum_ns {
            return Some(format!(
                "Bound ({b:.1} ns) is < 1 sample period ({quantum_ns:.1} ns); resolution is ±{quantum_ns:.1} ns."
            ));
        }
        if b < 2.0 * quantum_ns {
            return Some(format!(
                "Bound ({b:.1} ns) is < 2× sample period ({:.1} ns); ±1 sample quantization ({quantum_ns:.1} ns) may trigger marginal or false failures.",
                2.0 * quantum_ns
            ));
        }
    }
    None
}

#[inline]
fn matches_edge(snap: &Snapshot, idx: u64, mask: u64, kind: EdgeKind) -> bool {
    if idx == 0 || idx >= snap.len {
        return false;
    }
    let cur = snap.get(idx);
    let prev = snap.get(idx - 1);
    if (cur ^ prev) & mask == 0 {
        return false;
    }
    match kind {
        EdgeKind::Any => true,
        EdgeKind::Rising => (cur & mask) != 0,
        EdgeKind::Falling => (cur & mask) == 0,
    }
}

fn find_next_edge(snap: &Snapshot, from: u64, mask: u64, kind: EdgeKind) -> Option<u64> {
    let t1 = snap.next_change(mask, from)?;
    if matches_edge(snap, t1, mask, kind) {
        return Some(t1);
    }
    let t2 = snap.next_change(mask, t1)?;
    if matches_edge(snap, t2, mask, kind) {
        Some(t2)
    } else {
        None
    }
}

fn find_prev_edge(snap: &Snapshot, from: u64, mask: u64, kind: EdgeKind) -> Option<u64> {
    if from == 0 || snap.len < 2 {
        return None;
    }
    let t1 = snap.prev_change(mask, from)?;
    if matches_edge(snap, t1, mask, kind) {
        return Some(t1);
    }
    if t1 <= 1 {
        return None;
    }
    let t2 = snap.prev_change(mask, t1 - 1)?;
    if matches_edge(snap, t2, mask, kind) {
        Some(t2)
    } else {
        None
    }
}

fn percentile_sorted(sorted: &[f64], q: f64) -> f64 {
    debug_assert!(!sorted.is_empty());
    if sorted.len() == 1 {
        return sorted[0];
    }
    let pos = q.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = pos - lo as f64;
        sorted[lo] * (1.0 - frac) + sorted[hi] * frac
    }
}

fn build_histogram(sorted: &[f64], quantum_ns: f64) -> Vec<HistogramBin> {
    if sorted.is_empty() {
        return Vec::new();
    }
    let lo_v = sorted[0];
    let hi_v = *sorted.last().unwrap();
    let (span_lo, span_hi) = if (hi_v - lo_v).abs() < 1e-9 {
        let half = quantum_ns.max(1.0) * 0.5;
        let a = (lo_v - half).max(0.0);
        let b = lo_v + half;
        if (b - a).abs() < 1e-9 {
            (lo_v, lo_v + 1.0)
        } else {
            (a, b)
        }
    } else {
        (lo_v, hi_v)
    };
    let bin_w = (span_hi - span_lo) / HISTOGRAM_BINS as f64;
    let mut counts = [0u64; HISTOGRAM_BINS];
    for &d in sorted {
        let idx = ((d - span_lo) / bin_w)
            .floor()
            .clamp(0.0, (HISTOGRAM_BINS - 1) as f64) as usize;
        counts[idx] += 1;
    }
    (0..HISTOGRAM_BINS)
        .map(|i| {
            let start_ns = span_lo + i as f64 * bin_w;
            let end_ns = if i + 1 == HISTOGRAM_BINS {
                span_hi
            } else {
                span_lo + (i + 1) as f64 * bin_w
            };
            HistogramBin {
                start_ns,
                end_ns,
                count: counts[i],
            }
        })
        .collect()
}

pub fn evaluate_timing_contracts(
    snap: &Snapshot,
    rules: &[TimingContractRule],
    start_sample: Option<u64>,
    end_sample: Option<u64>,
) -> Vec<TimingContractResult> {
    rules
        .iter()
        .map(|rule| evaluate_one(snap, rule, start_sample, end_sample))
        .collect()
}

fn evaluate_one(
    snap: &Snapshot,
    rule: &TimingContractRule,
    start_sample: Option<u64>,
    end_sample: Option<u64>,
) -> TimingContractResult {
    let rate = snap.meta.samplerate;
    let quantum_ns = if rate > 0 { 1e9 / rate as f64 } else { 0.0 };

    let (min_ns, min_bad) = sanitize_bound(rule.min_ns);
    let (max_ns, max_bad) = sanitize_bound(rule.max_ns);
    let (timeout_ns_raw, to_bad) = sanitize_bound(rule.timeout_ns);
    let timeout_ns = timeout_ns_raw.filter(|&x| x > 0.0);
    let invalid_bound = min_bad || max_bad || to_bad;
    let inverted_bounds = matches!((min_ns, max_ns), (Some(mn), Some(mx)) if mn > mx);
    let static_warning = bound_quantization_warning(min_ns, max_ns, invalid_bound, inverted_bounds, quantum_ns);

    if rate == 0 {
        return empty_result(
            rule,
            0.0,
            Some("Sample rate is 0 Hz; cannot evaluate timing bounds in nanoseconds.".into()),
        );
    }

    let ch_cap = snap.meta.channels.min(MAX_CHANNELS) as u8;
    if rule.source_ch >= ch_cap || rule.target_ch >= ch_cap {
        return empty_result(
            rule,
            quantum_ns,
            Some("Source or target channel out of range for capture.".into()),
        );
    }
    if rule.qualifier_ch.is_some_and(|q| q >= ch_cap) {
        return empty_result(
            rule,
            quantum_ns,
            Some("Qualifier channel out of range for capture.".into()),
        );
    }

    let hi = end_sample.unwrap_or(snap.len).min(snap.len);
    let lo = start_sample.unwrap_or(0);
    if snap.len < 2 || lo >= hi {
        return empty_result(rule, quantum_ns, static_warning);
    }

    let src_mask = channel_mask(rule.source_ch);
    let dst_mask = channel_mask(rule.target_ch);
    let qual_mask = rule.qualifier_ch.map(channel_mask);
    let qual_ok = |v: u64| -> bool {
        rule.qualifier_ch
            .map_or(true, |q| ((v >> q) & 1 != 0) == rule.qualifier_high)
    };
    let delta_ns = |a: u64, b: u64| -> f64 { (a.abs_diff(b) as f64) * 1e9 / rate as f64 };

    let mut total_pairs = 0u64;
    let mut passed = 0u64;
    let mut failed = 0u64;
    let mut marginal = 0u64;
    let mut unpaired = 0u64;
    let mut truncated = false;
    let mut near_violated_quant = false;
    let mut quant_margin_ns: Option<f64> = None;
    let mut worst_margin_ns: Option<f64> = None;
    let mut worst_pair: Option<TimingSamplePair> = None;
    let mut deltas: Vec<f64> = Vec::new();
    let mut violations: Vec<TimingViolation> = Vec::new();
    let mut source_edges_seen = 0usize;

    let mut push_violation = |v: TimingViolation, trunc: &mut bool| {
        if violations.len() < MAX_VIOLATIONS {
            violations.push(v);
        } else {
            *trunc = true;
        }
    };

    let mut pos = lo.saturating_sub(1);
    while let Some(e) = snap.next_change(src_mask, pos) {
        if e >= hi {
            break;
        }
        pos = e;
        let cur = snap.get(e);
        let is_rising = (cur & src_mask) != 0;
        let edge_match = match rule.source_edge {
            EdgeKind::Rising => is_rising,
            EdgeKind::Falling => !is_rising,
            EdgeKind::Any => true,
        };
        if !edge_match || !qual_ok(cur) {
            continue;
        }

        source_edges_seen += 1;
        if source_edges_seen > MAX_CONTRACT_EDGES {
            truncated = true;
            break;
        }

        let target_opt = match rule.search {
            TargetSearch::Next => {
                let mut cand = if rule.source_ch != rule.target_ch
                    && matches_edge(snap, e, dst_mask, rule.target_edge)
                {
                    Some(e)
                } else {
                    find_next_edge(snap, e, dst_mask, rule.target_edge)
                };
                if let (Some(d), Some(to)) = (cand, timeout_ns) {
                    if delta_ns(e, d) > to {
                        cand = None;
                    }
                }
                if let Some(qm) = qual_mask {
                    if let Some(qe) = snap.next_change(qm, e) {
                        if cand.is_none() || cand.is_some_and(|d| qe < d) {
                            if timeout_ns.is_some_and(|to| delta_ns(e, qe) > to) {
                                unpaired += 1;
                                push_violation(
                                    TimingViolation {
                                        src_sample: e,
                                        dst_sample: None,
                                        delta_ns: None,
                                        margin_ns: None,
                                        kind: ViolationKind::Unpaired,
                                    },
                                    &mut truncated,
                                );
                            }
                            continue;
                        }
                    }
                }
                let Some(d) = cand else {
                    unpaired += 1;
                    push_violation(
                        TimingViolation {
                            src_sample: e,
                            dst_sample: None,
                            delta_ns: None,
                            margin_ns: None,
                            kind: ViolationKind::Unpaired,
                        },
                        &mut truncated,
                    );
                    continue;
                };
                if let Some(next_src) = find_next_edge(snap, e, src_mask, rule.source_edge) {
                    if qual_ok(snap.get(next_src))
                        && (next_src < d || (rule.source_ch != rule.target_ch && next_src == d))
                    {
                        unpaired += 1;
                        push_violation(
                            TimingViolation {
                                src_sample: e,
                                dst_sample: None,
                                delta_ns: None,
                                margin_ns: None,
                                kind: ViolationKind::Unpaired,
                            },
                            &mut truncated,
                        );
                        continue;
                    }
                }
                Some(d)
            }
            TargetSearch::Prev => {
                let mut cand = if rule.source_ch != rule.target_ch
                    && matches_edge(snap, e, dst_mask, rule.target_edge)
                {
                    Some(e)
                } else {
                    find_prev_edge(snap, e.saturating_sub(1), dst_mask, rule.target_edge)
                };
                if let (Some(d), Some(to)) = (cand, timeout_ns) {
                    if delta_ns(d, e) > to {
                        cand = None;
                    }
                }
                if let Some(qm) = qual_mask {
                    if let Some(qs) = snap.prev_change(qm, e) {
                        if cand.is_none() || cand.is_some_and(|d| qs > d) {
                            if timeout_ns.is_some_and(|to| delta_ns(qs, e) > to) {
                                unpaired += 1;
                                push_violation(
                                    TimingViolation {
                                        src_sample: e,
                                        dst_sample: None,
                                        delta_ns: None,
                                        margin_ns: None,
                                        kind: ViolationKind::Unpaired,
                                    },
                                    &mut truncated,
                                );
                            }
                            continue;
                        }
                    }
                }
                let Some(d) = cand else {
                    unpaired += 1;
                    push_violation(
                        TimingViolation {
                            src_sample: e,
                            dst_sample: None,
                            delta_ns: None,
                            margin_ns: None,
                            kind: ViolationKind::Unpaired,
                        },
                        &mut truncated,
                    );
                    continue;
                };
                if let Some(prev_src) = find_prev_edge(snap, e.saturating_sub(1), src_mask, rule.source_edge) {
                    if prev_src > d || (rule.source_ch != rule.target_ch && prev_src == d) {
                        unpaired += 1;
                        push_violation(
                            TimingViolation {
                                src_sample: e,
                                dst_sample: None,
                                delta_ns: None,
                                margin_ns: None,
                                kind: ViolationKind::Unpaired,
                            },
                            &mut truncated,
                        );
                        continue;
                    }
                }
                Some(d)
            }
        };

        let Some(d) = target_opt else { continue };
        let dt = delta_ns(e, d);
        deltas.push(dt);
        total_pairs += 1;

        let margin_opt = match (min_ns, max_ns) {
            (Some(mn), Some(mx)) => Some((dt - mn).min(mx - dt)),
            (Some(mn), None) => Some(dt - mn),
            (None, Some(mx)) => Some(mx - dt),
            (None, None) => None,
        };

        if let Some(margin) = margin_opt {
            if worst_margin_ns.map_or(true, |cur| margin < cur) {
                worst_margin_ns = Some(margin);
                worst_pair = Some(TimingSamplePair {
                    src_sample: e,
                    dst_sample: d,
                    delta_ns: dt,
                    margin_ns: margin,
                });
            }
            let mut record_quant_margin = |m: f64| {
                let norm = if m == 0.0 { 0.0 } else { m };
                if quant_margin_ns.map_or(true, |cur| {
                    norm.abs() < cur.abs() || (norm.abs() == cur.abs() && norm < cur)
                }) {
                    quant_margin_ns = Some(norm);
                }
            };
            if min_ns.is_some_and(|mn| dt < mn) {
                failed += 1;
                if margin < 0.0 && margin >= -quantum_ns {
                    near_violated_quant = true;
                    record_quant_margin(margin);
                }
                push_violation(
                    TimingViolation {
                        src_sample: e,
                        dst_sample: Some(d),
                        delta_ns: Some(dt),
                        margin_ns: Some(margin),
                        kind: ViolationKind::TooShort,
                    },
                    &mut truncated,
                );
            } else if max_ns.is_some_and(|mx| dt > mx) {
                failed += 1;
                if margin < 0.0 && margin >= -quantum_ns {
                    near_violated_quant = true;
                    record_quant_margin(margin);
                }
                push_violation(
                    TimingViolation {
                        src_sample: e,
                        dst_sample: Some(d),
                        delta_ns: Some(dt),
                        margin_ns: Some(margin),
                        kind: ViolationKind::TooLong,
                    },
                    &mut truncated,
                );
            } else if margin <= quantum_ns {
                marginal += 1;
                record_quant_margin(margin);
                push_violation(
                    TimingViolation {
                        src_sample: e,
                        dst_sample: Some(d),
                        delta_ns: Some(dt),
                        margin_ns: Some(margin),
                        kind: ViolationKind::Marginal,
                    },
                    &mut truncated,
                );
            } else {
                passed += 1;
            }
        } else {
            passed += 1;
        }
    }

    let (res_min, res_p5, res_med, res_p95, res_max, histogram_bins) = if deltas.is_empty() {
        (None, None, None, None, None, Vec::new())
    } else {
        deltas.sort_by(f64::total_cmp);
        let mn = deltas[0];
        let mx = *deltas.last().unwrap();
        let p5 = percentile_sorted(&deltas, 0.05);
        let med = percentile_sorted(&deltas, 0.50);
        let p95 = percentile_sorted(&deltas, 0.95);
        let bins = build_histogram(&deltas, quantum_ns);
        (Some(mn), Some(p5), Some(med), Some(p95), Some(mx), bins)
    };

    let quantization_warning = static_warning.or_else(|| {
        if marginal > 0 || near_violated_quant {
            let w = quant_margin_ns.unwrap_or(0.0);
            let w = if w == 0.0 { 0.0 } else { w };
            Some(format!(
                "Tightest margin ({w:.1} ns) is within ±1 sample period (±{quantum_ns:.1} ns); sample at a higher rate for confidence."
            ))
        } else {
            None
        }
    });

    TimingContractResult {
        rule_id: rule.id.clone(),
        rule_name: rule.name.clone(),
        source_ch: rule.source_ch,
        target_ch: rule.target_ch,
        total_pairs,
        passed,
        failed,
        marginal,
        unpaired,
        quantum_ns,
        quantization_warning,
        min_ns: res_min,
        p5_ns: res_p5,
        median_ns: res_med,
        p95_ns: res_p95,
        max_ns: res_max,
        worst_margin_ns,
        worst_pair,
        histogram_bins,
        violations,
        truncated,
    }
}

fn estimate_half_period_ns(snap: &Snapshot, clk_ch: u8) -> Option<f64> {
    let rate = snap.meta.samplerate;
    if rate == 0 || snap.len < 2 || clk_ch as usize >= snap.meta.channels.min(MAX_CHANNELS) {
        return None;
    }
    let mask = channel_mask(clk_ch);
    let mut pos = 0u64;
    let mut edges = Vec::with_capacity(64);
    while edges.len() < 64 {
        let Some(e) = snap.next_change(mask, pos) else { break };
        edges.push(e);
        pos = e;
    }
    if edges.len() < 2 {
        return None;
    }
    let mut widths: Vec<u64> = edges.windows(2).map(|w| w[1] - w[0]).collect();
    widths.sort_unstable();
    let half = widths[widths.len() / 4].max(1);
    Some(half as f64 * 1e9 / rate as f64)
}

pub fn suggest_timing_contracts(
    snap: &Snapshot,
    decoders: &[(u32, DecoderConfig)],
) -> Vec<TimingContractRule> {
    let mut sorted: Vec<&(u32, DecoderConfig)> = decoders.iter().collect();
    sorted.sort_by_key(|(id, _)| *id);

    let mut rules = Vec::new();
    for (id, cfg) in sorted {
        match cfg {
            DecoderConfig::Spi(c) => {
                let sample_edge = if (c.cpol & 1) == (c.cpha & 1) {
                    EdgeKind::Rising
                } else {
                    EdgeKind::Falling
                };
                let half = estimate_half_period_ns(snap, c.clk);
                let data_min = half.map_or(100.0, |h| (h * 0.4).clamp(20.0, 250.0)).round();
                let data_to = half.map_or(2000.0, |h| (h * 8.0).max(2000.0)).round();
                let qual_ch = c.cs;
                let qual_high = !c.cs_active_low;

                if let Some(mosi) = c.mosi {
                    rules.push(TimingContractRule {
                        id: format!("spi-{id}-mosi-setup"),
                        name: format!("SPI #{id} MOSI Setup"),
                        source_ch: mosi,
                        source_edge: EdgeKind::Any,
                        target_ch: c.clk,
                        target_edge: sample_edge,
                        search: TargetSearch::Next,
                        qualifier_ch: qual_ch,
                        qualifier_high: qual_high,
                        min_ns: Some(data_min),
                        max_ns: None,
                        timeout_ns: Some(data_to),
                    });
                    rules.push(TimingContractRule {
                        id: format!("spi-{id}-mosi-hold"),
                        name: format!("SPI #{id} MOSI Hold"),
                        source_ch: mosi,
                        source_edge: EdgeKind::Any,
                        target_ch: c.clk,
                        target_edge: sample_edge,
                        search: TargetSearch::Prev,
                        qualifier_ch: qual_ch,
                        qualifier_high: qual_high,
                        min_ns: Some(data_min),
                        max_ns: None,
                        timeout_ns: Some(data_to),
                    });
                }
                if let Some(miso) = c.miso {
                    rules.push(TimingContractRule {
                        id: format!("spi-{id}-miso-setup"),
                        name: format!("SPI #{id} MISO Setup"),
                        source_ch: miso,
                        source_edge: EdgeKind::Any,
                        target_ch: c.clk,
                        target_edge: sample_edge,
                        search: TargetSearch::Next,
                        qualifier_ch: qual_ch,
                        qualifier_high: qual_high,
                        min_ns: Some(data_min),
                        max_ns: None,
                        timeout_ns: Some(data_to),
                    });
                }
                if let Some(cs) = c.cs {
                    let cs_assert = if c.cs_active_low { EdgeKind::Falling } else { EdgeKind::Rising };
                    let cs_deassert = if c.cs_active_low { EdgeKind::Rising } else { EdgeKind::Falling };
                    let cs_min = half.map_or(100.0, |h| (h * 0.5).clamp(25.0, 500.0)).round();
                    let cs_to = half.map_or(5000.0, |h| (h * 16.0).max(5000.0)).round();
                    rules.push(TimingContractRule {
                        id: format!("spi-{id}-cs-setup"),
                        name: format!("SPI #{id} CS Setup"),
                        source_ch: cs,
                        source_edge: cs_assert,
                        target_ch: c.clk,
                        target_edge: if c.cpha == 0 { sample_edge } else { EdgeKind::Any },
                        search: TargetSearch::Next,
                        qualifier_ch: None,
                        qualifier_high: false,
                        min_ns: Some(cs_min),
                        max_ns: None,
                        timeout_ns: Some(cs_to),
                    });
                    rules.push(TimingContractRule {
                        id: format!("spi-{id}-cs-hold"),
                        name: format!("SPI #{id} CS Hold"),
                        source_ch: cs,
                        source_edge: cs_deassert,
                        target_ch: c.clk,
                        target_edge: EdgeKind::Any,
                        search: TargetSearch::Prev,
                        qualifier_ch: None,
                        qualifier_high: false,
                        min_ns: Some(cs_min),
                        max_ns: None,
                        timeout_ns: Some(cs_to),
                    });
                }
            }
            DecoderConfig::I2c(c) => {
                let half = estimate_half_period_ns(snap, c.scl);
                let sda_min = half
                    .map_or(100.0, |h| if h > 1000.0 { 100.0 } else { (h * 0.16).clamp(50.0, 250.0) })
                    .round();
                let scl_low_min = half
                    .map_or(500.0, |h| if h < 1300.0 { (h * 0.4).max(200.0) } else { 1300.0 })
                    .round();
                rules.push(TimingContractRule {
                    id: format!("i2c-{id}-sda-setup"),
                    name: format!("I²C #{id} SDA Setup (tSU;DAT)"),
                    source_ch: c.sda,
                    source_edge: EdgeKind::Any,
                    target_ch: c.scl,
                    target_edge: EdgeKind::Rising,
                    search: TargetSearch::Next,
                    qualifier_ch: Some(c.scl),
                    qualifier_high: false,
                    min_ns: Some(sda_min),
                    max_ns: None,
                    timeout_ns: Some(100_000.0),
                });
                rules.push(TimingContractRule {
                    id: format!("i2c-{id}-sda-hold"),
                    name: format!("I²C #{id} SDA Hold (tHD;DAT)"),
                    source_ch: c.sda,
                    source_edge: EdgeKind::Any,
                    target_ch: c.scl,
                    target_edge: EdgeKind::Falling,
                    search: TargetSearch::Prev,
                    qualifier_ch: Some(c.scl),
                    qualifier_high: false,
                    min_ns: Some(0.0),
                    max_ns: None,
                    timeout_ns: Some(100_000.0),
                });
                rules.push(TimingContractRule {
                    id: format!("i2c-{id}-scl-low"),
                    name: format!("I²C #{id} SCL Low (tLOW)"),
                    source_ch: c.scl,
                    source_edge: EdgeKind::Falling,
                    target_ch: c.scl,
                    target_edge: EdgeKind::Rising,
                    search: TargetSearch::Next,
                    qualifier_ch: None,
                    qualifier_high: false,
                    min_ns: Some(scl_low_min),
                    max_ns: None,
                    timeout_ns: Some(100_000.0),
                });
            }
            DecoderConfig::Parallel(c) => {
                if let Some(clk) = c.clk {
                    let clk_edge = match c.clk_edge {
                        ClkEdge::Rising => EdgeKind::Rising,
                        ClkEdge::Falling => EdgeKind::Falling,
                        ClkEdge::Both => EdgeKind::Any,
                    };
                    let half = estimate_half_period_ns(snap, clk);
                    let par_min = half.map_or(100.0, |h| (h * 0.3).clamp(20.0, 250.0)).round();
                    let par_to = half.map_or(5000.0, |h| (h * 16.0).max(5000.0)).round();
                    let qual_ch = c.enable;
                    let qual_high = !c.enable_active_low;

                    let mut seen_ch = Vec::new();
                    for &ch in &c.channels {
                        if ch as usize >= MAX_CHANNELS || seen_ch.contains(&ch) {
                            continue;
                        }
                        seen_ch.push(ch);
                        rules.push(TimingContractRule {
                            id: format!("par-{id}-d{ch}-setup"),
                            name: format!("Parallel #{id} D{ch} Setup"),
                            source_ch: ch,
                            source_edge: EdgeKind::Any,
                            target_ch: clk,
                            target_edge: clk_edge,
                            search: TargetSearch::Next,
                            qualifier_ch: qual_ch,
                            qualifier_high: qual_high,
                            min_ns: Some(par_min),
                            max_ns: None,
                            timeout_ns: Some(par_to),
                        });
                        rules.push(TimingContractRule {
                            id: format!("par-{id}-d{ch}-hold"),
                            name: format!("Parallel #{id} D{ch} Hold"),
                            source_ch: ch,
                            source_edge: EdgeKind::Any,
                            target_ch: clk,
                            target_edge: clk_edge,
                            search: TargetSearch::Prev,
                            qualifier_ch: qual_ch,
                            qualifier_high: qual_high,
                            min_ns: Some(par_min),
                            max_ns: None,
                            timeout_ns: Some(par_to),
                        });
                    }
                    if let Some(en) = c.enable {
                        let en_assert = if c.enable_active_low {
                            EdgeKind::Falling
                        } else {
                            EdgeKind::Rising
                        };
                        rules.push(TimingContractRule {
                            id: format!("par-{id}-en-setup"),
                            name: format!("Parallel #{id} Enable Setup"),
                            source_ch: en,
                            source_edge: en_assert,
                            target_ch: clk,
                            target_edge: clk_edge,
                            search: TargetSearch::Next,
                            qualifier_ch: None,
                            qualifier_high: false,
                            min_ns: Some(par_min),
                            max_ns: None,
                            timeout_ns: Some(par_to),
                        });
                    }
                }
            }
            DecoderConfig::Uart(c) => {
                if c.baud > 0.0 && c.baud.is_finite() {
                    let bit_ns = 1e9 / c.baud;
                    let start_edge = if c.invert { EdgeKind::Rising } else { EdgeKind::Falling };
                    let end_edge = if c.invert { EdgeKind::Falling } else { EdgeKind::Rising };
                    let data_bits = c.data_bits.max(5) as f64;
                    rules.push(TimingContractRule {
                        id: format!("uart-{id}-start-data-low"),
                        name: format!("UART #{id} Start-to-High Span"),
                        source_ch: c.channel,
                        source_edge: start_edge,
                        target_ch: c.channel,
                        target_edge: end_edge,
                        search: TargetSearch::Next,
                        qualifier_ch: None,
                        qualifier_high: false,
                        min_ns: Some((bit_ns * 0.90).round()),
                        max_ns: Some((bit_ns * (1.0 + data_bits + 0.5)).round()),
                        timeout_ns: Some((bit_ns * (2.0 + data_bits)).round()),
                    });
                }
            }
            _ => {}
        }
    }
    rules
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Capture;
    use crate::decoders::{Format, I2cConfig, ParallelConfig, SpiConfig, UartConfig};
    use crate::devices::demo;

    fn snap_from(rate: u64, samples: &[u16], channels: usize) -> Snapshot {
        let cap = Capture::new(rate, channels);
        if channels <= 8 {
            let bytes: Vec<u8> = samples.iter().map(|&v| v as u8).collect();
            cap.append(&bytes);
        } else {
            let mut bytes = Vec::with_capacity(samples.len() * 2);
            for &v in samples {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            cap.append(&bytes);
        }
        cap.snapshot()
    }

    fn base_rule(id: &str) -> TimingContractRule {
        TimingContractRule {
            id: id.into(),
            name: id.into(),
            source_ch: 0,
            source_edge: EdgeKind::Rising,
            target_ch: 1,
            target_edge: EdgeKind::Rising,
            search: TargetSearch::Next,
            qualifier_ch: None,
            qualifier_high: false,
            min_ns: None,
            max_ns: None,
            timeout_ns: None,
        }
    }

    #[test]
    fn next_and_prev_edge_detection_and_zero_ns_simultaneous() {
        // 100 MHz -> 10 ns/sample
        // D0 rises at sample 2 and sample 6; D1 rises at sample 2 (0 ns!) and falls at sample 4, rises at 8
        let mut s = vec![0u16; 12];
        for i in 2..12 {
            s[i] |= 1; // D0 high from 2..12? Let's make D0 pulse 2..4 and 6..12
        }
        s[4] &= !1;
        s[5] &= !1;
        // D1 rises at 2, falls at 4, rises at 8
        s[2] |= 2;
        s[3] |= 2;
        for i in 8..12 {
            s[i] |= 2;
        }
        let snap = snap_from(100_000_000, &s, 8);

        let mut r = base_rule("simul");
        r.min_ns = Some(5.0);
        let res = &evaluate_timing_contracts(&snap, &[r], None, None)[0];
        // Pair 1: D0 rise @ 2 -> D1 rise @ 2 => 0 ns (TooShort)
        // Pair 2: D0 rise @ 6 -> D1 rise @ 8 => 20 ns (Passed, margin = 15 ns > 10 ns)
        assert_eq!(res.total_pairs, 2);
        assert_eq!(res.failed, 1);
        assert_eq!(res.passed, 1);
        assert_eq!(res.min_ns, Some(0.0));
        assert_eq!(res.max_ns, Some(20.0));
        assert_eq!(res.violations[0].kind, ViolationKind::TooShort);
        assert_eq!(res.violations[0].src_sample, 2);
        assert_eq!(res.violations[0].dst_sample, Some(2));
        assert_eq!(res.violations[0].delta_ns, Some(0.0));

        // Prev search from D0 fall @ 4 -> D1 fall @ 4 (0 ns) and D0 rise @ 6 -> D1 fall @ 4 (20 ns)
        let mut r_prev = base_rule("prev");
        r_prev.source_edge = EdgeKind::Falling;
        r_prev.target_edge = EdgeKind::Falling;
        r_prev.search = TargetSearch::Prev;
        let res_prev = &evaluate_timing_contracts(&snap, &[r_prev], None, None)[0];
        assert_eq!(res_prev.total_pairs, 1);
        assert_eq!(res_prev.min_ns, Some(0.0));
    }

    #[test]
    fn same_channel_pulse_and_period_never_self_match() {
        // 100 MHz (10 ns/sample). D0 high on [2, 5) (30 ns) and [8, 12) (40 ns).
        let mut s = vec![0u16; 16];
        for i in 2..5 {
            s[i] = 1;
        }
        for i in 8..12 {
            s[i] = 1;
        }
        let snap = snap_from(100_000_000, &s, 8);

        let mut pulse = base_rule("pulse");
        pulse.target_ch = 0;
        pulse.target_edge = EdgeKind::Falling;
        let res_pulse = &evaluate_timing_contracts(&snap, &[pulse], None, None)[0];
        assert_eq!(res_pulse.total_pairs, 2);
        assert_eq!(res_pulse.min_ns, Some(30.0));
        assert_eq!(res_pulse.max_ns, Some(40.0));

        let mut period = base_rule("period");
        period.target_ch = 0;
        period.target_edge = EdgeKind::Rising;
        let res_per = &evaluate_timing_contracts(&snap, &[period], None, None)[0];
        // Rise @ 2 -> Rise @ 8 (60 ns); Rise @ 8 -> None (unpaired)
        assert_eq!(res_per.total_pairs, 1);
        assert_eq!(res_per.unpaired, 1);
        assert_eq!(res_per.min_ns, Some(60.0));

        let mut prev_rise = base_rule("prev-rise");
        prev_rise.source_edge = EdgeKind::Falling;
        prev_rise.target_ch = 0;
        prev_rise.target_edge = EdgeKind::Rising;
        prev_rise.search = TargetSearch::Prev;
        let res_pr = &evaluate_timing_contracts(&snap, &[prev_rise], None, None)[0];
        assert_eq!(res_pr.total_pairs, 2);
        assert_eq!(res_pr.min_ns, Some(30.0));
        assert_eq!(res_pr.max_ns, Some(40.0));
    }

    #[test]
    fn qualifier_gating_spi_and_i2c_excludes_idle_and_start_stop() {
        // 100 MHz (10 ns/sample).
        // D0 = MOSI, D1 = CLK, D2 = CS (active low).
        // While CS is High (0..4, 15..20): MOSI toggles at 1, 2, 16 (must be ignored!).
        // CS falls at 4. MOSI toggles at 5 -> CLK rises at 8 (30 ns setup).
        // MOSI stays steady until CS rises at 15 (no false unpaired!).
        let mut s = vec![0b100u16; 20]; // D2=CS high
        s[1] |= 0b001; // idle toggle
        s[2] &= !0b001; // idle toggle
        for i in 4..15 {
            s[i] &= !0b100; // CS low
        }
        for i in 5..15 {
            s[i] |= 0b001; // MOSI high from 5..15
        }
        for i in 8..12 {
            s[i] |= 0b010; // CLK high 8..12
        }
        s[16] |= 0b001; // idle toggle after CS high
        let snap = snap_from(100_000_000, &s, 8);

        let mut setup = base_rule("spi-setup");
        setup.source_ch = 0;
        setup.source_edge = EdgeKind::Any;
        setup.target_ch = 1;
        setup.target_edge = EdgeKind::Rising;
        setup.qualifier_ch = Some(2);
        setup.qualifier_high = false;
        setup.min_ns = Some(20.0);

        let mut hold = setup.clone();
        hold.id = "spi-hold".into();
        hold.search = TargetSearch::Prev;

        let res = evaluate_timing_contracts(&snap, &[setup, hold], None, None);
        assert_eq!(res[0].total_pairs, 1);
        assert_eq!(res[0].unpaired, 0);
        assert_eq!(res[0].min_ns, Some(30.0));
        // Hold: MOSI changed at 5 before first CLK at 8 inside CS window -> skipped cleanly, 0 unpaired!
        assert_eq!(res[1].total_pairs, 0);
        assert_eq!(res[1].unpaired, 0);
    }

    #[test]
    fn unpaired_timeout_capture_end_and_source_preemption() {
        // 100 MHz (10 ns/sample).
        // D0 rises at 2, 5 (preempts 2 before D1 @ 8), and 12 (capture ends with no D1).
        // D0 also rises at 10 -> D1 @ 18 if timeout is 50 ns -> unpaired due to timeout.
        let mut s = vec![0u16; 22];
        s[2] |= 1;
        s[5] |= 1;
        s[6] |= 1;
        s[8] |= 2;
        s[10] |= 1;
        s[18] |= 2;
        s[20] |= 1;
        let snap = snap_from(100_000_000, &s, 8);

        let mut r = base_rule("unpaired-cases");
        r.timeout_ns = Some(50.0);
        let res = &evaluate_timing_contracts(&snap, &[r], None, None)[0];
        // Source rises:
        // @2 -> next D0 rise @5 < D1 @8 -> Unpaired (preemption)
        // @5 -> D1 @8 (30 ns <= 50 ns) -> Paired
        // @10 -> D1 @18 (80 ns > 50 ns timeout) -> Unpaired
        // @20 -> no D1 before capture end -> Unpaired
        assert_eq!(res.total_pairs, 1);
        assert_eq!(res.unpaired, 3);
        assert_eq!(res.violations.len(), 3);
        assert!(res.violations.iter().all(|v| v.kind == ViolationKind::Unpaired));
    }

    #[test]
    fn quantization_guardrail_marginal_and_warnings() {
        // 10 MHz -> quantum = 100 ns.
        // Pair 1: dt = 100 ns, Pair 2: dt = 200 ns, Pair 3: dt = 400 ns.
        let mut s = vec![0u16; 25];
        s[1] |= 1;
        s[2] |= 2; // dt = 100 ns
        s[5] |= 1;
        s[7] |= 2; // dt = 200 ns
        s[10] |= 1;
        s[14] |= 2; // dt = 400 ns
        let snap = snap_from(10_000_000, &s, 8);

        let mut r = base_rule("quant");
        r.min_ns = Some(150.0); // < 2 * 100 ns -> sub-2x warning!
        r.max_ns = Some(300.0);
        let res = &evaluate_timing_contracts(&snap, &[r], None, None)[0];
        // 100 ns -> TooShort (margin = -50 ns, within -100 ns)
        // 200 ns -> Marginal (margin = +50 ns <= 100 ns)
        // 400 ns -> TooLong (margin = -100 ns)
        assert_eq!(res.total_pairs, 3);
        assert_eq!(res.failed, 2);
        assert_eq!(res.marginal, 1);
        assert_eq!(res.passed, 0);
        assert_eq!(res.worst_margin_ns, Some(-100.0));
        assert!(res.worst_pair.is_some());
        assert!(res.quantization_warning.as_deref().unwrap().contains("2×"));

        // Bound < 1 * quantum_ns
        let mut r_sub1 = base_rule("sub1");
        r_sub1.min_ns = Some(50.0);
        let res_sub1 = &evaluate_timing_contracts(&snap, &[r_sub1], None, None)[0];
        assert!(res_sub1.quantization_warning.as_deref().unwrap().contains("< 1 sample period"));

        // Rate = 0
        let snap0 = snap_from(0, &s, 8);
        let res0 = &evaluate_timing_contracts(&snap0, &[base_rule("zero-rate")], None, None)[0];
        assert_eq!(res0.quantum_ns, 0.0);
        assert!(res0.quantization_warning.as_deref().unwrap().contains("0 Hz"));
    }

    #[test]
    fn stats_percentiles_16_bin_histogram_and_500_violation_cap() {
        // 100 MHz -> 10 ns/sample. Create 600 uniform pairs of dt = 10 ns (TooShort vs min_ns = 50 ns).
        let mut s = vec![0u16; 2410];
        for k in 0..600 {
            let idx = 2 + k * 4;
            s[idx] |= 1;
            s[idx + 1] |= 2;
        }
        let snap = snap_from(100_000_000, &s, 8);
        let mut r = base_rule("cap");
        r.min_ns = Some(50.0);
        let res = &evaluate_timing_contracts(&snap, &[r], None, None)[0];

        assert_eq!(res.total_pairs, 600);
        assert_eq!(res.failed, 600);
        assert_eq!(res.violations.len(), MAX_VIOLATIONS);
        assert!(res.truncated);
        assert_eq!(res.histogram_bins.len(), HISTOGRAM_BINS);
        let bin_sum: u64 = res.histogram_bins.iter().map(|b| b.count).sum();
        assert_eq!(bin_sum, 600);
        assert_eq!(res.min_ns, Some(10.0));
        assert_eq!(res.p5_ns, Some(10.0));
        assert_eq!(res.median_ns, Some(10.0));
        assert_eq!(res.p95_ns, Some(10.0));
        assert_eq!(res.max_ns, Some(10.0));
    }

    #[test]
    fn degenerate_and_invalid_inputs() {
        let empty = snap_from(20_000_000, &[], 8);
        let one = snap_from(20_000_000, &[0], 8);
        let normal = snap_from(20_000_000, &[0, 1, 2, 3], 8);

        let mut bad_ch = base_rule("bad-ch");
        bad_ch.target_ch = 9;
        let mut bad_bounds = base_rule("bad-bounds");
        bad_bounds.min_ns = Some(f64::NAN);
        let mut inv_bounds = base_rule("inv-bounds");
        inv_bounds.min_ns = Some(500.0);
        inv_bounds.max_ns = Some(100.0);

        assert_eq!(evaluate_timing_contracts(&empty, &[base_rule("e")], None, None)[0].total_pairs, 0);
        assert_eq!(evaluate_timing_contracts(&one, &[base_rule("o")], None, None)[0].total_pairs, 0);
        assert!(evaluate_timing_contracts(&normal, &[bad_ch], None, None)[0]
            .quantization_warning
            .as_deref()
            .unwrap()
            .contains("out of range"));
        assert!(evaluate_timing_contracts(&normal, &[bad_bounds], None, None)[0]
            .quantization_warning
            .as_deref()
            .unwrap()
            .contains("invalid"));
        assert!(evaluate_timing_contracts(&normal, &[inv_bounds], None, None)[0]
            .quantization_warning
            .as_deref()
            .unwrap()
            .contains("exceeds"));
        // Inverted sample range [start, end)
        assert_eq!(
            evaluate_timing_contracts(&normal, &[base_rule("inv-range")], Some(3), Some(1))[0].total_pairs,
            0
        );
        // Boundary inclusive at start_sample = 1
        let r_bound = &evaluate_timing_contracts(&normal, &[base_rule("incl")], Some(1), Some(3))[0];
        assert_eq!(r_bound.total_pairs, 1);
        assert_eq!(r_bound.min_ns, Some(50.0));
    }

    #[test]
    fn suggest_and_evaluate_on_demo_20mhz_and_4mhz() {
        let decoders = vec![
            (1, DecoderConfig::Uart(UartConfig { format: Format::Ascii, ..Default::default() })),
            (2, DecoderConfig::I2c(I2cConfig { scl: 1, sda: 2, format: Format::Hex })),
            (
                3,
                DecoderConfig::Spi(SpiConfig {
                    clk: 3,
                    mosi: Some(4),
                    miso: Some(5),
                    cs: Some(6),
                    ..Default::default()
                }),
            ),
            (
                4,
                DecoderConfig::Parallel(ParallelConfig {
                    channels: vec![0, 1],
                    clk: Some(3),
                    ..Default::default()
                }),
            ),
        ];

        // 20 MHz demo: UART/I2C/SPI suggested rules must have 0 failed and 0 unpaired!
        let cap20 = Capture::new(20_000_000, 8);
        cap20.append(&demo::pattern_for_test(20_000_000));
        let snap20 = cap20.snapshot();
        let rules20 = suggest_timing_contracts(&snap20, &decoders);
        assert!(rules20.iter().any(|r| r.id == "spi-3-mosi-setup"));
        assert!(rules20.iter().any(|r| r.id == "i2c-2-sda-setup"));
        assert!(rules20.iter().any(|r| r.id == "uart-1-start-data-low"));
        assert!(rules20.iter().any(|r| r.id == "par-4-d0-setup"));

        let proto_rules: Vec<_> = rules20
            .into_iter()
            .filter(|r| !r.id.starts_with("par-"))
            .collect();
        let res20 = evaluate_timing_contracts(&snap20, &proto_rules, None, None);
        for r in &res20 {
            assert!(r.total_pairs > 0, "rule {} had 0 pairs", r.rule_id);
            assert_eq!(r.failed, 0, "rule {} had {} failed", r.rule_id, r.failed);
            assert_eq!(r.unpaired, 0, "rule {} had {} unpaired", r.rule_id, r.unpaired);
        }

        // 4 MHz demo: quantum = 250 ns -> quantizationWarning is triggered for tight rules!
        let cap4 = Capture::new(4_000_000, 8);
        cap4.append(&demo::pattern_for_test(4_000_000));
        let snap4 = cap4.snapshot();
        let rules4 = suggest_timing_contracts(&snap4, &decoders[..3]);
        let res4 = evaluate_timing_contracts(&snap4, &rules4, None, None);
        assert!(res4.iter().any(|r| r.quantization_warning.is_some()));
    }

    #[test]
    fn quantization_warning_reports_marginal_margin_not_large_failure_worst_margin() {
        // 100 MHz -> quantum_ns = 10.0 ns.
        // Bounds: min_ns = 100.0, max_ns = 500.0 (both >= 2 * quantum_ns -> no static_warning).
        // Pair 1: dt = 800 ns -> TooLong (margin = -300.0 ns) -> sets worst_margin_ns = Some(-300.0).
        // Pair 2: dt = 100 ns -> Marginal (margin = 0.0 ns <= 10.0 ns).
        // Pair 3: dt = 200 ns -> Pass (margin = +100.0 ns).
        let mut s = vec![0u16; 200];
        // Pair 1: D0 rise @ 10, D1 rise @ 90 -> dt = 80 ticks = 800 ns
        s[10] |= 1;
        s[90] |= 2;
        // Pair 2: D0 rise @ 120, D1 rise @ 130 -> dt = 10 ticks = 100 ns
        s[120] |= 1;
        s[130] |= 2;
        // Pair 3: D0 rise @ 150, D1 rise @ 170 -> dt = 20 ticks = 200 ns
        s[150] |= 1;
        s[170] |= 2;

        let snap = snap_from(100_000_000, &s, 8);
        let mut r = base_rule("quant-margin-isolation");
        r.min_ns = Some(100.0);
        r.max_ns = Some(500.0);

        let res = &evaluate_timing_contracts(&snap, &[r], None, None)[0];
        assert_eq!(res.total_pairs, 3);
        assert_eq!(res.failed, 1);
        assert_eq!(res.marginal, 1);
        assert_eq!(res.passed, 1);
        assert_eq!(res.worst_margin_ns, Some(-300.0));
        let warn = res
            .quantization_warning
            .as_deref()
            .expect("expected quantization_warning due to 0.0 ns marginal pair");
        assert!(
            warn.contains("0.0 ns"),
            "expected quantization_warning to report 0.0 ns, got: {warn}"
        );
        assert!(
            !warn.contains("-300.0 ns"),
            "quantization_warning must not report -300.0 ns, got: {warn}"
        );
    }

    #[test]
    fn prev_simultaneous_zero_ns_preempts_subsequent_source_edge() {
        // 100 MHz -> 10 ns/sample.
        // ch0 = CLK (initially 0), ch1 = CS (initially 1).
        // #1: CS=0, CLK=1 (simultaneous)
        // #10: CLK=0; #12: CS=1
        // #20: CS=0, CLK=1 (simultaneous)
        // #22: CLK=0; #25: CLK=1 (second CLK rising edge with no new CS falling edge); #27: CLK=0; #30: CS=1
        let mut s = vec![0b10u16; 35]; // CS=1, CLK=0
        for i in 1..12 {
            s[i] &= !0b10; // CS=0 on [1, 12)
        }
        for i in 1..10 {
            s[i] |= 0b01; // CLK=1 on [1, 10)
        }
        for i in 20..30 {
            s[i] &= !0b10; // CS=0 on [20, 30)
        }
        for i in 20..22 {
            s[i] |= 0b01; // CLK=1 on [20, 22)
        }
        for i in 25..27 {
            s[i] |= 0b01; // CLK=1 on [25, 27)
        }
        let snap = snap_from(100_000_000, &s, 8);

        let mut pq = base_rule("prev-qual");
        pq.source_ch = 0; // CLK
        pq.source_edge = EdgeKind::Rising;
        pq.target_ch = 1; // CS
        pq.target_edge = EdgeKind::Falling;
        pq.search = TargetSearch::Prev;
        pq.qualifier_ch = Some(1);
        pq.qualifier_high = false;
        pq.min_ns = Some(0.0);
        pq.max_ns = Some(100.0);

        let mut pu = pq.clone();
        pu.id = "prev-unqual".into();
        pu.qualifier_ch = None;

        let res = evaluate_timing_contracts(&snap, &[pq, pu], None, None);
        for r in &res {
            assert_eq!(r.total_pairs, 2, "rule {} total_pairs", r.rule_id);
            assert_eq!(r.unpaired, 1, "rule {} unpaired", r.rule_id);
            assert_eq!(r.min_ns, Some(0.0), "rule {} min_ns", r.rule_id);
            assert_eq!(r.max_ns, Some(0.0), "rule {} max_ns", r.rule_id);
            assert!(
                r.violations
                    .iter()
                    .any(|v| v.kind == ViolationKind::Unpaired && v.src_sample == 25),
                "expected sample 25 to be unpaired in {}",
                r.rule_id
            );
        }
    }

    #[test]
    fn next_simultaneous_zero_ns_preempts_leading_source_edge() {
        // 100 MHz -> 10 ns/sample.
        // ch0 = CS (initially 0), ch1 = CLK (initially 0).
        // #10: CS=1 (leading source edge)
        // #20: CS=0, CLK=1 (simultaneous source edge + single target CLK rising edge)
        // #25: CLK=0
        let mut s = vec![0u16; 30];
        for i in 10..20 {
            s[i] |= 0b01; // CS=1 on [10, 20)
        }
        for i in 20..25 {
            s[i] |= 0b10; // CLK=1 on [20, 25)
        }
        let snap = snap_from(100_000_000, &s, 8);

        let mut r = base_rule("next-simul-preempt");
        r.source_ch = 0;
        r.source_edge = EdgeKind::Any;
        r.target_ch = 1;
        r.target_edge = EdgeKind::Rising;
        r.search = TargetSearch::Next;
        r.min_ns = Some(0.0);
        r.max_ns = Some(500.0);

        let res = &evaluate_timing_contracts(&snap, &[r], None, None)[0];
        assert_eq!(res.total_pairs, 1);
        assert_eq!(res.unpaired, 1);
        assert_eq!(res.min_ns, Some(0.0));
        assert_eq!(res.max_ns, Some(0.0));
        assert!(res
            .violations
            .iter()
            .any(|v| v.kind == ViolationKind::Unpaired && v.src_sample == 10));
    }

    #[test]
    fn same_channel_period_prev_and_next_pair_consecutive_edges() {
        // 100 MHz -> 10 ns/sample. 5 CLK rising edges at 2, 6, 10, 14, 18 (period 40 ns).
        let mut s = vec![0u16; 24];
        for k in 0..5 {
            let r = 2 + k * 4;
            s[r] |= 1;
            s[r + 1] |= 1;
        }
        let snap = snap_from(100_000_000, &s, 8);

        let mut prev_period = base_rule("clk-prev-period");
        prev_period.source_ch = 0;
        prev_period.source_edge = EdgeKind::Rising;
        prev_period.target_ch = 0;
        prev_period.target_edge = EdgeKind::Rising;
        prev_period.search = TargetSearch::Prev;
        prev_period.min_ns = Some(20.0);

        let mut next_period = prev_period.clone();
        next_period.id = "clk-next-period".into();
        next_period.search = TargetSearch::Next;

        let res = evaluate_timing_contracts(&snap, &[prev_period.clone(), next_period], None, None);
        // N = 5 rising edges -> N - 1 = 4 consecutive period pairs; only boundary edge has no partner.
        assert_eq!(res[0].total_pairs, 4);
        assert_eq!(res[0].unpaired, 1);
        assert_eq!(res[0].min_ns, Some(40.0));
        assert_eq!(res[0].max_ns, Some(40.0));
        assert_eq!(res[1].total_pairs, 4);
        assert_eq!(res[1].unpaired, 1);
        assert_eq!(res[1].min_ns, Some(40.0));
        assert_eq!(res[1].max_ns, Some(40.0));

        // Windowed after first rising edge (start_sample = 5): all N - 1 = 4 evaluated rising edges pair with 0 unpaired.
        let res_win = &evaluate_timing_contracts(&snap, &[prev_period], Some(5), None)[0];
        assert_eq!(res_win.total_pairs, 4);
        assert_eq!(res_win.unpaired, 0);
        assert_eq!(res_win.min_ns, Some(40.0));
    }

    #[test]
    fn next_qualifier_deassert_at_target_with_simultaneous_source_edge_pairs_cleanly() {
        // 100 MHz -> 10 ns/sample.
        // ch0 = MOSI, ch1 = CLK, ch2 = CS (active low).
        // CS=0 on [4..15), MOSI=1 on [5..15) (rises at 5, falls at 15), CLK=1 on [15..20) (rises at 15).
        // When CS deasserts at exact target sample d=15 and MOSI also transitions at 15 (next_src == d),
        // the unqualified transition at 15 must NOT preempt sample 5 as Unpaired.
        let mut s = vec![0b100u16; 24]; // CS=1, CLK=0, MOSI=0
        for i in 4..15 {
            s[i] &= !0b100; // CS=0 on [4..15)
        }
        for i in 5..15 {
            s[i] |= 0b001; // MOSI=1 on [5..15)
        }
        for i in 15..20 {
            s[i] |= 0b010; // CLK=1 on [15..20)
        }
        let snap = snap_from(100_000_000, &s, 8);

        let mut r = base_rule("spi-mosi-cs-deassert-at-d");
        r.source_ch = 0;
        r.source_edge = EdgeKind::Any;
        r.target_ch = 1;
        r.target_edge = EdgeKind::Rising;
        r.search = TargetSearch::Next;
        r.qualifier_ch = Some(2);
        r.qualifier_high = false;
        r.min_ns = Some(20.0);
        r.max_ns = Some(500.0);

        let res = &evaluate_timing_contracts(&snap, &[r], None, None)[0];
        assert_eq!(res.total_pairs, 1);
        assert_eq!(res.passed, 1);
        assert_eq!(res.failed, 0);
        assert_eq!(res.unpaired, 0);
        assert_eq!(res.min_ns, Some(100.0));
        assert!(res.violations.is_empty());
    }
}
