//! Clean-room MIT native serial driver for OLS / SUMP-compatible logic analyzers
//! (e.g. JTAGulator `PropSUMP.spin`, OpenBench Logic Sniffer, Bus Pirate SUMP,
//! and generic SUMP FPGA/MCU implementations).
//!
//! Safety invariants:
//! - NEVER blind-probes arbitrary unpaired serial ports (FTDI, CP210x, CH340,
//!   etc.) during background `devices::list()` refreshes. Automatic probing in
//!   [`scan`] is strictly limited to:
//!   1. Dedicated OpenBench Logic Sniffer USB hardware (`04d8:fc92`), and
//!   2. USB serial ports whose `(vid, pid, serial_number)` matches a device the
//!      user explicitly paired via [`set_paired_serial_devices`].
//! - NEVER toggles/pulses DTR or RTS when opening or closing a serial port:
//!   uses `preserve_dtr_on_open()`, skips explicit DTR/RTS writes, and on Unix
//!   explicitly clears `HUPCL` via `tcgetattr`/`tcsetattr` (`c_cflag &= !HUPCL`)
//!   matching `libserialport`, because FTDI + Parallax Propeller boards such as
//!   JTAGulator wire `DTR#` through a coupling capacitor into `#RES` and drop-on-close
//!   (`HUPCL`) otherwise hard-resets the board for ~2.6 s on every `close()`.
//! - NEVER sends `0x18` (Ctrl-X) on cancellation (which exits JTAGulator's SUMP
//!   mode back to its interactive menu); always cancels with 5× `0x00` reset.

use super::pico::{is_disconnect_error, is_timeout_error, skip_platform_duplicate_port, RealSerialPort, SerialIo};
use super::trace;
use super::{DeviceInfo, Driver};
use crate::capture::{all_channels_mask, unitsize_for_channels};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPortInfo, SerialPortType, StopBits, UsbPortInfo};
use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const DRIVER_NAME: &str = "sump";
pub const ID_PREFIX: &str = "sump:";
pub const DEFAULT_BAUD_RATE: u32 = 115_200;

/// Dedicated OpenBench Logic Sniffer USB VID:PID (Microchip / Dangerous Prototypes).
pub const VID_OLS: u16 = 0x04d8;
pub const PID_OLS: u16 = 0xfc92;

/// Baud rate order probed when `baud_rate == 0` (Auto).
pub const AUTO_BAUD_RATES: &[u32] = &[115_200, 921_600];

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
    /// Total budget to poll `CMD_ID` readiness at the start of capture.
    pub ready_timeout: Duration,
    /// Per-attempt `CMD_ID` read window during readiness polling.
    pub ready_attempt_timeout: Duration,
    /// Delay between unsuccessful readiness attempts.
    pub ready_retry_delay: Duration,
    /// Number of `5×0x00` + `0x02` attempts during `probe_serial_with_timeouts`.
    pub probe_attempts: usize,
    /// Delay between unsuccessful probe attempts.
    pub probe_retry_delay: Duration,
}

impl Default for SumpTimeouts {
    fn default() -> Self {
        Self {
            read_slice: Duration::from_millis(50),
            reset_settle: Duration::from_millis(20),
            id_timeout: Duration::from_millis(450),
            metadata_timeout: Duration::from_millis(400),
            capture_grace: Duration::from_secs(5),
            data_stall: Duration::from_secs(5),
            ready_timeout: Duration::from_millis(3_500),
            ready_attempt_timeout: Duration::from_millis(150),
            ready_retry_delay: Duration::from_millis(50),
            probe_attempts: 3,
            probe_retry_delay: Duration::from_millis(50),
        }
    }
}

/// Host serial port metadata returned by [`list_serial_ports`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SerialPortEntry {
    pub port_name: String,
    pub label: String,
    pub is_usb: bool,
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

/// User-paired USB serial analyzer persisted by the UI and matched across port
/// renames by `(vid, pid, serial_number)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedSerialDevice {
    pub vid: u16,
    pub pid: u16,
    pub serial_number: String,
    /// `0` = Auto (`115200` -> `921600`), or explicit baud rate (e.g. `115200`).
    #[serde(default)]
    pub baud_rate: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Reason a physically present paired USB serial device did not auto-connect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairedSerialIssueReason {
    Busy,
    NoSumpResponse,
    OpenFailed,
}

/// Actionable diagnostic surfaced when a paired USB serial port is plugged in
/// but cannot currently be opened or does not respond to SUMP.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedSerialIssue {
    pub vid: u16,
    pub pid: u16,
    pub serial_number: String,
    pub port_name: String,
    pub baud_rate: u32,
    pub name: String,
    pub reason: PairedSerialIssueReason,
    pub message: String,
}

/// Optional USB identity metadata attached to a connected SUMP serial port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UsbMeta {
    pub vid: u16,
    pub pid: u16,
    pub serial_number: Option<String>,
}

impl UsbMeta {
    fn from_usb(usb: &UsbPortInfo) -> Self {
        Self {
            vid: usb.vid,
            pid: usb.pid,
            serial_number: clean_opt_str(usb.serial_number.clone()),
        }
    }

