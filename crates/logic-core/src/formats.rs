//! sigrok session files (.sr), VCD import/export, and decoded protocol CSV/JSON export.

use crate::capture::{Capture, Snapshot};
use crate::decoders::{class, Annotation};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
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
    let s = s.trim().trim_end_matches("Hz").trim_end_matches("hz").trim();
    let (num, mult) = match s.chars().last()? {
        'k' | 'K' => (&s[..s.len() - 1], 1e3),
        'M' | 'm' => (&s[..s.len() - 1], 1e6),
        'G' | 'g' => (&s[..s.len() - 1], 1e9),
        _ => (s, 1.0),
    };
    Some((num.trim().parse::<f64>().ok()? * mult).round() as u64)
}

pub fn save_sr(snap: &Snapshot, names: &[String], path: &Path) -> Result<(), String> {
    let e = |err: &dyn std::fmt::Display| format!("Saving {}: {err}", path.display());
    let file = std::fs::File::create(path).map_err(|x| e(&x))?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let ch = snap.meta.channels;
    let mut meta = format!(
        "[global]\nsigrok version=0.5.2\n\n[device 1]\ncapturefile=logic-1\ntotal probes={ch}\nsamplerate={}\ntotal analog=0\n",
        rate_string(snap.meta.samplerate)
    );
    for i in 0..ch {
        let name = names.get(i).cloned().unwrap_or_else(|| format!("D{i}"));
        meta += &format!("probe{}={}\n", i + 1, name);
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
    zip.finish().map_err(|x| e(&x))?;
    Ok(())
}

pub fn load_sr(path: &Path) -> Result<(Capture, Vec<String>), String> {
    let e = |err: &dyn std::fmt::Display| format!("Opening {}: {err}", path.display());
    let file = std::fs::File::open(path).map_err(|x| e(&x))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|x| e(&x))?;
    let mut meta = String::new();
    zip.by_name("metadata").map_err(|x| e(&x))?.read_to_string(&mut meta).map_err(|x| e(&x))?;

    let mut kv = BTreeMap::new();
    let mut section = String::new();
    for line in meta.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line.to_string();
        } else if let Some((k, v)) = line.split_once('=') {
            if section == "[device 1]" {
                kv.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    let probes: usize = kv.get("total probes").and_then(|v| v.parse().ok()).unwrap_or(8);
    let unitsize: usize = kv.get("unitsize").and_then(|v| v.parse().ok()).unwrap_or(1);
    let rate = kv.get("samplerate").and_then(|v| parse_rate(v)).unwrap_or(1_000_000);
    let base = kv.get("capturefile").cloned().unwrap_or_else(|| "logic-1".into());
    let channels = probes.min(16);
    let names = (1..=channels).map(|i| kv.get(&format!("probe{i}")).cloned().unwrap_or_else(|| format!("D{}", i - 1))).collect();

    let mut parts: Vec<(u32, String)> = zip
        .file_names()
        .filter_map(|n| {
            if n == base {
                Some((0, n.to_string()))
            } else {
                n.strip_prefix(&format!("{base}-"))?.parse().ok().map(|i| (i, n.to_string()))
            }
        })
        .collect();
    parts.sort();

    let cap = Capture::new(rate, channels);
    let keep = if channels > 8 { 2 } else { 1 };
    let mut buf = Vec::new();
    for (_, name) in parts {
        buf.clear();
        zip.by_name(&name).map_err(|x| e(&x))?.read_to_end(&mut buf).map_err(|x| e(&x))?;
        if unitsize == keep {
            cap.append(&buf);
        } else {
            // Keep only the channels we store (first 8 or 16).
            let v: Vec<u8> = buf.chunks_exact(unitsize).flat_map(|s| s[..keep.min(unitsize)].to_vec()).collect();
            cap.append(&v);
        }
    }
    Ok((cap, names))
}

fn parse_vcd_timescale_ps(tokens: &[String]) -> Option<f64> {
    let joined = tokens.join(" ");
    let s = joined.trim();
    // Accept e.g. "1 ps", "10ns", "100 us", "1ms", "1 s", "1 fs".
    let idx = s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len());
    let num: f64 = s[..idx].trim().parse().ok()?;
    let unit = s[idx..].trim().to_ascii_lowercase();
    let mult = match unit.as_str() {
        "fs" => 1e-3,
        "ps" => 1.0,
        "ns" => 1e3,
        "us" | "µs" => 1e6,
        "ms" => 1e9,
        "s" => 1e12,
        _ => return None,
    };
    Some(num * mult)
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// Load a Value Change Dump (.vcd) file into a Capture (up to 16 digital channels).
pub fn load_vcd(path: &Path) -> Result<(Capture, Vec<String>), String> {
    let e = |err: &dyn std::fmt::Display| format!("Opening {}: {err}", path.display());
    let file = std::fs::File::open(path).map_err(|x| e(&x))?;
    let reader = BufReader::new(file);

    let mut timescale_ps = 1_000.0f64; // default 1 ns
    let mut id_to_channels: HashMap<String, Vec<usize>> = HashMap::new();
    let mut names: Vec<String> = Vec::new();
    let mut in_defs = true;
    let mut cur_cmd: Option<String> = None;
    let mut cmd_buf: Vec<String> = Vec::new();

    // Events: (timestamp_in_vcd_ticks, new_word_value)
    let mut events: Vec<(u128, u16)> = Vec::new();
    let mut cur_time = 0u128;
    let mut cur_val = 0u16;
    let mut saw_time = false;
    let mut in_dumpvars = false;

    for line_res in reader.lines() {
        let line = line_res.map_err(|x| e(&x))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if in_defs {
            for tok in trimmed.split_whitespace() {
                if cur_cmd.is_none() {
                    if tok.starts_with('$') {
                        if tok == "$enddefinitions" {
                            cur_cmd = Some(tok.to_string());
                        } else {
                            cur_cmd = Some(tok.to_string());
                            cmd_buf.clear();
                        }
                    }
                    continue;
                }
                if tok == "$end" {
                    let cmd = cur_cmd.take().unwrap();
                    match cmd.as_str() {
                        "$timescale" => {
                            if let Some(ps) = parse_vcd_timescale_ps(&cmd_buf) {
                                timescale_ps = ps;
                            }
                        }
                        "$var" => {
                            // $var <type> <size> <id> <name> [bitselect] $end
                            if cmd_buf.len() >= 4 && names.len() < 16 {
                                let size: usize = cmd_buf[1].parse().unwrap_or(1);
                                let id = cmd_buf[2].clone();
                                let var_name = cmd_buf[3].clone();
                                if size == 1 {
                                    let ch = names.len();
                                    names.push(var_name);
                                    id_to_channels.entry(id).or_default().push(ch);
                                } else {
                                    // Expand multi-bit vector MSB..LSB up to 16 total channels.
                                    let entry = id_to_channels.entry(id).or_default();
                                    for bit in (0..size).rev() {
                                        if names.len() >= 16 {
                                            break;
                                        }
                                        let ch = names.len();
                                        names.push(format!("{var_name}[{bit}]"));
                                        entry.push(ch);
                                    }
                                }
                            }
                        }
                        "$enddefinitions" => {
                            in_defs = false;
                            break;
                        }
                        _ => {}
                    }
                    cmd_buf.clear();
                } else {
                    cmd_buf.push(tok.to_string());
                }
            }
            continue;
        }

        // Value change section.
        if trimmed.starts_with("$dumpvars") || trimmed.starts_with("$dumpon") {
            in_dumpvars = true;
            continue;
        }
        if trimmed.starts_with("$end") {
            if in_dumpvars {
                in_dumpvars = false;
                if events.last().map_or(true, |&(t, _)| t != cur_time) {
                    events.push((cur_time, cur_val));
                } else if let Some(last) = events.last_mut() {
                    last.1 = cur_val;
                }
            }
            continue;
        }
        if trimmed.starts_with('$') {
            continue;
        }
        if let Some(ts) = trimmed.strip_prefix('#') {
            if let Ok(t) = ts.trim().parse::<u128>() {
                if saw_time {
                    if events.last().map_or(true, |&(pt, _)| pt != cur_time) {
                        events.push((cur_time, cur_val));
                    } else if let Some(last) = events.last_mut() {
                        last.1 = cur_val;
                    }
                }
                cur_time = t;
                saw_time = true;
            }
            continue;
        }
        // Scalar value change: <0|1|x|z><id>
        let first = trimmed.as_bytes()[0];
        if matches!(first, b'0' | b'1' | b'x' | b'X' | b'z' | b'Z') && !trimmed.contains(' ') {
            let id = &trimmed[1..];
            if let Some(chs) = id_to_channels.get(id) {
                let hi = first == b'1';
                for &ch in chs {
                    if hi {
                        cur_val |= 1u16 << ch;
                    } else {
                        cur_val &= !(1u16 << ch);
                    }
                }
            }
            continue;
        }
        // Vector value change: b<bits> <id>
        if matches!(first, b'b' | b'B') {
            let mut parts = trimmed[1..].split_whitespace();
            if let (Some(bits), Some(id)) = (parts.next(), parts.next()) {
                if let Some(chs) = id_to_channels.get(id) {
                    let bchars: Vec<u8> = bits.bytes().collect();
                    // VCD vectors are MSB-first, left-extended with '0' if shorter.
                    let n = chs.len();
                    for (i, &ch) in chs.iter().enumerate() {
                        let bit_from_lsb = n - 1 - i;
                        let hi = if bit_from_lsb < bchars.len() {
                            bchars[bchars.len() - 1 - bit_from_lsb] == b'1'
                        } else {
                            false
                        };
                        if hi {
                            cur_val |= 1u16 << ch;
                        } else {
                            cur_val &= !(1u16 << ch);
                        }
                    }
                }
            }
        }
    }
    if saw_time {
        if events.last().map_or(true, |&(pt, _)| pt != cur_time) {
            events.push((cur_time, cur_val));
        } else if let Some(last) = events.last_mut() {
            last.1 = cur_val;
        }
    }

    if names.is_empty() {
        return Err(format!("Opening {}: no $var definitions found in VCD", path.display()));
    }
    if events.is_empty() {
        return Err(format!("Opening {}: no samples found in VCD", path.display()));
    }

    let t0 = events[0].0;
    let t_end = events.last().unwrap().0;
    let span_ticks = t_end.saturating_sub(t0).max(1);

    // Derive the coarsest lossless tick step (GCD of non-zero timestamp deltas),
    // capped so total samples stay within 25,000,000 samples.
    let mut step = 0u128;
    for w in events.windows(2) {
        let d = w[1].0.saturating_sub(w[0].0);
        if d > 0 {
            step = if step == 0 { d } else { gcd_u128(step, d) };
        }
    }
    if step == 0 {
        step = 1;
    }
    const MAX_VCD_SAMPLES: u128 = 25_000_000;
    if span_ticks / step > MAX_VCD_SAMPLES {
        step = (span_ticks + MAX_VCD_SAMPLES - 1) / MAX_VCD_SAMPLES;
    }

    let sample_ps = step as f64 * timescale_ps;
    let samplerate = (1e12 / sample_ps).round().clamp(1.0, 1_000_000_000.0) as u64;
    let channels = names.len();
    let cap = Capture::new(samplerate, channels);
    let unit = if channels > 8 { 2 } else { 1 };

    // Stream samples in chunks so memory stays lean.
    let mut buf = Vec::with_capacity(65_536 * unit);
    let mut cur_s = 0u64;
    let mut val = events[0].1;
    let total_samples = ((span_ticks / step) as u64).max(1);

    let push_run = |cap: &Capture, buf: &mut Vec<u8>, count: u64, v: u16, unit: usize| {
        let mut rem = count;
        while rem > 0 {
            let chunk = rem.min(65_536) as usize;
            buf.clear();
            if unit == 1 {
                buf.resize(chunk, v as u8);
            } else {
                let bytes = v.to_le_bytes();
                for _ in 0..chunk {
                    buf.extend_from_slice(&bytes);
                }
            }
            cap.append(buf);
            rem -= chunk as u64;
        }
    };

    for &(t, next_v) in &events[1..] {
        let target = ((t.saturating_sub(t0)) / step) as u64;
        if target > cur_s {
            push_run(&cap, &mut buf, target - cur_s, val, unit);
            cur_s = target;
        }
        val = next_v;
    }
    if cur_s < total_samples {
        push_run(&cap, &mut buf, total_samples - cur_s, val, unit);
    }

    Ok((cap, names))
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
    let all = if ch >= 16 { u16::MAX } else { (1u16 << ch) - 1 };
    let emit = |w: &mut std::io::BufWriter<std::fs::File>, i: u64, prev: Option<u16>, v: u16| {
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
        assert_eq!(s.get(2_999_999), data[2_999_999] as u16);
        assert_eq!(parse_rate("500 kHz"), Some(500_000));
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
        // Sample rate may be exact 1 MHz or GCD-derived (200 kHz since all transitions are multiples of 5 us).
        let scale = 1_000_000 / s.meta.samplerate;
        assert_eq!(s.get(0), 0);
        assert_eq!(s.get(5 / scale), 0b0101);
        assert_eq!(s.get(25 / scale), 0b1010);
        assert_eq!(s.get(40 / scale), 0);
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
}
