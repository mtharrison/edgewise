//! Clean-room MIT Epson RTC-8564JE / RTC-8564NB I²C real-time clock stacked decoder.
//!
//! Implemented strictly from the Epson RTC-8564JE / RTC-8564NB datasheet
//! (7-bit I²C address `0x51`, registers `0x00`..`0x0F`, BCD calendar/clock,
//! alarms, CLKOUT, and countdown timer).

use super::{class, Annotation, ProtocolFrame};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

const RTC8564_ADDR: u8 = 0x51;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Rtc8564Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u32>,
}

fn bcd_to_u8(b: u8) -> u8 {
    ((b >> 4) & 0x0F) * 10 + (b & 0x0F)
}

fn weekday_name(w: u8) -> &'static str {
    match w & 0x07 {
        0 => "Sun",
        1 => "Mon",
        2 => "Tue",
        3 => "Wed",
        4 => "Thu",
        5 => "Fri",
        6 => "Sat",
        _ => "?",
    }
}

/// Extract the sample span for bits `[lsb..=msb]` (0 = LSB, 7 = MSB) from an I²C
/// `BITS` array (which is stored LSB-first: index 0 = bit 0, index 7 = bit 7).
fn bit_span(bits: Option<&[[u64; 3]; 8]>, msb: usize, lsb: usize, fallback: (u64, u64)) -> (u64, u64) {
    if let Some(b) = bits {
        let s = b[msb][1];
        let e = b[lsb][2];
        if s <= e {
            return (s, e);
        }
    }
    fallback
}

#[derive(Default)]
struct DateTimeAcc {
    active: bool,
    is_write: bool,
    start: u64,
    sec: Option<u8>,
    min: Option<u8>,
    hour: Option<u8>,
    day: Option<u8>,
    month: Option<u8>,
    year: Option<u8>,
    century: bool,
}

impl DateTimeAcc {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn flush_if_complete(&mut self, end: u64, rows: &mut [Vec<Annotation>]) {
        if let (Some(sec), Some(min), Some(hour), Some(day), Some(month), Some(year)) =
            (self.sec, self.min, self.hour, self.day, self.month, self.year)
        {
            let verb = if self.is_write { "Write" } else { "Read" };
            rows[0].push(Annotation {
                start: self.start,
                end,
                row: 0,
                class: class::ADDRESS,
                text: format!("{verb} date/time: {day:02}.{month:02}.{year:02} {hour:02}:{min:02}:{sec:02}"),
            });
            let _ = self.century;
            self.reset();
        }
    }
}

fn parse_i2c_bits(frame: &ProtocolFrame) -> Option<[[u64; 3]; 8]> {
    let arr = frame.data.get(1)?.as_array()?;
    if arr.len() != 8 {
        return None;
    }
    let mut out = [[0u64; 3]; 8];
    for (i, item) in arr.iter().enumerate() {
        let tup = item.as_array()?;
        if tup.len() < 3 {
            return None;
        }
        out[i] = [tup[0].as_u64()?, tup[1].as_u64()?, tup[2].as_u64()?];
    }
    Some(out)
}

