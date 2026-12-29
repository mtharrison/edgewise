//! Clean-room MIT native serial driver for OLS / SUMP-compatible logic analyzers
//! (e.g. JTAGulator `PropSUMP.spin`, OpenBench Logic Sniffer, Bus Pirate SUMP,
//! and generic SUMP FPGA/MCU implementations).
//!
//! Safety invariants:
//! - NEVER blind-probes arbitrary serial ports (FTDI, CP210x, CH340, etc.) during
//!   background `devices::list()` refreshes. Ports are only opened and probed when
//!   explicitly requested via [`connect_serial_device`] (or an explicit
//!   `sump:<port>[@<baud>]` CLI target).
//! - NEVER toggles/pulses DTR or RTS when opening a serial port (uses
//!   `preserve_dtr_on_open()` and skips explicit DTR/RTS writes), because FTDI +
//!   Parallax Propeller boards such as JTAGulator wire DTR to hardware reset and
//!   pulsing DTR resets the device out of SUMP mode.
//! - NEVER sends `0x18` (Ctrl-X) on cancellation (which exits JTAGulator's SUMP
//!   mode back to its interactive menu); always cancels with 5× `0x00` reset.

use super::pico::{is_disconnect_error, is_timeout_error, skip_platform_duplicate_port, RealSerialPort, SerialIo};
use super::{DeviceInfo, Driver};
use crate::capture::{all_channels_mask, unitsize_for_channels};
use parking_lot::Mutex;
use serde::Serialize;
use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPortInfo, SerialPortType, StopBits};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const DRIVER_NAME: &str = "sump";
pub const ID_PREFIX: &str = "sump:";
pub const DEFAULT_BAUD_RATE: u32 = 115_200;

/// Standard OLS nominal divider base clock (100 MHz).
///
/// Note: OLS rates above 100 MHz require 16-channel demux mode whose group-disable
/// bitmask and sample interleaving vary across OLS FPGA bitstream versions. We
/// clamp advertised rates to `<= 100 MHz` so all advertised channels (up to 32)
/// use unambiguous standard SUMP framing across JTAGulator, OLS, Bus Pirate, and
/// clones.
pub const OLS_BASE_CLOCK_HZ: u64 = 100_000_000;
pub const MAX_DIVIDER: u32 = 0x00FF_FFFF;
pub const MAX_SUMP_CHANNELS: usize = 32;
/// Maximum samples representable in the standard 16-bit `0x81` read/delay count:
/// `(u16::MAX + 1) * 4 = 262_144`.
pub const MAX_SUMP_SAMPLES: u64 = 262_144;

const DEFAULT_DEVICE_NAME: &str = "SUMP Logic Analyzer";
const DEFAULT_CHANNELS: usize = 32;
const DEFAULT_MAX_SAMPLERATE: u64 = OLS_BASE_CLOCK_HZ;
const DEFAULT_MAX_SAMPLES: u64 = 4_096;

// Short SUMP commands (1 byte)
pub const CMD_RESET: u8 = 0x00;
pub const CMD_RUN: u8 = 0x01;
pub const CMD_ID: u8 = 0x02;
pub const CMD_METADATA: u8 = 0x04;

// Long SUMP commands (1 opcode + 4 data bytes)
pub const CMD_SET_DIVIDER: u8 = 0x80;
pub const CMD_SET_READ_DELAY_COUNT: u8 = 0x81;
pub const CMD_SET_FLAGS: u8 = 0x82;
pub const CMD_SET_TRIGGER_MASK_0: u8 = 0xC0;
pub const CMD_SET_TRIGGER_VALUES_0: u8 = 0xC1;
pub const CMD_SET_TRIGGER_CONFIG_0: u8 = 0xC2;

/// Stage-0 trigger configuration byte 3 bit 3 (`0x08`) = immediate start.
const TRIGGER_CONFIG_START_BIT: u8 = 0x08;

const MAX_METADATA_STRING_LEN: usize = 256;
const MAX_METADATA_TOKENS: usize = 64;

const STANDARD_SAMPLERATES: &[u64] = &[
    1_000,
    2_000,
    5_000,
    10_000,
    20_000,
    50_000,
    100_000,
    200_000,
    500_000,
    1_000_000,
    2_000_000,
    5_000_000,
    10_000_000,
    20_000_000,
    50_000_000,
    100_000_000,
];

const DEFAULT_TARGET_SAMPLERATE: u64 = 10_000_000;

/// Timing parameters for probing and capture (overridable in unit tests so tests
/// run deterministically in milliseconds).
#[derive(Clone, Copy, Debug)]
pub(crate) struct SumpTimeouts {
    pub read_slice: Duration,
    pub reset_settle: Duration,
    pub id_timeout: Duration,
    pub metadata_timeout: Duration,
    pub capture_grace: Duration,
    pub data_stall: Duration,
}

impl Default for SumpTimeouts {
    fn default() -> Self {
        Self {
            read_slice: Duration::from_millis(50),
            reset_settle: Duration::from_millis(20),
            id_timeout: Duration::from_millis(1_000),
            metadata_timeout: Duration::from_millis(500),
            capture_grace: Duration::from_secs(5),
            data_stall: Duration::from_secs(5),
        }
    }
}

/// Host serial port metadata returned by [`list_serial_ports`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SerialPortEntry {
    pub port_name: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vid: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
}

/// Probed identity and capabilities of an OLS / SUMP device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SumpIdentity {
    /// 4-byte ID reply (`"1ALS"` or `"1SLO"`).
    pub id_code: [u8; 4],
    pub name: String,
    pub fpga_version: Option<String>,
    pub ancillary_version: Option<String>,
    pub channels: usize,
    pub sample_memory_bytes: Option<u32>,
    pub dynamic_memory_bytes: Option<u32>,
    pub max_samples: u64,
    pub max_samplerate: u64,
    pub protocol_version: Option<u32>,
}

impl SumpIdentity {
    pub fn generic_fallback(id_code: [u8; 4]) -> Self {
        Self {
            id_code,
            name: DEFAULT_DEVICE_NAME.to_string(),
            fpga_version: None,
            ancillary_version: None,
            channels: DEFAULT_CHANNELS,
            sample_memory_bytes: None,
            dynamic_memory_bytes: None,
            max_samples: DEFAULT_MAX_SAMPLES,
            max_samplerate: DEFAULT_MAX_SAMPLERATE,
            protocol_version: None,
        }
    }

    /// Number of active 8-bit SUMP channel groups (`1..=4`).
    pub fn active_groups(&self) -> usize {
        active_groups_for_channels(self.channels)
    }

    /// Effective maximum non-demux sample rate (clamped to [`OLS_BASE_CLOCK_HZ`]).
    pub fn effective_max_samplerate(&self) -> u64 {
        self.max_samplerate.clamp(1, OLS_BASE_CLOCK_HZ)
    }

    pub fn supported_samplerates(&self) -> (Vec<u64>, u64) {
        supported_samplerates(self.effective_max_samplerate())
    }

    pub fn to_device_info(&self, port_name: &str, baud_rate: u32) -> DeviceInfo {
        let (samplerates, default_samplerate) = self.supported_samplerates();
        DeviceInfo {
            id: format!("{ID_PREFIX}{port_name}"),
            name: self.name.clone(),
            driver: DRIVER_NAME.to_string(),
            channels: self.channels,
            samplerates,
            default_samplerate,
            note: Some(format!(
                "OLS / SUMP on {port_name} ({baud_rate} baud · {} samples)",
                format_thousands(self.max_samples)
            )),
            missing_firmware: None,
            needs_winusb_driver: false,
            voltage_threshold: None,
            max_samples: Some(self.max_samples),
            port_name: Some(port_name.to_string()),
            baud_rate: Some(baud_rate),
        }
    }
}

