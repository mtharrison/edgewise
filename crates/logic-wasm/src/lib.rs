//! WebAssembly bindings exposing Edgewise's read-only viewer, decoder,
//! simulation, diff, timing contract, and pipeline tracer engine in browsers.

use js_sys::{BigUint64Array, Float32Array, Object, Reflect};
use logic_core::contracts::TimingContractRule;
use logic_core::decoders::{Annotation, DecoderConfig, ProtocolFrame};
use logic_core::diff::DiffAnchor;
use logic_core::engine::{self, StartOptions};
use logic_core::pipeline::PipelineSpec;
use logic_core::session::SegmentRuleMode;
use logic_core::sim::BusFormat;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Arc;
use wasm_bindgen::prelude::*;

fn js_err(msg: impl ToString) -> JsValue {
    JsValue::from_str(&msg.to_string())
}

fn to_json_str<T: Serialize>(v: T) -> Result<String, JsValue> {
    serde_json::to_string(&v).map_err(js_err)
}

fn from_json_str<T: DeserializeOwned>(s: &str) -> Result<T, JsValue> {
    serde_json::from_str(s).map_err(js_err)
}

fn parse_bus_format(s: &str) -> Result<BusFormat, JsValue> {
    match s.to_ascii_lowercase().as_str() {
        "hex" => Ok(BusFormat::Hex),
        "dec" | "decimal" | "unsigned" => Ok(BusFormat::Dec),
        "signed" | "sdec" => Ok(BusFormat::Signed),
        "bin" | "binary" => Ok(BusFormat::Bin),
        "ascii" => Ok(BusFormat::Ascii),
        other => Err(js_err(format!("Unknown bus format '{other}'"))),
    }
}

fn parse_anchor(s: &str) -> Result<DiffAnchor, JsValue> {
    match s {
        "trigger" => Ok(DiffAnchor::Trigger),
        "first_edge" | "firstEdge" => Ok(DiffAnchor::FirstEdge),
        "marker_a" | "markerA" => Ok(DiffAnchor::MarkerA),
        other => Err(js_err(format!("Unknown diff anchor '{other}'"))),
    }
}

fn opt_sample(v: Option<f64>) -> Option<u64> {
    v.filter(|x| x.is_finite() && *x >= 0.0).map(|x| x as u64)
}

#[wasm_bindgen]
pub struct WasmEngine {
    inner: Arc<engine::Engine>,
}