fn emit_reg(
    reg: u8,
    val: u8,
    is_write: bool,
    start: u64,
    end: u64,
    bits: Option<&[[u64; 3]; 8]>,
    dt: &mut DateTimeAcc,
    rows: &mut [Vec<Annotation>],
) {
    let verb = if is_write { "Write" } else { "Read" };
    rows[1].push(Annotation {
        start,
        end,
        row: 1,
        class: class::DATA,
        text: format!("{verb} register {reg:02X}: {val:02X}"),
    });

    let fb = (start, end);
    match reg {
        0x00 => {
            let stop = (val >> 5) & 1;
            let test1 = (val >> 7) & 1;
            let testc = (val >> 3) & 1;
            rows[2].push(Annotation {
                start,
                end,
                row: 2,
                class: class::CONTROL,
                text: format!("Control 1: STOP={stop}, TEST1={test1}, TESTC={testc}"),
            });
        }
        0x01 => {
            let ti_tp = (val >> 4) & 1;
            let af = (val >> 3) & 1;
            let tf = (val >> 2) & 1;
            let aie = (val >> 1) & 1;
            let tie = val & 1;
            rows[2].push(Annotation {
                start,
                end,
                row: 2,
                class: class::CONTROL,
                text: format!("Control 2: TI/TP={ti_tp}, AF={af}, TF={tf}, AIE={aie}, TIE={tie}"),
            });
        }
        0x02 => {
            let vl = (val >> 7) & 1;
            let sec = bcd_to_u8(val & 0x7F);
            let (vl_s, vl_e) = bit_span(bits, 7, 7, fb);
            let (s_s, s_e) = bit_span(bits, 6, 0, fb);
            rows[2].push(Annotation {
                start: vl_s,
                end: vl_e,
                row: 2,
                class: if vl == 1 { class::WARN } else { class::CONTROL },
                text: format!("Voltage low: {vl}"),
            });
            rows[2].push(Annotation {
                start: s_s,
                end: s_e,
                row: 2,
                class: class::DATA,
                text: format!("Second: {sec}"),
            });
            if !dt.active {
                dt.active = true;
                dt.is_write = is_write;
                dt.start = start;
            }
            dt.sec = Some(sec);
        }
        0x03 => {
            let min = bcd_to_u8(val & 0x7F);
            let (m_s, m_e) = bit_span(bits, 6, 0, fb);
            rows[2].push(Annotation {
                start: m_s,
                end: m_e,
                row: 2,
                class: class::DATA,
                text: format!("Minute: {min}"),
            });
            dt.min = Some(min);
        }
        0x04 => {
            let hour = bcd_to_u8(val & 0x3F);
            let (h_s, h_e) = bit_span(bits, 5, 0, fb);
            rows[2].push(Annotation {
                start: h_s,
                end: h_e,
                row: 2,
                class: class::DATA,
                text: format!("Hour: {hour}"),
            });
            dt.hour = Some(hour);
        }
        0x05 => {
            let day = bcd_to_u8(val & 0x3F);
            let (d_s, d_e) = bit_span(bits, 5, 0, fb);
            rows[2].push(Annotation {
                start: d_s,
                end: d_e,
                row: 2,
                class: class::DATA,
                text: format!("Day: {day}"),
            });
            dt.day = Some(day);
        }
        0x06 => {
            let wd = val & 0x07;
            let (w_s, w_e) = bit_span(bits, 2, 0, fb);
            rows[2].push(Annotation {
                start: w_s,
                end: w_e,
                row: 2,
                class: class::DATA,
                text: format!("Weekday: {wd} ({})", weekday_name(wd)),
            });
        }
        0x07 => {
            let c = (val >> 7) & 1;
            let mon = bcd_to_u8(val & 0x1F);
            let (c_s, c_e) = bit_span(bits, 7, 7, fb);
            let (m_s, m_e) = bit_span(bits, 4, 0, fb);
            rows[2].push(Annotation {
                start: c_s,
                end: c_e,
                row: 2,
                class: class::CONTROL,
                text: format!("Century bit: {c}"),
            });
            rows[2].push(Annotation {
                start: m_s,
                end: m_e,
                row: 2,
                class: class::DATA,
                text: format!("Month: {mon}"),
            });
            dt.century = c != 0;
            dt.month = Some(mon);
        }
        0x08 => {
            let yr = bcd_to_u8(val);
            rows[2].push(Annotation {
                start,
                end,
                row: 2,
                class: class::DATA,
                text: format!("Year: {yr}"),
            });
            dt.year = Some(yr);
            dt.flush_if_complete(end, rows);
        }
        0x09 => {
            let ae = (val >> 7) & 1;
            let min = bcd_to_u8(val & 0x7F);
            rows[2].push(Annotation {
                start,
                end,
                row: 2,
                class: class::DATA,
                text: format!("Minute alarm: {min} (AE={ae})"),
            });
        }
        0x0A => {
            let ae = (val >> 7) & 1;
            let hr = bcd_to_u8(val & 0x3F);
            rows[2].push(Annotation {
                start,
                end,
                row: 2,
                class: class::DATA,
                text: format!("Hour alarm: {hr} (AE={ae})"),
            });
        }
        0x0B => {
            let ae = (val >> 7) & 1;
            let day = bcd_to_u8(val & 0x3F);
            rows[2].push(Annotation {
                start,
                end,
                row: 2,
                class: class::DATA,
                text: format!("Day alarm: {day} (AE={ae})"),
            });
        }
        0x0C => {
            let ae = (val >> 7) & 1;
            let wd = val & 0x07;
            rows[2].push(Annotation {
                start,
                end,
                row: 2,
                class: class::DATA,
                text: format!("Weekday alarm: {} (AE={ae})", weekday_name(wd)),
            });
        }
        0x0D => {
            let fe = (val >> 7) & 1;
            let freq = match val & 0x03 {
                0 => "32.768 kHz",
                1 => "1024 Hz",
                2 => "32 Hz",
                _ => "1 Hz",
            };
            rows[2].push(Annotation {
                start,
                end,
                row: 2,
                class: class::CONTROL,
                text: format!("CLKOUT: FE={fe}, freq={freq}"),
            });
        }
        0x0E => {
            let te = (val >> 7) & 1;
            let clk = match val & 0x03 {
                0 => "4096 Hz",
                1 => "64 Hz",
                2 => "1 Hz",
                _ => "1/60 Hz",
            };
            rows[2].push(Annotation {
                start,
                end,
                row: 2,
                class: class::CONTROL,
                text: format!("Timer control: TE={te}, clock={clk}"),
            });
        }
        0x0F => {
            rows[2].push(Annotation {
                start,
                end,
                row: 2,
                class: class::DATA,
                text: format!("Timer: {val}"),
            });
        }
        _ => {}
    }
}

