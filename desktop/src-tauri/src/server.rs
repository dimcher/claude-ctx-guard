use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::AppHandle;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{watch, Mutex};
use tokio::time::{interval, sleep, Duration, MissedTickBehavior};

/// Global handle to the managed dashboard server process.
static SERVER_PROCESS: once_cell::sync::Lazy<Arc<Mutex<Option<Child>>>> =
    once_cell::sync::Lazy::new(|| Arc::new(Mutex::new(None)));

/// Set once the compiled server failed to start or stopped answering and a recorded
/// Python exists: from then on the tray runs `server.py` with it, until it cannot be started.
static COMPILED_FAILED: AtomicBool = AtomicBool::new(false);

/// Interval for periodic health checks while the tray is awake (seconds).
/// 15s with 3 failures restarts a dead server within ~45s, not ~90s.
const POLL_INTERVAL_SECS: u64 = 15;
/// Number of consecutive failed health checks before restarting the server.
/// Two at 15s restarts a dead server within ~30s.
const MAX_CONSECUTIVE_FAILURES: u32 = 2;
/// Number of dashboard stderr lines kept to explain a failed start.
const STDERR_TAIL_LINES: usize = 10;
/// Interpreter names tried newest first, before the system `python3`.
#[cfg(not(target_os = "windows"))]
const PYTHON_NAMES: [&str; 6] = [
    "python3.14",
    "python3.13",
    "python3.12",
    "python3.11",
    "python3.10",
    "python3",
];
#[cfg(not(target_os = "windows"))]
const SYSTEM_PYTHON: &str = "/usr/bin/python3";

/// `CTX_GUARD_MACOS_PYTHON_STUB` moves the shim's path, as in the installer.
#[cfg(not(target_os = "windows"))]
fn system_python() -> String {
    std::env::var("CTX_GUARD_MACOS_PYTHON_STUB")
        .ok()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| SYSTEM_PYTHON.to_string())
}

type StderrTail = Arc<std::sync::Mutex<Vec<String>>>;

fn bundle_script_candidates() -> Vec<String> {
    let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        return Vec::new();
    };
    [
        exe_dir
            .join("Resources")
            .join("dashboard")
            .join("server.py"),
        exe_dir.join("dashboard").join("server.py"),
    ]
    .map(|path| path.to_string_lossy().to_string())
    .to_vec()
}

#[cfg(target_os = "windows")]
fn home_script_candidates(home: &Path) -> Vec<String> {
    vec![
        format!(
            r"{}\GitHub\claude-ctx-guard\dashboard\server.py",
            home.display()
        ),
        format!(r"{}\.claude\scripts\dashboard\server.py", home.display()),
    ]
}

#[cfg(not(target_os = "windows"))]
fn home_script_candidates(home: &Path) -> Vec<String> {
    vec![
        format!(
            "{}/GitHub/claude-ctx-guard/dashboard/server.py",
            home.display()
        ),
        "/opt/homebrew/opt/claude-ctx-guard/libexec/dashboard/server.py".to_string(),
        "/usr/local/opt/claude-ctx-guard/libexec/dashboard/server.py".to_string(),
        format!("{}/.claude/scripts/dashboard/server.py", home.display()),
    ]
}

/// Every place the app launches `dashboard/server.py` from, in the order it looks.
/// A running server whose script is anywhere else is not ours to stop.
pub fn server_script_candidates() -> Vec<String> {
    let home = crate::proc::home_dir().map(|home| home_script_candidates(&home));
    let mut all = bundle_script_candidates();
    all.extend(home.unwrap_or_default());
    all
}

/// `server.py` inside the same dashboard folder the compiled server would use.
fn find_server_script() -> Option<String> {
    let script = find_dashboard_dir()?.join("server.py");
    script
        .is_file()
        .then(|| script.to_string_lossy().to_string())
}

/// The first dashboard folder, in the order of `scripts`, that holds `index.html`.
fn first_dashboard_dir(scripts: &[String]) -> Option<PathBuf> {
    scripts
        .iter()
        .filter_map(|script| Path::new(script).parent())
        .find(|dir| dir.join("index.html").is_file())
        .map(Path::to_path_buf)
}

