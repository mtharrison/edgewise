//! Native driver for Raspberry Pi Pico / Pico 2 boards running `sigrok-pico`
//! firmware (`pico-coder/sigrok-pico`) over USB CDC serial.
//!
//! Wire protocol (ASCII commands + binary RLE/7-bit digital sample stream):
//! - `*` (no newline): reset device to IDLE (no response).
//! - `+` (no newline): abort active capture (device terminates with `$<bytecnt>+`).
//! - `i\n`: identify -> `SRPICO,A<aa>1D<dd>,<vv>` (or legacy `SRPICO,A<aa>D<dd>,<vv>`),
//!   sent with no trailing newline.
//! - `R<rate>\n`: set sample rate (5 kHz .. 120 MHz) -> `*`.
//! - `L<count>\n`: set sample limit for fixed capture -> `*`.
//! - `A<0|1><ch:02>\n`: disable/enable analog channel -> `*`.
//! - `D<0|1><ch:02>\n`: disable/enable digital channel `0..N-1` -> `*`.
//! - `C\n`: start continuous streaming (no ACK; streams until `+` or `!`).
//! - `F\n`: start fixed-length capture (no ACK; streams `L` samples then `$<bytecnt>+`).
//!
//! Digital-only sample stream encoding:
//! - 1–4 channels (`D4` mode):
//!   - `0x80..=0xFF`: bits 6..4 = repeat count of previous sample (`0..=7`),
//!     bits 3..0 = new 4-bit sample value (emitted once after repeats).
//!   - `0x30..=0x7F` (48..=127): repeat previous sample `((b - 47) * 8)` times (`8..=640`).
//! - 5–32 channels (general 7-bit mode, `tx_bps = ceil(channels / 7)`):
//!   - `0x80..=0xFF`: `tx_bps` consecutive bytes, LSB-first, 7 bits per byte.
//!   - `0x30..=0x4F` (48..=79): repeat previous sample `(b - 47)` times (`1..=32`).
//!   - `0x50..=0x7F` (80..=127): repeat previous sample `((b - 78) * 32)` times (`64..=1568`).
//! - Control / termination bytes:
//!   - `!` (`0x21`): device DMA overflow / abort.
//!   - `$<digits>+`: end-of-stream transmitted byte-count trailer.

use super::{
    disconnect_message, is_disconnect_error, is_timeout_error, open_real_serial, ActivePortGuard, DeviceInfo, Driver,
    SerialIo,
};
use crate::capture::{unitsize_for_channels, MAX_CHANNELS};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const DRIVER_NAME: &str = "sigrok-pico";
pub const ID_PREFIX: &str = "pico:sigrok:";

pub const MIN_SAMPLERATE: u64 = 5_000;
pub const MAX_SAMPLERATE: u64 = 120_000_000;

/// Standard sample rates offered for `sigrok-pico` boards (5 kHz .. 120 MHz).
pub const SAMPLERATES: &[u64] = &[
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
    12_000_000,
    15_000_000,
    20_000_000,
    24_000_000,
    30_000_000,
    40_000_000,
    60_000_000,
    120_000_000,
];

/// Default to 1 MHz so continuous USB CDC streaming works reliably out of the box.
pub const DEFAULT_SAMPLERATE: u64 = 1_000_000;

const READ_SLICE: Duration = Duration::from_millis(50);
const CMD_ACK_TIMEOUT: Duration = Duration::from_millis(1_000);
const PROBE_TIMEOUT: Duration = Duration::from_millis(300);
const STOP_DRAIN_TIMEOUT: Duration = Duration::from_millis(250);
const FIRST_DATA_TIMEOUT: Duration = Duration::from_secs(5);
const STREAM_STALL_TIMEOUT: Duration = Duration::from_secs(5);
const FLUSH_BYTES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SigrokPicoIdentity {
    pub analog_channels: usize,
    pub analog_bytes: usize,
    pub digital_channels: usize,
    pub version: u32,
}

impl SigrokPicoIdentity {
    /// Channels exposed to Edgewise (clamped to Edgewise's storage maximum).
    pub fn effective_channels(&self) -> usize {
        self.digital_channels.min(MAX_CHANNELS)
    }

    pub fn display_name(&self) -> String {
        format!("Raspberry Pi Pico (sigrok-pico {}ch)", self.effective_channels())
    }