pub fn decode_stacked(
    _c: &Rtc8564Config,
    parent_frames: &[ProtocolFrame],
    cancel: &AtomicBool,
    rows: &mut [Vec<Annotation>],
    _out_frames: &mut Vec<ProtocolFrame>,
) {
    let mut addressed = false;
    let mut is_write = false;
    let mut expect_reg_ptr = false;
    let mut reg_ptr = 0u8;
    let mut last_bits: Option<[[u64; 3]; 8]> = None;
    let mut dt = DateTimeAcc::default();

    for (i, frame) in parent_frames.iter().enumerate() {
        if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(tag) = frame.data.get(0).and_then(|v| v.as_str()) else {
            continue;
        };

        match tag {
            "START" => {
                addressed = false;
                expect_reg_ptr = false;
                last_bits = None;
                dt.reset();
                dt.start = frame.start;
            }
            "START REPEAT" => {
                addressed = false;
                expect_reg_ptr = false;
                last_bits = None;
                dt.reset();
                dt.start = frame.start;
            }
            "STOP" => {
                addressed = false;
                expect_reg_ptr = false;
                last_bits = None;
                dt.reset();
            }
            "BITS" => {
                last_bits = parse_i2c_bits(frame);
            }
            "ADDRESS WRITE" => {
                let addr = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                addressed = addr == RTC8564_ADDR;
                is_write = true;
                expect_reg_ptr = addressed;
                last_bits = None;
            }
            "ADDRESS READ" => {
                let addr = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                addressed = addr == RTC8564_ADDR;
                is_write = false;
                expect_reg_ptr = false;
                last_bits = None;
            }
            "DATA WRITE" if addressed && is_write => {
                let val = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                let bits = last_bits.take();
                if expect_reg_ptr {
                    reg_ptr = val & 0x0F;
                    expect_reg_ptr = false;
                } else {
                    emit_reg(reg_ptr, val, true, frame.start, frame.end, bits.as_ref(), &mut dt, rows);
                    reg_ptr = (reg_ptr + 1) & 0x0F;
                }
            }
            "DATA READ" if addressed && !is_write => {
                let val = frame.data.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                let bits = last_bits.take();
                emit_reg(reg_ptr, val, false, frame.start, frame.end, bits.as_ref(), &mut dt, rows);
                reg_ptr = (reg_ptr + 1) & 0x0F;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_write_and_read_datetime() {
        let frames = vec![
            ProtocolFrame { start: 0, end: 0, data: json!(["START", null]) },
            ProtocolFrame { start: 10, end: 20, data: json!(["ADDRESS WRITE", 0x51]) },
            ProtocolFrame { start: 30, end: 40, data: json!(["DATA WRITE", 0x02]) }, // reg 0x02
            ProtocolFrame { start: 50, end: 60, data: json!(["DATA WRITE", 0x54]) }, // sec 54
            ProtocolFrame { start: 70, end: 80, data: json!(["DATA WRITE", 0x03]) }, // min 03
            ProtocolFrame { start: 90, end: 100, data: json!(["DATA WRITE", 0x04]) }, // hour 04
            ProtocolFrame { start: 110, end: 120, data: json!(["DATA WRITE", 0x22]) }, // day 22
            ProtocolFrame { start: 130, end: 140, data: json!(["DATA WRITE", 0x02]) }, // weekday Tue
            ProtocolFrame { start: 150, end: 160, data: json!(["DATA WRITE", 0x11]) }, // month 11
            ProtocolFrame { start: 170, end: 180, data: json!(["DATA WRITE", 0x11]) }, // year 11
            ProtocolFrame { start: 190, end: 190, data: json!(["STOP", null]) },
        ];
        let mut rows = vec![Vec::new(), Vec::new(), Vec::new()];
        let mut out = Vec::new();
        decode_stacked(&Rtc8564Config::default(), &frames, &AtomicBool::new(false), &mut rows, &mut out);

        assert_eq!(rows[0].len(), 1);
        assert_eq!(rows[0][0].text, "Write date/time: 22.11.11 04:03:54");
        assert_eq!(rows[1].len(), 7);
        assert!(rows[2].iter().any(|a| a.text == "Second: 54"));
        assert!(rows[2].iter().any(|a| a.text == "Year: 11"));
    }
}
