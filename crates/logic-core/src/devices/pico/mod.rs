//! Native USB CDC serial drivers for Raspberry Pi Pico / Pico 2 logic analyzers
//! running either `sigrok-pico` or `gusmanb/logicanalyzer` firmware.
//!
//! Because both firmwares enumerate as standard USB CDC ACM serial devices,
//! they work out of the box on Windows, macOS, and Linux without Zadig/WinUSB
//! driver replacement or `sigrok-cli`.

pub mod gusmanb;
pub mod sigrok_pico;

use super::{DeviceInfo, Driver};
use parking_lot::Mutex;
use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, SerialPortInfo, SerialPortType, StopBits, UsbPortInfo};
use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::sync::OnceLock;
use std::time::Duration;

/// Dr. Gusman's official pid.codes USB VID:PID (`Firmware/LogicAnalyzer_V2/CMakeLists.txt`).
pub const VID_GUSMANB: u16 = 0x1209;
pub const PID_GUSMANB: u16 = 0x3020;

/// Raspberry Pi Pico SDK USB VID (`0x2e8a`).
pub const VID_RASPBERRY_PI: u16 = 0x2e8a;

/// Official Raspberry Pi Pico SDK USB CDC PIDs (`stdio_usb_descriptors.c`):
/// - `0x000a`: RP2040 Pico SDK USB CDC
/// - `0x0009`: RP2350 (Pico 2) Pico SDK USB CDC
/// BOOTSEL (`0x0003`/`0x000f`), Picoprobe (`0x0004`), MicroPython (`0x0005`),
/// and Debugprobe (`0x000c`) are explicitly excluded.
const PICO_CDC_PIDS: &[u16] = &[0x0009, 0x000a];

const SERIAL_BAUD: u32 = 115_200;

/// Order in which to probe a candidate serial port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeOrder {
    SigrokFirst,
    GusmanbFirst,
}

/// Identified Pico analyzer firmware + hardware capabilities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PicoIdentity {
    SigrokPico(sigrok_pico::SigrokPicoIdentity),
    Gusmanb(gusmanb::GusmanbIdentity),
}

impl PicoIdentity {
    pub fn to_device_info(&self, port_name: &str) -> DeviceInfo {
        match self {
            PicoIdentity::SigrokPico(id) => id.to_device_info(port_name),
            PicoIdentity::Gusmanb(id) => id.to_device_info(port_name),
        }
    }
}

/// Minimal serial I/O abstraction so protocol engines can be tested end-to-end
/// with recorded fixtures without physical hardware.
pub trait SerialIo: Send {
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()>;
    fn flush(&mut self) -> io::Result<()>;
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn set_timeout(&mut self, timeout: Duration) -> io::Result<()>;
    fn clear_input(&mut self) -> io::Result<()>;
}

pub(crate) struct RealSerialPort {
    inner: Box<dyn SerialPort>,
}

impl RealSerialPort {
    pub(crate) fn new(inner: Box<dyn SerialPort>) -> Self {
        Self { inner }
    }
}

impl SerialIo for RealSerialPort {
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        Write::write_all(&mut *self.inner, buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Write::flush(&mut *self.inner)
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Read::read(&mut *self.inner, buf)
    }

    fn set_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        self.inner.set_timeout(timeout).map_err(io::Error::from)
    }

    fn clear_input(&mut self) -> io::Result<()> {
        self.inner.clear(ClearBuffer::Input).map_err(io::Error::from)
    }
}

pub(crate) fn open_real_serial(port_name: &str, timeout: Duration) -> Result<RealSerialPort, String> {
    let mut port = serialport::new(port_name, SERIAL_BAUD)
        .data_bits(DataBits::Eight)
        .parity(Parity::None)
        .stop_bits(StopBits::One)
        .flow_control(FlowControl::None)
        .timeout(timeout)
        .open()
        .map_err(|e| format!("Failed to open Pico serial port {port_name}: {e}"))?;

    // TinyUSB CDC on RP2040/RP2350 expects DTR asserted before transmitting.
    let _ = port.write_data_terminal_ready(true);
    let _ = port.write_request_to_send(true);
    let _ = port.clear(ClearBuffer::All);

    Ok(RealSerialPort { inner: port })
}

