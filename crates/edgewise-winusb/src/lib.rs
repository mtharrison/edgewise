//! Windows WinUSB driver provisioning logic scoped strictly to Edgewise's
//! supported USB logic analyzer VID:PIDs.
//!
//! On Windows x86_64, [`LibWdiBackend`] invokes `libwdi` (via `wdi-rs`) to
//! prepare and install WinUSB drivers for supported analyzers without requiring
//! Zadig. All allow-list enforcement, already-bound no-op checks, and CLI
//! orchestration live in pure platform-independent Rust so they can be
//! thoroughly unit-tested on every OS.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A USB logic analyzer VID:PID that Edgewise is permitted to bind to WinUSB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SupportedDevice {
    pub vid: u16,
    pub pid: u16,
    pub name: &'static str,
    pub inf_stem: &'static str,
}

/// Hardcoded allow-list of every USB analyzer VID:PID supported natively by
/// Edgewise (`fx2lafw` and `saleae`). Any device outside this table is
/// unconditionally rejected so unknown or non-analyzer devices are never touched.
pub const SUPPORTED_DEVICES: &[SupportedDevice] = &[
    SupportedDevice { vid: 0x0925, pid: 0x3881, name: "Saleae Logic (FX2 clone)", inf_stem: "edgewise_fx2_0925_3881" },
    SupportedDevice { vid: 0x04b4, pid: 0x8613, name: "Cypress FX2", inf_stem: "edgewise_fx2_04b4_8613" },
    SupportedDevice { vid: 0x1d50, pid: 0x608c, name: "sigrok FX2 LA (8ch)", inf_stem: "edgewise_fx2_1d50_608c" },
    SupportedDevice { vid: 0x1d50, pid: 0x608d, name: "sigrok FX2 LA (16ch)", inf_stem: "edgewise_fx2_1d50_608d" },
    SupportedDevice { vid: 0x08a9, pid: 0x0014, name: "CWAV USBee AX", inf_stem: "edgewise_fx2_08a9_0014" },
    SupportedDevice { vid: 0x08a9, pid: 0x0015, name: "CWAV USBee DX", inf_stem: "edgewise_fx2_08a9_0015" },
    SupportedDevice { vid: 0x08a9, pid: 0x0009, name: "CWAV USBee SX", inf_stem: "edgewise_fx2_08a9_0009" },
    SupportedDevice { vid: 0x08a9, pid: 0x0005, name: "CWAV USBee ZX", inf_stem: "edgewise_fx2_08a9_0005" },
    SupportedDevice { vid: 0x21a9, pid: 0x1004, name: "Saleae Logic 8", inf_stem: "edgewise_saleae_21a9_1004" },
];

pub fn find_supported(vid: u16, pid: u16) -> Option<&'static SupportedDevice> {
    SUPPORTED_DEVICES.iter().find(|d| d.vid == vid && d.pid == pid)
}

/// True when the Windows driver string already indicates Microsoft's WinUSB.
pub fn is_already_winusb(driver: Option<&str>) -> bool {
    driver.is_some_and(|d| d.trim().eq_ignore_ascii_case("winusb"))
}

/// Representation of a USB device enumerated by libwdi (or synthetic entry when
/// pre-staging a driver package into the Windows Driver Store for an unplugged
/// supported analyzer).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbDeviceEntry {
    pub vid: u16,
    pub pid: u16,
    pub is_composite: bool,
    pub mi: u8,
    pub desc: Option<String>,
    pub driver: Option<String>,
    pub device_id: Option<String>,
    pub hardware_id: Option<String>,
    pub compatible_id: Option<String>,
    pub upper_filter: Option<String>,
    pub driver_version: u64,
}

impl UsbDeviceEntry {
    pub fn unplugged_for(spec: &SupportedDevice) -> Self {
        Self {
            vid: spec.vid,
            pid: spec.pid,
            is_composite: false,
            mi: 0,
            desc: Some(spec.name.to_string()),
            driver: None,
            device_id: None,
            hardware_id: Some(format!("USB\\VID_{:04X}&PID_{:04X}", spec.vid, spec.pid)),
            compatible_id: None,
            upper_filter: None,
            driver_version: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed,
    AlreadyInstalled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WdiCallError {
    NeedsAdmin,
    UserCancelled,
    UnsupportedPlatform(String),
    Failed(String),
}

impl std::fmt::Display for WdiCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WdiCallError::NeedsAdmin => write!(f, "Administrator privileges are required to install Windows USB drivers."),
            WdiCallError::UserCancelled => write!(f, "Driver installation was cancelled."),
            WdiCallError::UnsupportedPlatform(msg) => write!(f, "{msg}"),
            WdiCallError::Failed(msg) => write!(f, "{msg}"),
        }
    }
}

