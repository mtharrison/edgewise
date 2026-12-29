use logic_core::contracts::{TimingContractResult, TimingContractRule, ViolationKind};
use logic_core::decoders::{class, Annotation};
use logic_core::devices::DeviceInfo;
use logic_core::diff::{CaptureDiffReport, DiffHunkKind};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleStatus {
    Pass,
    Warning,
    Fail,
    Empty,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluatedContract {
    pub status: RuleStatus,
    pub failed_gate: bool,
    pub failure_reason: Option<String>,
    pub result: TimingContractResult,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckSummary {
    pub file: String,
    pub samplerate: u64,
    pub quantum_ns: f64,
    pub samples: u64,
    pub channels: Vec<String>,
    pub strict: bool,
    pub passed: bool,
    pub total_rules: usize,
    pub failed_rules: usize,
    pub warning_rules: usize,
    pub empty_rules: usize,
    pub results: Vec<EvaluatedContract>,
}

pub fn fmt_rate(hz: u64) -> String {
    if hz >= 1_000_000_000 {
        let g = hz as f64 / 1e9;
        if hz % 1_000_000_000 == 0 {
            format!("{} GHz", hz / 1_000_000_000)
        } else {
            format!("{g:.2} GHz")
        }
    } else if hz >= 1_000_000 {
        let m = hz as f64 / 1e6;
        if hz % 1_000_000 == 0 {
            format!("{} MHz", hz / 1_000_000)
        } else {
            format!("{m:.2} MHz")
        }
    } else if hz >= 1_000 {
        let k = hz as f64 / 1e3;
        if hz % 1_000 == 0 {
            format!("{} kHz", hz / 1_000)
        } else {
            format!("{k:.1} kHz")
        }
    } else {
        format!("{hz} Hz")
    }
}

pub fn fmt_ns(ns: Option<f64>) -> String {
    let Some(v) = ns.filter(|x| x.is_finite()) else {
        return "—".into();
    };
    let abs = v.abs();
    if abs >= 1e9 {
        format!("{:.3} s", v / 1e9)
    } else if abs >= 1e6 {
        format!("{:.3} ms", v / 1e6)
    } else if abs >= 1e3 {
        format!("{:.2} µs", v / 1e3)
    } else {
        format!("{v:.1} ns")
    }
}

pub fn fmt_signed_ns(ns: Option<f64>) -> String {
    let Some(v) = ns.filter(|x| x.is_finite()) else {
        return "—".into();
    };
    let sign = if v > 0.0 { "+" } else { "" };
    format!("{sign}{}", fmt_ns(Some(v)))
}

pub fn fmt_seconds(s: f64) -> String {
    fmt_ns(Some(s * 1e9))
}

/// Escape text for XML attributes and element bodies, stripping illegal XML 1.0 control chars.
pub fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(ch),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Format decoded annotations to CSV matching `logic_core::formats::export_annotations_csv`.
pub fn format_decode_csv(
    decoders: &[(String, Vec<String>, Vec<Vec<Annotation>>)],
    samplerate: u64,
    trigger: Option<u64>,
) -> String {
    let mut out = String::from("index,start_s,end_s,duration_s,decoder,row,class,value\n");
    let rate = samplerate.max(1) as f64;
    let origin = trigger.unwrap_or(0) as f64;
    let mut rows_out: Vec<(u64, u64, &str, &str, u8, &str)> = Vec::new();
    for (dec_name, row_names, rows) in decoders {
        for (ri, r) in rows.iter().enumerate() {
            let rname = row_names.get(ri).map(String::as_str).unwrap_or("Row");
            for a in r {
                rows_out.push((a.start, a.end, dec_name.as_str(), rname, a.class, a.text.as_str()));
            }
        }
    }
    rows_out.sort_by_key(|r| r.0);

    for (idx, (start, end, dec, rname, cls, text)) in rows_out.iter().enumerate() {
        let s_t = (*start as f64 - origin) / rate;
        let e_t = (*end as f64 - origin) / rate;
        let dur = end.saturating_sub(*start) as f64 / rate;
        out.push_str(&format!(
            "{},{:.9},{:.9},{:.9},{},{},{},{}\n",
            idx + 1,
            s_t,
            e_t,
            dur,
            csv_escape(dec),
            csv_escape(rname),
            class::name(*cls),
            csv_escape(text),
        ));
    }
    out
}

fn violation_label(kind: ViolationKind) -> &'static str {
    match kind {
        ViolationKind::TooShort => "too_short",
        ViolationKind::TooLong => "too_long",
        ViolationKind::Marginal => "marginal",
        ViolationKind::Unpaired => "unpaired",
    }
}

pub fn format_check_markdown(summary: &CheckSummary, rules: &[TimingContractRule]) -> String {
    let mut md = String::new();
    let badge = if summary.passed { "PASS" } else { "FAIL" };
    md.push_str(&format!("# Edgewise Timing Contract Check — {badge}\n\n"));
    md.push_str(&format!("- **Capture:** `{}`\n", summary.file));
    md.push_str(&format!(
        "- **Samples:** {} @ {} (quantum: ±{})\n",
        summary.samples,
        fmt_rate(summary.samplerate),
        fmt_ns(Some(summary.quantum_ns))
    ));
    md.push_str(&format!(
        "- **Rules:** {} total — {} failed, {} warning, {} empty{}\n\n",
        summary.total_rules,
        summary.failed_rules,
        summary.warning_rules,
        summary.empty_rules,
        if summary.strict { " (`--strict` enabled)" } else { "" }
    ));

    md.push_str(
        "| Rule | Status | Pairs | Pass | Fail | Marginal | Unpaired | Min | Median | p95 | Max | Worst Margin |\n\
         |---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n",
    );
    for eval in &summary.results {
        let r = &eval.result;
        let st = match eval.status {
            RuleStatus::Pass => "PASS",
            RuleStatus::Warning => "WARN",
            RuleStatus::Fail => "FAIL",
            RuleStatus::Empty => "EMPTY",
        };
        md.push_str(&format!(
            "| {} | **{}** | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            r.rule_name.replace('|', "\\|"),
            st,
            r.total_pairs,
            r.passed,
            r.failed,
            r.marginal,
            r.unpaired,
            fmt_ns(r.min_ns),
            fmt_ns(r.median_ns),
            fmt_ns(r.p95_ns),
            fmt_ns(r.max_ns),
            fmt_signed_ns(r.worst_margin_ns),
        ));
    }

    let warnings: Vec<&EvaluatedContract> = summary
        .results
        .iter()
        .filter(|e| e.result.quantization_warning.is_some())
        .collect();
    if !warnings.is_empty() {
        md.push_str("\n## Quantization Warnings\n\n");
        for e in warnings {
            if let Some(w) = &e.result.quantization_warning {
                md.push_str(&format!("- **{}** (`{}`): {}\n", e.result.rule_name, e.result.rule_id, w));
            }
        }
    }

    let failing: Vec<(&EvaluatedContract, Option<&TimingContractRule>)> = summary
        .results
        .iter()
        .enumerate()
        .filter(|(_, e)| e.failed_gate)
        .map(|(i, e)| (e, rules.get(i)))
        .collect();
    if !failing.is_empty() {
        md.push_str("\n## Failures\n\n");
        for (e, rule_opt) in failing {
            let r = &e.result;
            let bounds = rule_opt
                .map(|rl| format!(" (min: {}, max: {}, timeout: {})", fmt_ns(rl.min_ns), fmt_ns(rl.max_ns), fmt_ns(rl.timeout_ns)))
                .unwrap_or_default();
            md.push_str(&format!(
                "### {} (`{}`){bounds}\n\n",
                r.rule_name, r.rule_id
            ));
            if let Some(reason) = &e.failure_reason {
                md.push_str(&format!("- **Reason:** {reason}\n"));
            }
            if let Some(wp) = &r.worst_pair {
                md.push_str(&format!(
                    "- **Worst pair:** sample {} → {} (delta {}, margin {})\n",
                    wp.src_sample,
                    wp.dst_sample,
                    fmt_ns(Some(wp.delta_ns)),
                    fmt_signed_ns(Some(wp.margin_ns))
                ));
            }
            if !r.violations.is_empty() {
                md.push_str("- **First violations:**\n");
                for v in r.violations.iter().take(5) {
                    md.push_str(&format!(
                        "  - `{}` at sample {} (dst: {}, delta: {}, margin: {})\n",
                        violation_label(v.kind),
                        v.src_sample,
                        v.dst_sample.map_or_else(|| "none".into(), |d| d.to_string()),
                        fmt_ns(v.delta_ns),
                        fmt_signed_ns(v.margin_ns),
                    ));
                }
                if r.violations.len() > 5 || r.truncated {
                    md.push_str(&format!(
                        "  - … ({} recorded{})\n",
                        r.violations.len(),
                        if r.truncated { ", truncated" } else { "" }
                    ));
                }
            }
            md.push('\n');
        }
    }

    md
}

pub fn format_check_junit(summary: &CheckSummary) -> String {
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str(&format!(
        "<testsuites tests=\"{}\" failures=\"{}\" errors=\"0\">\n",
        summary.total_rules, summary.failed_rules
    ));
    xml.push_str(&format!(
        "  <testsuite name=\"edgewise.timing_contracts\" tests=\"{}\" failures=\"{}\" errors=\"0\" skipped=\"0\">\n",
        summary.total_rules, summary.failed_rules
    ));
    xml.push_str("    <properties>\n");
    xml.push_str(&format!(
        "      <property name=\"capture\" value=\"{}\"/>\n",
        xml_escape(&summary.file)
    ));
    xml.push_str(&format!(
        "      <property name=\"samplerate_hz\" value=\"{}\"/>\n",
        summary.samplerate
    ));
    xml.push_str(&format!(
        "      <property name=\"quantum_ns\" value=\"{:.3}\"/>\n",
        summary.quantum_ns
    ));
    xml.push_str(&format!(
        "      <property name=\"strict\" value=\"{}\"/>\n",
        summary.strict
    ));
    xml.push_str("    </properties>\n");

    for eval in &summary.results {
        let r = &eval.result;
        xml.push_str(&format!(
            "    <testcase classname=\"edgewise.contracts.{}\" name=\"{}\" time=\"0\">\n",
            xml_escape(&r.rule_id),
            xml_escape(&r.rule_name),
        ));
        if eval.failed_gate {
            let failure_type = if r.failed > 0 || r.unpaired > 0 {
                "TimingContractViolation"
            } else if r.marginal > 0 || r.quantization_warning.is_some() {
                "QuantizationWarning"
            } else {
                "EmptyContract"
            };
            let msg = eval
                .failure_reason
                .as_deref()
                .unwrap_or("Timing contract check failed");
            let mut detail = format!(
                "Rule: {} ({})\nPairs: {}, Pass: {}, Fail: {}, Marginal: {}, Unpaired: {}\nMin: {}, Median: {}, p95: {}, Max: {}, Worst margin: {}\n",
                r.rule_name,
                r.rule_id,
                r.total_pairs,
                r.passed,
                r.failed,
                r.marginal,
                r.unpaired,
                fmt_ns(r.min_ns),
                fmt_ns(r.median_ns),
                fmt_ns(r.p95_ns),
                fmt_ns(r.max_ns),
                fmt_signed_ns(r.worst_margin_ns),
            );
            if let Some(w) = &r.quantization_warning {
                detail.push_str(&format!("Quantization warning: {w}\n"));
            }
            for v in r.violations.iter().take(10) {
                detail.push_str(&format!(
                    "Violation [{}] src={} dst={} delta={} margin={}\n",
                    violation_label(v.kind),
                    v.src_sample,
                    v.dst_sample.map_or_else(|| "none".into(), |d| d.to_string()),
                    fmt_ns(v.delta_ns),
                    fmt_signed_ns(v.margin_ns),
                ));
            }
            xml.push_str(&format!(
                "      <failure type=\"{}\" message=\"{}\">{}</failure>\n",
                failure_type,
                xml_escape(msg),
                xml_escape(&detail)
            ));
        }
        let mut sysout = format!(
            "pairs={} passed={} failed={} marginal={} unpaired={} min={} median={} p95={} max={} worst_margin={}",
            r.total_pairs,
            r.passed,
            r.failed,
            r.marginal,
            r.unpaired,
            fmt_ns(r.min_ns),
            fmt_ns(r.median_ns),
            fmt_ns(r.p95_ns),
            fmt_ns(r.max_ns),
            fmt_signed_ns(r.worst_margin_ns),
        );
        if let Some(w) = &r.quantization_warning {
            sysout.push_str(&format!("\nquantization_warning: {w}"));
        }
        xml.push_str(&format!("      <system-out>{}</system-out>\n", xml_escape(&sysout)));
        xml.push_str("    </testcase>\n");
    }

    xml.push_str("  </testsuite>\n");
    xml.push_str("</testsuites>\n");
    xml
}

pub fn format_diff_markdown(
    golden_label: &str,
    suspect_label: &str,
    report: &CaptureDiffReport,
    passed: bool,
    regressions_only: bool,
) -> String {
    let mut md = String::new();
    let badge = if passed { "PASS" } else { "FAIL" };
    md.push_str(&format!("# Edgewise Capture Diff — {badge}\n\n"));
    md.push_str(&format!("- **Golden:** `{golden_label}` ({})\n", fmt_rate(report.ref_samplerate)));
    md.push_str(&format!("- **Suspect:** `{suspect_label}` ({})\n", fmt_rate(report.cur_samplerate)));
    md.push_str(&format!(
        "- **Alignment:** {:?}, offset {}, tolerance {}, overlap {}..{}{}\n",
        report.anchor,
        fmt_seconds(report.offset_s),
        fmt_ns(Some(report.tol_ns)),
        fmt_seconds(report.overlap_start_s),
        fmt_seconds(report.overlap_end_s),
        if report.per_burst_resync { ", per-burst resync" } else { "" }
    ));
    md.push_str(&format!(
        "- **Totals:** {} edge divergences, {} protocol hunk changes, {} status regressions{}\n\n",
        report.total_divergences,
        report.total_hunk_changes,
        report.total_regressions,
        if regressions_only { " (`--regressions-only`)" } else { "" }
    ));

    if !report.channel_summaries.is_empty() {
        md.push_str("## Channel Edge Diff\n\n");
        md.push_str(
            "| Channel | Ref Edges | Suspect Edges | Matched | Skew | Missing | Extra | Max Skew |\n\
             |---|---:|---:|---:|---:|---:|---:|---:|\n",
        );
        for cs in &report.channel_summaries {
            let label = if cs.ref_name == cs.cur_name {
                cs.cur_name.clone()
            } else {
                format!("{} ↔ {}", cs.ref_name, cs.cur_name)
            };
            md.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
                label.replace('|', "\\|"),
                cs.ref_edges,
                cs.cur_edges,
                cs.matched_edges,
                cs.skew_count,
                cs.missing_count,
                cs.extra_count,
                fmt_ns(Some(cs.max_abs_skew_ns)),
            ));
        }
        md.push('\n');
    }

    if !report.decoder_diffs.is_empty() {
        md.push_str("## Protocol Diff\n\n");
        md.push_str(
            "| Decoder | Row | Matched | Changed | Removed | Added | Regressions |\n\
             |---|---|---:|---:|---:|---:|---:|\n",
        );
        for dg in &report.decoder_diffs {
            md.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} |\n",
                dg.label.replace('|', "\\|"),
                dg.row_name.replace('|', "\\|"),
                dg.matched_count,
                dg.changed_count,
                dg.removed_count,
                dg.added_count,
                dg.regression_count,
            ));
        }
        md.push('\n');

        let mut shown = 0usize;
        for dg in &report.decoder_diffs {
            for h in &dg.hunks {
                if h.kind == DiffHunkKind::Unchanged {
                    continue;
                }
                if shown == 0 {
                    md.push_str("### Protocol Changes\n\n");
                }
                if shown >= 20 {
                    break;
                }
                let tag = if h.status_regression {
                    "REGRESSION"
                } else {
                    match h.kind {
                        DiffHunkKind::Changed => "CHANGED",
                        DiffHunkKind::Removed => "REMOVED",
                        DiffHunkKind::Added => "ADDED",
                        DiffHunkKind::Unchanged => "UNCHANGED",
                    }
                };
                let t_str = h
                    .cur_start_s
                    .or(h.ref_start_s)
                    .map(fmt_seconds)
                    .unwrap_or_else(|| "—".into());
                let detail = match h.kind {
                    DiffHunkKind::Changed => format!(
                        "`{}` → `{}`",
                        h.ref_text.as_deref().unwrap_or(""),
                        h.cur_text.as_deref().unwrap_or("")
                    ),
                    DiffHunkKind::Removed => format!("removed `{}`", h.ref_text.as_deref().unwrap_or("")),
                    DiffHunkKind::Added => format!("added `{}`", h.cur_text.as_deref().unwrap_or("")),
                    DiffHunkKind::Unchanged => String::new(),
                };
                md.push_str(&format!(
                    "- `[{}]` **{}** ({} · {}): {}\n",
                    t_str, tag, dg.label, dg.row_name, detail
                ));
                shown += 1;
            }
        }
        if shown > 0 {
            md.push('\n');
        }
    }

    if !report.divergence_spans.is_empty() {
        md.push_str("## Divergence Spans\n\n");
        for span in report.divergence_spans.iter().take(20) {
            md.push_str(&format!(
                "- `[{}]` **{}** ({:?}): {}\n",
                fmt_seconds(span.start_s),
                span.channel_name,
                span.kind,
                span.summary
            ));
        }
        if report.divergence_spans.len() > 20 || report.truncated {
            md.push_str(&format!(
                "- … ({} spans total{})\n",
                report.divergence_spans.len(),
                if report.truncated { ", truncated" } else { "" }
            ));
        }
    }

    md
}

