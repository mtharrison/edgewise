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
        DecoderConfig::Timing(c) => {
            check(c.data, "data")?;
            check_opt(c.secondary, "secondary")
        }
        DecoderConfig::UsbSignalling(c) => {
            check(c.dp, "dp")?;
            check(c.dm, "dm")
        }
        DecoderConfig::Jtag(c) => {
            check(c.tck, "tck")?;
            check(c.tms, "tms")?;
            check_opt(c.tdi, "tdi")?;
            check_opt(c.tdo, "tdo")?;
            check_opt(c.trst, "trst")?;
            check_opt(c.srst, "srst")
        }
        DecoderConfig::Dcf77(c) => check(c.channel, "channel"),
        DecoderConfig::ModbusRtu(c) => {
            check(c.channel, "channel")?;
            check_opt(c.tx, "tx")
        }
        DecoderConfig::SdCardSd(c) => {
            check(c.clk, "clk")?;
            check(c.cmd, "cmd")?;
            check_opt(c.dat0, "dat0")?;
            check_opt(c.dat1, "dat1")?;
            check_opt(c.dat2, "dat2")?;
            check_opt(c.dat3, "dat3")
        }
        DecoderConfig::Dmx512(c) => check(c.channel, "channel"),
        DecoderConfig::IrNec(c) => check(c.channel, "channel"),
        DecoderConfig::IrRc5(c) => check(c.channel, "channel"),
        DecoderConfig::IrRc6(c) => check(c.channel, "channel"),
        DecoderConfig::Ps2(c) => {
            check(c.clk, "clk")?;
            check(c.data, "data")
        }
        DecoderConfig::Wiegand(c) => {
            check(c.d0, "d0")?;
            check(c.d1, "d1")
        }
        DecoderConfig::SevenSegment(c) => {
            check(c.a, "a")?;
            check(c.b, "b")?;
            check(c.c, "c")?;
            check(c.d, "d")?;
            check(c.e, "e")?;
            check(c.f, "f")?;
            check(c.g, "g")?;
            check_opt(c.dp, "dp")
        }
        DecoderConfig::Swd(c) => {
            check(c.swclk, "swclk")?;
            check(c.swdio, "swdio")
        }
        DecoderConfig::Lin(c) => check(c.channel, "channel"),
        DecoderConfig::Mdio(c) => {
            check(c.mdc, "mdc")?;
            check(c.mdio, "mdio")
        }
        #[allow(unreachable_patterns)]
        _ => Ok(()),
    }
}

/// A parsed native decoder configuration together with its optional explicit `id`
/// and resolved 0-based `parent_index` within the loaded `--config` list.
#[derive(Clone, Debug)]
pub struct DecoderSpec {
    pub id: Option<u32>,
    pub parent_index: Option<usize>,
    pub config: DecoderConfig,
}

struct RawDecoderSpec {
    id: Option<u32>,
    parent_index: Option<usize>,
    parent_id: Option<u32>,
    config: DecoderConfig,
    ctx: String,
}

fn parse_optional_u32_field(
    map: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    remove: bool,
    ctx: &str,
) -> Result<Option<u32>, CliError> {
    let val = if remove {
        map.remove(key)
    } else {
        map.get(key).cloned()
    };
    let Some(v) = val else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let Some(n) = v.as_u64().and_then(|x| u32::try_from(x).ok()) else {
        return Err(CliError(format!(
            "Invalid '{key}' in {ctx}: expected a non-negative integer"
        )));
    };
    Ok(Some(n))
}

