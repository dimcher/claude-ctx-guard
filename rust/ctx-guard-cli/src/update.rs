//! `ctx-guard update` and `ctx-guard uninstall`: fetch the matching installer
//! script from the repo and run it, so one command covers hooks, dashboard
//! and tray instead of three separate URLs.

use std::process::Command;

const RAW_BASE: &str = "https://raw.githubusercontent.com/dimcher/context-guard/master";

fn fetch(name: &str) -> Option<std::path::PathBuf> {
    let dir = std::env::temp_dir();
    let dest = dir.join(format!("ctx-guard-{name}"));
    let ok = Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&dest)
        .arg(format!("{RAW_BASE}/{name}"))
        .status()
        .is_ok_and(|status| status.success());
    if ok && dest.exists() {
        Some(dest)
    } else {
        None
    }
}

fn run_script(name: &str, args: &[String], extra: &[&str]) -> ! {
    let Some(path) = fetch(name) else {
        ctx_guard_common::pyout::warn(&format!("Error: could not download {name}"));
        ctx_guard_common::pyout::exit(1)
    };
    let mut command = Command::new("bash");
    command.arg(&path);
    for arg in extra {
        command.arg(*arg);
    }
    command.args(args);
    let status = command.status();
    let _ = std::fs::remove_file(&path);
    match status {
        Ok(status) => ctx_guard_common::pyout::exit(status.code().unwrap_or(1) as i64),
        Err(error) => {
            ctx_guard_common::pyout::warn(&format!("Error: could not run {name}: {error}"));
            ctx_guard_common::pyout::exit(1)
        }
    }
}

pub fn update(args: &[String]) -> ! {
    run_script("update.sh", args, &[])
}

pub fn uninstall(args: &[String]) -> ! {
    run_script("install.sh", args, &["--uninstall"])
}
