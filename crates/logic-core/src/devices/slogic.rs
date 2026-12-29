//! Native USB driver for Sipeed SLogic logic analyzers:
//! - **SLogic Combo 8 / SLogic8 U2** (`359f:3000` and legacy `359f:0300`, 8ch USB 2.0 HS, up to 160 MHz)
//! - **SLogic16U3** (`359f:3031`, 16ch USB 3.0 5 Gbps, up to 800 MHz, 0.0–6.0 V adjustable threshold)
//!
//! Speaks the hardware vendor control + bulk IN streaming protocols directly via `nusb`
//! without requiring Sipeed's forked `sigrok-cli`.

use super::{is_missing_winusb_error, usb_port_key, DeviceInfo, Driver, VoltageThresholdSpec};
use nusb::transfer::{Buffer, Bulk, Completion, ControlIn, ControlOut, ControlType, In, Recipient, TransferError};
use nusb::{Endpoint, MaybeFuture};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TrySendError};
use std::time::{Duration, Instant};

pub const VID_SIPEED: u16 = 0x359f;
pub const PID_COMBO8: u16 = 0x3000;
pub const PID_COMBO8_OLD: u16 = 0x0300;
pub const PID_16U3: u16 = 0x3031;

const EP_IN_COMBO8: u8 = 0x81;
const EP_IN_U3: u8 = 0x82;

const REQ_REG_READ: u8 = 0x00;
const REQ_REG_WRITE: u8 = 0x01;
const COMBO8_CMD_START: u8 = 0xb1;

const REG_CTRL: u16 = 0x0004;
const REG_AUX: u16 = 0x000c;
const REG_AUX_PAYLOAD: u16 = 0x0010;

const CTRL_STOP: u32 = 0x0000_0000;
const CTRL_RUN: u32 = 0x0000_0001;
const CTRL_RST: u32 = 0x0000_0002;

const AUX_CMD_CHANNEL: u32 = 0x0000_0001;
const AUX_CMD_RATE: u32 = 0x0000_0002;
const AUX_CMD_VREF: u32 = 0x0000_0003;
const AUX_CMD_TEST: u32 = 0x0000_0005;
const AUX_READY_BIT: u32 = 1 << 16;
const AUX_POLL_RETRIES: usize = 8;

const PATTERN_NORMAL: u32 = 0;
const PREFERRED_BASE_MHZ: u16 = 800;

const CTRL_TIMEOUT: Duration = Duration::from_millis(500);
const DRAIN_TIMEOUT: Duration = Duration::from_millis(50);
const DRAIN_MAX_LOOPS: usize = 16;
const DRAIN_CHUNK_BYTES: usize = 64 * 1024;

const TRANSFER_ALIGN: usize = 32 * 1024;
const TRANSFER_MIN_BYTES: usize = 32 * 1024;
const TRANSFER_MAX_BYTES: usize = 2 * 1024 * 1024;
const MIN_INFLIGHT_TRANSFERS: usize = 8;
const MAX_INFLIGHT_TRANSFERS: usize = 32;
const INGEST_CHANNEL_CAPACITY: usize = 64;
const SPARE_BUFFERS: usize = 4;

pub const DEFAULT_THRESHOLD_V: f64 = 1.5;

pub const THRESHOLD_16U3: VoltageThresholdSpec = VoltageThresholdSpec {
    min: 0.0,
    max: 6.0,
    step: 0.1,
    default: DEFAULT_THRESHOLD_V,
};

const RATES_COMBO8: &[u64] = &[
    1_000_000, 2_000_000, 4_000_000, 5_000_000, 8_000_000, 10_000_000, 16_000_000, 20_000_000, 32_000_000, 40_000_000,
    80_000_000, 160_000_000,
];

const RATES_16U3: &[u64] = &[
    5_000_000, 8_000_000, 10_000_000, 16_000_000, 20_000_000, 25_000_000, 32_000_000, 40_000_000, 50_000_000,
    80_000_000, 100_000_000, 160_000_000, 200_000_000, 400_000_000, 800_000_000,
];