fn find_dashboard_dir() -> Option<PathBuf> {
    first_dashboard_dir(&server_script_candidates())
}

/// The `server.py` path the program is started with: the compiled server only needs the
/// dashboard folder, so it does not need `server.py` to exist.
fn server_entry(program: &str) -> Result<String, String> {
    if is_compiled(program) {
        return find_dashboard_dir()
            .map(|dir| dir.join("server.py").to_string_lossy().to_string())
            .ok_or_else(|| MISSING_DASHBOARD.to_string());
    }
    find_server_script().ok_or_else(|| MISSING_SCRIPT.to_string())
}

const MISSING_DASHBOARD: &str = "Could not locate the dashboard folder (index.html). Searched app bundle, Homebrew, and ~/.claude/scripts/";
const MISSING_SCRIPT: &str =
    "Could not locate dashboard/server.py. Searched app bundle, Homebrew, and ~/.claude/scripts/";

/// Find a usable Python 3 interpreter across platforms.
#[cfg(target_os = "windows")]
pub fn find_python() -> String {
    real_python().unwrap_or_else(|| "python".to_string())
}

/// A Python that exists as a file: the recorded one, a known install folder, or one on PATH.
#[cfg(target_os = "windows")]
pub fn real_python() -> Option<String> {
    recorded_python()
        .or_else(|| first_file(known_windows_python()))
        .or_else(|| on_path(["py.exe", "python.exe", "python3.exe"]))
}

/// A Python that exists as a file: the one the installer recorded.
#[cfg(not(target_os = "windows"))]
pub fn real_python() -> Option<String> {
    recorded_python()
}

#[cfg(any(target_os = "windows", test))]
fn first_file(candidates: impl IntoIterator<Item = String>) -> Option<String> {
    candidates.into_iter().find(|p| Path::new(p).is_file())
}

#[cfg(target_os = "windows")]
fn known_windows_python() -> impl Iterator<Item = String> {
    let local_app_data = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let program_files =
        std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
    let user = ["313", "312", "311", "310"]
        .map(|v| format!(r"{}\Programs\Python\Python{}\python.exe", local_app_data, v));
    let system =
        ["313", "312", "311"].map(|v| format!(r"{}\Python{}\python.exe", program_files, v));
    user.into_iter().chain(system)
}

#[cfg(target_os = "windows")]
fn on_path<const N: usize>(names: [&str; N]) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    names.iter().find_map(|name| {
        dirs.iter()
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
            .map(|found| found.to_string_lossy().to_string())
    })
}

#[cfg(not(target_os = "windows"))]
fn find_python() -> String {
    pick_python(recorded_python(), &python_search_dirs())
}

/// The interpreter the installer recorded in `~/.claude/context-guard/python`.
/// An empty file, or a path that is not a file, means there is none.
pub fn recorded_python() -> Option<String> {
    recorded_python_in(&crate::proc::home_dir()?)
}

fn recorded_python_in(home: &Path) -> Option<String> {
    let file = home.join(".claude").join("context-guard").join("python");
    let recorded = std::fs::read_to_string(file).ok()?;
    let recorded = recorded.trim();
    Path::new(recorded).is_file().then(|| recorded.to_string())
}

/// Homebrew locations first, then PATH. The system `/usr/bin` is left for last
/// resort because it is often too old for the dashboard.
#[cfg(not(target_os = "windows"))]
fn python_search_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.retain(|dir| dir != Path::new("/usr/bin"));
    dirs
}

/// Recorded interpreter, else the newest python3 found in `dirs`, else the system one.
#[cfg(not(target_os = "windows"))]
fn pick_python(recorded: Option<String>, dirs: &[PathBuf]) -> String {
    if let Some(recorded) = recorded {
        return recorded;
    }
    for name in PYTHON_NAMES {
        if let Some(found) = dirs.iter().map(|dir| dir.join(name)).find(|p| p.is_file()) {
            return found.to_string_lossy().to_string();
        }
    }
    let system = system_python();
    if !Path::new(&system).is_file() {
        return "python3".to_string();
    }
    if is_system_python_stub() {
        return NO_PYTHON.to_string();
    }
    system
}

