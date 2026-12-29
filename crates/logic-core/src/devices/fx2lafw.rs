//! Native driver for Cypress FX2 logic analysers running sigrok's open
//! `fx2lafw` firmware (most cheap "24MHz 8CH" Saleae clones).
//!
//! Protocol, per libsigrok's fx2lafw driver:
//! 1. If the device has no firmware, load it into RAM through the FX2 boot
//!    ROM (vendor request 0xA0), then wait for it to re-enumerate.
//! 2. Claim interface 0, send CMD_START with clock source and divider.
//! 3. Read samples from bulk endpoint 0x82 until stopped.

use super::{is_missing_winusb_error, missing_winusb_message, usb_needs_winusb_driver, usb_port_key, DeviceInfo, Driver};
use nusb::transfer::{Buffer, Bulk, Completion, ControlIn, ControlOut, ControlType, In, Recipient, TransferError};
use nusb::{Endpoint, MaybeFuture};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TrySendError};
use std::time::{Duration, Instant};

struct Profile {
    vid: u16,
    pid: u16,
    name: &'static str,
    firmware: &'static str,
    channels: usize,
}

const PROFILES: &[Profile] = &[
    Profile { vid: 0x0925, pid: 0x3881, name: "Saleae Logic (FX2 clone)", firmware: "fx2lafw-saleae-logic.fw", channels: 8 },
    Profile { vid: 0x04b4, pid: 0x8613, name: "Cypress FX2", firmware: "fx2lafw-cypress-fx2.fw", channels: 8 },
    Profile { vid: 0x1d50, pid: 0x608c, name: "sigrok FX2 LA (8ch)", firmware: "fx2lafw-sigrok-fx2-8ch.fw", channels: 8 },
    Profile { vid: 0x1d50, pid: 0x608d, name: "sigrok FX2 LA (16ch)", firmware: "fx2lafw-sigrok-fx2-16ch.fw", channels: 16 },
    Profile { vid: 0x08a9, pid: 0x0014, name: "CWAV USBee AX", firmware: "fx2lafw-cwav-usbeeax.fw", channels: 8 },
    Profile { vid: 0x08a9, pid: 0x0015, name: "CWAV USBee DX", firmware: "fx2lafw-cwav-usbeedx.fw", channels: 16 },
    Profile { vid: 0x08a9, pid: 0x0009, name: "CWAV USBee SX", firmware: "fx2lafw-cwav-usbeesx.fw", channels: 8 },
    Profile { vid: 0x08a9, pid: 0x0005, name: "CWAV USBee ZX", firmware: "fx2lafw-cwav-usbeezx.fw", channels: 8 },
];

const SAMPLERATES: &[u64] = &[
    20_000, 25_000, 50_000, 100_000, 200_000, 250_000, 500_000, 1_000_000, 2_000_000, 3_000_000, 4_000_000,
    6_000_000, 8_000_000, 12_000_000, 16_000_000, 24_000_000,
];

const CMD_GET_FW_VERSION: u8 = 0xb0;
const CMD_START: u8 = 0xb1;
const FLAG_16BIT: u8 = 1 << 5;
const FLAG_CLK_48MHZ: u8 = 1 << 6;
const MAX_SAMPLE_DELAY: u32 = 6 * 256;
const EP_IN: u8 = 0x82;
const CPUCS: u16 = 0xe600;

/// USB 2.0 High Speed bulk max packet size; FX2 auto-commits 512-byte packets.
const PACKET_ALIGN: usize = 512;
/// Cap single bulk IN transfers at 256 KiB (512 × 512) so 32 in-flight buffers
/// stay ≤ 8 MiB — comfortably under Linux's default 16 MiB `usbfs_memory_mb`
/// limit and WinUSB transfer caps — while matching libsigrok's exact 10 ms
/// sizing for every 8-channel FX2 rate up to 24 MHz (240,128 bytes).
const MAX_TRANSFER_BYTES: usize = 256 * 1024;
const MIN_INFLIGHT_TRANSFERS: usize = 4;
const MAX_INFLIGHT_TRANSFERS: usize = 32;
/// Bounded channel depth decoupling the USB reader thread from `Feeder::push`
/// / `Capture::append` (~640 ms extra buffering at 24 MHz on top of ~320 ms in
/// flight in the OS USB queue).
const INGEST_CHANNEL_CAPACITY: usize = 64;
/// Spare buffers pre-seeded in the recycle pool so steady-state streaming does
/// zero heap allocations.
const SPARE_BUFFERS: usize = 4;

