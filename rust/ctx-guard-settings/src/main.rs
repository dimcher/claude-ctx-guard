mod backup;
mod command;
mod failure;
mod load;
mod merge;
mod ours;
mod pyeq;
mod pypath;
mod shlex;
mod surrogates;
mod write;

use backup::backup_settings;
use failure::Failure;
use load::{load_settings, Loaded};
use merge::{merge_hooks, merge_statusline, remove_hooks, remove_statusline, Wiring};
use pyeq::{deepcopy_height, py_eq};
use pypath::{exists, expand_home};
use write::write_settings;

/// Nodes `copy.deepcopy` can descend from `merge_into_file` before Python's recursion limit.
const DEEPCOPY_MAX_HEIGHT: usize = 498;
/// The parsed settings may nest thousands deep; clone, compare and drop all recurse.
const BIG_STACK: usize = 256 * 1024 * 1024;

fn recursion_error() -> Failure {
    Failure::raised("RecursionError", "maximum recursion depth exceeded")
}

fn remove_from_file(path: &str, hooks_dir: Option<&str>) -> Result<(), Failure> {
    if !exists(path) {
        return Ok(());
    }
    let Loaded {
        mut settings,
        surrogates,
    } = load_settings(path, &[])?;
    backup_settings(path)?;
    let wiring = Wiring {
        hooks_dir,
        python: "",
        surrogates,
    };
    remove_statusline(&mut settings, &wiring);
    remove_hooks(&mut settings, &wiring);
    write_settings(path, &settings, surrogates)
}

fn merge_into_file(path: &str, hooks_dir: &str, python: &str) -> Result<(), Failure> {
    let home_bin = expand_home(".claude/scripts/bin");
    let Loaded {
        settings,
        surrogates,
    } = load_settings(path, &[hooks_dir, python, &home_bin])?;
    if deepcopy_height(&settings) > DEEPCOPY_MAX_HEIGHT {
        return Err(recursion_error());
    }
    let wiring = Wiring {
        hooks_dir: Some(hooks_dir),
        python,
        surrogates,
    };
    let mut merged = settings.clone();
    merge_hooks(&mut merged, &wiring);
    merge_statusline(&mut merged, &wiring);
    if exists(path) && py_eq(&merged, &settings) {
        return Ok(());
    }
    if exists(path) {
        backup_settings(path)?;
    }
    write_settings(path, &merged, surrogates)
}

fn index_error() -> Failure {
    Failure::raised("IndexError", "list index out of range")
}

fn unpack_error(got: usize) -> Failure {
    Failure::raised(
        "ValueError",
        format!("not enough values to unpack (expected 3, got {got})"),
    )
}

fn run(argv: &[String]) -> Result<(), Failure> {
    let Some(first) = argv.get(1) else {
        return Ok(());
    };
    if first == "--remove" {
        let path = argv.get(2).ok_or_else(index_error)?;
        return remove_from_file(path, argv.get(3).map(String::as_str));
    }
    match &argv[1..argv.len().min(4)] {
        [path, hooks_dir, python] => merge_into_file(path, hooks_dir, python),
        values => Err(unpack_error(values.len())),
    }
}

fn exit_status(argv: &[String]) -> i32 {
    match run(argv) {
        Ok(()) => 0,
        Err(failure) => {
            eprint!("{}", failure.stderr_text());
            failure.exit_code()
        }
    }
}

/// Status the install scripts read as "binary unusable", so they run the Python version.
const HAND_TO_PYTHON: i32 = 127;

/// `None` when an argument is not UTF-8: Python keeps such a path exactly, a lossy copy would
/// name another file.
fn arguments() -> Option<Vec<String>> {
    std::env::args_os()
        .map(|arg| arg.into_string().ok())
        .collect()
}

/// Rust port of hooks/ctx_guard_settings.py, kept byte for byte equal to it: the same
/// settings.json text, backups, warnings and exit statuses.
///
/// Usage: ctx-guard-settings <settings.json> <hooks-dir> <python>
///        ctx-guard-settings --remove <settings.json> [hooks-dir]
/// With no arguments it does nothing and exits 0, so the install smoke test can start it.
fn main() {
    let Some(argv) = arguments() else {
        std::process::exit(HAND_TO_PYTHON);
    };
    let status = std::thread::Builder::new()
        .stack_size(BIG_STACK)
        .spawn(move || exit_status(&argv))
        .ok()
        .and_then(|worker| worker.join().ok())
        .unwrap_or(1);
    std::process::exit(status);
}