/// Named in the error when the only Python is the macOS shim, so nothing opens its install dialog.
#[cfg(not(target_os = "windows"))]
const NO_PYTHON: &str = "python3-not-installed";

/// The macOS `/usr/bin/python3` shim opens an install dialog until the developer tools exist.
#[cfg(not(target_os = "windows"))]
fn is_system_python_stub() -> bool {
    cfg!(target_os = "macos") && developer_tools_missing()
}

/// Same rule as the installer: no `xcode-select` means no shim, and a path it names must exist.
#[cfg(not(target_os = "windows"))]
fn developer_tools_missing() -> bool {
    match std::process::Command::new("xcode-select")
        .arg("-p")
        .output()
    {
        Err(_) => false,
        Ok(out) if out.status.success() => {
            !Path::new(String::from_utf8_lossy(&out.stdout).trim()).is_dir()
        }
        Ok(_) => true,
    }
}

/// File in `~/.claude/context-guard` that tells the tray not to start the dashboard server.
const STOP_MARKER: &str = "dashboard-stopped";

fn marker_in(home: &std::path::Path) -> std::path::PathBuf {
    home.join(".claude").join("context-guard").join(STOP_MARKER)
}

fn stop_marker_path() -> Option<std::path::PathBuf> {
    crate::proc::home_dir().map(|home| marker_in(&home))
}

/// Whether the user stopped the dashboard on purpose, from the menu or `ctx-guard dashboard stop`.
pub fn stopped_on_purpose() -> bool {
    stop_marker_path().is_some_and(|path| path.exists())
}

pub fn write_marker(path: &std::path::Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::File::create(path).map(|_| ())
}

pub fn remove_marker(path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn set_stopped_on_purpose(stopped: bool) {
    let Some(path) = stop_marker_path() else {
        return;
    };
    let result = if stopped {
        write_marker(&path)
    } else {
        remove_marker(&path)
    };
    if let Err(error) = result {
        log::warn!("Could not update {}: {}", path.display(), error);
    }
}

/// Port the dashboard server listens on.
const DASHBOARD_PORT: u16 = 8765;

/// File name of the compiled dashboard server in `~/.claude/scripts/bin`.
#[cfg(not(windows))]
const COMPILED_SERVER: &str = "ctx-guard-dashboard";

/// File name of the compiled dashboard server in `~/.claude/scripts/bin`.
#[cfg(windows)]
const COMPILED_SERVER: &str = "ctx-guard-dashboard.exe";

/// The compiled server when it is installed and executable and `CTX_GUARD_COMPILED`
/// is not `off`, else the Python interpreter that runs `server.py`.
fn server_program() -> String {
    if COMPILED_FAILED.load(Ordering::Relaxed) {
        return find_python();
    }
    let compiled = crate::proc::home_dir().map(|home| {
        home.join(".claude")
            .join("scripts")
            .join("bin")
            .join(COMPILED_SERVER)
    });
    pick_server_program(
        compiled,
        std::env::var("CTX_GUARD_COMPILED").ok(),
        find_python,
    )
}

fn pick_server_program(
    compiled: Option<std::path::PathBuf>,
    switch: Option<String>,
    python: impl FnOnce() -> String,
) -> String {
    match compiled {
        Some(path) if switch.as_deref() != Some("off") && is_executable(&path) => {
            path.to_string_lossy().to_string()
        }
        _ => python(),
    }
}

#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &std::path::Path) -> bool {
    path.is_file()
}

/// Arguments for `program`: the compiled server is told where the dashboard files are,
/// the Python one finds them next to `server.py`.
fn is_compiled(program: &str) -> bool {
    std::path::Path::new(program).file_name() == Some(COMPILED_SERVER.as_ref())
}

fn server_args(program: &str, script: &str) -> Vec<String> {
    let script_path = std::path::Path::new(script);
    match script_path.parent() {
        Some(dir) if is_compiled(program) => vec![
            "--dir".to_string(),
            dir.to_string_lossy().to_string(),
            "--port".to_string(),
            "8765".to_string(),
        ],
        _ => vec![script.to_string(), "--port".to_string(), "8765".to_string()],
    }
}

