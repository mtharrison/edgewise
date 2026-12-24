//! Local, deterministic protocol burst & packet segmentation.
//!
//! Splits decoded annotations into browsable packet segments (`Segment N of M`)
//! using per-decoder rules:
//! - **Auto**: protocol-aware framing (I²C `S ... Sr ... P` transactions, SPI
//!   transfers, UART lines/bursts, CAN frames, 1-Wire reset sequences, WS2812
//!   LED frames, and idle-grouped bursts for Parallel/I²S/PWM).
//! - **Idle gap**: universal silence-threshold splitting (`gap_us`).
//! - **Delimiter**: universal single- or multi-byte sequence splitting, treating
//!   the delimiter as either the end or start boundary of each segment.

use crate::decoders::{class, parse_byte_token_with_dec, Annotation, DecoderConfig, Format};
use crate::session::{DelimiterPosition, SegmentRuleMode};
use serde::Serialize;

pub const MAX_SEGMENTS: usize = 50_000;
pub const MAX_SEGMENT_BYTES: usize = 4096;
pub const MAX_DETAIL_FIELDS: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PacketField {
    pub row: u8,
    pub row_label: String,
    pub start: u64,
    pub end: u64,
    pub class: u8,
    pub text: String,
    pub byte: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodedSegment {
    /// 1-based index within the decoder's full segment list (`Segment N of M`).
    pub index: usize,
    pub decoder_id: u32,
    pub protocol: String,
    pub start: u64,
    pub end: u64,
    pub duration_s: f64,
    /// Idle gap from the previous segment's end to this segment's start (`None` for segment 1).
    pub gap_before_s: Option<f64>,
    pub byte_count: usize,
    pub item_count: usize,
    pub has_error: bool,
    pub summary: String,
    pub bytes: Vec<u8>,
    pub bytes_truncated: bool,
    pub hex_preview: String,
    pub ascii_preview: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentPage {
    /// Count of segments matching the active query.
    pub total: usize,
    /// Total segment count across the decoder before search filtering.
    pub total_all: usize,
    pub items: Vec<DecodedSegment>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentDetail {
    pub segment: DecodedSegment,
    pub fields: Vec<PacketField>,
    pub fields_truncated: bool,
}

/// Formats bytes into compact uppercase hex with run-length collapsing for long repeated runs.
fn format_hex_preview(bytes: &[u8], max_tokens: usize) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let mut tokens: Vec<String> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let mut run = 1;
        while i + run < bytes.len() && bytes[i + run] == b {
            run += 1;
        }
        if run >= 6 {
            tokens.push(format!("{b:02X}×{run}"));
        } else {
            for _ in 0..run {
                tokens.push(format!("{b:02X}"));
            }
        }
        i += run;
    }
    if tokens.len() <= max_tokens {
        tokens.join(" ")
    } else {
        let head = max_tokens.saturating_sub(5).max(4);
        let tail = 3.min(tokens.len().saturating_sub(head));
        let mut s = tokens[..head].join(" ");
        s.push_str(&format!(" … ({}B) … ", bytes.len()));
        s.push_str(&tokens[tokens.len() - tail..].join(" "));
        s
    }
}

/// Extracts printable ASCII text preview when the payload contains meaningful ASCII characters.
fn extract_ascii_preview(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let mut printable = 0usize;
    let inspected = bytes.len().min(160);
    for &b in bytes.iter().take(inspected) {
        match b {
            0x20..=0x7E => {
                out.push(b as char);
                printable += 1;
            }
            b'\t' => out.push(' '),
            b'\n' | b'\r' => {
                if !out.ends_with(' ') && !out.is_empty() {
                    out.push(' ');
                }
            }
            _ => {
                if !out.ends_with('·') && !out.is_empty() {
                    out.push('·');
                }
            }
        }
    }
    let trimmed = out.trim().trim_matches('·').trim();
    if printable >= 2 && (printable * 3 >= inspected || printable >= 4) {
        trimmed.to_string()
    } else {
        String::new()
    }
}

fn decimal_mode(config: &DecoderConfig) -> bool {
    matches!(config.value_format(), Some(Format::Dec))
}

fn parse_i2c_address(text: &str, dec_mode: bool) -> Option<(&'static str, u8)> {
    let (dir, rest) = if let Some(r) = text.strip_prefix("Write ") {
        ("Write", r)
    } else if let Some(r) = text.strip_prefix("Read ") {
        ("Read", r)
    } else {
        return None;
    };
    let addr = parse_byte_token_with_dec(rest.trim(), dec_mode)?;
    Some((dir, addr))
}

struct RawSegment {
    start: u64,
    end: u64,
    item_count: usize,
    has_error: bool,
    summary: String,
    bytes: Vec<u8>,
    hex_override: Option<String>,
    ascii_override: Option<String>,
}

fn finalize_segments(
    decoder_id: u32,
    protocol: &str,
    samplerate: u64,
    raw: Vec<RawSegment>,
) -> Vec<DecodedSegment> {
    let rate = samplerate.max(1) as f64;
    let mut out = Vec::with_capacity(raw.len());
    let mut prev_end: Option<u64> = None;

    for (i, seg) in raw.into_iter().enumerate() {
        let start = seg.start;
        let end = seg.end.max(start.saturating_add(1));
        let duration_s = end.saturating_sub(start) as f64 / rate;
        let gap_before_s = prev_end.map(|pe| start.saturating_sub(pe) as f64 / rate);
        prev_end = Some(end);

        let byte_count = seg.bytes.len();
        let hex_preview = seg
            .hex_override
            .unwrap_or_else(|| format_hex_preview(&seg.bytes, 32));
        let ascii_preview = seg
            .ascii_override
            .unwrap_or_else(|| extract_ascii_preview(&seg.bytes));
        let bytes_truncated = byte_count > MAX_SEGMENT_BYTES;
        let bytes = if bytes_truncated {
            seg.bytes[..MAX_SEGMENT_BYTES].to_vec()
        } else {
            seg.bytes
        };

        out.push(DecodedSegment {
            index: i + 1,
            decoder_id,
            protocol: protocol.to_string(),
            start,
            end,
            duration_s,
            gap_before_s,
            byte_count,
            item_count: seg.item_count,
            has_error: seg.has_error,
            summary: seg.summary,
            bytes,
            bytes_truncated,
            hex_preview,
            ascii_preview,
        });
    }
    out
}

/// Returns true if any secondary row contains a warning/error overlapping `[start, end]`.
fn has_error_in_span(rows: &[Vec<Annotation>], start: u64, end: u64) -> bool {
    for row in rows {
        let first = row.partition_point(|a| a.end < start);
        for a in &row[first..] {
            if a.start > end {
                break;
            }
            if a.class == class::ERROR || a.class == class::WARN {
                return true;
            }
        }
    }
    false
}

/// Segment a decoder's annotations according to the configured rule.
pub fn segment_decoder(
    decoder_id: u32,
    config: &DecoderConfig,
    rows: &[Vec<Annotation>],
    samplerate: u64,
    rule: &SegmentRuleMode,
) -> Vec<DecodedSegment> {
    if rows.is_empty() {
        return vec![];
    }
    let protocol = config.kind_name();
    let dec_mode = decimal_mode(config);

    let raw = match rule {
        SegmentRuleMode::Auto => segment_auto(config, rows, samplerate, dec_mode),
        SegmentRuleMode::IdleGap { gap_us } => {
            segment_by_idle_gap(config, rows, samplerate, *gap_us, dec_mode)
        }
        SegmentRuleMode::Delimiter { bytes, position } => {
            if bytes.is_empty() {
                segment_auto(config, rows, samplerate, dec_mode)
            } else {
                segment_by_delimiter(config, rows, bytes, *position, dec_mode)
            }
        }
    };

    finalize_segments(decoder_id, protocol, samplerate, raw)
}

/// Page and filter a decoder's segments while preserving 1-based segment indices.
pub fn segment_page(
    segments: &[DecodedSegment],
    offset: usize,
    limit: usize,
    query: &str,
) -> SegmentPage {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        let end = offset.saturating_add(limit).min(segments.len());
        let start = offset.min(end);
        return SegmentPage {
            total: segments.len(),
            total_all: segments.len(),
            items: segments[start..end].to_vec(),
        };
    }

    let mut total = 0usize;
    let mut items = Vec::with_capacity(limit.min(128));
    for seg in segments {
        let index_tag = format!("#{}", seg.index);
        let matched = index_tag.contains(&q)
            || seg.summary.to_ascii_lowercase().contains(&q)
            || seg.hex_preview.to_ascii_lowercase().contains(&q)
            || seg.ascii_preview.to_ascii_lowercase().contains(&q)
            || (q == "error" && seg.has_error);
        if !matched {
            continue;
        }
        if total >= offset && items.len() < limit {
            items.push(seg.clone());
        }
        total += 1;
    }

    SegmentPage {
        total,
        total_all: segments.len(),
        items,
    }
}

