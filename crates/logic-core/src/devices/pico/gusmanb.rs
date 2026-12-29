//! Native driver for Raspberry Pi Pico / Pico 2 boards running Dr. Gusman's
//! `gusmanb/logicanalyzer` V6.0+ firmware over USB CDC serial (`1209:3020` or
//! Raspberry Pi Pico SDK USB CDC).
//!
//! Wire protocol (`Firmware/LogicAnalyzer_V2`):
//! - Binary host -> device framing:
//!   - Start: `0x55 0xAA`
//!   - Payload: any byte `b` in `{0x55, 0xAA, 0xF0}` is escaped as `[0xF0, b ^ 0xF0]`.
//!   - Stop: `0xAA 0x55`
//! - Identify (`cmd = 0x00`): framed `[0x55, 0xAA, 0x00, 0xAA, 0x55]`.
//!   Device replies with 5 `\n`-terminated ASCII lines:
//!   1. `LOGIC_ANALYZER_<BOARD>_V<major>_<minor>` (minimum `V6_0`)
//!   2. `FREQ:<max_hz>`
//!   3. `BLASTFREQ:<blast_hz>`
//!   4. `BUFFER:<buffer_bytes>`
//!   5. `CHANNELS:<channel_count>`
//! - Start capture (`cmd = 0x01` + C-aligned `CAPTURE_REQUEST` struct):
//!   - V6.0..V6.4 layout: 48 bytes (`channels[24]`, `loopCount: u8`).
//!   - V6.5+ layout: 56 bytes (`channels[32]`, `loopCount: u16 LE`).
//!   - Device replies `"CAPTURE_STARTED\n"` (or `"CAPTURE_ERROR\n"`).
//!   - Once triggered and captured into RAM, device transmits:
//!     - `length: u32 LE` (number of captured samples)
//!     - `length * bytes_per_sample` raw little-endian sample bytes (1B/2B/4B)
//!     - `stamps_len: u8` (and if `stamps_len > 1`, `stamps_len * 4` bytes of `u32 LE` timestamps)
//! - Cancel active capture: send a single byte `0xFF` (harmlessly ignored when idle).

use super::{
    disconnect_message, is_disconnect_error, is_timeout_error, open_real_serial, ActivePortGuard, DeviceInfo, Driver,
    SerialIo,
};
use crate::capture::{unitsize_for_channels, MAX_CHANNELS};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const DRIVER_NAME: &str = "gusmanb";
pub const ID_PREFIX: &str = "pico:gusmanb:";

pub const FRAME_START: [u8; 2] = [0x55, 0xAA];
pub const FRAME_STOP: [u8; 2] = [0xAA, 0x55];
pub const FRAME_ESCAPE: u8 = 0xF0;

pub const CMD_IDENTIFY: u8 = 0x00;
pub const CMD_CAPTURE: u8 = 0x01;
pub const BYTE_CANCEL: u8 = 0xFF;

pub const TRIGGER_TYPE_SIMPLE: u8 = 0;
pub const TRIGGER_TYPE_BLAST: u8 = 3;

const MIN_MAJOR_VERSION: u32 = 6;
const READ_SLICE: Duration = Duration::from_millis(50);
const PROBE_TIMEOUT: Duration = Duration::from_millis(400);
const START_REPLY_TIMEOUT: Duration = Duration::from_secs(5);
const DATA_STALL_TIMEOUT: Duration = Duration::from_secs(5);
/// Firmware's main loop sleeps up to 2 s (LED blink cycle) + 200 ms transfer
/// sleeps before streaming a completed RAM buffer; allow 3.5 s grace on top of
/// the expected burst capture time before trying the opposite trigger polarity.
const POLARITY_FLIP_GRACE: Duration = Duration::from_millis(3_500);
const CANCEL_SETTLE: Duration = Duration::from_millis(1_100);
const DEFAULT_TARGET_SAMPLERATE: u64 = 10_000_000;

const STANDARD_SAMPLERATES: &[u64] = &[
    5_000,
    10_000,
    20_000,
    50_000,
    100_000,
    200_000,
    250_000,
    500_000,
    1_000_000,
    2_000_000,
    4_000_000,
    5_000_000,
    10_000_000,
    20_000_000,
    25_000_000,
    50_000_000,
    100_000_000,
    120_000_000,
    200_000_000,
];

/// Sample packing mode reported in `CAPTURE_REQUEST.captureMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CaptureMode {
    Channels8 = 0,
    Channels16 = 1,
    Channels24 = 2,
}

impl CaptureMode {
    pub fn for_channels(channels: usize) -> Self {
        if channels <= 8 {
            Self::Channels8
        } else if channels <= 16 {
            Self::Channels16
        } else {
            Self::Channels24
        }
    }

    pub fn bytes_per_sample(self) -> usize {
        match self {
            Self::Channels8 => 1,
            Self::Channels16 => 2,
            Self::Channels24 => 4,
        }
    }

    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Probed identity of a `gusmanb/logicanalyzer` Pico board.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GusmanbIdentity {
    pub version_string: String,
    pub board: String,
    pub major: u32,
    pub minor: u32,
    pub max_freq: u64,
    pub blast_freq: u64,
    pub buffer_size: usize,
    pub channels: usize,
}

impl GusmanbIdentity {
    pub fn effective_channels(&self) -> usize {
        self.channels.min(MAX_CHANNELS).min(24)
    }

    /// Minimum supported normal sample rate (PIO 16-bit integer clock divider limit).
    pub fn min_freq(&self) -> u64 {
        (self.max_freq.saturating_mul(2)).div_ceil(65_535).max(1)
    }

    pub fn supported_samplerates(&self) -> (Vec<u64>, u64) {
        supported_samplerates(self.max_freq, self.blast_freq)
    }

    pub fn validate_samplerate(&self, samplerate: u64) -> Result<bool, String> {
        let min = self.min_freq();
        if samplerate >= min && samplerate <= self.max_freq {
            Ok(false) // normal mode
        } else if self.blast_freq > self.max_freq && samplerate == self.blast_freq {
            Ok(true) // blast mode
        } else {
            Err(format!("Unsupported sample rate {samplerate}"))
        }
    }

    pub fn display_name(&self) -> String {
        let hw = match self.board.as_str() {
            "PICO_2" => "Raspberry Pi Pico 2",
            "PICO" => "Raspberry Pi Pico",
            "W" | "WIFI" => "Raspberry Pi Pico W",
            "ZERO" => "RP2040-Zero",
            other if !other.is_empty() => other,
            _ => "Raspberry Pi Pico",
        };
        format!("{hw} (gusmanb V{}.{})", self.major, self.minor)
    }

