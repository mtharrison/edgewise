//! Thin N-API wrapper over `logic_core::engine::Engine`.

use logic_core::analyze::AutoDetectResult;
use logic_core::contracts::{TimingContractResult, TimingContractRule};
use logic_core::decoders::{Annotation, DecoderConfig, ProtocolFrame};
use logic_core::diff::{CaptureDiffReport, DiffAnchor, ReferenceSummary};
use logic_core::engine;
use logic_core::pipeline::{PipelineSpec, PipelineTraceReport};
use logic_core::session::{EdgewiseSession, SegmentRuleMode};
use logic_core::sim::{BusFormat, SimInspectResult};
use napi::bindgen_prelude::*;
use napi::ScopedTask;
use napi_derive::napi;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn err(e: impl std::fmt::Display) -> Error {
    Error::from_reason(e.to_string())
}

fn to_json<T: serde::Serialize>(v: T) -> Result<Value> {
    serde_json::to_value(v).map_err(err)
}

fn from_json<T: serde::de::DeserializeOwned>(v: Value) -> Result<T> {
    serde_json::from_value(v).map_err(err)
}

fn parse_anchor(s: &str) -> Result<DiffAnchor> {
    serde_json::from_value(Value::String(s.to_string())).map_err(err)
}

fn opt_sample(v: Option<f64>) -> Option<u64> {
    v.filter(|x| x.is_finite() && *x >= 0.0).map(|x| x.round() as u64)
}

fn opt_sample_clamped(v: Option<f64>) -> Option<u64> {
    v.filter(|x| x.is_finite()).map(|x| x.max(0.0).round() as u64)
}

pub struct EvaluateTimingContractsTask {
    engine: Arc<engine::Engine>,
    rules: Vec<TimingContractRule>,
    start_sample: Option<u64>,
    end_sample: Option<u64>,
}

impl<'task> ScopedTask<'task> for EvaluateTimingContractsTask {
    type Output = Vec<TimingContractResult>;
    type JsValue = napi::Unknown<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(self.engine.evaluate_timing_contracts(
            self.rules.clone(),
            self.start_sample,
            self.end_sample,
        ))
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        env.to_js_value(&output)
    }
}

pub struct TracePipelineTask {
    engine: Arc<engine::Engine>,
    spec: PipelineSpec,
}

impl<'task> ScopedTask<'task> for TracePipelineTask {
    type Output = PipelineTraceReport;
    type JsValue = napi::Unknown<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(self.engine.trace_pipeline(self.spec.clone()))
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        env.to_js_value(&output)
    }
}

fn parse_bus_format(s: &str) -> Result<BusFormat> {
    serde_json::from_value(Value::String(s.to_ascii_lowercase())).map_err(err)
}

pub struct InspectSimTask {
    engine: Arc<engine::Engine>,
    path: PathBuf,
}

impl<'task> ScopedTask<'task> for InspectSimTask {
    type Output = SimInspectResult;
    type JsValue = napi::Unknown<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        self.engine.inspect_sim(&self.path).map_err(err)
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        env.to_js_value(&output)
    }
}

pub struct LoadSimTask {
    engine: Arc<engine::Engine>,
    path: PathBuf,
    selected_vars: Option<Vec<usize>>,
}

impl<'task> ScopedTask<'task> for LoadSimTask {
    type Output = engine::LoadedCapture;
    type JsValue = napi::Unknown<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        self.engine
            .load_sim(&self.path, self.selected_vars.as_deref())
            .map_err(err)
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        env.to_js_value(&output)
    }
}

pub struct LoadReferenceTask {
    engine: Arc<engine::Engine>,
    path: PathBuf,
    selected_vars: Option<Vec<usize>>,
}

impl<'task> ScopedTask<'task> for LoadReferenceTask {
    type Output = ReferenceSummary;
    type JsValue = napi::Unknown<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        self.engine
            .load_reference_file_with_signals(&self.path, self.selected_vars.as_deref())
            .map_err(err)
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        env.to_js_value(&output)
    }
}

pub struct ComputeDiffTask {
    engine: Arc<engine::Engine>,
    anchor: DiffAnchor,
    cur_marker_a: Option<u64>,
    tol_ns: f64,
    cur_channels: Vec<String>,
    per_burst_resync: bool,
}

