//! Clean-room IEEE Std 1149.1 JTAG TAP controller decoder.
//!
//! Tracks the 16-state Test Access Port (TAP) state machine on rising edges of
//! `TCK` (sampling `TMS`), handles asynchronous active-low `TRST#` resets,
//! shifts arbitrary-length LSB-first `IR` and `DR` bitstreams on `TDI`/`TDO`,
//! and emits structured `ProtocolFrame`s (`"jtag"`) for stacked decoders.

use super::{class, fmt_value, Annotation, Format, ProtocolFrame};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JtagConfig {
    pub tdi: Option<u8>,
    pub tdo: Option<u8>,
    pub tck: u8,
    pub tms: u8,
    pub trst: Option<u8>,
    pub srst: Option<u8>,
    pub format: Format,
}

impl Default for JtagConfig {
    fn default() -> Self {
        JtagConfig {
            tdi: Some(2),
            tdo: Some(3),
            tck: 0,
            tms: 1,
            trst: None,
            srst: None,
            format: Format::Hex,
        }
    }
}

/// IEEE Std 1149.1 16-state TAP controller FSM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapState {
    TestLogicReset,
    RunTestIdle,
    SelectDrScan,
    CaptureDr,
    ShiftDr,
    Exit1Dr,
    PauseDr,
    Exit2Dr,
    UpdateDr,
    SelectIrScan,
    CaptureIr,
    ShiftIr,
    Exit1Ir,
    PauseIr,
    Exit2Ir,
    UpdateIr,
}

impl TapState {
    pub fn name(self) -> &'static str {
        match self {
            TapState::TestLogicReset => "TEST-LOGIC-RESET",
            TapState::RunTestIdle => "RUN-TEST/IDLE",
            TapState::SelectDrScan => "SELECT-DR-SCAN",
            TapState::CaptureDr => "CAPTURE-DR",
            TapState::ShiftDr => "SHIFT-DR",
            TapState::Exit1Dr => "EXIT1-DR",
            TapState::PauseDr => "PAUSE-DR",
            TapState::Exit2Dr => "EXIT2-DR",
            TapState::UpdateDr => "UPDATE-DR",
            TapState::SelectIrScan => "SELECT-IR-SCAN",
            TapState::CaptureIr => "CAPTURE-IR",
            TapState::ShiftIr => "SHIFT-IR",
            TapState::Exit1Ir => "EXIT1-IR",
            TapState::PauseIr => "PAUSE-IR",
            TapState::Exit2Ir => "EXIT2-IR",
            TapState::UpdateIr => "UPDATE-IR",
        }
    }

    /// Standard IEEE Std 1149.1 transition function on a rising edge of TCK.
    pub fn next(self, tms: bool) -> TapState {
        match (self, tms) {
            (TapState::TestLogicReset, false) => TapState::RunTestIdle,
            (TapState::TestLogicReset, true) => TapState::TestLogicReset,

            (TapState::RunTestIdle, false) => TapState::RunTestIdle,
            (TapState::RunTestIdle, true) => TapState::SelectDrScan,

            (TapState::SelectDrScan, false) => TapState::CaptureDr,
            (TapState::SelectDrScan, true) => TapState::SelectIrScan,

            (TapState::CaptureDr, false) => TapState::ShiftDr,
            (TapState::CaptureDr, true) => TapState::Exit1Dr,

            (TapState::ShiftDr, false) => TapState::ShiftDr,
            (TapState::ShiftDr, true) => TapState::Exit1Dr,

            (TapState::Exit1Dr, false) => TapState::PauseDr,
            (TapState::Exit1Dr, true) => TapState::UpdateDr,

            (TapState::PauseDr, false) => TapState::PauseDr,
            (TapState::PauseDr, true) => TapState::Exit2Dr,

            (TapState::Exit2Dr, false) => TapState::ShiftDr,
            (TapState::Exit2Dr, true) => TapState::UpdateDr,

            (TapState::UpdateDr, false) => TapState::RunTestIdle,
            (TapState::UpdateDr, true) => TapState::SelectDrScan,

            (TapState::SelectIrScan, false) => TapState::CaptureIr,
            (TapState::SelectIrScan, true) => TapState::TestLogicReset,

            (TapState::CaptureIr, false) => TapState::ShiftIr,
            (TapState::CaptureIr, true) => TapState::Exit1Ir,

            (TapState::ShiftIr, false) => TapState::ShiftIr,
            (TapState::ShiftIr, true) => TapState::Exit1Ir,

            (TapState::Exit1Ir, false) => TapState::PauseIr,
            (TapState::Exit1Ir, true) => TapState::UpdateIr,

            (TapState::PauseIr, false) => TapState::PauseIr,
            (TapState::PauseIr, true) => TapState::Exit2Ir,

            (TapState::Exit2Ir, false) => TapState::ShiftIr,
            (TapState::Exit2Ir, true) => TapState::UpdateIr,

            (TapState::UpdateIr, false) => TapState::RunTestIdle,
            (TapState::UpdateIr, true) => TapState::SelectDrScan,
        }
    }
}

