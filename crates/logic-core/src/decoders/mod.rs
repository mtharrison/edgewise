//! Native protocol decoders. Each walks edges via the capture's summary tree
//! and emits annotations grouped into rows.

pub(crate) mod can;
pub(crate) mod i2c;
pub(crate) mod i2s;
pub(crate) mod onewire;
pub(crate) mod parallel;
pub(crate) mod pwm;
pub(crate) mod spi;
pub(crate) mod uart;
pub(crate) mod ws2812;

use crate::capture::Snapshot;
use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;

pub use can::CanConfig;
pub use i2c::I2cConfig;
pub use i2s::{I2sConfig, I2sVariant};
pub use onewire::OneWireConfig;
pub use parallel::{ClkEdge, ParallelConfig};
pub use pwm::PwmConfig;
pub use spi::SpiConfig;
pub use uart::{Parity, UartConfig};
pub use ws2812::{Ws2812Config, Ws2812Order};

/// Annotation classes; the UI maps these to colours.
pub mod class {
    pub const DATA: u8 = 0;
    pub const ADDRESS: u8 = 1;
    pub const CONTROL: u8 = 2;
    pub const ACK: u8 = 3;
    pub const WARN: u8 = 4;
    pub const ERROR: u8 = 5;
    /// Several annotations merged because they are too narrow to draw.
    pub const DENSE: u8 = 255;

