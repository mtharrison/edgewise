pub mod cli;
pub mod commands;
pub mod format;
pub mod io;
pub mod parse;

use std::process::ExitCode;

/// Outcome of running a CLI command.
#[derive(Debug)]
pub enum CliOutcome {
    /// Command succeeded and all assertions/checks passed.
    Pass,
    /// Command executed cleanly, but a check/diff/assertion failed (CI gate failure).
    CheckFailed,
}

/// Fatal operational/input error (invalid CLI args, unreadable files, device errors).
#[derive(Debug)]
pub struct CliError(pub String);

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for CliError {
    fn from(s: String) -> Self {
        CliError(s)
    }
}

impl From<&str> for CliError {
    fn from(s: &str) -> Self {
        CliError(s.to_string())
    }
}

pub fn run_from_args(args: cli::Cli) -> ExitCode {
    match commands::dispatch(args) {
        Ok(CliOutcome::Pass) => ExitCode::SUCCESS,
        Ok(CliOutcome::CheckFailed) => ExitCode::from(1),
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}