    pub fn to_device_info(&self, port_name: &str) -> DeviceInfo {
        DeviceInfo {
            id: format!("{ID_PREFIX}{port_name}"),
            name: self.display_name(),
            driver: DRIVER_NAME.to_string(),
            channels: self.effective_channels(),
            samplerates: SAMPLERATES.to_vec(),
            default_samplerate: DEFAULT_SAMPLERATE,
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

/// Parse a `sigrok-pico` identify reply (`SRPICO,A<aa>1D<dd>,<vv>` or legacy `SRPICO,A<aa>D<dd>,<vv>`).
pub fn parse_identify(raw: &str) -> Result<SigrokPicoIdentity, String> {
    let trimmed = raw.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\0');
    let start = trimmed
        .find("SRPICO,")
        .ok_or_else(|| format!("Not a sigrok-pico identify response: {trimmed:?}"))?;
    let body = &trimmed[start..];
    let mut parts = body.split(',');
    let prefix = parts.next().unwrap_or("");
    let spec = parts.next().ok_or_else(|| format!("Malformed sigrok-pico identify response: {body:?}"))?;
    let ver_str = parts.next().ok_or_else(|| format!("Missing version in sigrok-pico response: {body:?}"))?;
    if prefix != "SRPICO" || parts.next().is_some() {
        return Err(format!("Malformed sigrok-pico identify response: {body:?}"));
    }

    let rest = spec
        .strip_prefix('A')
        .ok_or_else(|| format!("Missing analog descriptor in sigrok-pico response: {body:?}"))?;
    let d_pos = rest
        .find('D')
        .ok_or_else(|| format!("Missing digital descriptor in sigrok-pico response: {body:?}"))?;
    let analog_part = &rest[..d_pos];
    let digital_part = &rest[d_pos + 1..];

    if analog_part.is_empty() || !analog_part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("Invalid analog channel count in sigrok-pico response: {body:?}"));
    }
    if digital_part.is_empty() || !digital_part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("Invalid digital channel count in sigrok-pico response: {body:?}"));
    }

    let (analog_channels, analog_bytes) = if analog_part.len() >= 3 {
        let ch: usize = analog_part[..analog_part.len() - 1]
            .parse()
            .map_err(|_| format!("Invalid analog channel count: {analog_part:?}"))?;
        let bps: usize = analog_part[analog_part.len() - 1..]
            .parse()
            .map_err(|_| format!("Invalid analog byte width: {analog_part:?}"))?;
        (ch, bps)
    } else {
        let ch: usize = analog_part
            .parse()
            .map_err(|_| format!("Invalid analog channel count: {analog_part:?}"))?;
        (ch, 1)
    };

    let digital_channels: usize = digital_part
        .parse()
        .map_err(|_| format!("Invalid digital channel count: {digital_part:?}"))?;
    if digital_channels == 0 || digital_channels > 32 {
        return Err(format!("Unsupported sigrok-pico digital channel count: {digital_channels}"));
    }

    let ver_digits: String = ver_str.chars().take_while(|c| c.is_ascii_digit()).collect();
    if ver_digits.is_empty() {
        return Err(format!("Invalid sigrok-pico firmware version: {ver_str:?}"));
    }
    let version: u32 = ver_digits
        .parse()
        .map_err(|_| format!("Invalid sigrok-pico firmware version: {ver_str:?}"))?;

    Ok(SigrokPicoIdentity {
        analog_channels,
        analog_bytes,
        digital_channels,
        version,
    })
}

/// Returns true once `buf` already holds a complete 2-digit-version `SRPICO,...` reply.
fn identify_reply_complete(buf: &[u8]) -> bool {
    let Ok(s) = std::str::from_utf8(buf) else {
        return false;
    };
    let Some(start) = s.find("SRPICO,") else {
        return false;
    };
    let tail = &s[start..];
    let parts: Vec<&str> = tail.split(',').collect();
    parts.len() == 3 && parts[2].len() >= 2 && parts[2].bytes().take(2).all(|b| b.is_ascii_digit())
}

/// Probe an already-open serial port for `sigrok-pico` firmware.
pub fn probe_serial(port: &mut dyn SerialIo) -> Option<SigrokPicoIdentity> {
    let _ = port.set_timeout(READ_SLICE);
    let _ = port.clear_input();
    // `+` stops any leftover stream/abort; `*` resets state; `\n` clears `cmdstrptr`; `i\n` asks for ID.
    if port.write_all(b"+*\ni\n").is_err() || port.flush().is_err() {
        return None;
    }

    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mut reply = Vec::with_capacity(32);
    let mut tmp = [0u8; 64];

    while Instant::now() < deadline && reply.len() < 128 {
        match port.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                reply.extend_from_slice(&tmp[..n]);
                if identify_reply_complete(&reply) {
                    break;
                }
            }
            Err(e) if is_timeout_error(&e) => {
                if !reply.is_empty() && parse_identify(&String::from_utf8_lossy(&reply)).is_ok() {
                    break;
                }
            }
            Err(_) => return None,
        }
    }

    let text = String::from_utf8_lossy(&reply);
    parse_identify(&text).ok()
}

/// Format the command sequence to configure digital-only capture on `sigrok-pico`.
pub fn format_samplerate_cmd(samplerate: u64) -> String {
    format!("R{samplerate}\n")
}

pub fn format_sample_limit_cmd(sample_limit: u64) -> String {
    format!("L{sample_limit}\n")
}

pub fn format_analog_channel_cmd(channel: usize, enabled: bool) -> String {
    format!("A{}{channel:02}\n", u8::from(enabled))
}

pub fn format_digital_channel_cmd(channel: usize, enabled: bool) -> String {
    format!("D{}{channel:02}\n", u8::from(enabled))
}

pub const CMD_RESET: &[u8] = b"*";
pub const CMD_ABORT: &[u8] = b"+";
pub const CMD_START_CONTINUOUS: &[u8] = b"C\n";
pub const CMD_START_FIXED: &[u8] = b"F\n";

/// Validate a sample rate for `sigrok-pico`.
pub fn validate_samplerate(samplerate: u64) -> Result<(), String> {
    if !(MIN_SAMPLERATE..=MAX_SAMPLERATE).contains(&samplerate) {
        return Err(format!("Unsupported sample rate {samplerate}"));
    }
    Ok(())
}