/// Format an unsigned integer with comma thousands separators (e.g. `1024` -> `"1,024"`).
pub fn format_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        let remaining = s.len() - i;
        if i > 0 && remaining % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Number of active 8-bit SUMP channel groups (`1..=4`) for `channels`.
pub fn active_groups_for_channels(channels: usize) -> usize {
    channels.clamp(1, MAX_SUMP_CHANNELS).div_ceil(8)
}

/// Compute `flags0` (byte 0 of `0x82 Set Flags`) disabling unused 8-bit channel groups.
///
/// Bits 2..=5 disable groups 0..=3 respectively:
/// - 8 ch (group 0 active): `0x38`
/// - 16 ch (groups 0..1 active): `0x30`
/// - 24 ch (groups 0..2 active): `0x20`
/// - 32 ch (groups 0..3 active): `0x00`
pub fn channel_group_disable_flags(channels: usize) -> u8 {
    let active = active_groups_for_channels(channels);
    let mut flags0: u8 = 0;
    for group_idx in active..4 {
        flags0 |= 1u8 << (2 + group_idx);
    }
    flags0
}

/// Compute the 24-bit OLS divider for `samplerate` against the 100 MHz OLS base clock:
/// `divider = (100_000_000 / samplerate).saturating_sub(1)` clamped to `0x00FF_FFFF`.
pub fn compute_divider(samplerate: u64) -> u32 {
    if samplerate == 0 {
        return MAX_DIVIDER;
    }
    (OLS_BASE_CLOCK_HZ / samplerate)
        .saturating_sub(1)
        .min(MAX_DIVIDER as u64) as u32
}

/// Compute the aligned capture sample count for a SUMP shot:
/// - `sample_limit == 0` -> `max_samples`
/// - otherwise -> `sample_limit.clamp(4, max_samples)`, rounded down to a multiple of 4 (min 4).
pub fn compute_target_samples(sample_limit: u64, max_samples: u64) -> usize {
    let max_aligned = ((max_samples.clamp(4, MAX_SUMP_SAMPLES)) / 4) * 4;
    let raw = if sample_limit == 0 {
        max_aligned
    } else {
        sample_limit.clamp(4, max_aligned)
    };
    (((raw / 4) * 4).max(4)) as usize
}

/// Build `(samplerates, default_samplerate)` from a device's maximum sample rate
/// (clamped to `<= 100 MHz`). Includes standard 1-2-5 rates `<= max_rate` plus
/// `max_rate` itself so rates like JTAGulator's 1.2 MHz are offered directly.
pub fn supported_samplerates(max_rate: u64) -> (Vec<u64>, u64) {
    let cap = max_rate.clamp(1, OLS_BASE_CLOCK_HZ);
    let mut rates: Vec<u64> = STANDARD_SAMPLERATES
        .iter()
        .copied()
        .filter(|&r| r <= cap)
        .collect();
    if !rates.contains(&cap) {
        rates.push(cap);
    }
    rates.sort_unstable();
    rates.dedup();

    // Prefer the highest rate <= 10 MHz that evenly divides the 100 MHz OLS base
    // clock (e.g. 1 MHz on a 1.2 MHz JTAGulator, 10 MHz on a 100 MHz OLS),
    // falling back to the highest rate <= 10 MHz or the lowest offered rate.
    let default_rate = rates
        .iter()
        .copied()
        .rev()
        .find(|&r| r <= DEFAULT_TARGET_SAMPLERATE && OLS_BASE_CLOCK_HZ % r == 0)
        .or_else(|| rates.iter().copied().rev().find(|&r| r <= DEFAULT_TARGET_SAMPLERATE))
        .or_else(|| rates.first().copied())
        .unwrap_or(cap);

    (rates, default_rate)
}

/// Parse a `sump:<port>[@<baud>]` device specifier into `(port_name, Option<baud_rate>)`.
pub fn parse_device_spec(spec: &str) -> Result<(String, Option<u32>), String> {
    let rest = spec
        .trim()
        .strip_prefix(ID_PREFIX)
        .ok_or_else(|| format!("Not a SUMP device specifier: '{spec}'"))?;
    if rest.is_empty() {
        return Err(format!(
            "Malformed SUMP device specifier '{spec}': expected sump:<port>[@<baud>]"
        ));
    }

    if let Some((port_part, baud_part)) = rest.rsplit_once('@') {
        let port = port_part.trim();
        let baud_str = baud_part.trim();
        if port.is_empty() {
            return Err(format!(
                "Malformed SUMP device specifier '{spec}': missing serial port before '@'"
            ));
        }
        let baud: u32 = baud_str.parse().map_err(|_| {
            format!("Invalid baud rate '{baud_str}' in SUMP device specifier '{spec}'")
        })?;
        if baud == 0 {
            return Err(format!("Baud rate must be > 0 in SUMP device specifier '{spec}'"));
        }
        Ok((port.to_string(), Some(baud)))
    } else {
        Ok((rest.to_string(), None))
    }
}

/// Enumerate host serial ports for manual OLS/SUMP connection.
/// Never opens or probes any port; filters macOS `/dev/tty.*` duplicates.
pub fn list_serial_ports() -> Vec<SerialPortEntry> {
    let ports = match serialport::available_ports() {
        Ok(p) => p,
        Err(_) => return Vec::new(),
    };
    format_serial_ports(ports, cfg!(target_os = "macos"))
}

fn clean_opt_str(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Pure formatting & filtering helper for serial port enumeration (unit-testable
/// on all platforms, including macOS `/dev/tty.*` deduplication).
pub(crate) fn format_serial_ports(ports: Vec<SerialPortInfo>, filter_macos_tty: bool) -> Vec<SerialPortEntry> {
    let mut entries: Vec<(u8, SerialPortEntry)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for p in ports {
        if filter_macos_tty && p.port_name.starts_with("/dev/tty.") {
            continue;
        }
        if !filter_macos_tty && skip_platform_duplicate_port(&p.port_name) {
            continue;
        }
        if !seen.insert(p.port_name.clone()) {
            continue;
        }

        let (sort_bucket, entry) = match p.port_type {
            SerialPortType::UsbPort(usb) => {
                let manufacturer = clean_opt_str(usb.manufacturer);
                let product = clean_opt_str(usb.product);
                let serial_number = clean_opt_str(usb.serial_number);

                let desc = match (&manufacturer, &product) {
                    (Some(m), Some(prod)) => {
                        if prod.to_ascii_lowercase().starts_with(&m.to_ascii_lowercase()) {
                            prod.clone()
                        } else {
                            format!("{m} {prod}")
                        }
                    }
                    (None, Some(prod)) => prod.clone(),
                    (Some(m), None) => m.clone(),
                    (None, None) => String::new(),
                };

                let label = if desc.is_empty() {
                    format!("{} ({:04x}:{:04x})", p.port_name, usb.vid, usb.pid)
                } else {
                    format!("{} — {} ({:04x}:{:04x})", p.port_name, desc, usb.vid, usb.pid)
                };

                (
                    0u8,
                    SerialPortEntry {
                        port_name: p.port_name,
                        label,
                        vid: Some(usb.vid),
                        pid: Some(usb.pid),
                        manufacturer,
                        product,
                        serial_number,
                    },
                )
            }
            SerialPortType::PciPort => (
                1u8,
                SerialPortEntry {
                    label: format!("{} — PCI Serial", p.port_name),
                    port_name: p.port_name,
                    vid: None,
                    pid: None,
                    manufacturer: None,
                    product: None,
                    serial_number: None,
                },
            ),
            SerialPortType::Unknown => (
                2u8,
                SerialPortEntry {
                    label: p.port_name.clone(),
                    port_name: p.port_name,
                    vid: None,
                    pid: None,
                    manufacturer: None,
                    product: None,
                    serial_number: None,
                },
            ),
            SerialPortType::BluetoothPort => (
                3u8,
                SerialPortEntry {
                    label: format!("{} — Bluetooth", p.port_name),
                    port_name: p.port_name,
                    vid: None,
                    pid: None,
                    manufacturer: None,
                    product: None,
                    serial_number: None,
                },
            ),
        };
        entries.push((sort_bucket, entry));
    }

    entries.sort_by(|(ba, a), (bb, b)| ba.cmp(bb).then_with(|| a.port_name.cmp(&b.port_name)));
    entries.into_iter().map(|(_, e)| e).collect()
}

// ---- Registry & ActivePortGuard ----

#[derive(Clone, Debug)]
struct RegisteredSump {
    port_name: String,
    baud_rate: u32,
    identity: SumpIdentity,
}

#[derive(Default)]
struct SumpRegistry {
    active_ports: HashSet<String>,
    connected: HashMap<String, RegisteredSump>,
}

fn registry() -> &'static Mutex<SumpRegistry> {
    static REG: OnceLock<Mutex<SumpRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(SumpRegistry::default()))
}