    fn identity_key(&self) -> Option<UsbIdentityKey> {
        self.serial_number
            .as_deref()
            .and_then(|sn| UsbIdentityKey::new(self.vid, self.pid, sn))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct UsbIdentityKey {
    vid: u16,
    pid: u16,
    /// Uppercased trimmed USB serial number for cross-platform matching.
    serial_norm: String,
}

impl UsbIdentityKey {
    fn new(vid: u16, pid: u16, serial_number: &str) -> Option<Self> {
        let trimmed = serial_number.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(Self {
            vid,
            pid,
            serial_norm: trimmed.to_ascii_uppercase(),
        })
    }
}

/// True for dedicated OpenBench Logic Sniffer USB hardware (`04d8:fc92`).
pub fn is_dedicated_ols_usb(vid: u16, pid: u16) -> bool {
    vid == VID_OLS && pid == PID_OLS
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
        self.to_device_info_with_meta(port_name, baud_rate, None, false)
    }

    pub(crate) fn to_device_info_with_meta(
        &self,
        port_name: &str,
        baud_rate: u32,
        usb: Option<&UsbMeta>,
        paired: bool,
    ) -> DeviceInfo {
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
            vid: usb.map(|u| u.vid),
            pid: usb.map(|u| u.pid),
            serial_number: usb.and_then(|u| u.serial_number.clone()),
            paired: paired.then_some(true),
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

/// Parse a `sump:<port>[@<baud|auto>]` device specifier into `(port_name, Option<baud_rate>)`.
/// `@auto` parses to `Some(0)` (auto-baud `115200 -> 921600`).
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
        if baud_str.eq_ignore_ascii_case("auto") {
            return Ok((port.to_string(), Some(0)));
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
/// Never opens or probes any port; filters Bluetooth, macOS `/dev/tty.*` and
/// debug/Bluetooth system ports, and bare unknown legacy `/dev/ttyS*` on Linux.
pub fn list_serial_ports() -> Vec<SerialPortEntry> {
    let ports = match serialport::available_ports() {
        Ok(p) => p,
        Err(_) => return Vec::new(),
    };
    format_serial_ports(ports, cfg!(target_os = "macos"), cfg!(target_os = "linux"))
}

fn clean_opt_str(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn is_legacy_linux_ttys(port_name: &str) -> bool {
    port_name
        .strip_prefix("/dev/ttyS")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn is_macos_system_port(port_name: &str) -> bool {
    if port_name.starts_with("/dev/tty.") {
        return true;
    }
    let lower = port_name.to_ascii_lowercase();
    lower.starts_with("/dev/cu.bluetooth-")
        || lower == "/dev/cu.bluetooth-incoming-port"
        || lower == "/dev/cu.debug-console"
        || lower == "/dev/cu.wlan-debug"
}

fn should_skip_listed_port(p: &SerialPortInfo, filter_macos: bool, filter_linux_ttys: bool) -> bool {
    if matches!(p.port_type, SerialPortType::BluetoothPort) {
        return true;
    }
    if filter_macos && is_macos_system_port(&p.port_name) {
        return true;
    }
    if !filter_macos && skip_platform_duplicate_port(&p.port_name) {
        return true;
    }
    if filter_linux_ttys && matches!(p.port_type, SerialPortType::Unknown) && is_legacy_linux_ttys(&p.port_name) {
        return true;
    }
    false
}

fn usb_display_desc(usb: &UsbPortInfo) -> String {
    let manufacturer = clean_opt_str(usb.manufacturer.clone());
    let product = clean_opt_str(usb.product.clone());
    match (&manufacturer, &product) {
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
    }
}

/// Pure formatting & filtering helper for serial port enumeration (unit-testable
/// on all platforms, including macOS system/Bluetooth and Linux `/dev/ttyS*` rules).
pub(crate) fn format_serial_ports(
    ports: Vec<SerialPortInfo>,
    filter_macos: bool,
    filter_linux_ttys: bool,
) -> Vec<SerialPortEntry> {
    let mut entries: Vec<(u8, SerialPortEntry)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for p in ports {
        if should_skip_listed_port(&p, filter_macos, filter_linux_ttys) {
            continue;
        }
        if !seen.insert(p.port_name.clone()) {
            continue;
        }

        let (sort_bucket, entry) = match p.port_type {
            SerialPortType::UsbPort(usb) => {
                let desc = usb_display_desc(&usb);
                let manufacturer = clean_opt_str(usb.manufacturer);
                let product = clean_opt_str(usb.product);
                let serial_number = clean_opt_str(usb.serial_number);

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
                        is_usb: true,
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
                    is_usb: false,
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
                    is_usb: false,
                    vid: None,
                    pid: None,
                    manufacturer: None,
                    product: None,
                    serial_number: None,
                },
            ),
            SerialPortType::BluetoothPort => unreachable!("filtered above"),
        };
        entries.push((sort_bucket, entry));
    }

    entries.sort_by(|(ba, a), (bb, b)| ba.cmp(bb).then_with(|| a.port_name.cmp(&b.port_name)));
    entries.into_iter().map(|(_, e)| e).collect()
}

// ---- Registry, Auto-Detection, Pairing & ActivePortGuard ----

#[derive(Clone, Debug, PartialEq, Eq)]
struct PortFingerprint {
    port_name: String,
    vid: u16,
    pid: u16,
    serial_number: Option<String>,
    requested_baud: u32,
}

#[derive(Clone, Debug)]
struct RegisteredSump {
    port_name: String,
    baud_rate: u32,
    identity: SumpIdentity,
    usb: Option<UsbMeta>,
    manual: bool,
}

#[derive(Clone, Debug)]
enum CachedProbeOutcome {
    Connected {
        baud_rate: u32,
        identity: SumpIdentity,
    },
    Failed {
        reason: PairedSerialIssueReason,
        detail: String,
    },
}

#[derive(Clone, Debug)]
struct CachedAutoPort {
    fingerprint: PortFingerprint,
    outcome: CachedProbeOutcome,
}

#[derive(Default)]
struct SumpRegistry {
    active_ports: HashSet<String>,
    paired: HashMap<UsbIdentityKey, PairedSerialDevice>,
    connected: HashMap<String, RegisteredSump>,
    auto_cache: HashMap<String, CachedAutoPort>,
    suppressed_ports: HashSet<String>,
    suppressed_usb: HashSet<UsbIdentityKey>,
    issues: HashMap<UsbIdentityKey, PairedSerialIssue>,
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

/// Return currently registered SUMP devices without touching OS ports.
pub fn list_connected() -> Vec<DeviceInfo> {
    let reg = registry().lock();
    let mut out: Vec<DeviceInfo> = reg
        .connected
        .values()
        .map(|entry| {
            let is_paired = entry
                .usb
                .as_ref()
                .and_then(UsbMeta::identity_key)
                .is_some_and(|k| reg.paired.contains_key(&k));
            entry
                .identity
                .to_device_info_with_meta(&entry.port_name, entry.baud_rate, entry.usb.as_ref(), is_paired)
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Update the remembered paired serial device list.
///
/// Removing (forgetting) a previously paired entry immediately clears it from
/// the paired list, probe cache, active connected list, disconnect suppression,
/// and issues. Adding or changing a paired entry clears stale negative cache
/// entries so the next `list_devices()` probes it promptly.
pub fn set_paired_serial_devices(entries: Vec<PairedSerialDevice>) {
    set_paired_with_registry(registry(), entries);
}

fn set_paired_with_registry(reg_lock: &Mutex<SumpRegistry>, entries: Vec<PairedSerialDevice>) {
    let mut next_paired: HashMap<UsbIdentityKey, PairedSerialDevice> = HashMap::new();
    for mut entry in entries {
        let trimmed_sn = entry.serial_number.trim().to_string();
        let Some(key) = UsbIdentityKey::new(entry.vid, entry.pid, &trimmed_sn) else {
            continue;
        };
        entry.serial_number = trimmed_sn;
        entry.name = clean_opt_str(entry.name);
        next_paired.insert(key, entry);
    }

    let mut reg = reg_lock.lock();
    let old_keys: HashSet<UsbIdentityKey> = reg.paired.keys().cloned().collect();
    let new_keys: HashSet<UsbIdentityKey> = next_paired.keys().cloned().collect();

    // Forgotten keys: purge from connected, auto_cache, suppression, and issues.
    for forgotten in old_keys.difference(&new_keys) {
        reg.issues.remove(forgotten);
        reg.suppressed_usb.remove(forgotten);

        let matching_ids: Vec<(String, String)> = reg
            .connected
            .iter()
            .filter_map(|(id, item)| {
                let key = item.usb.as_ref().and_then(UsbMeta::identity_key)?;
                (key == *forgotten).then(|| (id.clone(), item.port_name.clone()))
            })
            .collect();
        for (id, port) in matching_ids {
            reg.connected.remove(&id);
            reg.auto_cache.remove(&port);
            reg.suppressed_ports.remove(&port);
        }

        reg.auto_cache.retain(|_, cached| {
            cached
                .fingerprint
                .serial_number
                .as_deref()
                .and_then(|sn| UsbIdentityKey::new(cached.fingerprint.vid, cached.fingerprint.pid, sn))
                .as_ref()
                != Some(forgotten)
        });
    }

    // Newly paired or baud-changed keys: allow immediate retry on next scan.
    for (key, next_entry) in &next_paired {
        let changed = match reg.paired.get(key) {
            None => true,
            Some(prev) => prev.baud_rate != next_entry.baud_rate,
        };
        if changed {
            reg.suppressed_usb.remove(key);
            reg.issues.remove(key);
            let mut ports_to_clear = Vec::new();
            for (port, cached) in &reg.auto_cache {
                let cached_key = cached
                    .fingerprint
                    .serial_number
                    .as_deref()
                    .and_then(|sn| UsbIdentityKey::new(cached.fingerprint.vid, cached.fingerprint.pid, sn));
                if cached_key.as_ref() == Some(key)
                    && matches!(cached.outcome, CachedProbeOutcome::Failed { .. })
                {
                    ports_to_clear.push(port.clone());
                }
            }
            for port in ports_to_clear {
                reg.auto_cache.remove(&port);
                reg.suppressed_ports.remove(&port);
            }
        }
    }

    reg.paired = next_paired;
}

/// Return actionable issues for paired USB serial devices that are currently
/// plugged in but failed to open or did not respond to SUMP.
pub fn list_paired_serial_issues() -> Vec<PairedSerialIssue> {
    list_paired_issues_with_registry(registry())
}

fn list_paired_issues_with_registry(reg_lock: &Mutex<SumpRegistry>) -> Vec<PairedSerialIssue> {
    let reg = reg_lock.lock();
    let mut out: Vec<PairedSerialIssue> = reg.issues.values().cloned().collect();
    out.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.port_name.cmp(&b.port_name))
    });
    out
}

/// Clear negative probe caches, issues, and disconnect suppressions so the next
/// [`scan`] (invoked by `rescan_devices()`) immediately retries paired & OLS ports.
/// Never touches ports currently guarded by [`ActivePortGuard`].
pub fn clear_retry_cache() {
    clear_retry_cache_with_registry(registry());
}

fn clear_retry_cache_with_registry(reg_lock: &Mutex<SumpRegistry>) {
    let mut reg = reg_lock.lock();
    let SumpRegistry {
        active_ports,
        auto_cache,
        suppressed_ports,
        suppressed_usb,
        issues,
        ..
    } = &mut *reg;
    auto_cache.retain(|port, cached| {
        active_ports.contains(port) || matches!(cached.outcome, CachedProbeOutcome::Connected { .. })
    });
    suppressed_ports.clear();
    suppressed_usb.clear();
    issues.clear();
}

/// Scan connected serial ports for:
/// 1. Dedicated OpenBench Logic Sniffer (`04d8:fc92`), and
/// 2. User-paired USB serial devices matched by `(vid, pid, serial_number)`,
/// combined with any manually connected SUMP devices.
///
/// Results are cached per `(port_name, vid, pid, serial_number, baud)` so regular
/// 3-second UI refreshes never re-probe idle ports or touch active captures.
/// Unpaired generic USB-serial adapters (FTDI, CP210x, CH340, etc.) are NEVER probed.
pub fn scan() -> Vec<DeviceInfo> {
    let ports = match serialport::available_ports() {
        Ok(p) => p,
        Err(_) => return list_connected(),
    };
    scan_with_registry(registry(), ports, probe_real_port_auto)
}

#[derive(Debug, Clone)]
pub(crate) enum ProbeFailure {
    Busy(String),
    OpenFailed(String),
    NoSumpResponse(String),
}

impl ProbeFailure {
    fn reason(&self) -> PairedSerialIssueReason {
        match self {
            ProbeFailure::Busy(_) => PairedSerialIssueReason::Busy,
            ProbeFailure::OpenFailed(_) => PairedSerialIssueReason::OpenFailed,
            ProbeFailure::NoSumpResponse(_) => PairedSerialIssueReason::NoSumpResponse,
        }
    }

    fn detail(&self) -> &str {
        match self {
            ProbeFailure::Busy(m) | ProbeFailure::OpenFailed(m) | ProbeFailure::NoSumpResponse(m) => m,
        }
    }
}

fn build_paired_issue(
    paired: &PairedSerialDevice,
    usb: &UsbPortInfo,
    port_name: &str,
    reason: PairedSerialIssueReason,
    detail: &str,
) -> PairedSerialIssue {
    let display_name = paired
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| {
            let desc = usb_display_desc(usb);
            if desc.is_empty() {
                format!("Serial device ({:04x}:{:04x})", usb.vid, usb.pid)
            } else {
                desc
            }
        });

    let message = match reason {
        PairedSerialIssueReason::Busy => format!(
            "{display_name} detected on {port_name}, but the port is busy — close other serial terminals (e.g. screen, minicom, PuTTY) and click Rescan."
        ),
        PairedSerialIssueReason::NoSumpResponse => format!(
            "{display_name} detected on {port_name} didn't respond to SUMP — switch to Logic Analyzer / SUMP mode or check the baud rate, then click Rescan."
        ),
        PairedSerialIssueReason::OpenFailed => format!(
            "{display_name} detected on {port_name}, but Edgewise couldn't open it ({detail}). Check permissions/connection and click Rescan."
        ),
    };

    PairedSerialIssue {
        vid: paired.vid,
        pid: paired.pid,
        serial_number: paired.serial_number.clone(),
        port_name: port_name.to_string(),
        baud_rate: paired.baud_rate,
        name: display_name,
        reason,
        message,
    }
}

struct AutoProbeTarget {
    port_name: String,
    usb_info: UsbPortInfo,
    usb_meta: UsbMeta,
    fingerprint: PortFingerprint,
    paired_match: Option<(UsbIdentityKey, PairedSerialDevice)>,
}

fn scan_with_registry<F>(
    reg_lock: &Mutex<SumpRegistry>,
    ports: Vec<SerialPortInfo>,
    mut probe_fn: F,
) -> Vec<DeviceInfo>
where
    F: FnMut(&str, u32) -> Result<(u32, SumpIdentity), ProbeFailure>,
{
    let mut present_ports: HashSet<String> = HashSet::new();
    let mut present_usb_keys: HashSet<UsbIdentityKey> = HashSet::new();
    let mut usb_ports: Vec<(String, UsbPortInfo, UsbMeta)> = Vec::new();

    for p in ports {
        if skip_platform_duplicate_port(&p.port_name) {
            continue;
        }
        present_ports.insert(p.port_name.clone());
        if let SerialPortType::UsbPort(usb) = p.port_type {
            let meta = UsbMeta::from_usb(&usb);
            if let Some(k) = meta.identity_key() {
                present_usb_keys.insert(k);
            }
            usb_ports.push((p.port_name, usb, meta));
        }
    }

    let mut to_probe: Vec<AutoProbeTarget> = Vec::new();

    {
        let mut reg = reg_lock.lock();
        let SumpRegistry {
            active_ports,
            paired,
            connected,
            auto_cache,
            suppressed_ports,
            suppressed_usb,
            issues,
        } = &mut *reg;

        // Evict unplugged ports from cache, suppression, issues, and USB/auto connected entries.
        auto_cache.retain(|port, _| present_ports.contains(port) || active_ports.contains(port));
        suppressed_ports.retain(|port| present_ports.contains(port));
        suppressed_usb.retain(|key| present_usb_keys.contains(key));
        issues.retain(|key, _| present_usb_keys.contains(key) && paired.contains_key(key));

        connected.retain(|_, entry| {
            if active_ports.contains(&entry.port_name) {
                return true;
            }
            if present_ports.contains(&entry.port_name) {
                return true;
            }
            // Keep manual non-USB entries (e.g. custom symlinks/tests not in available_ports)
            // until explicitly disconnected; evict unplugged USB or auto-detected ports.
            entry.manual && entry.usb.is_none()
        });

        for (port_name, usb_info, usb_meta) in usb_ports {
            let usb_key = usb_meta.identity_key();
            let paired_match = usb_key
                .as_ref()
                .and_then(|k| paired.get(k).map(|p| (k.clone(), p.clone())));
            let is_ols = is_dedicated_ols_usb(usb_info.vid, usb_info.pid);

            // NEVER blind-probe unpaired generic USB-serial ports.
            if !is_ols && paired_match.is_none() {
                continue;
            }

            // Respect user-requested Disconnect until replug, connect, or rescan.
            if suppressed_ports.contains(&port_name)
                || usb_key.as_ref().is_some_and(|k| suppressed_usb.contains(k))
            {
                if let Some((k, _)) = &paired_match {
                    issues.remove(k);
                }
                continue;
            }

            // Never probe a port currently capturing.
            if active_ports.contains(&port_name) {
                continue;
            }

            let requested_baud = paired_match.as_ref().map(|(_, p)| p.baud_rate).unwrap_or(0);
            let fp = PortFingerprint {
                port_name: port_name.clone(),
                vid: usb_info.vid,
                pid: usb_info.pid,
                serial_number: usb_meta.serial_number.clone(),
                requested_baud,
            };

            // Already connected on this port (e.g. just connected manually then paired): no re-probe needed.
            let id = format!("{ID_PREFIX}{port_name}");
            if let Some(existing) = connected.get(&id) {
                if requested_baud == 0 || existing.baud_rate == requested_baud {
                    if let Some((k, _)) = &paired_match {
                        issues.remove(k);
                    }
                    continue;
                }
            }

            // Reuse cached probe result when port identity + requested baud are unchanged.
            if let Some(cached) = auto_cache.get(&port_name) {
                if cached.fingerprint == fp {
                    match &cached.outcome {
                        CachedProbeOutcome::Connected { baud_rate, identity } => {
                            connected.insert(
                                id,
                                RegisteredSump {
                                    port_name: port_name.clone(),
                                    baud_rate: *baud_rate,
                                    identity: identity.clone(),
                                    usb: Some(usb_meta.clone()),
                                    manual: false,
                                },
                            );
                            if let Some((k, _)) = &paired_match {
                                issues.remove(k);
                            }
                        }
                        CachedProbeOutcome::Failed { reason, detail } => {
                            if let Some((k, p)) = &paired_match {
                                issues.insert(
                                    k.clone(),
                                    build_paired_issue(p, &usb_info, &port_name, *reason, detail),
                                );
                            }
                        }
                    }
                    continue;
                }
            }

            to_probe.push(AutoProbeTarget {
                port_name,
                usb_info,
                usb_meta,
                fingerprint: fp,
                paired_match,
            });
        }
    }

    // Probe uncached OLS / paired ports outside the registry lock.
    for target in to_probe {
        let probe_res = probe_fn(&target.port_name, target.fingerprint.requested_baud);
        let mut reg = reg_lock.lock();

        // Guard against race if port was disconnected, forgotten, or started capturing mid-probe.
        if reg.active_ports.contains(&target.port_name)
            || reg.suppressed_ports.contains(&target.port_name)
        {
            continue;
        }
        if let Some((k, _)) = &target.paired_match {
            if !reg.paired.contains_key(k) && !is_dedicated_ols_usb(target.usb_info.vid, target.usb_info.pid) {
                continue;
            }
            if reg.suppressed_usb.contains(k) {
                continue;
            }
        }

        match probe_res {
            Ok((matched_baud, identity)) => {
                let id = format!("{ID_PREFIX}{}", target.port_name);
                reg.auto_cache.insert(
                    target.port_name.clone(),
                    CachedAutoPort {
                        fingerprint: target.fingerprint,
                        outcome: CachedProbeOutcome::Connected {
                            baud_rate: matched_baud,
                            identity: identity.clone(),
                        },
                    },
                );
                reg.connected.insert(
                    id,
                    RegisteredSump {
                        port_name: target.port_name,
                        baud_rate: matched_baud,
                        identity,
                        usb: Some(target.usb_meta),
                        manual: false,
                    },
                );
                if let Some((k, _)) = target.paired_match {
                    reg.issues.remove(&k);
                }
            }
            Err(fail) => {
                let reason = fail.reason();
                let detail = fail.detail().to_string();
                reg.auto_cache.insert(
                    target.port_name.clone(),
                    CachedAutoPort {
                        fingerprint: target.fingerprint,
                        outcome: CachedProbeOutcome::Failed {
                            reason,
                            detail: detail.clone(),
                        },
                    },
                );
                if let Some((k, p)) = target.paired_match {
                    if reg.paired.contains_key(&k) {
                        reg.issues.insert(
                            k,
                            build_paired_issue(&p, &target.usb_info, &target.port_name, reason, &detail),
                        );
                    }
                }
            }
        }
    }

    let reg = reg_lock.lock();
    let mut results: Vec<DeviceInfo> = reg
        .connected
        .values()
        .map(|entry| {
            let is_paired = entry
                .usb
                .as_ref()
                .and_then(UsbMeta::identity_key)
                .is_some_and(|k| reg.paired.contains_key(&k));
            entry.identity.to_device_info_with_meta(
                &entry.port_name,
                entry.baud_rate,
                entry.usb.as_ref(),
                is_paired,
            )
        })
        .collect();
    results.sort_by(|a, b| a.id.cmp(&b.id));
    results
}

/// Classify a serial open failure into `Busy` vs `OpenFailed`.
pub(crate) fn classify_serial_open_error(
    io_kind: Option<io::ErrorKind>,
    message: &str,
    is_windows: bool,
) -> PairedSerialIssueReason {
    let low = message.to_ascii_lowercase();
    if matches!(io_kind, Some(io::ErrorKind::WouldBlock))
        || low.contains("resource busy")
        || low.contains("device or resource busy")
        || low.contains("busy")
        || low.contains("in use")
        || low.contains("already open")
        || low.contains("sharing violation")
        || low.contains("resource temporarily unavailable")
    {
        return PairedSerialIssueReason::Busy;
    }
    // On Windows, opening a COM port already held by another terminal returns
    // ERROR_ACCESS_DENIED (PermissionDenied / "Access is denied").
    if is_windows
        && (matches!(io_kind, Some(io::ErrorKind::PermissionDenied)) || low.contains("access is denied"))
    {
        return PairedSerialIssueReason::Busy;
    }
    PairedSerialIssueReason::OpenFailed
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HupclClearResult {
    pub c_cflag_before: u64,
    pub c_cflag_after: u64,
    pub hupcl_cleared: bool,
}

/// Clear `HUPCL` on a Unix TTY file descriptor so `close()` does NOT drop DTR.
///
/// Matches `libserialport/serialport.c` (`term.c_cflag &= ~HUPCL`): on FTDI +
/// Parallax Propeller boards such as JTAGulator, dropping DTR on `close()` couples
/// a positive pulse through `C2` into `Q1` -> `#RES` and hard-resets the board
/// for ~2.6 seconds.
#[cfg(unix)]
pub(crate) fn clear_hupcl_on_fd(fd: std::os::unix::io::RawFd) -> io::Result<HupclClearResult> {
    let mut termios = std::mem::MaybeUninit::<libc::termios>::zeroed();
    // SAFETY: `fd` is an open file descriptor owned by the caller and `termios` is writable.
    if unsafe { libc::tcgetattr(fd, termios.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `tcgetattr` succeeded and initialized `termios`.
    let mut termios = unsafe { termios.assume_init() };
    let c_cflag_before = termios.c_cflag as u64;
    termios.c_cflag &= !libc::HUPCL;
    // SAFETY: `fd` is valid and `termios` is initialized.
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &termios) } != 0 {
        return Err(io::Error::last_os_error());
    }

    let mut verify = std::mem::MaybeUninit::<libc::termios>::zeroed();
    // SAFETY: `fd` is valid and `verify` is writable.
    if unsafe { libc::tcgetattr(fd, verify.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `tcgetattr` succeeded and initialized `verify`.
    let verify = unsafe { verify.assume_init() };
    let c_cflag_after = verify.c_cflag as u64;
    let hupcl_cleared = (verify.c_cflag & libc::HUPCL) == 0;
    Ok(HupclClearResult {
        c_cflag_before,
        c_cflag_after,
        hupcl_cleared,
    })
}

/// Wrapper around an open SUMP serial port that records a `CLOSE` event
/// (with `held_ms` and `hupcl_cleared`) when dropped.
struct SumpSerialPort {
    inner: Option<RealSerialPort>,
    port_name: String,
    opened_at: Instant,
    hupcl_cleared: Option<bool>,
}

impl SerialIo for SumpSerialPort {
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.inner.as_mut().expect("SUMP port open").write_all(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.as_mut().expect("SUMP port open").flush()
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.as_mut().expect("SUMP port open").read(buf)
    }

    fn set_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        self.inner.as_mut().expect("SUMP port open").set_timeout(timeout)
    }

    fn clear_input(&mut self) -> io::Result<()> {
        self.inner.as_mut().expect("SUMP port open").clear_input()
    }
}

impl Drop for SumpSerialPort {
    fn drop(&mut self) {
        // Close the underlying OS handle before recording CLOSE so held_ms includes close().
        let _ = self.inner.take();
        let held_ms = self.opened_at.elapsed().as_millis() as u64;
        let hupcl = match self.hupcl_cleared {
            Some(v) => v.to_string(),
            None => "na".to_string(),
        };
        trace::record(
            DRIVER_NAME,
            "CLOSE",
            format!("port={} held_ms={} hupcl_cleared={}", self.port_name, held_ms, hupcl),
        );
    }
}

fn classify_and_trace_open_error(
    port_name: &str,
    baud_rate: u32,
    open_t0: Instant,
    e: serialport::Error,
) -> ProbeFailure {
    let io_kind = match e.kind() {
        serialport::ErrorKind::Io(k) => Some(k),
        _ => None,
    };
    let err_kind = match e.kind() {
        serialport::ErrorKind::NoDevice => "NoDevice".to_string(),
        serialport::ErrorKind::InvalidInput => "InvalidInput".to_string(),
        serialport::ErrorKind::Unknown => "Unknown".to_string(),
        serialport::ErrorKind::Io(k) => format!("{k:?}"),
    };
    let detail = e.to_string();
    let elapsed_ms = open_t0.elapsed().as_millis() as u64;
    trace::record(
        DRIVER_NAME,
        "OPEN",
        format!("port={port_name} baud={baud_rate} elapsed_ms={elapsed_ms} err_kind={err_kind} err={detail}"),
    );
    let full = format!("Failed to open serial port {port_name} at {baud_rate} baud: {detail}");
    match classify_serial_open_error(io_kind, &detail, cfg!(target_os = "windows")) {
        PairedSerialIssueReason::Busy => ProbeFailure::Busy(full),
        PairedSerialIssueReason::OpenFailed | PairedSerialIssueReason::NoSumpResponse => {
            ProbeFailure::OpenFailed(full)
        }
    }
}

/// Open a SUMP serial port cleanly without toggling/pulsing DTR or RTS,
/// and on Unix explicitly clear `HUPCL` so `close()` will not drop DTR.
fn open_sump_serial_classified(
    port_name: &str,
    baud_rate: u32,
    timeout: Duration,
) -> Result<SumpSerialPort, ProbeFailure> {
    let open_t0 = Instant::now();

    #[cfg(unix)]
    let (port, hupcl_cleared) = {
        use serialport::SerialPort;
        use std::os::unix::io::AsRawFd;

        let tty = serialport::new(port_name, baud_rate)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None)
            .preserve_dtr_on_open()
            .timeout(timeout)
            .open_native()
            .map_err(|e| classify_and_trace_open_error(port_name, baud_rate, open_t0, e))?;

        let hupcl_res = clear_hupcl_on_fd(tty.as_raw_fd());
        let elapsed_ms = open_t0.elapsed().as_millis() as u64;
        let cleared = match &hupcl_res {
            Ok(r) => {
                trace::record(
                    DRIVER_NAME,
                    "OPEN",
                    format!(
                        "port={port_name} baud={baud_rate} elapsed_ms={elapsed_ms} c_cflag=0x{:x}->0x{:x} hupcl_cleared={}",
                        r.c_cflag_before, r.c_cflag_after, r.hupcl_cleared
                    ),
                );
                r.hupcl_cleared
            }
            Err(e) => {
                trace::record(
                    DRIVER_NAME,
                    "OPEN",
                    format!(
                        "port={port_name} baud={baud_rate} elapsed_ms={elapsed_ms} hupcl_cleared=false hupcl_err={e}"
                    ),
                );
                false
            }
        };

        // Explicitly do NOT write DTR/RTS here: FTDI + Propeller boards (such as
        // JTAGulator) wire DTR to hardware reset and pulsing it exits SUMP mode.
        let _ = tty.clear(ClearBuffer::All);
        (Box::new(tty) as Box<dyn SerialPort>, Some(cleared))
    };

    #[cfg(not(unix))]
    let (port, hupcl_cleared) = {
        let port = serialport::new(port_name, baud_rate)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None)
            .preserve_dtr_on_open()
            .timeout(timeout)
            .open()
            .map_err(|e| classify_and_trace_open_error(port_name, baud_rate, open_t0, e))?;

        let elapsed_ms = open_t0.elapsed().as_millis() as u64;
        trace::record(
            DRIVER_NAME,
            "OPEN",
            format!("port={port_name} baud={baud_rate} elapsed_ms={elapsed_ms} hupcl_cleared=na"),
        );

        // Explicitly do NOT write DTR/RTS here: FTDI + Propeller boards (such as
        // JTAGulator) wire DTR to hardware reset and pulsing it exits SUMP mode.
        let _ = port.clear(ClearBuffer::All);
        (port, None)
    };

    Ok(SumpSerialPort {
        inner: Some(RealSerialPort::new(port)),
        port_name: port_name.to_string(),
        opened_at: Instant::now(),
        hupcl_cleared,
    })
}

fn open_sump_serial(port_name: &str, baud_rate: u32, timeout: Duration) -> Result<SumpSerialPort, String> {
    open_sump_serial_classified(port_name, baud_rate, timeout).map_err(|e| e.detail().to_string())
}

/// Probe `port_name` using `requested_baud` (`0` = Auto: `115200` -> `921600`).
/// Fails immediately if opening the serial port fails (e.g. busy/permission/missing).
pub(crate) fn probe_with_baud_strategy<O, P>(
    port_name: &str,
    requested_baud: u32,
    timeouts: SumpTimeouts,
    mut open_fn: O,
) -> Result<(u32, SumpIdentity), ProbeFailure>
where
    O: FnMut(&str, u32, Duration) -> Result<P, ProbeFailure>,
    P: SerialIo,
{
    let bauds: &[u32] = if requested_baud == 0 {
        AUTO_BAUD_RATES
    } else {
        std::slice::from_ref(&requested_baud)
    };

    let mut last_err = String::new();
    for &baud in bauds {
        let mut port = open_fn(port_name, baud, timeouts.read_slice)?;
        match probe_serial_with_timeouts(&mut port, port_name, baud, timeouts) {
            Ok(ident) => return Ok((baud, ident)),
            Err(msg) => {
                last_err = msg;
            }
        }
    }

    if requested_baud == 0 {
        Err(ProbeFailure::NoSumpResponse(format!(
            "No OLS/SUMP response on {port_name} at 115200 or 921600 baud. Make sure the device is in Logic Analyzer / SUMP mode."
        )))
    } else {
        Err(ProbeFailure::NoSumpResponse(last_err))
    }
}

fn probe_real_port_auto(port_name: &str, requested_baud: u32) -> Result<(u32, SumpIdentity), ProbeFailure> {
    probe_with_baud_strategy(
        port_name,
        requested_baud,
        SumpTimeouts::default(),
        open_sump_serial_classified,
    )
}

fn lookup_usb_meta(port_name: &str) -> Option<UsbMeta> {
    let ports = serialport::available_ports().ok()?;
    ports.into_iter().find_map(|p| {
        if p.port_name == port_name {
            if let SerialPortType::UsbPort(usb) = p.port_type {
                return Some(UsbMeta::from_usb(&usb));
            }
        }
        None
    })
}

/// Explicitly probe `port_name` at `baud_rate` (`0` = Auto: `115200` -> `921600`)
/// for an OLS/SUMP device, register it on success, and return its [`DeviceInfo`].
pub fn connect_serial_device(port_name: &str, baud_rate: u32) -> Result<DeviceInfo, String> {
    let port_name = port_name.trim();
    if port_name.is_empty() {
        return Err("Serial port name cannot be empty.".into());
    }
    if is_port_active(port_name) {
        return Err(format!(
            "Serial port {port_name} is currently capturing. Stop the active capture before reconnecting."
        ));
    }

    let (matched_baud, identity) =
        probe_real_port_auto(port_name, baud_rate).map_err(|e| e.detail().to_string())?;
    let usb = lookup_usb_meta(port_name);

    let mut reg = registry().lock();
    let usb_key = usb.as_ref().and_then(UsbMeta::identity_key);
    let is_paired = usb_key.as_ref().is_some_and(|k| reg.paired.contains_key(k));

    reg.suppressed_ports.remove(port_name);
    if let Some(k) = &usb_key {
        reg.suppressed_usb.remove(k);
        reg.issues.remove(k);
    }

    let info = identity.to_device_info_with_meta(port_name, matched_baud, usb.as_ref(), is_paired);
    if let Some(u) = &usb {
        let requested_baud = usb_key
            .as_ref()
            .and_then(|k| reg.paired.get(k))
            .map(|p| p.baud_rate)
            .unwrap_or(baud_rate);
        reg.auto_cache.insert(
            port_name.to_string(),
            CachedAutoPort {
                fingerprint: PortFingerprint {
                    port_name: port_name.to_string(),
                    vid: u.vid,
                    pid: u.pid,
                    serial_number: u.serial_number.clone(),
                    requested_baud,
                },
                outcome: CachedProbeOutcome::Connected {
                    baud_rate: matched_baud,
                    identity: identity.clone(),
                },
            },
        );
    }

    reg.connected.insert(
        info.id.clone(),
        RegisteredSump {
            port_name: port_name.to_string(),
            baud_rate: matched_baud,
            identity,
            usb,
            manual: true,
        },
    );
    Ok(info)
}

/// Remove a connected SUMP device from the registry and suppress automatic
/// re-connection for that port/device until replug, explicit connect, or rescan.
/// Returns `true` if a connected device was removed.
pub fn disconnect_serial_device(device_id: &str) -> bool {
    disconnect_with_registry(registry(), device_id)
}

fn disconnect_with_registry(reg_lock: &Mutex<SumpRegistry>, device_id: &str) -> bool {
    let id = device_id.trim();
    if id.is_empty() {
        return false;
    }
    let mut reg = reg_lock.lock();
    let removed = reg.connected.remove(id).or_else(|| {
        if !id.starts_with(ID_PREFIX) {
            reg.connected.remove(&format!("{ID_PREFIX}{id}"))
        } else {
            None
        }
    });

    if let Some(entry) = removed {
        reg.auto_cache.remove(&entry.port_name);
        reg.suppressed_ports.insert(entry.port_name);
        if let Some(k) = entry.usb.as_ref().and_then(UsbMeta::identity_key) {
            reg.suppressed_usb.insert(k.clone());
            reg.issues.remove(&k);
        }
        true
    } else {
        false
    }
}

/// Open a native SUMP driver for `id` (`sump:<port>` or `sump:<port>[@<baud|auto>]`).
pub fn open(id: &str) -> Result<Box<dyn Driver>, String> {
    let (port_name, explicit_baud) = parse_device_spec(id)?;
    let canonical_id = format!("{ID_PREFIX}{port_name}");

    let cached = {
        let reg = registry().lock();
        reg.connected.get(&canonical_id).cloned()
    };

    if let Some(entry) = cached {
        if explicit_baud.is_none()
            || explicit_baud == Some(0)
            || explicit_baud == Some(entry.baud_rate)
        {
            return Ok(Box::new(SumpDriver::new(
                entry.port_name,
                entry.baud_rate,
                entry.identity,
            )));
        }
    }

    // Not yet in the registry (or caller asked for a different baud rate): probe now.
    // When no explicit baud was specified, probe with Auto (0 -> 115200 then 921600).
    let baud_rate = explicit_baud.unwrap_or(0);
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

fn send_reset_io(port: &mut dyn SerialIo, settle: Duration) -> io::Result<()> {
    port.write_all(&[CMD_RESET; 5])?;
    port.flush()?;
    if !settle.is_zero() {
        std::thread::sleep(settle);
    }
    let _ = port.clear_input();
    Ok(())
}

fn sleep_stoppable(dur: Duration, stop: &AtomicBool) -> bool {
    if dur.is_zero() {
        return !stop.load(Ordering::Relaxed);
    }
    let end = Instant::now() + dur;
    while Instant::now() < end {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let step = end
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(20));
        if !step.is_zero() {
            std::thread::sleep(step);
        }
    }
    !stop.load(Ordering::Relaxed)
}

/// Buffered single-byte reader over `SerialIo` with an overall deadline and
/// optional stop flag, so TLV metadata and readiness polling handle arbitrarily
/// fragmented or coalesced serial reads and cancel promptly.
struct DeadlineReader<'a> {
    port: &'a mut dyn SerialIo,
    buf: [u8; 64],
    pos: usize,
    len: usize,
    deadline: Instant,
    stop: Option<&'a AtomicBool>,
}

enum ByteRead {
    Byte(u8),
    Timeout,
    Stopped,
    Error(io::Error),
}

impl<'a> DeadlineReader<'a> {
    fn new(port: &'a mut dyn SerialIo, timeout: Duration) -> Self {
        Self::new_stoppable(port, timeout, None)
    }

    fn new_stoppable(
        port: &'a mut dyn SerialIo,
        timeout: Duration,
        stop: Option<&'a AtomicBool>,
    ) -> Self {
        Self {
            port,
            buf: [0u8; 64],
            pos: 0,
            len: 0,
            deadline: Instant::now() + timeout,
            stop,
        }
    }

    fn is_stopped(&self) -> bool {
        self.stop.is_some_and(|s| s.load(Ordering::Relaxed))
    }

    fn read_byte(&mut self) -> ByteRead {
        if self.is_stopped() {
            return ByteRead::Stopped;
        }
        if self.pos < self.len {
            let b = self.buf[self.pos];
            self.pos += 1;
            return ByteRead::Byte(b);
        }
        loop {
            if self.is_stopped() {
                return ByteRead::Stopped;
            }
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
                    return ByteRead::Error(e);
                }
            }
        }
    }

    fn read_exact_bytes(&mut self, dst: &mut [u8]) -> Result<usize, io::Error> {
        let mut got = 0;
        while got < dst.len() {
            match self.read_byte() {
                ByteRead::Byte(b) => {
                    dst[got] = b;
                    got += 1;
                }
                ByteRead::Timeout | ByteRead::Stopped => break,
                ByteRead::Error(err) => return Err(err),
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

fn is_valid_sump_id(id: &[u8; 4]) -> bool {
    id == b"1ALS" || id == b"1SLO"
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
    let max_attempts = timeouts.probe_attempts.max(1);
    let mut last_unexpected: Option<String> = None;
    let mut matched_id: Option<[u8; 4]> = None;

    for attempt in 1..=max_attempts {
        let attempt_t0 = Instant::now();
        if let Err(e) = send_reset_io(port, timeouts.reset_settle) {
            trace::record(
                DRIVER_NAME,
                "ERR",
                format!(
                    "port={port_name} phase=probe_reset attempt={attempt} err_kind={:?} detail={e}",
                    e.kind()
                ),
            );
            return Err(format!("Failed to send SUMP reset: {e}"));
        }
        if attempt == 1 {
            trace::record(
                DRIVER_NAME,
                "TX",
                format!(
                    "port={port_name} phase=probe_id attempt={attempt} len=6 hex={}",
                    trace::format_tx_hex(&[CMD_RESET, CMD_RESET, CMD_RESET, CMD_RESET, CMD_RESET, CMD_ID])
                ),
            );
        }

        if let Err(e) = port.write_all(&[CMD_ID]).and_then(|_| port.flush()) {
            trace::record(
                DRIVER_NAME,
                "ERR",
                format!(
                    "port={port_name} phase=probe_id attempt={attempt} err_kind={:?} detail={e}",
                    e.kind()
                ),
            );
            return Err(format!("Failed to send OLS/SUMP ID probe on {port_name}: {e}"));
        }

        let mut id_buf = [0u8; 4];
        let got = {
            let mut reader = DeadlineReader::new(port, timeouts.id_timeout);
            reader.read_exact_bytes(&mut id_buf).map_err(|e| {
                trace::record(
                    DRIVER_NAME,
                    "ERR",
                    format!(
                        "port={port_name} phase=probe_id attempt={attempt} elapsed_ms={} err_kind={:?} detail={e}",
                        attempt_t0.elapsed().as_millis(),
                        e.kind()
                    ),
                );
                format!("Serial error while probing {port_name} at {baud_rate} baud: {e}")
            })?
        };
        let elapsed_ms = attempt_t0.elapsed().as_millis() as u64;

        if got == 4 && is_valid_sump_id(&id_buf) {
            let id_ascii = std::str::from_utf8(&id_buf).unwrap_or("????");
            trace::record(
                DRIVER_NAME,
                "RX",
                format!(
                    "port={port_name} phase=probe_id attempt={attempt} len=4/4 elapsed_ms={elapsed_ms} id={id_ascii} hex={}",
                    trace::format_rx_hex(&id_buf)
                ),
            );
            matched_id = Some(id_buf);
            break;
        }

        if got == 4 {
            let preview = format_bytes_preview(&id_buf);
            trace::record(
                DRIVER_NAME,
                "RX",
                format!(
                    "port={port_name} phase=probe_id attempt={attempt} len=4/4 elapsed_ms={elapsed_ms} unexpected=true hex={}",
                    trace::format_rx_hex(&id_buf)
                ),
            );
            last_unexpected = Some(preview);
        } else {
            trace::record(
                DRIVER_NAME,
                "TIMEOUT",
                format!(
                    "port={port_name} phase=probe_id attempt={attempt}/{max_attempts} rx={got}/4 elapsed_ms={elapsed_ms} hex={}",
                    trace::format_rx_hex(&id_buf[..got])
                ),
            );
        }

        if attempt < max_attempts && !timeouts.probe_retry_delay.is_zero() {
            std::thread::sleep(timeouts.probe_retry_delay);
        }
    }

    let id_buf = match matched_id {
        Some(id) => id,
        None => {
            if let Some(preview) = last_unexpected {
                return Err(format!(
                    "Unexpected response \"{preview}\" on {port_name} at {baud_rate} baud (expected OLS/SUMP ID \"1ALS\" or \"1SLO\"). Make sure the device is in Logic Analyzer / SUMP mode and verify the baud rate."
                ));
            }
            return Err(format!(
                "No OLS/SUMP response on {port_name} at {baud_rate} baud. Make sure the device is in Logic Analyzer / SUMP mode and verify the baud rate."
            ));
        }
    };

    // Request extended OLS metadata (0x04). Older SUMP devices that don't support
    // 0x04 simply stay silent and fall back cleanly to generic SUMP defaults.
    trace::record(
        DRIVER_NAME,
        "TX",
        format!(
            "port={port_name} phase=metadata len=1 hex={}",
            trace::format_tx_hex(&[CMD_METADATA])
        ),
    );
    let meta_t0 = Instant::now();
    if port.write_all(&[CMD_METADATA]).and_then(|_| port.flush()).is_err() {
        return Ok(SumpIdentity::generic_fallback(id_buf));
    }

    let (identity, meta_len, meta_preview) = read_metadata_tlv(port, id_buf, timeouts.metadata_timeout);
    trace::record(
        DRIVER_NAME,
        "RX",
        format!(
            "port={port_name} phase=metadata len={meta_len} elapsed_ms={} name=\"{}\" ch={} max_samples={} max_rate={} hex={}",
            meta_t0.elapsed().as_millis(),
            identity.name,
            identity.channels,
            identity.max_samples,
            identity.max_samplerate,
            trace::format_rx_hex(&meta_preview)
        ),
    );
    Ok(identity)
}

fn read_metadata_tlv(
    port: &mut dyn SerialIo,
    id_code: [u8; 4],
    timeout: Duration,
) -> (SumpIdentity, usize, Vec<u8>) {
    let mut reader = DeadlineReader::new(port, timeout);
    let mut raw_len: usize = 0;
    let mut raw_preview: Vec<u8> = Vec::with_capacity(trace::MAX_RX_HEX_BYTES + 1);
    let record_byte = |b: u8, len: &mut usize, preview: &mut Vec<u8>| {
        *len += 1;
        if preview.len() <= trace::MAX_RX_HEX_BYTES {
            preview.push(b);
        }
    };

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
                record_byte(b, &mut raw_len, &mut raw_preview);
                b
            }
            ByteRead::Timeout | ByteRead::Stopped | ByteRead::Error(_) => break,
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
                            record_byte(0x00, &mut raw_len, &mut raw_preview);
                            terminated = true;
                            break;
                        }
                        ByteRead::Byte(b) => {
                            record_byte(b, &mut raw_len, &mut raw_preview);
                            raw.push(b);
                        }
                        ByteRead::Timeout | ByteRead::Stopped | ByteRead::Error(_) => break,
                    }
                }
                if !terminated {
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
                        for &b in &buf {
                            record_byte(b, &mut raw_len, &mut raw_preview);
                        }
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
                ByteRead::Byte(val) => {
                    record_byte(val, &mut raw_len, &mut raw_preview);
                    match key {
                        0x40 if val > 0 => probes = Some(val as usize),
                        0x41 => protocol_version = Some(val as u32),
                        _ => {}
                    }
                }
                ByteRead::Timeout | ByteRead::Stopped | ByteRead::Error(_) => break,
            },
            // Unknown TLV token class — stop parsing cleanly
            _ => break,
        }
    }