/// Format an arbitrary-width MSB-first bit string (`'0'`/`'1'`) as hex (e.g. `0x1FE`).
fn fmt_bits_hex(msb_bits: &str) -> String {
    if msb_bits.is_empty() {
        return "0x0".into();
    }
    let bytes = msb_bits.as_bytes();
    let mut digits = Vec::with_capacity(bytes.len().div_ceil(4));
    let mut i = bytes.len();
    while i > 0 {
        let start = i.saturating_sub(4);
        let mut nib = 0u8;
        for &b in &bytes[start..i] {
            nib = (nib << 1) | u8::from(b == b'1');
        }
        digits.push(match nib {
            0..=9 => (b'0' + nib) as char,
            _ => (b'A' + (nib - 10)) as char,
        });
        i = start;
    }
    digits.reverse();
    let trimmed: String = digits.into_iter().skip_while(|&c| c == '0').collect();
    if trimmed.is_empty() {
        "0x0".into()
    } else {
        format!("0x{trimmed}")
    }
}

fn fmt_bits(msb_bits: &str, f: Format) -> String {
    match f {
        Format::Hex => fmt_bits_hex(msb_bits),
        Format::Bin => msb_bits.to_string(),
        Format::Dec => {
            if msb_bits.len() <= 128 {
                u128::from_str_radix(msb_bits, 2)
                    .map(|v| v.to_string())
                    .unwrap_or_else(|_| fmt_bits_hex(msb_bits))
            } else {
                fmt_bits_hex(msb_bits)
            }
        }
        Format::Ascii => {
            if !msb_bits.is_empty() && msb_bits.len() <= 8 {
                if let Ok(v) = u32::from_str_radix(msb_bits, 2) {
                    return fmt_value(v, msb_bits.len() as u8, Format::Ascii);
                }
            }
            fmt_bits_hex(msb_bits)
        }
    }
}