/// Compute `(transfer_size, inflight_transfers)` for FX2 bulk IN streaming,
/// matching libsigrok's `fx2lafw` tuning:
/// - Each transfer holds ~10 ms of data, rounded up to a multiple of 512 bytes.
/// - Enough simultaneous transfers are kept in flight to buffer ~500 ms of
///   data, clamped to `4..=32`.
pub(crate) fn transfer_params(samplerate: u64, wide: bool) -> (usize, usize) {
    let unit: u64 = if wide { 2 } else { 1 };
    let bytes_per_sec = samplerate.saturating_mul(unit);
    // ~10 ms per transfer, aligned up to 512 bytes (USB 2.0 HS max packet size).
    let target_10ms = (bytes_per_sec / 100) as usize;
    let size = (target_10ms.div_ceil(PACKET_ALIGN).max(1) * PACKET_ALIGN).min(MAX_TRANSFER_BYTES);
    // ~500 ms total in flight, capped at 32 (matching libsigrok's NUM_SIMUL_TRANSFERS).
    let half_sec_bytes = (bytes_per_sec / 2) as usize;
    let inflight = (half_sec_bytes / size).clamp(MIN_INFLIGHT_TRANSFERS, MAX_INFLIGHT_TRANSFERS);
    (size, inflight)
}

/// Handle for blocking control transfers on the default endpoint. nusb offers
/// them on the device on Unix; WinUSB needs a claimed interface.
#[cfg(not(windows))]
fn control_handle(dev: &nusb::Device) -> Result<nusb::Device, nusb::Error> {
    Ok(dev.clone())
}
#[cfg(windows)]
fn control_handle(dev: &nusb::Device) -> Result<nusb::Interface, nusb::Error> {
    dev.claim_interface(0).wait()
}

fn vendor_in(request: u8, value: u16, length: u16) -> ControlIn {
    ControlIn {
        control_type: ControlType::Vendor,
        recipient: Recipient::Device,
        request,
        value,
        index: 0,
        length,
    }
}

fn vendor_out(request: u8, value: u16, data: &[u8]) -> ControlOut<'_> {
    ControlOut {
        control_type: ControlType::Vendor,
        recipient: Recipient::Device,
        request,
        value,
        index: 0,
        data,
    }
}

fn profile_of(d: &nusb::DeviceInfo) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| p.vid == d.vendor_id() && p.pid == d.product_id())
}

fn has_fx2lafw_strings(d: &nusb::DeviceInfo) -> bool {
    let prod_ok = match d.product_string() {
        Some(s) => s == "fx2lafw",
        None => d.get_product_string().wait().ok().flatten().as_deref() == Some("fx2lafw"),
    };
    if !prod_ok {
        return false;
    }
    // On Windows, nusb 0.2 does not cache the manufacturer string descriptor, so
    // fall back to fetching it from the hub without needing to open the device.
    match d.manufacturer_string() {
        Some(s) => s == "sigrok",
        None => d.get_manufacturer_string().wait().ok().flatten().as_deref() == Some("sigrok"),
    }
}

fn find_firmware(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    dirs.iter().map(|d| d.join(name)).find(|p| p.is_file())
}

/// Fallback only: the UI offers to choose a firmware folder before starting,
/// so this shows just if the file disappeared after the device list.
fn missing_firmware_message(file: &str) -> String {
    format!("Firmware {file} not found.")
}

/// Device-list note and missing firmware file for a board.
fn readiness(loaded: bool, fw_dirs: &[PathBuf], file: &str) -> (Option<String>, Option<String>) {
    if loaded {
        (None, None)
    } else if find_firmware(fw_dirs, file).is_some() {
        (Some("Firmware will be uploaded on first capture".into()), None)
    } else {
        (Some(format!("Needs {file} in a firmware folder")), Some(file.into()))
    }
}

pub fn scan(fw_dirs: &[PathBuf]) -> Vec<DeviceInfo> {
    let Ok(list) = nusb::list_devices().wait() else { return vec![] };
    list.filter_map(|d| {
        let p = profile_of(&d)?;
        let needs_winusb = usb_needs_winusb_driver(&d);
        let (note, missing_firmware) = if needs_winusb {
            (Some("Needs Windows WinUSB driver".into()), None)
        } else {
            readiness(has_fx2lafw_strings(&d), fw_dirs, p.firmware)
        };
        Some(DeviceInfo {
            id: format!("fx2:{:04x}:{:04x}:{:x}", p.vid, p.pid, usb_port_key(&d)),
            name: p.name.into(),
            driver: "fx2lafw".into(),
            channels: p.channels,
            samplerates: SAMPLERATES.to_vec(),
            default_samplerate: 24_000_000,
            note,
            missing_firmware,
            needs_winusb_driver: needs_winusb,
            voltage_threshold: None,
            max_samples: None,
            port_name: None,
            baud_rate: None,
            vid: None,
            pid: None,
            serial_number: None,
            paired: None,
        })
    })
    .collect()
}

pub struct Fx2 {
    vid: u16,
    pid: u16,
    port: u64,
    profile: &'static Profile,
    fw_dirs: Vec<PathBuf>,
}

