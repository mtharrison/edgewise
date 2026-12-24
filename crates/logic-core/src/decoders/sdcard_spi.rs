//! Clean-room MIT SD Card (SPI mode) stacked protocol decoder.
//!
//! Implemented strictly from the public SD Specifications Part 1: Physical Layer
//! Simplified Specification (Section 7 — SPI Mode).
//!
//! Stacks directly onto Edgewise's native `spi` decoder (`input_protocol = "spi"`).
//! Decodes:
//! - 6-byte command tokens (`0x40 | cmd`, 32-bit arg, CRC7 + end bit) including
//!   standard `CMD*` and `CMD55`-prefixed `ACMD*` command names.
//! - CRC-7 (`x^7 + x^3 + 1`, poly `0x09`) verification (mandatory on CMD0, CMD8,
//!   and when enabled via CMD59; marked ignored otherwise in SPI mode).
//! - R1, R1b (with busy tracking), R2 (2-byte status), R3 (OCR), and R7 (interface
//!   condition) responses.
//! - Data block tokens (`0xFE` single/read/write, `0xFC` multi-block write, `0xFD`
//!   stop transmission), Data Error tokens, Data Response tokens (`0x05` accepted,
//!   `0x0B` CRC error, `0x0D` write error), busy waits, and CRC-16-CCITT (`0x1021`)
//!   payload verification.

use super::{class, Annotation, ProtocolFrame};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SdCardSpiConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u32>,
    /// Initial data block length in bytes (default 512; dynamically updated by CMD16).
    pub block_len: u32,
}

impl Default for SdCardSpiConfig {
    fn default() -> Self {
        SdCardSpiConfig {
            parent_id: None,
            block_len: 512,
        }
    }
}

/// SD CRC-7 (polynomial x^7 + x^3 + 1 = 0x09, MSB-first, init 0).
pub(crate) fn crc7_bytes(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in data {
        for bit in (0..8).rev() {
            let b = (byte >> bit) & 1;
            let inv = b ^ ((crc >> 6) & 1);
            crc = (crc << 1) & 0x7F;
            if inv != 0 {
                crc ^= 0x09;
            }
        }
    }
    crc
}