/// Build the Wireshark-style field breakdown for a single 1-based segment index.
pub fn segment_detail(
    segments: &[DecodedSegment],
    segment_index: usize,
    config: &DecoderConfig,
    rows: &[Vec<Annotation>],
) -> Option<SegmentDetail> {
    if segment_index == 0 || segment_index > segments.len() {
        return None;
    }
    let seg = segments[segment_index - 1].clone();
    let row_labels = config.rows();
    let dec_mode = decimal_mode(config);

    // Collect all annotations from every decoder row overlapping [seg.start, seg.end].
    let mut collected: Vec<PacketField> = Vec::new();
    for (row_idx, row) in rows.iter().enumerate() {
        let row_label = row_labels
            .get(row_idx)
            .copied()
            .unwrap_or("Row")
            .to_string();
        let first = row.partition_point(|a| a.end < seg.start);
        for a in &row[first..] {
            if a.start > seg.end {
                break;
            }
            let byte = if a.class == class::ADDRESS {
                parse_i2c_address(&a.text, dec_mode).map(|(_, addr)| addr)
            } else {
                parse_byte_token_with_dec(&a.text, dec_mode)
            };
            collected.push(PacketField {
                row: row_idx as u8,
                row_label: row_label.clone(),
                start: a.start,
                end: a.end,
                class: a.class,
                text: a.text.clone(),
                byte,
            });
        }
    }

    collected.sort_by_key(|f| (f.start, f.row, f.end));
    let fields_truncated = collected.len() > MAX_DETAIL_FIELDS;
    if fields_truncated {
        collected.truncate(MAX_DETAIL_FIELDS);
    }

    Some(SegmentDetail {
        segment: seg,
        fields: collected,
        fields_truncated,
    })
}

// ---- Auto protocol-aware framing ----

fn segment_auto(
    config: &DecoderConfig,
    rows: &[Vec<Annotation>],
    samplerate: u64,
    dec_mode: bool,
) -> Vec<RawSegment> {
    match config {
        DecoderConfig::I2c(_) => auto_i2c(rows, samplerate, dec_mode),
        DecoderConfig::Spi(_) => auto_spi(rows, samplerate, dec_mode),
        DecoderConfig::Uart(_) => auto_uart(rows, samplerate, dec_mode),
        DecoderConfig::Can(_) | DecoderConfig::Lin(_) => auto_can(rows),
        DecoderConfig::ModbusRtu(_)
        | DecoderConfig::Dmx512(_)
        | DecoderConfig::IrNec(_)
        | DecoderConfig::IrRc5(_)
        | DecoderConfig::IrRc6(_)
        | DecoderConfig::Wiegand(_)
        | DecoderConfig::Swd(_)
        | DecoderConfig::Mdio(_) => auto_framed(rows),
        DecoderConfig::OneWire(_) => auto_onewire(rows, samplerate, dec_mode),
        DecoderConfig::Ws2812(_) => auto_ws2812(rows, samplerate),
        DecoderConfig::Parallel(_)
        | DecoderConfig::I2s(_)
        | DecoderConfig::Pwm(_)
        | DecoderConfig::Timing(_)
        | DecoderConfig::Jtag(_)
        | DecoderConfig::Dcf77(_)
        | DecoderConfig::SdCardSpi(_)
        | DecoderConfig::SdCardSd(_)
        | DecoderConfig::Ps2(_)
        | DecoderConfig::SevenSegment(_) => {
            auto_generic(rows, samplerate, dec_mode)
        }
        #[allow(unreachable_patterns)]
        _ => auto_generic(rows, samplerate, dec_mode),
    }
}

struct I2cPhase {
    dir: &'static str,
    addr: Option<u8>,
    raw_addr: String,
    bytes: Vec<u8>,
    nack_count: usize,
}

struct RawI2cTx {
    start: u64,
    end: u64,
    item_count: usize,
    has_error: bool,
    phases: Vec<I2cPhase>,
}

impl RawI2cTx {
    fn format_summary(&self) -> String {
        let mut parts = Vec::with_capacity(self.phases.len());
        for ph in &self.phases {
            let addr_str = match ph.addr {
                Some(a) => format!("{} 0x{a:02X}", ph.dir),
                None if !ph.raw_addr.is_empty() => ph.raw_addr.clone(),
                None => "Data".to_string(),
            };
            let bytes_str = format_hex_preview(&ph.bytes, 24);
            let nack_str = if ph.nack_count > 0 { " [NACK]" } else { "" };
            if bytes_str.is_empty() {
                parts.push(format!("{addr_str}{nack_str}"));
            } else {
                parts.push(format!("{addr_str}: {bytes_str}{nack_str}"));
            }
        }
        parts.join(" | Sr ")
    }

    fn all_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for ph in &self.phases {
            out.extend_from_slice(&ph.bytes);
        }
        out
    }
}

