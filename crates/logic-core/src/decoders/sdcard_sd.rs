//! Clean-room MIT SD Card (native SD bus mode) protocol decoder.
//!
//! Implemented strictly from the public SD Specifications Part 1: Physical Layer
//! Simplified Specification (Sections 4.3, 4.7, 4.9, 4.10, and 5).
//!
//! Decodes:
//! - 48-bit host commands on `CMD` (`start=0`, `tx=1`, 6-bit index, 32-bit arg,
//!   CRC-7 check, `end=1`), including `CMD55`-prefixed `ACMD*` commands.
//! - 48-bit (`R1`, `R1b`, `R3`, `R6`, `R7`) and 136-bit (`R2` CID/CSD) card
//!   responses on `CMD` with CRC-7 verification (including R2 120-bit CRC7 and
//!   R3 fixed `0x7F` handling).
//! - Optional 1-bit (`DAT0`) and 4-bit (`DAT0`–`DAT3`) data blocks with per-line
//!   CRC-16-CCITT verification, automatic 1-bit/4-bit width detection (and
//!   `ACMD6` bus-width tracking), and write CRC status tokens.

use super::{class, sdcard_spi::{crc16_sd, crc7_bytes}, Annotation};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SdCardSdConfig {
    pub clk: u8,
    pub cmd: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dat0: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dat1: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dat2: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dat3: Option<u8>,
    /// Sample CMD/DAT on rising edge of CLK (standard SD SDR mode = true).
    pub rising_edge: bool,
    /// Bus width for DAT decoding: `"auto"`, `"1-bit"`, or `"4-bit"`.
    pub bus_width: String,
    /// Initial data block length in bytes (default 512; dynamically updated by CMD16).
    pub block_len: u32,
}

impl Default for SdCardSdConfig {
    fn default() -> Self {
        SdCardSdConfig {
            clk: 0,
            cmd: 1,
            dat0: None,
            dat1: None,
            dat2: None,
            dat3: None,
            rising_edge: true,
            bus_width: "auto".into(),
            block_len: 512,
        }
    }
}

