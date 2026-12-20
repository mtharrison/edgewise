use edgewise_winusb::{
    check_vid_pid, install_all_supported, install_for_vid_pid, parse_args, write_status_file, Command, InstallReport,
    InstallStatus, NativeBackend, SUPPORTED_DEVICES,
};
use serde_json::json;
use std::process::ExitCode;

fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match parse_args(args) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("edgewise-winusb: {msg}");
            return ExitCode::from(2);
        }
    };

    if matches!(cmd, Command::ListSupported) {
        let items: Vec<_> = SUPPORTED_DEVICES
            .iter()
            .map(|d| {
                json!({
                    "vid": format!("{:04x}", d.vid),
                    "pid": format!("{:04x}", d.pid),
                    "name": d.name,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".into()));
        return ExitCode::SUCCESS;
    }

    let backend = NativeBackend;
    let (report, status_file) = match cmd {
        Command::InstallOne { vid, pid, prestage, status_file } => {
            (install_for_vid_pid(&backend, vid, pid, prestage), status_file)
        }
        Command::InstallAll { prestage, status_file } => (install_all_supported(&backend, prestage), status_file),
        Command::Check { vid, pid, status_file } => (check_vid_pid(&backend, vid, pid), status_file),
        Command::ListSupported => unreachable!(),
    };

    if let Some(path) = status_file {
        if let Err(e) = write_status_file(&path, &report) {
            eprintln!("edgewise-winusb: {e}");
        }
    }

    let out = serde_json::to_string(&report).unwrap_or_else(|_| {
        serde_json::to_string(&InstallReport {
            status: InstallStatus::Error,
            message: report.message.clone(),
            installed: report.installed,
            already_winusb: report.already_winusb,
            prestaged: report.prestaged,
            failed: report.failed,
        })
        .unwrap()
    });
    println!("{out}");

    ExitCode::from(report.exit_code() as u8)
}

fn main() -> ExitCode {
    run()
}
