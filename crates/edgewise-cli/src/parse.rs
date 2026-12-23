use crate::CliError;
use logic_core::capture::MAX_CHANNELS;
use logic_core::contracts::{EdgeKind, TargetSearch, TimingContractRule};
use logic_core::decoders::DecoderConfig;
use logic_core::trigger::{Condition, PulseMode, PulseTrigger, TriggerTerm};
use serde::Deserialize;
use std::path::Path;

/// Parse a sample rate such as `20000000`, `20_000_000`, `20M`, `20MHz`, `20 MS/s`, `500kHz`.
pub fn parse_rate(raw: &str) -> Result<u64, CliError> {
    let cleaned: String = raw.trim().chars().filter(|&c| c != '_').collect();
    if cleaned.is_empty() {
        return Err(CliError("Sample rate cannot be empty".into()));
    }
    let lower = cleaned.to_ascii_lowercase();
    let stripped = lower
        .trim_end_matches("s/s")
        .trim_end_matches("sps")
        .trim_end_matches("hz")
        .trim();

    let (num_str, mult) = if let Some(n) = stripped.strip_suffix('g') {
        (n.trim(), 1_000_000_000.0)
    } else if let Some(n) = stripped.strip_suffix('m') {
        (n.trim(), 1_000_000.0)
    } else if let Some(n) = stripped.strip_suffix('k') {
        (n.trim(), 1_000.0)
    } else {
        (stripped, 1.0)
    };

    let val: f64 = num_str
        .parse()
        .map_err(|_| CliError(format!("Invalid sample rate '{raw}' (expected e.g. 20000000, 20M, 20MHz, 500kHz)")))?;
    if !val.is_finite() || val <= 0.0 {
        return Err(CliError(format!("Sample rate must be > 0 (got '{raw}')")));
    }
    let hz = (val * mult).round();
    if !hz.is_finite() || hz < 1.0 || hz > u64::MAX as f64 {
        return Err(CliError(format!("Sample rate out of range: '{raw}'")));
    }
    Ok(hz as u64)
}

/// Parse a duration string such as `20ms`, `500us`, `250µs`, `100ns`, `1.5s`, or plain seconds `0.05`.
pub fn parse_duration_s(raw: &str) -> Result<f64, CliError> {
    let cleaned: String = raw.trim().chars().filter(|&c| c != '_').collect();
    if cleaned.is_empty() {
        return Err(CliError("Duration cannot be empty".into()));
    }
    let lower = cleaned.to_ascii_lowercase();
    let (num_str, mult) = if let Some(n) = lower.strip_suffix("ns") {
        (n.trim(), 1e-9)
    } else if let Some(n) = lower.strip_suffix("us").or_else(|| lower.strip_suffix("µs")).or_else(|| lower.strip_suffix("μs")) {
        (n.trim(), 1e-6)
    } else if let Some(n) = lower.strip_suffix("ms") {
        (n.trim(), 1e-3)
    } else if let Some(n) = lower.strip_suffix('s') {
        (n.trim(), 1.0)
    } else {
        (lower.as_str(), 1.0)
    };

    let val: f64 = num_str
        .parse()
        .map_err(|_| CliError(format!("Invalid duration '{raw}' (expected e.g. 20ms, 500us, 1s, 0.05)")))?;
    if !val.is_finite() || val <= 0.0 {
        return Err(CliError(format!("Duration must be > 0 (got '{raw}')")));
    }
    let secs = val * mult;
    if !secs.is_finite() || secs <= 0.0 {
        return Err(CliError(format!("Duration out of range: '{raw}'")));
    }
    Ok(secs)
}

/// Parse a channel specifier (`0`..`63` or `D0`..`D63`, case-insensitive).
pub fn parse_channel_index(raw: &str) -> Result<u8, CliError> {
    let s = raw.trim();
    let digits = s.strip_prefix('D').or_else(|| s.strip_prefix('d')).unwrap_or(s);
    let idx: u8 = digits
        .parse()
        .map_err(|_| CliError(format!("Invalid channel '{raw}' (expected 0..{} or D0..D{})", MAX_CHANNELS - 1, MAX_CHANNELS - 1)))?;
    if (idx as usize) >= MAX_CHANNELS {
        return Err(CliError(format!(
            "Channel {idx} out of range (maximum supported channel index is {})",
            MAX_CHANNELS - 1
        )));
    }
    Ok(idx)
}