/// True while a SUMP capture is actively using `port_name`.
pub(crate) fn is_port_active(port_name: &str) -> bool {
    registry().lock().active_ports.contains(port_name)
}

/// RAII guard marking a SUMP serial port as actively capturing so background
/// refreshes and concurrent connect attempts never touch it.
pub(crate) struct ActivePortGuard {
    port_name: String,
}

impl ActivePortGuard {
    pub(crate) fn enter(port_name: &str) -> Self {
        registry().lock().active_ports.insert(port_name.to_string());
        Self {
            port_name: port_name.to_string(),
        }
    }
}

impl Drop for ActivePortGuard {
    fn drop(&mut self) {
        registry().lock().active_ports.remove(&self.port_name);
    }
}

/// Return all user-connected OLS/SUMP devices currently registered in memory.
/// NEVER opens or probes any serial port.
pub fn list_connected() -> Vec<DeviceInfo> {
    let reg = registry().lock();
    let mut out: Vec<DeviceInfo> = reg
        .connected
        .values()
        .map(|entry| entry.identity.to_device_info(&entry.port_name, entry.baud_rate))
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Open a SUMP serial port cleanly without toggling/pulsing DTR or RTS.
fn open_sump_serial(port_name: &str, baud_rate: u32, timeout: Duration) -> Result<RealSerialPort, String> {
    let port = serialport::new(port_name, baud_rate)
        .data_bits(DataBits::Eight)
        .parity(Parity::None)
        .stop_bits(StopBits::One)
        .flow_control(FlowControl::None)
        .preserve_dtr_on_open()
        .timeout(timeout)
        .open()
        .map_err(|e| format!("Failed to open serial port {port_name} at {baud_rate} baud: {e}"))?;

    // Explicitly do NOT write DTR/RTS here: FTDI + Propeller boards (such as
    // JTAGulator) wire DTR to hardware reset and pulsing it exits SUMP mode.
    let _ = port.clear(ClearBuffer::All);

    Ok(RealSerialPort::new(port))
}

/// Explicitly probe `port_name` at `baud_rate` for an OLS/SUMP device, register
/// it on success, and return its [`DeviceInfo`].
pub fn connect_serial_device(port_name: &str, baud_rate: u32) -> Result<DeviceInfo, String> {
    let port_name = port_name.trim();
    if port_name.is_empty() {
        return Err("Serial port name cannot be empty.".into());
    }
    if baud_rate == 0 {
        return Err("Baud rate must be greater than 0.".into());
    }
    if is_port_active(port_name) {
        return Err(format!(
            "Serial port {port_name} is currently capturing. Stop the active capture before reconnecting."
        ));
    }

    let timeouts = SumpTimeouts::default();
    let mut port = open_sump_serial(port_name, baud_rate, timeouts.read_slice)?;
    let identity = probe_serial_with_timeouts(&mut port, port_name, baud_rate, timeouts)?;
    drop(port);

    let info = identity.to_device_info(port_name, baud_rate);
    let mut reg = registry().lock();
    reg.connected.insert(
        info.id.clone(),
        RegisteredSump {
            port_name: port_name.to_string(),
            baud_rate,
            identity,
        },
    );
    Ok(info)
}

/// Remove a user-connected SUMP device from the registry. Returns `true` if removed.
pub fn disconnect_serial_device(device_id: &str) -> bool {
    let id = device_id.trim();
    if id.is_empty() {
        return false;
    }
    let mut reg = registry().lock();
    if reg.connected.remove(id).is_some() {
        return true;
    }
    if !id.starts_with(ID_PREFIX) {
        return reg.connected.remove(&format!("{ID_PREFIX}{id}")).is_some();
    }
    false
}

/// Open a native SUMP driver for `id` (`sump:<port>` or `sump:<port>[@<baud>]`).
pub fn open(id: &str) -> Result<Box<dyn Driver>, String> {
    let (port_name, explicit_baud) = parse_device_spec(id)?;
    let canonical_id = format!("{ID_PREFIX}{port_name}");

    let cached = {
        let reg = registry().lock();
        reg.connected.get(&canonical_id).cloned()
    };

    if let Some(entry) = cached {
        if explicit_baud.is_none() || explicit_baud == Some(entry.baud_rate) {
            return Ok(Box::new(SumpDriver::new(
                entry.port_name,
                entry.baud_rate,
                entry.identity,
            )));
        }
    }

    // Not yet in the registry (or caller asked for a different baud rate): probe now.
    let baud_rate = explicit_baud.unwrap_or(DEFAULT_BAUD_RATE);
    let info = connect_serial_device(&port_name, baud_rate)?;
    let entry = registry()
        .lock()
        .connected
        .get(&info.id)
        .cloned()
        .ok_or_else(|| format!("SUMP device '{}' disappeared after connecting", info.id))?;
    Ok(Box::new(SumpDriver::new(
        entry.port_name,
        entry.baud_rate,
        entry.identity,
    )))
}

// ---- Protocol helpers ----

fn send_reset(port: &mut dyn SerialIo, settle: Duration) -> Result<(), String> {
    port.write_all(&[CMD_RESET; 5])
        .and_then(|_| port.flush())
        .map_err(|e| format!("Failed to send SUMP reset: {e}"))?;
    if !settle.is_zero() {
        std::thread::sleep(settle);
    }
    let _ = port.clear_input();
    Ok(())
}

/// Buffered single-byte reader over `SerialIo` with an overall deadline, so TLV
/// metadata parsing handles arbitrarily fragmented or coalesced serial reads.
struct DeadlineReader<'a> {
    port: &'a mut dyn SerialIo,
    buf: [u8; 64],
    pos: usize,
    len: usize,
    deadline: Instant,
}

enum ByteRead {
    Byte(u8),
    Timeout,
    Error(String),
}

