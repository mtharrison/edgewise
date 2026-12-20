//! Versioned Edgewise workspace session metadata embedded as `edgewise.json`
//! inside backward-compatible sigrok `.sr` archives.
//!
//! Security & privacy invariant:
//! Only an explicit allowlist of capture-scoped workspace state is serialized,
//! and every string/config value is sanitized so API keys, secrets, and local
//! filesystem paths are never written into `.sr` files.

use crate::contracts::TimingContractRule;
use crate::pipeline::{PipelineSpec, StageKind};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

pub const SESSION_SCHEMA_VERSION: u32 = 1;
pub const EDGEWISE_SESSION_ENTRY: &str = "edgewise.json";
pub const MAX_SESSION_JSON_BYTES: u64 = 16 * 1024 * 1024;

pub const DEFAULT_CHANNEL_PALETTE: [&str; 16] = [
    "#ff6b9a", "#ff9f43", "#ffd43b", "#51cf66", "#22d3ee", "#4dabf7", "#9775fa", "#f783ac",
    "#ffa94d", "#a9e34b", "#3bc9db", "#748ffc", "#da77f2", "#ff8787", "#63e6be", "#e599f7",
];

pub const DEFAULT_DECODER_PALETTE: [&str; 6] = [
    "#7c6cff", "#22d3ee", "#ff9f43", "#51cf66", "#ff6b9a", "#ffd43b",
];

pub const DEFAULT_BOOKMARK_PALETTE: [&str; 6] = [
    "#a78bfa", "#38bdf8", "#4ade80", "#fb923c", "#f472b6", "#facc15",
];