/// Parse trigger terms from repeated `--trigger` arguments.
/// Accepts comma-separated `<ch>=<cond>` or `<ch>:<cond>` items, e.g. `D0=falling,D1=high`.
pub fn parse_trigger_terms(specs: &[String]) -> Result<Vec<TriggerTerm>, CliError> {
    let mut terms = Vec::new();
    for spec in specs {
        for part in spec.split(',') {
            let item = part.trim();
            if item.is_empty() {
                continue;
            }
            let (ch_str, cond_str) = item
                .split_once('=')
                .or_else(|| item.split_once(':'))
                .ok_or_else(|| CliError(format!("Invalid trigger '{item}' (expected <channel>=<condition>, e.g. D0=rising)")))?;
            let channel = parse_channel_index(ch_str)?;
            let condition = match cond_str.trim().to_ascii_lowercase().as_str() {
                "rising" | "rise" | "r" | "^" => Condition::Rising,
                "falling" | "fall" | "f" | "v" => Condition::Falling,
                "edge" | "any" | "e" | "x" => Condition::Edge,
                "high" | "hi" | "h" | "1" => Condition::High,
                "low" | "lo" | "l" | "0" => Condition::Low,
                other => {
                    return Err(CliError(format!(
                        "Unknown trigger condition '{other}' in '{item}' (expected rising, falling, edge, high, or low)"
                    )));
                }
            };
            terms.push(TriggerTerm { channel, condition });
        }
    }
    Ok(terms)
}

/// Parse `--pulse-trigger <ch>:<high|low>:<less|greater>:<dur>`.
pub fn parse_pulse_trigger(spec: &str) -> Result<PulseTrigger, CliError> {
    let parts: Vec<&str> = spec.split(':').map(str::trim).collect();
    if parts.len() != 4 {
        return Err(CliError(format!(
            "Invalid pulse trigger '{spec}' (expected <ch>:<high|low>:<less|greater>:<dur>, e.g. D0:high:less:5us)"
        )));
    }
    let channel = parse_channel_index(parts[0])?;
    let high = match parts[1].to_ascii_lowercase().as_str() {
        "high" | "hi" | "1" => true,
        "low" | "lo" | "0" => false,
        other => return Err(CliError(format!("Invalid pulse polarity '{other}' (expected high or low)"))),
    };
    let mode = match parts[2].to_ascii_lowercase().as_str() {
        "less" | "lt" | "<" => PulseMode::Less,
        "greater" | "gt" | ">" => PulseMode::Greater,
        other => return Err(CliError(format!("Invalid pulse mode '{other}' (expected less or greater)"))),
    };
    let duration_s = parse_duration_s(parts[3])?;
    Ok(PulseTrigger { channel, high, mode, duration_s })
}

fn resolve_channel_field(
    map: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    channel_names: &[String],
    channel_count: usize,
    ctx: &str,
) -> Result<(), CliError> {
    let Some(val) = map.get(key) else {
        return Ok(());
    };
    if val.is_null() {
        return Ok(());
    }
    let ch_ref: ChannelRef = serde_json::from_value(val.clone())
        .map_err(|e| CliError(format!("Invalid channel '{key}' in {ctx}: {e}")))?;
    let idx = ch_ref.resolve(channel_names, channel_count, &format!("{ctx} '{key}'"))?;
    map.insert(key.to_string(), serde_json::Value::from(idx));
    Ok(())
}

