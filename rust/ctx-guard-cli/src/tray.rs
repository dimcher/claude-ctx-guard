use crate::hooks::brew_prefix;
use crate::http;
use crate::paths::{abspath, dirname, expand_home, is_dir, is_file, join};
use crate::run::{
    run_captured, spawn_error_text, start_apart, start_detached, timeout_text, CaptureError,
    Captured, Input,
};
use ctx_guard_common::pyerror::traceback_line;
use ctx_guard_common::pyint::py_strip;
use ctx_guard_common::pyout::{crash, exit, say, warn};
use std::fs::{self, File, FileTimes};
use std::time::Duration;

const APP_PATH: &str = "/Applications/CtxGuard.app";
const PROCESS: &str = "ctx-guard-desktop";
const LABEL: &str = "com.ctxguard.tray";
const PLIST: &str = "com.ctxguard.tray.plist";
const WINDOWS_IMAGES: [&str; 2] = ["CtxGuard.exe", "ctx-guard-desktop.exe"];
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const SHORT: u64 = 5;
const LONG: u64 = 10;

#[cfg(unix)]
fn uid() -> u32 {
    unsafe { libc::getuid() }
}

#[cfg(not(unix))]
fn uid() -> u32 {
    0
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

/// `str(e)` for what `subprocess.run(..., timeout=...)` raised.
fn error_text(error: &CaptureError, argv: &[String], seconds: u64) -> String {
    match error {
        CaptureError::Spawn(error) => spawn_error_text(error, &argv[0]),
        CaptureError::Timeout => timeout_text(argv, seconds),
    }
}

fn capture(argv: &[String], seconds: u64) -> Result<Captured, String> {
    run_captured(argv, Input::Inherit, Duration::from_secs(seconds))
        .map_err(|error| error_text(&error, argv, seconds))
}

fn running_pids() -> Result<Option<String>, String> {
    let done = capture(&argv(&["pgrep", "-x", PROCESS]), SHORT)?;
    let pids = py_strip(&done.stdout).to_string();
    Ok((done.status == 0 && !pids.is_empty()).then_some(pids))
}

fn report_app() {
    match running_pids() {
        Ok(Some(pids)) => say(&format!("✅ CtxGuard tray app is running (PID: {pids})")),
        Ok(None) => say("❌ CtxGuard tray app is not running"),
        Err(error) => {
            warn(&format!("Error checking status: {error}"));
            exit(1)
        }
    }
}

fn report_agent() {
    let target = format!("gui/{}/{LABEL}", uid());
    match capture(&argv(&["launchctl", "print", &target]), SHORT) {
        Ok(done) if done.status == 0 => say("✅ LaunchAgent is registered"),
        Ok(_) => say("⚠️  LaunchAgent is not registered (run 'ctx-guard tray install')"),
        Err(_) => say("⚠️  Could not check LaunchAgent status"),
    }
}

fn image_pid(line: &str) -> Option<&str> {
    let mut fields = line.trim().trim_matches('"').split("\",\"");
    let image = fields.next()?;
    let pid = fields.next()?;
    WINDOWS_IMAGES
        .iter()
        .any(|name| name.eq_ignore_ascii_case(image))
        .then_some(pid)
}

/// The PIDs of the tray app in a `tasklist /NH /FO CSV` listing.
fn tasklist_pids(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter_map(image_pid)
        .map(str::to_string)
        .collect()
}

fn windows_pids() -> Result<Vec<String>, String> {
    let done = capture(&argv(&["tasklist", "/NH", "/FO", "CSV"]), LONG)?;
    Ok(tasklist_pids(&done.stdout))
}

fn windows_tray_path() -> String {
    let base = std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| expand_home("AppData/Local"));
    join(&[&base, "Programs", "CtxGuard", "CtxGuard.exe"])
}

fn windows_report_app() {
    match windows_pids() {
        Ok(pids) if !pids.is_empty() => say(&format!(
            "✅ CtxGuard tray app is running (PID: {})",
            pids.join(", ")
        )),
        Ok(_) => say("❌ CtxGuard tray app is not running"),
        Err(error) => {
            warn(&format!("Error checking status: {error}"));
            exit(1)
        }
    }
}