fn sd_cmd_name(cmd: u8, is_acmd: bool) -> &'static str {
    if is_acmd {
        match cmd {
            6 => "SET_BUS_WIDTH",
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
            2 => "ALL_SEND_CID",
            3 => "SEND_RELATIVE_ADDR",
            4 => "SET_DSR",
            6 => "SWITCH_FUNC",
            7 => "SELECT_DESELECT_CARD",
            8 => "SEND_IF_COND",
            9 => "SEND_CSD",
            10 => "SEND_CID",
            11 => "VOLTAGE_SWITCH",
            12 => "STOP_TRANSMISSION",
            13 => "SEND_STATUS",
            15 => "GO_INACTIVE_STATE",
            16 => "SET_BLOCKLEN",
            17 => "READ_SINGLE_BLOCK",
            18 => "READ_MULTIPLE_BLOCK",
            19 => "SEND_TUNING_BLOCK",
            20 => "SPEED_CLASS_CONTROL",
            23 => "SET_BLOCK_COUNT",
            24 => "WRITE_BLOCK",
            25 => "WRITE_MULTIPLE_BLOCK",
            27 => "PROGRAM_CSD",
            28 => "SET_WRITE_PROT",
            29 => "CLR_WRITE_PROT",
            30 => "SEND_WRITE_PROT",
            32 => "ERASE_WR_BLK_START",
            33 => "ERASE_WR_BLK_END",
            38 => "ERASE",
            42 => "LOCK_UNLOCK",
            55 => "APP_CMD",
            56 => "GEN_CMD",
            _ => "CMD",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExpectedResp {
    None,
    R1,
    R1b,
    R2Cid,
    R2Csd,
    R3,
    R6,
    R7,
}

fn expected_response(cmd: u8, is_acmd: bool) -> ExpectedResp {
    if is_acmd {
        match cmd {
            41 => ExpectedResp::R3,
            _ => ExpectedResp::R1,
        }
    } else {
        match cmd {
            0 | 4 | 15 => ExpectedResp::None,
            2 | 10 => ExpectedResp::R2Cid,
            9 => ExpectedResp::R2Csd,
            3 => ExpectedResp::R6,
            8 => ExpectedResp::R7,
            7 | 12 | 28 | 29 | 38 => ExpectedResp::R1b,
            _ => ExpectedResp::R1,
        }
    }
}

fn card_state_name(state: u32) -> &'static str {
    match state {
        0 => "idle",
        1 => "ready",
        2 => "ident",
        3 => "stby",
        4 => "tran",
        5 => "data",
        6 => "rcv",
        7 => "prg",
        8 => "dis",
        _ => "rsvd",
    }
}

fn format_card_status(status: u32) -> (String, bool) {
    let cur_state = (status >> 9) & 0x0F;
    let ready_for_data = (status >> 8) & 1 != 0;
    let app_cmd = (status >> 5) & 1 != 0;

    let mut errs = Vec::new();
    if status & (1 << 31) != 0 {
        errs.push("OUT_OF_RANGE");
    }
    if status & (1 << 30) != 0 {
        errs.push("ADDRESS_ERROR");
    }
    if status & (1 << 29) != 0 {
        errs.push("BLOCK_LEN_ERROR");
    }
    if status & (1 << 28) != 0 {
        errs.push("ERASE_SEQ_ERROR");
    }
    if status & (1 << 27) != 0 {
        errs.push("ERASE_PARAM");
    }
    if status & (1 << 26) != 0 {
        errs.push("WP_VIOLATION");
    }
    if status & (1 << 23) != 0 {
        errs.push("COM_CRC_ERROR");
    }
    if status & (1 << 22) != 0 {
        errs.push("ILLEGAL_CMD");
    }
    if status & (1 << 21) != 0 {
        errs.push("CARD_ECC_FAILED");
    }
    if status & (1 << 20) != 0 {
        errs.push("CC_ERROR");
    }
    if status & (1 << 19) != 0 {
        errs.push("ERROR");
    }
    if status & (1 << 16) != 0 {
        errs.push("CSD_OVERWRITE");
    }

    let has_err = !errs.is_empty();
    let mut parts = vec![format!("state={}", card_state_name(cur_state))];
    if ready_for_data {
        parts.push("READY".into());
    }
    if app_cmd {
        parts.push("APP_CMD".into());
    }
    if has_err {
        parts.push(format!("ERR:[{}]", errs.join("|")));
    }
    (parts.join(", "), has_err)
}

fn decode_cid_summary(bytes: &[u8; 15]) -> String {
    let mid = bytes[0];
    let oid: String = bytes[1..3]
        .iter()
        .map(|&b| if (0x20..=0x7E).contains(&b) { b as char } else { '.' })
        .collect();
    let pnm: String = bytes[3..8]
        .iter()
        .map(|&b| if (0x20..=0x7E).contains(&b) { b as char } else { '.' })
        .collect();
    let prv_maj = bytes[8] >> 4;
    let prv_min = bytes[8] & 0x0F;
    format!("CID MID=0x{mid:02X} OID=\"{oid}\" PNM=\"{}\" Rev={prv_maj}.{prv_min}", pnm.trim())
}

fn decode_csd_summary(bytes: &[u8; 15]) -> String {
    let csd_struct = bytes[0] >> 6;
    match csd_struct {
        0 => {
            // CSD v1.0 (SDSC)
            let read_bl_len = (bytes[5] & 0x0F) as u32;
            let c_size = (((bytes[6] & 0x03) as u64) << 10)
                | ((bytes[7] as u64) << 2)
                | (((bytes[8] >> 6) & 0x03) as u64);
            let c_size_mult = (((bytes[9] & 0x03) as u32) << 1) | (((bytes[10] >> 7) & 0x01) as u32);
            let cap_bytes = (c_size + 1)
                .saturating_mul(1u64 << (c_size_mult + 2))
                .saturating_mul(1u64 << read_bl_len);
            let cap_mb = cap_bytes as f64 / (1024.0 * 1024.0);
            format!("CSD v1.0 (~{cap_mb:.0} MiB)")
        }
        1 => {
            // CSD v2.0 (SDHC / SDXC)
            let c_size = (((bytes[7] & 0x3F) as u64) << 16)
                | ((bytes[8] as u64) << 8)
                | (bytes[9] as u64);
            let cap_gib = (c_size + 1) as f64 * 512.0 / (1024.0 * 1024.0);
            format!("CSD v2.0 (~{cap_gib:.1} GiB)")
        }
        other => format!("CSD v{other}"),
    }
}

fn format_data_preview(bytes: &[u8]) -> String {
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

fn pack_bits_msb(bits: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bits.len().div_ceil(8));
    for chunk in bits.chunks(8) {
        let mut b = 0u8;
        for &bit in chunk {
            b = (b << 1) | (bit & 1);
        }
        out.push(b);
    }
    out
}

fn crc16_bit_stream(bits: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &b in bits {
        let inv = (b & 1) as u16 ^ ((crc >> 15) & 1);
        crc <<= 1;
        if inv != 0 {
            crc ^= 0x1021;
        }
    }
    crc
}

enum CmdState {
    Idle,
    Collect {
        start: u64,
        bits: Vec<(u64, u8)>,
        target_len: Option<usize>,
    },
}

enum DatState {
    Idle,
    Block1Bit {
        start: u64,
        data_bits: Vec<u8>,
        crc_bits: Vec<u8>,
        expected_bytes: usize,
    },
    Block4Bit {
        start: u64,
        nibbles: Vec<u8>,
        line_bits: [Vec<u8>; 4],
        crc_lines: [Vec<u8>; 4],
        expected_bytes: usize,
    },
    WriteCrcStatus {
        start: u64,
        bits: Vec<u8>,
    },
    BusyWait {
        start: u64,
        end: u64,
        clks: usize,
    },
}

pub fn decode(c: &SdCardSdConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    let clk_m = channel_mask(c.clk);
    let cmd_m = channel_mask(c.cmd);
    let dat0_m = c.dat0.map(channel_mask);
    let dat1_m = c.dat1.map(channel_mask);
    let dat2_m = c.dat2.map(channel_mask);
    let dat3_m = c.dat3.map(channel_mask);
    let has_dat = dat0_m.is_some();
    let has_4bit_pins = dat0_m.is_some() && dat1_m.is_some() && dat2_m.is_some() && dat3_m.is_some();

    let field_row = if has_dat { 3u8 } else { 2u8 };
    let mut block_len = (c.block_len as usize).clamp(1, 4096);
    let mut next_data_len = block_len;
    let mut pending_write = false;
    let mut app_cmd = false;
    let mut exp_resp = ExpectedResp::None;
    let mut width_4bit = match c.bus_width.as_str() {
        "4-bit" => has_4bit_pins,
        "1-bit" => false,
        _ => false, // "auto": starts 1-bit, updated by ACMD6 or simultaneous 4-line start bit
    };
    let auto_width = c.bus_width != "1-bit" && c.bus_width != "4-bit";

    let mut cmd_state = CmdState::Idle;
    let mut dat_state = DatState::Idle;

    let mut prev_clk = (s.get(0) & clk_m) != 0;
    let mut prev_edge: Option<u64> = None;
    let mut pos = 0u64;
    let mut n = 0u32;

    while let Some(e) = s.next_change(clk_m, pos) {
        n += 1;
        if n % 8192 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        pos = e;
        let v = s.get(e);
        let clk_hi = (v & clk_m) != 0;
        if clk_hi == prev_clk {
            continue;
        }
        prev_clk = clk_hi;
        if clk_hi != c.rising_edge {
            continue;
        }

        let bit_dur = prev_edge.map_or(1, |pe| e.saturating_sub(pe).max(1));
        prev_edge = Some(e);
        let bit_end = e.saturating_add(bit_dur).min(s.len);
        let cmd_bit = ((v & cmd_m) != 0) as u8;

        // ---- 1. CMD line state machine ----
        match &mut cmd_state {
            CmdState::Idle => {
                if cmd_bit == 0 {
                    cmd_state = CmdState::Collect {
                        start: e,
                        bits: vec![(e, 0)],
                        target_len: None,
                    };
                }
            }
            CmdState::Collect { start, bits, target_len } => {
                bits.push((e, cmd_bit));
                if bits.len() == 2 {
                    let tx = bits[1].1;
                    *target_len = if tx == 1 {
                        Some(48)
                    } else if matches!(exp_resp, ExpectedResp::R2Cid | ExpectedResp::R2Csd) {
                        Some(136)
                    } else {
                        Some(48)
                    };
                }
                if let Some(tlen) = *target_len {
                    if bits.len() == tlen {
                        let f_start = *start;
                        let f_end = bit_end;
                        let tx = bits[1].1;
                        let end_bit = bits[tlen - 1].1;

                        if tx == 1 {
                            // 48-bit Host Command
                            let raw_bits: Vec<u8> = bits.iter().map(|&(_, b)| b).collect();
                            let bytes = pack_bits_msb(&raw_bits);
                            let cmd_idx = bytes[0] & 0x3F;
                            let arg = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
                            let got_crc7 = bytes[5] >> 1;
                            let calc_crc7 = crc7_bytes(&bytes[..5]);
                            let crc_ok = got_crc7 == calc_crc7;

                            let is_acmd = app_cmd;
                            app_cmd = cmd_idx == 55;
                            let prefix = if is_acmd { "ACMD" } else { "CMD" };
                            let cname = sd_cmd_name(cmd_idx, is_acmd);

                            if !is_acmd && cmd_idx == 16 && arg >= 1 && arg <= 4096 {
                                block_len = arg as usize;
                            }
                            if is_acmd && cmd_idx == 6 && auto_width && has_4bit_pins {
                                width_4bit = (arg & 0x03) == 2;
                            }

                            // Update expected data block length & direction for DAT decoder
                            if is_acmd {
                                match cmd_idx {
                                    13 => {
                                        next_data_len = 64;
                                        pending_write = false;
                                    }
                                    22 => {
                                        next_data_len = 4;
                                        pending_write = false;
                                    }
                                    51 => {
                                        next_data_len = 8;
                                        pending_write = false;
                                    }
                                    _ => {}
                                }
                            } else {
                                match cmd_idx {
                                    6 => {
                                        next_data_len = 64;
                                        pending_write = false;
                                    }
                                    17 | 18 => {
                                        next_data_len = block_len;
                                        pending_write = false;
                                    }
                                    19 => {
                                        next_data_len = 64;
                                        pending_write = false;
                                    }
                                    24 | 25 => {
                                        next_data_len = block_len;
                                        pending_write = true;
                                    }
                                    _ => {}
                                }
                            }

                            exp_resp = expected_response(cmd_idx, is_acmd);

                            let ok = crc_ok && end_bit == 1;
                            out(Annotation {
                                start: f_start,
                                end: f_end,
                                row: 0,
                                class: if ok { class::CONTROL } else { class::ERROR },
                                text: format!(
                                    "{prefix}{cmd_idx} {cname} (arg 0x{arg:08X}, {})",
                                    if !crc_ok {
                                        format!("CRC7 ERR 0x{got_crc7:02X}!=0x{calc_crc7:02X}")
                                    } else if end_bit == 0 {
                                        "End bit ERR".into()
                                    } else {
                                        "CRC7 OK".into()
                                    }
                                ),
                            });
                            out(Annotation {
                                start: bits[2].0,
                                end: bits[8].0,
                                row: field_row,
                                class: class::CONTROL,
                                text: format!("{prefix}{cmd_idx}"),
                            });
                            out(Annotation {
                                start: bits[8].0,
                                end: bits[40].0,
                                row: field_row,
                                class: class::ADDRESS,
                                text: format!("Arg: 0x{arg:08X}"),
                            });
                            out(Annotation {
                                start: bits[40].0,
                                end: f_end,
                                row: field_row,
                                class: if ok { class::ACK } else { class::ERROR },
                                text: if crc_ok {
                                    format!("CRC7: 0x{got_crc7:02X} (OK)")
                                } else {
                                    format!("CRC7: 0x{got_crc7:02X} (ERR, exp 0x{calc_crc7:02X})")
                                },
                            });
                        } else if tlen == 136 {
                            // 136-bit R2 Response (CID / CSD)
                            let raw_bits: Vec<u8> = bits.iter().map(|&(_, b)| b).collect();
                            let bytes = pack_bits_msb(&raw_bits); // 17 bytes
                            let mut content = [0u8; 15];
                            content.copy_from_slice(&bytes[1..16]);
                            let got_crc7 = bytes[16] >> 1;
                            let calc_crc7 = crc7_bytes(&content);
                            let crc_ok = got_crc7 == calc_crc7 && end_bit == 1;

                            let summary = if exp_resp == ExpectedResp::R2Cid {
                                decode_cid_summary(&content)
                            } else {
                                decode_csd_summary(&content)
                            };
                            exp_resp = ExpectedResp::None;

                            out(Annotation {
                                start: f_start,
                                end: f_end,
                                row: 1,
                                class: if crc_ok { class::ACK } else { class::ERROR },
                                text: format!(
                                    "R2 (136b): {summary} ({})",
                                    if crc_ok { "CRC7 OK" } else { "CRC7 ERR" }
                                ),
                            });
                            out(Annotation {
                                start: bits[8].0,
                                end: bits[128].0,
                                row: field_row,
                                class: class::DATA,
                                text: format!("{summary} [{}]", format_data_preview(&content)),
                            });
                            out(Annotation {
                                start: bits[128].0,
                                end: f_end,
                                row: field_row,
                                class: if crc_ok { class::ACK } else { class::ERROR },
                                text: if got_crc7 == calc_crc7 {
                                    format!("CRC7: 0x{got_crc7:02X} (OK)")
                                } else {
                                    format!("CRC7: 0x{got_crc7:02X} (ERR, exp 0x{calc_crc7:02X})")
                                },
                            });
                        } else {
                            // 48-bit Card Response (R1 / R1b / R3 / R6 / R7)
                            let raw_bits: Vec<u8> = bits.iter().map(|&(_, b)| b).collect();
                            let bytes = pack_bits_msb(&raw_bits);
                            let r_idx = bytes[0] & 0x3F;
                            let val = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
                            let got_crc7 = bytes[5] >> 1;
                            let calc_crc7 = crc7_bytes(&bytes[..5]);

                            let rkind = if exp_resp == ExpectedResp::R3 || (r_idx == 63 && got_crc7 == 0x7F) {
                                ExpectedResp::R3
                            } else if exp_resp != ExpectedResp::None {
                                exp_resp
                            } else {
                                ExpectedResp::R1
                            };
                            exp_resp = ExpectedResp::None;

                            let crc_ok = match rkind {
                                ExpectedResp::R3 => got_crc7 == 0x7F && end_bit == 1,
                                _ => got_crc7 == calc_crc7 && end_bit == 1,
                            };

                            let (resp_text, resp_cls) = match rkind {
                                ExpectedResp::R3 => {
                                    let ready = (val >> 31) & 1;
                                    let ccs = (val >> 30) & 1;
                                    let cap = if ccs != 0 { "SDHC/SDXC" } else { "SDSC" };
                                    (
                                        format!(
                                            "R3 OCR: 0x{val:08X} ({}, {cap})",
                                            if ready != 0 { "Ready" } else { "Busy" }
                                        ),
                                        if crc_ok { class::ACK } else { class::ERROR },
                                    )
                                }
                                ExpectedResp::R6 => {
                                    let rca = (val >> 16) as u16;
                                    let st = (val & 0xFFFF) as u16;
                                    let has_err = (st & 0xE000) != 0;
                                    (
                                        format!(
                                            "R6: RCA=0x{rca:04X}, status=0x{st:04X} ({})",
                                            if crc_ok { "CRC7 OK" } else { "CRC7 ERR" }
                                        ),
                                        if !crc_ok || has_err { class::ERROR } else { class::ACK },
                                    )
                                }
                                ExpectedResp::R7 => {
                                    let volt = (val >> 8) & 0x0F;
                                    let check = val & 0xFF;
                                    let vs = if volt == 0x01 { "2.7-3.6V" } else { "Other" };
                                    (
                                        format!(
                                            "R7: 0x{val:08X} ({vs}, echo 0x{check:02X}, {})",
                                            if crc_ok { "CRC7 OK" } else { "CRC7 ERR" }
                                        ),
                                        if crc_ok { class::ACK } else { class::ERROR },
                                    )
                                }
                                _ => {
                                    let (st_str, has_err) = format_card_status(val);
                                    let tag = if rkind == ExpectedResp::R1b { "R1b" } else { "R1" };
                                    (
                                        format!(
                                            "{tag} (CMD{r_idx}): 0x{val:08X} ({st_str}, {})",
                                            if crc_ok { "CRC7 OK" } else { "CRC7 ERR" }
                                        ),
                                        if !crc_ok {
                                            class::ERROR
                                        } else if has_err {
                                            class::WARN
                                        } else {
                                            class::ACK
                                        },
                                    )
                                }
                            };

                            out(Annotation {
                                start: f_start,
                                end: f_end,
                                row: 1,
                                class: resp_cls,
                                text: resp_text,
                            });
                            out(Annotation {
                                start: bits[8].0,
                                end: bits[40].0,
                                row: field_row,
                                class: class::DATA,
                                text: format!("Resp Data: 0x{val:08X}"),
                            });
                            out(Annotation {
                                start: bits[40].0,
                                end: f_end,
                                row: field_row,
                                class: if crc_ok { class::ACK } else { class::ERROR },
                                text: if rkind == ExpectedResp::R3 {
                                    format!("CRC7: 0x{got_crc7:02X} (R3 fixed)")
                                } else if got_crc7 == calc_crc7 {
                                    format!("CRC7: 0x{got_crc7:02X} (OK)")
                                } else {
                                    format!("CRC7: 0x{got_crc7:02X} (ERR, exp 0x{calc_crc7:02X})")
                                },
                            });
                        }
                        cmd_state = CmdState::Idle;
                    }
                }
            }
        }

        // ---- 2. Optional DAT0..DAT3 data block state machine ----
        if let Some(d0_m) = dat0_m {
            let d0 = ((v & d0_m) != 0) as u8;
            let d1 = dat1_m.map_or(1, |m| ((v & m) != 0) as u8);
            let d2 = dat2_m.map_or(1, |m| ((v & m) != 0) as u8);
            let d3 = dat3_m.map_or(1, |m| ((v & m) != 0) as u8);

            match &mut dat_state {
                DatState::Idle => {
                    if d0 == 0 {
                        let use_4bit = if c.bus_width == "4-bit" {
                            has_4bit_pins
                        } else if c.bus_width == "1-bit" {
                            false
                        } else if width_4bit {
                            has_4bit_pins
                        } else {
                            // Auto-detect 4-bit block start when DAT0..DAT3 drop low together
                            has_4bit_pins && d1 == 0 && d2 == 0 && d3 == 0
                        };
                        if use_4bit {
                            dat_state = DatState::Block4Bit {
                                start: e,
                                nibbles: Vec::with_capacity(next_data_len * 2),
                                line_bits: [
                                    Vec::with_capacity(next_data_len * 2),
                                    Vec::with_capacity(next_data_len * 2),
                                    Vec::with_capacity(next_data_len * 2),
                                    Vec::with_capacity(next_data_len * 2),
                                ],
                                crc_lines: [
                                    Vec::with_capacity(16),
                                    Vec::with_capacity(16),
                                    Vec::with_capacity(16),
                                    Vec::with_capacity(16),
                                ],
                                expected_bytes: next_data_len,
                            };
                        } else {
                            dat_state = DatState::Block1Bit {
                                start: e,
                                data_bits: Vec::with_capacity(next_data_len * 8),
                                crc_bits: Vec::with_capacity(16),
                                expected_bytes: next_data_len,
                            };
                        }
                    }
                }
                DatState::Block1Bit { start, data_bits, crc_bits, expected_bytes } => {
                    let want_bits = *expected_bytes * 8;
                    if data_bits.len() < want_bits {
                        data_bits.push(d0);
                    } else if crc_bits.len() < 16 {
                        crc_bits.push(d0);
                    } else {
                        // End bit on DAT0
                        let end_ok = d0 == 1;
                        let payload = pack_bits_msb(data_bits);
                        let mut got_crc = 0u16;
                        for &b in crc_bits.iter() {
                            got_crc = (got_crc << 1) | (b as u16);
                        }
                        let calc_crc = crc16_sd(&payload);
                        let ok = got_crc == calc_crc && end_ok;
                        let preview = format_data_preview(&payload);
                        out(Annotation {
                            start: *start,
                            end: bit_end,
                            row: 2,
                            class: if ok { class::DATA } else { class::ERROR },
                            text: format!(
                                "DAT 1-bit ({}B): {preview} (CRC16 0x{got_crc:04X} {})",
                                payload.len(),
                                if ok { "OK" } else { "ERR" }
                            ),
                        });
                        dat_state = if pending_write {
                            DatState::WriteCrcStatus { start: bit_end, bits: Vec::with_capacity(5) }
                        } else {
                            DatState::Idle
                        };
                    }
                }
                DatState::Block4Bit { start, nibbles, line_bits, crc_lines, expected_bytes } => {
                    let want_nibs = *expected_bytes * 2;
                    if nibbles.len() < want_nibs {
                        let nib = (d3 << 3) | (d2 << 2) | (d1 << 1) | d0;
                        nibbles.push(nib);
                        line_bits[0].push(d0);
                        line_bits[1].push(d1);
                        line_bits[2].push(d2);
                        line_bits[3].push(d3);
                    } else if crc_lines[0].len() < 16 {
                        crc_lines[0].push(d0);
                        crc_lines[1].push(d1);
                        crc_lines[2].push(d2);
                        crc_lines[3].push(d3);
                    } else {
                        // End bit on all 4 DAT lines
                        let end_ok = d0 == 1 && d1 == 1 && d2 == 1 && d3 == 1;
                        let mut payload = Vec::with_capacity(*expected_bytes);
                        for pair in nibbles.chunks_exact(2) {
                            payload.push((pair[0] << 4) | pair[1]);
                        }
                        let mut bad_lines = Vec::new();
                        for l in 0..4 {
                            let mut got = 0u16;
                            for &b in &crc_lines[l] {
                                got = (got << 1) | (b as u16);
                            }
                            let calc = crc16_bit_stream(&line_bits[l]);
                            if got != calc {
                                bad_lines.push(format!("DAT{l}"));
                            }
                        }
                        let ok = bad_lines.is_empty() && end_ok;
                        let preview = format_data_preview(&payload);
                        let crc_str = if ok {
                            "CRC16×4 OK".to_string()
                        } else if !bad_lines.is_empty() {
                            format!("CRC16 ERR on {}", bad_lines.join(","))
                        } else {
                            "End bit ERR".to_string()
                        };
                        out(Annotation {
                            start: *start,
                            end: bit_end,
                            row: 2,
                            class: if ok { class::DATA } else { class::ERROR },
                            text: format!("DAT 4-bit ({}B): {preview} ({crc_str})", payload.len()),
                        });
                        dat_state = if pending_write {
                            DatState::WriteCrcStatus { start: bit_end, bits: Vec::with_capacity(5) }
                        } else {
                            DatState::Idle
                        };
                    }
                }
                DatState::WriteCrcStatus { start, bits } => {
                    if bits.is_empty() {
                        if d0 == 0 {
                            *start = e;
                            bits.push(0);
                        }
                    } else {
                        bits.push(d0);
                        if bits.len() == 5 {
                            let code = (bits[1] << 2) | (bits[2] << 1) | bits[3];
                            let end_ok = bits[4] == 1;
                            let (cls, txt) = match (code, end_ok) {
                                (0b010, true) => (class::ACK, "Write CRC Status: Positive (010)"),
                                (0b101, true) => (class::ERROR, "Write CRC Status: Negative / CRC Err (101)"),
                                _ => (class::WARN, "Write CRC Status: Unknown"),
                            };
                            out(Annotation {
                                start: *start,
                                end: bit_end,
                                row: 2,
                                class: cls,
                                text: txt.into(),
                            });
                            dat_state = DatState::BusyWait { start: bit_end, end: bit_end, clks: 0 };
                        }
                    }
                }
                DatState::BusyWait { start, end, clks } => {
                    if d0 == 0 {
                        if *clks == 0 {
                            *start = e;
                        }
                        *end = bit_end;
                        *clks += 1;
                    } else {
                        if *clks > 0 {
                            out(Annotation {
                                start: *start,
                                end: *end,
                                row: 2,
                                class: class::CONTROL,
                                text: format!("DAT0 Busy ({} clks)", *clks),
                            });
                        }
                        dat_state = DatState::Idle;
                    }
                }
            }
        }
    }

    if let DatState::BusyWait { start, end, clks } = dat_state {
        if clks > 0 {
            out(Annotation {
                start,
                end,
                row: 2,
                class: class::CONTROL,
                text: format!("DAT0 Busy ({clks} clks)"),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    fn clock_cmd_bits(b: &mut Builder, clk: u8, cmd: u8, bits: &[u8]) {
        for &bit in bits {
            b.set(cmd, bit != 0);
            b.hold(2);
            b.set(clk, true);
            b.hold(3);
            b.set(clk, false);
            b.hold(2);
        }
    }

    fn make_48bit_frame(tx: u8, idx: u8, arg: u32, override_crc7: Option<u8>) -> Vec<u8> {
        let mut bytes = [0u8; 6];
        bytes[0] = ((tx & 1) << 6) | (idx & 0x3F);
        bytes[1..5].copy_from_slice(&arg.to_be_bytes());
        let crc = override_crc7.unwrap_or_else(|| crc7_bytes(&bytes[..5]));
        bytes[5] = (crc << 1) | 1;
        let mut bits = Vec::with_capacity(48);
        for byte in bytes {
            for i in (0..8).rev() {
                bits.push((byte >> i) & 1);
            }
        }
        bits
    }

    #[test]
    fn decodes_sd_commands_and_r1_r2_r3_r6_r7_responses() {
        // clk=0, cmd=1 (idle high)
        let mut b = Builder::new(0b10);
        // Idle clocks
        clock_cmd_bits(&mut b, 0, 1, &[1, 1, 1, 1]);

        // 1) CMD8 (0x000001AA) -> R7 (0x000001AA)
        clock_cmd_bits(&mut b, 0, 1, &make_48bit_frame(1, 8, 0x000001AA, None));
        clock_cmd_bits(&mut b, 0, 1, &[1, 1]);
        clock_cmd_bits(&mut b, 0, 1, &make_48bit_frame(0, 8, 0x000001AA, None));
        clock_cmd_bits(&mut b, 0, 1, &[1, 1]);

        // 2) CMD55 -> R1 -> ACMD41 -> R3 (OCR = 0xC0FF8000, fixed CRC7 0x7F)
        clock_cmd_bits(&mut b, 0, 1, &make_48bit_frame(1, 55, 0, None));
        clock_cmd_bits(&mut b, 0, 1, &[1, 1]);
        clock_cmd_bits(&mut b, 0, 1, &make_48bit_frame(0, 55, 0x00000120, None));
        clock_cmd_bits(&mut b, 0, 1, &[1, 1]);
        clock_cmd_bits(&mut b, 0, 1, &make_48bit_frame(1, 41, 0x40FF8000, None));
        clock_cmd_bits(&mut b, 0, 1, &[1, 1]);
        clock_cmd_bits(&mut b, 0, 1, &make_48bit_frame(0, 63, 0xC0FF8000, Some(0x7F)));
        clock_cmd_bits(&mut b, 0, 1, &[1, 1]);

        // 3) CMD2 -> R2 (136-bit CID)
        clock_cmd_bits(&mut b, 0, 1, &make_48bit_frame(1, 2, 0, None));
        clock_cmd_bits(&mut b, 0, 1, &[1, 1]);
        let mut r2 = [0u8; 17];
        r2[0] = 0x3F; // start=0, tx=0, reserved=111111
        r2[1] = 0x03; // MID SanDisk
        r2[2..4].copy_from_slice(b"SD");
        r2[4..9].copy_from_slice(b"SU16G");
        r2[9] = 0x80; // Rev 8.0
        r2[16] = (crc7_bytes(&r2[1..16]) << 1) | 1;
        let mut r2_bits = Vec::with_capacity(136);
        for byte in r2 {
            for i in (0..8).rev() {
                r2_bits.push((byte >> i) & 1);
            }
        }
        clock_cmd_bits(&mut b, 0, 1, &r2_bits);
        clock_cmd_bits(&mut b, 0, 1, &[1, 1]);

        // 4) CMD3 -> R6 (RCA = 0xB368)
        clock_cmd_bits(&mut b, 0, 1, &make_48bit_frame(1, 3, 0, None));
        clock_cmd_bits(&mut b, 0, 1, &[1, 1]);
        clock_cmd_bits(&mut b, 0, 1, &make_48bit_frame(0, 3, 0xB3680500, None));
        clock_cmd_bits(&mut b, 0, 1, &[1, 1]);

        // 5) CMD13 with corrupted CRC7
        clock_cmd_bits(&mut b, 0, 1, &make_48bit_frame(1, 13, 0xB3680000, Some(0x00)));
        clock_cmd_bits(&mut b, 0, 1, &[1, 1]);

        let snap = b.snap(10_000_000);
        let cfg = SdCardSdConfig::default();
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let cmds: Vec<&Annotation> = anns.iter().filter(|a| a.row == 0).collect();
        let resps: Vec<&Annotation> = anns.iter().filter(|a| a.row == 1).collect();
        assert_eq!(cmds.len(), 6, "{cmds:?}");
        assert!(cmds[0].text.contains("CMD8 SEND_IF_COND") && cmds[0].text.contains("CRC7 OK"));
        assert!(cmds[1].text.contains("CMD55 APP_CMD"));
        assert!(cmds[2].text.contains("ACMD41 SD_SEND_OP_COND"));
        assert!(cmds[3].text.contains("CMD2 ALL_SEND_CID"));
        assert!(cmds[4].text.contains("CMD3 SEND_RELATIVE_ADDR"));
        assert_eq!(cmds[5].class, class::ERROR);
        assert!(cmds[5].text.contains("CRC7 ERR"));

        assert_eq!(resps.len(), 5, "{resps:?}");
        assert!(resps[0].text.contains("R7:") && resps[0].text.contains("echo 0xAA"));
        assert!(resps[1].text.contains("R1 (CMD55)") && resps[1].text.contains("APP_CMD"));
        assert!(resps[2].text.contains("R3 OCR: 0xC0FF8000") && resps[2].text.contains("SDHC/SDXC"));
        assert!(resps[3].text.contains("R2 (136b)") && resps[3].text.contains("SU16G") && resps[3].text.contains("CRC7 OK"));
        assert!(resps[4].text.contains("R6: RCA=0xB368") && resps[4].text.contains("CRC7 OK"));
    }

    #[test]
    fn decodes_1bit_and_4bit_dat_blocks_with_crc16() {
        // clk=0, cmd=1, dat0=2, dat1=3, dat2=4, dat3=5 (all idle high except clk)
        let mut b = Builder::new(0b111110);
        let payload = [0x12u8, 0x34, 0x56, 0x78];

        let clk_cycle = |b: &mut Builder, d0: bool, d1: bool, d2: bool, d3: bool| {
            b.set(2, d0);
            b.set(3, d1);
            b.set(4, d2);
            b.set(5, d3);
            b.hold(2);
            b.set(0, true);
            b.hold(3);
            b.set(0, false);
            b.hold(2);
        };

        // 1) 1-bit data block on DAT0 (DAT1..DAT3 stay high)
        clk_cycle(&mut b, true, true, true, true);
        clk_cycle(&mut b, false, true, true, true); // start bit
        for &byte in &payload {
            for i in (0..8).rev() {
                clk_cycle(&mut b, ((byte >> i) & 1) != 0, true, true, true);
            }
        }
        let crc1 = crc16_sd(&payload);
        for i in (0..16).rev() {
            clk_cycle(&mut b, ((crc1 >> i) & 1) != 0, true, true, true);
        }
        clk_cycle(&mut b, true, true, true, true); // end bit
        clk_cycle(&mut b, true, true, true, true); // idle

        // 2) 4-bit data block on DAT0..DAT3 (all 4 drop low for start bit -> auto-detected!)
        clk_cycle(&mut b, false, false, false, false); // start bit
        let mut lbits = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
        for &byte in &payload {
            for nib in [byte >> 4, byte & 0x0F] {
                let d0 = (nib & 1) != 0;
                let d1 = ((nib >> 1) & 1) != 0;
                let d2 = ((nib >> 2) & 1) != 0;
                let d3 = ((nib >> 3) & 1) != 0;
                lbits[0].push(d0 as u8);
                lbits[1].push(d1 as u8);
                lbits[2].push(d2 as u8);
                lbits[3].push(d3 as u8);
                clk_cycle(&mut b, d0, d1, d2, d3);
            }
        }
        let crcs = [
            crc16_bit_stream(&lbits[0]),
            crc16_bit_stream(&lbits[1]),
            crc16_bit_stream(&lbits[2]),
            crc16_bit_stream(&lbits[3]),
        ];
        for i in (0..16).rev() {
            clk_cycle(
                &mut b,
                ((crcs[0] >> i) & 1) != 0,
                ((crcs[1] >> i) & 1) != 0,
                ((crcs[2] >> i) & 1) != 0,
                ((crcs[3] >> i) & 1) != 0,
            );
        }
        clk_cycle(&mut b, true, true, true, true); // end bit
        clk_cycle(&mut b, true, true, true, true);

        let snap = b.snap(10_000_000);
        let cfg = SdCardSdConfig {
            clk: 0,
            cmd: 1,
            dat0: Some(2),
            dat1: Some(3),
            dat2: Some(4),
            dat3: Some(5),
            rising_edge: true,
            bus_width: "auto".into(),
            block_len: 4,
        };
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let data_anns: Vec<&Annotation> = anns.iter().filter(|a| a.row == 2).collect();
        assert_eq!(data_anns.len(), 2, "{data_anns:?}");
        assert!(data_anns[0].text.contains("DAT 1-bit (4B)") && data_anns[0].text.contains("12 34 56 78") && data_anns[0].text.contains("OK"));
        assert!(data_anns[1].text.contains("DAT 4-bit (4B)") && data_anns[1].text.contains("12 34 56 78") && data_anns[1].text.contains("CRC16×4 OK"));
    }

    #[test]
    fn flags_4bit_crc16_line_error_and_decodes_write_crc_status_and_busy() {
        // clk=0, cmd=1, dat0=2, dat1=3, dat2=4, dat3=5
        let mut b = Builder::new(0b111110);
        // Send CMD24 WRITE_BLOCK on CMD so DAT expects Write CRC Status + Busy after the block
        clock_cmd_bits(&mut b, 0, 1, &make_48bit_frame(1, 24, 0x00000001, None));
        clock_cmd_bits(&mut b, 0, 1, &[1, 1]);

        let clk_cycle = |b: &mut Builder, d0: bool, d1: bool, d2: bool, d3: bool| {
            b.set(2, d0);
            b.set(3, d1);
            b.set(4, d2);
            b.set(5, d3);
            b.hold(2);
            b.set(0, true);
            b.hold(3);
            b.set(0, false);
            b.hold(2);
        };

        let payload = [0xA5u8, 0x5A, 0x0F, 0xF0];
        clk_cycle(&mut b, false, false, false, false); // 4-bit start bit
        let mut lbits = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
        for &byte in &payload {
            for nib in [byte >> 4, byte & 0x0F] {
                let d0 = (nib & 1) != 0;
                let d1 = ((nib >> 1) & 1) != 0;
                let d2 = ((nib >> 2) & 1) != 0;
                let d3 = ((nib >> 3) & 1) != 0;
                lbits[0].push(d0 as u8);
                lbits[1].push(d1 as u8);
                lbits[2].push(d2 as u8);
                lbits[3].push(d3 as u8);
                clk_cycle(&mut b, d0, d1, d2, d3);
            }
        }
        let mut crcs = [
            crc16_bit_stream(&lbits[0]),
            crc16_bit_stream(&lbits[1]),
            crc16_bit_stream(&lbits[2]),
            crc16_bit_stream(&lbits[3]),
        ];
        crcs[2] ^= 0x0001; // Flip 1 bit on DAT2 CRC16
        for i in (0..16).rev() {
            clk_cycle(
                &mut b,
                ((crcs[0] >> i) & 1) != 0,
                ((crcs[1] >> i) & 1) != 0,
                ((crcs[2] >> i) & 1) != 0,
                ((crcs[3] >> i) & 1) != 0,
            );
        }
        clk_cycle(&mut b, true, true, true, true); // end bit
        clk_cycle(&mut b, true, true, true, true); // turnaround
        // Write CRC Status on DAT0: start=0, status=010 (Positive), end=1
        for bit in [false, false, true, false, true] {
            clk_cycle(&mut b, bit, true, true, true);
        }
        // 3 clocks of DAT0 busy=0, then idle=1
        for _ in 0..3 {
            clk_cycle(&mut b, false, true, true, true);
        }
        clk_cycle(&mut b, true, true, true, true);

        let snap = b.snap(10_000_000);
        let cfg = SdCardSdConfig {
            clk: 0,
            cmd: 1,
            dat0: Some(2),
            dat1: Some(3),
            dat2: Some(4),
            dat3: Some(5),
            rising_edge: true,
            bus_width: "4-bit".into(),
            block_len: 4,
        };
        let mut anns = Vec::new();
        decode(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a));

        let data_anns: Vec<&Annotation> = anns.iter().filter(|a| a.row == 2).collect();
        assert_eq!(data_anns.len(), 3, "{data_anns:?}");
        assert_eq!(data_anns[0].class, class::ERROR);
        assert!(data_anns[0].text.contains("CRC16 ERR on DAT2"), "{:?}", data_anns[0]);
        assert!(data_anns[1].text.contains("Write CRC Status: Positive (010)"));
        assert!(data_anns[2].text.contains("DAT0 Busy (3 clks)"));
    }
}