    pub fn to_device_info(&self, port_name: &str) -> DeviceInfo {
        let (samplerates, default_samplerate) = self.supported_samplerates();
        DeviceInfo {
            id: format!("{ID_PREFIX}{port_name}"),
            name: self.display_name(),
            driver: DRIVER_NAME.to_string(),
            channels: self.effective_channels(),
            samplerates,
            default_samplerate,
            note: Some(format!("USB serial ({port_name})")),
            missing_firmware: None,
            needs_winusb_driver: false,
            voltage_threshold: None,
            max_samples: None,
            port_name: None,
            baud_rate: None,
            vid: None,
            pid: None,
            serial_number: None,
            paired: None,
        }
    }
}

/// Compute `(samplerates, default_samplerate)` from a `gusmanb` board's
/// `FREQ` and `BLASTFREQ` capabilities.
pub fn supported_samplerates(max_freq: u64, blast_freq: u64) -> (Vec<u64>, u64) {
    let min_freq = (max_freq.saturating_mul(2)).div_ceil(65_535).max(1);
    let mut rates: Vec<u64> = STANDARD_SAMPLERATES
        .iter()
        .copied()
        .filter(|&r| r >= min_freq && r <= max_freq)
        .collect();
    if max_freq >= min_freq && !rates.contains(&max_freq) {
        rates.push(max_freq);
    }
    if blast_freq > max_freq && !rates.contains(&blast_freq) {
        rates.push(blast_freq);
    }
    rates.sort_unstable();
    rates.dedup();
    if rates.is_empty() {
        rates.push(max_freq.max(1));
    }
    let default = rates
        .iter()
        .copied()
        .filter(|&r| r <= DEFAULT_TARGET_SAMPLERATE && r <= max_freq)
        .max()
        .unwrap_or(rates[0]);
    (rates, default)
}

/// Frame and escape a binary payload per `gusmanb/logicanalyzer` protocol.
pub fn encode_packet(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 8);
    out.extend_from_slice(&FRAME_START);
    for &b in payload {
        if b == 0x55 || b == 0xAA || b == FRAME_ESCAPE {
            out.push(FRAME_ESCAPE);
            out.push(b ^ FRAME_ESCAPE);
        } else {
            out.push(b);
        }
    }
    out.extend_from_slice(&FRAME_STOP);
    out
}

/// Unframe and unescape a binary packet (used for protocol verification & tests).
pub fn decode_packet(frame: &[u8]) -> Result<Vec<u8>, String> {
    if frame.len() < 4 || frame[..2] != FRAME_START || frame[frame.len() - 2..] != FRAME_STOP {
        return Err("Invalid gusmanb packet framing".to_string());
    }
    let body = &frame[2..frame.len() - 2];
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if body[i] == FRAME_ESCAPE {
            if i + 1 >= body.len() {
                return Err("Truncated escape sequence in gusmanb packet".to_string());
            }
            out.push(body[i + 1] ^ FRAME_ESCAPE);
            i += 2;
        } else {
            out.push(body[i]);
            i += 1;
        }
    }
    Ok(out)
}

/// Parse the 5-line response to `gusmanb` identify command (`0x00`).
pub fn parse_identify_lines(lines: &[&str]) -> Result<GusmanbIdentity, String> {
    if lines.len() < 5 {
        return Err(format!("Expected 5 gusmanb identify lines, got {}", lines.len()));
    }
    let ver_line = lines[0].trim();
    let (board, major, minor) = parse_version_line(ver_line)?;
    if major < MIN_MAJOR_VERSION {
        return Err(format!(
            "Unsupported gusmanb firmware version V{major}.{minor} (minimum V{MIN_MAJOR_VERSION}.0)"
        ));
    }

    let max_freq: u64 = parse_prefixed_u64(lines[1], "FREQ:")?;
    let blast_freq: u64 = parse_prefixed_u64(lines[2], "BLASTFREQ:")?;
    let buffer_size: usize = parse_prefixed_u64(lines[3], "BUFFER:")? as usize;
    let channels: usize = parse_prefixed_u64(lines[4], "CHANNELS:")? as usize;

    if max_freq == 0 || blast_freq == 0 {
        return Err("Invalid zero frequency in gusmanb identify response".to_string());
    }
    if buffer_size < 16 {
        return Err(format!("Invalid buffer size {buffer_size} in gusmanb identify response"));
    }
    if channels == 0 || channels > 32 {
        return Err(format!("Unsupported gusmanb channel count: {channels}"));
    }

    Ok(GusmanbIdentity {
        version_string: ver_line.to_string(),
        board,
        major,
        minor,
        max_freq,
        blast_freq,
        buffer_size,
        channels,
    })
}

fn parse_version_line(line: &str) -> Result<(String, u32, u32), String> {
    // Match `...V<major>_<minor>` at end of version line (same pattern as VersionValidator.cs).
    let v_idx = line
        .rfind('V')
        .ok_or_else(|| format!("Invalid gusmanb version string: {line:?}"))?;
    let ver_part = &line[v_idx + 1..];
    let (maj_s, min_s) = ver_part
        .split_once('_')
        .ok_or_else(|| format!("Invalid gusmanb version suffix: {line:?}"))?;
    if maj_s.is_empty()
        || min_s.is_empty()
        || !maj_s.bytes().all(|b| b.is_ascii_digit())
        || !min_s.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!("Invalid gusmanb version numbers: {line:?}"));
    }
    let major: u32 = maj_s
        .parse()
        .map_err(|_| format!("Invalid gusmanb major version: {line:?}"))?;
    let minor: u32 = min_s
        .parse()
        .map_err(|_| format!("Invalid gusmanb minor version: {line:?}"))?;

    let prefix = line[..v_idx].trim_end_matches('_');
    let board = prefix
        .strip_prefix("LOGIC_ANALYZER_")
        .unwrap_or("")
        .to_string();

    Ok((board, major, minor))
}

fn parse_prefixed_u64(line: &str, prefix: &str) -> Result<u64, String> {
    let trimmed = line.trim();
    let val = trimmed
        .strip_prefix(prefix)
        .ok_or_else(|| format!("Expected {prefix} line, got {trimmed:?}"))?;
    val.parse::<u64>()
        .map_err(|_| format!("Invalid integer in {trimmed:?}"))
}