/// Channel-tier ceiling: `(active_channels, max_samplerate_hz)`.
const TIERS_COMBO8: &[(usize, u64)] = &[(8, 40_000_000), (4, 80_000_000), (2, 160_000_000)];
const TIERS_16U3: &[(usize, u64)] = &[(16, 200_000_000), (8, 400_000_000), (4, 800_000_000)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    Combo8,
    U3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkSpeed {
    Full,
    High,
    Super,
    SuperPlus,
    Unknown,
}

impl LinkSpeed {
    fn from_nusb(speed: Option<nusb::Speed>) -> Self {
        match speed {
            Some(nusb::Speed::Low | nusb::Speed::Full) => LinkSpeed::Full,
            Some(nusb::Speed::High) => LinkSpeed::High,
            Some(nusb::Speed::Super) => LinkSpeed::Super,
            Some(nusb::Speed::SuperPlus) => LinkSpeed::SuperPlus,
            _ => LinkSpeed::Unknown,
        }
    }

    /// Sustained USB payload budget in bits/s for U3 devices on slower links.
    fn u3_bandwidth_bps(self) -> Option<u64> {
        match self {
            LinkSpeed::Full | LinkSpeed::High => Some(320_000_000),
            LinkSpeed::Super => Some(3_200_000_000),
            LinkSpeed::SuperPlus | LinkSpeed::Unknown => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Model {
    pub pid: u16,
    pub name: &'static str,
    pub ep_in: u8,
    pub physical_channels: usize,
    pub proto: Proto,
    pub rates: &'static [u64],
    pub tiers: &'static [(usize, u64)],
    pub default_rate_u3: u64,
    pub default_rate_u2: u64,
    pub first_drop_bytes: usize,
    pub threshold: Option<VoltageThresholdSpec>,
    pub legacy_firmware: bool,
}

const MODELS: &[Model] = &[
    Model {
        pid: PID_COMBO8,
        name: "Sipeed SLogic Combo 8",
        ep_in: EP_IN_COMBO8,
        physical_channels: 8,
        proto: Proto::Combo8,
        rates: RATES_COMBO8,
        tiers: TIERS_COMBO8,
        default_rate_u3: 40_000_000,
        default_rate_u2: 40_000_000,
        first_drop_bytes: 0,
        threshold: None,
        legacy_firmware: false,
    },
    Model {
        pid: PID_COMBO8_OLD,
        name: "Sipeed SLogic Combo 8",
        ep_in: EP_IN_COMBO8,
        physical_channels: 8,
        proto: Proto::Combo8,
        rates: RATES_COMBO8,
        tiers: TIERS_COMBO8,
        default_rate_u3: 40_000_000,
        default_rate_u2: 40_000_000,
        first_drop_bytes: 0,
        threshold: None,
        legacy_firmware: true,
    },
    Model {
        pid: PID_16U3,
        name: "Sipeed SLogic16U3",
        ep_in: EP_IN_U3,
        physical_channels: 16,
        proto: Proto::U3,
        rates: RATES_16U3,
        tiers: TIERS_16U3,
        default_rate_u3: 100_000_000,
        default_rate_u2: 20_000_000,
        first_drop_bytes: 4,
        threshold: Some(THRESHOLD_16U3),
        legacy_firmware: false,
    },
];

pub fn model_for_vid_pid(vid: u16, pid: u16) -> Option<&'static Model> {
    if vid != VID_SIPEED {
        return None;
    }
    MODELS.iter().find(|m| m.pid == pid)
}

/// Pure USB descriptor fields needed for model identification and rate capability
/// discovery (decoupled from `nusb::DeviceInfo` so unit tests can exercise all
/// board variants deterministically without hardware).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbDescriptorInfo {
    pub vid: u16,
    pub pid: u16,
    pub port_key: u64,
    pub speed: LinkSpeed,
    pub product_string: Option<String>,
}

/// Effective maximum rate for a given channel tier taking USB link speed into account.
pub fn tier_max_rate(model: &Model, tier_channels: usize, speed: LinkSpeed) -> u64 {
    let base = model
        .tiers
        .iter()
        .find(|&&(ch, _)| ch == tier_channels)
        .map_or(0, |&(_, r)| r);
    if base == 0 {
        return 0;
    }
    if model.proto == Proto::U3 {
        if let Some(bps) = speed.u3_bandwidth_bps() {
            return base.min(bps / tier_channels as u64);
        }
    }
    base
}

/// Pick the widest active channel tier (`16/8/4` on 16U3, `8/4/2` on Combo 8)
/// that sustains `samplerate` on `speed`.
pub fn select_capture_channels(model: &Model, samplerate: u64, speed: LinkSpeed) -> Result<usize, String> {
    if !model.rates.contains(&samplerate) {
        return Err(format!("Unsupported sample rate {samplerate} Hz for {}", model.name));
    }
    // `tiers` is ordered widest-first (e.g. 16 -> 8 -> 4 or 8 -> 4 -> 2).
    for &(ch, _) in model.tiers {
        if samplerate <= tier_max_rate(model, ch, speed) {
            return Ok(ch);
        }
    }
    Err(format!(
        "Sample rate {} MHz exceeds USB link bandwidth for {}",
        samplerate / 1_000_000,
        model.name
    ))
}

/// Rates achievable on at least one channel tier for `model` at `speed`.
pub fn supported_rates(model: &Model, speed: LinkSpeed) -> Vec<u64> {
    let max_any = model
        .tiers
        .iter()
        .map(|&(ch, _)| tier_max_rate(model, ch, speed))
        .max()
        .unwrap_or(0);
    model.rates.iter().copied().filter(|&r| r <= max_any).collect()
}

/// Parse a USB descriptor into an Edgewise [`DeviceInfo`], or `None` if it is
/// not a supported Sipeed SLogic analyzer (for example, DFU bootloader `0x30f1`).
pub fn parse_descriptor(desc: &UsbDescriptorInfo) -> Option<DeviceInfo> {
    let model = model_for_vid_pid(desc.vid, desc.pid)?;
    let rates = supported_rates(model, desc.speed);
    let is_u3_on_u2 = model.proto == Proto::U3 && matches!(desc.speed, LinkSpeed::Full | LinkSpeed::High);
    let default_samplerate = if is_u3_on_u2 {
        model.default_rate_u2
    } else {
        model.default_rate_u3
    };
    let default_samplerate = if rates.contains(&default_samplerate) {
        default_samplerate
    } else {
        *rates.last().unwrap_or(&model.default_rate_u2)
    };
    let note = if model.legacy_firmware {
        Some("Legacy firmware (PID 0x0300); 8ch up to 40 MHz".into())
    } else if is_u3_on_u2 {
        Some("USB 2.0 link — connect to USB 3.0 for up to 800 MHz".into())
    } else if model.proto == Proto::U3 {
        Some("USB 3.0 · 16ch ≤200 MHz, 8ch @400 MHz, 4ch @800 MHz".into())
    } else {
        Some("USB 2.0 · 8ch ≤40 MHz, 4ch @80 MHz, 2ch @160 MHz".into())
    };
    Some(DeviceInfo {
        id: format!("slogic:{:04x}:{:04x}:{:x}", desc.vid, desc.pid, desc.port_key),
        name: model.name.into(),
        driver: "slogic".into(),
        channels: model.physical_channels,
        samplerates: rates,
        default_samplerate,
        note,
        missing_firmware: None,
        needs_winusb_driver: false,
        voltage_threshold: model.threshold,
        max_samples: None,
        port_name: None,
        baud_rate: None,
        vid: None,
        pid: None,
        serial_number: None,
        paired: None,
    })
}

pub fn scan() -> Vec<DeviceInfo> {
    let Ok(list) = nusb::list_devices().wait() else {
        return vec![];
    };
    list.filter_map(|d| {
        let desc = UsbDescriptorInfo {
            vid: d.vendor_id(),
            pid: d.product_id(),
            port_key: usb_port_key(&d),
            speed: LinkSpeed::from_nusb(d.speed()),
            product_string: d.product_string().map(String::from),
        };
        parse_descriptor(&desc)
    })
    .collect()
}

/// Convert a threshold voltage in volts (`0.0..=6.0 V`) to the SLogic16U3
/// 10-bit threshold DAC code (`round(V / 3.33 / 2.0 * 1024)`).
pub fn vth_to_dac(volts: f64) -> u32 {
    let clamped = if volts.is_finite() {
        volts.clamp(THRESHOLD_16U3.min, THRESHOLD_16U3.max)
    } else {
        DEFAULT_THRESHOLD_V
    };
    (clamped / 3.33 / 2.0 * 1024.0 + 0.5).floor() as u32
}

/// Compute `(transfer_size_bytes, inflight_transfers, stall_timeout)` for bulk IN streaming.
pub fn transfer_params(samplerate: u64, active_channels: usize) -> (usize, usize, Duration) {
    let bytes_per_sec = (samplerate.saturating_mul(active_channels as u64) / 8).max(1);
    // ~5 ms per transfer, aligned up to 32 KiB, clamped to [32 KiB, 2 MiB].
    let target_5ms = (bytes_per_sec / 200) as usize;
    let size = (target_5ms.div_ceil(TRANSFER_ALIGN).max(1) * TRANSFER_ALIGN)
        .clamp(TRANSFER_MIN_BYTES, TRANSFER_MAX_BYTES);
    // Keep ~160 ms in flight, clamped to [8, 32] transfers (keeps total <= 16..32 MiB).
    let target_ring = ((bytes_per_sec / 6) as usize / size).clamp(MIN_INFLIGHT_TRANSFERS, MAX_INFLIGHT_TRANSFERS);
    let transfer_ms = (size as u64 * 1000 / bytes_per_sec).max(1);
    let stall_ms = (transfer_ms * 8).clamp(500, 4000);
    (size, target_ring, Duration::from_millis(stall_ms))
}

// ---- Vendor Control Transfer Protocol (hardware-independent for unit testing) ----

pub trait ControlTransport {
    fn control_write(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<(), String>;
    fn control_read(&mut self, request: u8, value: u16, index: u16, len: usize) -> Result<Vec<u8>, String>;
}

struct NusbControl<'a> {
    iface: &'a nusb::Interface,
}

impl ControlTransport for NusbControl<'_> {
    fn control_write(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<(), String> {
        self.iface
            .control_out(
                ControlOut {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request,
                    value,
                    index,
                    data,
                },
                CTRL_TIMEOUT,
            )
            .wait()
            .map_err(|e| format!("USB control write (req=0x{request:02x}, val=0x{value:04x}): {e}"))
    }

    fn control_read(&mut self, request: u8, value: u16, index: u16, len: usize) -> Result<Vec<u8>, String> {
        self.iface
            .control_in(
                ControlIn {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request,
                    value,
                    index,
                    length: len as u16,
                },
                CTRL_TIMEOUT,
            )
            .wait()
            .map_err(|e| format!("USB control read (req=0x{request:02x}, val=0x{value:04x}): {e}"))
    }
}

fn reg_write_bytes<T: ControlTransport>(t: &mut T, base_addr: u16, data: &[u8]) -> Result<(), String> {
    let aligned = (data.len() + 3) & !3;
    let mut padded = vec![0u8; aligned];
    padded[..data.len()].copy_from_slice(data);
    for (i, chunk) in padded.chunks_exact(4).enumerate() {
        let addr = base_addr.wrapping_add((i * 4) as u16);
        t.control_write(REQ_REG_WRITE, addr, 0, chunk)?;
    }
    Ok(())
}

fn reg_read_bytes<T: ControlTransport>(t: &mut T, base_addr: u16, len: usize) -> Result<Vec<u8>, String> {
    let aligned = (len + 3) & !3;
    let mut out = Vec::with_capacity(aligned);
    for off in (0..aligned).step_by(4) {
        let addr = base_addr.wrapping_add(off as u16);
        let chunk = t.control_read(REQ_REG_READ, addr, 0, 4)?;
        if chunk.len() < 4 {
            return Err(format!("Short register read at 0x{addr:04x}: {} bytes", chunk.len()));
        }
        out.extend_from_slice(&chunk[..4]);
    }
    Ok(out)
}

fn reg_write_u32<T: ControlTransport>(t: &mut T, addr: u16, value: u32) -> Result<(), String> {
    reg_write_bytes(t, addr, &value.to_le_bytes())
}

fn aux_begin<T: ControlTransport>(t: &mut T, cmd: u32) -> Result<Vec<u8>, String> {
    reg_write_u32(t, REG_AUX, cmd)?;
    let mut header = 0u32;
    for _ in 0..AUX_POLL_RETRIES {
        let b = reg_read_bytes(t, REG_AUX, 4)?;
        header = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        if header & AUX_READY_BIT != 0 {
            break;
        }
    }
    if header & AUX_READY_BIT == 0 {
        return Err(format!("SLogic AUX command {cmd} timed out waiting for ready bit"));
    }
    let mut len = ((header & 0xffff) >> 9) as usize;
    len = ((len + 3) & !3).clamp(4, 16);
    reg_read_bytes(t, REG_AUX_PAYLOAD, len)
}

fn aux_write_confirm<T: ControlTransport>(t: &mut T, payload: &[u8]) -> Result<Vec<u8>, String> {
    reg_write_bytes(t, REG_AUX_PAYLOAD, payload)?;
    reg_read_bytes(t, REG_AUX_PAYLOAD, payload.len())
}

fn u3_aux_channel<T: ControlTransport>(t: &mut T, active_channels: usize) -> Result<(), String> {
    let mut pay = aux_begin(t, AUX_CMD_CHANNEL)?;
    let mask: u32 = if active_channels >= 32 {
        u32::MAX
    } else if active_channels == 0 {
        0
    } else {
        (1u32 << active_channels) - 1
    };
    pay[0..4].copy_from_slice(&mask.to_le_bytes());
    aux_write_confirm(t, &pay)?;
    Ok(())
}

fn u3_aux_rate<T: ControlTransport>(t: &mut T, samplerate: u64) -> Result<(), String> {
    if samplerate == 0 {
        return Err("Sample rate must be > 0".into());
    }
    let mut pay = aux_begin(t, AUX_CMD_RATE)?;
    if pay.len() < 8 {
        pay.resize(8, 0);
    }
    let mut pref = if (PREFERRED_BASE_MHZ as u64 * 1_000_000) % samplerate == 0 {
        PREFERRED_BASE_MHZ
    } else {
        0
    };

    for tries in 0..16 {
        let idx = u16::from_le_bytes([pay[0], pay[1]]);
        let base_mhz = u16::from_le_bytes([pay[2], pay[3]]);
        let base_hz = base_mhz as u64 * 1_000_000;

        if tries == 8 {
            pref = 0;
        }
        if base_hz == 0 || base_hz % samplerate != 0 || (pref != 0 && base_mhz != pref) {
            let next_idx = if base_hz == 0 { 0 } else { idx.wrapping_add(1) };
            pay[0..2].copy_from_slice(&next_idx.to_le_bytes());
            reg_write_bytes(t, REG_AUX_PAYLOAD, &pay[0..4])?;
            pay = reg_read_bytes(t, REG_AUX_PAYLOAD, pay.len())?;
            continue;
        }

        let divm1 = (base_hz / samplerate - 1) as u32;
        pay[4..8].copy_from_slice(&divm1.to_le_bytes());
        aux_write_confirm(t, &pay)?;
        return Ok(());
    }
    Err(format!("SLogic16U3 reported no clock base divisible by {samplerate} Hz"))
}

fn u3_aux_vref<T: ControlTransport>(t: &mut T, threshold_v: f64) -> Result<(), String> {
    let mut pay = aux_begin(t, AUX_CMD_VREF)?;
    let dac = vth_to_dac(threshold_v);
    pay[0..4].copy_from_slice(&dac.to_le_bytes());
    aux_write_confirm(t, &pay)?;
    Ok(())
}

fn u3_aux_pattern<T: ControlTransport>(t: &mut T, mode: u32) -> Result<(), String> {
    let mut pay = aux_begin(t, AUX_CMD_TEST)?;
    pay[0..4].copy_from_slice(&mode.to_le_bytes());
    aux_write_confirm(t, &pay)?;
    Ok(())
}

pub fn combo8_start_payload(samplerate: u64, active_channels: usize) -> Result<[u8; 4], String> {
    if samplerate == 0 || samplerate % 1_000_000 != 0 {
        return Err(format!("SLogic Combo 8 requires a whole-MHz sample rate (got {samplerate} Hz)"));
    }
    let mhz = (samplerate / 1_000_000) as u16;
    Ok([mhz as u8, (mhz >> 8) as u8, active_channels as u8, PATTERN_NORMAL as u8])
}

/// Reset and configure the analyzer prior to submitting bulk transfers.
pub fn configure_device<T: ControlTransport>(
    model: &Model,
    t: &mut T,
    active_channels: usize,
    samplerate: u64,
    threshold_v: f64,
) -> Result<(), String> {
    match model.proto {
        Proto::Combo8 => Ok(()), // Combo 8 carries rate + channel count in CMD_START at run_device().
        Proto::U3 => {
            reg_write_u32(t, REG_CTRL, CTRL_RST)?;
            reg_write_u32(t, REG_CTRL, CTRL_STOP)?;
            reg_write_u32(t, REG_CTRL, CTRL_STOP)?;
            u3_aux_channel(t, active_channels)?;
            u3_aux_rate(t, samplerate)?;
            u3_aux_vref(t, threshold_v)?;
            u3_aux_pattern(t, PATTERN_NORMAL)?;
            Ok(())
        }
    }
}

/// Issue the hardware start command once bulk IN transfers are armed.
pub fn start_device<T: ControlTransport>(
    model: &Model,
    t: &mut T,
    active_channels: usize,
    samplerate: u64,
) -> Result<(), String> {
    match model.proto {
        Proto::Combo8 => {
            let cmd = combo8_start_payload(samplerate, active_channels)?;
            t.control_write(COMBO8_CMD_START, 0, 0, &cmd)
        }
        Proto::U3 => reg_write_u32(t, REG_CTRL, CTRL_RUN),
    }
}

/// Issue the hardware stop command (no-op for Combo 8, `CTRL_STOP` for U3).
pub fn stop_device<T: ControlTransport>(model: &Model, t: &mut T) -> Result<(), String> {
    match model.proto {
        Proto::Combo8 => Ok(()),
        Proto::U3 => reg_write_u32(t, REG_CTRL, CTRL_STOP),
    }
}

// ---- Sample Unpacking ----

/// Unpacks raw USB bulk IN bytes from SLogic Combo 8 (2/4/8ch) or SLogic16U3
/// (4/8/16ch) into Edgewise's uniform `out_unitsize`-byte-per-sample format,
/// dropping any initial partial-head bytes (`first_drop_bytes`) and handling
/// samples split across consecutive USB buffers.
pub struct SampleUnpacker {
    active_channels: usize,
    out_unitsize: usize,
    drop_left: usize,
    carry: [u8; 4],
    carry_len: usize,
    scratch: Vec<u8>,
}

impl SampleUnpacker {
    pub fn new(active_channels: usize, out_unitsize: usize, first_drop_bytes: usize) -> Self {
        debug_assert!(matches!(active_channels, 2 | 4 | 8 | 16));
        debug_assert!(matches!(out_unitsize, 1 | 2));
        Self {
            active_channels,
            out_unitsize,
            drop_left: first_drop_bytes,
            carry: [0; 4],
            carry_len: 0,
            scratch: Vec::new(),
        }
    }

    /// Process one raw bulk IN slice and return a slice of unpacked Edgewise
    /// sample bytes (`out_unitsize` bytes per sample).
    pub fn push<'a>(&'a mut self, mut input: &'a [u8]) -> &'a [u8] {
        if self.drop_left > 0 {
            let d = self.drop_left.min(input.len());
            input = &input[d..];
            self.drop_left -= d;
        }
        if input.is_empty() {
            return &[];
        }

        // Fast zero-copy path when wire layout already matches capture layout
        // and no partial multi-byte sample is pending.
        let wire_unit = if self.active_channels >= 8 {
            self.active_channels / 8
        } else {
            0
        };
        if wire_unit == self.out_unitsize && self.carry_len == 0 && input.len() % wire_unit == 0 {
            return input;
        }

        self.scratch.clear();
        if wire_unit >= 2 {
            // Complete a sample split across previous transfer first.
            if self.carry_len > 0 {
                let need = wire_unit - self.carry_len;
                let take = need.min(input.len());
                self.carry[self.carry_len..self.carry_len + take].copy_from_slice(&input[..take]);
                self.carry_len += take;
                input = &input[take..];
                if self.carry_len < wire_unit {
                    return &[];
                }
                self.scratch.extend_from_slice(&self.carry[..wire_unit]);
                self.carry_len = 0;
            }
            let whole = input.len() - (input.len() % wire_unit);
            self.scratch.extend_from_slice(&input[..whole]);
            let rem = input.len() - whole;
            if rem > 0 {
                self.carry[..rem].copy_from_slice(&input[whole..]);
                self.carry_len = rem;
            }
            return &self.scratch;
        }

        match (self.active_channels, self.out_unitsize) {
            (8, 1) => input,
            (8, 2) => {
                self.scratch.reserve(input.len() * 2);
                for &b in input {
                    self.scratch.push(b);
                    self.scratch.push(0);
                }
                &self.scratch
            }
            (4, 1) => {
                self.scratch.reserve(input.len() * 2);
                for &b in input {
                    self.scratch.push(b & 0x0f);
                    self.scratch.push(b >> 4);
                }
                &self.scratch
            }
            (4, 2) => {
                self.scratch.reserve(input.len() * 4);
                for &b in input {
                    self.scratch.push(b & 0x0f);
                    self.scratch.push(0);
                    self.scratch.push(b >> 4);
                    self.scratch.push(0);
                }
                &self.scratch
            }
            (2, 1) => {
                self.scratch.reserve(input.len() * 4);
                for &b in input {
                    self.scratch.push(b & 0x03);
                    self.scratch.push((b >> 2) & 0x03);
                    self.scratch.push((b >> 4) & 0x03);
                    self.scratch.push((b >> 6) & 0x03);
                }
                &self.scratch
            }
            (2, 2) => {
                self.scratch.reserve(input.len() * 8);
                for &b in input {
                    for shift in [0, 2, 4, 6] {
                        self.scratch.push((b >> shift) & 0x03);
                        self.scratch.push(0);
                    }
                }
                &self.scratch
            }
            _ => &[],
        }
    }
}

// ---- Decoupled Bulk IN Streaming ----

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

#[allow(clippy::too_many_arguments)]
fn stream_bulk_in<S: BulkInStream>(
    mut stream: S,
    size: usize,
    active_channels: usize,
    out_unitsize: usize,
    first_drop_bytes: usize,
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
            .name("slogic-usb-reader".into())
            .spawn_scoped(scope, move || -> Result<(), String> {
                let mut received_bytes = 0u64;
                let mut error: Option<String> = None;
                let mut result = Ok(());

                loop {
                    match wait_next_or_stop(&mut stream, stop, reader_stop_ref, stall) {
                        Next::Stopped => break,
                        Next::TimedOut => {
                            let samples = received_bytes.saturating_mul(8) / active_channels.max(1) as u64;
                            let why = error.take().map(|e| format!(" ({e})")).unwrap_or_default();
                            result = Err(super::stall_message(samples, &why));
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
                                received_bytes += c.buffer.len() as u64;
                                if !stop.load(Ordering::Relaxed) && !reader_stop_ref.load(Ordering::Relaxed) {
                                    let next = recycle_rx.try_recv().unwrap_or_else(|_| Buffer::new(size));
                                    stream.submit(next);
                                }
                                match data_tx.try_send(c.buffer) {
                                    Ok(()) => {}
                                    Err(TrySendError::Disconnected(_)) => break,
                                    Err(TrySendError::Full(buf)) => {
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
            .map_err(|e| format!("Spawning SLogic USB reader thread: {e}"))?;

        let mut unpacker = SampleUnpacker::new(active_channels, out_unitsize, first_drop_bytes);
        let mut sink_done = false;
        while let Ok(mut buf) = data_rx.recv() {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let unpacked = unpacker.push(&buf);
            let more = unpacked.is_empty() || sink(unpacked);
            buf.clear();
            let _ = recycle_tx.try_send(buf);
            if !more {
                sink_done = true;
                break;
            }
        }
        reader_stop.store(true, Ordering::Relaxed);
        drop(data_rx);
        drop(recycle_tx);
        let reader_res = reader.join().unwrap_or(Err("SLogic USB reader thread panicked".into()));
        if sink_done || stop.load(Ordering::Relaxed) {
            Ok(())
        } else {
            reader_res
        }
    })
}

fn drain_combo8_ep(iface: &nusb::Interface, ep_in: u8) {
    let Ok(mut ep) = iface.endpoint::<Bulk, In>(ep_in) else {
        return;
    };
    for _ in 0..DRAIN_MAX_LOOPS {
        ep.submit(Buffer::new(DRAIN_CHUNK_BYTES));
        match ep.wait_next_complete(DRAIN_TIMEOUT) {
            Some(c) if c.status.is_ok() && !c.buffer.is_empty() => continue,
            _ => {
                ep.cancel_all();
                while ep.pending() > 0 {
                    if ep.wait_next_complete(Duration::from_millis(20)).is_none() {
                        break;
                    }
                }
                break;
            }
        }
    }
}

// ---- Live Driver ----

pub struct SLogic {
    vid: u16,
    pid: u16,
    port: u64,
    model: &'static Model,
    threshold_v: f64,
}

impl SLogic {
    pub fn new(id: &str) -> Result<Self, String> {
        let parts: Vec<&str> = id.split(':').collect();
        let bad = || format!("Bad device id {id}");
        if parts.len() != 4 || parts[0] != "slogic" {
            return Err(bad());
        }
        let vid = u16::from_str_radix(parts[1], 16).map_err(|_| bad())?;
        let pid = u16::from_str_radix(parts[2], 16).map_err(|_| bad())?;
        let port = u64::from_str_radix(parts[3], 16).map_err(|_| bad())?;
        let model = model_for_vid_pid(vid, pid).ok_or_else(|| format!("Unsupported SLogic device {vid:04x}:{pid:04x}"))?;
        Ok(Self {
            vid,
            pid,
            port,
            model,
            threshold_v: model.threshold.map_or(DEFAULT_THRESHOLD_V, |t| t.default),
        })
    }

    fn find(&self) -> Option<nusb::DeviceInfo> {
        let list = nusb::list_devices().wait().ok()?;
        let mut by_vid_pid = None;
        for d in list {
            if d.vendor_id() == self.vid && d.product_id() == self.pid {
                if usb_port_key(&d) == self.port {
                    return Some(d);
                }
                if by_vid_pid.is_none() {
                    by_vid_pid = Some(d);
                }
            }
        }
        by_vid_pid
    }
}

impl Driver for SLogic {
    fn channels(&self) -> usize {
        self.model.physical_channels
    }

    fn set_voltage_threshold(&mut self, volts: f64) {
        if let Some(spec) = self.model.threshold {
            if volts.is_finite() {
                self.threshold_v = volts.clamp(spec.min, spec.max);
            }
        }
    }

    fn acquire(
        &mut self,
        samplerate: u64,
        sink: &mut dyn FnMut(&[u8]) -> bool,
        stop: &AtomicBool,
        progress: &dyn Fn(&str),
    ) -> Result<(), String> {
        let info = self.find().ok_or_else(|| format!("{} disconnected", self.model.name))?;
        let speed = LinkSpeed::from_nusb(info.speed());
        let active_channels = select_capture_channels(self.model, samplerate, speed)?;
        let out_unitsize = if self.model.physical_channels > 8 { 2 } else { 1 };

        progress(&format!("Opening {}…", self.model.name));
        let dev = info.open().wait().map_err(|e| {
            if is_missing_winusb_error(&e) {
                format!("{} requires WinUSB on Windows: {e}", self.model.name)
            } else {
                format!("Opening {}: {e}", self.model.name)
            }
        })?;
        let iface = dev.detach_and_claim_interface(0).wait().map_err(|e| {
            let low = e.to_string().to_ascii_lowercase();
            if e.kind() == nusb::ErrorKind::Busy || low.contains("busy") || low.contains("exclusive") {
                format!(
                    "{} is in use by another app. Close PulseView or SLogic software and try again.",
                    self.model.name
                )
            } else {
                format!("Claiming {} USB interface: {e}", self.model.name)
            }
        })?;

        progress("Configuring device…");
        {
            let mut ctrl = NusbControl { iface: &iface };
            configure_device(self.model, &mut ctrl, active_channels, samplerate, self.threshold_v)?;
        }

        let mut ep = iface
            .endpoint::<Bulk, In>(self.model.ep_in)
            .map_err(|e| format!("Opening bulk endpoint 0x{:02x}: {e}", self.model.ep_in))?;
        let _ = ep.clear_halt().wait();

        let (size, inflight, stall) = transfer_params(samplerate, active_channels);
        for _ in 0..inflight {
            ep.submit(Buffer::new(size));
        }

        {
            let mut ctrl = NusbControl { iface: &iface };
            if let Err(e) = start_device(self.model, &mut ctrl, active_channels, samplerate) {
                ep.cancel_all();
                let deadline = Instant::now() + Duration::from_millis(200);
                while ep.pending() > 0 {
                    let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                        break;
                    };
                    if ep.wait_next_complete(rem).is_none() {
                        break;
                    }
                }
                return Err(e);
            }
        }
        progress("");

        let stream_res = stream_bulk_in(
            ep,
            size,
            active_channels,
            out_unitsize,
            self.model.first_drop_bytes,
            stall,
            INGEST_CHANNEL_CAPACITY,
            sink,
            stop,
        );

        {
            let mut ctrl = NusbControl { iface: &iface };
            let _ = stop_device(self.model, &mut ctrl);
        }
        if self.model.proto == Proto::Combo8 {
            drain_combo8_ep(&iface, self.model.ep_in);
        }

        stream_res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn parses_combo8_and_16u3_descriptors_and_link_speed_caps() {
        let combo8 = parse_descriptor(&UsbDescriptorInfo {
            vid: VID_SIPEED,
            pid: PID_COMBO8,
            port_key: 0x1234,
            speed: LinkSpeed::High,
            product_string: Some("SLogic Combo 8".into()),
        })
        .expect("Combo 8 recognized");
        assert_eq!(combo8.id, "slogic:359f:3000:1234");
        assert_eq!(combo8.driver, "slogic");
        assert_eq!(combo8.channels, 8);
        assert_eq!(combo8.default_samplerate, 40_000_000);
        assert!(combo8.samplerates.contains(&160_000_000));
        assert_eq!(combo8.voltage_threshold, None);

        let combo8_old = parse_descriptor(&UsbDescriptorInfo {
            vid: VID_SIPEED,
            pid: PID_COMBO8_OLD,
            port_key: 0x56,
            speed: LinkSpeed::High,
            product_string: None,
        })
        .expect("Combo 8 legacy PID recognized");
        assert_eq!(combo8_old.id, "slogic:359f:0300:56");
        assert!(combo8_old.note.as_deref().unwrap_or("").contains("0x0300"));

        let u3_super = parse_descriptor(&UsbDescriptorInfo {
            vid: VID_SIPEED,
            pid: PID_16U3,
            port_key: 0x99,
            speed: LinkSpeed::Super,
            product_string: Some("SLogic16U3".into()),
        })
        .expect("SLogic16U3 USB 3.0 recognized");
        assert_eq!(u3_super.id, "slogic:359f:3031:99");
        assert_eq!(u3_super.channels, 16);
        assert_eq!(u3_super.default_samplerate, 100_000_000);
        assert_eq!(u3_super.samplerates.last(), Some(&800_000_000));
        assert_eq!(u3_super.voltage_threshold, Some(THRESHOLD_16U3));

        // On USB 2.0 High-Speed, SLogic16U3 caps to 320 Mbit/s (max 80 MHz @ 4ch, default 20 MHz @ 16ch).
        let u3_u2 = parse_descriptor(&UsbDescriptorInfo {
            vid: VID_SIPEED,
            pid: PID_16U3,
            port_key: 0x9a,
            speed: LinkSpeed::High,
            product_string: None,
        })
        .expect("SLogic16U3 USB 2.0 recognized");
        assert_eq!(u3_u2.default_samplerate, 20_000_000);
        assert_eq!(u3_u2.samplerates.last(), Some(&80_000_000));
        assert!(u3_u2.note.as_deref().unwrap_or("").contains("USB 2.0"));

        // DFU bootloader and unrelated VIDs are ignored.
        assert!(parse_descriptor(&UsbDescriptorInfo {
            vid: VID_SIPEED,
            pid: 0x30f1,
            port_key: 1,
            speed: LinkSpeed::High,
            product_string: None,
        })
        .is_none());
        assert!(parse_descriptor(&UsbDescriptorInfo {
            vid: 0x1234,
            pid: PID_16U3,
            port_key: 1,
            speed: LinkSpeed::Super,
            product_string: None,
        })
        .is_none());
    }

    #[test]
    fn channel_tier_selection_and_vth_dac_conversion() {
        let combo8 = model_for_vid_pid(VID_SIPEED, PID_COMBO8).unwrap();
        assert_eq!(select_capture_channels(combo8, 40_000_000, LinkSpeed::High).unwrap(), 8);
        assert_eq!(select_capture_channels(combo8, 80_000_000, LinkSpeed::High).unwrap(), 4);
        assert_eq!(select_capture_channels(combo8, 160_000_000, LinkSpeed::High).unwrap(), 2);
        assert!(select_capture_channels(combo8, 24_000_000, LinkSpeed::High).is_err());

        let u3 = model_for_vid_pid(VID_SIPEED, PID_16U3).unwrap();
        assert_eq!(select_capture_channels(u3, 200_000_000, LinkSpeed::Super).unwrap(), 16);
        assert_eq!(select_capture_channels(u3, 400_000_000, LinkSpeed::Super).unwrap(), 8);
        assert_eq!(select_capture_channels(u3, 800_000_000, LinkSpeed::Super).unwrap(), 4);
        assert_eq!(select_capture_channels(u3, 20_000_000, LinkSpeed::High).unwrap(), 16);
        assert_eq!(select_capture_channels(u3, 40_000_000, LinkSpeed::High).unwrap(), 8);
        assert_eq!(select_capture_channels(u3, 80_000_000, LinkSpeed::High).unwrap(), 4);
        assert!(select_capture_channels(u3, 100_000_000, LinkSpeed::High).is_err());

        // DAC formula: round(V / 3.33 / 2.0 * 1024), clamped to [0.0, 6.0].
        assert_eq!(vth_to_dac(-1.0), 0);
        assert_eq!(vth_to_dac(0.0), 0);
        assert_eq!(vth_to_dac(1.5), 231); // 1.5 / 6.66 * 1024 = 230.63 -> 231
        assert_eq!(vth_to_dac(3.33), 512);
        assert_eq!(vth_to_dac(6.0), 923); // 6.0 / 6.66 * 1024 = 922.52 -> 923
        assert_eq!(vth_to_dac(9.9), 923);
    }

    #[derive(Debug, PartialEq, Eq)]
    struct RecordedWrite {
        req: u8,
        val: u16,
        idx: u16,
        data: Vec<u8>,
    }

    struct MockControl {
        writes: Vec<RecordedWrite>,
        aux_cmd: u32,
        aux_poll_count: usize,
        aux_ready_on_poll: usize,
        clock_slots: Vec<u16>, // base MHz per slot index
        rate_slot_idx: u16,
        payload: [u8; 16],
    }

    impl MockControl {
        fn new_u3(clock_slots: Vec<u16>) -> Self {
            Self {
                writes: Vec::new(),
                aux_cmd: 0,
                aux_poll_count: 0,
                aux_ready_on_poll: 1,
                clock_slots,
                rate_slot_idx: 0,
                payload: [0; 16],
            }
        }
    }

    impl ControlTransport for MockControl {
        fn control_write(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<(), String> {
            self.writes.push(RecordedWrite {
                req: request,
                val: value,
                idx: index,
                data: data.to_vec(),
            });
            if request == REQ_REG_WRITE && value == REG_AUX && data.len() == 4 {
                self.aux_cmd = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                self.aux_poll_count = 0;
                self.payload = [0; 16];
                if self.aux_cmd == AUX_CMD_RATE {
                    let base = self.clock_slots.get(self.rate_slot_idx as usize).copied().unwrap_or(0);
                    self.payload[0..2].copy_from_slice(&self.rate_slot_idx.to_le_bytes());
                    self.payload[2..4].copy_from_slice(&base.to_le_bytes());
                }
            } else if request == REQ_REG_WRITE && value >= REG_AUX_PAYLOAD {
                let off = (value - REG_AUX_PAYLOAD) as usize;
                if off + data.len() <= self.payload.len() {
                    self.payload[off..off + data.len()].copy_from_slice(data);
                    if self.aux_cmd == AUX_CMD_RATE && off == 0 && data.len() >= 2 {
                        self.rate_slot_idx = u16::from_le_bytes([data[0], data[1]]);
                        let base = self.clock_slots.get(self.rate_slot_idx as usize).copied().unwrap_or(0);
                        self.payload[2..4].copy_from_slice(&base.to_le_bytes());
                    }
                }
            }
            Ok(())
        }

        fn control_read(&mut self, request: u8, value: u16, _index: u16, len: usize) -> Result<Vec<u8>, String> {
            assert_eq!(request, REQ_REG_READ);
            if value == REG_AUX {
                self.aux_poll_count += 1;
                let ready = if self.aux_poll_count >= self.aux_ready_on_poll {
                    AUX_READY_BIT
                } else {
                    0
                };
                let pay_len: u32 = if self.aux_cmd == AUX_CMD_RATE { 8 } else { 4 };
                let header = ready | (pay_len << 9) | (self.aux_cmd & 0x1ff);
                return Ok(header.to_le_bytes().to_vec());
            }
            if value >= REG_AUX_PAYLOAD {
                let off = (value - REG_AUX_PAYLOAD) as usize;
                return Ok(self.payload[off..off + len].to_vec());
            }
            Ok(vec![0; len])
        }
    }

    #[test]
    fn combo8_start_and_stop_control_transfers_match_protocol() {
        let model = model_for_vid_pid(VID_SIPEED, PID_COMBO8).unwrap();
        let mut t = MockControl::new_u3(vec![]);

        configure_device(model, &mut t, 8, 40_000_000, DEFAULT_THRESHOLD_V).unwrap();
        assert!(t.writes.is_empty(), "Combo 8 sends config inside CMD_START");

        start_device(model, &mut t, 8, 40_000_000).unwrap();
        start_device(model, &mut t, 4, 80_000_000).unwrap();
        start_device(model, &mut t, 2, 160_000_000).unwrap();
        stop_device(model, &mut t).unwrap();

        assert_eq!(
            t.writes,
            vec![
                RecordedWrite { req: COMBO8_CMD_START, val: 0, idx: 0, data: vec![40, 0, 8, 0] },
                RecordedWrite { req: COMBO8_CMD_START, val: 0, idx: 0, data: vec![80, 0, 4, 0] },
                RecordedWrite { req: COMBO8_CMD_START, val: 0, idx: 0, data: vec![160, 0, 2, 0] },
            ]
        );
    }

    #[test]
    fn u3_configure_run_stop_control_sequence_and_clock_walk_match_protocol() {
        let model = model_for_vid_pid(VID_SIPEED, PID_16U3).unwrap();
        // Slot 0 = 1400 MHz, slot 1 = 800 MHz, slot 2 = 0 (empty): requesting 200 MHz
        // must walk past slot 0 to pick the preferred 800 MHz base (divm1 = 3).
        let mut t = MockControl::new_u3(vec![1400, 800, 0]);
        t.aux_ready_on_poll = 2; // exercise ready-bit polling

        configure_device(model, &mut t, 16, 200_000_000, 1.8).unwrap();
        start_device(model, &mut t, 16, 200_000_000).unwrap();
        stop_device(model, &mut t).unwrap();

        let reg_writes: Vec<(u16, u32)> = t
            .writes
            .iter()
            .filter(|w| w.req == REQ_REG_WRITE)
            .map(|w| (w.val, u32::from_le_bytes([w.data[0], w.data[1], w.data[2], w.data[3]])))
            .collect();

        // Expected canonical ordering: RST -> STOP -> STOP -> AUX(CH) -> AUX(RATE) -> AUX(VREF) -> AUX(TEST) -> RUN -> STOP.
        assert_eq!(reg_writes[0], (REG_CTRL, CTRL_RST));
        assert_eq!(reg_writes[1], (REG_CTRL, CTRL_STOP));
        assert_eq!(reg_writes[2], (REG_CTRL, CTRL_STOP));

        // Channel mask for 16ch = 0x0000_FFFF
        let ch_pos = reg_writes.iter().position(|&x| x == (REG_AUX, AUX_CMD_CHANNEL)).unwrap();
        assert_eq!(reg_writes[ch_pos + 1], (REG_AUX_PAYLOAD, 0x0000_ffff));

        // Rate: advanced to slot 1 (800 MHz), divm1 = 800 / 200 - 1 = 3
        let rate_pos = reg_writes.iter().position(|&x| x == (REG_AUX, AUX_CMD_RATE)).unwrap();
        assert!(reg_writes[rate_pos..].contains(&(REG_AUX_PAYLOAD + 4, 3)));
        assert_eq!(t.rate_slot_idx, 1);

        // VREF for 1.8 V -> round(1.8 / 6.66 * 1024) = 277
        let vref_pos = reg_writes.iter().position(|&x| x == (REG_AUX, AUX_CMD_VREF)).unwrap();
        assert_eq!(reg_writes[vref_pos + 1], (REG_AUX_PAYLOAD, vth_to_dac(1.8)));

        // Pattern mode Normal (0)
        let test_pos = reg_writes.iter().position(|&x| x == (REG_AUX, AUX_CMD_TEST)).unwrap();
        assert_eq!(reg_writes[test_pos + 1], (REG_AUX_PAYLOAD, PATTERN_NORMAL));

        // Trailing CTRL_RUN then CTRL_STOP
        assert_eq!(reg_writes[reg_writes.len() - 2], (REG_CTRL, CTRL_RUN));
        assert_eq!(reg_writes[reg_writes.len() - 1], (REG_CTRL, CTRL_STOP));
    }

    #[test]
    fn sample_unpacker_handles_head_drop_split_words_and_all_channel_modes() {
        // SLogic16U3 16ch: drops 4-byte partial head across buffers and reassembles split 16-bit samples.
        let mut u16ch = SampleUnpacker::new(16, 2, 4);
        assert_eq!(u16ch.push(&[0xde, 0xad]), &[] as &[u8]);
        assert_eq!(u16ch.push(&[0xbe, 0xef, 0x11, 0x22, 0x33]), &[0x11, 0x22]);
        assert_eq!(u16ch.push(&[0x44, 0x55, 0x66]), &[0x33, 0x44, 0x55, 0x66]);

        // SLogic16U3 8ch @ 400 MHz: drops 4 bytes then zero-extends each byte to 16-bit LE.
        let mut u8ch = SampleUnpacker::new(8, 2, 4);
        assert_eq!(u8ch.push(&[0, 0, 0, 0, 0xa5, 0x3c]), &[0xa5, 0x00, 0x3c, 0x00]);

        // SLogic16U3 4ch @ 800 MHz: LSB nibble first, zero-extended to 16-bit LE.
        let mut u4ch = SampleUnpacker::new(4, 2, 4);
        assert_eq!(
            u4ch.push(&[1, 2, 3, 4, 0x9a, 0x0f]),
            &[0x0a, 0x00, 0x09, 0x00, 0x0f, 0x00, 0x00, 0x00]
        );

        // Combo 8 8ch @ 40 MHz: zero-copy passthrough.
        let mut c8 = SampleUnpacker::new(8, 1, 0);
        assert_eq!(c8.push(&[0x01, 0x02, 0x80]), &[0x01, 0x02, 0x80]);

        // Combo 8 4ch @ 80 MHz: 2 samples/byte -> 1 byte/sample.
        let mut c4 = SampleUnpacker::new(4, 1, 0);
        assert_eq!(c4.push(&[0x5a, 0xf0]), &[0x0a, 0x05, 0x00, 0x0f]);

        // Combo 8 2ch @ 160 MHz: 4 samples/byte (LSB-first 2-bit pairs) -> 1 byte/sample.
        // 0b11_10_01_00 = 0xE4 => samples [0, 1, 2, 3].
        let mut c2 = SampleUnpacker::new(2, 1, 0);
        assert_eq!(c2.push(&[0xe4]), &[0x00, 0x01, 0x02, 0x03]);
    }

    struct MockBulkIn {
        pending: VecDeque<Buffer>,
        payloads: VecDeque<Vec<u8>>,
        cancelled: bool,
    }

    impl BulkInStream for MockBulkIn {
        fn submit(&mut self, buf: Buffer) {
            self.pending.push_back(buf);
        }

        fn pending(&self) -> usize {
            self.pending.len()
        }

        fn wait_next_complete(&mut self, timeout: Duration) -> Option<Completion> {
            if self.pending.is_empty() || self.payloads.is_empty() {
                std::thread::sleep(timeout);
                return None;
            }
            let mut buf = self.pending.pop_front()?;
            let data = self.payloads.pop_front()?;
            let actual_len = data.len();
            buf.extend_from_slice(&data);
            Some(Completion { buffer: buf, actual_len, status: Ok(()) })
        }

        fn cancel_all(&mut self) {
            self.cancelled = true;
            self.pending.clear();
        }
    }

    #[test]
    fn decoupled_stream_unpacks_and_stops_cleanly_at_limit() {
        let mut mock = MockBulkIn {
            pending: VecDeque::new(),
            payloads: VecDeque::from(vec![
                vec![0xff, 0xff, 0xff, 0xff, 0x10, 0x20, 0x30, 0x40],
                vec![0x50, 0x60, 0x70, 0x80],
            ]),
            cancelled: false,
        };
        mock.submit(Buffer::new(64));
        mock.submit(Buffer::new(64));

        let stop = AtomicBool::new(false);
        let mut collected = Vec::new();
        let mut sink = |chunk: &[u8]| {
            collected.extend_from_slice(chunk);
            collected.len() < 8
        };

        stream_bulk_in(
            mock,
            64,
            16,
            2,
            4, // SLogic16U3 drops first 4 bytes
            Duration::from_millis(200),
            4,
            &mut sink,
            &stop,
        )
        .unwrap();

        assert_eq!(collected, vec![0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80]);
    }

    #[test]
    fn aux_ready_timeout_and_device_id_parsing_return_clear_errors() {
        let model = model_for_vid_pid(VID_SIPEED, PID_16U3).unwrap();
        let mut t = MockControl::new_u3(vec![800]);
        t.aux_ready_on_poll = AUX_POLL_RETRIES + 5; // never sets ready bit
        let err = configure_device(model, &mut t, 16, 100_000_000, 1.5).unwrap_err();
        assert!(err.contains("timed out"), "{err}");

        assert!(SLogic::new("slogic:359f:3031:1234").is_ok());
        assert!(SLogic::new("slogic:359f:3000:abcd").is_ok());
        assert!(SLogic::new("slogic:359f:0300:abcd").is_ok());
        assert!(SLogic::new("slogic:359f:30f1:1").is_err());
        assert!(SLogic::new("slogic:bad").is_err());

        // Verify stall detection when stream goes silent before sink finishes.
        let mut stall_mock = MockBulkIn {
            pending: VecDeque::new(),
            payloads: VecDeque::from(vec![vec![0xaa, 0xbb, 0xcc, 0xdd, 0x01, 0x02]]),
            cancelled: false,
        };
        stall_mock.submit(Buffer::new(64));
        let stop = AtomicBool::new(false);
        let mut kept = Vec::new();
        let mut sink = |chunk: &[u8]| {
            kept.extend_from_slice(chunk);
            true // keep waiting indefinitely
        };
        let err = stream_bulk_in(
            stall_mock,
            64,
            16,
            2,
            4,
            Duration::from_millis(60),
            4,
            &mut sink,
            &stop,
        )
        .unwrap_err();
        assert!(err.contains("Device stopped sending"), "{err}");
        assert_eq!(kept, vec![0x01, 0x02]);
    }
}