fn auto_i2c(rows: &[Vec<Annotation>], samplerate: u64, dec_mode: bool) -> Vec<RawSegment> {
    let data = rows.first().map(Vec::as_slice).unwrap_or(&[]);
    let events = rows.get(1).map(Vec::as_slice).unwrap_or(&[]);
    if data.is_empty() {
        return vec![];
    }

    #[derive(Clone, Copy)]
    enum EvKind<'a> {
        Data(&'a Annotation),
        Event(&'a Annotation),
    }

    let mut merged: Vec<(u64, u8, EvKind)> = Vec::with_capacity(data.len() + events.len());
    for a in events {
        let order = match a.text.as_str() {
            "S" | "Sr" => 0,
            _ => 2,
        };
        merged.push((a.start, order, EvKind::Event(a)));
    }
    for a in data {
        merged.push((a.start, 1, EvKind::Data(a)));
    }
    merged.sort_by_key(|&(s, ord, _)| (s, ord));

    let max_edge_attach_gap = ((samplerate as f64) * 0.001).max(32.0) as u64;
    let gap_fallback = ((samplerate as f64) * 0.002).max(32.0) as u64;

    let mut out: Vec<RawSegment> = Vec::new();
    let mut cur: Option<RawI2cTx> = None;
    let mut pending_start: Option<u64> = None;
    let mut last_byte_dur: u64 = 16;

    let flush = |tx_opt: &mut Option<RawI2cTx>, out: &mut Vec<RawSegment>| {
        if let Some(tx) = tx_opt.take() {
            if tx.item_count > 0 && out.len() < MAX_SEGMENTS {
                let summary = tx.format_summary();
                let bytes = tx.all_bytes();
                out.push(RawSegment {
                    start: tx.start,
                    end: tx.end,
                    item_count: tx.item_count,
                    has_error: tx.has_error,
                    summary,
                    bytes,
                    hex_override: None,
                    ascii_override: None,
                });
            }
        }
    };

    for (_, _, item) in merged {
        if out.len() >= MAX_SEGMENTS {
            break;
        }
        match item {
            EvKind::Event(ev) => match ev.text.as_str() {
                "S" => {
                    flush(&mut cur, &mut out);
                    pending_start = Some(ev.start);
                }
                "Sr" => {
                    if let Some(tx) = cur.as_mut() {
                        let attach_limit = max_edge_attach_gap.max(last_byte_dur.saturating_mul(8));
                        if ev.start.saturating_sub(tx.end) <= attach_limit {
                            tx.end = tx.end.max(ev.end);
                        } else {
                            flush(&mut cur, &mut out);
                            pending_start = Some(ev.start);
                        }
                    } else {
                        pending_start = Some(ev.start);
                    }
                }
                "P" => {
                    if let Some(tx) = cur.as_mut() {
                        let attach_limit = max_edge_attach_gap.max(last_byte_dur.saturating_mul(8));
                        if ev.start.saturating_sub(tx.end) <= attach_limit {
                            tx.end = tx.end.max(ev.end);
                        }
                    }
                    flush(&mut cur, &mut out);
                    pending_start = None;
                }
                "NACK" => {
                    if let Some(tx) = cur.as_mut() {
                        let attach_limit = max_edge_attach_gap.max(last_byte_dur.saturating_mul(8));
                        if ev.start.saturating_sub(tx.end) <= attach_limit {
                            tx.end = tx.end.max(ev.end);
                            tx.has_error = true;
                            if let Some(ph) = tx.phases.last_mut() {
                                ph.nack_count += 1;
                            }
                        }
                    }
                }
                "ACK" => {
                    if let Some(tx) = cur.as_mut() {
                        let attach_limit = max_edge_attach_gap.max(last_byte_dur.saturating_mul(8));
                        if ev.start.saturating_sub(tx.end) <= attach_limit {
                            tx.end = tx.end.max(ev.end);
                        }
                    }
                }
                _ => {}
            },
            EvKind::Data(a) => {
                let bdur = a.end.saturating_sub(a.start).max(1);
                if let Some(tx) = cur.as_ref() {
                    let split_gap = gap_fallback.max(last_byte_dur.saturating_mul(16));
                    if a.start.saturating_sub(tx.end) > split_gap {
                        flush(&mut cur, &mut out);
                    }
                }
                let tx = cur.get_or_insert_with(|| {
                    let attach_limit = max_edge_attach_gap.max(bdur.saturating_mul(6));
                    let start = pending_start
                        .take()
                        .filter(|&s| a.start >= s && a.start - s <= attach_limit)
                        .unwrap_or(a.start);
                    RawI2cTx {
                        start,
                        end: a.end,
                        item_count: 0,
                        has_error: false,
                        phases: Vec::new(),
                    }
                });
                pending_start = None;
                last_byte_dur = bdur;
                tx.end = tx.end.max(a.end);
                tx.item_count += 1;
                if a.class == class::ERROR || a.class == class::WARN {
                    tx.has_error = true;
                }

                if a.class == class::ADDRESS {
                    if let Some((dir, addr)) = parse_i2c_address(&a.text, dec_mode) {
                        tx.phases.push(I2cPhase {
                            dir,
                            addr: Some(addr),
                            raw_addr: a.text.clone(),
                            bytes: Vec::new(),
                            nack_count: 0,
                        });
                    } else {
                        tx.phases.push(I2cPhase {
                            dir: "Addr",
                            addr: None,
                            raw_addr: a.text.clone(),
                            bytes: Vec::new(),
                            nack_count: 0,
                        });
                    }
                } else {
                    if tx.phases.is_empty() {
                        tx.phases.push(I2cPhase {
                            dir: "Data",
                            addr: None,
                            raw_addr: String::new(),
                            bytes: Vec::new(),
                            nack_count: 0,
                        });
                    }
                    if let Some(b) = parse_byte_token_with_dec(&a.text, dec_mode) {
                        tx.phases.last_mut().unwrap().bytes.push(b);
                    }
                }
            }
        }
    }
    flush(&mut cur, &mut out);
    out
}

fn auto_spi(rows: &[Vec<Annotation>], samplerate: u64, dec_mode: bool) -> Vec<RawSegment> {
    let mosi = rows.first().map(Vec::as_slice).unwrap_or(&[]);
    let miso = rows.get(1).map(Vec::as_slice).unwrap_or(&[]);
    let primary = if !mosi.is_empty() { mosi } else { miso };
    if primary.is_empty() {
        return vec![];
    }
    let has_both = !mosi.is_empty() && !miso.is_empty();
    let gap_min = ((samplerate as f64) * 50e-6).max(8.0) as u64;

    let mut out = Vec::new();
    let mut i = 0usize;
    let mut mi = 0usize;

    while i < primary.len() && out.len() < MAX_SEGMENTS {
        let start = primary[i].start;
        let mut end = primary[i].end;
        let mut tx_bytes = Vec::new();
        let mut rx_bytes = Vec::new();
        let mut count = 0usize;
        let mut has_err = false;
        let mut last_dur = primary[i].end.saturating_sub(primary[i].start).max(1);

        while i < primary.len() {
            let a = &primary[i];
            let gap_thresh = last_dur.saturating_mul(6).max(gap_min);
            if count > 0 && (a.start.saturating_sub(end) > gap_thresh || count >= 512) {
                break;
            }
            end = end.max(a.end);
            last_dur = a.end.saturating_sub(a.start).max(1);
            count += 1;
            if a.class == class::ERROR || a.class == class::WARN {
                has_err = true;
            }

            if !mosi.is_empty() {
                if let Some(b) = parse_byte_token_with_dec(&a.text, dec_mode) {
                    tx_bytes.push(b);
                }
                if has_both {
                    while mi < miso.len() && miso[mi].end < a.start {
                        mi += 1;
                    }
                    if mi < miso.len() && miso[mi].start <= a.end {
                        if let Some(b) = parse_byte_token_with_dec(&miso[mi].text, dec_mode) {
                            rx_bytes.push(b);
                        }
                        mi += 1;
                    }
                }
            } else if let Some(b) = parse_byte_token_with_dec(&a.text, dec_mode) {
                rx_bytes.push(b);
            }
            i += 1;
        }

        let tx_h = format_hex_preview(&tx_bytes, 24);
        let rx_h = format_hex_preview(&rx_bytes, 24);
        let summary = match (!tx_h.is_empty(), !rx_h.is_empty()) {
            (true, true) => format!("TX: {tx_h} | RX: {rx_h}"),
            (true, false) => format!("TX: {tx_h}"),
            (false, true) => format!("RX: {rx_h}"),
            (false, false) => format!("{count} words"),
        };
        let payload = if !tx_bytes.is_empty() { tx_bytes } else { rx_bytes };
        out.push(RawSegment {
            start,
            end,
            item_count: count,
            has_error: has_err,
            summary,
            bytes: payload,
            hex_override: None,
            ascii_override: None,
        });
    }
    out
}

fn auto_uart(rows: &[Vec<Annotation>], samplerate: u64, dec_mode: bool) -> Vec<RawSegment> {
    let data = rows.first().map(Vec::as_slice).unwrap_or(&[]);
    let errs = rows.get(1).map(Vec::as_slice).unwrap_or(&[]);
    if data.is_empty() {
        return vec![];
    }
    let gap_min = ((samplerate as f64) * 0.002).max(16.0) as u64;

    let mut out = Vec::new();
    let mut cur_start = 0u64;
    let mut cur_end = 0u64;
    let mut bytes: Vec<u8> = Vec::new();
    let mut item_count = 0usize;
    let mut has_err = false;
    let mut last_dur = 0u64;

    let flush = |start: u64,
                 end: u64,
                 bytes: &mut Vec<u8>,
                 item_count: &mut usize,
                 has_err: &mut bool,
                 out: &mut Vec<RawSegment>| {
        if *item_count == 0 || out.len() >= MAX_SEGMENTS {
            bytes.clear();
            *item_count = 0;
            *has_err = false;
            return;
        }
        let err_in_span = *has_err || errs.iter().any(|e| e.start <= end && e.end >= start);
        let hex = format_hex_preview(bytes, 28);
        let ascii = extract_ascii_preview(bytes);
        let summary = if !ascii.is_empty() {
            format!("\"{ascii}\"")
        } else if !hex.is_empty() {
            hex.clone()
        } else {
            format!("{} items", *item_count)
        };
        out.push(RawSegment {
            start,
            end,
            item_count: *item_count,
            has_error: err_in_span,
            summary,
            bytes: std::mem::take(bytes),
            hex_override: Some(hex),
            ascii_override: Some(ascii),
        });
        *item_count = 0;
        *has_err = false;
    };

    for a in data {
        if out.len() >= MAX_SEGMENTS {
            break;
        }
        let gap_thresh = last_dur.saturating_mul(12).max(gap_min);
        if item_count > 0 && (a.start.saturating_sub(cur_end) > gap_thresh || item_count >= 256) {
            flush(cur_start, cur_end, &mut bytes, &mut item_count, &mut has_err, &mut out);
        }
        if item_count == 0 {
            cur_start = a.start;
        }
        cur_end = a.end;
        item_count += 1;
        last_dur = a.end.saturating_sub(a.start).max(1);
        if a.class == class::ERROR || a.class == class::WARN {
            has_err = true;
        }
        if let Some(b) = parse_byte_token_with_dec(&a.text, dec_mode) {
            bytes.push(b);
            if b == b'\n' {
                flush(cur_start, cur_end, &mut bytes, &mut item_count, &mut has_err, &mut out);
            }
        }
    }
    flush(cur_start, cur_end, &mut bytes, &mut item_count, &mut has_err, &mut out);
    out
}

fn auto_can(rows: &[Vec<Annotation>]) -> Vec<RawSegment> {
    let frames = rows.first().map(Vec::as_slice).unwrap_or(&[]);
    let errs = rows.get(2).map(Vec::as_slice).unwrap_or(&[]);
    let mut out = Vec::new();
    for a in frames.iter().take(MAX_SEGMENTS) {
        let has_err = a.class == class::ERROR
            || a.class == class::WARN
            || errs.iter().any(|e| e.start <= a.end && e.end >= a.start);
        // Extract trailing hex payload bytes from CAN summary e.g. `0x123 [4] DE AD BE EF`.
        let mut bytes = Vec::new();
        if let Some(idx) = a.text.find(']') {
            for tok in a.text[idx + 1..].split_whitespace() {
                if tok.len() == 2 {
                    if let Ok(b) = u8::from_str_radix(tok, 16) {
                        bytes.push(b);
                    }
                }
            }
        }
        out.push(RawSegment {
            start: a.start,
            end: a.end,
            item_count: 1,
            has_error: has_err,
            summary: a.text.clone(),
            bytes,
            hex_override: None,
            ascii_override: None,
        });
    }
    out
}

fn auto_framed(rows: &[Vec<Annotation>]) -> Vec<RawSegment> {
    let frames = rows.first().map(Vec::as_slice).unwrap_or(&[]);
    let secondary = rows.get(1..).unwrap_or(&[]);
    let mut out = Vec::new();
    for a in frames.iter().take(MAX_SEGMENTS) {
        let has_err = a.class == class::ERROR
            || a.class == class::WARN
            || has_error_in_span(secondary, a.start, a.end);
        out.push(RawSegment {
            start: a.start,
            end: a.end,
            item_count: 1,
            has_error: has_err,
            summary: a.text.clone(),
            bytes: Vec::new(),
            hex_override: Some(a.text.clone()),
            ascii_override: Some(String::new()),
        });
    }
    out
}

fn auto_onewire(rows: &[Vec<Annotation>], samplerate: u64, dec_mode: bool) -> Vec<RawSegment> {
    let data = rows.first().map(Vec::as_slice).unwrap_or(&[]);
    let events = rows.get(1).map(Vec::as_slice).unwrap_or(&[]);
    if data.is_empty() && events.is_empty() {
        return vec![];
    }

    let mut merged: Vec<(u64, u8, &Annotation)> = Vec::with_capacity(data.len() + events.len());
    for e in events {
        merged.push((e.start, 0, e));
    }
    for d in data {
        merged.push((d.start, 1, d));
    }
    merged.sort_by_key(|&(s, o, _)| (s, o));

    let gap_max = ((samplerate as f64) * 0.005).max(32.0) as u64;
    let mut out = Vec::new();
    let mut cur_start = 0u64;
    let mut cur_end = 0u64;
    let mut parts: Vec<String> = Vec::new();
    let mut bytes: Vec<u8> = Vec::new();
    let mut has_err = false;

    let flush = |start: u64,
                 end: u64,
                 parts: &mut Vec<String>,
                 bytes: &mut Vec<u8>,
                 has_err: &mut bool,
                 out: &mut Vec<RawSegment>| {
        if parts.is_empty() || out.len() >= MAX_SEGMENTS {
            parts.clear();
            bytes.clear();
            *has_err = false;
            return;
        }
        let summary = parts.join(" ");
        let count = parts.len();
        out.push(RawSegment {
            start,
            end,
            item_count: count,
            has_error: *has_err,
            summary,
            bytes: std::mem::take(bytes),
            hex_override: None,
            ascii_override: None,
        });
        parts.clear();
        *has_err = false;
    };

    for (_, kind, a) in merged {
        if out.len() >= MAX_SEGMENTS {
            break;
        }
        let is_reset = kind == 0 && a.text == "Reset";
        if !parts.is_empty() && (is_reset || a.start.saturating_sub(cur_end) > gap_max) {
            flush(cur_start, cur_end, &mut parts, &mut bytes, &mut has_err, &mut out);
        }
        if parts.is_empty() {
            cur_start = a.start;
        }
        cur_end = cur_end.max(a.end);
        if a.class == class::ERROR || a.class == class::WARN {
            has_err = true;
        }
        parts.push(a.text.clone());
        if kind == 1 {
            if let Some(b) = parse_byte_token_with_dec(&a.text, dec_mode) {
                bytes.push(b);
            }
        }
    }
    flush(cur_start, cur_end, &mut parts, &mut bytes, &mut has_err, &mut out);
    out
}

fn auto_ws2812(rows: &[Vec<Annotation>], samplerate: u64) -> Vec<RawSegment> {
    let pixels = rows.first().map(Vec::as_slice).unwrap_or(&[]);
    if pixels.is_empty() {
        return vec![];
    }
    let reset_gap = ((samplerate as f64) * 45e-6).max(8.0) as u64;
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < pixels.len() && out.len() < MAX_SEGMENTS {
        let start = pixels[i].start;
        let mut end = pixels[i].end;
        let mut colors: Vec<&str> = Vec::new();
        let mut bytes: Vec<u8> = Vec::new();
        while i < pixels.len() {
            let a = &pixels[i];
            if !colors.is_empty() && a.start.saturating_sub(end) >= reset_gap {
                break;
            }
            end = end.max(a.end);
            colors.push(a.text.as_str());
            if let Some(hex) = a.text.strip_prefix('#') {
                for chunk in hex.as_bytes().chunks_exact(2) {
                    if let Ok(s) = std::str::from_utf8(chunk) {
                        if let Ok(b) = u8::from_str_radix(s, 16) {
                            bytes.push(b);
                        }
                    }
                }
            }
            i += 1;
        }
        let shown = if colors.len() > 8 {
            format!("{} …", colors[..8].join(" "))
        } else {
            colors.join(" ")
        };
        let summary = format!("{} LEDs: {shown}", colors.len());
        out.push(RawSegment {
            start,
            end,
            item_count: colors.len(),
            has_error: false,
            summary,
            bytes,
            hex_override: Some(shown),
            ascii_override: Some(String::new()),
        });
    }
    out
}

fn auto_generic(rows: &[Vec<Annotation>], samplerate: u64, dec_mode: bool) -> Vec<RawSegment> {
    let data = rows.first().map(Vec::as_slice).unwrap_or(&[]);
    if data.is_empty() {
        return vec![];
    }
    let gap_min = ((samplerate as f64) * 0.002).max(16.0) as u64;
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < data.len() && out.len() < MAX_SEGMENTS {
        let start = data[i].start;
        let mut end = data[i].end;
        let mut texts = Vec::new();
        let mut bytes = Vec::new();
        let mut has_err = false;
        let mut last_dur = data[i].end.saturating_sub(data[i].start).max(1);
        while i < data.len() {
            let a = &data[i];
            let gap_thresh = last_dur.saturating_mul(12).max(gap_min);
            if !texts.is_empty() && (a.start.saturating_sub(end) > gap_thresh || texts.len() >= 128) {
                break;
            }
            end = end.max(a.end);
            last_dur = a.end.saturating_sub(a.start).max(1);
            if a.class == class::ERROR || a.class == class::WARN {
                has_err = true;
            }
            texts.push(a.text.as_str());
            if let Some(b) = parse_byte_token_with_dec(&a.text, dec_mode) {
                bytes.push(b);
            }
            i += 1;
        }
        let hex = if !bytes.is_empty() {
            format_hex_preview(&bytes, 28)
        } else {
            texts.iter().take(16).copied().collect::<Vec<_>>().join(" ")
        };
        let ascii = extract_ascii_preview(&bytes);
        let summary = if !ascii.is_empty() {
            format!("\"{ascii}\"")
        } else {
            hex.clone()
        };
        out.push(RawSegment {
            start,
            end,
            item_count: texts.len(),
            has_error: has_err || has_error_in_span(&rows[1..], start, end),
            summary,
            bytes,
            hex_override: Some(hex),
            ascii_override: Some(ascii),
        });
    }
    out
}

// ---- Universal rule-driven segmentation (Idle gap & Delimiter) ----

fn primary_row_slice<'a>(config: &DecoderConfig, rows: &'a [Vec<Annotation>]) -> &'a [Annotation] {
    match config {
        DecoderConfig::Spi(_) => {
            let mosi = rows.first().map(Vec::as_slice).unwrap_or(&[]);
            if !mosi.is_empty() {
                mosi
            } else {
                rows.get(1).map(Vec::as_slice).unwrap_or(&[])
            }
        }
        _ => rows.first().map(Vec::as_slice).unwrap_or(&[]),
    }
}