impl Fx2 {
    pub fn new(id: &str, fw_dirs: Vec<PathBuf>) -> Result<Fx2, String> {
        let parts: Vec<&str> = id.split(':').collect();
        let bad = || format!("Bad device id {id}");
        if parts.len() != 4 {
            return Err(bad());
        }
        let vid = u16::from_str_radix(parts[1], 16).map_err(|_| bad())?;
        let pid = u16::from_str_radix(parts[2], 16).map_err(|_| bad())?;
        let port = u64::from_str_radix(parts[3], 16).map_err(|_| bad())?;
        let profile = PROFILES.iter().find(|p| p.vid == vid && p.pid == pid).ok_or_else(bad)?;
        Ok(Fx2 { vid, pid, port, profile, fw_dirs })
    }

    fn find(&self) -> Option<nusb::DeviceInfo> {
        nusb::list_devices()
            .wait()
            .ok()?
            .find(|d| d.vendor_id() == self.vid && d.product_id() == self.pid && usb_port_key(d) == self.port)
    }

    fn fw_version(dev: &nusb::Device) -> Option<(u8, u8)> {
        let ctl = vendor_in(CMD_GET_FW_VERSION, 0, 2);
        match control_handle(dev).ok()?.control_in(ctl, Duration::from_millis(300)).wait() {
            Ok(buf) if buf.len() == 2 => Some((buf[0], buf[1])),
            _ => None,
        }
    }

    fn upload_firmware(&self, dev: &nusb::Device) -> Result<(), String> {
        let path = find_firmware(&self.fw_dirs, self.profile.firmware)
            .ok_or_else(|| missing_firmware_message(self.profile.firmware))?;
        let image = std::fs::read(&path).map_err(|e| format!("Reading {}: {e}", path.display()))?;
        let t = Duration::from_millis(1000);
        let h = control_handle(dev).map_err(|e| {
            if is_missing_winusb_error(&e) {
                missing_winusb_message(self.profile.name)
            } else {
                format!("Claiming interface for firmware upload: {e}")
            }
        })?;
        let write = |addr: u16, data: &[u8]| {
            h.control_out(vendor_out(0xa0, addr, data), t)
                .wait()
                .map_err(|e| format!("Firmware upload failed at 0x{addr:04x}: {e}"))
        };
        write(CPUCS, &[1])?; // hold 8051 in reset
        for (i, chunk) in image.chunks(4096).enumerate() {
            write((i * 4096) as u16, chunk)?;
        }
        write(CPUCS, &[0])?; // release: device re-enumerates
        Ok(())
    }

