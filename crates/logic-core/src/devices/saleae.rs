//! Native USB driver for Saleae Logic 8 (2nd generation, `21a9:1004`).
//!
//! Hardware architecture: Cypress EZ-USB FX2LP (`CY7C68013A`) paired with an
//! onboard FPGA (Xilinx Spartan-6 on early revisions; Lattice ECP5 on newer
//! revisions such as rev 4–6, 9, 11–12).
//!
//! Protocol:
//! 1. If the FX2 has not yet been loaded (< 4 endpoints on interface 0), upload
//!    the Intel HEX firmware into FX2 RAM via vendor request `0xA0` and wait
//!    for re-enumeration with 4 endpoints (`0x01`, `0x81`, `0x82`, `0x06`).
//! 2. Claim interface 0, initialize the 32-bit LFSR stream cipher via a 5-byte
//!    reseed packet on EP1 OUT, and verify the link with Ping (`0x7d 0x55` -> `0xaa`).
//! 3. Read hardware revision from EEPROM (`0x07 0x33 0x81 0x20 0x06`).
//! 4. Check FPGA scratch register `0x7f`; if not responding, reset FPGA (`0x7e`)
//!    and stream the matching FPGA bitstream in 62-byte chunks (`0x7f`, control
//!    mode), then verify `0x7f == 0xaa`.
//! 5. Write digital capture registers (`0x80`), flush (`0x02`), submit bulk IN
//!    transfers on EP2 IN (`0x82`), send `START_READ` (`0x01`) + FPGA reg
//!    `0x00 = 0x01`, and transpose 16-bit-per-channel words into Edgewise's
//!    1-byte-per-sample stream.
//!
//! Firmware and FPGA bitstreams are loaded only from files in Edgewise's
//! firmware directories. They get there through [`import_from_logic2`], which
//! copies them out of an installed Saleae Logic 2 (`libgraph_server_shared.*`)
//! and runs only after the user has agreed to it; nothing is extracted
//! automatically. The files are Saleae's and are never shipped with Edgewise.

use super::{is_missing_winusb_error, missing_winusb_message, usb_needs_winusb_driver, usb_port_key, DeviceInfo, Driver};
use nusb::transfer::{Buffer, Bulk, Completion, ControlOut, ControlType, In, Out, Recipient, TransferError};
use nusb::{Endpoint, MaybeFuture};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const VID_SALEAE: u16 = 0x21a9;
const PID_LOGIC_8: u16 = 0x1004;

const EP_CMD_OUT: u8 = 0x01;
const EP_CMD_IN: u8 = 0x81;
const EP_DATA_IN: u8 = 0x82;

const CPUCS: u16 = 0xe600;
const MASTER_CLOCK_HZ: u64 = 200_000_000;

/// Digital sample rates that divide Logic 8's 200 MHz FPGA clock cleanly.
/// USB 2.0 High Speed sustains up to 25 MS/s across all 8 channels (25 MB/s)
/// reliably; 50 MS/s is offered for short bursts on fast hosts.
const SAMPLERATES: &[u64] = &[
    25_000, 50_000, 100_000, 250_000, 500_000, 1_000_000, 2_000_000, 2_500_000, 4_000_000, 5_000_000, 10_000_000,
    12_500_000, 20_000_000, 25_000_000, 50_000_000,
];

const DEFAULT_SAMPLERATE: u64 = 25_000_000;

const CMD_START_READ: u8 = 0x01;
const CMD_STOP_STREAM: u8 = 0x02;
const CMD_EEPROM_OP: u8 = 0x07;
const CMD_PING: u8 = 0x7d;
const CMD_FPGA_RESET: u8 = 0x7e;
const CMD_FPGA_UPLOAD: u8 = 0x7f;
const CMD_WRITE_REGS: u8 = 0x80;
const CMD_READ_REGS: u8 = 0x81;

const FPGA_CHUNK_MAX: usize = 62;
const INITIAL_SEED: u32 = 0x354b_248e;

// Lattice ECP5 bitstreams end with ISC_DISABLE (0x5e000000) + 0xffffffff.
const LATTICE_MAGIC: &[u8] = b"\xff\x00Lattice Semiconductor Corporation Bitstream\x00";
const LATTICE_TAIL: &[u8] = &[
    0xc2, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x88, 0x88, 0x5e, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
];

// Xilinx Spartan-6 bitstreams start with 16x 0xff + sync word 0xaa995566.
const XILINX_SPARTAN6_HEAD: &[u8] = &[
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xaa, 0x99, 0x55,
    0x66,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FpgaKind {
    Xilinx,
    Lattice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BitstreamSpec {
    kind: FpgaKind,
    cache_name: &'static str,
    /// For Lattice ECP5 bitstreams: substring of the ASCII `.bit` header `Part:` field.
    lattice_part: Option<&'static str>,
    /// For Xilinx Spartan-6 bitstreams: expected image size in bytes.
    xilinx_len: usize,
    /// Index among matching-length Xilinx Spartan-6 bitstreams in Saleae's binary.
    xilinx_index: usize,
}

fn bitstream_spec(major_rev: u8) -> Result<BitstreamSpec, String> {
    match major_rev {
        0 => Ok(BitstreamSpec {
            kind: FpgaKind::Xilinx,
            cache_name: "saleae-logic8-rev0.bitstream",
            lattice_part: None,
            xilinx_len: 340_884,
            xilinx_index: 0,
        }),
        1 | 7 => Ok(BitstreamSpec {
            kind: FpgaKind::Xilinx,
            cache_name: "saleae-logic8-rev1.bitstream",
            lattice_part: None,
            xilinx_len: 340_604,
            xilinx_index: 0,
        }),
        3 | 8 => Ok(BitstreamSpec {
            kind: FpgaKind::Xilinx,
            cache_name: "saleae-logic8-rev3.bitstream",
            lattice_part: None,
            xilinx_len: 340_604,
            xilinx_index: 3,
        }),
        4 => Ok(BitstreamSpec {
            kind: FpgaKind::Lattice,
            cache_name: "saleae-logic8-rev4-lfe5um25f.bitstream",
            lattice_part: Some("Part: LFE5UM-25F-8CSFBGA285"),
            xilinx_len: 0,
            xilinx_index: 0,
        }),
        2 | 5 | 6 => Ok(BitstreamSpec {
            kind: FpgaKind::Lattice,
            cache_name: "saleae-logic8-rev5-lfe5um5g45f.bitstream",
            lattice_part: Some("Part: LFE5UM5G-45F-8CSFBGA285"),
            xilinx_len: 0,
            xilinx_index: 0,
        }),
        9 | 12 => Ok(BitstreamSpec {
            kind: FpgaKind::Lattice,
            cache_name: "saleae-logic8-rev9-lfe5u45f.bitstream",
            lattice_part: Some("Part: LFE5U-45F-6CSFBGA285"),
            xilinx_len: 0,
            xilinx_index: 0,
        }),
        11 => Ok(BitstreamSpec {
            kind: FpgaKind::Lattice,
            cache_name: "saleae-logic8-rev11-lfe5u12f.bitstream",
            lattice_part: Some("Part: LFE5U-12F-7CSFBGA285"),
            xilinx_len: 0,
            xilinx_index: 0,
        }),
        other => Err(format!("Unsupported Saleae Logic 8 hardware revision {other}")),
    }
}

#[cfg(not(windows))]
fn control_handle(dev: &nusb::Device) -> Result<nusb::Device, nusb::Error> {
    Ok(dev.clone())
}
#[cfg(windows)]
fn control_handle(dev: &nusb::Device) -> Result<nusb::Interface, nusb::Error> {
    dev.claim_interface(0).wait()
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

// ---- SimpleEncryption (Logic 8 LFSR stream cipher) ----

/// Advance Saleae's 32-bit LFSR state by `(seed & 0x1f) + 35` steps.
pub(crate) fn iterate_seed(mut seed: u32) -> u32 {
    let steps = (seed & 0x1f) + 0x23;
    for _ in 0..steps {
        let bit = (seed ^ (seed >> 1) ^ (seed >> 21) ^ (seed >> 31)) & 1;
        seed = (seed >> 1) | (bit << 31);
    }
    seed
}

/// Build the 5-byte reseed packet sent on EP1 OUT, encrypted with the fixed
/// hardware reseed key (`INITIAL_SEED = 0x354b248e`).
pub(crate) fn build_reseed_packet(seed: u32) -> [u8; 5] {
    let b = seed.to_le_bytes();
    let k = INITIAL_SEED.to_le_bytes();
    let mut out = [(b[0] & !0x08) | 0x20, b[0], b[1], b[2], b[3]];
    out[0] ^= k[0] & 0xd7;
    out[1] ^= k[1];
    out[2] ^= k[2];
    out[3] ^= k[3];
    out[4] ^= k[0];
    out
}

/// Frame and (for normal commands) encrypt an outbound EP1 OUT command for Logic 8.
///
/// For Logic 8 (`DeviceType == 5`):
/// - Normal commands (`is_control = false`): prepend control byte `(data[0] & 0xd7)`,
///   XOR byte 0 with `(seed as u8) & 0xd7`, XOR byte `i >= 1` with byte `(i & 3)` of
///   `seed`, then advance `seed`.
/// - Control/bitstream chunks (`is_control = true`): prepend `(data[0] & 0xd7) | 0x08`,
///   leave payload unencrypted, and do NOT advance `seed`.
pub(crate) fn encrypt_command(data: &[u8], seed: &mut u32, is_control: bool) -> Vec<u8> {
    if data.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(data.len() + 1);
    let hdr = (data[0] & 0xd7) | if is_control { 0x08 } else { 0x00 };
    out.push(hdr);
    out.extend_from_slice(data);
    if is_control {
        return out;
    }
    let s = *seed;
    out[0] ^= (s as u8) & 0xd7;
    for (i, byte) in out.iter_mut().enumerate().skip(1) {
        *byte ^= (s >> ((i & 3) * 8)) as u8;
    }
    *seed = iterate_seed(s);
    out
}

/// Decrypt an inbound EP1 IN reply in place and advance `seed`.
pub(crate) fn decrypt_response(buf: &mut [u8], seed: &mut u32) {
    let s = *seed;
    for (i, byte) in buf.iter_mut().enumerate() {
        *byte ^= (s >> ((i & 3) * 8)) as u8;
    }
    *seed = iterate_seed(s);
}

// ---- Firmware & bitstream discovery/extraction ----

const LOGIC8_FX2_CACHE: &str = "saleae-logic8-fx2.hex";

const SALEAE_LIB_NAMES: &[&str] = &[
    "libgraph_server_shared.dylib",
    "libgraph_server_shared.so",
    "graph_server_shared.dll",
];

const SALEAE_LIB_REL_PATHS: &[&str] = &[
    "libgraph_server_shared.so",
    "libgraph_server_shared.dylib",
    "graph_server_shared.dll",
    "usr/lib/logic/resources/linux-x64/libgraph_server_shared.so",
    "usr/lib/logic/resources/linux-arm64/libgraph_server_shared.so",
    "usr/lib/logic/resources/linux/libgraph_server_shared.so",
    "usr/lib/Logic/resources/linux-x64/libgraph_server_shared.so",
    "usr/lib/Logic/resources/linux-arm64/libgraph_server_shared.so",
    "usr/lib/Logic/resources/linux/libgraph_server_shared.so",
    "lib/logic/resources/linux-x64/libgraph_server_shared.so",
    "lib/logic/resources/linux-arm64/libgraph_server_shared.so",
    "lib/logic/resources/linux/libgraph_server_shared.so",
    "resources/linux-x64/libgraph_server_shared.so",
    "resources/linux-arm64/libgraph_server_shared.so",
    "resources/linux/libgraph_server_shared.so",
    "linux-x64/libgraph_server_shared.so",
    "linux-arm64/libgraph_server_shared.so",
    "linux/libgraph_server_shared.so",
    "Contents/Resources/macos-arm64/libgraph_server_shared.dylib",
    "Contents/Resources/macos-x64/libgraph_server_shared.dylib",
    "resources/windows-x64/graph_server_shared.dll",
];

const APPIMAGE_EXTRACT_PATTERNS: &[&str] = &[
    "usr/lib/*/resources/linux*/libgraph_server_shared.so",
    "resources/linux*/libgraph_server_shared.so",
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum SaleaeSource {
    Library(PathBuf),
    AppImage(PathBuf),
}

fn is_appimage_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("appimage"))
}

fn is_saleae_lib_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| SALEAE_LIB_NAMES.iter().any(|&cand| n.eq_ignore_ascii_case(cand)))
}