impl<'task> ScopedTask<'task> for ComputeDiffTask {
    type Output = CaptureDiffReport;
    type JsValue = napi::Unknown<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        self.engine
            .compute_diff(
                self.anchor,
                self.cur_marker_a,
                self.tol_ns,
                self.cur_channels.clone(),
                self.per_burst_resync,
            )
            .map_err(err)
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        env.to_js_value(&output)
    }
}

pub struct Rescan {
    engine: Arc<engine::Engine>,
}

impl<'task> ScopedTask<'task> for Rescan {
    type Output = Vec<logic_core::devices::DeviceInfo>;
    type JsValue = napi::Unknown<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(self.engine.rescan_devices())
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        env.to_js_value(&output)
    }
}

pub struct ConnectSerialTask {
    engine: Arc<engine::Engine>,
    port_name: String,
    baud_rate: u32,
}

impl<'task> ScopedTask<'task> for ConnectSerialTask {
    type Output = logic_core::devices::DeviceInfo;
    type JsValue = napi::Unknown<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        self.engine
            .connect_serial_device(&self.port_name, self.baud_rate)
            .map_err(err)
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        env.to_js_value(&output)
    }
}

pub struct AutoDetectTask {
    engine: Arc<engine::Engine>,
    names: Vec<String>,
}

impl<'task> ScopedTask<'task> for AutoDetectTask {
    type Output = AutoDetectResult;
    type JsValue = napi::Unknown<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        if self.names.is_empty() {
            Ok(self.engine.auto_detect())
        } else {
            Ok(self.engine.auto_detect_with_names(&self.names))
        }
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        env.to_js_value(&output)
    }
}

#[napi(object)]
pub struct PackedTransitions {
    pub capture_id: f64,
    pub samplerate: f64,
    pub total_samples: f64,
    pub channels: u32,
    /// Decimal string of the 64-bit initial sample value (preserves channels 53-63 over JSON IPC).
    pub initial_value: String,
    pub truncated: bool,
    pub transition_count: u32,
    /// Packed little-endian records: 8-byte u64 sample index + 8-byte u64 channel mask (16 bytes each).
    pub data: Buffer,
}

#[napi]
pub struct Engine {
    inner: Arc<engine::Engine>,
}

#[napi]
impl Engine {
    #[napi(constructor)]
    pub fn new() -> Self {
        Engine { inner: Arc::new(engine::Engine::new()) }
    }

    #[napi]
    pub fn set_firmware_dirs(&self, dirs: Vec<String>) {
        self.inner.set_firmware_dirs(dirs.into_iter().map(PathBuf::from).collect());
    }

    /// Copies Saleae Logic 8 firmware out of an installed Saleae Logic 2. Call only
    /// after the user has agreed to it. Returns the number of files written.
    #[napi]
    pub fn import_saleae_firmware(&self, source_path: Option<String>) -> Result<u32> {
        self.inner
            .import_saleae_firmware(source_path.map(PathBuf::from))
            .map(|n| n as u32)
            .map_err(Error::from_reason)
    }

    #[napi]
    pub fn set_sigrok_path(&self, path: Option<String>) {
        self.inner.set_sigrok_path(path.map(PathBuf::from));
    }

    #[napi]
    pub fn list_devices(&self) -> Result<Value> {
        to_json(self.inner.list_devices())
    }

    /// Full scan including sigrok-cli, off the main thread; resolves with the device list.
    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn rescan_devices(&self) -> AsyncTask<Rescan> {
        AsyncTask::new(Rescan { engine: self.inner.clone() })
    }

    #[napi]
    pub fn sigrok_status(&self) -> Result<Value> {
        to_json(self.inner.sigrok_status())
    }

    /// Enumerate host serial ports for manual OLS/SUMP connection (never probes ports).
    #[napi]
    pub fn list_serial_ports(&self) -> Result<Value> {
        to_json(self.inner.list_serial_ports())
    }

    /// Probe a serial port for an OLS/SUMP analyzer off the main thread and register it on success.
    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn connect_serial_device(&self, port_name: String, baud_rate: u32) -> AsyncTask<ConnectSerialTask> {
        AsyncTask::new(ConnectSerialTask {
            engine: self.inner.clone(),
            port_name,
            baud_rate,
        })
    }