/// True when an `io::Error` represents a normal serial read timeout.
pub(crate) fn is_timeout_error(err: &io::Error) -> bool {
    matches!(err.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock)
}

/// True when an `io::Error` indicates the USB serial device was unplugged or vanished.
pub(crate) fn is_disconnect_error(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::NotFound
            | io::ErrorKind::PermissionDenied
            | io::ErrorKind::UnexpectedEof
    ) {
        return true;
    }

    #[cfg(unix)]
    if let Some(code) = err.raw_os_error() {
        // EIO (5), ENXIO (6), EBADF (9), ENODEV (19) on Linux/macOS
        if matches!(code, 5 | 6 | 9 | 19) {
            return true;
        }
    }

    #[cfg(windows)]
    if let Some(code) = err.raw_os_error() {
        // ERROR_ACCESS_DENIED (5), ERROR_BAD_COMMAND (22), ERROR_GEN_FAILURE (31),
        // ERROR_OPERATION_ABORTED (995), ERROR_DEVICE_NOT_CONNECTED (1167)
        if matches!(code, 5 | 22 | 31 | 995 | 1167) {
            return true;
        }
    }

    let low = err.to_string().to_ascii_lowercase();
    low.contains("disconnected")
        || low.contains("device not configured")
        || low.contains("no such device")
        || low.contains("not connected")
        || low.contains("broken pipe")
}

/// Clear, user-facing disconnect error that reassures the user captured samples were kept.
pub(crate) fn disconnect_message(samples: u64) -> String {
    if samples == 0 {
        "Pico device disconnected before sending any samples.".to_string()
    } else {
        format!("Pico device disconnected after {samples} samples. Captured data was kept.")
    }
}

/// Decide whether a USB serial port is a candidate Pico logic analyzer and
/// which protocol to probe first. Non-Pico USB serial adapters (FTDI, CP210x,
/// Bluetooth, modems, etc.) are skipped so Edgewise never sends probe bytes to
/// unrelated serial hardware.
pub fn classify_usb_candidate(usb: &UsbPortInfo) -> Option<ProbeOrder> {
    if usb.vid == VID_GUSMANB && usb.pid == PID_GUSMANB {
        return Some(ProbeOrder::GusmanbFirst);
    }

    let mfg = usb.manufacturer.as_deref().unwrap_or("").to_ascii_lowercase();
    let prod = usb.product.as_deref().unwrap_or("").to_ascii_lowercase();
    if mfg.contains("gusman") || prod.contains("logicanalyzer") {
        return Some(ProbeOrder::GusmanbFirst);
    }
    if mfg.contains("sigrok") || prod.contains("sigrok") || prod.contains("srpico") {
        return Some(ProbeOrder::SigrokFirst);
    }

    if usb.vid == VID_RASPBERRY_PI && PICO_CDC_PIDS.contains(&usb.pid) {
        return Some(ProbeOrder::SigrokFirst);
    }

    None
}

/// Skip macOS dial-in `/dev/tty.*` duplicates (`serialport` enumerates both
/// `/dev/cu.*` and `/dev/tty.*` for every USB CDC device on macOS).
pub fn skip_platform_duplicate_port(port_name: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        port_name.starts_with("/dev/tty.")
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = port_name;
        false
    }
}