impl<'a> DeadlineReader<'a> {
    fn new(port: &'a mut dyn SerialIo, timeout: Duration) -> Self {
        Self {
            port,
            buf: [0u8; 64],
            pos: 0,
            len: 0,
            deadline: Instant::now() + timeout,
        }
    }

    fn read_byte(&mut self) -> ByteRead {
        if self.pos < self.len {
            let b = self.buf[self.pos];
            self.pos += 1;
            return ByteRead::Byte(b);
        }
        loop {
            if Instant::now() >= self.deadline {
                return ByteRead::Timeout;
            }
            match self.port.read(&mut self.buf) {
                Ok(0) => {
                    if Instant::now() >= self.deadline {
                        return ByteRead::Timeout;
                    }
                }
                Ok(n) => {
                    self.pos = 1;
                    self.len = n;
                    return ByteRead::Byte(self.buf[0]);
                }
                Err(e) if is_timeout_error(&e) => {
                    if Instant::now() >= self.deadline {
                        return ByteRead::Timeout;
                    }
                }
                Err(e) => {
                    return ByteRead::Error(e.to_string());
                }
            }
        }
    }

    fn read_exact_bytes(&mut self, dst: &mut [u8]) -> Result<usize, String> {
        let mut got = 0;
        while got < dst.len() {
            match self.read_byte() {
                ByteRead::Byte(b) => {
                    dst[got] = b;
                    got += 1;
                }
                ByteRead::Timeout => break,
                ByteRead::Error(msg) => return Err(msg),
            }
        }
        Ok(got)
    }
}

fn format_bytes_preview(bytes: &[u8]) -> String {
    let mut s = String::new();
    for &b in bytes {
        if (0x20..=0x7E).contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("\\x{b:02X}"));
        }
    }
    s
}

/// Probe an open `SerialIo` for OLS / SUMP (`5×0x00` reset, `0x02` ID, `0x04` TLV metadata).
pub fn probe_serial(port: &mut dyn SerialIo, port_name: &str, baud_rate: u32) -> Result<SumpIdentity, String> {
    probe_serial_with_timeouts(port, port_name, baud_rate, SumpTimeouts::default())
}

pub(crate) fn probe_serial_with_timeouts(
    port: &mut dyn SerialIo,
    port_name: &str,
    baud_rate: u32,
    timeouts: SumpTimeouts,
) -> Result<SumpIdentity, String> {
    let _ = port.set_timeout(timeouts.read_slice);
    send_reset(port, timeouts.reset_settle)?;

    port.write_all(&[CMD_ID])
        .and_then(|_| port.flush())
        .map_err(|e| format!("Failed to send OLS/SUMP ID probe on {port_name}: {e}"))?;

    let mut id_buf = [0u8; 4];
    let got = {
        let mut reader = DeadlineReader::new(port, timeouts.id_timeout);
        reader
            .read_exact_bytes(&mut id_buf)
            .map_err(|e| format!("Serial error while probing {port_name} at {baud_rate} baud: {e}"))?
    };

    if got < 4 {
        return Err(format!(
            "No OLS/SUMP response on {port_name} at {baud_rate} baud. Make sure the device is in Logic Analyzer / SUMP mode and verify the baud rate."
        ));
    }

    if &id_buf != b"1ALS" && &id_buf != b"1SLO" {
        let preview = format_bytes_preview(&id_buf);
        return Err(format!(
            "Unexpected response \"{preview}\" on {port_name} at {baud_rate} baud (expected OLS/SUMP ID \"1ALS\" or \"1SLO\"). Make sure the device is in Logic Analyzer / SUMP mode and verify the baud rate."
        ));
    }

    // Request extended OLS metadata (0x04). Older SUMP devices that don't support
    // 0x04 simply stay silent and fall back cleanly to generic SUMP defaults.
    if port.write_all(&[CMD_METADATA]).and_then(|_| port.flush()).is_err() {
        return Ok(SumpIdentity::generic_fallback(id_buf));
    }

    let identity = read_metadata_tlv(port, id_buf, timeouts.metadata_timeout);
    Ok(identity)
}

fn read_metadata_tlv(port: &mut dyn SerialIo, id_code: [u8; 4], timeout: Duration) -> SumpIdentity {
    let mut reader = DeadlineReader::new(port, timeout);

    let mut saw_any_byte = false;
    let mut name: Option<String> = None;
    let mut fpga_version: Option<String> = None;
    let mut ancillary_version: Option<String> = None;
    let mut probes: Option<usize> = None;
    let mut sample_memory_bytes: Option<u32> = None;
    let mut dynamic_memory_bytes: Option<u32> = None;
    let mut max_samplerate: Option<u64> = None;
    let mut protocol_version: Option<u32> = None;

    for _ in 0..MAX_METADATA_TOKENS {
        let key = match reader.read_byte() {
            ByteRead::Byte(b) => {
                saw_any_byte = true;
                b
            }
            ByteRead::Timeout | ByteRead::Error(_) => break,
        };

        if key == 0x00 {
            break;
        }

        match key >> 5 {
            // Null-terminated ASCII/UTF-8 string
            0 => {
                let mut raw = Vec::new();
                let mut terminated = false;
                for _ in 0..MAX_METADATA_STRING_LEN {
                    match reader.read_byte() {
                        ByteRead::Byte(0x00) => {
                            terminated = true;
                            break;
                        }
                        ByteRead::Byte(b) => raw.push(b),
                        ByteRead::Timeout | ByteRead::Error(_) => break,
                    }
                }
                if !terminated {
                    // Stop parsing on truncated string
                    if !raw.is_empty() && key == 0x01 {
                        let s = String::from_utf8_lossy(&raw).trim().to_string();
                        if !s.is_empty() {
                            name = Some(s);
                        }
                    }
                    break;
                }
                let text = String::from_utf8_lossy(&raw).trim().to_string();
                if !text.is_empty() {
                    match key {
                        0x01 => name = Some(text),
                        0x02 => fpga_version = Some(text),
                        0x03 => ancillary_version = Some(text),
                        _ => {}
                    }
                }
            }
            // Big-endian u32
            1 => {
                let mut buf = [0u8; 4];
                match reader.read_exact_bytes(&mut buf) {
                    Ok(4) => {
                        let val = u32::from_be_bytes(buf);
                        match key {
                            0x20 if val > 0 => probes = Some(val as usize),
                            0x21 if val > 0 => sample_memory_bytes = Some(val),
                            0x22 if val > 0 => dynamic_memory_bytes = Some(val),
                            0x23 if val > 0 => max_samplerate = Some(val as u64),
                            0x24 => protocol_version = Some(val),
                            _ => {}
                        }
                    }
                    _ => break,
                }
            }
            // Single u8
            2 => match reader.read_byte() {
                ByteRead::Byte(val) => match key {
                    0x40 if val > 0 => probes = Some(val as usize),
                    0x41 => protocol_version = Some(val as u32),
                    _ => {}
                },
                ByteRead::Timeout | ByteRead::Error(_) => break,
            },
            // Unknown TLV token class — stop parsing cleanly
            _ => break,
        }
    }

    if !saw_any_byte {
        return SumpIdentity::generic_fallback(id_code);
    }

    let channels = probes.unwrap_or(DEFAULT_CHANNELS).clamp(1, MAX_SUMP_CHANNELS);
    let active_groups = active_groups_for_channels(channels) as u64;
    let raw_samples = match sample_memory_bytes {
        Some(bytes) if bytes > 0 => (bytes as u64) / active_groups,
        _ => DEFAULT_MAX_SAMPLES,
    };
    let max_samples = ((raw_samples.clamp(4, MAX_SUMP_SAMPLES)) / 4) * 4;

    SumpIdentity {
        id_code,
        name: name.unwrap_or_else(|| DEFAULT_DEVICE_NAME.to_string()),
        fpga_version,
        ancillary_version,
        channels,
        sample_memory_bytes,
        dynamic_memory_bytes,
        max_samples,
        max_samplerate: max_samplerate.unwrap_or(DEFAULT_MAX_SAMPLERATE),
        protocol_version,
    }
}

