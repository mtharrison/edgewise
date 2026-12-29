use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

/// Standalone headless CLI for Edgewise logic analyzer captures, protocol
/// decoding, timing contracts, cross-capture diffing, and CI verification.
#[derive(Debug, Parser)]
#[command(name = "edgewise", version, about, long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Capture digital samples from connected hardware or the built-in demo device
    Capture(CaptureArgs),
    /// Decode protocols in a .sr or .vcd capture file
    Decode(DecodeArgs),
    /// Evaluate declarative timing contracts against a capture file
    Check(CheckArgs),
    /// Diff a suspect capture against a golden reference capture
    Diff(DiffArgs),
    /// Print a structured diagnostic report for a capture file
    Report(ReportArgs),
    /// List available capture devices (native USB/serial, sigrok-cli, and demo)
    Devices(DevicesArgs),
}

#[derive(Debug, Args)]
pub struct CaptureArgs {
    /// Device ID (e.g. demo, fx2:..., saleae:..., sump:<port>[@<baud>], sigrok:...) or "auto"
    #[arg(long, default_value = "auto")]
    pub device: String,

    /// Sample rate in Hz or with unit suffix (e.g. 20000000, 20M, 20MHz, 500kHz)
    #[arg(long)]
    pub rate: Option<String>,

    /// Capture duration (e.g. 20ms, 500us, 1s, 0.25)
    #[arg(long, conflicts_with = "samples")]
    pub duration: Option<String>,

    /// Exact number of samples to capture (alternative to --duration)
    #[arg(long, conflicts_with = "duration")]
    pub samples: Option<u64>,

    /// Trigger term(s), e.g. D0=falling or 5:high,6:rising (repeatable)
    #[arg(long = "trigger", value_name = "SPEC")]
    pub triggers: Vec<String>,

    /// Pulse-width trigger: <ch>:<high|low>:<less|greater>:<dur> (e.g. D0:high:less:5us)
    #[arg(long = "pulse-trigger", value_name = "SPEC")]
    pub pulse_trigger: Option<String>,

    /// Pre-trigger fraction of the capture buffer (0.0..0.99)
    #[arg(long, default_value_t = 0.1)]
    pub pretrigger: f64,

    /// Input logic voltage threshold in volts (for programmable hardware such as SLogic16U3)
    #[arg(long, value_name = "VOLTS")]
    pub threshold: Option<f64>,

    /// Maximum wait time for trigger + capture completion (e.g. 15s)
    #[arg(long)]
    pub timeout: Option<String>,

    /// Output capture file (.sr or .vcd)
    #[arg(short = 'o', long = "output", value_name = "FILE")]
    pub output: PathBuf,

    /// Optional comma-separated channel names stored in output metadata
    #[arg(long, value_name = "NAMES")]
    pub channels: Option<String>,

    /// Extra firmware search directory (repeatable)
    #[arg(long = "firmware-dir", value_name = "DIR")]
    pub firmware_dirs: Vec<PathBuf>,

    /// Path to sigrok-cli executable (overrides PATH search)
    #[arg(long = "sigrok-path", value_name = "PATH")]
    pub sigrok_path: Option<PathBuf>,

    /// Scan sigrok-cli devices when resolving --device auto
    #[arg(long)]
    pub rescan: bool,

    /// Refuse to fall back to the built-in demo device when --device auto finds no hardware
    #[arg(long = "no-demo")]
    pub no_demo: bool,

    /// Emit capture metadata summary as JSON on stdout
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DecodeFormat {
    Json,
    Csv,
}

#[derive(Debug, Args)]
pub struct DecodeArgs {
    /// Capture file (.sr or .vcd)
    pub file: PathBuf,

    /// Automatically detect protocols and decode them (default when --config is omitted)
    #[arg(long = "auto-detect")]
    pub auto_detect: bool,

    /// Path to decoder config JSON file or inline JSON (repeatable; stacked decoders may reference an earlier entry via parentIndex or parentId)
    #[arg(long = "config", value_name = "PATH_OR_JSON")]
    pub configs: Vec<String>,

    /// Output format
    #[arg(long, value_enum, default_value_t = DecodeFormat::Json)]
    pub format: DecodeFormat,

    /// Override capture sample rate (e.g. 16M, 16MHz, 4000000), useful for .sr files missing samplerate metadata
    #[arg(long = "samplerate", value_name = "RATE")]
    pub samplerate: Option<String>,

    /// Suppress pulses narrower than N samples before decoding (0 = off)
    #[arg(long = "glitch-filter", default_value_t = 0)]
    pub glitch_filter: u64,

    /// Exit non-zero if any decoded annotation has class error or warning
    #[arg(long = "fail-on-error")]
    pub fail_on_error: bool,

    /// Write output to file instead of stdout
    #[arg(short = 'o', long = "output", value_name = "FILE")]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TextOutputFormat {
    Json,
    Markdown,
}

#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Capture file (.sr or .vcd)
    pub file: PathBuf,

    /// Path to timing contracts JSON file (e.g. .edgewise/contracts.json)
    #[arg(long, value_name = "FILE", required_unless_present = "suggest")]
    pub contracts: Option<PathBuf>,