/// Look for `libgraph_server_shared.*` inside an install directory, `.app`
/// bundle, `resources/` directory, extracted AppImage root, or firmware folder.
fn resolve_library_in_dir(dir: &Path) -> Option<PathBuf> {
    SALEAE_LIB_REL_PATHS.iter().map(|rel| dir.join(rel)).find(|p| p.is_file())
}

/// Look for `libgraph_server_shared.*` in known relative paths first, then fall
/// back to a bounded recursive search (without following directory symlinks).
fn find_library_in_dir_recursive(dir: &Path, max_depth: usize) -> Option<PathBuf> {
    if let Some(lib) = resolve_library_in_dir(dir) {
        return Some(lib);
    }
    fn walk(dir: &Path, depth: usize) -> Option<PathBuf> {
        let mut entries: Vec<_> = std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        let mut subdirs = Vec::new();
        for e in entries {
            let Ok(ft) = e.file_type() else { continue };
            let path = e.path();
            if is_saleae_lib_name(&path) && (ft.is_file() || (ft.is_symlink() && path.is_file())) {
                return Some(path);
            }
            if ft.is_dir() && depth > 0 {
                subdirs.push(path);
            }
        }
        for sub in subdirs {
            if let Some(found) = walk(&sub, depth - 1) {
                return Some(found);
            }
        }
        None
    }
    walk(dir, max_depth)
}

/// Parse the executable path from a freedesktop `.desktop` file's `Exec=` line.
#[cfg(any(target_os = "linux", test))]
fn parse_desktop_exec_path(content: &str) -> Option<PathBuf> {
    for line in content.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("Exec=") else { continue };
        let rest = rest.trim();
        if rest.is_empty() {
            continue;
        }
        let exe = if let Some(inner) = rest.strip_prefix('"') {
            inner.split('"').next().unwrap_or("")
        } else if let Some(inner) = rest.strip_prefix('\'') {
            inner.split('\'').next().unwrap_or("")
        } else {
            rest.split_whitespace().next().unwrap_or("")
        };
        if !exe.is_empty() {
            return Some(PathBuf::from(exe));
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
fn is_saleae_logic_appimage_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    if low.contains("saleae") {
        return true;
    }
    if let Some(rest) = low.strip_prefix("logic") {
        return rest.starts_with(|c: char| !c.is_ascii_alphabetic());
    }
    false
}

#[cfg(any(target_os = "linux", test))]
fn natural_sort_key(s: &str) -> Vec<(bool, u64, String)> {
    let mut parts = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() {
            let mut num = 0u64;
            while let Some(&d) = chars.peek() {
                if let Some(v) = d.to_digit(10) {
                    num = num.saturating_mul(10).saturating_add(v as u64);
                    chars.next();
                } else {
                    break;
                }
            }
            parts.push((true, num, String::new()));
        } else {
            let mut text = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_ascii_digit() {
                    break;
                }
                text.push(ch.to_ascii_lowercase());
                chars.next();
            }
            parts.push((false, 0, text));
        }
    }
    parts
}

/// Scan a directory for a Saleae Logic 2 `.AppImage` (picking the highest
/// version if multiple exist).
#[cfg(any(target_os = "linux", test))]
fn find_logic_appimage_in_dir(dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut matches: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            if !p.is_file() || !is_appimage_path(p) {
                return false;
            }
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            is_saleae_logic_appimage_name(name)
        })
        .collect();
    matches.sort_by_key(|p| natural_sort_key(p.file_name().and_then(|n| n.to_str()).unwrap_or("")));
    matches.pop()
}