fn build_slice_segment(
    config: &DecoderConfig,
    rows: &[Vec<Annotation>],
    slice: &[Annotation],
    dec_mode: bool,
) -> RawSegment {
    let start = slice.first().map_or(0, |a| a.start);
    let end = slice.last().map_or(start, |a| a.end);
    let mut bytes = Vec::new();
    let mut addrs: Vec<String> = Vec::new();
    let mut has_err = false;
    let mut texts: Vec<&str> = Vec::new();

    for a in slice {
        if a.class == class::ERROR || a.class == class::WARN {
            has_err = true;
        }
        if a.class == class::ADDRESS {
            if let Some((dir, addr)) = parse_i2c_address(&a.text, dec_mode) {
                addrs.push(format!("{dir} 0x{addr:02X}"));
            } else {
                addrs.push(a.text.clone());
            }
        } else if let Some(b) = parse_byte_token_with_dec(&a.text, dec_mode) {
            bytes.push(b);
        } else {
            texts.push(a.text.as_str());
        }
    }

    if !has_err && rows.len() > 1 {
        has_err = has_error_in_span(&rows[1..], start, end);
    }

    let hex = format_hex_preview(&bytes, 28);
    let ascii = extract_ascii_preview(&bytes);

    let summary = match config {
        DecoderConfig::I2c(_) => {
            let prefix = if addrs.is_empty() {
                String::new()
            } else {
                addrs.join(" | ")
            };
            match (!prefix.is_empty(), !hex.is_empty()) {
                (true, true) => format!("{prefix}: {hex}"),
                (true, false) => prefix,
                (false, true) => hex.clone(),
                (false, false) => texts.iter().take(12).copied().collect::<Vec<_>>().join(" "),
            }
        }
        DecoderConfig::Spi(_) => {
            let mosi = rows.first().map(Vec::as_slice).unwrap_or(&[]);
            let miso = rows.get(1).map(Vec::as_slice).unwrap_or(&[]);
            if !mosi.is_empty() && !miso.is_empty() {
                let first = miso.partition_point(|a| a.end < start);
                let mut rx = Vec::new();
                for a in &miso[first..] {
                    if a.start > end {
                        break;
                    }
                    if let Some(b) = parse_byte_token_with_dec(&a.text, dec_mode) {
                        rx.push(b);
                    }
                }
                let rx_h = format_hex_preview(&rx, 20);
                if !rx_h.is_empty() && !hex.is_empty() {
                    format!("TX: {hex} | RX: {rx_h}")
                } else if !hex.is_empty() {
                    format!("TX: {hex}")
                } else {
                    format!("{} words", slice.len())
                }
            } else if !hex.is_empty() {
                format!("{}: {hex}", if !mosi.is_empty() { "TX" } else { "RX" })
            } else {
                format!("{} words", slice.len())
            }
        }
        _ => {
            if !ascii.is_empty() {
                format!("\"{ascii}\"")
            } else if !hex.is_empty() {
                hex.clone()
            } else {
                texts.iter().take(12).copied().collect::<Vec<_>>().join(" ")
            }
        }
    };

    RawSegment {
        start,
        end,
        item_count: slice.len(),
        has_error: has_err,
        summary,
        bytes,
        hex_override: if hex.is_empty() { None } else { Some(hex) },
        ascii_override: Some(ascii),
    }
}