fn parse_single_decoder_spec(
    value: serde_json::Value,
    channel_names: &[String],
    channel_count: usize,
    ctx: &str,
) -> Result<RawDecoderSpec, CliError> {
    let serde_json::Value::Object(mut map) = value else {
        return Err(CliError(format!("Invalid decoder config in {ctx}: expected a JSON object")));
    };
    let id = parse_optional_u32_field(&mut map, "id", true, ctx)?;
    let parent_index = parse_optional_u32_field(&mut map, "parentIndex", true, ctx)?.map(|n| n as usize);
    let parent_id = parse_optional_u32_field(&mut map, "parentId", false, ctx)?;

    let kind = map
        .get("kind")
        .and_then(|v| v.as_str())
        .map(|s| s.to_ascii_lowercase());
    match kind.as_deref() {
        Some("uart") | Some("modbus_rtu") | Some("modbusrtu") => {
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
        Some("can")
        | Some("onewire")
        | Some("ws2812")
        | Some("pwm")
        | Some("dcf77")
        | Some("dmx512")
        | Some("ir_nec")
        | Some("irnec")
        | Some("ir_rc5")
        | Some("irrc5")
        | Some("ir_rc6")
        | Some("irrc6")
        | Some("lin") => {
            resolve_channel_field(&mut map, "channel", channel_names, channel_count, ctx)?;
        }
        Some("timing") => {
            resolve_channel_field(&mut map, "data", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "channel", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "secondary", channel_names, channel_count, ctx)?;
        }
        Some("sdcard_sd") | Some("sdcardsd") => {
            resolve_channel_field(&mut map, "clk", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "cmd", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "dat0", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "dat1", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "dat2", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "dat3", channel_names, channel_count, ctx)?;
        }
        Some("ps2") => {
            resolve_channel_field(&mut map, "clk", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "data", channel_names, channel_count, ctx)?;
        }
        Some("wiegand") => {
            resolve_channel_field(&mut map, "d0", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "d1", channel_names, channel_count, ctx)?;
        }
        Some("seven_segment") | Some("sevensegment") | Some("7seg") => {
            for pin in ["a", "b", "c", "d", "e", "f", "g", "dp"] {
                resolve_channel_field(&mut map, pin, channel_names, channel_count, ctx)?;
            }
        }
        Some("swd") => {
            resolve_channel_field(&mut map, "swclk", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "swdio", channel_names, channel_count, ctx)?;
        }
        Some("mdio") => {
            resolve_channel_field(&mut map, "mdc", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "mdio", channel_names, channel_count, ctx)?;
        }
        Some("jtag") => {
            resolve_channel_field(&mut map, "tck", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "tms", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "tdi", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "tdo", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "trst", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "srst", channel_names, channel_count, ctx)?;
        }
        Some("i2s") => {
            resolve_channel_field(&mut map, "sck", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "ws", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "sd", channel_names, channel_count, ctx)?;
        }
        Some("usb_signalling") | Some("usbsignalling") => {
            resolve_channel_field(&mut map, "dp", channel_names, channel_count, ctx)?;
            resolve_channel_field(&mut map, "dm", channel_names, channel_count, ctx)?;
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
    let effective_parent_id = parent_id.or_else(|| cfg.parent_id());
    Ok(RawDecoderSpec {
        id,
        parent_index,
        parent_id: effective_parent_id,
        config: cfg,
        ctx: ctx.to_string(),
    })
}

/// Resolve `parentIndex` / `parentId` links across a list of `(explicit_id, parent_index, parent_id)`
/// entries into validated 0-based parent indices, rejecting self-references, missing targets,
/// duplicate explicit IDs, and cycles.
pub fn resolve_parent_links(
    entries: &[(Option<u32>, Option<usize>, Option<u32>)],
) -> Result<Vec<Option<usize>>, CliError> {
    let n = entries.len();
    let mut id_to_idx = std::collections::HashMap::<u32, usize>::new();
    for (i, &(id, _, _)) in entries.iter().enumerate() {
        if let Some(explicit_id) = id {
            if id_to_idx.insert(explicit_id, i).is_some() {
                return Err(CliError(format!(
                    "Duplicate decoder config id {explicit_id} (at index #{i})"
                )));
            }
        }
    }
    let has_explicit_ids = !id_to_idx.is_empty();
    let any_zero_parent_id = entries.iter().any(|&(_, _, pid)| pid == Some(0));

    let mut resolved = Vec::with_capacity(n);
    for (i, &(_, parent_index, parent_id)) in entries.iter().enumerate() {
        let target = if let Some(pidx) = parent_index {
            if pidx >= n {
                return Err(CliError(format!(
                    "Decoder config #{i} has parentIndex {pidx} out of range (0..{n})"
                )));
            }
            if pidx == i {
                return Err(CliError(format!(
                    "Decoder config #{i} cannot reference itself via parentIndex"
                )));
            }
            Some(pidx)
        } else if let Some(pid) = parent_id {
            let pidx = if has_explicit_ids {
                *id_to_idx.get(&pid).ok_or_else(|| {
                    CliError(format!(
                        "Decoder config #{i} references unknown parentId {pid}"
                    ))
                })?
            } else if any_zero_parent_id {
                let idx = pid as usize;
                if idx >= n {
                    return Err(CliError(format!(
                        "Decoder config #{i} has parentId {pid} out of range (0..{n})"
                    )));
                }
                idx
            } else if pid >= 1 && (pid as usize) <= n && (pid as usize) - 1 != i {
                (pid as usize) - 1
            } else if (pid as usize) < n && (pid as usize) != i {
                pid as usize
            } else {
                return Err(CliError(format!(
                    "Decoder config #{i} has invalid parentId {pid} (no matching parent decoder)"
                )));
            };
            if pidx == i {
                return Err(CliError(format!(
                    "Decoder config #{i} cannot reference itself via parentId"
                )));
            }
            Some(pidx)
        } else {
            None
        };
        resolved.push(target);
    }

    // Validate acyclicity right away so callers get immediate parse-time errors on cycles.
    topological_order(&resolved)?;
    Ok(resolved)
}

/// Compute a deterministic topological execution order for a forest/DAG of decoders
/// where `parents[i]` is the optional 0-based parent index of decoder `i`.
pub fn topological_order(parents: &[Option<usize>]) -> Result<Vec<usize>, CliError> {
    let n = parents.len();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indegree = vec![0usize; n];
    for (i, &p) in parents.iter().enumerate() {
        if let Some(pidx) = p {
            if pidx >= n {
                return Err(CliError(format!("Parent index {pidx} out of range (0..{n})")));
            }
            children[pidx].push(i);
            indegree[i] += 1;
        }
    }
    let mut queue: std::collections::VecDeque<usize> = (0..n).filter(|&i| indegree[i] == 0).collect();
    let mut order = Vec::with_capacity(n);
    while let Some(u) = queue.pop_front() {
        order.push(u);
        for &v in &children[u] {
            indegree[v] -= 1;
            if indegree[v] == 0 {
                queue.push_back(v);
            }
        }
    }
    if order.len() != n {
        return Err(CliError(
            "Circular parent dependency detected in stacked decoder configs".into(),
        ));
    }
    Ok(order)
}

/// Parse one or more decoder config arguments (file paths or inline JSON),
/// resolving numeric indices or probe names, validating channel bounds, and
/// resolving stacked `parentIndex` / `parentId` references across the list.
pub fn load_decoder_specs(
    inputs: &[String],
    channel_names: &[String],
    channel_count: usize,
) -> Result<Vec<DecoderSpec>, CliError> {
    let mut raw_specs = Vec::new();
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
                    raw_specs.push(parse_single_decoder_spec(item, channel_names, channel_count, &ctx)?);
                }
            }
            serde_json::Value::Object(mut map) => {
                if let Some(decs) = map.remove("decoders") {
                    let serde_json::Value::Array(arr) = decs else {
                        return Err(CliError(format!("Invalid 'decoders' array in {label}: expected an array")));
                    };
                    for (i, item) in arr.into_iter().enumerate() {
                        let ctx = format!("decoder config #{i} in {label}");
                        raw_specs.push(parse_single_decoder_spec(item, channel_names, channel_count, &ctx)?);
                    }
                } else {
                    let ctx = format!("decoder config in {label}");
                    raw_specs.push(parse_single_decoder_spec(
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
    if raw_specs.is_empty() && !inputs.is_empty() {
        return Err(CliError("Decoder config contained 0 decoders".into()));
    }

    let link_inputs: Vec<(Option<u32>, Option<usize>, Option<u32>)> = raw_specs
        .iter()
        .map(|s| (s.id, s.parent_index, s.parent_id))
        .collect();
    let resolved_parents = resolve_parent_links(&link_inputs)?;

    // Validate stacked protocol compatibility and required parent links.
    for (i, (spec, &pidx)) in raw_specs.iter().zip(resolved_parents.iter()).enumerate() {
        if spec.config.is_stacked() {
            let Some(parent_i) = pidx else {
                return Err(CliError(format!(
                    "Stacked {} in {} requires 'parentIndex' or 'parentId' referencing a parent decoder",
                    spec.config.kind_name(),
                    spec.ctx
                )));
            };
            if let (Some(need), Some(got)) = (
                spec.config.input_protocol(),
                raw_specs[parent_i].config.output_protocol(),
            ) {
                if need != got {
                    return Err(CliError(format!(
                        "Decoder #{i} ({}) expects input protocol '{need}', but parent #{parent_i} ({}) outputs '{got}'",
                        spec.config.kind_name(),
                        raw_specs[parent_i].config.kind_name()
                    )));
                }
            }
        }
    }

    let out = raw_specs
        .into_iter()
        .zip(resolved_parents)
        .map(|(mut spec, parent_index)| {
            if let Some(pidx) = parent_index {
                spec.config.set_parent_id(pidx as u32);
            }
            DecoderSpec {
                id: spec.id,
                parent_index,
                config: spec.config,
            }
        })
        .collect();
    Ok(out)
}

/// Parse one or more decoder config arguments (file paths or inline JSON),
/// resolving numeric indices or probe names and validating channel bounds.
/// Each JSON document may be a single DecoderConfig, an array of DecoderConfig,
/// or an object `{ "decoders": [ ... ] }`.
#[allow(dead_code)]
pub fn load_decoder_configs(
    inputs: &[String],
    channel_names: &[String],
    channel_count: usize,
) -> Result<Vec<DecoderConfig>, CliError> {
    Ok(load_decoder_specs(inputs, channel_names, channel_count)?
        .into_iter()
        .map(|s| s.config)
        .collect())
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

        // JTAG and DCF77 probe-name resolution + optional channels.
        let jtag_names: Vec<String> = vec![
            "TRST".into(),
            "TDI".into(),
            "TMS".into(),
            "TCK".into(),
            "TDO".into(),
            "RST".into(),
            "DATA".into(),
        ];
        let extra = load_decoder_configs(
            &[
                r#"{"kind":"jtag","tck":"TCK","tms":"TMS","tdi":"TDI","tdo":"TDO","trst":"TRST","srst":"RST"}"#.into(),
                r#"{"kind":"dcf77","channel":"DATA"}"#.into(),
            ],
            &jtag_names,
            7,
        )
        .unwrap();
        assert_eq!(extra.len(), 2);
        match &extra[0] {
            DecoderConfig::Jtag(c) => {
                assert_eq!((c.tck, c.tms, c.tdi, c.tdo, c.trst, c.srst), (3, 2, Some(1), Some(4), Some(0), Some(5)));
            }
            other => panic!("expected jtag, got {other:?}"),
        }
        match &extra[1] {
            DecoderConfig::Dcf77(c) => assert_eq!(c.channel, 6),
            other => panic!("expected dcf77, got {other:?}"),
        }

        // Modbus RTU, SD Card (SD), DMX512 probe-name resolution + stacked spi -> sdcard_spi.
        let ind_names: Vec<String> = vec![
            "RX".into(),
            "TX".into(),
            "CLK".into(),
            "CMD".into(),
            "DAT0".into(),
            "DAT1".into(),
            "DAT2".into(),
            "DAT3".into(),
            "DMX+".into(),
        ];
        let ind = load_decoder_specs(
            &[r#"[
                {"kind":"modbus_rtu","channel":"RX","tx":"TX","baud":19200,"parity":"even","invert":true},
                {"kind":"sdcard_sd","clk":"CLK","cmd":"CMD","dat0":"DAT0","dat1":"DAT1","dat2":"DAT2","dat3":"DAT3"},
                {"kind":"dmx512","channel":"DMX+","invert":false},
                {"kind":"spi","clk":"CLK","mosi":"TX","miso":"RX","cs":"CMD"},
                {"kind":"sdcard_spi","parentIndex":3,"blockLen":512}
            ]"#
            .into()],
            &ind_names,
            9,
        )
        .unwrap();
        assert_eq!(ind.len(), 5);
        match &ind[0].config {
            DecoderConfig::ModbusRtu(c) => assert_eq!((c.channel, c.tx, c.invert), (0, Some(1), true)),
            other => panic!("expected modbus_rtu, got {other:?}"),
        }
        match &ind[1].config {
            DecoderConfig::SdCardSd(c) => {
                assert_eq!((c.clk, c.cmd, c.dat0, c.dat1, c.dat2, c.dat3), (2, 3, Some(4), Some(5), Some(6), Some(7)));
            }
            other => panic!("expected sdcard_sd, got {other:?}"),
        }
        match &ind[2].config {
            DecoderConfig::Dmx512(c) => assert_eq!(c.channel, 8),
            other => panic!("expected dmx512, got {other:?}"),
        }
        assert_eq!(ind[4].parent_index, Some(3));
        assert!(matches!(ind[4].config, DecoderConfig::SdCardSpi(_)));

        // Protocol mismatch: stacking sdcard_spi onto modbus_rtu or i2c must fail cleanly.
        let bad_stack = load_decoder_specs(
            &[r#"[{"kind":"i2c","scl":"CLK","sda":"CMD"},{"kind":"sdcard_spi","parentIndex":0}]"#.into()],
            &ind_names,
            9,
        )
        .unwrap_err();
        assert!(bad_stack.0.contains("expects input protocol 'spi'"), "{bad_stack}");

        // Probe-name resolution for IR NEC/RC-5/RC-6, PS/2, Wiegand, and 7-segment.
        let ir_names: Vec<String> = ["A", "B", "C", "D", "E", "F", "G", "DP", "IR", "CLK", "DATA", "D0", "D1"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let ir_periph = load_decoder_configs(
            &[r#"[
                {"kind":"ir_nec","channel":"IR","mode":"extended"},
                {"kind":"ir_rc5","channel":"IR","extended":true},
                {"kind":"ir_rc6","channel":"IR"},
                {"kind":"ps2","clk":"CLK","data":"DATA"},
                {"kind":"wiegand","d0":"D0","d1":"D1","bitTimeoutMs":30},
                {"kind":"seven_segment","a":"A","b":"B","c":"C","d":"D","e":"E","f":"F","g":"G","dp":"DP","activeLow":true}
            ]"#
            .into()],
            &ir_names,
            ir_names.len(),
        )
        .unwrap();
        assert_eq!(ir_periph.len(), 6);
        match &ir_periph[0] {
            DecoderConfig::IrNec(c) => assert_eq!(c.channel, 8),
            other => panic!("expected ir_nec, got {other:?}"),
        }
        match &ir_periph[1] {
            DecoderConfig::IrRc5(c) => assert_eq!(c.channel, 8),
            other => panic!("expected ir_rc5, got {other:?}"),
        }
        match &ir_periph[2] {
            DecoderConfig::IrRc6(c) => assert_eq!(c.channel, 8),
            other => panic!("expected ir_rc6, got {other:?}"),
        }
        match &ir_periph[3] {
            DecoderConfig::Ps2(c) => assert_eq!((c.clk, c.data), (9, 10)),
            other => panic!("expected ps2, got {other:?}"),
        }
        match &ir_periph[4] {
            DecoderConfig::Wiegand(c) => assert_eq!((c.d0, c.d1), (11, 12)),
            other => panic!("expected wiegand, got {other:?}"),
        }
        match &ir_periph[5] {
            DecoderConfig::SevenSegment(c) => {
                assert_eq!((c.a, c.b, c.c, c.d, c.e, c.f, c.g, c.dp, c.active_low), (0, 1, 2, 3, 4, 5, 6, Some(7), true));
            }
            other => panic!("expected seven_segment, got {other:?}"),
        }

        // SWD, LIN, and MDIO probe-name resolution.
        let debug_auto_names: Vec<String> = vec![
            "SWDIO".into(),
            "SWCLK".into(),
            "LIN-Bus".into(),
            "MDC".into(),
            "MDIO".into(),
        ];
        let dbg_cfgs = load_decoder_configs(
            &[
                r#"{"kind":"swd","swclk":"SWCLK","swdio":"SWDIO"}"#.into(),
                r#"{"kind":"lin","channel":"LIN-Bus","baud":19200,"version":"2"}"#.into(),
                r#"{"kind":"mdio","mdc":"MDC","mdio":"MDIO","minPreamble":32}"#.into(),
            ],
            &debug_auto_names,
            5,
        )
        .unwrap();
        assert_eq!(dbg_cfgs.len(), 3);
        match &dbg_cfgs[0] {
            DecoderConfig::Swd(c) => assert_eq!((c.swclk, c.swdio), (1, 0)),
            other => panic!("expected swd, got {other:?}"),
        }
        match &dbg_cfgs[1] {
            DecoderConfig::Lin(c) => assert_eq!((c.channel, c.baud as u64), (2, 19200)),
            other => panic!("expected lin, got {other:?}"),
        }
        match &dbg_cfgs[2] {
            DecoderConfig::Mdio(c) => assert_eq!((c.mdc, c.mdio, c.min_preamble), (3, 4, 32)),
            other => panic!("expected mdio, got {other:?}"),
        }

        // Defaulted channel index beyond capture channel count must fail cleanly.
        let err_def = load_decoder_configs(&[r#"{"kind":"i2c"}"#.into()], &["ONLY".into()], 1).unwrap_err();
        assert!(err_def.0.contains("out of range"), "{err_def}");

        // Timing decoder probe-name resolution, optional secondary channel, and options.
        let timing_cfgs = load_decoder_configs(
            &[
                r#"{"kind":"timing","data":"SCK","secondary":"MOSI","edge":"both","avgWindow":0,"jitterWarnPct":5.0}"#.into(),
                r#"{"kind":"timing","data":"SCL"}"#.into(),
            ],
            &names,
            4,
        )
        .unwrap();
        assert_eq!(timing_cfgs.len(), 2);
        match &timing_cfgs[0] {
            DecoderConfig::Timing(c) => {
                assert_eq!(c.data, 2);
                assert_eq!(c.secondary, Some(3));
                assert_eq!(c.edge, logic_core::decoders::TimingEdge::Both);
                assert_eq!(c.avg_window, 0);
                assert_eq!(c.jitter_warn_pct, Some(5.0));
            }
            other => panic!("expected timing, got {other:?}"),
        }
        match &timing_cfgs[1] {
            DecoderConfig::Timing(c) => {
                assert_eq!(c.data, 0);
                assert_eq!(c.secondary, None);
                assert_eq!(c.edge, logic_core::decoders::TimingEdge::Rising);
                assert_eq!(c.avg_window, 16);
                assert_eq!(c.jitter_warn_pct, None);
            }
            other => panic!("expected timing, got {other:?}"),
        }
        let err_timing_oob = load_decoder_configs(&[r#"{"kind":"timing","data":0,"secondary":9}"#.into()], &names, 4).unwrap_err();
        assert!(err_timing_oob.0.contains("out of range"), "{err_timing_oob}");
    }

    #[test]
    fn resolves_stacked_parent_links_and_detects_cycles() {
        // 0-based parentIndex (including 3-level chain declared out-of-order)
        let parents = resolve_parent_links(&[
            (None, Some(1), None), // lvl 2 -> lvl 1
            (None, Some(2), None), // lvl 1 -> root
            (None, None, None),    // root
        ])
        .unwrap();
        assert_eq!(parents, vec![Some(1), Some(2), None]);
        assert_eq!(topological_order(&parents).unwrap(), vec![2, 1, 0]);

        // Explicit id + parentId
        let by_id = resolve_parent_links(&[
            (Some(10), None, None),
            (Some(20), None, Some(10)),
            (Some(30), None, Some(20)),
        ])
        .unwrap();
        assert_eq!(by_id, vec![None, Some(0), Some(1)]);

        // 0-based parentId without explicit ids
        let zero_based = resolve_parent_links(&[
            (None, None, None),
            (None, None, Some(0)),
            (None, None, Some(1)),
        ])
        .unwrap();
        assert_eq!(zero_based, vec![None, Some(0), Some(1)]);

        // 1-based parentId without explicit ids (matches saved session / engine IDs)
        let one_based = resolve_parent_links(&[
            (None, None, None),
            (None, None, Some(1)),
            (None, None, Some(2)),
        ])
        .unwrap();
        assert_eq!(one_based, vec![None, Some(0), Some(1)]);

        // Cycle detection
        assert!(resolve_parent_links(&[(None, Some(1), None), (None, Some(0), None)]).is_err());
        // Self-reference rejected
        assert!(resolve_parent_links(&[(None, Some(0), None)]).is_err());
        // Out-of-range parentIndex rejected
        assert!(resolve_parent_links(&[(None, None, None), (None, Some(5), None)]).is_err());
        // Unknown explicit parentId rejected
        assert!(resolve_parent_links(&[(Some(1), None, None), (Some(2), None, Some(99))]).is_err());
        // Duplicate explicit id rejected
        assert!(resolve_parent_links(&[(Some(1), None, None), (Some(1), None, None)]).is_err());
    }

    #[test]
    fn loads_three_level_i2c_i2cfilter_edid_config_and_rejects_protocol_mismatch() {
        let names = vec!["SCL".into(), "SDA".into()];
        let specs = load_decoder_specs(
            &[r#"[
                {"kind":"i2c","scl":"SCL","sda":"SDA"},
                {"kind":"i2cfilter","parentIndex":0,"address":80,"direction":"both"},
                {"kind":"edid","parentIndex":1}
            ]"#
            .into()],
            &names,
            2,
        )
        .unwrap();
        assert_eq!(specs.len(), 3);
        assert_eq!(specs[0].parent_index, None);
        assert_eq!(specs[1].parent_index, Some(0));
        assert_eq!(specs[2].parent_index, Some(1));

        // Mismatched protocol (SPI Flash stacked on I2C) must be rejected cleanly.
        let err = load_decoder_specs(
            &[r#"[
                {"kind":"i2c","scl":0,"sda":1},
                {"kind":"spiflash","parentIndex":0}
            ]"#
            .into()],
            &names,
            2,
        )
        .unwrap_err();
        assert!(err.0.contains("expects input protocol 'spi'"), "{err}");
    }
}
