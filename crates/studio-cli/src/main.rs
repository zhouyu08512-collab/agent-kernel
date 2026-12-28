#![forbid(unsafe_code)]

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use studio_seams::SafeRepoPath;
use studio_voice::loopback::{check_installed_engines, LOOPBACK_PHRASE};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--version") => {
            println!("studio-next {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("check-repo-path") => {
            let Some(raw) = args.get(2) else {
                eprintln!("missing_repo_path_argument");
                return ExitCode::from(2);
            };
            let home = env::var_os("HOME").map(PathBuf::from);
            match SafeRepoPath::parse_with_home(&PathBuf::from(raw), home.as_deref()) {
                Ok(valid) => {
                    println!("OK: {}", valid.as_path().display());
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("REJECTED: {err}");
                    ExitCode::from(1)
                }
            }
        }
        Some("voice-check") => {
            if args.get(2).map(String::as_str) != Some("loopback") || args.len() > 3 {
                eprintln!("usage: studio-next voice-check loopback");
                return ExitCode::from(2);
            }
            let report = check_installed_engines(LOOPBACK_PHRASE);
            match serde_json::to_string_pretty(&report) {
                Ok(text) => println!("{text}"),
                Err(err) => eprintln!("report_not_printable:{err}"),
            }
            if report.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        _ => {
            println!("studio-next [--version | check-repo-path <abs_path> | voice-check loopback]");
            ExitCode::SUCCESS
        }
    }
}
