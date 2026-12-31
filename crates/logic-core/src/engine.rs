//! Top-level state shared with the UI: current capture, acquisition thread,
//! and decoder instances. All methods are cheap except where noted; heavy
//! work runs on background threads.

use crate::analog::AnalogChannelMeta;
use crate::analyze::{self, Anomaly, AutoDetectResult, ChannelStats};
use crate::bursts::{self, SegmentDetail, SegmentPage};
use crate::capture::{channel_mask, unitsize_for_channels, Capture, Snapshot, MAX_CHANNELS};
use crate::contracts::{self, TimingContractResult, TimingContractRule};
use crate::decoders::{self, Annotation, DecoderConfig, FilteredPage, ProtocolFrame, TerminalLine};
use crate::devices;
#[cfg(feature = "hardware")]
use crate::devices::sigrok;
use crate::diff::{
    self, CaptureDiffReport, DiffAnchor, ReferenceCapture, ReferenceDecoder, ReferenceSummary,
};
use crate::pipeline::{self, PipelineSpec, PipelineTraceReport};
use crate::session::{EdgewiseSession, SegmentRuleMode};
use crate::sim::{self, BusFormat, BusSpan, SimInspectResult, SimulationData, SimulationMeta, StateSpan};
use crate::trigger::{pretrigger_samples, Feeder, PulseTrigger, TriggerTerm};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::thread::JoinHandle;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartOptions {
    pub device_id: String,
    pub samplerate: u64,
    /// 0 = run until stopped.
    #[serde(default)]
    pub sample_limit: u64,
    #[serde(default)]
    pub trigger: Vec<TriggerTerm>,
    #[serde(default)]
    pub pulse_trigger: Option<PulseTrigger>,
    #[serde(default = "default_pre")]
    pub pretrigger: f64,
    /// Seconds kept before the trigger when `sample_limit` is 0.
    #[serde(default = "default_pre")]
    pub pretrigger_time: f64,
    /// Optional input logic threshold in volts (for hardware with programmable DACs such as SLogic16U3).
    #[serde(default)]
    pub voltage_threshold: Option<f64>,
}

fn default_pre() -> f64 {
    0.1
}

#[derive(Clone, Debug, Serialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum AcqState {
    #[default]
    Idle,
    Starting,
    Waiting,
    Running,
    Done,
    Error,
}

