use crate::cli::{
    AnchorArg, CaptureArgs, CheckArgs, Cli, Command, DecodeArgs, DecodeFormat, DevicesArgs, DevicesFormat, DiffArgs,
    ReportArgs, TextOutputFormat,
};
use crate::format::{
    fmt_ns, fmt_rate, format_check_junit, format_check_markdown, format_decode_csv, format_devices_text,
    format_diff_junit, format_diff_markdown, CheckSummary, EvaluatedContract, RuleStatus,
};
use crate::io::{discover_firmware_dirs, emit_output, load_capture, load_capture_with_rate, write_text_file};
use crate::parse::{
    load_contracts, load_decoder_specs, parse_duration_s, parse_pulse_trigger, parse_rate, parse_trigger_terms,
    topological_order, DecoderSpec,
};
use crate::{CliError, CliOutcome};
use logic_core::analyze;
use logic_core::capture::{Snapshot, MAX_CHANNELS};
use logic_core::contracts::{self, TimingContractResult, TimingContractRule};
use logic_core::decoders::{self, class, Annotation, DecoderConfig, ProtocolFrame};
use logic_core::devices::{self, DeviceInfo};
use logic_core::diff::{self, DiffAnchor, ReferenceCapture, ReferenceDecoder};
use logic_core::engine::{AcqState, Engine, StartOptions};
use serde::Serialize;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn dispatch(cli: Cli) -> Result<CliOutcome, CliError> {
    match cli.command {
        Command::Capture(args) => cmd_capture(args),
        Command::Decode(args) => cmd_decode(args),
        Command::Check(args) => cmd_check(args),
        Command::Diff(args) => cmd_diff(args),
        Command::Report(args) => cmd_report(args),
        Command::Devices(args) => cmd_devices(args),
    }
}

// ---- shared helpers ----

