use logic_core::capture::Capture;
use logic_core::formats::{export_vcd, save_sr};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("edgewise-cli-it-{prefix}-{pid}-{id}"));
        std::fs::create_dir_all(&path).expect("create temp dir");
        TempDir { path }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn edgewise() -> Command {
    Command::new(env!("CARGO_BIN_EXE_edgewise"))
}

fn run_cli(args: &[&str]) -> Output {
    edgewise().args(args).output().expect("spawn edgewise binary")
}

fn stdout_str(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr_str(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Build an 8-channel capture with synthetic SPI-like data/clock timing (D0=DATA, D1=CLK, D2=CS_N).
/// Each cycle asserts CS low, toggles DATA once, waits `setup_samples`, then raises CLK.
fn build_timing_capture(rate: u64, setup_samples: usize, cycles: usize) -> Capture {
    let cap = Capture::new(rate, 8);
    // Idle: CS (bit 2) high, DATA (bit 0) low, CLK (bit 1) low.
    let mut data = vec![0b100u8; 50];
    let mut cur_bit = 0u8;
    for _ in 0..cycles {
        // Assert CS low keeping previous DATA level.
        data.extend(std::iter::repeat(cur_bit).take(20));
        // Toggle DATA once, then wait setup_samples before CLK rising.
        cur_bit ^= 1;
        data.extend(std::iter::repeat(cur_bit).take(setup_samples));
        // CLK rising edge, held for 20 samples.
        data.extend(std::iter::repeat(cur_bit | 0b010u8).take(20));
        // CLK falling, hold 15 samples.
        data.extend(std::iter::repeat(cur_bit).take(15));
        // Deassert CS high, idle 30 samples (keeping DATA steady).
        data.extend(std::iter::repeat(0b100u8 | cur_bit).take(30));
    }
    cap.append(&data);
    cap
}

/// Build an I2C capture on D0=SCL, D1=SDA at 10 MHz (400 kHz-ish bus) with configurable ACK vs NACK on last byte.
fn build_i2c_capture(rate: u64, bytes: &[u8], nack_last: bool, extra_delay_samples: usize) -> Capture {
    let q = (rate / 1_600_000).max(4) as usize; // quarter SCL period
    let mut out = Vec::new();
    let push = |out: &mut Vec<u8>, scl: bool, sda: bool, n: usize| {
        let v = (scl as u8) | ((sda as u8) << 1);
        out.extend(std::iter::repeat(v).take(n));
    };

    // Idle high
    push(&mut out, true, true, 40 + extra_delay_samples);
    // Start: SDA falls while SCL high, then SCL falls
    push(&mut out, true, false, q);
    push(&mut out, false, false, q);

    for (bi, &byte) in bytes.iter().enumerate() {
        for bit in (0..8).rev() {
            let sda = ((byte >> bit) & 1) != 0;
            push(&mut out, false, sda, q);
            push(&mut out, true, sda, 2 * q);
            push(&mut out, false, sda, q);
        }
        // ACK (SDA low) or NACK (SDA high)
        let sda_ack = nack_last && bi + 1 == bytes.len();
        push(&mut out, false, sda_ack, q);
        push(&mut out, true, sda_ack, 2 * q);
        push(&mut out, false, sda_ack, q);
    }

    // Stop: SDA low, SCL rises, then SDA rises while SCL high
    push(&mut out, false, false, q);
    push(&mut out, true, false, q);
    push(&mut out, true, true, 40);

    let cap = Capture::new(rate, 8);
    cap.append(&out);
    cap
}

fn save_both_formats(dir: &TempDir, stem: &str, cap: &Capture, names: &[String]) -> (PathBuf, PathBuf) {
    let sr = dir.join(&format!("{stem}.sr"));
    let vcd = dir.join(&format!("{stem}.vcd"));
    let snap = cap.snapshot();
    save_sr(&snap, names, &sr).expect("save_sr");
    export_vcd(&snap, names, &vcd).expect("export_vcd");
    (sr, vcd)
}

#[test]
fn devices_lists_demo_as_text_and_json() {
    let out_text = run_cli(&["devices"]);
    assert_eq!(out_text.status.code(), Some(0), "stderr: {}", stderr_str(&out_text));
    assert!(stdout_str(&out_text).contains("demo"), "stdout: {}", stdout_str(&out_text));

    let out_json = run_cli(&["devices", "--format", "json"]);
    assert_eq!(out_json.status.code(), Some(0), "stderr: {}", stderr_str(&out_json));
    let list: serde_json::Value = serde_json::from_str(&stdout_str(&out_json)).expect("valid json");
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == "demo" && d["channels"] == 8),
        "expected demo device in {list}"
    );
}