fn default_version() -> u32 {
    SESSION_SCHEMA_VERSION
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionChannel {
    pub index: usize,
    pub name: String,
    pub color: String,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub trigger: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDecoder {
    pub id: u32,
    pub name: String,
    pub color: String,
    #[serde(default = "default_true")]
    pub visible: bool,
    pub config: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMarkers {
    #[serde(default)]
    pub a: Option<f64>,
    #[serde(default)]
    pub b: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionBookmark {
    pub id: String,
    pub sample: u64,
    pub label: String,
    pub color: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DelimiterPosition {
    Start,
    #[default]
    End,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum SegmentRuleMode {
    Auto,
    #[serde(rename_all = "camelCase")]
    IdleGap {
        gap_us: f64,
    },
    #[serde(rename_all = "camelCase")]
    Delimiter {
        bytes: Vec<u8>,
        #[serde(default)]
        position: DelimiterPosition,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSegmentRule {
    pub decoder_id: u32,
    pub rule: SegmentRuleMode,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContractScope {
    #[default]
    Full,
    Markers,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTimingContracts {
    #[serde(default)]
    pub scope: ContractScope,
    #[serde(default)]
    pub rules: Vec<TimingContractRule>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPipelines {
    #[serde(default)]
    pub active_spec_id: Option<String>,
    #[serde(default)]
    pub specs: Vec<PipelineSpec>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgewiseSession {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub channels: Vec<SessionChannel>,
    #[serde(default)]
    pub channel_order: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_sample: Option<u64>,
    #[serde(default)]
    pub glitch_filter: u64,
    #[serde(default)]
    pub decoders: Vec<SessionDecoder>,
    #[serde(default)]
    pub markers: SessionMarkers,
    #[serde(default)]
    pub bookmarks: Vec<SessionBookmark>,
    #[serde(default)]
    pub segment_rules: Vec<SessionSegmentRule>,
    #[serde(default)]
    pub timing_contracts: SessionTimingContracts,
    #[serde(default)]
    pub pipeline_specs: SessionPipelines,
}

impl Default for EdgewiseSession {
    fn default() -> Self {
        Self {
            version: SESSION_SCHEMA_VERSION,
            channels: Vec::new(),
            channel_order: Vec::new(),
            trigger_sample: None,
            glitch_filter: 0,
            decoders: Vec::new(),
            markers: SessionMarkers::default(),
            bookmarks: Vec::new(),
            segment_rules: Vec::new(),
            timing_contracts: SessionTimingContracts::default(),
            pipeline_specs: SessionPipelines::default(),
        }
    }
}

impl EdgewiseSession {
    /// Construct a minimal v1 session from hardware channel count and probe names.
    pub fn from_names(channels: usize, names: &[String], trigger_sample: Option<u64>) -> Self {
        let chs: Vec<SessionChannel> = (0..channels)
            .map(|i| SessionChannel {
                index: i,
                name: names.get(i).cloned().unwrap_or_else(|| format!("D{i}")),
                color: DEFAULT_CHANNEL_PALETTE[i % DEFAULT_CHANNEL_PALETTE.len()].to_string(),
                visible: true,
                trigger: None,
            })
            .collect();
        let order: Vec<usize> = (0..channels).collect();
        let mut s = Self {
            version: SESSION_SCHEMA_VERSION,
            channels: chs,
            channel_order: order,
            trigger_sample,
            ..Self::default()
        };
        s.sanitize(channels, names, None);
        s
    }

    /// Parse `edgewise.json`, returning `None` if malformed or from an unsupported version.
    pub fn parse_json(raw: &str, channels: usize, probe_names: &[String], capture_len: u64) -> Option<Self> {
        let mut session: EdgewiseSession = serde_json::from_str(raw).ok()?;
        if session.version != SESSION_SCHEMA_VERSION {
            return None;
        }
        session.sanitize(channels, probe_names, Some(capture_len));
        Some(session)
    }

    /// Validate and scrub all fields so no secrets, API keys, local paths, or invalid
    /// values are ever serialized into or restored from `edgewise.json`.
    pub fn sanitize(&mut self, channel_count: usize, probe_names: &[String], capture_len: Option<u64>) {
        self.version = SESSION_SCHEMA_VERSION;

        // Channels: normalize to hardware indices 0..channel_count.
        let mut by_idx: HashMap<usize, SessionChannel> = HashMap::new();
        for ch in std::mem::take(&mut self.channels) {
            if ch.index < channel_count {
                by_idx.entry(ch.index).or_insert(ch);
            }
        }
        let mut normalized_channels = Vec::with_capacity(channel_count);
        for i in 0..channel_count {
            let fallback_name = probe_names
                .get(i)
                .map(|s| sanitize_text(s))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("D{i}"));
            let default_color = DEFAULT_CHANNEL_PALETTE[i % DEFAULT_CHANNEL_PALETTE.len()].to_string();
            if let Some(ch) = by_idx.remove(&i) {
                let name = sanitize_text(&ch.name);
                let color = sanitize_color(&ch.color, &default_color);
                let trigger = ch.trigger.filter(|t| is_valid_trigger(t));
                normalized_channels.push(SessionChannel {
                    index: i,
                    name: if name.is_empty() { fallback_name } else { name },
                    color,
                    visible: ch.visible,
                    trigger,
                });
            } else {
                normalized_channels.push(SessionChannel {
                    index: i,
                    name: fallback_name,
                    color: default_color,
                    visible: true,
                    trigger: None,
                });
            }
        }
        self.channels = normalized_channels;

        // Channel order: deduplicated valid hardware indices, completing any missing ones.
        let mut seen_order = HashSet::new();
        let mut order = Vec::with_capacity(channel_count);
        for idx in std::mem::take(&mut self.channel_order) {
            if idx < channel_count && seen_order.insert(idx) {
                order.push(idx);
            }
        }
        for i in 0..channel_count {
            if seen_order.insert(i) {
                order.push(i);
            }
        }
        self.channel_order = order;

        // Trigger sample: must fall within capture length if known.
        if let Some(len) = capture_len {
            self.trigger_sample = self.trigger_sample.filter(|&t| t < len);
        }

        // Decoders: keep valid config objects, sanitize strings/keys/colors.
        let mut clean_decoders = Vec::new();
        let mut seen_decoder_ids = HashSet::new();
        for (i, dec) in std::mem::take(&mut self.decoders).into_iter().enumerate() {
            let Some(clean_cfg) = sanitize_decoder_config(dec.config) else {
                continue;
            };
            if !seen_decoder_ids.insert(dec.id) {
                continue;
            }
            let default_color = DEFAULT_DECODER_PALETTE[i % DEFAULT_DECODER_PALETTE.len()];
            let name = sanitize_text(&dec.name);
            let fallback_name = clean_cfg
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("Decoder")
                .to_string();
            clean_decoders.push(SessionDecoder {
                id: dec.id,
                name: if name.is_empty() { fallback_name } else { name },
                color: sanitize_color(&dec.color, default_color),
                visible: dec.visible,
                config: clean_cfg,
            });
        }
        self.decoders = clean_decoders;

        // Markers: finite non-negative numbers.
        self.markers.a = sanitize_marker(self.markers.a, capture_len);
        self.markers.b = sanitize_marker(self.markers.b, capture_len);

        // Bookmarks: sanitized ids/labels/colors, sorted by sample.
        let mut clean_bookmarks = Vec::new();
        for (i, bm) in std::mem::take(&mut self.bookmarks).into_iter().enumerate() {
            let id = sanitize_text(&bm.id);
            let label = sanitize_text(&bm.label);
            if id.is_empty() {
                continue;
            }
            if let Some(len) = capture_len {
                if len > 0 && bm.sample > len {
                    continue;
                }
            }
            let default_color = DEFAULT_BOOKMARK_PALETTE[i % DEFAULT_BOOKMARK_PALETTE.len()];
            clean_bookmarks.push(SessionBookmark {
                id,
                sample: bm.sample,
                label: if label.is_empty() { format!("Mark {}", i + 1) } else { label },
                color: sanitize_color(&bm.color, default_color),
            });
        }
        clean_bookmarks.sort_by_key(|b| b.sample);
        self.bookmarks = clean_bookmarks;

        // Segment rules: validate mode parameters.
        self.segment_rules = std::mem::take(&mut self.segment_rules)
            .into_iter()
            .filter(|sr| match &sr.rule {
                SegmentRuleMode::Auto => true,
                SegmentRuleMode::IdleGap { gap_us } => gap_us.is_finite() && *gap_us > 0.0,
                SegmentRuleMode::Delimiter { bytes, .. } => !bytes.is_empty() && bytes.len() <= 64,
            })
            .collect();

        // Timing contracts: filter channel bounds, sanitize names and finite bounds.
        let mut clean_rules = Vec::new();
        for mut r in std::mem::take(&mut self.timing_contracts.rules) {
            if channel_count > 0 && (r.source_ch as usize >= channel_count || r.target_ch as usize >= channel_count) {
                continue;
            }
            r.id = sanitize_text(&r.id);
            r.name = sanitize_text(&r.name);
            if r.id.is_empty() {
                continue;
            }
            if r.name.is_empty() {
                r.name = format!("D{} -> D{}", r.source_ch, r.target_ch);
            }
            if let Some(q) = r.qualifier_ch {
                if channel_count > 0 && q as usize >= channel_count {
                    r.qualifier_ch = None;
                }
            }
            r.min_ns = r.min_ns.filter(|v| v.is_finite() && *v >= 0.0);
            r.max_ns = r.max_ns.filter(|v| v.is_finite() && *v >= 0.0);
            r.timeout_ns = r.timeout_ns.filter(|v| v.is_finite() && *v > 0.0);
            clean_rules.push(r);
        }
        self.timing_contracts.rules = clean_rules;

        // Pipeline specs: sanitize text, finite delays, and valid channel refs.
        let mut clean_specs = Vec::new();
        for mut sp in std::mem::take(&mut self.pipeline_specs.specs) {
            sp.id = sanitize_text(&sp.id);
            sp.name = sanitize_text(&sp.name);
            if sp.id.is_empty() || sp.stages.len() < 2 {
                continue;
            }
            if sp.name.is_empty() {
                sp.name = "Pipeline".to_string();
            }
            let mut stages_ok = true;
            for st in &mut sp.stages {
                st.id = sanitize_text(&st.id);
                st.label = sanitize_text(&st.label);
                if st.id.is_empty() {
                    stages_ok = false;
                    break;
                }
                if !st.min_delay_us.is_finite() || st.min_delay_us < 0.0 {
                    st.min_delay_us = 0.0;
                }
                if !st.max_delay_us.is_finite() || st.max_delay_us < 0.0 {
                    st.max_delay_us = 0.0;
                }
                match &mut st.kind {
                    StageKind::Decoder { text_contains, group_gap_us, .. } => {
                        if let Some(tc) = text_contains.take() {
                            let clean = sanitize_text(&tc);
                            if !clean.is_empty() {
                                *text_contains = Some(clean);
                            }
                        }
                        *group_gap_us = group_gap_us.filter(|v| v.is_finite() && *v >= 0.0);
                    }
                    StageKind::GpioEdge { channel, .. } => {
                        if channel_count > 0 && *channel as usize >= channel_count {
                            stages_ok = false;
                            break;
                        }
                    }
                    StageKind::PwmDutyShift { min_delta_pct, .. } => {
                        if !min_delta_pct.is_finite() || *min_delta_pct < 0.0 {
                            *min_delta_pct = 5.0;
                        }
                    }
                }
            }
            if stages_ok {
                clean_specs.push(sp);
            }
        }
        let active_valid = self
            .pipeline_specs
            .active_spec_id
            .as_ref()
            .map(|id| sanitize_text(id))
            .filter(|id| clean_specs.iter().any(|s| s.id == *id));
        self.pipeline_specs.active_spec_id = active_valid.or_else(|| clean_specs.first().map(|s| s.id.clone()));
        self.pipeline_specs.specs = clean_specs;
    }
}

fn is_valid_trigger(t: &str) -> bool {
    matches!(t, "rising" | "falling" | "edge" | "high" | "low")
}

fn sanitize_color(c: &str, fallback: &str) -> String {
    let s = c.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return s.to_string();
        }
    }
    fallback.to_string()
}

fn sanitize_marker(v: Option<f64>, capture_len: Option<u64>) -> Option<f64> {
    let n = v.filter(|x| x.is_finite() && *x >= 0.0)?;
    match capture_len {
        Some(len) if len > 0 => Some(n.min(len as f64)),
        _ => Some(n),
    }
}

/// Returns true if an object key name indicates credentials, secrets, or local filesystem paths.
pub fn is_forbidden_key(key: &str) -> bool {
    let norm: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    const FORBIDDEN_SUBSTRINGS: &[&str] = &[
        "apikey",
        "secret",
        "token",
        "password",
        "passwd",
        "credential",
        "authorization",
        "bearer",
        "privatekey",
        "accesskey",
        "cookie",
        "filepath",
        "localpath",
        "dirpath",
        "folderpath",
        "homedir",
        "userdir",
        "scriptpath",
        "firmwarepath",
        "sigrokpath",
        "workingdir",
    ];
    if norm == "auth" || norm == "cwd" || norm == "path" || norm == "file" {
        return true;
    }
    FORBIDDEN_SUBSTRINGS.iter().any(|pat| norm.contains(pat))
}

/// Returns true if a string looks like an API key, secret token, or local filesystem path.
pub fn looks_like_secret_or_path(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();

    // URI / absolute filesystem path prefixes (Unix, macOS, Windows, UNC).
    if lower.starts_with("file://") || trimmed.starts_with("~/") || trimmed.starts_with("~\\") || trimmed.starts_with("\\\\") {
        return true;
    }
    // Windows drive path (e.g. C:\Users\... or D:/work/...)
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/') {
        return true;
    }
    // Unix absolute system/home paths (avoid false positives on short signal labels like "TX/RX" or "/CS").
    const UNIX_PATH_PREFIXES: &[&str] = &[
        "/users/",
        "/home/",
        "/tmp/",
        "/var/",
        "/private/",
        "/etc/",
        "/opt/",
        "/usr/",
        "/applications/",
        "/library/",
        "/volumes/",
        "/root/",
        "/mnt/",
        "/proc/",
        "/sys/",
        "/bin/",
        "/sbin/",
    ];
    if UNIX_PATH_PREFIXES.iter().any(|p| lower.starts_with(p) || lower.contains(&format!(" {p}"))) {
        return true;
    }
    // Embedded Windows path inside a sentence (e.g. "file C:\Users\alice\a.sr").
    for w in trimmed.split_whitespace() {
        let wb = w.as_bytes();
        if wb.len() >= 3 && wb[0].is_ascii_alphabetic() && wb[1] == b':' && (wb[2] == b'\\' || wb[2] == b'/') {
            return true;
        }
        if w.starts_with("~/") || w.starts_with("~\\") || w.to_ascii_lowercase().starts_with("file://") {
            return true;
        }
    }

    // Secret / API key token prefixes.
    if lower.contains("-----begin ") || lower.starts_with("bearer ") || lower.starts_with("basic ") {
        return true;
    }
    for tok in trimmed.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';')) {
        if tok.len() >= 16
            && (tok.starts_with("sk-")
                || tok.starts_with("AIza")
                || tok.starts_with("ghp_")
                || tok.starts_with("gho_")
                || tok.starts_with("ghu_")
                || tok.starts_with("ghs_")
                || tok.starts_with("ghr_")
                || tok.starts_with("github_pat_")
                || tok.starts_with("xoxb-")
                || tok.starts_with("xoxp-")
                || tok.starts_with("xoxa-")
                || tok.starts_with("AKIA")
                || tok.starts_with("ASIA"))
        {
            return true;
        }
        if let Some((k, v)) = tok.split_once('=') {
            if !v.is_empty() && is_forbidden_key(k) {
                return true;
            }
        }
    }
    false
}

/// Scrub a user text field: reject secrets/local paths and trim control chars.
pub fn sanitize_text(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|&c| !c.is_control() || c == ' ')
        .collect();
    let trimmed = cleaned.trim();
    if looks_like_secret_or_path(trimmed) {
        return String::new();
    }
    trimmed.chars().take(256).collect()
}

fn sanitize_json_value(v: Value, depth: usize) -> Option<Value> {
    if depth > 6 {
        return None;
    }
    match v {
        Value::Null | Value::Bool(_) => Some(v),
        Value::Number(n) => {
            if n.as_f64().map_or(false, |f| f.is_finite()) {
                Some(Value::Number(n))
            } else {
                None
            }
        }
        Value::String(s) => {
            if looks_like_secret_or_path(&s) {
                None
            } else {
                Some(Value::String(s.chars().take(256).collect()))
            }
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len().min(256));
            for item in arr.into_iter().take(256) {
                if let Some(clean) = sanitize_json_value(item, depth + 1) {
                    out.push(clean);
                }
            }
            Some(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, val) in map {
                if is_forbidden_key(&k) {
                    continue;
                }
                if let Some(clean) = sanitize_json_value(val, depth + 1) {
                    out.insert(k, clean);
                }
            }
            Some(Value::Object(out))
        }
    }
}

fn sanitize_decoder_config(v: Value) -> Option<Value> {
    let Value::Object(map) = v else { return None };
    let kind = map.get("kind").and_then(|k| k.as_str())?.trim();
    if kind.is_empty() || looks_like_secret_or_path(kind) {
        return None;
    }
    let Value::Object(clean) = sanitize_json_value(Value::Object(map), 0)? else {
        return None;
    };
    if !clean.get("kind").and_then(|k| k.as_str()).map_or(false, |s| !s.is_empty()) {
        return None;
    }
    Some(Value::Object(clean))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn detects_secrets_and_local_paths_without_false_positives() {
        assert!(looks_like_secret_or_path("sk-proj-1234567890abcdefghij"));
        assert!(looks_like_secret_or_path("AIzaSyD-1234567890abcdef123456"));
        assert!(looks_like_secret_or_path("ghp_1234567890abcdefghijklmno"));
        assert!(looks_like_secret_or_path("Bearer eyJhbGciOiJIUzI1NiJ9"));
        assert!(looks_like_secret_or_path("api_key=supersecret123"));
        assert!(looks_like_secret_or_path("/Users/alice/captures/bug.sr"));
        assert!(looks_like_secret_or_path("/home/bob/secret.sr"));
        assert!(looks_like_secret_or_path("C:\\Users\\alice\\capture.sr"));
        assert!(looks_like_secret_or_path("~/Documents/trace.sr"));
        assert!(looks_like_secret_or_path("file:///tmp/a.sr"));

        // Legitimate logic analyzer labels MUST pass through.
        assert!(!looks_like_secret_or_path("TX/RX"));
        assert!(!looks_like_secret_or_path("/CS"));
        assert!(!looks_like_secret_or_path("R/W#"));
        assert!(!looks_like_secret_or_path("I²C 400 kHz"));
        assert!(!looks_like_secret_or_path("CMD 0xA5 -> ACK"));
        assert!(!looks_like_secret_or_path("Setup time >= 12 ns"));
    }

    #[test]
    fn sanitize_strips_secret_keys_and_paths_from_decoder_config_and_labels() {
        let mut session = EdgewiseSession {
            version: 1,
            channels: vec![
                SessionChannel {
                    index: 0,
                    name: "/Users/alice/secret_bus".into(),
                    color: "#ff6b9a".into(),
                    visible: true,
                    trigger: Some("rising".into()),
                },
                SessionChannel {
                    index: 1,
                    name: "sk-ant-api03-secretkeyvalue123456789".into(),
                    color: "not-a-color".into(),
                    visible: false,
                    trigger: Some("invalid_trigger".into()),
                },
            ],
            channel_order: vec![1, 0, 99, 1],
            trigger_sample: Some(50),
            glitch_filter: 2,
            decoders: vec![SessionDecoder {
                id: 7,
                name: "UART".into(),
                color: "#7c6cff".into(),
                visible: true,
                config: json!({
                    "kind": "uart",
                    "channel": 0,
                    "baud": 115200,
                    "apiKey": "sk-1234567890abcdef123456",
                    "localPath": "/Users/alice/foo",
                    "note": "/home/bob/private.txt"
                }),
            }],
            markers: SessionMarkers { a: Some(10.0), b: Some(f64::NAN) },
            bookmarks: vec![SessionBookmark {
                id: "bm-1".into(),
                sample: 25,
                label: "C:\\Users\\alice\\Desktop\\capture.sr".into(),
                color: "#38bdf8".into(),
            }],
            segment_rules: vec![
                SessionSegmentRule {
                    decoder_id: 7,
                    rule: SegmentRuleMode::IdleGap { gap_us: 500.0 },
                },
                SessionSegmentRule {
                    decoder_id: 7,
                    rule: SegmentRuleMode::IdleGap { gap_us: -1.0 },
                },
            ],
            timing_contracts: SessionTimingContracts::default(),
            pipeline_specs: SessionPipelines::default(),
        };

        let names = vec!["D0".into(), "D1".into()];
        session.sanitize(2, &names, Some(100));

        assert_eq!(session.channels[0].name, "D0");
        assert_eq!(session.channels[1].name, "D1");
        assert_eq!(session.channels[1].color, DEFAULT_CHANNEL_PALETTE[1]);
        assert_eq!(session.channels[1].trigger, None);
        assert_eq!(session.channel_order, vec![1, 0]);
        assert_eq!(session.markers.a, Some(10.0));
        assert_eq!(session.markers.b, None);
        assert_eq!(session.bookmarks[0].label, "Mark 1");
        assert_eq!(session.segment_rules.len(), 1);

        let serialized = serde_json::to_string(&session).unwrap();
        assert!(!serialized.contains("sk-"));
        assert!(!serialized.contains("apiKey"));
        assert!(!serialized.contains("/Users/alice"));
        assert!(!serialized.contains("/home/bob"));
        assert!(!serialized.contains("C:\\\\Users"));
    }
}