pub trait WdiBackend {
    fn list_all_devices(&self) -> Result<Vec<UsbDeviceEntry>, WdiCallError>;
    fn install_winusb(&self, device: &UsbDeviceEntry, spec: &SupportedDevice) -> Result<InstallOutcome, WdiCallError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallStatus {
    Installed,
    AlreadyInstalled,
    NeedsDriver,
    NotFound,
    Unsupported,
    NeedsAdmin,
    Cancelled,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallReport {
    pub status: InstallStatus,
    pub message: String,
    pub installed: usize,
    pub already_winusb: usize,
    pub prestaged: usize,
    pub failed: usize,
}

impl InstallReport {
    pub fn exit_code(&self) -> i32 {
        match self.status {
            InstallStatus::Installed | InstallStatus::AlreadyInstalled => 0,
            InstallStatus::NeedsDriver => 0,
            InstallStatus::Unsupported => 2,
            InstallStatus::NotFound => 3,
            InstallStatus::NeedsAdmin => 4,
            InstallStatus::Cancelled => 5,
            InstallStatus::Error => 1,
        }
    }
}

/// Bind WinUSB for a single supported VID:PID.
///
/// Rejects any VID:PID outside [`SUPPORTED_DEVICES`], and treats devices
/// already bound to WinUSB as a safe no-op.
pub fn install_for_vid_pid<B: WdiBackend>(backend: &B, vid: u16, pid: u16, prestage: bool) -> InstallReport {
    let Some(spec) = find_supported(vid, pid) else {
        return InstallReport {
            status: InstallStatus::Unsupported,
            message: format!(
                "Refusing to modify USB driver for unsupported device {:04x}:{:04x}. Only Edgewise logic analyzers are permitted.",
                vid, pid
            ),
            installed: 0,
            already_winusb: 0,
            prestaged: 0,
            failed: 0,
        };
    };

    let devices = match backend.list_all_devices() {
        Ok(list) => list,
        Err(err) => return report_from_wdi_error(err),
    };

    let matching: Vec<&UsbDeviceEntry> = devices.iter().filter(|d| d.vid == vid && d.pid == pid).collect();

    if matching.is_empty() {
        if !prestage {
            return InstallReport {
                status: InstallStatus::NotFound,
                message: format!(
                    "{} ({:04x}:{:04x}) is not currently connected. Plug in the board and try again.",
                    spec.name, vid, pid
                ),
                installed: 0,
                already_winusb: 0,
                prestaged: 0,
                failed: 0,
            };
        }
        let synthetic = UsbDeviceEntry::unplugged_for(spec);
        return match backend.install_winusb(&synthetic, spec) {
            Ok(InstallOutcome::Installed) => InstallReport {
                status: InstallStatus::Installed,
                message: format!("Pre-staged WinUSB driver for {} ({:04x}:{:04x}).", spec.name, vid, pid),
                installed: 0,
                already_winusb: 0,
                prestaged: 1,
                failed: 0,
            },
            Ok(InstallOutcome::AlreadyInstalled) => InstallReport {
                status: InstallStatus::AlreadyInstalled,
                message: format!("WinUSB driver is already staged for {} ({:04x}:{:04x}).", spec.name, vid, pid),
                installed: 0,
                already_winusb: 1,
                prestaged: 0,
                failed: 0,
            },
            Err(err) => report_from_wdi_error(err),
        };
    }

    let mut installed = 0usize;
    let mut already_winusb = 0usize;
    let mut failed = 0usize;
    let mut last_err: Option<WdiCallError> = None;

    for dev in matching {
        if is_already_winusb(dev.driver.as_deref()) {
            already_winusb += 1;
            continue;
        }
        match backend.install_winusb(dev, spec) {
            Ok(InstallOutcome::Installed) => installed += 1,
            Ok(InstallOutcome::AlreadyInstalled) => already_winusb += 1,
            Err(err) => {
                failed += 1;
                last_err = Some(err);
            }
        }
    }

    if failed > 0 && installed == 0 && already_winusb == 0 {
        return report_from_wdi_error(last_err.unwrap_or_else(|| WdiCallError::Failed("Driver install failed".into())));
    }
    if installed > 0 {
        InstallReport {
            status: InstallStatus::Installed,
            message: format!("Installed WinUSB driver for {} ({:04x}:{:04x}).", spec.name, vid, pid),
            installed,
            already_winusb,
            prestaged: 0,
            failed,
        }
    } else {
        InstallReport {
            status: InstallStatus::AlreadyInstalled,
            message: format!("{} ({:04x}:{:04x}) is already using the WinUSB driver.", spec.name, vid, pid),
            installed: 0,
            already_winusb,
            prestaged: 0,
            failed,
        }
    }
}

/// Bind WinUSB for every connected device matching [`SUPPORTED_DEVICES`],
/// skipping any device already bound to WinUSB and never touching unknown USB
/// devices. When `prestage` is true, also pre-stages WinUSB packages into the
/// Windows Driver Store for supported analyzers that are not currently plugged in.
/// Connected analyzers go first: the installer doesn't wait for this to finish,
/// so the board in front of the user should be ready soonest.
pub fn install_all_supported<B: WdiBackend>(backend: &B, prestage: bool) -> InstallReport {
    let devices = match backend.list_all_devices() {
        Ok(list) => list,
        Err(err) => return report_from_wdi_error(err),
    };

    let mut installed = 0usize;
    let mut already_winusb = 0usize;
    let mut prestaged = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<WdiCallError> = None;

    let (connected, unplugged): (Vec<&SupportedDevice>, Vec<&SupportedDevice>) = SUPPORTED_DEVICES
        .iter()
        .partition(|s| devices.iter().any(|d| d.vid == s.vid && d.pid == s.pid));

    for spec in connected.into_iter().chain(unplugged) {
        let matching: Vec<&UsbDeviceEntry> = devices
            .iter()
            .filter(|d| d.vid == spec.vid && d.pid == spec.pid)
            .collect();

        if matching.is_empty() {
            if prestage {
                let synthetic = UsbDeviceEntry::unplugged_for(spec);
                match backend.install_winusb(&synthetic, spec) {
                    Ok(InstallOutcome::Installed) => prestaged += 1,
                    Ok(InstallOutcome::AlreadyInstalled) => already_winusb += 1,
                    Err(err) => {
                        if matches!(err, WdiCallError::NeedsAdmin | WdiCallError::UserCancelled) {
                            return report_from_wdi_error(err);
                        }
                        failed += 1;
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                    }
                }
            }
            continue;
        }

        for dev in matching {
            if is_already_winusb(dev.driver.as_deref()) {
                already_winusb += 1;
                continue;
            }
            match backend.install_winusb(dev, spec) {
                Ok(InstallOutcome::Installed) => installed += 1,
                Ok(InstallOutcome::AlreadyInstalled) => already_winusb += 1,
                Err(err) => {
                    if matches!(err, WdiCallError::NeedsAdmin | WdiCallError::UserCancelled) {
                        return report_from_wdi_error(err);
                    }
                    failed += 1;
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
    }

    if failed > 0 && installed == 0 && prestaged == 0 && already_winusb == 0 {
        return report_from_wdi_error(first_err.unwrap_or_else(|| WdiCallError::Failed("Driver install failed".into())));
    }

    if installed > 0 || prestaged > 0 {
        InstallReport {
            status: InstallStatus::Installed,
            message: format!(
                "WinUSB driver setup finished: {installed} bound, {prestaged} pre-staged, {already_winusb} already WinUSB, {failed} failed."
            ),
            installed,
            already_winusb,
            prestaged,
            failed,
        }
    } else {
        InstallReport {
            status: InstallStatus::AlreadyInstalled,
            message: if already_winusb > 0 {
                format!("All connected Edgewise logic analyzers ({already_winusb}) are already using WinUSB.")
            } else {
                "No supported Edgewise logic analyzers needed driver changes.".into()
            },
            installed: 0,
            already_winusb,
            prestaged: 0,
            failed,
        }
    }
}

/// Inspect whether a supported analyzer VID:PID is connected and bound to WinUSB.
pub fn check_vid_pid<B: WdiBackend>(backend: &B, vid: u16, pid: u16) -> InstallReport {
    let Some(spec) = find_supported(vid, pid) else {
        return InstallReport {
            status: InstallStatus::Unsupported,
            message: format!("Unsupported USB device {:04x}:{:04x}.", vid, pid),
            installed: 0,
            already_winusb: 0,
            prestaged: 0,
            failed: 0,
        };
    };

    let devices = match backend.list_all_devices() {
        Ok(list) => list,
        Err(err) => return report_from_wdi_error(err),
    };

    let matching: Vec<&UsbDeviceEntry> = devices.iter().filter(|d| d.vid == vid && d.pid == pid).collect();
    if matching.is_empty() {
        return InstallReport {
            status: InstallStatus::NotFound,
            message: format!("{} ({:04x}:{:04x}) is not connected.", spec.name, vid, pid),
            installed: 0,
            already_winusb: 0,
            prestaged: 0,
            failed: 0,
        };
    }

    let already = matching.iter().filter(|d| is_already_winusb(d.driver.as_deref())).count();
    if already == matching.len() {
        InstallReport {
            status: InstallStatus::AlreadyInstalled,
            message: format!("{} ({:04x}:{:04x}) is bound to WinUSB.", spec.name, vid, pid),
            installed: 0,
            already_winusb: already,
            prestaged: 0,
            failed: 0,
        }
    } else {
        let current = matching
            .iter()
            .find(|d| !is_already_winusb(d.driver.as_deref()))
            .and_then(|d| d.driver.as_deref())
            .unwrap_or("none");
        InstallReport {
            status: InstallStatus::NeedsDriver,
            message: format!(
                "{} ({:04x}:{:04x}) is currently using driver '{current}' instead of WinUSB.",
                spec.name, vid, pid
            ),
            installed: 0,
            already_winusb: already,
            prestaged: 0,
            failed: 0,
        }
    }
}

fn report_from_wdi_error(err: WdiCallError) -> InstallReport {
    let status = match err {
        WdiCallError::NeedsAdmin => InstallStatus::NeedsAdmin,
        WdiCallError::UserCancelled => InstallStatus::Cancelled,
        WdiCallError::UnsupportedPlatform(_) | WdiCallError::Failed(_) => InstallStatus::Error,
    };
    InstallReport {
        status,
        message: err.to_string(),
        installed: 0,
        already_winusb: 0,
        prestaged: 0,
        failed: 1,
    }
}

// ---- CLI argument parsing & status file I/O ----

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    InstallOne { vid: u16, pid: u16, prestage: bool, status_file: Option<PathBuf> },
    InstallAll { prestage: bool, status_file: Option<PathBuf> },
    Check { vid: u16, pid: u16, status_file: Option<PathBuf> },
    ListSupported,
}

pub fn parse_hex_u16(s: &str) -> Result<u16, String> {
    let trimmed = s.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.is_empty() || hex.len() > 4 {
        return Err(format!("Invalid 16-bit hex USB id: '{s}'"));
    }
    u16::from_str_radix(hex, 16).map_err(|_| format!("Invalid 16-bit hex USB id: '{s}'"))
}

pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Command, String> {
    let mut iter = args.into_iter();
    let mut vid: Option<u16> = None;
    let mut pid: Option<u16> = None;
    let mut install_all = false;
    let mut check = false;
    let mut list_supported = false;
    let mut prestage = false;
    let mut status_file: Option<PathBuf> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--vid" => {
                let v = iter.next().ok_or("Missing value for --vid")?;
                vid = Some(parse_hex_u16(&v)?);
            }
            "--pid" => {
                let p = iter.next().ok_or("Missing value for --pid")?;
                pid = Some(parse_hex_u16(&p)?);
            }
            "--install-all" => install_all = true,
            "--check" => check = true,
            "--list-supported" => list_supported = true,
            "--prestage" => prestage = true,
            "--status-file" => {
                let path = iter.next().ok_or("Missing value for --status-file")?;
                status_file = Some(PathBuf::from(path));
            }
            other => return Err(format!("Unknown argument: {other}")),
        }
    }

    if list_supported {
        return Ok(Command::ListSupported);
    }
    if install_all {
        if vid.is_some() || pid.is_some() || check {
            return Err("--install-all cannot be combined with --vid, --pid, or --check".into());
        }
        return Ok(Command::InstallAll { prestage, status_file });
    }
    match (vid, pid) {
        (Some(v), Some(p)) if check => Ok(Command::Check { vid: v, pid: p, status_file }),
        (Some(v), Some(p)) => Ok(Command::InstallOne { vid: v, pid: p, prestage, status_file }),
        _ => Err("Specify either --install-all, --list-supported, or both --vid <hex> and --pid <hex>".into()),
    }
}

pub fn write_status_file(path: &Path, report: &InstallReport) -> Result<(), String> {
    let json = serde_json::to_string_pretty(report).map_err(|e| e.to_string())?;
    std::fs::write(path, json).map_err(|e| format!("Writing {}: {e}", path.display()))
}

// ---- Platform backend ----

/// Repeats `call` while it fails with an error `is_busy` accepts, up to `attempts` calls.
///
/// libwdi fails with `Busy` when another process is using it, which happens when
/// the user installs a driver in the app while the installer's run is still going.
pub fn retry_while_busy<T, E>(
    attempts: u32,
    delay: Duration,
    is_busy: impl Fn(&E) -> bool,
    mut call: impl FnMut() -> Result<T, E>,
) -> Result<T, E> {
    for _ in 1..attempts {
        match call() {
            Err(e) if is_busy(&e) => std::thread::sleep(delay),
            done => return done,
        }
    }
    call()
}

pub struct NativeBackend;

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
struct TempDirGuard(PathBuf);

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
fn map_wdi_err(err: wdi_rs::Error, action: &str) -> WdiCallError {
    match err {
        wdi_rs::Error::NeedsAdmin => WdiCallError::NeedsAdmin,
        wdi_rs::Error::UserCancel => WdiCallError::UserCancelled,
        other => WdiCallError::Failed(format!("libwdi {action} failed: {other}")),
    }
}

/// Waits up to a minute for another process to finish with libwdi.
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
fn wdi_call<T>(call: impl FnMut() -> Result<T, wdi_rs::Error>) -> Result<T, wdi_rs::Error> {
    retry_while_busy(120, Duration::from_millis(500), |e| matches!(e, wdi_rs::Error::Busy), call)
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
impl WdiBackend for NativeBackend {
    fn list_all_devices(&self) -> Result<Vec<UsbDeviceEntry>, WdiCallError> {
        let list = wdi_call(|| {
            wdi_rs::create_list(wdi_rs::CreateListOptions {
                list_all: true,
                list_hubs: false,
                trim_whitespaces: true,
            })
        })
        .map_err(|e| map_wdi_err(e, "device enumeration"))?;

        Ok(list
            .iter()
            .map(|d| UsbDeviceEntry {
                vid: d.vid,
                pid: d.pid,
                is_composite: d.is_composite,
                mi: d.mi,
                desc: d.desc,
                driver: d.driver,
                device_id: d.device_id,
                hardware_id: d.hardware_id,
                compatible_id: d.compatible_id,
                upper_filter: d.upper_filter,
                driver_version: d.driver_version,
            })
            .collect())
    }

    fn install_winusb(&self, device: &UsbDeviceEntry, spec: &SupportedDevice) -> Result<InstallOutcome, WdiCallError> {
        if is_already_winusb(device.driver.as_deref()) {
            return Ok(InstallOutcome::AlreadyInstalled);
        }

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "edgewise-winusb-{}-{:04x}-{:04x}-{unique}",
            std::process::id(),
            spec.vid,
            spec.pid
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| WdiCallError::Failed(format!("Creating temp driver folder {}: {e}", dir.display())))?;
        let _guard = TempDirGuard(dir.clone());

        let dir_str = dir
            .to_str()
            .ok_or_else(|| WdiCallError::Failed("Temporary driver folder path is not valid UTF-8".into()))?;
        let inf_name = format!("{}.inf", spec.inf_stem);

        let wdi_dev = wdi_rs::Device {
            vid: device.vid,
            pid: device.pid,
            is_composite: device.is_composite,
            mi: device.mi,
            desc: device.desc.clone().or_else(|| Some(spec.name.to_string())),
            driver: device.driver.clone(),
            device_id: device.device_id.clone(),
            hardware_id: device.hardware_id.clone(),
            compatible_id: device.compatible_id.clone(),
            upper_filter: device.upper_filter.clone(),
            driver_version: device.driver_version,
        };

        let prep_opts = wdi_rs::PrepareDriverOptions {
            driver_type: wdi_rs::DriverType::WinUsb,
            vendor_name: Some("Edgewise".into()),
            external_inf: false,
            ..Default::default()
        };

        wdi_call(|| wdi_rs::prepare_driver(&wdi_dev, dir_str, &inf_name, &prep_opts))
            .map_err(|e| map_wdi_err(e, "prepare_driver"))?;

        let install_opts = wdi_rs::InstallDriverOptions::default();
        match wdi_call(|| wdi_rs::install_driver(&wdi_dev, dir_str, &inf_name, &install_opts)) {
            Ok(()) => Ok(InstallOutcome::Installed),
            Err(wdi_rs::Error::Exists) => Ok(InstallOutcome::AlreadyInstalled),
            Err(e) => Err(map_wdi_err(e, "install_driver")),
        }
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
impl WdiBackend for NativeBackend {
    fn list_all_devices(&self) -> Result<Vec<UsbDeviceEntry>, WdiCallError> {
        Err(WdiCallError::UnsupportedPlatform(
            "WinUSB driver installation is only supported on Windows x86_64.".into(),
        ))
    }

    fn install_winusb(&self, _device: &UsbDeviceEntry, _spec: &SupportedDevice) -> Result<InstallOutcome, WdiCallError> {
        Err(WdiCallError::UnsupportedPlatform(
            "WinUSB driver installation is only supported on Windows x86_64.".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct MockBackend {
        devices: Vec<UsbDeviceEntry>,
        installed: RefCell<Vec<(u16, u16, Option<String>)>>,
        fail_with: Option<WdiCallError>,
    }

    impl MockBackend {
        fn with_devices(devices: Vec<UsbDeviceEntry>) -> Self {
            Self { devices, installed: RefCell::new(Vec::new()), fail_with: None }
        }
    }

    impl WdiBackend for MockBackend {
        fn list_all_devices(&self) -> Result<Vec<UsbDeviceEntry>, WdiCallError> {
            Ok(self.devices.clone())
        }

        fn install_winusb(&self, device: &UsbDeviceEntry, _spec: &SupportedDevice) -> Result<InstallOutcome, WdiCallError> {
            if let Some(ref err) = self.fail_with {
                return Err(err.clone());
            }
            self.installed
                .borrow_mut()
                .push((device.vid, device.pid, device.device_id.clone()));
            Ok(InstallOutcome::Installed)
        }
    }

    fn dev(vid: u16, pid: u16, driver: Option<&str>, id: &str) -> UsbDeviceEntry {
        UsbDeviceEntry {
            vid,
            pid,
            is_composite: false,
            mi: 0,
            desc: Some(format!("USB {:04x}:{:04x}", vid, pid)),
            driver: driver.map(String::from),
            device_id: Some(id.to_string()),
            hardware_id: Some(format!("USB\\VID_{:04X}&PID_{:04X}", vid, pid)),
            compatible_id: None,
            upper_filter: None,
            driver_version: 0,
        }
    }

    #[test]
    fn allow_list_matches_fx2_and_saleae_drivers() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../logic-core/src/devices");
        let fx2 = std::fs::read_to_string(root.join("fx2lafw.rs")).expect("read fx2lafw.rs");
        let saleae = std::fs::read_to_string(root.join("saleae.rs")).expect("read saleae.rs");

        // Extract every `vid: 0x...., pid: 0x....` from fx2lafw.rs.
        let mut expected = Vec::new();
        for line in fx2.lines() {
            if let (Some(v), Some(p)) = (line.find("vid: 0x"), line.find("pid: 0x")) {
                let vid = u16::from_str_radix(&line[v + 7..v + 11], 16).unwrap();
                let pid = u16::from_str_radix(&line[p + 7..p + 11], 16).unwrap();
                expected.push((vid, pid));
            }
        }
        assert!(saleae.contains("const VID_SALEAE: u16 = 0x21a9;"));
        assert!(saleae.contains("const PID_LOGIC_8: u16 = 0x1004;"));
        expected.push((0x21a9, 0x1004));

        assert_eq!(expected.len(), SUPPORTED_DEVICES.len());
        for (vid, pid) in expected {
            assert!(
                find_supported(vid, pid).is_some(),
                "VID:PID {:04x}:{:04x} missing from SUPPORTED_DEVICES",
                vid,
                pid
            );
        }
    }

    #[test]
    fn rejects_unknown_or_non_analyzer_usb_devices() {
        // Common non-analyzer devices (FTDI, Logitech mouse, Apple keyboard) must never be touched.
        let backend = MockBackend::with_devices(vec![
            dev(0x0403, 0x6001, Some("FTDIBUS"), "USB\\VID_0403&PID_6001\\1"),
            dev(0x046d, 0xc52b, Some("usbccgp"), "USB\\VID_046D&PID_C52B\\1"),
        ]);
        let r = install_for_vid_pid(&backend, 0x0403, 0x6001, true);
        assert_eq!(r.status, InstallStatus::Unsupported);
        assert_eq!(r.exit_code(), 2);
        assert!(backend.installed.borrow().is_empty());
    }

    #[test]
    fn already_bound_to_winusb_is_safe_noop() {
        let backend = MockBackend::with_devices(vec![
            dev(0x0925, 0x3881, Some("WinUSB"), "USB\\VID_0925&PID_3881\\1"),
            dev(0x21a9, 0x1004, Some("winusb"), "USB\\VID_21A9&PID_1004\\1"),
        ]);

        let r1 = install_for_vid_pid(&backend, 0x0925, 0x3881, false);
        assert_eq!(r1.status, InstallStatus::AlreadyInstalled);
        assert_eq!(r1.already_winusb, 1);
        assert_eq!(r1.installed, 0);
        assert_eq!(r1.exit_code(), 0);

        let r2 = install_for_vid_pid(&backend, 0x21a9, 0x1004, false);
        assert_eq!(r2.status, InstallStatus::AlreadyInstalled);
        assert_eq!(r2.exit_code(), 0);

        assert!(backend.installed.borrow().is_empty(), "WinUSB-bound devices must not be reinstalled");
    }

    #[test]
    fn installs_only_missing_winusb_for_matching_analyzer() {
        let backend = MockBackend::with_devices(vec![
            dev(0x0925, 0x3881, None, "USB\\VID_0925&PID_3881\\A"),
            dev(0x0925, 0x3881, Some("WinUSB"), "USB\\VID_0925&PID_3881\\B"),
            dev(0x0403, 0x6001, None, "USB\\VID_0403&PID_6001\\OTHER"),
        ]);

        let r = install_for_vid_pid(&backend, 0x0925, 0x3881, false);
        assert_eq!(r.status, InstallStatus::Installed);
        assert_eq!(r.installed, 1);
        assert_eq!(r.already_winusb, 1);
        assert_eq!(r.exit_code(), 0);

        let calls = backend.installed.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0], (0x0925, 0x3881, Some("USB\\VID_0925&PID_3881\\A".into())));
    }

    #[test]
    fn install_all_respects_allow_list_noop_and_prestage() {
        let backend = MockBackend::with_devices(vec![
            dev(0x0925, 0x3881, Some("WinUSB"), "USB\\VID_0925&PID_3881\\1"),
            dev(0x21a9, 0x1004, Some("SaleaeLogic"), "USB\\VID_21A9&PID_1004\\1"),
            dev(0x1234, 0x5678, None, "USB\\VID_1234&PID_5678\\UNKNOWN"),
        ]);

        // Without prestage: binds Saleae Logic 8 only, skips FX2 (already WinUSB), ignores 1234:5678.
        let r = install_all_supported(&backend, false);
        assert_eq!(r.status, InstallStatus::Installed);
        assert_eq!(r.installed, 1);
        assert_eq!(r.already_winusb, 1);
        assert_eq!(r.prestaged, 0);
        assert_eq!(backend.installed.borrow().len(), 1);
        assert_eq!(backend.installed.borrow()[0].0, 0x21a9);

        // With prestage: also pre-stages the 7 unplugged supported analyzer VID:PIDs.
        backend.installed.borrow_mut().clear();
        let r2 = install_all_supported(&backend, true);
        assert_eq!(r2.status, InstallStatus::Installed);
        assert_eq!(r2.installed, 1);
        assert_eq!(r2.already_winusb, 1);
        assert_eq!(r2.prestaged, SUPPORTED_DEVICES.len() - 2);
        // Never touches 1234:5678.
        assert!(backend.installed.borrow().iter().all(|(v, p, _)| find_supported(*v, *p).is_some()));
    }

    #[test]
    fn install_all_sets_up_connected_analyzers_before_prestaging() {
        // Saleae Logic 8 is last in SUPPORTED_DEVICES.
        let backend = MockBackend::with_devices(vec![dev(0x21a9, 0x1004, None, "USB\\VID_21A9&PID_1004\\1")]);
        let r = install_all_supported(&backend, true);
        assert_eq!((r.installed, r.prestaged), (1, SUPPORTED_DEVICES.len() - 1));
        let calls = backend.installed.borrow();
        assert_eq!((calls[0].0, calls[0].1), (0x21a9, 0x1004));
    }

    #[test]
    fn retry_while_busy_waits_for_busy_only_and_gives_up() {
        let run = |attempts, results: &[Result<u8, &'static str>]| {
            let mut calls = 0;
            let r = retry_while_busy(attempts, Duration::ZERO, |e| *e == "busy", || {
                calls += 1;
                results[calls - 1]
            });
            (r, calls)
        };
        assert_eq!(run(5, &[Err("busy"), Err("busy"), Ok(1)]), (Ok(1), 3));
        assert_eq!(run(5, &[Err("other"), Ok(1)]), (Err("other"), 1));
        assert_eq!(run(2, &[Err("busy"), Err("busy"), Ok(1)]), (Err("busy"), 2));
    }

    #[test]
    fn check_reports_needs_driver_vs_already_winusb_vs_not_found() {
        let backend = MockBackend::with_devices(vec![
            dev(0x0925, 0x3881, Some("WinUSB"), "USB\\VID_0925&PID_3881\\1"),
            dev(0x21a9, 0x1004, Some("CyUSB3"), "USB\\VID_21A9&PID_1004\\1"),
        ]);

        assert_eq!(check_vid_pid(&backend, 0x0925, 0x3881).status, InstallStatus::AlreadyInstalled);
        assert_eq!(check_vid_pid(&backend, 0x21a9, 0x1004).status, InstallStatus::NeedsDriver);
        assert_eq!(check_vid_pid(&backend, 0x04b4, 0x8613).status, InstallStatus::NotFound);
        assert_eq!(check_vid_pid(&backend, 0xdead, 0xbeef).status, InstallStatus::Unsupported);
    }

    #[test]
    fn cli_argument_parsing_and_status_file_roundtrip() {
        assert_eq!(
            parse_args(["--vid", "0x0925", "--pid", "3881"].into_iter().map(String::from)).unwrap(),
            Command::InstallOne { vid: 0x0925, pid: 0x3881, prestage: false, status_file: None }
        );
        assert_eq!(
            parse_args(["--install-all", "--prestage"].into_iter().map(String::from)).unwrap(),
            Command::InstallAll { prestage: true, status_file: None }
        );
        assert!(parse_args(["--vid", "0925"].into_iter().map(String::from)).is_err());
        assert!(parse_args(["--vid", "zzzz", "--pid", "3881"].into_iter().map(String::from)).is_err());

        let path = std::env::temp_dir().join(format!("edgewise-winusb-test-{}.json", std::process::id()));
        let report = InstallReport {
            status: InstallStatus::AlreadyInstalled,
            message: "Already WinUSB".into(),
            installed: 0,
            already_winusb: 1,
            prestaged: 0,
            failed: 0,
        };
        write_status_file(&path, &report).unwrap();
        let parsed: InstallReport = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed, report);
        let _ = std::fs::remove_file(&path);
    }
}