fn windows_report_login() {
    match capture(&argv(&["reg", "query", RUN_KEY, "/v", "CtxGuard"]), SHORT) {
        Ok(done) if done.status == 0 => say("✅ Start at login is registered"),
        Ok(_) => say("⚠️  Start at login is not registered (run the installer again)"),
        Err(_) => say("⚠️  Could not check the start at login entry"),
    }
}

fn windows_status() {
    windows_report_app();
    windows_report_login();
    report_server();
}

fn windows_start() {
    let exe = windows_tray_path();
    if !is_file(&exe) {
        warn(&format!("Error: {exe} not found."));
        warn("Build it first: cd desktop/src-tauri && cargo build --release");
        exit(1)
    }
    if matches!(windows_pids(), Ok(pids) if !pids.is_empty()) {
        say("✅ CtxGuard tray app is already running");
        return;
    }
    if let Err(error) = start_apart(std::slice::from_ref(&exe)) {
        warn(&format!(
            "Error starting tray app: {}",
            spawn_error_text(&error, &exe)
        ));
        exit(1)
    }
    say("🚀 Starting CtxGuard tray app...");
    say("   The icon may sit in the ^ overflow of the taskbar. Drag it onto the taskbar to keep it in view.");
}

fn windows_stop() {
    let mut stopped = false;
    for image in WINDOWS_IMAGES {
        match capture(&argv(&["taskkill", "/F", "/IM", image]), LONG) {
            Ok(done) => stopped = stopped || done.status == 0,
            Err(error) => {
                warn(&format!("Error stopping tray app: {error}"));
                exit(1)
            }
        }
    }
    if stopped {
        say("🛑 CtxGuard tray app stopped");
    } else {
        say("ℹ️  CtxGuard tray app was not running");
    }
}

fn windows_tray(action: &str) {
    match action {
        "status" => windows_status(),
        "start" => windows_start(),
        "stop" => windows_stop(),
        "install" | "uninstall" => {
            warn(&format!(
                "ctx-guard tray {action} is for macOS. On Windows the installer sets up start at login."
            ));
            exit(1)
        }
        other => {
            warn(&format!("Unknown tray action: {other}"));
            warn("Usage: ctx-guard tray [start|stop|status]");
            exit(1)
        }
    }
}

fn report_server() {
    match http::get(8765, "/api/stats") {
        Some(reply) if reply.status == 200 => say("✅ Dashboard server is running on port 8765"),
        Some(_) => say("⚠️  Dashboard server returned unexpected status"),
        None => say("⚠️  Dashboard server is not responding on port 8765"),
    }
}

fn status() {
    report_app();
    report_agent();
    report_server();
}

fn start() {
    if !is_dir(APP_PATH) {
        warn(&format!("Error: {APP_PATH} not found."));
        warn("Build it first: cd desktop/src-tauri && cargo tauri build --bundles app");
        exit(1)
    }
    let _ = capture(
        &argv(&["pkill", "-f", "target/debug/ctx-guard-desktop"]),
        SHORT,
    );
    if let Ok(Some(_)) = running_pids() {
        say("✅ CtxGuard tray app is already running");
        return;
    }
    let open = argv(&["open", "-a", APP_PATH]);
    if let Err(error) = start_detached(&open) {
        warn(&format!(
            "Error starting tray app: {}",
            spawn_error_text(&error, "open")
        ));
        exit(1)
    }
    say("🚀 Starting CtxGuard tray app...");
    say("   The tray icon stays in the menu bar. To hide it while no session is active: touch ~/.claude/context-guard/tray-hide-when-idle");
}

fn stop() {
    match capture(&argv(&["pkill", "-x", PROCESS]), SHORT) {
        Ok(done) if done.status == 0 => say("🛑 CtxGuard tray app stopped"),
        Ok(_) => say("ℹ️  CtxGuard tray app was not running"),
        Err(error) => {
            warn(&format!("Error stopping tray app: {error}"));
            exit(1)
        }
    }
}

fn plist_source(cli_file: &str) -> Option<String> {
    let mut candidates = vec![
        join(&[&dirname(&abspath(cli_file)), "..", "desktop", PLIST]),
        expand_home(&format!(".claude/scripts/desktop/{PLIST}")),
    ];
    if let Some(prefix) = brew_prefix() {
        candidates.push(join(&[
            &prefix,
            "opt",
            "claude-ctx-guard",
            "libexec",
            "desktop",
            PLIST,
        ]));
    }
    candidates.into_iter().find(|c| is_file(c))
}

