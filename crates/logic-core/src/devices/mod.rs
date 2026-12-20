//! Capture sources.

pub mod demo;
pub mod fx2lafw;
pub mod saleae;
pub mod sigrok;

use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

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
}

pub trait Driver: Send {
    fn channels(&self) -> usize;
    /// Stream samples into `sink` until it returns false or `stop` is set.
    fn acquire(
        &mut self,
        samplerate: u64,
        sink: &mut dyn FnMut(&[u8]) -> bool,
        stop: &AtomicBool,
        progress: &dyn Fn(&str),
    ) -> Result<(), String>;
}

/// A device that went quiet mid-capture; `why` is an optional " (reason)".
pub(crate) fn stall_message(samples: u64, why: &str) -> String {
    format!(
        "Device stopped sending after {samples} samples{why}. Captured data was kept. \
         Try another cable or USB port, or a lower sample rate."
    )
}

/// Deterministic FNV-1a 64-bit hash of USB bus identifier and physical port chain.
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

/// Native USB boards (FX2, Saleae), then devices from the last sigrok scan, then Demo.
pub fn list(fw_dirs: &[PathBuf], sigrok: &[sigrok::SigrokDevice]) -> Vec<DeviceInfo> {
    let mut v = fx2lafw::scan(fw_dirs);
    v.extend(saleae::scan(fw_dirs));
    v.extend(sigrok.iter().map(|d| d.info.clone()));
    v.push(demo::info());
    v
}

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
    if id.starts_with("sigrok:") {
        let dev = sigrok.iter().find(|d| d.info.id == id).ok_or_else(|| format!("Device {id} not found; rescan devices"))?;
        return Ok(Box::new(sigrok::Sigrok::new(dev.clone())));
    }
    Err(format!("Unknown device {id}"))
}
