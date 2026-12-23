//! sigrok session files (.sr), VCD import/export, and decoded protocol CSV/JSON export.

use crate::capture::{all_channels_mask, unitsize_for_channels, Capture, Snapshot, MAX_CHANNELS};
use crate::decoders::{class, Annotation};
use crate::session::{EdgewiseSession, EDGEWISE_SESSION_ENTRY, MAX_SESSION_JSON_BYTES};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;

fn rate_string(hz: u64) -> String {
    match hz {
        h if h >= 1_000_000_000 && h % 1_000_000_000 == 0 => format!("{} GHz", h / 1_000_000_000),
        h if h >= 1_000_000 && h % 1_000_000 == 0 => format!("{} MHz", h / 1_000_000),
        h if h >= 1_000 && h % 1_000 == 0 => format!("{} kHz", h / 1_000),
        h => format!("{h} Hz"),
    }
}

fn parse_rate(s: &str) -> Option<u64> {
    let trimmed = s.trim();
    let lower = trimmed.to_ascii_lowercase();
    let base = if lower.ends_with("hz") {
        &trimmed[..trimmed.len() - 2]
    } else if lower.ends_with("s/s") {
        &trimmed[..trimmed.len() - 3]
    } else if lower.ends_with("sps") {
        &trimmed[..trimmed.len() - 3]
    } else {
        trimmed
    };
    let s = base.trim();
    let (num, mult) = match s.chars().last()? {
        'k' | 'K' => (&s[..s.len() - 1], 1e3),
        'M' | 'm' => (&s[..s.len() - 1], 1e6),
        'G' | 'g' => (&s[..s.len() - 1], 1e9),
        _ => (s, 1.0),
    };
    let v = num.trim().parse::<f64>().ok()?;
    if !v.is_finite() || v <= 0.0 {
        return None;
    }
    Some((v * mult).round().clamp(1.0, 10_000_000_000.0) as u64)
}

const MAX_CSV_RESAMPLED: usize = 5_000_000;

pub fn is_csv_filename(name: &str) -> bool {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.eq_ignore_ascii_case("csv"))
        .unwrap_or(false)
}

pub fn is_csv_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("csv"))
        .unwrap_or(false)
}

fn detect_csv_delimiter(line: &str) -> char {
    let mut in_quotes = false;
    let (mut commas, mut semis, mut tabs) = (0usize, 0usize, 0usize);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if in_quotes && chars.peek() == Some(&'"') {
                    chars.next();
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' if !in_quotes => commas += 1,
            ';' if !in_quotes => semis += 1,
            '\t' if !in_quotes => tabs += 1,
            _ => {}
        }
    }
    if commas > 0 {
        ','
    } else if semis > 0 {
        ';'
    } else if tabs > 0 {
        '\t'
    } else {
        ','
    }
}

fn parse_csv_line(line: &str, delim: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    cur.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' && cur.trim().is_empty() {
            cur.clear();
            in_quotes = true;
        } else if c == delim {
            fields.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    fields.push(cur.trim().to_string());
    fields
}

fn parse_csv_bool(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "0" | "0.0" | "false" | "l" | "low" => Some(false),
        "1" | "1.0" | "true" | "h" | "high" => Some(true),
        _ => None,
    }
}

fn parse_csv_comment_rate(line: &str) -> Option<u64> {
    let body = line.trim_start_matches(|c| c == ';' || c == '#' || c == ' ' || c == '\t');
    let low = body.to_ascii_lowercase();
    for key in ["samplerate", "sample rate", "sample_rate", "rate"] {
        if let Some(rest) = low.strip_prefix(key) {
            let trimmed_rest = rest.trim_start();
            if let Some(after_sep) = trimmed_rest.strip_prefix(':').or_else(|| trimmed_rest.strip_prefix('=')) {
                let offset = body.len() - after_sep.len();
                let val = body[offset..].split([',', ';', '(']).next()?.trim();
                if let Some(rate) = parse_rate(val) {
                    return Some(rate);
                }
            }
        }
    }
    None
}

fn time_unit_scale(text: &str) -> Option<f64> {
    let low = text.to_ascii_lowercase();
    if low.contains("[ns]") || low.contains("(ns)") || low == "ns" || low.contains("nanosecond") {
        Some(1e-9)
    } else if low.contains("[us]")
        || low.contains("(us)")
        || low.contains("[µs]")
        || low.contains("(µs)")
        || low.contains("[μs]")
        || low.contains("(μs)")
        || low == "us"
        || low == "µs"
        || low == "μs"
        || low.contains("microsecond")
    {
        Some(1e-6)
    } else if low.contains("[ms]") || low.contains("(ms)") || low == "ms" || low.contains("millisecond") {
        Some(1e-3)
    } else if low.contains("[s]") || low.contains("(s)") || low == "s" || low == "sec" || low.contains("second") {
        Some(1.0)
    } else {
        None
    }
}

fn is_time_header(h: &str) -> bool {
    let low = h.trim().to_ascii_lowercase();
    low.starts_with("time")
        || matches!(low.as_str(), "t" | "timestamp" | "second" | "seconds" | "sec" | "s")
        || time_unit_scale(&low).is_some()
}

fn is_index_header(h: &str) -> bool {
    matches!(
        h.trim().to_ascii_lowercase().as_str(),
        "sample" | "index" | "n" | "sample index" | "sample_index" | "idx"
    )
}

fn is_csv_data_cell(s: &str) -> bool {
    let t = s.trim();
    t.is_empty() || parse_csv_bool(t).is_some() || t.parse::<f64>().map(|v| v.is_finite()).unwrap_or(false)
}

fn is_units_row(cells: &[String]) -> bool {
    let mut saw_unit = false;
    for c in cells {
        let t = c.trim();
        if t.is_empty() {
            continue;
        }
        if t.parse::<f64>().map(|v| v.is_finite()).unwrap_or(false) {
            return false;
        }
        let low = t.to_ascii_lowercase();
        let cleaned = low.trim_matches(|ch| ch == '(' || ch == ')' || ch == '[' || ch == ']');
        let known = matches!(
            cleaned,
            "s" | "sec"
                | "second"
                | "seconds"
                | "ms"
                | "millisecond"
                | "milliseconds"
                | "us"
                | "µs"
                | "μs"
                | "microsecond"
                | "microseconds"
                | "ns"
                | "nanosecond"
                | "nanoseconds"
                | "v"
                | "volt"
                | "volts"
                | "mv"
                | "a"
                | "amp"
                | "amps"
                | "ma"
                | "digital"
                | "logic"
                | "bit"
        );
        if !known {
            return false;
        }
        saw_unit = true;
    }
    saw_unit
}

pub fn load_csv(path: &Path) -> Result<(Capture, Vec<String>), String> {
    let bytes = std::fs::read(path).map_err(|err| format!("Opening {}: {err}", path.display()))?;
    load_csv_bytes(&bytes, &path.display().to_string())
}