fn validate_decoder_channels(cfg: &DecoderConfig, channel_count: usize, ctx: &str) -> Result<(), CliError> {
    let cap = channel_count.min(MAX_CHANNELS);
    let check = |idx: u8, field: &str| -> Result<(), CliError> {
        if (idx as usize) >= cap {
            return Err(CliError(format!(
                "{ctx} '{field}' channel index {idx} out of range (capture has {cap} channels)"
            )));
        }
        Ok(())
    };
    let check_opt = |opt: Option<u8>, field: &str| -> Result<(), CliError> {
        match opt {
            Some(idx) => check(idx, field),
            None => Ok(()),
        }
    };
    match cfg {
        DecoderConfig::Uart(c) => check(c.channel, "channel"),
        DecoderConfig::I2c(c) => {
            check(c.scl, "scl")?;
            check(c.sda, "sda")
        }
        DecoderConfig::Spi(c) => {
            check(c.clk, "clk")?;
            check_opt(c.mosi, "mosi")?;
            check_opt(c.miso, "miso")?;
            check_opt(c.cs, "cs")
        }
        DecoderConfig::Can(c) => check(c.channel, "channel"),
        DecoderConfig::OneWire(c) => check(c.channel, "channel"),
        DecoderConfig::I2s(c) => {
            check(c.sck, "sck")?;
            check(c.ws, "ws")?;
            check(c.sd, "sd")
        }
        DecoderConfig::Parallel(c) => {
            for (i, &ch) in c.channels.iter().enumerate() {
                check(ch, &format!("channels[{i}]"))?;
            }
            check_opt(c.clk, "clk")?;
            check_opt(c.enable, "enable")
        }
        DecoderConfig::Ws2812(c) => check(c.channel, "channel"),
        DecoderConfig::Pwm(c) => check(c.channel, "channel"),
    }
}

fn parse_single_decoder_config(
    value: serde_json::Value,
    channel_names: &[String],
    channel_count: usize,
    ctx: &str,
) -> Result<DecoderConfig, CliError> {
    let serde_json::Value::Object(mut map) = value else {
        return Err(CliError(format!("Invalid decoder config in {ctx}: expected a JSON object")));
    };
    let kind = map
        .get("kind")
        .and_then(|v| v.as_str())
        .map(|s| s.to_ascii_lowercase());
    match kind.as_deref() {
        Some("uart") => {
            resolve_channel_field(&mut map, "channel", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "tx", channel_names, channel_count, ctx)?;
        }
        Some("i2c") => {
            resolve_channel_field(&mut map, "scl", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "sda", channel_names, channel_count, ctx)?;
        }
        Some("spi") => {
            resolve_channel_field(&mut map, "clk", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "mosi", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "miso", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "cs", channel_names, channel_count, ctx)?;
        }
        Some("can") | Some("onewire") | Some("ws2812") | Some("pwm") => {
            resolve_channel_field(&mut map, "channel", channel_names, channel_count, ctx)?;
        }
        Some("i2s") => {
            resolve_channel_field(&mut map, "sck", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "ws", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "sd", channel_names, channel_count, ctx)?;
        }
        Some("parallel") => {
            resolve_channel_field(&mut map, "clk", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "enable", channel_names, channel_count, ctx)?;
            if let Some(ch_val) = map.get_mut("channels") {
                if let serde_json::Value::Array(arr) = ch_val {
                    for (i, item) in arr.iter_mut().enumerate() {
                        let ch_ref: ChannelRef = serde_json::from_value(item.clone())
                            .map_err(|e| CliError(format!("Invalid channel 'channels[{i}]' in {ctx}: {e}")))?;
                        let idx = ch_ref.resolve(channel_names, channel_count, &format!("{ctx} 'channels[{i}]'"))?;
                        *item = serde_json::Value::from(idx);
                    }
                }
            }
        }
        _ => {}
    }
    let cfg: DecoderConfig = serde_json::from_value(serde_json::Value::Object(map))
        .map_err(|e| CliError(format!("Invalid decoder config in {ctx}: {e}")))?;
    validate_decoder_channels(&cfg, channel_count, ctx)?;
    Ok(cfg)
}

