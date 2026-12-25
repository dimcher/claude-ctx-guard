mod browser;
mod compact;
mod control;
mod dashboard;
mod hooks;
mod http;
mod interrupt;
mod paths;
mod python;
mod run;
mod tray;
mod update;

use ctx_guard_common::pyout::{exit, say, warn};

/// Each subcommand, the hook it runs (if any) and its help line, in help order.
const SUBCOMMANDS: [(&str, Option<&str>, &str); 12] = [
    (
        "status",
        Some("ctx-status"),
        "Context size, version, health",
    ),
    (
        "health",
        Some("health-dashboard"),
        "Full health dashboard with timing, anomalies",
    ),
    (
        "calibrate",
        Some("calibrate-thresholds"),
        "Re-run threshold calibration from session history",
    ),
    (
        "base",
        Some("context-base"),
        "What fills context at start and after compacts",
    ),
    ("compact", None, "Trigger manual compaction via iTerm2"),
    (
        "compact-session",
        None,
        "Compact one session in its own iTerm2 tab, if its prompt is empty",
    ),
    (
        "config",
        Some("context-guard-config"),
        "View or set configuration values",
    ),
    (
        "dashboard",
        None,
        "Web dashboard (default port 8765): run it, or start|stop|restart|status",
    ),
    (
        "tray",
        None,
        "Manage CtxGuard tray app (start|stop|status|install|uninstall)",
    ),
    (
        "update",
        None,
        "Update hooks, dashboard and tray in one command",
    ),
    (
        "uninstall",
        None,
        "Remove the hooks (state kept; --purge deletes it)",
    ),
    ("help", None, "Show this help message"),
];

fn help() {
    say("\nctx-guard — Unified CLI for context-guard\n");
    say("Usage: ctx-guard <subcommand> [args...]\n");
    say("Subcommands:");
    let width = SUBCOMMANDS
        .iter()
        .map(|(name, _, _)| name.chars().count())
        .max()
        .unwrap_or(0);
    for (name, _, desc) in SUBCOMMANDS {
        say(&format!("  {name:<width$}  {desc}"));
    }
    say("\nShort aliases: cg status, cg health, cg calibrate, cg base, cg compact, cg config, cg dashboard");
    say("Install: brew install dimcher/tap/context-guard");
    say("");
}

fn unknown(subcommand: &str) -> ! {
    warn(&format!("Unknown subcommand: {subcommand}"));
    warn("Run 'ctx-guard help' for available commands.");
    exit(1)
}

/// What the Python script's `__file__` would be: the path this was started by, made absolute.
fn cli_file(argv0: &str) -> String {
    if paths::has_separator(argv0) {
        return paths::abspath(argv0);
    }
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| argv0.to_string())
}

fn dispatch(subcommand: &str, remaining: &[String], file: &str) -> ! {
    let Some((_, hook, _)) = SUBCOMMANDS.iter().find(|(name, _, _)| *name == subcommand) else {
        unknown(subcommand)
    };
    match (subcommand, hook) {
        ("help", _) => help(),
        ("compact", _) => compact::compact(),
        ("compact-session", _) => {
            compact::compact_session(remaining.first().map_or("", String::as_str), file)
        }
        ("dashboard", _) => dashboard::dashboard(remaining, file),
        ("tray", _) => tray::tray(remaining, file),
        ("update", _) => update::update(remaining),
        ("uninstall", _) => update::uninstall(remaining),
        ("status", Some(hook)) => hooks::run_status(hook, remaining),
        (_, Some(hook)) => hooks::run_hook(hook, remaining),
        (_, None) => {}
    }
    exit(0)
}

fn main() {
    let argv: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let file = cli_file(argv.first().map_or("", String::as_str));
    let subcommand = argv.get(1).map_or("dashboard", String::as_str);
    let remaining = argv.get(2..).unwrap_or(&[]);
    dispatch(subcommand, remaining, &file)
}