/// SD CRC-16-CCITT (polynomial x^16 + x^12 + x^5 + 1 = 0x1021, MSB-first, init 0x0000).
pub(crate) fn crc16_sd(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn cmd_name(cmd: u8, is_acmd: bool) -> &'static str {
    if is_acmd {
        match cmd {
            13 => "SD_STATUS",
            22 => "SEND_NUM_WR_BLOCKS",
            23 => "SET_WR_BLK_ERASE_COUNT",
            41 => "SD_SEND_OP_COND",
            42 => "SET_CLR_CARD_DETECT",
            51 => "SEND_SCR",
            _ => "ACMD",
        }
    } else {
        match cmd {
            0 => "GO_IDLE_STATE",
            1 => "SEND_OP_COND",
            6 => "SWITCH_FUNC",
            8 => "SEND_IF_COND",
            9 => "SEND_CSD",
            10 => "SEND_CID",
            12 => "STOP_TRANSMISSION",
            13 => "SEND_STATUS",
            16 => "SET_BLOCKLEN",
            17 => "READ_SINGLE_BLOCK",
            18 => "READ_MULTIPLE_BLOCK",
            24 => "WRITE_BLOCK",
            25 => "WRITE_MULTIPLE_BLOCK",
            27 => "PROGRAM_CSD",
            28 => "SET_WRITE_PROT",
            29 => "CLR_WRITE_PROT",
            30 => "SEND_WRITE_PROT",
            32 => "ERASE_WR_BLK_START_ADDR",
            33 => "ERASE_WR_BLK_END_ADDR",
            38 => "ERASE",
            42 => "LOCK_UNLOCK",
            55 => "APP_CMD",
            56 => "GEN_CMD",
            58 => "READ_OCR",
            59 => "CRC_ON_OFF",
            _ => "CMD",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RespKind {
    R1,
    R1b,
    R2,
    R3,
    R7,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DataDir {
    None,
    ReadSingle(usize),
    ReadMulti(usize),
    WriteSingle(usize),
    WriteMulti(usize),
}

fn response_kind(cmd: u8, is_acmd: bool) -> RespKind {
    if is_acmd {
        match cmd {
            13 => RespKind::R2,
            _ => RespKind::R1,
        }
    } else {
        match cmd {
            12 | 28 | 29 | 38 => RespKind::R1b,
            13 => RespKind::R2,
            58 => RespKind::R3,
            8 => RespKind::R7,
            _ => RespKind::R1,
        }
    }
}

fn data_direction(cmd: u8, is_acmd: bool, block_len: usize) -> DataDir {
    if is_acmd {
        match cmd {
            13 => DataDir::ReadSingle(64),
            22 => DataDir::ReadSingle(4),
            51 => DataDir::ReadSingle(8),
            _ => DataDir::None,
        }
    } else {
        match cmd {
            6 => DataDir::ReadSingle(64),
            9 | 10 => DataDir::ReadSingle(16),
            17 => DataDir::ReadSingle(block_len),
            18 => DataDir::ReadMulti(block_len),
            24 => DataDir::WriteSingle(block_len),
            25 => DataDir::WriteMulti(block_len),
            27 => DataDir::WriteSingle(16),
            30 => DataDir::ReadSingle(4),
            42 => DataDir::WriteSingle(block_len),
            _ => DataDir::None,
        }
    }
}

fn format_r1_flags(r1: u8) -> (String, bool) {
    if r1 == 0 {
        return ("OK".into(), false);
    }
    let mut flags = Vec::new();
    let has_err = (r1 & 0x7C) != 0;
    if (r1 & 0x01) != 0 {
        flags.push("Idle");
    }
    if (r1 & 0x02) != 0 {
        flags.push("EraseReset");
    }
    if (r1 & 0x04) != 0 {
        flags.push("IllegalCmd");
    }
    if (r1 & 0x08) != 0 {
        flags.push("CrcErr");
    }
    if (r1 & 0x10) != 0 {
        flags.push("EraseSeqErr");
    }
    if (r1 & 0x20) != 0 {
        flags.push("AddrErr");
    }
    if (r1 & 0x40) != 0 {
        flags.push("ParamErr");
    }
    (flags.join("|"), has_err)
}

fn format_r2_second_byte(b2: u8) -> String {
    if b2 == 0 {
        return "None".into();
    }
    let mut flags = Vec::new();
    if (b2 & 0x01) != 0 {
        flags.push("Locked");
    }
    if (b2 & 0x02) != 0 {
        flags.push("WpEraseSkip");
    }
    if (b2 & 0x04) != 0 {
        flags.push("Error");
    }
    if (b2 & 0x08) != 0 {
        flags.push("CcErr");
    }
    if (b2 & 0x10) != 0 {
        flags.push("EccFail");
    }
    if (b2 & 0x20) != 0 {
        flags.push("WpViolation");
    }
    if (b2 & 0x40) != 0 {
        flags.push("EraseParam");
    }
    if (b2 & 0x80) != 0 {
        flags.push("OutOfRange");
    }
    flags.join("|")
}

fn format_data_preview(bytes: &[u8]) -> String {
    let head = bytes.len().min(16);
    let ascii_count = bytes[..head]
        .iter()
        .filter(|&&b| (0x20..=0x7E).contains(&b))
        .count();
    if ascii_count >= 4 {
        let mut s = String::new();
        for &b in bytes.iter().take(24) {
            if (0x20..=0x7E).contains(&b) {
                s.push(b as char);
            } else if b == 0 {
                break;
            } else {
                s.push('.');
            }
        }
        if !s.is_empty() {
            return format!("\"{s}\"");
        }
    }
    let hex = bytes[..bytes.len().min(12)]
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    if bytes.len() > 12 {
        format!("{hex} …")
    } else {
        hex
    }
}

#[derive(Clone, Copy)]
struct SpiByte {
    start: u64,
    end: u64,
    mosi: u8,
    miso: u8,
}

enum State {
    WaitCmd,
    CollectCmd {
        buf: Vec<SpiByte>,
    },
    WaitResp {
        cmd: u8,
        is_acmd: bool,
        kind: RespKind,
        data_dir: DataDir,
        skip_stuff: bool,
        waited: usize,
    },
    CollectRespTail {
        r1: SpiByte,
        kind: RespKind,
        data_dir: DataDir,
        need: usize,
        tail: Vec<SpiByte>,
    },
    BusyWait {
        start: u64,
        end: u64,
        count: usize,
        next_after: Option<DataDir>,
    },
    WaitReadToken {
        len: usize,
        multi: bool,
    },
    CollectReadBlock {
        token_start: u64,
        len: usize,
        multi: bool,
        data: Vec<SpiByte>,
        crc: Vec<SpiByte>,
    },
    WaitWriteToken {
        len: usize,
        multi: bool,
    },
    CollectWriteBlock {
        token_start: u64,
        len: usize,
        multi: bool,
        data: Vec<SpiByte>,
        crc: Vec<SpiByte>,
    },
    WaitDataResp {
        multi: bool,
        len: usize,
        waited: usize,
    },
}

fn finish_busy(start: u64, end: u64, count: usize, rows: &mut [Vec<Annotation>]) {
    if count > 0 {
        rows[1].push(Annotation {
            start,
            end,
            row: 1,
            class: class::CONTROL,
            text: format!("Card Busy ({count} byte{})", if count == 1 { "" } else { "s" }),
        });
    }
}

pub fn decode_stacked(
    c: &SdCardSpiConfig,
    parent_frames: &[ProtocolFrame],
    cancel: &AtomicBool,
    rows: &mut [Vec<Annotation>],
    _out_frames: &mut Vec<ProtocolFrame>,
) {
    let mut state = State::WaitCmd;
    let mut block_len = (c.block_len as usize).clamp(1, 4096);
    let mut app_cmd = false;
    let mut crc_enabled = false;
    let mut cs_seen = false;
    let mut cs_active = true;

    for (idx, frame) in parent_frames.iter().enumerate() {
        if idx % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(tag) = frame.data.get(0).and_then(|v| v.as_str()) else {
            continue;
        };

        match tag {
            "CS-CHANGE" => {
                if let Some(new_cs) = frame.data.get(2).and_then(|v| v.as_u64()) {
                    cs_seen = true;
                    if new_cs != 0 {
                        if let State::BusyWait { start, end, count, .. } = state {
                            finish_busy(start, end, count, rows);
                        }
                        state = State::WaitCmd;
                        cs_active = false;
                    } else {
                        cs_active = true;
                    }
                }
            }
            "DATA" => {
                if cs_seen && !cs_active {
                    continue;
                }
                let mosi = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0xFF) as u8;
                let miso = frame.data.get(2).and_then(|v| v.as_u64()).unwrap_or(0xFF) as u8;
                let b = SpiByte { start: frame.start, end: frame.end, mosi, miso };

                // Allow re-entry when a state transitions directly into a new command token.
                let mut pending = Some(b);
                while let Some(cur) = pending.take() {
                    match &mut state {
                        State::WaitCmd => {
                            if (cur.mosi & 0xC0) == 0x40 {
                                state = State::CollectCmd { buf: vec![cur] };
                            }
                        }
                        State::CollectCmd { buf } => {
                            buf.push(cur);
                            if buf.len() == 6 {
                                let raw = [
                                    buf[0].mosi,
                                    buf[1].mosi,
                                    buf[2].mosi,
                                    buf[3].mosi,
                                    buf[4].mosi,
                                    buf[5].mosi,
                                ];
                                let cmd_idx = raw[0] & 0x3F;
                                let arg = u32::from_be_bytes([raw[1], raw[2], raw[3], raw[4]]);
                                let got_crc7 = raw[5] >> 1;
                                let end_bit = raw[5] & 1;
                                let calc_crc7 = crc7_bytes(&raw[..5]);

                                let is_acmd = app_cmd;
                                app_cmd = cmd_idx == 55;
                                if !is_acmd && cmd_idx == 16 && arg >= 1 && arg <= 4096 {
                                    block_len = arg as usize;
                                }
                                if !is_acmd && cmd_idx == 59 {
                                    crc_enabled = (arg & 1) != 0;
                                }

                                let prefix = if is_acmd { "ACMD" } else { "CMD" };
                                let cname = cmd_name(cmd_idx, is_acmd);
                                let crc_mandatory = (!is_acmd && (cmd_idx == 0 || cmd_idx == 8)) || crc_enabled;
                                let crc_ok = got_crc7 == calc_crc7;
                                let crc_err = crc_mandatory && !crc_ok;

                                let cmd_start = buf[0].start;
                                let cmd_end = buf[5].end;
                                rows[0].push(Annotation {
                                    start: cmd_start,
                                    end: cmd_end,
                                    row: 0,
                                    class: if crc_err || end_bit == 0 {
                                        class::ERROR
                                    } else {
                                        class::CONTROL
                                    },
                                    text: format!("{prefix}{cmd_idx} {cname} (arg 0x{arg:08X})"),
                                });
                                rows[2].push(Annotation {
                                    start: buf[0].start,
                                    end: buf[0].end,
                                    row: 2,
                                    class: class::CONTROL,
                                    text: format!("{prefix}{cmd_idx} (0x{:02X})", raw[0]),
                                });
                                rows[2].push(Annotation {
                                    start: buf[1].start,
                                    end: buf[4].end,
                                    row: 2,
                                    class: class::ADDRESS,
                                    text: format!("Arg: 0x{arg:08X}"),
                                });
                                let (crc_cls, crc_txt) = if crc_ok {
                                    (class::ACK, format!("CRC7: 0x{got_crc7:02X} (OK)"))
                                } else if crc_mandatory {
                                    (class::ERROR, format!("CRC7: 0x{got_crc7:02X} (ERR, exp 0x{calc_crc7:02X})"))
                                } else {
                                    (class::DATA, format!("CRC7: 0x{got_crc7:02X} (ignored)"))
                                };
                                rows[2].push(Annotation {
                                    start: buf[5].start,
                                    end: buf[5].end,
                                    row: 2,
                                    class: if end_bit == 0 { class::ERROR } else { crc_cls },
                                    text: if end_bit == 0 {
                                        format!("{crc_txt} [bad stop bit]")
                                    } else {
                                        crc_txt
                                    },
                                });

                                let kind = response_kind(cmd_idx, is_acmd);
                                let data_dir = data_direction(cmd_idx, is_acmd, block_len);
                                state = State::WaitResp {
                                    cmd: cmd_idx,
                                    is_acmd,
                                    kind,
                                    data_dir,
                                    skip_stuff: !is_acmd && cmd_idx == 12,
                                    waited: 0,
                                };
                            }
                        }
                        State::WaitResp { cmd, is_acmd, kind, data_dir, skip_stuff, waited } => {
                            if *skip_stuff {
                                *skip_stuff = false;
                                continue;
                            }
                            if (cur.miso & 0x80) == 0 {
                                let kind = *kind;
                                let data_dir = *data_dir;
                                let _ = (*cmd, *is_acmd);
                                let tail_need = match kind {
                                    RespKind::R1 | RespKind::R1b => 0,
                                    RespKind::R2 => 1,
                                    RespKind::R3 | RespKind::R7 => 4,
                                };
                                if tail_need == 0 {
                                    let (flag_str, has_err) = format_r1_flags(cur.miso);
                                    let rname = if kind == RespKind::R1b { "R1b" } else { "R1" };
                                    rows[1].push(Annotation {
                                        start: cur.start,
                                        end: cur.end,
                                        row: 1,
                                        class: if has_err { class::ERROR } else { class::ACK },
                                        text: format!("{rname}: 0x{:02X} ({flag_str})", cur.miso),
                                    });
                                    if has_err {
                                        state = State::WaitCmd;
                                    } else if kind == RespKind::R1b {
                                        state = State::BusyWait {
                                            start: cur.end,
                                            end: cur.end,
                                            count: 0,
                                            next_after: None,
                                        };
                                    } else {
                                        state = match data_dir {
                                            DataDir::None => State::WaitCmd,
                                            DataDir::ReadSingle(len) => State::WaitReadToken { len, multi: false },
                                            DataDir::ReadMulti(len) => State::WaitReadToken { len, multi: true },
                                            DataDir::WriteSingle(len) => State::WaitWriteToken { len, multi: false },
                                            DataDir::WriteMulti(len) => State::WaitWriteToken { len, multi: true },
                                        };
                                    }
                                } else {
                                    state = State::CollectRespTail {
                                        r1: cur,
                                        kind,
                                        data_dir,
                                        need: tail_need,
                                        tail: Vec::with_capacity(tail_need),
                                    };
                                }
                            } else {
                                *waited += 1;
                                if *waited > 16 {
                                    state = State::WaitCmd;
                                    if (cur.mosi & 0xC0) == 0x40 {
                                        pending = Some(cur);
                                    }
                                }
                            }
                        }
                        State::CollectRespTail { r1, kind, data_dir, need, tail } => {
                            tail.push(cur);
                            if tail.len() == *need {
                                let r1_val = r1.miso;
                                let r_start = r1.start;
                                let r_end = tail.last().unwrap().end;
                                let (r1_str, has_err) = format_r1_flags(r1_val);
                                let kind = *kind;
                                let data_dir = *data_dir;

                                match kind {
                                    RespKind::R2 => {
                                        let b2 = tail[0].miso;
                                        let b2_str = format_r2_second_byte(b2);
                                        rows[1].push(Annotation {
                                            start: r_start,
                                            end: r_end,
                                            row: 1,
                                            class: if has_err || b2 != 0 { class::WARN } else { class::ACK },
                                            text: format!("R2: 0x{r1_val:02X} 0x{b2:02X} ({r1_str}; {b2_str})"),
                                        });
                                    }
                                    RespKind::R3 => {
                                        let ocr = u32::from_be_bytes([
                                            tail[0].miso,
                                            tail[1].miso,
                                            tail[2].miso,
                                            tail[3].miso,
                                        ]);
                                        let ready = (ocr >> 31) & 1;
                                        let ccs = (ocr >> 30) & 1;
                                        let cap = if ccs != 0 { "SDHC/SDXC" } else { "SDSC" };
                                        rows[1].push(Annotation {
                                            start: r_start,
                                            end: r_end,
                                            row: 1,
                                            class: if has_err { class::ERROR } else { class::ACK },
                                            text: format!(
                                                "R3: R1=0x{r1_val:02X} ({r1_str}), OCR=0x{ocr:08X} ({}, {cap})",
                                                if ready != 0 { "Ready" } else { "Busy" }
                                            ),
                                        });
                                        rows[2].push(Annotation {
                                            start: tail[0].start,
                                            end: r_end,
                                            row: 2,
                                            class: class::DATA,
                                            text: format!("OCR: 0x{ocr:08X} (PowerUp={ready}, CCS={ccs})"),
                                        });
                                    }
                                    RespKind::R7 => {
                                        let v = u32::from_be_bytes([
                                            tail[0].miso,
                                            tail[1].miso,
                                            tail[2].miso,
                                            tail[3].miso,
                                        ]);
                                        let volt = (v >> 8) & 0x0F;
                                        let check = v & 0xFF;
                                        let volt_s = if volt == 0x01 { "2.7-3.6V" } else { "Other" };
                                        rows[1].push(Annotation {
                                            start: r_start,
                                            end: r_end,
                                            row: 1,
                                            class: if has_err { class::ERROR } else { class::ACK },
                                            text: format!(
                                                "R7: R1=0x{r1_val:02X} ({r1_str}), 0x{v:08X} ({volt_s}, echo 0x{check:02X})"
                                            ),
                                        });
                                    }
                                    _ => {}
                                }

                                state = if has_err {
                                    State::WaitCmd
                                } else {
                                    match data_dir {
                                        DataDir::None => State::WaitCmd,
                                        DataDir::ReadSingle(len) => State::WaitReadToken { len, multi: false },
                                        DataDir::ReadMulti(len) => State::WaitReadToken { len, multi: true },
                                        DataDir::WriteSingle(len) => State::WaitWriteToken { len, multi: false },
                                        DataDir::WriteMulti(len) => State::WaitWriteToken { len, multi: true },
                                    }
                                };
                            }
                        }
                        State::BusyWait { start, end, count, next_after } => {
                            if cur.miso == 0x00 {
                                if *count == 0 {
                                    *start = cur.start;
                                }
                                *end = cur.end;
                                *count += 1;
                            } else {
                                let next = *next_after;
                                finish_busy(*start, *end, *count, rows);
                                state = match next {
                                    Some(DataDir::WriteMulti(len)) => State::WaitWriteToken { len, multi: true },
                                    _ => State::WaitCmd,
                                };
                                if matches!(state, State::WaitCmd) && (cur.mosi & 0xC0) == 0x40 {
                                    pending = Some(cur);
                                } else if matches!(state, State::WaitWriteToken { .. }) && cur.mosi != 0xFF {
                                    pending = Some(cur);
                                }
                            }
                        }
                        State::WaitReadToken { len, multi } => {
                            // During multi-block read, host may send CMD12 (0x4C) to stop!
                            if *multi && (cur.mosi & 0xC0) == 0x40 && (cur.mosi & 0x3F) == 12 {
                                state = State::WaitCmd;
                                pending = Some(cur);
                                continue;
                            }
                            if cur.miso == 0xFE {
                                let len = *len;
                                let multi = *multi;
                                rows[2].push(Annotation {
                                    start: cur.start,
                                    end: cur.end,
                                    row: 2,
                                    class: class::CONTROL,
                                    text: "Start Block Token (0xFE)".into(),
                                });
                                state = State::CollectReadBlock {
                                    token_start: cur.start,
                                    len,
                                    multi,
                                    data: Vec::with_capacity(len),
                                    crc: Vec::with_capacity(2),
                                };
                            } else if cur.miso != 0xFF && (cur.miso & 0xF0) == 0x00 {
                                rows[1].push(Annotation {
                                    start: cur.start,
                                    end: cur.end,
                                    row: 1,
                                    class: class::ERROR,
                                    text: format!("Data Error Token: 0x{:02X}", cur.miso),
                                });
                                state = State::WaitCmd;
                            }
                        }
                        State::CollectReadBlock { token_start, len, multi, data, crc } => {
                            if data.len() < *len {
                                data.push(cur);
                            } else {
                                crc.push(cur);
                                if crc.len() == 2 {
                                    let payload: Vec<u8> = data.iter().map(|x| x.miso).collect();
                                    let got_crc = u16::from_be_bytes([crc[0].miso, crc[1].miso]);
                                    let calc_crc = crc16_sd(&payload);
                                    let crc_ok = got_crc == calc_crc;
                                    let blk_start = *token_start;
                                    let blk_end = crc[1].end;
                                    let preview = format_data_preview(&payload);

                                    rows[0].push(Annotation {
                                        start: blk_start,
                                        end: blk_end,
                                        row: 0,
                                        class: if crc_ok { class::DATA } else { class::ERROR },
                                        text: format!(
                                            "Read Block ({}B): {preview} (CRC16 0x{got_crc:04X} {})",
                                            payload.len(),
                                            if crc_ok { "OK" } else { "ERR" }
                                        ),
                                    });
                                    if !data.is_empty() {
                                        rows[2].push(Annotation {
                                            start: data[0].start,
                                            end: data.last().unwrap().end,
                                            row: 2,
                                            class: class::DATA,
                                            text: format!("Payload ({}B): {preview}", payload.len()),
                                        });
                                    }
                                    rows[2].push(Annotation {
                                        start: crc[0].start,
                                        end: crc[1].end,
                                        row: 2,
                                        class: if crc_ok { class::ACK } else { class::ERROR },
                                        text: if crc_ok {
                                            format!("CRC16: 0x{got_crc:04X} (OK)")
                                        } else {
                                            format!("CRC16: 0x{got_crc:04X} (ERR, exp 0x{calc_crc:04X})")
                                        },
                                    });

                                    let len = *len;
                                    let multi = *multi;
                                    state = if multi {
                                        State::WaitReadToken { len, multi: true }
                                    } else {
                                        State::WaitCmd
                                    };
                                }
                            }
                        }
                        State::WaitWriteToken { len, multi } => {
                            let expected_start = if *multi { 0xFC } else { 0xFE };
                            if cur.mosi == expected_start {
                                let len = *len;
                                let multi = *multi;
                                rows[2].push(Annotation {
                                    start: cur.start,
                                    end: cur.end,
                                    row: 2,
                                    class: class::CONTROL,
                                    text: if multi {
                                        "Multi-Write Token (0xFC)".into()
                                    } else {
                                        "Start Block Token (0xFE)".into()
                                    },
                                });
                                state = State::CollectWriteBlock {
                                    token_start: cur.start,
                                    len,
                                    multi,
                                    data: Vec::with_capacity(len),
                                    crc: Vec::with_capacity(2),
                                };
                            } else if *multi && cur.mosi == 0xFD {
                                rows[0].push(Annotation {
                                    start: cur.start,
                                    end: cur.end,
                                    row: 0,
                                    class: class::CONTROL,
                                    text: "Stop Tran Token (0xFD)".into(),
                                });
                                state = State::BusyWait {
                                    start: cur.end,
                                    end: cur.end,
                                    count: 0,
                                    next_after: None,
                                };
                            }
                        }
                        State::CollectWriteBlock { token_start, len, multi, data, crc } => {
                            if data.len() < *len {
                                data.push(cur);
                            } else {
                                crc.push(cur);
                                if crc.len() == 2 {
                                    let payload: Vec<u8> = data.iter().map(|x| x.mosi).collect();
                                    let got_crc = u16::from_be_bytes([crc[0].mosi, crc[1].mosi]);
                                    let calc_crc = crc16_sd(&payload);
                                    let crc_ok = got_crc == calc_crc;
                                    let is_dummy = !crc_enabled && (got_crc == 0xFFFF || got_crc == 0x0000);
                                    let blk_start = *token_start;
                                    let blk_end = crc[1].end;
                                    let preview = format_data_preview(&payload);

                                    let crc_tag = if crc_ok {
                                        "OK"
                                    } else if is_dummy {
                                        "dummy"
                                    } else {
                                        "ERR"
                                    };
                                    rows[0].push(Annotation {
                                        start: blk_start,
                                        end: blk_end,
                                        row: 0,
                                        class: if crc_ok || is_dummy { class::DATA } else { class::ERROR },
                                        text: format!(
                                            "Write Block ({}B): {preview} (CRC16 0x{got_crc:04X} {crc_tag})",
                                            payload.len()
                                        ),
                                    });
                                    if !data.is_empty() {
                                        rows[2].push(Annotation {
                                            start: data[0].start,
                                            end: data.last().unwrap().end,
                                            row: 2,
                                            class: class::DATA,
                                            text: format!("Payload ({}B): {preview}", payload.len()),
                                        });
                                    }
                                    rows[2].push(Annotation {
                                        start: crc[0].start,
                                        end: crc[1].end,
                                        row: 2,
                                        class: if crc_ok {
                                            class::ACK
                                        } else if is_dummy {
                                            class::CONTROL
                                        } else {
                                            class::ERROR
                                        },
                                        text: if crc_ok {
                                            format!("CRC16: 0x{got_crc:04X} (OK)")
                                        } else if is_dummy {
                                            format!("CRC16: 0x{got_crc:04X} (dummy)")
                                        } else {
                                            format!("CRC16: 0x{got_crc:04X} (ERR, exp 0x{calc_crc:04X})")
                                        },
                                    });

                                    let len = *len;
                                    let multi = *multi;
                                    state = State::WaitDataResp { multi, len, waited: 0 };
                                }
                            }
                        }
                        State::WaitDataResp { multi, len, waited } => {
                            if cur.miso != 0xFF {
                                let status = (cur.miso >> 1) & 0x07;
                                let (cls, label) = match status {
                                    0b010 => (class::ACK, "Data Accepted"),
                                    0b101 => (class::ERROR, "Data Rejected (CRC Error)"),
                                    0b110 => (class::ERROR, "Data Rejected (Write Error)"),
                                    _ => (class::WARN, "Unknown Data Response"),
                                };
                                rows[1].push(Annotation {
                                    start: cur.start,
                                    end: cur.end,
                                    row: 1,
                                    class: cls,
                                    text: format!("Data Resp (0x{:02X}): {label}", cur.miso),
                                });
                                let next_after = if *multi && status == 0b010 {
                                    Some(DataDir::WriteMulti(*len))
                                } else {
                                    None
                                };
                                state = State::BusyWait {
                                    start: cur.end,
                                    end: cur.end,
                                    count: 0,
                                    next_after,
                                };
                            } else {
                                *waited += 1;
                                if *waited > 8 {
                                    state = State::WaitCmd;
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if let State::BusyWait { start, end, count, .. } = state {
        finish_busy(start, end, count, rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::spi::{self, SpiConfig};
    use crate::decoders::testutil::Builder;
    use serde_json::json;

    #[test]
    fn crc7_and_crc16_match_sd_spec_vectors() {
        // SD Spec: CMD0 (40 00 00 00 00) -> CRC7=0x4A, byte=0x95
        assert_eq!((crc7_bytes(&[0x40, 0x00, 0x00, 0x00, 0x00]) << 1) | 1, 0x95);
        // SD Spec: CMD8 (48 00 00 01 AA) -> CRC7=0x43, byte=0x87
        assert_eq!((crc7_bytes(&[0x48, 0x00, 0x00, 0x01, 0xAA]) << 1) | 1, 0x87);
        // SD Spec: 512 bytes of 0xFF -> CRC16 = 0x7FA1
        assert_eq!(crc16_sd(&[0xFF; 512]), 0x7FA1);
    }

    #[test]
    fn decodes_init_cmd0_cmd8_cmd55_acmd41_cmd58_and_cmd17_read() {
        let mut frames = vec![ProtocolFrame {
            start: 0,
            end: 0,
            data: json!(["CS-CHANGE", 1, 0]),
        }];
        let mut t = 10u64;
        let mut push = |mosi: u8, miso: u8| {
            frames.push(ProtocolFrame { start: t, end: t + 8, data: json!(["DATA", mosi, miso]) });
            t += 10;
        };

        // CMD0 -> R1 0x01 (Idle)
        for b in [0x40, 0x00, 0x00, 0x00, 0x00, 0x95] {
            push(b, 0xFF);
        }
        push(0xFF, 0xFF);
        push(0xFF, 0x01);

        // CMD8 (0x1AA) -> R7 (0x01, 0x00 0x00 0x01 0xAA)
        for b in [0x48, 0x00, 0x00, 0x01, 0xAA, 0x87] {
            push(b, 0xFF);
        }
        push(0xFF, 0x01);
        for b in [0x00, 0x00, 0x01, 0xAA] {
            push(0xFF, b);
        }

        // CMD55 -> R1 0x01, ACMD41 -> R1 0x00
        for b in [0x77, 0x00, 0x00, 0x00, 0x00, 0x65] {
            push(b, 0xFF);
        }
        push(0xFF, 0x01);
        for b in [0x69, 0x40, 0x00, 0x00, 0x00, 0x77] {
            push(b, 0xFF);
        }
        push(0xFF, 0x00);

        // CMD58 -> R3 (OCR = 0xC0FF8000 -> Ready, SDHC/SDXC)
        for b in [0x7A, 0x00, 0x00, 0x00, 0x00, 0xFD] {
            push(b, 0xFF);
        }
        push(0xFF, 0x00);
        for b in [0xC0, 0xFF, 0x80, 0x00] {
            push(0xFF, b);
        }

        // CMD16 SET_BLOCKLEN = 8
        for b in [0x50, 0x00, 0x00, 0x00, 0x08, 0x01] {
            push(b, 0xFF);
        }
        push(0xFF, 0x00);

        // CMD17 READ_SINGLE_BLOCK -> R1 0x00 -> 0xFE + "Edgewise" + CRC16
        for b in [0x51, 0x00, 0x00, 0x00, 0x0F, 0x01] {
            push(b, 0xFF);
        }
        push(0xFF, 0x00);
        push(0xFF, 0xFF);
        push(0xFF, 0xFE);
        let payload = *b"Edgewise";
        for b in payload {
            push(0xFF, b);
        }
        let crc = crc16_sd(&payload);
        push(0xFF, (crc >> 8) as u8);
        push(0xFF, (crc & 0xFF) as u8);

        frames.push(ProtocolFrame { start: t + 5, end: t + 5, data: json!(["CS-CHANGE", 0, 1]) });

        let mut rows = vec![Vec::new(), Vec::new(), Vec::new()];
        let mut out = Vec::new();
        decode_stacked(
            &SdCardSpiConfig { parent_id: Some(0), block_len: 512 },
            &frames,
            &AtomicBool::new(false),
            &mut rows,
            &mut out,
        );

        let cmds: Vec<&str> = rows[0].iter().map(|a| a.text.as_str()).collect();
        assert!(cmds[0].contains("CMD0 GO_IDLE_STATE"), "{cmds:?}");
        assert!(cmds[1].contains("CMD8 SEND_IF_COND") && cmds[1].contains("0x000001AA"), "{cmds:?}");
        assert!(cmds[2].contains("CMD55 APP_CMD"), "{cmds:?}");
        assert!(cmds[3].contains("ACMD41 SD_SEND_OP_COND"), "{cmds:?}");
        assert!(cmds[4].contains("CMD58 READ_OCR"), "{cmds:?}");
        assert!(cmds[5].contains("CMD16 SET_BLOCKLEN"), "{cmds:?}");
        assert!(cmds[6].contains("CMD17 READ_SINGLE_BLOCK"), "{cmds:?}");
        assert!(cmds[7].contains("Read Block (8B)") && cmds[7].contains("Edgewise") && cmds[7].contains("OK"), "{cmds:?}");

        let resps: Vec<&str> = rows[1].iter().map(|a| a.text.as_str()).collect();
        assert!(resps.iter().any(|r| r.contains("R7:") && r.contains("echo 0xAA")), "{resps:?}");
        assert!(resps.iter().any(|r| r.contains("R3:") && r.contains("SDHC/SDXC")), "{resps:?}");
    }

    #[test]
    fn stacked_spi_to_sdcard_spi_write_block_and_crc_errors() {
        // End-to-end digital SPI waveform -> spi::decode_with_frames -> sdcard_spi::decode_stacked
        // clk=0, mosi=1, miso=2, cs=3 (active low)
        let mut b = Builder::new(0b1110); // CS#=1, MISO=1, MOSI=1, CLK=0
        b.set(3, false); // CS# low
        b.hold(4);

        let send = |b: &mut Builder, mosi: u8, miso: u8| {
            for i in (0..8).rev() {
                b.set(1, ((mosi >> i) & 1) == 1);
                b.set(2, ((miso >> i) & 1) == 1);
                b.hold(2);
                b.set(0, true);
                b.hold(3);
                b.set(0, false);
                b.hold(2);
            }
        };

        // CMD0 with BAD CRC7 (0x01 instead of 0x95) -> must flag ERROR
        for byte in [0x40, 0x00, 0x00, 0x00, 0x00, 0x01] {
            send(&mut b, byte, 0xFF);
        }
        send(&mut b, 0xFF, 0x09); // R1 = Idle | CrcErr

        // CMD24 WRITE_BLOCK (block_len = 4 via config) -> R1 0x00 -> 0xFE + 4 bytes + CRC16 -> 0x05 + busy
        for byte in [0x58, 0x00, 0x00, 0x00, 0x01, 0x01] {
            send(&mut b, byte, 0xFF);
        }
        send(&mut b, 0xFF, 0x00);
        send(&mut b, 0xFE, 0xFF);
        let payload = [0xDE, 0xAD, 0xBE, 0xEF];
        for byte in payload {
            send(&mut b, byte, 0xFF);
        }
        let crc = crc16_sd(&payload);
        send(&mut b, (crc >> 8) as u8, 0xFF);
        send(&mut b, (crc & 0xFF) as u8, 0xFF);
        send(&mut b, 0xFF, 0x05); // Data Accepted
        send(&mut b, 0xFF, 0x00); // Busy
        send(&mut b, 0xFF, 0x00); // Busy
        send(&mut b, 0xFF, 0xFF); // Ready
        b.set(3, true);
        b.hold(10);

        let snap = b.snap(1_000_000);
        let spi_cfg = SpiConfig::default();
        let mut spi_frames = Vec::new();
        spi::decode_with_frames(&spi_cfg, &snap, &AtomicBool::new(false), &mut |_| {}, &mut |f| {
            spi_frames.push(f);
        });

        let mut rows = vec![Vec::new(), Vec::new(), Vec::new()];
        let mut out = Vec::new();
        decode_stacked(
            &SdCardSpiConfig { parent_id: Some(0), block_len: 4 },
            &spi_frames,
            &AtomicBool::new(false),
            &mut rows,
            &mut out,
        );

        assert_eq!(rows[0][0].class, class::ERROR); // CMD0 bad CRC7
        assert!(rows[2].iter().any(|a| a.class == class::ERROR && a.text.contains("CRC7")));
        assert!(rows[0].iter().any(|a| a.text.contains("CMD24 WRITE_BLOCK")));
        assert!(rows[0].iter().any(|a| a.text.contains("Write Block (4B)") && a.text.contains("OK")));
        assert!(rows[1].iter().any(|a| a.text.contains("Data Accepted")));
        assert!(rows[1].iter().any(|a| a.text.contains("Card Busy (2 bytes)")));
    }

    #[test]
    fn decodes_cmd9_csd_cmd18_multi_read_cmd12_cmd25_multi_write_and_r2() {
        let mut frames = vec![ProtocolFrame {
            start: 0,
            end: 0,
            data: json!(["CS-CHANGE", 1, 0]),
        }];
        let mut t = 10u64;
        let mut push = |mosi: u8, miso: u8| {
            frames.push(ProtocolFrame { start: t, end: t + 8, data: json!(["DATA", mosi, miso]) });
            t += 10;
        };

        // 1) CMD9 SEND_CSD -> 16-byte CSD block matching xmore_512mb_get_csd.sr (CRC16 0xFFEA)
        let csd: [u8; 16] = [
            0x00, 0x5E, 0x00, 0x32, 0x5F, 0x59, 0x83, 0xD2,
            0xED, 0xB7, 0x7F, 0x8F, 0x96, 0x40, 0x00, 0xF7,
        ];
        assert_eq!(crc16_sd(&csd), 0xFFEA);
        for b in [0x49, 0x00, 0x00, 0x00, 0x00, 0x95] {
            push(b, 0xFF);
        }
        push(0xFF, 0x00); // R1 OK
        push(0xFF, 0xFE); // Start token
        for b in csd {
            push(0xFF, b);
        }
        push(0xFF, 0xFF);
        push(0xFF, 0xEA);

        // 2) CMD13 SEND_STATUS -> R2 (0x00, 0x01 = Locked)
        for b in [0x4D, 0x00, 0x00, 0x00, 0x00, 0x01] {
            push(b, 0xFF);
        }
        push(0xFF, 0x00);
        push(0xFF, 0x01);

        // 3) CMD18 READ_MULTIPLE_BLOCK (block_len=4) -> 2 blocks + CMD12 STOP_TRANSMISSION (stuff byte + R1b + busy)
        for b in [0x52, 0x00, 0x00, 0x00, 0x00, 0x01] {
            push(b, 0xFF);
        }
        push(0xFF, 0x00);
        for blk in [[1u8, 2, 3, 4], [5u8, 6, 7, 8]] {
            push(0xFF, 0xFE);
            for b in blk {
                push(0xFF, b);
            }
            let c = crc16_sd(&blk);
            push(0xFF, (c >> 8) as u8);
            push(0xFF, (c & 0xFF) as u8);
        }
        for b in [0x4C, 0x00, 0x00, 0x00, 0x00, 0x01] {
            push(b, 0xFF);
        }
        push(0xFF, 0x7F); // stuff byte after CMD12 (must be ignored)
        push(0xFF, 0x00); // R1b OK
        push(0xFF, 0x00); // busy
        push(0xFF, 0xFF); // ready

        // 4) CMD25 WRITE_MULTIPLE_BLOCK -> 0xFC block + 0x05 accepted + 0xFC block with bad CRC + 0x0B CRC err + 0xFD Stop Tran
        for b in [0x59, 0x00, 0x00, 0x00, 0x10, 0x01] {
            push(b, 0xFF);
        }
        push(0xFF, 0x00);
        push(0xFC, 0xFF);
        let blk1 = [0xAA, 0xBB, 0xCC, 0xDD];
        for b in blk1 {
            push(b, 0xFF);
        }
        let c1 = crc16_sd(&blk1);
        push((c1 >> 8) as u8, 0xFF);
        push((c1 & 0xFF) as u8, 0xFF);
        push(0xFF, 0x05); // Data Accepted
        push(0xFF, 0xFF); // not busy
        push(0xFD, 0xFF); // Stop Tran token
        push(0xFF, 0x00); // busy
        push(0xFF, 0xFF);

        // 5) CMD59 CRC_ON_OFF(1) + CMD17 with bad CRC16 -> must flag ERROR
        for b in [0x7B, 0x00, 0x00, 0x00, 0x01, 0x83] {
            push(b, 0xFF);
        }
        push(0xFF, 0x00);
        let cmd17_raw = [0x51, 0x00, 0x00, 0x00, 0x02];
        let cmd17_crc = (crc7_bytes(&cmd17_raw) << 1) | 1;
        for b in cmd17_raw {
            push(b, 0xFF);
        }
        push(cmd17_crc, 0xFF);
        push(0xFF, 0x00);
        push(0xFF, 0xFE);
        for b in [0x11, 0x22, 0x33, 0x44] {
            push(0xFF, b);
        }
        push(0xFF, 0xBA); // intentionally wrong CRC16
        push(0xFF, 0xAD);

        let mut rows = vec![Vec::new(), Vec::new(), Vec::new()];
        let mut out = Vec::new();
        decode_stacked(
            &SdCardSpiConfig { parent_id: Some(0), block_len: 4 },
            &frames,
            &AtomicBool::new(false),
            &mut rows,
            &mut out,
        );

        assert!(rows[0].iter().any(|a| a.text.contains("Read Block (16B)") && a.text.contains("0xFFEA OK")));
        assert!(rows[1].iter().any(|a| a.text.contains("R2:") && a.text.contains("Locked")));
        assert!(rows[0].iter().any(|a| a.text.contains("CMD18 READ_MULTIPLE_BLOCK")));
        assert!(rows[0].iter().any(|a| a.text.contains("CMD12 STOP_TRANSMISSION")));
        assert!(rows[1].iter().any(|a| a.text.contains("R1b: 0x00")));
        assert!(rows[0].iter().any(|a| a.text.contains("CMD25 WRITE_MULTIPLE_BLOCK")));
        assert!(rows[0].iter().any(|a| a.text.contains("Stop Tran Token (0xFD)")));
        assert!(rows[0].iter().any(|a| a.class == class::ERROR && a.text.contains("0xBAAD ERR")));
    }
}