    if !saw_any_byte {
        return (SumpIdentity::generic_fallback(id_code), raw_len, raw_preview);
    }

    let channels = probes.unwrap_or(DEFAULT_CHANNELS).clamp(1, MAX_SUMP_CHANNELS);
    let active_groups = active_groups_for_channels(channels) as u64;
    let raw_samples = match sample_memory_bytes {
        Some(bytes) if bytes > 0 => (bytes as u64) / active_groups,
        _ => DEFAULT_MAX_SAMPLES,
    };
    let max_samples = ((raw_samples.clamp(4, MAX_SUMP_SAMPLES)) / 4) * 4;

    (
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
        },
        raw_len,
        raw_preview,
    )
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
/// in `libsigrok`'s clean order: trigger clear (`0xC0..C2`), divider (`0x80`),
/// read/delay count (`0x81`), flags (`0x82`), run (`0x01`).
pub fn build_capture_commands(samplerate: u64, channels: usize, target_samples: usize) -> Vec<u8> {
    let divider = compute_divider(samplerate);
    let flags0 = channel_group_disable_flags(channels);
    let rc = ((target_samples.max(4) / 4) - 1).min(u16::MAX as usize) as u16;
    let [rc_lo, rc_hi] = rc.to_le_bytes();

    let mut cmds = Vec::with_capacity(31);
    // 0xC0..0xC2 Clear stage-0 trigger and start immediately
    cmds.extend_from_slice(&[CMD_SET_TRIGGER_MASK_0, 0x00, 0x00, 0x00, 0x00]);
    cmds.extend_from_slice(&[CMD_SET_TRIGGER_VALUES_0, 0x00, 0x00, 0x00, 0x00]);
    cmds.extend_from_slice(&[CMD_SET_TRIGGER_CONFIG_0, 0x00, 0x00, 0x00, TRIGGER_CONFIG_START_BIT]);
    // 0x80 Set Divider (24-bit LE + 0x00)
    cmds.extend_from_slice(&[
        CMD_SET_DIVIDER,
        (divider & 0xFF) as u8,
        ((divider >> 8) & 0xFF) as u8,
        ((divider >> 16) & 0xFF) as u8,
        0x00,
    ]);
    // 0x81 Set Read & Delay Count (dc = rc for full post-trigger buffer)
    cmds.extend_from_slice(&[CMD_SET_READ_DELAY_COUNT, rc_lo, rc_hi, rc_lo, rc_hi]);
    // 0x82 Set Flags
    cmds.extend_from_slice(&[CMD_SET_FLAGS, flags0, 0x00, 0x00, 0x00]);
    // 0x01 Run
    cmds.push(CMD_RUN);
    cmds
}

