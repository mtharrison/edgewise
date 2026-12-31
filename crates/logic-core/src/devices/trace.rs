//! Always-on bounded in-memory hardware/serial debug trace ring buffer.
//!
//! Design invariants:
//! - Fixed capacity (`TRACE_CAPACITY = 96`), zero disk I/O, lock-protected.
//! - Monotonic timestamps (`ts_ms`) relative to process/trace start — no wall-clock
//!   timestamps or timezone info.
//! - Hex payload previews are strictly bounded (`<= 32` bytes TX, `<= 16` bytes RX)
//!   so bulk captured signal payloads are never logged.
//! - Opt-in live stderr mirroring when `EDGEWISE_SERIAL_LOG=1` (or `true`).
//! - Safe no-op returning an empty trace on `wasm32`.

use serde::Serialize;

/// Fixed capacity of the global hardware trace ring buffer.
pub const TRACE_CAPACITY: usize = 96;

/// Maximum number of transmitted bytes formatted as hex in a `TX` trace event.
pub const MAX_TX_HEX_BYTES: usize = 32;

/// Maximum number of received bytes formatted as hex in an `RX` trace event.
pub const MAX_RX_HEX_BYTES: usize = 16;

/// Single structured hardware/serial debug trace event exposed over N-API / IPC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareTraceEvent {
    /// Monotonic milliseconds since process/trace initialization (no wall-clock/timezone).
    pub ts_ms: u64,
    /// Subsystem identifier (e.g. `"sump"`, `"engine"`).
    pub subsystem: String,
    /// Event kind: `"OPEN" | "CLOSE" | "TX" | "RX" | "TIMEOUT" | "ERR" | "ACQ_START" | "ACQ_END"`.
    pub event: String,
    /// Concise structured `key=value` summary with bounded hex preview.
    pub detail: String,
}

/// Format `bytes` as uppercase space-separated hex, strictly capped to `max_bytes`.
/// When `bytes.len() > max_bytes`, appends `…(+<remaining>B)`.
pub fn format_hex_preview(bytes: &[u8], max_bytes: usize) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let shown = bytes.len().min(max_bytes);
    let mut out = String::with_capacity(shown * 3 + 12);
    for (i, &b) in bytes[..shown].iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02X}");
    }
    if bytes.len() > shown {
        use std::fmt::Write;
        let _ = write!(&mut out, "…(+{}B)", bytes.len() - shown);
    }
    out
}

/// Bounded hex preview for transmitted command bytes (`<= 32` bytes).
pub fn format_tx_hex(bytes: &[u8]) -> String {
    format_hex_preview(bytes, MAX_TX_HEX_BYTES)
}

/// Bounded hex preview for received serial bytes (`<= 16` bytes).
pub fn format_rx_hex(bytes: &[u8]) -> String {
    format_hex_preview(bytes, MAX_RX_HEX_BYTES)
}