pub fn decode_with_frames(
    c: &JtagConfig,
    s: &Snapshot,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Annotation),
    fout: &mut dyn FnMut(ProtocolFrame),
) {
    let tck_m = channel_mask(c.tck);
    let tms_m = channel_mask(c.tms);
    let tdi_m = c.tdi.map_or(0u64, channel_mask);
    let tdo_m = c.tdo.map_or(0u64, channel_mask);
    let trst_m = c.trst.map_or(0u64, channel_mask);
    let srst_m = c.srst.map_or(0u64, channel_mask);
    let watch_mask = tck_m | trst_m | srst_m;

    let mut prev = s.get(0);
    let mut pos = 0u64;
    let mut n = 0u32;

    // Default resting TAP state when capturing mid-session is RUN-TEST/IDLE.
    // A 5-clock TMS=1 sequence or TRST# assertion brings the FSM to TEST-LOGIC-RESET.
    let mut state = TapState::RunTestIdle;
    let mut pending_state: Option<(TapState, u64)> = None;
    let mut last_tck_edge: Option<u64> = None;
    let mut prev_tck_period: Option<u64> = None;

    // Shifted bits accumulated in LSB-first arrival order.
    let mut shift_start: Option<u64> = None;
    let mut tdi_lsb: Vec<u8> = Vec::new();
    let mut tdo_lsb: Vec<u8> = Vec::new();

    // Active-low SRST# pulse tracking (informational; does not reset TAP).
    let mut srst_low_start: Option<u64> = None;

    let emit_state = |st: TapState,
                      start: u64,
                      end: u64,
                      out: &mut dyn FnMut(Annotation),
                      fout: &mut dyn FnMut(ProtocolFrame)| {
        let name = st.name();
        let cls = match st {
            TapState::TestLogicReset => class::WARN,
            TapState::ShiftIr | TapState::ShiftDr => class::DATA,
            TapState::UpdateIr | TapState::UpdateDr => class::ACK,
            _ => class::CONTROL,
        };
        out(Annotation { start, end, row: 2, class: cls, text: name.into() });
        fout(ProtocolFrame { start, end, data: json!(["NEW STATE", name]) });
    };

    while let Some(e) = s.next_change(watch_mask, pos) {
        n += 1;
        if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let v = s.get(e);
        let changed = prev ^ v;
        let was = prev;
        prev = v;
        pos = e;

        // Track optional active-low SRST# pulses without altering TAP FSM state.
        if srst_m != 0 && (changed & srst_m != 0) {
            let now_low = (v & srst_m) == 0;
            if now_low {
                srst_low_start = Some(e);
            } else if let Some(ss) = srst_low_start.take() {
                out(Annotation { start: ss, end: e, row: 2, class: class::WARN, text: "SRST#".into() });
            }
        }

        // Handle optional active-low asynchronous TRST# falling edge (1 -> 0).
        // Checking transitions rather than sample 0 avoids false resets on captures
        // whose first sample is a zeroed hardware-init artifact.
        let trst_fell = trst_m != 0 && (was & trst_m != 0) && (v & trst_m == 0);
        let trst_low = trst_m != 0 && (v & trst_m == 0);
        if trst_fell {
            if let Some((pst, pss)) = pending_state.take() {
                emit_state(pst, pss, e, out, fout);
            }
            shift_start = None;
            tdi_lsb.clear();
            tdo_lsb.clear();
            state = TapState::TestLogicReset;
            pending_state = Some((TapState::TestLogicReset, e));
        }

        // TAP state transitions and TDI/TDO sampling occur on rising edges of TCK.
        let tck_rising = (changed & tck_m != 0) && (v & tck_m != 0);
        if !tck_rising {
            continue;
        }

        if let Some(prev_e) = last_tck_edge {
            prev_tck_period = Some(e.saturating_sub(prev_e).max(1));
        }
        last_tck_edge = Some(e);

        if trst_low {
            // While TRST# is asserted low, the TAP controller stays in TEST-LOGIC-RESET.
            if let Some((pst, pss)) = pending_state.take() {
                if pss < e {
                    emit_state(pst, pss, e, out, fout);
                }
            }
            shift_start = None;
            tdi_lsb.clear();
            tdo_lsb.clear();
            state = TapState::TestLogicReset;
            pending_state = Some((TapState::TestLogicReset, e));
            continue;
        }

        // Close previous state span at this rising edge of TCK.
        if let Some((pst, pss)) = pending_state.take() {
            emit_state(pst, pss, e, out, fout);
        }

        // Per IEEE 1149.1, TDI and TDO shift on each rising edge of TCK while
        // currently in SHIFT-IR or SHIFT-DR (including the edge exiting to EXIT1).
        if matches!(state, TapState::ShiftIr | TapState::ShiftDr) {
            if shift_start.is_none() {
                shift_start = Some(e);
            }
            if c.tdi.is_some() {
                tdi_lsb.push(if (v & tdi_m) != 0 { b'1' } else { b'0' });
            }
            if c.tdo.is_some() {
                tdo_lsb.push(if (v & tdo_m) != 0 { b'1' } else { b'0' });
            }
        }

        let tms = (v & tms_m) != 0;
        let next_state = state.next(tms);

        match next_state {
            TapState::TestLogicReset | TapState::CaptureIr | TapState::CaptureDr => {
                shift_start = None;
                tdi_lsb.clear();
                tdo_lsb.clear();
            }
            TapState::UpdateIr | TapState::UpdateDr => {
                if let Some(ss) = shift_start.take() {
                    let is_ir = next_state == TapState::UpdateIr;
                    let prefix = if is_ir { "IR" } else { "DR" };
                    let cls = if is_ir { class::ADDRESS } else { class::DATA };
                    if c.tdi.is_some() && !tdi_lsb.is_empty() {
                        let msb: String = tdi_lsb.iter().rev().map(|&b| b as char).collect();
                        let nbits = msb.len();
                        fout(ProtocolFrame {
                            start: ss,
                            end: e,
                            data: json!([format!("{prefix} TDI"), msb]),
                        });
                        out(Annotation {
                            start: ss,
                            end: e,
                            row: 0,
                            class: cls,
                            text: format!("{prefix} {} ({nbits}b)", fmt_bits(&msb, c.format)),
                        });
                    }
                    if c.tdo.is_some() && !tdo_lsb.is_empty() {
                        let msb: String = tdo_lsb.iter().rev().map(|&b| b as char).collect();
                        let nbits = msb.len();
                        fout(ProtocolFrame {
                            start: ss,
                            end: e,
                            data: json!([format!("{prefix} TDO"), msb]),
                        });
                        out(Annotation {
                            start: ss,
                            end: e,
                            row: 1,
                            class: cls,
                            text: format!("{prefix} {} ({nbits}b)", fmt_bits(&msb, c.format)),
                        });
                    }
                }
                tdi_lsb.clear();
                tdo_lsb.clear();
            }
            _ => {}
        }

        state = next_state;
        pending_state = Some((next_state, e));
    }

    // Flush the final state span using the last observed TCK period.
    if let Some((pst, pss)) = pending_state.take() {
        let end = pss.saturating_add(prev_tck_period.unwrap_or(1)).min(s.len);
        emit_state(pst, pss, end, out, fout);
    }
    if let Some(ss) = srst_low_start.take() {
        out(Annotation { start: ss, end: s.len, row: 2, class: class::WARN, text: "SRST#".into() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    fn clock_step(b: &mut Builder, tck: u8, tms: u8, tdi: u8, tdo: u8, tms_v: bool, tdi_v: bool, tdo_v: bool) {
        b.set(tms, tms_v);
        b.set(tdi, tdi_v);
        b.set(tdo, tdo_v);
        b.hold(3);
        b.set(tck, true);
        b.hold(4);
        b.set(tck, false);
        b.hold(3);
    }

    #[test]
    fn tap_fsm_transitions_all_16_states() {
        // Verify full IEEE 1149.1 16-state transition graph.
        use TapState::*;
        assert_eq!(TestLogicReset.next(true), TestLogicReset);
        assert_eq!(TestLogicReset.next(false), RunTestIdle);
        assert_eq!(RunTestIdle.next(false), RunTestIdle);
        assert_eq!(RunTestIdle.next(true), SelectDrScan);
        assert_eq!(SelectDrScan.next(false), CaptureDr);
        assert_eq!(SelectDrScan.next(true), SelectIrScan);
        assert_eq!(CaptureDr.next(false), ShiftDr);
        assert_eq!(CaptureDr.next(true), Exit1Dr);
        assert_eq!(ShiftDr.next(false), ShiftDr);
        assert_eq!(ShiftDr.next(true), Exit1Dr);
        assert_eq!(Exit1Dr.next(false), PauseDr);
        assert_eq!(Exit1Dr.next(true), UpdateDr);
        assert_eq!(PauseDr.next(false), PauseDr);
        assert_eq!(PauseDr.next(true), Exit2Dr);
        assert_eq!(Exit2Dr.next(false), ShiftDr);
        assert_eq!(Exit2Dr.next(true), UpdateDr);
        assert_eq!(UpdateDr.next(false), RunTestIdle);
        assert_eq!(UpdateDr.next(true), SelectDrScan);
        assert_eq!(SelectIrScan.next(false), CaptureIr);
        assert_eq!(SelectIrScan.next(true), TestLogicReset);
        assert_eq!(CaptureIr.next(false), ShiftIr);
        assert_eq!(CaptureIr.next(true), Exit1Ir);
        assert_eq!(ShiftIr.next(false), ShiftIr);
        assert_eq!(ShiftIr.next(true), Exit1Ir);
        assert_eq!(Exit1Ir.next(false), PauseIr);
        assert_eq!(Exit1Ir.next(true), UpdateIr);
        assert_eq!(PauseIr.next(false), PauseIr);
        assert_eq!(PauseIr.next(true), Exit2Ir);
        assert_eq!(Exit2Ir.next(false), ShiftIr);
        assert_eq!(Exit2Ir.next(true), UpdateIr);
        assert_eq!(UpdateIr.next(false), RunTestIdle);
        assert_eq!(UpdateIr.next(true), SelectDrScan);
    }

    #[test]
    fn decodes_ir_and_dr_scans_with_protocol_frames() {
        // ch0=TCK, ch1=TMS, ch2=TDI, ch3=TDO
        let mut b = Builder::new(0);
        // Navigate: RUN-TEST/IDLE -> SELECT-DR -> SELECT-IR -> CAPTURE-IR -> SHIFT-IR
        clock_step(&mut b, 0, 1, 2, 3, true, false, false);
        clock_step(&mut b, 0, 1, 2, 3, true, false, false);
        clock_step(&mut b, 0, 1, 2, 3, false, false, false);
        clock_step(&mut b, 0, 1, 2, 3, false, false, false);
        // Shift 4-bit IR: TDI=0xE (1110 -> LSB first: 0,1,1,1), TDO=0x1 (0001 -> LSB first: 1,0,0,0)
        clock_step(&mut b, 0, 1, 2, 3, false, false, true);
        clock_step(&mut b, 0, 1, 2, 3, false, true, false);
        clock_step(&mut b, 0, 1, 2, 3, false, true, false);
        clock_step(&mut b, 0, 1, 2, 3, true, true, false); // last bit + EXIT1-IR
        // EXIT1-IR -> UPDATE-IR -> RUN-TEST/IDLE
        clock_step(&mut b, 0, 1, 2, 3, true, false, false);
        clock_step(&mut b, 0, 1, 2, 3, false, false, false);

        // Navigate: RUN-TEST/IDLE -> SELECT-DR -> CAPTURE-DR -> SHIFT-DR
        clock_step(&mut b, 0, 1, 2, 3, true, false, false);
        clock_step(&mut b, 0, 1, 2, 3, false, false, false);
        clock_step(&mut b, 0, 1, 2, 3, false, false, false);
        // Shift 8-bit DR with pause/resume: TDI=0xA5, TDO=0x3C
        let (tdi_val, tdo_val) = (0xA5u8, 0x3Cu8);
        for i in 0..4 {
            let last = i == 3;
            clock_step(&mut b, 0, 1, 2, 3, last, (tdi_val >> i) & 1 == 1, (tdo_val >> i) & 1 == 1);
        }
        // EXIT1-DR -> PAUSE-DR -> EXIT2-DR -> SHIFT-DR
        clock_step(&mut b, 0, 1, 2, 3, false, false, false);
        clock_step(&mut b, 0, 1, 2, 3, true, false, false);
        clock_step(&mut b, 0, 1, 2, 3, false, false, false);
        for i in 4..8 {
            let last = i == 7;
            clock_step(&mut b, 0, 1, 2, 3, last, (tdi_val >> i) & 1 == 1, (tdo_val >> i) & 1 == 1);
        }
        // EXIT1-DR -> UPDATE-DR -> RUN-TEST/IDLE
        clock_step(&mut b, 0, 1, 2, 3, true, false, false);
        clock_step(&mut b, 0, 1, 2, 3, false, false, false);
        b.hold(10);

        let snap = b.snap(1_000_000);
        let cfg = JtagConfig::default();
        let mut anns = Vec::new();
        let mut frames = Vec::new();
        decode_with_frames(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a), &mut |f| frames.push(f));

        let tdi_anns: Vec<&str> = anns.iter().filter(|a| a.row == 0).map(|a| a.text.as_str()).collect();
        let tdo_anns: Vec<&str> = anns.iter().filter(|a| a.row == 1).map(|a| a.text.as_str()).collect();
        assert_eq!(tdi_anns, ["IR 0xE (4b)", "DR 0xA5 (8b)"]);
        assert_eq!(tdo_anns, ["IR 0x1 (4b)", "DR 0x3C (8b)"]);

        assert!(frames.iter().any(|f| f.data == json!(["IR TDI", "1110"])));
        assert!(frames.iter().any(|f| f.data == json!(["IR TDO", "0001"])));
        assert!(frames.iter().any(|f| f.data == json!(["DR TDI", "10100101"])));
        assert!(frames.iter().any(|f| f.data == json!(["DR TDO", "00111100"])));
        assert!(frames.iter().any(|f| f.data == json!(["NEW STATE", "UPDATE-IR"])));
        assert!(frames.iter().any(|f| f.data == json!(["NEW STATE", "UPDATE-DR"])));
    }

    #[test]
    fn trst_resets_tap_and_aborts_in_progress_shift() {
        // ch0=TCK, ch1=TMS, ch2=TDI, ch3=TDO, ch4=TRST# (active low, idle high)
        let mut b = Builder::new(1 << 4);
        // Enter SHIFT-DR and shift 2 bits
        clock_step(&mut b, 0, 1, 2, 3, true, false, false);
        clock_step(&mut b, 0, 1, 2, 3, false, false, false);
        clock_step(&mut b, 0, 1, 2, 3, false, false, false);
        clock_step(&mut b, 0, 1, 2, 3, false, true, true);
        clock_step(&mut b, 0, 1, 2, 3, false, true, true);
        // Assert TRST# low asynchronously
        b.set(4, false);
        b.hold(10);
        b.set(4, true);
        b.hold(10);
        // Clock with TMS=1: must stay in TEST-LOGIC-RESET, then TMS=0 -> RUN-TEST/IDLE
        clock_step(&mut b, 0, 1, 2, 3, true, false, false);
        clock_step(&mut b, 0, 1, 2, 3, false, false, false);

        let snap = b.snap(1_000_000);
        let cfg = JtagConfig { trst: Some(4), ..Default::default() };
        let mut anns = Vec::new();
        let mut frames = Vec::new();
        decode_with_frames(&cfg, &snap, &AtomicBool::new(false), &mut |a| anns.push(a), &mut |f| frames.push(f));

        // Aborted DR shift must not emit any TDI/TDO scan
        assert!(anns.iter().all(|a| a.row != 0 && a.row != 1));
        let states: Vec<&str> = frames
            .iter()
            .filter_map(|f| {
                if f.data.get(0).and_then(|v| v.as_str()) == Some("NEW STATE") {
                    f.data.get(1).and_then(|v| v.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(states.last().copied(), Some("RUN-TEST/IDLE"));
        assert!(states.contains(&"TEST-LOGIC-RESET"));
    }

    #[test]
    fn formats_arbitrary_width_bitstrings() {
        // 68-bit shift (> u64)
        let bits = "1010".to_string() + &"0000".repeat(15) + "1111";
        assert_eq!(fmt_bits(&bits, Format::Hex), "0xA000000000000000F");
        assert_eq!(fmt_bits("00000000", Format::Hex), "0x0");
    }
}
