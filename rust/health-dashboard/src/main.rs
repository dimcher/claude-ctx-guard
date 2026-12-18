mod anomalies;
mod budgets;
mod clock;
mod compiled;
mod days;
mod hooks;
mod load;
mod py;
mod report;
mod sends;
mod sessions;
mod signals;
mod suggestions;
mod text;

use ctx_guard_common::home;
use ctx_guard_common::pyjson::indented_chunks;
use ctx_guard_common::pynum::Crash;
use ctx_guard_common::pystdout::Printer;
use ctx_guard_common::surrogates::restore_surrogates;
use report::{generate_report, Paths, Report};
use std::ffi::OsString;
use std::io::Write;

/// Deep JSON in the state files needs more stack than the main thread has.
const STACK_BYTES: usize = 256 << 20;
/// How many containers deep `json.dumps` can go from `main` before it raises.
const OUTPUT_DEPTH: usize = 9998;

/// `json.dumps(report, indent=2)`.
fn report_json(report: &Report) -> Result<String, Crash> {
    let chunks = indented_chunks(&report.value(), "  ", true, OUTPUT_DEPTH);
    if chunks.too_deep {
        return Err(Crash);
    }
    Ok(restore_surrogates(&chunks.pieces.concat()))
}

fn print_report<W: Write>(out: &mut Printer<W>, report: &Report, json: bool) -> Result<(), Crash> {
    if json {
        let text = report_json(report)?;
        return out.print(&text);
    }
    text::print_text_report(out, report)
}

fn run(args: &[OsString], out: &mut Printer<impl Write>) -> Result<(), Crash> {
    let json = args.iter().any(|arg| arg == "--json");
    let days = days::days_from_args(args);
    let window = days::DaysWindow::new(&days);
    let report = generate_report(&days, &window, &Paths::under(&home()))?;
    print_report(out, &report, json)
}

fn print_err(text: &str) {
    let _ = std::io::stderr().write_all(format!("{text}\n").as_bytes());
}

fn exit_code(args: Vec<OsString>) -> i32 {
    let mut out = Printer::stdout();
    let result = run(&args, &mut out);
    out.finish();
    match result {
        Ok(()) => 0,
        Err(Crash) => {
            print_err("health-dashboard: Python would raise here; stopping with status 1");
            1
        }
    }
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let code = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || exit_code(args))
        .ok()
        .and_then(|worker| worker.join().ok())
        .unwrap_or(1);
    std::process::exit(code);
}