    /// Disconnect a previously connected OLS/SUMP serial device from the registry.
    #[napi]
    pub fn disconnect_serial_device(&self, device_id: String) -> bool {
        self.inner.disconnect_serial_device(&device_id)
    }

    /// Sync the user's paired USB serial analyzers to the native SUMP registry.
    #[napi]
    pub fn set_paired_serial_devices(&self, entries: Value) -> Result<()> {
        let parsed: Vec<logic_core::devices::sump::PairedSerialDevice> = from_json(entries)?;
        self.inner.set_paired_serial_devices(parsed);
        Ok(())
    }

    /// List actionable issues for plugged-in paired USB serial analyzers.
    #[napi]
    pub fn list_paired_serial_issues(&self) -> Result<Value> {
        to_json(self.inner.list_paired_serial_issues())
    }

    /// Snapshot the bounded in-memory hardware/serial debug trace ring buffer.
    #[napi]
    pub fn hardware_trace(&self) -> Result<Value> {
        to_json(self.inner.hardware_trace())
    }

    #[napi]
    pub fn start(&self, opts: Value) -> Result<()> {
        self.inner.start(from_json(opts)?).map_err(err)
    }

    #[napi]
    pub fn stop(&self) {
        self.inner.stop();
    }

    #[napi]
    pub fn clear(&self) {
        self.inner.clear();
    }

    #[napi]
    pub fn set_glitch_filter(&self, min_samples: u32) {
        self.inner.set_glitch_filter(min_samples as u64);
    }

    #[napi]
    pub fn set_samplerate(&self, rate: f64) {
        if rate.is_finite() && rate >= 1.0 {
            self.inner.set_samplerate(rate.round() as u64);
        }
    }

    #[napi]
    pub fn status(&self) -> Result<Value> {
        to_json(self.inner.status())
    }

    /// Interleaved (first, toggleMask) per pixel (64-bit channel words).
    #[napi]
    pub fn render(&self, start: f64, spp: f64, width: u32) -> BigUint64Array {
        BigUint64Array::new(self.inner.snapshot().render(start, spp, width as usize))
    }

    #[napi]
    pub fn samples(&self, start: f64, count: u32) -> BigUint64Array {
        BigUint64Array::new(self.inner.snapshot().samples(start.max(0.0) as u64, count as u64))
    }

    /// Interleaved (min, max) voltage pairs per pixel for an analog channel.
    #[napi]
    pub fn analog_render(&self, channel: u32, start: f64, spp: f64, width: u32) -> Float32Array {
        Float32Array::new(
            self.inner
                .snapshot()
                .analog
                .render(channel as usize, start, spp, width as usize),
        )
    }

    /// Raw f32 voltage samples for a zoomed-in analog channel view.
    #[napi]
    pub fn analog_samples(&self, channel: u32, start: f64, count: u32) -> Float32Array {
        Float32Array::new(
            self.inner
                .snapshot()
                .analog
                .samples(channel as usize, start.max(0.0) as u64, count as u64),
        )
    }

    /// Exact analog voltage at `sample`, or null if out of range / non-finite.
    #[napi]
    pub fn analog_value_at(&self, channel: u32, sample: f64) -> Option<f64> {
        if sample < 0.0 {
            return None;
        }
        self.inner
            .snapshot()
            .analog
            .value_at(channel as usize, sample as u64)
            .map(|v| v as f64)
    }

    /// Min/max voltage range of an analog channel over `[start, end)`.
    #[napi]
    pub fn analog_range(&self, channel: u32, start: f64, end: f64) -> Result<Value> {
        let s = self.inner.snapshot();
        let r = s
            .analog
            .range(channel as usize, start.max(0.0) as u64, end.max(0.0) as u64);
        Ok(r.map_or(Value::Null, |(min, max)| json!({ "min": min, "max": max })))
    }

    #[napi]
    pub fn measure(&self, channel: u32, sample: f64) -> Result<Value> {
        if sample < 0.0 || channel >= logic_core::capture::MAX_CHANNELS as u32 {
            return Ok(Value::Null);
        }
        to_json(self.inner.measure(channel as u8, sample as u64))
    }

