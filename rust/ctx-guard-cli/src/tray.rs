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
const LABEL: &str = "com.ctxguard.tray";
const PLIST: &str = "com.ctxguard.tray.plist";
const WINDOWS_PROCESS: &str = "CtxGuard";
const TRAY_MANIFEST: &str = ".claude/context-guard/installed-tray.sha256";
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
    let done = capture(&argv(&["pgrep", "-f", &our_tray_pattern()]), SHORT)?;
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

fn default_windows_tray_path() -> String {
    let base = std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| expand_home("AppData/Local"));
    join(&[&base, "Programs", "CtxGuard", "CtxGuard.exe"])
}

/// The path after the checksum on the first line of the manifest, when it names a program.
fn recorded_path(manifest: &str) -> Option<String> {
    let line = manifest.lines().next()?;
    let (_, path) = line.split_once("  ")?;
    path.to_lowercase()
        .ends_with(".exe")
        .then(|| path.replace('/', "\\"))
}

fn windows_tray_path() -> String {
    fs::read_to_string(expand_home(TRAY_MANIFEST))
        .ok()
        .and_then(|manifest| recorded_path(&manifest))
        .unwrap_or_else(default_windows_tray_path)
}

/// PowerShell that prints the pids of the tray app whose full long path is `target`.
fn pids_script(target: &str) -> String {
    let quoted = target.replace('\'', "''");
    [
        "Add-Type -Namespace W -Name L -MemberDefinition '[DllImport(\"kernel32.dll\", CharSet=CharSet.Unicode)] public static extern uint GetLongPathName(string s, System.Text.StringBuilder b, uint n);'".to_string(),
        "function Long($p) { $b = New-Object System.Text.StringBuilder 1024; if ([W.L]::GetLongPathName($p, $b, 1024) -gt 0) { $b.ToString() } else { $p } }".to_string(),
        format!("$t = Long '{quoted}'"),
        format!("Get-Process -Name {WINDOWS_PROCESS} -ErrorAction SilentlyContinue | Where-Object {{ $_.Path -and ((Long $_.Path) -eq $t) }} | ForEach-Object {{ $_.Id }}"),
        String::new(),
    ]
    .join("\n")
}

/// The pids in the output of `pids_script`: one number per line.
fn parse_pids(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_string)
        .collect()
}

fn windows_pids() -> Result<Vec<String>, String> {
    let words = argv(&[
        "powershell",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "-",
    ]);
    let script = Input::Script(pids_script(&windows_tray_path()));
    let done = run_captured(&words, script, Duration::from_secs(30))
        .map_err(|error| error_text(&error, &words, 30))?;
    Ok(parse_pids(&done.stdout))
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
        Ok(_) => say("⚠️  Start at login is not registered (run 'ctx-guard tray install')"),
        Err(_) => say("⚠️  Could not check the start at login entry"),
    }
}

/// The CtxGuard value of the HKCU Run key in `reg query` output, or None.
fn parse_run_value(output: &str) -> Option<String> {
    for line in output.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 3 && parts[0] == "CtxGuard" && parts[1].starts_with("REG_") {
            return Some(parts[2..].join(" "));
        }
    }
    None
}

fn run_value() -> Option<String> {
    let done = capture(&argv(&["reg", "query", RUN_KEY, "/v", "CtxGuard"]), SHORT).ok()?;
    (done.status == 0)
        .then(|| parse_run_value(&done.stdout))
        .flatten()
}

/// True when the Run value points at this exe, quoted like the installer writes it.
fn run_value_is_ours(exe: &str) -> bool {
    run_value()
        .map(|value| value.eq_ignore_ascii_case(&format!("\"{exe}\"")))
        .unwrap_or(false)
}

fn windows_install() {
    let exe = windows_tray_path();
    if !is_file(&exe) {
        warn(&format!("Error: {exe} not found."));
        warn("Build it first: cd desktop/src-tauri && cargo build --release");
        exit(1)
    }
    let data = format!("\"{exe}\"");
    match capture(
        &argv(&[
            "reg", "add", RUN_KEY, "/v", "CtxGuard", "/t", "REG_SZ", "/d", &data, "/f",
        ]),
        SHORT,
    ) {
        Ok(done) if done.status == 0 => say("✅ Start at login is registered"),
        Ok(_) => {
            warn("Error: could not register start at login.");
            exit(1)
        }
        Err(error) => {
            warn(&format!("Error registering start at login: {error}"));
            exit(1)
        }
    }
    windows_start();
}