/// Terminal / flow event emitted by [`SigrokPicoDecoder::decode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeEvent {
    /// More sample bytes are expected.
    Continue,
    /// `sink` returned `false` (sample limit reached).
    SinkStopped,
    /// Device sent `$<byte_count>+` cleanly ending the stream.
    EndOfStream(u64),
    /// Device sent `!` indicating an internal DMA overflow / abort.
    Overflow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TrailerState {
    Streaming,
    InTrailer(Vec<u8>),
    Ended(u64),
}

/// Streaming decoder for `sigrok-pico` digital-only data (both D4 1–4ch mode and
/// 5–32ch 7-bit multi-byte + RLE mode).
pub struct SigrokPicoDecoder {
    channels: usize,
    d4_mode: bool,
    tx_bps: usize,
    unitsize: usize,
    chan_mask: u32,
    last_sample: u32,
    pending_val: u32,
    pending_bytes: usize,
    samples_emitted: u64,
    stream_bytes: u64,
    trailer: TrailerState,
    out: Vec<u8>,
}

impl SigrokPicoDecoder {
    pub fn new(channels: usize) -> Result<Self, String> {
        if channels == 0 || channels > 32 {
            return Err(format!("Unsupported sigrok-pico channel count: {channels}"));
        }
        let d4_mode = channels <= 4;
        let tx_bps = channels.div_ceil(7);
        let unitsize = unitsize_for_channels(channels);
        let chan_mask = if channels == 32 { u32::MAX } else { (1u32 << channels) - 1 };
        Ok(Self {
            channels,
            d4_mode,
            tx_bps,
            unitsize,
            chan_mask,
            last_sample: 0,
            pending_val: 0,
            pending_bytes: 0,
            samples_emitted: 0,
            stream_bytes: 0,
            trailer: TrailerState::Streaming,
            out: Vec::with_capacity(FLUSH_BYTES + 64),
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn unitsize(&self) -> usize {
        self.unitsize
    }

    pub fn samples_emitted(&self) -> u64 {
        self.samples_emitted
    }

    pub fn stream_bytes(&self) -> u64 {
        self.stream_bytes
    }

    #[inline]
    fn push_sample(&mut self, sample: u32) {
        let masked = sample & self.chan_mask;
        match self.unitsize {
            1 => self.out.push(masked as u8),
            2 => self.out.extend_from_slice(&(masked as u16).to_le_bytes()),
            4 => self.out.extend_from_slice(&masked.to_le_bytes()),
            _ => unreachable!("sigrok-pico channels <= 32 always has unitsize 1, 2, or 4"),
        }
        self.samples_emitted += 1;
    }

    fn flush_out(&mut self, sink: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        if self.out.is_empty() {
            return true;
        }
        let more = sink(&self.out);
        self.out.clear();
        more
    }

    fn emit_repeated(&mut self, value: u32, mut count: usize, sink: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        while count > 0 {
            let room_samples = ((FLUSH_BYTES.saturating_sub(self.out.len())) / self.unitsize).max(1);
            let batch = count.min(room_samples);
            for _ in 0..batch {
                self.push_sample(value);
            }
            count -= batch;
            if self.out.len() >= FLUSH_BYTES && !self.flush_out(sink) {
                return false;
            }
        }
        true
    }

    /// Decode a chunk of raw bytes from the serial stream, forwarding packed
    /// little-endian samples to `sink`.
    pub fn decode(
        &mut self,
        chunk: &[u8],
        sink: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<DecodeEvent, String> {
        for &b in chunk {
            match &mut self.trailer {
                TrailerState::Ended(cnt) => return Ok(DecodeEvent::EndOfStream(*cnt)),
                TrailerState::InTrailer(digits) => {
                    if b == b'+' {
                        let text = std::str::from_utf8(digits)
                            .map_err(|_| "Invalid UTF-8 in sigrok-pico trailer".to_string())?;
                        let cnt: u64 = text
                            .parse()
                            .map_err(|_| format!("Invalid sigrok-pico end-of-stream byte count: {text:?}"))?;
                        self.trailer = TrailerState::Ended(cnt);
                        if !self.flush_out(sink) {
                            return Ok(DecodeEvent::SinkStopped);
                        }
                        return Ok(DecodeEvent::EndOfStream(cnt));
                    } else if b.is_ascii_digit() {
                        if digits.len() >= 20 {
                            return Err("Overlong sigrok-pico end-of-stream trailer".to_string());
                        }
                        digits.push(b);
                        continue;
                    } else if b == b'\r' || b == b'\n' {
                        continue;
                    } else {
                        return Err(format!("Malformed sigrok-pico end-of-stream trailer byte 0x{b:02x}"));
                    }
                }
                TrailerState::Streaming => {}
            }

            if b == b'!' {
                let _ = self.flush_out(sink);
                return Ok(DecodeEvent::Overflow);
            }
            if b == b'$' {
                if self.pending_bytes > 0 {
                    let _ = self.flush_out(sink);
                    return Err("Truncated multi-byte sample before sigrok-pico end marker".to_string());
                }
                self.trailer = TrailerState::InTrailer(Vec::new());
                continue;
            }

            self.stream_bytes += 1;

            if self.d4_mode {
                if b >= 0x80 {
                    let rle_prev = ((b >> 4) & 0x07) as usize;
                    let new_val = (b & 0x0F) as u32;
                    if rle_prev > 0 && !self.emit_repeated(self.last_sample, rle_prev, sink) {
                        return Ok(DecodeEvent::SinkStopped);
                    }
                    self.last_sample = new_val;
                    self.push_sample(new_val);
                    if self.out.len() >= FLUSH_BYTES && !self.flush_out(sink) {
                        return Ok(DecodeEvent::SinkStopped);
                    }
                } else if (48..=127).contains(&b) {
                    let count = ((b - 47) as usize) * 8;
                    if !self.emit_repeated(self.last_sample, count, sink) {
                        return Ok(DecodeEvent::SinkStopped);
                    }
                } else {
                    let _ = self.flush_out(sink);
                    return Err(format!("Unexpected byte 0x{b:02x} in sigrok-pico D4 stream"));
                }
            } else if b >= 0x80 {
                let shift = 7 * self.pending_bytes;
                if shift < 32 {
                    self.pending_val |= ((b & 0x7F) as u32) << shift;
                }
                self.pending_bytes += 1;
                if self.pending_bytes == self.tx_bps {
                    let sample = self.pending_val & self.chan_mask;
                    self.pending_val = 0;
                    self.pending_bytes = 0;
                    self.last_sample = sample;
                    self.push_sample(sample);
                    if self.out.len() >= FLUSH_BYTES && !self.flush_out(sink) {
                        return Ok(DecodeEvent::SinkStopped);
                    }
                }
            } else if (48..=79).contains(&b) {
                if self.pending_bytes > 0 {
                    let _ = self.flush_out(sink);
                    return Err("Unexpected RLE byte mid-sample in sigrok-pico stream".to_string());
                }
                let count = (b - 47) as usize;
                if !self.emit_repeated(self.last_sample, count, sink) {
                    return Ok(DecodeEvent::SinkStopped);
                }
            } else if (80..=127).contains(&b) {
                if self.pending_bytes > 0 {
                    let _ = self.flush_out(sink);
                    return Err("Unexpected RLE byte mid-sample in sigrok-pico stream".to_string());
                }
                let count = ((b - 78) as usize) * 32;
                if !self.emit_repeated(self.last_sample, count, sink) {
                    return Ok(DecodeEvent::SinkStopped);
                }
            } else {
                let _ = self.flush_out(sink);
                return Err(format!("Unexpected byte 0x{b:02x} in sigrok-pico stream"));
            }
        }

        if !self.flush_out(sink) {
            return Ok(DecodeEvent::SinkStopped);
        }
        Ok(DecodeEvent::Continue)
    }
}

fn send_cmd_expect_ack(
    port: &mut dyn SerialIo,
    cmd: &str,
    stop: &AtomicBool,
    timeout: Duration,
) -> Result<(), String> {
    port.write_all(cmd.as_bytes()).map_err(|e| {
        if is_disconnect_error(&e) {
            disconnect_message(0)
        } else {
            format!("Failed to send sigrok-pico command {}: {e}", cmd.trim())
        }
    })?;
    port.flush().map_err(|e| {
        if is_disconnect_error(&e) {
            disconnect_message(0)
        } else {
            format!("Failed to flush sigrok-pico command {}: {e}", cmd.trim())
        }
    })?;

    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 1];
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        match port.read(&mut buf) {
            Ok(0) => return Err(disconnect_message(0)),
            Ok(_) => {
                if buf[0] == b'*' {
                    return Ok(());
                }
                return Err(format!(
                    "Unexpected sigrok-pico response 0x{:02x} to command {}",
                    buf[0],
                    cmd.trim()
                ));
            }
            Err(e) if is_timeout_error(&e) => {
                if Instant::now() >= deadline {
                    return Err(format!("Timed out waiting for sigrok-pico ACK to {}", cmd.trim()));
                }
            }
            Err(e) => {
                if is_disconnect_error(&e) {
                    return Err(disconnect_message(0));
                }
                return Err(format!("Serial read error on sigrok-pico command {}: {e}", cmd.trim()));
            }
        }
    }
}

fn abort_and_drain(port: &mut dyn SerialIo, drain_timeout: Duration) {
    let _ = port.write_all(CMD_ABORT);
    let _ = port.flush();
    let deadline = Instant::now() + drain_timeout;
    let mut tmp = [0u8; 256];
    let mut seen_dollar = false;
    while Instant::now() < deadline {
        match port.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                for &b in &tmp[..n] {
                    if b == b'$' {
                        seen_dollar = true;
                    } else if seen_dollar && b == b'+' {
                        let _ = port.write_all(b"*\n");
                        let _ = port.flush();
                        let _ = port.clear_input();
                        return;
                    }
                }
            }
            Err(e) if is_timeout_error(&e) => continue,
            Err(_) => break,
        }
    }
    let _ = port.write_all(b"*\n");
    let _ = port.flush();
    let _ = port.clear_input();
}