/// Host -> device `CAPTURE_REQUEST` parameters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureRequest {
    pub trigger_type: u8,
    pub trigger: u8,
    pub inverted_or_count: u8,
    pub trigger_value: u16,
    pub channels: Vec<u8>,
    pub frequency: u32,
    pub pre_samples: u32,
    pub post_samples: u32,
    pub loop_count: u16,
    pub measure: u8,
    pub capture_mode: CaptureMode,
}

impl CaptureRequest {
    /// Build a burst request covering all `0..channel_count` channels.
    pub fn build_burst(
        channel_count: usize,
        samplerate: u64,
        max_samples: usize,
        blast: bool,
        inverted: bool,
    ) -> Result<Self, String> {
        let mode = CaptureMode::for_channels(channel_count);
        if max_samples < 4 {
            return Err("Pico buffer too small for capture".to_string());
        }
        let channels: Vec<u8> = (0..channel_count).map(|c| c as u8).collect();
        let (trigger_type, pre_samples, post_samples) = if blast {
            (TRIGGER_TYPE_BLAST, 0u32, max_samples as u32)
        } else {
            // Firmware requires preSamples >= 2, postSamples >= 2, pre + post <= maxSamples.
            (TRIGGER_TYPE_SIMPLE, 2u32, (max_samples - 2) as u32)
        };
        Ok(Self {
            trigger_type,
            trigger: 0, // D0
            inverted_or_count: u8::from(inverted),
            trigger_value: 0,
            channels,
            frequency: samplerate as u32,
            pre_samples,
            post_samples,
            loop_count: 0,
            measure: 0,
            capture_mode: mode,
        })
    }

    /// Serialize to exact 48-byte C-aligned `CAPTURE_REQUEST` layout for V6.0..V6.4.
    pub fn encode_v6_0(&self) -> [u8; 48] {
        let mut buf = [0u8; 48];
        buf[0] = self.trigger_type;
        buf[1] = self.trigger;
        buf[2] = self.inverted_or_count;
        // buf[3] = 0 (2-byte alignment padding for uint16_t triggerValue)
        buf[4..6].copy_from_slice(&self.trigger_value.to_le_bytes());
        let ch_len = self.channels.len().min(24);
        buf[6..6 + ch_len].copy_from_slice(&self.channels[..ch_len]);
        buf[30] = ch_len as u8;
        // buf[31] = 0 (4-byte alignment padding for uint32_t frequency)
        buf[32..36].copy_from_slice(&self.frequency.to_le_bytes());
        buf[36..40].copy_from_slice(&self.pre_samples.to_le_bytes());
        buf[40..44].copy_from_slice(&self.post_samples.to_le_bytes());
        buf[44] = self.loop_count.min(u8::MAX as u16) as u8;
        buf[45] = self.measure;
        buf[46] = self.capture_mode.as_u8();
        // buf[47] = 0 (tail alignment padding to 48 bytes)
        buf
    }

    /// Serialize to exact 56-byte C-aligned `CAPTURE_REQUEST` layout for V6.5+.
    pub fn encode_v6_5(&self) -> [u8; 56] {
        let mut buf = [0u8; 56];
        buf[0] = self.trigger_type;
        buf[1] = self.trigger;
        buf[2] = self.inverted_or_count;
        // buf[3] = 0 (2-byte alignment padding for uint16_t triggerValue)
        buf[4..6].copy_from_slice(&self.trigger_value.to_le_bytes());
        let ch_len = self.channels.len().min(32);
        buf[6..6 + ch_len].copy_from_slice(&self.channels[..ch_len]);
        buf[38] = ch_len as u8;
        // buf[39] = 0 (4-byte alignment padding for uint32_t frequency)
        buf[40..44].copy_from_slice(&self.frequency.to_le_bytes());
        buf[44..48].copy_from_slice(&self.pre_samples.to_le_bytes());
        buf[48..52].copy_from_slice(&self.post_samples.to_le_bytes());
        buf[52..54].copy_from_slice(&self.loop_count.to_le_bytes());
        buf[54] = self.measure;
        buf[55] = self.capture_mode.as_u8();
        buf
    }

    /// Serialize framed `[0x55, 0xAA, 0x01, <struct>, 0xAA, 0x55]` for `(major, minor)`.
    pub fn encode_packet_for_version(&self, major: u32, minor: u32) -> Vec<u8> {
        let mut payload = Vec::with_capacity(57);
        payload.push(CMD_CAPTURE);
        if (major, minor) >= (6, 5) {
            payload.extend_from_slice(&self.encode_v6_5());
        } else {
            payload.extend_from_slice(&self.encode_v6_0());
        }
        encode_packet(&payload)
    }
}

/// Unpack raw little-endian `gusmanb` sample bytes into Edgewise's packed
/// little-endian sample format (`unitsize_for_channels(channels)`), masking out
/// unused high bits.
///
/// `raw.len()` must be a multiple of `mode.bytes_per_sample()`.
pub fn unpack_samples(raw: &[u8], mode: CaptureMode, channels: usize, out: &mut Vec<u8>) {
    let bps = mode.bytes_per_sample();
    let unitsize = unitsize_for_channels(channels);
    let mask: u32 = if channels >= 32 { u32::MAX } else { (1u32 << channels) - 1 };
    let count = raw.len() / bps;
    out.clear();
    out.reserve(count * unitsize);

    for chunk in raw.chunks_exact(bps) {
        let val = match mode {
            CaptureMode::Channels8 => (chunk[0] as u32) & mask,
            CaptureMode::Channels16 => (u16::from_le_bytes([chunk[0], chunk[1]]) as u32) & mask,
            CaptureMode::Channels24 => u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) & mask,
        };
        match unitsize {
            1 => out.push(val as u8),
            2 => out.extend_from_slice(&(val as u16).to_le_bytes()),
            4 => out.extend_from_slice(&val.to_le_bytes()),
            _ => unreachable!("gusmanb channels <= 32 always has unitsize 1, 2, or 4"),
        }
    }
}