/// Reverse OLS/SUMP sample stream (newest-first -> oldest-first) and pack each
/// `active_groups`-byte raw sample into `unitsize_for_channels(channels)` LE bytes.
pub fn reverse_and_pack_samples(raw: &[u8], channels: usize) -> Vec<u8> {
    let active_groups = active_groups_for_channels(channels);
    let unit = unitsize_for_channels(channels);
    let count = raw.len() / active_groups;
    let ch_mask = all_channels_mask(channels);

    let mut out = Vec::with_capacity(count * unit);
    for chunk in raw[..count * active_groups].chunks_exact(active_groups).rev() {
        let mut word: u64 = 0;
        for (i, &b) in chunk.iter().enumerate() {
            word |= (b as u64) << (i * 8);
        }
        word &= ch_mask;
        let bytes = word.to_le_bytes();
        out.extend_from_slice(&bytes[..unit]);
    }
    out
}

/// Build the exact command byte sequence sent to configure & start a SUMP capture
/// (divider `0x80`, flags `0x82`, read/delay count `0x81`, trigger clear `0xC0..C2`, run `0x01`).
pub fn build_capture_commands(samplerate: u64, channels: usize, target_samples: usize) -> Vec<u8> {
    let divider = compute_divider(samplerate);
    let flags0 = channel_group_disable_flags(channels);
    let rc = ((target_samples.max(4) / 4) - 1).min(u16::MAX as usize) as u16;
    let [rc_lo, rc_hi] = rc.to_le_bytes();

    let mut cmds = Vec::with_capacity(31);
    // 0x80 Set Divider (24-bit LE + 0x00)
    cmds.extend_from_slice(&[
        CMD_SET_DIVIDER,
        (divider & 0xFF) as u8,
        ((divider >> 8) & 0xFF) as u8,
        ((divider >> 16) & 0xFF) as u8,
        0x00,
    ]);
    // 0x82 Set Flags
    cmds.extend_from_slice(&[CMD_SET_FLAGS, flags0, 0x00, 0x00, 0x00]);
    // 0x81 Set Read & Delay Count (dc = rc for full post-trigger buffer)
    cmds.extend_from_slice(&[CMD_SET_READ_DELAY_COUNT, rc_lo, rc_hi, rc_lo, rc_hi]);
    // 0xC0..0xC2 Clear stage-0 trigger and start immediately
    cmds.extend_from_slice(&[CMD_SET_TRIGGER_MASK_0, 0x00, 0x00, 0x00, 0x00]);
    cmds.extend_from_slice(&[CMD_SET_TRIGGER_VALUES_0, 0x00, 0x00, 0x00, 0x00]);
    cmds.extend_from_slice(&[CMD_SET_TRIGGER_CONFIG_0, 0x00, 0x00, 0x00, TRIGGER_CONFIG_START_BIT]);
    // 0x01 Run
    cmds.push(CMD_RUN);
    cmds
}

// ---- Driver implementation ----

pub struct SumpDriver {
    port_name: String,
    baud_rate: u32,
    identity: SumpIdentity,
    sample_limit: u64,
}

impl SumpDriver {
    pub fn new(port_name: String, baud_rate: u32, identity: SumpIdentity) -> Self {
        Self {
            port_name,
            baud_rate,
            identity,
            sample_limit: 0,
        }
    }

    pub(crate) fn acquire_with_io(
        &mut self,
        port: &mut dyn SerialIo,
        samplerate: u64,
        sink: &mut dyn FnMut(&[u8]) -> bool,
        stop: &AtomicBool,
        progress: &dyn Fn(&str),
        timeouts: SumpTimeouts,
    ) -> Result<(), String> {
        let max_rate = self.identity.effective_max_samplerate();
        if samplerate == 0 || samplerate > max_rate {
            return Err(format!(
                "Unsupported sample rate {samplerate} Hz for {} (supported up to {max_rate} Hz)",
                self.identity.name
            ));
        }

        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }

        let target_samples = compute_target_samples(self.sample_limit, self.identity.max_samples);
        let active_groups = self.identity.active_groups();
        let total_bytes = target_samples * active_groups;

        let _ = port.set_timeout(timeouts.read_slice);
        send_reset(port, timeouts.reset_settle)?;

        let cmds = build_capture_commands(samplerate, self.identity.channels, target_samples);
        port.write_all(&cmds)
            .and_then(|_| port.flush())
            .map_err(|e| format!("Failed to configure OLS/SUMP capture on {}: {e}", self.port_name))?;

        progress(&format!(
            "Capturing {} samples from {}…",
            format_thousands(target_samples as u64),
            self.identity.name
        ));

        let expected_capture_s = target_samples as f64 / samplerate.max(1) as f64;
        let first_byte_timeout = Duration::from_secs_f64(expected_capture_s) + timeouts.capture_grace;
        let mut raw = Vec::with_capacity(total_bytes);
        let mut chunk = [0u8; 4096];
        let mut last_activity = Instant::now();

        while raw.len() < total_bytes {
            if stop.load(Ordering::Relaxed) {
                // Cancel via 5× 0x00 reset (NEVER send 0x18 Ctrl-X!).
                let _ = port.write_all(&[CMD_RESET; 5]);
                let _ = port.flush();
                return Ok(());
            }

            let remaining = total_bytes - raw.len();
            let to_read = remaining.min(chunk.len());

            match port.read(&mut chunk[..to_read]) {
                Ok(0) => {
                    let allowed = if raw.is_empty() {
                        first_byte_timeout
                    } else {
                        timeouts.data_stall
                    };
                    if last_activity.elapsed() >= allowed {
                        let _ = port.write_all(&[CMD_RESET; 5]);
                        let _ = port.flush();
                        return if raw.is_empty() {
                            Err(format!(
                                "OLS/SUMP device on {} sent no sample data before timeout. Verify the device is still in SUMP mode.",
                                self.port_name
                            ))
                        } else {
                            Err(format!(
                                "OLS/SUMP device on {} stopped sending after {} of {} bytes.",
                                self.port_name,
                                raw.len(),
                                total_bytes
                            ))
                        };
                    }
                }
                Ok(n) => {
                    raw.extend_from_slice(&chunk[..n]);
                    last_activity = Instant::now();
                }
                Err(e) if is_timeout_error(&e) => {
                    let allowed = if raw.is_empty() {
                        first_byte_timeout
                    } else {
                        timeouts.data_stall
                    };
                    if last_activity.elapsed() >= allowed {
                        let _ = port.write_all(&[CMD_RESET; 5]);
                        let _ = port.flush();
                        return if raw.is_empty() {
                            Err(format!(
                                "OLS/SUMP device on {} sent no sample data before timeout. Verify the device is still in SUMP mode.",
                                self.port_name
                            ))
                        } else {
                            Err(format!(
                                "OLS/SUMP device on {} stopped sending after {} of {} bytes.",
                                self.port_name,
                                raw.len(),
                                total_bytes
                            ))
                        };
                    }
                }
                Err(e) if is_disconnect_error(&e) => {
                    return Err(format!(
                        "OLS/SUMP serial device on {} disconnected during capture.",
                        self.port_name
                    ));
                }
                Err(e) => {
                    return Err(format!(
                        "Serial read error on {}: {e}",
                        self.port_name
                    ));
                }
            }
        }