/// Candidate paths for Saleae Logic 2's native backend library containing the
/// embedded FX2 firmware and FPGA bitstreams.
fn saleae_library_candidates(fw_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut cands = Vec::new();
    for d in fw_dirs {
        for name in SALEAE_LIB_NAMES {
            cands.push(d.join(name));
        }
    }
    #[cfg(target_os = "macos")]
    {
        for app_dir in ["/Applications/Saleae Logic.app", "/Applications/Logic.app"] {
            let res = PathBuf::from(app_dir).join("Contents/Resources");
            cands.push(res.join("macos-arm64/libgraph_server_shared.dylib"));
            cands.push(res.join("macos-x64/libgraph_server_shared.dylib"));
        }
        if let Ok(home) = std::env::var("HOME") {
            let res = PathBuf::from(home).join("Applications/Saleae Logic.app/Contents/Resources");
            cands.push(res.join("macos-arm64/libgraph_server_shared.dylib"));
            cands.push(res.join("macos-x64/libgraph_server_shared.dylib"));
        }
    }
    #[cfg(target_os = "linux")]
    {
        let mut bases: Vec<PathBuf> = [
            "/usr/lib/logic",
            "/usr/lib/Logic",
            "/opt/Logic",
            "/opt/Logic2",
            "/opt/logic2",
            "/opt/saleae-logic",
            "/opt/saleae-logic2",
            "/usr/share/saleae-logic",
            "/usr/share/saleae-logic2",
            "/usr/lib/saleae-logic",
            "/usr/lib/saleae-logic2",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect();
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(home);
            bases.push(h.join(".local/share/saleae-logic"));
            bases.push(h.join(".local/share/saleae-logic2"));
            bases.push(h.join(".local/opt/Logic"));
            bases.push(h.join(".local/opt/saleae-logic2"));
            bases.push(h.join("Logic"));
            bases.push(h.join("Logic2"));
        }
        // Running AppImage mounts (e.g. /tmp/.mount_LogicXXXXXX).
        if let Ok(entries) = std::fs::read_dir("/tmp") {
            for e in entries.filter_map(|e| e.ok()) {
                let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                if (name.starts_with(".mount_logic") || name.starts_with(".mount_saleae")) && e.path().is_dir() {
                    bases.push(e.path());
                }
            }
        }
        for base in bases {
            for rel in [
                "usr/lib/logic/resources/linux-x64/libgraph_server_shared.so",
                "usr/lib/logic/resources/linux-arm64/libgraph_server_shared.so",
                "usr/lib/logic/resources/linux/libgraph_server_shared.so",
                "usr/lib/Logic/resources/linux-x64/libgraph_server_shared.so",
                "usr/lib/Logic/resources/linux-arm64/libgraph_server_shared.so",
                "usr/lib/Logic/resources/linux/libgraph_server_shared.so",
                "resources/linux-x64/libgraph_server_shared.so",
                "resources/linux-arm64/libgraph_server_shared.so",
                "resources/linux/libgraph_server_shared.so",
                "libgraph_server_shared.so",
            ] {
                cands.push(base.join(rel));
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(pf) = std::env::var("ProgramFiles") {
            cands.push(PathBuf::from(pf).join("Logic/resources/windows-x64/graph_server_shared.dll"));
        }
    }
    cands
}

fn resolve_executable_to_source(exe: &Path) -> Option<SaleaeSource> {
    let target = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    if is_appimage_path(&target) {
        return Some(SaleaeSource::AppImage(target));
    }
    if let Some(parent) = target.parent() {
        if let Some(lib) = resolve_library_in_dir(parent) {
            return Some(SaleaeSource::Library(lib));
        }
        if let Some(grandparent) = parent.parent() {
            if let Some(lib) = resolve_library_in_dir(grandparent) {
                return Some(SaleaeSource::Library(lib));
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn find_linux_saleae_source() -> Option<SaleaeSource> {
    // 1. Check executables on PATH (e.g. `Logic`, `saleae-logic2`).
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for bin in ["Logic", "logic", "saleae-logic", "saleae-logic2"] {
                let p = dir.join(bin);
                if p.is_file() {
                    if let Some(src) = resolve_executable_to_source(&p) {
                        return Some(src);
                    }
                }
            }
        }
    }

    // 2. Check freedesktop .desktop entries (e.g. AppImageLauncher, Gear Lever, distro packages).
    let mut desktop_dirs = vec![PathBuf::from("/usr/share/applications")];
    if let Ok(home) = std::env::var("HOME") {
        desktop_dirs.insert(0, PathBuf::from(&home).join(".local/share/applications"));
    }
    for dir in desktop_dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.filter_map(|e| e.ok()) {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("desktop") {
                continue;
            }
            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
            let Ok(content) = std::fs::read_to_string(&p) else { continue };
            let low = content.to_ascii_lowercase();
            if !fname.contains("saleae") && !fname.contains("logic") && !low.contains("saleae") {
                continue;
            }
            if let Some(exe) = parse_desktop_exec_path(&content) {
                if exe.is_file() {
                    if let Some(src) = resolve_executable_to_source(&exe) {
                        return Some(src);
                    }
                }
            }
        }
    }

    // 3. Scan common AppImage download / install locations.
    let mut appimage_dirs: Vec<PathBuf> = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        let h = PathBuf::from(home);
        appimage_dirs.extend([
            h.join("Applications"),
            h.join("Downloads"),
            h.join(".local/bin"),
            h.join("bin"),
            h.join("Desktop"),
            h,
        ]);
    }
    appimage_dirs.extend([PathBuf::from("/opt"), PathBuf::from("/usr/local/bin")]);
    for dir in appimage_dirs {
        if let Some(appimage) = find_logic_appimage_in_dir(&dir) {
            return Some(SaleaeSource::AppImage(appimage));
        }
    }
    None
}

fn find_saleae_source(fw_dirs: &[PathBuf]) -> Option<SaleaeSource> {
    if let Some(lib) = saleae_library_candidates(fw_dirs).into_iter().find(|p| p.is_file()) {
        return Some(SaleaeSource::Library(lib));
    }
    #[cfg(target_os = "linux")]
    {
        for d in fw_dirs {
            if let Some(appimage) = find_logic_appimage_in_dir(d) {
                return Some(SaleaeSource::AppImage(appimage));
            }
        }
        if let Some(src) = find_linux_saleae_source() {
            return Some(src);
        }
    }
    None
}

fn run_appimage_extract(appimage: &Path, work_dir: &Path, pattern: Option<&str>) -> Result<std::process::Output, String> {
    let _ = std::fs::remove_dir_all(work_dir.join("squashfs-root"));
    let mut cmd = std::process::Command::new(appimage);
    cmd.arg("--appimage-extract");
    if let Some(pat) = pattern {
        cmd.arg(pat);
    }
    cmd.current_dir(work_dir)
        .env_remove("APPIMAGE")
        .env_remove("APPDIR")
        .env_remove("ARGV0")
        .env_remove("OWD");
    cmd.output().map_err(|e| {
        format!(
            "Could not run {} to extract firmware ({e}). Make sure the AppImage is executable (chmod +x) or extract libgraph_server_shared.so into Edgewise's firmware folder.",
            appimage.display()
        )
    })
}

/// Extract `libgraph_server_shared.so` from a Saleae Logic 2 `.AppImage` into
/// memory using its built-in `--appimage-extract` (no FUSE required).
fn extract_library_from_appimage(appimage: &Path) -> Result<Vec<u8>, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!("edgewise-saleae-extract-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("Creating temp folder {}: {e}", tmp.display()))?;

    struct TempCleanup(PathBuf);
    impl Drop for TempCleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = TempCleanup(tmp.clone());
    let root = tmp.join("squashfs-root");

    // Fast path: try targeted patterns first so we only unpack the one library.
    for &pat in APPIMAGE_EXTRACT_PATTERNS {
        let out = run_appimage_extract(appimage, &tmp, Some(pat))?;
        if out.status.success() {
            if let Some(lib) = find_library_in_dir_recursive(&root, 8) {
                return std::fs::read(&lib).map_err(|e| format!("Reading extracted {}: {e}", lib.display()));
            }
        }
    }

    // Fallback: extract the full AppImage in case Saleae changes the internal
    // path layout or the AppImage runtime rejects a pattern argument.
    let out = run_appimage_extract(appimage, &tmp, None)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "Failed to extract Saleae Logic 2 firmware from {} ({})",
            appimage.display(),
            stderr.trim()
        ));
    }
    let lib = find_library_in_dir_recursive(&root, 8).ok_or_else(|| {
        format!(
            "Could not find libgraph_server_shared.so inside {}. Make sure this is a Saleae Logic 2 AppImage.",
            appimage.display()
        )
    })?;
    std::fs::read(&lib).map_err(|e| format!("Reading extracted {}: {e}", lib.display()))
}

fn read_saleae_source_blob(source: &SaleaeSource) -> Result<(String, Vec<u8>), String> {
    match source {
        SaleaeSource::Library(path) => {
            let blob = std::fs::read(path).map_err(|e| format!("Reading {}: {e}", path.display()))?;
            Ok((path.display().to_string(), blob))
        }
        SaleaeSource::AppImage(path) => {
            let blob = extract_library_from_appimage(path)?;
            Ok((path.display().to_string(), blob))
        }
    }
}

fn resolve_explicit_source(path: &Path) -> Result<SaleaeSource, String> {
    if path.is_dir() {
        let lib = find_library_in_dir_recursive(path, 6).ok_or_else(|| {
            format!(
                "Could not find libgraph_server_shared inside {}. Choose your Saleae Logic 2 AppImage, install folder, or libgraph_server_shared library.",
                path.display()
            )
        })?;
        return Ok(SaleaeSource::Library(lib));
    }
    if !path.is_file() {
        return Err(format!("Selected path does not exist: {}", path.display()));
    }
    if is_appimage_path(path) {
        return Ok(SaleaeSource::AppImage(path.to_path_buf()));
    }
    if is_saleae_lib_name(path) {
        return Ok(SaleaeSource::Library(path.to_path_buf()));
    }
    // User may have selected the Logic executable itself (e.g. /opt/Logic/Logic or /usr/bin/Logic).
    if let Some(src) = resolve_executable_to_source(path) {
        return Ok(src);
    }
    Ok(SaleaeSource::Library(path.to_path_buf()))
}

fn find_cached_file(fw_dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    fw_dirs.iter().map(|d| d.join(name)).find(|p| p.is_file())
}

fn write_cache(dir: &std::path::Path, name: &str, data: &[u8]) -> Result<(), String> {
    let path = dir.join(name);
    std::fs::write(&path, data).map_err(|e| format!("Writing {}: {e}", path.display()))
}

fn find_subslice(haystack: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    if needle.is_empty() || start + needle.len() > haystack.len() {
        return None;
    }
    haystack[start..].windows(needle.len()).position(|w| w == needle).map(|i| start + i)
}

/// Parse Intel HEX into `(address, bytes)` data segments.
pub(crate) fn parse_ihex(text: &str) -> Result<Vec<(u16, Vec<u8>)>, String> {
    let mut segments: Vec<(u16, Vec<u8>)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let hex = line.strip_prefix(':').ok_or_else(|| "Invalid Intel HEX line (missing ':')".to_string())?;
        if hex.len() < 10 || hex.len() % 2 != 0 {
            return Err("Truncated Intel HEX record".into());
        }
        let mut bytes = Vec::with_capacity(hex.len() / 2);
        for pair in hex.as_bytes().chunks_exact(2) {
            let s = std::str::from_utf8(pair).map_err(|_| "Non-ASCII Intel HEX".to_string())?;
            bytes.push(u8::from_str_radix(s, 16).map_err(|_| "Invalid hex digit in Intel HEX".to_string())?);
        }
        let sum: u8 = bytes.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        if sum != 0 {
            return Err("Intel HEX checksum mismatch".into());
        }
        let count = bytes[0] as usize;
        let addr = u16::from_be_bytes([bytes[1], bytes[2]]);
        let rtype = bytes[3];
        if bytes.len() != count + 5 {
            return Err("Intel HEX record length mismatch".into());
        }
        match rtype {
            0x00 => {
                let data = &bytes[4..4 + count];
                if let Some((last_addr, last_data)) = segments.last_mut() {
                    if last_addr.checked_add(last_data.len() as u16) == Some(addr) {
                        last_data.extend_from_slice(data);
                        continue;
                    }
                }
                segments.push((addr, data.to_vec()));
            }
            0x01 => break,
            _ => {}
        }
    }
    if segments.is_empty() {
        return Err("Intel HEX image contains no data records".into());
    }
    Ok(segments)
}

/// Extract the Saleae Logic 8 FX2 Intel HEX firmware from Saleae Logic 2's
/// backend library by matching the decoded USB VID/PID (`21a9:1004`).
fn extract_fx2_hex_from_library(blob: &[u8]) -> Option<String> {
    // FX2 Intel HEX firmware strings end with the standard EOF record ":00000001FF".
    let eof_marker = b":00000001FF";
    let mut pos = 0;
    while let Some(eof_idx) = find_subslice(blob, eof_marker, pos) {
        pos = eof_idx + eof_marker.len();
        // Walk backwards to the NUL byte starting this C-string.
        let start = blob[..eof_idx].iter().rposition(|&b| b == 0).map_or(0, |i| i + 1);
        let end = eof_idx + eof_marker.len();
        if end <= start || end - start > 64 * 1024 || blob[start] != b':' {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&blob[start..end]) else { continue };
        let Ok(segs) = parse_ihex(text) else { continue };
        // Reconstruct FX2 RAM and look for USB descriptor VID=0x21a9 PID=0x1004 (a9 21 04 10).
        let mut ram = vec![0u8; 0x10000];
        for (addr, data) in &segs {
            let a = *addr as usize;
            if a + data.len() <= ram.len() {
                ram[a..a + data.len()].copy_from_slice(data);
            }
        }
        if find_subslice(&ram, &[0xa9, 0x21, 0x04, 0x10], 0).is_some() {
            return Some(text.to_string());
        }
    }
    None
}