fn segment_by_idle_gap(
    config: &DecoderConfig,
    rows: &[Vec<Annotation>],
    samplerate: u64,
    gap_us: f64,
    dec_mode: bool,
) -> Vec<RawSegment> {
    let primary = primary_row_slice(config, rows);
    if primary.is_empty() {
        return vec![];
    }
    let gap_samples = ((gap_us.max(0.0) * 1e-6) * (samplerate.max(1) as f64)).round() as u64;
    let mut out = Vec::new();
    let mut seg_start = 0usize;
    let mut cur_end = primary[0].end;

    for i in 1..primary.len() {
        if out.len() >= MAX_SEGMENTS {
            break;
        }
        let a = &primary[i];
        if a.start.saturating_sub(cur_end) > gap_samples {
            out.push(build_slice_segment(config, rows, &primary[seg_start..i], dec_mode));
            seg_start = i;
            cur_end = a.end;
        } else {
            cur_end = cur_end.max(a.end);
        }
    }
    if seg_start < primary.len() && out.len() < MAX_SEGMENTS {
        out.push(build_slice_segment(config, rows, &primary[seg_start..], dec_mode));
    }
    out
}

fn segment_by_delimiter(
    config: &DecoderConfig,
    rows: &[Vec<Annotation>],
    delim: &[u8],
    position: DelimiterPosition,
    dec_mode: bool,
) -> Vec<RawSegment> {
    let primary = primary_row_slice(config, rows);
    if primary.is_empty() || delim.is_empty() {
        return vec![];
    }

    let mut out = Vec::new();
    let mut seg_start = 0usize;
    // Track `(primary_index, byte_value)` for byte-bearing annotations in the active segment.
    let mut cur_bytes: Vec<(usize, u8)> = Vec::new();

    for (i, a) in primary.iter().enumerate() {
        if out.len() >= MAX_SEGMENTS {
            break;
        }
        let byte_opt = if a.class == class::ADDRESS {
            None
        } else {
            parse_byte_token_with_dec(&a.text, dec_mode)
        };
        let Some(b) = byte_opt else {
            continue;
        };
        cur_bytes.push((i, b));

        if cur_bytes.len() < delim.len() {
            continue;
        }
        let tail = &cur_bytes[cur_bytes.len() - delim.len()..];
        let matched = tail.iter().zip(delim.iter()).all(|(&(_, x), &d)| x == d);
        if !matched {
            continue;
        }

        match position {
            DelimiterPosition::End => {
                out.push(build_slice_segment(config, rows, &primary[seg_start..=i], dec_mode));
                seg_start = i + 1;
                cur_bytes.clear();
            }
            DelimiterPosition::Start => {
                let delim_first_idx = tail[0].0;
                // Keep any immediately preceding ADDRESS header attached to the new segment.
                let mut split_idx = delim_first_idx;
                if split_idx > seg_start && primary[split_idx - 1].class == class::ADDRESS {
                    split_idx -= 1;
                }
                if split_idx > seg_start {
                    out.push(build_slice_segment(
                        config,
                        rows,
                        &primary[seg_start..split_idx],
                        dec_mode,
                    ));
                    seg_start = split_idx;
                    let keep_from = cur_bytes.len() - delim.len();
                    cur_bytes.drain(..keep_from);
                }
            }
        }
    }

    if seg_start < primary.len() && out.len() < MAX_SEGMENTS {
        out.push(build_slice_segment(config, rows, &primary[seg_start..], dec_mode));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Capture;
    use crate::decoders::*;
    use crate::devices::demo;
    use std::sync::atomic::AtomicBool;

    fn make_byte_ann(start: u64, end: u64, byte: u8) -> Annotation {
        Annotation {
            start,
            end,
            row: 0,
            class: class::DATA,
            text: format!("0x{byte:02X}"),
        }
    }

    #[test]
    fn demo_auto_segmentation_uart_spi_i2c() {
        let rate = 20_000_000;
        let cap = Capture::new(rate, 8);
        let pat = demo::pattern_for_test(rate);
        cap.append(&pat);
        cap.append(&pat);
        let snap = cap.snapshot();
        let no = AtomicBool::new(false);

        // UART: 2 messages per 20 ms loop -> 4 segments total.
        let uart_cfg = DecoderConfig::Uart(UartConfig {
            channel: 0,
            baud: 115_200.0,
            format: Format::Ascii,
            ..Default::default()
        });
        let uart_rows = uart_cfg.decode(&snap, &no);
        let uart_segs = segment_decoder(1, &uart_cfg, &uart_rows, rate, &SegmentRuleMode::Auto);
        assert_eq!(uart_segs.len(), 4, "{uart_segs:?}");
        assert_eq!(uart_segs[0].index, 1);
        assert_eq!(uart_segs[0].gap_before_s, None);
        assert!(uart_segs[1].gap_before_s.unwrap() > 0.005);
        assert_eq!(uart_segs[0].ascii_preview, "Hello from Edgewise!");
        assert_eq!(uart_segs[1].ascii_preview, "temp=23.5C");
        assert_eq!(uart_segs[0].bytes, b"Hello from Edgewise!\r\n");

        // I2C: 2 transactions per loop -> 4 individual transactions.
        let i2c_cfg = DecoderConfig::I2c(I2cConfig {
            scl: 1,
            sda: 2,
            format: Format::Hex,
        });
        let i2c_rows = i2c_cfg.decode(&snap, &no);
        let i2c_segs = segment_decoder(2, &i2c_cfg, &i2c_rows, rate, &SegmentRuleMode::Auto);
        assert_eq!(i2c_segs.len(), 4, "{i2c_segs:?}");
        assert_eq!(i2c_segs[0].summary, "Write 0x50: 10 DE AD");
        assert_eq!(i2c_segs[0].bytes, vec![0x10, 0xDE, 0xAD]);
        assert!(!i2c_segs[0].has_error);
        assert_eq!(i2c_segs[1].summary, "Write 0x50: 10 | Sr Read 0x50: BE EF [NACK]");
        assert_eq!(i2c_segs[1].bytes, vec![0x10, 0xBE, 0xEF]);
        assert!(i2c_segs[1].has_error);

        // SPI: 2 CS-framed transfers per loop -> 4 individual transfers.
        let spi_cfg = DecoderConfig::Spi(SpiConfig {
            clk: 3,
            mosi: Some(4),
            miso: Some(5),
            cs: Some(6),
            ..Default::default()
        });
        let spi_rows = spi_cfg.decode(&snap, &no);
        let spi_segs = segment_decoder(3, &spi_cfg, &spi_rows, rate, &SegmentRuleMode::Auto);
        assert_eq!(spi_segs.len(), 4, "{spi_segs:?}");
        assert_eq!(spi_segs[0].summary, "TX: 9F 00 00 00 | RX: FF EF 40 18");
        assert_eq!(spi_segs[0].bytes, vec![0x9F, 0x00, 0x00, 0x00]);
        assert_eq!(spi_segs[1].summary, "TX: 03 00 10 00 00 00 | RX: FF×6");
        assert_eq!(spi_segs[1].bytes, vec![0x03, 0x00, 0x10, 0x00, 0x00, 0x00]);
    }

    #[test]
    fn idle_gap_segmentation_across_uart_spi_and_i2c() {
        let rate = 1_000_000; // 1 sample = 1 us

        // UART: two bursts separated by 800 us, intra-byte gap 20 us.
        let uart_cfg = DecoderConfig::Uart(UartConfig::default());
        let uart_data = vec![
            make_byte_ann(100, 180, 0x41),
            make_byte_ann(200, 280, 0x42),
            make_byte_ann(1080, 1160, 0x43),
            make_byte_ann(1180, 1260, 0x44),
        ];
        let segs_split = segment_decoder(
            1,
            &uart_cfg,
            &[uart_data.clone(), vec![]],
            rate,
            &SegmentRuleMode::IdleGap { gap_us: 500.0 },
        );
        assert_eq!(segs_split.len(), 2);
        assert_eq!(segs_split[0].bytes, vec![0x41, 0x42]);
        assert_eq!(segs_split[1].bytes, vec![0x43, 0x44]);
        assert!((segs_split[1].gap_before_s.unwrap() - 0.0008).abs() < 1e-6);

        let segs_merged = segment_decoder(
            1,
            &uart_cfg,
            &[uart_data, vec![]],
            rate,
            &SegmentRuleMode::IdleGap { gap_us: 1000.0 },
        );
        assert_eq!(segs_merged.len(), 1);
        assert_eq!(segs_merged[0].bytes, vec![0x41, 0x42, 0x43, 0x44]);

        // SPI: two transfers separated by 400 us with matching MISO row.
        let spi_cfg = DecoderConfig::Spi(SpiConfig {
            clk: 0,
            mosi: Some(1),
            miso: Some(2),
            cs: None,
            ..Default::default()
        });
        let mosi = vec![
            make_byte_ann(100, 150, 0x9F),
            make_byte_ann(160, 210, 0x00),
            make_byte_ann(610, 660, 0x03),
        ];
        let miso = vec![
            Annotation { start: 100, end: 150, row: 1, class: class::DATA, text: "0xFF".into() },
            Annotation { start: 160, end: 210, row: 1, class: class::DATA, text: "0xEF".into() },
            Annotation { start: 610, end: 660, row: 1, class: class::DATA, text: "0x11".into() },
        ];
        let spi_segs = segment_decoder(
            2,
            &spi_cfg,
            &[mosi, miso],
            rate,
            &SegmentRuleMode::IdleGap { gap_us: 200.0 },
        );
        assert_eq!(spi_segs.len(), 2);
        assert_eq!(spi_segs[0].bytes, vec![0x9F, 0x00]);
        assert!(spi_segs[0].summary.contains("RX: FF EF"), "{}", spi_segs[0].summary);
        assert_eq!(spi_segs[1].bytes, vec![0x03]);

        // I2C: two transactions 1200 us apart split at 500 us and merge at 2000 us.
        let i2c_cfg = DecoderConfig::I2c(I2cConfig { scl: 0, sda: 1, format: Format::Hex });
        let i2c_data = vec![
            Annotation { start: 100, end: 130, row: 0, class: class::ADDRESS, text: "Write 0x50".into() },
            make_byte_ann(140, 170, 0x10),
            Annotation { start: 1370, end: 1400, row: 0, class: class::ADDRESS, text: "Read 0x50".into() },
            make_byte_ann(1410, 1440, 0xBE),
        ];
        let i2c_split = segment_decoder(
            3,
            &i2c_cfg,
            &[i2c_data.clone(), vec![]],
            rate,
            &SegmentRuleMode::IdleGap { gap_us: 500.0 },
        );
        assert_eq!(i2c_split.len(), 2);
        assert_eq!(i2c_split[0].summary, "Write 0x50: 10");
        assert_eq!(i2c_split[1].summary, "Read 0x50: BE");

        let i2c_merged = segment_decoder(
            3,
            &i2c_cfg,
            &[i2c_data, vec![]],
            rate,
            &SegmentRuleMode::IdleGap { gap_us: 2000.0 },
        );
        assert_eq!(i2c_merged.len(), 1);
        assert_eq!(i2c_merged[0].bytes, vec![0x10, 0xBE]);
    }

    #[test]
    fn delimiter_segmentation_start_and_end_across_uart_spi_and_i2c() {
        let rate = 1_000_000;

        // UART: end delimiter 0x0A splits lines cleanly (including trailing partial segment).
        let uart_cfg = DecoderConfig::Uart(UartConfig { format: Format::Ascii, ..Default::default() });
        let stream = b"OK\nERR\nPART";
        let uart_data: Vec<Annotation> = stream
            .iter()
            .enumerate()
            .map(|(i, &b)| Annotation {
                start: (i as u64) * 100,
                end: (i as u64) * 100 + 80,
                row: 0,
                class: class::DATA,
                text: fmt_value(b as u32, 8, Format::Ascii),
            })
            .collect();
        let uart_end = segment_decoder(
            1,
            &uart_cfg,
            &[uart_data, vec![]],
            rate,
            &SegmentRuleMode::Delimiter {
                bytes: vec![0x0A],
                position: DelimiterPosition::End,
            },
        );
        assert_eq!(uart_end.len(), 3);
        assert_eq!(uart_end[0].bytes, b"OK\n");
        assert_eq!(uart_end[1].bytes, b"ERR\n");
        assert_eq!(uart_end[2].bytes, b"PART");

        // SPI: multi-byte start delimiter 0xAA 0x55 splits frames right at preamble.
        let spi_cfg = DecoderConfig::Spi(SpiConfig::default());
        let spi_bytes = [0xAAu8, 0x55, 0x01, 0x02, 0xAA, 0x55, 0x03, 0x04, 0x05];
        let spi_mosi: Vec<Annotation> = spi_bytes
            .iter()
            .enumerate()
            .map(|(i, &b)| make_byte_ann((i as u64) * 50, (i as u64) * 50 + 40, b))
            .collect();
        let spi_start = segment_decoder(
            2,
            &spi_cfg,
            &[spi_mosi, vec![]],
            rate,
            &SegmentRuleMode::Delimiter {
                bytes: vec![0xAA, 0x55],
                position: DelimiterPosition::Start,
            },
        );
        assert_eq!(spi_start.len(), 2, "{spi_start:?}");
        assert_eq!(spi_start[0].bytes, vec![0xAA, 0x55, 0x01, 0x02]);
        assert_eq!(spi_start[1].bytes, vec![0xAA, 0x55, 0x03, 0x04, 0x05]);

        // I2C: multi-byte end delimiter 0x0D 0x0A across address + payload annotations.
        let i2c_cfg = DecoderConfig::I2c(I2cConfig { scl: 0, sda: 1, format: Format::Hex });
        let i2c_data = vec![
            Annotation { start: 10, end: 20, row: 0, class: class::ADDRESS, text: "Write 0x3C".into() },
            make_byte_ann(30, 40, 0x41),
            make_byte_ann(50, 60, 0x0D),
            make_byte_ann(70, 80, 0x0A),
            Annotation { start: 110, end: 120, row: 0, class: class::ADDRESS, text: "Write 0x3C".into() },
            make_byte_ann(130, 140, 0x42),
            make_byte_ann(150, 160, 0x0D),
            make_byte_ann(170, 180, 0x0A),
        ];
        let i2c_delim = segment_decoder(
            3,
            &i2c_cfg,
            &[i2c_data.clone(), vec![]],
            rate,
            &SegmentRuleMode::Delimiter {
                bytes: vec![0x0D, 0x0A],
                position: DelimiterPosition::End,
            },
        );
        assert_eq!(i2c_delim.len(), 2);
        assert_eq!(i2c_delim[0].bytes, vec![0x41, 0x0D, 0x0A]);
        assert_eq!(i2c_delim[1].bytes, vec![0x42, 0x0D, 0x0A]);

        // I2C: start delimiter keeps preceding ADDRESS header on the new segment.
        let i2c_start_data = vec![
            Annotation { start: 10, end: 20, row: 0, class: class::ADDRESS, text: "Write 0x3C".into() },
            make_byte_ann(30, 40, 0xAA),
            make_byte_ann(50, 60, 0x11),
            Annotation { start: 110, end: 120, row: 0, class: class::ADDRESS, text: "Write 0x3C".into() },
            make_byte_ann(130, 140, 0xAA),
            make_byte_ann(150, 160, 0x22),
        ];
        let i2c_start = segment_decoder(
            3,
            &i2c_cfg,
            &[i2c_start_data, vec![]],
            rate,
            &SegmentRuleMode::Delimiter {
                bytes: vec![0xAA],
                position: DelimiterPosition::Start,
            },
        );
        assert_eq!(i2c_start.len(), 2, "{i2c_start:?}");
        assert_eq!(i2c_start[0].bytes, vec![0xAA, 0x11]);
        assert_eq!(i2c_start[0].summary, "Write 0x3C: AA 11");
        assert_eq!(i2c_start[1].bytes, vec![0xAA, 0x22]);
        assert_eq!(i2c_start[1].summary, "Write 0x3C: AA 22");
    }

    #[test]
    fn segment_page_search_and_detail_fields() {
        let rate = 20_000_000;
        let cap = Capture::new(rate, 8);
        cap.append(&demo::pattern_for_test(rate));
        let snap = cap.snapshot();
        let no = AtomicBool::new(false);

        let i2c_cfg = DecoderConfig::I2c(I2cConfig { scl: 1, sda: 2, format: Format::Hex });
        let i2c_rows = i2c_cfg.decode(&snap, &no);
        let segs = segment_decoder(1, &i2c_cfg, &i2c_rows, rate, &SegmentRuleMode::Auto);
        assert_eq!(segs.len(), 2);

        // Search filter preserves original 1-based index.
        let filtered = segment_page(&segs, 0, 10, "BE EF");
        assert_eq!(filtered.total, 1);
        assert_eq!(filtered.total_all, 2);
        assert_eq!(filtered.items[0].index, 2);

        // Detail view returns every Data and Events annotation in the segment in chronological order.
        let detail = segment_detail(&segs, 2, &i2c_cfg, &i2c_rows).expect("segment 2 detail");
        assert_eq!(detail.segment.index, 2);
        assert!(!detail.fields_truncated);
        let texts: Vec<&str> = detail.fields.iter().map(|f| f.text.as_str()).collect();
        assert!(texts.contains(&"S"), "{texts:?}");
        assert!(texts.contains(&"Write 0x50"), "{texts:?}");
        assert!(texts.contains(&"Sr"), "{texts:?}");
        assert!(texts.contains(&"Read 0x50"), "{texts:?}");
        assert!(texts.contains(&"NACK"), "{texts:?}");
        assert!(texts.contains(&"P"), "{texts:?}");

        // Out-of-bounds indices return None cleanly.
        assert!(segment_detail(&segs, 0, &i2c_cfg, &i2c_rows).is_none());
        assert!(segment_detail(&segs, 99, &i2c_cfg, &i2c_rows).is_none());
    }

    #[test]
    fn format_invariance_and_start_delimiter_with_leading_bytes() {
        let rate = 20_000_000;
        let cap = Capture::new(rate, 8);
        cap.append(&demo::pattern_for_test(rate));
        let snap = cap.snapshot();
        let no = AtomicBool::new(false);

        // UART in Decimal format must yield the same bytes and delimiter segments as Hex/ASCII.
        let uart_dec = DecoderConfig::Uart(UartConfig {
            channel: 0,
            baud: 115_200.0,
            format: Format::Dec,
            ..Default::default()
        });
        let rows = uart_dec.decode(&snap, &no);
        let segs = segment_decoder(
            1,
            &uart_dec,
            &rows,
            rate,
            &SegmentRuleMode::Delimiter {
                bytes: vec![0x0D, 0x0A],
                position: DelimiterPosition::End,
            },
        );
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].bytes, b"Hello from Edgewise!\r\n");
        assert_eq!(segs[1].bytes, b"temp=23.5C\r\n");

        // Leading preamble junk before first Start delimiter becomes its own leading segment.
        let spi_cfg = DecoderConfig::Spi(SpiConfig::default());
        let raw = [0xFFu8, 0xAA, 0x55, 0x01, 0xAA, 0x55, 0x02];
        let mosi: Vec<Annotation> = raw
            .iter()
            .enumerate()
            .map(|(i, &b)| make_byte_ann((i as u64) * 50, (i as u64) * 50 + 40, b))
            .collect();
        let start_segs = segment_decoder(
            2,
            &spi_cfg,
            &[mosi.clone(), vec![]],
            1_000_000,
            &SegmentRuleMode::Delimiter {
                bytes: vec![0xAA, 0x55],
                position: DelimiterPosition::Start,
            },
        );
        assert_eq!(start_segs.len(), 3);
        assert_eq!(start_segs[0].bytes, vec![0xFF]);
        assert_eq!(start_segs[1].bytes, vec![0xAA, 0x55, 0x01]);
        assert_eq!(start_segs[2].bytes, vec![0xAA, 0x55, 0x02]);

        // Empty delimiter falls back safely to Auto instead of panicking.
        let fallback = segment_decoder(
            2,
            &spi_cfg,
            &[mosi, vec![]],
            1_000_000,
            &SegmentRuleMode::Delimiter {
                bytes: vec![],
                position: DelimiterPosition::End,
            },
        );
        assert_eq!(fallback.len(), 1);
    }

    #[test]
    fn auto_segments_ir_wiegand_ps2_and_seven_segment() {
        use crate::decoders::{IrNecConfig, Ps2Config, SevenSegmentConfig, WiegandConfig};

        let ir_cfg = DecoderConfig::IrNec(IrNecConfig::default());
        let ir_rows = vec![
            vec![
                Annotation { start: 100, end: 5_000, row: 0, class: class::DATA, text: "Addr 0x40 Cmd 0x44".into() },
                Annotation { start: 10_000, end: 11_000, row: 0, class: class::CONTROL, text: "Repeat".into() },
            ],
            vec![],
            vec![],
        ];
        let ir_segs = segment_decoder(1, &ir_cfg, &ir_rows, 1_000_000, &SegmentRuleMode::Auto);
        assert_eq!(ir_segs.len(), 2);
        assert_eq!(ir_segs[0].summary, "Addr 0x40 Cmd 0x44");
        assert_eq!(ir_segs[1].summary, "Repeat");

        let w_cfg = DecoderConfig::Wiegand(WiegandConfig::default());
        let w_rows = vec![
            vec![Annotation { start: 500, end: 2_000, row: 0, class: class::DATA, text: "W26 FC=0x12 (18) Card=0x3456 (13398)".into() }],
            vec![],
            vec![],
        ];
        let w_segs = segment_decoder(2, &w_cfg, &w_rows, 20_000, &SegmentRuleMode::Auto);
        assert_eq!(w_segs.len(), 1);
        assert_eq!(w_segs[0].summary, "W26 FC=0x12 (18) Card=0x3456 (13398)");

        let ps2_cfg = DecoderConfig::Ps2(Ps2Config::default());
        let ps2_rows = vec![
            vec![
                Annotation { start: 100, end: 1_000, row: 0, class: class::CONTROL, text: "0xF0".into() },
                Annotation { start: 1_100, end: 2_000, row: 0, class: class::DATA, text: "0x1C".into() },
            ],
            vec![],
            vec![],
        ];
        let ps2_segs = segment_decoder(3, &ps2_cfg, &ps2_rows, 1_000_000, &SegmentRuleMode::Auto);
        assert_eq!(ps2_segs.len(), 1);
        assert_eq!(ps2_segs[0].bytes, vec![0xF0, 0x1C]);

        let seg_cfg = DecoderConfig::SevenSegment(SevenSegmentConfig::default());
        let seg_rows = vec![
            vec![
                Annotation { start: 0, end: 100, row: 0, class: class::DATA, text: "0".into() },
                Annotation { start: 100, end: 200, row: 0, class: class::DATA, text: "1.".into() },
            ],
            vec![],
        ];
        let disp_segs = segment_decoder(4, &seg_cfg, &seg_rows, 1_000_000, &SegmentRuleMode::Auto);
        assert_eq!(disp_segs.len(), 1);
    }
}