/// Probe an open serial transport for `sigrok-pico` and `gusmanb` in `order`.
pub fn probe_port_with_io(port: &mut dyn SerialIo, order: ProbeOrder) -> Option<PicoIdentity> {
    match order {
        ProbeOrder::SigrokFirst => {
            if let Some(id) = sigrok_pico::probe_serial(port) {
                return Some(PicoIdentity::SigrokPico(id));
            }
            if let Some(id) = gusmanb::probe_serial(port) {
                return Some(PicoIdentity::Gusmanb(id));
            }
            None
        }
        ProbeOrder::GusmanbFirst => {
            if let Some(id) = gusmanb::probe_serial(port) {
                return Some(PicoIdentity::Gusmanb(id));
            }
            if let Some(id) = sigrok_pico::probe_serial(port) {
                return Some(PicoIdentity::SigrokPico(id));
            }
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PortFingerprint {
    vid: u16,
    pid: u16,
    serial_number: Option<String>,
}

impl PortFingerprint {
    fn from_usb(usb: &UsbPortInfo) -> Self {
        Self {
            vid: usb.vid,
            pid: usb.pid,
            serial_number: usb.serial_number.clone(),
        }
    }
}

#[derive(Clone, Debug)]
struct CachedPort {
    fingerprint: PortFingerprint,
    identity: Option<PicoIdentity>,
}

#[derive(Default)]
struct PicoRegistry {
    active_ports: HashSet<String>,
    cache: HashMap<String, CachedPort>,
}

fn registry() -> &'static Mutex<PicoRegistry> {
    static REG: OnceLock<Mutex<PicoRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(PicoRegistry::default()))
}

/// RAII guard marking a serial port as actively capturing so periodic device
/// refreshes never probe or disrupt an active capture.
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

fn probe_real_port(port_name: &str, order: ProbeOrder) -> Option<PicoIdentity> {
    let mut port = open_real_serial(port_name, Duration::from_millis(50)).ok()?;
    probe_port_with_io(&mut port, order)
}

/// Scan connected USB CDC serial ports for `sigrok-pico` and `gusmanb` Pico boards.
///
/// Results are cached per `(port_name, vid, pid, serial)` so regular 3-second UI
/// refreshes do not repeatedly probe idle ports or touch ports currently capturing.
pub fn scan() -> Vec<DeviceInfo> {
    let ports = match serialport::available_ports() {
        Ok(p) => p,
        Err(_) => return Vec::new(),
    };
    scan_with_registry(registry(), ports, probe_real_port)
}

fn scan_with_registry<F>(reg_lock: &Mutex<PicoRegistry>, ports: Vec<SerialPortInfo>, mut probe_fn: F) -> Vec<DeviceInfo>
where
    F: FnMut(&str, ProbeOrder) -> Option<PicoIdentity>,
{
    let mut present: HashSet<String> = HashSet::new();
    let mut candidates: Vec<(String, PortFingerprint, ProbeOrder)> = Vec::new();

    for p in ports {
        if skip_platform_duplicate_port(&p.port_name) {
            continue;
        }
        if super::sump::is_port_active(&p.port_name) {
            continue;
        }
        let SerialPortType::UsbPort(usb) = p.port_type else {
            continue;
        };
        let Some(order) = classify_usb_candidate(&usb) else {
            continue;
        };
        present.insert(p.port_name.clone());
        candidates.push((p.port_name, PortFingerprint::from_usb(&usb), order));
    }

    // Evict unplugged ports (except any currently active) and decide which ports need probing.
    let mut to_probe: Vec<(String, PortFingerprint, ProbeOrder)> = Vec::new();
    let mut results: Vec<DeviceInfo> = Vec::new();
    {
        let mut reg = reg_lock.lock();
        let PicoRegistry { active_ports, cache } = &mut *reg;
        cache.retain(|name, _| present.contains(name) || active_ports.contains(name));

        for (port_name, fp, order) in candidates {
            if active_ports.contains(&port_name) {
                if let Some(cached) = cache.get(&port_name) {
                    if let Some(id) = &cached.identity {
                        results.push(id.to_device_info(&port_name));
                    }
                }
                continue;
            }
            if let Some(cached) = cache.get(&port_name) {
                if cached.fingerprint == fp {
                    if let Some(id) = &cached.identity {
                        results.push(id.to_device_info(&port_name));
                    }
                    continue;
                }
            }
            to_probe.push((port_name, fp, order));
        }
    }

    // Probe uncached ports outside the registry lock.
    for (port_name, fp, order) in to_probe {
        let probed = probe_fn(&port_name, order);
        if let Some(id) = &probed {
            results.push(id.to_device_info(&port_name));
        }
        let mut reg = reg_lock.lock();
        reg.cache.insert(
            port_name,
            CachedPort {
                fingerprint: fp,
                identity: probed,
            },
        );
    }

    results.sort_by(|a, b| a.id.cmp(&b.id));
    results
}

/// Open a native Pico driver by device id (`pico:sigrok:<port>` or `pico:gusmanb:<port>`).
pub fn open(id: &str) -> Result<Box<dyn Driver>, String> {
    if let Some(port_name) = id.strip_prefix(sigrok_pico::ID_PREFIX) {
        if port_name.is_empty() {
            return Err(format!("Malformed sigrok-pico device id {id}"));
        }
        let cached = registry()
            .lock()
            .cache
            .get(port_name)
            .and_then(|c| c.identity.clone());
        let ident = match cached {
            Some(PicoIdentity::SigrokPico(i)) => i,
            _ => {
                let mut port = open_real_serial(port_name, Duration::from_millis(50))?;
                sigrok_pico::probe_serial(&mut port).ok_or_else(|| {
                    format!("No sigrok-pico board responded on {port_name}; check connection and rescan devices")
                })?
            }
        };
        return Ok(Box::new(sigrok_pico::SigrokPicoDriver::new(
            port_name.to_string(),
            ident,
        )));
    }

    if let Some(port_name) = id.strip_prefix(gusmanb::ID_PREFIX) {
        if port_name.is_empty() {
            return Err(format!("Malformed gusmanb device id {id}"));
        }
        let cached = registry()
            .lock()
            .cache
            .get(port_name)
            .and_then(|c| c.identity.clone());
        let ident = match cached {
            Some(PicoIdentity::Gusmanb(i)) => i,
            _ => {
                let mut port = open_real_serial(port_name, Duration::from_millis(50))?;
                gusmanb::probe_serial(&mut port).ok_or_else(|| {
                    format!("No gusmanb Pico board responded on {port_name}; check connection and rescan devices")
                })?
            }
        };
        return Ok(Box::new(gusmanb::GusmanbDriver::new(
            port_name.to_string(),
            ident,
        )));
    }

    Err(format!("Unknown Pico device id {id}"))
}

#[cfg(test)]
pub(crate) mod mock_io {
    use super::SerialIo;
    use std::collections::VecDeque;
    use std::io;
    use std::time::Duration;

    pub enum MockAction {
        Data(Vec<u8>),
        Timeout,
        Error(io::ErrorKind, &'static str),
    }

    pub struct MockSerial {
        actions: VecDeque<MockAction>,
        pending: VecDeque<u8>,
        written: Vec<u8>,
        timeout: Duration,
    }

    impl MockSerial {
        pub fn new(actions: Vec<MockAction>) -> Self {
            Self {
                actions: actions.into(),
                pending: VecDeque::new(),
                written: Vec::new(),
                timeout: Duration::from_millis(25),
            }
        }

        pub fn written(&self) -> &[u8] {
            &self.written
        }
    }

    impl SerialIo for MockSerial {
        fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
            self.written.extend_from_slice(buf);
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
            match self.actions.pop_front() {
                Some(MockAction::Data(data)) => {
                    let n = buf.len().min(data.len());
                    buf[..n].copy_from_slice(&data[..n]);
                    if data.len() > n {
                        self.pending.extend(&data[n..]);
                    }
                    Ok(n)
                }
                Some(MockAction::Timeout) => {
                    // Advance wall clock slightly so deadline-based retry logic advances deterministically.
                    std::thread::sleep(Duration::from_millis(25));
                    Err(io::Error::new(io::ErrorKind::TimedOut, "mock read timeout"))
                }
                Some(MockAction::Error(kind, msg)) => Err(io::Error::new(kind, msg)),
                None => {
                    std::thread::sleep(Duration::from_millis(10));
                    Err(io::Error::new(io::ErrorKind::TimedOut, "mock queue empty"))
                }
            }
        }

        fn set_timeout(&mut self, timeout: Duration) -> io::Result<()> {
            self.timeout = timeout;
            Ok(())
        }

        fn clear_input(&mut self) -> io::Result<()> {
            self.pending.clear();
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mock_io::{MockAction, MockSerial};

    fn usb_info(vid: u16, pid: u16, mfg: Option<&str>, prod: Option<&str>) -> UsbPortInfo {
        UsbPortInfo {
            vid,
            pid,
            serial_number: Some("E6614103E7123456".to_string()),
            manufacturer: mfg.map(str::to_string),
            product: prod.map(str::to_string),
        }
    }

    #[test]
    fn classifies_pico_usb_candidates_and_ignores_unrelated_serial_adapters() {
        // Official gusmanb VID:PID
        assert_eq!(
            classify_usb_candidate(&usb_info(0x1209, 0x3020, Some("Dr. Gusman"), Some("LogicAnalyzer"))),
            Some(ProbeOrder::GusmanbFirst)
        );
        // Stock RP2040 / RP2350 Pico SDK USB CDC
        assert_eq!(
            classify_usb_candidate(&usb_info(0x2e8a, 0x000a, Some("Raspberry Pi"), Some("Pico"))),
            Some(ProbeOrder::SigrokFirst)
        );
        assert_eq!(
            classify_usb_candidate(&usb_info(0x2e8a, 0x0009, Some("Raspberry Pi"), Some("Pico 2"))),
            Some(ProbeOrder::SigrokFirst)
        );
        // Picoprobe / CMSIS-DAP (0x000c) and BOOTSEL (0x0003) are NOT probed
        assert_eq!(classify_usb_candidate(&usb_info(0x2e8a, 0x000c, Some("Raspberry Pi"), Some("Debugprobe"))), None);
        assert_eq!(classify_usb_candidate(&usb_info(0x2e8a, 0x0003, Some("Raspberry Pi"), Some("RP2 Boot"))), None);
        // Unrelated FTDI / CP2102 USB-UART adapters are NEVER probed
        assert_eq!(classify_usb_candidate(&usb_info(0x0403, 0x6001, Some("FTDI"), Some("FT232R"))), None);
        assert_eq!(classify_usb_candidate(&usb_info(0x10c4, 0xea60, Some("Silicon Labs"), Some("CP2102"))), None);
    }

    #[test]
    fn probes_sigrok_pico_and_gusmanb_over_mock_serial() {
        // sigrok-pico board responds to `*\ni\n`
        let mut sr_mock = MockSerial::new(vec![MockAction::Data(b"SRPICO,A031D21,02".to_vec())]);
        let sr = probe_port_with_io(&mut sr_mock, ProbeOrder::SigrokFirst).unwrap();
        assert_eq!(
            sr,
            PicoIdentity::SigrokPico(sigrok_pico::SigrokPicoIdentity {
                analog_channels: 3,
                analog_bytes: 1,
                digital_channels: 21,
                version: 2,
            })
        );
        assert_eq!(sr_mock.written(), b"+*\ni\n");

        // gusmanb board on stock RP2040 VID:PID: ignores `*\ni\n`, then answers `[55 AA 00 AA 55]`
        let gusmanb_reply =
            b"LOGIC_ANALYZER_PICO_V6_0\nFREQ:100000000\nBLASTFREQ:200000000\nBUFFER:131072\nCHANNELS:24\n";
        let mut gm_mock = MockSerial::new(vec![
            // sigrok-pico probe times out until PROBE_TIMEOUT
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            MockAction::Timeout,
            // gusmanb probe receives the 5 lines!
            MockAction::Data(gusmanb_reply.to_vec()),
        ]);
        let gm = probe_port_with_io(&mut gm_mock, ProbeOrder::SigrokFirst).unwrap();
        match gm {
            PicoIdentity::Gusmanb(id) => {
                assert_eq!(id.board, "PICO");
                assert_eq!((id.major, id.minor), (6, 0));
                assert_eq!(id.channels, 24);
                assert_eq!(id.max_freq, 100_000_000);
            }
            other => panic!("expected gusmanb, got {other:?}"),
        }

        // Direct GusmanbFirst order probes immediately without waiting on sigrok timeout
        let mut gm_fast = MockSerial::new(vec![MockAction::Data(gusmanb_reply.to_vec())]);
        let gm2 = probe_port_with_io(&mut gm_fast, ProbeOrder::GusmanbFirst).unwrap();
        assert!(matches!(gm2, PicoIdentity::Gusmanb(_)));
        assert_eq!(gm_fast.written(), &[0x55, 0xAA, 0x00, 0xAA, 0x55]);
    }

    #[test]
    fn scan_caches_results_skips_active_ports_and_evicts_unplugged() {
        let local_reg = Mutex::new(PicoRegistry::default());
        let port_sr = "/dev/cu.usbmodem_test_sr";
        let port_gm = "/dev/cu.usbmodem_test_gm";

        let ports = vec![
            SerialPortInfo {
                port_name: port_sr.to_string(),
                port_type: SerialPortType::UsbPort(usb_info(0x2e8a, 0x000a, Some("Raspberry Pi"), Some("Pico"))),
            },
            SerialPortInfo {
                port_name: port_gm.to_string(),
                port_type: SerialPortType::UsbPort(usb_info(0x1209, 0x3020, Some("Dr. Gusman"), Some("LogicAnalyzer"))),
            },
        ];

        let mut probe_calls = 0usize;
        let list1 = scan_with_registry(&local_reg, ports.clone(), |name, _order| {
            probe_calls += 1;
            if name == port_sr {
                Some(PicoIdentity::SigrokPico(sigrok_pico::SigrokPicoIdentity {
                    analog_channels: 3,
                    analog_bytes: 1,
                    digital_channels: 21,
                    version: 2,
                }))
            } else {
                Some(PicoIdentity::Gusmanb(gusmanb::GusmanbIdentity {
                    version_string: "LOGIC_ANALYZER_PICO_V6_0".to_string(),
                    board: "PICO".to_string(),
                    major: 6,
                    minor: 0,
                    max_freq: 100_000_000,
                    blast_freq: 200_000_000,
                    buffer_size: 131_072,
                    channels: 24,
                }))
            }
        });
        assert_eq!(probe_calls, 2);
        assert_eq!(list1.len(), 2);
        assert_eq!(list1[0].driver, "gusmanb");
        assert_eq!(list1[0].channels, 24);
        assert!(!list1[0].needs_winusb_driver);
        assert_eq!(list1[1].driver, "sigrok-pico");
        assert_eq!(list1[1].channels, 21);
        assert!(!list1[1].needs_winusb_driver);

        // Second scan reuses cache: zero probes!
        let list2 = scan_with_registry(&local_reg, ports.clone(), |_, _| {
            probe_calls += 1;
            None
        });
        assert_eq!(probe_calls, 2);
        assert_eq!(list2.len(), 2);

        // While port_sr is active, even a changed fingerprint won't probe it.
        local_reg.lock().active_ports.insert(port_sr.to_string());
        let mut changed_ports = ports.clone();
        if let SerialPortType::UsbPort(ref mut u) = changed_ports[0].port_type {
            u.serial_number = Some("DIFFERENT".to_string());
        }
        let list3 = scan_with_registry(&local_reg, changed_ports, |name, _| {
            assert_ne!(name, port_sr, "active port must never be probed");
            None
        });
        assert_eq!(list3.len(), 2);
        local_reg.lock().active_ports.remove(port_sr);

        // Unplugging both evicts cache entries.
        let list4 = scan_with_registry(&local_reg, Vec::new(), |_, _| None);
        assert!(list4.is_empty());
        assert!(local_reg.lock().cache.is_empty());
    }

    #[test]
    fn open_rejects_malformed_and_unknown_pico_ids() {
        assert!(open("pico:unknown").is_err());
        assert!(open("pico:sigrok:").is_err());
        assert!(open("pico:gusmanb:").is_err());
    }
}