/// Extract a Logic 8 FPGA bitstream matching `spec` from Saleae Logic 2's
/// backend library.
fn extract_bitstream_from_library(blob: &[u8], spec: BitstreamSpec) -> Option<Vec<u8>> {
    match spec.kind {
        FpgaKind::Lattice => {
            let part = spec.lattice_part?.as_bytes();
            let design = b"Design name: Logic8_Top";
            let mut pos = 0;
            while let Some(start) = find_subslice(blob, LATTICE_MAGIC, pos) {
                pos = start + LATTICE_MAGIC.len();
                let hdr_end = (start + 512).min(blob.len());
                let hdr = &blob[start..hdr_end];
                if find_subslice(hdr, design, 0).is_some() && find_subslice(hdr, part, 0).is_some() {
                    let tail_idx = find_subslice(blob, LATTICE_TAIL, hdr_end)?;
                    let end = tail_idx + LATTICE_TAIL.len();
                    return Some(blob[start..end].to_vec());
                }
            }
            None
        }
        FpgaKind::Xilinx => {
            let mut pos = 0;
            let mut seen = 0usize;
            while let Some(start) = find_subslice(blob, XILINX_SPARTAN6_HEAD, pos) {
                pos = start + XILINX_SPARTAN6_HEAD.len();
                if start + spec.xilinx_len > blob.len() {
                    continue;
                }
                // Check Spartan-6 trailing NOOPs (0x2000 repeated) at the expected end.
                let end = start + spec.xilinx_len;
                if &blob[end - 8..end] == [0x20, 0x00, 0x20, 0x00, 0x20, 0x00, 0x20, 0x00] {
                    if seen == spec.xilinx_index {
                        return Some(blob[start..end].to_vec());
                    }
                    seen += 1;
                }
            }
            None
        }
    }
}

/// One hardware revision per distinct bitstream.
const IMPORT_REVS: &[u8] = &[0, 1, 3, 4, 5, 9, 11];

const NOT_IMPORTED: &str = "Saleae Logic 8 firmware hasn't been imported. Start a capture from the app to import it from Saleae Logic 2.";

/// True once the FX2 firmware and at least one FPGA bitstream are in a firmware folder.
fn firmware_imported(fw_dirs: &[PathBuf]) -> bool {
    find_cached_file(fw_dirs, LOGIC8_FX2_CACHE).is_some()
        && IMPORT_REVS
            .iter()
            .filter_map(|&r| bitstream_spec(r).ok())
            .any(|spec| find_cached_file(fw_dirs, spec.cache_name).is_some())
}

/// Copies the Logic 8 FX2 firmware and every FPGA bitstream it can find out of
/// an installed Saleae Logic 2 into the first firmware folder, and returns how
/// many files it wrote. Those files are Saleae's, so call this only after the
/// user has explicitly agreed to the copy.
pub fn import_from_logic2(fw_dirs: &[PathBuf]) -> Result<usize, String> {
    import_from_logic2_path(fw_dirs, None)
}

/// Same as [`import_from_logic2`], with an optional user-selected source path
/// (an `.AppImage`, install directory, or `libgraph_server_shared.*` library).
pub fn import_from_logic2_path(fw_dirs: &[PathBuf], source_path: Option<&Path>) -> Result<usize, String> {
    let dir = fw_dirs.first().ok_or("No firmware folder to import into")?;
    let source = match source_path {
        Some(p) => resolve_explicit_source(p)?,
        None => find_saleae_source(fw_dirs).ok_or(
            "Saleae Logic 2 wasn't found in the standard install location. Install it from saleae.com, or select your Saleae Logic 2 AppImage or libgraph_server_shared library.",
        )?,
    };
    let (label, blob) = read_saleae_source_blob(&source)?;
    let hex = extract_fx2_hex_from_library(&blob)
        .ok_or_else(|| format!("Could not locate Logic 8 FX2 firmware inside {label}"))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("Creating {}: {e}", dir.display()))?;
    let mut bitstreams = 0;
    for &rev in IMPORT_REVS {
        let spec = bitstream_spec(rev)?;
        if let Some(bs) = extract_bitstream_from_library(&blob, spec) {
            write_cache(dir, spec.cache_name, &bs)?;
            bitstreams += 1;
        }
    }
    if bitstreams == 0 {
        return Err(format!("Could not locate any Logic 8 FPGA bitstream inside {label}"));
    }
    write_cache(dir, LOGIC8_FX2_CACHE, hex.as_bytes())?;
    Ok(bitstreams + 1)
}

fn load_fx2_hex(fw_dirs: &[PathBuf]) -> Result<String, String> {
    let p = find_cached_file(fw_dirs, LOGIC8_FX2_CACHE).ok_or(NOT_IMPORTED)?;
    std::fs::read_to_string(&p).map_err(|e| format!("Reading {}: {e}", p.display()))
}

fn load_bitstream(fw_dirs: &[PathBuf], major_rev: u8) -> Result<(FpgaKind, Vec<u8>), String> {
    let spec = bitstream_spec(major_rev)?;
    let p = find_cached_file(fw_dirs, spec.cache_name).ok_or_else(|| {
        format!(
            "Saleae Logic 8 rev {major_rev} FPGA bitstream ({}) isn't in the firmware folder. Delete {LOGIC8_FX2_CACHE} from the firmware folder (File → Open Firmware Folder) and start a capture to import again.",
            spec.cache_name
        )
    })?;
    let bytes = std::fs::read(&p).map_err(|e| format!("Reading {}: {e}", p.display()))?;
    Ok((spec.kind, bytes))
}

// ---- Capture configuration & bulk sample unpacking ----

/// Build the FPGA register `(addr, val)` sequence for 8-channel digital-only capture
/// on Saleae Logic 8, matching `Logic2FpgaDevice::SetCaptureParameters`.
pub(crate) fn capture_registers(samplerate: u64, fpga: FpgaKind, transfer_size: usize) -> Result<Vec<(u8, u8)>, String> {
    if samplerate == 0 || MASTER_CLOCK_HZ % samplerate != 0 {
        return Err(format!("Unsupported Saleae Logic 8 sample rate {samplerate}"));
    }
    let div_full = MASTER_CLOCK_HZ / samplerate - 1;
    if div_full > 0xffff {
        return Err(format!("Unsupported Saleae Logic 8 sample rate {samplerate}"));
    }
    let div = div_full as u16;
    let words = (transfer_size >> 4).max(1) as u64;
    let reg14 = ((40_000_000u64 - 1 + words) / words).min(255) as u8;

    let mut regs = vec![
        (0x00, 0x00), // stop capture
        (0x08, 0x00), // analog channels 0..7 disabled
        (0x06, 0xff), // digital channels 0..7 enabled
        (0x0a, 0x00), // analog divider lo
    ];
    if fpga == FpgaKind::Lattice {
        regs.push((0x1b, 0x00)); // analog divider hi (Lattice FPGA)
    }
    regs.extend_from_slice(&[
        (0x0b, (div & 0xff) as u8),
        (0x0c, (div >> 8) as u8),
        (0x0d, 0x00), // analog mix = 0
        (0x0e, 0x08), // digital mix = 8 channels
        (0x13, 0x00), // normal capture (no test pattern)
        (0x14, reg14),
    ]);
    Ok(regs)
}

/// Transpose Logic 8 digital bulk data from channel-major 16-bit LE words into
/// sample-major bytes (1 byte per sample, bit `c` = channel `c`).
///
/// With 8 digital channels enabled, each 16-byte block contains 8 × `u16` LE
/// words: word `c` holds 16 consecutive samples for channel `c` shifted in
/// MSB-first (`bit 15` = earliest sample, `bit 0` = latest sample).
pub(crate) fn unpack_16bit_8ch(input: &[u8], out: &mut Vec<u8>) {
    out.clear();
    let blocks = input.len() / 16;
    out.reserve(blocks * 16);
    for blk in input.chunks_exact(16) {
        let mut ch = [0u16; 8];
        for c in 0..8 {
            ch[c] = u16::from_le_bytes([blk[c * 2], blk[c * 2 + 1]]);
        }
        // Transpose 8 channels × 16 time steps (MSB-first) -> 16 bytes (bit c = channel c).
        for t in 0..16 {
            let shift = 15 - t;
            let mut s = 0u8;
            s |= (((ch[0] >> shift) & 1) as u8) << 0;
            s |= (((ch[1] >> shift) & 1) as u8) << 1;
            s |= (((ch[2] >> shift) & 1) as u8) << 2;
            s |= (((ch[3] >> shift) & 1) as u8) << 3;
            s |= (((ch[4] >> shift) & 1) as u8) << 4;
            s |= (((ch[5] >> shift) & 1) as u8) << 5;
            s |= (((ch[6] >> shift) & 1) as u8) << 6;
            s |= (((ch[7] >> shift) & 1) as u8) << 7;
            out.push(s);
        }
    }
}

// ---- USB transfer helpers ----

enum Next {
    Done(Completion),
    Stopped,
    TimedOut,
}