/// Parse one or more decoder config arguments (file paths or inline JSON),
/// resolving numeric indices or probe names and validating channel bounds.
/// Each JSON document may be a single DecoderConfig, an array of DecoderConfig,
/// or an object `{ "decoders": [ ... ] }`.
pub fn load_decoder_configs(
    inputs: &[String],
    channel_names: &[String],
    channel_count: usize,
) -> Result<Vec<DecoderConfig>, CliError> {
    let mut out = Vec::new();
    for raw in inputs {
        let trimmed = raw.trim();
        let (label, text) = if trimmed.starts_with('{') || trimmed.starts_with('[') {
            ("<inline JSON>".to_string(), trimmed.to_string())
        } else {
            let path = Path::new(raw);
            let content = std::fs::read_to_string(path)
                .map_err(|e| CliError(format!("Reading decoder config {}: {e}", path.display())))?;
            (path.display().to_string(), content)
        };
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| CliError(format!("Parsing decoder config {label}: {e}")))?;
        match value {
            serde_json::Value::Array(arr) => {
                for (i, item) in arr.into_iter().enumerate() {
                    let ctx = format!("decoder config #{i} in {label}");
                    out.push(parse_single_decoder_config(item, channel_names, channel_count, &ctx)?);
                }
            }
            serde_json::Value::Object(mut map) => {
                if let Some(decs) = map.remove("decoders") {
                    let serde_json::Value::Array(arr) = decs else {
                        return Err(CliError(format!("Invalid 'decoders' array in {label}: expected an array")));
                    };
                    for (i, item) in arr.into_iter().enumerate() {
                        let ctx = format!("decoder config #{i} in {label}");
                        out.push(parse_single_decoder_config(item, channel_names, channel_count, &ctx)?);
                    }
                } else {
                    let ctx = format!("decoder config in {label}");
                    out.push(parse_single_decoder_config(
                        serde_json::Value::Object(map),
                        channel_names,
                        channel_count,
                        &ctx,
                    )?);
                }
            }
            _ => {
                return Err(CliError(format!(
                    "Decoder config {label} must be a JSON object or array of decoder configs"
                )));
            }
        }
    }
    if out.is_empty() && !inputs.is_empty() {
        return Err(CliError("Decoder config contained 0 decoders".into()));
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ChannelRef {
    Index(u8),
    Name(String),
}

impl ChannelRef {
    fn resolve(&self, channel_names: &[String], channel_count: usize, field: &str) -> Result<u8, CliError> {
        let cap = channel_count.min(MAX_CHANNELS);
        match self {
            ChannelRef::Index(idx) => {
                if (*idx as usize) >= cap {
                    return Err(CliError(format!(
                        "{field} channel index {idx} out of range (capture has {cap} channels)"
                    )));
                }
                Ok(*idx)
            }
            ChannelRef::Name(raw) => {
                let want = raw.trim();
                if want.is_empty() {
                    return Err(CliError(format!("{field} channel name cannot be empty")));
                }
                // 1. Exact case-insensitive match against capture probe names.
                if let Some((idx, _)) = channel_names
                    .iter()
                    .take(cap)
                    .enumerate()
                    .find(|(_, n)| n.trim().eq_ignore_ascii_case(want))
                {
                    return Ok(idx as u8);
                }
                // 2. Fallback to D<n> or integer string.
                if let Ok(idx) = parse_channel_index(want) {
                    if (idx as usize) < cap {
                        return Ok(idx);
                    }
                    return Err(CliError(format!(
                        "{field} channel '{want}' (index {idx}) out of range (capture has {cap} channels)"
                    )));
                }
                Err(CliError(format!(
                    "Unknown {field} channel '{want}' (available channels: {})",
                    channel_names.iter().take(cap).cloned().collect::<Vec<_>>().join(", ")
                )))
            }
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContractRuleInput {
    #[serde(default)]
    id: Option<String>,
    name: String,
    source_ch: ChannelRef,
    source_edge: EdgeKind,
    target_ch: ChannelRef,
    target_edge: EdgeKind,
    search: TargetSearch,
    #[serde(default)]
    qualifier_ch: Option<ChannelRef>,
    #[serde(default)]
    qualifier_high: bool,
    #[serde(default)]
    min_ns: Option<f64>,
    #[serde(default)]
    max_ns: Option<f64>,
    #[serde(default)]
    timeout_ns: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ContractsFileInput {
    Array(Vec<ContractRuleInput>),
    Object {
        #[serde(default)]
        rules: Option<Vec<ContractRuleInput>>,
        #[serde(default)]
        contracts: Option<Vec<ContractRuleInput>>,
    },
}

fn slugify(name: &str, fallback_idx: usize) -> String {
    let mut out = String::new();
    let mut last_dash = true;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        format!("rule-{}", fallback_idx + 1)
    } else {
        trimmed.to_string()
    }
}

/// Load and validate timing contract rules from JSON, resolving numeric or named channels.
pub fn load_contracts(
    path: &Path,
    channel_names: &[String],
    channel_count: usize,
) -> Result<Vec<TimingContractRule>, CliError> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| CliError(format!("Reading contracts {}: {e}", path.display())))?;
    let parsed: ContractsFileInput = serde_json::from_str(&raw)
        .map_err(|e| CliError(format!("Parsing contracts {}: {e}", path.display())))?;

    let items = match parsed {
        ContractsFileInput::Array(v) => v,
        ContractsFileInput::Object { rules, contracts } => rules
            .or(contracts)
            .ok_or_else(|| CliError(format!("Contracts file {} must contain a 'rules' array", path.display())))?,
    };
    if items.is_empty() {
        return Err(CliError(format!("Contracts file {} contains 0 rules", path.display())));
    }

    let mut rules = Vec::with_capacity(items.len());
    for (idx, item) in items.into_iter().enumerate() {
        let id = item
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| slugify(&item.name, idx));
        let source_ch = item.source_ch.resolve(channel_names, channel_count, &format!("rule '{id}' sourceCh"))?;
        let target_ch = item.target_ch.resolve(channel_names, channel_count, &format!("rule '{id}' targetCh"))?;
        let qualifier_ch = match item.qualifier_ch {
            Some(q) => Some(q.resolve(channel_names, channel_count, &format!("rule '{id}' qualifierCh"))?),
            None => None,
        };
        for (label, val) in [("minNs", item.min_ns), ("maxNs", item.max_ns), ("timeoutNs", item.timeout_ns)] {
            if let Some(v) = val {
                if !v.is_finite() || v < 0.0 {
                    return Err(CliError(format!(
                        "Rule '{id}' has invalid {label} ({v}); bounds must be finite and >= 0"
                    )));
                }
            }
        }
        if let (Some(mn), Some(mx)) = (item.min_ns, item.max_ns) {
            if mn > mx {
                return Err(CliError(format!(
                    "Rule '{id}' has inverted bounds: minNs ({mn}) > maxNs ({mx})"
                )));
            }
        }
        rules.push(TimingContractRule {
            id,
            name: item.name,
            source_ch,
            source_edge: item.source_edge,
            target_ch,
            target_edge: item.target_edge,
            search: item.search,
            qualifier_ch,
            qualifier_high: item.qualifier_high,
            min_ns: item.min_ns,
            max_ns: item.max_ns,
            timeout_ns: item.timeout_ns,
        });
    }
    Ok(rules)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rates_and_durations() {
        assert_eq!(parse_rate("20000000").unwrap(), 20_000_000);
        assert_eq!(parse_rate("20_000_000").unwrap(), 20_000_000);
        assert_eq!(parse_rate("20M").unwrap(), 20_000_000);
        assert_eq!(parse_rate("20MHz").unwrap(), 20_000_000);
        assert_eq!(parse_rate("25 MS/s").unwrap(), 25_000_000);
        assert_eq!(parse_rate("500kHz").unwrap(), 500_000);
        assert_eq!(parse_rate("1.5M").unwrap(), 1_500_000);
        assert!(parse_rate("0").is_err());
        assert!(parse_rate("-10M").is_err());
        assert!(parse_rate("bogus").is_err());

        assert!((parse_duration_s("20ms").unwrap() - 0.02).abs() < 1e-12);
        assert!((parse_duration_s("500us").unwrap() - 500e-6).abs() < 1e-12);
        assert!((parse_duration_s("250µs").unwrap() - 250e-6).abs() < 1e-12);
        assert!((parse_duration_s("100ns").unwrap() - 100e-9).abs() < 1e-12);
        assert!((parse_duration_s("1.5s").unwrap() - 1.5).abs() < 1e-12);
        assert!((parse_duration_s("0.25").unwrap() - 0.25).abs() < 1e-12);
        assert!(parse_duration_s("0ms").is_err());
        assert!(parse_duration_s("-5ms").is_err());
    }

    #[test]
    fn parses_triggers_and_pulse_triggers() {
        let terms = parse_trigger_terms(&["D0=falling,5:high".into(), "d6=rising".into()]).unwrap();
        assert_eq!(terms.len(), 3);
        assert_eq!((terms[0].channel, terms[0].condition), (0, Condition::Falling));
        assert_eq!((terms[1].channel, terms[1].condition), (5, Condition::High));
        assert_eq!((terms[2].channel, terms[2].condition), (6, Condition::Rising));
        assert_eq!(parse_trigger_terms(&["D63=rising".into()]).unwrap()[0].channel, 63);
        assert!(parse_trigger_terms(&["D64=rising".into()]).is_err());
        assert!(parse_trigger_terms(&["D0=bogus".into()]).is_err());

        let pt = parse_pulse_trigger("D2:low:greater:25us").unwrap();
        assert_eq!(pt.channel, 2);
        assert!(!pt.high);
        assert_eq!(pt.mode, PulseMode::Greater);
        assert!((pt.duration_s - 25e-6).abs() < 1e-12);
    }

    #[test]
    fn decoder_config_resolves_probe_names_and_validates_bounds() {
        let names: Vec<String> = vec!["SCL".into(), "SDA".into(), "SCK".into(), "MOSI".into()];

        let list = load_decoder_configs(
            &[
                r#"{"kind":"i2c","scl":"scl","sda":"SDA","format":"hex"}"#.into(),
                r#"[{"kind":"spi","clk":"SCK","mosi":"MOSI","miso":null,"cs":"D3"}]"#.into(),
                r#"{"decoders":[{"kind":"parallel","channels":["SCL","SDA",2]}]}"#.into(),
            ],
            &names,
            4,
        )
        .unwrap();
        assert_eq!(list.len(), 3);
        match &list[0] {
            DecoderConfig::I2c(c) => {
                assert_eq!(c.scl, 0);
                assert_eq!(c.sda, 1);
            }
            other => panic!("expected i2c, got {other:?}"),
        }
        match &list[1] {
            DecoderConfig::Spi(c) => {
                assert_eq!(c.clk, 2);
                assert_eq!(c.mosi, Some(3));
                assert_eq!(c.miso, None);
                assert_eq!(c.cs, Some(3));
            }
            other => panic!("expected spi, got {other:?}"),
        }
        match &list[2] {
            DecoderConfig::Parallel(c) => assert_eq!(c.channels, vec![0, 1, 2]),
            other => panic!("expected parallel, got {other:?}"),
        }

        // Out-of-range integer channel index must fail cleanly.
        let err_oob = load_decoder_configs(&[r#"{"kind":"i2c","scl":20,"sda":1}"#.into()], &names, 4).unwrap_err();
        assert!(err_oob.0.contains("out of range"), "{err_oob}");

        // Unknown probe name must fail cleanly.
        let err_name = load_decoder_configs(&[r#"{"kind":"i2c","scl":"NOPE","sda":1}"#.into()], &names, 4).unwrap_err();
        assert!(err_name.0.contains("NOPE"), "{err_name}");

        // Defaulted channel index beyond capture channel count must fail cleanly.
        let err_def = load_decoder_configs(&[r#"{"kind":"i2c"}"#.into()], &["ONLY".into()], 1).unwrap_err();
        assert!(err_def.0.contains("out of range"), "{err_def}");
    }
}