#[test]
fn capture_demo_to_sr_and_vcd_with_trigger_and_json() {
    let dir = TempDir::new("capture");
    let sr_out = dir.join("demo.sr");
    let vcd_out = dir.join("demo.vcd");

    let out = run_cli(&[
        "capture",
        "--device",
        "demo",
        "--rate",
        "20MHz",
        "--duration",
        "25ms",
        "--trigger",
        "D0=falling",
        "--channels",
        "TX,SCL,SDA,SCK,MOSI,MISO,CS,PWM",
        "-o",
        sr_out.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    assert!(sr_out.exists(), "expected .sr file to be created");

    let summary: serde_json::Value = serde_json::from_str(&stdout_str(&out)).expect("capture json");
    assert_eq!(summary["deviceId"], "demo");
    assert_eq!(summary["samplerate"], 20_000_000);
    assert_eq!(summary["capturedSamples"], 500_000);
    assert!(summary["triggerSample"].as_u64().is_some(), "expected trigger sample in {summary}");

    // Also capture to .vcd via --samples
    let out_vcd = run_cli(&[
        "capture",
        "--device",
        "demo",
        "--rate",
        "10M",
        "--samples",
        "200000",
        "-o",
        vcd_out.to_str().unwrap(),
    ]);
    assert_eq!(out_vcd.status.code(), Some(0), "stderr: {}", stderr_str(&out_vcd));
    assert!(vcd_out.exists(), "expected .vcd file to be created");
    let vcd_text = std::fs::read_to_string(&vcd_out).unwrap();
    assert!(vcd_text.contains("$enddefinitions"), "valid VCD header expected");

    // Invalid device returns exit code 2
    let bad = run_cli(&[
        "capture",
        "--device",
        "nonexistent:99",
        "--rate",
        "1M",
        "--duration",
        "1ms",
        "-o",
        dir.join("bad.sr").to_str().unwrap(),
    ]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(stderr_str(&bad).contains("not found"));
}

#[test]
fn decode_auto_detect_and_explicit_config_json_and_csv_on_sr_and_vcd() {
    let dir = TempDir::new("decode");
    let sr_path = dir.join("demo.sr");
    let vcd_path = dir.join("demo.vcd");

    let cap_sr = run_cli(&[
        "capture",
        "--device",
        "demo",
        "--rate",
        "20MHz",
        "--duration",
        "25ms",
        "-o",
        sr_path.to_str().unwrap(),
    ]);
    assert_eq!(cap_sr.status.code(), Some(0), "stderr: {}", stderr_str(&cap_sr));

    // Export the same capture to VCD so both formats have identical signals.
    let (loaded, names) = logic_core::formats::load_sr(&sr_path).unwrap();
    export_vcd(&loaded.snapshot(), &names, &vcd_path).unwrap();

    for path in [&sr_path, &vcd_path] {
        // Auto-detect JSON
        let out_json = run_cli(&["decode", path.to_str().unwrap(), "--auto-detect", "--format", "json"]);
        assert_eq!(out_json.status.code(), Some(0), "stderr: {}", stderr_str(&out_json));
        let doc: serde_json::Value = serde_json::from_str(&stdout_str(&out_json)).expect("decode json");
        let decoders = doc["decoders"].as_array().expect("decoders array");
        let kinds: Vec<&str> = decoders.iter().filter_map(|d| d["kind"].as_str()).collect();
        assert!(kinds.contains(&"UART"), "missing UART in {kinds:?} for {}", path.display());
        assert!(kinds.contains(&"I²C"), "missing I²C in {kinds:?} for {}", path.display());
        assert!(kinds.contains(&"SPI"), "missing SPI in {kinds:?} for {}", path.display());
        assert!(doc["count"].as_u64().unwrap() > 20);
        let uart = decoders.iter().find(|d| d["kind"] == "UART").unwrap();
        let term_text: String = uart["terminalLines"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|l| l["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            term_text.contains("Hello from Edgewise!"),
            "expected UART banner in {term_text:?}"
        );

        // Auto-detect CSV
        let out_csv = run_cli(&["decode", path.to_str().unwrap(), "--auto-detect", "--format", "csv"]);
        assert_eq!(out_csv.status.code(), Some(0), "stderr: {}", stderr_str(&out_csv));
        let csv = stdout_str(&out_csv);
        assert!(
            csv.starts_with("index,start_s,end_s,duration_s,decoder,row,class,value\n"),
            "unexpected csv header: {csv}"
        );
        assert!(csv.contains(",UART,Data,data,"), "expected UART rows in CSV");
        assert!(csv.contains("Write 0x50"), "expected I2C address in CSV");
    }

    // Explicit --config file (JSON)
    let cfg_path = dir.join("decoders.json");
    std::fs::write(
        &cfg_path,
        r#"{ "decoders": [ { "kind": "uart", "channel": 0, "baud": 115200, "format": "ascii" } ] }"#,
    )
    .unwrap();
    let out_cfg = run_cli(&[
        "decode",
        sr_path.to_str().unwrap(),
        "--config",
        cfg_path.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_eq!(out_cfg.status.code(), Some(0), "stderr: {}", stderr_str(&out_cfg));
    let doc: serde_json::Value = serde_json::from_str(&stdout_str(&out_cfg)).unwrap();
    assert_eq!(doc["decoders"].as_array().unwrap().len(), 1);
    assert_eq!(doc["decoders"][0]["kind"], "UART");
}

#[test]
fn check_timing_contracts_pass_fail_strict_junit_and_markdown_on_sr_and_vcd() {
    let dir = TempDir::new("check");
    // 10 MHz -> 100 ns per sample. setup_samples = 5 -> 500 ns actual setup time.
    let cap = build_timing_capture(10_000_000, 5, 6);
    let names = vec![
        "MOSI".into(),
        "SCK".into(),
        "CS".into(),
        "D3".into(),
        "D4".into(),
        "D5".into(),
        "D6".into(),
        "D7".into(),
    ];
    let (sr_path, vcd_path) = save_both_formats(&dir, "timing", &cap, &names);

    // 1. Passing contract (minNs: 300 -> margin +200 ns > quantum 100 ns, using named channels!)
    let pass_contracts = dir.join("pass.json");
    std::fs::write(
        &pass_contracts,
        r#"{
  "version": 1,
  "rules": [
    {
      "id": "spi-mosi-setup",
      "name": "SPI MOSI Setup >= 300ns",
      "sourceCh": "MOSI",
      "sourceEdge": "any",
      "targetCh": "SCK",
      "targetEdge": "rising",
      "search": "next",
      "qualifierCh": "CS",
      "qualifierHigh": false,
      "minNs": 300.0,
      "timeoutNs": 5000.0
    }
  ]
}"#,
    )
    .unwrap();

    for path in [&sr_path, &vcd_path] {
        let junit_path = dir.join(&format!("pass-{}.xml", path.extension().unwrap().to_str().unwrap()));
        let out = run_cli(&[
            "check",
            path.to_str().unwrap(),
            "--contracts",
            pass_contracts.to_str().unwrap(),
            "--junit",
            junit_path.to_str().unwrap(),
            "--markdown",
        ]);
        assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
        let md = stdout_str(&out);
        assert!(md.contains("# Edgewise Timing Contract Check — PASS"), "md: {md}");
        assert!(md.contains("SPI MOSI Setup >= 300ns"));

        let xml = std::fs::read_to_string(&junit_path).unwrap();
        assert!(xml.contains("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
        assert!(xml.contains("tests=\"1\" failures=\"0\""), "xml: {xml}");
        assert!(!xml.contains("<failure"), "unexpected failure tag in {xml}");
    }

    // 2. Failing contract (minNs: 800 > actual 500 ns -> TooShort failures -> exit code 1)
    let fail_contracts = dir.join("fail.json");
    std::fs::write(
        &fail_contracts,
        r#"[
  {
    "id": "spi-mosi-setup-tight",
    "name": "SPI MOSI Setup >= 800ns",
    "sourceCh": 0,
    "sourceEdge": "any",
    "targetCh": 1,
    "targetEdge": "rising",
    "search": "next",
    "qualifierCh": 2,
    "qualifierHigh": false,
    "minNs": 800.0,
    "timeoutNs": 5000.0
  }
]"#,
    )
    .unwrap();
    let fail_junit = dir.join("fail.xml");
    let out_fail = run_cli(&[
        "check",
        sr_path.to_str().unwrap(),
        "--contracts",
        fail_contracts.to_str().unwrap(),
        "--junit",
        fail_junit.to_str().unwrap(),
    ]);
    assert_eq!(out_fail.status.code(), Some(1), "expected exit code 1 on contract failure");
    let json: serde_json::Value = serde_json::from_str(&stdout_str(&out_fail)).unwrap();
    assert_eq!(json["passed"], false);
    assert_eq!(json["failedRules"], 1);
    assert!(json["results"][0]["result"]["failed"].as_u64().unwrap() > 0);

    let fail_xml = std::fs::read_to_string(&fail_junit).unwrap();
    assert!(fail_xml.contains("failures=\"1\""), "xml: {fail_xml}");
    assert!(fail_xml.contains("<failure type=\"TimingContractViolation\""), "xml: {fail_xml}");

    // 3. Quantization warning / marginal contract (minNs: 450 vs actual 500 -> margin 50 ns <= 100 ns quantum!)
    let marg_contracts = dir.join("marginal.json");
    std::fs::write(
        &marg_contracts,
        r#"{
  "version": 1,
  "rules": [
    {
      "id": "spi-mosi-marginal",
      "name": "SPI MOSI Marginal Setup",
      "sourceCh": 0,
      "sourceEdge": "any",
      "targetCh": 1,
      "targetEdge": "rising",
      "search": "next",
      "qualifierCh": 2,
      "qualifierHigh": false,
      "minNs": 450.0,
      "timeoutNs": 5000.0
    }
  ]
}"#,
    )
    .unwrap();

    // Non-strict: passes (exit 0) with quantization warning reported.
    let out_warn = run_cli(&[
        "check",
        sr_path.to_str().unwrap(),
        "--contracts",
        marg_contracts.to_str().unwrap(),
    ]);
    assert_eq!(out_warn.status.code(), Some(0), "non-strict marginal should exit 0");
    let warn_json: serde_json::Value = serde_json::from_str(&stdout_str(&out_warn)).unwrap();
    assert_eq!(warn_json["passed"], true);
    assert_eq!(warn_json["warningRules"], 1);
    assert!(warn_json["results"][0]["result"]["quantizationWarning"].is_string());

    // Strict: fails (exit 1) and emits QuantizationWarning failure in JUnit XML!
    let strict_junit = dir.join("strict.xml");
    let out_strict = run_cli(&[
        "check",
        sr_path.to_str().unwrap(),
        "--contracts",
        marg_contracts.to_str().unwrap(),
        "--strict",
        "--junit",
        strict_junit.to_str().unwrap(),
        "--markdown",
    ]);
    assert_eq!(out_strict.status.code(), Some(1), "--strict must fail on quantization warnings");
    assert!(stdout_str(&out_strict).contains("# Edgewise Timing Contract Check — FAIL"));
    assert!(stdout_str(&out_strict).contains("## Quantization Warnings"));
    let strict_xml = std::fs::read_to_string(&strict_junit).unwrap();
    assert!(strict_xml.contains("type=\"QuantizationWarning\""), "xml: {strict_xml}");
}

#[test]
fn check_suggest_generates_valid_contracts_for_demo_capture() {
    let dir = TempDir::new("suggest");
    let sr_path = dir.join("demo.sr");
    let suggested_path = dir.join("suggested.json");

    let cap = run_cli(&[
        "capture",
        "--device",
        "demo",
        "--rate",
        "20MHz",
        "--duration",
        "25ms",
        "-o",
        sr_path.to_str().unwrap(),
    ]);
    assert_eq!(cap.status.code(), Some(0));

    let suggest = run_cli(&[
        "check",
        sr_path.to_str().unwrap(),
        "--suggest",
        "-o",
        suggested_path.to_str().unwrap(),
    ]);
    assert_eq!(suggest.status.code(), Some(0), "stderr: {}", stderr_str(&suggest));
    let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&suggested_path).unwrap()).unwrap();
    assert!(doc["rules"].as_array().unwrap().len() >= 2, "expected suggested rules in {doc}");

    // Feeding suggested contracts right back into `edgewise check` must pass cleanly!
    let check = run_cli(&[
        "check",
        sr_path.to_str().unwrap(),
        "--contracts",
        suggested_path.to_str().unwrap(),
    ]);
    assert_eq!(
        check.status.code(),
        Some(0),
        "suggested contracts failed on demo capture:\n{}\n{}",
        stdout_str(&check),
        stderr_str(&check)
    );
}

#[test]
fn diff_passes_on_identical_and_fails_on_skew_and_i2c_ack_to_nack_regression() {
    let dir = TempDir::new("diff");
    let names = vec![
        "SCL".into(),
        "SDA".into(),
        "D2".into(),
        "D3".into(),
        "D4".into(),
        "D5".into(),
        "D6".into(),
        "D7".into(),
    ];

    // Golden: clean I2C transaction with ACK on every byte.
    let golden_cap = build_i2c_capture(10_000_000, &[0xA0, 0x10, 0xDE], false, 0);
    // Identical copy (shifted slightly before first edge, aligned via FirstEdge anchor).
    let same_cap = build_i2c_capture(10_000_000, &[0xA0, 0x10, 0xDE], false, 15);
    // Regression: final byte gets NACKed instead of ACKed!
    let nack_cap = build_i2c_capture(10_000_000, &[0xA0, 0x10, 0xDE], true, 0);

    let (golden_sr, golden_vcd) = save_both_formats(&dir, "golden", &golden_cap, &names);
    let (same_sr, same_vcd) = save_both_formats(&dir, "same", &same_cap, &names);
    let (nack_sr, nack_vcd) = save_both_formats(&dir, "nack", &nack_cap, &names);

    // 1. Identical captures (.sr vs .sr and .vcd vs .vcd) -> exit 0!
    for (g, s) in [(&golden_sr, &same_sr), (&golden_vcd, &same_vcd)] {
        let out = run_cli(&["diff", g.to_str().unwrap(), s.to_str().unwrap(), "--tol-ns", "50"]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "expected identical captures to pass diff:\nstdout: {}\nstderr: {}",
            stdout_str(&out),
            stderr_str(&out)
        );
        let doc: serde_json::Value = serde_json::from_str(&stdout_str(&out)).unwrap();
        assert_eq!(doc["passed"], true);
        assert_eq!(doc["report"]["totalDivergences"], 0);
        assert_eq!(doc["report"]["totalHunkChanges"], 0);
        assert_eq!(doc["report"]["totalRegressions"], 0);
    }

    // 2. ACK -> NACK regression (.sr and .vcd) -> exit 1 with status regression detected!
    for (g, s) in [(&golden_sr, &nack_sr), (&golden_vcd, &nack_vcd)] {
        let out_json = run_cli(&["diff", g.to_str().unwrap(), s.to_str().unwrap(), "--tol-ns", "50"]);
        assert_eq!(out_json.status.code(), Some(1), "ACK->NACK must exit 1");
        let doc: serde_json::Value = serde_json::from_str(&stdout_str(&out_json)).unwrap();
        assert_eq!(doc["passed"], false);
        assert!(
            doc["report"]["totalRegressions"].as_u64().unwrap() >= 1,
            "expected status regression for ACK->NACK in {doc}"
        );

        let junit_path = dir.join(&format!("diff-{}.xml", g.extension().unwrap().to_str().unwrap()));
        let out_md = run_cli(&[
            "diff",
            g.to_str().unwrap(),
            s.to_str().unwrap(),
            "--tol-ns",
            "50",
            "--markdown",
            "--junit",
            junit_path.to_str().unwrap(),
        ]);
        assert_eq!(out_md.status.code(), Some(1));
        let md = stdout_str(&out_md);
        assert!(md.contains("# Edgewise Capture Diff — FAIL"), "md: {md}");
        assert!(md.contains("REGRESSION"), "expected REGRESSION tag in {md}");
        assert!(md.contains("ACK") && md.contains("NACK"), "expected ACK -> NACK in {md}");

        let xml = std::fs::read_to_string(&junit_path).unwrap();
        assert!(xml.contains("ProtocolRegression"), "xml: {xml}");
    }

    // 3. Timing skew controlled by --tol-ns
    let t_golden = build_timing_capture(10_000_000, 5, 4); // 500 ns setup
    let t_skewed = build_timing_capture(10_000_000, 7, 4); // 700 ns setup (+200 ns skew)
    let t_names: Vec<String> = (0..8).map(|i| format!("D{i}")).collect();
    let (tg_sr, _) = save_both_formats(&dir, "t-golden", &t_golden, &t_names);
    let (ts_sr, _) = save_both_formats(&dir, "t-skewed", &t_skewed, &t_names);

    let tight = run_cli(&[
        "diff",
        tg_sr.to_str().unwrap(),
        ts_sr.to_str().unwrap(),
        "--tol-ns",
        "50",
        "--no-decode",
    ]);
    assert_eq!(tight.status.code(), Some(1), "200ns skew must fail with --tol-ns 50");

    let loose = run_cli(&[
        "diff",
        tg_sr.to_str().unwrap(),
        ts_sr.to_str().unwrap(),
        "--tol-ns",
        "10000",
        "--no-decode",
    ]);
    assert_eq!(
        loose.status.code(),
        Some(0),
        "200ns skew should pass with wide --tol-ns: {}",
        stdout_str(&loose)
    );
}

#[test]
fn report_prints_markdown_and_json_on_sr_and_vcd() {
    let dir = TempDir::new("report");
    let sr_path = dir.join("demo.sr");
    let vcd_path = dir.join("demo.vcd");

    let cap = run_cli(&[
        "capture",
        "--device",
        "demo",
        "--rate",
        "20MHz",
        "--duration",
        "25ms",
        "-o",
        sr_path.to_str().unwrap(),
    ]);
    assert_eq!(cap.status.code(), Some(0));
    let (loaded, names) = logic_core::formats::load_sr(&sr_path).unwrap();
    export_vcd(&loaded.snapshot(), &names, &vcd_path).unwrap();

    for path in [&sr_path, &vcd_path] {
        let out_md = run_cli(&["report", path.to_str().unwrap(), "--markdown"]);
        assert_eq!(out_md.status.code(), Some(0), "stderr: {}", stderr_str(&out_md));
        let md = stdout_str(&out_md);
        assert!(md.contains("# Edgewise Capture Diagnostic Report"), "md: {md}");
        assert!(md.contains("## Signal Summary"), "md: {md}");
        assert!(md.contains("## Decoded Protocols"), "md: {md}");
        assert!(md.contains("Hello from Edgewise!"), "md: {md}");

        let out_json = run_cli(&["report", path.to_str().unwrap(), "--format", "json"]);
        assert_eq!(out_json.status.code(), Some(0), "stderr: {}", stderr_str(&out_json));
        let doc: serde_json::Value = serde_json::from_str(&stdout_str(&out_json)).unwrap();
        assert_eq!(doc["channels"].as_array().unwrap().len(), 8);
        assert!(!doc["decoders"].as_array().unwrap().is_empty());
    }

    // Missing file returns exit code 2
    let missing = run_cli(&["report", Path::new("/nonexistent/edgewise-missing.sr").to_str().unwrap(), "--markdown"]);
    assert_eq!(missing.status.code(), Some(2));
}

#[test]
fn error_exit_codes_for_invalid_contracts_and_fail_on_error_decode() {
    let dir = TempDir::new("errors");
    let cap = build_i2c_capture(10_000_000, &[0xA0, 0x10, 0xDE], true, 0);
    let names = vec![
        "SCL".into(),
        "SDA".into(),
        "D2".into(),
        "D3".into(),
        "D4".into(),
        "D5".into(),
        "D6".into(),
        "D7".into(),
    ];
    let (sr_path, _) = save_both_formats(&dir, "nack", &cap, &names);

    // Decode with --config I2C: exits 0 normally, exits 1 with --fail-on-error (due to NACK warning).
    let cfg = r#"{"kind":"i2c","scl":0,"sda":1,"format":"hex"}"#;
    let ok = run_cli(&["decode", sr_path.to_str().unwrap(), "--config", cfg]);
    assert_eq!(ok.status.code(), Some(0));
    let fail = run_cli(&["decode", sr_path.to_str().unwrap(), "--config", cfg, "--fail-on-error"]);
    assert_eq!(fail.status.code(), Some(1), "expected --fail-on-error to exit 1 on I2C NACK");

    // Unknown channel name in contracts -> exit 2
    let bad_ch = dir.join("bad-ch.json");
    std::fs::write(
        &bad_ch,
        r#"[{"name":"Bad","sourceCh":"NO_SUCH_PIN","sourceEdge":"rising","targetCh":"SCL","targetEdge":"rising","search":"next","minNs":10}]"#,
    )
    .unwrap();
    let res = run_cli(&["check", sr_path.to_str().unwrap(), "--contracts", bad_ch.to_str().unwrap()]);
    assert_eq!(res.status.code(), Some(2));
    assert!(stderr_str(&res).contains("NO_SUCH_PIN"));

    // Inverted bounds in contracts -> exit 2
    let inverted = dir.join("inverted.json");
    std::fs::write(
        &inverted,
        r#"[{"name":"Inv","sourceCh":0,"sourceEdge":"rising","targetCh":1,"targetEdge":"rising","search":"next","minNs":500,"maxNs":100}]"#,
    )
    .unwrap();
    let res_inv = run_cli(&["check", sr_path.to_str().unwrap(), "--contracts", inverted.to_str().unwrap()]);
    assert_eq!(res_inv.status.code(), Some(2));
    assert!(stderr_str(&res_inv).contains("inverted"));

    // Empty rules array -> exit 2
    let empty = dir.join("empty.json");
    std::fs::write(&empty, r#"{"version": 1, "rules": []}"#).unwrap();
    let res_empty = run_cli(&["check", sr_path.to_str().unwrap(), "--contracts", empty.to_str().unwrap()]);
    assert_eq!(res_empty.status.code(), Some(2));
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn write_stored_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let name_b = name.as_bytes();
        let offset = out.len() as u32;
        let crc = crc32(data);
        let len = data.len() as u32;
        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_b);
        out.extend_from_slice(data);
        // Central directory header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_b);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    // End of central directory
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk
    out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    std::fs::write(path, out).expect("write stored zip");
}

#[test]
fn decode_resolves_probe_names_rejects_oob_channels_and_overrides_samplerate() {
    let dir = TempDir::new("decode-cli-fixes");
    let cap = build_i2c_capture(10_000_000, &[0xA0, 0x10], false, 0);
    let names = vec![
        "SCL".into(),
        "SDA".into(),
        "D2".into(),
        "D3".into(),
        "D4".into(),
        "D5".into(),
        "D6".into(),
        "D7".into(),
    ];
    let (sr_path, _) = save_both_formats(&dir, "named", &cap, &names);

    // CLI-1: probe name strings resolve cleanly and match numeric indices.
    let by_idx = run_cli(&[
        "decode",
        sr_path.to_str().unwrap(),
        "--config",
        r#"{"kind":"i2c","scl":0,"sda":1,"format":"hex"}"#,
    ]);
    let by_name = run_cli(&[
        "decode",
        sr_path.to_str().unwrap(),
        "--config",
        r#"{"kind":"i2c","scl":"scl","sda":"SDA","format":"hex"}"#,
    ]);
    assert_eq!(by_idx.status.code(), Some(0), "stderr: {}", stderr_str(&by_idx));
    assert_eq!(by_name.status.code(), Some(0), "stderr: {}", stderr_str(&by_name));
    let j_idx: serde_json::Value = serde_json::from_str(&stdout_str(&by_idx)).unwrap();
    let j_name: serde_json::Value = serde_json::from_str(&stdout_str(&by_name)).unwrap();
    assert_eq!(j_idx["count"], j_name["count"]);
    assert!(j_name["count"].as_u64().unwrap() > 0);

    // CLI-2: out-of-range channel index and unknown probe name return exit code 2.
    let oob = run_cli(&[
        "decode",
        sr_path.to_str().unwrap(),
        "--config",
        r#"{"kind":"i2c","scl":20,"sda":1}"#,
    ]);
    assert_eq!(oob.status.code(), Some(2));
    assert!(stderr_str(&oob).contains("out of range"), "stderr: {}", stderr_str(&oob));

    let bad_name = run_cli(&[
        "decode",
        sr_path.to_str().unwrap(),
        "--config",
        r#"{"kind":"i2c","scl":"NO_SUCH_PROBE","sda":1}"#,
    ]);
    assert_eq!(bad_name.status.code(), Some(2));
    assert!(stderr_str(&bad_name).contains("NO_SUCH_PROBE"), "stderr: {}", stderr_str(&bad_name));

    // CLI-3 / SR-1: --samplerate overrides missing metadata cleanly.
    let no_rate_path = dir.join("missing_rate.sr");
    write_stored_zip(
        &no_rate_path,
        &[
            ("version", b"1"),
            (
                "metadata",
                b"[device 1]\ncapturefile=logic-1\ntotal probes=2\nunitsize=1\nprobe1=SCL\nprobe2=SDA\n",
            ),
            ("logic-1", &[0x03, 0x03, 0x03, 0x03]),
        ],
    );

    let warn_run = run_cli(&[
        "decode",
        no_rate_path.to_str().unwrap(),
        "--config",
        r#"{"kind":"i2c","scl":"SCL","sda":"SDA"}"#,
    ]);
    assert_eq!(warn_run.status.code(), Some(0), "stderr: {}", stderr_str(&warn_run));
    assert!(stderr_str(&warn_run).contains("missing samplerate"), "stderr: {}", stderr_str(&warn_run));
    let j_warn: serde_json::Value = serde_json::from_str(&stdout_str(&warn_run)).unwrap();
    assert_eq!(j_warn["samplerate"], 1_000_000);

    let ovr_run = run_cli(&[
        "decode",
        no_rate_path.to_str().unwrap(),
        "--samplerate",
        "16MHz",
        "--config",
        r#"{"kind":"i2c","scl":"SCL","sda":"SDA"}"#,
    ]);
    assert_eq!(ovr_run.status.code(), Some(0), "stderr: {}", stderr_str(&ovr_run));
    assert!(!stderr_str(&ovr_run).contains("missing samplerate"), "unexpected warning: {}", stderr_str(&ovr_run));
    let j_ovr: serde_json::Value = serde_json::from_str(&stdout_str(&ovr_run)).unwrap();
    assert_eq!(j_ovr["samplerate"], 16_000_000);

    let bad_rate = run_cli(&[
        "decode",
        no_rate_path.to_str().unwrap(),
        "--samplerate",
        "0",
        "--config",
        r#"{"kind":"i2c","scl":0,"sda":1}"#,
    ]);
    assert_eq!(bad_rate.status.code(), Some(2));
}

#[test]
fn capture_sump_device_spec_validation_and_error_reporting() {
    let dir = TempDir::new("sump-cli");
    let out = dir.join("out.sr");

    // Malformed SUMP device spec fails fast with exit code 2.
    let bad = run_cli(&[
        "capture",
        "--device",
        "sump:/dev/cu.usbserial-fake@notabaud",
        "-o",
        out.to_str().unwrap(),
    ]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(stderr_str(&bad).contains("Invalid baud rate"), "stderr: {}", stderr_str(&bad));

    // Nonexistent port defaults to 115200 baud and reports a clear serial open error.
    let missing = run_cli(&[
        "capture",
        "--device",
        "sump:/dev/nonexistent_edgewise_sump_cli_test",
        "-o",
        out.to_str().unwrap(),
    ]);
    assert_eq!(missing.status.code(), Some(2));
    let err = stderr_str(&missing);
    assert!(err.contains("115200 baud"), "stderr: {err}");
    assert!(err.contains("/dev/nonexistent_edgewise_sump_cli_test"), "stderr: {err}");
}