/// Read one `\n`-terminated line from `port` without over-reading past `\n`
/// (critical because binary capture data immediately follows `"CAPTURE_STARTED\n"`).
fn read_line_exact(
    port: &mut dyn SerialIo,
    stop: Option<&AtomicBool>,
    timeout: Duration,
) -> Result<Option<String>, io::Error> {
    let deadline = Instant::now() + timeout;
    let mut line = Vec::with_capacity(64);
    let mut byte = [0u8; 1];

    loop {
        if let Some(s) = stop {
            if s.load(Ordering::Relaxed) {
                return Ok(None);
            }
        }
        match port.read(&mut byte) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF")),
            Ok(_) => {
                if byte[0] == b'\n' {
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
                }
                if line.len() >= 256 {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "Line too long"));
                }
                line.push(byte[0]);
            }
            Err(e) if is_timeout_error(&e) => {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "Timed out reading line"));
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// Probe an already-open serial port for `gusmanb/logicanalyzer` V6+ firmware.
pub fn probe_serial(port: &mut dyn SerialIo) -> Option<GusmanbIdentity> {
    let _ = port.set_timeout(READ_SLICE);
    let _ = port.clear_input();
    let pkt = encode_packet(&[CMD_IDENTIFY]);
    if port.write_all(&pkt).is_err() || port.flush().is_err() {
        return None;
    }

    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mut lines = Vec::with_capacity(5);
    for _ in 0..5 {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return None;
        }
        match read_line_exact(port, None, rem) {
            Ok(Some(line)) => lines.push(line),
            _ => return None,
        }
    }

    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    parse_identify_lines(&refs).ok()
}

/// Read exactly `buf.len()` bytes while checking `stop` and an overall deadline.
enum ExactRead {
    Complete,
    Stopped,
    TimedOut,
}

