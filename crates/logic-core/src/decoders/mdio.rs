//! Clean-room IEEE 802.3 MDIO (Clause 22 & Clause 45) protocol decoder.
//!
//! Implemented strictly from IEEE Std 802.3 Clause 22 (Section 22.2.4.5) and
//! Clause 45 (Section 45.3):
//! - Rising-edge `MDC` sampling of MSB-first `MDIO` frames
//! - Configurable minimum preamble length (`min_preamble`: 0 allows preamble
//!   suppression; 32 enforces standard 32-bit `1`s preamble)
//! - Clause 22 (`ST = 01`): `OP` Write (`01`) / Read (`10`), 5-bit `PHYAD`,
//!   5-bit `REGAD` with standard IEEE 802.3 MII register names (`BMCR`, `BMSR`,
//!   `PHYIDR1/2`, `ANAR`, `ANLPAR`, `ANER`, `ANNPTR`, `ANNPRR`, `GBCR`, `GBSR`,
//!   `PSECR`, `PSESR`, `MMDCR`, `MMDAD`, `ESTATUS`), 2-bit `TA`, 16-bit `DATA`
//! - Clause 45 (`ST = 00`): `OP` Address (`00`) / Write (`01`) /
//!   Post-Read-Increment-Address (`10`) / Read (`11`), 5-bit `PRTAD`, 5-bit
//!   `DEVAD` with standard MMD device names (`PMA/PMD`, `WIS`, `PCS`, `PHY XS`,
//!   `DTE XS`, `TC`, `AN`, `C22 Ext`, `Vendor 1/2`), 2-bit `TA`, 16-bit
//!   `ADDR`/`DATA`, and per-`(PRTAD, DEVAD)` stateful address tracking.

use super::{bit, class, fmt_value, Annotation, Format, ProtocolFrame};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MdioConfig {
    pub mdc: u8,
    pub mdio: u8,
    /// Minimum consecutive preamble `1` bits required before `ST` (0 = optional /
    /// supports preamble suppression; 32 = strict IEEE 802.3 32-bit preamble).
    pub min_preamble: u8,
    pub format: Format,
}

impl Default for MdioConfig {
    fn default() -> Self {
        MdioConfig {
            mdc: 0,
            mdio: 1,
            min_preamble: 0,
            format: Format::Hex,
        }
    }
}

/// Standard IEEE 802.3 Clause 22 MII management register names (Table 22-6).
pub fn clause22_reg_name(regad: u8) -> Option<&'static str> {
    match regad {
        0 => Some("BMCR"),
        1 => Some("BMSR"),
        2 => Some("PHYIDR1"),
        3 => Some("PHYIDR2"),
        4 => Some("ANAR"),
        5 => Some("ANLPAR"),
        6 => Some("ANER"),
        7 => Some("ANNPTR"),
        8 => Some("ANNPRR"),
        9 => Some("GBCR"),
        10 => Some("GBSR"),
        11 => Some("PSECR"),
        12 => Some("PSESR"),
        13 => Some("MMDCR"),
        14 => Some("MMDAD"),
        15 => Some("ESTATUS"),
        _ => None,
    }
}