    /// Next (forward) or previous edge on a channel, as a sample index.
    #[napi]
    pub fn find_edge(&self, channel: u32, from: f64, forward: bool) -> Option<f64> {
        if channel >= logic_core::capture::MAX_CHANNELS as u32 {
            return None;
        }
        let s = self.inner.snapshot();
        let m = 1u64 << channel;
        let from = from.max(0.0) as u64;
        let r = if forward { s.next_change(m, from) } else { s.prev_change(m, from.saturating_sub(1)) };
        r.map(|v| v as f64)
    }

    /// First and last transition of the burst at `sample` on a channel, or null.
    #[napi]
    pub fn burst_at(&self, channel: u32, sample: f64, max_gap: f64, tolerance: f64) -> Result<Value> {
        if channel >= logic_core::capture::MAX_CHANNELS as u32 {
            return Ok(Value::Null);
        }
        let s = self.inner.snapshot();
        let r = s.burst_at(1u64 << channel, sample.max(0.0) as u64, max_gap.ceil() as u64, tolerance.ceil() as u64, 10_000);
        Ok(r.map_or(Value::Null, |(start, end)| json!({ "start": start, "end": end })))
    }

    /// Per-channel timing and edge statistics inside sample range [start, end).
    #[napi]
    pub fn channel_stats(&self, start: f64, end: f64) -> Result<Value> {
        to_json(self.inner.channel_stats(start.max(0.0) as u64, end.max(0.0) as u64))
    }

    /// Automatic protocol & signal detection, off the main thread.
    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn auto_detect(&self) -> AsyncTask<AutoDetectTask> {
        AsyncTask::new(AutoDetectTask { engine: self.inner.clone(), names: Vec::new() })
    }

    /// Automatic protocol & signal detection using probe names only as soft tie-breakers
    /// for electrically symmetric lines (`MOSI`/`MISO`, `RX`/`TX`, `TDI`/`TDO`, `DP`/`DM`).
    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn auto_detect_with_names(&self, channel_names: Vec<String>) -> AsyncTask<AutoDetectTask> {
        AsyncTask::new(AutoDetectTask { engine: self.inner.clone(), names: channel_names })
    }

    /// Estimate UART baud rate on a channel.
    #[napi]
    pub fn detect_uart_baud(&self, channel: u32, invert: bool) -> Option<f64> {
        self.inner.detect_uart_baud(channel as u8, invert)
    }

    /// Scan for protocol errors, glitches/runt pulses, and clock dropouts.
    #[napi]
    pub fn find_anomalies(&self, channel_names: Vec<String>, glitch_max_samples: u32, limit: u32) -> Result<Value> {
        to_json(self.inner.find_anomalies(&channel_names, glitch_max_samples as u64, limit as usize))
    }

    /// Generate a structured Markdown diagnostic report for issues or AI assistants.
    #[napi]
    pub fn diagnostic_report(&self, channel_names: Vec<String>) -> String {
        self.inner.diagnostic_report(&channel_names)
    }

    #[napi]
    pub fn add_decoder(&self, config: Value) -> Result<u32> {
        let cfg: DecoderConfig = from_json(config)?;
        Ok(self.inner.add_decoder(cfg))
    }

    #[napi]
    pub fn update_decoder(&self, id: u32, config: Value) -> Result<()> {
        self.inner.update_decoder(id, from_json(config)?);
        Ok(())
    }

    #[napi]
    pub fn remove_decoder(&self, id: u32) {
        self.inner.remove_decoder(id);
    }

    #[napi]
    pub fn decode(&self, id: u32) {
        self.inner.decode(id);
    }

    #[napi]
    pub fn decoder_rows(&self, config: Value) -> Result<Vec<String>> {
        let cfg: DecoderConfig = from_json(config)?;
        Ok(cfg.rows().into_iter().map(String::from).collect())
    }

    #[napi]
    pub fn add_external_decoder(&self, kind: String, name: String, row_names: Vec<String>) -> u32 {
        self.inner.add_external_decoder(kind, name, row_names)
    }