    /// Suggest starter timing contracts from auto-detected protocols and print JSON
    #[arg(long, conflicts_with = "contracts")]
    pub suggest: bool,

    /// Write JUnit XML test report to FILE
    #[arg(long, value_name = "OUT_XML")]
    pub junit: Option<PathBuf>,

    /// Print human-readable Markdown summary (shorthand for --format markdown)
    #[arg(long)]
    pub markdown: bool,

    /// Output format (overridden by --markdown)
    #[arg(long, value_enum, default_value_t = TextOutputFormat::Json)]
    pub format: TextOutputFormat,

    /// Also fail (exit non-zero) on quantization warnings or marginal pairs
    #[arg(long)]
    pub strict: bool,

    /// Also fail if a contract rule matched 0 edge pairs
    #[arg(long = "fail-on-empty")]
    pub fail_on_empty: bool,

    /// Optional inclusive start sample bound for evaluation
    #[arg(long = "start-sample")]
    pub start_sample: Option<u64>,

    /// Optional exclusive end sample bound for evaluation
    #[arg(long = "end-sample")]
    pub end_sample: Option<u64>,

    /// Suppress pulses narrower than N samples before evaluating (0 = off)
    #[arg(long = "glitch-filter", default_value_t = 0)]
    pub glitch_filter: u64,

    /// Write stdout report to FILE instead of stdout
    #[arg(short = 'o', long = "output", value_name = "FILE")]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AnchorArg {
    Auto,
    FirstEdge,
    Trigger,
}

#[derive(Debug, Args)]
pub struct DiffArgs {
    /// Golden reference capture file (.sr or .vcd)
    pub golden: PathBuf,

    /// Suspect capture file (.sr or .vcd)
    pub suspect: PathBuf,

    /// Edge timing tolerance in nanoseconds
    #[arg(long = "tol-ns", default_value_t = 50.0)]
    pub tol_ns: f64,

    /// Alignment anchor between captures
    #[arg(long, value_enum, default_value_t = AnchorArg::Auto)]
    pub anchor: AnchorArg,

    /// Re-synchronize timing offset across separated bursts
    #[arg(long = "per-burst-resync")]
    pub per_burst_resync: bool,

    /// Explicit decoder config JSON file or inline JSON for protocol diffing (repeatable; supports stacked parentIndex/parentId)
    #[arg(long = "config", value_name = "PATH_OR_JSON")]
    pub configs: Vec<String>,

    /// Skip protocol decoding and run structural edge diff only
    #[arg(long = "no-decode")]
    pub no_decode: bool,

    /// Exit non-zero only on protocol status regressions (e.g. ACK -> NACK), ignoring edge skew/non-regression hunks
    #[arg(long = "regressions-only")]
    pub regressions_only: bool,

    /// Write JUnit XML diff report to FILE
    #[arg(long, value_name = "OUT_XML")]
    pub junit: Option<PathBuf>,

    /// Print human-readable Markdown summary (shorthand for --format markdown)
    #[arg(long)]
    pub markdown: bool,

    /// Output format (overridden by --markdown)
    #[arg(long, value_enum, default_value_t = TextOutputFormat::Json)]
    pub format: TextOutputFormat,

    /// Suppress pulses narrower than N samples on both captures (0 = off)
    #[arg(long = "glitch-filter", default_value_t = 0)]
    pub glitch_filter: u64,

    /// Write stdout report to FILE instead of stdout
    #[arg(short = 'o', long = "output", value_name = "FILE")]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ReportArgs {
    /// Capture file (.sr or .vcd)
    pub file: PathBuf,

    /// Print Markdown diagnostic report (default)
    #[arg(long)]
    pub markdown: bool,

    /// Output format (defaults to markdown)
    #[arg(long, value_enum)]
    pub format: Option<TextOutputFormat>,

    /// Explicit decoder config JSON file or inline JSON (repeatable; supports stacked parentIndex/parentId; defaults to auto-detect)
    #[arg(long = "config", value_name = "PATH_OR_JSON")]
    pub configs: Vec<String>,

    /// Skip protocol decoding in the report
    #[arg(long = "no-decode")]
    pub no_decode: bool,

    /// Optional timing contracts JSON file to append a timing summary section
    #[arg(long, value_name = "FILE")]
    pub contracts: Option<PathBuf>,

    /// Suppress pulses narrower than N samples before analysis (0 = off)
    #[arg(long = "glitch-filter", default_value_t = 0)]
    pub glitch_filter: u64,

    /// Write report to FILE instead of stdout
    #[arg(short = 'o', long = "output", value_name = "FILE")]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DevicesFormat {
    Text,
    Json,
}

#[derive(Debug, Args)]
pub struct DevicesArgs {
    /// Also scan sigrok-cli drivers (slower, up to ~10s)
    #[arg(long)]
    pub rescan: bool,

    /// Extra firmware search directory (repeatable)
    #[arg(long = "firmware-dir", value_name = "DIR")]
    pub firmware_dirs: Vec<PathBuf>,

    /// Path to sigrok-cli executable (overrides PATH search)
    #[arg(long = "sigrok-path", value_name = "PATH")]
    pub sigrok_path: Option<PathBuf>,

    /// Output format
    #[arg(long, value_enum, default_value_t = DevicesFormat::Text)]
    pub format: DevicesFormat,
}