fn decoder_label(cfg: &DecoderConfig, ch_names: &[String]) -> String {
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
        DecoderConfig::UsbSignalling(c) => format!("{kind} · {}/{} · {}", ch(c.dp), ch(c.dm), c.signalling),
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

fn decoder_label_with_parent(cfg: &DecoderConfig, parent_kind: Option<&str>, ch_names: &[String]) -> String {
    if cfg.is_stacked() {
        let extra = match cfg {
            DecoderConfig::I2cFilter(c) if c.address != 0 => format!(" · 0x{:02X}", c.address & 0x7F),
            DecoderConfig::SpiFlash(c) if !c.chip.trim().is_empty() => format!(" · {}", c.chip.trim()),
            _ => String::new(),
        };
        if let Some(pk) = parent_kind {
            return format!("{}{extra} · on {pk}", cfg.kind_name());
        }
        return format!("{}{extra}", cfg.kind_name());
    }
    decoder_label(cfg, ch_names)
}

fn primary_channel(cfg: &DecoderConfig) -> Option<u8> {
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
        DecoderConfig::UsbSignalling(c) => Some(c.dp),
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

fn remap_decoder_channels(cfg: &DecoderConfig, map: &[Option<u8>; MAX_CHANNELS]) -> Option<DecoderConfig> {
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
        DecoderConfig::UsbSignalling(c) => {
            let mut n = c.clone();
            n.dp = r(c.dp)?;
            n.dm = r(c.dm)?;
            DecoderConfig::UsbSignalling(n)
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

fn evaluate_rule_gate(
    res: TimingContractResult,
    strict: bool,
    fail_on_empty: bool,
) -> EvaluatedContract {
    let hard_fail = res.failed > 0 || res.unpaired > 0;
    let has_quant_warning = res.marginal > 0 || res.quantization_warning.is_some();
    let is_empty = res.total_pairs == 0 && res.unpaired == 0;

    let (status, failed_gate, failure_reason) = if hard_fail {
        let mut parts = Vec::new();
        if res.failed > 0 {
            parts.push(format!("{} failed pair(s)", res.failed));
        }
        if res.unpaired > 0 {
            parts.push(format!("{} unpaired edge(s)", res.unpaired));
        }
        if let Some(m) = res.worst_margin_ns {
            parts.push(format!("worst margin {}", fmt_ns(Some(m))));
        }
        (RuleStatus::Fail, true, Some(parts.join(", ")))
    } else if has_quant_warning {
        let msg = res
            .quantization_warning
            .clone()
            .unwrap_or_else(|| format!("{} marginal pair(s) within ±1 sample period", res.marginal));
        if strict {
            (RuleStatus::Fail, true, Some(format!("Strict mode quantization failure: {msg}")))
        } else {
            (RuleStatus::Warning, false, None)
        }
    } else if is_empty {
        if fail_on_empty {
            (
                RuleStatus::Fail,
                true,
                Some("Rule matched 0 edge pairs (--fail-on-empty)".into()),
            )
        } else {
            (RuleStatus::Empty, false, None)
        }
    } else {
        (RuleStatus::Pass, false, None)
    };

    EvaluatedContract {
        status,
        failed_gate,
        failure_reason,
        result: res,
    }
}

fn run_contracts_summary(
    file: &str,
    snap: &Snapshot,
    channels: &[String],
    rules: &[TimingContractRule],
    start_sample: Option<u64>,
    end_sample: Option<u64>,
    strict: bool,
    fail_on_empty: bool,
) -> CheckSummary {
    let raw_results = contracts::evaluate_timing_contracts(snap, rules, start_sample, end_sample);
    let results: Vec<EvaluatedContract> = raw_results
        .into_iter()
        .map(|r| evaluate_rule_gate(r, strict, fail_on_empty))
        .collect();
    let failed_rules = results.iter().filter(|e| e.failed_gate).count();
    let warning_rules = results.iter().filter(|e| e.status == RuleStatus::Warning).count();
    let empty_rules = results.iter().filter(|e| e.status == RuleStatus::Empty).count();
    let quantum_ns = if snap.meta.samplerate > 0 {
        1e9 / snap.meta.samplerate as f64
    } else {
        0.0
    };
    CheckSummary {
        file: file.to_string(),
        samplerate: snap.meta.samplerate,
        quantum_ns,
        samples: snap.len,
        channels: channels.to_vec(),
        strict,
        passed: failed_rules == 0,
        total_rules: results.len(),
        failed_rules,
        warning_rules,
        empty_rules,
        results,
    }
}

// ---- `edgewise devices` ----

fn cmd_devices(args: DevicesArgs) -> Result<CliOutcome, CliError> {
    let engine = Engine::new();
    engine.set_firmware_dirs(discover_firmware_dirs(&args.firmware_dirs));
    if let Some(p) = args.sigrok_path {
        engine.set_sigrok_path(Some(p));
    }
    let list = if args.rescan {
        engine.rescan_devices()
    } else {
        engine.list_devices()
    };
    match args.format {
        DevicesFormat::Json => {
            let text = serde_json::to_string_pretty(&list).map_err(|e| CliError(e.to_string()))?;
            emit_output(None, &text)?;
        }
        DevicesFormat::Text => {
            emit_output(None, &format_devices_text(&list))?;
        }
    }
    Ok(CliOutcome::Pass)
}

// ---- `edgewise capture` ----

fn resolve_device(
    engine: &Engine,
    requested: &str,
    rescan: bool,
    no_demo: bool,
) -> Result<DeviceInfo, CliError> {
    let req = requested.trim();
    if req.eq_ignore_ascii_case(devices::demo::ID) {
        return Ok(devices::demo::info());
    }

    if req.starts_with(devices::sump::ID_PREFIX) {
        let (port, baud_opt) = devices::sump::parse_device_spec(req).map_err(CliError)?;
        let baud = baud_opt.unwrap_or(devices::sump::DEFAULT_BAUD_RATE);
        return engine.connect_serial_device(&port, baud).map_err(CliError);
    }

    let mut list = if rescan || req.starts_with("sigrok:") {
        engine.rescan_devices()
    } else {
        engine.list_devices()
    };

    if req.eq_ignore_ascii_case("auto") {
        // Prefer ready physical hardware (native USB first, then sigrok).
        if let Some(dev) = list
            .iter()
            .find(|d| d.id != devices::demo::ID && d.missing_firmware.is_none())
            .cloned()
        {
            return Ok(dev);
        }
        // If any physical device was present but missing firmware, report that clearly if --no-demo.
        if no_demo {
            if let Some(unready) = list.iter().find(|d| d.id != devices::demo::ID) {
                if let Some(fw) = &unready.missing_firmware {
                    return Err(CliError(format!(
                        "Detected {} ({}) but required firmware '{fw}' is missing (pass --firmware-dir <DIR>)",
                        unready.name, unready.id
                    )));
                }
            }
            return Err(CliError(
                "No physical capture device found (remove --no-demo or pass --device demo to use the built-in demo device)"
                    .into(),
            ));
        }
        eprintln!("note: no ready physical hardware detected; falling back to built-in demo device");
        return Ok(devices::demo::info());
    }

    // Exact match first, then driver or prefix match (e.g. `fx2`, `saleae`, `sigrok:fx2lafw`).
    let matched = list
        .iter()
        .find(|d| d.id == req)
        .or_else(|| list.iter().find(|d| d.driver.eq_ignore_ascii_case(req)))
        .or_else(|| list.iter().find(|d| d.id.starts_with(req)))
        .cloned();

    // If not found and we hadn't rescanned sigrok yet, try rescanning once when the user asked for a non-native name.
    let dev = match matched {
        Some(d) => d,
        None if !rescan && !req.starts_with("fx2:") && !req.starts_with("saleae:") => {
            list = engine.rescan_devices();
            list.iter()
                .find(|d| d.id == req)
                .or_else(|| list.iter().find(|d| d.driver.eq_ignore_ascii_case(req)))
                .or_else(|| list.iter().find(|d| d.id.starts_with(req)))
                .cloned()
                .ok_or_else(|| {
                    let avail = list.iter().map(|d| d.id.as_str()).collect::<Vec<_>>().join(", ");
                    CliError(format!("Device '{req}' not found (available: {avail})"))
                })?
        }
        None => {
            let avail = list.iter().map(|d| d.id.as_str()).collect::<Vec<_>>().join(", ");
            return Err(CliError(format!("Device '{req}' not found (available: {avail})")));
        }
    };

    if let Some(fw) = &dev.missing_firmware {
        return Err(CliError(format!(
            "Device '{}' ({}) requires firmware '{}' which was not found in firmware directories (pass --firmware-dir <DIR>)",
            dev.name, dev.id, fw
        )));
    }
    Ok(dev)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CaptureSummaryJson {
    device_id: String,
    device_name: String,
    samplerate: u64,
    channels: usize,
    requested_samples: u64,
    captured_samples: u64,
    duration_s: f64,
    trigger_sample: Option<u64>,
    elapsed_ms: u64,
    output: String,
}

fn cmd_capture(args: CaptureArgs) -> Result<CliOutcome, CliError> {
    if !(0.0..=0.99).contains(&args.pretrigger) || !args.pretrigger.is_finite() {
        return Err(CliError(format!(
            "Invalid --pretrigger {} (expected 0.0..=0.99)",
            args.pretrigger
        )));
    }

    let engine = Engine::new();
    engine.set_firmware_dirs(discover_firmware_dirs(&args.firmware_dirs));
    if let Some(p) = args.sigrok_path {
        engine.set_sigrok_path(Some(p));
    }

    let dev = resolve_device(&engine, &args.device, args.rescan, args.no_demo)?;

    let samplerate = match &args.rate {
        Some(r) => parse_rate(r)?,
        None => dev.default_samplerate,
    };

    let mut sample_limit = match (args.samples, &args.duration) {
        (Some(n), _) => {
            if n == 0 {
                return Err(CliError("--samples must be > 0".into()));
            }
            n
        }
        (None, Some(dur)) => {
            let secs = parse_duration_s(dur)?;
            ((secs * samplerate as f64).round() as u64).max(1)
        }
        (None, None) => {
            if let Some(max) = dev.max_samples {
                max.max(1)
            } else {
                // Default to 100 ms capture if neither --duration nor --samples is specified.
                ((0.1 * samplerate as f64).round() as u64).max(1)
            }
        }
    };

    if let Some(max) = dev.max_samples {
        let adjusted = if dev.driver == devices::sump::DRIVER_NAME {
            devices::sump::compute_target_samples(sample_limit, max) as u64
        } else {
            sample_limit.min(max).max(1)
        };
        if adjusted != sample_limit {
            eprintln!(
                "note: device '{}' supports {} samples (max {}); adjusting capture from {} to {} samples",
                dev.name,
                if dev.driver == devices::sump::DRIVER_NAME {
                    "multiples of 4"
                } else {
                    "bounded"
                },
                max,
                sample_limit,
                adjusted
            );
            sample_limit = adjusted;
        }
    }

    let trigger = parse_trigger_terms(&args.triggers)?;
    let pulse_trigger = match &args.pulse_trigger {
        Some(spec) => Some(parse_pulse_trigger(spec)?),
        None => None,
    };

    let expected_dur_s = sample_limit as f64 / samplerate.max(1) as f64;
    let timeout_s = match &args.timeout {
        Some(t) => parse_duration_s(t)?,
        None => expected_dur_s + 15.0,
    };
    let timeout = Duration::from_secs_f64(timeout_s.max(1.0));

    let started = Instant::now();
    engine
        .start(StartOptions {
            device_id: dev.id.clone(),
            samplerate,
            sample_limit,
            trigger,
            pulse_trigger,
            pretrigger: args.pretrigger,
            pretrigger_time: 0.1,
            voltage_threshold: args.threshold,
        })
        .map_err(CliError)?;

    let final_status = loop {
        let st = engine.status();
        match st.state {
            AcqState::Done | AcqState::Error => break st,
            _ => {
                if started.elapsed() > timeout {
                    let wait_state = st.state.clone();
                    engine.stop();
                    return Err(CliError(format!(
                        "Capture timed out after {:.2}s (state: {:?}, captured {} of {} samples)",
                        started.elapsed().as_secs_f64(),
                        wait_state,
                        st.samples,
                        sample_limit
                    )));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };

    engine.stop();

    if final_status.state == AcqState::Error {
        let msg = if final_status.message.is_empty() {
            "Acquisition failed with an unknown device error".to_string()
        } else {
            final_status.message.clone()
        };
        return Err(CliError(msg));
    }

    let snap = engine.snapshot();
    if snap.len == 0 {
        if !final_status.message.is_empty() {
            return Err(CliError(final_status.message));
        }
        return Err(CliError("Capture finished with 0 samples".into()));
    }
    if snap.len < sample_limit {
        return Err(CliError(format!(
            "Capture ended prematurely: received {} of {} requested samples (possible USB stall or buffer drop)",
            snap.len, sample_limit
        )));
    }

    let names: Vec<String> = match &args.channels {
        Some(raw) => {
            let parsed: Vec<String> = raw.split(',').map(|s| s.trim().to_string()).collect();
            (0..snap.meta.channels)
                .map(|i| {
                    parsed
                        .get(i)
                        .filter(|s| !s.is_empty())
                        .cloned()
                        .unwrap_or_else(|| format!("D{i}"))
                })
                .collect()
        }
        None => (0..snap.meta.channels).map(|i| format!("D{i}")).collect(),
    };

    if let Some(parent) = args.output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| CliError(format!("Creating directory {}: {e}", parent.display())))?;
        }
    }

    let is_vcd = args
        .output
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("vcd"));
    if is_vcd {
        logic_core::formats::export_vcd(&snap, &names, &args.output).map_err(CliError)?;
    } else {
        logic_core::formats::save_sr(&snap, &names, &args.output).map_err(CliError)?;
    }

    let summary = CaptureSummaryJson {
        device_id: dev.id.clone(),
        device_name: dev.name.clone(),
        samplerate: snap.meta.samplerate,
        channels: snap.meta.channels,
        requested_samples: sample_limit,
        captured_samples: snap.len,
        duration_s: snap.len as f64 / snap.meta.samplerate.max(1) as f64,
        trigger_sample: snap.meta.trigger,
        elapsed_ms: started.elapsed().as_millis() as u64,
        output: args.output.display().to_string(),
    };

    if args.json {
        let text = serde_json::to_string_pretty(&summary).map_err(|e| CliError(e.to_string()))?;
        emit_output(None, &text)?;
    } else {
        let trig = summary
            .trigger_sample
            .map(|t| format!(", trigger at sample {t}"))
            .unwrap_or_default();
        emit_output(
            None,
            &format!(
                "Captured {} samples ({:.3} ms @ {}, {} ch{}) from {} -> {}",
                summary.captured_samples,
                summary.duration_s * 1e3,
                fmt_rate(summary.samplerate),
                summary.channels,
                trig,
                summary.device_id,
                summary.output
            ),
        )?;
    }

    Ok(CliOutcome::Pass)
}

// ---- `edgewise decode` ----

struct DecodedRun {
    kind: String,
    label: String,
    confidence: Option<u8>,
    parent_index: Option<usize>,
    config: DecoderConfig,
    row_names: Vec<String>,
    rows: Vec<Vec<Annotation>>,
}

/// Execute a list of decoder nodes in topological parent-before-child order,
/// forwarding each parent's emitted `ProtocolFrame`s to its stacked child(ren).
pub(crate) fn run_decoder_graph<T, F>(
    nodes: &[(Option<usize>, T)],
    mut run_node: F,
) -> Result<Vec<(Vec<Vec<Annotation>>, Vec<ProtocolFrame>)>, CliError>
where
    F: FnMut(usize, &T, Option<&[ProtocolFrame]>) -> (Vec<Vec<Annotation>>, Vec<ProtocolFrame>),
{
    let parents: Vec<Option<usize>> = nodes.iter().map(|(p, _)| *p).collect();
    let order = topological_order(&parents)?;
    let mut results: Vec<Option<(Vec<Vec<Annotation>>, Vec<ProtocolFrame>)>> = vec![None; nodes.len()];
    for idx in order {
        let parent_frames = parents[idx].and_then(|p| results[p].as_ref().map(|(_, f)| f.as_slice()));
        let res = run_node(idx, &nodes[idx].1, parent_frames);
        results[idx] = Some(res);
    }
    Ok(results.into_iter().map(|r| r.unwrap_or_default()).collect())
}

fn execute_decoder_specs(
    snap: &Snapshot,
    specs: &[DecoderSpec],
    cancel: &AtomicBool,
) -> Result<Vec<(Vec<Vec<Annotation>>, Vec<ProtocolFrame>)>, CliError> {
    let nodes: Vec<(Option<usize>, &DecoderConfig)> = specs.iter().map(|s| (s.parent_index, &s.config)).collect();
    run_decoder_graph(&nodes, |_idx, cfg, parent_frames| {
        if cfg.is_stacked() {
            cfg.decode_stacked(snap.meta.samplerate, snap.len, parent_frames.unwrap_or(&[]), cancel)
        } else {
            cfg.decode_with_frames(snap, cancel)
        }
    })
}

fn decode_with_options(
    snap: &Snapshot,
    channels: &[String],
    configs: &[String],
    auto_detect_flag: bool,
) -> Result<Vec<DecodedRun>, CliError> {
    let cancel = AtomicBool::new(false);
    let mut runs = Vec::new();
    let do_auto = auto_detect_flag || configs.is_empty();

    if do_auto {
        let detected = analyze::auto_detect_with_names(snap, channels);
        for proto in detected.protocols {
            let rows = proto.config.decode(snap, &cancel);
            let row_names = proto.config.rows().into_iter().map(String::from).collect();
            runs.push(DecodedRun {
                kind: proto.config.kind_name().to_string(),
                label: proto.label,
                confidence: Some(proto.confidence),
                parent_index: None,
                config: proto.config,
                row_names,
                rows,
            });
        }
    }

    if !configs.is_empty() {
        let base_offset = runs.len();
        let explicit = load_decoder_specs(configs, channels, snap.meta.channels)?;
        let executed = execute_decoder_specs(snap, &explicit, &cancel)?;
        let parent_kinds: Vec<Option<&'static str>> = explicit
            .iter()
            .map(|s| s.parent_index.map(|p| explicit[p].config.kind_name()))
            .collect();
        for ((spec, (rows, _frames)), parent_kind) in explicit.into_iter().zip(executed).zip(parent_kinds) {
            let row_names = spec.config.rows().into_iter().map(String::from).collect();
            let label = decoder_label_with_parent(&spec.config, parent_kind, channels);
            runs.push(DecodedRun {
                kind: spec.config.kind_name().to_string(),
                label,
                confidence: None,
                parent_index: spec.parent_index.map(|p| base_offset + p),
                config: spec.config,
                row_names,
                rows,
            });
        }
    }

    Ok(runs)
}

fn cmd_decode(args: DecodeArgs) -> Result<CliOutcome, CliError> {
    let rate_override = match args.samplerate.as_deref() {
        Some(raw) => Some(parse_rate(raw)?),
        None => None,
    };
    let loaded = load_capture_with_rate(&args.file, args.glitch_filter, rate_override)?;
    let snap = loaded.capture.snapshot();
    let runs = decode_with_options(&snap, &loaded.channels, &args.configs, args.auto_detect)?;

    let mut total_errors = 0usize;
    for r in &runs {
        for row in &r.rows {
            total_errors += row
                .iter()
                .filter(|a| a.class == class::ERROR || a.class == class::WARN)
                .count();
        }
    }

    let rendered = match args.format {
        DecodeFormat::Csv => {
            let tuple_view: Vec<(String, Vec<String>, Vec<Vec<Annotation>>)> = runs
                .iter()
                .map(|r| (r.kind.clone(), r.row_names.clone(), r.rows.clone()))
                .collect();
            format_decode_csv(&tuple_view, snap.meta.samplerate, snap.meta.trigger)
        }
        DecodeFormat::Json => {
            let rate = snap.meta.samplerate.max(1) as f64;
            let origin = snap.meta.trigger.unwrap_or(0) as f64;
            let mut annotations = Vec::new();
            let mut decoder_summaries = Vec::new();
            for r in &runs {
                let mut ann_count = 0usize;
                let mut err_count = 0usize;
                for (ri, row) in r.rows.iter().enumerate() {
                    let rname = r.row_names.get(ri).map(String::as_str).unwrap_or("Row");
                    ann_count += row.len();
                    for a in row {
                        if a.class == class::ERROR || a.class == class::WARN {
                            err_count += 1;
                        }
                        annotations.push(serde_json::json!({
                            "startSample": a.start,
                            "endSample": a.end,
                            "startSeconds": (a.start as f64 - origin) / rate,
                            "endSeconds": (a.end as f64 - origin) / rate,
                            "decoder": r.kind,
                            "row": rname,
                            "class": class::name(a.class),
                            "value": a.text,
                        }));
                    }
                }
                let term_lines = r
                    .rows
                    .first()
                    .map(|first| decoders::terminal_lines(first, snap.meta.samplerate, 200))
                    .unwrap_or_default();
                let mut summary = serde_json::json!({
                    "kind": r.kind,
                    "label": r.label,
                    "confidence": r.confidence,
                    "config": r.config,
                    "rows": r.row_names,
                    "annotationCount": ann_count,
                    "errorCount": err_count,
                    "terminalLines": term_lines,
                });
                if let Some(pidx) = r.parent_index {
                    summary["parentIndex"] = serde_json::json!(pidx);
                }
                decoder_summaries.push(summary);
            }
            annotations.sort_by_key(|v| v["startSample"].as_u64().unwrap_or(0));
            let doc = serde_json::json!({
                "file": args.file.display().to_string(),
                "samplerate": snap.meta.samplerate,
                "channels": snap.meta.channels,
                "samples": snap.len,
                "triggerSample": snap.meta.trigger,
                "decoders": decoder_summaries,
                "count": annotations.len(),
                "annotations": annotations,
            });
            serde_json::to_string_pretty(&doc).map_err(|e| CliError(e.to_string()))?
        }
    };

    emit_output(args.output.as_deref(), &rendered)?;

    if args.fail_on_error && total_errors > 0 {
        return Ok(CliOutcome::CheckFailed);
    }
    Ok(CliOutcome::Pass)
}

// ---- `edgewise check` ----

fn cmd_check(args: CheckArgs) -> Result<CliOutcome, CliError> {
    let loaded = load_capture(&args.file, args.glitch_filter)?;
    let snap = loaded.capture.snapshot();

    if args.suggest {
        let detected = analyze::auto_detect_with_names(&snap, &loaded.channels);
        let decs: Vec<(u32, DecoderConfig)> = detected
            .protocols
            .into_iter()
            .enumerate()
            .map(|(i, p)| ((i + 1) as u32, p.config))
            .collect();
        let rules = contracts::suggest_timing_contracts(&snap, &decs);
        let doc = serde_json::json!({
            "version": 1,
            "rules": rules,
        });
        let text = serde_json::to_string_pretty(&doc).map_err(|e| CliError(e.to_string()))?;
        emit_output(args.output.as_deref(), &text)?;
        return Ok(CliOutcome::Pass);
    }

    let contracts_path = args
        .contracts
        .as_deref()
        .ok_or_else(|| CliError("--contracts <FILE> is required unless --suggest is passed".into()))?;
    let rules = load_contracts(contracts_path, &loaded.channels, snap.meta.channels)?;

    let summary = run_contracts_summary(
        &args.file.display().to_string(),
        &snap,
        &loaded.channels,
        &rules,
        args.start_sample,
        args.end_sample,
        args.strict,
        args.fail_on_empty,
    );

    if let Some(junit_path) = &args.junit {
        let xml = format_check_junit(&summary);
        write_text_file(junit_path, &xml)?;
    }

    let effective_format = if args.markdown {
        TextOutputFormat::Markdown
    } else {
        args.format
    };
    let rendered = match effective_format {
        TextOutputFormat::Markdown => format_check_markdown(&summary, &rules),
        TextOutputFormat::Json => serde_json::to_string_pretty(&summary).map_err(|e| CliError(e.to_string()))?,
    };
    emit_output(args.output.as_deref(), &rendered)?;

    if summary.passed {
        Ok(CliOutcome::Pass)
    } else {
        Ok(CliOutcome::CheckFailed)
    }
}

// ---- `edgewise diff` ----

fn build_diff_decoders(
    ref_snap: &Snapshot,
    ref_channels: &[String],
    cur_snap: &Snapshot,
    cur_channels: &[String],
    configs: &[String],
    no_decode: bool,
) -> Result<(Vec<ReferenceDecoder>, Vec<ReferenceDecoder>), CliError> {
    if no_decode {
        return Ok((Vec::new(), Vec::new()));
    }

    let cm = diff::match_channels(ref_channels, ref_snap.meta.channels, cur_channels, cur_snap.meta.channels);
    let cancel = AtomicBool::new(false);
    let mut ref_decs = Vec::new();
    let mut cur_decs = Vec::new();
    let mut next_id = 1u32;

    if !configs.is_empty() {
        let explicit = load_decoder_specs(configs, cur_channels, cur_snap.meta.channels)?;
        let cur_executed = execute_decoder_specs(cur_snap, &explicit, &cancel)?;
        let parent_kinds: Vec<Option<&'static str>> = explicit
            .iter()
            .map(|s| s.parent_index.map(|p| explicit[p].config.kind_name()))
            .collect();

        // Remap specs to the reference capture (dropping any decoder whose channels or ancestor failed to remap).
        let mut cur_to_ref_spec: Vec<Option<usize>> = vec![None; explicit.len()];
        let mut ref_specs: Vec<(u32, DecoderSpec)> = Vec::new();
        let topo = topological_order(&explicit.iter().map(|s| s.parent_index).collect::<Vec<_>>())?;
        let mut ids = Vec::with_capacity(explicit.len());
        for _ in 0..explicit.len() {
            ids.push(next_id);
            next_id += 1;
        }
        for &i in &topo {
            let spec = &explicit[i];
            let remapped_parent = match spec.parent_index {
                Some(p) => match cur_to_ref_spec[p] {
                    Some(rp) => Some(rp),
                    None => continue,
                },
                None => None,
            };
            if let Some(mut ref_cfg) = remap_decoder_channels(&spec.config, &cm.cur_to_ref) {
                if let Some(rp) = remapped_parent {
                    ref_cfg.set_parent_id(rp as u32);
                }
                cur_to_ref_spec[i] = Some(ref_specs.len());
                ref_specs.push((
                    ids[i],
                    DecoderSpec {
                        id: spec.id,
                        parent_index: remapped_parent,
                        config: ref_cfg,
                    },
                ));
            }
        }

        for (i, (spec, (cur_rows, _))) in explicit.iter().zip(cur_executed).enumerate() {
            let row_names: Vec<String> = spec.config.rows().into_iter().map(String::from).collect();
            cur_decs.push(ReferenceDecoder {
                id: ids[i],
                kind: spec.config.kind_name().to_string(),
                label: decoder_label_with_parent(&spec.config, parent_kinds[i], cur_channels),
                row_names,
                rows: cur_rows,
                config: spec.config.clone(),
            });
        }

        let plain_ref_specs: Vec<DecoderSpec> = ref_specs.iter().map(|(_, s)| s.clone()).collect();
        let ref_executed = execute_decoder_specs(ref_snap, &plain_ref_specs, &cancel)?;
        let ref_parent_kinds: Vec<Option<&'static str>> = plain_ref_specs
            .iter()
            .map(|s| s.parent_index.map(|p| plain_ref_specs[p].config.kind_name()))
            .collect();
        for (((id, spec), (ref_rows, _)), pkind) in ref_specs.into_iter().zip(ref_executed).zip(ref_parent_kinds) {
            let row_names: Vec<String> = spec.config.rows().into_iter().map(String::from).collect();
            ref_decs.push(ReferenceDecoder {
                id,
                kind: spec.config.kind_name().to_string(),
                label: decoder_label_with_parent(&spec.config, pkind, ref_channels),
                row_names,
                rows: ref_rows,
                config: spec.config,
            });
        }
        return Ok((ref_decs, cur_decs));
    }

    // Auto-detect on Golden first so even severe protocol failures in Suspect (e.g., all-NACK I2C)
    // are still decoded with Golden's protocol config and compared cleanly!
    let mut covered_cur: Vec<(String, Option<u8>)> = Vec::new();
    let ref_auto = analyze::auto_detect_with_names(ref_snap, ref_channels);
    for proto in ref_auto.protocols {
        let ref_cfg = proto.config;
        let row_names: Vec<String> = ref_cfg.rows().into_iter().map(String::from).collect();
        let ref_rows = ref_cfg.decode(ref_snap, &cancel);
        let id = next_id;
        next_id += 1;
        ref_decs.push(ReferenceDecoder {
            id,
            kind: ref_cfg.kind_name().to_string(),
            label: decoder_label(&ref_cfg, ref_channels),
            row_names: row_names.clone(),
            rows: ref_rows,
            config: ref_cfg.clone(),
        });
        if let Some(cur_cfg) = remap_decoder_channels(&ref_cfg, &cm.ref_to_cur) {
            let cur_rows = cur_cfg.decode(cur_snap, &cancel);
            covered_cur.push((cur_cfg.kind_name().to_string(), primary_channel(&cur_cfg)));
            cur_decs.push(ReferenceDecoder {
                id,
                kind: cur_cfg.kind_name().to_string(),
                label: decoder_label(&cur_cfg, cur_channels),
                row_names,
                rows: cur_rows,
                config: cur_cfg,
            });
        }
    }

    // Also include any protocols detected only on Suspect whose (kind, primary_ch) was not already covered.
    let cur_auto = analyze::auto_detect_with_names(cur_snap, cur_channels);
    for proto in cur_auto.protocols {
        let cur_cfg = proto.config;
        let key = (cur_cfg.kind_name().to_string(), primary_channel(&cur_cfg));
        if covered_cur.contains(&key) {
            continue;
        }
        let row_names: Vec<String> = cur_cfg.rows().into_iter().map(String::from).collect();
        let cur_rows = cur_cfg.decode(cur_snap, &cancel);
        let id = next_id;
        next_id += 1;
        cur_decs.push(ReferenceDecoder {
            id,
            kind: cur_cfg.kind_name().to_string(),
            label: decoder_label(&cur_cfg, cur_channels),
            row_names: row_names.clone(),
            rows: cur_rows,
            config: cur_cfg.clone(),
        });
        if let Some(ref_cfg) = remap_decoder_channels(&cur_cfg, &cm.cur_to_ref) {
            let ref_rows = ref_cfg.decode(ref_snap, &cancel);
            ref_decs.push(ReferenceDecoder {
                id,
                kind: ref_cfg.kind_name().to_string(),
                label: decoder_label(&ref_cfg, ref_channels),
                row_names,
                rows: ref_rows,
                config: ref_cfg,
            });
        }
    }

    Ok((ref_decs, cur_decs))
}

fn cmd_diff(args: DiffArgs) -> Result<CliOutcome, CliError> {
    if !args.tol_ns.is_finite() || args.tol_ns < 0.0 {
        return Err(CliError(format!("Invalid --tol-ns {} (must be finite and >= 0)", args.tol_ns)));
    }
    let golden = load_capture(&args.golden, args.glitch_filter)?;
    let suspect = load_capture(&args.suspect, args.glitch_filter)?;

    let ref_snap = golden.capture.snapshot();
    let cur_snap = suspect.capture.snapshot();

    let anchor = match args.anchor {
        AnchorArg::Trigger => DiffAnchor::Trigger,
        AnchorArg::FirstEdge => DiffAnchor::FirstEdge,
        AnchorArg::Auto => {
            if ref_snap.meta.trigger.is_some() && cur_snap.meta.trigger.is_some() {
                DiffAnchor::Trigger
            } else {
                DiffAnchor::FirstEdge
            }
        }
    };

    let (ref_decoders, cur_decoders) = build_diff_decoders(
        &ref_snap,
        &golden.channels,
        &cur_snap,
        &suspect.channels,
        &args.configs,
        args.no_decode,
    )?;

    let golden_label = args.golden.display().to_string();
    let suspect_label = args.suspect.display().to_string();

    let ref_cap = ReferenceCapture {
        capture: Arc::new(golden.capture),
        samplerate: ref_snap.meta.samplerate,
        trigger: ref_snap.meta.trigger,
        marker_a: None,
        channels: golden.channels,
        decoders: ref_decoders,
        source_label: golden_label.clone(),
        from_file: true,
    };

    let report = diff::compute_diff(
        &ref_cap,
        &cur_snap,
        &cur_decoders,
        anchor,
        None,
        args.tol_ns,
        &suspect.channels,
        args.per_burst_resync,
    )
    .map_err(CliError)?;

    let failed = if args.regressions_only {
        report.total_regressions > 0
    } else {
        report.total_divergences > 0 || report.total_hunk_changes > 0 || report.total_regressions > 0
    };
    let passed = !failed;

    if let Some(junit_path) = &args.junit {
        let xml = format_diff_junit(&golden_label, &suspect_label, &report, args.regressions_only);
        write_text_file(junit_path, &xml)?;
    }

    let effective_format = if args.markdown {
        TextOutputFormat::Markdown
    } else {
        args.format
    };
    let rendered = match effective_format {
        TextOutputFormat::Markdown => {
            format_diff_markdown(&golden_label, &suspect_label, &report, passed, args.regressions_only)
        }
        TextOutputFormat::Json => {
            let doc = serde_json::json!({
                "golden": golden_label,
                "suspect": suspect_label,
                "passed": passed,
                "regressionsOnly": args.regressions_only,
                "report": report,
            });
            serde_json::to_string_pretty(&doc).map_err(|e| CliError(e.to_string()))?
        }
    };
    emit_output(args.output.as_deref(), &rendered)?;

    if passed {
        Ok(CliOutcome::Pass)
    } else {
        Ok(CliOutcome::CheckFailed)
    }
}

// ---- `edgewise report` ----

fn cmd_report(args: ReportArgs) -> Result<CliOutcome, CliError> {
    let loaded = load_capture(&args.file, args.glitch_filter)?;
    let snap = loaded.capture.snapshot();

    let runs = if args.no_decode {
        Vec::new()
    } else {
        decode_with_options(&snap, &loaded.channels, &args.configs, args.configs.is_empty())?
    };

    let contract_summary = match &args.contracts {
        Some(path) => {
            let rules = load_contracts(path, &loaded.channels, snap.meta.channels)?;
            let summary = run_contracts_summary(
                &args.file.display().to_string(),
                &snap,
                &loaded.channels,
                &rules,
                None,
                None,
                false,
                false,
            );
            Some((rules, summary))
        }
        None => None,
    };

    let effective_format = if args.markdown {
        TextOutputFormat::Markdown
    } else {
        args.format.unwrap_or(TextOutputFormat::Markdown)
    };

    let rendered = match effective_format {
        TextOutputFormat::Markdown => {
            let dec_data: Vec<(u32, String, Vec<String>, Vec<Vec<Annotation>>)> = runs
                .iter()
                .enumerate()
                .map(|(i, r)| ((i + 1) as u32, r.kind.clone(), r.row_names.clone(), r.rows.clone()))
                .collect();
            let mut md = analyze::diagnostic_report(&snap, &loaded.channels, &dec_data, args.glitch_filter);
            if let Some((rules, summary)) = &contract_summary {
                md.push('\n');
                md.push_str(&format_check_markdown(summary, rules));
            }
            md
        }
        TextOutputFormat::Json => {
            let stats = analyze::channel_stats(&snap, 0, snap.len);
            let simple_decs: Vec<(u32, String, Vec<Vec<Annotation>>)> = runs
                .iter()
                .enumerate()
                .map(|(i, r)| ((i + 1) as u32, r.kind.clone(), r.rows.clone()))
                .collect();
            let anomalies = analyze::find_anomalies(&snap, &simple_decs, &loaded.channels, 0, 50);
            let decoders_json: Vec<serde_json::Value> = runs
                .iter()
                .map(|r| {
                    let total: usize = r.rows.iter().map(Vec::len).sum();
                    let errors: usize = r
                        .rows
                        .iter()
                        .flat_map(|row| row.iter())
                        .filter(|a| a.class == class::ERROR || a.class == class::WARN)
                        .count();
                    let terminal_lines = r
                        .rows
                        .first()
                        .map(|first| decoders::terminal_lines(first, snap.meta.samplerate, 50))
                        .unwrap_or_default();
                    serde_json::json!({
                        "kind": r.kind,
                        "label": r.label,
                        "confidence": r.confidence,
                        "rows": r.row_names,
                        "annotationCount": total,
                        "errorCount": errors,
                        "terminalLines": terminal_lines,
                    })
                })
                .collect();
            let doc = serde_json::json!({
                "file": args.file.display().to_string(),
                "samplerate": snap.meta.samplerate,
                "channels": loaded.channels,
                "samples": snap.len,
                "durationSeconds": snap.len as f64 / snap.meta.samplerate.max(1) as f64,
                "triggerSample": snap.meta.trigger,
                "glitchFilterSamples": args.glitch_filter,
                "channelStats": stats,
                "decoders": decoders_json,
                "anomalies": anomalies,
                "contracts": contract_summary.as_ref().map(|(_, s)| s),
            });
            serde_json::to_string_pretty(&doc).map_err(|e| CliError(e.to_string()))?
        }
    };

    emit_output(args.output.as_deref(), &rendered)?;
    Ok(CliOutcome::Pass)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_decoder_graph_executes_multilevel_stack_in_topological_order() {
        // Declare 3-level chain in reverse order: [lvl2(parent=1), lvl1(parent=2), root(parent=None)]
        let nodes = vec![
            (Some(1), "edid"),
            (Some(2), "i2cfilter"),
            (None, "i2c"),
        ];
        let mut exec_order = Vec::new();
        let results = run_decoder_graph(&nodes, |idx, name, parent_frames| {
            exec_order.push((*name, idx));
            match *name {
                "i2c" => {
                    assert!(parent_frames.is_none());
                    let frames = vec![
                        ProtocolFrame { start: 10, end: 20, data: serde_json::json!(["ADDRESS WRITE", 0x50]) },
                        ProtocolFrame { start: 20, end: 30, data: serde_json::json!(["DATA WRITE", 0x42]) },
                    ];
                    let rows = vec![vec![Annotation {
                        start: 10,
                        end: 30,
                        row: 0,
                        class: class::DATA,
                        text: "I2C:0x42".into(),
                    }]];
                    (rows, frames)
                }
                "i2cfilter" => {
                    let pf = parent_frames.expect("i2cfilter receives i2c frames");
                    assert_eq!(pf.len(), 2);
                    let kept: Vec<ProtocolFrame> = pf
                        .iter()
                        .filter(|f| f.data.get(0).and_then(|v| v.as_str()) == Some("DATA WRITE"))
                        .cloned()
                        .collect();
                    let rows = vec![vec![Annotation {
                        start: 20,
                        end: 30,
                        row: 0,
                        class: class::DATA,
                        text: format!("FILTER:{}", kept.len()),
                    }]];
                    (rows, kept)
                }
                "edid" => {
                    let pf = parent_frames.expect("edid receives filtered frames");
                    assert_eq!(pf.len(), 1);
                    let byte = pf[0].data.get(1).and_then(|v| v.as_u64()).unwrap();
                    let rows = vec![vec![Annotation {
                        start: 20,
                        end: 30,
                        row: 0,
                        class: class::DATA,
                        text: format!("EDID:0x{byte:02X}"),
                    }]];
                    (rows, vec![])
                }
                other => panic!("unexpected node {other}"),
            }
        })
        .unwrap();

        assert_eq!(exec_order, vec![("i2c", 2), ("i2cfilter", 1), ("edid", 0)]);
        // Results are returned in original config index order: [edid, i2cfilter, i2c]
        assert_eq!(results[0].0[0][0].text, "EDID:0x42");
        assert_eq!(results[1].0[0][0].text, "FILTER:1");
        assert_eq!(results[2].0[0][0].text, "I2C:0x42");
    }

    #[test]
    fn resolve_device_rejects_malformed_sump_spec_without_probing() {
        let engine = Engine::new();
        let err = resolve_device(&engine, "sump:", false, true).unwrap_err();
        assert!(err.0.contains("Malformed SUMP"));

        let err2 = resolve_device(&engine, "sump:/dev/cu.usbserial-JT01@notabaud", false, true).unwrap_err();
        assert!(err2.0.contains("Invalid baud rate"));

        let err3 = resolve_device(&engine, "sump:/dev/cu.usbserial-JT01@0", false, true).unwrap_err();
        assert!(err3.0.contains("Baud rate must be > 0"));
    }

    #[test]
    fn resolve_device_sump_defaults_to_115200_baud_and_reports_open_error() {
        let engine = Engine::new();
        let err = resolve_device(&engine, "sump:/dev/nonexistent_edgewise_sump_port", false, true).unwrap_err();
        assert!(err.0.contains("115200 baud"), "expected default 115200 baud in error: {}", err.0);
        assert!(err.0.contains("/dev/nonexistent_edgewise_sump_port"));

        let err_custom =
            resolve_device(&engine, "sump:/dev/nonexistent_edgewise_sump_port@230400", false, true).unwrap_err();
        assert!(
            err_custom.0.contains("230400 baud"),
            "expected explicit 230400 baud in error: {}",
            err_custom.0
        );
    }
}