        let packed = reverse_and_pack_samples(&raw, self.identity.channels);
        let _ = sink(&packed);
        Ok(())
    }
}

impl Driver for SumpDriver {
    fn channels(&self) -> usize {
        self.identity.channels
    }

    fn set_sample_limit(&mut self, limit: u64) {
        self.sample_limit = limit;
    }

    fn acquire(
        &mut self,
        samplerate: u64,
        sink: &mut dyn FnMut(&[u8]) -> bool,
        stop: &AtomicBool,
        progress: &dyn Fn(&str),
    ) -> Result<(), String> {
        let _guard = ActivePortGuard::enter(&self.port_name);
        let timeouts = SumpTimeouts::default();
        let mut port = open_sump_serial(&self.port_name, self.baud_rate, timeouts.read_slice)?;
        self.acquire_with_io(&mut port, samplerate, sink, stop, progress, timeouts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::read_sample;
    use crate::devices::pico::mock_io::{MockAction, MockSerial};
    use serialport::UsbPortInfo;
    use std::io;

    fn fast_timeouts() -> SumpTimeouts {
        SumpTimeouts {
            read_slice: Duration::from_millis(5),
            reset_settle: Duration::ZERO,
            id_timeout: Duration::from_millis(80),
            metadata_timeout: Duration::from_millis(80),
            capture_grace: Duration::from_millis(80),
            data_stall: Duration::from_millis(80),
        }
    }

    /// Byte-exact metadata TLV emitted by Joe Grand's JTAGulator `PropSUMP.spin`.
    fn jtagulator_metadata_bytes() -> Vec<u8> {
        let mut v = Vec::new();
        // 0x01: device name "JTAGulator\0"
        v.push(0x01);
        v.extend_from_slice(b"JTAGulator\0");
        // 0x21: sample memory = 3072 bytes (0x00000C00)
        v.push(0x21);
        v.extend_from_slice(&3072u32.to_be_bytes());
        // 0x23: max sample rate = 1_200_000 Hz (0x00124F80)
        v.push(0x23);
        v.extend_from_slice(&1_200_000u32.to_be_bytes());
        // 0x40: 24 probes
        v.push(0x40);
        v.push(24);
        // 0x41: protocol version 2
        v.push(0x41);
        v.push(0x02);
        // 0x00: end of metadata
        v.push(0x00);
        v
    }

    #[test]
    fn probes_jtagulator_propsump_exact_fixture() {
        let mut mock = MockSerial::new(vec![
            MockAction::Data(b"1ALS".to_vec()),
            MockAction::Data(jtagulator_metadata_bytes()),
        ]);

        let ident = probe_serial_with_timeouts(
            &mut mock,
            "/dev/cu.usbserial-JT01",
            115_200,
            fast_timeouts(),
        )
        .expect("JTAGulator probe should succeed");

        assert_eq!(mock.written(), &[0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x04]);
        assert_eq!(&ident.id_code, b"1ALS");
        assert_eq!(ident.name, "JTAGulator");
        assert_eq!(ident.channels, 24);
        assert_eq!(ident.active_groups(), 3);
        assert_eq!(ident.sample_memory_bytes, Some(3072));
        assert_eq!(ident.max_samples, 1024);
        assert_eq!(ident.max_samplerate, 1_200_000);
        assert_eq!(ident.protocol_version, Some(2));

        let info = ident.to_device_info("/dev/cu.usbserial-JT01", 115_200);
        assert_eq!(info.id, "sump:/dev/cu.usbserial-JT01");
        assert_eq!(info.driver, "sump");
        assert_eq!(info.name, "JTAGulator");
        assert_eq!(info.channels, 24);
        assert_eq!(info.max_samples, Some(1024));
        assert_eq!(info.port_name.as_deref(), Some("/dev/cu.usbserial-JT01"));
        assert_eq!(info.baud_rate, Some(115_200));
        assert_eq!(
            info.note.as_deref(),
            Some("OLS / SUMP on /dev/cu.usbserial-JT01 (115200 baud · 1,024 samples)")
        );
        assert!(info.samplerates.contains(&1_200_000));
        assert!(info.samplerates.contains(&1_000_000));
        assert_eq!(*info.samplerates.last().unwrap(), 1_200_000);
        assert_eq!(info.default_samplerate, 1_000_000);
        assert!(!info.needs_winusb_driver);

        // Verify camelCase JSON serialization
        let json = serde_json::to_value(&info).unwrap();
        assert_eq!(json["maxSamples"], 1024);
        assert_eq!(json["portName"], "/dev/cu.usbserial-JT01");
        assert_eq!(json["baudRate"], 115_200);
    }

    #[test]
    fn probes_ols_1slo_and_all_tlv_classes_with_fragmented_reads() {
        let mut meta = Vec::new();
        meta.extend_from_slice(&[0x01]);
        meta.extend_from_slice(b"OpenBench Logic Sniffer\0");
        meta.extend_from_slice(&[0x02]);
        meta.extend_from_slice(b"FPGA v3.07\0");
        meta.extend_from_slice(&[0x03]);
        meta.extend_from_slice(b"PIC v3.0\0");
        meta.extend_from_slice(&[0x20]);
        meta.extend_from_slice(&32u32.to_be_bytes());
        meta.extend_from_slice(&[0x21]);
        meta.extend_from_slice(&24_576u32.to_be_bytes());
        meta.extend_from_slice(&[0x22]);
        meta.extend_from_slice(&12_288u32.to_be_bytes());
        meta.extend_from_slice(&[0x23]);
        meta.extend_from_slice(&200_000_000u32.to_be_bytes());
        meta.extend_from_slice(&[0x24]);
        meta.extend_from_slice(&2u32.to_be_bytes());
        meta.push(0x00);

        // Deliver ID and metadata in fragmented chunks.
        let mut actions = vec![
            MockAction::Data(b"1S".to_vec()),
            MockAction::Data(b"LO".to_vec()),
        ];
        for chunk in meta.chunks(5) {
            actions.push(MockAction::Data(chunk.to_vec()));
        }

        let mut mock = MockSerial::new(actions);
        let ident = probe_serial_with_timeouts(&mut mock, "COM5", 115_200, fast_timeouts()).unwrap();

        assert_eq!(&ident.id_code, b"1SLO");
        assert_eq!(ident.name, "OpenBench Logic Sniffer");
        assert_eq!(ident.fpga_version.as_deref(), Some("FPGA v3.07"));
        assert_eq!(ident.ancillary_version.as_deref(), Some("PIC v3.0"));
        assert_eq!(ident.channels, 32);
        assert_eq!(ident.max_samples, 6144); // 24576 / 4
        assert_eq!(ident.dynamic_memory_bytes, Some(12_288));
        assert_eq!(ident.max_samplerate, 200_000_000);
        assert_eq!(ident.effective_max_samplerate(), 100_000_000);
        assert_eq!(ident.protocol_version, Some(2));

        let info = ident.to_device_info("COM5", 115_200);
        assert_eq!(*info.samplerates.last().unwrap(), 100_000_000);
        assert_eq!(info.default_samplerate, 10_000_000);
    }

    #[test]
    fn probe_falls_back_to_generic_sump_when_metadata_unsupported() {
        let mut mock = MockSerial::new(vec![
            MockAction::Data(b"1ALS".to_vec()),
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
        ]);

        let ident = probe_serial_with_timeouts(&mut mock, "/dev/ttyUSB0", 115_200, fast_timeouts()).unwrap();
        assert_eq!(ident.name, "SUMP Logic Analyzer");
        assert_eq!(ident.channels, 32);
        assert_eq!(ident.max_samplerate, 100_000_000);
        assert_eq!(ident.max_samples, 4096);
    }

    #[test]
    fn probe_rejects_invalid_id_and_timeout_with_actionable_errors() {
        let mut bad_id = MockSerial::new(vec![MockAction::Data(b"JTAG".to_vec())]);
        let err = probe_serial_with_timeouts(&mut bad_id, "/dev/cu.usbserial-1", 115_200, fast_timeouts())
            .unwrap_err();
        assert!(err.contains("JTAG"));
        assert!(err.contains("SUMP mode"));
        assert!(err.contains("baud rate"));

        let mut silent = MockSerial::new(vec![
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
        ]);
        let err2 = probe_serial_with_timeouts(&mut silent, "/dev/cu.usbserial-1", 115_200, fast_timeouts())
            .unwrap_err();
        assert!(err2.contains("No OLS/SUMP response"));
        assert!(err2.contains("/dev/cu.usbserial-1"));
        assert!(err2.contains("115200"));
    }

    #[test]
    fn flags_divider_and_target_samples_math() {
        // Channel group disable flags
        assert_eq!(channel_group_disable_flags(5), 0x38);
        assert_eq!(channel_group_disable_flags(8), 0x38);
        assert_eq!(channel_group_disable_flags(16), 0x30);
        assert_eq!(channel_group_disable_flags(24), 0x20);
        assert_eq!(channel_group_disable_flags(32), 0x00);

        // OLS 100 MHz base clock divider
        assert_eq!(compute_divider(100_000_000), 0);
        assert_eq!(compute_divider(50_000_000), 1);
        assert_eq!(compute_divider(1_000_000), 99);
        assert_eq!(compute_divider(1_200_000), 82);
        assert_eq!(compute_divider(1), MAX_DIVIDER);

        // Target sample clamping & multiple-of-4 rounding
        assert_eq!(compute_target_samples(0, 1024), 1024);
        assert_eq!(compute_target_samples(5000, 1024), 1024);
        assert_eq!(compute_target_samples(512, 1024), 512);
        assert_eq!(compute_target_samples(10, 1024), 8);
        assert_eq!(compute_target_samples(1, 1024), 4);
    }

    #[test]
    fn capture_24ch_sends_exact_sump_sequence_reverses_and_packs_3_to_4_bytes() {
        let ident = SumpIdentity {
            id_code: *b"1ALS",
            name: "JTAGulator".into(),
            fpga_version: None,
            ancillary_version: None,
            channels: 24,
            sample_memory_bytes: Some(3072),
            dynamic_memory_bytes: None,
            max_samples: 1024,
            max_samplerate: 1_200_000,
            protocol_version: Some(2),
        };

        // Hardware transmits 8 samples newest-first (sample 7 down to sample 0),
        // 3 bytes per sample (group 0, group 1, group 2).
        let mut wire_samples = Vec::new();
        for idx in (0u8..8).rev() {
            wire_samples.push(idx);           // D0..D7
            wire_samples.push(0x10 + idx);    // D8..D15
            wire_samples.push(0xA0 + idx);    // D16..D23
        }

        let mut mock = MockSerial::new(vec![MockAction::Data(wire_samples)]);
        let mut driver = SumpDriver::new("/dev/cu.usbserial-JT01".into(), 115_200, ident);
        driver.set_sample_limit(8);

        let mut captured = Vec::new();
        let stop = AtomicBool::new(false);
        let mut sink = |chunk: &[u8]| {
            captured.extend_from_slice(chunk);
            true
        };
        let messages = Mutex::new(Vec::new());
        driver
            .acquire_with_io(
                &mut mock,
                1_000_000,
                &mut sink,
                &stop,
                &|m| messages.lock().push(m.to_string()),
                fast_timeouts(),
            )
            .expect("capture should succeed");

        // Verify exact wire command bytes:
        // 5x 0x00 reset
        // 0x80 divider = 99 (0x63, 0x00, 0x00, 0x00)
        // 0x82 flags0 = 0x20 (disable group 3 for 24ch)
        // 0x81 rc = 8/4 - 1 = 1, dc = 1 -> [0x01, 0x00, 0x01, 0x00]
        // 0xC0 mask=0, 0xC1 val=0, 0xC2 config=[0,0,0,0x08]
        // 0x01 run
        let expected_tx: Vec<u8> = vec![
            0x00, 0x00, 0x00, 0x00, 0x00,
            0x80, 99, 0x00, 0x00, 0x00,
            0x82, 0x20, 0x00, 0x00, 0x00,
            0x81, 0x01, 0x00, 0x01, 0x00,
            0xC0, 0x00, 0x00, 0x00, 0x00,
            0xC1, 0x00, 0x00, 0x00, 0x00,
            0xC2, 0x00, 0x00, 0x00, 0x08,
            0x01,
        ];
        assert_eq!(mock.written(), expected_tx.as_slice());

        // 8 samples packed at unitsize = 4 (32 bytes), reversed so oldest (idx 0) is first!
        assert_eq!(captured.len(), 8 * 4);
        for idx in 0usize..8 {
            let v = read_sample(&captured, 4, idx);
            let expected = (idx as u64)
                | (((0x10 + idx) as u64) << 8)
                | (((0xA0 + idx) as u64) << 16);
            assert_eq!(v, expected, "sample {idx} mismatch");
        }
        assert!(!messages.lock().is_empty());
    }

    #[test]
    fn capture_cancel_sends_five_zero_resets_and_never_ctrl_x() {
        let ident = SumpIdentity::generic_fallback(*b"1ALS");
        let mut mock = MockSerial::new(vec![MockAction::Timeout, MockAction::Timeout]);
        let mut driver = SumpDriver::new("/dev/ttyUSB0".into(), 115_200, ident);
        driver.set_sample_limit(16);

        let stop = AtomicBool::new(false);
        let mut sink = |_chunk: &[u8]| true;

        // Flip stop flag right before read loop via progress callback!
        let res = driver.acquire_with_io(
            &mut mock,
            1_000_000,
            &mut sink,
            &stop,
            &|_| stop.store(true, Ordering::Relaxed),
            fast_timeouts(),
        );
        assert!(res.is_ok());

        let written = mock.written();
        assert!(written.ends_with(&[0x00, 0x00, 0x00, 0x00, 0x00]));
        assert!(!written.contains(&0x18), "must NEVER send Ctrl-X (0x18) to SUMP device");
    }

    #[test]
    fn capture_reports_disconnect_and_timeout_errors_cleanly() {
        let ident = SumpIdentity::generic_fallback(*b"1ALS");

        let mut disc_mock = MockSerial::new(vec![MockAction::Error(
            io::ErrorKind::BrokenPipe,
            "device unplugged",
        )]);
        let mut driver = SumpDriver::new("/dev/ttyUSB0".into(), 115_200, ident.clone());
        driver.set_sample_limit(8);
        let stop = AtomicBool::new(false);
        let err = driver
            .acquire_with_io(&mut disc_mock, 1_000_000, &mut |_| true, &stop, &|_| {}, fast_timeouts())
            .unwrap_err();
        assert!(err.contains("disconnected"));

        let mut timeout_mock = MockSerial::new(vec![
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
        ]);
        let err2 = driver
            .acquire_with_io(&mut timeout_mock, 1_000_000, &mut |_| true, &stop, &|_| {}, fast_timeouts())
            .unwrap_err();
        assert!(err2.contains("timeout"));
    }

    #[test]
    fn format_serial_ports_filters_macos_tty_duplicates_and_sorts_usb_first() {
        let ports = vec![
            SerialPortInfo {
                port_name: "/dev/cu.Bluetooth-Incoming-Port".into(),
                port_type: SerialPortType::BluetoothPort,
            },
            SerialPortInfo {
                port_name: "/dev/tty.usbserial-DN004B5A".into(),
                port_type: SerialPortType::UsbPort(UsbPortInfo {
                    vid: 0x0403,
                    pid: 0x6001,
                    serial_number: Some("DN004B5A".into()),
                    manufacturer: Some("FTDI".into()),
                    product: Some("FT232R USB UART".into()),
                }),
            },
            SerialPortInfo {
                port_name: "/dev/cu.usbserial-DN004B5A".into(),
                port_type: SerialPortType::UsbPort(UsbPortInfo {
                    vid: 0x0403,
                    pid: 0x6001,
                    serial_number: Some("DN004B5A".into()),
                    manufacturer: Some("FTDI".into()),
                    product: Some("FT232R USB UART".into()),
                }),
            },
        ];

        let entries = format_serial_ports(ports, true);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].port_name, "/dev/cu.usbserial-DN004B5A");
        assert_eq!(entries[0].vid, Some(0x0403));
        assert_eq!(entries[0].pid, Some(0x6001));
        assert_eq!(entries[0].manufacturer.as_deref(), Some("FTDI"));
        assert_eq!(entries[0].product.as_deref(), Some("FT232R USB UART"));
        assert_eq!(entries[0].serial_number.as_deref(), Some("DN004B5A"));
        assert!(entries[0].label.contains("FTDI FT232R USB UART"));
        assert!(entries[0].label.contains("0403:6001"));
        assert_eq!(entries[1].port_name, "/dev/cu.Bluetooth-Incoming-Port");
    }