impl Default for WasmEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen]
impl WasmEngine {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        WasmEngine {
            inner: Arc::new(engine::Engine::new()),
        }
    }

    #[wasm_bindgen(js_name = listDevices)]
    pub fn list_devices(&self) -> Result<String, JsValue> {
        to_json_str(self.inner.list_devices())
    }

    #[wasm_bindgen(js_name = rescanDevices)]
    pub fn rescan_devices(&self) -> Result<String, JsValue> {
        to_json_str(self.inner.rescan_devices())
    }

    #[wasm_bindgen(js_name = start)]
    pub fn start(&self, opts_json: &str) -> Result<(), JsValue> {
        let opts: StartOptions = from_json_str(opts_json)?;
        self.inner.start(opts).map_err(js_err)
    }

    #[wasm_bindgen(js_name = stop)]
    pub fn stop(&self) {
        self.inner.stop();
    }

    #[wasm_bindgen(js_name = clear)]
    pub fn clear(&self) {
        self.inner.clear();
    }

    #[wasm_bindgen(js_name = setGlitchFilter)]
    pub fn set_glitch_filter(&self, min_samples: u32) {
        self.inner.set_glitch_filter(min_samples as u64);
    }

    #[wasm_bindgen(js_name = setSamplerate)]
    pub fn set_samplerate(&self, rate: f64) {
        if rate.is_finite() && rate >= 1.0 {
            self.inner.set_samplerate(rate.round() as u64);
        }
    }

    #[wasm_bindgen(js_name = status)]
    pub fn status(&self) -> Result<String, JsValue> {
        to_json_str(self.inner.status())
    }

    /// Interleaved (first, toggleMask) per pixel (64-bit channel words).
    #[wasm_bindgen(js_name = render)]
    pub fn render(&self, start: f64, spp: f64, width: u32) -> BigUint64Array {
        let data = self.inner.snapshot().render(start, spp, width as usize);
        let out = BigUint64Array::new_with_length(data.len() as u32);
        out.copy_from(&data);
        out
    }

    #[wasm_bindgen(js_name = samples)]
    pub fn samples(&self, start: f64, count: u32) -> BigUint64Array {
        let data = self
            .inner
            .snapshot()
            .samples(start.max(0.0) as u64, count as u64);
        let out = BigUint64Array::new_with_length(data.len() as u32);
        out.copy_from(&data);
        out
    }

    /// Interleaved (min, max) voltage pairs per pixel for an analog channel.
    #[wasm_bindgen(js_name = analogRender)]
    pub fn analog_render(&self, channel: u32, start: f64, spp: f64, width: u32) -> Float32Array {
        let data = self
            .inner
            .snapshot()
            .analog
            .render(channel as usize, start, spp, width as usize);
        let out = Float32Array::new_with_length(data.len() as u32);
        out.copy_from(&data);
        out
    }

    /// Raw f32 voltage samples for a zoomed-in analog channel view.
    #[wasm_bindgen(js_name = analogSamples)]
    pub fn analog_samples(&self, channel: u32, start: f64, count: u32) -> Float32Array {
        let data = self
            .inner
            .snapshot()
            .analog
            .samples(channel as usize, start.max(0.0) as u64, count as u64);
        let out = Float32Array::new_with_length(data.len() as u32);
        out.copy_from(&data);
        out
    }

    #[wasm_bindgen(js_name = analogValueAt)]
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

    #[wasm_bindgen(js_name = analogRange)]
    pub fn analog_range(&self, channel: u32, start: f64, end: f64) -> Result<String, JsValue> {
        let s = self.inner.snapshot();
        let r = s
            .analog
            .range(channel as usize, start.max(0.0) as u64, end.max(0.0) as u64);
        to_json_str(r.map_or(Value::Null, |(min, max)| json!({ "min": min, "max": max })))
    }

    #[wasm_bindgen(js_name = measure)]
    pub fn measure(&self, channel: u32, sample: f64) -> Result<String, JsValue> {
        if sample < 0.0 || channel >= logic_core::capture::MAX_CHANNELS as u32 {
            return Ok("null".into());
        }
        to_json_str(self.inner.measure(channel as u8, sample as u64))
    }

    #[wasm_bindgen(js_name = findEdge)]
    pub fn find_edge(&self, channel: u32, from: f64, forward: bool) -> Option<f64> {
        if channel >= logic_core::capture::MAX_CHANNELS as u32 {
            return None;
        }
        let s = self.inner.snapshot();
        let m = 1u64 << channel;
        let from = from.max(0.0) as u64;
        let r = if forward {
            s.next_change(m, from)
        } else {
            s.prev_change(m, from.saturating_sub(1))
        };
        r.map(|v| v as f64)
    }

    #[wasm_bindgen(js_name = burstAt)]
    pub fn burst_at(
        &self,
        channel: u32,
        sample: f64,
        max_gap: f64,
        tolerance: f64,
    ) -> Result<String, JsValue> {
        if channel >= logic_core::capture::MAX_CHANNELS as u32 {
            return Ok("null".into());
        }
        let s = self.inner.snapshot();
        let r = s.burst_at(
            1u64 << channel,
            sample.max(0.0) as u64,
            max_gap.ceil() as u64,
            tolerance.ceil() as u64,
            10_000,
        );
        to_json_str(r.map_or(Value::Null, |(start, end)| json!({ "start": start, "end": end })))
    }

    #[wasm_bindgen(js_name = channelStats)]
    pub fn channel_stats(&self, start: f64, end: f64) -> Result<String, JsValue> {
        to_json_str(
            self.inner
                .channel_stats(start.max(0.0) as u64, end.max(0.0) as u64),
        )
    }

    #[wasm_bindgen(js_name = autoDetect)]
    pub fn auto_detect(&self) -> Result<String, JsValue> {
        to_json_str(self.inner.auto_detect())
    }

    #[wasm_bindgen(js_name = autoDetectWithNames)]
    pub fn auto_detect_with_names(&self, channel_names_json: &str) -> Result<String, JsValue> {
        let names: Vec<String> = from_json_str(channel_names_json)?;
        to_json_str(self.inner.auto_detect_with_names(&names))
    }

    #[wasm_bindgen(js_name = detectUartBaud)]
    pub fn detect_uart_baud(&self, channel: u32, invert: bool) -> Option<f64> {
        self.inner.detect_uart_baud(channel as u8, invert)
    }

    #[wasm_bindgen(js_name = findAnomalies)]
    pub fn find_anomalies(
        &self,
        channel_names_json: &str,
        glitch_max_samples: u32,
        limit: u32,
    ) -> Result<String, JsValue> {
        let names: Vec<String> = from_json_str(channel_names_json)?;
        to_json_str(
            self.inner
                .find_anomalies(&names, glitch_max_samples as u64, limit as usize),
        )
    }

    #[wasm_bindgen(js_name = diagnosticReport)]
    pub fn diagnostic_report(&self, channel_names_json: &str) -> Result<String, JsValue> {
        let names: Vec<String> = from_json_str(channel_names_json)?;
        Ok(self.inner.diagnostic_report(&names))
    }

    #[wasm_bindgen(js_name = hardwareTrace)]
    pub fn hardware_trace(&self) -> Result<String, JsValue> {
        to_json_str(self.inner.hardware_trace())
    }

    // ---- native Rust protocol decoders ----

    #[wasm_bindgen(js_name = addDecoder)]
    pub fn add_decoder(&self, config_json: &str) -> Result<u32, JsValue> {
        let cfg: DecoderConfig = from_json_str(config_json)?;
        Ok(self.inner.add_decoder(cfg))
    }

    #[wasm_bindgen(js_name = updateDecoder)]
    pub fn update_decoder(&self, id: u32, config_json: &str) -> Result<(), JsValue> {
        self.inner.update_decoder(id, from_json_str(config_json)?);
        Ok(())
    }

    #[wasm_bindgen(js_name = removeDecoder)]
    pub fn remove_decoder(&self, id: u32) {
        self.inner.remove_decoder(id);
    }

    #[wasm_bindgen(js_name = decode)]
    pub fn decode(&self, id: u32) {
        self.inner.decode(id);
    }

    #[wasm_bindgen(js_name = decoderRows)]
    pub fn decoder_rows(&self, config_json: &str) -> Result<String, JsValue> {
        let cfg: DecoderConfig = from_json_str(config_json)?;
        let rows: Vec<String> = cfg.rows().into_iter().map(String::from).collect();
        to_json_str(rows)
    }

    #[wasm_bindgen(js_name = decoderBusy)]
    pub fn decoder_busy(&self, id: u32) -> bool {
        self.inner.decoder_busy(id)
    }

    #[wasm_bindgen(js_name = decoderFrames)]
    pub fn decoder_frames(&self, id: u32) -> Result<String, JsValue> {
        to_json_str(self.inner.decoder_frames(id))
    }

    // ---- external decoders (100% MIT Web Worker custom JS plugins) ----

    #[wasm_bindgen(js_name = addExternalDecoder)]
    pub fn add_external_decoder(
        &self,
        kind: &str,
        name: &str,
        row_names_json: &str,
    ) -> Result<u32, JsValue> {
        let row_names: Vec<String> = from_json_str(row_names_json)?;
        Ok(self
            .inner
            .add_external_decoder(kind.to_string(), name.to_string(), row_names))
    }

    #[wasm_bindgen(js_name = updateExternalDecoder)]
    pub fn update_external_decoder(
        &self,
        id: u32,
        name: &str,
        row_names_json: &str,
    ) -> Result<(), JsValue> {
        let row_names: Vec<String> = from_json_str(row_names_json)?;
        self.inner
            .update_external_decoder(id, name.to_string(), row_names);
        Ok(())
    }

    #[wasm_bindgen(js_name = setExternalDecoderBusy)]
    pub fn set_external_decoder_busy(&self, id: u32, busy: bool) {
        self.inner.set_external_decoder_busy(id, busy);
    }

    #[wasm_bindgen(js_name = setExternalAnnotations)]
    pub fn set_external_annotations(&self, id: u32, rows_json: &str) -> Result<(), JsValue> {
        let parsed: Vec<Vec<Annotation>> = from_json_str(rows_json)?;
        self.inner.set_external_annotations(id, parsed);
        Ok(())
    }

    #[wasm_bindgen(js_name = setExternalFrames)]
    pub fn set_external_frames(&self, id: u32, frames_json: &str) -> Result<(), JsValue> {
        let parsed: Vec<ProtocolFrame> = from_json_str(frames_json)?;
        self.inner.set_external_frames(id, parsed);
        Ok(())
    }

    /// Extract edge-change transitions on `channel_mask` (decimal or `0x`-prefixed
    /// 64-bit unsigned integer string) into a JS object with packed interleaved
    /// `[sample, value, ...]` `BigUint64Array` data for zero-copy Web Worker transfer.
    #[wasm_bindgen(js_name = extractTransitions)]
    pub fn extract_transitions(
        &self,
        channel_mask: &str,
        max_transitions: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let trimmed = channel_mask.trim();
        let mask = if let Some(hex) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
        {
            u64::from_str_radix(hex, 16).map_err(js_err)?
        } else if trimmed.is_empty() {
            0u64
        } else {
            trimmed.parse::<u64>().map_err(js_err)?
        };
        let max_t = match max_transitions {
            Some(0) => usize::MAX,
            Some(n) => n as usize,
            None => 250_000,
        };
        let stream = self.inner.extract_transitions(mask, max_t);
        let mut interleaved = Vec::with_capacity(stream.transitions.len() * 2);
        for &(sample, val) in &stream.transitions {
            interleaved.push(sample);
            interleaved.push(val);
        }
        let data = BigUint64Array::new_with_length(interleaved.len() as u32);
        data.copy_from(&interleaved);

        let obj = Object::new();
        Reflect::set(
            &obj,
            &JsValue::from_str("captureId"),
            &JsValue::from_f64(stream.capture_id as f64),
        )?;
        Reflect::set(
            &obj,
            &JsValue::from_str("samplerate"),
            &JsValue::from_f64(stream.samplerate as f64),
        )?;
        Reflect::set(
            &obj,
            &JsValue::from_str("totalSamples"),
            &JsValue::from_f64(stream.total_samples as f64),
        )?;
        Reflect::set(
            &obj,
            &JsValue::from_str("channels"),
            &JsValue::from_f64(stream.channels as f64),
        )?;
        Reflect::set(
            &obj,
            &JsValue::from_str("initialValue"),
            &JsValue::from_str(&stream.initial_value.to_string()),
        )?;
        Reflect::set(
            &obj,
            &JsValue::from_str("truncated"),
            &JsValue::from_bool(stream.truncated),
        )?;
        Reflect::set(
            &obj,
            &JsValue::from_str("transitionCount"),
            &JsValue::from_f64(stream.transitions.len() as f64),
        )?;
        Reflect::set(&obj, &JsValue::from_str("data"), &data)?;
        Ok(obj.into())
    }

    #[wasm_bindgen(js_name = annotations)]
    pub fn annotations(
        &self,
        id: u32,
        row: u32,
        start: f64,
        end: f64,
        min_width: f64,
        limit: u32,
    ) -> Result<String, JsValue> {
        to_json_str(self.inner.annotations(
            id,
            row as usize,
            start.max(0.0) as u64,
            end.max(0.0) as u64,
            min_width,
            limit as usize,
        ))
    }

    #[wasm_bindgen(js_name = annotationPage)]
    pub fn annotation_page(
        &self,
        id: u32,
        row: u32,
        offset: u32,
        limit: u32,
    ) -> Result<String, JsValue> {
        let (total, items) =
            self.inner
                .annotation_page(id, row as usize, offset as usize, limit as usize);
        to_json_str(json!({ "total": total, "items": items }))
    }

    #[wasm_bindgen(js_name = annotationPageFiltered)]
    pub fn annotation_page_filtered(
        &self,
        id: u32,
        row: u32,
        offset: u32,
        limit: u32,
        query: &str,
        class_filter: &str,
    ) -> Result<String, JsValue> {
        to_json_str(self.inner.annotation_page_filtered(
            id,
            row as usize,
            offset as usize,
            limit as usize,
            query,
            class_filter,
        ))
    }

    #[wasm_bindgen(js_name = annotationTerminal)]
    pub fn annotation_terminal(
        &self,
        id: u32,
        row: u32,
        max_lines: u32,
    ) -> Result<String, JsValue> {
        to_json_str(
            self.inner
                .annotation_terminal(id, row as usize, max_lines as usize),
        )
    }

    #[wasm_bindgen(js_name = annotationIndex)]
    pub fn annotation_index(&self, id: u32, row: u32, sample: f64) -> u32 {
        self.inner
            .annotation_index(id, row as usize, sample.max(0.0) as u64) as u32
    }

    #[wasm_bindgen(js_name = segmentPage)]
    pub fn segment_page(
        &self,
        id: u32,
        rule_json: Option<String>,
        offset: u32,
        limit: u32,
        query: &str,
    ) -> Result<String, JsValue> {
        let parsed: SegmentRuleMode = match rule_json {
            Some(s) if !s.is_empty() && s != "null" => from_json_str(&s)?,
            _ => SegmentRuleMode::Auto,
        };
        to_json_str(
            self.inner
                .segment_page(id, &parsed, offset as usize, limit as usize, query),
        )
    }

    #[wasm_bindgen(js_name = segmentDetail)]
    pub fn segment_detail(
        &self,
        id: u32,
        rule_json: Option<String>,
        index: u32,
    ) -> Result<String, JsValue> {
        let parsed: SegmentRuleMode = match rule_json {
            Some(s) if !s.is_empty() && s != "null" => from_json_str(&s)?,
            _ => SegmentRuleMode::Auto,
        };
        to_json_str(self.inner.segment_detail(id, &parsed, index as usize))
    }

    // ---- in-memory capture & simulation loaders ----

    #[wasm_bindgen(js_name = loadSessionBytes)]
    pub fn load_session_bytes(&self, bytes: &[u8], label: &str) -> Result<String, JsValue> {
        to_json_str(self.inner.load_session_bytes(bytes, label).map_err(js_err)?)
    }

    #[wasm_bindgen(js_name = loadSrWithRate)]
    pub fn load_sr_with_rate(
        &self,
        bytes: &[u8],
        label: &str,
        samplerate: Option<f64>,
    ) -> Result<String, JsValue> {
        let rate_override = match samplerate {
            Some(r) if r.is_finite() && r >= 1.0 => Some(r.round() as u64),
            Some(_) => return Err(js_err("Sample rate override must be > 0")),
            None => None,
        };
        to_json_str(
            self.inner
                .load_session_bytes_with_rate(bytes, label, rate_override)
                .map_err(js_err)?,
        )
    }

    #[wasm_bindgen(js_name = inspectSimBytes)]
    pub fn inspect_sim_bytes(&self, bytes: &[u8], label: &str) -> Result<String, JsValue> {
        to_json_str(self.inner.inspect_sim_bytes(bytes, label).map_err(js_err)?)
    }

    #[wasm_bindgen(js_name = loadSimBytes)]
    pub fn load_sim_bytes(
        &self,
        bytes: &[u8],
        label: &str,
        selected_vars_json: Option<String>,
    ) -> Result<String, JsValue> {
        let vars: Option<Vec<usize>> = match selected_vars_json {
            Some(s) if !s.is_empty() && s != "null" => Some(from_json_str(&s)?),
            _ => None,
        };
        to_json_str(
            self.inner
                .load_sim_bytes(bytes, label, vars.as_deref())
                .map_err(js_err)?,
        )
    }

    #[wasm_bindgen(js_name = simMeta)]
    pub fn sim_meta(&self) -> Result<String, JsValue> {
        to_json_str(self.inner.sim_meta())
    }

    #[wasm_bindgen(js_name = scalarStates)]
    pub fn scalar_states(
        &self,
        channel: u32,
        start: f64,
        end: f64,
        min_width: f64,
        limit: u32,
    ) -> Result<String, JsValue> {
        to_json_str(self.inner.scalar_states(
            channel as usize,
            start.max(0.0) as u64,
            end.max(0.0) as u64,
            min_width,
            limit as usize,
        ))
    }

    #[wasm_bindgen(js_name = busSpans)]
    pub fn bus_spans(
        &self,
        bus_id: u32,
        start: f64,
        end: f64,
        min_width: f64,
        format: &str,
        limit: u32,
    ) -> Result<String, JsValue> {
        let fmt = parse_bus_format(format)?;
        to_json_str(self.inner.bus_spans(
            bus_id,
            start.max(0.0) as u64,
            end.max(0.0) as u64,
            min_width,
            fmt,
            limit as usize,
        ))
    }

    #[wasm_bindgen(js_name = busValueAt)]
    pub fn bus_value_at(&self, bus_id: u32, sample: f64, format: &str) -> Result<String, JsValue> {
        let fmt = parse_bus_format(format)?;
        to_json_str(self.inner.bus_value_at(bus_id, sample.max(0.0) as u64, fmt))
    }

    // ---- capture diff (Golden vs. Suspect) ----

    #[wasm_bindgen(js_name = pinReference)]
    pub fn pin_reference(
        &self,
        marker_a: Option<f64>,
        channel_names_json: &str,
    ) -> Result<String, JsValue> {
        let names: Vec<String> = from_json_str(channel_names_json)?;
        to_json_str(
            self.inner
                .pin_reference(opt_sample(marker_a), names)
                .map_err(js_err)?,
        )
    }

    #[wasm_bindgen(js_name = loadReferenceBytes)]
    pub fn load_reference_bytes(
        &self,
        bytes: &[u8],
        label: &str,
        selected_vars_json: Option<String>,
    ) -> Result<String, JsValue> {
        let vars: Option<Vec<usize>> = match selected_vars_json {
            Some(s) if !s.is_empty() && s != "null" => Some(from_json_str(&s)?),
            _ => None,
        };
        to_json_str(
            self.inner
                .load_reference_bytes(bytes, label, vars.as_deref())
                .map_err(js_err)?,
        )
    }

    #[wasm_bindgen(js_name = clearReference)]
    pub fn clear_reference(&self) {
        self.inner.clear_reference();
    }

    #[wasm_bindgen(js_name = referenceStatus)]
    pub fn reference_status(&self) -> Result<String, JsValue> {
        to_json_str(self.inner.reference_status())
    }

    #[wasm_bindgen(js_name = referenceRender)]
    pub fn reference_render(
        &self,
        start_s: f64,
        spp_s: f64,
        width: u32,
        anchor: &str,
        cur_marker_a: Option<f64>,
        cur_channels_json: &str,
    ) -> Result<Option<BigUint64Array>, JsValue> {
        let anc = parse_anchor(anchor)?;
        let names: Vec<String> = from_json_str(cur_channels_json)?;
        Ok(self
            .inner
            .reference_render(start_s, spp_s, width, anc, opt_sample(cur_marker_a), names)
            .map(|data| {
                let out = BigUint64Array::new_with_length(data.len() as u32);
                out.copy_from(&data);
                out
            }))
    }

    #[wasm_bindgen(js_name = computeDiff)]
    pub fn compute_diff(
        &self,
        anchor: &str,
        cur_marker_a: Option<f64>,
        tol_ns: f64,
        cur_channels_json: &str,
        per_burst_resync: Option<bool>,
    ) -> Result<String, JsValue> {
        let anc = parse_anchor(anchor)?;
        let names: Vec<String> = from_json_str(cur_channels_json)?;
        to_json_str(
            self.inner
                .compute_diff(
                    anc,
                    opt_sample(cur_marker_a),
                    tol_ns,
                    names,
                    per_burst_resync.unwrap_or(false),
                )
                .map_err(js_err)?,
        )
    }

    // ---- timing contracts ----

    #[wasm_bindgen(js_name = suggestTimingContracts)]
    pub fn suggest_timing_contracts(&self) -> Result<String, JsValue> {
        to_json_str(self.inner.suggest_timing_contracts())
    }

    #[wasm_bindgen(js_name = evaluateTimingContracts)]
    pub fn evaluate_timing_contracts(
        &self,
        rules_json: &str,
        start_sample: Option<f64>,
        end_sample: Option<f64>,
    ) -> Result<String, JsValue> {
        let rules: Vec<TimingContractRule> = from_json_str(rules_json)?;
        to_json_str(self.inner.evaluate_timing_contracts(
            rules,
            opt_sample(start_sample),
            opt_sample(end_sample),
        ))
    }

    // ---- bus pipeline tracer ----

    #[wasm_bindgen(js_name = suggestPipelines)]
    pub fn suggest_pipelines(&self, channel_names_json: &str) -> Result<String, JsValue> {
        let names: Vec<String> = from_json_str(channel_names_json)?;
        to_json_str(self.inner.suggest_pipelines(names))
    }

    #[wasm_bindgen(js_name = tracePipeline)]
    pub fn trace_pipeline(&self, spec_json: &str) -> Result<String, JsValue> {
        let spec: PipelineSpec = from_json_str(spec_json)?;
        to_json_str(self.inner.trace_pipeline(spec))
    }
}
