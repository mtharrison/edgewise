//! Simulation waveform import powered by `wellen` (FST, VCD, GHW).
//!
//! Provides fast header-only `$scope` hierarchy inspection for the Signal Picker,
//! lazy loading of only selected scalar pins and multi-bit vector buses,
//! 4-state (`0`, `1`, `X`, `Z`) preservation on both scalars and buses, and
//! radix formatting (`hex`, `dec`, `signed`, `bin`, `ascii`) with O(log N)
//! windowed queries for 60 fps canvas rendering.

use crate::capture::{unitsize_for_channels, Capture, MAX_CHANNELS};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use wellen::{
    FileFormat, Hierarchy, LoadOptions, ScopeRef, SignalRef, SignalValueRef, Timescale,
    TimescaleUnit, VarRef,
};

const MAX_SIM_SAMPLES: u128 = 25_000_000;
const MAX_BUS_TRACKS: usize = 64;
const SMALL_FILE_THRESHOLD: usize = 16;

/// Returns true if `path` has a simulation waveform extension (`.fst`, `.vcd`, `.ghw`).
pub fn is_sim_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map_or(false, |e| {
            e.eq_ignore_ascii_case("fst")
                || e.eq_ignore_ascii_case("vcd")
                || e.eq_ignore_ascii_case("ghw")
        })
}

/// Returns true if a file name string has a simulation waveform extension (`.fst`, `.vcd`, `.ghw`).
pub fn is_sim_filename(name: &str) -> bool {
    is_sim_file(Path::new(name))
}

fn format_name(fmt: FileFormat) -> &'static str {
    match fmt {
        FileFormat::Fst => "fst",
        FileFormat::Vcd => "vcd",
        FileFormat::Ghw => "ghw",
        FileFormat::Unknown => "unknown",
    }
}

fn format_timescale(ts: Option<Timescale>) -> Option<String> {
    let ts = ts?;
    let unit = match ts.unit {
        TimescaleUnit::ZeptoSeconds => "zs",
        TimescaleUnit::AttoSeconds => "as",
        TimescaleUnit::FemtoSeconds => "fs",
        TimescaleUnit::PicoSeconds => "ps",
        TimescaleUnit::NanoSeconds => "ns",
        TimescaleUnit::MicroSeconds => "µs",
        TimescaleUnit::MilliSeconds => "ms",
        TimescaleUnit::Seconds => "s",
        TimescaleUnit::Unknown => return None,
    };
    Some(format!("{} {unit}", ts.factor))
}