fn spawn_server(program: &str, script: &str) -> std::io::Result<(Child, StderrTail)> {
    let mut command = Command::new(program);
    crate::proc::hide_console_async(command.args(server_args(program, script)));
    let mut child = command
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let tail = forward_stderr(&mut child);
    Ok((child, tail))
}

fn forward_stderr(child: &mut Child) -> StderrTail {
    let tail: StderrTail = Arc::default();
    if let Some(stderr) = child.stderr.take() {
        let sink = Arc::clone(&tail);
        tauri::async_runtime::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                log::warn!("[dashboard-server] {}", line);
                push_tail_line(&sink, line);
            }
        });
    }
    tail
}

fn push_tail_line(tail: &StderrTail, line: String) {
    if let Ok(mut lines) = tail.lock() {
        if lines.len() >= STDERR_TAIL_LINES {
            lines.remove(0);
        }
        lines.push(line);
    }
}

fn tail_text(tail: &StderrTail) -> String {
    tail.lock()
        .map(|lines| lines.join("\n"))
        .unwrap_or_default()
}

fn start_failure_message(python: &str, script: &str, reason: &str, tail: &StderrTail) -> String {
    format!(
        "Dashboard server {} (program: {}, script: {}). {}",
        reason,
        python,
        script,
        tail_text(tail)
    )
}

async fn server_exit_status() -> Option<std::process::ExitStatus> {
    let mut lock = SERVER_PROCESS.lock().await;
    lock.as_mut()?.try_wait().ok().flatten()
}

/// Start the dashboard server as a managed child process.
/// If a healthy dashboard is already running on port 8765, skip spawning
/// a child and reuse the existing server instead.
pub async fn start_dashboard_server(
    _app: &AppHandle,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if stopped_on_purpose() {
        log::info!("Dashboard was stopped on purpose, not starting it");
        return Ok(());
    }
    launch_server().await
}

/// Held by every path that starts, restarts or puts the server to sleep, so two of them
/// never run at once and a spawned child is never overwritten or left behind.
static START_LOCK: Mutex<()> = Mutex::const_new(());

async fn launch_server() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let _starting = START_LOCK.lock().await;
    if let Ok(true) = check_server_health().await {
        log::info!("Dashboard server already running on port 8765, reusing existing instance");
        return Ok(());
    }

    let program = server_program();
    let entry = server_entry(&program)?;
    match start_with(&program, &entry).await {
        Err(error) if is_compiled(&program) => fall_back_to_python(error).await.map_err(Into::into),
        result => result.map_err(Into::into),
    }
}

/// The recorded Python and `server.py` to fall back to after the compiled server failed with
/// `error`. Without a recorded Python the compiled server's own error is what is reported.
fn python_fallback(
    error: String,
    recorded: Option<String>,
    script: Option<String>,
) -> Result<(String, String), String> {
    let python = recorded.ok_or_else(|| error.clone())?;
    let script = script.ok_or_else(|| format!("{error}\n{MISSING_SCRIPT}"))?;
    Ok((python, script))
}

async fn fall_back_to_python(error: String) -> Result<(), String> {
    let (python, script) = python_fallback(error, real_python(), find_server_script())?;
    log::warn!("Compiled dashboard server failed; trying server.py with Python");
    stop_dashboard_server().await;
    COMPILED_FAILED.store(true, Ordering::Relaxed);
    start_with(&python, &script).await
}

/// The user stops the server: the marker keeps the health monitor from bringing it back.
pub async fn stop_dashboard_on_purpose() -> Result<(), String> {
    set_stopped_on_purpose(true);
    stop_every_dashboard().await
}

/// Stop the server the tray spawned, then any other server of ours on the port (started by the CLI or the installer).
async fn stop_every_dashboard() -> Result<(), String> {
    stop_dashboard_server().await;
    crate::owned::stop_owned_listener(DASHBOARD_PORT)
        .await
        .map(|_| ())
}

/// The user starts the server: the marker goes away, then the server starts.
pub async fn start_dashboard_on_purpose() -> Result<(), String> {
    set_stopped_on_purpose(false);
    launch_server().await.map_err(|error| error.to_string())
}

