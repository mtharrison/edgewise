//! Cross-protocol causality & end-to-end latency tracer (Feature F3 / Bus Pipeline Tracer).
//!
//! ## Causal Stitching Semantics
//! A `PipelineSpec` defines a chain of `2..=5` stages `[S_0, S_1, ..., S_{n-1}]`.
//! Each stage `S_i` extracts chronologically ordered `StageEvent`s within `[lo, hi)`:
//! - `StageKind::Decoder`: protocol annotations with optional row filter, class filter,
//!   case-insensitive substring match, and burst/transaction grouping (`group_gap_us`).
//!   For UART/byte-token streams, grouped bursts reconstruct ASCII text before matching;
//!   for I²C, `S .. Sr .. P` annotations are merged across Data/Events rows into transactions.
//! - `StageKind::GpioEdge`: hardware channel edges (`Rising`, `Falling`, `Any`) via `Snapshot::next_change`.
//! - `StageKind::PwmDutyShift`: PWM duty-cycle shifts where `|duty - anchor_duty| >= min_delta_pct`,
//!   triggering at `start_sample` of the shifted cycle so both step changes and smooth ramps fire.
//!
//! For each hop `k` (`S_k -> S_{k+1}`), delay is measured in microseconds from `source_anchor(S_k, prev)`
//! (`start_sample` for `PwmDutyShift`, `end_sample` for `Decoder`/`GpioEdge`) to `cand.start_sample`,
//! requiring `cand.start_sample >= prev_anchor` and `min_delay_us <= dt_us <= max_delay_us`.
//!
//! Two matching policies are supported:
//! - `StrictFifo`: 1-to-1 forward greedy consumption with monotonic per-stage cursors. Each root
//!   trigger `S_0` consumes the earliest unconsumed valid downstream event at each hop. If hop `k`
//!   has no valid candidate, the cursor is NOT advanced (leaving downstream events for later triggers).
//! - `NearestPreceding`: associates each downstream event with the nearest preceding upstream trigger.
//!   If a newer stage-`k` event `S_k[j+1]` satisfies `source_anchor <= cand.start_sample` and
//!   `dt(newer, cand) >= min_delay_us`, the older trigger is preempted at hop `k` (`Stalled`/`Clipped`).
//!
//! ## Classification & Bottleneck Attribution
//! - `Complete`: matched all `n` stages (`n - 1` hops).
//! - `Stalled`: failed at hop `k` with `hi - prev_anchor >= max_delay_samples` (enough capture remained).
//! - `Clipped`: failed at hop `k` with `hi - prev_anchor < max_delay_samples` (capture ended before timeout).
//! - `bottleneck_hop_index`: among hops with `count > 0`, selects the hop maximizing
//!   `(p95_us, mean_us, stalled_here)` (breaking ties by lowest `hop_index`); falls back to max
//!   `stalled_here > 0` if no hop has completed samples.