/// Load a CSV waveform export (Saleae Logic 2 transition-based, sigrok/PulseView uniform,
/// DSView, KingstVIS, or oscilloscope analog CSV) from raw UTF-8 bytes.
pub fn load_csv_bytes(bytes: &[u8], label: &str) -> Result<(Capture, Vec<String>), String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| format!("Loading {label}: file is not valid UTF-8 text"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);

    let mut header_rate: Option<u64> = None;
    let mut non_comment_lines: Vec<&str> = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with(';') || trimmed.starts_with('#') {
            if header_rate.is_none() {
                header_rate = parse_csv_comment_rate(trimmed);
            }
            continue;
        }
        non_comment_lines.push(line);
    }

    if non_comment_lines.is_empty() {
        return Err(format!("Loading {label}: CSV file contains no data rows"));
    }

    let delim = detect_csv_delimiter(non_comment_lines[0]);
    let first_cells = parse_csv_line(non_comment_lines[0], delim);
    if first_cells.is_empty() {
        return Err(format!("Loading {label}: CSV file has no columns"));
    }

    let has_header = first_cells.iter().any(|c| !is_csv_data_cell(c));
    let mut data_start = if has_header { 1 } else { 0 };
    let headers: Vec<String> = if has_header {
        first_cells
    } else {
        (0..first_cells.len()).map(|i| format!("D{i}")).collect()
    };

    let mut time_scale = 1.0f64;
    if has_header && non_comment_lines.len() > data_start {
        let maybe_units = parse_csv_line(non_comment_lines[data_start], delim);
        if is_units_row(&maybe_units) {
            if let Some(u0) = maybe_units.first().and_then(|u| time_unit_scale(u)) {
                time_scale = u0;
            }
            data_start += 1;
        }
    }

    let col0_is_time = has_header && headers.first().map(|h| is_time_header(h)).unwrap_or(false);
    let col0_is_index = !col0_is_time && has_header && headers.first().map(|h| is_index_header(h)).unwrap_or(false);
    if col0_is_time {
        if let Some(scale) = headers.first().and_then(|h| time_unit_scale(h)) {
            time_scale = scale;
        }
    }

    let sig_start = if col0_is_time || col0_is_index { 1 } else { 0 };
    if headers.len() <= sig_start {
        return Err(format!("Loading {label}: CSV file has no signal columns"));
    }
    let sig_names: Vec<String> = headers[sig_start..]
        .iter()
        .enumerate()
        .map(|(i, h)| if h.is_empty() { format!("D{i}") } else { h.clone() })
        .collect();
    let num_sig = sig_names.len();

    let mut times: Vec<f64> = Vec::new();
    let mut cols_f64: Vec<Vec<f64>> = (0..num_sig).map(|_| Vec::new()).collect();
    let mut col_is_digital: Vec<bool> = vec![true; num_sig];
    let mut col_saw_value: Vec<bool> = vec![false; num_sig];
    let mut last_vals: Vec<f64> = vec![0.0; num_sig];

    for line in &non_comment_lines[data_start..] {
        let cells = parse_csv_line(line, delim);
        if cells.len() <= sig_start {
            continue;
        }
        if col0_is_time {
            let t_raw = match cells[0].parse::<f64>() {
                Ok(v) if v.is_finite() => v * time_scale,
                _ => continue,
            };
            times.push(t_raw);
        }
        for i in 0..num_sig {
            let raw = cells.get(sig_start + i).map(String::as_str).unwrap_or("");
            let v = if raw.is_empty() {
                last_vals[i]
            } else if let Some(b) = parse_csv_bool(raw) {
                col_saw_value[i] = true;
                if b { 1.0 } else { 0.0 }
            } else if let Ok(f) = raw.parse::<f64>() {
                if f.is_finite() {
                    col_saw_value[i] = true;
                    col_is_digital[i] = false;
                    f
                } else {
                    last_vals[i]
                }
            } else {
                last_vals[i]
            };
            last_vals[i] = v;
            cols_f64[i].push(v);
        }
    }

    let row_count = cols_f64[0].len();
    if row_count == 0 {
        return Err(format!("Loading {label}: CSV file contains no valid numeric rows"));
    }

    // Partition signal columns into digital and analog.
    let mut digital_indices: Vec<usize> = Vec::new();
    let mut analog_indices: Vec<usize> = Vec::new();
    for i in 0..num_sig {
        if col_is_digital[i] && digital_indices.len() < MAX_CHANNELS {
            digital_indices.push(i);
        } else {
            analog_indices.push(i);
        }
    }

    let analog_only = digital_indices.is_empty() && !analog_indices.is_empty();
    let mut digital_names: Vec<String> = Vec::new();
    let mut digital_thresholds: Vec<f64> = Vec::new();
    let mut digital_sources: Vec<usize> = Vec::new();

    if analog_only {
        // Synthesize midpoint-thresholded digital tracks so Auto-Detect and decoders work on scope CSVs.
        for &idx in &analog_indices {
            if digital_sources.len() >= MAX_CHANNELS {
                break;
            }
            let (mut mn, mut mx) = (f64::INFINITY, f64::NEG_INFINITY);
            for &v in &cols_f64[idx] {
                if v < mn {
                    mn = v;
                }
                if v > mx {
                    mx = v;
                }
            }
            let thr = if mn.is_finite() && mx.is_finite() { (mn + mx) * 0.5 } else { 0.0 };
            digital_names.push(sig_names[idx].clone());
            digital_thresholds.push(thr);
            digital_sources.push(idx);
        }
    } else {
        for &idx in &digital_indices {
            digital_names.push(sig_names[idx].clone());
            digital_thresholds.push(0.5);
            digital_sources.push(idx);
        }
    }

    let analog_names: Vec<String> = analog_indices.iter().map(|&idx| sig_names[idx].clone()).collect();

    // Determine samplerate and whether zero-order hold resampling is needed.
    let mut resample = false;
    let mut samplerate = header_rate.unwrap_or(1_000_000);
    let mut t0 = 0.0f64;
    let mut total_samples = row_count;

    if col0_is_time && times.len() == row_count && row_count >= 2 {
        let mut min_dt = f64::INFINITY;
        let mut max_dt = 0.0f64;
        let mut sum_dt = 0.0f64;
        let mut pos_count = 0usize;
        for w in times.windows(2) {
            let dt = w[1] - w[0];
            if dt > 0.0 && dt.is_finite() {
                if dt < min_dt {
                    min_dt = dt;
                }
                if dt > max_dt {
                    max_dt = dt;
                }
                sum_dt += dt;
                pos_count += 1;
            }
        }
        if pos_count > 0 && min_dt.is_finite() {
            let uniform = max_dt <= min_dt * 1.05;
            if uniform {
                if header_rate.is_none() {
                    let mean_dt = sum_dt / pos_count as f64;
                    samplerate = (1.0 / mean_dt).round().clamp(1.0, 10_000_000_000.0) as u64;
                }
            } else {
                resample = true;
                t0 = times[0];
                let span = (times[row_count - 1] - t0).max(min_dt);
                let mut rate_f = header_rate
                    .map(|r| r as f64)
                    .unwrap_or_else(|| (1.0 / min_dt).round().clamp(1.0, 10_000_000_000.0));
                if span * rate_f > (MAX_CSV_RESAMPLED - 1) as f64 {
                    rate_f = ((MAX_CSV_RESAMPLED - 1) as f64 / span).max(1.0);
                }
                samplerate = rate_f.round().clamp(1.0, 10_000_000_000.0) as u64;
                total_samples = ((span * samplerate as f64).round() as usize + 1).clamp(row_count.min(MAX_CSV_RESAMPLED), MAX_CSV_RESAMPLED);
            }
        }
    }

    let n_dig = digital_sources.len();
    let unitsize = unitsize_for_channels(n_dig);
    let cap = Capture::new(samplerate, n_dig);
    if !analog_names.is_empty() {
        cap.set_analog_channels(analog_names, "V");
    }

    let pack_word = |row: usize| -> u64 {
        let mut word = 0u64;
        for (bit, (&src_col, &thr)) in digital_sources.iter().zip(digital_thresholds.iter()).enumerate() {
            if cols_f64[src_col][row] > thr {
                word |= 1u64 << bit;
            }
        }
        word
    };

    const FLUSH_SAMPLES: usize = 65_536;
    if !resample {
        let mut dig_buf = Vec::with_capacity(row_count.min(FLUSH_SAMPLES) * unitsize);
        for r in 0..row_count {
            let word = pack_word(r);
            dig_buf.extend_from_slice(&word.to_le_bytes()[..unitsize]);
            if dig_buf.len() >= FLUSH_SAMPLES * unitsize {
                cap.append(&dig_buf);
                dig_buf.clear();
            }
        }
        if !dig_buf.is_empty() {
            cap.append(&dig_buf);
        }
        for (a_idx, &src_col) in analog_indices.iter().enumerate() {
            let vals: Vec<f32> = cols_f64[src_col].iter().map(|&v| v as f32).collect();
            cap.append_analog(a_idx, &vals);
        }
    } else {
        let rate_f = samplerate as f64;
        let mut dig_buf = Vec::with_capacity(total_samples.min(FLUSH_SAMPLES) * unitsize);
        let mut analog_bufs: Vec<Vec<f32>> = (0..analog_indices.len())
            .map(|_| Vec::with_capacity(total_samples.min(FLUSH_SAMPLES)))
            .collect();
        let mut cur_word = pack_word(0);
        let mut cur_analog: Vec<f32> = analog_indices.iter().map(|&c| cols_f64[c][0] as f32).collect();
        let mut cursor = 0usize;

        for r in 0..row_count {
            let target = ((times[r] - t0) * rate_f).round().max(0.0) as usize;
            let fill_end = target.min(total_samples - 1);
            while cursor < fill_end {
                dig_buf.extend_from_slice(&cur_word.to_le_bytes()[..unitsize]);
                for (a_idx, &val) in cur_analog.iter().enumerate() {
                    analog_bufs[a_idx].push(val);
                }
                cursor += 1;
                if dig_buf.len() >= FLUSH_SAMPLES * unitsize {
                    cap.append(&dig_buf);
                    dig_buf.clear();
                    for (a_idx, buf) in analog_bufs.iter_mut().enumerate() {
                        cap.append_analog(a_idx, buf);
                        buf.clear();
                    }
                }
            }
            cur_word = pack_word(r);
            for (a_idx, &src_col) in analog_indices.iter().enumerate() {
                cur_analog[a_idx] = cols_f64[src_col][r] as f32;
            }
        }
        while cursor < total_samples {
            dig_buf.extend_from_slice(&cur_word.to_le_bytes()[..unitsize]);
            for (a_idx, &val) in cur_analog.iter().enumerate() {
                analog_bufs[a_idx].push(val);
            }
            cursor += 1;
            if dig_buf.len() >= FLUSH_SAMPLES * unitsize {
                cap.append(&dig_buf);
                dig_buf.clear();
                for (a_idx, buf) in analog_bufs.iter_mut().enumerate() {
                    cap.append_analog(a_idx, buf);
                    buf.clear();
                }
            }
        }
        if !dig_buf.is_empty() {
            cap.append(&dig_buf);
            for (a_idx, buf) in analog_bufs.iter().enumerate() {
                cap.append_analog(a_idx, buf);
            }
        }
    }

    Ok((cap, digital_names))
}