fn wait_in_or_stop(ep: &mut Endpoint<Bulk, In>, stop: &AtomicBool, timeout: Duration) -> Next {
    let deadline = Instant::now() + timeout;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Next::Stopped;
        }
        if ep.pending() == 0 {
            return Next::TimedOut;
        }
        let now = Instant::now();
        if now >= deadline {
            return Next::TimedOut;
        }
        let wait = (deadline - now).min(Duration::from_millis(10));
        if let Some(c) = ep.wait_next_complete(wait) {
            return Next::Done(c);
        }
    }
}

// ---- Command session over EP1 OUT / EP1 IN ----

struct Session {
    ep_out: Endpoint<Bulk, Out>,
    ep_in: Endpoint<Bulk, In>,
    seed: u32,
}

impl Session {
    fn new(iface: &nusb::Interface) -> Result<Self, String> {
        let ep_out = iface
            .endpoint::<Bulk, Out>(EP_CMD_OUT)
            .map_err(|e| format!("Opening bulk OUT endpoint 0x{EP_CMD_OUT:02x}: {e}"))?;
        let ep_in = iface
            .endpoint::<Bulk, In>(EP_CMD_IN)
            .map_err(|e| format!("Opening bulk IN endpoint 0x{EP_CMD_IN:02x}: {e}"))?;
        Ok(Self { ep_out, ep_in, seed: INITIAL_SEED })
    }

    fn bulk_out(&mut self, data: Vec<u8>, timeout: Duration) -> Result<(), String> {
        let c = self.ep_out.transfer_blocking(Buffer::from(data), timeout);
        match c.status {
            Ok(()) => Ok(()),
            Err(TransferError::Cancelled) => Err(format!("USB bulk OUT 0x{EP_CMD_OUT:02x} timed out")),
            Err(e) => Err(format!("USB bulk OUT 0x{EP_CMD_OUT:02x}: {e}")),
        }
    }

    fn bulk_in(&mut self, len: usize, timeout: Duration) -> Result<Vec<u8>, String> {
        // Request a multiple of endpoint max packet size (512 on USB 2.0 HS) for WinUSB RAW_IO.
        let mps = self.ep_in.max_packet_size().max(512);
        let req = len.div_ceil(mps).max(1) * mps;
        let c = self.ep_in.transfer_blocking(Buffer::new(req), timeout);
        match c.status {
            Ok(()) => {
                if c.buffer.len() < len {
                    return Err(format!(
                        "Short reply on EP 0x{EP_CMD_IN:02x}: got {} bytes, expected {len}",
                        c.buffer.len()
                    ));
                }
                Ok(c.buffer[..len].to_vec())
            }
            Err(TransferError::Cancelled) => Err(format!("USB bulk IN 0x{EP_CMD_IN:02x} timed out")),
            Err(e) => Err(format!("USB bulk IN 0x{EP_CMD_IN:02x}: {e}")),
        }
    }

    fn send_cmd(&mut self, data: &[u8], is_control: bool) -> Result<(), String> {
        let pkt = encrypt_command(data, &mut self.seed, is_control);
        self.bulk_out(pkt, Duration::from_millis(1000))
    }

    fn recv_reply(&mut self, len: usize) -> Result<Vec<u8>, String> {
        let mut buf = self.bulk_in(len, Duration::from_millis(1000))?;
        decrypt_response(&mut buf, &mut self.seed);
        Ok(buf)
    }