#[derive(Clone, Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub state: AcqState,
    pub message: String,
    pub samples: u64,
    pub samplerate: u64,
    pub channels: usize,
    pub trigger: Option<u64>,
    pub capture_id: u64,
    pub decoding: bool,
    pub decode_gen: u64,
    /// Seconds kept before the trigger when the memory cap cut the pre-trigger time short.
    pub pretrigger_kept: Option<f64>,
    /// Active non-destructive glitch filter minimum pulse width in samples (0 = off).
    pub glitch_filter: u64,
    /// Synchronized analog channels attached to the active capture.
    pub analog_channels: Vec<AnalogChannelMeta>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadedCapture {
    pub names: Vec<String>,
    pub session: Option<EdgewiseSession>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sim: Option<SimulationMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_samplerate: Option<bool>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Measurement {
    pub high: bool,
    pub start: u64,
    pub end: u64,
    pub period: Option<u64>,
    pub high_time: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransitionStream {
    pub capture_id: u64,
    pub samplerate: u64,
    pub total_samples: u64,
    pub channels: usize,
    pub initial_value: u64,
    pub truncated: bool,
    pub transitions: Vec<(u64, u64)>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoderFrames {
    pub capture_id: u64,
    pub samplerate: u64,
    pub total_samples: u64,
    pub busy: bool,
    pub frames: Vec<ProtocolFrame>,
}

#[cfg(not(target_arch = "wasm32"))]
struct Acquisition {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

enum DecoderSource {
    Native(DecoderConfig),
    External {
        kind: String,
        name: String,
        row_names: Vec<String>,
    },
}

impl DecoderSource {
    fn kind_name(&self) -> &str {
        match self {
            DecoderSource::Native(c) => c.kind_name(),
            DecoderSource::External { name, kind, .. } => {
                if name.is_empty() { kind.as_str() } else { name.as_str() }
            }
        }
    }

    fn row_names(&self) -> Vec<String> {
        match self {
            DecoderSource::Native(c) => c.rows().into_iter().map(String::from).collect(),
            DecoderSource::External { row_names, .. } => row_names.clone(),
        }
    }

    fn native(&self) -> Option<&DecoderConfig> {
        match self {
            DecoderSource::Native(c) => Some(c),
            DecoderSource::External { .. } => None,
        }
    }
}

struct Decoder {
    source: DecoderSource,
    rows: Arc<RwLock<Vec<Vec<Annotation>>>>,
    frames: Arc<RwLock<Vec<ProtocolFrame>>>,
    cancel: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
}

pub struct Engine {
    fw_dirs: Mutex<Vec<PathBuf>>,
    #[cfg(feature = "hardware")]
    sigrok_path: Mutex<Option<PathBuf>>,
    #[cfg(feature = "hardware")]
    sigrok_cli: Mutex<Option<sigrok::Cli>>,
    /// Result of the last rescan, reused by every listing.
    #[cfg(feature = "hardware")]
    sigrok_devices: Mutex<Vec<sigrok::SigrokDevice>>,
    raw_capture: Mutex<Arc<Capture>>,
    capture: Mutex<Arc<Capture>>,
    glitch_filter_samples: AtomicU64,
    capture_id: AtomicU64,
    #[cfg(not(target_arch = "wasm32"))]
    acq: Mutex<Option<Acquisition>>,
    status: Arc<Mutex<Status>>,
    decoders: Mutex<HashMap<u32, Decoder>>,
    next_decoder: AtomicU64,
    decode_gen: Arc<AtomicU64>,
    reference: Mutex<Option<ReferenceCapture>>,
    sim: Mutex<Option<Arc<SimulationData>>>,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    pub fn new() -> Engine {
        let initial = Arc::new(Capture::new(1_000_000, 8));
        Engine {
            fw_dirs: Mutex::new(Vec::new()),
            #[cfg(feature = "hardware")]
            sigrok_path: Mutex::new(None),
            #[cfg(feature = "hardware")]
            sigrok_cli: Mutex::new(None),
            #[cfg(feature = "hardware")]
            sigrok_devices: Mutex::new(Vec::new()),
            raw_capture: Mutex::new(initial.clone()),
            capture: Mutex::new(initial),
            glitch_filter_samples: AtomicU64::new(0),
            capture_id: AtomicU64::new(0),
            #[cfg(not(target_arch = "wasm32"))]
            acq: Mutex::new(None),
            status: Arc::new(Mutex::new(Status::default())),
            decoders: Mutex::new(HashMap::new()),
            next_decoder: AtomicU64::new(1),
            decode_gen: Arc::new(AtomicU64::new(0)),
            reference: Mutex::new(None),
            sim: Mutex::new(None),
        }
    }

    pub fn set_firmware_dirs(&self, dirs: Vec<PathBuf>) {
        *self.fw_dirs.lock() = dirs;
    }

    /// Copies Saleae Logic 8 firmware out of an installed Saleae Logic 2 into the
    /// first firmware folder. Call only after the user has agreed to the copy.
    #[cfg(feature = "hardware")]
    pub fn import_saleae_firmware(&self, source_path: Option<PathBuf>) -> Result<usize, String> {
        devices::saleae::import_from_logic2_path(&self.fw_dirs.lock(), source_path.as_deref())
    }

    /// Path to use for `sigrok-cli` instead of searching for it.
    #[cfg(feature = "hardware")]
    pub fn set_sigrok_path(&self, path: Option<PathBuf>) {
        *self.sigrok_path.lock() = path;
    }

    /// Cheap: never runs `sigrok-cli`; sigrok devices come from the last rescan.
    pub fn list_devices(&self) -> Vec<devices::DeviceInfo> {
        #[cfg(feature = "hardware")]
        {
            devices::list(&self.fw_dirs.lock(), &self.sigrok_devices.lock())
        }
        #[cfg(not(feature = "hardware"))]
        {
            devices::list_demo_only()
        }
    }

    /// Slow (up to ~10 s): locates `sigrok-cli`, scans for its devices, then lists.
    #[cfg(feature = "hardware")]
    pub fn rescan_devices(&self) -> Vec<devices::DeviceInfo> {
        devices::sump::clear_retry_cache();
        self.rescan_with(std::env::var("EDGEWISE_SIGROK_DRIVERS").ok().as_deref(), &sigrok::TIMEOUTS);
        self.list_devices()
    }

    #[cfg(not(feature = "hardware"))]
    pub fn rescan_devices(&self) -> Vec<devices::DeviceInfo> {
        self.list_devices()
    }

    #[cfg(feature = "hardware")]
    fn rescan_with(&self, extra: Option<&str>, t: &sigrok::Timeouts) {
        let given = self.sigrok_path.lock().clone();
        let candidates = sigrok::candidates(std::env::var_os("PATH").as_deref());
        // No engine lock is held while sigrok-cli runs.
        let cli = sigrok::locate(given.as_deref(), &candidates, t);
        let found = match &cli {
            Some(c) => sigrok::scan(c, &sigrok::allowed_drivers(&c.drivers, extra), t),
            None => vec![],
        };
        *self.sigrok_cli.lock() = cli;
        *self.sigrok_devices.lock() = found;
    }

    /// The `sigrok-cli` found by the last rescan, or where to download it.
    #[cfg(feature = "hardware")]
    pub fn sigrok_status(&self) -> sigrok::Status {
        sigrok::Status::of(self.sigrok_cli.lock().as_ref())
    }

    /// Enumerate host serial ports for manual OLS/SUMP connection (never opens or probes ports).
    #[cfg(feature = "hardware")]
    pub fn list_serial_ports(&self) -> Vec<devices::sump::SerialPortEntry> {
        devices::sump::list_serial_ports()
    }

    /// Explicitly probe a serial port for an OLS/SUMP analyzer and register it on success.
    #[cfg(feature = "hardware")]
    pub fn connect_serial_device(&self, port_name: &str, baud_rate: u32) -> Result<devices::DeviceInfo, String> {
        devices::sump::connect_serial_device(port_name, baud_rate)
    }

    /// Disconnect and unregister a previously connected OLS/SUMP serial device.
    #[cfg(feature = "hardware")]
    pub fn disconnect_serial_device(&self, device_id: &str) -> bool {
        devices::sump::disconnect_serial_device(device_id)
    }

    /// Update the remembered paired USB serial devices used for automatic reconnect.
    #[cfg(feature = "hardware")]
    pub fn set_paired_serial_devices(&self, entries: Vec<devices::sump::PairedSerialDevice>) {
        devices::sump::set_paired_serial_devices(entries);
    }

    /// Return actionable diagnostics for plugged-in paired USB serial devices that
    /// failed to open or did not respond to SUMP.
    #[cfg(feature = "hardware")]
    pub fn list_paired_serial_issues(&self) -> Vec<devices::sump::PairedSerialIssue> {
        devices::sump::list_paired_serial_issues()
    }

    /// Snapshot the bounded in-memory hardware/serial debug trace ring buffer
    /// (empty on `wasm32`).
    pub fn hardware_trace(&self) -> Vec<devices::trace::HardwareTraceEvent> {
        devices::trace::snapshot()
    }

    pub fn snapshot(&self) -> Snapshot {
        self.capture.lock().snapshot()
    }

    fn replace_capture(&self, cap: Arc<Capture>) {
        self.replace_capture_with_sim(cap, None);
    }

    fn replace_capture_with_sim(&self, cap: Arc<Capture>, sim: Option<Arc<SimulationData>>) {
        *self.raw_capture.lock() = cap.clone();
        *self.capture.lock() = cap;
        *self.sim.lock() = sim;
        self.glitch_filter_samples.store(0, Ordering::Relaxed);
        self.capture_id.fetch_add(1, Ordering::Relaxed);
    }

    /// Apply or clear a non-destructive glitch filter (min pulse width in samples; 0 = raw capture).
    pub fn set_glitch_filter(&self, min_samples: u64) {
        let st = self.status.lock();
        if matches!(st.state, AcqState::Starting | AcqState::Waiting | AcqState::Running) {
            return;
        }
        drop(st);
        let raw = self.raw_capture.lock().clone();
        let next = if min_samples <= 1 {
            self.glitch_filter_samples.store(0, Ordering::Relaxed);
            raw
        } else {
            self.glitch_filter_samples.store(min_samples, Ordering::Relaxed);
            Arc::new(analyze::glitch_filter(&raw.snapshot(), min_samples))
        };
        *self.capture.lock() = next;
        self.capture_id.fetch_add(1, Ordering::Relaxed);
    }

    /// Override the active capture's sample rate in Hz (e.g. for `.sr` files omitting
    /// `samplerate` metadata). Ignored while live acquisition is active or when `rate == 0`.
    pub fn set_samplerate(&self, rate: u64) {
        if rate == 0 {
            return;
        }
        let st = self.status.lock();
        if matches!(st.state, AcqState::Starting | AcqState::Waiting | AcqState::Running) {
            return;
        }
        drop(st);
        self.raw_capture.lock().set_samplerate(rate);
        self.capture.lock().set_samplerate(rate);
        self.capture_id.fetch_add(1, Ordering::Relaxed);
    }

    pub fn start(&self, opts: StartOptions) -> Result<(), String> {
        self.stop();
        #[cfg(feature = "hardware")]
        let driver = {
            let fw = self.fw_dirs.lock().clone();
            devices::open(&opts.device_id, &fw, &self.sigrok_devices.lock())?
        };
        #[cfg(not(feature = "hardware"))]
        let driver = devices::open_demo_only(&opts.device_id)?;
        self.start_with_driver(driver, opts)
    }

    fn start_with_driver(&self, mut driver: Box<dyn devices::Driver>, opts: StartOptions) -> Result<(), String> {
        if let Some(v) = opts.voltage_threshold {
            driver.set_voltage_threshold(v);
        }
        let triggers_armed = !opts.trigger.is_empty() || opts.pulse_trigger.is_some();
        driver.set_sample_limit(opts.sample_limit);
        driver.set_trigger_armed(triggers_armed);
        devices::trace::record(
            "engine",
            "ACQ_START",
            format!(
                "driver={} samplerate={} sample_limit={} triggers_armed={}",
                opts.device_id, opts.samplerate, opts.sample_limit, triggers_armed
            ),
        );
        let channels = driver.channels();
        let analog_names = driver.analog_channels();
        let cap = Arc::new(Capture::new(opts.samplerate, channels));
        if !analog_names.is_empty() {
            cap.set_analog_channels(analog_names, "V");
        }
        self.replace_capture(cap.clone());
        {
            let mut st = self.status.lock();
            st.state = AcqState::Starting;
            st.message.clear();
            st.pretrigger_kept = None;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let status = self.status.clone();
        let stop2 = stop.clone();
        let device_id_log = opts.device_id.clone();
        let run_acq = move || {
            let unit = unitsize_for_channels(channels);
            let (pre_samples, capped) = pretrigger_samples(opts.pretrigger_time, opts.samplerate, unit);
            let capped = capped && opts.sample_limit == 0;
            let cap_ref = cap.clone();
            let feeder = std::cell::RefCell::new(Feeder::with_pulse(
                cap,
                unit,
                opts.sample_limit,
                &opts.trigger,
                opts.pulse_trigger.as_ref(),
                opts.pretrigger,
                pre_samples,
            ));
            let mut announced = false;
            let mut driver_samples: u64 = 0;
            let mut analog_sink = |ch: usize, samples: &[f32]| {
                feeder.borrow_mut().stage_analog(ch, samples);
            };
            let mut sink = |d: &[u8]| {
                driver_samples += (d.len() / unit) as u64;
                let mut f = feeder.borrow_mut();
                if !announced {
                    status.lock().state = if f.armed() { AcqState::Waiting } else { AcqState::Running };
                    announced = true;
                }
                let was_armed = f.armed();
                let more = f.push(d);
                if was_armed && !f.armed() {
                    let mut st = status.lock();
                    st.state = AcqState::Running;
                    // Only a full ring was cut by the cap; a shorter one holds all there was.
                    if capped && f.trigger_at() == Some(pre_samples) {
                        st.pretrigger_kept = Some(pre_samples as f64 / opts.samplerate as f64);
                    }
                }
                more
            };
            let progress = |m: &str| status.lock().message = m.to_string();
            let res = driver.acquire_mixed(opts.samplerate, &mut sink, &mut analog_sink, &stop2, &progress);
            let still_armed = feeder.borrow().armed();
            let kept = cap_ref.len();
            let stopped = stop2.load(Ordering::Relaxed);
            let mut st = status.lock();
            match res {
                Ok(()) => {
                    st.state = AcqState::Done;
                    if still_armed && kept == 0 && !stopped {
                        st.message = "Trigger did not fire before capture ended".into();
                    } else {
                        st.message.clear();
                    }
                    let detail = if st.message.is_empty() {
                        format!(
                            "driver={device_id_log} state=done driver_samples={driver_samples} capture_samples_kept={kept} triggers_armed={triggers_armed}"
                        )
                    } else {
                        format!(
                            "driver={device_id_log} state=done driver_samples={driver_samples} capture_samples_kept={kept} triggers_armed={triggers_armed} msg={}",
                            st.message
                        )
                    };
                    devices::trace::record("engine", "ACQ_END", detail);
                }
                Err(e) => {
                    devices::trace::record(
                        "engine",
                        "ACQ_END",
                        format!(
                            "driver={device_id_log} state=error driver_samples={driver_samples} capture_samples_kept={kept} triggers_armed={triggers_armed} err={e}"
                        ),
                    );
                    st.state = AcqState::Error;
                    st.message = e;
                }
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            let thread = std::thread::Builder::new()
                .name("acquisition".into())
                .spawn(run_acq)
                .map_err(|e| e.to_string())?;
            *self.acq.lock() = Some(Acquisition { stop, thread });
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = stop;
            run_acq();
        }
        Ok(())
    }

    pub fn stop(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(a) = self.acq.lock().take() {
            a.stop.store(true, Ordering::Relaxed);
            let _ = a.thread.join();
        }
    }

    /// Swap in an empty capture and go back to `idle`. Ignored while a capture is in progress.
    pub fn clear(&self) {
        let mut st = self.status.lock();
        if matches!(st.state, AcqState::Starting | AcqState::Waiting | AcqState::Running) {
            return;
        }
        let meta = self.capture.lock().snapshot().meta;
        self.replace_capture(Arc::new(Capture::new(meta.samplerate, meta.channels)));
        st.state = AcqState::Idle;
        st.message.clear();
        st.pretrigger_kept = None;
    }

    pub fn status(&self) -> Status {
        let snap;
        let len;
        {
            let cap = self.capture.lock();
            len = cap.len();
            snap = cap.snapshot();
        }
        let mut st = self.status.lock().clone();
        st.samples = len;
        st.samplerate = snap.meta.samplerate;
        st.channels = snap.meta.channels;
        st.trigger = snap.meta.trigger;
        st.capture_id = self.capture_id.load(Ordering::Relaxed);
        st.decoding = self.decoders.lock().values().any(|d| d.busy.load(Ordering::Relaxed));
        st.decode_gen = self.decode_gen.load(Ordering::Relaxed);
        st.glitch_filter = self.glitch_filter_samples.load(Ordering::Relaxed);
        st.analog_channels = snap.analog.meta();
        st
    }

    pub fn measure(&self, channel: u8, sample: u64) -> Option<Measurement> {
        let s = self.snapshot();
        if sample >= s.len {
            return None;
        }
        let m = channel_mask(channel);
        if m == 0 {
            return None;
        }
        let high = s.get(sample) & m != 0;
        let start = s.prev_change(m, sample).unwrap_or(0);
        let next = s.next_change(m, sample);
        let end = next.unwrap_or(s.len);
        let next2 = next.and_then(|n| s.next_change(m, n));
        let (period, high_time) = match (s.prev_change(m, sample).is_some(), next, next2) {
            (true, Some(n), Some(n2)) => {
                let p = n2 - start;
                let first = n - start;
                Some((p, if high { first } else { p - first })).unzip()
            }
            _ => (None, None),
        };
        Some(Measurement { high, start, end, period, high_time })
    }

    pub fn load(&self, path: &std::path::Path) -> Result<Vec<String>, String> {
        self.load_with_session(path).map(|r| r.names)
    }

    pub fn load_with_session(&self, path: &std::path::Path) -> Result<LoadedCapture, String> {
        self.load_with_session_and_rate(path, None)
    }

    /// Load a capture file from disk with an optional sample rate override (for `.sr` files
    /// omitting `samplerate` metadata).
    pub fn load_with_session_and_rate(
        &self,
        path: &std::path::Path,
        rate_override: Option<u64>,
    ) -> Result<LoadedCapture, String> {
        if sim::is_sim_file(path) {
            return self.load_sim(path, None);
        }
        self.stop();
        let (cap, names, session, has_samplerate) = if crate::formats::is_csv_path(path) {
            let (c, n) = crate::formats::load_csv(path)?;
            if let Some(r) = rate_override {
                c.set_samplerate(r);
            }
            (c, n, None, None)
        } else {
            let loaded = crate::formats::load_sr_with_rate_override(path, rate_override)?;
            (loaded.capture, loaded.names, loaded.session, Some(loaded.has_samplerate))
        };
        self.replace_capture(Arc::new(cap));
        {
            let mut st = self.status.lock();
            st.state = AcqState::Done;
            st.message.clear();
            st.pretrigger_kept = None;
        }
        if let Some(ref s) = session {
            if s.glitch_filter > 1 {
                self.set_glitch_filter(s.glitch_filter);
            }
        }
        Ok(LoadedCapture { names, session, sim: None, has_samplerate })
    }

    /// Load a `.sr`, `.csv`, `.fst`, `.vcd`, or `.ghw` capture from raw bytes (used by the web viewer).
    pub fn load_session_bytes(&self, bytes: &[u8], label: &str) -> Result<LoadedCapture, String> {
        self.load_session_bytes_with_rate(bytes, label, None)
    }

    /// Load a `.sr`, `.csv`, `.fst`, `.vcd`, or `.ghw` capture from raw bytes with an optional
    /// sample rate override (useful for `.sr` archives omitting `samplerate` metadata).
    pub fn load_session_bytes_with_rate(
        &self,
        bytes: &[u8],
        label: &str,
        rate_override: Option<u64>,
    ) -> Result<LoadedCapture, String> {
        if sim::is_sim_filename(label) {
            return self.load_sim_bytes(bytes, label, None);
        }
        self.stop();
        let (cap, names, session, has_samplerate) = if crate::formats::is_csv_filename(label) {
            let (c, n) = crate::formats::load_csv_bytes(bytes, label)?;
            if let Some(r) = rate_override {
                c.set_samplerate(r);
            }
            (c, n, None, None)
        } else {
            let loaded = crate::formats::load_sr_bytes_with_rate(bytes, label, rate_override)?;
            (loaded.capture, loaded.names, loaded.session, Some(loaded.has_samplerate))
        };
        self.replace_capture(Arc::new(cap));
        {
            let mut st = self.status.lock();
            st.state = AcqState::Done;
            st.message.clear();
            st.pretrigger_kept = None;
        }
        if let Some(ref s) = session {
            if s.glitch_filter > 1 {
                self.set_glitch_filter(s.glitch_filter);
            }
        }
        Ok(LoadedCapture { names, session, sim: None, has_samplerate })
    }

    // ---- simulation waveforms (wellen: FST, VCD, GHW) ----

    /// Fast header-only inspection of a `.fst`, `.vcd`, or `.ghw` file for the Signal Picker.
    pub fn inspect_sim(&self, path: &std::path::Path) -> Result<SimInspectResult, String> {
        sim::inspect_sim_file(path)
    }

    /// Fast header-only inspection of a `.fst`, `.vcd`, or `.ghw` buffer in memory.
    pub fn inspect_sim_bytes(&self, bytes: &[u8], label: &str) -> Result<SimInspectResult, String> {
        sim::inspect_sim_bytes(bytes, label)
    }

    /// Lazily load selected (or smart-default) scalar pins and multi-bit bus tracks
    /// from a `.fst`, `.vcd`, or `.ghw` simulation buffer in memory.
    pub fn load_sim_bytes(
        &self,
        bytes: &[u8],
        label: &str,
        selected_vars: Option<&[usize]>,
    ) -> Result<LoadedCapture, String> {
        self.stop();
        let loaded = sim::load_sim_bytes(bytes, label, selected_vars)?;
        let sim_meta = loaded.sim_data.meta();
        self.replace_capture_with_sim(Arc::new(loaded.capture), Some(Arc::new(loaded.sim_data)));
        {
            let mut st = self.status.lock();
            st.state = AcqState::Done;
            st.message.clear();
            st.pretrigger_kept = None;
        }
        Ok(LoadedCapture {
            names: loaded.channel_names,
            session: None,
            sim: Some(sim_meta),
            has_samplerate: None,
        })
    }

    /// Lazily load selected (or smart-default) scalar pins and multi-bit bus tracks
    /// from a `.fst`, `.vcd`, or `.ghw` simulation trace via `wellen`.
    pub fn load_sim(
        &self,
        path: &std::path::Path,
        selected_vars: Option<&[usize]>,
    ) -> Result<LoadedCapture, String> {
        self.stop();
        let loaded = sim::load_sim_file(path, selected_vars)?;
        let sim_meta = loaded.sim_data.meta();
        self.replace_capture_with_sim(Arc::new(loaded.capture), Some(Arc::new(loaded.sim_data)));
        {
            let mut st = self.status.lock();
            st.state = AcqState::Done;
            st.message.clear();
            st.pretrigger_kept = None;
        }
        Ok(LoadedCapture {
            names: loaded.channel_names,
            session: None,
            sim: Some(sim_meta),
            has_samplerate: None,
        })
    }

    pub fn sim_meta(&self) -> Option<SimulationMeta> {
        self.sim.lock().as_ref().map(|s| s.meta())
    }

    pub fn scalar_states(
        &self,
        channel: usize,
        start: u64,
        end: u64,
        min_w: f64,
        limit: usize,
    ) -> Vec<StateSpan> {
        let Some(sim) = self.sim.lock().clone() else {
            return Vec::new();
        };
        sim.query_scalar_states(channel, start, end, min_w, limit)
    }

    pub fn bus_spans(
        &self,
        bus_id: u32,
        start: u64,
        end: u64,
        min_w: f64,
        format: BusFormat,
        limit: usize,
    ) -> Vec<BusSpan> {
        let Some(sim) = self.sim.lock().clone() else {
            return Vec::new();
        };
        sim.query_bus_spans(bus_id, start, end, min_w, format, limit)
    }

    pub fn bus_value_at(&self, bus_id: u32, sample: u64, format: BusFormat) -> Option<BusSpan> {
        let sim = self.sim.lock().clone()?;
        sim.bus_value_at(bus_id, sample, format)
    }

    // ---- signal intelligence, stats & exports ----

    pub fn channel_stats(&self, start: u64, end: u64) -> Vec<ChannelStats> {
        analyze::channel_stats(&self.snapshot(), start, end)
    }

    pub fn auto_detect(&self) -> AutoDetectResult {
        analyze::auto_detect(&self.snapshot())
    }

    pub fn auto_detect_with_names(&self, names: &[String]) -> AutoDetectResult {
        analyze::auto_detect_with_names(&self.snapshot(), names)
    }

    pub fn detect_uart_baud(&self, channel: u8, invert: bool) -> Option<f64> {
        analyze::detect_uart_baud(&self.snapshot(), channel, invert)
    }

    fn snapshot_decoder_data(&self, filter_id: Option<u32>) -> Vec<(u32, String, Vec<String>, Vec<Vec<Annotation>>)> {
        let decs = self.decoders.lock();
        let mut list: Vec<(u32, String, Vec<String>, Arc<RwLock<Vec<Vec<Annotation>>>>)> = decs
            .iter()
            .filter(|(&id, _)| filter_id.map_or(true, |want| want == id))
            .map(|(&id, d)| {
                (
                    id,
                    d.source.kind_name().to_string(),
                    d.source.row_names(),
                    d.rows.clone(),
                )
            })
            .collect();
        drop(decs);
        list.sort_by_key(|x| x.0);
        list.into_iter().map(|(id, name, rnames, rows)| (id, name, rnames, rows.read().clone())).collect()
    }

    fn snapshot_reference_decoders(&self, channel_names: &[String]) -> Vec<ReferenceDecoder> {
        let decs = self.decoders.lock();
        let mut list: Vec<(u32, DecoderConfig, Arc<RwLock<Vec<Vec<Annotation>>>>)> = decs
            .iter()
            .filter_map(|(&id, d)| Some((id, d.source.native()?.clone(), d.rows.clone())))
            .collect();
        drop(decs);
        list.sort_by_key(|x| x.0);
        list.into_iter()
            .map(|(id, config, rows)| ReferenceDecoder {
                id,
                kind: config.kind_name().to_string(),
                label: diff::decoder_label(&config, channel_names),
                row_names: config.rows().into_iter().map(String::from).collect(),
                config,
                rows: rows.read().clone(),
            })
            .collect()
    }

    // ---- capture diff (Golden vs. Suspect) ----

    pub fn pin_reference(&self, marker_a: Option<u64>, channel_names: Vec<String>) -> Result<ReferenceSummary, String> {
        if matches!(
            self.status.lock().state,
            AcqState::Starting | AcqState::Waiting | AcqState::Running
        ) {
            return Err("Stop capture before pinning Golden Reference".into());
        }
        let snap = self.snapshot();
        if snap.len == 0 {
            return Err("No capture samples to pin as Golden Reference".into());
        }
        let ch_count = snap.meta.channels.min(MAX_CHANNELS);
        let channels: Vec<String> = (0..ch_count)
            .map(|i| {
                channel_names
                    .get(i)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("D{i}"))
            })
            .collect();
        let decoders = self.snapshot_reference_decoders(&channels);
        let frozen = Arc::new(diff::freeze_snapshot(&snap));
        let cap_id = self.capture_id.load(Ordering::Relaxed);
        let ref_cap = ReferenceCapture {
            capture: frozen,
            samplerate: snap.meta.samplerate,
            trigger: snap.meta.trigger,
            marker_a: marker_a.filter(|&m| m < snap.len),
            channels,
            decoders,
            source_label: format!("Capture #{cap_id}"),
            from_file: false,
        };
        let summary = diff::build_summary(&ref_cap);
        *self.reference.lock() = Some(ref_cap);
        Ok(summary)
    }

    pub fn load_reference_file(&self, path: &std::path::Path) -> Result<ReferenceSummary, String> {
        self.load_reference_file_with_signals(path, None)
    }

    pub fn load_reference_file_with_signals(
        &self,
        path: &std::path::Path,
        selected_vars: Option<&[usize]>,
    ) -> Result<ReferenceSummary, String> {
        let (cap, channels) = if sim::is_sim_file(path) {
            let loaded = sim::load_sim_file(path, selected_vars)?;
            (loaded.capture, loaded.channel_names)
        } else if crate::formats::is_csv_path(path) {
            crate::formats::load_csv(path)?
        } else {
            crate::formats::load_sr(path)?
        };
        let snap = cap.snapshot();
        if snap.len == 0 {
            return Err("Reference file contains 0 samples".into());
        }
        if snap.meta.channels == 0 {
            return Err("Reference simulation contains 0 scalar channels to compare".into());
        }
        let source_label = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(String::from)
            .unwrap_or_else(|| path.display().to_string());
        let ref_cap = ReferenceCapture {
            capture: Arc::new(cap),
            samplerate: snap.meta.samplerate,
            trigger: snap.meta.trigger,
            marker_a: None,
            channels,
            decoders: Vec::new(),
            source_label,
            from_file: true,
        };
        let summary = diff::build_summary(&ref_cap);
        *self.reference.lock() = Some(ref_cap);
        Ok(summary)
    }

    pub fn load_reference_bytes(
        &self,
        bytes: &[u8],
        label: &str,
        selected_vars: Option<&[usize]>,
    ) -> Result<ReferenceSummary, String> {
        let (cap, channels) = if sim::is_sim_filename(label) {
            let loaded = sim::load_sim_bytes(bytes, label, selected_vars)?;
            (loaded.capture, loaded.channel_names)
        } else if crate::formats::is_csv_filename(label) {
            crate::formats::load_csv_bytes(bytes, label)?
        } else {
            let (cap, names, _) = crate::formats::load_sr_bytes(bytes, label)?;
            (cap, names)
        };
        let snap = cap.snapshot();
        if snap.len == 0 {
            return Err("Reference file contains 0 samples".into());
        }
        if snap.meta.channels == 0 {
            return Err("Reference simulation contains 0 scalar channels to compare".into());
        }
        let ref_cap = ReferenceCapture {
            capture: Arc::new(cap),
            samplerate: snap.meta.samplerate,
            trigger: snap.meta.trigger,
            marker_a: None,
            channels,
            decoders: Vec::new(),
            source_label: label.to_string(),
            from_file: true,
        };
        let summary = diff::build_summary(&ref_cap);
        *self.reference.lock() = Some(ref_cap);
        Ok(summary)
    }

    pub fn clear_reference(&self) {
        *self.reference.lock() = None;
    }

    pub fn reference_status(&self) -> Option<ReferenceSummary> {
        self.reference.lock().as_ref().map(diff::build_summary)
    }

    pub fn reference_render(
        &self,
        start_s: f64,
        spp_s: f64,
        width: u32,
        anchor: DiffAnchor,
        cur_marker_a: Option<u64>,
        cur_channels: Vec<String>,
    ) -> Option<Vec<u64>> {
        let ref_cap = self.reference.lock().clone()?;
        let cur_snap = self.snapshot();
        diff::render_reference(
            &ref_cap,
            &cur_snap,
            start_s,
            spp_s,
            width as usize,
            anchor,
            cur_marker_a,
            &cur_channels,
        )
    }

    pub fn compute_diff(
        &self,
        anchor: DiffAnchor,
        cur_marker_a: Option<u64>,
        tol_ns: f64,
        cur_channels: Vec<String>,
        per_burst_resync: bool,
    ) -> Result<CaptureDiffReport, String> {
        let ref_cap = self
            .reference
            .lock()
            .clone()
            .ok_or_else(|| "No Golden Reference set".to_string())?;
        let cur_snap = self.snapshot();
        let cur_decoders = self.snapshot_reference_decoders(&cur_channels);
        diff::compute_diff(
            &ref_cap,
            &cur_snap,
            &cur_decoders,
            anchor,
            cur_marker_a,
            tol_ns,
            &cur_channels,
            per_burst_resync,
        )
    }

    // ---- timing contracts (Setup/Hold & Handshake Verifier) ----

    pub fn suggest_timing_contracts(&self) -> Vec<TimingContractRule> {
        let decs: Vec<(u32, DecoderConfig)> = self
            .decoders
            .lock()
            .iter()
            .filter_map(|(&id, d)| Some((id, d.source.native()?.clone())))
            .collect();
        contracts::suggest_timing_contracts(&self.snapshot(), &decs)
    }

    pub fn evaluate_timing_contracts(
        &self,
        rules: Vec<TimingContractRule>,
        start_sample: Option<u64>,
        end_sample: Option<u64>,
    ) -> Vec<TimingContractResult> {
        let snap = self.snapshot();
        contracts::evaluate_timing_contracts(&snap, &rules, start_sample, end_sample)
    }

    // ---- bus pipeline tracer (Cross-Protocol Causality & End-to-End Latency) ----

    fn snapshot_decoder_configs_and_rows(&self) -> Vec<(u32, DecoderConfig, Vec<Vec<Annotation>>)> {
        let decs = self.decoders.lock();
        let mut list: Vec<(u32, DecoderConfig, Arc<RwLock<Vec<Vec<Annotation>>>>)> = decs
            .iter()
            .filter_map(|(&id, d)| Some((id, d.source.native()?.clone(), d.rows.clone())))
            .collect();
        drop(decs);
        list.sort_by_key(|x| x.0);
        list.into_iter()
            .map(|(id, cfg, rows)| (id, cfg, rows.read().clone()))
            .collect()
    }

    pub fn suggest_pipelines(&self, channel_names: Vec<String>) -> Vec<PipelineSpec> {
        let decs: Vec<(u32, DecoderConfig)> = self
            .decoders
            .lock()
            .iter()
            .filter_map(|(&id, d)| Some((id, d.source.native()?.clone())))
            .collect();
        pipeline::suggest_pipelines(&self.snapshot(), &decs, &channel_names)
    }

    pub fn trace_pipeline(&self, spec: PipelineSpec) -> PipelineTraceReport {
        let decoders = self.snapshot_decoder_configs_and_rows();
        let snap = self.snapshot();
        pipeline::trace_pipeline(&snap, &decoders, &spec)
    }

    pub fn find_anomalies(&self, channel_names: &[String], glitch_max_samples: u64, limit: usize) -> Vec<Anomaly> {
        let dec_data: Vec<(u32, String, Vec<Vec<Annotation>>)> = self
            .snapshot_decoder_data(None)
            .into_iter()
            .map(|(id, name, _, rows)| (id, name, rows))
            .collect();
        analyze::find_anomalies(&self.snapshot(), &dec_data, channel_names, glitch_max_samples, limit)
    }

    pub fn diagnostic_report(&self, channel_names: &[String]) -> String {
        let dec_data = self.snapshot_decoder_data(None);
        let gf = self.glitch_filter_samples.load(Ordering::Relaxed);
        analyze::diagnostic_report(&self.snapshot(), channel_names, &dec_data, gf)
    }

    pub fn export_annotations(&self, decoder_id: Option<u32>, format: &str, path: &std::path::Path) -> Result<usize, String> {
        let snap = self.snapshot();
        let decs: Vec<(String, Vec<String>, Vec<Vec<Annotation>>)> = self
            .snapshot_decoder_data(decoder_id)
            .into_iter()
            .map(|(_, name, rnames, rows)| (name, rnames, rows))
            .collect();
        match format {
            "json" => crate::formats::export_annotations_json(&decs, snap.meta.samplerate, snap.meta.trigger, path),
            _ => crate::formats::export_annotations_csv(&decs, snap.meta.samplerate, snap.meta.trigger, path),
        }
    }

    // ---- decoders ----

    pub fn add_decoder(&self, config: DecoderConfig) -> u32 {
        let id = self.next_decoder.fetch_add(1, Ordering::Relaxed) as u32;
        let rows = config.rows().len();
        self.decoders.lock().insert(
            id,
            Decoder {
                source: DecoderSource::Native(config),
                rows: Arc::new(RwLock::new(vec![Vec::new(); rows])),
                frames: Arc::new(RwLock::new(Vec::new())),
                cancel: Arc::new(AtomicBool::new(false)),
                busy: Arc::new(AtomicBool::new(false)),
            },
        );
        id
    }

    pub fn update_decoder(&self, id: u32, config: DecoderConfig) {
        if let Some(d) = self.decoders.lock().get_mut(&id) {
            d.source = DecoderSource::Native(config);
        }
    }

    /// Register a decoder whose annotations are produced out-of-process (e.g. a
    /// sidecar protocol decoder host) and stored in `Engine` for uniform rendering,
    /// searching, and CSV/JSON export without linking external decoder code here.
    pub fn add_external_decoder(&self, kind: String, name: String, row_names: Vec<String>) -> u32 {
        let id = self.next_decoder.fetch_add(1, Ordering::Relaxed) as u32;
        let rows = row_names.len().max(1);
        self.decoders.lock().insert(
            id,
            Decoder {
                source: DecoderSource::External { kind, name, row_names },
                rows: Arc::new(RwLock::new(vec![Vec::new(); rows])),
                frames: Arc::new(RwLock::new(Vec::new())),
                cancel: Arc::new(AtomicBool::new(false)),
                busy: Arc::new(AtomicBool::new(false)),
            },
        );
        id
    }

    pub fn update_external_decoder(&self, id: u32, name: String, row_names: Vec<String>) {
        if let Some(d) = self.decoders.lock().get_mut(&id) {
            let row_count = row_names.len().max(1);
            if let DecoderSource::External { name: ref mut n, row_names: ref mut rn, .. } = d.source {
                *n = name;
                *rn = row_names;
            }
            let mut rows = d.rows.write();
            if rows.len() != row_count {
                *rows = vec![Vec::new(); row_count];
            }
        }
    }

    pub fn set_external_decoder_busy(&self, id: u32, busy: bool) {
        if let Some(d) = self.decoders.lock().get(&id) {
            d.busy.store(busy, Ordering::Relaxed);
        }
    }

    pub fn set_external_annotations(&self, id: u32, mut new_rows: Vec<Vec<Annotation>>) {
        let decs = self.decoders.lock();
        let Some(d) = decs.get(&id) else { return };
        let expected = d.source.row_names().len().max(1);
        if new_rows.len() < expected {
            new_rows.resize_with(expected, Vec::new);
        }
        for (ri, r) in new_rows.iter_mut().enumerate() {
            for a in r.iter_mut() {
                a.row = ri as u8;
                if a.end < a.start {
                    a.end = a.start;
                }
            }
            r.sort_by_key(|a| (a.start, a.end));
        }
        let (rows, busy, gen) = (d.rows.clone(), d.busy.clone(), self.decode_gen.clone());
        drop(decs);
        *rows.write() = new_rows;
        busy.store(false, Ordering::Release);
        gen.fetch_add(1, Ordering::Release);
    }

    /// Store structured `OUTPUT_PYTHON`-style protocol frames produced by an
    /// out-of-process decoder so downstream stacked decoders can consume them.
    pub fn set_external_frames(&self, id: u32, frames: Vec<ProtocolFrame>) {
        let decs = self.decoders.lock();
        let Some(d) = decs.get(&id) else { return };
        let dst = d.frames.clone();
        drop(decs);
        *dst.write() = frames;
    }

    /// Return whether a single decoder instance currently has an active decode in flight.
    pub fn decoder_busy(&self, id: u32) -> bool {
        self.decoders
            .lock()
            .get(&id)
            .map_or(false, |d| d.busy.load(Ordering::Acquire))
    }

    /// Retrieve structured protocol frames emitted by a native or external parent decoder.
    pub fn decoder_frames(&self, id: u32) -> DecoderFrames {
        let snap = self.snapshot();
        let capture_id = self.capture_id.load(Ordering::Relaxed);
        let (frames_arc, busy) = match self.decoders.lock().get(&id) {
            Some(d) => (Some(d.frames.clone()), d.busy.load(Ordering::Acquire)),
            None => (None, false),
        };
        let frames = frames_arc.map_or_else(Vec::new, |f| f.read().clone());
        DecoderFrames {
            capture_id,
            samplerate: snap.meta.samplerate,
            total_samples: snap.len,
            busy,
            frames,
        }
    }

    /// Extract edge-change transitions on `channel_mask` via the mipmap summary tree
    /// for efficient out-of-process decoding.
    pub fn extract_transitions(&self, channel_mask: u64, max_transitions: usize) -> TransitionStream {
        let snap = self.snapshot();
        let capture_id = self.capture_id.load(Ordering::Relaxed);
        if snap.len == 0 {
            return TransitionStream {
                capture_id,
                samplerate: snap.meta.samplerate,
                total_samples: 0,
                channels: snap.meta.channels,
                initial_value: 0,
                truncated: false,
                transitions: Vec::new(),
            };
        }
        let initial_value = snap.get(0) & channel_mask;
        let mut transitions = Vec::new();
        let mut truncated = false;
        if channel_mask != 0 && max_transitions > 0 {
            let mut pos = 0u64;
            while let Some(next) = snap.next_change(channel_mask, pos) {
                if transitions.len() >= max_transitions {
                    truncated = true;
                    break;
                }
                transitions.push((next, snap.get(next) & channel_mask));
                pos = next;
            }
        }
        TransitionStream {
            capture_id,
            samplerate: snap.meta.samplerate,
            total_samples: snap.len,
            channels: snap.meta.channels,
            initial_value,
            truncated,
            transitions,
        }
    }

    pub fn remove_decoder(&self, id: u32) {
        if let Some(d) = self.decoders.lock().remove(&id) {
            d.cancel.store(true, Ordering::Relaxed);
            d.busy.store(false, Ordering::Relaxed);
        }
    }

    /// Re-run a native decoder on the current capture (in the background on native targets,
    /// synchronously on `wasm32`). Stacked native decoders automatically wait for their parent's
    /// structured `ProtocolFrame`s (on non-wasm32) and store both visual annotations and emitted
    /// frames for downstream multi-level stacking.
    pub fn decode(&self, id: u32) {
        let snap = self.snapshot();
        let mut decs = self.decoders.lock();
        let (config, rows, frames, busy, cancel) = {
            let Some(d) = decs.get_mut(&id) else { return };
            let Some(config) = d.source.native().cloned() else { return };
            d.cancel.store(true, Ordering::Relaxed);
            let cancel = Arc::new(AtomicBool::new(false));
            d.cancel = cancel.clone();
            d.busy.store(true, Ordering::Release);
            (
                config,
                d.rows.clone(),
                d.frames.clone(),
                d.busy.clone(),
                cancel,
            )
        };
        let stacked_parent = if config.is_stacked() {
            config
                .parent_id()
                .filter(|&pid| pid != id)
                .and_then(|pid| decs.get(&pid).map(|p| (p.frames.clone(), p.busy.clone())))
        } else {
            None
        };
        drop(decs);
        let gen = self.decode_gen.clone();
        let run_decode = move || {
            let (result, new_frames) = if config.is_stacked() {
                if let Some((parent_frames_arc, parent_busy_arc)) = stacked_parent {
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
                        while parent_busy_arc.load(Ordering::Acquire) {
                            if cancel.load(Ordering::Relaxed) {
                                return;
                            }
                            if std::time::Instant::now() >= deadline {
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(2));
                        }
                    }
                    #[cfg(target_arch = "wasm32")]
                    let _ = parent_busy_arc;
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let parent_frames = parent_frames_arc.read().clone();
                    config.decode_stacked(snap.meta.samplerate, snap.len, &parent_frames, &cancel)
                } else {
                    config.decode_stacked(snap.meta.samplerate, snap.len, &[], &cancel)
                }
            } else {
                config.decode_with_frames(&snap, &cancel)
            };
            if !cancel.load(Ordering::Relaxed) {
                *rows.write() = result;
                *frames.write() = new_frames;
                busy.store(false, Ordering::Release);
                gen.fetch_add(1, Ordering::Release);
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::spawn(run_decode);
        #[cfg(target_arch = "wasm32")]
        run_decode();
    }

    pub fn annotations(&self, id: u32, row: usize, start: u64, end: u64, min_w: f64, limit: usize) -> Vec<Annotation> {
        let rows = match self.decoders.lock().get(&id) {
            Some(d) => d.rows.clone(),
            None => return vec![],
        };
        let rows = rows.read();
        rows.get(row).map_or(vec![], |r| decoders::query(r, start, end, min_w, limit))
    }

    /// Page through all annotations of a row, for the data table.
    pub fn annotation_page(&self, id: u32, row: usize, offset: usize, limit: usize) -> (usize, Vec<Annotation>) {
        let rows = match self.decoders.lock().get(&id) {
            Some(d) => d.rows.clone(),
            None => return (0, vec![]),
        };
        let rows = rows.read();
        let Some(r) = rows.get(row) else { return (0, vec![]) };
        let end = (offset + limit).min(r.len());
        (r.len(), r[offset.min(end)..end].to_vec())
    }

    /// Filtered & searched page through a row's annotations, preserving original indices.
    pub fn annotation_page_filtered(
        &self,
        id: u32,
        row: usize,
        offset: usize,
        limit: usize,
        query: &str,
        class_filter: &str,
    ) -> FilteredPage {
        let rows = match self.decoders.lock().get(&id) {
            Some(d) => d.rows.clone(),
            None => return FilteredPage { total: 0, total_all: 0, items: vec![] },
        };
        let rows = rows.read();
        let Some(r) = rows.get(row) else {
            return FilteredPage { total: 0, total_all: 0, items: vec![] };
        };
        decoders::search_page(r, offset, limit, query, class_filter)
    }

    /// Reconstruct timestamped console/terminal lines from a decoder row.
    pub fn annotation_terminal(&self, id: u32, row: usize, max_lines: usize) -> Vec<TerminalLine> {
        let rate = self.snapshot().meta.samplerate;
        let rows = match self.decoders.lock().get(&id) {
            Some(d) => d.rows.clone(),
            None => return vec![],
        };
        let rows = rows.read();
        let Some(r) = rows.get(row) else { return vec![] };
        decoders::terminal_lines(r, rate, max_lines)
    }

    /// Index of the first annotation in `row` ending at or after `sample`.
    pub fn annotation_index(&self, id: u32, row: usize, sample: u64) -> usize {
        let rows = match self.decoders.lock().get(&id) {
            Some(d) => d.rows.clone(),
            None => return 0,
        };
        let rows = rows.read();
        rows.get(row).map_or(0, |r| r.partition_point(|a| a.end < sample))
    }

    /// Page and filter a decoder's segmented packets according to `rule`.
    pub fn segment_page(
        &self,
        id: u32,
        rule: &SegmentRuleMode,
        offset: usize,
        limit: usize,
        query: &str,
    ) -> SegmentPage {
        let rate = self.snapshot().meta.samplerate;
        let (config, rows_arc) = match self.decoders.lock().get(&id) {
            Some(d) => match &d.source {
                DecoderSource::Native(cfg) => (cfg.clone(), d.rows.clone()),
                DecoderSource::External { .. } => {
                    return SegmentPage { total: 0, total_all: 0, items: vec![] }
                }
            },
            None => return SegmentPage { total: 0, total_all: 0, items: vec![] },
        };
        let rows = rows_arc.read();
        let segs = bursts::segment_decoder(id, &config, &rows, rate, rule);
        bursts::segment_page(&segs, offset, limit, query)
    }

    /// Return detailed fields and hex/ASCII metadata for a single 1-based segment index.
    pub fn segment_detail(
        &self,
        id: u32,
        rule: &SegmentRuleMode,
        index: usize,
    ) -> Option<SegmentDetail> {
        let rate = self.snapshot().meta.samplerate;
        let (config, rows_arc) = match self.decoders.lock().get(&id) {
            Some(d) => match &d.source {
                DecoderSource::Native(cfg) => (cfg.clone(), d.rows.clone()),
                DecoderSource::External { .. } => return None,
            },
            None => return None,
        };
        let rows = rows_arc.read();
        let segs = bursts::segment_decoder(id, &config, &rows, rate, rule);
        bursts::segment_detail(&segs, index, &config, &rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_done(e: &Engine, timeout: Duration) -> Status {
        let t0 = Instant::now();
        loop {
            let st = e.status();
            if matches!(st.state, AcqState::Done | AcqState::Error) || t0.elapsed() > timeout {
                return st;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn pretrigger_time_defaults_to_100_ms() {
        let opts: StartOptions = serde_json::from_str(r#"{"deviceId":"demo","samplerate":1000000}"#).unwrap();
        assert_eq!((opts.pretrigger, opts.pretrigger_time), (0.1, 0.1));
        let opts: StartOptions = serde_json::from_str(r#"{"deviceId":"demo","samplerate":1000000,"pretriggerTime":0.25}"#).unwrap();
        assert_eq!(opts.pretrigger_time, 0.25);
    }

    #[test]
    fn until_stopped_keeps_the_pretrigger_time() {
        let e = Engine::new();
        // D5 high as D6 rises first happens 16 ms into the demo's loop, so a 10 ms ring is full.
        let trigger = serde_json::from_str(r#"[{"channel":5,"condition":"high"},{"channel":6,"condition":"rising"}]"#).unwrap();
        let opts = StartOptions {
            device_id: devices::demo::ID.into(),
            samplerate: 4_000_000,
            sample_limit: 0,
            trigger,
            pulse_trigger: None,
            pretrigger: 0.5,
            pretrigger_time: 0.01,
            voltage_threshold: None,
        };
        e.start(opts).unwrap();
        let t0 = Instant::now();
        while e.status().trigger.is_none() && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        e.stop();
        let st = e.status();
        assert_eq!((st.trigger, st.pretrigger_kept), (Some(40_000), None), "{}", st.message);
    }

    fn demo_opts(sample_limit: u64) -> StartOptions {
        StartOptions {
            device_id: devices::demo::ID.into(),
            samplerate: 1_000_000,
            sample_limit,
            trigger: vec![],
            pulse_trigger: None,
            pretrigger: 0.1,
            pretrigger_time: 0.1,
            voltage_threshold: None,
        }
    }

    #[test]
    fn clear_after_a_finished_capture() {
        let e = Engine::new();
        e.start(demo_opts(100_000)).unwrap();
        let done = wait_done(&e, Duration::from_secs(5));
        assert_eq!((done.state, done.samples), (AcqState::Done, 100_000), "{}", done.message);
        e.clear();
        let st = e.status();
        assert_eq!((st.state, st.message.as_str(), st.samples), (AcqState::Idle, "", 0));
        assert!(st.capture_id > done.capture_id);
        assert_eq!((st.samplerate, st.channels), (done.samplerate, done.channels));
    }

    #[test]
    fn clear_after_an_error() {
        let e = Engine::new();
        e.start(demo_opts(100_000)).unwrap();
        wait_done(&e, Duration::from_secs(5));
        {
            let mut st = e.status.lock();
            st.state = AcqState::Error;
            st.message = "USB transfer failed".into();
        }
        e.clear();
        let st = e.status();
        assert_eq!((st.state, st.message.as_str(), st.samples), (AcqState::Idle, "", 0));
    }

    #[test]
    fn clear_is_ignored_while_capturing() {
        let e = Engine::new();
        e.start(demo_opts(0)).unwrap();
        let t0 = Instant::now();
        while e.status().samples == 0 && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let before = e.status();
        e.clear();
        let after = e.status();
        assert_eq!((after.state, after.capture_id), (AcqState::Running, before.capture_id));
        assert!(after.samples >= before.samples && after.samples > 0);
        e.stop();
    }

    #[test]
    fn missing_sigrok_cli_leaves_the_list_unchanged() {
        let e = Engine::new();
        e.set_sigrok_path(Some("/nonexistent/sigrok-cli".into()));
        let before: Vec<String> = e.list_devices().into_iter().map(|d| d.id).collect();
        let after: Vec<String> = e.rescan_devices().into_iter().map(|d| d.id).collect();
        assert_eq!(before, after);
        assert_eq!(after.last().map(String::as_str), Some(devices::demo::ID));
        let st = e.sigrok_status();
        assert!(!st.found);
        assert_eq!(st.download.as_deref(), Some(sigrok::DOWNLOAD_PAGE));
    }

    #[cfg(unix)]
    #[test]
    fn listing_reuses_the_scan_without_running_sigrok_cli() {
        let log = std::env::temp_dir().join(format!("edgewise-sigrok-calls-{}", std::process::id()));
        let _ = std::fs::remove_file(&log);
        let bin = sigrok::tests::stub::script(
            "engine",
            &format!(
                r#"echo "$*" >> '{}'
case "$*" in
  -V) echo 'sigrok-cli 0.7.2' ;;
  -L) echo 'Supported hardware drivers:'; echo '  ols  OLS'; echo '  fx2lafw  FX2' ;;
  "-d ols --scan") echo "ols:conn=/dev/ttyACM0 - Openbench Logic Sniffer v1.01 with 2 channels: 0 1" ;;
  *--show*) echo "    samplerate (10 Hz - 100 MHz in steps of 1 Hz)" ;;
  *) exit 1 ;;
esac"#,
                log.display()
            ),
        );
        let calls = || std::fs::read_to_string(&log).unwrap_or_default().lines().count();
        let e = Engine::new();
        e.set_sigrok_path(Some(bin.clone()));
        let list = e.rescan_devices();
        let ran = calls();
        assert!(ran >= 4, "sigrok-cli calls: {ran}");
        assert!(std::fs::read_to_string(&log).unwrap().contains("-d fx2lafw --scan"), "fx2lafw scanned too");
        let ids: Vec<String> = list.iter().map(|d| d.id.clone()).collect();
        let n = ids.len();
        assert_eq!(ids[n - 2..], ["sigrok:ols:/dev/ttyACM0", devices::demo::ID]);
        assert!(ids[..n - 2].iter().all(|i| i.starts_with("fx2:") || i.starts_with("saleae:")));
        assert_eq!(list[n - 2].default_samplerate, 20_000_000);

        for _ in 0..3 {
            let again: Vec<String> = e.list_devices().into_iter().map(|d| d.id).collect();
            assert!(again.contains(&"sigrok:ols:/dev/ttyACM0".to_string()));
        }
        assert_eq!(calls(), ran, "list_devices ran sigrok-cli");
        let st = e.sigrok_status();
        assert_eq!((st.found, st.version.as_deref(), st.path), (true, Some("0.7.2"), Some(bin.display().to_string())));
        let _ = std::fs::remove_file(&log);
    }

    /// With a real `sigrok-cli` on PATH (CI installs one); skipped otherwise.
    fn real_demo() -> Option<Engine> {
        let cands = sigrok::candidates(std::env::var_os("PATH").as_deref());
        let Some(cli) = sigrok::locate(None, &cands, &sigrok::TIMEOUTS) else {
            eprintln!("sigrok-cli not installed; skipping");
            return None;
        };
        save_real_output(&cli.path);
        let e = Engine::new();
        e.rescan_with(Some("demo"), &sigrok::TIMEOUTS);
        Some(e)
    }

    /// Keeps the raw output next to the UI screenshots, so CI uploads it for fixtures.
    fn save_real_output(bin: &std::path::Path) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui-checks/sigrok-output");
        let _ = std::fs::create_dir_all(&dir);
        for (name, args) in [
            ("version", &["-V"][..]),
            ("drivers", &["-L"]),
            ("scan-demo", &["-d", "demo", "--scan"]),
            ("show-demo", &["-d", "demo", "--show"]),
        ] {
            let out = sigrok::run(bin, args, Duration::from_secs(10)).unwrap_or_default();
            let _ = std::fs::write(dir.join(format!("{name}.txt")), out);
        }
    }

    #[test]
    fn real_sigrok_demo_is_listed_with_8_channels() {
        let Some(e) = real_demo() else { return };
        let list = e.list_devices();
        let dev = list.iter().find(|d| d.id == "sigrok:demo").unwrap_or_else(|| panic!("{list:?}"));
        assert_eq!(dev.channels, 8);
        assert_eq!(dev.driver, "sigrok");
        assert!(dev.note.as_deref().unwrap_or("").starts_with("via sigrok-cli "), "{:?}", dev.note);
        assert!(dev.samplerates.contains(&1_000_000), "{:?}", dev.samplerates);
    }

    #[test]
    fn real_sigrok_demo_timed_capture() {
        let Some(e) = real_demo() else { return };
        let opts = StartOptions {
            device_id: "sigrok:demo".into(),
            samplerate: 1_000_000,
            sample_limit: 100_000,
            trigger: vec![],
            pulse_trigger: None,
            pretrigger: 0.1,
            pretrigger_time: 0.1,
            voltage_threshold: None,
        };
        e.start(opts).unwrap();
        let st = wait_done(&e, Duration::from_secs(15));
        assert_eq!((st.state, st.message.as_str(), st.samples), (AcqState::Done, "", 100_000));
    }

    #[test]
    fn real_sigrok_demo_triggered_capture() {
        let Some(e) = real_demo() else { return };
        let trigger = serde_json::from_str(r#"[{"channel":0,"condition":"rising"}]"#).unwrap();
        let opts = StartOptions {
            device_id: "sigrok:demo".into(),
            samplerate: 1_000_000,
            sample_limit: 100_000,
            trigger,
            pulse_trigger: None,
            pretrigger: 0.1,
            pretrigger_time: 0.1,
            voltage_threshold: None,
        };
        e.start(opts).unwrap();
        let st = wait_done(&e, Duration::from_secs(15));
        assert_eq!((st.state, st.samples), (AcqState::Done, 100_000), "{}", st.message);
        // The demo's D0 toggles within the first few samples, so the pre-trigger
        // buffer holds only what came before that first rising edge.
        let t = st.trigger.expect("trigger recorded");
        assert!(t > 0 && t <= 10_000, "trigger at {t}");
        let s = e.snapshot();
        assert_eq!((s.get(t - 1) & 1, s.get(t) & 1), (0, 1), "rising edge on D0 at {t}");
    }

    #[test]
    fn real_sigrok_demo_stop() {
        let Some(e) = real_demo() else { return };
        let opts = StartOptions {
            device_id: "sigrok:demo".into(),
            samplerate: 1_000_000,
            sample_limit: 0,
            trigger: vec![],
            pulse_trigger: None,
            pretrigger: 0.1,
            pretrigger_time: 0.1,
            voltage_threshold: None,
        };
        e.start(opts).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let t0 = Instant::now();
        e.stop();
        assert!(t0.elapsed() < Duration::from_millis(1500), "{:?}", t0.elapsed());
        let st = e.status();
        assert_eq!(st.state, AcqState::Done, "{}", st.message);
        assert!(st.samples > 0);
    }

    #[test]
    fn load_with_session_restores_trigger_and_glitch_filter() {
        let e = Engine::new();
        let cap = Capture::new(10_000_000, 4);
        // Pattern with a 1-sample glitch at sample 10 and wide pulse from 50..80.
        let mut data = vec![0u8; 200];
        data[10] = 0b0001;
        data[50..80].fill(0b0001);
        cap.append(&data);
        cap.set_trigger(Some(50));

        let names = vec!["TX".into(), "RX".into(), "SCL".into(), "SDA".into()];
        let mut session = EdgewiseSession::from_names(4, &names, Some(50));
        session.glitch_filter = 3;

        let path = std::env::temp_dir().join("edgewise-engine-session-test.sr");
        crate::formats::save_sr_with_session(&cap.snapshot(), &names, Some(&session), &path).unwrap();

        let loaded = e.load_with_session(&path).unwrap();
        assert_eq!(loaded.names, names);
        assert!(loaded.session.is_some());
        let st = e.status();
        assert_eq!(st.state, AcqState::Done);
        assert_eq!(st.trigger, Some(50));
        assert_eq!(st.glitch_filter, 3);
        // Glitch at sample 10 suppressed by restored glitch filter, wide pulse preserved.
        assert_eq!(e.snapshot().get(10) & 1, 0);
        assert_eq!(e.snapshot().get(60) & 1, 1);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn external_decoder_annotations_export_and_extract_transitions() {
        let e = Engine::new();
        let cap = Capture::new(10_000_000, 4);
        let mut data = vec![0u8; 100];
        data[10..30].fill(0b0001);
        data[30..50].fill(0b0011);
        data[50..80].fill(0b0100); // bit 2 only
        cap.append(&data);
        e.replace_capture(Arc::new(cap));

        // Extract transitions only on channels 0 & 1 (mask = 0b0011).
        let ts = e.extract_transitions(0b0011, 1000);
        assert_eq!(ts.samplerate, 10_000_000);
        assert_eq!(ts.total_samples, 100);
        assert_eq!(ts.initial_value, 0);
        assert!(!ts.truncated);
        assert_eq!(ts.transitions, vec![(10, 0b0001), (30, 0b0011), (50, 0b0000)]);

        // Register external decoder and push annotations.
        let id = e.add_external_decoder("sigrok:i2c".into(), "I²C (sigrok)".into(), vec!["Address/Data".into(), "Warnings".into()]);
        e.set_external_decoder_busy(id, true);
        assert!(e.status().decoding);

        let gen_before = e.status().decode_gen;
        e.set_external_annotations(
            id,
            vec![
                vec![
                    Annotation { start: 30, end: 50, row: 0, class: decoders::class::DATA, text: "Data write: 42".into() },
                    Annotation { start: 10, end: 25, row: 0, class: decoders::class::ADDRESS, text: "Address write: 50".into() },
                ],
                vec![Annotation { start: 51, end: 55, row: 1, class: decoders::class::WARN, text: "NACK".into() }],
            ],
        );
        let st = e.status();
        assert!(!st.decoding);
        assert!(st.decode_gen > gen_before);

        // Annotations are sorted by start and queryable via range, filtered page, and CSV/JSON export.
        let q = e.annotations(id, 0, 0, 100, 0.0, 100);
        assert_eq!(q.len(), 2);
        assert_eq!(q[0].text, "Address write: 50");
        assert_eq!(q[1].text, "Data write: 42");

        let page = e.annotation_page_filtered(id, 0, 0, 10, "42", "all");
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].index, 1);

        let csv_path = std::env::temp_dir().join("edgewise-external-dec.csv");
        let n = e.export_annotations(Some(id), "csv", &csv_path).unwrap();
        assert_eq!(n, 3);
        let csv = std::fs::read_to_string(&csv_path).unwrap();
        assert!(csv.contains("I²C (sigrok),Address/Data,address,Address write: 50"), "{csv}");
        assert!(csv.contains("I²C (sigrok),Warnings,warning,NACK"), "{csv}");
        let _ = std::fs::remove_file(&csv_path);

        e.remove_decoder(id);
        assert!(e.annotations(id, 0, 0, 100, 0.0, 100).is_empty());

        // Verify 64-channel high-bit transitions (channels 55 and 63, above JS Number safe integer width).
        let cap64 = Capture::new(10_000_000, 64);
        let bit55 = 1u64 << 55;
        let bit63 = 1u64 << 63;
        let mut words = vec![bit63; 60];
        for w in &mut words[10..25] {
            *w = bit63 | bit55;
        }
        for w in &mut words[25..40] {
            *w = bit55;
        }
        for w in &mut words[40..60] {
            *w = 0;
        }
        let raw_bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        cap64.append(&raw_bytes);
        e.replace_capture(Arc::new(cap64));
        let mask = bit55 | bit63;
        let ts64 = e.extract_transitions(mask, 1000);
        assert_eq!(ts64.channels, 64);
        assert_eq!(ts64.initial_value, bit63);
        assert_eq!(
            ts64.transitions,
            vec![(10, bit63 | bit55), (25, bit55), (40, 0)]
        );
    }

    #[test]
    fn byte_loaders_round_trip_sr_vcd_reference_and_reject_malformed() {
        // 1. Round-trip an .sr archive via raw bytes.
        let e = Engine::new();
        let cap = Capture::new(1_000_000, 4);
        let samples = vec![0x00u8, 0x01, 0x03, 0x02, 0x00, 0x05, 0x07, 0x04];
        cap.append(&samples);
        e.replace_capture(Arc::new(cap));
        let names = vec!["TX".to_string(), "SCL".to_string(), "SDA".to_string(), "CS".to_string()];
        let sr_path = std::env::temp_dir().join(format!("edgewise-byte-loader-{}.sr", std::process::id()));
        crate::formats::save_sr(&e.snapshot(), &names, &sr_path).unwrap();
        let sr_bytes = std::fs::read(&sr_path).unwrap();
        let _ = std::fs::remove_file(&sr_path);

        let e2 = Engine::new();
        let loaded_sr = e2.load_session_bytes(&sr_bytes, "capture.sr").unwrap();
        assert_eq!(loaded_sr.names, names);
        assert!(loaded_sr.sim.is_none());
        assert_eq!(e2.status().samples, samples.len() as u64);
        assert_eq!(e2.status().samplerate, 1_000_000);

        // 2. Inspect and load VCD simulation from bytes.
        let vcd = b"$timescale 1ns $end\n\
$scope module top $end\n\
$var wire 1 ! clk $end\n\
$var wire 1 \" rst $end\n\
$upscope $end\n\
$enddefinitions $end\n\
#0\n0!\n1\"\n\
#10\n1!\n\
#20\n0!\n0\"\n\
#30\n1!\n";
        let info = e2.inspect_sim_bytes(vcd, "tb.vcd").unwrap();
        assert_eq!(info.format, "vcd");
        assert_eq!(info.total_signals, 2);

        let loaded_vcd = e2.load_sim_bytes(vcd, "tb.vcd", None).unwrap();
        assert_eq!(loaded_vcd.names, vec!["clk", "rst"]);
        assert!(loaded_vcd.sim.is_some());
        assert!(e2.status().samples > 0);

        // load_session_bytes also auto-dispatches simulation filenames.
        let loaded_vcd2 = e2.load_session_bytes(vcd, "tb.vcd").unwrap();
        assert_eq!(loaded_vcd2.names, vec!["clk", "rst"]);
        assert!(loaded_vcd2.sim.is_some());

        // 3. Load reference from .sr, .vcd, and .csv bytes.
        let ref_sr = e2.load_reference_bytes(&sr_bytes, "golden.sr", None).unwrap();
        assert_eq!(ref_sr.channels, names);
        let ref_vcd = e2.load_reference_bytes(vcd, "golden.vcd", None).unwrap();
        assert_eq!(ref_vcd.channels, vec!["clk", "rst"]);
        let csv = b"Time [s],uart_tx,spi_cs\n0,1,1\n0.000001,0,0\n0.000002,1,1\n";
        let loaded_csv = e2.load_session_bytes(csv, "saleae.csv").unwrap();
        assert_eq!(loaded_csv.names, vec!["uart_tx", "spi_cs"]);
        assert!(loaded_csv.sim.is_none());
        let ref_csv = e2.load_reference_bytes(csv, "golden.csv", None).unwrap();
        assert_eq!(ref_csv.channels, vec!["uart_tx", "spi_cs"]);

        // 4. Malformed bytes return clean errors instead of panicking.
        assert!(e2.load_session_bytes(b"not a valid zip", "bad.sr").is_err());
        assert!(e2.load_session_bytes(b"", "bad.csv").is_err());
        assert!(e2.inspect_sim_bytes(b"not a valid vcd", "bad.vcd").is_err());
        assert!(e2.load_sim_bytes(b"not a valid fst", "bad.fst", None).is_err());
        assert!(e2.load_reference_bytes(b"garbage", "bad.sr", None).is_err());
    }

    #[test]
    fn native_stacked_decoder_two_and_three_level_cascade_and_samplerate_override() {
        use crate::decoders::{Format, I2cConfig, TestStackedConfig};

        let e = Engine::new();
        // Build an I2C write of 0x42 to 7-bit address 0x50 on SCL=D0, SDA=D1.
        let mut samples = Vec::new();
        let push = |buf: &mut Vec<u8>, scl: u8, sda: u8, n: usize| {
            buf.extend(std::iter::repeat(scl | (sda << 1)).take(n));
        };
        let write_byte = |buf: &mut Vec<u8>, byte: u8| {
            for b in (0..8).rev() {
                let bit = (byte >> b) & 1;
                buf.extend(std::iter::repeat(bit << 1).take(4));
                buf.extend(std::iter::repeat(1 | (bit << 1)).take(4));
                buf.extend(std::iter::repeat(bit << 1).take(2));
            }
            buf.extend(std::iter::repeat(0u8).take(4));
            buf.extend(std::iter::repeat(1u8).take(4));
            buf.extend(std::iter::repeat(0u8).take(2));
        };
        push(&mut samples, 1, 1, 10);
        push(&mut samples, 1, 0, 5);
        push(&mut samples, 0, 0, 5);
        write_byte(&mut samples, (0x50 << 1) | 0);
        write_byte(&mut samples, 0x42);
        push(&mut samples, 0, 0, 4);
        push(&mut samples, 1, 0, 4);
        push(&mut samples, 1, 1, 10);

        let cap = Capture::new(1_000_000, 2);
        cap.append(&samples);
        e.replace_capture(Arc::new(cap));

        // 3-level native stack: I2C -> L1 (filter DATA WRITE) -> L2 (consume L1 frames)
        let id_i2c = e.add_decoder(DecoderConfig::I2c(I2cConfig { scl: 0, sda: 1, format: Format::Hex }));
        let id_l1 = e.add_decoder(DecoderConfig::TestStacked(TestStackedConfig {
            parent_id: Some(id_i2c),
            input_protocol: "i2c".into(),
            output_protocol: Some("test_mid".into()),
            tag_prefix: "L1".into(),
            filter_tag: Some("DATA WRITE".into()),
        }));
        let id_l2 = e.add_decoder(DecoderConfig::TestStacked(TestStackedConfig {
            parent_id: Some(id_l1),
            input_protocol: "test_mid".into(),
            output_protocol: None,
            tag_prefix: "L2".into(),
            filter_tag: None,
        }));
        let id_orphan = e.add_decoder(DecoderConfig::TestStacked(TestStackedConfig {
            parent_id: Some(9999),
            input_protocol: "i2c".into(),
            output_protocol: None,
            tag_prefix: "ORPHAN".into(),
            filter_tag: None,
        }));

        // Launch all levels back-to-back without sleeping in between; Engine::decode waits on parent busy.
        e.decode(id_i2c);
        e.decode(id_l1);
        e.decode(id_l2);
        e.decode(id_orphan);

        let t0 = Instant::now();
        while e.status().decoding && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!e.status().decoding, "decoders finished within timeout");

        let l1_anns = e.annotations(id_l1, 0, 0, 10_000, 0.0, 100);
        assert_eq!(l1_anns.len(), 1, "L1 filtered exactly one DATA WRITE: {l1_anns:?}");
        assert_eq!(l1_anns[0].text, "L1:DATA WRITE:66");

        let l1_frames = e.decoder_frames(id_l1);
        assert_eq!(l1_frames.samplerate, 1_000_000);
        assert_eq!(l1_frames.frames.len(), 1);
        assert_eq!(l1_frames.frames[0].data, serde_json::json!(["L1", 66, 1_000_000]));

        let l2_anns = e.annotations(id_l2, 0, 0, 10_000, 0.0, 100);
        assert_eq!(l2_anns.len(), 1, "L2 consumed L1 emitted frame: {l2_anns:?}");
        assert_eq!(l2_anns[0].text, "L2:L1:66");

        // Orphan stacked decoder completes cleanly with 0 annotations.
        assert!(e.annotations(id_orphan, 0, 0, 10_000, 0.0, 100).is_empty());

        // Override sample rate and verify capture_id increments and re-decode sees new rate.
        let cap_before = e.status().capture_id;
        e.set_samplerate(4_000_000);
        assert_eq!(e.status().samplerate, 4_000_000);
        assert!(e.status().capture_id > cap_before);
        e.decode(id_i2c);
        e.decode(id_l1);
        let t1 = Instant::now();
        while e.status().decoding && t1.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let l1_after = e.decoder_frames(id_l1);
        assert_eq!(l1_after.samplerate, 4_000_000);
        assert_eq!(l1_after.frames[0].data, serde_json::json!(["L1", 66, 4_000_000]));
    }

    #[test]
    fn usb_three_level_native_cascade_in_engine() {
        use crate::decoders::usb_signalling::test_helpers::UsbWaveBuilder;
        use crate::decoders::{Format, UsbPacketConfig, UsbRequestConfig, UsbSignallingConfig};

        let mut w = UsbWaveBuilder::new(1, 0, false, 100_000_000);
        // SOF 1136 + IN ADDR 2 EP 1 + DATA0 [00 01 00 00] + ACK
        w.push_token(0x5, 1136);
        w.push_token(0x9, (1 << 7) | 2);
        w.push_data(0x3, &[0x00, 0x01, 0x00, 0x00]);
        w.push_handshake(0x2);

        let e = Engine::new();
        let cap = Capture::new(w.samplerate, 8);
        cap.append(&w.samples);
        e.replace_capture(Arc::new(cap));

        let id_sig = e.add_decoder(DecoderConfig::UsbSignalling(UsbSignallingConfig {
            dp: 1,
            dm: 0,
            signalling: "auto".into(),
        }));
        let id_pkt = e.add_decoder(DecoderConfig::UsbPacket(UsbPacketConfig {
            parent_id: Some(id_sig),
            format: Format::Hex,
        }));
        let id_req = e.add_decoder(DecoderConfig::UsbRequest(UsbRequestConfig {
            parent_id: Some(id_pkt),
        }));

        // Trigger all 3 levels concurrently; Engine::decode waits on each parent's busy flag.
        e.decode(id_sig);
        e.decode(id_pkt);
        e.decode(id_req);

        let t0 = Instant::now();
        while e.status().decoding && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!e.status().decoding, "3-level USB cascade finished within timeout");

        let len = w.samples.len() as u64;
        let pkts = e.annotations(id_pkt, 0, 0, len, 0.0, 100);
        let pkt_texts: Vec<&str> = pkts.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(
            pkt_texts,
            vec!["SOF 1136", "IN ADDR 2 EP 1", "DATA0 [ 00 01 00 00 ]", "ACK"]
        );

        let reqs = e.annotations(id_req, 0, 0, len, 0.0, 100);
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].text, "BULK in: [ 00 01 00 00 ] : ACK");
    }

    #[test]
    fn load_sr_bytes_with_rate_tracks_missing_samplerate_and_overrides() {
        use std::io::Write;
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("version", opts).unwrap();
            zip.write_all(b"2").unwrap();
            zip.start_file("metadata", opts).unwrap();
            zip.write_all(b"[global]\nsigrok version=0.5.2\n\n[device 1]\ncapturefile=logic-1\ntotal probes=2\nprobe1=SCL\nprobe2=SDA\nunitsize=1\n").unwrap();
            zip.start_file("logic-1-1", opts).unwrap();
            zip.write_all(&[0x03u8, 0x01, 0x00, 0x03]).unwrap();
            zip.finish().unwrap();
        }
        let sr_bytes = cursor.into_inner();

        let e = Engine::new();
        let loaded = e.load_session_bytes(&sr_bytes, "no-rate.sr").unwrap();
        assert_eq!(loaded.has_samplerate, Some(false));
        assert_eq!(loaded.names, vec!["SCL", "SDA"]);
        assert_eq!(e.status().samplerate, 1_000_000);

        e.set_samplerate(16_000_000);
        assert_eq!(e.status().samplerate, 16_000_000);

        let loaded_override = e
            .load_session_bytes_with_rate(&sr_bytes, "no-rate.sr", Some(4_000_000))
            .unwrap();
        assert_eq!(loaded_override.has_samplerate, Some(false));
        assert_eq!(e.status().samplerate, 4_000_000);
    }

    #[test]
    fn unmet_trigger_surfaces_message_and_records_hardware_trace() {
        use crate::trigger::{Condition, TriggerTerm};

        struct OneShotDriver {
            payload: Vec<u8>,
            saw_trigger_armed: Arc<AtomicBool>,
        }

        impl devices::Driver for OneShotDriver {
            fn channels(&self) -> usize {
                8
            }

            fn set_trigger_armed(&mut self, armed: bool) {
                self.saw_trigger_armed.store(armed, Ordering::Relaxed);
            }

            fn acquire(
                &mut self,
                _samplerate: u64,
                sink: &mut dyn FnMut(&[u8]) -> bool,
                _stop: &AtomicBool,
                _progress: &dyn Fn(&str),
            ) -> Result<(), String> {
                let _ = sink(&self.payload);
                Ok(())
            }
        }

        let e = Engine::new();
        let saw_armed = Arc::new(AtomicBool::new(false));
        let drv = Box::new(OneShotDriver {
            payload: vec![0u8; 32], // idle low: rising trigger on D0 will not fire
            saw_trigger_armed: saw_armed.clone(),
        });
        let opts = StartOptions {
            device_id: "test:oneshot-unmet".into(),
            samplerate: 1_000_000,
            sample_limit: 32,
            trigger: vec![TriggerTerm {
                channel: 0,
                condition: Condition::Rising,
            }],
            pulse_trigger: None,
            pretrigger: 0.1,
            pretrigger_time: 0.1,
            voltage_threshold: None,
        };
        e.start_with_driver(drv, opts).unwrap();
        let st = wait_done(&e, Duration::from_secs(5));
        assert!(saw_armed.load(Ordering::Relaxed), "driver should be notified that trigger is armed");
        assert_eq!(st.state, AcqState::Done);
        assert_eq!(st.samples, 0);
        assert_eq!(st.message, "Trigger did not fire before capture ended");

        let trace = e.hardware_trace();
        assert!(
            trace.iter().any(|ev| {
                ev.subsystem == "engine"
                    && ev.event == "ACQ_START"
                    && ev.detail.contains("driver=test:oneshot-unmet")
                    && ev.detail.contains("triggers_armed=true")
            }),
            "expected ACQ_START event in hardware trace: {trace:?}"
        );
        assert!(
            trace.iter().any(|ev| {
                ev.subsystem == "engine"
                    && ev.event == "ACQ_END"
                    && ev.detail.contains("driver=test:oneshot-unmet")
                    && ev.detail.contains("driver_samples=32")
                    && ev.detail.contains("capture_samples_kept=0")
                    && ev.detail.contains("Trigger did not fire before capture ended")
            }),
            "expected ACQ_END event in hardware trace: {trace:?}"
        );

        // Manually stopping while a trigger is armed must NOT set the unmet-trigger message.
        struct WaitUntilStopDriver;
        impl devices::Driver for WaitUntilStopDriver {
            fn channels(&self) -> usize {
                8
            }

            fn acquire(
                &mut self,
                _samplerate: u64,
                sink: &mut dyn FnMut(&[u8]) -> bool,
                stop: &AtomicBool,
                _progress: &dyn Fn(&str),
            ) -> Result<(), String> {
                while !stop.load(Ordering::Relaxed) {
                    let _ = sink(&[0u8; 8]);
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(())
            }
        }

        let opts_stop = StartOptions {
            device_id: "test:manual-stop-armed".into(),
            samplerate: 1_000_000,
            sample_limit: 32,
            trigger: vec![TriggerTerm {
                channel: 0,
                condition: Condition::Rising,
            }],
            pulse_trigger: None,
            pretrigger: 0.1,
            pretrigger_time: 0.1,
            voltage_threshold: None,
        };
        e.start_with_driver(Box::new(WaitUntilStopDriver), opts_stop).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        e.stop();
        let st_stopped = e.status();
        assert_eq!(st_stopped.state, AcqState::Done);
        assert_eq!(st_stopped.samples, 0);
        assert_eq!(st_stopped.message, "", "manual stop should leave message empty");
    }
}