pub fn save_sr(snap: &Snapshot, names: &[String], path: &Path) -> Result<(), String> {
    let default_session = EdgewiseSession::from_names(snap.meta.channels, names, snap.meta.trigger);
    save_sr_with_session(snap, names, Some(&default_session), path)
}

/// Save a sigrok v2 `.sr` ZIP archive, optionally embedding a sanitized, versioned
/// `edgewise.json` workspace session entry while keeping standard `version`,
/// `metadata`, and `logic-1-*` entries intact for PulseView and `sigrok-cli`.
pub fn save_sr_with_session(
    snap: &Snapshot,
    names: &[String],
    session: Option<&EdgewiseSession>,
    path: &Path,
) -> Result<(), String> {
    let e = |err: &dyn std::fmt::Display| format!("Saving {}: {err}", path.display());
    let file = std::fs::File::create(path).map_err(|x| e(&x))?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let ch = snap.meta.channels;

    let clean_session = session.map(|s| {
        let mut copy = s.clone();
        if copy.trigger_sample.is_none() {
            copy.trigger_sample = snap.meta.trigger;
        }
        copy.sanitize(ch, names, Some(snap.len));
        copy
    });

    let analog_meta = snap.analog.meta();
    let total_analog = analog_meta.len();
    let mut meta = format!(
        "[global]\nsigrok version=0.5.2\n\n[device 1]\ncapturefile=logic-1\ntotal probes={ch}\nsamplerate={}\ntotal analog={total_analog}\n",
        rate_string(snap.meta.samplerate)
    );
    for i in 0..ch {
        let name = clean_session
            .as_ref()
            .and_then(|s| s.channels.get(i))
            .map(|c| c.name.clone())
            .or_else(|| names.get(i).cloned())
            .unwrap_or_else(|| format!("D{i}"));
        meta += &format!("probe{}={}\n", i + 1, name);
    }
    for (i, a) in analog_meta.iter().enumerate() {
        meta += &format!("analog{}={}\n", i + 1, a.name);
    }
    meta += &format!("unitsize={}\n", snap.meta.unitsize);
    zip.start_file("version", opts).map_err(|x| e(&x))?;
    zip.write_all(b"2").map_err(|x| e(&x))?;
    zip.start_file("metadata", opts).map_err(|x| e(&x))?;
    zip.write_all(meta.as_bytes()).map_err(|x| e(&x))?;
    for (i, data) in snap.raw_chunks().enumerate() {
        zip.start_file(format!("logic-1-{}", i + 1), opts).map_err(|x| e(&x))?;
        zip.write_all(data).map_err(|x| e(&x))?;
    }
    let mut abuf = Vec::new();
    for ch_idx in 0..total_analog {
        for (ci, chunk) in snap.analog.raw_chunks(ch_idx).into_iter().enumerate() {
            abuf.clear();
            abuf.reserve(chunk.len() * 4);
            for &v in chunk {
                abuf.extend_from_slice(&v.to_le_bytes());
            }
            zip.start_file(format!("analog-1-{}-{}", ch_idx + 1, ci + 1), opts).map_err(|x| e(&x))?;
            zip.write_all(&abuf).map_err(|x| e(&x))?;
        }
    }
    if let Some(ref s) = clean_session {
        let json = serde_json::to_vec_pretty(s).map_err(|x| e(&x))?;
        zip.start_file(EDGEWISE_SESSION_ENTRY, opts).map_err(|x| e(&x))?;
        zip.write_all(&json).map_err(|x| e(&x))?;
    }
    zip.finish().map_err(|x| e(&x))?;
    Ok(())
}

/// Result of loading a sigrok `.sr` archive, including whether `samplerate`
/// was explicitly present in the archive metadata.
pub struct LoadedSr {
    pub capture: Capture,
    pub names: Vec<String>,
    pub session: Option<EdgewiseSession>,
    pub has_samplerate: bool,
}

pub fn load_sr(path: &Path) -> Result<(Capture, Vec<String>), String> {
    let (cap, names, _) = load_sr_with_session(path)?;
    Ok((cap, names))
}

/// Load a sigrok `.sr` archive along with its optional `edgewise.json` workspace
/// session metadata. Plain PulseView / `sigrok-cli` files without `edgewise.json`
/// return `None` for the session with zero errors.
pub fn load_sr_with_session(path: &Path) -> Result<(Capture, Vec<String>, Option<EdgewiseSession>), String> {
    let loaded = load_sr_with_rate_override(path, None)?;
    Ok((loaded.capture, loaded.names, loaded.session))
}

/// Load a sigrok `.sr` archive from disk with an optional sample rate override
/// (useful for `.sr` files whose metadata omits `samplerate`).
pub fn load_sr_with_rate_override(path: &Path, rate_override: Option<u64>) -> Result<LoadedSr, String> {
    let label = path.display().to_string();
    let file = std::fs::File::open(path).map_err(|x| format!("Opening {label}: {x}"))?;
    load_sr_from_reader_with_rate_override(file, &label, rate_override)
}

/// Load a sigrok `.sr` archive from raw bytes (used by the in-browser WebAssembly viewer).
pub fn load_sr_bytes(bytes: &[u8], label: &str) -> Result<(Capture, Vec<String>, Option<EdgewiseSession>), String> {
    let loaded = load_sr_bytes_with_rate(bytes, label, None)?;
    Ok((loaded.capture, loaded.names, loaded.session))
}

/// Load a sigrok `.sr` archive from raw bytes with an optional sample rate override
/// and metadata presence tracking.
pub fn load_sr_bytes_with_rate(
    bytes: &[u8],
    label: &str,
    rate_override: Option<u64>,
) -> Result<LoadedSr, String> {
    load_sr_from_reader_with_rate_override(std::io::Cursor::new(bytes), label, rate_override)
}

/// Load a sigrok `.sr` archive from any seekable reader along with optional `edgewise.json`.
pub fn load_sr_from_reader<R: Read + std::io::Seek>(
    reader: R,
    label: &str,
) -> Result<(Capture, Vec<String>, Option<EdgewiseSession>), String> {
    let loaded = load_sr_from_reader_with_rate_override(reader, label, None)?;
    Ok((loaded.capture, loaded.names, loaded.session))
}