    #[napi]
    pub fn update_external_decoder(&self, id: u32, name: String, row_names: Vec<String>) {
        self.inner.update_external_decoder(id, name, row_names);
    }

    #[napi]
    pub fn set_external_decoder_busy(&self, id: u32, busy: bool) {
        self.inner.set_external_decoder_busy(id, busy);
    }

    #[napi]
    pub fn set_external_annotations(&self, id: u32, rows: Value) -> Result<()> {
        let parsed: Vec<Vec<Annotation>> = from_json(rows)?;
        self.inner.set_external_annotations(id, parsed);
        Ok(())
    }

    #[napi]
    pub fn set_external_annotations_json(&self, id: u32, rows_json: String) -> Result<()> {
        let parsed: Vec<Vec<Annotation>> = serde_json::from_str(&rows_json).map_err(err)?;
        self.inner.set_external_annotations(id, parsed);
        Ok(())
    }

    #[napi]
    pub fn set_external_frames(&self, id: u32, frames: Value) -> Result<()> {
        let parsed: Vec<ProtocolFrame> = from_json(frames)?;
        self.inner.set_external_frames(id, parsed);
        Ok(())
    }

    #[napi]
    pub fn set_external_frames_json(&self, id: u32, frames_json: String) -> Result<()> {
        let parsed: Vec<ProtocolFrame> = serde_json::from_str(&frames_json).map_err(err)?;
        self.inner.set_external_frames(id, parsed);
        Ok(())
    }

    #[napi]
    pub fn decoder_busy(&self, id: u32) -> bool {
        self.inner.decoder_busy(id)
    }

    #[napi]
    pub fn decoder_frames(&self, id: u32) -> Result<Value> {
        to_json(self.inner.decoder_frames(id))
    }

    #[napi]
    pub fn decoder_frames_json(&self, id: u32) -> Result<String> {
        serde_json::to_string(&self.inner.decoder_frames(id)).map_err(err)
    }

    #[napi]
    pub fn extract_transitions(&self, channel_mask: BigInt, max_transitions: Option<u32>) -> PackedTransitions {
        let max_t = match max_transitions {
            Some(0) => usize::MAX,
            Some(n) => n as usize,
            None => 5_000_000,
        };
        let (sign, mask, _) = channel_mask.get_u64();
        let mask = if sign { 0 } else { mask };
        let stream = self.inner.extract_transitions(mask, max_t);
        let mut bytes = Vec::with_capacity(stream.transitions.len() * 16);
        for &(sample, val) in &stream.transitions {
            bytes.extend_from_slice(&sample.to_le_bytes());
            bytes.extend_from_slice(&val.to_le_bytes());
        }
        PackedTransitions {
            capture_id: stream.capture_id as f64,
            samplerate: stream.samplerate as f64,
            total_samples: stream.total_samples as f64,
            channels: stream.channels as u32,
            initial_value: stream.initial_value.to_string(),
            truncated: stream.truncated,
            transition_count: stream.transitions.len() as u32,
            data: Buffer::from(bytes),
        }
    }

    #[napi]
    pub fn annotations(&self, id: u32, row: u32, start: f64, end: f64, min_width: f64, limit: u32) -> Result<Value> {
        let a = self.inner.annotations(
            id,
            row as usize,
            start.max(0.0) as u64,
            end.max(0.0) as u64,
            min_width,
            limit as usize,
        );
        to_json(a)
    }

    #[napi]
    pub fn annotation_page(&self, id: u32, row: u32, offset: u32, limit: u32) -> Result<Value> {
        let (total, items) = self.inner.annotation_page(id, row as usize, offset as usize, limit as usize);
        Ok(json!({ "total": total, "items": to_json(items)? }))
    }

    #[napi]
    pub fn annotation_page_filtered(
        &self,
        id: u32,
        row: u32,
        offset: u32,
        limit: u32,
        query: String,
        class_filter: String,
    ) -> Result<Value> {
        to_json(self.inner.annotation_page_filtered(
            id,
            row as usize,
            offset as usize,
            limit as usize,
            &query,
            &class_filter,
        ))
    }

