# cli Specification

## Purpose
Provides a standalone headless `edgewise` CLI binary built on `crates/logic-core` with zero Electron or Node runtime dependency, enabling scripted captures, protocol decoding, timing contract checks, cross-capture diffing, and CI verification.

## Requirements

### Requirement: Standalone binary packaging
The workspace SHALL build a standalone `edgewise` binary from `crates/edgewise-cli` depending only on native Rust crates (`logic-core`), with zero Electron or Node runtime dependencies, and GitHub Releases SHALL attach platform archives of the binary alongside desktop installers.

#### Scenario: Release build
- **WHEN** the release workflow runs for a version tag
- **THEN** standalone `edgewise` CLI archives for macOS, Linux, and Windows are uploaded and attached to the GitHub Release

### Requirement: Headless capture
`edgewise capture` SHALL acquire samples from a specified device ID or `auto` (selecting connected ready hardware, or falling back to `demo` unless `--no-demo` is passed) at the configured sample rate, duration or sample count, and optional edge/level or pulse-width triggers, writing `.sr` or `.vcd` output. It SHALL exit non-zero on device errors, timeouts, or premature short captures.

#### Scenario: Demo capture with trigger
- **WHEN** `edgewise capture --device demo --rate 20MHz --duration 25ms --trigger D0=falling -o out.sr` runs
- **THEN** the command exits 0 and writes a valid `.sr` archive containing 500,000 samples

### Requirement: Headless protocol decoding
`edgewise decode <file>` SHALL load `.sr` or `.vcd` captures, run auto-detected protocols (`--auto-detect`) or explicit decoder configs (`--config`), and emit structured JSON or CSV annotations with trigger-relative timestamps.

#### Scenario: Auto-detect JSON and CSV
- **WHEN** `edgewise decode capture.sr --auto-detect --format json` and `--format csv` run on a multi-protocol capture
- **THEN** both commands exit 0 and emit decoded annotations matching the capture's protocols

### Requirement: Timing contract CI checks
`edgewise check <file> --contracts <contracts.json>` SHALL evaluate declarative timing contracts against `.sr` or `.vcd` captures, emit JSON or Markdown (`--markdown`) reports and optional JUnit XML (`--junit <out.xml>`), and exit non-zero on any contract failure. With `--strict`, it SHALL also exit non-zero on quantization warnings or marginal pairs.

#### Scenario: Contract failure and strict quantization gate
- **WHEN** a capture violates a contract bound or triggers a quantization warning under `--strict`
- **THEN** `edgewise check` exits non-zero and marks the failing rule in JSON, Markdown, and JUnit XML outputs

### Requirement: Cross-capture diff gate
`edgewise diff <golden> <suspect>` SHALL align and diff two `.sr` or `.vcd` captures using configurable edge tolerance (`--tol-ns`) and Myers protocol diffing, emit JSON or Markdown (`--markdown`) summaries, and exit non-zero on timing divergences, protocol changes, or status regressions such as `ACK -> NACK`.

#### Scenario: I2C ACK to NACK regression
- **WHEN** `edgewise diff golden.sr suspect.sr --tol-ns 50 --markdown` compares a clean I2C capture against one with a NACKed byte
- **THEN** the command exits non-zero and highlights the status regression in its output

### Requirement: Diagnostic report digest
`edgewise report <file> --markdown` SHALL print the structured Markdown diagnostic report containing capture metadata, per-channel signal stats, decoded protocol summaries, and detected anomalies for `.sr` and `.vcd` captures.

#### Scenario: Markdown report generation
- **WHEN** `edgewise report capture.sr --markdown` runs on a capture file
- **THEN** the command exits 0 and prints the structured Markdown diagnostic digest