// ---- Driver implementation ----

enum ReadyOutcome {
    Ready,
    Stopped,
}

pub struct SumpDriver {
    port_name: String,
    baud_rate: u32,
    identity: SumpIdentity,
    sample_limit: u64,
    trigger_armed: bool,
}

impl SumpDriver {
    pub fn new(port_name: String, baud_rate: u32, identity: SumpIdentity) -> Self {
        Self {
            port_name,
            baud_rate,
            identity,
            sample_limit: 0,
            trigger_armed: false,
        }
    }

    /// Belt-and-suspenders readiness check: poll `5×0x00` + `0x02` (`CMD_ID`) in a
    /// stoppable loop until `"1ALS"` or `"1SLO"` arrives, so capture commands are
    /// never lost into a mid-boot board (e.g. if an external tool left it resetting).
    fn wait_for_sump_ready(
        &self,
        port: &mut dyn SerialIo,
        stop: &AtomicBool,
        progress: &dyn Fn(&str),
        timeouts: SumpTimeouts,
    ) -> Result<ReadyOutcome, String> {
        let start = Instant::now();
        let deadline = start + timeouts.ready_timeout;
        let mut attempt: usize = 0;
        let mut announced_waiting = false;
        let mut last_rx: (usize, String);

        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(ReadyOutcome::Stopped);
            }
            attempt += 1;
            let attempt_t0 = Instant::now();