/// The user restarts the server: the marker holds the health monitor off while it stops and starts again.
/// Fails with the reason when the port is held by another program or the old server will not stop.
pub async fn restart_dashboard_on_purpose() -> Result<(), String> {
    set_stopped_on_purpose(true);
    stop_every_dashboard().await?;
    start_dashboard_on_purpose().await
}

/// Spawn `program` for `script` and wait for up to ten attempts for it to answer.
/// Ten, not five: a cold Python start on Windows (first run, Defender scan) can take
/// longer than five seconds, and giving up early left the popover on "Server down".
/// Each attempt sleeps 1s then health-checks (up to 3s), so the worst case is ~40s.
async fn start_with(program: &str, script: &str) -> Result<(), String> {
    log::info!("Starting dashboard server: {} {}", program, script);

    let (child, tail) = spawn_server(program, script).map_err(|error| {
        start_failure_message(
            program,
            script,
            &format!("could not start ({})", error),
            &Arc::default(),
        )
    })?;
    let pid = child.id();
    *SERVER_PROCESS.lock().await = Some(child);

    log::info!("Dashboard server started (PID {:?})", pid);

    for attempt in 1..=10 {
        sleep(Duration::from_millis(500)).await;
        if let Some(status) = server_exit_status().await {
            let reason = format!("exited immediately ({})", status);
            return Err(start_failure_message(program, script, &reason, &tail));
        }
        if let Ok(true) = check_server_health().await {
            log::info!("Dashboard server is healthy (attempt {})", attempt);
            return Ok(());
        }
        log::debug!("Health check attempt {}/10 failed, retrying…", attempt);
    }

    Err(start_failure_message(
        program,
        script,
        "did not become healthy after 10 checks",
        &tail,
    ))
}

/// Check whether the dashboard server is responding on port 8765.
pub async fn check_server_health() -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()?;

    let resp = client.get("http://localhost:8765/api/stats").send().await?;
    Ok(resp.status().is_success())
}

/// The panel's error text when the server is down because the user stopped it.
const STOPPED_ON_PURPOSE_REASON: &str = "stopped-on-purpose";

/// Today's stats and timeline for the menu bar panel, fetched here so the
/// panel's page never needs the dashboard to allow its `tauri://` origin.
pub async fn panel_data() -> Result<serde_json::Value, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| e.to_string())?;
    let stats = fetch_json(&client, "http://localhost:8765/api/stats?days=1")
        .await
        .map_err(|error| {
            if stopped_on_purpose() {
                STOPPED_ON_PURPOSE_REASON.to_string()
            } else {
                error
            }
        })?;
    let timeline = fetch_json(&client, "http://localhost:8765/api/timeline?days=1").await?;
    Ok(serde_json::json!({ "stats": stats, "timeline": timeline }))
}

async fn fetch_json(client: &reqwest::Client, url: &str) -> Result<serde_json::Value, String> {
    client
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())
        .and_then(|body| serde_json::from_str(&body).map_err(|e| e.to_string()))
}

/// On while the tray is awake; the health monitor waits while it is off.
static HEALTH_CHECKS: once_cell::sync::Lazy<watch::Sender<bool>> =
    once_cell::sync::Lazy::new(|| watch::channel(false).0);

/// Turn the health checks on when the tray wakes and off when it sleeps.
pub fn set_health_checks(on: bool) {
    HEALTH_CHECKS.send_replace(on);
}

fn health_checks_on() -> bool {
    *HEALTH_CHECKS.borrow()
}

async fn wait_for_health_checks() {
    let mut on = HEALTH_CHECKS.subscribe();
    let _ = on.wait_for(|on| *on).await;
}

/// Start a background loop that checks server health while the tray is awake and restarts
/// the child process if it becomes unresponsive.
pub fn start_health_monitor() {
    tauri::async_runtime::spawn(async move {
        let mut ticker = interval(Duration::from_secs(POLL_INTERVAL_SECS));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut consecutive_failures: u32 = 0;
        loop {
            wait_for_health_checks().await;
            ticker.tick().await;
            consecutive_failures = health_round(consecutive_failures).await;
        }
    });
}

