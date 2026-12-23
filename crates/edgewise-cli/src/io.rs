use crate::CliError;
use logic_core::analyze;
use logic_core::capture::{Capture, MAX_CHANNELS};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Loaded capture file plus normalized channel names.
pub struct LoadedCapture {
    pub capture: Capture,
    pub channels: Vec<String>,
}

/// Load a `.sr`, `.fst`, `.vcd`, or `.ghw` capture file, applying an optional non-destructive glitch filter.
pub fn load_capture(path: &Path, glitch_filter_samples: u64) -> Result<LoadedCapture, CliError> {
    load_capture_with_rate(path, glitch_filter_samples, None)
}

/// Load a `.sr`, `.fst`, `.vcd`, or `.ghw` capture file with an optional sample rate override
/// (supported for `.sr` captures) and optional non-destructive glitch filter.
pub fn load_capture_with_rate(
    path: &Path,
    glitch_filter_samples: u64,
    samplerate_override: Option<u64>,
) -> Result<LoadedCapture, CliError> {
    if !path.exists() {
        return Err(CliError(format!("Capture file not found: {}", path.display())));
    }
    let (mut capture, raw_names) = if logic_core::sim::is_sim_file(path) {
        if samplerate_override.is_some() {
            return Err(CliError("--samplerate override is only supported for .sr captures".into()));
        }
        let loaded = logic_core::sim::load_sim_file(path, None).map_err(CliError)?;
        (loaded.capture, loaded.channel_names)
    } else {
        let loaded = logic_core::formats::load_sr_with_rate_override(path, samplerate_override).map_err(CliError)?;
        if !loaded.has_samplerate && samplerate_override.is_none() {
            eprintln!(
                "Warning: {} is missing samplerate metadata; defaulting to 1 MHz (pass --samplerate <RATE> to override)",
                path.display()
            );
        }
        (loaded.capture, loaded.names)
    };
    if glitch_filter_samples > 1 {
        let snap = capture.snapshot();
        capture = analyze::glitch_filter(&snap, glitch_filter_samples);
    }
    let snap = capture.snapshot();
    let ch_count = snap.meta.channels.min(MAX_CHANNELS);
    let channels: Vec<String> = (0..ch_count)
        .map(|i| {
            raw_names
                .get(i)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("D{i}"))
        })
        .collect();
    Ok(LoadedCapture { capture, channels })
}

/// Discover default firmware search directories across platforms, prefixed by
/// explicit CLI `--firmware-dir` arguments and `EDGEWISE_FIRMWARE_DIR`.
pub fn discover_firmware_dirs(extra: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for d in extra {
        if !dirs.contains(d) {
            dirs.push(d.clone());
        }
    }
    if let Some(env_val) = std::env::var_os("EDGEWISE_FIRMWARE_DIR") {
        for p in std::env::split_paths(&env_val) {
            if !p.as_os_str().is_empty() && !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }

    let mut candidates = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("firmware"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("firmware"));
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            candidates.push(home.join("Library/Application Support/Edgewise/firmware"));
            candidates.push(home.join(".local/share/sigrok-firmware"));
        }
        if let Ok(entries) = std::fs::read_dir("/Applications") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.contains("pulseview") {
                    candidates.push(entry.path().join("Contents/share/sigrok-firmware"));
                }
            }
        }
        candidates.push(PathBuf::from("/opt/homebrew/share/sigrok-firmware"));
        candidates.push(PathBuf::from("/usr/local/share/sigrok-firmware"));
    }

    #[cfg(target_os = "linux")]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from) {
            candidates.push(xdg.join("Edgewise/firmware"));
        } else if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            candidates.push(home.join(".config/Edgewise/firmware"));
        }
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            candidates.push(home.join(".local/share/sigrok-firmware"));
        }
        candidates.push(PathBuf::from("/usr/local/share/sigrok-firmware"));
        candidates.push(PathBuf::from("/usr/share/sigrok-firmware"));
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
            candidates.push(appdata.join("Edgewise").join("firmware"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            candidates.push(local.join("Edgewise").join("firmware"));
        }
    }

    for c in candidates {
        if c.is_dir() && !dirs.contains(&c) {
            dirs.push(c);
        }
    }
    dirs
}

/// Ensure parent directory of `path` exists (if any), then write `content` to `path`.
pub fn write_text_file(path: &Path, content: &str) -> Result<(), CliError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| CliError(format!("Creating directory {}: {e}", parent.display())))?;
        }
    }
    std::fs::write(path, content).map_err(|e| CliError(format!("Writing {}: {e}", path.display())))
}

/// Write output text either to `output` file or to stdout.
pub fn emit_output(output: Option<&Path>, content: &str) -> Result<(), CliError> {
    match output {
        Some(path) => write_text_file(path, content),
        None => {
            let mut out = std::io::stdout().lock();
            out.write_all(content.as_bytes())
                .map_err(|e| CliError(format!("Writing stdout: {e}")))?;
            if !content.ends_with('\n') {
                out.write_all(b"\n")
                    .map_err(|e| CliError(format!("Writing stdout: {e}")))?;
            }
            Ok(())
        }
    }
}