fn agent_path() -> String {
    expand_home(&format!("Library/LaunchAgents/{PLIST}"))
}

fn copy_times(source: &str, target: &str) -> std::io::Result<()> {
    let meta = fs::metadata(source)?;
    let times = FileTimes::new()
        .set_accessed(meta.accessed()?)
        .set_modified(meta.modified()?);
    File::options().write(true).open(target)?.set_times(times)
}

/// `shutil.copy2(source, dest)`: content, mode and times; a folder `dest` gets the file inside.
fn copy2(source: &str, dest: &str) {
    let target = if is_dir(dest) {
        join(&[dest, PLIST])
    } else {
        dest.to_string()
    };
    if let Err(error) = File::open(source) {
        crash(&traceback_line(&error, source));
    }
    if let Err(error) = fs::copy(source, &target) {
        crash(&traceback_line(&error, &target));
    }
    let _ = copy_times(source, &target);
}

fn bootstrap_failed(detail: &str, dest: &str) {
    warn(&format!(
        "⚠️  Plist copied but launchctl bootstrap failed: {detail}"
    ));
    warn(&format!(
        "   Try manually: launchctl bootstrap gui/{} {dest}",
        uid()
    ));
}

fn install(cli_file: &str) {
    let Some(source) = plist_source(cli_file) else {
        warn("Error: com.ctxguard.tray.plist not found.");
        exit(1)
    };
    let dest = agent_path();
    copy2(&source, &dest);
    let domain = format!("gui/{}", uid());
    match capture(&argv(&["launchctl", "bootstrap", &domain, &dest]), LONG) {
        Ok(done) if done.status == 0 => {
            say("✅ LaunchAgent installed and registered");
            say("   CtxGuard will auto-start at login.");
        }
        Ok(done) => {
            let stderr = py_strip(&done.stderr);
            let detail = if stderr.is_empty() {
                py_strip(&done.stdout)
            } else {
                stderr
            };
            bootstrap_failed(detail, &dest);
        }
        Err(error) => bootstrap_failed(&error, &dest),
    }
}

fn uninstall() {
    let dest = agent_path();
    let target = format!("gui/{}/{LABEL}", uid());
    let _ = capture(&argv(&["launchctl", "bootout", &target]), LONG);
    if is_file(&dest) {
        if let Err(error) = fs::remove_file(&dest) {
            crash(&traceback_line(&error, &dest));
        }
        say("✅ LaunchAgent uninstalled");
    } else {
        say("ℹ️  LaunchAgent was not installed");
    }
    let _ = capture(&argv(&["pkill", "-x", PROCESS]), SHORT);
}

/// `cmd_tray`: start, stop, status, install or uninstall the macOS tray app,
/// or start, stop or check the Windows one.
pub fn tray(args: &[String], cli_file: &str) {
    let action = args.first().map_or("status", String::as_str);
    if cfg!(windows) {
        windows_tray(action);
        return;
    }
    if !cfg!(target_os = "macos") {
        warn("The CtxGuard tray app runs on macOS and Windows only.");
        exit(1)
    }
    match action {
        "status" => status(),
        "start" => start(),
        "stop" => stop(),
        "install" => install(cli_file),
        "uninstall" => uninstall(),
        other => {
            warn(&format!("Unknown tray action: {other}"));
            warn("Usage: ctx-guard tray [start|stop|status|install|uninstall]");
            exit(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tasklist_pids;

    #[test]
    fn only_the_tray_app_is_picked_from_a_tasklist_listing() {
        let listing = "\"explorer.exe\",\"1000\",\"Console\",\"1\",\"90,000 K\"\n\
\"CtxGuard.exe\",\"4242\",\"Console\",\"1\",\"30,000 K\"\n\
\"ctx-guard-desktop.EXE\",\"77\",\"Console\",\"1\",\"30,000 K\"\n";
        assert_eq!(tasklist_pids(listing), ["4242", "77"]);
        assert!(tasklist_pids("INFO: No tasks are running.").is_empty());
    }
}