/// Tunable timeouts for [`acquire_with_io`] so unit tests run fast without real sleeps.
#[derive(Clone, Copy, Debug)]
pub struct SigrokPicoTimeouts {
    pub cmd_ack: Duration,
    pub first_data: Duration,
    pub stream_stall: Duration,
    pub stop_drain: Duration,
}

impl Default for SigrokPicoTimeouts {
    fn default() -> Self {
        Self {
            cmd_ack: CMD_ACK_TIMEOUT,
            first_data: FIRST_DATA_TIMEOUT,
            stream_stall: STREAM_STALL_TIMEOUT,
            stop_drain: STOP_DRAIN_TIMEOUT,
        }
    }
}

/// Run a `sigrok-pico` digital capture over any [`SerialIo`] transport.
pub fn acquire_with_io(
    port: &mut dyn SerialIo,
    identity: &SigrokPicoIdentity,
    samplerate: u64,
    sink: &mut dyn FnMut(&[u8]) -> bool,
    stop: &AtomicBool,
    progress: &dyn Fn(&str),
    timeouts: SigrokPicoTimeouts,
) -> Result<(), String> {
    validate_samplerate(samplerate)?;
    let channels = identity.effective_channels();
    let mut decoder = SigrokPicoDecoder::new(channels)?;

    let _ = port.set_timeout(READ_SLICE);
    let _ = port.clear_input();

    progress("Configuring Pico (sigrok-pico)…");

    // Abort any stale session, reset state, and clear any partial command line.
    port.write_all(b"+*\n").map_err(|e| {
        if is_disconnect_error(&e) {
            disconnect_message(0)
        } else {
            format!("Failed to reset sigrok-pico: {e}")
        }
    })?;
    let _ = port.flush();
    let _ = port.clear_input();

    // Configure sample rate.
    send_cmd_expect_ack(port, &format_samplerate_cmd(samplerate), stop, timeouts.cmd_ack)?;
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }

    // Disable all analog channels so digital-only RLE/packed encoding is guaranteed.
    for ch in 0..identity.analog_channels {
        send_cmd_expect_ack(port, &format_analog_channel_cmd(ch, false), stop, timeouts.cmd_ack)?;
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
    }

    // Enable digital channels 0..channels and disable any excess channels.
    for ch in 0..identity.digital_channels {
        let enabled = ch < channels;
        send_cmd_expect_ack(port, &format_digital_channel_cmd(ch, enabled), stop, timeouts.cmd_ack)?;
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
    }

    // Start continuous capture so Edgewise's sample limit, until-stopped, and
    // software triggers all operate uniformly.
    port.write_all(CMD_START_CONTINUOUS).map_err(|e| {
        if is_disconnect_error(&e) {
            disconnect_message(0)
        } else {
            format!("Failed to start sigrok-pico capture: {e}")
        }
    })?;
    port.flush().map_err(|e| {
        if is_disconnect_error(&e) {
            disconnect_message(0)
        } else {
            format!("Failed to start sigrok-pico capture: {e}")
        }
    })?;

    progress("Capturing…");

    let mut raw = [0u8; 4096];
    let mut last_activity = Instant::now();
    let mut got_any_data = false;

    loop {
        if stop.load(Ordering::Relaxed) {
            abort_and_drain(port, timeouts.stop_drain);
            return Ok(());
        }

        match port.read(&mut raw) {
            Ok(0) => {
                return Err(disconnect_message(decoder.samples_emitted()));
            }
            Ok(n) => {
                got_any_data = true;
                last_activity = Instant::now();
                match decoder.decode(&raw[..n], sink)? {
                    DecodeEvent::Continue => {}
                    DecodeEvent::SinkStopped => {
                        abort_and_drain(port, timeouts.stop_drain);
                        return Ok(());
                    }
                    DecodeEvent::EndOfStream(_) => {
                        return Ok(());
                    }
                    DecodeEvent::Overflow => {
                        // Clear ABORTED state on device if still active.
                        let _ = port.write_all(CMD_ABORT);
                        let _ = port.flush();
                        let samples = decoder.samples_emitted();
                        return Err(format!(
                            "Pico DMA overflow after {samples} samples at {samplerate} Hz. \
                             Captured data was kept. Try a lower sample rate."
                        ));
                    }
                }
            }
            Err(e) if is_timeout_error(&e) => {
                let limit = if got_any_data { timeouts.stream_stall } else { timeouts.first_data };
                if last_activity.elapsed() >= limit {
                    abort_and_drain(port, timeouts.stop_drain);
                    let samples = decoder.samples_emitted();
                    if samples == 0 {
                        return Err("Pico (sigrok-pico) sent no data.".to_string());
                    }
                    return Err(crate::devices::stall_message(samples, " (serial read timed out)"));
                }
            }
            Err(e) => {
                if is_disconnect_error(&e) || e.kind() == io::ErrorKind::UnexpectedEof {
                    return Err(disconnect_message(decoder.samples_emitted()));
                }
                abort_and_drain(port, timeouts.stop_drain);
                let samples = decoder.samples_emitted();
                if samples > 0 {
                    return Err(crate::devices::stall_message(samples, &format!(" ({e})")));
                }
                return Err(format!("Serial read error from sigrok-pico: {e}"));
            }
        }
    }
}