fn read_exact_stoppable(
    port: &mut dyn SerialIo,
    buf: &mut [u8],
    stop: &AtomicBool,
    timeout: Duration,
) -> Result<ExactRead, io::Error> {
    let deadline = Instant::now() + timeout;
    let mut pos = 0;
    while pos < buf.len() {
        if stop.load(Ordering::Relaxed) {
            return Ok(ExactRead::Stopped);
        }
        match port.read(&mut buf[pos..]) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF")),
            Ok(n) => pos += n,
            Err(e) if is_timeout_error(&e) => {
                if Instant::now() >= deadline {
                    return Ok(ExactRead::TimedOut);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(ExactRead::Complete)
}

fn send_cancel(port: &mut dyn SerialIo, settle: Duration) {
    let _ = port.write_all(&[BYTE_CANCEL]);
    let _ = port.flush();
    if !settle.is_zero() {
        // Drain any stale bytes during the settle window without blocking hard.
        let deadline = Instant::now() + settle;
        let mut tmp = [0u8; 256];
        while Instant::now() < deadline {
            match port.read(&mut tmp) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) if is_timeout_error(&e) => {}
                Err(_) => break,
            }
        }
    }
    let _ = port.clear_input();
}

/// Tunable timeouts for [`acquire_with_io`] so unit tests run instantaneously.
#[derive(Clone, Copy, Debug)]
pub struct GusmanbTimeouts {
    pub start_reply: Duration,
    pub polarity_flip_grace: Duration,
    pub cancel_settle: Duration,
    pub data_stall: Duration,
}

impl Default for GusmanbTimeouts {
    fn default() -> Self {
        Self {
            start_reply: START_REPLY_TIMEOUT,
            polarity_flip_grace: POLARITY_FLIP_GRACE,
            cancel_settle: CANCEL_SETTLE,
            data_stall: DATA_STALL_TIMEOUT,
        }
    }
}

/// Choose burst sample count for `samplerate` so low-rate captures stay
/// responsive (~250 ms per burst instead of waiting tens of seconds to fill
/// 128–384 KiB) while high-rate and blast captures use the full RAM buffer.
pub fn chunk_samples_for_rate(max_samples: usize, samplerate: u64, blast: bool) -> usize {
    if blast || max_samples <= 64 {
        return max_samples;
    }
    let quarter_sec = (samplerate / 4) as usize;
    quarter_sec.clamp(64.min(max_samples), max_samples)
}

/// Run a `gusmanb/logicanalyzer` capture over any [`SerialIo`] transport.
pub fn acquire_with_io(
    port: &mut dyn SerialIo,
    identity: &GusmanbIdentity,
    samplerate: u64,
    sink: &mut dyn FnMut(&[u8]) -> bool,
    stop: &AtomicBool,
    progress: &dyn Fn(&str),
    timeouts: GusmanbTimeouts,
) -> Result<(), String> {
    let blast = identity.validate_samplerate(samplerate)?;
    let channels = identity.effective_channels();
    let mode = CaptureMode::for_channels(channels);
    let bps = mode.bytes_per_sample();
    let max_samples = identity.buffer_size / bps;
    if max_samples < 4 {
        return Err("Pico buffer size too small for capture".to_string());
    }
    let burst_samples = chunk_samples_for_rate(max_samples, samplerate, blast);

    let _ = port.set_timeout(READ_SLICE);
    let _ = port.clear_input();

    let mut total_samples: u64 = 0;
    // Start with inverted=true (NEGATIVE_CAPTURE: fires immediately when D0 is LOW).
    // If D0 is stuck HIGH, we cancel once and flip to inverted=false (POSITIVE_CAPTURE).
    let mut inverted = true;
    let mut raw_buf = [0u8; 4096];
    let mut unpacked = Vec::with_capacity(4096);

    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }

        let mut flipped_this_burst = false;
        let sample_count: usize;

        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }

            if total_samples == 0 {
                progress("Capturing on Pico (gusmanb)…");
            }

            let req = CaptureRequest::build_burst(channels, samplerate, burst_samples, blast, inverted)?;
            let pkt = req.encode_packet_for_version(identity.major, identity.minor);
            port.write_all(&pkt).map_err(|e| {
                if is_disconnect_error(&e) {
                    disconnect_message(total_samples)
                } else {
                    format!("Failed to send gusmanb capture request: {e}")
                }
            })?;
            port.flush().map_err(|e| {
                if is_disconnect_error(&e) {
                    disconnect_message(total_samples)
                } else {
                    format!("Failed to flush gusmanb capture request: {e}")
                }
            })?;

            // Wait for "CAPTURE_STARTED\n" or "CAPTURE_ERROR\n".
            match read_line_exact(port, Some(stop), timeouts.start_reply) {
                Ok(None) => {
                    send_cancel(port, Duration::ZERO);
                    return Ok(());
                }
                Ok(Some(line)) if line == "CAPTURE_STARTED" => {}
                Ok(Some(line)) if line == "CAPTURE_ERROR" => {
                    return Err(format!(
                        "Pico (gusmanb) rejected capture settings at {samplerate} Hz (CAPTURE_ERROR)"
                    ));
                }
                Ok(Some(other)) => {
                    return Err(format!("Unexpected response from gusmanb Pico: {other:?}"));
                }
                Err(e) if is_timeout_error(&e) => {
                    return Err(if total_samples == 0 {
                        "Timed out waiting for gusmanb Pico to start capture.".to_string()
                    } else {
                        crate::devices::stall_message(total_samples, " (timed out starting next burst)")
                    });
                }
                Err(e) => {
                    if is_disconnect_error(&e) || e.kind() == io::ErrorKind::UnexpectedEof {
                        return Err(disconnect_message(total_samples));
                    }
                    return Err(format!("Serial error starting gusmanb capture: {e}"));
                }
            }

            // Expected burst capture duration + firmware's LED-loop grace period.
            let burst_secs = burst_samples as f64 / samplerate.max(1) as f64;
            let header_wait = Duration::from_secs_f64(burst_secs.min(30.0)) + timeouts.polarity_flip_grace;

            let mut len_bytes = [0u8; 4];
            match read_exact_stoppable(port, &mut len_bytes, stop, header_wait) {
                Ok(ExactRead::Complete) => {
                    let count = u32::from_le_bytes(len_bytes) as usize;
                    if count == 0 || count > max_samples {
                        return Err(format!(
                            "Invalid sample count {count} from gusmanb Pico (buffer max {max_samples})"
                        ));
                    }
                    sample_count = count;
                    break;
                }
                Ok(ExactRead::Stopped) => {
                    send_cancel(port, Duration::ZERO);
                    return Ok(());
                }
                Ok(ExactRead::TimedOut) => {
                    send_cancel(port, timeouts.cancel_settle);
                    if !flipped_this_burst {
                        // D0 was likely held in the opposite logic level; flip polarity and retry.
                        inverted = !inverted;
                        flipped_this_burst = true;
                        continue;
                    }
                    if total_samples > 0 {
                        return Err(crate::devices::stall_message(total_samples, " (capture timed out)"));
                    }
                    return Err("Pico (gusmanb) did not return capture data.".to_string());
                }
                Err(e) => {
                    if is_disconnect_error(&e) || e.kind() == io::ErrorKind::UnexpectedEof {
                        return Err(disconnect_message(total_samples));
                    }
                    return Err(format!("Serial error waiting for gusmanb data: {e}"));
                }
            }
        }

        // Stream `sample_count * bps` bytes in sample-aligned chunks.
        let mut remaining_bytes = sample_count * bps;
        let mut carry = [0u8; 4];
        let mut carry_len = 0usize;
        let mut sink_stopped = false;
        let mut last_read = Instant::now();

        while remaining_bytes > 0 {
            if stop.load(Ordering::Relaxed) {
                send_cancel(port, Duration::ZERO);
                return Ok(());
            }

            let want = remaining_bytes.min(raw_buf.len() - carry_len);
            if carry_len > 0 {
                raw_buf[..carry_len].copy_from_slice(&carry[..carry_len]);
            }
            match port.read(&mut raw_buf[carry_len..carry_len + want]) {
                Ok(0) => return Err(disconnect_message(total_samples)),
                Ok(n) => {
                    last_read = Instant::now();
                    remaining_bytes -= n;
                    let avail = carry_len + n;
                    let aligned = (avail / bps) * bps;
                    let rem = avail - aligned;
                    if rem > 0 {
                        carry[..rem].copy_from_slice(&raw_buf[aligned..avail]);
                    }
                    carry_len = rem;

                    if aligned > 0 && !sink_stopped {
                        unpack_samples(&raw_buf[..aligned], mode, channels, &mut unpacked);
                        total_samples += (aligned / bps) as u64;
                        if !sink(&unpacked) {
                            sink_stopped = true;
                        }
                    }
                }
                Err(e) if is_timeout_error(&e) => {
                    if last_read.elapsed() >= timeouts.data_stall {
                        send_cancel(port, Duration::ZERO);
                        return Err(crate::devices::stall_message(
                            total_samples,
                            " (serial transfer timed out)",
                        ));
                    }
                }
                Err(e) => {
                    if is_disconnect_error(&e) || e.kind() == io::ErrorKind::UnexpectedEof {
                        return Err(disconnect_message(total_samples));
                    }
                    return Err(crate::devices::stall_message(total_samples, &format!(" ({e})")));
                }
            }
        }

        // Drain the trailing timestamp block (`stamps_len: u8`, plus `stamps_len * 4` if > 1).
        let mut stamp_len_byte = [0u8; 1];
        match read_exact_stoppable(port, &mut stamp_len_byte, stop, timeouts.data_stall) {
            Ok(ExactRead::Complete) => {
                let stamp_len = stamp_len_byte[0] as usize;
                if stamp_len > 1 {
                    let mut stamp_buf = vec![0u8; stamp_len * 4];
                    match read_exact_stoppable(port, &mut stamp_buf, stop, timeouts.data_stall) {
                        Ok(ExactRead::Complete) => {}
                        Ok(ExactRead::Stopped) => return Ok(()),
                        Ok(ExactRead::TimedOut) => {
                            if sink_stopped {
                                return Ok(());
                            }
                            return Err(crate::devices::stall_message(
                                total_samples,
                                " (timed out reading burst timestamps)",
                            ));
                        }
                        Err(e) if is_disconnect_error(&e) || e.kind() == io::ErrorKind::UnexpectedEof => {
                            if sink_stopped {
                                return Ok(());
                            }
                            return Err(disconnect_message(total_samples));
                        }
                        Err(e) => {
                            if sink_stopped {
                                return Ok(());
                            }
                            return Err(crate::devices::stall_message(total_samples, &format!(" ({e})")));
                        }
                    }
                }
            }
            Ok(ExactRead::Stopped) => return Ok(()),
            Ok(ExactRead::TimedOut) => {
                if !sink_stopped {
                    return Err(crate::devices::stall_message(
                        total_samples,
                        " (timed out reading burst trailer)",
                    ));
                }
            }
            Err(e) if is_disconnect_error(&e) || e.kind() == io::ErrorKind::UnexpectedEof => {
                if !sink_stopped {
                    return Err(disconnect_message(total_samples));
                }
            }
            Err(e) => {
                if !sink_stopped {
                    return Err(crate::devices::stall_message(total_samples, &format!(" ({e})")));
                }
            }
        }

        if sink_stopped || stop.load(Ordering::Relaxed) {
            return Ok(());
        }
    }
}

/// Native [`Driver`] implementation for a `gusmanb/logicanalyzer` board on a serial port.
pub struct GusmanbDriver {
    port_name: String,
    identity: GusmanbIdentity,
}

impl GusmanbDriver {
    pub fn new(port_name: String, identity: GusmanbIdentity) -> Self {
        Self { port_name, identity }
    }
}

impl Driver for GusmanbDriver {
    fn channels(&self) -> usize {
        self.identity.effective_channels()
    }