fn windows_uninstall() {
    if run_value_is_ours(&windows_tray_path()) {
        let _ = capture(
            &argv(&["reg", "delete", RUN_KEY, "/v", "CtxGuard", "/f"]),
            SHORT,
        );
    }
    windows_stop();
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

fn kill_tree(pid: &str) -> Result<bool, String> {
    let done = capture(&argv(&["taskkill", "/PID", pid, "/T", "/F"]), LONG)?;
    Ok(done.status == 0)
}

fn kill_all(pids: &[String]) -> Result<bool, String> {
    let mut stopped = false;
    for pid in pids {
        stopped = kill_tree(pid)? || stopped;
    }
    Ok(stopped)
}

fn windows_stop() {
    match windows_pids().and_then(|pids| kill_all(&pids)) {
        Ok(true) => say("🛑 CtxGuard tray app stopped"),
        Ok(false) => say("ℹ️  CtxGuard tray app was not running"),
        Err(error) => {
            warn(&format!("Error stopping tray app: {error}"));
            exit(1)
        }
    }
}

fn windows_tray(action: &str) {
    match action {
        "status" => windows_status(),
        "start" => windows_start(),
        "stop" => windows_stop(),
        "install" => windows_install(),
        "uninstall" => windows_uninstall(),
        other => {
            warn(&format!("Unknown tray action: {other}"));
            warn("Usage: ctx-guard tray [start|stop|status|install|uninstall]");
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

const BINARY_IN_APP: &str = "Contents/MacOS/ctx-guard-desktop";
const ERE_SPECIALS: &str = "\\.^$*+?()[]{}|";

fn escape_ere(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            ERE_SPECIALS
                .contains(c)
                .then_some('\\')
                .into_iter()
                .chain([c])
        })
        .collect()
}

/// The app path after the checksum on the first manifest line.
fn recorded_app(manifest: &str) -> Option<String> {
    let (_, path) = manifest.lines().next()?.split_once("  ")?;
    (!path.is_empty()).then(|| path.to_string())
}

/// The tray apps this HOME can run: the recorded one, `~/Applications`, then `/Applications`.
fn our_tray_apps() -> Vec<String> {
    let recorded = fs::read_to_string(expand_home(TRAY_MANIFEST))
        .ok()
        .and_then(|text| recorded_app(&text));
    let mut apps: Vec<String> = Vec::new();
    for app in recorded.into_iter().chain([
        expand_home("Applications/CtxGuard.app"),
        APP_PATH.to_string(),
    ]) {
        if !apps.contains(&app) {
            apps.push(app);
        }
    }
    apps
}

/// The `pkill`/`pgrep -f` pattern for the executable of any of our tray apps.
fn our_tray_pattern() -> String {
    let apps: Vec<String> = our_tray_apps().iter().map(|app| escape_ere(app)).collect();
    format!("^({})/{}", apps.join("|"), escape_ere(BINARY_IN_APP))
}

/// `pkill -f` on our tray apps by their full executable path; true when one was running.
fn stop_our_tray() -> Result<bool, String> {
    let done = capture(&argv(&["pkill", "-f", &our_tray_pattern()]), SHORT)?;
    Ok(done.status == 0)
}

fn stop() {
    match stop_our_tray() {
        Ok(true) => say("🛑 CtxGuard tray app stopped"),
        Ok(false) => say("ℹ️  CtxGuard tray app was not running"),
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
    let _ = stop_our_tray();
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
    use super::{
        escape_ere, parse_pids, parse_run_value, pids_script, recorded_app, recorded_path,
    };

    #[test]
    fn only_numbers_are_taken_as_pids() {
        assert_eq!(parse_pids("4242\r\n77\n\nWARNING: x\n"), ["4242", "77"]);
        assert!(parse_pids("").is_empty());
    }

    #[test]
    fn the_recorded_app_is_the_path_after_the_checksum() {
        assert_eq!(
            recorded_app("abc  /Applications/CtxGuard.app\n"),
            Some("/Applications/CtxGuard.app".to_string())
        );
        assert_eq!(recorded_app("abc"), None);
        assert_eq!(recorded_app(""), None);
    }

    #[test]
    fn regex_characters_in_a_path_are_escaped() {
        assert_eq!(escape_ere("/a.b/(c)"), "/a\\.b/\\(c\\)");
    }

    #[test]
    fn the_recorded_path_must_be_a_program() {
        assert_eq!(
            recorded_path("abc  C:/Users/u/CtxGuard.exe\n").as_deref(),
            Some("C:\\Users\\u\\CtxGuard.exe")
        );
        assert_eq!(recorded_path("abc  /Applications/CtxGuard.app\n"), None);
    }

    #[test]
    fn the_run_value_is_the_data_after_the_type() {
        let output = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n    CtxGuard    REG_SZ    \"C:\\Users\\John Doe\\CtxGuard.exe\"\r\n";
        assert_eq!(
            parse_run_value(output).as_deref(),
            Some("\"C:\\Users\\John Doe\\CtxGuard.exe\"")
        );
        assert_eq!(parse_run_value(""), None);
        assert_eq!(parse_run_value("    Other    REG_SZ    x\n"), None);
    }

    #[test]
    fn the_script_resolves_long_paths_and_escapes_quotes() {
        let script = pids_script("C:\\Users\\o'brien\\CtxGuard.exe");
        assert!(script.contains("GetLongPathName"));
        assert!(script.contains("$t = Long 'C:\\Users\\o''brien\\CtxGuard.exe'"));
        assert!(script.contains("Get-Process -Name CtxGuard"));
    }
}