    #[test]
    fn parse_device_spec_handles_unix_windows_and_baud_variants() {
        assert_eq!(
            parse_device_spec("sump:/dev/cu.usbserial-JT01").unwrap(),
            ("/dev/cu.usbserial-JT01".into(), None)
        );
        assert_eq!(
            parse_device_spec("sump:/dev/cu.usbserial-JT01@115200").unwrap(),
            ("/dev/cu.usbserial-JT01".into(), Some(115_200))
        );
        assert_eq!(
            parse_device_spec("sump:COM5@230400").unwrap(),
            ("COM5".into(), Some(230_400))
        );
        assert!(parse_device_spec("sump:").is_err());
        assert!(parse_device_spec("sump:@115200").is_err());
        assert!(parse_device_spec("sump:/dev/ttyUSB0@0").is_err());
        assert!(parse_device_spec("sump:/dev/ttyUSB0@fast").is_err());
        assert!(parse_device_spec("fx2:1234").is_err());
    }

    #[test]
    fn registry_connect_disconnect_and_active_port_guard() {
        let port = "/dev/cu.usbserial-unit-test-reg";
        let id = format!("{ID_PREFIX}{port}");
        let ident = SumpIdentity::generic_fallback(*b"1ALS");

        // Insert directly into registry to test list_connected and disconnect without hardware.
        registry().lock().connected.insert(
            id.clone(),
            RegisteredSump {
                port_name: port.to_string(),
                baud_rate: 115_200,
                identity: ident,
            },
        );
        assert!(list_connected().iter().any(|d| d.id == id));

        // Guard prevents concurrent connect_serial_device on the active port.
        {
            let _guard = ActivePortGuard::enter(port);
            assert!(is_port_active(port));
            let err = connect_serial_device(port, 115_200).unwrap_err();
            assert!(err.contains("currently capturing"));
        }
        assert!(!is_port_active(port));

        assert!(disconnect_serial_device(&id));
        assert!(!disconnect_serial_device(&id));
        assert!(!list_connected().iter().any(|d| d.id == id));
    }