    fn reseed_and_ping(&mut self) -> Result<(), String> {
        let mut last_err = String::new();
        for attempt in 0..3 {
            let new_seed = INITIAL_SEED.wrapping_add(attempt * 0x10203);
            let pkt = build_reseed_packet(new_seed).to_vec();
            self.bulk_out(pkt, Duration::from_millis(500))?;
            self.seed = new_seed;
            self.send_cmd(&[CMD_PING, 0x55], false)?;
            match self.recv_reply(1) {
                Ok(r) if r[0] == 0xaa => return Ok(()),
                Ok(r) => last_err = format!("Unexpected ping reply 0x{:02x} (expected 0xaa)", r[0]),
                Err(e) => last_err = e,
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(format!("Saleae Logic 8 handshake failed: {last_err}"))
    }

    fn read_eeprom(&mut self, offset: u8, count: u8) -> Result<Vec<u8>, String> {
        self.send_cmd(&[CMD_EEPROM_OP, 0x33, 0x81, offset, count], false)?;
        self.recv_reply(count as usize)
    }

    fn read_hw_revision(&mut self) -> Result<u8, String> {
        let buf = self.read_eeprom(0x20, 6)?;
        if &buf[0..3] == b"REV" {
            Ok(buf[3])
        } else {
            Ok(0)
        }
    }

    fn write_registers(&mut self, regs: &[(u8, u8)]) -> Result<(), String> {
        for chunk in regs.chunks(30) {
            let mut cmd = Vec::with_capacity(2 + chunk.len() * 2);
            cmd.push(CMD_WRITE_REGS);
            cmd.push(chunk.len() as u8);
            for &(r, v) in chunk {
                cmd.push(r);
                cmd.push(v);
            }
            self.send_cmd(&cmd, false)?;
        }
        Ok(())
    }

    fn write_reg(&mut self, reg: u8, val: u8) -> Result<(), String> {
        self.write_registers(&[(reg, val)])
    }

    fn read_registers(&mut self, regs: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(regs.len());
        for chunk in regs.chunks(30) {
            let mut cmd = Vec::with_capacity(2 + chunk.len());
            cmd.push(CMD_READ_REGS);
            cmd.push(chunk.len() as u8);
            cmd.extend_from_slice(chunk);
            self.send_cmd(&cmd, false)?;
            out.extend_from_slice(&self.recv_reply(chunk.len())?);
        }
        Ok(out)
    }

    fn read_reg(&mut self, reg: u8) -> Result<u8, String> {
        Ok(self.read_registers(&[reg])?[0])
    }

    fn fpga_alive(&mut self) -> bool {
        if self.write_reg(0x7f, 0xaa).is_err() {
            return false;
        }
        if self.write_reg(0x7f, 0xaa).is_err() {
            return false;
        }
        matches!(self.read_reg(0x7f), Ok(0xaa))
    }

    fn init_fpga_clocks(&mut self, kind: FpgaKind) -> Result<(), String> {
        match kind {
            FpgaKind::Lattice => {
                // Reset Lattice ECP5 PLLs and wait for lock bits (0xa0) in status reg 0x40.
                self.write_reg(0x00, 0x04)?;
                std::thread::sleep(Duration::from_millis(1));
                self.write_reg(0x00, 0x00)?;
                let deadline = Instant::now() + Duration::from_millis(50);
                loop {
                    std::thread::sleep(Duration::from_millis(1));
                    let st = self.read_reg(0x40)?;
                    if (st & 0xa0) == 0xa0 {
                        break;
                    }
                    if Instant::now() >= deadline {
                        return Err(format!("Saleae Logic 8 Lattice PLL failed to lock (reg 0x40 = 0x{st:02x})"));
                    }
                }
                self.write_reg(0x00, 0x08)?;
                std::thread::sleep(Duration::from_millis(1));
                self.write_reg(0x00, 0x00)?;
            }
            FpgaKind::Xilinx => {
                for val in [0x1e, 0x1c, 0x18, 0x08, 0x00] {
                    self.write_reg(0x00, val)?;
                }
                self.write_reg(0x00, 0x40)?;
                std::thread::sleep(Duration::from_millis(10));
                self.write_reg(0x00, 0x00)?;
            }
        }
        Ok(())
    }

    fn program_fpga(&mut self, bitstream: &[u8], kind: FpgaKind, progress: &dyn Fn(&str)) -> Result<(), String> {
        progress("Programming Logic 8 FPGA…");
        self.send_cmd(&[CMD_FPGA_RESET], false)?;
        let total = bitstream.len();
        let mut sent = 0usize;
        let mut last_pct = 0usize;
        let mut pkt = Vec::with_capacity(2 + FPGA_CHUNK_MAX);
        for chunk in bitstream.chunks(FPGA_CHUNK_MAX) {
            pkt.clear();
            pkt.push(CMD_FPGA_UPLOAD);
            pkt.push(chunk.len() as u8);
            pkt.extend_from_slice(chunk);
            self.send_cmd(&pkt, true)?;
            sent += chunk.len();
            let pct = (sent * 100) / total.max(1);
            if pct >= last_pct + 10 {
                last_pct = pct;
                progress(&format!("Programming Logic 8 FPGA ({pct}%)…"));
            }
        }
        if !self.fpga_alive() {
            return Err("Saleae Logic 8 FPGA did not respond after bitstream upload".into());
        }
        self.init_fpga_clocks(kind)
    }
}

// ---- Public Driver interface ----

fn endpoint_count(dev: &nusb::Device) -> usize {
    for cfg in dev.configurations() {
        for iface in cfg.interfaces() {
            if let Some(alt) = iface.alt_settings().next() {
                return alt.endpoints().count();
            }
        }
    }
    0
}

pub fn scan(fw_dirs: &[PathBuf]) -> Vec<DeviceInfo> {
    let Ok(list) = nusb::list_devices().wait() else { return vec![] };
    list.filter_map(|d| {
        if d.vendor_id() != VID_SALEAE || d.product_id() != PID_LOGIC_8 {
            return None;
        }
        let needs_winusb = usb_needs_winusb_driver(&d);
        // Not imported yet: the app asks before copying anything out of Logic 2.
        let (note, missing_firmware) = if needs_winusb {
            (Some("Needs Windows WinUSB driver".into()), None)
        } else if firmware_imported(fw_dirs) {
            (None, None)
        } else {
            (Some("firmware not imported yet".to_string()), Some(LOGIC8_FX2_CACHE.to_string()))
        };
        Some(DeviceInfo {
            id: format!("saleae:{:04x}:{:04x}:{:x}", d.vendor_id(), d.product_id(), usb_port_key(&d)),
            name: "Saleae Logic 8".into(),
            driver: "saleae".into(),
            channels: 8,
            samplerates: SAMPLERATES.to_vec(),
            default_samplerate: DEFAULT_SAMPLERATE,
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

pub struct Saleae {
    vid: u16,
    pid: u16,
    port: u64,
    fw_dirs: Vec<PathBuf>,
}

impl Saleae {
    pub fn new(id: &str, fw_dirs: Vec<PathBuf>) -> Result<Saleae, String> {
        let parts: Vec<&str> = id.split(':').collect();
        let bad = || format!("Bad Saleae device id {id}");
        if parts.len() != 4 || parts[0] != "saleae" {
            return Err(bad());
        }
        let vid = u16::from_str_radix(parts[1], 16).map_err(|_| bad())?;
        let pid = u16::from_str_radix(parts[2], 16).map_err(|_| bad())?;
        let port = u64::from_str_radix(parts[3], 16).map_err(|_| bad())?;
        if vid != VID_SALEAE || pid != PID_LOGIC_8 {
            return Err(bad());
        }
        Ok(Saleae { vid, pid, port, fw_dirs })
    }

    fn find(&self) -> Option<nusb::DeviceInfo> {
        nusb::list_devices()
            .wait()
            .ok()?
            .find(|d| d.vendor_id() == self.vid && d.product_id() == self.pid && usb_port_key(d) == self.port)
    }

    fn upload_fx2_firmware(&self, dev: &nusb::Device) -> Result<(), String> {
        let hex = load_fx2_hex(&self.fw_dirs)?;
        let segs = parse_ihex(&hex)?;
        let t = Duration::from_millis(1000);
        let h = control_handle(dev).map_err(|e| {
            if is_missing_winusb_error(&e) {
                missing_winusb_message("Saleae Logic 8")
            } else {
                format!("Claiming interface for FX2 upload: {e}")
            }
        })?;
        let write = |addr: u16, data: &[u8]| {
            h.control_out(vendor_out(0xa0, addr, data), t)
                .wait()
                .map_err(|e| format!("FX2 firmware upload failed at 0x{addr:04x}: {e}"))
        };
        write(CPUCS, &[1])?;
        for (base, data) in segs {
            for (i, chunk) in data.chunks(4096).enumerate() {
                write(base.wrapping_add((i * 4096) as u16), chunk)?;
            }
        }
        write(CPUCS, &[0])?;
        Ok(())
    }

    fn open_with_fx2_firmware(&self, progress: &dyn Fn(&str)) -> Result<nusb::Device, String> {
        let info = self.find().ok_or("Saleae Logic 8 not connected")?;
        let dev = info.open().wait().map_err(|e| format_open_error("Opening Saleae Logic 8", e))?;
        if endpoint_count(&dev) >= 4 {
            return Ok(dev);
        }
        progress("Uploading Logic 8 FX2 firmware…");
        self.upload_fx2_firmware(&dev)?;
        drop(dev);
        std::thread::sleep(Duration::from_millis(300));
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            if let Some(info) = self.find() {
                if let Ok(dev) = info.open().wait() {
                    if endpoint_count(&dev) >= 4 {
                        std::thread::sleep(Duration::from_millis(100));
                        return Ok(dev);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("Saleae Logic 8 did not re-enumerate after FX2 firmware upload".into())
    }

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
                return Err(missing_winusb_message("Saleae Logic 8"));
            }
            // On macOS/Linux, exclusive ownership by Saleae Logic 2 returns busy/access denied.
            let err_s = err.to_string().to_ascii_lowercase();
            if err.kind() == nusb::ErrorKind::Busy
                || err_s.contains("exclusive")
                || err_s.contains("busy")
                || err_s.contains("in use")
            {
                return Err(
                    "Saleae Logic 8 is in use by another app. Close Saleae Logic 2 and try again.".into(),
                );
            }
            let set = dev.set_configuration(1).wait();
            if set.is_ok() {
                std::thread::sleep(Duration::from_millis(100));
                if let Ok(iface) = dev.claim_interface(0).wait() {
                    return Ok(iface);
                }
            }
            if Instant::now() >= deadline {
                return Err(format_open_error(
                    &format!("Claiming Saleae Logic 8 interface (after {attempts} attempts)"),
                    err,
                ));
            }
            drop(dev);
            std::thread::sleep(Duration::from_millis(200));
            let info = self.find().ok_or("Saleae Logic 8 disconnected while claiming interface")?;
            dev = info.open().wait().map_err(|e| format_open_error("Reopening Saleae Logic 8", e))?;
        }
    }
}

fn format_open_error(ctx: &str, err: nusb::Error) -> String {
    let s = err.to_string();
    let low = s.to_ascii_lowercase();
    if matches!(err.kind(), nusb::ErrorKind::Busy | nusb::ErrorKind::PermissionDenied)
        || low.contains("exclusive")
        || low.contains("busy")
        || low.contains("access")
        || low.contains("in use")
    {
        format!("{ctx}: device is held by another app (close Saleae Logic 2 and try again): {s}")
    } else {
        format!("{ctx}: {s}")
    }
}

impl Driver for Saleae {
    fn channels(&self) -> usize {
        8
    }

    fn acquire(
        &mut self,
        samplerate: u64,
        sink: &mut dyn FnMut(&[u8]) -> bool,
        stop: &AtomicBool,
        progress: &dyn Fn(&str),
    ) -> Result<(), String> {
        // Validate sample rate early before touching hardware.
        let size = ((samplerate / 50) as usize).div_ceil(512).clamp(32, 2048) * 512;
        let _ = capture_registers(samplerate, FpgaKind::Lattice, size)?;

        let dev = self.open_with_fx2_firmware(progress)?;
        let iface = self.claim(dev)?;

        let mut sess = Session::new(&iface)?;
        sess.reseed_and_ping()?;

        let hw_rev = sess.read_hw_revision()?;
        let spec = bitstream_spec(hw_rev)?;
        if !sess.fpga_alive() {
            let (kind, bs) = load_bitstream(&self.fw_dirs, hw_rev)?;
            sess.program_fpga(&bs, kind, progress)?;
        } else {
            if spec.kind == FpgaKind::Lattice && (sess.read_reg(0x40)? & 0xa0) != 0xa0 {
                sess.init_fpga_clocks(spec.kind)?;
            } else {
                sess.write_reg(0x00, 0x00)?;
            }
        }

        let regs = capture_registers(samplerate, spec.kind, size)?;
        sess.write_registers(&regs)?;
        let addrs: Vec<u8> = regs.iter().map(|&(r, _)| r).collect();
        let readback = sess.read_registers(&addrs)?;
        for (&(r, expected), &got) in regs.iter().zip(readback.iter()) {
            if got != expected {
                return Err(format!(
                    "Saleae Logic 8 register 0x{r:02x} verify failed: wrote 0x{expected:02x}, read 0x{got:02x}"
                ));
            }
        }

        // Flush any stale FX2 FIFO data before arming bulk IN transfers.
        sess.send_cmd(&[CMD_STOP_STREAM], false)?;

        const INFLIGHT: usize = 32;
        let mut ep_data = iface
            .endpoint::<Bulk, In>(EP_DATA_IN)
            .map_err(|e| format!("Opening bulk IN endpoint 0x{EP_DATA_IN:02x}: {e}"))?;
        let align = ep_data.max_packet_size().max(512);
        let req_size = size.div_ceil(align) * align;
        for _ in 0..INFLIGHT {
            ep_data.submit(Buffer::new(req_size));
        }
        let mut spare = Buffer::new(req_size);

        // Start FX2 streaming, then enable FPGA capture.
        sess.send_cmd(&[CMD_START_READ], false)?;
        sess.write_reg(0x00, 0x01)?;
        progress("");

        let stall = Duration::from_millis(1500);
        let mut received = 0u64;
        let mut error: Option<String> = None;
        let mut result = Ok(());
        let mut carry = Vec::<u8>::with_capacity(16);
        let mut aligned = Vec::<u8>::with_capacity(req_size + 16);
        let mut unpacked = Vec::<u8>::with_capacity(req_size + 16);

        loop {
            match wait_in_or_stop(&mut ep_data, stop, stall) {
                Next::Stopped => break,
                Next::TimedOut => {
                    let why = error.take().map(|e| format!(" ({e})")).unwrap_or_default();
                    result = Err(super::stall_message(received, &why));
                    break;
                }
                Next::Done(mut c) => match c.status {
                    Err(TransferError::Disconnected) => {
                        result = Err("Saleae Logic 8 disconnected".into());
                        break;
                    }
                    Err(e) => {
                        error = Some(format!("USB {e}"));
                        c.buffer.clear();
                        ep_data.submit(c.buffer);
                    }
                    Ok(()) => {
                        // Re-submit the spare buffer immediately before unpacking
                        // and feeding downstream so the USB queue stays full.
                        let mut next = std::mem::replace(&mut spare, c.buffer);
                        next.clear();
                        ep_data.submit(next);
                        if !spare.is_empty() {
                            let src: &[u8] = if carry.is_empty() && spare.len() % 16 == 0 {
                                &spare
                            } else {
                                aligned.clear();
                                aligned.extend_from_slice(&carry);
                                aligned.extend_from_slice(&spare);
                                carry.clear();
                                let rem = aligned.len() % 16;
                                if rem != 0 {
                                    carry.extend_from_slice(&aligned[aligned.len() - rem..]);
                                    aligned.truncate(aligned.len() - rem);
                                }
                                &aligned
                            };
                            if !src.is_empty() {
                                unpack_16bit_8ch(src, &mut unpacked);
                                received += unpacked.len() as u64;
                                if !sink(&unpacked) {
                                    break;
                                }
                            }
                        }
                    }
                },
            }
        }

        // Stop FPGA and FX2 streaming cleanly before draining in-flight URBs.
        let _ = sess.write_reg(0x00, 0x00);
        let _ = sess.send_cmd(&[CMD_STOP_STREAM], false);
        ep_data.cancel_all();
        let never = AtomicBool::new(false);
        while ep_data.pending() > 0 {
            if !matches!(wait_in_or_stop(&mut ep_data, &never, Duration::from_millis(500)), Next::Done(_)) {
                break;
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lfsr_iterate_seed_is_deterministic_and_nonzero() {
        let s1 = iterate_seed(INITIAL_SEED);
        let s2 = iterate_seed(s1);
        assert_ne!(s1, INITIAL_SEED);
        assert_ne!(s2, s1);
        assert_ne!(s1, 0);
        // Verify single-step equation matches known Saleae LFSR taps (0, 1, 21, 31).
        let mut s = 1u32;
        let expected_steps = (s & 0x1f) + 0x23;
        for _ in 0..expected_steps {
            let bit = (s ^ (s >> 1) ^ (s >> 21) ^ (s >> 31)) & 1;
            s = (s >> 1) | (bit << 31);
        }
        assert_eq!(iterate_seed(1), s);
    }

    #[test]
    fn reseed_and_encrypt_match_protocol() {
        let seed = 0x1234_5678u32;
        let k = INITIAL_SEED.to_le_bytes();
        let reseed = build_reseed_packet(seed);
        assert_eq!(
            reseed,
            [
                ((0x78 & !0x08) | 0x20) ^ (k[0] & 0xd7),
                0x78 ^ k[1],
                0x56 ^ k[2],
                0x34 ^ k[3],
                0x12 ^ k[0],
            ]
        );

        // Control packet (FPGA bitstream chunk): unencrypted, bit 3 set, seed unchanged.
        let mut s = seed;
        let ctl = encrypt_command(&[0x7f, 0x02, 0xaa, 0xbb], &mut s, true);
        assert_eq!(ctl, vec![(0x7f & 0xd7) | 0x08, 0x7f, 0x02, 0xaa, 0xbb]);
        assert_eq!(s, seed);

        // Normal packet (Ping 0x7d 0x55): encrypted with seed, seed advances.
        let enc = encrypt_command(&[0x7d, 0x55], &mut s, false);
        assert_eq!(enc.len(), 3);
        assert_eq!(enc[0], (0x7d & 0xd7) ^ (0x78 & 0xd7));
        assert_eq!(enc[1], 0x7d ^ 0x56);
        assert_eq!(enc[2], 0x55 ^ 0x34);
        assert_eq!(s, iterate_seed(seed));

        // Decrypt round-trip.
        let mut s_rx = seed;
        let mut reply = [0xaa ^ 0x78, 0xbb ^ 0x56, 0xcc ^ 0x34, 0xdd ^ 0x12, 0xee ^ 0x78];
        decrypt_response(&mut reply, &mut s_rx);
        assert_eq!(reply, [0xaa, 0xbb, 0xcc, 0xdd, 0xee]);
        assert_eq!(s_rx, iterate_seed(seed));
    }

    #[test]
    fn parse_ihex_coalesces_adjacent_records() {
        let hex = ":0401000001020304F1\n:020104000506EE\n:00000001FF\n";
        let segs = parse_ihex(hex).unwrap();
        assert_eq!(segs, vec![(0x0100, vec![1, 2, 3, 4, 5, 6])]);
    }

    #[test]
    fn capture_registers_validate_and_encode_divider() {
        let regs = capture_registers(25_000_000, FpgaKind::Lattice, 16384).unwrap();
        // 200 MHz / 25 MHz - 1 = 7 -> reg 0x0b = 7, reg 0x0c = 0.
        assert!(regs.contains(&(0x06, 0xff)));
        assert!(regs.contains(&(0x08, 0x00)));
        assert!(regs.contains(&(0x0b, 7)));
        assert!(regs.contains(&(0x0c, 0)));
        assert!(regs.contains(&(0x0e, 8)));
        assert!(regs.contains(&(0x1b, 0)));
        assert!(capture_registers(7_000_000, FpgaKind::Lattice, 16384).is_err());
    }

    #[test]
    fn unpack_16bit_8ch_transposes_correctly() {
        // MSB-first within each u16 LE channel word (bit 15 = t=0, bit 0 = t=15):
        // Channel 0 = 0b1010_0000_0000_0000 (high at t=0, t=2)
        // Channel 3 = 0b0100_0000_0000_0000 (high at t=1)
        // Channel 7 = 0b1000_0000_0000_0001 (high at t=0, t=15)
        let mut raw = [0u8; 16];
        raw[0..2].copy_from_slice(&0xa000u16.to_le_bytes());
        raw[6..8].copy_from_slice(&0x4000u16.to_le_bytes());
        raw[14..16].copy_from_slice(&0x8001u16.to_le_bytes());
        let mut out = Vec::new();
        unpack_16bit_8ch(&raw, &mut out);
        assert_eq!(out.len(), 16);
        assert_eq!(out[0], 0b1000_0001); // CH0 + CH7
        assert_eq!(out[1], 0b0000_1000); // CH3
        assert_eq!(out[2], 0b0000_0001); // CH0
        assert_eq!(out[15], 0b1000_0000); // CH7
        for t in 3..15 {
            assert_eq!(out[t], 0);
        }
    }

    #[test]
    #[ignore]
    fn extracts_from_installed_saleae_app_if_present() {
        let Some(src) = find_saleae_source(&[]) else {
            return;
        };
        let (_, blob) = read_saleae_source_blob(&src).unwrap();
        let hex = extract_fx2_hex_from_library(&blob).expect("Logic 8 FX2 hex");
        let segs = parse_ihex(&hex).expect("valid ihex");
        assert!(!segs.is_empty());
        for rev in [0u8, 1, 3, 4, 5, 9, 11] {
            let spec = bitstream_spec(rev).unwrap();
            let bs = extract_bitstream_from_library(&blob, spec)
                .unwrap_or_else(|| panic!("missing bitstream for rev {rev}"));
            assert!(bs.len() > 200_000, "rev {rev} bitstream too small: {}", bs.len());
        }
    }

    #[test]
    fn nothing_is_read_from_logic2_until_imported() {
        let dir = std::env::temp_dir().join(format!("edgewise-saleae-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dirs = vec![dir.clone()];
        assert!(!firmware_imported(&dirs));
        assert_eq!(load_fx2_hex(&dirs).unwrap_err(), NOT_IMPORTED);
        assert!(load_bitstream(&dirs, 11).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "loading must not write firmware");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn import_copies_firmware_if_logic2_is_installed() {
        if find_saleae_source(&[]).is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("edgewise-saleae-import-{}", std::process::id()));
        let dirs = vec![dir.clone()];
        let n = import_from_logic2(&dirs).expect("import");
        assert!(n >= 2);
        assert!(firmware_imported(&dirs));
        parse_ihex(&load_fx2_hex(&dirs).unwrap()).expect("valid ihex");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_desktop_exec_paths() {
        assert_eq!(
            parse_desktop_exec_path("[Desktop Entry]\nName=Logic 2\nExec=\"/home/user/Applications/Logic-2.4.29-linux-x64.AppImage\" %U\n"),
            Some(PathBuf::from("/home/user/Applications/Logic-2.4.29-linux-x64.AppImage"))
        );
        assert_eq!(
            parse_desktop_exec_path("Exec=/opt/saleae-logic2/Logic --no-sandbox\n"),
            Some(PathBuf::from("/opt/saleae-logic2/Logic"))
        );
        assert_eq!(
            parse_desktop_exec_path("Exec='/home/u/My Apps/Logic.AppImage'\n"),
            Some(PathBuf::from("/home/u/My Apps/Logic.AppImage"))
        );
        assert_eq!(parse_desktop_exec_path("[Desktop Entry]\nName=Other\n"), None);
    }

    #[test]
    fn resolves_linux_install_dirs_appimages_and_explicit_sources() {
        let base = std::env::temp_dir().join(format!("edgewise-saleae-linux-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);

        // 1. Install directory with resources/linux-x64/libgraph_server_shared.so and Logic binary.
        let install_dir = base.join("saleae-logic2");
        let lib_path = install_dir.join("resources/linux-x64/libgraph_server_shared.so");
        std::fs::create_dir_all(lib_path.parent().unwrap()).unwrap();
        std::fs::write(&lib_path, b"fake-so").unwrap();
        let bin_path = install_dir.join("Logic");
        std::fs::write(&bin_path, b"fake-bin").unwrap();

        assert_eq!(resolve_library_in_dir(&install_dir), Some(lib_path.clone()));
        assert_eq!(resolve_explicit_source(&install_dir).unwrap(), SaleaeSource::Library(lib_path.clone()));
        assert_eq!(
            resolve_explicit_source(&bin_path).unwrap(),
            SaleaeSource::Library(std::fs::canonicalize(&lib_path).unwrap())
        );
        assert_eq!(resolve_explicit_source(&lib_path).unwrap(), SaleaeSource::Library(lib_path.clone()));

        // 2. Logic 2.4.51+ AppImage mount / package layout under usr/lib/logic/resources/linux-x64/.
        let mount_dir = base.join("mount_Logic2451");
        let v2451_lib = mount_dir.join("usr/lib/logic/resources/linux-x64/libgraph_server_shared.so");
        std::fs::create_dir_all(v2451_lib.parent().unwrap()).unwrap();
        std::fs::write(&v2451_lib, b"fake-so-2451").unwrap();
        let usr_bin_logic = mount_dir.join("usr/bin/Logic");
        std::fs::create_dir_all(usr_bin_logic.parent().unwrap()).unwrap();
        std::fs::write(&usr_bin_logic, b"#!/bin/sh\n").unwrap();

        assert_eq!(resolve_library_in_dir(&mount_dir), Some(v2451_lib.clone()));
        assert_eq!(resolve_explicit_source(&mount_dir).unwrap(), SaleaeSource::Library(v2451_lib.clone()));
        assert_eq!(
            resolve_explicit_source(&usr_bin_logic).unwrap(),
            SaleaeSource::Library(std::fs::canonicalize(&v2451_lib).unwrap())
        );

        // 3. Directory with multiple AppImages selects the highest Logic 2 version
        //    (using numeric version order) and ignores unrelated AppImages (including Logical).
        let dl_dir = base.join("Downloads");
        std::fs::create_dir_all(&dl_dir).unwrap();
        let other = dl_dir.join("Obsidian-1.7.AppImage");
        let logical = dl_dir.join("Logical-0.5.1-linux-x64.AppImage");
        let old_logic = dl_dir.join("Logic-2.4.9-linux-x64.AppImage");
        let new_logic = dl_dir.join("Logic-2.4.51-linux-x64.AppImage");
        std::fs::write(&other, b"x").unwrap();
        std::fs::write(&logical, b"x").unwrap();
        std::fs::write(&old_logic, b"x").unwrap();
        std::fs::write(&new_logic, b"x").unwrap();

        assert_eq!(find_logic_appimage_in_dir(&dl_dir), Some(new_logic.clone()));
        assert_eq!(resolve_explicit_source(&new_logic).unwrap(), SaleaeSource::AppImage(new_logic));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn extracts_library_from_appimage_across_layouts() {
        use std::os::unix::fs::PermissionsExt;

        let base = std::env::temp_dir().join(format!("edgewise-saleae-appimage-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let make_appimage = |name: &str, body: &str| {
            let p = base.join(name);
            std::fs::write(&p, format!("#!/bin/sh\nset -e\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };

        // 1. Logic 2.4.51+ layout: usr/lib/logic/resources/linux-x64/libgraph_server_shared.so
        let app_v2451 = make_appimage(
            "Logic-2.4.51-linux-x64.AppImage",
            r#"
[ -z "${APPIMAGE:-}" ] || { echo "APPIMAGE leaked" >&2; exit 2; }
[ "$1" = "--appimage-extract" ] || exit 1
mkdir -p squashfs-root
case "${2:-}" in
  "usr/lib/*/resources/linux*/libgraph_server_shared.so"|"")
    mkdir -p squashfs-root/usr/lib/logic/resources/linux-x64
    printf 'blob-2451' > squashfs-root/usr/lib/logic/resources/linux-x64/libgraph_server_shared.so
    ;;
esac
"#,
        );
        assert_eq!(extract_library_from_appimage(&app_v2451).unwrap(), b"blob-2451");

        // 2. Legacy layout: resources/linux/libgraph_server_shared.so
        let app_legacy = make_appimage(
            "Logic-2.4.14-linux-x64.AppImage",
            r#"
[ "$1" = "--appimage-extract" ] || exit 1
mkdir -p squashfs-root
case "${2:-}" in
  "resources/linux*/libgraph_server_shared.so"|"")
    mkdir -p squashfs-root/resources/linux
    printf 'blob-legacy' > squashfs-root/resources/linux/libgraph_server_shared.so
    ;;
esac
"#,
        );
        assert_eq!(extract_library_from_appimage(&app_legacy).unwrap(), b"blob-legacy");

        // 3. Unknown future layout: targeted patterns miss, full extract + recursive search finds it.
        let app_future = make_appimage(
            "Logic-2.9.0-linux-x64.AppImage",
            r#"
[ "$1" = "--appimage-extract" ] || exit 1
mkdir -p squashfs-root
if [ -z "${2:-}" ]; then
  mkdir -p squashfs-root/opt/saleae/backend
  printf 'blob-future' > squashfs-root/opt/saleae/backend/libgraph_server_shared.so
fi
"#,
        );
        assert_eq!(extract_library_from_appimage(&app_future).unwrap(), b"blob-future");

        // 4. Non-Saleae AppImage fails with clear error.
        let app_other = make_appimage(
            "NotLogic.AppImage",
            r#"
[ "$1" = "--appimage-extract" ] || exit 1
mkdir -p squashfs-root/usr/bin
printf 'noop' > squashfs-root/usr/bin/other
"#,
        );
        let err = extract_library_from_appimage(&app_other).unwrap_err();
        assert!(err.contains("Could not find libgraph_server_shared.so inside"), "unexpected err: {err}");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// The hardware tests are run by hand by someone who has Logic 2 installed.
    fn hardware_test_firmware_dir() -> PathBuf {
        let dir = std::env::temp_dir().join("edgewise-saleae-hardware-test");
        if !firmware_imported(&[dir.clone()]) {
            import_from_logic2(&[dir.clone()]).expect("import from Saleae Logic 2");
        }
        dir
    }

    #[test]
    #[ignore]
    fn live_hardware_capture_smoke() {
        let devs = scan(&[]);
        eprintln!("Scanned Saleae devices: {devs:#?}");
        assert!(!devs.is_empty(), "No Saleae Logic 8 detected via nusb::list_devices()");
        let fw = vec![hardware_test_firmware_dir()];
        let mut drv = Saleae::new(&devs[0].id, fw).unwrap();
        let stop = AtomicBool::new(false);
        let mut total = 0usize;
        let mut edges = [0u64; 8];
        let mut highs = [0u64; 8];
        let mut prev: Option<u8> = None;
        let mut first32 = Vec::new();
        let rate: u64 = std::env::var("SALEAE_RATE").ok().and_then(|s| s.parse().ok()).unwrap_or(25_000_000);
        let target = (rate / 4) as usize; // 250 ms of samples
        let t0 = Instant::now();
        let mut t_first: Option<Instant> = None;
        let mut first_len = 0usize;
        drv.acquire(
            rate,
            &mut |chunk| {
                if t_first.is_none() {
                    t_first = Some(Instant::now());
                    first_len = chunk.len();
                }
                for &b in chunk {
                    if first32.len() < 32 {
                        first32.push(b);
                    }
                    if let Some(p) = prev {
                        let diff = p ^ b;
                        for c in 0..8 {
                            if (diff >> c) & 1 != 0 {
                                edges[c] += 1;
                            }
                        }
                    }
                    for c in 0..8 {
                        if (b >> c) & 1 != 0 {
                            highs[c] += 1;
                        }
                    }
                    prev = Some(b);
                }
                total += chunk.len();
                total < target
            },
            &stop,
            &|msg| if !msg.is_empty() { eprintln!("[progress] {msg}"); },
        )
        .expect("live capture failed");
        let stream = t_first.map(|t| t.elapsed()).unwrap_or_default();
        eprintln!(
            "Requested {rate} S/s. Captured {total} samples in {:?} total; streaming {:?} -> measured {:.3} MS/s",
            t0.elapsed(),
            stream,
            (total - first_len) as f64 / stream.as_secs_f64() / 1e6
        );
        eprintln!("High counts: {highs:?}");
        eprintln!("Edge counts: {edges:?}");
        eprintln!("First 32 bytes: {:02x?}", first32);
        assert!(total >= target);
    }

    #[test]
    #[ignore]
    fn live_hardware_autodetect_and_decode() {
        let e = crate::engine::Engine::new();
        e.set_firmware_dirs(vec![hardware_test_firmware_dir()]);
        let devs = e.list_devices();
        let dev = devs.iter().find(|d| d.id.starts_with("saleae:")).expect("No Saleae Logic 8 connected");
        let rate = 25_000_000u64;
        let opts = crate::engine::StartOptions {
            device_id: dev.id.clone(),
            samplerate: rate,
            sample_limit: rate, // 1.0 s
            trigger: vec![],
            pulse_trigger: None,
            pretrigger: 0.1,
            pretrigger_time: 0.1,
            voltage_threshold: None,
        };
        e.start(opts).expect("engine.start failed");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let st = e.status();
            if st.state == crate::engine::AcqState::Done {
                eprintln!("Capture Done: {} samples @ {} Hz", st.samples, st.samplerate);
                break;
            }
            if st.state == crate::engine::AcqState::Error {
                panic!("Capture Error: {}", st.message);
            }
            assert!(Instant::now() < deadline, "timed out waiting for capture");
            std::thread::sleep(Duration::from_millis(20));
        }
        let detected = e.auto_detect();
        eprintln!("Auto-detect protocols ({}): {:#?}", detected.protocols.len(), detected.protocols);
        let snap = e.snapshot();
        // Print channel stats and first 25 edges on active channels to verify bit/word order.
        let mut ch_edges: [Vec<(u64, u8)>; 8] = Default::default();
        let mut prev = snap.get(0);
        for i in 1..snap.len {
            let v = snap.get(i);
            let diff = v ^ prev;
            if diff != 0 {
                for ch in 0..8usize {
                    if ((diff >> ch) & 1) != 0 && ch_edges[ch].len() < 30 {
                        ch_edges[ch].push((i, ((v >> ch) & 1) as u8));
                    }
                }
                prev = v;
            }
        }
        for ch in 0..8usize {
            if !ch_edges[ch].is_empty() {
                eprintln!("CH{ch} first {} edges:", ch_edges[ch].len());
                for w in ch_edges[ch].windows(2).take(20) {
                    let dt = w[1].0 - w[0].0;
                    eprintln!("  @{:>9} val={} -> dt={:>6} samples ({:.2} us)", w[0].0, w[0].1, dt, dt as f64 / 25.0);
                }
            }
        }
        let cancel = AtomicBool::new(false);
        for p in &detected.protocols {
            let rows = p.config.decode(&snap, &cancel);
            let total_ann: usize = rows.iter().map(|r| r.len()).sum();
            let err_ann: usize = rows
                .iter()
                .flat_map(|r| r.iter())
                .filter(|a| a.class == crate::decoders::class::ERROR)
                .count();
            eprintln!("Decoded {} -> {} annotations ({} errors)", p.label, total_ann, err_ann);
            if let Some(first_row) = rows.first() {
                for a in first_row.iter().take(25) {
                    eprintln!("  [{:>9}..{:>9}] {:?} class={}", a.start, a.end, a.text, a.class);
                }
            }
        }
    }
}