/// Native [`Driver`] implementation for a `sigrok-pico` board on a serial port.
pub struct SigrokPicoDriver {
    port_name: String,
    identity: SigrokPicoIdentity,
}

impl SigrokPicoDriver {
    pub fn new(port_name: String, identity: SigrokPicoIdentity) -> Self {
        Self { port_name, identity }
    }
}

impl Driver for SigrokPicoDriver {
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
            SigrokPicoTimeouts::default(),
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

    #[test]
    fn parses_standard_and_legacy_identify_fixtures() {
        // Standard RP2040 BASE_MODE firmware (3 analog, 1B/sample, 21 digital, v02)
        let id = parse_identify("SRPICO,A031D21,02").unwrap();
        assert_eq!(id.analog_channels, 3);
        assert_eq!(id.analog_bytes, 1);
        assert_eq!(id.digital_channels, 21);
        assert_eq!(id.version, 2);
        assert_eq!(id.effective_channels(), 21);

        // DIG_26_MODE firmware
        let id26 = parse_identify("SRPICO,A001D26,02").unwrap();
        assert_eq!(id26.analog_channels, 0);
        assert_eq!(id26.digital_channels, 26);
        assert_eq!(id26.version, 2);

        // DIG_32_MODE firmware
        let id32 = parse_identify("SRPICO,A001D32,02\r\n").unwrap();
        assert_eq!(id32.digital_channels, 32);

        // Legacy v00 format without analog byte-width digit
        let legacy = parse_identify("SRPICO,A03D21,00").unwrap();
        assert_eq!(legacy.analog_channels, 3);
        assert_eq!(legacy.analog_bytes, 1);
        assert_eq!(legacy.digital_channels, 21);
        assert_eq!(legacy.version, 0);

        // Reject garbage / non-sigrok-pico strings
        assert!(parse_identify("LOGIC_ANALYZER_PICO_V6_0").is_err());
        assert!(parse_identify("SRPICO,A031D00,02").is_err());
        assert!(parse_identify("SRPICO,A031D99,02").is_err());
        assert!(parse_identify("SRPICO,BAD,02").is_err());
    }