/// Standard IEEE 802.3 Clause 45 MMD device names (Table 45-1).
pub fn clause45_dev_name(devad: u8) -> Option<&'static str> {
    match devad {
        1 => Some("PMA/PMD"),
        2 => Some("WIS"),
        3 => Some("PCS"),
        4 => Some("PHY XS"),
        5 => Some("DTE XS"),
        6 => Some("TC"),
        7 => Some("AN"),
        29 => Some("C22 Ext"),
        30 => Some("Vendor 1"),
        31 => Some("Vendor 2"),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct MdioEdge {
    rise: u64,
    bit: bool,
}

fn edge_end(edges: &[MdioEdge], idx: usize, snap_len: u64, default_period: u64) -> u64 {
    let cur = edges[idx].rise;
    let period = if idx > 0 {
        let prev_p = cur.saturating_sub(edges[idx - 1].rise).max(1);
        if idx + 1 < edges.len() {
            let next_p = edges[idx + 1].rise.saturating_sub(cur).max(1);
            next_p.min(prev_p.saturating_mul(2))
        } else {
            prev_p
        }
    } else if idx + 1 < edges.len() {
        edges[idx + 1].rise.saturating_sub(cur).max(1)
    } else {
        default_period
    };
    cur.saturating_add(period).min(snap_len)
}

fn span_range(edges: &[MdioEdge], start_idx: usize, end_idx_excl: usize, snap_len: u64, default_period: u64) -> (u64, u64) {
    let s = edges[start_idx].rise;
    let last = end_idx_excl.saturating_sub(1).max(start_idx);
    let e = edge_end(edges, last, snap_len, default_period);
    (s, e.max(s.saturating_add(1).min(snap_len)))
}

fn read_msb_bits(edges: &[MdioEdge], start: usize, count: usize) -> u16 {
    let mut v = 0u16;
    for k in 0..count {
        v = (v << 1) | u16::from(edges[start + k].bit);
    }
    v
}

pub fn decode_with_frames(
    c: &MdioConfig,
    s: &Snapshot,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
    fout: &mut dyn FnMut(ProtocolFrame),
) {
    if s.len < 2 {
        return;
    }
    let mdc_m = channel_mask(c.mdc);
    let min_pre = c.min_preamble as usize;

    // Sample MDIO on rising edges of MDC per IEEE 802.3 Clause 22.2.4.5 & 45.3.
    let mut edges: Vec<MdioEdge> = Vec::new();
    let mut prev_mdc = bit(s, c.mdc, 0);
    let mut pos = 0u64;
    let mut guard = 0u32;

    while let Some(e) = s.next_change(mdc_m, pos) {
        guard += 1;
        if guard % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        pos = e;
        let cur_mdc = bit(s, c.mdc, e);
        if !prev_mdc && cur_mdc {
            edges.push(MdioEdge { rise: e, bit: bit(s, c.mdio, e) });
        }
        prev_mdc = cur_mdc;
    }

    if edges.is_empty() {
        return;
    }
    let default_period = if edges.len() >= 2 {
        edges[1].rise.saturating_sub(edges[0].rise).max(1)
    } else {
        1
    };

    // Track last Clause 45 Address per (PRTAD, DEVAD).
    let mut c45_addr: HashMap<(u8, u8), u16> = HashMap::new();

    let n = edges.len();
    let mut i = 0usize;
    let mut frame_guard = 0u32;

    while i < n {
        frame_guard += 1;
        if frame_guard % 1024 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }

        // Count consecutive idle/preamble 1-bits before ST[1] == 0.
        let pre_start = i;
        while i < n && edges[i].bit {
            i += 1;
        }
        let pre_len = i - pre_start;
        if i >= n {
            break;
        }

        if pre_len < min_pre {
            // Skip this low bit (preamble requirement not satisfied).
            i += 1;
            continue;
        }

        // Need 32 bits from ST[1] through DATA[0].
        if i + 32 > n {
            break;
        }

        // Emit preamble annotation on Row 1 (cap display to the trailing 32 bits if huge idle run).
        if pre_len > 0 {
            let show_pre_start = if pre_len > 32 { i - 32 } else { pre_start };
            let (ps, pe) = span_range(&edges, show_pre_start, i, s.len, default_period);
            out(Annotation {
                start: ps,
                end: pe,
                row: 1,
                class: class::CONTROL,
                text: format!("PRE ({pre_len})"),
            });
        }

        let st = read_msb_bits(&edges, i, 2) as u8;
        let op = read_msb_bits(&edges, i + 2, 2) as u8;
        let addr1 = read_msb_bits(&edges, i + 4, 5) as u8; // PHYAD or PRTAD
        let addr2 = read_msb_bits(&edges, i + 9, 5) as u8; // REGAD or DEVAD
        let ta = read_msb_bits(&edges, i + 14, 2) as u8;
        let data = read_msb_bits(&edges, i + 16, 16);

        let (st_s, st_e) = span_range(&edges, i, i + 2, s.len, default_period);
        let (op_s, op_e) = span_range(&edges, i + 2, i + 4, s.len, default_period);
        let (a1_s, a1_e) = span_range(&edges, i + 4, i + 9, s.len, default_period);
        let (a2_s, a2_e) = span_range(&edges, i + 9, i + 14, s.len, default_period);
        let (ta_s, ta_e) = span_range(&edges, i + 14, i + 16, s.len, default_period);
        let (da_s, da_e) = span_range(&edges, i + 16, i + 32, s.len, default_period);
        let (fr_s, fr_e) = span_range(&edges, i, i + 32, s.len, default_period);

        let data_fmt = fmt_value(data as u32, 16, c.format);

        if st == 0b01 {
            // IEEE 802.3 Clause 22
            out(Annotation { start: st_s, end: st_e, row: 1, class: class::CONTROL, text: "ST C22 (01)".into() });

            let (op_name, op_short, is_read, op_valid) = match op {
                0b01 => ("Write", "WR", false, true),
                0b10 => ("Read", "RD", true, true),
                _ => ("Invalid", "ERR", false, false),
            };
            out(Annotation {
                start: op_s,
                end: op_e,
                row: 1,
                class: if op_valid { class::CONTROL } else { class::ERROR },
                text: if op_valid {
                    format!("OP {op_name}")
                } else {
                    format!("OP ERR (0b{op:02b})")
                },
            });
            if !op_valid {
                out(Annotation {
                    start: op_s,
                    end: op_e,
                    row: 2,
                    class: class::ERROR,
                    text: format!("Invalid Clause 22 OP (0b{op:02b})"),
                });
            }

            out(Annotation {
                start: a1_s,
                end: a1_e,
                row: 1,
                class: class::ADDRESS,
                text: format!("PHY {addr1}"),
            });
            let reg_label = match clause22_reg_name(addr2) {
                Some(name) => format!("{name} (0x{addr2:02X})"),
                None => format!("REG {addr2} (0x{addr2:02X})"),
            };
            out(Annotation { start: a2_s, end: a2_e, row: 1, class: class::ADDRESS, text: reg_label.clone() });

            // Turnaround: Write expects STA-driven `10`; Read expects `Z0` (bit 0 = 0).
            let ta_ok = if is_read { (ta & 1) == 0 } else { ta == 0b10 };
            let ta_text = if ta_ok {
                if is_read { "TA Z0".into() } else { "TA 10".into() }
            } else {
                format!("TA ERR ({ta:02b})")
            };
            out(Annotation {
                start: ta_s,
                end: ta_e,
                row: 1,
                class: if ta_ok { class::ACK } else { class::ERROR },
                text: ta_text,
            });
            if !ta_ok && op_valid {
                let err_txt = if is_read {
                    format!("Turnaround error (no PHY response, TA={ta:02b})")
                } else {
                    format!("Turnaround error (expected 10, got {ta:02b})")
                };
                out(Annotation { start: ta_s, end: ta_e, row: 2, class: class::ERROR, text: err_txt });
            }

            out(Annotation {
                start: da_s,
                end: da_e,
                row: 1,
                class: if op_valid && ta_ok { class::DATA } else { class::WARN },
                text: format!("DATA {data_fmt}"),
            });

            let has_err = !op_valid || !ta_ok;
            let suffix = if !op_valid {
                " [OP ERR]"
            } else if !ta_ok {
                " [TA ERR]"
            } else {
                ""
            };
            let summary = format!("C22 {op_short} PHY {addr1} {reg_label} = {data_fmt}{suffix}");
            out(Annotation {
                start: fr_s,
                end: fr_e,
                row: 0,
                class: if has_err { class::ERROR } else { class::DATA },
                text: summary,
            });
            fout(ProtocolFrame {
                start: fr_s,
                end: fr_e,
                data: json!([
                    "CLAUSE22",
                    {
                        "op": op_name,
                        "phyad": addr1,
                        "regad": addr2,
                        "regName": clause22_reg_name(addr2),
                        "ta": ta,
                        "taOk": ta_ok,
                        "data": data,
                        "preambleBits": pre_len,
                    }
                ]),
            });
        } else {
            // IEEE 802.3 Clause 45 (`ST == 00`)
            out(Annotation { start: st_s, end: st_e, row: 1, class: class::CONTROL, text: "ST C45 (00)".into() });

            let (op_name, op_short, is_read) = match op {
                0b00 => ("Address", "ADDR", false),
                0b01 => ("Write", "WR", false),
                0b10 => ("Post-Read-Inc", "RD+INC", true),
                0b11 => ("Read", "RD", true),
                _ => unreachable!(),
            };
            out(Annotation {
                start: op_s,
                end: op_e,
                row: 1,
                class: class::CONTROL,
                text: format!("OP {op_name}"),
            });
            out(Annotation {
                start: a1_s,
                end: a1_e,
                row: 1,
                class: class::ADDRESS,
                text: format!("PRT {addr1}"),
            });
            let dev_label = match clause45_dev_name(addr2) {
                Some(name) => format!("{name} ({addr2})"),
                None => format!("DEV {addr2}"),
            };
            out(Annotation { start: a2_s, end: a2_e, row: 1, class: class::ADDRESS, text: dev_label.clone() });

            let ta_ok = if is_read { (ta & 1) == 0 } else { ta == 0b10 };
            let ta_text = if ta_ok {
                if is_read { "TA Z0".into() } else { "TA 10".into() }
            } else {
                format!("TA ERR ({ta:02b})")
            };
            out(Annotation {
                start: ta_s,
                end: ta_e,
                row: 1,
                class: if ta_ok { class::ACK } else { class::ERROR },
                text: ta_text,
            });
            if !ta_ok {
                let err_txt = if is_read {
                    format!("Turnaround error (no MMD response, TA={ta:02b})")
                } else {
                    format!("Turnaround error (expected 10, got {ta:02b})")
                };
                out(Annotation { start: ta_s, end: ta_e, row: 2, class: class::ERROR, text: err_txt });
            }

            let is_addr_op = op == 0b00;
            out(Annotation {
                start: da_s,
                end: da_e,
                row: 1,
                class: if !ta_ok {
                    class::WARN
                } else if is_addr_op {
                    class::ADDRESS
                } else {
                    class::DATA
                },
                text: if is_addr_op {
                    format!("ADDR {data_fmt}")
                } else {
                    format!("DATA {data_fmt}")
                },
            });

            let key = (addr1, addr2);
            let tracked_addr = if is_addr_op {
                if ta_ok {
                    c45_addr.insert(key, data);
                }
                Some(data)
            } else {
                let cur_a = c45_addr.get(&key).copied();
                if op == 0b10 {
                    if let Some(a) = cur_a {
                        c45_addr.insert(key, a.wrapping_add(1));
                    }
                }
                cur_a
            };

            let suffix = if ta_ok { "" } else { " [TA ERR]" };
            let summary = if is_addr_op {
                format!("C45 {op_short} PRT {addr1} {dev_label} = {data_fmt}{suffix}")
            } else if let Some(a) = tracked_addr {
                format!("C45 {op_short} PRT {addr1} {dev_label} @0x{a:04X} = {data_fmt}{suffix}")
            } else {
                format!("C45 {op_short} PRT {addr1} {dev_label} = {data_fmt}{suffix}")
            };
            let cls = if !ta_ok {
                class::ERROR
            } else if is_addr_op {
                class::ADDRESS
            } else {
                class::DATA
            };
            out(Annotation { start: fr_s, end: fr_e, row: 0, class: cls, text: summary });
            fout(ProtocolFrame {
                start: fr_s,
                end: fr_e,
                data: json!([
                    "CLAUSE45",
                    {
                        "op": op_name,
                        "prtad": addr1,
                        "devad": addr2,
                        "devName": clause45_dev_name(addr2),
                        "addr": tracked_addr,
                        "ta": ta,
                        "taOk": ta_ok,
                        "data": data,
                        "preambleBits": pre_len,
                    }
                ]),
            });
        }

        i += 32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Capture;

    struct MdioBuilder {
        buf: Vec<u8>,
        sp_half: usize,
    }

    impl MdioBuilder {
        fn new(sp_half: usize) -> Self {
            Self { buf: Vec::new(), sp_half }
        }

        fn bit(&mut self, mdio: bool) {
            let d = if mdio { 2u8 } else { 0u8 };
            self.buf.extend(std::iter::repeat(d).take(self.sp_half));
            self.buf.extend(std::iter::repeat(d | 1u8).take(self.sp_half));
        }

        fn bits_msb(&mut self, val: u32, count: usize) {
            for k in (0..count).rev() {
                self.bit(((val >> k) & 1) != 0);
            }
        }

        fn preamble(&mut self, count: usize) {
            for _ in 0..count {
                self.bit(true);
            }
        }

        fn frame(&mut self, pre: usize, st: u8, op: u8, a1: u8, a2: u8, ta: u8, data: u16) {
            self.preamble(pre);
            self.bits_msb(st as u32, 2);
            self.bits_msb(op as u32, 2);
            self.bits_msb(a1 as u32, 5);
            self.bits_msb(a2 as u32, 5);
            self.bits_msb(ta as u32, 2);
            self.bits_msb(data as u32, 16);
        }

        fn into_snap(self) -> Snapshot {
            let cap = Capture::new(12_000_000, 2);
            cap.append(&self.buf);
            cap.snapshot()
        }
    }

    fn run_mdio(snap: &Snapshot, cfg: MdioConfig) -> (Vec<Vec<Annotation>>, Vec<ProtocolFrame>) {
        let cancel = AtomicBool::new(false);
        let mut rows = vec![Vec::new(); 3];
        let mut frames = Vec::new();
        decode_with_frames(
            &cfg,
            snap,
            &cancel,
            &mut |a| rows[a.row as usize].push(a),
            &mut |f| frames.push(f),
        );
        (rows, frames)
    }

    #[test]
    fn decodes_clause22_read_write_and_mii_register_names() {
        let mut b = MdioBuilder::new(2);
        b.frame(32, 0b01, 0b10, 1, 0, 0b10, 0x3100); // Read PHY 1 BMCR
        b.frame(32, 0b01, 0b01, 1, 0, 0b10, 0x8000); // Write PHY 1 BMCR (reset)
        b.frame(32, 0b01, 0b10, 1, 1, 0b00, 0x782D); // Read PHY 1 BMSR with Z=0, TA=00 (valid)
        b.frame(32, 0b01, 0b10, 1, 17, 0b10, 0x0007); // Vendor reg 17
        let (rows, frames) = run_mdio(&b.into_snap(), MdioConfig::default());
        assert!(rows[2].is_empty(), "unexpected errors: {:?}", rows[2]);
        let texts: Vec<&str> = rows[0].iter().map(|a| a.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "C22 RD PHY 1 BMCR (0x00) = 0x3100",
                "C22 WR PHY 1 BMCR (0x00) = 0x8000",
                "C22 RD PHY 1 BMSR (0x01) = 0x782D",
                "C22 RD PHY 1 REG 17 (0x11) = 0x0007",
            ]
        );
        assert_eq!(frames.len(), 4);
    }

    #[test]
    fn decodes_clause45_address_read_write_and_post_read_increment() {
        let mut b = MdioBuilder::new(2);
        b.frame(32, 0b00, 0b00, 0, 1, 0b10, 0xA010); // Address PRT 0 PMA/PMD = 0xA010
        b.frame(32, 0b00, 0b11, 0, 1, 0b10, 0x0032); // Read @0xA010
        b.frame(32, 0b00, 0b10, 0, 1, 0b10, 0x1111); // Post-Read-Inc @0xA010 -> 0xA011
        b.frame(32, 0b00, 0b01, 0, 1, 0b10, 0x2222); // Write @0xA011
        // Read with no prior address on DEV 31 and no slave response (TA = 11)
        b.frame(32, 0b00, 0b10, 0, 31, 0b11, 0xFFFF);
        let (rows, frames) = run_mdio(&b.into_snap(), MdioConfig::default());
        let texts: Vec<&str> = rows[0].iter().map(|a| a.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "C45 ADDR PRT 0 PMA/PMD (1) = 0xA010",
                "C45 RD PRT 0 PMA/PMD (1) @0xA010 = 0x0032",
                "C45 RD+INC PRT 0 PMA/PMD (1) @0xA010 = 0x1111",
                "C45 WR PRT 0 PMA/PMD (1) @0xA011 = 0x2222",
                "C45 RD+INC PRT 0 Vendor 2 (31) = 0xFFFF [TA ERR]",
            ]
        );
        assert_eq!(rows[2].len(), 1);
        assert!(rows[2][0].text.contains("no MMD response"));
        assert_eq!(frames.len(), 5);
    }

    #[test]
    fn supports_preamble_suppression_and_strict_preamble_filtering() {
        let mut b = MdioBuilder::new(2);
        b.frame(0, 0b01, 0b10, 2, 2, 0b10, 0x0007); // 0 preamble bits (preamble suppression)
        b.frame(32, 0b01, 0b10, 2, 3, 0b10, 0xC0F1); // full 32-bit preamble
        let snap = b.into_snap();

        let (rows_opt, _) = run_mdio(&snap, MdioConfig { min_preamble: 0, ..MdioConfig::default() });
        assert_eq!(rows_opt[0].len(), 2);

        let (rows_strict, _) = run_mdio(&snap, MdioConfig { min_preamble: 32, ..MdioConfig::default() });
        assert_eq!(rows_strict[0].len(), 1);
        assert_eq!(rows_strict[0][0].text, "C22 RD PHY 2 PHYIDR2 (0x03) = 0xC0F1");
    }

    #[test]
    fn flags_invalid_c22_op_and_write_ta_error_and_handles_empty_capture() {
        let mut b = MdioBuilder::new(2);
        b.frame(32, 0b01, 0b00, 1, 0, 0b10, 0x1234); // invalid C22 OP 00
        b.frame(32, 0b01, 0b01, 1, 0, 0b00, 0x5678); // bad write TA 00 (must be 10)
        let (rows, _) = run_mdio(&b.into_snap(), MdioConfig::default());
        assert_eq!(rows[0].len(), 2);
        assert!(rows[0][0].text.contains("[OP ERR]"));
        assert!(rows[0][1].text.contains("[TA ERR]"));
        assert_eq!(rows[2].len(), 2);

        let empty = Capture::new(1_000_000, 2);
        let (erows, eframes) = run_mdio(&empty.snapshot(), MdioConfig::default());
        assert!(erows.iter().all(Vec::is_empty));
        assert!(eframes.is_empty());
    }
}
