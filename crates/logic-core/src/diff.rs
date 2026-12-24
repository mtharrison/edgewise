//! Cross-capture "Golden vs. Suspect" structural & protocol diffing.

use crate::capture::{all_channels_mask, channel_mask, Capture, Snapshot, MAX_CHANNELS};
use crate::decoders::{class, Annotation, DecoderConfig};
use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const MAX_DIFF_EDGES: usize = 100_000;
const MAX_CHANNEL_SPANS: usize = 500;
const MAX_TOTAL_SPANS: usize = 2_000;
const MAX_MYERS_D: usize = 512;
const MAX_MYERS_LEN: usize = 4_096;
const MAX_ROW_HUNKS: usize = 1_000;
const EDGE_LOOKAHEAD: usize = 8;

#[derive(Clone)]
pub struct ReferenceDecoder {
    pub id: u32,
    pub kind: String,
    pub label: String,
    pub config: DecoderConfig,
    pub row_names: Vec<String>,
    pub rows: Vec<Vec<Annotation>>,
}

#[derive(Clone)]
pub struct ReferenceCapture {
    pub capture: Arc<Capture>,
    pub samplerate: u64,
    pub trigger: Option<u64>,
    pub marker_a: Option<u64>,
    pub channels: Vec<String>,
    pub decoders: Vec<ReferenceDecoder>,
    pub source_label: String,
    pub from_file: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceDecoderSummary {
    pub id: u32,
    pub kind: String,
    pub label: String,
    pub rows: Vec<String>,
    pub annotation_count: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceSummary {
    pub source_label: String,
    pub samplerate: u64,
    pub samples: u64,
    pub duration_s: f64,
    pub channels: Vec<String>,
    pub trigger: Option<u64>,
    pub marker_a: Option<u64>,
    pub first_edge_sample: Option<u64>,
    pub from_file: bool,
    pub decoders: Vec<ReferenceDecoderSummary>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiffAnchor {
    Trigger,
    FirstEdge,
    MarkerA,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChannelMatchKind {
    Name,
    Index,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelMapping {
    pub ref_index: u8,
    pub cur_index: u8,
    pub ref_name: String,
    pub cur_name: String,
    pub match_kind: ChannelMatchKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DivergenceKind {
    Skew,
    MissingEdge,
    ExtraEdge,
    LevelMismatch,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DivergenceSpan {
    pub channel: u8,
    pub ref_channel: u8,
    pub channel_name: String,
    pub start_s: f64,
    pub end_s: f64,
    pub kind: DivergenceKind,
    pub skew_ns: Option<f64>,
    pub count: usize,
    pub summary: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelDiffSummary {
    pub cur_channel: u8,
    pub ref_channel: u8,
    pub cur_name: String,
    pub ref_name: String,
    pub ref_edges: usize,
    pub cur_edges: usize,
    pub matched_edges: usize,
    pub skew_count: usize,
    pub missing_count: usize,
    pub extra_count: usize,
    pub max_abs_skew_ns: f64,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DiffHunkKind {
    Unchanged,
    Changed,
    Removed,
    Added,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolDiffHunk {
    pub kind: DiffHunkKind,
    pub count: usize,
    pub ref_text: Option<String>,
    pub cur_text: Option<String>,
    pub ref_class: Option<u8>,
    pub cur_class: Option<u8>,
    pub ref_start_s: Option<f64>,
    pub cur_start_s: Option<f64>,
    pub delta_us: Option<f64>,
    pub status_regression: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoderDiffGroup {
    pub decoder_kind: String,
    pub label: String,
    pub row_name: String,
    pub row_index: usize,
    pub paired_by: String,
    pub ref_decoder_id: Option<u32>,
    pub cur_decoder_id: u32,
    pub ref_count: usize,
    pub cur_count: usize,
    pub matched_count: usize,
    pub changed_count: usize,
    pub removed_count: usize,
    pub added_count: usize,
    pub regression_count: usize,
    pub truncated: bool,
    pub hunks: Vec<ProtocolDiffHunk>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureDiffReport {
    pub anchor: DiffAnchor,
    pub tol_ns: f64,
    pub per_burst_resync: bool,
    pub t0_ref_s: f64,
    pub t0_cur_s: f64,
    pub offset_s: f64,
    pub ref_samplerate: u64,
    pub cur_samplerate: u64,
    pub overlap_start_s: f64,
    pub overlap_end_s: f64,
    pub matched_channels: Vec<ChannelMapping>,
    pub unmatched_ref_channels: Vec<String>,
    pub unmatched_cur_channels: Vec<String>,
    pub channel_summaries: Vec<ChannelDiffSummary>,
    pub divergence_spans: Vec<DivergenceSpan>,
    pub decoder_diffs: Vec<DecoderDiffGroup>,
    pub total_divergences: usize,
    pub total_hunk_changes: usize,
    pub total_regressions: usize,
    pub truncated: bool,
}

/// Deep-copies a `Snapshot` into an isolated `Capture` so subsequent live
/// acquisitions or glitch-filter changes never mutate a pinned reference.
pub(crate) fn freeze_snapshot(snap: &Snapshot) -> Capture {
    let cap = Capture::new(snap.meta.samplerate, snap.meta.channels);
    cap.set_trigger(snap.meta.trigger);
    for chunk in snap.raw_chunks() {
        cap.append(chunk);
    }
    cap
}

/// Primary channel used for decoder pairing (clock or main data line).
pub(crate) fn primary_channel(cfg: &DecoderConfig) -> Option<u8> {
    match cfg {
        DecoderConfig::Uart(c) => Some(c.channel),
        DecoderConfig::I2c(c) => Some(c.sda),
        DecoderConfig::Spi(c) => Some(c.clk),
        DecoderConfig::Can(c) => Some(c.channel),
        DecoderConfig::OneWire(c) => Some(c.channel),
        DecoderConfig::I2s(c) => Some(c.sck),
        DecoderConfig::Parallel(c) => c.channels.first().copied(),
        DecoderConfig::Ws2812(c) => Some(c.channel),
        DecoderConfig::Pwm(c) => Some(c.channel),
        DecoderConfig::Timing(c) => Some(c.data),
        DecoderConfig::Jtag(c) => Some(c.tck),
        DecoderConfig::Dcf77(c) => Some(c.channel),
        DecoderConfig::ModbusRtu(c) => Some(c.channel),
        DecoderConfig::SdCardSd(c) => Some(c.clk),
        DecoderConfig::Dmx512(c) => Some(c.channel),
        DecoderConfig::IrNec(c) => Some(c.channel),
        DecoderConfig::IrRc5(c) => Some(c.channel),
        DecoderConfig::IrRc6(c) => Some(c.channel),
        DecoderConfig::Ps2(c) => Some(c.clk),
        DecoderConfig::Wiegand(c) => Some(c.d0),
        DecoderConfig::SevenSegment(c) => Some(c.a),
        DecoderConfig::Swd(c) => Some(c.swclk),
        DecoderConfig::Lin(c) => Some(c.channel),
        DecoderConfig::Mdio(c) => Some(c.mdc),
        #[allow(unreachable_patterns)]
        _ => None,
    }
}

/// Remaps all configured channel indices using `map[cur_ch] -> Option<ref_ch>`.
/// Returns `None` if any required channel is unmapped.
pub(crate) fn remap_channels(cfg: &DecoderConfig, map: &[Option<u8>; MAX_CHANNELS]) -> Option<DecoderConfig> {
    let r = |ch: u8| -> Option<u8> { map.get(ch as usize).copied().flatten() };
    let ro = |ch: Option<u8>| -> Option<Option<u8>> {
        match ch {
            None => Some(None),
            Some(c) => r(c).map(Some),
        }
    };
    Some(match cfg {
        DecoderConfig::Uart(c) => {
            let mut n = c.clone();
            n.channel = r(c.channel)?;
            DecoderConfig::Uart(n)
        }
        DecoderConfig::I2c(c) => {
            let mut n = c.clone();
            n.scl = r(c.scl)?;
            n.sda = r(c.sda)?;
            DecoderConfig::I2c(n)
        }
        DecoderConfig::Spi(c) => {
            let mut n = c.clone();
            n.clk = r(c.clk)?;
            n.mosi = ro(c.mosi)?;
            n.miso = ro(c.miso)?;
            n.cs = ro(c.cs)?;
            DecoderConfig::Spi(n)
        }
        DecoderConfig::Can(c) => {
            let mut n = c.clone();
            n.channel = r(c.channel)?;
            DecoderConfig::Can(n)
        }
        DecoderConfig::OneWire(c) => {
            let mut n = c.clone();
            n.channel = r(c.channel)?;
            DecoderConfig::OneWire(n)
        }
        DecoderConfig::I2s(c) => {
            let mut n = c.clone();
            n.sck = r(c.sck)?;
            n.ws = r(c.ws)?;
            n.sd = r(c.sd)?;
            DecoderConfig::I2s(n)
        }
        DecoderConfig::Parallel(c) => {
            let mut n = c.clone();
            n.channels = c.channels.iter().map(|&ch| r(ch)).collect::<Option<Vec<u8>>>()?;
            n.clk = ro(c.clk)?;
            n.enable = ro(c.enable)?;
            DecoderConfig::Parallel(n)
        }
        DecoderConfig::Ws2812(c) => {
            let mut n = c.clone();
            n.channel = r(c.channel)?;
            DecoderConfig::Ws2812(n)
        }
        DecoderConfig::Pwm(c) => {
            let mut n = c.clone();
            n.channel = r(c.channel)?;
            DecoderConfig::Pwm(n)
        }
        DecoderConfig::Timing(c) => {
            let mut n = c.clone();
            n.data = r(c.data)?;
            n.secondary = ro(c.secondary)?;
            DecoderConfig::Timing(n)
        }
        DecoderConfig::Jtag(c) => {
            let mut n = c.clone();
            n.tck = r(c.tck)?;
            n.tms = r(c.tms)?;
            n.tdi = ro(c.tdi)?;
            n.tdo = ro(c.tdo)?;
            n.trst = ro(c.trst)?;
            n.srst = ro(c.srst)?;
            DecoderConfig::Jtag(n)
        }
        DecoderConfig::Dcf77(c) => {
            let mut n = c.clone();
            n.channel = r(c.channel)?;
            DecoderConfig::Dcf77(n)
        }
        DecoderConfig::ModbusRtu(c) => {
            let mut n = c.clone();
            n.channel = r(c.channel)?;
            n.tx = ro(c.tx)?;
            DecoderConfig::ModbusRtu(n)
        }
        DecoderConfig::SdCardSd(c) => {
            let mut n = c.clone();
            n.clk = r(c.clk)?;
            n.cmd = r(c.cmd)?;
            n.dat0 = ro(c.dat0)?;
            n.dat1 = ro(c.dat1)?;
            n.dat2 = ro(c.dat2)?;
            n.dat3 = ro(c.dat3)?;
            DecoderConfig::SdCardSd(n)
        }
        DecoderConfig::Dmx512(c) => {
            let mut n = c.clone();
            n.channel = r(c.channel)?;
            DecoderConfig::Dmx512(n)
        }
        DecoderConfig::IrNec(c) => {
            let mut n = c.clone();
            n.channel = r(c.channel)?;
            DecoderConfig::IrNec(n)
        }
        DecoderConfig::IrRc5(c) => {
            let mut n = c.clone();
            n.channel = r(c.channel)?;
            DecoderConfig::IrRc5(n)
        }
        DecoderConfig::IrRc6(c) => {
            let mut n = c.clone();
            n.channel = r(c.channel)?;
            DecoderConfig::IrRc6(n)
        }
        DecoderConfig::Ps2(c) => {
            let mut n = c.clone();
            n.clk = r(c.clk)?;
            n.data = r(c.data)?;
            DecoderConfig::Ps2(n)
        }
        DecoderConfig::Wiegand(c) => {
            let mut n = c.clone();
            n.d0 = r(c.d0)?;
            n.d1 = r(c.d1)?;
            DecoderConfig::Wiegand(n)
        }
        DecoderConfig::SevenSegment(c) => {
            let mut n = c.clone();
            n.a = r(c.a)?;
            n.b = r(c.b)?;
            n.c = r(c.c)?;
            n.d = r(c.d)?;
            n.e = r(c.e)?;
            n.f = r(c.f)?;
            n.g = r(c.g)?;
            n.dp = ro(c.dp)?;
            DecoderConfig::SevenSegment(n)
        }
        DecoderConfig::Swd(c) => {
            let mut n = c.clone();
            n.swclk = r(c.swclk)?;
            n.swdio = r(c.swdio)?;
            DecoderConfig::Swd(n)
        }
        DecoderConfig::Lin(c) => {
            let mut n = c.clone();
            n.channel = r(c.channel)?;
            DecoderConfig::Lin(n)
        }
        DecoderConfig::Mdio(c) => {
            let mut n = c.clone();
            n.mdc = r(c.mdc)?;
            n.mdio = r(c.mdio)?;
            DecoderConfig::Mdio(n)
        }
        #[allow(unreachable_patterns)]
        other => other.clone(),
    })
}

pub(crate) fn decoder_label(cfg: &DecoderConfig, ch_names: &[String]) -> String {
    let ch = |idx: u8| {
        ch_names
            .get(idx as usize)
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| format!("D{idx}"))
    };
    let kind = cfg.kind_name();
    match cfg {
        DecoderConfig::Uart(c) => format!("{kind} · {} · {} baud", ch(c.channel), c.baud.round() as u64),
        DecoderConfig::I2c(c) => format!("{kind} · {}/{}", ch(c.scl), ch(c.sda)),
        DecoderConfig::Spi(c) => format!("{kind} · CLK {}", ch(c.clk)),
        DecoderConfig::Can(c) => format!("{kind} · {}", ch(c.channel)),
        DecoderConfig::OneWire(c) => format!("{kind} · {}", ch(c.channel)),
        DecoderConfig::I2s(c) => format!("{kind} · {}/{}/{}", ch(c.sck), ch(c.ws), ch(c.sd)),
        DecoderConfig::Parallel(c) => format!("{kind} · {}-bit", c.channels.len()),
        DecoderConfig::Ws2812(c) => format!("{kind} · {}", ch(c.channel)),
        DecoderConfig::Pwm(c) => format!("{kind} · {}", ch(c.channel)),
        DecoderConfig::Timing(c) => match c.secondary {
            Some(sec) if sec != c.data => format!("{kind} · {}→{}", ch(c.data), ch(sec)),
            _ => format!("{kind} · {}", ch(c.data)),
        },
        DecoderConfig::Jtag(c) => format!("{kind} · TCK {}", ch(c.tck)),
        DecoderConfig::Dcf77(c) => format!("{kind} · {}", ch(c.channel)),
        DecoderConfig::ModbusRtu(c) => format!("{kind} · {} · {} baud", ch(c.channel), c.baud.round() as u64),
        DecoderConfig::SdCardSd(c) => format!("{kind} · CLK {}/CMD {}", ch(c.clk), ch(c.cmd)),
        DecoderConfig::Dmx512(c) => format!("{kind} · {}", ch(c.channel)),
        DecoderConfig::IrNec(c) => format!("{kind} · {}", ch(c.channel)),
        DecoderConfig::IrRc5(c) => format!("{kind} · {}", ch(c.channel)),
        DecoderConfig::IrRc6(c) => format!("{kind} · {}", ch(c.channel)),
        DecoderConfig::Ps2(c) => format!("{kind} · {}/{}", ch(c.clk), ch(c.data)),
        DecoderConfig::Wiegand(c) => format!("{kind} · {}/{}", ch(c.d0), ch(c.d1)),
        DecoderConfig::SevenSegment(c) => format!("{kind} · {}–{}", ch(c.a), ch(c.g)),
        DecoderConfig::Swd(c) => format!("{kind} · {}/{}", ch(c.swclk), ch(c.swdio)),
        DecoderConfig::Lin(c) => {
            if c.baud > 0.0 {
                format!("{kind} · {} · {} baud", ch(c.channel), c.baud.round() as u64)
            } else {
                format!("{kind} · {} · auto", ch(c.channel))
            }
        }
        DecoderConfig::Mdio(c) => format!("{kind} · {}/{}", ch(c.mdc), ch(c.mdio)),
        #[allow(unreachable_patterns)]
        _ => kind.to_string(),
    }
}

fn all_mask(channels: usize) -> u64 {
    all_channels_mask(channels)
}

pub fn build_summary(r: &ReferenceCapture) -> ReferenceSummary {
    let snap = r.capture.snapshot();
    let rate = r.samplerate.max(1) as f64;
    let first_edge_sample = snap.next_change(all_mask(snap.meta.channels), 0);
    let decoders = r
        .decoders
        .iter()
        .map(|d| ReferenceDecoderSummary {
            id: d.id,
            kind: d.kind.clone(),
            label: d.label.clone(),
            rows: d.row_names.clone(),
            annotation_count: d.rows.iter().map(Vec::len).sum(),
        })
        .collect();
    ReferenceSummary {
        source_label: r.source_label.clone(),
        samplerate: r.samplerate,
        samples: snap.len,
        duration_s: snap.len as f64 / rate,
        channels: r.channels.clone(),
        trigger: r.trigger,
        marker_a: r.marker_a,
        first_edge_sample,
        from_file: r.from_file,
        decoders,
    }
}

pub struct ChannelMatchResult {
    pub mappings: Vec<ChannelMapping>,
    pub cur_to_ref: [Option<u8>; MAX_CHANNELS],
    pub ref_to_cur: [Option<u8>; MAX_CHANNELS],
    pub unmatched_ref: Vec<String>,
    pub unmatched_cur: Vec<String>,
}

fn normalize_channel_names(names: &[String], count: usize) -> Vec<String> {
    let n = count.min(MAX_CHANNELS);
    (0..n)
        .map(|i| {
            names
                .get(i)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("D{i}"))
        })
        .collect()
}

fn is_generic_d_name(norm: &str) -> bool {
    if let Some(rest) = norm.strip_prefix('d') {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    } else {
        false
    }
}

/// 1-to-1 channel matcher:
/// Pass 1 pairs custom trimmed case-insensitive names (`!is_generic_d_name`).
/// Pass 2 pairs remaining unclaimed channels by hardware index `i -> i`.
pub fn match_channels(
    ref_channels: &[String],
    ref_count: usize,
    cur_channels: &[String],
    cur_count: usize,
) -> ChannelMatchResult {
    let n_ref = ref_count.min(MAX_CHANNELS);
    let n_cur = cur_count.min(MAX_CHANNELS);
    let ref_names = normalize_channel_names(ref_channels, n_ref);
    let cur_names = normalize_channel_names(cur_channels, n_cur);
    let ref_norms: Vec<String> = ref_names.iter().map(|s| s.to_ascii_lowercase()).collect();
    let cur_norms: Vec<String> = cur_names.iter().map(|s| s.to_ascii_lowercase()).collect();

    let mut used_ref = [false; MAX_CHANNELS];
    let mut used_cur = [false; MAX_CHANNELS];
    let mut cur_to_ref = [None; MAX_CHANNELS];
    let mut ref_to_cur = [None; MAX_CHANNELS];
    let mut mappings = Vec::new();

    // Pass 1: non-generic custom names (prefer same index first when duplicate names exist).
    for c in 0..n_cur {
        let cn = &cur_norms[c];
        if cn.is_empty() || is_generic_d_name(cn) {
            continue;
        }
        let mut found: Option<usize> = None;
        if c < n_ref && !used_ref[c] && ref_norms[c] == *cn {
            found = Some(c);
        } else {
            for r in 0..n_ref {
                if !used_ref[r] && ref_norms[r] == *cn {
                    found = Some(r);
                    break;
                }
            }
        }
        if let Some(r) = found {
            used_cur[c] = true;
            used_ref[r] = true;
            cur_to_ref[c] = Some(r as u8);
            ref_to_cur[r] = Some(c as u8);
            mappings.push(ChannelMapping {
                ref_index: r as u8,
                cur_index: c as u8,
                ref_name: ref_names[r].clone(),
                cur_name: cur_names[c].clone(),
                match_kind: ChannelMatchKind::Name,
            });
        }
    }

    // Pass 2: index fallback for remaining unclaimed channels.
    for i in 0..n_cur.min(n_ref) {
        if !used_cur[i] && !used_ref[i] {
            used_cur[i] = true;
            used_ref[i] = true;
            cur_to_ref[i] = Some(i as u8);
            ref_to_cur[i] = Some(i as u8);
            mappings.push(ChannelMapping {
                ref_index: i as u8,
                cur_index: i as u8,
                ref_name: ref_names[i].clone(),
                cur_name: cur_names[i].clone(),
                match_kind: ChannelMatchKind::Index,
            });
        }
    }

    mappings.sort_by_key(|m| m.cur_index);

    let unmatched_ref = (0..n_ref)
        .filter(|&r| !used_ref[r])
        .map(|r| ref_names[r].clone())
        .collect();
    let unmatched_cur = (0..n_cur)
        .filter(|&c| !used_cur[c])
        .map(|c| cur_names[c].clone())
        .collect();

    ChannelMatchResult {
        mappings,
        cur_to_ref,
        ref_to_cur,
        unmatched_ref,
        unmatched_cur,
    }
}

pub fn resolve_anchor(
    ref_snap: &Snapshot,
    ref_marker_a: Option<u64>,
    cur_snap: &Snapshot,
    cur_marker_a: Option<u64>,
    anchor: DiffAnchor,
    mask_ref: u64,
    mask_cur: u64,
) -> Result<(f64, f64), String> {
    let ref_rate = ref_snap.meta.samplerate.max(1) as f64;
    let cur_rate = cur_snap.meta.samplerate.max(1) as f64;
    match anchor {
        DiffAnchor::Trigger => {
            let rs = ref_snap.meta.trigger.ok_or_else(|| {
                "Reference capture has no trigger position; switch Anchor to First Edge or Marker A".to_string()
            })?;
            let cs = cur_snap.meta.trigger.ok_or_else(|| {
                "Current capture has no trigger position; switch Anchor to First Edge or Marker A".to_string()
            })?;
            Ok((rs as f64 / ref_rate, cs as f64 / cur_rate))
        }
        DiffAnchor::FirstEdge => {
            let mr = if mask_ref != 0 { mask_ref } else { all_mask(ref_snap.meta.channels) };
            let mc = if mask_cur != 0 { mask_cur } else { all_mask(cur_snap.meta.channels) };
            let rs = ref_snap.next_change(mr, 0).ok_or_else(|| {
                "Reference capture has no signal transitions on matched channels".to_string()
            })?;
            let cs = cur_snap.next_change(mc, 0).ok_or_else(|| {
                "Current capture has no signal transitions on matched channels".to_string()
            })?;
            Ok((rs as f64 / ref_rate, cs as f64 / cur_rate))
        }
        DiffAnchor::MarkerA => {
            let rs = ref_marker_a.filter(|&m| m < ref_snap.len).ok_or_else(|| {
                "Reference capture has no Marker A; drop Marker A before pinning or switch Anchor".to_string()
            })?;
            let cs = cur_marker_a.filter(|&m| m < cur_snap.len).ok_or_else(|| {
                "Current capture has no Marker A; click the ruler to place Marker A or switch Anchor".to_string()
            })?;
            Ok((rs as f64 / ref_rate, cs as f64 / cur_rate))
        }
    }
}

#[inline]
fn remap_bits(ref_bits: u64, cur_to_ref: &[Option<u8>; MAX_CHANNELS]) -> u64 {
    let mut out = 0u64;
    for (cur_ch, slot) in cur_to_ref.iter().enumerate() {
        if let Some(ref_ch) = slot {
            if (ref_bits >> *ref_ch) & 1 != 0 {
                out |= 1u64 << cur_ch;
            }
        }
    }
    out
}

/// Renders aligned `(first, toggleMask)` pairs mapped into Current channel bit
/// positions for `width` device-pixel columns starting at Current time `start_s`.
pub fn render_reference(
    ref_cap: &ReferenceCapture,
    cur_snap: &Snapshot,
    start_s: f64,
    spp_s: f64,
    width: usize,
    anchor: DiffAnchor,
    cur_marker_a: Option<u64>,
    cur_channels: &[String],
) -> Option<Vec<u64>> {
    let ref_snap = ref_cap.capture.snapshot();
    if ref_snap.len == 0 || cur_snap.len == 0 || spp_s <= 0.0 || !start_s.is_finite() || !spp_s.is_finite() {
        return None;
    }
    let width = width.clamp(1, 16_384);
    let cm = match_channels(&ref_cap.channels, ref_snap.meta.channels, cur_channels, cur_snap.meta.channels);
    let mut mask_ref = 0u64;
    let mut mask_cur = 0u64;
    for m in &cm.mappings {
        mask_ref |= channel_mask(m.ref_index);
        mask_cur |= channel_mask(m.cur_index);
    }
    let (t0_ref_s, t0_cur_s) = resolve_anchor(
        &ref_snap,
        ref_cap.marker_a,
        cur_snap,
        cur_marker_a,
        anchor,
        mask_ref,
        mask_cur,
    )
    .ok()?;

    let ref_rate = ref_snap.meta.samplerate.max(1) as f64;
    let ref_start = (start_s + (t0_ref_s - t0_cur_s)) * ref_rate;
    let ref_spp = spp_s * ref_rate;
    let len_f = ref_snap.len as f64;
    let mut out = vec![0u64; width * 2];

    if ref_spp >= 1.0 {
        for px in 0..width {
            let a_f = (ref_start + px as f64 * ref_spp).floor();
            let b_f = (ref_start + (px + 1) as f64 * ref_spp).floor();
            if b_f < 0.0 || a_f >= len_f {
                continue;
            }
            let a = a_f.max(0.0) as u64;
            let b = (b_f.max(a as f64 + 1.0) as u64 + 1).min(ref_snap.len);
            if let Some(n) = ref_snap.summary(a, b) {
                out[px * 2] = remap_bits(n.first, &cm.cur_to_ref);
                out[px * 2 + 1] = remap_bits(n.mask, &cm.cur_to_ref);
            }
        }
    } else {
        // Point-sample when zoomed in (`ref_spp < 1.0`) with `toggle_mask = 0` so
        // Ghost transitions draw crisp 1px edges instead of smeared vertical bars.
        for px in 0..width {
            let a_f = ref_start + px as f64 * ref_spp;
            if a_f < 0.0 || a_f >= len_f {
                continue;
            }
            let idx = a_f.floor() as u64;
            out[px * 2] = remap_bits(ref_snap.get(idx), &cm.cur_to_ref);
            out[px * 2 + 1] = 0;
        }
    }

    Some(out)
}

#[derive(Clone, Copy)]
struct Edge {
    t_s: f64,
    rising: bool,
}

fn collect_edges(
    snap: &Snapshot,
    ch: u8,
    t0_s: f64,
    win_start_s: f64,
    win_end_s: f64,
) -> (bool, Vec<Edge>, bool) {
    if snap.len == 0 || win_end_s <= win_start_s {
        return (false, Vec::new(), false);
    }
    let rate = snap.meta.samplerate.max(1) as f64;
    let mask = channel_mask(ch);
    let start_samples = (win_start_s + t0_s) * rate;
    let end_samples = (win_end_s + t0_s) * rate;
    let s_min = (start_samples + start_samples.abs().max(1.0) * 1e-11)
        .floor()
        .max(0.0) as u64;
    let s_max = (end_samples - end_samples.abs().max(1.0) * 1e-11)
        .ceil()
        .max(0.0) as u64;
    let s_min = s_min.min(snap.len);
    let s_max = s_max.min(snap.len);
    if s_min >= snap.len || s_max <= s_min {
        return (false, Vec::new(), false);
    }

    let init_high = (snap.get(s_min) & mask) != 0;
    let mut edges = Vec::new();
    let mut pos = s_min.saturating_sub(1);
    let mut truncated = false;
    while let Some(nxt) = snap.next_change(mask, pos) {
        if nxt >= s_max {
            break;
        }
        if nxt >= s_min {
            if edges.len() >= MAX_DIFF_EDGES {
                truncated = true;
                break;
            }
            let rising = (snap.get(nxt) & mask) != 0;
            let t_s = (nxt as f64 / rate) - t0_s;
            edges.push(Edge { t_s, rising });
        }
        pos = nxt;
    }
    (init_high, edges, truncated)
}

fn format_span_summary(kind: DivergenceKind, count: usize, skew_ns: Option<f64>, ref_init: bool, cur_init: bool) -> String {
    match kind {
        DivergenceKind::Skew => {
            let s = skew_ns.unwrap_or(0.0);
            let sign = if s >= 0.0 { "+" } else { "" };
            if count > 1 {
                format!("{count} skewed edges (max {sign}{s:.0} ns)")
            } else {
                format!("Timing skew {sign}{s:.0} ns")
            }
        }
        DivergenceKind::MissingEdge => {
            if count > 1 {
                format!("{count} missing edges vs. Golden")
            } else {
                "Missing edge vs. Golden".to_string()
            }
        }
        DivergenceKind::ExtraEdge => {
            if count > 1 {
                format!("{count} extra edges vs. Golden")
            } else {
                "Extra edge vs. Golden".to_string()
            }
        }
        DivergenceKind::LevelMismatch => {
            format!("Constant level mismatch (Golden {}, Suspect {})", if ref_init { 1 } else { 0 }, if cur_init { 1 } else { 0 })
        }
    }
}

fn diff_channel_edges(
    mapping: &ChannelMapping,
    ref_init: bool,
    ref_edges: &[Edge],
    cur_init: bool,
    cur_edges: &[Edge],
    edges_truncated: bool,
    win_start_s: f64,
    win_end_s: f64,
    tol_ns: f64,
    per_burst_resync: bool,
) -> (ChannelDiffSummary, Vec<DivergenceSpan>, usize, bool) {
    let tol_ns_clamped = tol_ns.max(0.0);
    let tol_s = tol_ns_clamped * 1e-9;
    let pair_win_s = (tol_s * 20.0).max(5e-6);

    let mut matched_edges = 0usize;
    let mut skew_count = 0usize;
    let mut missing_count = 0usize;
    let mut extra_count = 0usize;
    let mut max_abs_skew_ns = 0.0f64;
    let mut raw_spans: Vec<DivergenceSpan> = Vec::new();

    if ref_edges.is_empty() && cur_edges.is_empty() {
        if ref_init != cur_init && win_end_s > win_start_s {
            raw_spans.push(DivergenceSpan {
                channel: mapping.cur_index,
                ref_channel: mapping.ref_index,
                channel_name: mapping.cur_name.clone(),
                start_s: win_start_s,
                end_s: win_end_s,
                kind: DivergenceKind::LevelMismatch,
                skew_ns: None,
                count: 1,
                summary: format_span_summary(DivergenceKind::LevelMismatch, 1, None, ref_init, cur_init),
            });
            let summary = ChannelDiffSummary {
                cur_channel: mapping.cur_index,
                ref_channel: mapping.ref_index,
                cur_name: mapping.cur_name.clone(),
                ref_name: mapping.ref_name.clone(),
                ref_edges: 0,
                cur_edges: 0,
                matched_edges: 0,
                skew_count: 0,
                missing_count: 0,
                extra_count: 0,
                max_abs_skew_ns: 0.0,
                truncated: edges_truncated,
            };
            return (summary, raw_spans, 1, false);
        }
    }

    let burst_gap_s = if per_burst_resync && ref_edges.len() >= 2 {
        let mut gaps: Vec<f64> = ref_edges.windows(2).map(|w| (w[1].t_s - w[0].t_s).max(0.0)).collect();
        gaps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median_gap = gaps[gaps.len() / 2];
        (median_gap * 12.0).max(20e-6)
    } else {
        20e-6
    };

    let mut burst_offset_s = 0.0f64;
    let mut ri = 0usize;
    let mut ci = 0usize;

    let push_missing = |spans: &mut Vec<DivergenceSpan>, e: Edge| {
        spans.push(DivergenceSpan {
            channel: mapping.cur_index,
            ref_channel: mapping.ref_index,
            channel_name: mapping.cur_name.clone(),
            start_s: e.t_s,
            end_s: e.t_s + 1e-9,
            kind: DivergenceKind::MissingEdge,
            skew_ns: None,
            count: 1,
            summary: format_span_summary(DivergenceKind::MissingEdge, 1, None, ref_init, cur_init),
        });
    };

    let push_extra = |spans: &mut Vec<DivergenceSpan>, e: Edge| {
        spans.push(DivergenceSpan {
            channel: mapping.cur_index,
            ref_channel: mapping.ref_index,
            channel_name: mapping.cur_name.clone(),
            start_s: e.t_s,
            end_s: e.t_s + 1e-9,
            kind: DivergenceKind::ExtraEdge,
            skew_ns: None,
            count: 1,
            summary: format_span_summary(DivergenceKind::ExtraEdge, 1, None, ref_init, cur_init),
        });
    };

    while ri < ref_edges.len() && ci < cur_edges.len() {
        let r = ref_edges[ri];
        if per_burst_resync && ri > 0 && (r.t_s - ref_edges[ri - 1].t_s) > burst_gap_s {
            let resync_win = (burst_gap_s * 0.5).max(500e-6);
            let search_end = (ci + 32).min(cur_edges.len());
            let mut best: Option<(f64, f64)> = None;
            for j in ci..search_end {
                let cand = cur_edges[j];
                let d = (cand.t_s - r.t_s).abs();
                if cand.rising == r.rising && d <= resync_win {
                    if best.map_or(true, |(bd, _)| d < bd) {
                        best = Some((d, cand.t_s - r.t_s));
                    }
                }
            }
            if let Some((_, off)) = best {
                burst_offset_s = off;
            }
        }

        let c = cur_edges[ci];
        let c_adj = c.t_s - burst_offset_s;
        let diff_s = c_adj - r.t_s;
        let abs_diff = diff_s.abs();

        let direct_ok = r.rising == c.rising && abs_diff <= pair_win_s;
        let next_cur_closer = direct_ok
            && ci + 1 < cur_edges.len()
            && cur_edges[ci + 1].rising == r.rising
            && ((cur_edges[ci + 1].t_s - burst_offset_s) - r.t_s).abs() < abs_diff;
        let next_ref_closer = direct_ok
            && ri + 1 < ref_edges.len()
            && ref_edges[ri + 1].rising == c.rising
            && (c_adj - ref_edges[ri + 1].t_s).abs() < abs_diff;

        if direct_ok && !next_cur_closer && !next_ref_closer {
            matched_edges += 1;
            let skew_ns = diff_s * 1e9;
            let abs_skew = skew_ns.abs();
            if abs_skew > max_abs_skew_ns {
                max_abs_skew_ns = abs_skew;
            }
            if abs_skew > tol_ns_clamped {
                skew_count += 1;
                let s0 = r.t_s.min(c.t_s);
                let s1 = r.t_s.max(c.t_s).max(s0 + 1e-9);
                raw_spans.push(DivergenceSpan {
                    channel: mapping.cur_index,
                    ref_channel: mapping.ref_index,
                    channel_name: mapping.cur_name.clone(),
                    start_s: s0,
                    end_s: s1,
                    kind: DivergenceKind::Skew,
                    skew_ns: Some(skew_ns),
                    count: 1,
                    summary: format_span_summary(DivergenceKind::Skew, 1, Some(skew_ns), ref_init, cur_init),
                });
            }
            ri += 1;
            ci += 1;
            continue;
        }

        // Lookahead search to recover from extra/missing edges without permanent desync.
        let mut best_cur: Option<(usize, f64)> = None;
        for k in 1..EDGE_LOOKAHEAD {
            if ci + k >= cur_edges.len() {
                break;
            }
            let cand = cur_edges[ci + k];
            if cand.rising == r.rising {
                let d = ((cand.t_s - burst_offset_s) - r.t_s).abs();
                if d <= pair_win_s && best_cur.map_or(true, |(_, bd)| d < bd) {
                    best_cur = Some((k, d));
                }
            }
        }
        let mut best_ref: Option<(usize, f64)> = None;
        for k in 1..EDGE_LOOKAHEAD {
            if ri + k >= ref_edges.len() {
                break;
            }
            let cand = ref_edges[ri + k];
            if cand.rising == c.rising {
                let d = (c_adj - cand.t_s).abs();
                if d <= pair_win_s && best_ref.map_or(true, |(_, bd)| d < bd) {
                    best_ref = Some((k, d));
                }
            }
        }

        match (best_cur, best_ref) {
            (Some((kc, dc)), Some((kr, dr))) => {
                if dc <= dr {
                    for j in ci..(ci + kc) {
                        extra_count += 1;
                        push_extra(&mut raw_spans, cur_edges[j]);
                    }
                    ci += kc;
                } else {
                    for j in ri..(ri + kr) {
                        missing_count += 1;
                        push_missing(&mut raw_spans, ref_edges[j]);
                    }
                    ri += kr;
                }
            }
            (Some((kc, _)), None) => {
                for j in ci..(ci + kc) {
                    extra_count += 1;
                    push_extra(&mut raw_spans, cur_edges[j]);
                }
                ci += kc;
            }
            (None, Some((kr, _))) => {
                for j in ri..(ri + kr) {
                    missing_count += 1;
                    push_missing(&mut raw_spans, ref_edges[j]);
                }
                ri += kr;
            }
            (None, None) => {
                if r.t_s <= c_adj {
                    missing_count += 1;
                    push_missing(&mut raw_spans, r);
                    ri += 1;
                } else {
                    extra_count += 1;
                    push_extra(&mut raw_spans, c);
                    ci += 1;
                }
            }
        }
    }

    while ri < ref_edges.len() {
        missing_count += 1;
        push_missing(&mut raw_spans, ref_edges[ri]);
        ri += 1;
    }
    while ci < cur_edges.len() {
        extra_count += 1;
        push_extra(&mut raw_spans, cur_edges[ci]);
        ci += 1;
    }

    // Merge consecutive spans of the same kind on this channel.
    let merge_gap_s = (tol_s * 4.0).max(1e-6);
    let mut merged: Vec<DivergenceSpan> = Vec::with_capacity(raw_spans.len());
    for sp in raw_spans {
        if let Some(prev) = merged.last_mut() {
            if prev.kind == sp.kind && sp.start_s - prev.end_s <= merge_gap_s {
                prev.end_s = prev.end_s.max(sp.end_s);
                prev.count += sp.count;
                if let (Some(ps), Some(ns)) = (prev.skew_ns, sp.skew_ns) {
                    if ns.abs() > ps.abs() {
                        prev.skew_ns = Some(ns);
                    }
                }
                prev.summary = format_span_summary(prev.kind, prev.count, prev.skew_ns, ref_init, cur_init);
                continue;
            }
        }
        merged.push(sp);
    }

    let total_div = skew_count + missing_count + extra_count;
    let mut spans_truncated = edges_truncated;
    if merged.len() > MAX_CHANNEL_SPANS {
        merged.truncate(MAX_CHANNEL_SPANS);
        spans_truncated = true;
    }

    let summary = ChannelDiffSummary {
        cur_channel: mapping.cur_index,
        ref_channel: mapping.ref_index,
        cur_name: mapping.cur_name.clone(),
        ref_name: mapping.ref_name.clone(),
        ref_edges: ref_edges.len(),
        cur_edges: cur_edges.len(),
        matched_edges,
        skew_count,
        missing_count,
        extra_count,
        max_abs_skew_ns,
        truncated: spans_truncated,
    };

    (summary, merged, total_div, spans_truncated)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

#[inline]
fn ann_eq(a: &Annotation, b: &Annotation) -> bool {
    a.class == b.class && a.text == b.text
}

fn myers_ops(a: &[Annotation], b: &[Annotation]) -> (Vec<EditOp>, bool) {
    let n = a.len();
    let m = b.len();
    if n == 0 && m == 0 {
        return (Vec::new(), false);
    }
    if n == 0 {
        return ((0..m).map(EditOp::Insert).collect(), false);
    }
    if m == 0 {
        return ((0..n).map(EditOp::Delete).collect(), false);
    }
    if n + m > MAX_MYERS_LEN {
        return greedy_time_ops(a, b);
    }

    let max_d = MAX_MYERS_D.min(n + m);
    let off = max_d as isize;
    let mut v = vec![0usize; 2 * max_d + 1];
    let mut trace: Vec<Vec<usize>> = Vec::new();

    for d in 0..=max_d {
        let d_i = d as isize;
        for k in (-d_i..=d_i).step_by(2) {
            let idx = (k + off) as usize;
            let mut x = if k == -d_i || (k != d_i && v[idx - 1] < v[idx + 1]) {
                v[idx + 1]
            } else {
                v[idx - 1] + 1
            };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && ann_eq(&a[x], &b[y]) {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                trace.push(v);
                return (backtrack_myers(&trace, n, m, off), false);
            }
        }
        trace.push(v.clone());
    }

    greedy_time_ops(a, b)
}

fn backtrack_myers(trace: &[Vec<usize>], mut x: usize, mut y: usize, off: isize) -> Vec<EditOp> {
    let mut ops = Vec::with_capacity(x + y);
    for d in (1..trace.len()).rev() {
        let prev_v = &trace[d - 1];
        let k = x as isize - y as isize;
        let d_i = d as isize;
        let prev_k = if k == -d_i || (k != d_i && prev_v[(k - 1 + off) as usize] < prev_v[(k + 1 + off) as usize]) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = prev_v[(prev_k + off) as usize];
        let prev_y = (prev_x as isize - prev_k) as usize;
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            ops.push(EditOp::Equal(x, y));
        }
        if x == prev_x {
            y -= 1;
            ops.push(EditOp::Insert(y));
        } else {
            x -= 1;
            ops.push(EditOp::Delete(x));
        }
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        ops.push(EditOp::Equal(x, y));
    }
    ops.reverse();
    ops
}

fn greedy_time_ops(a: &[Annotation], b: &[Annotation]) -> (Vec<EditOp>, bool) {
    let mut ops = Vec::with_capacity(a.len() + b.len());
    let mut i = 0usize;
    let mut j = 0usize;
    while i < a.len() && j < b.len() {
        if ann_eq(&a[i], &b[j]) {
            ops.push(EditOp::Equal(i, j));
            i += 1;
            j += 1;
        } else if j + 1 < b.len() && ann_eq(&a[i], &b[j + 1]) {
            ops.push(EditOp::Insert(j));
            j += 1;
        } else if i + 1 < a.len() && ann_eq(&a[i + 1], &b[j]) {
            ops.push(EditOp::Delete(i));
            i += 1;
        } else {
            ops.push(EditOp::Delete(i));
            ops.push(EditOp::Insert(j));
            i += 1;
            j += 1;
        }
    }
    while i < a.len() {
        ops.push(EditOp::Delete(i));
        i += 1;
    }
    while j < b.len() {
        ops.push(EditOp::Insert(j));
        j += 1;
    }
    (ops, true)
}

fn is_status_regression(ref_ann: &Annotation, cur_ann: &Annotation) -> bool {
    (cur_ann.class >= class::WARN && cur_ann.class > ref_ann.class)
        || (ref_ann.text.eq_ignore_ascii_case("ack") && cur_ann.text.eq_ignore_ascii_case("nack"))
}

#[allow(clippy::too_many_arguments)]
fn diff_decoder_row(
    ref_ann: &[Annotation],
    cur_ann: &[Annotation],
    ref_rate: f64,
    cur_rate: f64,
    t0_ref_s: f64,
    t0_cur_s: f64,
    decoder_kind: &str,
    label: &str,
    row_name: &str,
    row_index: usize,
    paired_by: &str,
    ref_decoder_id: Option<u32>,
    cur_decoder_id: u32,
) -> DecoderDiffGroup {
    let mut prefix = 0usize;
    let min_len = ref_ann.len().min(cur_ann.len());
    while prefix < min_len && ann_eq(&ref_ann[prefix], &cur_ann[prefix]) {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while prefix + suffix < min_len && ann_eq(&ref_ann[ref_ann.len() - 1 - suffix], &cur_ann[cur_ann.len() - 1 - suffix]) {
        suffix += 1;
    }

    let ref_mid = &ref_ann[prefix..ref_ann.len() - suffix];
    let cur_mid = &cur_ann[prefix..cur_ann.len() - suffix];
    let (mid_ops, mut truncated) = myers_ops(ref_mid, cur_mid);

    let mut all_ops = Vec::with_capacity(prefix + mid_ops.len() + suffix);
    for i in 0..prefix {
        all_ops.push(EditOp::Equal(i, i));
    }
    for op in mid_ops {
        all_ops.push(match op {
            EditOp::Equal(i, j) => EditOp::Equal(prefix + i, prefix + j),
            EditOp::Delete(i) => EditOp::Delete(prefix + i),
            EditOp::Insert(j) => EditOp::Insert(prefix + j),
        });
    }
    for s in 0..suffix {
        all_ops.push(EditOp::Equal(
            ref_ann.len() - suffix + s,
            cur_ann.len() - suffix + s,
        ));
    }

    let ref_t = |a: &Annotation| (a.start as f64 / ref_rate) - t0_ref_s;
    let cur_t = |a: &Annotation| (a.start as f64 / cur_rate) - t0_cur_s;

    let mut hunks: Vec<ProtocolDiffHunk> = Vec::new();
    let mut matched_count = 0usize;
    let mut changed_count = 0usize;
    let mut removed_count = 0usize;
    let mut added_count = 0usize;
    let mut regression_count = 0usize;

    let push_hunk = |hunks: &mut Vec<ProtocolDiffHunk>, truncated: &mut bool, h: ProtocolDiffHunk| {
        if hunks.len() < MAX_ROW_HUNKS {
            hunks.push(h);
        } else {
            *truncated = true;
        }
    };

    let mut idx = 0usize;
    while idx < all_ops.len() {
        match all_ops[idx] {
            EditOp::Equal(ri, ci) => {
                let start_idx = idx;
                while idx < all_ops.len() && matches!(all_ops[idx], EditOp::Equal(_, _)) {
                    idx += 1;
                }
                let run_len = idx - start_idx;
                matched_count += run_len;
                let ra = &ref_ann[ri];
                let ca = &cur_ann[ci];
                push_hunk(
                    &mut hunks,
                    &mut truncated,
                    ProtocolDiffHunk {
                        kind: DiffHunkKind::Unchanged,
                        count: run_len,
                        ref_text: Some(ra.text.clone()),
                        cur_text: Some(ca.text.clone()),
                        ref_class: Some(ra.class),
                        cur_class: Some(ca.class),
                        ref_start_s: Some(ref_t(ra)),
                        cur_start_s: Some(cur_t(ca)),
                        delta_us: None,
                        status_regression: false,
                    },
                );
            }
            EditOp::Delete(_) | EditOp::Insert(_) => {
                let mut dels = Vec::new();
                let mut inss = Vec::new();
                while idx < all_ops.len() {
                    match all_ops[idx] {
                        EditOp::Delete(ri) => {
                            dels.push(ri);
                            idx += 1;
                        }
                        EditOp::Insert(ci) => {
                            inss.push(ci);
                            idx += 1;
                        }
                        EditOp::Equal(_, _) => break,
                    }
                }
                let paired = dels.len().min(inss.len());
                for p in 0..paired {
                    let ra = &ref_ann[dels[p]];
                    let ca = &cur_ann[inss[p]];
                    let rt = ref_t(ra);
                    let ct = cur_t(ca);
                    let reg = is_status_regression(ra, ca);
                    changed_count += 1;
                    if reg {
                        regression_count += 1;
                    }
                    push_hunk(
                        &mut hunks,
                        &mut truncated,
                        ProtocolDiffHunk {
                            kind: DiffHunkKind::Changed,
                            count: 1,
                            ref_text: Some(ra.text.clone()),
                            cur_text: Some(ca.text.clone()),
                            ref_class: Some(ra.class),
                            cur_class: Some(ca.class),
                            ref_start_s: Some(rt),
                            cur_start_s: Some(ct),
                            delta_us: Some((ct - rt) * 1e6),
                            status_regression: reg,
                        },
                    );
                }
                for &ri in &dels[paired..] {
                    let ra = &ref_ann[ri];
                    removed_count += 1;
                    push_hunk(
                        &mut hunks,
                        &mut truncated,
                        ProtocolDiffHunk {
                            kind: DiffHunkKind::Removed,
                            count: 1,
                            ref_text: Some(ra.text.clone()),
                            cur_text: None,
                            ref_class: Some(ra.class),
                            cur_class: None,
                            ref_start_s: Some(ref_t(ra)),
                            cur_start_s: None,
                            delta_us: None,
                            status_regression: false,
                        },
                    );
                }
                for &ci in &inss[paired..] {
                    let ca = &cur_ann[ci];
                    added_count += 1;
                    push_hunk(
                        &mut hunks,
                        &mut truncated,
                        ProtocolDiffHunk {
                            kind: DiffHunkKind::Added,
                            count: 1,
                            ref_text: None,
                            cur_text: Some(ca.text.clone()),
                            ref_class: None,
                            cur_class: Some(ca.class),
                            ref_start_s: None,
                            cur_start_s: Some(cur_t(ca)),
                            delta_us: None,
                            status_regression: false,
                        },
                    );
                }
            }
        }
    }

    DecoderDiffGroup {
        decoder_kind: decoder_kind.to_string(),
        label: label.to_string(),
        row_name: row_name.to_string(),
        row_index,
        paired_by: paired_by.to_string(),
        ref_decoder_id,
        cur_decoder_id,
        ref_count: ref_ann.len(),
        cur_count: cur_ann.len(),
        matched_count,
        changed_count,
        removed_count,
        added_count,
        regression_count,
        truncated,
        hunks,
    }
}

pub fn compute_diff(
    ref_cap: &ReferenceCapture,
    cur_snap: &Snapshot,
    cur_decoders: &[ReferenceDecoder],
    anchor: DiffAnchor,
    cur_marker_a: Option<u64>,
    tol_ns: f64,
    cur_channels: &[String],
    per_burst_resync: bool,
) -> Result<CaptureDiffReport, String> {
    let ref_snap = ref_cap.capture.snapshot();
    if ref_snap.len == 0 {
        return Err("Reference capture is empty".to_string());
    }
    if cur_snap.len == 0 {
        return Err("Current capture is empty".to_string());
    }

    let cm = match_channels(&ref_cap.channels, ref_snap.meta.channels, cur_channels, cur_snap.meta.channels);
    let mut mask_ref = 0u64;
    let mut mask_cur = 0u64;
    for m in &cm.mappings {
        mask_ref |= channel_mask(m.ref_index);
        mask_cur |= channel_mask(m.cur_index);
    }

    let (t0_ref_s, t0_cur_s) = resolve_anchor(
        &ref_snap,
        ref_cap.marker_a,
        cur_snap,
        cur_marker_a,
        anchor,
        mask_ref,
        mask_cur,
    )?;

    let ref_rate = ref_snap.meta.samplerate.max(1) as f64;
    let cur_rate = cur_snap.meta.samplerate.max(1) as f64;
    let overlap_start_s = (-t0_ref_s).max(-t0_cur_s);
    let overlap_end_s = ((ref_snap.len as f64 / ref_rate) - t0_ref_s).min((cur_snap.len as f64 / cur_rate) - t0_cur_s);

    let mut channel_summaries = Vec::with_capacity(cm.mappings.len());
    let mut divergence_spans = Vec::new();
    let mut total_divergences = 0usize;
    let mut truncated = false;

    for m in &cm.mappings {
        let (ref_init, ref_edges, ref_trunc) = collect_edges(&ref_snap, m.ref_index, t0_ref_s, overlap_start_s, overlap_end_s);
        let (cur_init, cur_edges, cur_trunc) = collect_edges(cur_snap, m.cur_index, t0_cur_s, overlap_start_s, overlap_end_s);
        let (summary, spans, ch_div, ch_trunc) = diff_channel_edges(
            m,
            ref_init,
            &ref_edges,
            cur_init,
            &cur_edges,
            ref_trunc || cur_trunc,
            overlap_start_s,
            overlap_end_s,
            tol_ns,
            per_burst_resync,
        );
        channel_summaries.push(summary);
        divergence_spans.extend(spans);
        total_divergences += ch_div;
        if ch_trunc {
            truncated = true;
        }
    }

    divergence_spans.sort_by(|a, b| {
        a.start_s
            .partial_cmp(&b.start_s)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.channel.cmp(&b.channel))
    });
    if divergence_spans.len() > MAX_TOTAL_SPANS {
        divergence_spans.truncate(MAX_TOTAL_SPANS);
        truncated = true;
    }

    // Pair decoders & compute Myers protocol diff.
    let mut decoder_pairs: Vec<(Option<ReferenceDecoder>, &ReferenceDecoder, &'static str)> = Vec::new();
    if ref_cap.from_file && ref_cap.decoders.is_empty() {
        let cancel = AtomicBool::new(false);
        for cur_dec in cur_decoders {
            if let Some(ref_cfg) = remap_channels(&cur_dec.config, &cm.cur_to_ref) {
                let rows = ref_cfg.decode(&ref_snap, &cancel);
                let auto_ref = ReferenceDecoder {
                    id: cur_dec.id,
                    kind: cur_dec.kind.clone(),
                    label: decoder_label(&ref_cfg, &ref_cap.channels),
                    config: ref_cfg,
                    row_names: cur_dec.row_names.clone(),
                    rows,
                };
                decoder_pairs.push((Some(auto_ref), cur_dec, "auto-decoded"));
            }
        }
    } else {
        let mut used_ref = vec![false; ref_cap.decoders.len()];
        let mut used_cur = vec![false; cur_decoders.len()];

        // Pass 1: same kind & mapped primary channel.
        for (ci, cur_dec) in cur_decoders.iter().enumerate() {
            if let Some(cp) = primary_channel(&cur_dec.config) {
                if let Some(want_rp) = cm.cur_to_ref.get(cp as usize).copied().flatten() {
                    if let Some((ri, ref_dec)) = ref_cap.decoders.iter().enumerate().find(|(ri, rd)| {
                        !used_ref[*ri] && rd.kind == cur_dec.kind && primary_channel(&rd.config) == Some(want_rp)
                    }) {
                        used_ref[ri] = true;
                        used_cur[ci] = true;
                        decoder_pairs.push((Some(ref_dec.clone()), cur_dec, "channel"));
                    }
                }
            }
        }

        // Pass 2: remaining same kind by ascending ID order.
        for (ci, cur_dec) in cur_decoders.iter().enumerate() {
            if used_cur[ci] {
                continue;
            }
            if let Some((ri, ref_dec)) = ref_cap
                .decoders
                .iter()
                .enumerate()
                .find(|(ri, rd)| !used_ref[*ri] && rd.kind == cur_dec.kind)
            {
                used_ref[ri] = true;
                used_cur[ci] = true;
                decoder_pairs.push((Some(ref_dec.clone()), cur_dec, "index"));
            }
        }
    }

    let mut decoder_diffs = Vec::new();
    let mut total_hunk_changes = 0usize;
    let mut total_regressions = 0usize;

    for (ref_opt, cur_dec, paired_by) in decoder_pairs {
        let Some(ref_dec) = ref_opt else { continue };
        let row_count = cur_dec.row_names.len().max(ref_dec.row_names.len());
        let any_non_empty = (0..row_count).any(|ri| {
            !ref_dec.rows.get(ri).map_or(true, Vec::is_empty)
                || !cur_dec.rows.get(ri).map_or(true, Vec::is_empty)
        });
        for row_index in 0..row_count {
            let ref_rows = ref_dec.rows.get(row_index).map(Vec::as_slice).unwrap_or(&[]);
            let cur_rows = cur_dec.rows.get(row_index).map(Vec::as_slice).unwrap_or(&[]);
            if ref_rows.is_empty() && cur_rows.is_empty() {
                if !(row_index == 0 && !any_non_empty && !cur_dec.row_names.is_empty() && !ref_dec.row_names.is_empty()) {
                    continue;
                }
            }
            let row_name = cur_dec
                .row_names
                .get(row_index)
                .or_else(|| ref_dec.row_names.get(row_index))
                .cloned()
                .unwrap_or_else(|| format!("Row {row_index}"));
            let grp = diff_decoder_row(
                ref_rows,
                cur_rows,
                ref_rate,
                cur_rate,
                t0_ref_s,
                t0_cur_s,
                &cur_dec.kind,
                &cur_dec.label,
                &row_name,
                row_index,
                paired_by,
                Some(ref_dec.id),
                cur_dec.id,
            );
            total_hunk_changes += grp.changed_count + grp.removed_count + grp.added_count;
            total_regressions += grp.regression_count;
            if grp.truncated {
                truncated = true;
            }
            decoder_diffs.push(grp);
        }
    }

    Ok(CaptureDiffReport {
        anchor,
        tol_ns: tol_ns.max(0.0),
        per_burst_resync,
        t0_ref_s,
        t0_cur_s,
        offset_s: t0_cur_s - t0_ref_s,
        ref_samplerate: ref_snap.meta.samplerate,
        cur_samplerate: cur_snap.meta.samplerate,
        overlap_start_s,
        overlap_end_s,
        matched_channels: cm.mappings,
        unmatched_ref_channels: cm.unmatched_ref,
        unmatched_cur_channels: cm.unmatched_cur,
        channel_summaries,
        divergence_spans,
        decoder_diffs,
        total_divergences,
        total_hunk_changes,
        total_regressions,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::UartConfig;
    use crate::engine::Engine;

    fn make_cap(rate: u64, samples: &[u8], trigger: Option<u64>) -> Capture {
        let cap = Capture::new(rate, 8);
        cap.set_trigger(trigger);
        cap.append(samples);
        cap
    }

    fn pulse_train(rate: u64, ch: u8, pulses_us: &[(f64, f64)], total_us: f64) -> Vec<u8> {
        let n = ((total_us * 1e-6) * rate as f64).round() as usize;
        let mut buf = vec![0u8; n];
        let bit = 1u8 << ch;
        for &(s_us, e_us) in pulses_us {
            let s = ((s_us * 1e-6) * rate as f64).round() as usize;
            let e = ((e_us * 1e-6) * rate as f64).round() as usize;
            for i in s.min(n)..e.min(n) {
                buf[i] |= bit;
            }
        }
        buf
    }

    fn make_ref(cap: Capture, channels: Vec<String>, trigger: Option<u64>, marker_a: Option<u64>, decoders: Vec<ReferenceDecoder>) -> ReferenceCapture {
        let snap = cap.snapshot();
        ReferenceCapture {
            capture: Arc::new(cap),
            samplerate: snap.meta.samplerate,
            trigger,
            marker_a,
            channels,
            decoders,
            source_label: "Golden".into(),
            from_file: false,
        }
    }

    #[test]
    fn channel_matching_prefers_case_insensitive_trimmed_names_then_index_without_conflicts() {
        let res = match_channels(
            &[" tx ".into(), "RX".into(), "D2".into()],
            3,
            &["D0".into(), "TX".into(), "rx".into()],
            3,
        );
        assert_eq!(res.cur_to_ref[1], Some(0));
        assert_eq!(res.cur_to_ref[2], Some(1));
        assert_eq!(res.cur_to_ref[0], None);
        assert_eq!(res.mappings.len(), 2);
        assert_eq!(res.unmatched_cur, vec!["D0"]);
        assert_eq!(res.unmatched_ref, vec!["D2"]);

        let dup = match_channels(
            &["DATA".into(), "DATA".into()],
            2,
            &["DATA".into(), "DATA".into()],
            2,
        );
        assert_eq!(dup.cur_to_ref[0], Some(0));
        assert_eq!(dup.cur_to_ref[1], Some(1));
        assert_eq!(dup.mappings.len(), 2);
    }

    #[test]
    fn anchor_resolution_and_missing_anchor_errors() {
        let mut ref_buf = vec![0u8; 200];
        ref_buf[40..100].fill(1);
        let mut cur_buf = vec![0u8; 100];
        cur_buf[30..60].fill(1);

        let ref_snap = make_cap(20_000_000, &ref_buf, Some(40)).snapshot();
        let cur_snap = make_cap(10_000_000, &cur_buf, Some(30)).snapshot();

        let (tr, tc) = resolve_anchor(&ref_snap, Some(60), &cur_snap, Some(45), DiffAnchor::Trigger, 1, 1).unwrap();
        assert!((tr - 2e-6).abs() < 1e-12);
        assert!((tc - 3e-6).abs() < 1e-12);

        let (fr, fc) = resolve_anchor(&ref_snap, None, &cur_snap, None, DiffAnchor::FirstEdge, 1, 1).unwrap();
        assert!((fr - 2e-6).abs() < 1e-12);
        assert!((fc - 3e-6).abs() < 1e-12);

        let (mr, mc) = resolve_anchor(&ref_snap, Some(60), &cur_snap, Some(45), DiffAnchor::MarkerA, 1, 1).unwrap();
        assert!((mr - 3e-6).abs() < 1e-12);
        assert!((mc - 4.5e-6).abs() < 1e-12);

        let no_trig = make_cap(10_000_000, &cur_buf, None).snapshot();
        let err = resolve_anchor(&ref_snap, None, &no_trig, None, DiffAnchor::Trigger, 1, 1).unwrap_err();
        assert!(err.contains("no trigger"));

        let flat = make_cap(10_000_000, &vec![0u8; 50], None).snapshot();
        let err_edge = resolve_anchor(&ref_snap, None, &flat, None, DiffAnchor::FirstEdge, 1, 1).unwrap_err();
        assert!(err_edge.contains("no signal transitions"));

        let err_m = resolve_anchor(&ref_snap, None, &cur_snap, Some(10), DiffAnchor::MarkerA, 1, 1).unwrap_err();
        assert!(err_m.contains("no Marker A"));
    }

    #[test]
    fn reference_render_zoomed_out_and_zoomed_in_cross_rate() {
        // 20 MHz ref: ch 1 ("TX") pulses high at sample 100 (5.0 us) for 1 sample (0.05 us),
        // then goes high at sample 200 (10.0 us) .. 300 (15.0 us).
        let mut ref_buf = vec![0u8; 400];
        ref_buf[100] = 1 << 1;
        ref_buf[200..300].fill(1 << 1);
        let ref_cap = make_ref(
            make_cap(20_000_000, &ref_buf, Some(200)),
            vec!["RX".into(), "TX".into()],
            Some(200),
            None,
            vec![],
        );

        // 10 MHz cur: "TX" is on ch 0, trigger at sample 100 (10.0 us).
        let mut cur_buf = vec![0u8; 200];
        cur_buf[100..150].fill(1 << 0);
        let cur_snap = make_cap(10_000_000, &cur_buf, Some(100)).snapshot();
        let cur_names = vec!["TX".into(), "RX".into()];

        // Zoomed-out: spp_s = 0.2 us/px -> ref_spp = 4.0 >= 1.0, starting at cur t = 0.0 us (ref sample 0).
        let lod = render_reference(&ref_cap, &cur_snap, 0.0, 0.2e-6, 100, DiffAnchor::Trigger, None, &cur_names).unwrap();
        assert_eq!(lod.len(), 200);
        // Ref sample 100 is at t_rel = -5.0 us -> cur t = 5.0 us -> px = 5.0 / 0.2 = 25.
        assert_ne!(lod[25 * 2 + 1] & 1, 0, "glitch toggle mask remapped to cur ch 0");

        // Zoomed-in: spp_s = 5 ns/px -> ref_spp = 0.1 < 1.0 across t_cur in [9.95 us, 10.10 us)
        // t_cur = 10.0 us corresponds to ref sample 200 (edge from 0 to 1 on cur bit 0).
        let raw_px = render_reference(&ref_cap, &cur_snap, 9.95e-6, 5e-9, 30, DiffAnchor::Trigger, None, &cur_names).unwrap();
        // px 0..9 -> ref t < 10.0 us (low), px 10..29 -> ref t >= 10.0 us (high), all toggle masks == 0!
        assert_eq!(raw_px[9 * 2] & 1, 0);
        assert_eq!(raw_px[10 * 2] & 1, 1);
        for px in 0..30 {
            assert_eq!(raw_px[px * 2 + 1], 0, "no smeared toggle mask at px {px}");
        }
    }

    #[test]
    fn structural_diff_detects_skew_missing_extra_and_burst_resync() {
        let ref_rate = 20_000_000;
        let cur_rate = 10_000_000;

        // Pulse train at 20 MHz vs 10 MHz (identical timing, within 120 ns quantization).
        let ref_buf = pulse_train(ref_rate, 0, &[(10.0, 20.0), (30.0, 40.0)], 60.0);
        let cur_buf = pulse_train(cur_rate, 0, &[(10.0, 20.0), (30.0, 40.0)], 60.0);
        let ref_cap = make_ref(make_cap(ref_rate, &ref_buf, Some(200)), vec!["D0".into()], Some(200), None, vec![]);
        let cur_snap = make_cap(cur_rate, &cur_buf, Some(100)).snapshot();

        let clean = compute_diff(&ref_cap, &cur_snap, &[], DiffAnchor::Trigger, None, 120.0, &["D0".into()], false).unwrap();
        assert_eq!(clean.total_divergences, 0);
        assert!(clean.divergence_spans.is_empty());

        // Skewed second pulse by +500 ns (0.5 us).
        let skew_buf = pulse_train(cur_rate, 0, &[(10.0, 20.0), (30.5, 40.5)], 60.0);
        let skew_snap = make_cap(cur_rate, &skew_buf, Some(100)).snapshot();
        let skewed = compute_diff(&ref_cap, &skew_snap, &[], DiffAnchor::Trigger, None, 100.0, &["D0".into()], false).unwrap();
        assert!(skewed.divergence_spans.iter().any(|s| s.kind == DivergenceKind::Skew));
        let max_skew = skewed.channel_summaries[0].max_abs_skew_ns;
        assert!((max_skew - 500.0).abs() < 120.0, "max_skew={max_skew}");

        // Missing pulse & extra glitch pulse.
        let miss_buf = pulse_train(cur_rate, 0, &[(10.0, 20.0)], 60.0);
        let miss_snap = make_cap(cur_rate, &miss_buf, Some(100)).snapshot();
        let missed = compute_diff(&ref_cap, &miss_snap, &[], DiffAnchor::Trigger, None, 100.0, &["D0".into()], false).unwrap();
        assert_eq!(missed.channel_summaries[0].missing_count, 2);
        assert!(missed.divergence_spans.iter().any(|s| s.kind == DivergenceKind::MissingEdge));

        let extra_buf = pulse_train(cur_rate, 0, &[(10.0, 20.0), (24.0, 25.0), (30.0, 40.0)], 60.0);
        let extra_snap = make_cap(cur_rate, &extra_buf, Some(100)).snapshot();
        let extra = compute_diff(&ref_cap, &extra_snap, &[], DiffAnchor::Trigger, None, 100.0, &["D0".into()], false).unwrap();
        assert_eq!(extra.channel_summaries[0].extra_count, 2);
        assert_eq!(extra.channel_summaries[0].matched_edges, 4);

        // Two bursts with Burst 2 shifted by +25 us.
        let b_ref = pulse_train(
            ref_rate,
            0,
            &[(10.0, 12.0), (14.0, 16.0), (18.0, 20.0), (200.0, 202.0), (204.0, 206.0)],
            250.0,
        );
        let b_cur = pulse_train(
            ref_rate,
            0,
            &[(10.0, 12.0), (14.0, 16.0), (18.0, 20.0), (225.0, 227.0), (229.0, 231.0)],
            250.0,
        );
        let b_ref_cap = make_ref(make_cap(ref_rate, &b_ref, Some(200)), vec!["D0".into()], Some(200), None, vec![]);
        let b_cur_snap = make_cap(ref_rate, &b_cur, Some(200)).snapshot();

        let no_resync = compute_diff(&b_ref_cap, &b_cur_snap, &[], DiffAnchor::Trigger, None, 100.0, &["D0".into()], false).unwrap();
        assert!(no_resync.total_divergences > 0);

        let with_resync = compute_diff(&b_ref_cap, &b_cur_snap, &[], DiffAnchor::Trigger, None, 100.0, &["D0".into()], true).unwrap();
        assert_eq!(with_resync.total_divergences, 0);

        // Level mismatch (all 0 vs all 1).
        let z_cap = make_ref(make_cap(1_000_000, &vec![0u8; 50], Some(10)), vec!["D0".into()], Some(10), None, vec![]);
        let o_snap = make_cap(1_000_000, &vec![1u8; 50], Some(10)).snapshot();
        let lvl = compute_diff(&z_cap, &o_snap, &[], DiffAnchor::Trigger, None, 50.0, &["D0".into()], false).unwrap();
        assert_eq!(lvl.divergence_spans[0].kind, DivergenceKind::LevelMismatch);
    }

    #[test]
    fn decoder_myers_diff_collapses_runs_and_flags_regressions() {
        let rate = 1_000_000;
        let buf = vec![0u8; 2000];
        let ref_dec = ReferenceDecoder {
            id: 1,
            kind: "I²C".into(),
            label: "I²C · SCL/SDA".into(),
            config: DecoderConfig::I2c(crate::decoders::I2cConfig { scl: 0, sda: 1, ..Default::default() }),
            row_names: vec!["Data".into(), "Events".into()],
            rows: vec![
                vec![
                    Annotation { start: 100, end: 150, row: 0, class: class::DATA, text: "0x41".into() },
                    Annotation { start: 200, end: 250, row: 0, class: class::DATA, text: "0x42".into() },
                    Annotation { start: 300, end: 350, row: 0, class: class::DATA, text: "0x44".into() },
                    Annotation { start: 400, end: 450, row: 0, class: class::DATA, text: "0x45".into() },
                ],
                vec![
                    Annotation { start: 150, end: 160, row: 1, class: class::ACK, text: "ACK".into() },
                ],
            ],
        };
        let cur_dec = ReferenceDecoder {
            id: 2,
            kind: "I²C".into(),
            label: "I²C · SCL/SDA".into(),
            config: DecoderConfig::I2c(crate::decoders::I2cConfig { scl: 2, sda: 3, ..Default::default() }),
            row_names: vec!["Data".into(), "Events".into()],
            rows: vec![
                vec![
                    Annotation { start: 100, end: 150, row: 0, class: class::DATA, text: "0x41".into() },
                    Annotation { start: 205, end: 255, row: 0, class: class::DATA, text: "0x43".into() },
                    Annotation { start: 300, end: 350, row: 0, class: class::DATA, text: "0x44".into() },
                    Annotation { start: 400, end: 450, row: 0, class: class::DATA, text: "0x45".into() },
                    Annotation { start: 500, end: 550, row: 0, class: class::DATA, text: "0x46".into() },
                ],
                vec![
                    Annotation { start: 150, end: 160, row: 1, class: class::WARN, text: "NACK".into() },
                ],
            ],
        };
        let ref_cap = make_ref(
            make_cap(rate, &buf, Some(100)),
            vec!["SCL".into(), "SDA".into(), "X0".into(), "X1".into()],
            Some(100),
            None,
            vec![ref_dec],
        );
        let cur_snap = make_cap(rate, &buf, Some(100)).snapshot();
        let report = compute_diff(
            &ref_cap,
            &cur_snap,
            &[cur_dec],
            DiffAnchor::Trigger,
            None,
            50.0,
            &["X2".into(), "X3".into(), "SCL".into(), "SDA".into()],
            false,
        )
        .unwrap();

        assert_eq!(report.decoder_diffs.len(), 2);
        let data_grp = &report.decoder_diffs[0];
        assert_eq!(data_grp.paired_by, "channel");
        assert_eq!((data_grp.matched_count, data_grp.changed_count, data_grp.added_count, data_grp.removed_count), (3, 1, 1, 0));
        // Unchanged suffix [0x44, 0x45] collapsed into 1 hunk with count == 2
        assert!(data_grp.hunks.iter().any(|h| h.kind == DiffHunkKind::Unchanged && h.count == 2));
        let changed = data_grp.hunks.iter().find(|h| h.kind == DiffHunkKind::Changed).unwrap();
        assert_eq!((changed.ref_text.as_deref(), changed.cur_text.as_deref()), (Some("0x42"), Some("0x43")));
        assert!((changed.delta_us.unwrap() - 5.0).abs() < 1e-6);

        let evt_grp = &report.decoder_diffs[1];
        assert_eq!(evt_grp.regression_count, 1);
        assert!(evt_grp.hunks[0].status_regression);
        assert_eq!(report.total_regressions, 1);
    }

    #[test]
    fn engine_reference_lifecycle_preserves_active_capture() {
        let e = Engine::new();
        let dir = std::env::temp_dir().join(format!("edgewise-diff-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let vcd_path = dir.join("ref.vcd");
        std::fs::write(
            &vcd_path,
            "$timescale 1 us $end\n$var wire 1 ! TX $end\n$enddefinitions $end\n#0\n0!\n#10\n1!\n#20\n0!\n",
        )
        .unwrap();

        // Load into active capture first via a second temp VCD to populate active capture.
        let cur_vcd = dir.join("cur.vcd");
        std::fs::write(
            &cur_vcd,
            "$timescale 1 us $end\n$var wire 1 ! TX $end\n$enddefinitions $end\n#0\n0!\n#10\n1!\n#25\n0!\n",
        )
        .unwrap();
        e.load(&cur_vcd).unwrap();
        let dec_id = e.add_decoder(DecoderConfig::Uart(UartConfig::default()));
        let before = e.status();

        let loaded = e.load_reference_file(&vcd_path).unwrap();
        assert!(loaded.from_file);
        assert_eq!(loaded.channels, vec!["TX"]);
        let after_load = e.status();
        assert_eq!((after_load.capture_id, after_load.samples, after_load.samplerate), (before.capture_id, before.samples, before.samplerate));

        let status = e.reference_status().unwrap();
        assert_eq!(status.source_label, "ref.vcd");

        let pinned = e.pin_reference(Some(5), vec!["TX".into()]).unwrap();
        assert!(!pinned.from_file);
        assert_eq!(pinned.decoders.len(), 1);
        assert_eq!(pinned.decoders[0].id, dec_id);

        e.clear_reference();
        assert!(e.reference_status().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn from_file_reference_auto_decodes_active_decoders_across_remapped_channels() {
        // 1 MHz ref on ch 1 ("SDA") & ch 0 ("SCL") with I2C START + 0x50 Write + ACK
        // 1 MHz cur on ch 3 ("SDA") & ch 2 ("SCL") with I2C START + 0x50 Write + NACK
        let rate = 1_000_000;
        let mut ref_buf = vec![0b11u8; 400]; // SCL=ch0, SDA=ch1 idle high
        let mut cur_buf = vec![0b1100u8; 400]; // SCL=ch2, SDA=ch3 idle high

        let write_i2c = |buf: &mut [u8], scl: u8, sda: u8, ack_high: bool| {
            let mut pos = 20usize;
            let set_lines = |b: &mut [u8], p: usize, len: usize, scl_v: bool, sda_v: bool| {
                let mut v = 0u8;
                if scl_v { v |= 1 << scl; }
                if sda_v { v |= 1 << sda; }
                for i in p..(p + len).min(b.len()) {
                    b[i] = v;
                }
            };
            // START: SDA falls while SCL high
            set_lines(buf, pos, 5, true, false); pos += 5;
            set_lines(buf, pos, 5, false, false); pos += 5;
            // 8 bits: 0xA0 (0x50 << 1 | Write=0) = 1 0 1 0 0 0 0 0
            for bit in [true, false, true, false, false, false, false, false] {
                set_lines(buf, pos, 5, false, bit); pos += 5;
                set_lines(buf, pos, 5, true, bit); pos += 5;
                set_lines(buf, pos, 5, false, bit); pos += 5;
            }
            // ACK/NACK bit
            set_lines(buf, pos, 5, false, ack_high); pos += 5;
            set_lines(buf, pos, 5, true, ack_high); pos += 5;
            set_lines(buf, pos, 5, false, ack_high); pos += 5;
            // STOP: SDA rises while SCL high
            set_lines(buf, pos, 5, false, false); pos += 5;
            set_lines(buf, pos, 5, true, false); pos += 5;
            set_lines(buf, pos, 10, true, true);
        };

        write_i2c(&mut ref_buf, 0, 1, false);
        write_i2c(&mut cur_buf, 2, 3, true);

        let mut ref_cap = make_ref(
            make_cap(rate, &ref_buf, None),
            vec!["SCL".into(), "SDA".into(), "X0".into(), "X1".into()],
            None,
            None,
            vec![],
        );
        ref_cap.from_file = true;

        let cur_snap = make_cap(rate, &cur_buf, None).snapshot();
        let cur_cfg = DecoderConfig::I2c(crate::decoders::I2cConfig { scl: 2, sda: 3, ..Default::default() });
        let cur_rows = cur_cfg.decode(&cur_snap, &AtomicBool::new(false));
        let cur_dec = ReferenceDecoder {
            id: 1,
            kind: "I²C".into(),
            label: "I²C · SCL/SDA".into(),
            config: cur_cfg,
            row_names: vec!["Data".into(), "Events".into()],
            rows: cur_rows,
        };

        let report = compute_diff(
            &ref_cap,
            &cur_snap,
            &[cur_dec],
            DiffAnchor::FirstEdge,
            None,
            50.0,
            &["X2".into(), "X3".into(), "SCL".into(), "SDA".into()],
            false,
        )
        .unwrap();

        assert!(!report.decoder_diffs.is_empty());
        assert_eq!(report.decoder_diffs[0].paired_by, "auto-decoded");
        assert!(report.total_regressions >= 1);
    }

    #[test]
    fn overlap_end_half_open_ignores_edge_at_exact_boundary() {
        let rate = 10_000_000;
        let mut ref_buf = vec![0u8; 100];
        for b in &mut ref_buf[50..100] {
            *b = 1;
        }
        let mut cur_buf = vec![0u8; 200];
        for b in &mut cur_buf[50..100] {
            *b = 1;
        }

        let ref_cap = make_ref(
            make_cap(rate, &ref_buf, Some(0)),
            vec!["D0".into()],
            Some(0),
            None,
            vec![],
        );
        let cur_snap = make_cap(rate, &cur_buf, Some(0)).snapshot();

        let report = compute_diff(
            &ref_cap,
            &cur_snap,
            &[],
            DiffAnchor::Trigger,
            None,
            50.0,
            &["D0".into()],
            false,
        )
        .unwrap();

        assert_eq!(report.total_divergences, 0);
        assert!(report.divergence_spans.is_empty());
    }

    #[test]
    fn remaps_channels_and_labels_for_ir_ps2_wiegand_and_seven_segment() {
        use crate::decoders::{
            IrNecConfig, IrRc5Config, IrRc6Config, Ps2Config, SevenSegmentConfig, WiegandConfig,
        };
        let mut map = [None; MAX_CHANNELS];
        for i in 0..8u8 {
            map[i as usize] = Some(i + 2);
        }
        let names: Vec<String> = (0..10).map(|i| format!("CH{i}")).collect();

        let nec = DecoderConfig::IrNec(IrNecConfig { channel: 1, ..Default::default() });
        assert_eq!(primary_channel(&nec), Some(1));
        assert!(decoder_label(&nec, &names).contains("IR NEC"));
        match remap_channels(&nec, &map).unwrap() {
            DecoderConfig::IrNec(c) => assert_eq!(c.channel, 3),
            other => panic!("unexpected {other:?}"),
        }

        let rc5 = DecoderConfig::IrRc5(IrRc5Config { channel: 0, ..Default::default() });
        assert_eq!(primary_channel(&rc5), Some(0));
        match remap_channels(&rc5, &map).unwrap() {
            DecoderConfig::IrRc5(c) => assert_eq!(c.channel, 2),
            other => panic!("unexpected {other:?}"),
        }

        let rc6 = DecoderConfig::IrRc6(IrRc6Config { channel: 2, ..Default::default() });
        assert_eq!(primary_channel(&rc6), Some(2));
        match remap_channels(&rc6, &map).unwrap() {
            DecoderConfig::IrRc6(c) => assert_eq!(c.channel, 4),
            other => panic!("unexpected {other:?}"),
        }

        let ps2 = DecoderConfig::Ps2(Ps2Config { clk: 0, data: 1, ..Default::default() });
        assert_eq!(primary_channel(&ps2), Some(0));
        match remap_channels(&ps2, &map).unwrap() {
            DecoderConfig::Ps2(c) => assert_eq!((c.clk, c.data), (2, 3)),
            other => panic!("unexpected {other:?}"),
        }

        let wiegand = DecoderConfig::Wiegand(WiegandConfig { d0: 3, d1: 4, ..Default::default() });
        assert_eq!(primary_channel(&wiegand), Some(3));
        match remap_channels(&wiegand, &map).unwrap() {
            DecoderConfig::Wiegand(c) => assert_eq!((c.d0, c.d1), (5, 6)),
            other => panic!("unexpected {other:?}"),
        }

        let s7 = DecoderConfig::SevenSegment(SevenSegmentConfig {
            a: 0, b: 1, c: 2, d: 3, e: 4, f: 5, g: 6, dp: Some(7), ..Default::default()
        });
        assert_eq!(primary_channel(&s7), Some(0));
        match remap_channels(&s7, &map).unwrap() {
            DecoderConfig::SevenSegment(c) => {
                assert_eq!((c.a, c.b, c.c, c.d, c.e, c.f, c.g, c.dp), (2, 3, 4, 5, 6, 7, 8, Some(9)));
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