    #[test]
    fn formats_commands_matching_sr_device_c() {
        assert_eq!(format_samplerate_cmd(1_000_000), "R1000000\n");
        assert_eq!(format_sample_limit_cmd(50_000), "L50000\n");
        assert_eq!(format_analog_channel_cmd(0, false), "A000\n");
        assert_eq!(format_analog_channel_cmd(2, true), "A102\n");
        assert_eq!(format_digital_channel_cmd(0, true), "D100\n");
        assert_eq!(format_digital_channel_cmd(15, true), "D115\n");
        assert_eq!(format_digital_channel_cmd(20, false), "D020\n");
        assert!(validate_samplerate(5_000).is_ok());
        assert!(validate_samplerate(120_000_000).is_ok());
        assert!(validate_samplerate(4_999).is_err());
        assert!(validate_samplerate(120_000_001).is_err());
    }

    #[test]
    fn decodes_d4_mode_samples_and_rle_fixture() {
        // 4 channels -> D4 mode (1 byte/sample output):
        // 0x85 => rle_prev=0, new=0x05 -> [5]
        // 0xB3 => 0x80 | (3<<4) | 0x03 -> 3 repeats of 5, then 3 -> [5, 5, 5, 3]
        // 48 (0x30) => (48-47)*8 = 8 repeats of 3
        // 127 (0x7F) => (127-47)*8 = 640 repeats of 3
        // 0xFA => 0x80 | (7<<4) | 0x0A -> 7 repeats of 3, then 0x0A
        // "$5+" => end of stream, bytecnt = 5
        let fixture = b"\x85\xB3\x30\x7F\xFA$5+";
        let mut dec = SigrokPicoDecoder::new(4).unwrap();
        let mut out = Vec::new();
        let ev = dec.decode(fixture, &mut |b| {
            out.extend_from_slice(b);
            true
        })
        .unwrap();
        assert_eq!(ev, DecodeEvent::EndOfStream(5));
        assert_eq!(dec.stream_bytes(), 5);
        // Expected: 4x 0x05, (1 + 8 + 640 + 7) = 656x 0x03, 1x 0x0A => 661 total
        assert_eq!(out.len(), 661);
        assert!(out[..4].iter().all(|&v| v == 0x05));
        assert!(out[4..660].iter().all(|&v| v == 0x03));
        assert_eq!(out[660], 0x0A);
    }

