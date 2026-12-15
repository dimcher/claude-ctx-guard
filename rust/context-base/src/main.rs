mod args;
mod deferred;
mod key;
mod num;
mod output;
mod paths;
mod pysort;
mod report;
mod scan;
mod transcript;

use args::{argument_value, has_flag, python_int};
use ctx_guard_common::bigint::BigInt;
use ctx_guard_common::home;
use output::{json_report, print_report, Printed};
use report::{generate_report, Report};
use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

const DEFAULT_DAYS: i64 = 7;
/// Room for dropping and copying a transcript line nested thousands of containers deep.
const STACK_SIZE: usize = 256 * 1024 * 1024;

/// Where Python would raise and stop. Python prints a traceback and exits with 1; this prints
/// one line naming the error.
#[derive(Debug)]
pub struct Crash(pub &'static str);

fn days_of(argv: &[OsString]) -> BigInt {
    argument_value(argv, "--days")
        .and_then(|value| python_int(&value.to_string_lossy()))
        .unwrap_or_else(|| BigInt::from_i64(DEFAULT_DAYS))
}

fn projects_of(argv: &[OsString]) -> OsString {
    match argument_value(argv, "--projects") {
        Some(value) => value.to_os_string(),
        None => home().join(".claude").join("projects").into_os_string(),
    }
}

fn write_out(text: &str) {
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

fn crashed(crash: Crash) -> ExitCode {
    eprintln!("context-base: {}", crash.0);
    ExitCode::from(1)
}

fn print_text(report: &Report) -> ExitCode {
    let mut printed = Printed::default();
    let result = print_report(&mut printed, report);
    write_out(&printed.text);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(crash) => crashed(crash),
    }
}

fn print_json(report: &Report) -> ExitCode {
    match json_report(report) {
        Ok(text) => {
            write_out(&text);
            ExitCode::SUCCESS
        }
        Err(crash) => crashed(crash),
    }
}

fn run(argv: &[OsString]) -> ExitCode {
    let report = match generate_report(&projects_of(argv), days_of(argv)) {
        Ok(report) => report,
        Err(crash) => return crashed(crash),
    };
    if has_flag(argv, "--json") {
        return print_json(&report);
    }
    print_text(&report)
}

fn main() -> ExitCode {
    let argv: Vec<OsString> = std::env::args_os().collect();
    let for_worker = argv.clone();
    let worker = std::thread::Builder::new()
        .stack_size(STACK_SIZE)
        .spawn(move || run(&for_worker));
    match worker {
        Ok(handle) => handle.join().unwrap_or(ExitCode::from(1)),
        Err(_) => run(&argv),
    }
}