    fn open_with_firmware(&self, progress: &dyn Fn(&str)) -> Result<nusb::Device, String> {
        let info = self.find().ok_or("Device not connected")?;
        let dev = info.open().wait().map_err(|e| format!("Opening device: {e}"))?;
        if has_fx2lafw_strings(&info) || Self::fw_version(&dev).is_some() {
            return Ok(dev);
        }
        progress("Uploading firmware…");
        self.upload_firmware(&dev)?;
        drop(dev);
        std::thread::sleep(Duration::from_millis(300));
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(info) = self.find().filter(has_fx2lafw_strings) {
                std::thread::sleep(Duration::from_millis(100));
                return info.open().wait().map_err(|e| format!("Opening device after firmware upload: {e}"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("Device did not re-enumerate after firmware upload".into())
    }

    /// Claim interface 0, configuring the device if that's what's missing.
    ///
    /// `active_configuration()` can't be trusted to spot an unconfigured
    /// device: on macOS nusb reports the sole configuration of a
    /// single-config device as active without asking it. So when the claim
    /// fails, set configuration 1 regardless and try again, and if that
    /// doesn't work either, reopen the device from a fresh enumeration in
    /// case this handle predates it settling after firmware upload or a replug.
    fn claim(&self, mut dev: nusb::Device) -> Result<nusb::Interface, String> {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut attempts = 0u32;
        loop {
            attempts += 1;
            let err = match dev.claim_interface(0).wait() {
                Ok(iface) => return Ok(iface),
                Err(e) => e,
            };
            if is_missing_winusb_error(&err) {
                return Err(missing_winusb_message(self.profile.name));
            }
            let err_low = err.to_string().to_ascii_lowercase();
            if err.kind() == nusb::ErrorKind::Busy
                || err_low.contains("exclusive")
                || err_low.contains("busy")
                || err_low.contains("in use")
            {
                return Err(format!(
                    "{} is in use by another app. Close Saleae Logic 2 (or PulseView) and try again.",
                    self.profile.name
                ));
            }
            let set = dev.set_configuration(1).wait();
            if set.is_ok() {
                std::thread::sleep(Duration::from_millis(100));
                if let Ok(iface) = dev.claim_interface(0).wait() {
                    return Ok(iface);
                }
            }
            if Instant::now() >= deadline {
                let set = set.map_or_else(|e| format!("failed: {e}"), |_| "ok".into());
                return Err(format!("Claiming interface: {err} (after {attempts} attempts, set configuration {set})"));
            }
            drop(dev);
            std::thread::sleep(Duration::from_millis(250));
            let info = self.find().ok_or("Device disconnected while claiming interface")?;
            dev = info.open().wait().map_err(|e| format!("Reopening device: {e}"))?;
        }
    }
}

/// Clock source and divider for a sample rate, matching libsigrok.
fn start_command(samplerate: u64, wide: bool) -> Result<[u8; 3], String> {
    let rate = samplerate as u32;
    let (mut flags, mut delay) = (0u8, 0u32);
    if 48_000_000 % rate == 0 {
        flags = FLAG_CLK_48MHZ;
        delay = 48_000_000 / rate - 1;
        if delay > MAX_SAMPLE_DELAY {
            delay = 0;
        }
    }
    if delay == 0 && 30_000_000 % rate == 0 {
        flags = 0;
        delay = 30_000_000 / rate - 1;
    }
    if delay == 0 && rate != 48_000_000 && rate != 30_000_000 {
        return Err(format!("Unsupported sample rate {samplerate}"));
    }
    if wide {
        flags |= FLAG_16BIT;
    }
    Ok([flags, (delay >> 8) as u8, delay as u8])
}

/// Abstraction over a queued bulk IN endpoint so the decoupled reader/ingest
/// pipeline can be unit-tested deterministically without USB hardware.
trait BulkInStream: Send {
    fn submit(&mut self, buf: Buffer);
    fn pending(&self) -> usize;
    fn wait_next_complete(&mut self, timeout: Duration) -> Option<Completion>;
    fn cancel_all(&mut self);
}

impl BulkInStream for Endpoint<Bulk, In> {
    fn submit(&mut self, buf: Buffer) {
        Endpoint::submit(self, buf);
    }

    fn pending(&self) -> usize {
        Endpoint::pending(self)
    }

    fn wait_next_complete(&mut self, timeout: Duration) -> Option<Completion> {
        Endpoint::wait_next_complete(self, timeout)
    }

    fn cancel_all(&mut self) {
        Endpoint::cancel_all(self);
    }
}

enum Next {
    Done(Completion),
    Stopped,
    TimedOut,
}

/// Wait for the next completed transfer, bailing out if `stop` or `reader_stop`
/// is set or nothing arrives within `timeout`.
fn wait_next_or_stop<S: BulkInStream>(
    stream: &mut S,
    stop: &AtomicBool,
    reader_stop: &AtomicBool,
    timeout: Duration,
) -> Next {
    let deadline = Instant::now() + timeout;
    loop {
        if stop.load(Ordering::Relaxed) || reader_stop.load(Ordering::Relaxed) {
            return Next::Stopped;
        }
        if stream.pending() == 0 {
            return Next::TimedOut;
        }
        let now = Instant::now();
        if now >= deadline {
            return Next::TimedOut;
        }
        let wait = (deadline - now).min(Duration::from_millis(25));
        if let Some(c) = stream.wait_next_complete(wait) {
            return Next::Done(c);
        }
    }
}

/// Decoupled USB reader + ingest loop.
///
/// The caller owns `stream` with initial buffers already queued (and `CMD_START`
/// already issued). A dedicated reader thread immediately re-submits bulk IN
/// transfers using recycled buffers and forwards completed payloads to the
/// calling ingest thread over a bounded channel so `Feeder::push` /
/// `Capture::append` never stalls USB polling.
fn stream_bulk_in<S: BulkInStream>(
    mut stream: S,
    size: usize,
    unit: u64,
    stall: Duration,
    channel_cap: usize,
    sink: &mut dyn FnMut(&[u8]) -> bool,
    stop: &AtomicBool,
) -> Result<(), String> {
    let (data_tx, data_rx) = mpsc::sync_channel::<Buffer>(channel_cap);
    let (recycle_tx, recycle_rx) = mpsc::sync_channel::<Buffer>(channel_cap + SPARE_BUFFERS);
    for _ in 0..SPARE_BUFFERS {
        let _ = recycle_tx.try_send(Buffer::new(size));
    }
    let reader_stop = AtomicBool::new(false);

    std::thread::scope(|scope| {
        let reader_stop_ref = &reader_stop;
        let reader = std::thread::Builder::new()
            .name("fx2-usb-reader".into())
            .spawn_scoped(scope, move || -> Result<(), String> {
                let mut received = 0u64;
                let mut error: Option<String> = None;
                let mut result = Ok(());

                loop {
                    match wait_next_or_stop(&mut stream, stop, reader_stop_ref, stall) {
                        Next::Stopped => break,
                        Next::TimedOut => {
                            let why = error.take().map(|e| format!(" ({e})")).unwrap_or_default();
                            result = Err(super::stall_message(received / unit, &why));
                            break;
                        }
                        Next::Done(mut c) => match c.status {
                            Err(TransferError::Disconnected) => {
                                result = Err("Device disconnected".into());
                                break;
                            }
                            Err(e) => {
                                error = Some(format!("USB {e}"));
                                c.buffer.clear();
                                stream.submit(c.buffer);
                            }
                            Ok(()) => {
                                if c.buffer.is_empty() {
                                    c.buffer.clear();
                                    stream.submit(c.buffer);
                                    continue;
                                }
                                received += c.buffer.len() as u64;
                                // Re-submit a replacement buffer immediately before
                                // handing the completed payload to the ingest thread
                                // so the OS USB queue never goes hungry.
                                if !stop.load(Ordering::Relaxed) && !reader_stop_ref.load(Ordering::Relaxed) {
                                    let next = recycle_rx.try_recv().unwrap_or_else(|_| Buffer::new(size));
                                    debug_assert_eq!(next.requested_len(), size);
                                    stream.submit(next);
                                }
                                match data_tx.try_send(c.buffer) {
                                    Ok(()) => {}
                                    Err(TrySendError::Disconnected(_)) => break,
                                    Err(TrySendError::Full(buf)) => {
                                        // The USB queue already has all in-flight URBs
                                        // armed; apply bounded backpressure rather than
                                        // silently dropping samples. If ingest stops or
                                        // hits its limit, dropping `data_rx` unblocks us.
                                        if data_tx.send(buf).is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                        },
                    }
                }

                // Close the data channel first so the ingest thread drains any
                // buffered chunks and finishes while we reap cancelled URBs.
                drop(data_tx);
                stream.cancel_all();
                let drain_deadline = Instant::now() + Duration::from_millis(500);
                while stream.pending() > 0 {
                    let Some(rem) = drain_deadline.checked_duration_since(Instant::now()) else {
                        break;
                    };
                    if stream.wait_next_complete(rem).is_none() {
                        break;
                    }
                }
                result
            })
            .map_err(|e| format!("Spawning USB reader thread: {e}"))?;

        let mut sink_done = false;
        while let Ok(mut buf) = data_rx.recv() {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if !sink(&buf) {
                sink_done = true;
                break;
            }
            buf.clear();
            let _ = recycle_tx.try_send(buf);
        }

        // Signal the reader to stop and drop `data_rx` so a blocked backpressure
        // send unblocks immediately.
        reader_stop.store(true, Ordering::Relaxed);
        drop(data_rx);
        drop(recycle_tx);

        let reader_res = reader.join().unwrap_or_else(|_| Err("USB reader thread panicked".into()));
        if sink_done || stop.load(Ordering::Relaxed) {
            Ok(())
        } else {
            reader_res
        }
    })
}

impl Driver for Fx2 {
    fn channels(&self) -> usize {
        self.profile.channels
    }

    fn acquire(
        &mut self,
        samplerate: u64,
        sink: &mut dyn FnMut(&[u8]) -> bool,
        stop: &AtomicBool,
        progress: &dyn Fn(&str),
    ) -> Result<(), String> {
        let wide = self.profile.channels > 8;
        let cmd = start_command(samplerate, wide)?;
        let dev = self.open_with_firmware(progress)?;
        if let Some((major, _)) = Self::fw_version(&dev) {
            if major != 1 {
                return Err(format!("Unsupported fx2lafw firmware version {major}.x"));
            }
        }
        let iface = self.claim(dev)?;

        // Opening the bulk IN endpoint in nusb 0.2 enables WinUSB RAW_IO on
        // Windows automatically, avoiding WinUSB's per-transfer serialization.
        let mut ep_in = iface
            .endpoint::<Bulk, In>(EP_IN)
            .map_err(|e| format!("Opening bulk IN endpoint 0x{EP_IN:02x}: {e}"))?;

        let unit: u64 = if wide { 2 } else { 1 };
        let (base_size, inflight) = transfer_params(samplerate, wide);
        let align = ep_in.max_packet_size().max(PACKET_ALIGN);
        let size = base_size.div_ceil(align) * align;

        for _ in 0..inflight {
            ep_in.submit(Buffer::new(size));
        }
        iface
            .control_out(vendor_out(CMD_START, 0, &cmd), Duration::from_millis(500))
            .wait()
            .map_err(|e| format!("Start command failed: {e}"))?;
        progress("");

        // The FX2 buffers only ~85 us at 24 MHz. If the host misses a beat the
        // device overruns and stops streaming (libsigrok hangs here). Keep what
        // was captured and report it instead.
        stream_bulk_in(
            ep_in,
            size,
            unit,
            Duration::from_millis(1000),
            INGEST_CHANNEL_CAPACITY,
            sink,
            stop,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    #[test]
    fn start_commands_match_libsigrok() {
        assert_eq!(start_command(24_000_000, false).unwrap(), [FLAG_CLK_48MHZ, 0, 1]);
        assert_eq!(start_command(1_000_000, false).unwrap(), [FLAG_CLK_48MHZ, 0, 47]);
        // 48 MHz / 20 kHz - 1 = 2399 > MAX, so the 30 MHz clock is used.
        assert_eq!(start_command(20_000, false).unwrap(), [0, (1499u32 >> 8) as u8, 1499u32 as u8]);
        assert!(start_command(7_000_000, false).is_err());
    }

    #[test]
    fn transfer_params_match_libsigrok_and_stay_512_aligned() {
        // Exact libsigrok 10 ms 512-byte-aligned values for 8-channel rates.
        assert_eq!(transfer_params(20_000, false), (512, 19));
        assert_eq!(transfer_params(25_000, false), (512, 24));
        assert_eq!(transfer_params(50_000, false), (512, 32));
        assert_eq!(transfer_params(100_000, false), (1024, 32));
        assert_eq!(transfer_params(1_000_000, false), (10_240, 32));
        assert_eq!(transfer_params(12_000_000, false), (120_320, 32));
        assert_eq!(transfer_params(16_000_000, false), (160_256, 32));
        assert_eq!(transfer_params(24_000_000, false), (240_128, 32));

        // 16-channel rates double throughput and cap cleanly at 256 KiB per URB.
        assert_eq!(transfer_params(12_000_000, true), (240_128, 32));
        assert_eq!(transfer_params(16_000_000, true), (MAX_TRANSFER_BYTES, 32));
        assert_eq!(transfer_params(24_000_000, true), (MAX_TRANSFER_BYTES, 32));

        // Monotonic scaling, 512-byte alignment, and total in-flight cap (<= 8 MiB)
        // across every advertised FX2 sample rate.
        for wide in [false, true] {
            let mut prev_size = 0;
            for &rate in SAMPLERATES {
                let (size, inflight) = transfer_params(rate, wide);
                assert!(size >= PACKET_ALIGN);
                assert_eq!(size % PACKET_ALIGN, 0, "rate {rate} wide={wide} size={size}");
                assert!(size >= prev_size, "size must scale monotonically");
                assert!((MIN_INFLIGHT_TRANSFERS..=MAX_INFLIGHT_TRANSFERS).contains(&inflight));
                assert!(size * inflight <= MAX_TRANSFER_BYTES * MAX_INFLIGHT_TRANSFERS);
                prev_size = size;
            }
        }
    }

    #[test]
    fn missing_firmware_message_names_the_file() {
        let msg = missing_firmware_message("fx2lafw-saleae-logic.fw");
        assert_eq!(msg, "Firmware fx2lafw-saleae-logic.fw not found.");
    }

    #[test]
    fn readiness_reports_missing_firmware() {
        let dir = std::env::temp_dir().join(format!("edgewise-fw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("present.fw"), b"").unwrap();
        let dirs = [dir.clone()];

        assert_eq!(readiness(true, &dirs, "absent.fw"), (None, None));
        assert_eq!(readiness(false, &dirs, "present.fw"), (Some("Firmware will be uploaded on first capture".into()), None));
        assert_eq!(
            readiness(false, &dirs, "absent.fw"),
            (Some("Needs absent.fw in a firmware folder".into()), Some("absent.fw".into()))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn find_firmware_prefers_the_first_folder() {
        let root = std::env::temp_dir().join(format!("edgewise-fw-order-{}", std::process::id()));
        let (user, bundled) = (root.join("user"), root.join("bundled"));
        for dir in [&user, &bundled] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("fx2lafw-saleae-logic.fw"), b"").unwrap();
        }

        let found = find_firmware(&[user.clone(), bundled.clone()], "fx2lafw-saleae-logic.fw");
        assert_eq!(found, Some(user.join("fx2lafw-saleae-logic.fw")));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn port_key_hash_is_deterministic_and_distinguishes_ports() {
        let a1 = super::super::port_key_from_parts("PCIROOT(0)#USBROOT(0)", &[1, 3]);
        let a2 = super::super::port_key_from_parts("PCIROOT(0)#USBROOT(0)", &[1, 3]);
        let b = super::super::port_key_from_parts("PCIROOT(0)#USBROOT(0)", &[1, 4]);
        let c = super::super::port_key_from_parts("PCIROOT(0)#USBROOT(1)", &[1, 3]);
        assert_eq!(a1, a2);
        assert_ne!(a1, b);
        assert_ne!(a1, c);
    }

    // ---- Decoupled streaming pipeline unit tests ----

    enum ScriptedEvent {
        Data(Vec<u8>),
        Error(TransferError),
        /// Never complete again (simulate device stall until cancelled).
        Stall,
    }

    struct MockStats {
        submit_count: usize,
        min_pending_after_complete: usize,
        cancelled: bool,
        distinct_ptrs: std::collections::HashSet<usize>,
    }

    struct MockBulkIn {
        pending_bufs: VecDeque<Buffer>,
        script: VecDeque<ScriptedEvent>,
        cancelled: bool,
        stats: Arc<Mutex<MockStats>>,
    }

    impl MockBulkIn {
        fn new(size: usize, inflight: usize, script: Vec<ScriptedEvent>) -> (Self, Arc<Mutex<MockStats>>) {
            let mut distinct_ptrs = std::collections::HashSet::new();
            let mut pending_bufs = VecDeque::with_capacity(inflight);
            for _ in 0..inflight {
                let b = Buffer::new(size);
                distinct_ptrs.insert(b.as_ptr() as usize);
                pending_bufs.push_back(b);
            }
            let stats = Arc::new(Mutex::new(MockStats {
                submit_count: 0,
                min_pending_after_complete: usize::MAX,
                cancelled: false,
                distinct_ptrs,
            }));
            (
                Self {
                    pending_bufs,
                    script: script.into(),
                    cancelled: false,
                    stats: stats.clone(),
                },
                stats,
            )
        }
    }

    impl BulkInStream for MockBulkIn {
        fn submit(&mut self, buf: Buffer) {
            let mut st = self.stats.lock().unwrap();
            st.submit_count += 1;
            st.distinct_ptrs.insert(buf.as_ptr() as usize);
            self.pending_bufs.push_back(buf);
        }

        fn pending(&self) -> usize {
            self.pending_bufs.len()
        }

        fn wait_next_complete(&mut self, timeout: Duration) -> Option<Completion> {
            if self.cancelled {
                let buf = self.pending_bufs.pop_front()?;
                return Some(Completion {
                    buffer: buf,
                    actual_len: 0,
                    status: Err(TransferError::Cancelled),
                });
            }
            match self.script.front() {
                None | Some(ScriptedEvent::Stall) => {
                    std::thread::sleep(timeout.min(Duration::from_millis(10)));
                    None
                }
                Some(_) => {
                    let ev = self.script.pop_front().unwrap();
                    let mut buf = self.pending_bufs.pop_front().expect("no pending buffer");
                    let mut st = self.stats.lock().unwrap();
                    st.min_pending_after_complete = st.min_pending_after_complete.min(self.pending_bufs.len());
                    drop(st);
                    match ev {
                        ScriptedEvent::Data(bytes) => {
                            buf.clear();
                            buf.extend_from_slice(&bytes);
                            let len = bytes.len();
                            Some(Completion { buffer: buf, actual_len: len, status: Ok(()) })
                        }
                        ScriptedEvent::Error(err) => Some(Completion {
                            buffer: buf,
                            actual_len: 0,
                            status: Err(err),
                        }),
                        ScriptedEvent::Stall => unreachable!(),
                    }
                }
            }
        }

        fn cancel_all(&mut self) {
            self.cancelled = true;
            self.stats.lock().unwrap().cancelled = true;
        }
    }

    #[test]
    fn reader_resubmits_immediately_while_sink_is_stalled() {
        let size = 512;
        let inflight = 8;
        let chunks: usize = 20;
        let mut script: Vec<ScriptedEvent> = (0..chunks)
            .map(|i| ScriptedEvent::Data(vec![i as u8; size]))
            .collect();
        script.push(ScriptedEvent::Stall);

        let (mock, stats) = MockBulkIn::new(size, inflight, script);
        let stop = AtomicBool::new(false);
        let mut received_chunks = Vec::new();
        let stats_for_sink = stats.clone();
        let mut resubmits_during_pause = 0usize;

        let res = stream_bulk_in(
            mock,
            size,
            1,
            Duration::from_secs(2),
            32,
            &mut |data| {
                if received_chunks.is_empty() {
                    // Simulate a slow Feeder::push / pre-trigger backlog copy on the
                    // ingest thread. The reader thread must keep draining and
                    // re-submitting transfers without blocking on us.
                    std::thread::sleep(Duration::from_millis(40));
                    resubmits_during_pause = stats_for_sink.lock().unwrap().submit_count;
                }
                received_chunks.push(data.to_vec());
                received_chunks.len() < chunks
            },
            &stop,
        );

        assert!(res.is_ok(), "unexpected error: {res:?}");
        assert_eq!(received_chunks.len(), chunks);
        for (i, chunk) in received_chunks.iter().enumerate() {
            assert_eq!(chunk.len(), size);
            assert!(chunk.iter().all(|&b| b == i as u8), "chunk {i} corrupted or out of order");
        }
        let st = stats.lock().unwrap();
        assert!(st.cancelled, "stream should cancel pending URBs on exit");
        assert!(
            resubmits_during_pause >= chunks - 1,
            "reader thread should have kept re-submitting during sink stall (got {resubmits_during_pause} of {chunks})"
        );
        assert_eq!(st.min_pending_after_complete, inflight - 1);
    }

    #[test]
    fn buffer_pool_reuses_allocations_in_steady_state() {
        let size = 512;
        let inflight = 4;
        let chunks = 60;
        let mut script: Vec<ScriptedEvent> = (0..chunks)
            .map(|i| ScriptedEvent::Data(vec![(i & 0xff) as u8; size]))
            .collect();
        script.push(ScriptedEvent::Stall);

        let (mock, stats) = MockBulkIn::new(size, inflight, script);
        let stop = AtomicBool::new(false);
        let mut count = 0usize;

        let res = stream_bulk_in(
            mock,
            size,
            1,
            Duration::from_secs(2),
            16,
            &mut |_| {
                count += 1;
                count < chunks
            },
            &stop,
        );

        assert!(res.is_ok());
        assert_eq!(count, chunks);
        let st = stats.lock().unwrap();
        // Total unique buffers ever seen must be far smaller than total chunks
        // (at most inflight + channel_cap + spares + 2 in transit).
        assert!(
            st.distinct_ptrs.len() <= inflight + 16 + SPARE_BUFFERS + 2,
            "expected buffer reuse, saw {} distinct allocations for {chunks} chunks",
            st.distinct_ptrs.len()
        );
    }

    #[test]
    fn disconnect_preserves_buffered_samples_and_reports_error() {
        let size = 512;
        let script = vec![
            ScriptedEvent::Data(vec![0x11; size]),
            ScriptedEvent::Data(vec![0x22; size]),
            ScriptedEvent::Data(vec![0x33; size]),
            ScriptedEvent::Error(TransferError::Disconnected),
        ];
        let (mock, _) = MockBulkIn::new(size, 4, script);
        let stop = AtomicBool::new(false);
        let mut got = Vec::new();

        let res = stream_bulk_in(
            mock,
            size,
            1,
            Duration::from_secs(1),
            16,
            &mut |d| {
                // Slow ingest slightly so reader finishes and disconnects first.
                std::thread::sleep(Duration::from_millis(5));
                got.push(d[0]);
                true
            },
            &stop,
        );

        assert_eq!(res.unwrap_err(), "Device disconnected");
        assert_eq!(got, vec![0x11, 0x22, 0x33]);
    }

    #[test]
    fn stall_preserves_samples_and_includes_prior_usb_error() {
        let size = 512;
        let script = vec![
            ScriptedEvent::Data(vec![0xaa; size]),
            ScriptedEvent::Data(vec![0xbb; size]),
            ScriptedEvent::Error(TransferError::Fault),
            ScriptedEvent::Stall,
        ];
        let (mock, _) = MockBulkIn::new(size, 4, script);
        let stop = AtomicBool::new(false);
        let mut total = 0usize;

        let res = stream_bulk_in(
            mock,
            size,
            2, // 16-bit samples: 2 bytes/sample -> 512 samples total
            Duration::from_millis(80),
            16,
            &mut |d| {
                total += d.len();
                true
            },
            &stop,
        );

        assert_eq!(total, 1024);
        let err = res.unwrap_err();
        assert!(err.contains("Device stopped sending after 512 samples"), "got: {err}");
        assert!(err.contains("USB "), "expected USB error detail in: {err}");
    }

    #[test]
    fn external_stop_terminates_cleanly() {
        let size = 512;
        let (mock, stats) = MockBulkIn::new(size, 4, vec![ScriptedEvent::Stall]);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            stop_bg.store(true, Ordering::Relaxed);
        });

        let t0 = Instant::now();
        let res = stream_bulk_in(mock, size, 1, Duration::from_secs(5), 8, &mut |_| true, &stop);
        stopper.join().unwrap();

        assert!(res.is_ok(), "expected clean stop, got: {res:?}");
        assert!(t0.elapsed() < Duration::from_millis(500), "stop took too long: {:?}", t0.elapsed());
        assert!(stats.lock().unwrap().cancelled);
    }

    #[test]
    #[ignore]
    fn live_hardware_high_speed_sustained() {
        let fw_dirs: Vec<PathBuf> = std::env::var("EDGEWISE_FW_DIR")
            .ok()
            .map(PathBuf::from)
            .into_iter()
            .collect();
        let devs = scan(&fw_dirs);
        assert!(!devs.is_empty(), "No FX2 board detected via nusb");
        let mut drv = Fx2::new(&devs[0].id, fw_dirs).unwrap();
        for rate in [16_000_000u64, 24_000_000u64] {
            let stop = AtomicBool::new(false);
            let target = (rate * 5) as usize; // 5 seconds
            let mut total = 0usize;
            let t0 = Instant::now();
            drv.acquire(
                rate,
                &mut |chunk| {
                    total += chunk.len();
                    total < target
                },
                &stop,
                &|msg| if !msg.is_empty() { eprintln!("[progress] {msg}"); },
            )
            .unwrap_or_else(|e| panic!("Sustained 5 s capture at {rate} Hz failed after {total} samples: {e}"));
            eprintln!("Sustained {rate} Hz: {total} samples in {:?}", t0.elapsed());
            assert!(total >= target);
        }
    }
}