    #[test]
    fn decodes_multibyte_21ch_samples_rle_and_split_reads() {
        // 21 channels -> tx_bps = 3 bytes/sample (7+7+7 bits), unitsize = 4 bytes LE.
        // Sample A = 0x15_4321 (bits 0..7 = 0x21, bits 7..14 = 0x06, bits 14..21 = 0x55)
        //   b0 = 0x80 | 0x21 = 0xA1
        //   b1 = 0x80 | 0x06 = 0x86
        //   b2 = 0x80 | 0x55 = 0xD5
        // Short RLE: byte 48 => 1 repeat; byte 79 => 32 repeats (total +33 of A)
        // Long RLE: byte 80 => (80-78)*32 = 64 repeats; byte 127 => (127-78)*32 = 1568 repeats
        // Sample B = 0x1F_FFFF -> b0=0xFF, b1=0xFF, b2=0xFF
        // Trailer: "$10+"
        let sample_a: u32 = 0x15_4321;
        assert_eq!(sample_a & 0x7F, 0x21);
        assert_eq!((sample_a >> 7) & 0x7F, 0x06);
        assert_eq!((sample_a >> 14) & 0x7F, 0x55);

        let fixture: Vec<u8> = vec![0xA1, 0x86, 0xD5, 48, 79, 80, 127, 0xFF, 0xFF, 0xFF, b'$', b'1', b'0', b'+'];

        // Feed byte-by-byte to stress split multi-byte samples and split trailer!
        let mut dec = SigrokPicoDecoder::new(21).unwrap();
        let mut out = Vec::new();
        let mut last_ev = DecodeEvent::Continue;
        for byte in &fixture {
            last_ev = dec
                .decode(&[*byte], &mut |b| {
                    out.extend_from_slice(b);
                    true
                })
                .unwrap();
        }
        assert_eq!(last_ev, DecodeEvent::EndOfStream(10));
        assert_eq!(dec.unitsize(), 4);
        let expected_a_count = 1 + 1 + 32 + 64 + 1568; // 1666
        assert_eq!(out.len(), (expected_a_count + 1) * 4);
        for i in 0..expected_a_count {
            assert_eq!(read_sample(&out, 4, i) as u32, sample_a);
        }
        assert_eq!(read_sample(&out, 4, expected_a_count) as u32, 0x1F_FFFF);
    }

    #[test]
    fn decodes_32ch_5byte_samples_and_masks_upper_bits() {
        // 32 channels -> tx_bps = 5, unitsize = 4 bytes LE.
        let val: u32 = 0xDEAD_BEEF;
        let encoded = [
            0x80 | ((val & 0x7F) as u8),
            0x80 | (((val >> 7) & 0x7F) as u8),
            0x80 | (((val >> 14) & 0x7F) as u8),
            0x80 | (((val >> 21) & 0x7F) as u8),
            0x80 | (((val >> 28) & 0x0F) as u8) | 0x70, // extra upper bits above bit 31 must not corrupt
        ];
        let mut dec = SigrokPicoDecoder::new(32).unwrap();
        let mut out = Vec::new();
        let ev = dec.decode(&encoded, &mut |b| {
            out.extend_from_slice(b);
            true
        })
        .unwrap();
        assert_eq!(ev, DecodeEvent::Continue);
        assert_eq!(out.len(), 4);
        assert_eq!(read_sample(&out, 4, 0) as u32, val);
    }

    #[test]
    fn decoder_handles_overflow_and_corrupt_framing() {
        // Overflow marker '!' flushes prior samples and reports Overflow.
        let mut dec = SigrokPicoDecoder::new(8).unwrap();
        let mut out = Vec::new();
        // 8ch -> tx_bps = 2, unitsize = 1. Sample 0xA5 => b0 = 0x80|0x25 = 0xA5, b1 = 0x80|0x01 = 0x81
        let ev = dec
            .decode(&[0xA5, 0x81, 48, b'!', b'!', b'!'], &mut |b| {
                out.extend_from_slice(b);
                true
            })
            .unwrap();
        assert_eq!(ev, DecodeEvent::Overflow);
        assert_eq!(out, vec![0xA5, 0xA5]);

        // RLE mid-sample in multi-byte mode is a clean error.
        let mut dec2 = SigrokPicoDecoder::new(8).unwrap();
        let err = dec2.decode(&[0xA5, 48], &mut |_| true).unwrap_err();
        assert!(err.contains("mid-sample"));

        // Unexpected low control byte is a clean error.
        let mut dec3 = SigrokPicoDecoder::new(4).unwrap();
        let err3 = dec3.decode(&[0x81, 0x05], &mut |_| true).unwrap_err();
        assert!(err3.contains("Unexpected byte"));
    }

    #[test]
    fn end_to_end_fixed_triggered_capture_and_clean_stop() {
        // Probe + 8-channel capture with Edgewise rising-edge trigger on D0.
        let id = SigrokPicoIdentity {
            analog_channels: 1,
            analog_bytes: 1,
            digital_channels: 8,
            version: 2,
        };
        // ACKs: R + A000 + D100..D107 = 1 + 1 + 8 = 10 '*' bytes.
        let mut script = vec![MockAction::Data(vec![b'*'; 10])];
        // Stream: 5 samples of 0x00, then rising edge to 0x01 + 20 repeats of 0x01, then end marker.
        // 8ch -> tx_bps=2: 0x00 = [0x80, 0x80], RLE 4 = [51]; 0x01 = [0x81, 0x80], RLE 20 = [67]
        script.push(MockAction::Data(vec![0x80, 0x80, 51, 0x81, 0x80, 67]));
        // After sink returns false, driver sends '+' and drains '$6+'.
        script.push(MockAction::Data(b"$6+".to_vec()));

        let mut mock = MockSerial::new(script);
        let cap = Arc::new(Capture::new(1_000_000, 8));
        let trigger = vec![TriggerTerm { channel: 0, condition: Condition::Rising }];
        let mut feeder = Feeder::new(cap.clone(), 1, 10, &trigger, 0.2, 2);
        let stop = AtomicBool::new(false);

        let timeouts = SigrokPicoTimeouts {
            cmd_ack: Duration::from_millis(200),
            first_data: Duration::from_millis(200),
            stream_stall: Duration::from_millis(200),
            stop_drain: Duration::from_millis(100),
        };

        acquire_with_io(&mut mock, &id, 1_000_000, &mut |d| feeder.push(d), &stop, &|_| {}, timeouts).unwrap();

        let snap = cap.snapshot();
        assert_eq!(snap.len, 10);
        // Trigger fired on rising edge D0 (preceded by 2 pre-trigger 0x00 samples).
        assert_eq!(snap.meta.trigger, Some(2));
        let tx = String::from_utf8_lossy(mock.written());
        assert!(tx.contains("R1000000\n"));
        assert!(tx.contains("A000\n"));
        assert!(tx.contains("D100\n"));
        assert!(tx.contains("D107\n"));
        assert!(tx.contains("C\n"));
        assert!(tx.contains('+'));
    }