    #[napi]
    pub fn annotation_terminal(&self, id: u32, row: u32, max_lines: u32) -> Result<Value> {
        to_json(self.inner.annotation_terminal(id, row as usize, max_lines as usize))
    }

    #[napi]
    pub fn annotation_index(&self, id: u32, row: u32, sample: f64) -> u32 {
        self.inner.annotation_index(id, row as usize, sample.max(0.0) as u64) as u32
    }

    #[napi]
    pub fn segment_page(
        &self,
        id: u32,
        rule: Option<Value>,
        offset: u32,
        limit: u32,
        query: String,
    ) -> Result<Value> {
        let parsed: SegmentRuleMode = match rule {
            Some(v) if !v.is_null() => from_json(v)?,
            _ => SegmentRuleMode::Auto,
        };
        to_json(self.inner.segment_page(id, &parsed, offset as usize, limit as usize, &query))
    }

    #[napi]
    pub fn segment_detail(&self, id: u32, rule: Option<Value>, index: u32) -> Result<Value> {
        let parsed: SegmentRuleMode = match rule {
            Some(v) if !v.is_null() => from_json(v)?,
            _ => SegmentRuleMode::Auto,
        };
        to_json(self.inner.segment_detail(id, &parsed, index as usize))
    }

    #[napi]
    pub fn export_annotations(&self, decoder_id: Option<u32>, format: String, path: String) -> Result<u32> {
        self.inner
            .export_annotations(decoder_id, &format, Path::new(&path))
            .map(|n| n as u32)
            .map_err(err)
    }

    #[napi]
    pub fn load(&self, path: String) -> Result<Vec<String>> {
        self.inner.load(Path::new(&path)).map_err(err)
    }

    #[napi]
    pub fn load_session(&self, path: String) -> Result<Value> {
        to_json(self.inner.load_with_session(Path::new(&path)).map_err(err)?)
    }

    #[napi]
    pub fn load_sr_with_rate(&self, path: String, rate: Option<f64>) -> Result<Value> {
        let rate_override = match rate {
            Some(r) if r.is_finite() && r >= 1.0 => Some(r.round() as u64),
            Some(_) => return Err(err("Sample rate override must be > 0")),
            None => None,
        };
        to_json(
            self.inner
                .load_with_session_and_rate(Path::new(&path), rate_override)
                .map_err(err)?,
        )
    }

    // ---- simulation waveforms (wellen: FST, VCD, GHW) ----

    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn inspect_sim(&self, path: String) -> AsyncTask<InspectSimTask> {
        AsyncTask::new(InspectSimTask {
            engine: self.inner.clone(),
            path: PathBuf::from(path),
        })
    }

    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn load_sim(&self, path: String, selected_vars: Option<Vec<u32>>) -> AsyncTask<LoadSimTask> {
        AsyncTask::new(LoadSimTask {
            engine: self.inner.clone(),
            path: PathBuf::from(path),
            selected_vars: selected_vars.map(|v| v.into_iter().map(|i| i as usize).collect()),
        })
    }

    #[napi]
    pub fn sim_meta(&self) -> Result<Value> {
        to_json(self.inner.sim_meta())
    }

    #[napi]
    pub fn scalar_states(
        &self,
        channel: u32,
        start: f64,
        end: f64,
        min_width: f64,
        limit: u32,
    ) -> Result<Value> {
        to_json(self.inner.scalar_states(
            channel as usize,
            start.max(0.0) as u64,
            end.max(0.0) as u64,
            min_width,
            limit as usize,
        ))
    }

    #[napi]
    pub fn bus_spans(
        &self,
        bus_id: u32,
        start: f64,
        end: f64,
        min_width: f64,
        format: String,
        limit: u32,
    ) -> Result<Value> {
        let fmt = parse_bus_format(&format)?;
        to_json(self.inner.bus_spans(
            bus_id,
            start.max(0.0) as u64,
            end.max(0.0) as u64,
            min_width,
            fmt,
            limit as usize,
        ))
    }

    #[napi]
    pub fn bus_value_at(&self, bus_id: u32, sample: f64, format: String) -> Result<Value> {
        let fmt = parse_bus_format(&format)?;
        to_json(self.inner.bus_value_at(bus_id, sample.max(0.0) as u64, fmt))
    }

