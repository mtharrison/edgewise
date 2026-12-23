//! Sanity check for `.fst` files, run before `wellen` reads them.
//!
//! `fst-reader` allocates memory from sizes stored in the file before checking them. In a
//! damaged file such a size can be petabytes, and a failed allocation aborts the process: unlike
//! a panic, it can't be caught. A bad section length can also send the reader backwards, so it
//! loops forever. This walks the file's sections and rejects sizes that can't be right.
//!
//! It is not a full validator. Anything it lets through is still read by `fst-reader`, whose
//! panics `sim` catches. These can still ask for too much memory, but random damage hasn't been
//! seen to cause the FST ones, only files made for the purpose:
//! - a signal width or alias number in the compressed hierarchy (needs a check in `wellen`)
//! - one signal's compressed data
//! - a file wrapped in a whole-file gzip section
//! - `.ghw` files, whose reader has the same problem and which this doesn't look at

use std::fs::File;
use std::io::{self, BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;

const HEADER: u8 = 0;
const VC_DATA: u8 = 1;
const BLACKOUT: u8 = 2;
const GEOMETRY: u8 = 3;
const HIERARCHY_GZIP: u8 = 4;
const VC_DATA_ALIAS: u8 = 5;
const HIERARCHY_LZ4: u8 = 6;
const HIERARCHY_LZ4_DUO: u8 = 7;
const VC_DATA_ALIAS2: u8 = 8;
const SKIP: u8 = 255;

const HEADER_LENGTH: u64 = 329;
/// Smallest value-change section: 32-byte header, three frame sizes, the signal count and
/// packing type, the chain length, and the 24-byte time table trailer.
const MIN_VC_LENGTH: u64 = 32 + 3 + 2 + 8 + 24;

/// Most that one compressed byte can expand to.
const DEFLATE_RATIO: u64 = 1032;
const LZ4_RATIO: u64 = 255;
/// Most that LZ4 can compress in one go.
const LZ4_MAX_INPUT: u64 = 0x7e00_0000;

const DAMAGED: &str = "the file is damaged or incomplete";

struct Section {
    kind: u8,
    /// Offset of the section's length field, which its length counts from.
    start: u64,
    length: u64,
}

/// Returns an error if `path` is an FST file with sizes that can't be right. Files in other
/// formats pass.
pub fn check(path: &Path) -> Result<(), String> {
    let result = File::open(path).and_then(|f| {
        let len = f.metadata()?.len();
        check_sections(&mut BufReader::new(f), len)
    });
    map_check_result(result)
}

/// Returns an error if `bytes` is an FST buffer with sizes that can't be right.
pub fn check_bytes(bytes: &[u8]) -> Result<(), String> {
    let mut cursor = io::Cursor::new(bytes);
    map_check_result(check_sections(&mut cursor, bytes.len() as u64))
}

fn map_check_result(result: io::Result<()>) -> Result<(), String> {
    result.map_err(|e| match e.kind() {
        // The file ended inside a section, or a size didn't add up.
        ErrorKind::UnexpectedEof | ErrorKind::InvalidData => DAMAGED.to_string(),
        _ => e.to_string(),
    })
}

fn check_sections(r: &mut (impl Read + Seek), file_len: u64) -> io::Result<()> {
    if file_len == 0 {
        return Ok(());
    }
    match read_u8(r)? {
        HEADER => {}
        // FST section types that can't come first. No text format starts with these bytes.
        VC_DATA..=VC_DATA_ALIAS2 | SKIP => return bad(),
        _ => return Ok(()),
    }

    let mut sections = Vec::new();
    let mut kind = HEADER;
    let mut start = 1;
    while start < file_len {
        let length = read_u64(r)?;
        if kind == SKIP && (length == 0 || (length > file_len - start && length <= i64::MAX as u64)) {
            // An unfinished section, left by a simulation that is still running or was killed.
            // `fst-reader` stops here too.
            break;
        }
        if length < 8 || length > file_len - start || (kind == HEADER && length != HEADER_LENGTH) {
            return bad();
        }
        sections.push(Section { kind, start, length });
        let next = start + length;
        if next >= file_len {
            break;
        }
        r.seek(SeekFrom::Start(next))?;
        kind = read_u8(r)?;
        if kind > VC_DATA_ALIAS2 && kind != SKIP {
            break; // `fst-reader` reports unknown sections itself.
        }
        start = next + 1;
    }

    // The geometry section comes after the data but says how many signals there are.
    let mut signals = None;
    for s in sections.iter().filter(|s| s.kind == GEOMETRY) {
        signals = Some(check_geometry(r, s)?);
    }
    // Without one the count comes from a separate hierarchy file, so only rule out the absurd.
    let signals = signals.unwrap_or(1 << 26);

    for s in &sections {
        match s.kind {
            VC_DATA | VC_DATA_ALIAS | VC_DATA_ALIAS2 => check_value_changes(r, s, signals)?,
            BLACKOUT => check_blackout(r, s)?,
            HIERARCHY_GZIP | HIERARCHY_LZ4 | HIERARCHY_LZ4_DUO => check_hierarchy(r, s)?,
            _ => {}
        }
    }
    Ok(())
}

/// Returns the number of signals.
fn check_geometry(r: &mut (impl Read + Seek), s: &Section) -> io::Result<u64> {
    ensure(s.length >= 24)?;
    r.seek(SeekFrom::Start(s.start + 8))?;
    let uncompressed = read_u64(r)?;
    let signals = read_u64(r)?;
    ensure(expands_to(s.length - 24, uncompressed, DEFLATE_RATIO))?;
    ensure(signals <= uncompressed)?; // at least one byte each
    Ok(signals)
}

fn check_blackout(r: &mut (impl Read + Seek), s: &Section) -> io::Result<()> {
    r.seek(SeekFrom::Start(s.start + 8))?;
    let count = read_varint(r)?;
    ensure(count <= (s.length - 8) / 2) // at least two bytes each
}

fn check_hierarchy(r: &mut (impl Read + Seek), s: &Section) -> io::Result<()> {
    ensure(s.length >= 16)?;
    r.seek(SeekFrom::Start(s.start + 8))?;
    let uncompressed = read_u64(r)?;
    let compressed = s.length - 16;
    match s.kind {
        HIERARCHY_GZIP => ensure(compressed >= 10 && expands_to(compressed, uncompressed, DEFLATE_RATIO)),
        HIERARCHY_LZ4 => {
            ensure(uncompressed <= LZ4_MAX_INPUT && expands_to(compressed, uncompressed, LZ4_RATIO))
        }
        _ => {
            // Compressed twice.
            let once = read_varint(r)?;
            ensure(once <= 1 << 31 && uncompressed <= LZ4_MAX_INPUT)?;
            ensure(expands_to(compressed, once, LZ4_RATIO) && expands_to(once, uncompressed, LZ4_RATIO))
        }
    }
}

fn check_value_changes(r: &mut (impl Read + Seek), s: &Section, signals: u64) -> io::Result<()> {
    ensure(s.length >= MIN_VC_LENGTH)?;
    let end = s.start + s.length;

    // Time table: its sizes are the section's last 24 bytes.
    r.seek(SeekFrom::Start(end - 24))?;
    let uncompressed = read_u64(r)?;
    let compressed = read_u64(r)?;
    let times = read_u64(r)?;
    ensure(compressed <= s.length - MIN_VC_LENGTH)?;
    ensure(expands_to(compressed, uncompressed, DEFLATE_RATIO))?;
    ensure(times <= uncompressed)?; // at least one byte each
    let chain_length_at = end - 24 - compressed - 8;

    // Frame: every signal's value at the start of the section.
    r.seek(SeekFrom::Start(s.start + 32))?;
    let uncompressed = read_varint(r)?;
    let compressed = read_varint(r)?;
    read_varint(r)?; // signal count, which nothing is allocated from
    let frame_at = r.stream_position()?;
    ensure(frame_at <= chain_length_at && compressed <= chain_length_at - frame_at)?;
    ensure(expands_to(compressed, uncompressed, DEFLATE_RATIO))?;

    // Value changes, then the chain: a table of where each signal's changes start.
    r.seek(SeekFrom::Start(frame_at + compressed))?;
    // The reader copes with a count that's a bit off, so only limit how much it allocates.
    ensure(read_varint(r)? <= signals.max(1 << 20))?;
    let changes_at = r.stream_position()?;
    r.seek(SeekFrom::Start(chain_length_at))?;
    let chain_length = read_u64(r)?;
    ensure(changes_at <= chain_length_at && chain_length <= chain_length_at - changes_at)?;

    if s.kind != VC_DATA_ALIAS2 {
        // In this encoding one number can stand for any count of unchanged signals, and the
        // reader adds a table entry for each.
        r.seek(SeekFrom::Start(chain_length_at - chain_length))?;
        let mut chain = r.take(chain_length);
        let mut entries = 0u64;
        while chain.limit() > 0 {
            entries += match read_varint(&mut chain)? {
                0 => {
                    read_varint(&mut chain)?;
                    1
                }
                v if v & 1 == 1 => 1,
                v => v >> 1,
            };
            ensure(entries <= signals * 2 + 1024)?;
        }
    }
    Ok(())
}

/// Whether `compressed` bytes could hold `uncompressed` bytes of data.
fn expands_to(compressed: u64, uncompressed: u64, ratio: u64) -> bool {
    uncompressed <= compressed.saturating_mul(ratio).saturating_add(1024)
}

fn bad<T>() -> io::Result<T> {
    Err(ErrorKind::InvalidData.into())
}

fn ensure(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        bad()
    }
}

fn read_u8(r: &mut impl Read) -> io::Result<u8> {
    let mut b = [0];
    r.read_exact(&mut b)?;
    Ok(b[0])
}

fn read_u64(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_be_bytes(b))
}

/// LEB128, as FST stores small numbers: seven bits per byte, lowest first.
fn read_varint(r: &mut impl Read) -> io::Result<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let b = read_u8(r)?;
        value |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok(value);
        }
    }
    bad()
}