async fn health_round(mut consecutive_failures: u32) -> u32 {
    if stopped_on_purpose() || !health_checks_on() {
        return 0;
    }
    if let Ok(true) = check_server_health().await {
        return 0;
    }
    consecutive_failures += 1;
    log::warn!(
        "Health check failed ({}/{})",
        consecutive_failures,
        MAX_CONSECUTIVE_FAILURES
    );
    if consecutive_failures >= MAX_CONSECUTIVE_FAILURES && health_checks_on() {
        log::error!(
            "Server unresponsive after {} checks, restarting",
            MAX_CONSECUTIVE_FAILURES
        );
        restart_server(&mut consecutive_failures).await;
    }
    consecutive_failures
}

/// The tray goes to sleep: `enter_sleep` runs under the start lock, then only the server the
/// tray spawned itself stops. A server started outside the tray (`ctx-guard dashboard start`,
/// the installer) keeps running, and the stop marker is not written. A start that comes later
/// (a click while asleep) waits for this to finish, so sleep never stops it.
pub async fn stop_for_sleep(enter_sleep: impl FnOnce()) {
    let _starting = START_LOCK.lock().await;
    enter_sleep();
    stop_dashboard_server().await;
}

async fn restart_server(consecutive_failures: &mut u32) {
    let _starting = START_LOCK.lock().await;
    if !may_restart(health_checks_on(), stopped_on_purpose()) {
        *consecutive_failures = 0;
        return;
    }
    stop_dashboard_server().await;
    give_up_on_compiled_server();
    let mut program = server_program();
    log::info!("Restarting dashboard server: {}", program);
    let mut spawned = spawn_entry(&program);
    if spawned.is_err() && COMPILED_FAILED.swap(false, Ordering::Relaxed) {
        log::warn!(
            "Could not start {}; going back to the compiled server",
            program
        );
        program = server_program();
        spawned = spawn_entry(&program);
    }
    match spawned {
        Ok((child, _tail)) => {
            *SERVER_PROCESS.lock().await = Some(child);
            *consecutive_failures = 0;
            // A spawned child that never answers is not a restart: give it a
            // few seconds to come up, then say so instead of claiming success.
            let mut healthy = false;
            for _ in 0..10 {
                if check_server_health().await.unwrap_or(false) {
                    healthy = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            if healthy {
                log::info!("Dashboard server restarted successfully");
            } else {
                log::error!("Dashboard server did not answer after restart: {}", program);
            }
        }
        Err(e) => log::error!("Failed to restart dashboard server {}: {}", program, e),
    }
}

fn spawn_entry(program: &str) -> Result<(Child, StderrTail), String> {
    let entry = server_entry(program)?;
    spawn_server(program, &entry).map_err(|error| error.to_string())
}

/// Checked under the start lock, right before the health monitor spawns a new server.
fn may_restart(health_checks_on: bool, stopped_on_purpose: bool) -> bool {
    health_checks_on && !stopped_on_purpose
}

/// Python takes over from a compiled server that stopped answering only when one is recorded.
fn compiled_gives_way(is_compiled: bool, recorded: Option<&str>) -> bool {
    is_compiled && recorded.is_some()
}

fn give_up_on_compiled_server() {
    if compiled_gives_way(is_compiled(&server_program()), real_python().as_deref()) {
        log::warn!("Compiled dashboard server stopped answering; switching to server.py");
        COMPILED_FAILED.store(true, Ordering::Relaxed);
    }
}

/// Stop the managed server process gracefully (SIGTERM, then SIGKILL after 3s).
pub async fn stop_dashboard_server() {
    let mut lock = SERVER_PROCESS.lock().await;
    if let Some(mut child) = lock.take() {
        log::info!("Stopping dashboard server gracefully");

        #[cfg(unix)]
        {
            // Try SIGTERM first
            if let Some(pid) = child.id() {
                unsafe {
                    libc::kill(pid as i32, libc::SIGTERM);
                }
            }
            // Wait up to 3 seconds for graceful shutdown
            let timeout = tokio::time::timeout(Duration::from_secs(3), child.wait());
            match timeout.await {
                Ok(_) => log::info!("Dashboard server stopped gracefully"),
                Err(_) => {
                    log::warn!("Graceful shutdown timed out, sending SIGKILL");
                    let _ = child.kill().await;
                }
            }
        }

        #[cfg(windows)]
        {
            kill_process_tree(&mut child).await;
            log::info!("Dashboard server stopped (Windows)");
        }

        #[cfg(not(any(unix, windows)))]
        {
            let _ = child.kill().await;
        }
    }
}

/// A `py.exe` launcher starts the real server as its child, so the whole tree is ended.
#[cfg(windows)]
async fn kill_process_tree(child: &mut Child) {
    if let Some(pid) = child.id() {
        let _ = tokio::task::spawn_blocking(move || crate::owned::kill_tree(pid as i32)).await;
    }
    let _ = child.kill().await;
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn the_compiled_server_is_an_exe_and_is_told_where_the_dashboard_is() {
        let program = r"C:\u\.claude\scripts\bin\ctx-guard-dashboard.exe";
        assert!(is_compiled(program));
        assert!(!is_compiled(r"C:\Python313\python.exe"));
        let args = server_args(program, r"C:\u\.claude\scripts\dashboard\server.py");
        assert_eq!(args[0], "--dir");
        assert!(args[1].ends_with("dashboard"));
    }

    #[test]
    fn any_existing_file_counts_as_an_executable_server() {
        let file = std::env::temp_dir().join(format!("ctxguard-exe-{}.exe", std::process::id()));
        std::fs::write(&file, "").unwrap();
        assert!(is_executable(&file));
        std::fs::remove_file(&file).unwrap();
        assert!(!is_executable(&file));
    }
}

#[cfg(all(test, not(target_os = "windows")))]
mod tests {
    use super::*;

    fn dir_with(names: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ctxguard-py-{}-{}",
            std::process::id(),
            names.join("-")
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for name in names {
            std::fs::write(dir.join(name), "").unwrap();
        }
        dir
    }

    #[test]
    fn recorded_python_wins() {
        let dir = dir_with(&["python3.13"]);
        let picked = pick_python(Some("/recorded/python".to_string()), &[dir]);
        assert_eq!(picked, "/recorded/python");
    }

    fn scratch_home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("ctx-guard-{}-{}", name, std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    #[test]
    fn the_health_monitor_restarts_only_while_awake_and_not_stopped() {
        assert!(may_restart(true, false));
        assert!(!may_restart(false, false));
        assert!(!may_restart(true, true));
    }

    #[test]
    fn the_stop_marker_sits_in_the_context_guard_folder() {
        let marker = marker_in(Path::new("/home/u"));
        assert_eq!(
            marker,
            Path::new("/home/u/.claude/context-guard/dashboard-stopped")
        );
    }

    #[test]
    fn the_marker_is_written_and_removed_and_removing_twice_is_fine() {
        let home = scratch_home("marker");
        let marker = marker_in(&home);
        write_marker(&marker).unwrap();
        assert!(marker.exists());
        remove_marker(&marker).unwrap();
        assert!(!marker.exists());
        remove_marker(&marker).unwrap();
        std::fs::remove_dir(marker.parent().unwrap()).unwrap();
        std::fs::remove_dir(home.join(".claude")).unwrap();
        std::fs::remove_dir(&home).unwrap();
    }

    #[test]
    fn newest_versioned_python_beats_plain_python3() {
        let dir = dir_with(&["python3", "python3.11", "python3.13"]);
        let picked = pick_python(None, std::slice::from_ref(&dir));
        assert_eq!(picked, dir.join("python3.13").to_string_lossy());
    }

    #[test]
    fn compiled_server_wins_when_executable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = dir_with(&["ctx-guard-dashboard"]);
        let binary = dir.join("ctx-guard-dashboard");
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let picked = pick_server_program(Some(binary.clone()), None, || "py".to_string());
        assert_eq!(picked, binary.to_string_lossy());
        let off = pick_server_program(Some(binary), Some("off".to_string()), || "py".to_string());
        assert_eq!(off, "py");
    }

    #[test]
    fn python_runs_when_compiled_server_is_not_executable() {
        let dir = dir_with(&["ctx-guard-dashboard", "not-executable"]);
        let binary = dir.join("ctx-guard-dashboard");
        let picked = pick_server_program(Some(binary), None, || "py".to_string());
        assert_eq!(picked, "py");
    }

    #[test]
    fn compiled_server_gets_the_dashboard_folder() {
        let args = server_args("/x/bin/ctx-guard-dashboard", "/x/dashboard/server.py");
        assert_eq!(args, ["--dir", "/x/dashboard", "--port", "8765"]);
        let args = server_args("/usr/bin/python3", "/x/dashboard/server.py");
        assert_eq!(args, ["/x/dashboard/server.py", "--port", "8765"]);
    }

    #[test]
    fn the_dashboard_folder_is_found_by_index_html_in_search_order() {
        let first = dir_with(&["server.py"]);
        let second = dir_with(&["index.html", "server.py"]);
        let third = dir_with(&["index.html"]);
        let scripts = [first, second.clone(), third]
            .map(|dir| dir.join("server.py").to_string_lossy().to_string());
        assert_eq!(first_dashboard_dir(&scripts), Some(second));
    }

    #[test]
    fn a_folder_without_server_py_is_still_a_dashboard_folder() {
        let dir = dir_with(&["index.html"]);
        let scripts = [dir.join("server.py").to_string_lossy().to_string()];
        assert_eq!(first_dashboard_dir(&scripts), Some(dir));
    }

    #[test]
    fn no_index_html_anywhere_means_no_dashboard_folder() {
        let dir = dir_with(&["server.py"]);
        let scripts = [dir.join("server.py").to_string_lossy().to_string()];
        assert_eq!(first_dashboard_dir(&scripts), None);
    }

    #[test]
    fn a_failed_compiled_start_reports_its_own_error_without_a_recorded_python() {
        let result = python_fallback("compiled failed".into(), None, Some("/x/server.py".into()));
        assert_eq!(result, Err("compiled failed".to_string()));
    }

    #[test]
    fn a_recorded_python_with_a_script_is_the_fallback() {
        let result = python_fallback(
            "e".into(),
            Some("/p/python".into()),
            Some("/x/server.py".into()),
        );
        assert_eq!(
            result,
            Ok(("/p/python".to_string(), "/x/server.py".to_string()))
        );
        let no_script = python_fallback("e".into(), Some("/p/python".into()), None);
        assert_eq!(no_script, Err(format!("e\n{MISSING_SCRIPT}")));
    }

    #[test]
    fn only_existing_files_count_as_a_real_python() {
        let dir = dir_with(&["python.exe"]);
        let missing = dir.join("nope.exe").to_string_lossy().to_string();
        let present = dir.join("python.exe").to_string_lossy().to_string();
        assert_eq!(first_file([missing.clone()]), None);
        assert_eq!(first_file([missing, present.clone()]), Some(present));
    }

    #[test]
    fn the_python_server_script_is_taken_from_the_compiled_servers_folder() {
        let dir = dir_with(&["index.html"]);
        let scripts = [dir.join("server.py").to_string_lossy().to_string()];
        let found = first_dashboard_dir(&scripts).unwrap();
        assert!(!found.join("server.py").is_file());
    }

    #[test]
    fn a_silent_compiled_server_gives_way_only_to_a_recorded_python() {
        assert!(compiled_gives_way(true, Some("/p/python")));
        assert!(!compiled_gives_way(true, None));
        assert!(!compiled_gives_way(false, Some("/p/python")));
    }

    #[test]
    fn an_empty_recorded_python_file_means_none() {
        let home = scratch_home("empty-python");
        let folder = home.join(".claude").join("context-guard");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("python"), "\n").unwrap();
        assert_eq!(recorded_python_in(&home), None);
        let real = dir_with(&["python3"]).join("python3");
        std::fs::write(folder.join("python"), format!("{}\n", real.display())).unwrap();
        assert_eq!(
            recorded_python_in(&home),
            Some(real.to_string_lossy().to_string())
        );
    }

    #[test]
    fn tail_keeps_only_last_lines() {
        let tail: StderrTail = Arc::default();
        for i in 0..(STDERR_TAIL_LINES + 3) {
            push_tail_line(&tail, format!("line {}", i));
        }
        let text = tail_text(&tail);
        assert!(!text.contains("line 0\n"));
        assert!(text.ends_with(&format!("line {}", STDERR_TAIL_LINES + 2)));
    }
}
