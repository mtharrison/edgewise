//! Capture sources.

pub mod demo;
#[cfg(feature = "hardware")]
pub mod fx2lafw;
#[cfg(feature = "hardware")]
pub mod pico;
#[cfg(feature = "hardware")]
pub mod saleae;
#[cfg(feature = "hardware")]
pub mod sigrok;
#[cfg(feature = "hardware")]
pub mod slogic;
#[cfg(feature = "hardware")]
pub mod sump;
pub mod trace;

use serde::Serialize;
#[cfg(feature = "hardware")]
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

/// Adjustable input logic threshold specification (e.g., Sipeed SLogic16U3 0.0–6.0 V).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoltageThresholdSpec {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub default: f64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub channels: usize,
    pub samplerates: Vec<u64>,
    pub default_samplerate: u64,
    /// Human-readable note, e.g. "firmware will be uploaded".
    pub note: Option<String>,
    /// Firmware file the board needs but none of the firmware folders has.
    pub missing_firmware: Option<String>,
    /// On Windows, true when a supported USB analyzer is not bound to WinUSB
    /// and needs driver provisioning before Edgewise can open it.
    pub needs_winusb_driver: bool,
    /// Software-adjustable input voltage threshold range, when supported by hardware.
    pub voltage_threshold: Option<VoltageThresholdSpec>,
    /// Fixed hardware sample buffer depth for buffered single-shot analyzers (e.g. OLS/SUMP).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_samples: Option<u64>,
    /// Serial port path for user-connected serial analyzers (e.g. `/dev/cu.usbserial-...`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_name: Option<String>,
    /// Configured serial baud rate for user-connected serial analyzers (e.g. 115200).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baud_rate: Option<u32>,
    /// USB Vendor ID for USB-backed serial analyzers (e.g. `0x0403` FTDI, `0x04d8` OLS).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vid: Option<u16>,
    /// USB Product ID for USB-backed serial analyzers (e.g. `0x6001` FT232R, `0xfc92` OLS).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u16>,
    /// USB serial number for USB-backed serial analyzers (used for pair-once auto-reconnect).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    /// True when this serial analyzer matches a user-paired USB serial entry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired: Option<bool>,
}

pub trait Driver: Send {
    fn channels(&self) -> usize;
    /// Optional analog channel names streamed alongside digital channels.
    fn analog_channels(&self) -> Vec<String> {
        Vec::new()
    }
    /// Optional input voltage threshold in volts (no-op for fixed-threshold hardware).
    fn set_voltage_threshold(&mut self, _volts: f64) {}
    /// Optional sample count limit hint for single-shot buffered analyzers (0 = device max / until stopped).
    fn set_sample_limit(&mut self, _limit: u64) {}
    /// Notify the driver whether a software trigger is armed for this capture
    /// (allows single-shot buffered analyzers like SUMP to re-arm across shots
    /// until the trigger fires or the user stops).
    fn set_trigger_armed(&mut self, _armed: bool) {}
    /// Stream samples into `sink` until it returns false or `stop` is set.
    fn acquire(
        &mut self,
        samplerate: u64,
        sink: &mut dyn FnMut(&[u8]) -> bool,
        stop: &AtomicBool,
        progress: &dyn Fn(&str),
    ) -> Result<(), String>;
    /// Stream synchronized digital + analog samples. Defaults to digital-only `acquire`.
    fn acquire_mixed(
        &mut self,
        samplerate: u64,
        sink: &mut dyn FnMut(&[u8]) -> bool,
        _analog_sink: &mut dyn FnMut(usize, &[f32]),
        stop: &AtomicBool,
        progress: &dyn Fn(&str),
    ) -> Result<(), String> {
        self.acquire(samplerate, sink, stop, progress)
    }
}

/// A device that went quiet mid-capture; `why` is an optional " (reason)".
#[cfg(feature = "hardware")]
pub(crate) fn stall_message(samples: u64, why: &str) -> String {
    format!(
        "Device stopped sending after {samples} samples{why}. Captured data was kept. \
         Try another cable or USB port, or a lower sample rate."
    )
}