    #[test]
    fn mid_capture_disconnect_reports_clean_error_and_preserves_samples() {
        let id = SigrokPicoIdentity {
            analog_channels: 0,
            analog_bytes: 1,
            digital_channels: 4,
            version: 2,
        };
        // ACKs: R + D100..D103 = 5 '*' bytes
        let script = vec![
            MockAction::Data(vec![b'*'; 5]),
            // D4: sample 0x0A, then 16 repeats (byte 49 -> (49-47)*8 = 16) => 17 samples
            MockAction::Data(vec![0x8A, 49]),
            // Unplugged mid-capture!
            MockAction::Error(io::ErrorKind::BrokenPipe, "device disconnected"),
        ];
        let mut mock = MockSerial::new(script);
        let cap = Arc::new(Capture::new(1_000_000, 4));
        let mut feeder = Feeder::new(cap.clone(), 1, 0, &[], 0.0, 0);
        let stop = AtomicBool::new(false);
        let timeouts = SigrokPicoTimeouts {
            cmd_ack: Duration::from_millis(200),
            first_data: Duration::from_millis(200),
            stream_stall: Duration::from_millis(200),
            stop_drain: Duration::from_millis(50),
        };

        let err = acquire_with_io(&mut mock, &id, 1_000_000, &mut |d| feeder.push(d), &stop, &|_| {}, timeouts)
            .unwrap_err();
        assert!(err.contains("disconnected"), "got: {err}");
        assert!(err.contains("17 samples"), "got: {err}");
        assert!(err.contains("Captured data was kept"), "got: {err}");
        // All 17 samples received before unplug are preserved in Capture!
        assert_eq!(cap.len(), 17);
    }

    #[test]
    fn until_stopped_capture_aborts_cleanly_on_stop_flag() {
        let id = SigrokPicoIdentity {
            analog_channels: 0,
            analog_bytes: 1,
            digital_channels: 4,
            version: 2,
        };
        let script = vec![
            MockAction::Data(vec![b'*'; 5]),
            MockAction::Data(vec![0x81, 48]), // 9 samples
            MockAction::Timeout,
            MockAction::Data(b"$2+".to_vec()),
        ];
        let mut mock = MockSerial::new(script);
        let cap = Arc::new(Capture::new(1_000_000, 4));
        let mut feeder = Feeder::new(cap.clone(), 1, 0, &[], 0.0, 0);
        let stop = AtomicBool::new(false);
        let timeouts = SigrokPicoTimeouts {
            cmd_ack: Duration::from_millis(200),
            first_data: Duration::from_millis(200),
            stream_stall: Duration::from_millis(200),
            stop_drain: Duration::from_millis(50),
        };

        // Trigger stop right after first batch arrives.
        acquire_with_io(
            &mut mock,
            &id,
            1_000_000,
            &mut |d| {
                let more = feeder.push(d);
                stop.store(true, Ordering::Relaxed);
                more
            },
            &stop,
            &|_| {},
            timeouts,
        )
        .unwrap();

        assert_eq!(cap.len(), 9);
        assert!(mock.written().contains(&b'+'));
    }

    #[test]
    fn dma_overflow_mid_capture_preserves_samples_and_reports_actionable_error() {
        let id = SigrokPicoIdentity {
            analog_channels: 0,
            analog_bytes: 1,
            digital_channels: 4,
            version: 2,
        };
        let script = vec![
            MockAction::Data(vec![b'*'; 5]),
            // 1 sample of 0x05 + 8 repeats = 9 samples, then device sends DMA overflow "!!!$0+"
            MockAction::Data(vec![0x85, 48, b'!', b'!', b'!', b'$', b'0', b'+']),
        ];
        let mut mock = MockSerial::new(script);
        let cap = Arc::new(Capture::new(60_000_000, 4));
        let mut feeder = Feeder::new(cap.clone(), 1, 0, &[], 0.0, 0);
        let stop = AtomicBool::new(false);
        let timeouts = SigrokPicoTimeouts {
            cmd_ack: Duration::from_millis(200),
            first_data: Duration::from_millis(200),
            stream_stall: Duration::from_millis(200),
            stop_drain: Duration::from_millis(50),
        };

        let err = acquire_with_io(&mut mock, &id, 60_000_000, &mut |d| feeder.push(d), &stop, &|_| {}, timeouts)
            .unwrap_err();
        assert!(err.contains("DMA overflow"), "got: {err}");
        assert!(err.contains("9 samples"), "got: {err}");
        assert!(err.contains("Captured data was kept"), "got: {err}");
        assert_eq!(cap.len(), 9);
    }
}