    pub fn name(c: u8) -> &'static str {
        match c {
            DATA => "data",
            ADDRESS => "address",
            CONTROL => "control",
            ACK => "ack",
            WARN => "warning",
            ERROR => "error",
            DENSE => "dense",
            _ => "other",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Annotation {
    pub start: u64,
    pub end: u64,
    pub row: u8,
    pub class: u8,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedAnnotation {
    pub index: usize,
    pub start: u64,
    pub end: u64,
    pub row: u8,
    pub class: u8,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilteredPage {
    pub total: usize,
    pub total_all: usize,
    pub items: Vec<IndexedAnnotation>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalLine {
    pub start: u64,
    pub end: u64,
    pub text: String,
    pub hex: String,
    pub count: usize,
    pub has_error: bool,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Hex,
    Dec,
    Bin,
    Ascii,
}

pub fn fmt_value(v: u32, bits: u8, f: Format) -> String {
    match f {
        Format::Hex => format!("0x{:0w$X}", v, w = (bits as usize).div_ceil(4)),
        Format::Dec => v.to_string(),
        Format::Bin => format!("{:0w$b}", v, w = bits as usize),
        Format::Ascii => match v {
            0x20..=0x7e => format!("'{}'", v as u8 as char),
            0x0a => "\\n".into(),
            0x0d => "\\r".into(),
            0x09 => "\\t".into(),
            _ => format!("0x{:02X}", v),
        },
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum DecoderConfig {
    Uart(UartConfig),
    I2c(I2cConfig),
    Spi(SpiConfig),
    Can(CanConfig),
    OneWire(OneWireConfig),
    I2s(I2sConfig),
    Parallel(ParallelConfig),
    Ws2812(Ws2812Config),
    Pwm(PwmConfig),
}

impl DecoderConfig {
    pub fn kind_name(&self) -> &'static str {
        match self {
            DecoderConfig::Uart(_) => "UART",
            DecoderConfig::I2c(_) => "I²C",
            DecoderConfig::Spi(_) => "SPI",
            DecoderConfig::Can(_) => "CAN",
            DecoderConfig::OneWire(_) => "1-Wire",
            DecoderConfig::I2s(_) => "I²S",
            DecoderConfig::Parallel(_) => "Parallel",
            DecoderConfig::Ws2812(_) => "WS2812",
            DecoderConfig::Pwm(_) => "PWM",
        }
    }

    pub fn rows(&self) -> Vec<&'static str> {
        match self {
            DecoderConfig::Uart(_) => vec!["Data", "Errors"],
            DecoderConfig::I2c(_) => vec!["Data", "Events"],
            DecoderConfig::Spi(_) => vec!["MOSI", "MISO"],
            DecoderConfig::Can(_) => vec!["Frames", "Fields", "Errors"],
            DecoderConfig::OneWire(_) => vec!["Data", "Events"],
            DecoderConfig::I2s(_) => vec!["Left", "Right"],
            DecoderConfig::Parallel(_) => vec!["Data"],
            DecoderConfig::Ws2812(_) => vec!["Pixels", "Events"],
            DecoderConfig::Pwm(_) => vec!["Cycles"],
        }
    }

    /// Decode the snapshot. Returns annotations per row, each sorted by start.
    pub fn decode(&self, snap: &Snapshot, cancel: &AtomicBool) -> Vec<Vec<Annotation>> {
        let mut rows = vec![Vec::new(); self.rows().len()];
        if snap.len < 2 {
            return rows;
        }
        let mut out = |a: Annotation| rows[a.row as usize].push(a);
        match self {
            DecoderConfig::Uart(c) => uart::decode(c, snap, cancel, &mut out),
            DecoderConfig::I2c(c) => i2c::decode(c, snap, cancel, &mut out),
            DecoderConfig::Spi(c) => spi::decode(c, snap, cancel, &mut out),
            DecoderConfig::Can(c) => can::decode(c, snap, cancel, &mut out),
            DecoderConfig::OneWire(c) => onewire::decode(c, snap, cancel, &mut out),
            DecoderConfig::I2s(c) => i2s::decode(c, snap, cancel, &mut out),
            DecoderConfig::Parallel(c) => parallel::decode(c, snap, cancel, &mut out),
            DecoderConfig::Ws2812(c) => ws2812::decode(c, snap, cancel, &mut out),
            DecoderConfig::Pwm(c) => pwm::decode(c, snap, cancel, &mut out),
        }
        for r in &mut rows {
            r.sort_by_key(|a| a.start);
        }
        rows
    }
}

#[inline]
pub(crate) fn bit(snap: &Snapshot, ch: u8, i: u64) -> bool {
    snap.get(i) >> ch & 1 == 1
}

/// Annotations visible in [start, end), merging ones narrower than `min_w`
/// samples into DENSE blocks so the renderer never draws millions of boxes.
pub fn query(row: &[Annotation], start: u64, end: u64, min_w: f64, limit: usize) -> Vec<Annotation> {
    let first = row.partition_point(|a| a.end < start);
    let mut out: Vec<Annotation> = Vec::new();
    for a in &row[first..] {
        if a.start > end || out.len() >= limit {
            break;
        }
        let narrow = ((a.end - a.start) as f64) < min_w;
        if narrow {
            if let Some(last) = out.last_mut() {
                if last.class == class::DENSE && (a.start as f64 - last.end as f64) < min_w {
                    last.end = a.end;
                    continue;
                }
            }
            out.push(Annotation { start: a.start, end: a.end, row: a.row, class: class::DENSE, text: String::new() });
        } else {
            out.push(a.clone());
        }
    }
    out
}

/// Filter annotations by case-insensitive substring and optional class filter
/// ("all", "errors", "data", "address", "control"), returning one page with
/// original row indices preserved.
pub fn search_page(row: &[Annotation], offset: usize, limit: usize, needle: &str, class_filter: &str) -> FilteredPage {
    let q = needle.trim().to_ascii_lowercase();
    let matches_class = |c: u8| -> bool {
        match class_filter {
            "" | "all" => true,
            "errors" => c == class::ERROR || c == class::WARN,
            "data" => c == class::DATA,
            "address" => c == class::ADDRESS,
            "control" => c == class::CONTROL || c == class::ACK,
            _ => true,
        }
    };
    if q.is_empty() && (class_filter.is_empty() || class_filter == "all") {
        let end = (offset + limit).min(row.len());
        let items = row[offset.min(end)..end]
            .iter()
            .enumerate()
            .map(|(i, a)| IndexedAnnotation {
                index: offset + i,
                start: a.start,
                end: a.end,
                row: a.row,
                class: a.class,
                text: a.text.clone(),
            })
            .collect();
        return FilteredPage { total: row.len(), total_all: row.len(), items };
    }
    let mut total = 0usize;
    let mut items = Vec::with_capacity(limit.min(128));
    for (idx, a) in row.iter().enumerate() {
        if !matches_class(a.class) {
            continue;
        }
        if !q.is_empty() && !a.text.to_ascii_lowercase().contains(&q) {
            continue;
        }
        if total >= offset && items.len() < limit {
            items.push(IndexedAnnotation {
                index: idx,
                start: a.start,
                end: a.end,
                row: a.row,
                class: a.class,
                text: a.text.clone(),
            });
        }
        total += 1;
    }
    FilteredPage { total, total_all: row.len(), items }
}

fn parse_byte_token(text: &str) -> Option<u8> {
    if text == "\\n" {
        return Some(b'\n');
    }
    if text == "\\r" {
        return Some(b'\r');
    }
    if text == "\\t" {
        return Some(b'\t');
    }
    let bytes = text.as_bytes();
    if bytes.len() == 3 && bytes[0] == b'\'' && bytes[2] == b'\'' {
        return Some(bytes[1]);
    }
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        if hex.len() <= 2 {
            return u8::from_str_radix(hex, 16).ok();
        }
    }
    if bytes.len() == 8 && bytes.iter().all(|&b| b == b'0' || b == b'1') {
        return u8::from_str_radix(text, 2).ok();
    }
    if let Ok(v) = text.parse::<u16>() {
        if v <= 255 {
            return Some(v as u8);
        }
    }
    None
}

/// Group byte/packet annotations into timestamped terminal lines, breaking on
/// newlines (`\n`), idle gaps, or max line length.
pub fn terminal_lines(row: &[Annotation], samplerate: u64, max_lines: usize) -> Vec<TerminalLine> {
    if row.is_empty() || max_lines == 0 {
        return vec![];
    }
    let gap_min = (samplerate as f64 * 0.002).max(16.0) as u64; // >= 2 ms
    let mut out = Vec::new();
    let mut cur_start = 0u64;
    let mut cur_end = 0u64;
    let mut cur_text = String::new();
    let mut cur_hex = String::new();
    let mut cur_count = 0usize;
    let mut cur_err = false;
    let mut last_dur = 0u64;

    let flush = |out: &mut Vec<TerminalLine>,
                 start: u64,
                 end: u64,
                 text: &mut String,
                 hex: &mut String,
                 count: &mut usize,
                 has_err: &mut bool| {
        if *count == 0 {
            return;
        }
        out.push(TerminalLine {
            start,
            end,
            text: std::mem::take(text),
            hex: std::mem::take(hex),
            count: *count,
            has_error: *has_err,
        });
        *count = 0;
        *has_err = false;
    };

    for a in row {
        if out.len() >= max_lines {
            break;
        }
        let gap_thresh = (last_dur.saturating_mul(12)).max(gap_min);
        if cur_count > 0 && (a.start.saturating_sub(cur_end) > gap_thresh || cur_count >= 120) {
            flush(&mut out, cur_start, cur_end, &mut cur_text, &mut cur_hex, &mut cur_count, &mut cur_err);
            if out.len() >= max_lines {
                break;
            }
        }
        if cur_count == 0 {
            cur_start = a.start;
        }
        cur_end = a.end;
        cur_count += 1;
        last_dur = a.end.saturating_sub(a.start).max(1);
        if a.class == class::ERROR || a.class == class::WARN {
            cur_err = true;
        }

        if let Some(b) = parse_byte_token(&a.text) {
            if !cur_hex.is_empty() {
                cur_hex.push(' ');
            }
            cur_hex.push_str(&format!("{b:02X}"));
            match b {
                b'\n' => {
                    flush(&mut out, cur_start, cur_end, &mut cur_text, &mut cur_hex, &mut cur_count, &mut cur_err);
                }
                b'\r' => {} // omit raw CR from printable line (kept in hex)
                b'\t' => cur_text.push_str("    "),
                0x20..=0x7E => cur_text.push(b as char),
                _ => cur_text.push_str(&format!("\\x{b:02X}")),
            }
        } else {
            if !cur_text.is_empty() {
                cur_text.push(' ');
            }
            cur_text.push_str(&a.text);
            if !cur_hex.is_empty() {
                cur_hex.push(' ');
            }
            cur_hex.push_str(&a.text);
        }
    }
    if out.len() < max_lines {
        flush(&mut out, cur_start, cur_end, &mut cur_text, &mut cur_hex, &mut cur_count, &mut cur_err);
    }
    out
}

#[cfg(test)]
pub(crate) mod testutil {
    use crate::capture::{Capture, Snapshot};

    /// Builds a capture from per-sample closures.
    pub struct Builder {
        pub samples: Vec<u8>,
    }

    impl Builder {
        pub fn new(idle: u8) -> Builder {
            Builder { samples: vec![idle; 100] }
        }
        pub fn cur(&self) -> u8 {
            *self.samples.last().unwrap()
        }
        pub fn hold(&mut self, n: usize) {
            let v = self.cur();
            self.samples.extend(std::iter::repeat(v).take(n));
        }
        pub fn set(&mut self, ch: u8, level: bool) {
            let mut v = self.cur();
            if level {
                v |= 1 << ch
            } else {
                v &= !(1 << ch)
            }
            self.samples.push(v);
        }
        pub fn snap(&self, rate: u64) -> Snapshot {
            let c = Capture::new(rate, 8);
            c.append(&self.samples);
            c.snapshot()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_and_terminal_lines_work() {
        let anns = vec![
            Annotation { start: 100, end: 200, row: 0, class: class::DATA, text: "'H'".into() },
            Annotation { start: 200, end: 300, row: 0, class: class::DATA, text: "'i'".into() },
            Annotation { start: 300, end: 400, row: 0, class: class::DATA, text: "\\r".into() },
            Annotation { start: 400, end: 500, row: 0, class: class::DATA, text: "\\n".into() },
            Annotation { start: 600, end: 700, row: 0, class: class::WARN, text: "0xFF".into() },
        ];
        let p = search_page(&anns, 0, 10, "ff", "all");
        assert_eq!((p.total, p.total_all, p.items[0].index), (1, 5, 4));
        let errs = search_page(&anns, 0, 10, "", "errors");
        assert_eq!(errs.total, 1);
        let lines = terminal_lines(&anns, 1_000_000, 10);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Hi");
        assert_eq!(lines[0].hex, "48 69 0D 0A");
        assert_eq!(lines[1].text, "\\xFF");
        assert!(lines[1].has_error);
    }
}