            if let Err(e) = send_reset_io(port, timeouts.reset_settle) {
                trace::record(
                    DRIVER_NAME,
                    "ERR",
                    format!(
                        "port={} phase=ready_reset attempt={attempt} err_kind={:?} detail={e}",
                        self.port_name,
                        e.kind()
                    ),
                );
                if is_disconnect_error(&e) {
                    return Err(format!(
                        "OLS/SUMP serial device on {} disconnected during capture.",
                        self.port_name
                    ));
                }
                return Err(format!(
                    "Failed to send SUMP reset on {}: {e}",
                    self.port_name
                ));
            }

            if attempt == 1 || attempt % 5 == 0 {
                trace::record(
                    DRIVER_NAME,
                    "TX",
                    format!(
                        "port={} phase=ready_id attempt={attempt} len=6 hex={}",
                        self.port_name,
                        trace::format_tx_hex(&[CMD_RESET, CMD_RESET, CMD_RESET, CMD_RESET, CMD_RESET, CMD_ID])
                    ),
                );
            }

            if let Err(e) = port.write_all(&[CMD_ID]).and_then(|_| port.flush()) {
                trace::record(
                    DRIVER_NAME,
                    "ERR",
                    format!(
                        "port={} phase=ready_id attempt={attempt} err_kind={:?} detail={e}",
                        self.port_name,
                        e.kind()
                    ),
                );
                if is_disconnect_error(&e) {
                    return Err(format!(
                        "OLS/SUMP serial device on {} disconnected during capture.",
                        self.port_name
                    ));
                }
                return Err(format!(
                    "Failed to send OLS/SUMP readiness probe on {}: {e}",
                    self.port_name
                ));
            }

            let remaining = deadline.saturating_duration_since(Instant::now());
            let attempt_window = if attempt == 1 {
                timeouts.ready_attempt_timeout
            } else {
                timeouts.ready_attempt_timeout.min(remaining)
            };

            let mut id_buf = [0u8; 4];
            let read_res = {
                let mut reader = DeadlineReader::new_stoppable(port, attempt_window, Some(stop));
                reader.read_exact_bytes(&mut id_buf)
            };

            if stop.load(Ordering::Relaxed) {
                return Ok(ReadyOutcome::Stopped);
            }

            match read_res {
                Ok(got) if got == 4 && is_valid_sump_id(&id_buf) => {
                    let id_ascii = std::str::from_utf8(&id_buf).unwrap_or("????");
                    trace::record(
                        DRIVER_NAME,
                        "RX",
                        format!(
                            "port={} phase=ready_id attempt={attempt} len=4/4 elapsed_ms={} id={id_ascii} hex={}",
                            self.port_name,
                            start.elapsed().as_millis(),
                            trace::format_rx_hex(&id_buf)
                        ),
                    );
                    return Ok(ReadyOutcome::Ready);
                }
                Ok(got) => {
                    let rx_hex = trace::format_rx_hex(&id_buf[..got]);
                    if attempt == 1 {
                        trace::record(
                            DRIVER_NAME,
                            "TIMEOUT",
                            format!(
                                "port={} phase=ready_id attempt=1 rx={got}/4 elapsed_ms={} hex={rx_hex} detail=retrying",
                                self.port_name,
                                attempt_t0.elapsed().as_millis(),
                            ),
                        );
                    }
                    last_rx = (got, rx_hex);
                }
                Err(e) if is_disconnect_error(&e) => {
                    trace::record(
                        DRIVER_NAME,
                        "ERR",
                        format!(
                            "port={} phase=ready_id attempt={attempt} elapsed_ms={} err_kind={:?} detail=disconnected",
                            self.port_name,
                            start.elapsed().as_millis(),
                            e.kind()
                        ),
                    );
                    return Err(format!(
                        "OLS/SUMP serial device on {} disconnected during capture.",
                        self.port_name
                    ));
                }
                Err(e) => {
                    trace::record(
                        DRIVER_NAME,
                        "ERR",
                        format!(
                            "port={} phase=ready_id attempt={attempt} elapsed_ms={} err_kind={:?} detail={e}",
                            self.port_name,
                            start.elapsed().as_millis(),
                            e.kind()
                        ),
                    );
                    return Err(format!("Serial read error on {}: {e}", self.port_name));
                }
            }

            let now = Instant::now();
            if now >= deadline {
                break;
            }

            if !announced_waiting {
                progress(&format!("Waiting for {} (SUMP ready)…", self.identity.name));
                announced_waiting = true;
            }

            let delay = timeouts
                .ready_retry_delay
                .min(deadline.saturating_duration_since(now));
            if !sleep_stoppable(delay, stop) {
                return Ok(ReadyOutcome::Stopped);
            }
        }

        let total_ms = start.elapsed().as_millis() as u64;
        let (last_rx_len, last_rx_hex) = last_rx;
        trace::record(
            DRIVER_NAME,
            "TIMEOUT",
            format!(
                "port={} phase=ready_id attempts={attempt} rx={last_rx_len}/4 elapsed_ms={total_ms} hex={last_rx_hex} detail=no SUMP ID after open",
                self.port_name
            ),
        );
        Err(format!(
            "OLS/SUMP device on {} did not respond to SUMP ID after opening port (it may have reset or exited SUMP mode).",
            self.port_name
        ))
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
            let msg = format!(
                "Unsupported sample rate {samplerate} Hz for {} (supported up to {max_rate} Hz)",
                self.identity.name
            );
            trace::record(
                DRIVER_NAME,
                "ERR",
                format!("port={} phase=validate detail={msg}", self.port_name),
            );
            return Err(msg);
        }

        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }

        let _ = port.set_timeout(timeouts.read_slice);
        match self.wait_for_sump_ready(port, stop, progress, timeouts)? {
            ReadyOutcome::Ready => {}
            ReadyOutcome::Stopped => return Ok(()),
        }

        let target_samples = compute_target_samples(self.sample_limit, self.identity.max_samples);
        let active_groups = self.identity.active_groups();
        let total_bytes = target_samples * active_groups;
        let cmds = build_capture_commands(samplerate, self.identity.channels, target_samples);

        let expected_capture_s = target_samples as f64 / samplerate.max(1) as f64;
        let first_byte_timeout = Duration::from_secs_f64(expected_capture_s) + timeouts.capture_grace;

        let mut raw = Vec::with_capacity(total_bytes);
        let mut chunk = [0u8; 4096];
        let mut shot: u64 = 0;

        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            shot += 1;
            let should_trace_shot = shot <= 3 || shot % 25 == 0;

            if should_trace_shot {
                trace::record(
                    DRIVER_NAME,
                    "TX",
                    format!(
                        "port={} phase=capture_cmds shot={shot} len={} hex={}",
                        self.port_name,
                        cmds.len(),
                        trace::format_tx_hex(&cmds)
                    ),
                );
            }

            if let Err(e) = port.write_all(&cmds).and_then(|_| port.flush()) {
                trace::record(
                    DRIVER_NAME,
                    "ERR",
                    format!(
                        "port={} phase=capture_cmds shot={shot} err_kind={:?} detail={e}",
                        self.port_name,
                        e.kind()
                    ),
                );
                if is_disconnect_error(&e) {
                    return Err(format!(
                        "OLS/SUMP serial device on {} disconnected during capture.",
                        self.port_name
                    ));
                }
                return Err(format!(
                    "Failed to configure OLS/SUMP capture on {}: {e}",
                    self.port_name
                ));
            }

            if shot == 1 {
                if self.trigger_armed {
                    progress(&format!("Waiting for trigger on {}…", self.identity.name));
                } else {
                    progress(&format!(
                        "Capturing {} samples from {}…",
                        format_thousands(target_samples as u64),
                        self.identity.name
                    ));
                }
            }

            raw.clear();
            let shot_t0 = Instant::now();
            let mut last_activity = shot_t0;

            while raw.len() < total_bytes {
                if stop.load(Ordering::Relaxed) {
                    // Cancel via 5× 0x00 reset (NEVER send 0x18 Ctrl-X!).
                    let reset = [CMD_RESET; 5];
                    let _ = port.write_all(&reset);
                    let _ = port.flush();
                    trace::record(
                        DRIVER_NAME,
                        "TX",
                        format!(
                            "port={} phase=cancel_reset shot={shot} len=5 hex={}",
                            self.port_name,
                            trace::format_tx_hex(&reset)
                        ),
                    );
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
                            let elapsed_ms = shot_t0.elapsed().as_millis() as u64;
                            return if raw.is_empty() {
                                trace::record(
                                    DRIVER_NAME,
                                    "TIMEOUT",
                                    format!(
                                        "port={} phase=capture shot={shot} rx=0/{total_bytes} elapsed_ms={elapsed_ms} detail=no sample data before timeout",
                                        self.port_name
                                    ),
                                );
                                Err(format!(
                                    "OLS/SUMP device on {} accepted capture commands but sent no sample data before timeout.",
                                    self.port_name
                                ))
                            } else {
                                trace::record(
                                    DRIVER_NAME,
                                    "TIMEOUT",
                                    format!(
                                        "port={} phase=capture shot={shot} rx={}/{total_bytes} elapsed_ms={elapsed_ms} hex={} detail=data stall",
                                        self.port_name,
                                        raw.len(),
                                        trace::format_rx_hex(&raw)
                                    ),
                                );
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
                            let elapsed_ms = shot_t0.elapsed().as_millis() as u64;
                            return if raw.is_empty() {
                                trace::record(
                                    DRIVER_NAME,
                                    "TIMEOUT",
                                    format!(
                                        "port={} phase=capture shot={shot} rx=0/{total_bytes} elapsed_ms={elapsed_ms} detail=no sample data before timeout",
                                        self.port_name
                                    ),
                                );
                                Err(format!(
                                    "OLS/SUMP device on {} accepted capture commands but sent no sample data before timeout.",
                                    self.port_name
                                ))
                            } else {
                                trace::record(
                                    DRIVER_NAME,
                                    "TIMEOUT",
                                    format!(
                                        "port={} phase=capture shot={shot} rx={}/{total_bytes} elapsed_ms={elapsed_ms} hex={} detail=data stall",
                                        self.port_name,
                                        raw.len(),
                                        trace::format_rx_hex(&raw)
                                    ),
                                );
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
                        trace::record(
                            DRIVER_NAME,
                            "ERR",
                            format!(
                                "port={} phase=capture shot={shot} rx={}/{total_bytes} elapsed_ms={} err_kind={:?} detail=disconnected",
                                self.port_name,
                                raw.len(),
                                shot_t0.elapsed().as_millis(),
                                e.kind()
                            ),
                        );
                        return Err(format!(
                            "OLS/SUMP serial device on {} disconnected during capture.",
                            self.port_name
                        ));
                    }
                    Err(e) => {
                        trace::record(
                            DRIVER_NAME,
                            "ERR",
                            format!(
                                "port={} phase=capture shot={shot} rx={}/{total_bytes} elapsed_ms={} err_kind={:?} detail={e}",
                                self.port_name,
                                raw.len(),
                                shot_t0.elapsed().as_millis(),
                                e.kind()
                            ),
                        );
                        return Err(format!(
                            "Serial read error on {}: {e}",
                            self.port_name
                        ));
                    }
                }
            }

            let shot_ms = shot_t0.elapsed().as_millis() as u64;
            let packed = reverse_and_pack_samples(&raw, self.identity.channels);
            let more = sink(&packed);

            if should_trace_shot || !more || !self.trigger_armed {
                trace::record(
                    DRIVER_NAME,
                    "RX",
                    format!(
                        "port={} phase=capture shot={shot} len={}/{total_bytes} elapsed_ms={shot_ms} hex={}",
                        self.port_name,
                        raw.len(),
                        trace::format_rx_hex(&raw)
                    ),
                );
            }

            if !self.trigger_armed || !more {
                return Ok(());
            }
        }
    }
}