pub fn format_diff_junit(
    golden_label: &str,
    suspect_label: &str,
    report: &CaptureDiffReport,
    regressions_only: bool,
) -> String {
    let total_cases = report.channel_summaries.len() + report.decoder_diffs.len();
    let mut failures = 0usize;
    let mut cases = String::new();

    for cs in &report.channel_summaries {
        let ch_divs = cs.skew_count + cs.missing_count + cs.extra_count;
        let has_level_mismatch = report
            .divergence_spans
            .iter()
            .any(|s| s.channel == cs.cur_channel && s.kind == logic_core::diff::DivergenceKind::LevelMismatch);
        let failed = !regressions_only && (ch_divs > 0 || has_level_mismatch);
        if failed {
            failures += 1;
        }
        cases.push_str(&format!(
            "    <testcase classname=\"edgewise.diff.channel\" name=\"{}\" time=\"0\">\n",
            xml_escape(&cs.cur_name)
        ));
        if failed {
            let msg = format!(
                "skew={}, missing={}, extra={}, max_abs_skew={}",
                cs.skew_count,
                cs.missing_count,
                cs.extra_count,
                fmt_ns(Some(cs.max_abs_skew_ns))
            );
            cases.push_str(&format!(
                "      <failure type=\"ChannelDivergence\" message=\"{}\">{}</failure>\n",
                xml_escape(&msg),
                xml_escape(&msg)
            ));
        }
        cases.push_str("    </testcase>\n");
    }

    for dg in &report.decoder_diffs {
        let changes = dg.changed_count + dg.removed_count + dg.added_count;
        let failed = if regressions_only {
            dg.regression_count > 0
        } else {
            changes > 0 || dg.regression_count > 0
        };
        if failed {
            failures += 1;
        }
        let name = format!("{} / {}", dg.label, dg.row_name);
        cases.push_str(&format!(
            "    <testcase classname=\"edgewise.diff.protocol\" name=\"{}\" time=\"0\">\n",
            xml_escape(&name)
        ));
        if failed {
            let ftype = if dg.regression_count > 0 {
                "ProtocolRegression"
            } else {
                "ProtocolDiff"
            };
            let msg = format!(
                "changed={}, removed={}, added={}, regressions={}",
                dg.changed_count, dg.removed_count, dg.added_count, dg.regression_count
            );
            let mut body = format!("{msg}\n");
            for h in dg.hunks.iter().filter(|h| h.kind != DiffHunkKind::Unchanged).take(10) {
                body.push_str(&format!(
                    "{:?} regression={} ref={:?} cur={:?}\n",
                    h.kind, h.status_regression, h.ref_text, h.cur_text
                ));
            }
            cases.push_str(&format!(
                "      <failure type=\"{}\" message=\"{}\">{}</failure>\n",
                ftype,
                xml_escape(&msg),
                xml_escape(&body)
            ));
        }
        cases.push_str("    </testcase>\n");
    }

    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str(&format!(
        "<testsuites tests=\"{total_cases}\" failures=\"{failures}\" errors=\"0\">\n"
    ));
    xml.push_str(&format!(
        "  <testsuite name=\"edgewise.capture_diff\" tests=\"{total_cases}\" failures=\"{failures}\" errors=\"0\" skipped=\"0\">\n"
    ));
    xml.push_str("    <properties>\n");
    xml.push_str(&format!("      <property name=\"golden\" value=\"{}\"/>\n", xml_escape(golden_label)));
    xml.push_str(&format!("      <property name=\"suspect\" value=\"{}\"/>\n", xml_escape(suspect_label)));
    xml.push_str(&format!("      <property name=\"tol_ns\" value=\"{:.3}\"/>\n", report.tol_ns));
    xml.push_str("    </properties>\n");
    xml.push_str(&cases);
    xml.push_str("  </testsuite>\n");
    xml.push_str("</testsuites>\n");
    xml
}