    #[test]
    fn reverse_and_pack_handles_5ch_8ch_16ch_24ch_and_32ch() {
        // 5ch Bus Pirate: 1 byte/sample, upper 3 bits masked off
        let p5 = reverse_and_pack_samples(&[0xFF, 0xA5, 0x01, 0x10], 5);
        assert_eq!(p5, vec![0x10, 0x01, 0x05, 0x1F]);

        // 16ch: 2 bytes/sample -> unitsize 2
        let p16 = reverse_and_pack_samples(&[0x22, 0x33, 0x00, 0x11], 16);
        assert_eq!(p16, vec![0x00, 0x11, 0x22, 0x33]);

        // 32ch: 4 bytes/sample -> unitsize 4
        let p32 = reverse_and_pack_samples(&[0x04, 0x05, 0x06, 0x07, 0x00, 0x01, 0x02, 0x03], 32);
        assert_eq!(p32, vec![0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07]);
    }

    #[test]
    fn capture_rejects_invalid_samplerates_and_defaults_to_max_samples_when_limit_zero() {
        let ident = SumpIdentity {
            id_code: *b"1ALS",
            name: "MiniSUMP".into(),
            fpga_version: None,
            ancillary_version: None,
            channels: 8,
            sample_memory_bytes: Some(8),
            dynamic_memory_bytes: None,
            max_samples: 8,
            max_samplerate: 1_200_000,
            protocol_version: Some(2),
        };
        let stop = AtomicBool::new(false);

        let mut mock_err = MockSerial::new(vec![]);
        let mut driver = SumpDriver::new("/dev/cu.usbserial-mini".into(), 115_200, ident.clone());
        assert!(driver
            .acquire_with_io(&mut mock_err, 0, &mut |_| true, &stop, &|_| {}, fast_timeouts())
            .is_err());
        assert!(driver
            .acquire_with_io(&mut mock_err, 2_000_000, &mut |_| true, &stop, &|_| {}, fast_timeouts())
            .is_err());
        assert!(mock_err.written().is_empty(), "invalid samplerate must not transmit commands");

        // sample_limit = 0 captures full max_samples (8 samples = 8 bytes on 8ch)
        let mut mock_ok = MockSerial::new(vec![MockAction::Data(vec![7, 6, 5, 4, 3, 2, 1, 0])]);
        let mut captured = Vec::new();
        driver
            .acquire_with_io(
                &mut mock_ok,
                1_200_000,
                &mut |b| {
                    captured.extend_from_slice(b);
                    true
                },
                &stop,
                &|_| {},
                fast_timeouts(),
            )
            .expect("full max_samples capture should succeed");
        assert_eq!(captured, vec![0, 1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn non_sump_device_info_omits_optional_serial_fields_in_json() {
        let demo_json = serde_json::to_value(crate::devices::demo::info()).unwrap();
        let obj = demo_json.as_object().unwrap();
        assert!(!obj.contains_key("maxSamples"));
        assert!(!obj.contains_key("portName"));
        assert!(!obj.contains_key("baudRate"));
    }
}