impl Driver for SumpDriver {
    fn channels(&self) -> usize {
        self.identity.channels
    }

    fn set_sample_limit(&mut self, limit: u64) {
        self.sample_limit = limit;
    }

    fn set_trigger_armed(&mut self, armed: bool) {
        self.trigger_armed = armed;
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

    fn fast_timeouts() -> SumpTimeouts {
        SumpTimeouts {
            read_slice: Duration::from_millis(5),
            reset_settle: Duration::ZERO,
            id_timeout: Duration::from_millis(80),
            metadata_timeout: Duration::from_millis(80),
            capture_grace: Duration::from_millis(80),
            data_stall: Duration::from_millis(80),
            ready_timeout: Duration::from_millis(120),
            ready_attempt_timeout: Duration::from_millis(40),
            ready_retry_delay: Duration::from_millis(5),
            probe_attempts: 1,
            probe_retry_delay: Duration::ZERO,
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

    fn usb_port(port_name: &str, vid: u16, pid: u16, serial: Option<&str>, mfg: Option<&str>, prod: Option<&str>) -> SerialPortInfo {
        SerialPortInfo {
            port_name: port_name.to_string(),
            port_type: SerialPortType::UsbPort(UsbPortInfo {
                vid,
                pid,
                serial_number: serial.map(str::to_string),
                manufacturer: mfg.map(str::to_string),
                product: prod.map(str::to_string),
            }),
        }
    }

    fn jtagulator_identity() -> SumpIdentity {
        SumpIdentity {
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
        }
    }

    fn ols_identity() -> SumpIdentity {
        SumpIdentity {
            id_code: *b"1SLO",
            name: "OpenBench Logic Sniffer".into(),
            fpga_version: Some("FPGA v3.07".into()),
            ancillary_version: Some("PIC v3.0".into()),
            channels: 32,
            sample_memory_bytes: Some(24_576),
            dynamic_memory_bytes: None,
            max_samples: 6144,
            max_samplerate: 200_000_000,
            protocol_version: Some(2),
        }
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

        let usb = UsbMeta {
            vid: 0x0403,
            pid: 0x6001,
            serial_number: Some("DN004B5A".into()),
        };
        let info = ident.to_device_info_with_meta("/dev/cu.usbserial-JT01", 115_200, Some(&usb), true);
        assert_eq!(info.id, "sump:/dev/cu.usbserial-JT01");
        assert_eq!(info.driver, "sump");
        assert_eq!(info.name, "JTAGulator");
        assert_eq!(info.channels, 24);
        assert_eq!(info.max_samples, Some(1024));
        assert_eq!(info.port_name.as_deref(), Some("/dev/cu.usbserial-JT01"));
        assert_eq!(info.baud_rate, Some(115_200));
        assert_eq!(info.vid, Some(0x0403));
        assert_eq!(info.pid, Some(0x6001));
        assert_eq!(info.serial_number.as_deref(), Some("DN004B5A"));
        assert_eq!(info.paired, Some(true));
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
        assert_eq!(json["vid"], 0x0403);
        assert_eq!(json["pid"], 0x6001);
        assert_eq!(json["serialNumber"], "DN004B5A");
        assert_eq!(json["paired"], true);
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
        assert_eq!(ident.max_samples, 6144);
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
    fn auto_baud_tries_115200_then_921600_and_fails_fast_on_open_error() {
        let mut attempted = Vec::new();
        let (matched_baud, ident) = probe_with_baud_strategy(
            "/dev/cu.usbmodemOLS1",
            0,
            fast_timeouts(),
            |_port, baud, _timeout| {
                attempted.push(baud);
                if baud == 115_200 {
                    // Silent at 115200 -> should fall back to 921600
                    Ok(MockSerial::new(vec![
                        MockAction::Timeout,
                        MockAction::Timeout,
                        MockAction::Timeout,
                        MockAction::Timeout,
                    ]))
                } else {
                    Ok(MockSerial::new(vec![
                        MockAction::Data(b"1ALS".to_vec()),
                        MockAction::Data(jtagulator_metadata_bytes()),
                    ]))
                }
            },
        )
        .expect("auto baud should fall back from 115200 to 921600");

        assert_eq!(attempted, vec![115_200, 921_600]);
        assert_eq!(matched_baud, 921_600);
        assert_eq!(ident.name, "JTAGulator");

        // Open error (e.g. Busy) fails immediately without trying 921600
        let mut busy_attempts = Vec::new();
        let err = probe_with_baud_strategy::<_, MockSerial>(
            "/dev/cu.usbmodemOLS1",
            0,
            fast_timeouts(),
            |_port, baud, _timeout| {
                busy_attempts.push(baud);
                Err(ProbeFailure::Busy("port busy".into()))
            },
        )
        .unwrap_err();
        assert_eq!(busy_attempts, vec![115_200]);
        assert_eq!(err.reason(), PairedSerialIssueReason::Busy);
    }

    #[test]
    fn scan_auto_detects_dedicated_ols_and_never_blind_probes_unpaired_ftdi() {
        let local_reg = Mutex::new(SumpRegistry::default());
        let ports = vec![
            usb_port("/dev/cu.usbmodemOLS1", VID_OLS, PID_OLS, Some("OLS001"), Some("DP"), Some("OLS")),
            usb_port("/dev/cu.usbserial-FT1", 0x0403, 0x6001, Some("FT1234"), Some("FTDI"), Some("FT232R")),
            usb_port("/dev/cu.usbserial-CP1", 0x10c4, 0xea60, Some("CP5678"), Some("SiLabs"), Some("CP2102")),
        ];

        let mut probed: Vec<(String, u32)> = Vec::new();
        let list1 = scan_with_registry(&local_reg, ports.clone(), |port, baud| {
            probed.push((port.to_string(), baud));
            Ok((115_200, ols_identity()))
        });

        // ONLY dedicated OLS 04d8:fc92 is probed (with Auto baud = 0); FTDI & CP2102 NEVER touched!
        assert_eq!(probed, vec![("/dev/cu.usbmodemOLS1".to_string(), 0)]);
        assert_eq!(list1.len(), 1);
        assert_eq!(list1[0].id, "sump:/dev/cu.usbmodemOLS1");
        assert_eq!(list1[0].name, "OpenBench Logic Sniffer");
        assert_eq!(list1[0].vid, Some(VID_OLS));
        assert_eq!(list1[0].pid, Some(PID_OLS));
        assert_eq!(list1[0].serial_number.as_deref(), Some("OLS001"));
        assert_eq!(list1[0].paired, None);

        // Second refresh uses cache: zero probes!
        let list2 = scan_with_registry(&local_reg, ports.clone(), |port, baud| {
            probed.push((port.to_string(), baud));
            Ok((115_200, ols_identity()))
        });
        assert_eq!(probed.len(), 1);
        assert_eq!(list2.len(), 1);

        // Disconnecting keeps it disconnected across refreshes until replug or rescan.
        assert!(disconnect_with_registry(&local_reg, "sump:/dev/cu.usbmodemOLS1"));
        let list3 = scan_with_registry(&local_reg, ports.clone(), |port, baud| {
            probed.push((port.to_string(), baud));
            Ok((115_200, ols_identity()))
        });
        assert!(list3.is_empty());
        assert_eq!(probed.len(), 1);

        // Rescan clears suppression and re-detects OLS.
        clear_retry_cache_with_registry(&local_reg);
        let list4 = scan_with_registry(&local_reg, ports, |port, baud| {
            probed.push((port.to_string(), baud));
            Ok((115_200, ols_identity()))
        });
        assert_eq!(probed.len(), 2);
        assert_eq!(list4.len(), 1);
    }

    #[test]
    fn paired_device_auto_reconnects_across_port_rename_and_respects_active_guard() {
        let local_reg = Mutex::new(SumpRegistry::default());
        set_paired_with_registry(
            &local_reg,
            vec![PairedSerialDevice {
                vid: 0x0403,
                pid: 0x6001,
                serial_number: "DN004B5A".into(),
                baud_rate: 115_200,
                name: Some("JTAGulator".into()),
            }],
        );

        let ports_first = vec![
            usb_port("COM5", 0x0403, 0x6001, Some("DN004B5A"), Some("FTDI"), Some("FT232R")),
            usb_port("COM6", 0x0403, 0x6001, Some("OTHER999"), Some("FTDI"), Some("FT232R")),
        ];

        let mut probed = Vec::new();
        let list1 = scan_with_registry(&local_reg, ports_first.clone(), |port, baud| {
            probed.push((port.to_string(), baud));
            Ok((115_200, jtagulator_identity()))
        });
        // Only the paired serial number COM5 is probed, never OTHER999!
        assert_eq!(probed, vec![("COM5".to_string(), 115_200)]);
        assert_eq!(list1.len(), 1);
        assert_eq!(list1[0].id, "sump:COM5");
        assert_eq!(list1[0].paired, Some(true));
        assert!(list_paired_issues_with_registry(&local_reg).is_empty());

        // Active capture guard prevents probing COM5 even if cache cleared.
        local_reg.lock().active_ports.insert("COM5".into());
        clear_retry_cache_with_registry(&local_reg);
        let list_active = scan_with_registry(&local_reg, ports_first, |port, _| {
            panic!("active port {port} must never be probed");
        });
        assert_eq!(list_active.len(), 1);
        local_reg.lock().active_ports.remove("COM5");

        // Replug onto a different port name (COM7): automatically reconnects by (vid, pid, serialNumber)!
        let ports_renamed = vec![usb_port(
            "COM7",
            0x0403,
            0x6001,
            Some("dn004b5a"), // also tests case-insensitive serial matching
            Some("FTDI"),
            Some("FT232R"),
        )];
        let list2 = scan_with_registry(&local_reg, ports_renamed, |port, baud| {
            probed.push((port.to_string(), baud));
            Ok((115_200, jtagulator_identity()))
        });
        assert_eq!(probed.len(), 2);
        assert_eq!(probed[1], ("COM7".to_string(), 115_200));
        assert_eq!(list2.len(), 1);
        assert_eq!(list2[0].id, "sump:COM7");
        assert_eq!(list2[0].paired, Some(true));
    }

    #[test]
    fn paired_device_records_actionable_issues_and_clears_on_rescan_or_forget() {
        let local_reg = Mutex::new(SumpRegistry::default());
        let paired = PairedSerialDevice {
            vid: 0x0403,
            pid: 0x6001,
            serial_number: "DN004B5A".into(),
            baud_rate: 115_200,
            name: Some("JTAGulator".into()),
        };
        set_paired_with_registry(&local_reg, vec![paired.clone()]);

        let ports = vec![usb_port(
            "/dev/cu.usbserial-DN004B5A",
            0x0403,
            0x6001,
            Some("DN004B5A"),
            Some("FTDI"),
            Some("FT232R"),
        )];

        // 1. No SUMP response -> records actionable no_sump_response issue & caches failure.
        let mut probes = 0usize;
        let list1 = scan_with_registry(&local_reg, ports.clone(), |_, _| {
            probes += 1;
            Err(ProbeFailure::NoSumpResponse("timeout".into()))
        });
        assert!(list1.is_empty());
        assert_eq!(probes, 1);
        let issues1 = list_paired_issues_with_registry(&local_reg);
        assert_eq!(issues1.len(), 1);
        assert_eq!(issues1[0].reason, PairedSerialIssueReason::NoSumpResponse);
        assert_eq!(issues1[0].name, "JTAGulator");
        assert_eq!(issues1[0].port_name, "/dev/cu.usbserial-DN004B5A");
        assert!(issues1[0].message.contains("Logic Analyzer / SUMP mode"));
        let issue_json = serde_json::to_value(&issues1[0]).unwrap();
        assert_eq!(issue_json["reason"], "no_sump_response");

        // Regular refresh does NOT re-probe cached failure.
        let _ = scan_with_registry(&local_reg, ports.clone(), |_, _| {
            probes += 1;
            Err(ProbeFailure::NoSumpResponse("timeout".into()))
        });
        assert_eq!(probes, 1);

        // 2. Rescan clears negative cache -> retries -> hits Busy issue!
        clear_retry_cache_with_registry(&local_reg);
        let _ = scan_with_registry(&local_reg, ports.clone(), |_, _| {
            probes += 1;
            Err(ProbeFailure::Busy("Resource busy".into()))
        });
        assert_eq!(probes, 2);
        let issues2 = list_paired_issues_with_registry(&local_reg);
        assert_eq!(issues2.len(), 1);
        assert_eq!(issues2[0].reason, PairedSerialIssueReason::Busy);
        assert!(issues2[0].message.contains("busy"));
        assert_eq!(serde_json::to_value(&issues2[0]).unwrap()["reason"], "busy");

        // 3. Rescan again once terminal closed -> connects & clears issue!
        clear_retry_cache_with_registry(&local_reg);
        let list3 = scan_with_registry(&local_reg, ports.clone(), |_, _| {
            probes += 1;
            Ok((115_200, jtagulator_identity()))
        });
        assert_eq!(probes, 3);
        assert_eq!(list3.len(), 1);
        assert!(list_paired_issues_with_registry(&local_reg).is_empty());

        // 4. Forgetting via set_paired_serial_devices([]) purges connected device, cache, and issues.
        set_paired_with_registry(&local_reg, vec![]);
        let list4 = scan_with_registry(&local_reg, ports, |_, _| {
            panic!("forgotten generic FTDI must never be probed again");
        });
        assert!(list4.is_empty());
        assert!(list_paired_issues_with_registry(&local_reg).is_empty());
    }

    #[test]
    fn open_error_classifier_distinguishes_busy_vs_open_failed() {
        assert_eq!(
            classify_serial_open_error(None, "Resource busy", false),
            PairedSerialIssueReason::Busy
        );
        assert_eq!(
            classify_serial_open_error(Some(io::ErrorKind::PermissionDenied), "Permission denied", false),
            PairedSerialIssueReason::OpenFailed
        );
        assert_eq!(
            classify_serial_open_error(Some(io::ErrorKind::PermissionDenied), "Access is denied.", true),
            PairedSerialIssueReason::Busy
        );
        assert_eq!(
            classify_serial_open_error(Some(io::ErrorKind::NotFound), "No such file or directory", false),
            PairedSerialIssueReason::OpenFailed
        );
    }

    #[test]
    fn flags_divider_and_target_samples_math() {
        assert_eq!(channel_group_disable_flags(5), 0x38);
        assert_eq!(channel_group_disable_flags(8), 0x38);
        assert_eq!(channel_group_disable_flags(16), 0x30);
        assert_eq!(channel_group_disable_flags(24), 0x20);
        assert_eq!(channel_group_disable_flags(32), 0x00);

        assert_eq!(compute_divider(100_000_000), 0);
        assert_eq!(compute_divider(50_000_000), 1);
        assert_eq!(compute_divider(1_000_000), 99);
        assert_eq!(compute_divider(1_200_000), 82);
        assert_eq!(compute_divider(1), MAX_DIVIDER);

        assert_eq!(compute_target_samples(0, 1024), 1024);
        assert_eq!(compute_target_samples(5000, 1024), 1024);
        assert_eq!(compute_target_samples(512, 1024), 512);
        assert_eq!(compute_target_samples(10, 1024), 8);
        assert_eq!(compute_target_samples(1, 1024), 4);
    }

    #[test]
    fn capture_24ch_sends_exact_sump_sequence_reverses_and_packs_3_to_4_bytes() {
        let ident = jtagulator_identity();

        let mut wire_samples = Vec::new();
        for idx in (0u8..8).rev() {
            wire_samples.push(idx);
            wire_samples.push(0x10 + idx);
            wire_samples.push(0xA0 + idx);
        }

        let mut mock = MockSerial::new(vec![
            MockAction::Data(b"1ALS".to_vec()),
            MockAction::Data(wire_samples),
        ]);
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

        // Readiness handshake (5×0x00 + 0x02) followed by libsigrok command order:
        // 0xC0..C2 -> 0x80 -> 0x81 -> 0x82 -> 0x01.
        let expected_tx: Vec<u8> = vec![
            0x00, 0x00, 0x00, 0x00, 0x00,
            0x02,
            0xC0, 0x00, 0x00, 0x00, 0x00,
            0xC1, 0x00, 0x00, 0x00, 0x00,
            0xC2, 0x00, 0x00, 0x00, 0x08,
            0x80, 99, 0x00, 0x00, 0x00,
            0x81, 0x01, 0x00, 0x01, 0x00,
            0x82, 0x20, 0x00, 0x00, 0x00,
            0x01,
        ];
        assert_eq!(mock.written(), expected_tx.as_slice());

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
        let mut mock = MockSerial::new(vec![
            MockAction::Data(b"1ALS".to_vec()),
            MockAction::Timeout,
            MockAction::Timeout,
        ]);
        let mut driver = SumpDriver::new("/dev/ttyUSB0".into(), 115_200, ident);
        driver.set_sample_limit(16);

        let stop = AtomicBool::new(false);
        let mut sink = |_chunk: &[u8]| true;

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
    fn capture_reports_disconnect_and_distinct_readiness_vs_capture_timeout_errors() {
        let ident = SumpIdentity::generic_fallback(*b"1ALS");

        // Disconnect during capture data read
        let mut disc_mock = MockSerial::new(vec![
            MockAction::Data(b"1ALS".to_vec()),
            MockAction::Error(io::ErrorKind::BrokenPipe, "device unplugged"),
        ]);
        let mut driver = SumpDriver::new("/dev/ttyUSB0".into(), 115_200, ident.clone());
        driver.set_sample_limit(8);
        let stop = AtomicBool::new(false);
        let err = driver
            .acquire_with_io(&mut disc_mock, 1_000_000, &mut |_| true, &stop, &|_| {}, fast_timeouts())
            .unwrap_err();
        assert!(err.contains("disconnected"), "got: {err}");

        // Readiness timeout (never replies to CMD_ID after opening port)
        let mut ready_timeout_mock = MockSerial::new(vec![
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
        ]);
        let ready_err = driver
            .acquire_with_io(
                &mut ready_timeout_mock,
                1_000_000,
                &mut |_| true,
                &stop,
                &|_| {},
                fast_timeouts(),
            )
            .unwrap_err();
        assert_eq!(
            ready_err,
            "OLS/SUMP device on /dev/ttyUSB0 did not respond to SUMP ID after opening port (it may have reset or exited SUMP mode)."
        );

        // Zero bytes after CMD_RUN (replied to CMD_ID, accepted commands, then sent no samples)
        let mut data_timeout_mock = MockSerial::new(vec![
            MockAction::Data(b"1ALS".to_vec()),
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
        ]);
        let data_err = driver
            .acquire_with_io(
                &mut data_timeout_mock,
                1_000_000,
                &mut |_| true,
                &stop,
                &|_| {},
                fast_timeouts(),
            )
            .unwrap_err();
        assert_eq!(
            data_err,
            "OLS/SUMP device on /dev/ttyUSB0 accepted capture commands but sent no sample data before timeout."
        );
    }

    #[test]
    fn format_serial_ports_filters_bluetooth_macos_debug_and_linux_ttys_and_sets_is_usb() {
        let mac_ports = vec![
            SerialPortInfo {
                port_name: "/dev/cu.Bluetooth-Incoming-Port".into(),
                port_type: SerialPortType::BluetoothPort,
            },
            SerialPortInfo {
                port_name: "/dev/cu.Bluetooth-Modem".into(),
                port_type: SerialPortType::Unknown,
            },
            SerialPortInfo {
                port_name: "/dev/cu.debug-console".into(),
                port_type: SerialPortType::Unknown,
            },
            SerialPortInfo {
                port_name: "/dev/cu.wlan-debug".into(),
                port_type: SerialPortType::Unknown,
            },
            SerialPortInfo {
                port_name: "/dev/cu.custom-uart".into(),
                port_type: SerialPortType::Unknown,
            },
            usb_port(
                "/dev/tty.usbserial-DN004B5A",
                0x0403,
                0x6001,
                Some("DN004B5A"),
                Some("FTDI"),
                Some("FT232R USB UART"),
            ),
            usb_port(
                "/dev/cu.usbserial-DN004B5A",
                0x0403,
                0x6001,
                Some("DN004B5A"),
                Some("FTDI"),
                Some("FT232R USB UART"),
            ),
        ];

        let mac_entries = format_serial_ports(mac_ports, true, false);
        assert_eq!(mac_entries.len(), 2);
        assert_eq!(mac_entries[0].port_name, "/dev/cu.usbserial-DN004B5A");
        assert!(mac_entries[0].is_usb);
        assert_eq!(mac_entries[0].vid, Some(0x0403));
        assert_eq!(mac_entries[0].pid, Some(0x6001));
        assert_eq!(mac_entries[0].manufacturer.as_deref(), Some("FTDI"));
        assert_eq!(mac_entries[0].product.as_deref(), Some("FT232R USB UART"));
        assert_eq!(mac_entries[0].serial_number.as_deref(), Some("DN004B5A"));
        assert!(mac_entries[0].label.contains("FTDI FT232R USB UART"));
        assert!(mac_entries[0].label.contains("0403:6001"));
        assert_eq!(mac_entries[1].port_name, "/dev/cu.custom-uart");
        assert!(!mac_entries[1].is_usb);

        // Verify JSON includes `isUsb`
        let json0 = serde_json::to_value(&mac_entries[0]).unwrap();
        assert_eq!(json0["isUsb"], true);
        let json1 = serde_json::to_value(&mac_entries[1]).unwrap();
        assert_eq!(json1["isUsb"], false);

        // Linux bare unknown /dev/ttyS* filtered, while USB /dev/ttyUSB0 and PCI /dev/ttyS4 kept
        let linux_ports = vec![
            SerialPortInfo {
                port_name: "/dev/ttyS0".into(),
                port_type: SerialPortType::Unknown,
            },
            SerialPortInfo {
                port_name: "/dev/ttyS31".into(),
                port_type: SerialPortType::Unknown,
            },
            SerialPortInfo {
                port_name: "/dev/ttyS4".into(),
                port_type: SerialPortType::PciPort,
            },
            usb_port("/dev/ttyUSB0", 0x0403, 0x6001, Some("DN004B5A"), Some("FTDI"), Some("FT232R")),
        ];
        let linux_entries = format_serial_ports(linux_ports, false, true);
        assert_eq!(linux_entries.len(), 2);
        assert_eq!(linux_entries[0].port_name, "/dev/ttyUSB0");
        assert!(linux_entries[0].is_usb);
        assert_eq!(linux_entries[1].port_name, "/dev/ttyS4");
        assert!(!linux_entries[1].is_usb);
    }

    #[test]
    fn parse_device_spec_handles_unix_windows_baud_and_auto_variants() {
        assert_eq!(
            parse_device_spec("sump:/dev/cu.usbserial-JT01").unwrap(),
            ("/dev/cu.usbserial-JT01".into(), None)
        );
        assert_eq!(
            parse_device_spec("sump:/dev/cu.usbserial-JT01@115200").unwrap(),
            ("/dev/cu.usbserial-JT01".into(), Some(115_200))
        );
        assert_eq!(
            parse_device_spec("sump:/dev/cu.usbserial-JT01@auto").unwrap(),
            ("/dev/cu.usbserial-JT01".into(), Some(0))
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

        registry().lock().connected.insert(
            id.clone(),
            RegisteredSump {
                port_name: port.to_string(),
                baud_rate: 115_200,
                identity: ident,
                usb: None,
                manual: true,
            },
        );
        assert!(list_connected().iter().any(|d| d.id == id));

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
        // Clean up suppression set on global registry for test hygiene.
        registry().lock().suppressed_ports.remove(port);
    }

    #[test]
    fn reverse_and_pack_handles_5ch_8ch_16ch_24ch_and_32ch() {
        let p5 = reverse_and_pack_samples(&[0xFF, 0xA5, 0x01, 0x10], 5);
        assert_eq!(p5, vec![0x10, 0x01, 0x05, 0x1F]);

        let p16 = reverse_and_pack_samples(&[0x22, 0x33, 0x00, 0x11], 16);
        assert_eq!(p16, vec![0x00, 0x11, 0x22, 0x33]);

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
        let mut driver = SumpDriver::new("/dev/cu.usbserial-mini".into(), 115_200, ident);
        assert!(driver
            .acquire_with_io(&mut mock_err, 0, &mut |_| true, &stop, &|_| {}, fast_timeouts())
            .is_err());
        assert!(driver
            .acquire_with_io(&mut mock_err, 2_000_000, &mut |_| true, &stop, &|_| {}, fast_timeouts())
            .is_err());
        assert!(mock_err.written().is_empty(), "invalid samplerate must not transmit commands");

        let mut mock_ok = MockSerial::new(vec![
            MockAction::Data(b"1ALS".to_vec()),
            MockAction::Data(vec![7, 6, 5, 4, 3, 2, 1, 0]),
        ]);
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
    fn readiness_retry_recovers_after_initial_silence_and_reports_waiting_progress() {
        let ident = jtagulator_identity();
        // Simulate JTAGulator mid-boot: 2 timeouts on attempt 1, then responds "1ALS" on attempt 2,
        // followed by 4 samples (12 wire bytes for 24ch).
        let wire_samples: Vec<u8> = (0u8..4)
            .rev()
            .flat_map(|i| [i, 0x20 + i, 0x30 + i])
            .collect();
        let mut mock = MockSerial::new(vec![
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Data(b"1ALS".to_vec()),
            MockAction::Data(wire_samples),
        ]);
        let mut driver = SumpDriver::new("/dev/cu.usbserial-JT01".into(), 115_200, ident);
        driver.set_sample_limit(4);

        let mut timeouts = fast_timeouts();
        timeouts.ready_timeout = Duration::from_millis(400);
        timeouts.ready_attempt_timeout = Duration::from_millis(35);
        timeouts.ready_retry_delay = Duration::from_millis(5);

        let messages = Mutex::new(Vec::new());
        let mut captured = Vec::new();
        let stop = AtomicBool::new(false);
        driver
            .acquire_with_io(
                &mut mock,
                1_000_000,
                &mut |b| {
                    captured.extend_from_slice(b);
                    true
                },
                &stop,
                &|m| messages.lock().push(m.to_string()),
                timeouts,
            )
            .expect("capture should succeed once SUMP replies on retry");

        assert_eq!(captured.len(), 4 * 4);
        assert_eq!(read_sample(&captured, 4, 0), 0x0030_2000);
        assert_eq!(read_sample(&captured, 4, 3), 0x0033_2303);
        let msgs = messages.lock();
        assert!(
            msgs.iter().any(|m| m == "Waiting for JTAGulator (SUMP ready)…"),
            "expected readiness wait progress, got: {msgs:?}"
        );
    }

    #[test]
    fn readiness_polling_is_stoppable() {
        let ident = jtagulator_identity();
        let mut mock = MockSerial::new(vec![
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
        ]);
        let mut driver = SumpDriver::new("/dev/cu.usbserial-JT01".into(), 115_200, ident);
        driver.set_sample_limit(4);

        let mut timeouts = fast_timeouts();
        timeouts.ready_timeout = Duration::from_secs(5);
        timeouts.ready_attempt_timeout = Duration::from_millis(30);
        timeouts.ready_retry_delay = Duration::from_millis(5);

        let stop = AtomicBool::new(false);
        let t0 = Instant::now();
        let res = driver.acquire_with_io(
            &mut mock,
            1_000_000,
            &mut |_| true,
            &stop,
            &|m| {
                if m.contains("SUMP ready") {
                    stop.store(true, Ordering::Relaxed);
                }
            },
            timeouts,
        );
        assert!(res.is_ok(), "stopped readiness wait should return Ok(())");
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "readiness polling should abort promptly on stop"
        );
    }

    #[test]
    fn probe_retries_through_initial_boot_silence_or_banner() {
        let mut mock = MockSerial::new(vec![
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Data(b"1ALS".to_vec()),
            MockAction::Data(jtagulator_metadata_bytes()),
        ]);
        let mut timeouts = fast_timeouts();
        timeouts.id_timeout = Duration::from_millis(35);
        timeouts.probe_attempts = 3;
        timeouts.probe_retry_delay = Duration::from_millis(5);

        let ident = probe_serial_with_timeouts(
            &mut mock,
            "/dev/cu.usbserial-JT01",
            115_200,
            timeouts,
        )
        .expect("probe should recover on retry");
        assert_eq!(ident.name, "JTAGulator");
        assert_eq!(ident.channels, 24);
    }

    #[test]
    fn triggered_sump_rearms_on_same_port_until_second_shot_triggers() {
        use crate::capture::Capture;
        use crate::trigger::{Condition, Feeder, TriggerTerm};
        use std::sync::Arc;

        let ident = SumpIdentity {
            id_code: *b"1ALS",
            name: "JTAGulator".into(),
            fpga_version: None,
            ancillary_version: None,
            channels: 8,
            sample_memory_bytes: Some(8),
            dynamic_memory_bytes: None,
            max_samples: 8,
            max_samplerate: 1_200_000,
            protocol_version: Some(2),
        };

        // Shot 1: 8 idle low samples (no rising edge).
        let shot1_wire = vec![0u8; 8];
        // Shot 2 (newest-first on wire): oldest samples [0, 0, 1, 1, 1, 1, 1, 1] -> rising edge at index 2.
        // With sample_limit = 8 and pretrigger = 0.25 (2 pre-trigger samples),
        // shot 2 provides 2 pre + 6 post = 8 samples, completing the capture on shot 2!
        let shot2_wire = vec![1u8, 1, 1, 1, 1, 1, 0, 0];

        let mut mock = MockSerial::new(vec![
            MockAction::Data(b"1ALS".to_vec()),
            MockAction::Data(shot1_wire),
            MockAction::Data(shot2_wire),
        ]);

        let cap = Arc::new(Capture::new(1_000_000, 8));
        let terms = [TriggerTerm {
            channel: 0,
            condition: Condition::Rising,
        }];
        let mut feeder = Feeder::new(cap.clone(), 1, 8, &terms, 0.25, 0);

        let mut driver = SumpDriver::new("/dev/cu.usbserial-JT01".into(), 115_200, ident);
        driver.set_sample_limit(8);
        driver.set_trigger_armed(true);

        let messages = Mutex::new(Vec::new());
        let stop = AtomicBool::new(false);
        driver
            .acquire_with_io(
                &mut mock,
                1_000_000,
                &mut |chunk| feeder.push(chunk),
                &stop,
                &|m| messages.lock().push(m.to_string()),
                fast_timeouts(),
            )
            .expect("triggered capture should succeed on shot 2");

        // Verify readiness happened once (6 bytes) + two 31-byte capture shots on the SAME port.
        assert_eq!(mock.written().len(), 6 + 31 * 2);
        let snap = cap.snapshot();
        assert_eq!(snap.len, 8, "triggered capture should write all 8 samples");
        assert_eq!(snap.meta.trigger, Some(2));
        assert_eq!(snap.get(1) & 1, 0);
        assert_eq!(snap.get(2) & 1, 1);
        assert!(
            messages
                .lock()
                .iter()
                .any(|m| m == "Waiting for trigger on JTAGulator…"),
            "expected trigger waiting progress message"
        );

        // Verify triggered loop also stops cleanly on `stop` without firing.
        let mut mock_stop = MockSerial::new(vec![
            MockAction::Data(b"1ALS".to_vec()),
            MockAction::Data(vec![0u8; 8]),
            MockAction::Data(vec![0u8; 8]),
        ]);
        let stop2 = AtomicBool::new(false);
        let mut shots_seen = 0usize;
        let res = driver.acquire_with_io(
            &mut mock_stop,
            1_000_000,
            &mut |_chunk| {
                shots_seen += 1;
                stop2.store(true, Ordering::Relaxed);
                true
            },
            &stop2,
            &|_| {},
            fast_timeouts(),
        );
        assert!(res.is_ok());
        assert_eq!(shots_seen, 1, "triggered loop should exit cleanly once stop is set");
    }

    #[cfg(unix)]
    #[test]
    fn clear_hupcl_on_fd_clears_hupcl_bit_on_real_pty() {
        use std::ffi::CStr;

        // Allocate a real POSIX pseudo-terminal pair so tcgetattr/tcsetattr execute in the OS kernel.
        let master = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) };
        assert!(master >= 0, "posix_openpt failed: {}", io::Error::last_os_error());

        struct FdGuard(libc::c_int);
        impl Drop for FdGuard {
            fn drop(&mut self) {
                unsafe {
                    libc::close(self.0);
                }
            }
        }
        let _master_guard = FdGuard(master);

        assert_eq!(unsafe { libc::grantpt(master) }, 0, "grantpt failed");
        assert_eq!(unsafe { libc::unlockpt(master) }, 0, "unlockpt failed");

        let slave_name_ptr = unsafe { libc::ptsname(master) };
        assert!(!slave_name_ptr.is_null(), "ptsname returned null");
        let slave_path = unsafe { CStr::from_ptr(slave_name_ptr) };

        let slave = unsafe { libc::open(slave_path.as_ptr(), libc::O_RDWR | libc::O_NOCTTY) };
        assert!(slave >= 0, "open slave pty failed: {}", io::Error::last_os_error());
        let _slave_guard = FdGuard(slave);

        // Explicitly set HUPCL before testing so the precondition holds on both macOS and Linux.
        let mut t = std::mem::MaybeUninit::<libc::termios>::zeroed();
        assert_eq!(unsafe { libc::tcgetattr(slave, t.as_mut_ptr()) }, 0);
        let mut t = unsafe { t.assume_init() };
        t.c_cflag |= libc::HUPCL;
        assert_eq!(unsafe { libc::tcsetattr(slave, libc::TCSANOW, &t) }, 0);

        let res = clear_hupcl_on_fd(slave).expect("clear_hupcl_on_fd should succeed");
        assert_ne!(
            res.c_cflag_before & (libc::HUPCL as u64),
            0,
            "HUPCL should be set before clearing (c_cflag_before=0x{:x})",
            res.c_cflag_before
        );
        assert_eq!(
            res.c_cflag_after & (libc::HUPCL as u64),
            0,
            "HUPCL must be cleared after tcsetattr (c_cflag_after=0x{:x})",
            res.c_cflag_after
        );
        assert!(res.hupcl_cleared);

        // Re-verify directly via kernel tcgetattr.
        let mut check = std::mem::MaybeUninit::<libc::termios>::zeroed();
        assert_eq!(unsafe { libc::tcgetattr(slave, check.as_mut_ptr()) }, 0);
        let check = unsafe { check.assume_init() };
        assert_eq!(check.c_cflag & libc::HUPCL, 0);
    }

    #[test]
    fn non_sump_device_info_omits_optional_serial_fields_in_json() {
        let demo_json = serde_json::to_value(crate::devices::demo::info()).unwrap();
        let obj = demo_json.as_object().unwrap();
        assert!(!obj.contains_key("maxSamples"));
        assert!(!obj.contains_key("portName"));
        assert!(!obj.contains_key("baudRate"));
        assert!(!obj.contains_key("vid"));
        assert!(!obj.contains_key("pid"));
        assert!(!obj.contains_key("serialNumber"));
        assert!(!obj.contains_key("paired"));
    }
}