    fn acquire(
        &mut self,
        samplerate: u64,
        sink: &mut dyn FnMut(&[u8]) -> bool,
        stop: &AtomicBool,
        progress: &dyn Fn(&str),
    ) -> Result<(), String> {
        let _guard = ActivePortGuard::enter(&self.port_name);
        let mut port = open_real_serial(&self.port_name, READ_SLICE)?;
        acquire_with_io(
            &mut port,
            &self.identity,
            samplerate,
            sink,
            stop,
            progress,
            GusmanbTimeouts::default(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{read_sample, Capture};
    use crate::devices::pico::mock_io::{MockAction, MockSerial};
    use crate::trigger::{Condition, Feeder, TriggerTerm};
    use std::sync::Arc;

    fn fast_timeouts() -> GusmanbTimeouts {
        GusmanbTimeouts {
            start_reply: Duration::from_millis(200),
            polarity_flip_grace: Duration::from_millis(60),
            cancel_settle: Duration::from_millis(10),
            data_stall: Duration::from_millis(200),
        }
    }

    #[test]
    fn encodes_and_decodes_framed_packets_with_escaping() {
        // ID command: payload [0x00] -> [0x55, 0xAA, 0x00, 0xAA, 0x55]
        let id_pkt = encode_packet(&[CMD_IDENTIFY]);
        assert_eq!(id_pkt, vec![0x55, 0xAA, 0x00, 0xAA, 0x55]);
        assert_eq!(decode_packet(&id_pkt).unwrap(), vec![0x00]);

        // Payload containing all three special bytes: 0x55, 0xAA, 0xF0
        let payload = vec![0x01, 0x55, 0xAA, 0xF0, 0x42];
        let framed = encode_packet(&payload);
        assert_eq!(
            framed,
            vec![
                0x55, 0xAA, // start
                0x01, // literal
                0xF0, 0xA5, // 0x55 ^ 0xF0 = 0xA5
                0xF0, 0x5A, // 0xAA ^ 0xF0 = 0x5A
                0xF0, 0x00, // 0xF0 ^ 0xF0 = 0x00
                0x42, // literal
                0xAA, 0x55, // stop
            ]
        );
        assert_eq!(decode_packet(&framed).unwrap(), payload);

        // Malformed frames rejected
        assert!(decode_packet(&[0x55, 0xAA, 0x00]).is_err());
        assert!(decode_packet(&[0x55, 0xAA, 0xF0, 0xAA, 0x55]).is_err());
    }

    #[test]
    fn parses_recorded_identify_fixtures_and_rejects_old_versions() {
        // Recorded Pico V6.0 fixture
        let pico_v6 = [
            "LOGIC_ANALYZER_PICO_V6_0",
            "FREQ:100000000",
            "BLASTFREQ:200000000",
            "BUFFER:131072",
            "CHANNELS:24",
        ];
        let id = parse_identify_lines(&pico_v6).unwrap();
        assert_eq!(id.board, "PICO");
        assert_eq!((id.major, id.minor), (6, 0));
        assert_eq!(id.max_freq, 100_000_000);
        assert_eq!(id.blast_freq, 200_000_000);
        assert_eq!(id.buffer_size, 131_072);
        assert_eq!(id.channels, 24);
        assert_eq!(id.display_name(), "Raspberry Pi Pico (gusmanb V6.0)");

        // Recorded Pico 2 Turbo V6.5 fixture
        let pico2 = [
            "LOGIC_ANALYZER_PICO_2_V6_5",
            "FREQ:200000000",
            "BLASTFREQ:400000000",
            "BUFFER:393216",
            "CHANNELS:24",
        ];
        let id2 = parse_identify_lines(&pico2).unwrap();
        assert_eq!(id2.board, "PICO_2");
        assert_eq!((id2.major, id2.minor), (6, 5));
        assert_eq!(id2.display_name(), "Raspberry Pi Pico 2 (gusmanb V6.5)");
        let (rates, default_rate) = id2.supported_samplerates();
        assert!(rates.contains(&200_000_000));
        assert!(rates.contains(&400_000_000));
        assert_eq!(default_rate, 10_000_000);
        assert_eq!(id2.validate_samplerate(10_000_000).unwrap(), false);
        assert_eq!(id2.validate_samplerate(400_000_000).unwrap(), true);
        assert!(id2.validate_samplerate(300_000_000).is_err());

        // Reject unsupported V5.x firmware
        let old = [
            "LOGIC_ANALYZER_PICO_V5_1",
            "FREQ:100000000",
            "BLASTFREQ:200000000",
            "BUFFER:131072",
            "CHANNELS:24",
        ];
        assert!(parse_identify_lines(&old).is_err());

        // Reject non-gusmanb reply
        let bad = ["SRPICO,A031D21,02", "x", "y", "z", "w"];
        assert!(parse_identify_lines(&bad).is_err());
    }

    #[test]
    fn serializes_capture_request_exact_c_layouts_v6_0_and_v6_5() {
        let req = CaptureRequest::build_burst(24, 10_000_000, 32_768, false, true).unwrap();

        // V6.0: 48 bytes total, exact offsets per Firmware/LogicAnalyzer_V2/LogicAnalyzer_Structs.h
        let v60 = req.encode_v6_0();
        assert_eq!(v60.len(), 48);
        assert_eq!(v60[0], TRIGGER_TYPE_SIMPLE);
        assert_eq!(v60[1], 0); // trigger channel D0
        assert_eq!(v60[2], 1); // inverted
        assert_eq!(v60[3], 0); // alignment pad
        assert_eq!(u16::from_le_bytes([v60[4], v60[5]]), 0);
        for ch in 0..24u8 {
            assert_eq!(v60[6 + ch as usize], ch);
        }
        assert_eq!(v60[30], 24); // channelCount
        assert_eq!(v60[31], 0); // alignment pad
        assert_eq!(u32::from_le_bytes(v60[32..36].try_into().unwrap()), 10_000_000);
        assert_eq!(u32::from_le_bytes(v60[36..40].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(v60[40..44].try_into().unwrap()), 32_766);
        assert_eq!(v60[44], 0); // loopCount u8
        assert_eq!(v60[45], 0); // measure
        assert_eq!(v60[46], CaptureMode::Channels24 as u8);
        assert_eq!(v60[47], 0); // tail pad

        // V6.5: 56 bytes total (channels[32], loopCount u16 LE)
        let v65 = req.encode_v6_5();
        assert_eq!(v65.len(), 56);
        assert_eq!(v65[38], 24);
        assert_eq!(u32::from_le_bytes(v65[40..44].try_into().unwrap()), 10_000_000);
        assert_eq!(u32::from_le_bytes(v65[44..48].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(v65[48..52].try_into().unwrap()), 32_766);
        assert_eq!(u16::from_le_bytes([v65[52], v65[53]]), 0);
        assert_eq!(v65[54], 0);
        assert_eq!(v65[55], CaptureMode::Channels24 as u8);

        // Framed round-trip verifies escaping of any 0x55/0xAA/0xF0 bytes inside struct
        let pkt = req.encode_packet_for_version(6, 0);
        let unframed = decode_packet(&pkt).unwrap();
        assert_eq!(unframed[0], CMD_CAPTURE);
        assert_eq!(&unframed[1..], &v60[..]);
    }

    #[test]
    fn unpacks_8ch_16ch_and_24ch_raw_samples_and_masks_unused_bits() {
        let mut out = Vec::new();

        // 8ch (1B -> 1B)
        unpack_samples(&[0x00, 0x5A, 0xFF], CaptureMode::Channels8, 8, &mut out);
        assert_eq!(out, vec![0x00, 0x5A, 0xFF]);

        // 16ch (2B LE -> 2B LE)
        unpack_samples(&[0x34, 0x12, 0xFF, 0xAB], CaptureMode::Channels16, 16, &mut out);
        assert_eq!(read_sample(&out, 2, 0), 0x1234);
        assert_eq!(read_sample(&out, 2, 1), 0xABFF);

        // 24ch (4B LE -> 4B LE, upper 8 bits masked to 0)
        let raw24 = [0x78, 0x56, 0x34, 0xFF, 0xEF, 0xBE, 0xAD, 0xDE];
        unpack_samples(&raw24, CaptureMode::Channels24, 24, &mut out);
        assert_eq!(read_sample(&out, 4, 0), 0x0034_5678);
        assert_eq!(read_sample(&out, 4, 1), 0x00AD_BEEF);
    }

    #[test]
    fn end_to_end_24ch_fixed_triggered_capture_with_split_reads_and_timestamps() {
        let id = GusmanbIdentity {
            version_string: "LOGIC_ANALYZER_PICO_V6_0".to_string(),
            board: "PICO".to_string(),
            major: 6,
            minor: 0,
            max_freq: 100_000_000,
            blast_freq: 200_000_000,
            buffer_size: 4096, // 1024 samples at 24ch
            channels: 24,
        };

        // Recorded binary burst: 12 samples (48 bytes) where D0 rises at sample index 4,
        // split across awkward unaligned USB chunks, followed by stamps_len = 2 + two u32 timestamps.
        let mut payload = Vec::new();
        payload.extend_from_slice(&12u32.to_le_bytes());
        for i in 0..12u32 {
            let val = if i < 4 { 0x00AA_0000 } else { 0x0055_0001 | (i << 8) };
            payload.extend_from_slice(&val.to_le_bytes());
        }
        payload.push(2); // stamps_len = 2 -> 8 bytes of timestamps
        payload.extend_from_slice(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]);

        let script = vec![
            MockAction::Data(b"CAPTURE_STARTED\n".to_vec()),
            // Split right in the middle of the u32 header and u32 samples!
            MockAction::Data(payload[..7].to_vec()),
            MockAction::Data(payload[7..23].to_vec()),
            MockAction::Data(payload[23..].to_vec()),
        ];

        let mut mock = MockSerial::new(script);
        let cap = Arc::new(Capture::new(10_000_000, 24));
        let trigger = vec![TriggerTerm { channel: 0, condition: Condition::Rising }];
        let mut feeder = Feeder::new(cap.clone(), 4, 8, &trigger, 0.25, 2);
        let stop = AtomicBool::new(false);

        acquire_with_io(
            &mut mock,
            &id,
            10_000_000,
            &mut |d| feeder.push(d),
            &stop,
            &|_| {},
            fast_timeouts(),
        )
        .unwrap();

        let snap = cap.snapshot();
        assert_eq!(snap.len, 8);
        assert_eq!(snap.meta.trigger, Some(2));
        // Verify pre-trigger and post-trigger samples (index 2 in capture = raw sample index 4)
        assert_eq!(snap.get(0), 0x00AA_0000);
        assert_eq!(snap.get(2), 0x0055_0401);
        assert_eq!(snap.get(7), 0x0055_0901);
    }

    #[test]
    fn polarity_auto_flips_when_first_polarity_times_out() {
        struct FlipMock {
            attempt: usize,
            pending: std::collections::VecDeque<u8>,
            written: Vec<u8>,
            burst2: Vec<u8>,
        }

        impl SerialIo for FlipMock {
            fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
                self.written.extend_from_slice(buf);
                if buf == [BYTE_CANCEL] {
                    self.attempt += 1;
                    self.pending.clear();
                } else if buf.starts_with(&FRAME_START) {
                    self.pending.extend(b"CAPTURE_STARTED\n");
                    if self.attempt > 0 {
                        self.pending.extend(&self.burst2);
                    }
                }
                Ok(())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if !self.pending.is_empty() {
                    let n = buf.len().min(self.pending.len());
                    for slot in &mut buf[..n] {
                        *slot = self.pending.pop_front().unwrap();
                    }
                    return Ok(n);
                }
                std::thread::sleep(Duration::from_millis(10));
                Err(io::Error::new(io::ErrorKind::TimedOut, "waiting for trigger"))
            }
            fn set_timeout(&mut self, _timeout: Duration) -> io::Result<()> {
                Ok(())
            }
            fn clear_input(&mut self) -> io::Result<()> {
                self.pending.clear();
                Ok(())
            }
        }

        let id = GusmanbIdentity {
            version_string: "LOGIC_ANALYZER_PICO_V6_0".to_string(),
            board: "PICO".to_string(),
            major: 6,
            minor: 0,
            max_freq: 100_000_000,
            blast_freq: 200_000_000,
            buffer_size: 256,
            channels: 8,
        };

        let mut burst2 = Vec::new();
        burst2.extend_from_slice(&4u32.to_le_bytes());
        burst2.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
        burst2.push(0); // stamps_len = 0

        let mut mock = FlipMock {
            attempt: 0,
            pending: std::collections::VecDeque::new(),
            written: Vec::new(),
            burst2,
        };
        let cap = Arc::new(Capture::new(10_000_000, 8));
        let mut feeder = Feeder::new(cap.clone(), 1, 4, &[], 0.0, 0);
        let stop = AtomicBool::new(false);

        acquire_with_io(
            &mut mock,
            &id,
            10_000_000,
            &mut |d| feeder.push(d),
            &stop,
            &|_| {},
            fast_timeouts(),
        )
        .unwrap();

        assert_eq!(cap.len(), 4);
        assert_eq!(mock.attempt, 1);
        // Cancel byte 0xFF was sent between attempts!
        assert!(mock.written.contains(&BYTE_CANCEL));
    }

    #[test]
    fn mid_capture_disconnect_preserves_samples_and_reports_clean_error() {
        let id = GusmanbIdentity {
            version_string: "LOGIC_ANALYZER_PICO_V6_0".to_string(),
            board: "PICO".to_string(),
            major: 6,
            minor: 0,
            max_freq: 100_000_000,
            blast_freq: 200_000_000,
            buffer_size: 1024,
            channels: 16,
        };

        // Header says 20 samples (40 bytes), first 10 bytes (5 samples) arrive, then USB unplugs!
        let mut first_part = Vec::new();
        first_part.extend_from_slice(&20u32.to_le_bytes());
        for i in 0..5u16 {
            first_part.extend_from_slice(&(0x1000 + i).to_le_bytes());
        }

        let script = vec![
            MockAction::Data(b"CAPTURE_STARTED\n".to_vec()),
            MockAction::Data(first_part),
            MockAction::Error(io::ErrorKind::ConnectionReset, "USB unplugged"),
        ];

        let mut mock = MockSerial::new(script);
        let cap = Arc::new(Capture::new(10_000_000, 16));
        let mut feeder = Feeder::new(cap.clone(), 2, 0, &[], 0.0, 0);
        let stop = AtomicBool::new(false);

        let err = acquire_with_io(
            &mut mock,
            &id,
            10_000_000,
            &mut |d| feeder.push(d),
            &stop,
            &|_| {},
            fast_timeouts(),
        )
        .unwrap_err();

        assert!(err.contains("disconnected"), "got: {err}");
        assert!(err.contains("5 samples"), "got: {err}");
        assert!(err.contains("Captured data was kept"), "got: {err}");
        assert_eq!(cap.len(), 5);
    }

    #[test]
    fn handles_capture_error_and_clean_stop() {
        let id = GusmanbIdentity {
            version_string: "LOGIC_ANALYZER_PICO_V6_0".to_string(),
            board: "PICO".to_string(),
            major: 6,
            minor: 0,
            max_freq: 100_000_000,
            blast_freq: 200_000_000,
            buffer_size: 1024,
            channels: 8,
        };

        // CAPTURE_ERROR produces clear actionable error
        let mut mock_err = MockSerial::new(vec![MockAction::Data(b"CAPTURE_ERROR\n".to_vec())]);
        let stop = AtomicBool::new(false);
        let err = acquire_with_io(
            &mut mock_err,
            &id,
            10_000_000,
            &mut |_| true,
            &stop,
            &|_| {},
            fast_timeouts(),
        )
        .unwrap_err();
        assert!(err.contains("CAPTURE_ERROR"));

        // Until-stopped capture stops cleanly on `stop` flag after 1 burst
        let mut burst = Vec::new();
        burst.extend_from_slice(&6u32.to_le_bytes());
        burst.extend_from_slice(&[1, 2, 3, 4, 5, 6]);
        burst.push(0);
        let mut mock_stop = MockSerial::new(vec![
            MockAction::Data(b"CAPTURE_STARTED\n".to_vec()),
            MockAction::Data(burst),
        ]);
        let cap = Arc::new(Capture::new(10_000_000, 8));
        let mut feeder = Feeder::new(cap.clone(), 1, 0, &[], 0.0, 0);
        let stop2 = AtomicBool::new(false);
        acquire_with_io(
            &mut mock_stop,
            &id,
            10_000_000,
            &mut |d| {
                let more = feeder.push(d);
                stop2.store(true, Ordering::Relaxed);
                more
            },
            &stop2,
            &|_| {},
            fast_timeouts(),
        )
        .unwrap();
        assert_eq!(cap.len(), 6);
    }

    #[test]
    fn burst_sizing_scales_down_at_low_rates_and_uses_full_ram_at_high_rates() {
        // Pico 2 24ch (98,304 samples max): at 10 kHz, ~250 ms = 2,500 samples (not 9.8 s!)
        assert_eq!(chunk_samples_for_rate(98_304, 10_000, false), 2_500);
        // At 1 MHz and above, uses the full RAM buffer
        assert_eq!(chunk_samples_for_rate(98_304, 1_000_000, false), 98_304);
        assert_eq!(chunk_samples_for_rate(32_768, 100_000_000, false), 32_768);
        // Blast mode always uses the full RAM buffer
        assert_eq!(chunk_samples_for_rate(98_304, 400_000_000, true), 98_304);
    }

    #[test]
    fn multi_burst_capture_streams_seamlessly_across_multiple_ram_buffers() {
        let id = GusmanbIdentity {
            version_string: "LOGIC_ANALYZER_PICO_V6_0".to_string(),
            board: "PICO".to_string(),
            major: 6,
            minor: 0,
            max_freq: 100_000_000,
            blast_freq: 200_000_000,
            buffer_size: 16, // 16 samples per burst at 8ch
            channels: 8,
        };

        let make_burst = |start: u8, len: u32| {
            let mut v = Vec::new();
            v.extend_from_slice(&len.to_le_bytes());
            for i in 0..len {
                v.push(start.wrapping_add(i as u8));
            }
            v.push(0); // stamps_len = 0
            v
        };

        let script = vec![
            MockAction::Data(b"CAPTURE_STARTED\n".to_vec()),
            MockAction::Data(make_burst(0x10, 16)),
            MockAction::Data(b"CAPTURE_STARTED\n".to_vec()),
            MockAction::Data(make_burst(0x20, 16)),
        ];
        let mut mock = MockSerial::new(script);
        let cap = Arc::new(Capture::new(10_000_000, 8));
        let mut feeder = Feeder::new(cap.clone(), 1, 24, &[], 0.0, 0);
        let stop = AtomicBool::new(false);

        acquire_with_io(
            &mut mock,
            &id,
            10_000_000,
            &mut |d| feeder.push(d),
            &stop,
            &|_| {},
            fast_timeouts(),
        )
        .unwrap();

        let snap = cap.snapshot();
        assert_eq!(snap.len, 24);
        assert_eq!(snap.get(0), 0x10);
        assert_eq!(snap.get(15), 0x1F);
        assert_eq!(snap.get(16), 0x20);
        assert_eq!(snap.get(23), 0x27);
    }
}