fn timescale_to_seconds(ts: Option<Timescale>) -> f64 {
    let Some(ts) = ts else { return 1e-9 }; // default 1 ns
    let exp = ts.unit.to_exponent().unwrap_or(-9) as i32;
    (ts.factor.max(1) as f64) * 10f64.powi(exp)
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimSignalInfo {
    pub var_index: usize,
    pub signal_ref: usize,
    pub name: String,
    pub full_name: String,
    pub scope: Vec<String>,
    pub width: u32,
    pub msb: Option<i64>,
    pub lsb: Option<i64>,
    pub var_type: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimScopeNode {
    pub name: String,
    pub full_name: String,
    pub scope_type: String,
    pub scopes: Vec<SimScopeNode>,
    pub signals: Vec<SimSignalInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimInspectResult {
    pub path: String,
    pub format: String,
    pub timescale: Option<String>,
    pub version: String,
    pub date: String,
    pub total_signals: usize,
    pub scalar_count: usize,
    pub bus_count: usize,
    pub root_scopes: Vec<SimScopeNode>,
    pub root_signals: Vec<SimSignalInfo>,
    /// True when the file should open the Signal Picker modal before loading.
    pub needs_picker: bool,
    /// Smart default `var_index` list pre-checked in the picker or loaded directly.
    pub default_selection: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FourState {
    X,
    Z,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateSpan {
    pub start: u64,
    pub end: u64,
    pub state: FourState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BusFormat {
    #[default]
    Hex,
    Dec,
    Signed,
    Bin,
    Ascii,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusTrackMeta {
    pub id: u32,
    pub name: String,
    pub full_name: String,
    pub scope: Vec<String>,
    pub width: u32,
    pub msb: Option<i64>,
    pub lsb: Option<i64>,
    pub transitions: usize,
    pub has_four_state: bool,
}

#[derive(Clone, Debug)]
pub struct BusTransition {
    pub start: u64,
    pub end: u64,
    /// Raw MSB-first bit string (`'0'`, `'1'`, `'x'`, `'z'`, ...), preserving full bit width.
    pub bits: String,
    pub has_x: bool,
    pub has_z: bool,
}

#[derive(Clone, Debug)]
pub struct BusTrack {
    pub meta: BusTrackMeta,
    pub transitions: Vec<BusTransition>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BusSpan {
    pub start: u64,
    pub end: u64,
    pub text: String,
    pub raw_bits: String,
    pub has_x: bool,
    pub has_z: bool,
    pub dense: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SimChannelMeta {
    pub index: usize,
    pub name: String,
    pub full_name: String,
    pub scope: Vec<String>,
    pub has_four_state: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SimulationMeta {
    pub path: String,
    pub format: String,
    pub timescale: Option<String>,
    pub selected_vars: Vec<usize>,
    pub channels: Vec<SimChannelMeta>,
    pub buses: Vec<BusTrackMeta>,
}

#[derive(Clone, Debug)]
pub struct SimulationData {
    pub path: String,
    pub format: String,
    pub timescale: Option<String>,
    pub selected_vars: Vec<usize>,
    pub channels: Vec<SimChannelMeta>,
    /// Per-scalar-channel sorted sparse 4-state (`X`/`Z`) intervals.
    pub scalar_states: Vec<Vec<StateSpan>>,
    /// Loaded multi-bit bus tracks.
    pub buses: Vec<BusTrack>,
}

pub struct LoadedSimulation {
    pub capture: Capture,
    pub channel_names: Vec<String>,
    pub sim_data: SimulationData,
}

impl SimulationData {
    pub fn meta(&self) -> SimulationMeta {
        SimulationMeta {
            path: self.path.clone(),
            format: self.format.clone(),
            timescale: self.timescale.clone(),
            selected_vars: self.selected_vars.clone(),
            channels: self.channels.clone(),
            buses: self.buses.iter().map(|b| b.meta.clone()).collect(),
        }
    }

    /// Query 4-state (`X`/`Z`) spans on a scalar channel in `[start, end)`, merging
    /// adjacent narrow spans of the same state so zoomed-out views render in O(pixels).
    pub fn query_scalar_states(
        &self,
        channel: usize,
        start: u64,
        end: u64,
        min_w: f64,
        limit: usize,
    ) -> Vec<StateSpan> {
        let Some(spans) = self.scalar_states.get(channel) else {
            return Vec::new();
        };
        if spans.is_empty() || start >= end || limit == 0 {
            return Vec::new();
        }
        let first = spans.partition_point(|s| s.end <= start);
        let mut out: Vec<StateSpan> = Vec::new();
        let min_gap = min_w.max(1.0) as u64;
        for &sp in &spans[first..] {
            if sp.start >= end {
                break;
            }
            if let Some(last) = out.last_mut() {
                if last.state == sp.state
                    && sp.start.saturating_sub(last.end) <= min_gap
                    && (last.end - last.start) as f64 <= min_w * 2.0
                {
                    last.end = last.end.max(sp.end);
                    continue;
                }
            }
            out.push(sp);
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    /// Query formatted multi-bit bus spans for `bus_id` inside `[start, end)`,
    /// coalescing transitions narrower than `min_w` samples into `dense` blocks.
    pub fn query_bus_spans(
        &self,
        bus_id: u32,
        start: u64,
        end: u64,
        min_w: f64,
        format: BusFormat,
        limit: usize,
    ) -> Vec<BusSpan> {
        let Some(track) = self.buses.iter().find(|b| b.meta.id == bus_id) else {
            return Vec::new();
        };
        if track.transitions.is_empty() || start >= end || limit == 0 {
            return Vec::new();
        }
        let rows = &track.transitions;
        let first = rows.partition_point(|t| t.end <= start);
        let width = track.meta.width;
        let mut out: Vec<BusSpan> = Vec::new();
        for t in &rows[first..] {
            if t.start >= end {
                break;
            }
            let narrow = (t.end.saturating_sub(t.start) as f64) < min_w;
            if narrow {
                if let Some(last) = out.last_mut() {
                    if last.dense && (t.start.saturating_sub(last.end) as f64) < min_w {
                        last.end = last.end.max(t.end);
                        last.has_x |= t.has_x;
                        last.has_z |= t.has_z;
                        continue;
                    }
                }
                out.push(BusSpan {
                    start: t.start,
                    end: t.end,
                    text: String::new(),
                    raw_bits: String::new(),
                    has_x: t.has_x,
                    has_z: t.has_z,
                    dense: true,
                });
            } else {
                out.push(BusSpan {
                    start: t.start,
                    end: t.end,
                    text: format_bus_value(&t.bits, width, format),
                    raw_bits: if t.bits.len() <= 128 { t.bits.clone() } else { String::new() },
                    has_x: t.has_x,
                    has_z: t.has_z,
                    dense: false,
                });
            }
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    /// Look up the exact bus transition at `sample` (for hover tooltip readouts).
    pub fn bus_value_at(&self, bus_id: u32, sample: u64, format: BusFormat) -> Option<BusSpan> {
        let track = self.buses.iter().find(|b| b.meta.id == bus_id)?;
        let idx = track.transitions.partition_point(|t| t.end <= sample);
        let t = track.transitions.get(idx)?;
        if sample < t.start || sample >= t.end {
            return None;
        }
        Some(BusSpan {
            start: t.start,
            end: t.end,
            text: format_bus_value(&t.bits, track.meta.width, format),
            raw_bits: t.bits.clone(),
            has_x: t.has_x,
            has_z: t.has_z,
            dense: false,
        })
    }
}

/// Format an MSB-first 4-state bit string according to `BusFormat`.
pub fn format_bus_value(bits: &str, width: u32, format: BusFormat) -> String {
    if bits.is_empty() {
        return String::new();
    }
    let norm: Vec<u8> = bits
        .bytes()
        .map(|b| match b {
            b'0' | b'l' | b'L' => b'0',
            b'1' | b'h' | b'H' => b'1',
            b'z' | b'Z' => b'Z',
            _ => b'X',
        })
        .collect();
    let has_x = norm.contains(&b'X');
    let has_z = norm.contains(&b'Z');

    match format {
        BusFormat::Bin => {
            let s: String = norm.iter().map(|&b| b as char).collect();
            format!("0b{s}")
        }
        BusFormat::Hex => format_hex_4state(&norm),
        BusFormat::Dec => {
            if has_x {
                return if norm.iter().all(|&b| b == b'X') { "X".into() } else { format_hex_4state(&norm) };
            }
            if has_z {
                return if norm.iter().all(|&b| b == b'Z') { "Z".into() } else { format_hex_4state(&norm) };
            }
            if norm.len() <= 128 {
                let mut acc = 0u128;
                for &b in &norm {
                    acc = (acc << 1) | u128::from(b == b'1');
                }
                acc.to_string()
            } else {
                format_hex_4state(&norm)
            }
        }
        BusFormat::Signed => {
            if has_x {
                return if norm.iter().all(|&b| b == b'X') { "X".into() } else { format_hex_4state(&norm) };
            }
            if has_z {
                return if norm.iter().all(|&b| b == b'Z') { "Z".into() } else { format_hex_4state(&norm) };
            }
            let w = (width as usize).max(norm.len());
            if w <= 128 {
                let mut acc = 0u128;
                for &b in &norm {
                    acc = (acc << 1) | u128::from(b == b'1');
                }
                let sign_bit = norm.first().copied() == Some(b'1');
                let signed = if sign_bit && w < 128 {
                    let ext = !0u128 << w;
                    (acc | ext) as i128
                } else {
                    acc as i128
                };
                signed.to_string()
            } else {
                format_hex_4state(&norm)
            }
        }
        BusFormat::Ascii => {
            // Pad on the left to a multiple of 8 bits.
            let pad = (8 - (norm.len() % 8)) % 8;
            let mut padded = Vec::with_capacity(norm.len() + pad);
            let pad_b = if norm.first() == Some(&b'X') {
                b'X'
            } else if norm.first() == Some(&b'Z') {
                b'Z'
            } else {
                b'0'
            };
            padded.resize(pad, pad_b);
            padded.extend_from_slice(&norm);
            let mut out = String::new();
            let mut all_printable = true;
            let mut printable_count = 0usize;
            for chunk in padded.chunks_exact(8) {
                if chunk.contains(&b'X') {
                    out.push('X');
                    all_printable = false;
                } else if chunk.contains(&b'Z') {
                    out.push('Z');
                    all_printable = false;
                } else {
                    let mut byte = 0u8;
                    for &b in chunk {
                        byte = (byte << 1) | u8::from(b == b'1');
                    }
                    if (0x20..=0x7E).contains(&byte) {
                        out.push(byte as char);
                        printable_count += 1;
                    } else if byte == b'\n' {
                        out.push_str("\\n");
                    } else if byte == b'\r' {
                        out.push_str("\\r");
                    } else if byte == b'\t' {
                        out.push_str("\\t");
                    } else if byte == 0 && padded.len() > 8 {
                        // Skip leading NULs in multi-byte ASCII strings unless whole word is NUL.
                    } else {
                        out.push_str(&format!("\\x{byte:02X}"));
                        all_printable = false;
                    }
                }
            }
            if out.is_empty() {
                "\\x00".into()
            } else if all_printable && printable_count > 0 {
                format!("\"{out}\"")
            } else {
                out
            }
        }
    }
}

fn format_hex_4state(norm: &[u8]) -> String {
    let rem = norm.len() % 4;
    let pad = if rem == 0 { 0 } else { 4 - rem };
    let pad_ch = match norm.first().copied() {
        Some(b'X') => b'X',
        Some(b'Z') => b'Z',
        _ => b'0',
    };
    let mut padded = Vec::with_capacity(norm.len() + pad);
    padded.resize(pad, pad_ch);
    padded.extend_from_slice(norm);
    let mut s = String::with_capacity(2 + padded.len() / 4);
    s.push_str("0x");
    for nib in padded.chunks_exact(4) {
        if nib.contains(&b'X') {
            s.push('X');
        } else if nib.contains(&b'Z') {
            s.push('Z');
        } else {
            let v = (u8::from(nib[0] == b'1') << 3)
                | (u8::from(nib[1] == b'1') << 2)
                | (u8::from(nib[2] == b'1') << 1)
                | u8::from(nib[3] == b'1');
            s.push(char::from(if v < 10 { b'0' + v } else { b'A' + (v - 10) }));
        }
    }
    s
}

fn var_to_info(h: &Hierarchy, vref: VarRef, scope_path: &[String]) -> Option<SimSignalInfo> {
    let v = &h[vref];
    if !v.is_bit_vector(h) {
        return None;
    }
    let width = v.length(h).unwrap_or(1).max(1);
    let idx = v.index();
    Some(SimSignalInfo {
        var_index: vref.index(),
        signal_ref: v.signal_ref().index(),
        name: v.name(h).to_string(),
        full_name: v.full_name(h),
        scope: scope_path.to_vec(),
        width,
        msb: idx.map(|i| i.msb()),
        lsb: idx.map(|i| i.lsb()),
        var_type: format!("{:?}", v.var_type()).to_ascii_lowercase(),
    })
}

fn collect_scope(
    h: &Hierarchy,
    sref: ScopeRef,
    parent_path: &[String],
    flat: &mut Vec<SimSignalInfo>,
    scope_count: &mut usize,
) -> SimScopeNode {
    *scope_count += 1;
    let sc = &h[sref];
    let name = sc.name(h).to_string();
    let mut path = parent_path.to_vec();
    if !name.is_empty() {
        path.push(name.clone());
    }
    let mut signals = Vec::new();
    for vref in sc.vars(h) {
        if let Some(info) = var_to_info(h, vref, &path) {
            flat.push(info.clone());
            signals.push(info);
        }
    }
    let mut scopes = Vec::new();
    for child in sc.scopes(h) {
        scopes.push(collect_scope(h, child, &path, flat, scope_count));
    }
    SimScopeNode {
        name,
        full_name: sc.full_name(h),
        scope_type: format!("{:?}", sc.scope_type()).to_ascii_lowercase(),
        scopes,
        signals,
    }
}

fn collect_hierarchy(h: &Hierarchy) -> (Vec<SimScopeNode>, Vec<SimSignalInfo>, Vec<SimSignalInfo>, usize) {
    let mut flat = Vec::new();
    let mut root_signals = Vec::new();
    let mut root_scopes = Vec::new();
    let mut scope_count = 0usize;

    for vref in h.vars() {
        if let Some(info) = var_to_info(h, vref, &[]) {
            flat.push(info.clone());
            root_signals.push(info);
        }
    }
    for sref in h.scopes() {
        root_scopes.push(collect_scope(h, sref, &[], &mut flat, &mut scope_count));
    }
    (root_scopes, root_signals, flat, scope_count)
}

fn smart_defaults(flat: &[SimSignalInfo], needs_picker: bool) -> Vec<usize> {
    if !needs_picker {
        // Small or flat <=64ch file: include all signals in original order (within caps).
        let mut scalars = 0usize;
        let mut buses = 0usize;
        let mut out = Vec::new();
        for s in flat {
            if s.width == 1 {
                if scalars < MAX_CHANNELS {
                    scalars += 1;
                    out.push(s.var_index);
                }
            } else if buses < MAX_BUS_TRACKS {
                buses += 1;
                out.push(s.var_index);
            }
        }
        return out;
    }

    // Large hierarchical simulation: prioritize shallowest scopes, deduplicating alias SignalRefs,
    // up to 12 scalar pins + 4 buses (16 total smart defaults).
    let mut ordered: Vec<&SimSignalInfo> = flat.iter().collect();
    ordered.sort_by_key(|s| (s.scope.len(), s.var_index));
    let mut seen_refs = HashSet::new();
    let mut scalars = Vec::new();
    let mut buses = Vec::new();
    for s in ordered {
        if !seen_refs.insert(s.signal_ref) {
            continue;
        }
        if s.width == 1 && scalars.len() < 12 {
            scalars.push(s.var_index);
        } else if s.width > 1 && buses.len() < 4 {
            buses.push(s.var_index);
        }
        if scalars.len() >= 12 && buses.len() >= 4 {
            break;
        }
    }
    let mut out = scalars;
    out.extend(buses);
    out
}

/// Runs `read` on a file `wellen` may not be able to handle. `wellen` panics on input it doesn't
/// expect, such as a value wider than its signal, and a panic that reaches the Node binding
/// closes the app, so report it as an error instead.
fn read_guarded<T>(path: &Path, read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let e = |reason: &str| format!("Opening {}: {reason}", path.display());
    crate::fst_check::check(path).map_err(|x| e(&x))?;
    // Safe to resume after a panic: `read` only touches values it creates itself.
    catch_unwind(AssertUnwindSafe(read))
        .unwrap_or_else(|_| Err(e("the file is damaged or contains something Edgewise can't read")))
}

fn read_bytes_guarded<T>(
    bytes: &[u8],
    label: &str,
    read: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let e = |reason: &str| format!("Opening {label}: {reason}");
    crate::fst_check::check_bytes(bytes).map_err(|x| e(&x))?;
    catch_unwind(AssertUnwindSafe(read))
        .unwrap_or_else(|_| Err(e("the file is damaged or contains something Edgewise can't read")))
}

/// Fast header-only inspection of a `.fst`, `.vcd`, or `.ghw` file, returning its
/// `$scope` hierarchy tree and smart default signal selection.
pub fn inspect_sim_file(path: &Path) -> Result<SimInspectResult, String> {
    read_guarded(path, || {
        let label = path.display().to_string();
        let opts = LoadOptions {
            multi_thread: true,
            remove_scopes_with_empty_name: false,
        };
        let header = wellen::viewers::read_header_from_file(path, &opts)
            .map_err(|x| format!("Opening {label}: {x}"))?;
        build_inspect_result(&label, header.file_format, &header.hierarchy)
    })
}

/// Fast header-only inspection of a `.fst`, `.vcd`, or `.ghw` buffer in memory.
pub fn inspect_sim_bytes(bytes: &[u8], label: &str) -> Result<SimInspectResult, String> {
    read_bytes_guarded(bytes, label, || {
        let opts = LoadOptions {
            multi_thread: false,
            remove_scopes_with_empty_name: false,
        };
        let header = wellen::viewers::read_header(std::io::Cursor::new(bytes.to_vec()), &opts)
            .map_err(|x| format!("Opening {label}: {x}"))?;
        build_inspect_result(label, header.file_format, &header.hierarchy)
    })
}

fn build_inspect_result(
    label: &str,
    file_format: FileFormat,
    h: &Hierarchy,
) -> Result<SimInspectResult, String> {
    let (root_scopes, root_signals, flat, scope_count) = collect_hierarchy(h);
    if flat.is_empty() {
        return Err(format!("Opening {label}: no $var signal definitions found"));
    }
    let scalar_count = flat.iter().filter(|s| s.width == 1).count();
    let bus_count = flat.len() - scalar_count;
    let total_signals = flat.len();
    let needs_picker =
        total_signals > MAX_CHANNELS || (scope_count > 1 && total_signals > SMALL_FILE_THRESHOLD);
    let default_selection = smart_defaults(&flat, needs_picker);

    Ok(SimInspectResult {
        path: label.to_string(),
        format: format_name(file_format).to_string(),
        timescale: format_timescale(h.timescale()),
        version: h.version().trim().to_string(),
        date: h.date().trim().to_string(),
        total_signals,
        scalar_count,
        bus_count,
        root_scopes,
        root_signals,
        needs_picker,
        default_selection,
    })
}

/// Assign clean display names to selected signals: uses the short leaf name when
/// unique among siblings, disambiguating collisions with the shortest scope suffix.
fn assign_display_names(infos: &[SimSignalInfo]) -> Vec<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for info in infos {
        *counts.entry(info.name.as_str()).or_insert(0) += 1;
    }
    infos
        .iter()
        .map(|info| {
            if counts.get(info.name.as_str()).copied().unwrap_or(0) <= 1 || info.scope.is_empty() {
                info.name.clone()
            } else {
                // Include minimal scope prefix to disambiguate (e.g. `spi0.sck`).
                for depth in 1..=info.scope.len() {
                    let prefix = info.scope[info.scope.len() - depth..].join(".");
                    let cand = format!("{prefix}.{}", info.name);
                    let dup = infos.iter().any(|other| {
                        other.var_index != info.var_index
                            && other.name == info.name
                            && other.scope.len() >= depth
                            && other.scope[other.scope.len() - depth..].join(".") == prefix
                    });
                    if !dup {
                        return cand;
                    }
                }
                info.full_name.clone()
            }
        })
        .collect()
}

fn classify_scalar_char(c: char) -> (bool, Option<FourState>) {
    match c {
        '1' | 'h' | 'H' => (true, None),
        '0' | 'l' | 'L' => (false, None),
        'z' | 'Z' => (false, Some(FourState::Z)),
        _ => (false, Some(FourState::X)), // x, X, u, U, w, W, -
    }
}

/// Load a `.fst`, `.vcd`, or `.ghw` simulation trace via `wellen`, lazily reading
/// only `selected_vars` (or smart defaults when `None`).
pub fn load_sim_file(path: &Path, selected_vars: Option<&[usize]>) -> Result<LoadedSimulation, String> {
    read_guarded(path, || {
        let label = path.display().to_string();
        let opts = LoadOptions {
            multi_thread: true,
            remove_scopes_with_empty_name: false,
        };
        let mut wf = wellen::simple::read_with_options(path, &opts)
            .map_err(|x| format!("Opening {label}: {x}"))?;
        load_from_waveform(&mut wf, &label, selected_vars, true)
    })
}

/// Load a `.fst`, `.vcd`, or `.ghw` simulation trace from raw bytes in memory
/// (single-threaded for WebAssembly compatibility).
pub fn load_sim_bytes(
    bytes: &[u8],
    label: &str,
    selected_vars: Option<&[usize]>,
) -> Result<LoadedSimulation, String> {
    read_bytes_guarded(bytes, label, || {
        let opts = LoadOptions {
            multi_thread: false,
            remove_scopes_with_empty_name: false,
        };
        let header = wellen::viewers::read_header(std::io::Cursor::new(bytes.to_vec()), &opts)
            .map_err(|x| format!("Opening {label}: {x}"))?;
        let body = wellen::viewers::read_body(header.body, &header.hierarchy, None)
            .map_err(|x| format!("Opening {label}: {x}"))?;
        load_from_parts(
            header.hierarchy,
            body.source,
            body.time_table,
            label,
            selected_vars,
            false,
        )
    })
}

fn load_from_waveform(
    wf: &mut wellen::simple::Waveform,
    label: &str,
    selected_vars: Option<&[usize]>,
    multi_thread: bool,
) -> Result<LoadedSimulation, String> {
    let (fmt, ts_opt, ts_str, chosen_scalars, chosen_buses) =
        select_sim_signals(wf.hierarchy(), label, selected_vars)?;
    let sig_refs = collect_sig_refs(&chosen_scalars, &chosen_buses);
    if multi_thread {
        wf.load_signals_multi_threaded(&sig_refs);
    } else {
        wf.load_signals(&sig_refs);
    }
    let tt = wf.time_table();
    let get_sig = |sr: SignalRef| wf.get_signal(sr);
    build_loaded_sim(label, fmt, ts_opt, ts_str, chosen_scalars, chosen_buses, tt, get_sig)
}

fn load_from_parts(
    h: Hierarchy,
    mut source: wellen::SignalSource,
    tt: wellen::TimeTable,
    label: &str,
    selected_vars: Option<&[usize]>,
    multi_thread: bool,
) -> Result<LoadedSimulation, String> {
    let (fmt, ts_opt, ts_str, chosen_scalars, chosen_buses) =
        select_sim_signals(&h, label, selected_vars)?;
    let sig_refs = collect_sig_refs(&chosen_scalars, &chosen_buses);
    let loaded = source.load_signals(&sig_refs, &h, multi_thread);
    let sig_map: HashMap<SignalRef, wellen::Signal> = sig_refs.into_iter().zip(loaded).collect();
    let get_sig = |sr: SignalRef| sig_map.get(&sr);
    build_loaded_sim(label, fmt, ts_opt, ts_str, chosen_scalars, chosen_buses, &tt, get_sig)
}

fn select_sim_signals(
    h: &Hierarchy,
    label: &str,
    selected_vars: Option<&[usize]>,
) -> Result<(String, Option<Timescale>, Option<String>, Vec<SimSignalInfo>, Vec<SimSignalInfo>), String> {
    let (_, _, flat, scope_count) = collect_hierarchy(h);
    if flat.is_empty() {
        return Err(format!("Opening {label}: no $var signal definitions found"));
    }
    let by_var: HashMap<usize, SimSignalInfo> =
        flat.iter().cloned().map(|s| (s.var_index, s)).collect();
    let wanted: Vec<usize> = match selected_vars {
        Some(v) if !v.is_empty() => v.to_vec(),
        _ => {
            let needs_picker = flat.len() > MAX_CHANNELS
                || (scope_count > 1 && flat.len() > SMALL_FILE_THRESHOLD);
            smart_defaults(&flat, needs_picker)
        }
    };
    let mut scalars = Vec::new();
    let mut buses = Vec::new();
    for idx in wanted {
        if let Some(info) = by_var.get(&idx) {
            if info.width == 1 {
                if scalars.len() < MAX_CHANNELS {
                    scalars.push(info.clone());
                }
            } else if buses.len() < MAX_BUS_TRACKS {
                buses.push(info.clone());
            }
        }
    }
    if scalars.is_empty() && buses.is_empty() {
        return Err(format!("Opening {label}: no matching signals selected"));
    }
    Ok((
        format_name(h.file_format()).to_string(),
        h.timescale(),
        format_timescale(h.timescale()),
        scalars,
        buses,
    ))
}

fn collect_sig_refs(chosen_scalars: &[SimSignalInfo], chosen_buses: &[SimSignalInfo]) -> Vec<SignalRef> {
    let mut sig_refs: Vec<SignalRef> = Vec::new();
    let mut seen_sr = HashSet::new();
    for info in chosen_scalars.iter().chain(chosen_buses.iter()) {
        if seen_sr.insert(info.signal_ref) {
            if let Some(sr) = SignalRef::from_index(info.signal_ref) {
                sig_refs.push(sr);
            }
        }
    }
    sig_refs
}

#[allow(clippy::too_many_arguments)]
fn build_loaded_sim<'a>(
    label: &str,
    fmt: String,
    ts_opt: Option<Timescale>,
    ts_str: Option<String>,
    chosen_scalars: Vec<SimSignalInfo>,
    chosen_buses: Vec<SimSignalInfo>,
    tt: &[wellen::Time],
    get_signal: impl Fn(SignalRef) -> Option<&'a wellen::Signal>,
) -> Result<LoadedSimulation, String> {
    if tt.is_empty() {
        return Err(format!("Opening {label}: no timestamps found in simulation"));
    }
    let t0 = tt[0] as u128;
    let t_end = *tt.last().unwrap() as u128;
    let span_ticks = t_end.saturating_sub(t0).max(1);

    // Derive coarsest lossless tick step (GCD of non-zero timestamp deltas), capped at MAX_SIM_SAMPLES.
    let mut step = 0u128;
    for w in tt.windows(2) {
        let d = (w[1] as u128).saturating_sub(w[0] as u128);
        if d > 0 {
            step = if step == 0 { d } else { gcd_u128(step, d) };
        }
    }
    if step == 0 {
        step = 1;
    }
    // If the lossless GCD grid is very coarse (e.g. a clean UART/SPI testbench whose edges
    // all land on exact bit boundaries, yielding only 1 sample/bit), refine `step` by exact
    // integer divisors (staying within the file's native timescale and a modest sample budget)
    // so protocol decoders, auto-detect, and cross-capture diff have clean sub-bit resolution.
    let min_step = ((span_ticks + MAX_SIM_SAMPLES - 1) / MAX_SIM_SAMPLES).max(1);
    let refine_budget: u128 = 16_384;
    let initial_step = step;
    while step > min_step && (initial_step / step) < 16 {
        let mut refined = false;
        for div in [10u128, 5, 4, 2] {
            if step % div == 0 {
                let cand = step / div;
                if cand >= min_step && span_ticks / cand <= refine_budget {
                    step = cand;
                    refined = true;
                    break;
                }
            }
        }
        if !refined {
            break;
        }
    }
    if span_ticks / step > MAX_SIM_SAMPLES {
        step = min_step;
    }

    let sample_s = step as f64 * timescale_to_seconds(ts_opt);
    let samplerate = (1.0 / sample_s).round().clamp(1.0, 10_000_000_000.0) as u64;
    let total_samples = ((span_ticks / step) as u64).max(1);

    let scalar_names = assign_display_names(&chosen_scalars);
    let bus_names = assign_display_names(&chosen_buses);

    // 1. Build Capture + sparse 4-state spans for scalar pins.
    let n_scalars = chosen_scalars.len();
    let cap = Capture::new(samplerate, n_scalars);
    let unit = unitsize_for_channels(n_scalars);

    // Collect (sample_idx, channel_idx, high, four_state) events across all chosen scalars.
    let mut scalar_events: Vec<(u64, usize, bool, Option<FourState>)> = Vec::new();
    for (ch, info) in chosen_scalars.iter().enumerate() {
        let Some(sr) = SignalRef::from_index(info.signal_ref) else { continue };
        let Some(sig) = get_signal(sr) else { continue };
        for (tt_idx, val_ref) in sig.iter_changes() {
            let tick = tt[tt_idx as usize] as u128;
            let sample = ((tick.saturating_sub(t0)) / step) as u64;
            let bit_ch = match val_ref {
                SignalValueRef::BitVec(bv) => {
                    if bv.width() > 0 {
                        bv.get_bit(0).as_ascii()
                    } else {
                        '0'
                    }
                }
                _ => '0',
            };
            let (hi, st4) = classify_scalar_char(bit_ch);
            scalar_events.push((sample, ch, hi, st4));
        }
    }
    // Stable sort by sample index preserves per-channel order within the same sample.
    scalar_events.sort_by_key(|ev| ev.0);

    let mut scalar_states: Vec<Vec<StateSpan>> = vec![Vec::new(); n_scalars];
    let mut cur_4state: Vec<Option<FourState>> = vec![None; n_scalars];
    let mut state_start: Vec<u64> = vec![0; n_scalars];

    let mut buf = Vec::with_capacity(65_536 * unit);
    let push_run = |cap: &Capture, buf: &mut Vec<u8>, count: u64, v: u64, unit: usize| {
        let mut rem = count;
        while rem > 0 {
            let chunk = rem.min(65_536) as usize;
            buf.clear();
            match unit {
                1 => buf.resize(chunk, v as u8),
                2 => {
                    let bytes = (v as u16).to_le_bytes();
                    for _ in 0..chunk {
                        buf.extend_from_slice(&bytes);
                    }
                }
                4 => {
                    let bytes = (v as u32).to_le_bytes();
                    for _ in 0..chunk {
                        buf.extend_from_slice(&bytes);
                    }
                }
                _ => {
                    let bytes = v.to_le_bytes();
                    for _ in 0..chunk {
                        buf.extend_from_slice(&bytes);
                    }
                }
            }
            cap.append(buf);
            rem -= chunk as u64;
        }
    };

    let mut cur_s = 0u64;
    let mut cur_word = 0u64;
    let mut i = 0usize;
    while i < scalar_events.len() {
        let sample = scalar_events[i].0.min(total_samples);
        if sample > cur_s {
            push_run(&cap, &mut buf, sample - cur_s, cur_word, unit);
            cur_s = sample;
        }
        // Apply all events at this exact sample index.
        while i < scalar_events.len() && scalar_events[i].0.min(total_samples) == sample {
            let (_, ch, hi, st4) = scalar_events[i];
            if hi {
                cur_word |= 1u64 << ch;
            } else {
                cur_word &= !(1u64 << ch);
            }
            if cur_4state[ch] != st4 {
                if let Some(prev_st) = cur_4state[ch] {
                    if sample > state_start[ch] {
                        scalar_states[ch].push(StateSpan {
                            start: state_start[ch],
                            end: sample,
                            state: prev_st,
                        });
                    }
                }
                cur_4state[ch] = st4;
                state_start[ch] = sample;
            }
            i += 1;
        }
    }
    if cur_s < total_samples {
        push_run(&cap, &mut buf, total_samples - cur_s, cur_word, unit);
    }
    for ch in 0..n_scalars {
        if let Some(st) = cur_4state[ch] {
            if total_samples > state_start[ch] {
                scalar_states[ch].push(StateSpan {
                    start: state_start[ch],
                    end: total_samples,
                    state: st,
                });
            }
        }
    }

    let channel_metas: Vec<SimChannelMeta> = chosen_scalars
        .iter()
        .enumerate()
        .map(|(idx, info)| SimChannelMeta {
            index: idx,
            name: scalar_names[idx].clone(),
            full_name: info.full_name.clone(),
            scope: info.scope.clone(),
            has_four_state: !scalar_states[idx].is_empty(),
        })
        .collect();

    // 2. Build multi-bit BusTracks.
    let mut bus_tracks = Vec::with_capacity(chosen_buses.len());
    for (bi, info) in chosen_buses.iter().enumerate() {
        let Some(sr) = SignalRef::from_index(info.signal_ref) else { continue };
        let Some(sig) = get_signal(sr) else { continue };
        let mut raw_changes: Vec<(u64, String)> = Vec::new();
        for (tt_idx, val_ref) in sig.iter_changes() {
            let tick = tt[tt_idx as usize] as u128;
            let sample = ((tick.saturating_sub(t0)) / step) as u64;
            if sample >= total_samples {
                continue;
            }
            let bits = match val_ref {
                SignalValueRef::BitVec(bv) => bv.bit_string(),
                SignalValueRef::String(s) => s.to_string(),
                SignalValueRef::Real(r) => format!("{r}"),
                SignalValueRef::Event => "1".to_string(),
            };
            if let Some(last) = raw_changes.last_mut() {
                if last.0 == sample {
                    last.1 = bits;
                    continue;
                }
                if last.1 == bits {
                    continue;
                }
            }
            raw_changes.push((sample, bits));
        }

        let mut transitions = Vec::with_capacity(raw_changes.len());
        let mut has_four_state = false;
        for j in 0..raw_changes.len() {
            let start = raw_changes[j].0;
            let end = raw_changes.get(j + 1).map_or(total_samples, |n| n.0).max(start + 1).min(total_samples);
            let bits = raw_changes[j].1.clone();
            let has_x = bits.bytes().any(|b| matches!(b, b'x' | b'X' | b'u' | b'U' | b'w' | b'W' | b'-'));
            let has_z = bits.bytes().any(|b| matches!(b, b'z' | b'Z'));
            has_four_state |= has_x || has_z;
            transitions.push(BusTransition {
                start,
                end,
                bits,
                has_x,
                has_z,
            });
        }

        bus_tracks.push(BusTrack {
            meta: BusTrackMeta {
                id: (bi + 1) as u32,
                name: bus_names[bi].clone(),
                full_name: info.full_name.clone(),
                scope: info.scope.clone(),
                width: info.width,
                msb: info.msb,
                lsb: info.lsb,
                transitions: transitions.len(),
                has_four_state,
            },
            transitions,
        });
    }

    let mut selected_vars_loaded = Vec::with_capacity(chosen_scalars.len() + chosen_buses.len());
    for info in chosen_scalars.iter().chain(chosen_buses.iter()) {
        selected_vars_loaded.push(info.var_index);
    }

    let sim_data = SimulationData {
        path: label.to_string(),
        format: fmt,
        timescale: ts_str,
        selected_vars: selected_vars_loaded,
        channels: channel_metas,
        scalar_states,
        buses: bus_tracks,
    };

    Ok(LoadedSimulation {
        capture: cap,
        channel_names: scalar_names,
        sim_data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::uart::{self, UartConfig};
    use crate::decoders::Format;
    use crate::diff::{self, DiffAnchor, ReferenceCapture};
    use fst_writer::{FstFileType, FstInfo, FstScopeType, FstSignalType, FstVarDirection, FstVarType};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn write_test_fst(path: &Path) {
        let info = FstInfo {
            start_time: 0,
            timescale_exponent: -9, // 1 ns
            version: "Edgewise FST Test".to_string(),
            date: "2026-01-01".to_string(),
            file_type: FstFileType::Verilog,
        };
        let mut hdr = fst_writer::open_fst(path, &info).unwrap();
        hdr.scope("tb", "tb", FstScopeType::Module).unwrap();
        let clk = hdr.var("clk", FstSignalType::bit_vec(1), FstVarType::Wire, FstVarDirection::Implicit, None).unwrap();
        hdr.scope("dut", "dut", FstScopeType::Module).unwrap();
        let tx = hdr.var("TX", FstSignalType::bit_vec(1), FstVarType::Wire, FstVarDirection::Output, None).unwrap();
        let tri = hdr.var("tri_io", FstSignalType::bit_vec(1), FstVarType::Wire, FstVarDirection::InOut, None).unwrap();
        let addr = hdr.var("addr", FstSignalType::bit_vec(16), FstVarType::Reg, FstVarDirection::Implicit, None).unwrap();
        let data = hdr.var("data", FstSignalType::bit_vec(8), FstVarType::Wire, FstVarDirection::Implicit, None).unwrap();
        hdr.up_scope().unwrap();
        hdr.up_scope().unwrap();

        let mut body = hdr.finish().unwrap();
        // 1 MHz time steps (every 1000 ns)
        body.time_change(0).unwrap();
        body.signal_change(clk, b"0").unwrap();
        body.signal_change(tx, b"1").unwrap();
        body.signal_change(tri, b"x").unwrap();
        body.signal_change(addr, b"xxxxxxxxxxxxxxxx").unwrap();
        body.signal_change(data, b"zzzzzzzz").unwrap();

        body.time_change(10_000).unwrap(); // sample 10
        body.signal_change(clk, b"1").unwrap();
        body.signal_change(tri, b"z").unwrap();
        body.signal_change(addr, b"1101111010101101").unwrap(); // 0xDEAD
        body.signal_change(data, b"01001000").unwrap(); // 'H' = 0x48 = 72

        body.time_change(20_000).unwrap(); // sample 20
        body.signal_change(clk, b"0").unwrap();
        body.signal_change(tri, b"1").unwrap();
        body.signal_change(addr, b"1011111011101111").unwrap(); // 0xBEEF
        body.signal_change(data, b"11111110").unwrap(); // 0xFE = -2 signed

        // Emit a valid 100 kbaud UART byte 'A' (0x41 = 0b01000001, LSB first) on TX starting at t=30_000 ns (10 us / bit = 10_000 ns / bit)
        let bits = [0u8, 1, 0, 0, 0, 0, 0, 1, 0, 1]; // start(0), 0x41 LSB..MSB, stop(1)
        for (k, &b) in bits.iter().enumerate() {
            body.time_change(30_000 + (k as u64) * 10_000).unwrap();
            body.signal_change(tx, if b == 1 { b"1" } else { b"0" }).unwrap();
        }
        body.time_change(150_000).unwrap();
        body.finish().unwrap();
    }

    #[test]
    fn loads_fst_with_hierarchy_buses_and_4state_xz() {
        let path = std::env::temp_dir().join("edgewise-wellen-test.fst");
        write_test_fst(&path);

        let inspect = inspect_sim_file(&path).unwrap();
        assert_eq!(inspect.format, "fst");
        assert_eq!(inspect.timescale.as_deref(), Some("1 ns"));
        assert_eq!(inspect.total_signals, 5);
        assert_eq!(inspect.scalar_count, 3);
        assert_eq!(inspect.bus_count, 2);
        assert!(!inspect.needs_picker);
        assert_eq!(inspect.root_scopes.len(), 1);
        assert_eq!(inspect.root_scopes[0].name, "tb");
        assert_eq!(inspect.root_scopes[0].scopes[0].name, "dut");

        let loaded = load_sim_file(&path, None).unwrap();
        let snap = loaded.capture.snapshot();
        assert_eq!(snap.meta.channels, 3);
        assert_eq!(loaded.channel_names, vec!["clk", "TX", "tri_io"]);
        assert_eq!(loaded.sim_data.buses.len(), 2);

        // Verify 4-state X and Z preservation on scalar `tri_io` (ch 2).
        assert!(loaded.sim_data.channels[2].has_four_state);
        let spans = loaded.sim_data.query_scalar_states(2, 0, snap.len, 1.0, 100);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].state, FourState::X);
        assert_eq!(spans[1].state, FourState::Z);
        assert_eq!(spans[0].start, 0);
        assert_eq!(spans[0].end, spans[1].start);
        assert!(spans[1].end > spans[1].start);

        // Verify multi-bit bus formatting across all 5 radices (hex/dec/signed/bin/ascii).
        let addr_id = loaded.sim_data.buses[0].meta.id;
        let data_id = loaded.sim_data.buses[1].meta.id;
        let addr_hex = loaded.sim_data.query_bus_spans(addr_id, 0, snap.len, 0.0, BusFormat::Hex, 100);
        assert_eq!(addr_hex.len(), 3);
        assert!(addr_hex[0].has_x);
        assert_eq!(addr_hex[0].text, "0xXXXX");
        assert_eq!(addr_hex[1].text, "0xDEAD");
        assert_eq!(addr_hex[2].text, "0xBEEF");

        let data_ascii = loaded.sim_data.query_bus_spans(data_id, 0, snap.len, 0.0, BusFormat::Ascii, 100);
        assert!(data_ascii[0].has_z);
        assert_eq!(data_ascii[1].text, "\"H\"");
        let data_dec = loaded.sim_data.query_bus_spans(data_id, 0, snap.len, 0.0, BusFormat::Dec, 100);
        assert_eq!(data_dec[1].text, "72");
        assert_eq!(data_dec[2].text, "254");
        let data_signed = loaded.sim_data.query_bus_spans(data_id, 0, snap.len, 0.0, BusFormat::Signed, 100);
        assert_eq!(data_signed[2].text, "-2");
        let data_bin = loaded.sim_data.query_bus_spans(data_id, 0, snap.len, 0.0, BusFormat::Bin, 100);
        assert_eq!(data_bin[1].text, "0b01001000");

        // Verify scalar simulation pin TX works seamlessly with Edgewise's UART decoder!
        let cfg = UartConfig {
            channel: 1,
            baud: 100_000.0,
            format: Format::Ascii,
            ..Default::default()
        };
        let mut decoded = Vec::new();
        uart::decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| {
            if a.row == 0 {
                decoded.push(a.text);
            }
        });
        assert_eq!(decoded, vec!["A"]);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn loads_vcd_with_4state_xz_and_picker_trigger_for_wide_hierarchy() {
        let path = std::env::temp_dir().join("edgewise-wellen-wide.vcd");
        let mut vcd = String::from("$timescale 1 ns $end\n$scope module top $end\n");
        vcd.push_str("$scope module u_ctrl $end\n");
        for i in 0..10 {
            let id = (b'!' + i as u8) as char;
            vcd.push_str(&format!("$var wire 1 {id} ctrl_{i} $end\n"));
        }
        vcd.push_str("$upscope $end\n$scope module u_bus $end\n");
        for i in 10..20 {
            let id = (b'!' + i as u8) as char;
            vcd.push_str(&format!("$var wire 8 {id} bus_{i} $end\n"));
        }
        vcd.push_str("$upscope $end\n$upscope $end\n$enddefinitions $end\n#0\n");
        for i in 0..10 {
            let id = (b'!' + i as u8) as char;
            vcd.push_str(&format!("{}{id}\n", if i == 0 { 'x' } else if i == 1 { 'z' } else { '0' }));
        }
        for i in 10..20 {
            let id = (b'!' + i as u8) as char;
            vcd.push_str(&format!("bxxxx1010 {id}\n"));
        }
        vcd.push_str("#100\n1!\n0\"\nb10100101 +\n#200\n");
        std::fs::write(&path, &vcd).unwrap();

        let inspect = inspect_sim_file(&path).unwrap();
        assert_eq!(inspect.format, "vcd");
        assert_eq!(inspect.total_signals, 20);
        assert!(inspect.needs_picker, "multi-scope 20-signal VCD should trigger picker");
        assert_eq!(inspect.default_selection.len(), 14); // 10 scalars + 4 default buses

        // Select just ctrl_0 (X->1), ctrl_1 (Z->0), and bus_10 (bxxxx1010 -> b10100101).
        let pick = vec![
            inspect.root_scopes[0].scopes[0].signals[0].var_index,
            inspect.root_scopes[0].scopes[0].signals[1].var_index,
            inspect.root_scopes[0].scopes[1].signals[0].var_index,
        ];
        let loaded = load_sim_file(&path, Some(&pick)).unwrap();
        assert_eq!(loaded.channel_names, vec!["ctrl_0", "ctrl_1"]);
        assert_eq!(loaded.sim_data.buses.len(), 1);

        let snap = loaded.capture.snapshot();
        assert_eq!(loaded.sim_data.query_scalar_states(0, 0, snap.len, 0.0, 10)[0].state, FourState::X);
        assert_eq!(loaded.sim_data.query_scalar_states(1, 0, snap.len, 0.0, 10)[0].state, FourState::Z);

        let bus_id = loaded.sim_data.buses[0].meta.id;
        let spans = loaded.sim_data.query_bus_spans(bus_id, 0, snap.len, 0.0, BusFormat::Hex, 10);
        assert_eq!(spans[0].text, "0xXA");
        assert!(spans[0].has_x);
        assert_eq!(spans[1].text, "0xA5");
        assert!(!spans[1].has_x);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn malformed_vcd_is_an_error_not_a_panic() {
        // Each of these makes `wellen` panic.
        let cases = [
            ("value wider than its signal", "$var wire 4 ! d $end", "b1010101010101010 !"),
            ("integer value given in decimal", "$var integer 32 ! d $end", "b42 !"),
            ("real value for a bit vector", "$var wire 8 ! d $end", "r1.5 !"),
            ("value for an undeclared signal", "$var wire 8 ! d $end", "b1010 ~~~"),
        ];
        for (i, (what, var, change)) in cases.iter().enumerate() {
            let path = std::env::temp_dir().join(format!("edgewise-malformed-{i}.vcd"));
            let vcd = format!(
                "$timescale 1 ns $end\n$scope module top $end\n{var}\n$upscope $end\n\
                 $enddefinitions $end\n#0\n{change}\n#100\n{change}\n"
            );
            std::fs::write(&path, vcd).unwrap();
            let err = load_sim_file(&path, None).err().unwrap_or_else(|| panic!("{what}: loaded"));
            assert!(err.starts_with(&format!("Opening {}: ", path.display())), "{what}: {err}");
            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn fst_with_impossible_sizes_is_rejected_before_reading() {
        let path = std::env::temp_dir().join("edgewise-fst-sizes.fst");
        write_test_fst(&path);
        let good = std::fs::read(&path).unwrap();

        // Offsets of each section's kind byte, by kind.
        let mut sections = HashMap::new();
        let mut at = 0;
        while at < good.len() {
            sections.insert(good[at], at);
            at += 1 + u64::from_be_bytes(good[at + 1..at + 9].try_into().unwrap()) as usize;
        }
        let end = |kind: u8| {
            let at = sections[&kind];
            at + 1 + u64::from_be_bytes(good[at + 1..at + 9].try_into().unwrap()) as usize
        };
        let (geometry, hierarchy, changes) = (3, 6, 8);
        let sizes = [
            ("geometry section", sections[&geometry] + 1),
            ("geometry data", sections[&geometry] + 9),
            ("signal count", sections[&geometry] + 17),
            ("hierarchy data", sections[&hierarchy] + 9),
            ("time table data", end(changes) - 24),
            ("compressed time table", end(changes) - 16),
            ("time count", end(changes) - 8),
        ];
        for (what, at) in sizes {
            let mut bad = good.clone();
            // 2^56 bytes: allocating it aborts the process, so a miss here kills the test run.
            bad[at] = 1;
            std::fs::write(&path, bad).unwrap();
            for err in [inspect_sim_file(&path).err(), load_sim_file(&path, None).err()] {
                let err = err.unwrap_or_else(|| panic!("{what}: loaded"));
                assert!(err.ends_with("the file is damaged or incomplete"), "{what}: {err}");
            }
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn damaged_fst_never_panics() {
        let path = std::env::temp_dir().join("edgewise-fst-damaged.fst");
        write_test_fst(&path);
        let good = std::fs::read(&path).unwrap();
        for at in 0..good.len() {
            for byte in [0x00, 0x7f, 0xff] {
                let mut bad = good.clone();
                bad[at] = byte;
                std::fs::write(&path, bad).unwrap();
                let _ = load_sim_file(&path, None);
            }
            std::fs::write(&path, &good[..at]).unwrap();
            assert!(load_sim_file(&path, None).is_err(), "loaded with only {at} bytes");
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sim_vs_hardware_diff_aligns_fst_reference_against_hardware_capture() {
        // Golden Reference: FST simulation at 10 MHz (100 ns steps) with TX and CLK pins under tb.dut.
        let fst_path = std::env::temp_dir().join("edgewise-sim-vs-hw.fst");
        write_test_fst(&fst_path);
        let sim = load_sim_file(&fst_path, None).unwrap();
        let sim_snap = sim.capture.snapshot();
        let ref_cap = ReferenceCapture {
            capture: Arc::new(sim.capture),
            samplerate: sim_snap.meta.samplerate,
            trigger: None,
            marker_a: None,
            channels: sim.channel_names.clone(),
            decoders: Vec::new(),
            source_label: "sim.fst".into(),
            from_file: true,
        };

        // Suspect Hardware Capture: 20 MHz (50 ns/sample) with matching TX waveform shifted +5 us,
        // plus one +200 ns timing skew on the bit-7 rising edge to verify Sim-vs-Hardware skew detection.
        let hw_rate = 20_000_000u64;
        let hw_len = 4_000usize; // 200 us at 20 MHz
        let mut hw_raw = vec![1u8; hw_len]; // D0 = TX idles high
        let bits = [0u8, 1, 0, 0, 0, 0, 0, 1, 0, 1];
        let start_s = 700usize; // 35 us (5 us shifted vs FST's 30 us)
        for (k, &b) in bits.iter().enumerate() {
            // Delay the k=7 (0 -> 1) transition by +200 ns (4 samples), holding prior bit 0 across the skew.
            let skew = if k == 7 { 4usize } else { 0usize };
            let prev_b = if k == 0 { 1u8 } else { bits[k - 1] };
            let slot_start = start_s + k * 200;
            let a = slot_start + skew;
            let end = (start_s + (k + 1) * 200).min(hw_len);
            for x in &mut hw_raw[slot_start..a.min(hw_len)] {
                *x = prev_b;
            }
            for x in &mut hw_raw[a..end] {
                *x = b;
            }
        }
        let hw_cap = Capture::new(hw_rate, 1);
        hw_cap.append(&hw_raw);
        let hw_snap = hw_cap.snapshot();

        let report = diff::compute_diff(
            &ref_cap,
            &hw_snap,
            &[],
            DiffAnchor::FirstEdge,
            None,
            100.0, // 100 ns tolerance
            &["TX".to_string()],
            false,
        )
        .unwrap();

        // Matched `tb.dut.TX` <-> hardware `TX` by leaf name!
        assert_eq!(report.matched_channels.len(), 1);
        assert_eq!(report.matched_channels[0].ref_name, "TX");
        assert_eq!(report.matched_channels[0].cur_name, "TX");
        // FirstEdge aligned the +5 us offset cleanly and detected the +200 ns skew!
        assert!(
            report.divergence_spans.iter().any(|s| s.kind == diff::DivergenceKind::Skew),
            "expected skew divergence in Sim-vs-Hardware diff: {:?}",
            report.divergence_spans
        );

        let _ = std::fs::remove_file(&fst_path);
    }
}