/// Load a sigrok `.sr` archive from any seekable reader with an optional sample rate
/// override and metadata presence tracking.
pub fn load_sr_from_reader_with_rate_override<R: Read + std::io::Seek>(
    reader: R,
    label: &str,
    rate_override: Option<u64>,
) -> Result<LoadedSr, String> {
    let e = |err: &dyn std::fmt::Display| format!("Opening {label}: {err}");
    if let Some(r) = rate_override {
        if r == 0 {
            return Err(format!("Opening {label}: samplerate override must be > 0"));
        }
    }
    let mut zip = zip::ZipArchive::new(reader).map_err(|x| e(&x))?;

    match zip.by_name("version") {
        Ok(mut entry) => {
            let mut ver = String::new();
            entry.read_to_string(&mut ver).map_err(|x| e(&x))?;
            let trimmed = ver.trim();
            if trimmed != "1" && trimmed != "2" {
                return Err(format!("Opening {label}: unsupported sigrok session version '{trimmed}'"));
            }
        }
        Err(zip::result::ZipError::FileNotFound) => {}
        Err(err) => return Err(e(&err)),
    }

    let mut meta = String::new();
    zip.by_name("metadata").map_err(|x| e(&x))?.read_to_string(&mut meta).map_err(|x| e(&x))?;

    let mut device_sections: Vec<(String, BTreeMap<String, String>)> = Vec::new();
    let mut cur_idx: Option<usize> = None;
    for line in meta.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            if line.starts_with("[device ") {
                let idx = device_sections
                    .iter()
                    .position(|(name, _)| name == line)
                    .unwrap_or_else(|| {
                        device_sections.push((line.to_string(), BTreeMap::new()));
                        device_sections.len() - 1
                    });
                cur_idx = Some(idx);
            } else {
                cur_idx = None;
            }
        } else if let (Some(idx), Some((k, v))) = (cur_idx, line.split_once('=')) {
            device_sections[idx].1.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    let kv = device_sections
        .iter()
        .position(|(name, _)| name == "[device 1]")
        .map(|i| device_sections.swap_remove(i).1)
        .or_else(|| {
            if device_sections.is_empty() {
                None
            } else {
                Some(device_sections.remove(0).1)
            }
        })
        .unwrap_or_default();

    let probes: usize = kv.get("total probes").and_then(|v| v.parse().ok()).unwrap_or(8);
    let unitsize: usize = kv.get("unitsize").and_then(|v| v.parse().ok()).unwrap_or(1);
    if unitsize == 0 {
        return Err(format!("Opening {label}: invalid unitsize 0"));
    }
    let parsed_rate = kv.get("samplerate").and_then(|v| parse_rate(v));
    let has_samplerate = parsed_rate.is_some();
    let rate = rate_override.or(parsed_rate).unwrap_or(1_000_000);
    let base = kv.get("capturefile").cloned().unwrap_or_else(|| "logic-1".into());
    let channels = probes.min(unitsize.saturating_mul(8)).min(MAX_CHANNELS);
    let names: Vec<String> = (1..=channels)
        .map(|i| kv.get(&format!("probe{i}")).cloned().unwrap_or_else(|| format!("D{}", i - 1)))
        .collect();

    let mut parts: Vec<(u32, String)> = zip
        .file_names()
        .filter_map(|n| n.ok())
        .filter_map(|n| {
            if n.as_ref() == base {
                Some((0, n.into_owned()))
            } else {
                n.strip_prefix(&format!("{base}-"))?.parse().ok().map(|i| (i, n.into_owned()))
            }
        })
        .collect();
    parts.sort();

    let cap = Capture::new(rate, channels);
    let keep = unitsize_for_channels(channels);
    const STREAM_CHUNK_TARGET: usize = 4 * 1024 * 1024;
    let chunk_bytes = (STREAM_CHUNK_TARGET / unitsize).max(1) * unitsize;
    let mut read_buf = vec![0u8; chunk_bytes];
    let mut carry: Vec<u8> = Vec::with_capacity(unitsize);
    let mut repack_buf: Vec<u8> = Vec::new();
    let copy_n = unitsize.min(keep);
    let pad_n = keep.saturating_sub(unitsize);

    for (_, name) in parts {
        let mut entry = zip.by_name(&name).map_err(|x| e(&x))?;
        loop {
            let start = carry.len();
            if start > 0 {
                read_buf[..start].copy_from_slice(&carry);
                carry.clear();
            }
            let n = entry.read(&mut read_buf[start..]).map_err(|x| e(&x))?;
            if n == 0 {
                if start > 0 {
                    carry.extend_from_slice(&read_buf[..start]);
                }
                break;
            }
            let total = start + n;
            let aligned_len = (total / unitsize) * unitsize;
            if aligned_len > 0 {
                let aligned = &read_buf[..aligned_len];
                if unitsize == keep {
                    cap.append(aligned);
                } else {
                    // Repack each sample to `keep` bytes (truncating >64ch or zero-padding odd widths like 3/5/6/7 bytes).
                    let samples = aligned.len() / unitsize;
                    repack_buf.clear();
                    repack_buf.reserve(samples * keep);
                    for s in aligned.chunks_exact(unitsize) {
                        repack_buf.extend_from_slice(&s[..copy_n]);
                        repack_buf.resize(repack_buf.len() + pad_n, 0);
                    }
                    cap.append(&repack_buf);
                }
            }
            if aligned_len < total {
                carry.extend_from_slice(&read_buf[aligned_len..total]);
            }
        }
    }

    let total_analog: usize = kv
        .get("total analog")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
        .min(crate::analog::MAX_ANALOG_CHANNELS);
    if total_analog > 0 {
        let analog_names: Vec<String> = (1..=total_analog)
            .map(|i| kv.get(&format!("analog{i}")).cloned().unwrap_or_else(|| format!("A{}", i - 1)))
            .collect();
        cap.set_analog_channels(analog_names, "V");
        let file_names: Vec<String> = zip.file_names().filter_map(|n| n.ok().map(|s| s.into_owned())).collect();
        let mut abuf = Vec::new();
        let mut floats = Vec::new();
        for ch_idx in 0..total_analog {
            let prefix = format!("analog-1-{}-", ch_idx + 1);
            let mut aparts: Vec<(u32, String)> = file_names
                .iter()
                .filter_map(|n| n.strip_prefix(&prefix)?.parse().ok().map(|i| (i, n.clone())))
                .collect();
            aparts.sort();
            for (_, name) in aparts {
                abuf.clear();
                zip.by_name(&name).map_err(|x| e(&x))?.read_to_end(&mut abuf).map_err(|x| e(&x))?;
                floats.clear();
                floats.reserve(abuf.len() / 4);
                for bytes in abuf.chunks_exact(4) {
                    floats.push(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
                }
                cap.append_analog(ch_idx, &floats);
            }
        }
    }

    let session = match zip.by_name(EDGEWISE_SESSION_ENTRY) {
        Ok(entry) if entry.size() <= MAX_SESSION_JSON_BYTES => {
            let mut raw = String::new();
            let mut limited = entry.take(MAX_SESSION_JSON_BYTES + 1);
            if limited.read_to_string(&mut raw).is_ok() && (raw.len() as u64) <= MAX_SESSION_JSON_BYTES {
                EdgewiseSession::parse_json(&raw, channels, &names, cap.len())
            } else {
                None
            }
        }
        _ => None,
    };

    if let Some(ref s) = session {
        if let Some(trig) = s.trigger_sample {
            if trig < cap.len() {
                cap.set_trigger(Some(trig));
            }
        }
    }

    Ok(LoadedSr { capture: cap, names, session, has_samplerate })
}

/// Load a Value Change Dump (.vcd), FST (.fst), or GHW (.ghw) simulation file into a
/// Capture via `wellen` (up to 64 scalar digital channels).
pub fn load_vcd(path: &Path) -> Result<(Capture, Vec<String>), String> {
    let loaded = crate::sim::load_sim_file(path, None)?;
    Ok((loaded.capture, loaded.channel_names))
}

pub fn export_vcd(snap: &Snapshot, names: &[String], path: &Path) -> Result<(), String> {
    let e = |err: &dyn std::fmt::Display| format!("Exporting {}: {err}", path.display());
    let file = std::fs::File::create(path).map_err(|x| e(&x))?;
    let mut w = std::io::BufWriter::new(file);
    let ch = snap.meta.channels;
    let id = |i: usize| (b'!' + i as u8) as char;
    let mut hdr = String::from("$version Edgewise $end\n$timescale 1 ps $end\n$scope module logic $end\n");
    for i in 0..ch {
        let name = names.get(i).cloned().unwrap_or_else(|| format!("D{i}")).replace(' ', "_");
        hdr += &format!("$var wire 1 {} {} $end\n", id(i), name);
    }
    hdr += "$upscope $end\n$enddefinitions $end\n";
    w.write_all(hdr.as_bytes()).map_err(|x| e(&x))?;
    if snap.len == 0 {
        return Ok(());
    }
    let rate = snap.meta.samplerate.max(1) as u128;
    let all = all_channels_mask(ch);
    let emit = |w: &mut std::io::BufWriter<std::fs::File>, i: u64, prev: Option<u64>, v: u64| {
        let t = i as u128 * 1_000_000_000_000 / rate;
        let mut s = format!("#{t}\n");
        for c in 0..ch {
            if prev.map_or(true, |p| (p ^ v) >> c & 1 == 1) {
                s += &format!("{}{}\n", v >> c & 1, id(c));
            }
        }
        w.write_all(s.as_bytes())
    };
    let mut prev = snap.get(0);
    emit(&mut w, 0, None, prev).map_err(|x| e(&x))?;
    let mut pos = 0;
    while let Some(i) = snap.next_change(all, pos) {
        let v = snap.get(i);
        emit(&mut w, i, Some(prev), v).map_err(|x| e(&x))?;
        prev = v;
        pos = i;
    }
    let t = snap.len as u128 * 1_000_000_000_000 / rate;
    writeln!(w, "#{t}").map_err(|x| e(&x))?;
    Ok(())
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Export decoded annotations to CSV with timestamps relative to trigger.
pub fn export_annotations_csv(
    decoders: &[(String, Vec<String>, Vec<Vec<Annotation>>)],
    samplerate: u64,
    trigger: Option<u64>,
    path: &Path,
) -> Result<usize, String> {
    let e = |err: &dyn std::fmt::Display| format!("Exporting {}: {err}", path.display());
    let file = std::fs::File::create(path).map_err(|x| e(&x))?;
    let mut w = std::io::BufWriter::new(file);
    writeln!(w, "index,start_s,end_s,duration_s,decoder,row,class,value").map_err(|x| e(&x))?;

    let rate = samplerate.max(1) as f64;
    let origin = trigger.unwrap_or(0) as f64;
    let mut rows_out: Vec<(u64, u64, &str, &str, u8, &str)> = Vec::new();
    for (dec_name, row_names, rows) in decoders {
        for (ri, r) in rows.iter().enumerate() {
            let rname = row_names.get(ri).map(String::as_str).unwrap_or("Row");
            for a in r {
                rows_out.push((a.start, a.end, dec_name.as_str(), rname, a.class, a.text.as_str()));
            }
        }
    }
    rows_out.sort_by_key(|r| r.0);

    for (idx, (start, end, dec, rname, cls, text)) in rows_out.iter().enumerate() {
        let s_t = (*start as f64 - origin) / rate;
        let e_t = (*end as f64 - origin) / rate;
        let dur = end.saturating_sub(*start) as f64 / rate;
        writeln!(
            w,
            "{},{:.9},{:.9},{:.9},{},{},{},{}",
            idx + 1,
            s_t,
            e_t,
            dur,
            csv_escape(dec),
            csv_escape(rname),
            class::name(*cls),
            csv_escape(text)
        )
        .map_err(|x| e(&x))?;
    }
    Ok(rows_out.len())
}

/// Export decoded annotations to structured JSON.
pub fn export_annotations_json(
    decoders: &[(String, Vec<String>, Vec<Vec<Annotation>>)],
    samplerate: u64,
    trigger: Option<u64>,
    path: &Path,
) -> Result<usize, String> {
    let e = |err: &dyn std::fmt::Display| format!("Exporting {}: {err}", path.display());
    let rate = samplerate.max(1) as f64;
    let origin = trigger.unwrap_or(0) as f64;
    let mut items = Vec::new();
    for (dec_name, row_names, rows) in decoders {
        for (ri, r) in rows.iter().enumerate() {
            let rname = row_names.get(ri).map(String::as_str).unwrap_or("Row");
            for a in r {
                items.push(serde_json::json!({
                    "startSample": a.start,
                    "endSample": a.end,
                    "startSeconds": (a.start as f64 - origin) / rate,
                    "endSeconds": (a.end as f64 - origin) / rate,
                    "decoder": dec_name,
                    "row": rname,
                    "class": class::name(a.class),
                    "value": a.text,
                }));
            }
        }
    }
    items.sort_by_key(|v| v["startSample"].as_u64().unwrap_or(0));
    let count = items.len();
    let doc = serde_json::json!({
        "samplerate": samplerate,
        "triggerSample": trigger,
        "count": count,
        "annotations": items,
    });
    let file = std::fs::File::create(path).map_err(|x| e(&x))?;
    serde_json::to_writer_pretty(std::io::BufWriter::new(file), &doc).map_err(|x| e(&x))?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sr_roundtrip() {
        let cap = Capture::new(24_000_000, 8);
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i / 7) as u8).collect();
        cap.append(&data);
        let dir = std::env::temp_dir().join("edgewise-test.sr");
        let names: Vec<String> = (0..8).map(|i| format!("ch{i}")).collect();
        save_sr(&cap.snapshot(), &names, &dir).unwrap();
        let (back, n2) = load_sr(&dir).unwrap();
        let s = back.snapshot();
        assert_eq!(n2, names);
        assert_eq!(s.meta.samplerate, 24_000_000);
        assert_eq!(s.len, data.len() as u64);
        assert_eq!(s.get(2_999_999), data[2_999_999] as u64);
        assert_eq!(parse_rate("500 kHz"), Some(500_000));
        let _ = std::fs::remove_file(&dir);
    }

    #[test]
    fn sr_full_session_roundtrip_and_sigrok_zip_compat() {
        use crate::contracts::{EdgeKind, TargetSearch, TimingContractRule};
        use crate::pipeline::{MatchPolicy, PipelineSpec, PipelineStage, StageKind};
        use crate::session::{
            ContractScope, DelimiterPosition, SegmentRuleMode, SessionBookmark, SessionChannel,
            SessionDecoder, SessionMarkers, SessionPipelines, SessionSegmentRule,
            SessionTimingContracts, SESSION_SCHEMA_VERSION,
        };

        let cap = Capture::new(20_000_000, 4);
        let data: Vec<u8> = (0..2048u32).map(|i| (i & 0x0F) as u8).collect();
        cap.append(&data);
        cap.set_trigger(Some(512));

        let names = vec!["TX".into(), "SCL".into(), "SDA".into(), "CS#".into()];
        let session = EdgewiseSession {
            version: SESSION_SCHEMA_VERSION,
            channels: vec![
                SessionChannel { index: 0, name: "TX".into(), color: "#ff6b9a".into(), visible: true, trigger: Some("falling".into()) },
                SessionChannel { index: 1, name: "SCL".into(), color: "#22d3ee".into(), visible: true, trigger: None },
                SessionChannel { index: 2, name: "SDA".into(), color: "#51cf66".into(), visible: true, trigger: None },
                SessionChannel { index: 3, name: "CS#".into(), color: "#ffd43b".into(), visible: false, trigger: Some("low".into()) },
            ],
            channel_order: vec![1, 2, 0, 3],
            trigger_sample: Some(512),
            glitch_filter: 3,
            decoders: vec![
                SessionDecoder {
                    id: 10,
                    name: "I²C Bus".into(),
                    color: "#7c6cff".into(),
                    visible: true,
                    config: serde_json::json!({ "kind": "i2c", "scl": 1, "sda": 2, "format": "hex" }),
                },
                SessionDecoder {
                    id: 11,
                    name: "Debug UART".into(),
                    color: "#22d3ee".into(),
                    visible: false,
                    config: serde_json::json!({ "kind": "uart", "channel": 0, "baud": 115200, "format": "ascii" }),
                },
            ],
            markers: SessionMarkers { a: Some(100.0), b: Some(900.0) },
            bookmarks: vec![
                SessionBookmark { id: "bm-1".into(), sample: 256, label: "NACK burst".into(), color: "#a78bfa".into() },
            ],
            segment_rules: vec![
                SessionSegmentRule {
                    decoder_id: 10,
                    rule: SegmentRuleMode::IdleGap { gap_us: 250.0 },
                },
                SessionSegmentRule {
                    decoder_id: 11,
                    rule: SegmentRuleMode::Delimiter { bytes: vec![0x0D, 0x0A], position: DelimiterPosition::End },
                },
            ],
            timing_contracts: SessionTimingContracts {
                scope: ContractScope::Markers,
                rules: vec![TimingContractRule {
                    id: "rule-setup".into(),
                    name: "SDA setup".into(),
                    source_ch: 2,
                    source_edge: EdgeKind::Any,
                    target_ch: 1,
                    target_edge: EdgeKind::Rising,
                    search: TargetSearch::Next,
                    qualifier_ch: Some(3),
                    qualifier_high: false,
                    min_ns: Some(100.0),
                    max_ns: None,
                    timeout_ns: Some(5000.0),
                }],
            },
            pipeline_specs: SessionPipelines {
                active_spec_id: Some("pipe-1".into()),
                specs: vec![PipelineSpec {
                    id: "pipe-1".into(),
                    name: "UART -> I²C".into(),
                    match_policy: MatchPolicy::StrictFifo,
                    start_sample: None,
                    end_sample: None,
                    stages: vec![
                        PipelineStage {
                            id: "s0".into(),
                            label: "UART Cmd".into(),
                            kind: StageKind::Decoder {
                                decoder_id: 11,
                                row: Some(0),
                                class_filter: None,
                                text_contains: Some("READ".into()),
                                group_gap_us: Some(200.0),
                            },
                            min_delay_us: 0.0,
                            max_delay_us: 0.0,
                        },
                        PipelineStage {
                            id: "s1".into(),
                            label: "I²C Reply".into(),
                            kind: StageKind::Decoder {
                                decoder_id: 10,
                                row: Some(0),
                                class_filter: None,
                                text_contains: None,
                                group_gap_us: Some(200.0),
                            },
                            min_delay_us: 10.0,
                            max_delay_us: 5000.0,
                        },
                    ],
                }],
            },
        };

        let path = std::env::temp_dir().join("edgewise-session-roundtrip.sr");
        save_sr_with_session(&cap.snapshot(), &names, Some(&session), &path).unwrap();

        // Verify standard sigrok v2 ZIP structure for PulseView / sigrok-cli compatibility.
        {
            let file = std::fs::File::open(&path).unwrap();
            let mut zip = zip::ZipArchive::new(file).unwrap();
            let entry_names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
            assert_eq!(entry_names[0], "version");
            assert_eq!(entry_names[1], "metadata");
            assert!(entry_names.iter().any(|n| n == "logic-1-1"));
            assert!(entry_names.iter().any(|n| n == EDGEWISE_SESSION_ENTRY));

            let mut ver = String::new();
            zip.by_name("version").unwrap().read_to_string(&mut ver).unwrap();
            assert_eq!(ver, "2");

            let mut meta = String::new();
            zip.by_name("metadata").unwrap().read_to_string(&mut meta).unwrap();
            assert!(meta.contains("[global]\nsigrok version=0.5.2"));
            assert!(meta.contains("[device 1]\ncapturefile=logic-1\ntotal probes=4\nsamplerate=20 MHz\ntotal analog=0"));
            assert!(meta.contains("probe1=TX\nprobe2=SCL\nprobe3=SDA\nprobe4=CS#\nunitsize=1"));

            let mut raw_chunk = Vec::new();
            zip.by_name("logic-1-1").unwrap().read_to_end(&mut raw_chunk).unwrap();
            assert_eq!(raw_chunk, data);
        }

        // Verify roundtrip via load_sr_with_session.
        let (loaded_cap, loaded_names, loaded_session) = load_sr_with_session(&path).unwrap();
        let snap = loaded_cap.snapshot();
        assert_eq!(loaded_names, names);
        assert_eq!(snap.meta.samplerate, 20_000_000);
        assert_eq!(snap.meta.trigger, Some(512));
        assert_eq!(snap.len, 2048);

        let rs = loaded_session.expect("edgewise.json should be restored");
        assert_eq!(rs.version, SESSION_SCHEMA_VERSION);
        assert_eq!(rs.channel_order, vec![1, 2, 0, 3]);
        assert_eq!(rs.channels[3].visible, false);
        assert_eq!(rs.channels[0].color, "#ff6b9a");
        assert_eq!(rs.channels[0].trigger.as_deref(), Some("falling"));
        assert_eq!(rs.glitch_filter, 3);
        assert_eq!(rs.decoders.len(), 2);
        assert_eq!(rs.decoders[0].name, "I²C Bus");
        assert_eq!(rs.decoders[1].visible, false);
        assert_eq!(rs.markers.a, Some(100.0));
        assert_eq!(rs.markers.b, Some(900.0));
        assert_eq!(rs.bookmarks.len(), 1);
        assert_eq!(rs.bookmarks[0].label, "NACK burst");
        assert_eq!(rs.segment_rules.len(), 2);
        assert_eq!(rs.timing_contracts.scope, ContractScope::Markers);
        assert_eq!(rs.timing_contracts.rules.len(), 1);
        assert_eq!(rs.timing_contracts.rules[0].name, "SDA setup");
        assert_eq!(rs.pipeline_specs.active_spec_id.as_deref(), Some("pipe-1"));
        assert_eq!(rs.pipeline_specs.specs.len(), 1);
        assert_eq!(rs.pipeline_specs.specs[0].stages.len(), 2);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sr_plain_pulseview_without_edgewise_json_loads_cleanly() {
        let cap = Capture::new(1_000_000, 4);
        cap.append(&[0x01, 0x02, 0x04, 0x08]);
        let path = std::env::temp_dir().join("edgewise-plain-sigrok.sr");
        let names = vec!["D0".into(), "D1".into(), "D2".into(), "D3".into()];
        save_sr_with_session(&cap.snapshot(), &names, None, &path).unwrap();

        {
            let file = std::fs::File::open(&path).unwrap();
            let mut zip = zip::ZipArchive::new(file).unwrap();
            assert!(zip.by_name(EDGEWISE_SESSION_ENTRY).is_err());
        }

        let (loaded, loaded_names, session) = load_sr_with_session(&path).unwrap();
        assert_eq!(loaded_names, names);
        assert_eq!(loaded.len(), 4);
        assert!(session.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sr_corrupt_or_future_edgewise_json_falls_back_cleanly() {
        let cap = Capture::new(1_000_000, 2);
        cap.append(&[0x01, 0x02, 0x03]);
        let path = std::env::temp_dir().join("edgewise-future-session.sr");
        {
            let file = std::fs::File::create(&path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("version", opts).unwrap();
            zip.write_all(b"2").unwrap();
            zip.start_file("metadata", opts).unwrap();
            zip.write_all(b"[global]\nsigrok version=0.5.2\n\n[device 1]\ncapturefile=logic-1\ntotal probes=2\nsamplerate=1 MHz\ntotal analog=0\nprobe1=A\nprobe2=B\nunitsize=1\n").unwrap();
            zip.start_file("logic-1-1", opts).unwrap();
            zip.write_all(&[0x01, 0x02, 0x03]).unwrap();
            zip.start_file(EDGEWISE_SESSION_ENTRY, opts).unwrap();
            zip.write_all(br#"{"version": 999, "channels": []}"#).unwrap();
            zip.finish().unwrap();
        }
        let (loaded, names, session) = load_sr_with_session(&path).unwrap();
        assert_eq!(names, vec!["A", "B"]);
        assert_eq!(loaded.len(), 3);
        assert!(session.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sr_never_writes_secrets_or_local_paths_into_edgewise_json() {
        use crate::session::{SessionBookmark, SessionChannel, SessionDecoder, SESSION_SCHEMA_VERSION};

        let cap = Capture::new(1_000_000, 2);
        cap.append(&[0x01, 0x00, 0x01, 0x00]);
        let path = std::env::temp_dir().join("edgewise-no-secrets.sr");
        let names = vec!["/Users/matt/secret.sr".into(), "D1".into()];
        let session = EdgewiseSession {
            version: SESSION_SCHEMA_VERSION,
            channels: vec![
                SessionChannel { index: 0, name: "/Users/matt/secret.sr".into(), color: "#ff6b9a".into(), visible: true, trigger: None },
                SessionChannel { index: 1, name: "sk-proj-secretapikey1234567890".into(), color: "#ff9f43".into(), visible: true, trigger: None },
            ],
            decoders: vec![SessionDecoder {
                id: 1,
                name: "UART".into(),
                color: "#7c6cff".into(),
                visible: true,
                config: serde_json::json!({
                    "kind": "uart",
                    "channel": 0,
                    "baud": 115200,
                    "apiKey": "AIzaSySecretKeyValue1234567890123",
                    "filePath": "C:\\Users\\matt\\key.pem"
                }),
            }],
            bookmarks: vec![SessionBookmark {
                id: "bm-1".into(),
                sample: 2,
                label: "ghp_1234567890abcdefghijklmnop".into(),
                color: "#a78bfa".into(),
            }],
            ..EdgewiseSession::default()
        };
        save_sr_with_session(&cap.snapshot(), &names, Some(&session), &path).unwrap();

        let file = std::fs::File::open(&path).unwrap();
        let mut zip = zip::ZipArchive::new(file).unwrap();
        let mut raw_json = String::new();
        zip.by_name(EDGEWISE_SESSION_ENTRY).unwrap().read_to_string(&mut raw_json).unwrap();
        let mut raw_meta = String::new();
        zip.by_name("metadata").unwrap().read_to_string(&mut raw_meta).unwrap();

        for forbidden in ["/Users/matt", "sk-proj-", "AIzaSy", "C:\\\\Users", "apiKey", "filePath", "ghp_"] {
            assert!(!raw_json.contains(forbidden), "edgewise.json leaked {forbidden}: {raw_json}");
            assert!(!raw_meta.contains(forbidden), "metadata leaked {forbidden}: {raw_meta}");
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sr_roundtrip_24_32_64_channels_and_packed_unitsizes() {
        for (channels, want_unit) in [(24usize, 4usize), (32usize, 4usize), (64usize, 8usize)] {
            let cap = Capture::new(50_000_000, channels);
            let n = 50_000usize;
            let mut raw = Vec::with_capacity(n * want_unit);
            let mut expected = Vec::with_capacity(n);
            for i in 0..n {
                let mut w = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                if channels < 64 {
                    w &= (1u64 << channels) - 1;
                }
                expected.push(w);
                raw.extend_from_slice(&w.to_le_bytes()[..want_unit]);
            }
            cap.append(&raw);
            let path = std::env::temp_dir().join(format!("edgewise-test-{channels}ch.sr"));
            let names: Vec<String> = (0..channels).map(|i| format!("BUS_{i}")).collect();
            save_sr(&cap.snapshot(), &names, &path).unwrap();

            let (back, back_names) = load_sr(&path).unwrap();
            let s = back.snapshot();
            assert_eq!(back_names, names);
            assert_eq!(s.meta.channels, channels);
            assert_eq!(s.meta.unitsize, want_unit);
            assert_eq!(s.meta.samplerate, 50_000_000);
            assert_eq!(s.len as usize, n);
            for idx in [0, 1, 777, n / 2, n - 1] {
                assert_eq!(s.get(idx as u64), expected[idx], "ch={channels} idx={idx}");
            }
            let _ = std::fs::remove_file(&path);
        }

        // External 24-channel .sr packed with unitsize=3 (like PulseView / sigrok-cli).
        let path24 = std::env::temp_dir().join("edgewise-test-24ch-u3.sr");
        {
            let file = std::fs::File::create(&path24).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            let mut meta = String::from(
                "[global]\nsigrok version=0.5.2\n\n[device 1]\ncapturefile=logic-1\ntotal probes=24\nsamplerate=10 MHz\nunitsize=3\n",
            );
            for i in 1..=24 {
                meta += &format!("probe{i}=P{i}\n");
            }
            zip.start_file("version", opts).unwrap();
            zip.write_all(b"2").unwrap();
            zip.start_file("metadata", opts).unwrap();
            zip.write_all(meta.as_bytes()).unwrap();
            zip.start_file("logic-1-1", opts).unwrap();
            // 3 samples: 0x010203, 0xA0B0C0, 0xFFFFFF
            zip.write_all(&[0x03, 0x02, 0x01, 0xC0, 0xB0, 0xA0, 0xFF, 0xFF, 0xFF]).unwrap();
            zip.finish().unwrap();
        }
        let (cap24, names24) = load_sr(&path24).unwrap();
        let s24 = cap24.snapshot();
        assert_eq!(s24.meta.channels, 24);
        assert_eq!(s24.meta.unitsize, 4);
        assert_eq!(names24.len(), 24);
        assert_eq!(names24[23], "P24");
        assert_eq!(s24.len, 3);
        assert_eq!(s24.get(0), 0x010203);
        assert_eq!(s24.get(1), 0xA0B0C0);
        assert_eq!(s24.get(2), 0xFFFFFF);
        let _ = std::fs::remove_file(&path24);

        // External 48-channel .sr packed with unitsize=6 -> stored as unitsize=8 with zero high bytes.
        let path48 = std::env::temp_dir().join("edgewise-test-48ch-u6.sr");
        {
            let file = std::fs::File::create(&path48).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            let meta = "[global]\nsigrok version=0.5.2\n\n[device 1]\ncapturefile=logic-1\ntotal probes=48\nsamplerate=1 MHz\nunitsize=6\n";
            zip.start_file("version", opts).unwrap();
            zip.write_all(b"2").unwrap();
            zip.start_file("metadata", opts).unwrap();
            zip.write_all(meta.as_bytes()).unwrap();
            zip.start_file("logic-1-1", opts).unwrap();
            zip.write_all(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]).unwrap();
            zip.finish().unwrap();
        }
        let (cap48, _) = load_sr(&path48).unwrap();
        let s48 = cap48.snapshot();
        assert_eq!(s48.meta.channels, 48);
        assert_eq!(s48.meta.unitsize, 8);
        assert_eq!(s48.get(0), 0x0000_6655_4433_2211);
        assert_eq!(s48.get(1), 0x0000_FFEE_DDCC_BBAA);
        let _ = std::fs::remove_file(&path48);
    }

    #[test]
    fn vcd_roundtrip_64_channels() {
        let cap = Capture::new(1_000_000, 64);
        let mut raw = vec![0u8; 40 * 8];
        let pattern1 = (1u64 << 0) | (1u64 << 23) | (1u64 << 31) | (1u64 << 32) | (1u64 << 63);
        let pattern2 = (1u64 << 15) | (1u64 << 48) | (1u64 << 62);
        for i in 5..15 {
            raw[i * 8..(i + 1) * 8].copy_from_slice(&pattern1.to_le_bytes());
        }
        for i in 20..30 {
            raw[i * 8..(i + 1) * 8].copy_from_slice(&pattern2.to_le_bytes());
        }
        cap.append(&raw);
        let path = std::env::temp_dir().join("edgewise-test-64ch.vcd");
        let names: Vec<String> = (0..64).map(|i| format!("SIG{i}")).collect();
        export_vcd(&cap.snapshot(), &names, &path).unwrap();
        let (back, back_names) = load_vcd(&path).unwrap();
        let s = back.snapshot();
        assert_eq!(back_names, names);
        assert_eq!(s.meta.channels, 64);
        assert_eq!(s.meta.unitsize, 8);
        let at_us = |us: f64| -> u64 { (us * 1e-6 * s.meta.samplerate as f64).round() as u64 };
        assert_eq!(s.get(0), 0);
        assert_eq!(s.get(at_us(5.0)), pattern1);
        assert_eq!(s.get(at_us(20.0)), pattern2);
        assert_eq!(s.get(at_us(30.0)), 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn vcd_roundtrip() {
        let cap = Capture::new(1_000_000, 4);
        let mut data = vec![0u8; 50];
        data[5..15].fill(0b0101);
        data[25..40].fill(0b1010);
        cap.append(&data);
        let path = std::env::temp_dir().join("edgewise-test.vcd");
        let names = vec!["TX".into(), "RX".into(), "SCL".into(), "SDA".into()];
        export_vcd(&cap.snapshot(), &names, &path).unwrap();
        let (back, n2) = load_vcd(&path).unwrap();
        let s = back.snapshot();
        assert_eq!(n2, names);
        assert_eq!(s.meta.channels, 4);
        let at_us = |us: f64| -> u64 { (us * 1e-6 * s.meta.samplerate as f64).round() as u64 };
        assert_eq!(s.get(0), 0);
        assert_eq!(s.get(at_us(5.0)), 0b0101);
        assert_eq!(s.get(at_us(25.0)), 0b1010);
        assert_eq!(s.get(at_us(40.0)), 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sr_roundtrip_preserves_analog_channels() {
        let cap = Capture::new(1_000_000, 2);
        cap.append(&[0x01, 0x02, 0x03, 0x00, 0x01, 0x02]);
        cap.set_analog_channels(vec!["VBUS".into(), "RC_OUT".into()], "V");
        let a0 = vec![0.0f32, 1.25, 2.5, 3.3, 3.25, 1.65];
        let a1 = vec![-1.5f32, -0.5, 0.0, 0.5, 1.5, 0.25];
        cap.append_analog(0, &a0);
        cap.append_analog(1, &a1);

        let path = std::env::temp_dir().join("edgewise-analog-roundtrip.sr");
        save_sr(&cap.snapshot(), &["D0".into(), "D1".into()], &path).unwrap();

        let (back, _) = load_sr(&path).unwrap();
        let snap = back.snapshot();
        let meta = snap.analog.meta();
        assert_eq!(meta.len(), 2);
        assert_eq!(meta[0].name, "VBUS");
        assert_eq!(meta[1].name, "RC_OUT");
        assert_eq!(meta[0].samples, 6);
        assert_eq!(snap.analog.samples(0, 0, 6), a0);
        assert_eq!(snap.analog.samples(1, 0, 6), a1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn csv_and_json_export() {
        let decs = vec![(
            "UART".into(),
            vec!["Data".into()],
            vec![vec![Annotation { start: 100, end: 200, row: 0, class: class::DATA, text: "'A'".into() }]],
        )];
        let csv_path = std::env::temp_dir().join("edgewise-test.csv");
        let json_path = std::env::temp_dir().join("edgewise-test.json");
        assert_eq!(export_annotations_csv(&decs, 1_000_000, None, &csv_path).unwrap(), 1);
        assert_eq!(export_annotations_json(&decs, 1_000_000, None, &json_path).unwrap(), 1);
        let csv = std::fs::read_to_string(&csv_path).unwrap();
        assert!(csv.contains("UART,Data,data,'A'"), "{csv}");
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
        assert_eq!(json["count"], 1);
        assert_eq!(json["annotations"][0]["value"], "'A'");
        let _ = std::fs::remove_file(&csv_path);
        let _ = std::fs::remove_file(&json_path);
    }

    #[test]
    fn sr_roundtrip_with_origin() {
        // A capture that starts part-way into its first chunk, as after a trigger.
        let origin = 700_000;
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i / 7) as u8).collect();
        let mut chunks = Vec::new();
        crate::capture::append_chunks(&mut chunks, 1, &data);
        let cap = Capture::new(24_000_000, 8);
        cap.adopt(chunks, origin);
        let dir = std::env::temp_dir().join("edgewise-test-origin.sr");
        let names: Vec<String> = (0..8).map(|i| format!("ch{i}")).collect();
        save_sr(&cap.snapshot(), &names, &dir).unwrap();
        let (back, _) = load_sr(&dir).unwrap();
        let s = back.snapshot();
        assert_eq!(s.len as usize, data.len() - origin);
        assert_eq!(s.samples(0, s.len), data[origin..].iter().map(|&v| v as u64).collect::<Vec<_>>());
    }

    #[test]
    fn csv_import_saleae_transition_based() {
        let csv = b"Time [s],Channel 0,Channel 1\n\
0.000000000,0,1\n\
0.000001000,1,1\n\
0.000003000,0,0\n\
0.000006000,1,0\n";
        let (cap, names) = load_csv_bytes(csv, "digital.csv").unwrap();
        let s = cap.snapshot();
        assert_eq!(names, vec!["Channel 0", "Channel 1"]);
        assert_eq!(s.meta.channels, 2);
        assert_eq!(s.meta.samplerate, 1_000_000);
        assert_eq!(s.len, 7);
        assert_eq!(s.get(0), 0b10);
        assert_eq!(s.get(1), 0b11);
        assert_eq!(s.get(2), 0b11);
        assert_eq!(s.get(3), 0b00);
        assert_eq!(s.get(5), 0b00);
        assert_eq!(s.get(6), 0b01);
    }

    #[test]
    fn csv_import_sigrok_no_time_column() {
        let csv = b"; Samplerate: 20 MHz\n\
TX,SCL,SDA\n\
1,1,1\n\
0,1,0\n\
0,0,0\n\
1,1,1\n";
        let (cap, names) = load_csv_bytes(csv, "sigrok.csv").unwrap();
        let s = cap.snapshot();
        assert_eq!(names, vec!["TX", "SCL", "SDA"]);
        assert_eq!(s.meta.samplerate, 20_000_000);
        assert_eq!(s.len, 4);
        assert_eq!(s.get(0), 0b111);
        assert_eq!(s.get(1), 0b010);
        assert_eq!(s.get(2), 0b000);
        assert_eq!(s.get(3), 0b111);
    }

    #[test]
    fn csv_import_dsview_uniform_time() {
        let csv = b"; Sample rate: 10 MS/s\n\
Time(s),CLK,DATA\n\
0.0,0,1\n\
0.0000001,1,1\n\
0.0000002,0,0\n\
0.0000003,1,0\n";
        let (cap, names) = load_csv_bytes(csv, "dsview.csv").unwrap();
        let s = cap.snapshot();
        assert_eq!(names, vec!["CLK", "DATA"]);
        assert_eq!(s.meta.samplerate, 10_000_000);
        assert_eq!(s.len, 4);
        assert_eq!(s.get(0), 0b10);
        assert_eq!(s.get(1), 0b11);
        assert_eq!(s.get(2), 0b00);
        assert_eq!(s.get(3), 0b01);
    }

    #[test]
    fn csv_import_oscilloscope_analog_only() {
        let csv = b"Time (us),CH1\n\
0,0.0\n\
1,0.1\n\
2,3.2\n\
3,3.3\n";
        let (cap, names) = load_csv_bytes(csv, "scope.csv").unwrap();
        let s = cap.snapshot();
        assert_eq!(names, vec!["CH1"]);
        assert_eq!(s.meta.samplerate, 1_000_000);
        assert_eq!(s.len, 4);
        assert_eq!(s.get(0), 0);
        assert_eq!(s.get(1), 0);
        assert_eq!(s.get(2), 1);
        assert_eq!(s.get(3), 1);
        let ameta = s.analog.meta();
        assert_eq!(ameta.len(), 1);
        assert_eq!(ameta[0].name, "CH1");
        assert_eq!(s.analog.samples(0, 0, 4), vec![0.0, 0.1, 3.2, 3.3]);
    }

    #[test]
    fn csv_import_rejects_empty_and_malformed() {
        assert!(load_csv_bytes(b"", "empty.csv").is_err());
        assert!(load_csv_bytes(b"; only comments\n\n", "comments.csv").is_err());
        assert!(load_csv_bytes(b"Time [s]\n0\n1\n", "nocols.csv").is_err());
        assert!(load_csv_bytes(&[0xff, 0xfe, 0x00], "binary.csv").is_err());
    }

    #[test]
    fn sr_missing_samplerate_tracks_presence_and_supports_override() {
        let path = std::env::temp_dir().join("edgewise-sr-no-rate.sr");
        {
            let file = std::fs::File::create(&path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("version", opts).unwrap();
            zip.write_all(b"1").unwrap();
            zip.start_file("metadata", opts).unwrap();
            zip.write_all(b"[global]\nsigrok version = 0.2.0\n[device 1]\ncapturefile = logic-1\ntotal probes = 2\nunitsize = 1\nprobe1 = SCK\nprobe2 = SD\n").unwrap();
            zip.start_file("logic-1", opts).unwrap();
            zip.write_all(&[0x00, 0x01, 0x02, 0x03]).unwrap();
            zip.finish().unwrap();
        }

        let loaded = load_sr_with_rate_override(&path, None).unwrap();
        assert!(!loaded.has_samplerate);
        assert_eq!(loaded.capture.snapshot().meta.samplerate, 1_000_000);
        assert_eq!(loaded.names, vec!["SCK", "SD"]);

        let overridden = load_sr_with_rate_override(&path, Some(16_000_000)).unwrap();
        assert!(!overridden.has_samplerate);
        assert_eq!(overridden.capture.snapshot().meta.samplerate, 16_000_000);
        assert_eq!(overridden.capture.snapshot().len, 4);

        assert!(load_sr_with_rate_override(&path, Some(0)).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sr_clamps_channels_to_unitsize_bits() {
        let path = std::env::temp_dir().join("edgewise-sr-clamp-unitsize.sr");
        {
            let file = std::fs::File::create(&path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("version", opts).unwrap();
            zip.write_all(b"1").unwrap();
            zip.start_file("metadata", opts).unwrap();
            zip.write_all(
                b"[global]\nsigrok version = 0.2.0\n[device 1]\ndriver = ols\ncapturefile = logic-1\nunitsize = 1\ntotal probes = 32\nsamplerate = 50 MHz\nprobe1 = USB_DM\nprobe2 = USB_DP\nprobe3 = SPI_NCS\nprobe4 = SPI_SCK\nprobe5 = SPI_MOSI\nprobe6 = SPI_MISO\n",
            ).unwrap();
            zip.start_file("logic-1", opts).unwrap();
            zip.write_all(&[0x05, 0x1A, 0x3F]).unwrap();
            zip.finish().unwrap();
        }

        let loaded = load_sr_with_rate_override(&path, None).unwrap();
        assert!(loaded.has_samplerate);
        let snap = loaded.capture.snapshot();
        assert_eq!(snap.meta.channels, 8);
        assert_eq!(snap.meta.unitsize, 1);
        assert_eq!(snap.meta.samplerate, 50_000_000);
        assert_eq!(
            loaded.names,
            vec!["USB_DM", "USB_DP", "SPI_NCS", "SPI_SCK", "SPI_MOSI", "SPI_MISO", "D6", "D7"]
        );
        assert_eq!(snap.len, 3);
        assert_eq!(snap.get(0), 0x05);
        assert_eq!(snap.get(1), 0x1A);
        assert_eq!(snap.get(2), 0x3F);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sr_v2_streams_across_unaligned_chunk_boundaries_and_device_fallback() {
        let mut buf = Vec::new();
        {
            let cursor = std::io::Cursor::new(&mut buf);
            let mut zip = zip::ZipWriter::new(cursor);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("version", opts).unwrap();
            zip.write_all(b"2").unwrap();
            zip.start_file("metadata", opts).unwrap();
            // No [device 1] — must fall back to [device 2].
            zip.write_all(
                b"[global]\nsigrok version=0.5.2\n[device 2]\ncapturefile=logic-1\ntotal probes=32\nsamplerate=4 MHz\nunitsize=4\nprobe1=A\n",
            ).unwrap();
            // 3 samples of 4 bytes split across unaligned zip chunks: 5 + 2 + 5 = 12 bytes.
            zip.start_file("logic-1-1", opts).unwrap();
            zip.write_all(&[0x11, 0x22, 0x33, 0x44, 0xAA]).unwrap();
            zip.start_file("logic-1-2", opts).unwrap();
            zip.write_all(&[0xBB, 0xCC]).unwrap();
            zip.start_file("logic-1-3", opts).unwrap();
            zip.write_all(&[0xDD, 0x01, 0x02, 0x03, 0x04]).unwrap();
            zip.finish().unwrap();
        }

        let loaded = load_sr_from_reader_with_rate_override(std::io::Cursor::new(&buf), "split.sr", None).unwrap();
        assert!(loaded.has_samplerate);
        let snap = loaded.capture.snapshot();
        assert_eq!(snap.meta.samplerate, 4_000_000);
        assert_eq!(snap.meta.channels, 32);
        assert_eq!(snap.meta.unitsize, 4);
        assert_eq!(loaded.names[0], "A");
        assert_eq!(snap.len, 3);
        assert_eq!(snap.get(0), 0x4433_2211);
        assert_eq!(snap.get(1), 0xDDCC_BBAA);
        assert_eq!(snap.get(2), 0x0403_0201);

        // Unsupported version must fail cleanly.
        let mut bad = Vec::new();
        {
            let cursor = std::io::Cursor::new(&mut bad);
            let mut zip = zip::ZipWriter::new(cursor);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("version", opts).unwrap();
            zip.write_all(b"99").unwrap();
            zip.start_file("metadata", opts).unwrap();
            zip.write_all(b"[device 1]\ncapturefile=logic-1\ntotal probes=8\nunitsize=1\n").unwrap();
            zip.finish().unwrap();
        }
        let err = load_sr_bytes(&bad, "bad-ver.sr").err().expect("expected error for version 99");
        assert!(err.contains("unsupported sigrok session version '99'"), "{err}");
    }

    #[test]
    fn sr_streaming_handles_multi_buffer_repacked_unitsize() {
        // Exceed 4 MiB streaming buffer with unitsize=3 (repacked to 4 bytes).
        let n_samples = 1_500_000usize; // 4.5 MB raw
        let mut raw = Vec::with_capacity(n_samples * 3);
        for i in 0..n_samples {
            let v = (i as u32).wrapping_mul(0x0101_0103) & 0x00FF_FFFF;
            raw.extend_from_slice(&v.to_le_bytes()[..3]);
        }
        let mut buf = Vec::new();
        {
            let cursor = std::io::Cursor::new(&mut buf);
            let mut zip = zip::ZipWriter::new(cursor);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("version", opts).unwrap();
            zip.write_all(b"1").unwrap();
            zip.start_file("metadata", opts).unwrap();
            zip.write_all(b"[device 1]\ncapturefile=logic-1\ntotal probes=24\nsamplerate=1 MHz\nunitsize=3\n").unwrap();
            zip.start_file("logic-1", opts).unwrap();
            zip.write_all(&raw).unwrap();
            zip.finish().unwrap();
        }
        let loaded = load_sr_from_reader_with_rate_override(std::io::Cursor::new(&buf), "big3.sr", None).unwrap();
        let snap = loaded.capture.snapshot();
        assert_eq!(snap.meta.channels, 24);
        assert_eq!(snap.meta.unitsize, 4);
        assert_eq!(snap.len as usize, n_samples);
        for idx in [0usize, 1, 1_398_100, 1_398_101, 1_398_102, n_samples - 1] {
            let want = ((idx as u32).wrapping_mul(0x0101_0103) & 0x00FF_FFFF) as u64;
            assert_eq!(snap.get(idx as u64), want, "mismatch at sample {idx}");
        }
    }
}