pub fn format_devices_text(devices: &[DeviceInfo]) -> String {
    if devices.is_empty() {
        return "No capture devices found.\n".into();
    }
    let mut out = String::from("ID\tDRIVER\tCHANNELS\tDEFAULT_RATE\tNAME\tSTATUS\n");
    for d in devices {
        let status = match (&d.missing_firmware, &d.note) {
            (Some(fw), _) => format!("missing firmware: {fw}"),
            (None, Some(note)) => note.clone(),
            (None, None) => "ready".into(),
        };
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            d.id,
            d.driver,
            d.channels,
            fmt_rate(d.default_samplerate),
            d.name,
            status
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escaping_handles_entities_and_control_chars() {
        let raw = "A & B < C > \"D\" 'E'\x00\x07\n";
        assert_eq!(xml_escape(raw), "A &amp; B &lt; C &gt; &quot;D&quot; &apos;E&apos;\n");
    }

    #[test]
    fn format_devices_text_renders_connected_sump_device() {
        let dev = DeviceInfo {
            id: "sump:/dev/cu.usbserial-JT01".into(),
            name: "JTAGulator".into(),
            driver: "sump".into(),
            channels: 24,
            samplerates: vec![1_000_000, 1_200_000],
            default_samplerate: 1_000_000,
            note: Some("OLS / SUMP on /dev/cu.usbserial-JT01 (115200 baud · 1,024 samples)".into()),
            missing_firmware: None,
            needs_winusb_driver: false,
            voltage_threshold: None,
            max_samples: Some(1024),
            port_name: Some("/dev/cu.usbserial-JT01".into()),
            baud_rate: Some(115_200),
            vid: Some(0x0403),
            pid: Some(0x6001),
            serial_number: Some("DN004B5A".into()),
            paired: Some(true),
        };
        let text = format_devices_text(&[dev]);
        assert!(text.contains("sump:/dev/cu.usbserial-JT01\tsump\t24\t1 MHz\tJTAGulator\tOLS / SUMP on /dev/cu.usbserial-JT01 (115200 baud · 1,024 samples)"));
    }
}
