use clap::Parser;
use edgewise_cli::cli::Cli;
use std::process::ExitCode;

fn main() -> ExitCode {
    edgewise_cli::run_from_args(Cli::parse())
}