/// Format a trace event for live stderr mirroring (`EDGEWISE_SERIAL_LOG=1`).
pub fn format_stderr_line(ev: &HardwareTraceEvent) -> String {
    format!(
        "[edgewise:hw +{}ms] {} {} {}",
        ev.ts_ms, ev.subsystem, ev.event, ev.detail
    )
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::{format_stderr_line, HardwareTraceEvent, TRACE_CAPACITY};
    use parking_lot::Mutex;
    use std::collections::VecDeque;
    use std::sync::OnceLock;
    use std::time::Instant;

    pub(crate) struct TraceRing {
        epoch: Instant,
        cap: usize,
        events: Mutex<VecDeque<HardwareTraceEvent>>,
    }

    impl TraceRing {
        pub(crate) fn new(cap: usize) -> Self {
            Self {
                epoch: Instant::now(),
                cap: cap.max(1),
                events: Mutex::new(VecDeque::with_capacity(cap.max(1))),
            }
        }

        pub(crate) fn record(
            &self,
            subsystem: impl Into<String>,
            event: impl Into<String>,
            detail: impl Into<String>,
        ) -> HardwareTraceEvent {
            let ev = HardwareTraceEvent {
                ts_ms: self.epoch.elapsed().as_millis() as u64,
                subsystem: subsystem.into(),
                event: event.into(),
                detail: detail.into(),
            };
            let mut guard = self.events.lock();
            if guard.len() >= self.cap {
                guard.pop_front();
            }
            guard.push_back(ev.clone());
            ev
        }

        pub(crate) fn snapshot(&self) -> Vec<HardwareTraceEvent> {
            self.events.lock().iter().cloned().collect()
        }
    }

    fn global_ring() -> &'static TraceRing {
        static RING: OnceLock<TraceRing> = OnceLock::new();
        RING.get_or_init(|| TraceRing::new(TRACE_CAPACITY))
    }

    pub(crate) fn parse_serial_log_flag(raw: Option<&str>) -> bool {
        matches!(
            raw.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
            Some("1" | "true" | "yes")
        )
    }

    fn serial_log_enabled() -> bool {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        *ENABLED.get_or_init(|| {
            let val = std::env::var("EDGEWISE_SERIAL_LOG").ok();
            parse_serial_log_flag(val.as_deref())
        })
    }

    pub fn record(
        subsystem: impl Into<String>,
        event: impl Into<String>,
        detail: impl Into<String>,
    ) {
        let ev = global_ring().record(subsystem, event, detail);
        if serial_log_enabled() {
            eprintln!("{}", format_stderr_line(&ev));
        }
    }

    pub fn snapshot() -> Vec<HardwareTraceEvent> {
        global_ring().snapshot()
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::{record, snapshot};

#[cfg(target_arch = "wasm32")]
pub fn record(
    _subsystem: impl Into<String>,
    _event: impl Into<String>,
    _detail: impl Into<String>,
) {
}

#[cfg(target_arch = "wasm32")]
pub fn snapshot() -> Vec<HardwareTraceEvent> {
    Vec::new()
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::native::{parse_serial_log_flag, TraceRing};
    use super::*;

    #[test]
    fn ring_buffer_enforces_fixed_capacity_and_monotonic_order() {
        let ring = TraceRing::new(TRACE_CAPACITY);
        for i in 0..(TRACE_CAPACITY + 25) {
            ring.record("sump", "TX", format!("seq={i}"));
        }
        let snap = ring.snapshot();
        assert_eq!(snap.len(), TRACE_CAPACITY);
        assert_eq!(snap.first().unwrap().detail, "seq=25");
        assert_eq!(snap.last().unwrap().detail, format!("seq={}", TRACE_CAPACITY + 24));
        for w in snap.windows(2) {
            assert!(w[0].ts_ms <= w[1].ts_ms, "timestamps must be monotonic");
        }
    }

    #[test]
    fn hex_previews_are_strictly_bounded_for_tx_and_rx() {
        assert_eq!(format_tx_hex(&[]), "");
        assert_eq!(format_rx_hex(&[]), "");

        let cmd31: Vec<u8> = (0u8..31).collect();
        let tx_31 = format_tx_hex(&cmd31);
        assert!(!tx_31.contains("…"), "31B command fits inside 32B TX limit: {tx_31}");
        assert_eq!(tx_31.split(' ').count(), 31);

        let big_tx = vec![0xAAu8; 64];
        let tx_trunc = format_tx_hex(&big_tx);
        assert!(tx_trunc.ends_with("…(+32B)"), "{tx_trunc}");
        let shown_tx = tx_trunc.split('…').next().unwrap();
        assert_eq!(shown_tx.split(' ').count(), MAX_TX_HEX_BYTES);

        // Bulk 3072-byte SUMP capture buffer must never dump more than 16 bytes
        let bulk_rx: Vec<u8> = (0..3072).map(|i| (i & 0xFF) as u8).collect();
        let rx_trunc = format_rx_hex(&bulk_rx);
        assert!(rx_trunc.ends_with("…(+3056B)"), "{rx_trunc}");
        let shown_rx = rx_trunc.split('…').next().unwrap();
        assert_eq!(shown_rx.split(' ').count(), MAX_RX_HEX_BYTES);
    }

    #[test]
    fn event_serializes_as_exact_camel_case_json_and_formats_stderr_line() {
        let ev = HardwareTraceEvent {
            ts_ms: 42,
            subsystem: "sump".into(),
            event: "OPEN".into(),
            detail: "port=/dev/cu.usbserial-JT01 baud=115200 hupcl_cleared=true".into(),
        };
        let v = serde_json::to_value(&ev).unwrap();
        assert_eq!(v["tsMs"], 42);
        assert_eq!(v["subsystem"], "sump");
        assert_eq!(v["event"], "OPEN");
        assert_eq!(
            v["detail"],
            "port=/dev/cu.usbserial-JT01 baud=115200 hupcl_cleared=true"
        );
        assert_eq!(v.as_object().unwrap().len(), 4);

        assert_eq!(
            format_stderr_line(&ev),
            "[edgewise:hw +42ms] sump OPEN port=/dev/cu.usbserial-JT01 baud=115200 hupcl_cleared=true"
        );
    }

    #[test]
    fn serial_log_env_flag_parser_handles_truthy_and_falsy_values() {
        assert!(parse_serial_log_flag(Some("1")));
        assert!(parse_serial_log_flag(Some("true")));
        assert!(parse_serial_log_flag(Some("TRUE")));
        assert!(parse_serial_log_flag(Some(" yes ")));
        assert!(!parse_serial_log_flag(None));
        assert!(!parse_serial_log_flag(Some("")));
        assert!(!parse_serial_log_flag(Some("0")));
        assert!(!parse_serial_log_flag(Some("false")));
    }
}
