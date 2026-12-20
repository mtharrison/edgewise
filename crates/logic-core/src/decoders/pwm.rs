use super::{bit, class, Annotation};
use crate::capture::{channel_mask, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PwmConfig {
    pub channel: u8,
    pub active_high: bool,
}

impl Default for PwmConfig {
    fn default() -> Self {
        PwmConfig { channel: 0, active_high: true }
    }
}

fn fmt_freq(hz: f64) -> String {
    if hz >= 1e6 {
        format!("{:.2} MHz", hz / 1e6)
    } else if hz >= 1e3 {
        format!("{:.1} kHz", hz / 1e3)
    } else {
        format!("{:.1} Hz", hz)
    }
}

pub fn decode(c: &PwmConfig, s: &Snapshot, cancel: &AtomicBool, out: &mut dyn FnMut(Annotation)) {
    let rate = s.meta.samplerate as f64;
    if rate <= 0.0 {
        return;
    }
    let mask = channel_mask(c.channel);
    let is_active = |i: u64| bit(s, c.channel, i) == c.active_high;

    let mut pos = 0u64;
    let mut n = 0u32;
    let mut cycle_start: Option<u64> = None;
    let mut active_end: Option<u64> = None;

    while let Some(e) = s.next_change(mask, pos) {
        n += 1;
        if n % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return;
        }
        pos = e;
        if is_active(e) {
            if let (Some(cs), Some(ae)) = (cycle_start, active_end) {
                let period = e - cs;
                if period > 0 {
                    let duty = (ae - cs) as f64 / period as f64 * 100.0;
                    let freq = rate / period as f64;
                    out(Annotation {
                        start: cs,
                        end: e,
                        row: 0,
                        class: class::DATA,
                        text: format!("{duty:.1}% · {}", fmt_freq(freq)),
                    });
                }
            }
            cycle_start = Some(e);
            active_end = None;
        } else if cycle_start.is_some() && active_end.is_none() {
            active_end = Some(e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::testutil::Builder;

    #[test]
    fn decodes_pwm_duty_and_freq() {
        let mut b = Builder::new(0);
        // 1 MHz => 100 samples = 10 kHz. Emit 25% then 75% duty cycles.
        for high in [25usize, 75usize] {
            b.set(0, true);
            b.hold(high - 1);
            b.set(0, false);
            b.hold(100 - high - 1);
        }
        b.set(0, true);
        b.hold(10);
        let s = b.snap(1_000_000);
        let mut got = vec![];
        decode(&PwmConfig::default(), &s, &AtomicBool::new(false), &mut |a| got.push(a));
        let texts: Vec<&str> = got.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(texts, ["25.0% · 10.0 kHz", "75.0% · 10.0 kHz"]);
    }
}