use crate::capture::Snapshot;
use crate::contracts::EdgeKind;
use crate::decoders::{class, Annotation, DecoderConfig};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MIN_PIPELINE_STAGES: usize = 2;
pub const MAX_PIPELINE_STAGES: usize = 5;
pub const MAX_GPIO_STAGE_EDGES: usize = 500_000;
pub const MAX_STAGE_EVENTS: usize = 100_000;
pub const MAX_TRACES: usize = 500;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum StageKind {
    #[serde(rename_all = "camelCase")]
    Decoder {
        decoder_id: u32,
        #[serde(default)]
        row: Option<usize>,
        #[serde(default)]
        class_filter: Option<u8>,
        #[serde(default)]
        text_contains: Option<String>,
        #[serde(default)]
        group_gap_us: Option<f64>,
    },
    #[serde(rename_all = "camelCase")]
    GpioEdge {
        channel: u8,
        edge: EdgeKind,
    },
    #[serde(rename_all = "camelCase")]
    PwmDutyShift {
        decoder_id: u32,
        min_delta_pct: f64,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineStage {
    pub id: String,
    pub label: String,
    pub kind: StageKind,
    /// Minimum delay in microseconds from previous stage's anchor to this stage's start (ignored on stage 0).
    #[serde(default)]
    pub min_delay_us: f64,
    /// Maximum delay in microseconds from previous stage's anchor to this stage's start (ignored on stage 0).
    pub max_delay_us: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MatchPolicy {
    #[default]
    StrictFifo,
    NearestPreceding,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineSpec {
    pub id: String,
    pub name: String,
    pub stages: Vec<PipelineStage>,
    #[serde(default)]
    pub match_policy: MatchPolicy,
    #[serde(default)]
    pub start_sample: Option<u64>,
    #[serde(default)]
    pub end_sample: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RowKey {
    #[serde(rename_all = "camelCase")]
    Channel { channel: u8 },
    #[serde(rename_all = "camelCase")]
    Decoder { decoder_id: u32, row: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TraceStatus {
    Complete,
    Stalled,
    Clipped,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CausalEvent {
    pub stage_index: usize,
    pub row_key: RowKey,
    pub start_sample: u64,
    pub end_sample: u64,
    pub anchor_sample: u64,
    pub summary: String,
    pub delta_from_prev_us: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CausalTrace {
    pub id: usize,
    pub status: TraceStatus,
    pub stalled_at_hop: Option<usize>,
    pub total_us: f64,
    pub events: Vec<CausalEvent>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HopLatencyStats {
    pub hop_index: usize,
    pub from_stage_id: String,
    pub to_stage_id: String,
    pub from_label: String,
    pub to_label: String,
    pub count: u64,
    pub min_us: Option<f64>,
    pub p50_us: Option<f64>,
    pub p95_us: Option<f64>,
    pub p99_us: Option<f64>,
    pub max_us: Option<f64>,
    pub mean_us: Option<f64>,
    pub share_pct: f64,
    pub stalled_here: u64,
    pub clipped_here: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineTraceReport {
    pub spec_id: String,
    pub spec_name: String,
    pub complete_count: u64,
    pub stalled_count: u64,
    pub clipped_count: u64,
    pub total_triggers: u64,
    pub bottleneck_hop_index: Option<usize>,
    pub hop_stats: Vec<HopLatencyStats>,
    pub traces: Vec<CausalTrace>,
    pub truncated: bool,
    pub warning: Option<String>,
}

#[derive(Clone, Debug)]
struct StageEvent {
    row_key: RowKey,
    start_sample: u64,
    end_sample: u64,
    summary: String,
}

#[derive(Clone, Copy, Debug)]
struct HopWindow {
    min_us: f64,
    max_us: f64,
    valid: bool,
}

fn empty_hop_stats(stages: &[PipelineStage]) -> Vec<HopLatencyStats> {
    if stages.len() < 2 {
        return Vec::new();
    }
    stages
        .windows(2)
        .enumerate()
        .map(|(hop_index, pair)| HopLatencyStats {
            hop_index,
            from_stage_id: pair[0].id.clone(),
            to_stage_id: pair[1].id.clone(),
            from_label: pair[0].label.clone(),
            to_label: pair[1].label.clone(),
            count: 0,
            min_us: None,
            p50_us: None,
            p95_us: None,
            p99_us: None,
            max_us: None,
            mean_us: None,
            share_pct: 0.0,
            stalled_here: 0,
            clipped_here: 0,
        })
        .collect()
}

fn empty_report(spec: &PipelineSpec, warning: Option<String>) -> PipelineTraceReport {
    PipelineTraceReport {
        spec_id: spec.id.clone(),
        spec_name: spec.name.clone(),
        complete_count: 0,
        stalled_count: 0,
        clipped_count: 0,
        total_triggers: 0,
        bottleneck_hop_index: None,
        hop_stats: empty_hop_stats(&spec.stages),
        traces: Vec::new(),
        truncated: false,
        warning,
    }
}

fn push_warning(warnings: &mut Vec<String>, msg: impl Into<String>) {
    let s = msg.into();
    if !warnings.iter().any(|w| w == &s) {
        warnings.push(s);
    }
}

fn truncate_summary(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn parse_byte_token(text: &str) -> Option<u8> {
    if text == "\\n" {
        return Some(b'\n');
    }
    if text == "\\r" {
        return Some(b'\r');
    }
    if text == "\\t" {
        return Some(b'\t');
    }
    let bytes = text.as_bytes();
    if bytes.len() == 3 && bytes[0] == b'\'' && bytes[2] == b'\'' {
        return Some(bytes[1]);
    }
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        if !hex.is_empty() && hex.len() <= 2 {
            return u8::from_str_radix(hex, 16).ok();
        }
    }
    if bytes.len() == 8 && bytes.iter().all(|&b| b == b'0' || b == b'1') {
        return u8::from_str_radix(text, 2).ok();
    }
    if let Ok(v) = text.parse::<u16>() {
        if v <= 255 {
            return Some(v as u8);
        }
    }
    None
}

pub(crate) fn parse_pwm_duty_pct(text: &str) -> Option<f64> {
    let idx = text.find('%')?;
    let val = text[..idx].trim().parse::<f64>().ok()?;
    if val.is_finite() && (0.0..=100.0).contains(&val) {
        Some(val)
    } else {
        None
    }
}

fn reconstruct_burst_text(cfg: &DecoderConfig, items: &[(usize, &Annotation)]) -> String {
    if matches!(cfg, DecoderConfig::Spi(_)) {
        let mosi: Vec<&str> = items
            .iter()
            .filter(|(r, _)| *r == 0)
            .map(|(_, a)| a.text.as_str())
            .collect();
        let miso: Vec<&str> = items
            .iter()
            .filter(|(r, _)| *r == 1)
            .map(|(_, a)| a.text.as_str())
            .collect();
        return match (!mosi.is_empty(), !miso.is_empty()) {
            (true, true) => format!("MOSI {} | MISO {}", mosi.join(" "), miso.join(" ")),
            (true, false) => mosi.join(" "),
            (false, true) => miso.join(" "),
            (false, false) => String::new(),
        };
    }

    let has_primary_row = items.iter().any(|(r, _)| *r == 0);
    let primary: Vec<&Annotation> = if has_primary_row {
        items.iter().filter(|(r, _)| *r == 0).map(|(_, a)| *a).collect()
    } else {
        items.iter().map(|(_, a)| *a).collect()
    };

    let mut ascii = String::new();
    let mut byte_count = 0usize;
    let is_uart = matches!(cfg, DecoderConfig::Uart(_));
    for a in &primary {
        if let Some(b) = parse_byte_token(&a.text) {
            byte_count += 1;
            match b {
                b'\r' => {}
                b'\n' => {
                    if !ascii.ends_with(' ') && !ascii.is_empty() {
                        ascii.push(' ');
                    }
                }
                b'\t' => ascii.push(' '),
                0x20..=0x7E => ascii.push(b as char),
                _ => ascii.push_str(&format!("\\x{b:02X}")),
            }
        }
    }

    let mut base = if (is_uart || byte_count == primary.len()) && byte_count > 0 && !ascii.trim().is_empty() {
        ascii.trim().to_string()
    } else {
        primary
            .iter()
            .map(|a| a.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };

    if has_primary_row {
        let extras: Vec<&str> = items
            .iter()
            .filter(|(r, a)| *r > 0 && (a.class == class::WARN || a.class == class::ERROR))
            .map(|(_, a)| a.text.as_str())
            .collect();
        if !extras.is_empty() {
            if !base.is_empty() {
                base.push(' ');
            }
            base.push_str(&extras.join(" "));
        }
    }
    base
}

fn extract_i2c_transactions(
    decoder_id: u32,
    rows: &[Vec<Annotation>],
    row_filter: Option<usize>,
    class_filter: Option<u8>,
    needle: Option<&str>,
    gap_samples: u64,
    lo: u64,
    hi: u64,
    truncated_stage: &mut bool,
) -> Vec<StageEvent> {
    let mut merged: Vec<(usize, &Annotation)> = Vec::new();
    for (r_idx, r) in rows.iter().take(2).enumerate() {
        for a in r {
            if a.start >= hi {
                break;
            }
            merged.push((r_idx, a));
        }
    }
    merged.sort_by(|a, b| a.1.start.cmp(&b.1.start).then(a.0.cmp(&b.0)));

    let mut txs: Vec<(u64, u64, Vec<(usize, &Annotation)>)> = Vec::new();
    let mut cur_start = 0u64;
    let mut cur_end = 0u64;
    let mut cur_items: Vec<(usize, &Annotation)> = Vec::new();

    for (r_idx, a) in merged {
        let is_start = r_idx == 1 && a.text == "S";
        let is_stop = r_idx == 1 && a.text == "P";
        if is_start {
            if !cur_items.is_empty() {
                txs.push((cur_start, cur_end, std::mem::take(&mut cur_items)));
            }
            cur_start = a.start;
            cur_end = a.end;
            cur_items.push((r_idx, a));
            continue;
        }
        if !cur_items.is_empty() && gap_samples > 0 && a.start.saturating_sub(cur_end) > gap_samples {
            txs.push((cur_start, cur_end, std::mem::take(&mut cur_items)));
        }
        if cur_items.is_empty() {
            cur_start = a.start;
            cur_end = a.end;
        } else {
            cur_end = cur_end.max(a.end);
        }
        cur_items.push((r_idx, a));
        if is_stop {
            txs.push((cur_start, cur_end, std::mem::take(&mut cur_items)));
        }
    }
    if !cur_items.is_empty() {
        txs.push((cur_start, cur_end, cur_items));
    }

    let mut events = Vec::new();
    for (tx_start, tx_end, items) in txs {
        if tx_start < lo || tx_start >= hi {
            continue;
        }
        if let Some(rf) = row_filter {
            if !items.iter().any(|(r, _)| *r == rf) {
                continue;
            }
        }
        if let Some(cf) = class_filter {
            let matched = items
                .iter()
                .any(|(r, a)| row_filter.map_or(true, |rf| *r == rf) && a.class == cf);
            if !matched {
                continue;
            }
        }
        let data_texts: Vec<&str> = items
            .iter()
            .filter(|(r, _)| *r == 0)
            .map(|(_, a)| a.text.as_str())
            .collect();
        let event_alerts: Vec<&str> = items
            .iter()
            .filter(|(r, a)| *r == 1 && (a.class == class::WARN || a.class == class::ERROR))
            .map(|(_, a)| a.text.as_str())
            .collect();
        let mut full_parts = data_texts;
        full_parts.extend(event_alerts);
        if full_parts.is_empty() {
            full_parts = items.iter().map(|(_, a)| a.text.as_str()).collect();
        }
        let full_text = full_parts.join(" ");
        if let Some(q) = needle {
            let text_match = full_text.to_ascii_lowercase().contains(q)
                || items.iter().any(|(r, a)| {
                    row_filter.map_or(true, |rf| *r == rf) && a.text.to_ascii_lowercase().contains(q)
                });
            if !text_match {
                continue;
            }
        }

        let matched_row = row_filter.unwrap_or_else(|| {
            if let Some(cf) = class_filter {
                items.iter().find(|(_, a)| a.class == cf).map_or(0, |(r, _)| *r)
            } else if let Some(q) = needle {
                items
                    .iter()
                    .find(|(_, a)| a.text.to_ascii_lowercase().contains(q))
                    .map_or(0, |(r, _)| *r)
            } else {
                0
            }
        });

        events.push(StageEvent {
            row_key: RowKey::Decoder {
                decoder_id,
                row: matched_row,
            },
            start_sample: tx_start,
            end_sample: tx_end.max(tx_start),
            summary: truncate_summary(&full_text, 64),
        });
        if events.len() >= MAX_STAGE_EVENTS {
            *truncated_stage = true;
            break;
        }
    }
    events
}

#[allow(clippy::too_many_arguments)]
fn extract_decoder_events(
    decoder_id: u32,
    row: Option<usize>,
    class_filter: Option<u8>,
    text_contains: Option<&str>,
    group_gap_us: Option<f64>,
    decoders: &[(u32, DecoderConfig, Vec<Vec<Annotation>>)],
    rate: u64,
    lo: u64,
    hi: u64,
    warnings: &mut Vec<String>,
    truncated_stage: &mut bool,
) -> Vec<StageEvent> {
    let Some((_, cfg, rows)) = decoders.iter().find(|(id, _, _)| *id == decoder_id) else {
        push_warning(warnings, format!("Decoder #{decoder_id} not found."));
        return Vec::new();
    };
    if let Some(r) = row {
        if r >= rows.len() {
            push_warning(
                warnings,
                format!("Row {r} out of range for decoder #{decoder_id} ({}).", cfg.kind_name()),
            );
            return Vec::new();
        }
    }

    let needle = text_contains
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    let gap_samples = match group_gap_us {
        Some(g) if g.is_finite() && g >= 0.0 => Some(((g * 1e-6 * rate as f64).round()).max(0.0) as u64),
        Some(_) => {
            push_warning(
                warnings,
                format!("Decoder #{decoder_id} has invalid groupGapUs; burst grouping disabled."),
            );
            None
        }
        None => None,
    };

    if let Some(gap) = gap_samples {
        if matches!(cfg, DecoderConfig::I2c(_)) && rows.len() >= 2 {
            return extract_i2c_transactions(
                decoder_id,
                rows,
                row,
                class_filter,
                needle.as_deref(),
                gap,
                lo,
                hi,
                truncated_stage,
            );
        }

        let mut merged: Vec<(usize, &Annotation)> = Vec::new();
        let row_range: Vec<usize> = match row {
            Some(r) => vec![r],
            None => (0..rows.len()).collect(),
        };
        for r_idx in row_range {
            for a in &rows[r_idx] {
                if a.start >= hi {
                    break;
                }
                if a.start >= lo {
                    merged.push((r_idx, a));
                }
            }
        }
        merged.sort_by(|a, b| a.1.start.cmp(&b.1.start).then(a.0.cmp(&b.0)));

        let mut bursts: Vec<(u64, u64, Vec<(usize, &Annotation)>)> = Vec::new();
        let mut b_start = 0u64;
        let mut b_end = 0u64;
        let mut items: Vec<(usize, &Annotation)> = Vec::new();

        for (r_idx, a) in merged {
            if !items.is_empty() && a.start.saturating_sub(b_end) > gap {
                bursts.push((b_start, b_end, std::mem::take(&mut items)));
            }
            if items.is_empty() {
                b_start = a.start;
                b_end = a.end;
            } else {
                b_end = b_end.max(a.end);
            }
            items.push((r_idx, a));
        }
        if !items.is_empty() {
            bursts.push((b_start, b_end, items));
        }

        let mut events = Vec::new();
        for (start_sample, end_sample, grp) in bursts {
            if let Some(cf) = class_filter {
                if !grp.iter().any(|(_, a)| a.class == cf) {
                    continue;
                }
            }
            let reconstructed = reconstruct_burst_text(cfg, &grp);
            if let Some(ref q) = needle {
                let matches_text = reconstructed.to_ascii_lowercase().contains(q)
                    || grp.iter().any(|(_, a)| a.text.to_ascii_lowercase().contains(q));
                if !matches_text {
                    continue;
                }
            }
            let matched_row = row.unwrap_or_else(|| {
                if let Some(cf) = class_filter {
                    grp.iter().find(|(_, a)| a.class == cf).map_or(0, |(r, _)| *r)
                } else if let Some(ref q) = needle {
                    grp.iter()
                        .find(|(_, a)| a.text.to_ascii_lowercase().contains(q))
                        .map_or(0, |(r, _)| *r)
                } else {
                    grp.iter()
                        .find(|(r, _)| *r == 0)
                        .or_else(|| grp.first())
                        .map_or(0, |(r, _)| *r)
                }
            });
            events.push(StageEvent {
                row_key: RowKey::Decoder {
                    decoder_id,
                    row: matched_row,
                },
                start_sample,
                end_sample: end_sample.max(start_sample),
                summary: truncate_summary(&reconstructed, 64),
            });
            if events.len() >= MAX_STAGE_EVENTS {
                *truncated_stage = true;
                break;
            }
        }
        return events;
    }

    // Ungrouped mode.
    let row_indices: Vec<usize> = match row {
        Some(r) => vec![r],
        None => {
            if class_filter.is_none() && needle.is_none() {
                match rows.iter().position(|r| !r.is_empty()) {
                    Some(first_non_empty) => vec![first_non_empty],
                    None => vec![],
                }
            } else {
                (0..rows.len()).collect()
            }
        }
    };

    let mut matched: Vec<(usize, &Annotation)> = Vec::new();
    for r_idx in row_indices {
        for a in &rows[r_idx] {
            if a.start >= hi {
                break;
            }
            if a.start < lo {
                continue;
            }
            if class_filter.is_some_and(|cf| a.class != cf) {
                continue;
            }
            if let Some(ref q) = needle {
                if !a.text.to_ascii_lowercase().contains(q) {
                    continue;
                }
            }
            matched.push((r_idx, a));
        }
    }
    matched.sort_by(|a, b| a.1.start.cmp(&b.1.start).then(a.0.cmp(&b.0)));

    let mut events = Vec::with_capacity(matched.len().min(MAX_STAGE_EVENTS));
    for (r_idx, a) in matched {
        events.push(StageEvent {
            row_key: RowKey::Decoder {
                decoder_id,
                row: r_idx,
            },
            start_sample: a.start,
            end_sample: a.end.max(a.start),
            summary: truncate_summary(&a.text, 64),
        });
        if events.len() >= MAX_STAGE_EVENTS {
            *truncated_stage = true;
            break;
        }
    }
    events
}

fn extract_gpio_events(
    snap: &Snapshot,
    channel: u8,
    edge: EdgeKind,
    lo: u64,
    hi: u64,
    warnings: &mut Vec<String>,
    truncated_stage: &mut bool,
) -> Vec<StageEvent> {
    let ch_cap = snap.meta.channels.min(16) as u8;
    if channel >= ch_cap {
        push_warning(
            warnings,
            format!("Channel D{channel} out of range for capture ({ch_cap} channels)."),
        );
        return Vec::new();
    }
    let mask = 1u16 << channel;
    let mut events = Vec::new();
    let mut edges_seen = 0usize;
    let mut pos = lo.saturating_sub(1);
    while let Some(e) = snap.next_change(mask, pos) {
        if e >= hi {
            break;
        }
        pos = e;
        edges_seen += 1;
        if edges_seen > MAX_GPIO_STAGE_EDGES {
            *truncated_stage = true;
            break;
        }
        let high = (snap.get(e) & mask) != 0;
        let matches = match edge {
            EdgeKind::Rising => high,
            EdgeKind::Falling => !high,
            EdgeKind::Any => true,
        };
        if matches {
            events.push(StageEvent {
                row_key: RowKey::Channel { channel },
                start_sample: e,
                end_sample: e,
                summary: format!("D{channel} {}", if high { "↑" } else { "↓" }),
            });
            if events.len() >= MAX_STAGE_EVENTS {
                *truncated_stage = true;
                break;
            }
        }
    }
    events
}

fn extract_pwm_shift_events(
    decoder_id: u32,
    min_delta_pct: f64,
    decoders: &[(u32, DecoderConfig, Vec<Vec<Annotation>>)],
    lo: u64,
    hi: u64,
    warnings: &mut Vec<String>,
    truncated_stage: &mut bool,
) -> Vec<StageEvent> {
    let Some((_, cfg, rows)) = decoders.iter().find(|(id, _, _)| *id == decoder_id) else {
        push_warning(warnings, format!("PWM decoder #{decoder_id} not found."));
        return Vec::new();
    };
    if !matches!(cfg, DecoderConfig::Pwm(_)) {
        push_warning(
            warnings,
            format!("Decoder #{decoder_id} ({}) is not a PWM decoder.", cfg.kind_name()),
        );
    }
    let min_delta = if min_delta_pct.is_finite() && min_delta_pct >= 0.0 {
        min_delta_pct
    } else {
        push_warning(
            warnings,
            format!("PWM decoder #{decoder_id} has invalid minDeltaPct; using 5.0%."),
        );
        5.0
    };
    let eps = (min_delta * 1e-6).min(1e-9);
    let Some(row0) = rows.first() else {
        return Vec::new();
    };

    let mut events = Vec::new();
    let mut anchor_duty: Option<f64> = None;
    for a in row0 {
        if a.start >= hi {
            break;
        }
        if a.start < lo {
            continue;
        }
        let Some(duty) = parse_pwm_duty_pct(&a.text) else {
            continue;
        };
        match anchor_duty {
            None => {
                anchor_duty = Some(duty);
            }
            Some(prev) => {
                let delta = duty - prev;
                if delta.abs() + eps >= min_delta {
                    events.push(StageEvent {
                        row_key: RowKey::Decoder { decoder_id, row: 0 },
                        start_sample: a.start,
                        end_sample: a.end.max(a.start),
                        summary: format!("{prev:.1}% → {duty:.1}% ({delta:+.1}%)"),
                    });
                    anchor_duty = Some(duty);
                    if events.len() >= MAX_STAGE_EVENTS {
                        *truncated_stage = true;
                        break;
                    }
                }
            }
        }
    }
    events
}

#[inline]
fn source_anchor(kind: &StageKind, ev: &StageEvent) -> u64 {
    match kind {
        StageKind::PwmDutyShift { .. } => ev.start_sample,
        _ => ev.end_sample,
    }
}

fn build_next_by_anchor(events: &[StageEvent], kind: &StageKind) -> Option<Vec<Option<usize>>> {
    if events.len() < 2 {
        return None;
    }
    let mut monotonic = true;
    let mut prev_a = source_anchor(kind, &events[0]);
    for ev in &events[1..] {
        let a = source_anchor(kind, ev);
        if a < prev_a {
            monotonic = false;
            break;
        }
        prev_a = a;
    }
    if monotonic {
        return None;
    }
    let mut order: Vec<(u64, usize)> = events
        .iter()
        .enumerate()
        .map(|(i, ev)| (source_anchor(kind, ev), i))
        .collect();
    order.sort_unstable();
    let mut next_map = vec![None; events.len()];
    for pair in order.windows(2) {
        next_map[pair[0].1] = Some(pair[1].1);
    }
    Some(next_map)
}

#[inline]
fn find_free(next_free: &mut [usize], mut i: usize) -> usize {
    let n = next_free.len();
    if i >= n {
        return n;
    }
    let mut root = i;
    while root < n && next_free[root] != root {
        root = next_free[root];
    }
    while i < root {
        let nxt = next_free[i];
        next_free[i] = root;
        i = nxt;
    }
    root
}

#[inline]
fn samples_to_us(delta_samples: u64, rate: u64) -> f64 {
    (delta_samples as f64) * 1e6 / (rate as f64)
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

pub fn trace_pipeline(
    snap: &Snapshot,
    decoders: &[(u32, DecoderConfig, Vec<Vec<Annotation>>)],
    spec: &PipelineSpec,
) -> PipelineTraceReport {
    let rate = snap.meta.samplerate;
    if rate == 0 {
        return empty_report(
            spec,
            Some("Sample rate is 0 Hz; cannot evaluate pipeline delays in microseconds.".into()),
        );
    }
    if spec.stages.len() < MIN_PIPELINE_STAGES || spec.stages.len() > MAX_PIPELINE_STAGES {
        return empty_report(
            spec,
            Some(format!(
                "Pipeline must define between {MIN_PIPELINE_STAGES} and {MAX_PIPELINE_STAGES} stages."
            )),
        );
    }

    let hi = spec.end_sample.unwrap_or(snap.len).min(snap.len);
    let lo = spec.start_sample.unwrap_or(0);
    if snap.len < 2 || lo >= hi {
        let msg = if spec.start_sample.is_some() && spec.end_sample.is_some() && lo >= hi {
            Some("Invalid sample range: startSample >= endSample.".into())
        } else {
            None
        };
        return empty_report(spec, msg);
    }

    let mut warnings: Vec<String> = Vec::new();
    let num_stages = spec.stages.len();
    let num_hops = num_stages - 1;
    let mut hop_windows = Vec::with_capacity(num_hops);
    for stage in &spec.stages[1..] {
        let min_bad = !stage.min_delay_us.is_finite() || stage.min_delay_us < 0.0;
        let max_bad = !stage.max_delay_us.is_finite() || stage.max_delay_us < 0.0;
        let min_us = if min_bad { 0.0 } else { stage.min_delay_us };
        let max_us = if max_bad { 0.0 } else { stage.max_delay_us };
        if min_bad || max_bad {
            push_warning(
                &mut warnings,
                format!("Stage '{}' has invalid (negative or non-finite) delay bounds.", stage.label),
            );
        }
        let inverted = min_us > max_us;
        if inverted {
            push_warning(
                &mut warnings,
                format!(
                    "Stage '{}' has minDelayUs ({min_us}) > maxDelayUs ({max_us}); hop cannot match.",
                    stage.label
                ),
            );
        }
        hop_windows.push(HopWindow {
            min_us,
            max_us,
            valid: !min_bad && !max_bad && !inverted,
        });
    }

    let mut truncated = false;
    let mut stage_events: Vec<Vec<StageEvent>> = Vec::with_capacity(num_stages);
    for stage in &spec.stages {
        let evs = match &stage.kind {
            StageKind::Decoder {
                decoder_id,
                row,
                class_filter,
                text_contains,
                group_gap_us,
            } => extract_decoder_events(
                *decoder_id,
                *row,
                *class_filter,
                text_contains.as_deref(),
                *group_gap_us,
                decoders,
                rate,
                lo,
                hi,
                &mut warnings,
                &mut truncated,
            ),
            StageKind::GpioEdge { channel, edge } => {
                extract_gpio_events(snap, *channel, *edge, lo, hi, &mut warnings, &mut truncated)
            }
            StageKind::PwmDutyShift {
                decoder_id,
                min_delta_pct,
            } => extract_pwm_shift_events(
                *decoder_id,
                *min_delta_pct,
                decoders,
                lo,
                hi,
                &mut warnings,
                &mut truncated,
            ),
        };
        stage_events.push(evs);
    }

    let mut complete_count = 0u64;
    let mut stalled_count = 0u64;
    let mut clipped_count = 0u64;
    let total_triggers = stage_events[0].len() as u64;
    let mut hop_latencies: Vec<Vec<f64>> = vec![Vec::new(); num_hops];
    let mut hop_stalled = vec![0u64; num_hops];
    let mut hop_clipped = vec![0u64; num_hops];
    let mut traces = Vec::with_capacity(stage_events[0].len().min(MAX_TRACES));

    let classify_miss = |prev_anchor: u64,
                         hop_idx: usize,
                         hw: HopWindow,
                         stalled_count: &mut u64,
                         clipped_count: &mut u64,
                         hop_stalled: &mut [u64],
                         hop_clipped: &mut [u64]|
     -> (TraceStatus, Option<usize>) {
        let dt_to_end_us = samples_to_us(hi.saturating_sub(prev_anchor), rate);
        if hw.valid && dt_to_end_us < hw.max_us {
            *clipped_count += 1;
            hop_clipped[hop_idx] += 1;
            (TraceStatus::Clipped, None)
        } else {
            *stalled_count += 1;
            hop_stalled[hop_idx] += 1;
            (TraceStatus::Stalled, Some(hop_idx))
        }
    };

    match spec.match_policy {
        MatchPolicy::StrictFifo => {
            let mut next_free: Vec<Vec<usize>> = stage_events
                .iter()
                .map(|evs| (0..evs.len()).collect())
                .collect();
            for (trace_id, e0) in stage_events[0].iter().enumerate() {
                let mut events = Vec::with_capacity(num_stages);
                let anchor0 = source_anchor(&spec.stages[0].kind, e0);
                events.push(CausalEvent {
                    stage_index: 0,
                    row_key: e0.row_key.clone(),
                    start_sample: e0.start_sample,
                    end_sample: e0.end_sample,
                    anchor_sample: anchor0,
                    summary: e0.summary.clone(),
                    delta_from_prev_us: None,
                });
                let mut prev_anchor = anchor0;
                let mut total_us = 0.0f64;
                let mut status = TraceStatus::Complete;
                let mut stalled_at_hop = None;

                for (k, hw) in hop_windows.iter().enumerate() {
                    if !hw.valid {
                        let (st, sh) = classify_miss(
                            prev_anchor,
                            k,
                            *hw,
                            &mut stalled_count,
                            &mut clipped_count,
                            &mut hop_stalled,
                            &mut hop_clipped,
                        );
                        status = st;
                        stalled_at_hop = sh;
                        break;
                    }
                    let cands = &stage_events[k + 1];
                    let start_idx = cands.partition_point(|c| {
                        c.start_sample < prev_anchor
                            || samples_to_us(c.start_sample - prev_anchor, rate) < hw.min_us
                    });
                    let probe = find_free(&mut next_free[k + 1], start_idx);

                    if let Some(cand) = cands.get(probe) {
                        let dt_us = samples_to_us(cand.start_sample - prev_anchor, rate);
                        if dt_us <= hw.max_us {
                            next_free[k + 1][probe] = find_free(&mut next_free[k + 1], probe + 1);
                            hop_latencies[k].push(dt_us);
                            total_us += dt_us;
                            let cand_anchor = source_anchor(&spec.stages[k + 1].kind, cand);
                            events.push(CausalEvent {
                                stage_index: k + 1,
                                row_key: cand.row_key.clone(),
                                start_sample: cand.start_sample,
                                end_sample: cand.end_sample,
                                anchor_sample: cand_anchor,
                                summary: cand.summary.clone(),
                                delta_from_prev_us: Some(dt_us),
                            });
                            prev_anchor = cand_anchor;
                            continue;
                        }
                    }

                    let (st, sh) = classify_miss(
                        prev_anchor,
                        k,
                        *hw,
                        &mut stalled_count,
                        &mut clipped_count,
                        &mut hop_stalled,
                        &mut hop_clipped,
                    );
                    status = st;
                    stalled_at_hop = sh;
                    break;
                }

                if status == TraceStatus::Complete {
                    complete_count += 1;
                }
                if traces.len() < MAX_TRACES {
                    traces.push(CausalTrace {
                        id: trace_id,
                        status,
                        stalled_at_hop,
                        total_us,
                        events,
                    });
                } else {
                    truncated = true;
                }
            }
        }
        MatchPolicy::NearestPreceding => {
            let next_by_anchor: Vec<Option<Vec<Option<usize>>>> = (0..num_hops)
                .map(|k| build_next_by_anchor(&stage_events[k], &spec.stages[k].kind))
                .collect();
            for (trace_id, e0) in stage_events[0].iter().enumerate() {
                let mut events = Vec::with_capacity(num_stages);
                let anchor0 = source_anchor(&spec.stages[0].kind, e0);
                events.push(CausalEvent {
                    stage_index: 0,
                    row_key: e0.row_key.clone(),
                    start_sample: e0.start_sample,
                    end_sample: e0.end_sample,
                    anchor_sample: anchor0,
                    summary: e0.summary.clone(),
                    delta_from_prev_us: None,
                });
                let mut prev_anchor = anchor0;
                let mut prev_stage_idx = trace_id;
                let mut total_us = 0.0f64;
                let mut status = TraceStatus::Complete;
                let mut stalled_at_hop = None;

                for (k, hw) in hop_windows.iter().enumerate() {
                    if !hw.valid {
                        let (st, sh) = classify_miss(
                            prev_anchor,
                            k,
                            *hw,
                            &mut stalled_count,
                            &mut clipped_count,
                            &mut hop_stalled,
                            &mut hop_clipped,
                        );
                        status = st;
                        stalled_at_hop = sh;
                        break;
                    }
                    let cands = &stage_events[k + 1];
                    let j = cands.partition_point(|c| {
                        c.start_sample < prev_anchor || samples_to_us(c.start_sample - prev_anchor, rate) < hw.min_us
                    });

                    let mut matched = false;
                    let mut was_preempted = false;
                    if let Some(cand) = cands.get(j) {
                        let dt_us = samples_to_us(cand.start_sample - prev_anchor, rate);
                        if dt_us <= hw.max_us {
                            let next_ev = match &next_by_anchor[k] {
                                Some(map) => map[prev_stage_idx].and_then(|ni| stage_events[k].get(ni)),
                                None => stage_events[k].get(prev_stage_idx + 1),
                            };
                            let preempted = next_ev.is_some_and(|newer| {
                                let newer_anchor = source_anchor(&spec.stages[k].kind, newer);
                                newer_anchor <= cand.start_sample
                                    && samples_to_us(cand.start_sample - newer_anchor, rate) >= hw.min_us
                            });
                            if preempted {
                                was_preempted = true;
                            } else {
                                hop_latencies[k].push(dt_us);
                                total_us += dt_us;
                                let cand_anchor = source_anchor(&spec.stages[k + 1].kind, cand);
                                events.push(CausalEvent {
                                    stage_index: k + 1,
                                    row_key: cand.row_key.clone(),
                                    start_sample: cand.start_sample,
                                    end_sample: cand.end_sample,
                                    anchor_sample: cand_anchor,
                                    summary: cand.summary.clone(),
                                    delta_from_prev_us: Some(dt_us),
                                });
                                prev_anchor = cand_anchor;
                                prev_stage_idx = j;
                                matched = true;
                            }
                        }
                    }

                    if !matched {
                        if was_preempted {
                            stalled_count += 1;
                            hop_stalled[k] += 1;
                            status = TraceStatus::Stalled;
                            stalled_at_hop = Some(k);
                        } else {
                            let (st, sh) = classify_miss(
                                prev_anchor,
                                k,
                                *hw,
                                &mut stalled_count,
                                &mut clipped_count,
                                &mut hop_stalled,
                                &mut hop_clipped,
                            );
                            status = st;
                            stalled_at_hop = sh;
                        }
                        break;
                    }
                }

                if status == TraceStatus::Complete {
                    complete_count += 1;
                }
                if traces.len() < MAX_TRACES {
                    traces.push(CausalTrace {
                        id: trace_id,
                        status,
                        stalled_at_hop,
                        total_us,
                        events,
                    });
                } else {
                    truncated = true;
                }
            }
        }
    }

    let mut hop_means: Vec<Option<f64>> = Vec::with_capacity(num_hops);
    let mut hop_p95s: Vec<Option<f64>> = Vec::with_capacity(num_hops);
    let mut hop_stats = Vec::with_capacity(num_hops);

    for (h, lat) in hop_latencies.iter_mut().enumerate() {
        let count = lat.len() as u64;
        let (min_us, p50_us, p95_us, p99_us, max_us, mean_us) = if lat.is_empty() {
            (None, None, None, None, None, None)
        } else {
            lat.sort_by(f64::total_cmp);
            let sum: f64 = lat.iter().sum();
            (
                Some(lat[0]),
                Some(percentile_sorted(lat, 0.50)),
                Some(percentile_sorted(lat, 0.95)),
                Some(percentile_sorted(lat, 0.99)),
                Some(*lat.last().unwrap()),
                Some(sum / lat.len() as f64),
            )
        };
        hop_means.push(mean_us);
        hop_p95s.push(p95_us);
        hop_stats.push(HopLatencyStats {
            hop_index: h,
            from_stage_id: spec.stages[h].id.clone(),
            to_stage_id: spec.stages[h + 1].id.clone(),
            from_label: spec.stages[h].label.clone(),
            to_label: spec.stages[h + 1].label.clone(),
            count,
            min_us,
            p50_us,
            p95_us,
            p99_us,
            max_us,
            mean_us,
            share_pct: 0.0,
            stalled_here: hop_stalled[h],
            clipped_here: hop_clipped[h],
        });
    }

    let total_mean: f64 = hop_means.iter().flatten().sum();
    if total_mean > 0.0 {
        for (h, stat) in hop_stats.iter_mut().enumerate() {
            if let Some(m) = hop_means[h] {
                stat.share_pct = m / total_mean * 100.0;
            }
        }
    }

    let bottleneck_hop_index = {
        let mut best: Option<(usize, f64, f64, u64)> = None;
        for (h, stat) in hop_stats.iter().enumerate() {
            if stat.count == 0 {
                continue;
            }
            let p95 = hop_p95s[h].unwrap_or(0.0);
            let mean = hop_means[h].unwrap_or(0.0);
            let stalled = stat.stalled_here;
            let better = match best {
                None => true,
                Some((_, bp95, bmean, bstalled)) => {
                    p95 > bp95
                        || (p95 == bp95 && mean > bmean)
                        || (p95 == bp95 && mean == bmean && stalled > bstalled)
                }
            };
            if better {
                best = Some((h, p95, mean, stalled));
            }
        }
        best.map(|(h, _, _, _)| h).or_else(|| {
            hop_stats
                .iter()
                .filter(|s| s.stalled_here > 0)
                .max_by(|a, b| a.stalled_here.cmp(&b.stalled_here).then(b.hop_index.cmp(&a.hop_index)))
                .map(|s| s.hop_index)
        })
    };

    let warning = if warnings.is_empty() {
        None
    } else {
        Some(warnings.join(" "))
    };

    PipelineTraceReport {
        spec_id: spec.id.clone(),
        spec_name: spec.name.clone(),
        complete_count,
        stalled_count,
        clipped_count,
        total_triggers,
        bottleneck_hop_index,
        hop_stats,
        traces,
        truncated,
        warning,
    }
}

fn ch_name(idx: u8, channel_names: &[String]) -> String {
    channel_names
        .get(idx as usize)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("D{idx}"))
}

pub fn suggest_pipelines(
    snap: &Snapshot,
    decoders: &[(u32, DecoderConfig)],
    channel_names: &[String],
) -> Vec<PipelineSpec> {
    let mut sorted: Vec<&(u32, DecoderConfig)> = decoders.iter().collect();
    sorted.sort_by_key(|(id, _)| *id);

    let uart = sorted.iter().find(|(_, c)| matches!(c, DecoderConfig::Uart(_)));
    let can = sorted.iter().find(|(_, c)| matches!(c, DecoderConfig::Can(_)));
    let onewire = sorted.iter().find(|(_, c)| matches!(c, DecoderConfig::OneWire(_)));
    let i2c = sorted.iter().find(|(_, c)| matches!(c, DecoderConfig::I2c(_)));
    let spi = sorted.iter().find(|(_, c)| matches!(c, DecoderConfig::Spi(_)));
    let parallel = sorted.iter().find(|(_, c)| matches!(c, DecoderConfig::Parallel(_)));
    let pwm = sorted.iter().find(|(_, c)| matches!(c, DecoderConfig::Pwm(_)));
    let ws2812 = sorted.iter().find(|(_, c)| matches!(c, DecoderConfig::Ws2812(_)));

    let mut specs = Vec::new();
    let mut seen_names = HashSet::new();

    // Preset 1: Cross-bus pipeline chain (e.g. UART -> I2C -> SPI -> PWM on Demo).
    let mut chain_stages: Vec<PipelineStage> = Vec::new();
    if let Some((id, _)) = uart {
        chain_stages.push(PipelineStage {
            id: format!("stage-uart-{id}"),
            label: format!("UART #{id} Burst"),
            kind: StageKind::Decoder {
                decoder_id: *id,
                row: Some(0),
                class_filter: None,
                text_contains: None,
                group_gap_us: Some(500.0),
            },
            min_delay_us: 0.0,
            max_delay_us: 0.0,
        });
    } else if let Some((id, _)) = can {
        chain_stages.push(PipelineStage {
            id: format!("stage-can-{id}"),
            label: format!("CAN #{id} Frame"),
            kind: StageKind::Decoder {
                decoder_id: *id,
                row: Some(0),
                class_filter: None,
                text_contains: None,
                group_gap_us: Some(200.0),
            },
            min_delay_us: 0.0,
            max_delay_us: 0.0,
        });
    } else if let Some((id, _)) = onewire {
        chain_stages.push(PipelineStage {
            id: format!("stage-1w-{id}"),
            label: format!("1-Wire #{id} Burst"),
            kind: StageKind::Decoder {
                decoder_id: *id,
                row: Some(0),
                class_filter: None,
                text_contains: None,
                group_gap_us: Some(500.0),
            },
            min_delay_us: 0.0,
            max_delay_us: 0.0,
        });
    }

    if let Some((id, _)) = i2c {
        chain_stages.push(PipelineStage {
            id: format!("stage-i2c-{id}"),
            label: format!("I²C #{id} Tx"),
            kind: StageKind::Decoder {
                decoder_id: *id,
                row: None,
                class_filter: None,
                text_contains: None,
                group_gap_us: Some(200.0),
            },
            min_delay_us: 0.0,
            max_delay_us: 5000.0,
        });
    }

    if let Some((id, _)) = spi {
        chain_stages.push(PipelineStage {
            id: format!("stage-spi-{id}"),
            label: format!("SPI #{id} Transfer"),
            kind: StageKind::Decoder {
                decoder_id: *id,
                row: None,
                class_filter: None,
                text_contains: None,
                group_gap_us: Some(200.0),
            },
            min_delay_us: 0.0,
            max_delay_us: 6000.0,
        });
    } else if let Some((id, _)) = parallel {
        chain_stages.push(PipelineStage {
            id: format!("stage-par-{id}"),
            label: format!("Parallel #{id} Burst"),
            kind: StageKind::Decoder {
                decoder_id: *id,
                row: Some(0),
                class_filter: None,
                text_contains: None,
                group_gap_us: Some(200.0),
            },
            min_delay_us: 0.0,
            max_delay_us: 6000.0,
        });
    }

    if let Some((id, _)) = pwm {
        chain_stages.push(PipelineStage {
            id: format!("stage-pwm-{id}"),
            label: format!("PWM #{id} Duty Shift"),
            kind: StageKind::PwmDutyShift {
                decoder_id: *id,
                min_delta_pct: 5.0,
            },
            min_delay_us: 0.0,
            max_delay_us: 3000.0,
        });
    } else if let Some((id, _)) = ws2812 {
        chain_stages.push(PipelineStage {
            id: format!("stage-ws-{id}"),
            label: format!("WS2812 #{id} Frame"),
            kind: StageKind::Decoder {
                decoder_id: *id,
                row: Some(0),
                class_filter: None,
                text_contains: None,
                group_gap_us: Some(200.0),
            },
            min_delay_us: 0.0,
            max_delay_us: 5000.0,
        });
    }

    if chain_stages.len() >= 2 {
        chain_stages[0].min_delay_us = 0.0;
        chain_stages[0].max_delay_us = 0.0;
        let name = chain_stages
            .iter()
            .map(|s| s.label.split(' ').next().unwrap_or(&s.label))
            .collect::<Vec<_>>()
            .join(" → ");
        seen_names.insert(name.clone());
        specs.push(PipelineSpec {
            id: "preset-bus-chain".into(),
            name,
            stages: chain_stages,
            match_policy: MatchPolicy::StrictFifo,
            start_sample: None,
            end_sample: None,
        });
    }

    // Preset 2: SPI CS Assert -> SPI Transfer -> CS Deassert.
    for (id, cfg) in &sorted {
        if let DecoderConfig::Spi(c) = cfg {
            if let Some(cs) = c.cs {
                let cs_lbl = ch_name(cs, channel_names);
                let cs_assert = if c.cs_active_low { EdgeKind::Falling } else { EdgeKind::Rising };
                let cs_deassert = if c.cs_active_low { EdgeKind::Rising } else { EdgeKind::Falling };
                let name = format!("{cs_lbl} Assert → SPI #{id} → {cs_lbl} Release");
                if seen_names.insert(name.clone()) {
                    specs.push(PipelineSpec {
                        id: format!("preset-spi-cs-{id}"),
                        name,
                        stages: vec![
                            PipelineStage {
                                id: format!("spi-{id}-cs-assert"),
                                label: format!("{cs_lbl} Assert"),
                                kind: StageKind::GpioEdge {
                                    channel: cs,
                                    edge: cs_assert,
                                },
                                min_delay_us: 0.0,
                                max_delay_us: 0.0,
                            },
                            PipelineStage {
                                id: format!("spi-{id}-xfer"),
                                label: format!("SPI #{id} Data"),
                                kind: StageKind::Decoder {
                                    decoder_id: *id,
                                    row: None,
                                    class_filter: None,
                                    text_contains: None,
                                    group_gap_us: Some(100.0),
                                },
                                min_delay_us: 0.0,
                                max_delay_us: 1000.0,
                            },
                            PipelineStage {
                                id: format!("spi-{id}-cs-release"),
                                label: format!("{cs_lbl} Release"),
                                kind: StageKind::GpioEdge {
                                    channel: cs,
                                    edge: cs_deassert,
                                },
                                min_delay_us: 0.0,
                                max_delay_us: 2000.0,
                            },
                        ],
                        match_policy: MatchPolicy::StrictFifo,
                        start_sample: None,
                        end_sample: None,
                    });
                }
            }
        }
    }

    // Preset 3: Focused UART -> I2C chain when both are present (if not already identical to preset 1).
    if let (Some((u_id, _)), Some((i_id, _))) = (uart, i2c) {
        let name = format!("UART #{u_id} → I²C #{i_id}");
        if seen_names.insert(name.clone()) {
            specs.push(PipelineSpec {
                id: "preset-uart-i2c".into(),
                name,
                stages: vec![
                    PipelineStage {
                        id: format!("u2i-uart-{u_id}"),
                        label: format!("UART #{u_id} Burst"),
                        kind: StageKind::Decoder {
                            decoder_id: *u_id,
                            row: Some(0),
                            class_filter: None,
                            text_contains: None,
                            group_gap_us: Some(500.0),
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 0.0,
                    },
                    PipelineStage {
                        id: format!("u2i-i2c-{i_id}"),
                        label: format!("I²C #{i_id} Tx"),
                        kind: StageKind::Decoder {
                            decoder_id: *i_id,
                            row: None,
                            class_filter: None,
                            text_contains: None,
                            group_gap_us: Some(200.0),
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 5000.0,
                    },
                ],
                match_policy: MatchPolicy::StrictFifo,
                start_sample: None,
                end_sample: None,
            });
        }
    }

    // Preset 4: Focused I2C -> SPI chain.
    if let (Some((i_id, _)), Some((s_id, _))) = (i2c, spi) {
        let name = format!("I²C #{i_id} → SPI #{s_id}");
        if seen_names.insert(name.clone()) {
            specs.push(PipelineSpec {
                id: "preset-i2c-spi".into(),
                name,
                stages: vec![
                    PipelineStage {
                        id: format!("i2s-i2c-{i_id}"),
                        label: format!("I²C #{i_id} Tx"),
                        kind: StageKind::Decoder {
                            decoder_id: *i_id,
                            row: None,
                            class_filter: None,
                            text_contains: None,
                            group_gap_us: Some(200.0),
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 0.0,
                    },
                    PipelineStage {
                        id: format!("i2s-spi-{s_id}"),
                        label: format!("SPI #{s_id} Transfer"),
                        kind: StageKind::Decoder {
                            decoder_id: *s_id,
                            row: None,
                            class_filter: None,
                            text_contains: None,
                            group_gap_us: Some(200.0),
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 6000.0,
                    },
                ],
                match_policy: MatchPolicy::StrictFifo,
                start_sample: None,
                end_sample: None,
            });
        }
    }

    // Fallback starter template using active channels when < 2 decoders or no presets matched.
    if specs.is_empty() && snap.len >= 2 {
        let ch_count = snap.meta.channels.min(16) as u8;
        let active_channels: Vec<u8> = (0..ch_count)
            .filter(|&ch| snap.next_change(1u16 << ch, 0).is_some())
            .collect();
        if let Some((dec_id, dec_cfg)) = sorted.first() {
            if let Some(&ch) = active_channels.last() {
                let lbl = ch_name(ch, channel_names);
                specs.push(PipelineSpec {
                    id: "preset-decoder-gpio".into(),
                    name: format!("{} #{dec_id} → {lbl} Edge", dec_cfg.kind_name()),
                    stages: vec![
                        PipelineStage {
                            id: format!("dec-{dec_id}-start"),
                            label: format!("{} #{dec_id}", dec_cfg.kind_name()),
                            kind: StageKind::Decoder {
                                decoder_id: *dec_id,
                                row: None,
                                class_filter: None,
                                text_contains: None,
                                group_gap_us: Some(200.0),
                            },
                            min_delay_us: 0.0,
                            max_delay_us: 0.0,
                        },
                        PipelineStage {
                            id: format!("gpio-{ch}-edge"),
                            label: format!("{lbl} Edge"),
                            kind: StageKind::GpioEdge {
                                channel: ch,
                                edge: EdgeKind::Any,
                            },
                            min_delay_us: 0.0,
                            max_delay_us: 5000.0,
                        },
                    ],
                    match_policy: MatchPolicy::StrictFifo,
                    start_sample: None,
                    end_sample: None,
                });
            }
        } else if active_channels.len() >= 2 {
            let a = active_channels[0];
            let b = active_channels[1];
            let la = ch_name(a, channel_names);
            let lb = ch_name(b, channel_names);
            specs.push(PipelineSpec {
                id: "preset-gpio-chain".into(),
                name: format!("{la} → {lb} Edge Chain"),
                stages: vec![
                    PipelineStage {
                        id: format!("gpio-{a}-src"),
                        label: format!("{la} Edge"),
                        kind: StageKind::GpioEdge {
                            channel: a,
                            edge: EdgeKind::Any,
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 0.0,
                    },
                    PipelineStage {
                        id: format!("gpio-{b}-dst"),
                        label: format!("{lb} Edge"),
                        kind: StageKind::GpioEdge {
                            channel: b,
                            edge: EdgeKind::Any,
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 5000.0,
                    },
                ],
                match_policy: MatchPolicy::StrictFifo,
                start_sample: None,
                end_sample: None,
            });
        }
    }

    specs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Capture;
    use crate::decoders::testutil::Builder;
    use crate::decoders::{
        can, CanConfig, ClkEdge, Format, I2cConfig, I2sConfig, I2sVariant, OneWireConfig,
        ParallelConfig, PwmConfig, SpiConfig, UartConfig, Ws2812Config,
    };
    use crate::devices::demo;
    use std::sync::atomic::AtomicBool;

    fn make_snap_with_edges(rate: u64, len: usize, ch_edges: &[(u8, &[usize])]) -> Snapshot {
        let mut raw = vec![0u8; len];
        for &(ch, edges) in ch_edges {
            for &pos in edges {
                if pos < len {
                    for s in &mut raw[pos..] {
                        *s ^= 1 << ch;
                    }
                }
            }
        }
        let cap = Capture::new(rate, 8);
        cap.append(&raw);
        cap.snapshot()
    }

    fn gpio_stage(id: &str, ch: u8, edge: EdgeKind, min_delay_us: f64, max_delay_us: f64) -> PipelineStage {
        PipelineStage {
            id: id.into(),
            label: format!("D{ch}"),
            kind: StageKind::GpioEdge { channel: ch, edge },
            min_delay_us,
            max_delay_us,
        }
    }

    #[test]
    fn serde_roundtrip_stage_kind_and_pipeline_spec() {
        let json_in = r#"{
            "id": "pipe-1",
            "name": "UART -> GPIO -> PWM",
            "matchPolicy": "nearestPreceding",
            "stages": [
                {
                    "id": "s0",
                    "label": "UART",
                    "kind": { "kind": "decoder", "decoderId": 1, "row": 0, "classFilter": 0, "textContains": "temp", "groupGapUs": 500 },
                    "minDelayUs": 0,
                    "maxDelayUs": 0
                },
                {
                    "id": "s1",
                    "label": "CS",
                    "kind": { "kind": "gpioEdge", "channel": 6, "edge": "falling" },
                    "minDelayUs": 10,
                    "maxDelayUs": 2500
                },
                {
                    "id": "s2",
                    "label": "PWM",
                    "kind": { "kind": "pwmDutyShift", "decoderId": 4, "minDeltaPct": 5.0 },
                    "minDelayUs": 0,
                    "maxDelayUs": 3000
                }
            ]
        }"#;
        let spec: PipelineSpec = serde_json::from_str(json_in).unwrap();
        assert_eq!(spec.match_policy, MatchPolicy::NearestPreceding);
        assert_eq!(spec.stages.len(), 3);
        assert!(matches!(
            spec.stages[0].kind,
            StageKind::Decoder {
                decoder_id: 1,
                row: Some(0),
                class_filter: Some(0),
                ..
            }
        ));
        let re_json = serde_json::to_string(&spec).unwrap();
        assert!(re_json.contains("\"matchPolicy\":\"nearestPreceding\""));
        assert!(re_json.contains("\"kind\":\"pwmDutyShift\""));

        let rk = RowKey::Decoder { decoder_id: 2, row: 1 };
        let rk_json = serde_json::to_string(&rk).unwrap();
        assert_eq!(rk_json, r#"{"kind":"decoder","decoderId":2,"row":1}"#);
    }

    #[test]
    fn decoder_stage_uart_burst_grouping_and_substring_match() {
        let rate = 20_000_000;
        let cap = Capture::new(rate, 8);
        cap.append(&demo::pattern_for_test(rate));
        let snap = cap.snapshot();
        let no = AtomicBool::new(false);

        for fmt in [Format::Ascii, Format::Hex] {
            let uart_cfg = DecoderConfig::Uart(UartConfig {
                channel: 0,
                baud: 115_200.0,
                format: fmt,
                ..Default::default()
            });
            let rows = uart_cfg.decode(&snap, &no);
            let decoders = vec![(1, uart_cfg, rows)];

            let mut dummy_warn = Vec::new();
            let mut trunc = false;
            let all_bursts = extract_decoder_events(
                1,
                Some(0),
                None,
                None,
                Some(500.0),
                &decoders,
                rate,
                0,
                snap.len,
                &mut dummy_warn,
                &mut trunc,
            );
            assert_eq!(all_bursts.len(), 2, "expected 2 UART bursts for {fmt:?}");
            assert!(all_bursts[0].summary.contains("Hello from Edgewise!"));
            assert!(all_bursts[1].summary.contains("temp=23.5C"));

            let filtered = extract_decoder_events(
                1,
                Some(0),
                None,
                Some("TEMP="),
                Some(500.0),
                &decoders,
                rate,
                0,
                snap.len,
                &mut dummy_warn,
                &mut trunc,
            );
            assert_eq!(filtered.len(), 1);
            assert!(filtered[0].summary.contains("temp=23.5C"));
        }
    }

    #[test]
    fn decoder_stage_i2c_transaction_grouping_with_repeated_start_and_nack() {
        let rate = 20_000_000;
        let cap = Capture::new(rate, 8);
        cap.append(&demo::pattern_for_test(rate));
        let snap = cap.snapshot();
        let no = AtomicBool::new(false);

        let i2c_cfg = DecoderConfig::I2c(I2cConfig {
            scl: 1,
            sda: 2,
            format: Format::Hex,
        });
        let spi_cfg = DecoderConfig::Spi(SpiConfig {
            clk: 3,
            mosi: Some(4),
            miso: Some(5),
            cs: Some(6),
            ..Default::default()
        });
        let decoders = vec![
            (2, i2c_cfg.clone(), i2c_cfg.decode(&snap, &no)),
            (3, spi_cfg.clone(), spi_cfg.decode(&snap, &no)),
        ];

        let mut warn = Vec::new();
        let mut trunc = false;
        let i2c_txs = extract_decoder_events(
            2,
            None,
            None,
            None,
            Some(200.0),
            &decoders,
            rate,
            0,
            snap.len,
            &mut warn,
            &mut trunc,
        );
        // S..Sr..P must stay unified as 2 total transactions (not 3).
        assert_eq!(i2c_txs.len(), 2);
        assert!(i2c_txs[1].summary.contains("Read 0x50") && i2c_txs[1].summary.contains("NACK"));

        let nack_only = extract_decoder_events(
            2,
            None,
            Some(class::WARN),
            Some("nack"),
            Some(200.0),
            &decoders,
            rate,
            0,
            snap.len,
            &mut warn,
            &mut trunc,
        );
        assert_eq!(nack_only.len(), 1);
        assert_eq!(nack_only[0].row_key, RowKey::Decoder { decoder_id: 2, row: 1 });

        // Ungrouped SPI MISO match lands on row 1.
        let miso_hit = extract_decoder_events(
            3,
            None,
            Some(class::ADDRESS),
            Some("0xEF"),
            None,
            &decoders,
            rate,
            0,
            snap.len,
            &mut warn,
            &mut trunc,
        );
        assert_eq!(miso_hit.len(), 1);
        assert_eq!(miso_hit[0].row_key, RowKey::Decoder { decoder_id: 3, row: 1 });
    }

    #[test]
    fn pwm_duty_shift_parsing_and_step_vs_ramp() {
        assert_eq!(parse_pwm_duty_pct("25.0% · 10.0 kHz"), Some(25.0));
        assert_eq!(parse_pwm_duty_pct("  75.5% · 1.2 MHz "), Some(75.5));
        assert_eq!(parse_pwm_duty_pct("NaN% · 10.0 kHz"), None);
        assert_eq!(parse_pwm_duty_pct("105.0% · 10.0 kHz"), None);

        // Step change 25% -> 75%
        let mut b = Builder::new(0);
        for high in [25usize, 25usize, 75usize, 75usize] {
            b.set(0, true);
            b.hold(high - 1);
            b.set(0, false);
            b.hold(100 - high - 1);
        }
        b.set(0, true);
        b.hold(10);
        let snap = b.snap(1_000_000);
        let cfg = DecoderConfig::Pwm(PwmConfig::default());
        let rows = cfg.decode(&snap, &AtomicBool::new(false));
        let decs = vec![(1, cfg, rows)];
        let mut warn = Vec::new();
        let mut trunc = false;
        let shifts = extract_pwm_shift_events(1, 10.0, &decs, 0, snap.len, &mut warn, &mut trunc);
        assert_eq!(shifts.len(), 1);
        assert!(shifts[0].summary.contains("25.0% → 75.0%"));

        // Smooth ramp on Demo 10 kHz PWM (0.4% per cycle) with min_delta_pct = 5.0%
        let rate = 20_000_000;
        let cap = Capture::new(rate, 8);
        cap.append(&demo::pattern_for_test(rate));
        let demo_snap = cap.snapshot();
        let demo_pwm = DecoderConfig::Pwm(PwmConfig {
            channel: 7,
            active_high: true,
        });
        let demo_decs = vec![(
            7,
            demo_pwm.clone(),
            demo_pwm.decode(&demo_snap, &AtomicBool::new(false)),
        )];
        let ramp_shifts = extract_pwm_shift_events(7, 5.0, &demo_decs, 0, demo_snap.len, &mut warn, &mut trunc);
        assert!(ramp_shifts.len() >= 10, "expected ramp shifts, got {}", ramp_shifts.len());
    }

    #[test]
    fn strict_fifo_vs_nearest_preceding_semantics() {
        // At 1 MHz (1 sample = 1 µs):
        // D0 rising at 100 and 120; D1 rising at 150.
        let snap = make_snap_with_edges(1_000_000, 1000, &[(0, &[100, 110, 120, 130]), (1, &[150, 160])]);

        let mut spec = PipelineSpec {
            id: "fifo-vs-nearest".into(),
            name: "Policy Test".into(),
            stages: vec![
                gpio_stage("s0", 0, EdgeKind::Rising, 0.0, 0.0),
                gpio_stage("s1", 1, EdgeKind::Rising, 0.0, 100.0),
            ],
            match_policy: MatchPolicy::StrictFifo,
            start_sample: None,
            end_sample: None,
        };

        let fifo = trace_pipeline(&snap, &[], &spec);
        assert_eq!((fifo.complete_count, fifo.stalled_count), (1, 1));
        assert_eq!(fifo.traces[0].status, TraceStatus::Complete);
        assert_eq!(fifo.traces[0].events[0].start_sample, 100);
        assert_eq!(fifo.traces[0].events[1].start_sample, 150);
        assert_eq!(fifo.traces[0].total_us, 50.0);
        assert_eq!(fifo.traces[1].status, TraceStatus::Stalled);
        assert_eq!(fifo.traces[1].stalled_at_hop, Some(0));

        spec.match_policy = MatchPolicy::NearestPreceding;
        let nearest = trace_pipeline(&snap, &[], &spec);
        assert_eq!((nearest.complete_count, nearest.stalled_count), (1, 1));
        assert_eq!(nearest.traces[0].status, TraceStatus::Stalled); // preempted by 120!
        assert_eq!(nearest.traces[1].status, TraceStatus::Complete);
        assert_eq!(nearest.traces[1].events[0].start_sample, 120);
        assert_eq!(nearest.traces[1].events[1].start_sample, 150);
        assert_eq!(nearest.traces[1].total_us, 30.0);
    }

    #[test]
    fn stalled_vs_boundary_clipped_classification() {
        // 1 MHz (1 sample = 1 µs), max_delay = 50 µs.
        // Trigger 1 at 100: hi - 100 = 220 >= 50 => Stalled.
        // Trigger 2 at 300: hi = 320, hi - 300 = 20 < 50 => Clipped.
        let snap = make_snap_with_edges(1_000_000, 320, &[(0, &[100, 110, 300, 310])]);
        let spec = PipelineSpec {
            id: "stall-clip".into(),
            name: "Stall vs Clip".into(),
            stages: vec![
                gpio_stage("s0", 0, EdgeKind::Rising, 0.0, 0.0),
                gpio_stage("s1", 1, EdgeKind::Rising, 0.0, 50.0),
            ],
            match_policy: MatchPolicy::StrictFifo,
            start_sample: None,
            end_sample: None,
        };
        let rep = trace_pipeline(&snap, &[], &spec);
        assert_eq!((rep.complete_count, rep.stalled_count, rep.clipped_count), (0, 1, 1));
        assert_eq!(rep.traces[0].status, TraceStatus::Stalled);
        assert_eq!(rep.traces[0].stalled_at_hop, Some(0));
        assert_eq!(rep.traces[1].status, TraceStatus::Clipped);
        assert_eq!(rep.traces[1].stalled_at_hop, None);
        assert_eq!(rep.hop_stats[0].stalled_here, 1);
        assert_eq!(rep.hop_stats[0].clipped_here, 1);
    }

    #[test]
    fn hop_latency_percentiles_share_pct_bottleneck_and_500_trace_cap() {
        // 600 triggers on D0, Hop 0 (D0->D1) = 10 µs, Hop 1 (D1->D2) = 100 µs (bottleneck).
        let mut e0 = Vec::with_capacity(1200);
        let mut e1 = Vec::with_capacity(1200);
        let mut e2 = Vec::with_capacity(1200);
        for i in 0..600usize {
            let base = 100 + i * 200;
            e0.push(base);
            e0.push(base + 5);
            e1.push(base + 10);
            e1.push(base + 15);
            e2.push(base + 110);
            e2.push(base + 115);
        }
        let snap = make_snap_with_edges(1_000_000, 600 * 200 + 300, &[(0, &e0), (1, &e1), (2, &e2)]);
        let spec = PipelineSpec {
            id: "cap-test".into(),
            name: "3-Stage Cap".into(),
            stages: vec![
                gpio_stage("s0", 0, EdgeKind::Rising, 0.0, 0.0),
                gpio_stage("s1", 1, EdgeKind::Rising, 0.0, 50.0),
                gpio_stage("s2", 2, EdgeKind::Rising, 0.0, 150.0),
            ],
            match_policy: MatchPolicy::StrictFifo,
            start_sample: None,
            end_sample: None,
        };
        let rep = trace_pipeline(&snap, &[], &spec);
        assert_eq!(rep.complete_count, 600);
        assert_eq!(rep.total_triggers, 600);
        assert_eq!(rep.traces.len(), MAX_TRACES);
        assert!(rep.truncated);
        assert_eq!(rep.bottleneck_hop_index, Some(1));
        assert_eq!(rep.hop_stats[0].count, 600);
        assert_eq!(rep.hop_stats[1].count, 600);
        let share_sum: f64 = rep.hop_stats.iter().map(|h| h.share_pct).sum();
        assert!((share_sum - 100.0).abs() < 1e-6);
        for h in &rep.hop_stats {
            assert!(h.p50_us.unwrap() <= h.p95_us.unwrap());
            assert!(h.p95_us.unwrap() <= h.p99_us.unwrap());
            assert!(h.p99_us.unwrap() <= h.max_us.unwrap());
        }
    }

    #[test]
    fn degenerate_and_invalid_inputs() {
        let snap0 = make_snap_with_edges(0, 100, &[]);
        let valid_spec = PipelineSpec {
            id: "p".into(),
            name: "P".into(),
            stages: vec![
                gpio_stage("s0", 0, EdgeKind::Rising, 0.0, 0.0),
                gpio_stage("s1", 1, EdgeKind::Rising, 0.0, 100.0),
            ],
            match_policy: MatchPolicy::StrictFifo,
            start_sample: None,
            end_sample: None,
        };
        let r0 = trace_pipeline(&snap0, &[], &valid_spec);
        assert!(r0.warning.as_deref().unwrap().contains("0 Hz"));

        let snap = make_snap_with_edges(1_000_000, 100, &[(0, &[10, 20])]);
        let too_few = PipelineSpec {
            stages: vec![gpio_stage("s0", 0, EdgeKind::Rising, 0.0, 0.0)],
            ..valid_spec.clone()
        };
        assert!(trace_pipeline(&snap, &[], &too_few).warning.is_some());

        let too_many = PipelineSpec {
            stages: (0..6).map(|i| gpio_stage(&format!("s{i}"), 0, EdgeKind::Rising, 0.0, 10.0)).collect(),
            ..valid_spec.clone()
        };
        assert!(trace_pipeline(&snap, &[], &too_many).warning.is_some());

        let bad_bounds = PipelineSpec {
            stages: vec![
                PipelineStage {
                    id: "s0".into(),
                    label: "Dec".into(),
                    kind: StageKind::Decoder {
                        decoder_id: 99,
                        row: None,
                        class_filter: None,
                        text_contains: None,
                        group_gap_us: None,
                    },
                    min_delay_us: 0.0,
                    max_delay_us: 0.0,
                },
                gpio_stage("s1", 12, EdgeKind::Rising, 200.0, 50.0), // out-of-range ch + min > max
            ],
            ..valid_spec.clone()
        };
        let rb = trace_pipeline(&snap, &[], &bad_bounds);
        let w = rb.warning.unwrap();
        assert!(w.contains("99"));
        assert!(w.contains("D12"));
        assert!(w.contains("minDelayUs"));

        let nan_bounds = PipelineSpec {
            stages: vec![
                gpio_stage("s0", 0, EdgeKind::Rising, 0.0, 0.0),
                gpio_stage("s1", 1, EdgeKind::Rising, f64::NAN, -5.0),
            ],
            start_sample: Some(80),
            end_sample: Some(20),
            ..valid_spec
        };
        let rn = trace_pipeline(&snap, &[], &nan_bounds);
        assert!(rn.warning.is_some());
    }

    #[test]
    fn demo_20mhz_suggest_and_trace_pipeline() {
        let rate = 20_000_000;
        let cap = Capture::new(rate, 8);
        cap.append(&demo::pattern_for_test(rate));
        let snap = cap.snapshot();
        let no = AtomicBool::new(false);

        let cfgs = vec![
            (1, DecoderConfig::Uart(UartConfig { channel: 0, baud: 115_200.0, format: Format::Ascii, ..Default::default() })),
            (2, DecoderConfig::I2c(I2cConfig { scl: 1, sda: 2, format: Format::Hex })),
            (3, DecoderConfig::Spi(SpiConfig { clk: 3, mosi: Some(4), miso: Some(5), cs: Some(6), ..Default::default() })),
            (4, DecoderConfig::Pwm(PwmConfig { channel: 7, active_high: true })),
        ];
        let dec_data: Vec<(u32, DecoderConfig, Vec<Vec<Annotation>>)> = cfgs
            .iter()
            .map(|(id, cfg)| (*id, cfg.clone(), cfg.decode(&snap, &no)))
            .collect();
        let names = vec![
            "UART_RX".into(),
            "I2C_SCL".into(),
            "I2C_SDA".into(),
            "SPI_CLK".into(),
            "SPI_MOSI".into(),
            "SPI_MISO".into(),
            "SPI_CS".into(),
            "PWM_OUT".into(),
        ];

        let presets = suggest_pipelines(&snap, &cfgs, &names);
        assert!(presets.len() >= 2, "expected multiple presets, got {}", presets.len());
        assert_eq!(presets[0].id, "preset-bus-chain");
        assert_eq!(presets[0].stages.len(), 4);

        let rep_chain = trace_pipeline(&snap, &dec_data, &presets[0]);
        assert_eq!(rep_chain.complete_count, 1, "expected 1 complete 4-stage trace on Demo: {rep_chain:?}");
        assert_eq!(rep_chain.stalled_count, 1, "expected 1 stalled 2nd UART burst on Demo: {rep_chain:?}");
        assert_eq!(rep_chain.clipped_count, 0);
        assert!(rep_chain.bottleneck_hop_index.is_some());
        assert_eq!(rep_chain.traces[0].events.len(), 4);
        assert!(rep_chain.traces[0].total_us > 5000.0 && rep_chain.traces[0].total_us < 10000.0);

        let spi_cs = presets.iter().find(|p| p.id == "preset-spi-cs-3").unwrap();
        let rep_spi = trace_pipeline(&snap, &dec_data, spi_cs);
        assert_eq!(rep_spi.complete_count, 2, "expected 2 complete SPI CS frames on Demo: {rep_spi:?}");
        assert_eq!(rep_spi.stalled_count, 0);
    }

    #[test]
    fn nearest_preceding_preempted_near_capture_end_is_stalled() {
        // 1 MHz (1 sample = 1 us), len = 200.
        // D0 rising at 100 and 150; D1 rising at 180; max_delay_us = 120.
        // Under NearestPreceding, D0@100 is preempted by D0@150 (since 180 - 150 = 30 >= 0).
        // Even though hi - 100 = 100 < 120, D0@100 MUST be Stalled (not Clipped) because it was preempted.
        let snap = make_snap_with_edges(1_000_000, 200, &[(0, &[100, 110, 150, 160]), (1, &[180, 190])]);
        let spec = PipelineSpec {
            id: "np-preempt-end".into(),
            name: "NP Preempt Near End".into(),
            stages: vec![
                gpio_stage("s0", 0, EdgeKind::Rising, 0.0, 0.0),
                gpio_stage("s1", 1, EdgeKind::Rising, 0.0, 120.0),
            ],
            match_policy: MatchPolicy::NearestPreceding,
            start_sample: None,
            end_sample: None,
        };
        let rep = trace_pipeline(&snap, &[], &spec);
        assert_eq!(rep.complete_count, 1);
        assert_eq!(rep.stalled_count, 1);
        assert_eq!(rep.clipped_count, 0);
        assert_eq!(rep.traces[0].status, TraceStatus::Stalled);
        assert_eq!(rep.traces[0].stalled_at_hop, Some(0));
        assert_eq!(rep.traces[1].status, TraceStatus::Complete);
        assert_eq!(rep.hop_stats[0].stalled_here, 1);
        assert_eq!(rep.hop_stats[0].clipped_here, 0);

        // Contrast: when no D1 candidate exists, D0@150 (hi - 150 = 50 < 120) is Clipped.
        let snap_no_d1 = make_snap_with_edges(1_000_000, 200, &[(0, &[150, 160])]);
        let rep_clip = trace_pipeline(&snap_no_d1, &[], &spec);
        assert_eq!((rep_clip.complete_count, rep_clip.stalled_count, rep_clip.clipped_count), (0, 0, 1));
        assert_eq!(rep_clip.traces[0].status, TraceStatus::Clipped);
    }

    #[test]
    fn nearest_preceding_overlapping_non_monotonic_end_samples() {
        // 1 MHz (1 sample = 1 us).
        // Multi-row decoder (CAN) emits overlapping annotations sorted by (start, row):
        //   idx 0: row 0 [100..500] -> source_anchor = 500
        //   idx 1: row 1 [110..200] -> source_anchor = 200 (< 500!)
        // Followed by D1 rising at 550 (max_delay_us = 400).
        // With build_next_by_anchor, idx 0 (anchor 500) is NOT falsely preempted by idx 1 (anchor 200).
        let snap = make_snap_with_edges(1_000_000, 700, &[(1, &[550, 560])]);
        let decs = vec![(
            1,
            DecoderConfig::Can(CanConfig::default()),
            vec![
                vec![Annotation {
                    start: 100,
                    end: 500,
                    row: 0,
                    class: class::DATA,
                    text: "0x123 [1] AA".into(),
                }],
                vec![Annotation {
                    start: 110,
                    end: 200,
                    row: 1,
                    class: class::DATA,
                    text: "ID 0x123".into(),
                }],
                vec![],
            ],
        )];
        let spec = PipelineSpec {
            id: "np-non-mono".into(),
            name: "Non-monotonic end samples".into(),
            stages: vec![
                PipelineStage {
                    id: "s0".into(),
                    label: "CAN".into(),
                    kind: StageKind::Decoder {
                        decoder_id: 1,
                        row: None,
                        class_filter: Some(class::DATA),
                        text_contains: None,
                        group_gap_us: None,
                    },
                    min_delay_us: 0.0,
                    max_delay_us: 0.0,
                },
                gpio_stage("s1", 1, EdgeKind::Rising, 0.0, 400.0),
            ],
            match_policy: MatchPolicy::NearestPreceding,
            start_sample: None,
            end_sample: None,
        };
        let rep = trace_pipeline(&snap, &decs, &spec);
        assert_eq!(rep.complete_count, 1);
        assert_eq!(rep.stalled_count, 1);
        assert_eq!(rep.traces[0].status, TraceStatus::Complete);
        assert_eq!(rep.traces[0].events[0].anchor_sample, 500);
        assert_eq!(rep.traces[0].events[1].anchor_sample, 550);
        assert_eq!(rep.traces[0].total_us, 50.0);
        assert_eq!(rep.traces[1].status, TraceStatus::Stalled);
    }

    #[test]
    fn pwm_duty_shift_ieee754_exact_boundary() {
        // 10 MHz: 1000 samples/cycle => 32/1000 = 3.2%, 82/1000 = 8.2%.
        // In IEEE-754: (8.2_f64 - 3.2_f64).abs() == 4.999999999999999 < 5.0!
        let mut b = Builder::new(0);
        for high in [32usize, 82usize] {
            b.set(0, true);
            b.hold(high - 1);
            b.set(0, false);
            b.hold(1000 - high - 1);
        }
        b.set(0, true);
        b.hold(20);
        // D1 rising edge 10 us after the shifted PWM cycle start (sample 1000 -> 1100 at 10 MHz)
        b.set(1, true);
        b.hold(50);
        b.set(1, false);
        let snap = b.snap(10_000_000);

        let cfg = DecoderConfig::Pwm(PwmConfig::default());
        let rows = cfg.decode(&snap, &AtomicBool::new(false));
        let decs = vec![(1, cfg, rows)];

        let mut warn = Vec::new();
        let mut trunc = false;
        let shifts = extract_pwm_shift_events(1, 5.0, &decs, 0, snap.len, &mut warn, &mut trunc);
        assert_eq!(shifts.len(), 1, "expected 3.2% -> 8.2% to pass min_delta_pct=5.0");
        assert!(warn.is_empty());

        // Also verify trace_pipeline populates anchor_sample == start_sample for PwmDutyShift.
        let spec = PipelineSpec {
            id: "pwm-anchor".into(),
            name: "PWM Anchor".into(),
            stages: vec![
                PipelineStage {
                    id: "s0".into(),
                    label: "PWM".into(),
                    kind: StageKind::PwmDutyShift {
                        decoder_id: 1,
                        min_delta_pct: 5.0,
                    },
                    min_delay_us: 0.0,
                    max_delay_us: 0.0,
                },
                gpio_stage("s1", 1, EdgeKind::Rising, 0.0, 200.0),
            ],
            match_policy: MatchPolicy::StrictFifo,
            start_sample: None,
            end_sample: None,
        };
        let rep = trace_pipeline(&snap, &decs, &spec);
        assert_eq!(rep.complete_count, 1);
        let pwm_ev = &rep.traces[0].events[0];
        assert_eq!(pwm_ev.anchor_sample, pwm_ev.start_sample);
        assert!(pwm_ev.end_sample > pwm_ev.start_sample);

        // Edge cases: constant 50.0% -> 50.0% with min_delta_pct = 0.0 vs 1e-10, and invalid negative/NaN.
        let mut b_const = Builder::new(0);
        for _ in 0..2 {
            b_const.set(0, true);
            b_const.hold(49);
            b_const.set(0, false);
            b_const.hold(49);
        }
        b_const.set(0, true);
        b_const.hold(5);
        let snap_const = b_const.snap(1_000_000);
        let cfg_const = DecoderConfig::Pwm(PwmConfig::default());
        let decs_const = vec![(1, cfg_const.clone(), cfg_const.decode(&snap_const, &AtomicBool::new(false)))];

        let mut w0 = Vec::new();
        assert_eq!(
            extract_pwm_shift_events(1, 0.0, &decs_const, 0, snap_const.len, &mut w0, &mut trunc).len(),
            1
        );
        assert_eq!(
            extract_pwm_shift_events(1, 1e-10, &decs_const, 0, snap_const.len, &mut w0, &mut trunc).len(),
            0
        );

        let mut w_neg = Vec::new();
        assert_eq!(
            extract_pwm_shift_events(1, -1.0, &decs, 0, snap.len, &mut w_neg, &mut trunc).len(),
            1
        );
        assert!(!w_neg.is_empty());

        let mut w_nan = Vec::new();
        assert_eq!(
            extract_pwm_shift_events(1, f64::NAN, &decs, 0, snap.len, &mut w_nan, &mut trunc).len(),
            1
        );
        assert!(!w_nan.is_empty());
    }

    #[test]
    fn miso_only_spi_ungrouped_and_suggest_pipelines() {
        // clk=0, mosi=None, miso=Some(2), cs=None. Send 0xAB (1010_1011) MSB first on D2.
        let mut b = Builder::new(0);
        b.hold(10);
        let byte = 0xABu8;
        for i in (0..8).rev() {
            b.set(0, false);
            b.set(2, (byte >> i) & 1 == 1);
            b.hold(4);
            b.set(0, true);
            b.hold(4);
        }
        b.set(0, false);
        b.hold(10);
        // Trigger a subsequent GPIO edge on D3 so preset-decoder-gpio completes.
        b.set(3, true);
        b.hold(10);
        b.set(3, false);
        b.hold(10);

        let snap = b.snap(1_000_000);
        let spi_cfg = DecoderConfig::Spi(SpiConfig {
            clk: 0,
            mosi: None,
            miso: Some(2),
            cs: None,
            ..Default::default()
        });
        let rows = spi_cfg.decode(&snap, &AtomicBool::new(false));
        assert!(rows[0].is_empty(), "MOSI row 0 should be empty");
        assert_eq!(rows[1].len(), 1, "MISO row 1 should have 1 byte");

        let decs = vec![(1, spi_cfg.clone(), rows)];
        let mut warn = Vec::new();
        let mut trunc = false;
        let evs = extract_decoder_events(1, None, None, None, None, &decs, 1_000_000, 0, snap.len, &mut warn, &mut trunc);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].row_key, RowKey::Decoder { decoder_id: 1, row: 1 });
        assert_eq!(evs[0].summary, "0xAB");

        let presets = suggest_pipelines(&snap, &[(1, spi_cfg)], &[]);
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].id, "preset-decoder-gpio");
        assert!(matches!(
            presets[0].stages[0].kind,
            StageKind::Decoder { row: None, .. }
        ));
        let rep = trace_pipeline(&snap, &decs, &presets[0]);
        assert_eq!(rep.complete_count, 1);
    }

    #[test]
    fn multi_row_decoders_can_onewire_i2s_parallel_ws2812() {
        let no = AtomicBool::new(false);

        // 1. CAN: normal frame + stuff-error-only frame (rows[0] empty on stuff-error-only capture).
        {
            let mut b = Builder::new(1);
            can::tests::build_can_frame(&mut b, 0, 20, 0x123, false, &[0xDE, 0xAD], true);
            b.hold(50);
            b.set(2, true);
            b.hold(20);
            let snap = b.snap(10_000_000);
            let cfg = DecoderConfig::Can(CanConfig { channel: 0, bitrate: 500_000.0, ..Default::default() });
            let decs = vec![(1, cfg.clone(), cfg.decode(&snap, &no))];
            let spec = PipelineSpec {
                id: "can-pipe".into(),
                name: "CAN".into(),
                stages: vec![
                    PipelineStage {
                        id: "s0".into(),
                        label: "CAN".into(),
                        kind: StageKind::Decoder {
                            decoder_id: 1,
                            row: None,
                            class_filter: None,
                            text_contains: None,
                            group_gap_us: Some(50.0),
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 0.0,
                    },
                    gpio_stage("s1", 2, EdgeKind::Rising, 0.0, 500.0),
                ],
                match_policy: MatchPolicy::StrictFifo,
                start_sample: None,
                end_sample: None,
            };
            let rep = trace_pipeline(&snap, &decs, &spec);
            assert_eq!(rep.complete_count, 1);

            // Stuff-error-only CAN: SOF (0) followed by 6 consecutive 0s (triggers stuff error on row 2, rows[0] empty).
            let mut b_err = Builder::new(1);
            b_err.set(0, false);
            b_err.hold(20 * 7 - 1);
            b_err.set(0, true);
            b_err.hold(100);
            b_err.set(2, true);
            b_err.hold(20);
            let snap_err = b_err.snap(10_000_000);
            let rows_err = cfg.decode(&snap_err, &no);
            assert!(rows_err[0].is_empty() && !rows_err[2].is_empty());
            let decs_err = vec![(1, cfg.clone(), rows_err)];
            let mut warn = Vec::new();
            let mut trunc = false;
            let ungrouped = extract_decoder_events(1, None, None, None, None, &decs_err, 10_000_000, 0, snap_err.len, &mut warn, &mut trunc);
            assert_eq!(ungrouped.len(), 1);
            assert_eq!(ungrouped[0].row_key, RowKey::Decoder { decoder_id: 1, row: 2 });
            let grouped = extract_decoder_events(1, None, None, None, Some(50.0), &decs_err, 10_000_000, 0, snap_err.len, &mut warn, &mut trunc);
            assert_eq!(grouped.len(), 1);
            assert_eq!(grouped[0].summary, "Stuff error");
        }

        // 2. 1-Wire: Reset + Presence + Skip ROM (0xCC) + 0x44, plus Reset + No presence only.
        {
            let mut b = Builder::new(1);
            b.set(0, false); b.hold(479);
            b.set(0, true); b.hold(29);
            b.set(0, false); b.hold(99);
            b.set(0, true); b.hold(99);
            for byte in [0xCCu8, 0x44u8] {
                for i in 0..8 {
                    let bit = (byte >> i) & 1 == 1;
                    b.set(0, false);
                    if bit {
                        b.hold(5); b.set(0, true); b.hold(59);
                    } else {
                        b.hold(59); b.set(0, true); b.hold(9);
                    }
                }
            }
            b.set(1, true); b.hold(20);
            let snap = b.snap(1_000_000);
            let cfg = DecoderConfig::OneWire(OneWireConfig::default());
            let decs = vec![(1, cfg.clone(), cfg.decode(&snap, &no))];
            let spec = PipelineSpec {
                id: "1w-pipe".into(),
                name: "1-Wire".into(),
                stages: vec![
                    PipelineStage {
                        id: "s0".into(),
                        label: "1-Wire".into(),
                        kind: StageKind::Decoder {
                            decoder_id: 1,
                            row: None,
                            class_filter: None,
                            text_contains: Some("0x44".into()),
                            group_gap_us: Some(500.0),
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 0.0,
                    },
                    gpio_stage("s1", 1, EdgeKind::Rising, 0.0, 500.0),
                ],
                match_policy: MatchPolicy::StrictFifo,
                start_sample: None,
                end_sample: None,
            };
            let rep = trace_pipeline(&snap, &decs, &spec);
            assert_eq!(rep.complete_count, 1);

            // Reset + No presence only -> no duplicate "No presence No presence".
            let mut b_np = Builder::new(1);
            b_np.set(0, false); b_np.hold(479);
            b_np.set(0, true); b_np.hold(200);
            let snap_np = b_np.snap(1_000_000);
            let decs_np = vec![(1, cfg.clone(), cfg.decode(&snap_np, &no))];
            let mut warn = Vec::new();
            let mut trunc = false;
            let grouped_np = extract_decoder_events(1, None, None, None, Some(500.0), &decs_np, 1_000_000, 0, snap_np.len, &mut warn, &mut trunc);
            assert_eq!(grouped_np.len(), 1);
            assert!(!grouped_np[0].summary.contains("No presence No presence"), "got {}", grouped_np[0].summary);
        }

        // 3. I2S: Right-channel-only frame (rows[0] empty, rows[1] populated).
        {
            let mut b = Builder::new(0);
            let mut clk_bit = |ws: bool, sd: bool| {
                b.set(0, false); b.set(1, ws); b.set(2, sd); b.hold(3);
                b.set(0, true); b.hold(3);
            };
            clk_bit(false, false); // idle WS=0
            let right: u16 = 0x5A5A;
            clk_bit(true, false); // WS 0->1 starts Right frame
            for i in (1..16).rev() {
                clk_bit(true, (right >> i) & 1 == 1);
            }
            clk_bit(false, (right & 1) == 1); // WS 1->0 carries Right LSB
            b.set(3, true); b.hold(10);
            let snap = b.snap(1_000_000);
            let cfg = DecoderConfig::I2s(I2sConfig { variant: I2sVariant::Philips, ..Default::default() });
            let rows = cfg.decode(&snap, &no);
            assert!(rows[0].is_empty() && rows[1].len() == 1);
            let decs = vec![(1, cfg, rows)];
            let spec = PipelineSpec {
                id: "i2s-pipe".into(),
                name: "I2S".into(),
                stages: vec![
                    PipelineStage {
                        id: "s0".into(),
                        label: "I2S".into(),
                        kind: StageKind::Decoder {
                            decoder_id: 1,
                            row: None,
                            class_filter: None,
                            text_contains: None,
                            group_gap_us: None,
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 0.0,
                    },
                    gpio_stage("s1", 3, EdgeKind::Rising, 0.0, 500.0),
                ],
                match_policy: MatchPolicy::StrictFifo,
                start_sample: None,
                end_sample: None,
            };
            let rep = trace_pipeline(&snap, &decs, &spec);
            assert_eq!(rep.complete_count, 1);
            assert_eq!(rep.traces[0].events[0].row_key, RowKey::Decoder { decoder_id: 1, row: 1 });
        }

        // 4. Parallel: clocked 4-bit bus (enable active-low on D6) + GPIO trigger on D5.
        {
            let mut b = Builder::new(0);
            b.set(6, false); // enable active
            // Word 0: 0x5
            b.set(4, false);
            for bit_i in 0..4 {
                b.set(bit_i, (0x5u8 >> bit_i) & 1 == 1);
            }
            b.hold(4);
            b.set(4, true); // latches 0x5
            b.hold(4);
            // Word 1: 0xA (latched at clk2, closing 0x5)
            b.set(4, false);
            for bit_i in 0..4 {
                b.set(bit_i, (0xAu8 >> bit_i) & 1 == 1);
            }
            b.hold(4);
            b.set(4, true); // closes 0x5, latches 0xA
            b.hold(2);
            b.set(5, true); // D5 rising after 0x5 closes
            b.hold(2);
            b.set(5, false);
            // Close 0xA with enable deasserted (D6 = true)
            b.set(4, false);
            b.set(6, true);
            b.hold(4);
            b.set(4, true); // closes 0xA
            b.hold(2);
            b.set(5, true); // D5 rising after 0xA closes
            b.hold(10);
            let snap = b.snap(1_000_000);
            let cfg = DecoderConfig::Parallel(ParallelConfig {
                channels: vec![0, 1, 2, 3],
                clk: Some(4),
                clk_edge: ClkEdge::Rising,
                enable: Some(6),
                enable_active_low: true,
                ..Default::default()
            });
            let decs = vec![(1, cfg.clone(), cfg.decode(&snap, &no))];
            let spec = PipelineSpec {
                id: "par-pipe".into(),
                name: "Parallel".into(),
                stages: vec![
                    PipelineStage {
                        id: "s0".into(),
                        label: "Par".into(),
                        kind: StageKind::Decoder {
                            decoder_id: 1,
                            row: None,
                            class_filter: None,
                            text_contains: None,
                            group_gap_us: None,
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 0.0,
                    },
                    gpio_stage("s1", 5, EdgeKind::Rising, 0.0, 500.0),
                ],
                match_policy: MatchPolicy::StrictFifo,
                start_sample: None,
                end_sample: None,
            };
            let rep = trace_pipeline(&snap, &decs, &spec);
            assert_eq!(rep.complete_count, 2);
            assert_eq!(rep.traces[0].events[0].summary, "0x5");
            assert_eq!(rep.traces[1].events[0].summary, "0xA");
        }

        // 5. WS2812 at 20 MHz: pixel #FF8020 + Reset-only (<24 bits with >=45 us gap).
        {
            let mut b = Builder::new(0);
            let grb: u32 = 0x80_FF_20;
            for i in (0..24).rev() {
                let bit = (grb >> i) & 1 == 1;
                b.set(0, true);
                b.hold(if bit { 15 } else { 6 });
                b.set(0, false);
                b.hold(if bit { 8 } else { 17 });
            }
            b.hold(1200);
            b.set(1, true); b.hold(20);
            let snap = b.snap(20_000_000);
            let cfg = DecoderConfig::Ws2812(Ws2812Config::default());
            let decs = vec![(1, cfg.clone(), cfg.decode(&snap, &no))];
            let spec = PipelineSpec {
                id: "ws-pipe".into(),
                name: "WS2812".into(),
                stages: vec![
                    PipelineStage {
                        id: "s0".into(),
                        label: "WS2812".into(),
                        kind: StageKind::Decoder {
                            decoder_id: 1,
                            row: None,
                            class_filter: None,
                            text_contains: None,
                            group_gap_us: Some(50.0),
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 0.0,
                    },
                    gpio_stage("s1", 1, EdgeKind::Rising, 0.0, 500.0),
                ],
                match_policy: MatchPolicy::StrictFifo,
                start_sample: None,
                end_sample: None,
            };
            let rep = trace_pipeline(&snap, &decs, &spec);
            assert_eq!(rep.complete_count, 1);
            assert!(rep.traces[0].events[0].summary.contains("#FF8020"));

            // Reset-only WS2812 (<24 bits separated by >=45 us gap) -> row 1 "Reset"
            let mut b_rst = Builder::new(0);
            b_rst.set(0, true); b_rst.hold(6);
            b_rst.set(0, false); b_rst.hold(1100); // > 45 us at 20 MHz (900 samples)
            b_rst.set(0, true); b_rst.hold(6);
            b_rst.set(0, false); b_rst.hold(20);
            let snap_rst = b_rst.snap(20_000_000);
            let rows_rst = cfg.decode(&snap_rst, &no);
            assert!(rows_rst[0].is_empty() && rows_rst[1].len() == 1);
            let decs_rst = vec![(1, cfg, rows_rst)];
            let mut warn = Vec::new();
            let mut trunc = false;
            let evs_rst = extract_decoder_events(1, None, None, None, None, &decs_rst, 20_000_000, 0, snap_rst.len, &mut warn, &mut trunc);
            assert_eq!(evs_rst.len(), 1);
            assert_eq!(evs_rst[0].row_key, RowKey::Decoder { decoder_id: 1, row: 1 });
            assert_eq!(evs_rst[0].summary, "Reset");
        }
    }

    #[test]
    fn strict_fifo_failed_hop_and_non_monotonic_anchors_do_not_starve_later_matches() {
        // Probe 4b: 3-stage StrictFifo where S1[0] is a long burst [30..200] that stalls at hop 1
        // because S2[0] = GPIO@80 < 200. Failing hop 1 must NOT discard S2[0], so S0[1] -> S1[1] -> S2[0] completes.
        {
            let snap = make_snap_with_edges(1_000_000, 300, &[(7, &[80, 90])]);
            let dec0_cfg = DecoderConfig::Can(CanConfig::default());
            let dec0_rows = vec![
                vec![
                    Annotation { start: 10, end: 20, row: 0, class: class::DATA, text: "T0".into() },
                    Annotation { start: 25, end: 35, row: 0, class: class::DATA, text: "T1".into() },
                ],
                vec![],
                vec![],
            ];
            let dec1_cfg = DecoderConfig::Can(CanConfig::default());
            let dec1_rows = vec![
                vec![Annotation { start: 30, end: 200, row: 0, class: class::DATA, text: "LongBurst".into() }],
                vec![Annotation { start: 40, end: 50, row: 1, class: class::DATA, text: "ShortBurst".into() }],
                vec![],
            ];
            let decs = vec![(1, dec0_cfg, dec0_rows), (2, dec1_cfg, dec1_rows)];
            let spec = PipelineSpec {
                id: "probe-4b".into(),
                name: "Probe 4b".into(),
                stages: vec![
                    PipelineStage {
                        id: "s0".into(),
                        label: "S0".into(),
                        kind: StageKind::Decoder {
                            decoder_id: 1,
                            row: None,
                            class_filter: Some(class::DATA),
                            text_contains: None,
                            group_gap_us: None,
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 0.0,
                    },
                    PipelineStage {
                        id: "s1".into(),
                        label: "S1".into(),
                        kind: StageKind::Decoder {
                            decoder_id: 2,
                            row: None,
                            class_filter: Some(class::DATA),
                            text_contains: None,
                            group_gap_us: None,
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 100.0,
                    },
                    gpio_stage("s2", 7, EdgeKind::Rising, 0.0, 100.0),
                ],
                match_policy: MatchPolicy::StrictFifo,
                start_sample: None,
                end_sample: None,
            };
            let rep = trace_pipeline(&snap, &decs, &spec);
            assert_eq!(rep.complete_count, 1);
            assert_eq!(rep.stalled_count, 1);
            assert_eq!(rep.clipped_count, 0);
            assert_eq!(rep.traces[0].status, TraceStatus::Stalled);
            assert_eq!(rep.traces[0].stalled_at_hop, Some(1));
            assert_eq!(rep.traces[1].status, TraceStatus::Complete);
            assert_eq!(rep.traces[1].events.len(), 3);
            assert_eq!(rep.traces[1].events[1].summary, "ShortBurst");
            assert_eq!(rep.traces[1].events[2].start_sample, 80);
            assert!((rep.traces[1].total_us - 35.0).abs() < 1e-6);
        }

        // Probe 4c: 2-stage StrictFifo with overlapping multi-row annotations in S0:
        // A = [10..200] (anchor=200) followed by B = [30..40] (anchor=40), and S1 = GPIO@80 (min=0, max=100 us).
        // A stalls at hop 0 without discarding GPIO@80, so B completes cleanly (40 -> 80 = 40 us).
        {
            let snap = make_snap_with_edges(1_000_000, 300, &[(7, &[80, 90])]);
            let dec0_cfg = DecoderConfig::Can(CanConfig::default());
            let dec0_rows = vec![
                vec![Annotation { start: 10, end: 200, row: 0, class: class::DATA, text: "A".into() }],
                vec![Annotation { start: 30, end: 40, row: 1, class: class::DATA, text: "B".into() }],
                vec![],
            ];
            let decs = vec![(1, dec0_cfg, dec0_rows)];
            let spec = PipelineSpec {
                id: "probe-4c".into(),
                name: "Probe 4c".into(),
                stages: vec![
                    PipelineStage {
                        id: "s0".into(),
                        label: "S0".into(),
                        kind: StageKind::Decoder {
                            decoder_id: 1,
                            row: None,
                            class_filter: Some(class::DATA),
                            text_contains: None,
                            group_gap_us: None,
                        },
                        min_delay_us: 0.0,
                        max_delay_us: 0.0,
                    },
                    gpio_stage("s1", 7, EdgeKind::Rising, 0.0, 100.0),
                ],
                match_policy: MatchPolicy::StrictFifo,
                start_sample: None,
                end_sample: None,
            };
            let rep = trace_pipeline(&snap, &decs, &spec);
            assert_eq!(rep.complete_count, 1);
            assert_eq!(rep.stalled_count, 1);
            assert_eq!(rep.clipped_count, 0);
            assert_eq!(rep.traces[0].status, TraceStatus::Stalled);
            assert_eq!(rep.traces[0].stalled_at_hop, Some(0));
            assert_eq!(rep.traces[0].events[0].summary, "A");
            assert_eq!(rep.traces[1].status, TraceStatus::Complete);
            assert_eq!(rep.traces[1].events[0].summary, "B");
            assert_eq!(rep.traces[1].events[1].start_sample, 80);
            assert!((rep.traces[1].total_us - 40.0).abs() < 1e-6);
        }
    }
}