    #[napi]
    pub fn save(&self, path: String, names: Vec<String>, session: Option<Value>) -> Result<()> {
        let snap = self.inner.snapshot();
        match session {
            Some(v) if !v.is_null() => {
                let parsed: EdgewiseSession = from_json(v)?;
                logic_core::formats::save_sr_with_session(&snap, &names, Some(&parsed), Path::new(&path)).map_err(err)
            }
            _ => logic_core::formats::save_sr(&snap, &names, Path::new(&path)).map_err(err),
        }
    }

    #[napi]
    pub fn export_vcd(&self, path: String, names: Vec<String>) -> Result<()> {
        logic_core::formats::export_vcd(&self.inner.snapshot(), &names, Path::new(&path)).map_err(err)
    }

    // ---- capture diff (Golden vs. Suspect) ----

    #[napi]
    pub fn pin_reference(&self, marker_a: Option<f64>, channel_names: Vec<String>) -> Result<Value> {
        to_json(self.inner.pin_reference(opt_sample(marker_a), channel_names).map_err(err)?)
    }

    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn load_reference_file(&self, path: String, selected_vars: Option<Vec<u32>>) -> AsyncTask<LoadReferenceTask> {
        AsyncTask::new(LoadReferenceTask {
            engine: self.inner.clone(),
            path: PathBuf::from(path),
            selected_vars: selected_vars.map(|v| v.into_iter().map(|i| i as usize).collect()),
        })
    }

    #[napi]
    pub fn clear_reference(&self) {
        self.inner.clear_reference();
    }

    #[napi]
    pub fn reference_status(&self) -> Result<Value> {
        to_json(self.inner.reference_status())
    }

    #[napi]
    pub fn reference_render(
        &self,
        start_s: f64,
        spp_s: f64,
        width: u32,
        anchor: String,
        cur_marker_a: Option<f64>,
        cur_channels: Vec<String>,
    ) -> Result<Option<BigUint64Array>> {
        let anc = parse_anchor(&anchor)?;
        Ok(self
            .inner
            .reference_render(start_s, spp_s, width, anc, opt_sample(cur_marker_a), cur_channels)
            .map(BigUint64Array::new))
    }

    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn compute_diff(
        &self,
        anchor: String,
        cur_marker_a: Option<f64>,
        tol_ns: f64,
        cur_channels: Vec<String>,
        per_burst_resync: Option<bool>,
    ) -> Result<AsyncTask<ComputeDiffTask>> {
        let anc = parse_anchor(&anchor)?;
        Ok(AsyncTask::new(ComputeDiffTask {
            engine: self.inner.clone(),
            anchor: anc,
            cur_marker_a: opt_sample(cur_marker_a),
            tol_ns,
            cur_channels,
            per_burst_resync: per_burst_resync.unwrap_or(false),
        }))
    }

    // ---- timing contracts (Setup/Hold & Handshake Verifier) ----

    #[napi]
    pub fn suggest_timing_contracts(&self) -> Result<Value> {
        to_json(self.inner.suggest_timing_contracts())
    }

    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn evaluate_timing_contracts(
        &self,
        rules: Value,
        start_sample: Option<f64>,
        end_sample: Option<f64>,
    ) -> Result<AsyncTask<EvaluateTimingContractsTask>> {
        let parsed: Vec<TimingContractRule> = from_json(rules)?;
        Ok(AsyncTask::new(EvaluateTimingContractsTask {
            engine: self.inner.clone(),
            rules: parsed,
            start_sample: opt_sample_clamped(start_sample),
            end_sample: opt_sample_clamped(end_sample),
        }))
    }

    // ---- bus pipeline tracer (Cross-Protocol Causality & End-to-End Latency) ----

    #[napi]
    pub fn suggest_pipelines(&self, channel_names: Vec<String>) -> Result<Value> {
        to_json(self.inner.suggest_pipelines(channel_names))
    }

    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn trace_pipeline(&self, spec: Value) -> Result<AsyncTask<TracePipelineTask>> {
        let parsed: PipelineSpec = from_json(spec)?;
        Ok(AsyncTask::new(TracePipelineTask {
            engine: self.inner.clone(),
            spec: parsed,
        }))
    }
}
