mod calibrate;
mod changes;
mod records;
mod save;

use ctx_guard_common::home;
use ctx_guard_common::pynum::Crash;
use ctx_guard_common::pystdout::LINE_END;
use ctx_guard_common::pytext::{load_dict_lines, load_object};
use std::io::Write;
use std::path::PathBuf;

/// Deep JSON in the state files needs more stack than the main thread has.
const STACK_BYTES: usize = 256 << 20;
const MIN_SESSIONS_PER_PROJECT: usize = 5;

/// `os.path.expanduser("~/" + relative)` as text, so the printed path matches Python's.
fn home_path(relative: &str) -> PathBuf {
    let home = home();
    let text = home.to_string_lossy();
    let base = if cfg!(windows) {
        text.to_string()
    } else {
        text.trim_end_matches('/').to_string()
    };
    PathBuf::from(format!("{base}/{relative}"))
}

struct Paths {
    outcomes: PathBuf,
    calibrated: PathBuf,
    log: PathBuf,
}

fn paths() -> Paths {
    Paths {
        outcomes: home_path(".claude/context-guard/session-outcomes.jsonl"),
        calibrated: home_path(".claude/context-guard/calibrated_thresholds.json"),
        log: home_path(".claude/context-guard/log.jsonl"),
    }
}

fn print_out(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(format!("{text}{LINE_END}").as_bytes());
    let _ = out.flush();
}

fn print_err(text: &str) {
    let _ = std::io::stderr().write_all(format!("{text}{LINE_END}").as_bytes());
}

fn save(
    paths: &Paths,
    previous: &[(String, ctx_guard_common::pyjson::Value)],
    calibrated: &[calibrate::Calibrated],
) -> Result<(), Crash> {
    save::write_calibrated(&paths.calibrated, calibrated)?;
    save::log_changes(&paths.log, changes::changed_values(previous, calibrated)?)?;
    print_out(&format!(
        "Calibrated {} projects -> {}",
        calibrated.len(),
        paths.calibrated.display()
    ));
    Ok(())
}

fn run(dry_run: bool) -> Result<(), Crash> {
    let paths = paths();
    let outcomes = load_dict_lines(&paths.outcomes)?;
    if outcomes.is_empty() {
        print_err("No session outcomes found. Run sessions with auto-compact enabled first.");
        return Ok(());
    }
    let previous = load_object(&paths.calibrated)?;
    let calibrated = calibrate::calibrate(&outcomes, &previous)?;
    if calibrated.is_empty() {
        print_err(&format!(
            "Not enough data: need {MIN_SESSIONS_PER_PROJECT}+ sessions per project."
        ));
        return Ok(());
    }
    if dry_run {
        print_out(&save::calibrated_json(&calibrated));
        return Ok(());
    }
    save(&paths, &previous, &calibrated)
}

fn exit_code(dry_run: bool) -> i32 {
    match run(dry_run) {
        Ok(()) => 0,
        Err(Crash) => {
            print_err("calibrate-thresholds: Python would raise here; stopping with status 1");
            1
        }
    }
}

fn main() {
    let dry_run = std::env::args_os().skip(1).any(|arg| arg == "--dry-run");
    let code = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || exit_code(dry_run))
        .ok()
        .and_then(|worker| worker.join().ok())
        .unwrap_or(1);
    std::process::exit(code);
}