/// Deterministic FNV-1a 64-bit hash of USB bus identifier and physical port chain.
#[cfg(feature = "hardware")]
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn port_key_from_parts(bus_id: &str, port_chain: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bus_id.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h ^= 0xff;
    h = h.wrapping_mul(0x0100_0000_01b3);
    for &p in port_chain {
        h ^= p as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Stable-ish physical USB port identity, unchanged across device re-enumeration.
#[cfg(feature = "hardware")]
pub(crate) fn usb_port_key(d: &nusb::DeviceInfo) -> u64 {
    #[cfg(target_os = "macos")]
    {
        d.location_id() as u64
    }
    #[cfg(not(target_os = "macos"))]
    {
        let bus = d.bus_id();
        let chain = d.port_chain();
        #[cfg(target_os = "windows")]
        if bus.is_empty() && chain.is_empty() {
            return d.port_number() as u64;
        }
        port_key_from_parts(bus, chain)
    }
}

/// True when a Windows USB service name is compatible with `nusb`'s WinUSB backend.
///
/// `WinUSB` binds directly; `usbccgp` is Windows' composite parent driver whose
/// child interface may be bound to WinUSB. Anything else (no driver, `CyUSB3`,
/// `libusbK`, `libusb0`, vendor drivers) cannot be opened by `nusb` until WinUSB
/// is installed.
#[cfg(feature = "hardware")]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn driver_is_winusb_compatible(driver: Option<&str>) -> bool {
    matches!(
        driver.map(str::trim),
        Some(s) if s.eq_ignore_ascii_case("winusb") || s.eq_ignore_ascii_case("usbccgp")
    )
}

/// On Windows, true when `d` is bound to a non-WinUSB driver (or has no driver).
#[cfg(feature = "hardware")]
pub(crate) fn usb_needs_winusb_driver(d: &nusb::DeviceInfo) -> bool {
    #[cfg(target_os = "windows")]
    {
        !driver_is_winusb_compatible(d.driver())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = d;
        false
    }
}

/// True when a `nusb::Error` indicates that Windows lacks a WinUSB driver binding.
#[cfg(feature = "hardware")]
pub(crate) fn is_missing_winusb_error(err: &nusb::Error) -> bool {
    if err.kind() == nusb::ErrorKind::Unsupported {
        return true;
    }
    let low = err.to_string().to_ascii_lowercase();
    low.contains("incompatible driver") || low.contains("winusb driver")
}

/// Clear user-facing message when a Windows board lacks a WinUSB driver binding.
#[cfg(feature = "hardware")]
pub(crate) fn missing_winusb_message(name: &str) -> String {
    format!(
        "{name} needs the Windows WinUSB driver before Edgewise can capture from it. \
         Click \"Install USB driver\" to set it up automatically."
    )
}

/// Native USB/serial boards (FX2, Saleae, Sipeed SLogic, Pico, dedicated OLS & paired/connected SUMP), then devices from the last sigrok scan, then Demo.
#[cfg(feature = "hardware")]
pub fn list(fw_dirs: &[PathBuf], sigrok: &[sigrok::SigrokDevice]) -> Vec<DeviceInfo> {
    let mut v = fx2lafw::scan(fw_dirs);
    v.extend(saleae::scan(fw_dirs));
    v.extend(slogic::scan());
    v.extend(pico::scan());
    v.extend(sump::scan());
    v.extend(sigrok.iter().map(|d| d.info.clone()));
    v.push(demo::info());
    v
}

#[cfg(not(feature = "hardware"))]
pub fn list_demo_only() -> Vec<DeviceInfo> {
    vec![demo::info()]
}

#[cfg(feature = "hardware")]
pub fn open(id: &str, fw_dirs: &[PathBuf], sigrok: &[sigrok::SigrokDevice]) -> Result<Box<dyn Driver>, String> {
    if id == demo::ID {
        return Ok(Box::new(demo::Demo));
    }
    if id.starts_with("fx2:") {
        return Ok(Box::new(fx2lafw::Fx2::new(id, fw_dirs.to_vec())?));
    }
    if id.starts_with("saleae:") {
        return Ok(Box::new(saleae::Saleae::new(id, fw_dirs.to_vec())?));
    }
    if id.starts_with("slogic:") {
        return Ok(Box::new(slogic::SLogic::new(id)?));
    }
    if id.starts_with("pico:") {
        return pico::open(id);
    }
    if id.starts_with(sump::ID_PREFIX) {
        return sump::open(id);
    }
    if id.starts_with("sigrok:") {
        let dev = sigrok.iter().find(|d| d.info.id == id).ok_or_else(|| format!("Device {id} not found; rescan devices"))?;
        return Ok(Box::new(sigrok::Sigrok::new(dev.clone())));
    }
    Err(format!("Unknown device {id}"))
}

#[cfg(not(feature = "hardware"))]
pub fn open_demo_only(id: &str) -> Result<Box<dyn Driver>, String> {
    if id == demo::ID {
        return Ok(Box::new(demo::Demo));
    }
    Err(format!("Device {id} is not available in the read-only web viewer"))
}

#[cfg(all(test, feature = "hardware"))]
mod tests {
    use super::*;

    #[test]
    fn winusb_driver_compatibility_checks_service_names() {
        assert!(driver_is_winusb_compatible(Some("WinUSB")));
        assert!(driver_is_winusb_compatible(Some("winusb")));
        assert!(driver_is_winusb_compatible(Some(" WINUSB ")));
        assert!(driver_is_winusb_compatible(Some("usbccgp")));
        assert!(driver_is_winusb_compatible(Some("USBCCGP")));
        assert!(!driver_is_winusb_compatible(None));
        assert!(!driver_is_winusb_compatible(Some("")));
        assert!(!driver_is_winusb_compatible(Some("libusbK")));
        assert!(!driver_is_winusb_compatible(Some("libusb0")));
        assert!(!driver_is_winusb_compatible(Some("CyUSB3")));
        assert!(!driver_is_winusb_compatible(Some("SaleaeLogic")));
    }

    #[test]
    fn missing_winusb_message_is_clear_and_actionable() {
        let msg = missing_winusb_message("Saleae Logic (FX2 clone)");
        assert!(msg.contains("WinUSB driver"));
        assert!(msg.contains("Install USB driver"));
    }
}
