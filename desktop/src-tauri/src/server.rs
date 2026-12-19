use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::AppHandle;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio::time::{interval, sleep, Duration};

/// Global handle to the managed dashboard server process.
static SERVER_PROCESS: once_cell::sync::Lazy<Arc<Mutex<Option<Child>>>> =
    once_cell::sync::Lazy::new(|| Arc::new(Mutex::new(None)));

/// Set once the compiled server failed to start or stopped answering: from then on
/// the tray runs `server.py` with Python, until Python itself cannot be started.
static COMPILED_FAILED: AtomicBool = AtomicBool::new(false);

/// Interval for periodic health checks and session liveness polling (seconds).
const POLL_INTERVAL_SECS: u64 = 30;
/// Number of consecutive failed health checks before restarting the server.
const MAX_CONSECUTIVE_FAILURES: u32 = 3;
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

fn find_server_script() -> Option<String> {
    server_script_candidates()
        .into_iter()
        .find(|path| Path::new(path).is_file())
}

/// Find a usable Python 3 interpreter across platforms.
#[cfg(target_os = "windows")]
pub fn find_python() -> String {
    recorded_python()
        .or_else(|| known_windows_python().find(|p| Path::new(p).is_file()))
        .or_else(|| on_path(["py.exe", "python.exe", "python3.exe"]))
        .unwrap_or_else(|| "python".to_string())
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
fn recorded_python() -> Option<String> {
    let file = crate::proc::home_dir()?
        .join(".claude")
        .join("context-guard")
        .join("python");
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
    if Path::new(SYSTEM_PYTHON).is_file() {
        return SYSTEM_PYTHON.to_string();
    }
    "python3".to_string()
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

fn write_marker(path: &std::path::Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::File::create(path).map(|_| ())
}

fn remove_marker(path: &std::path::Path) -> std::io::Result<()> {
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

async fn launch_server() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if let Ok(true) = check_server_health().await {
        log::info!("Dashboard server already running on port 8765, reusing existing instance");
        return Ok(());
    }

    let script = find_server_script()
        .ok_or("Could not locate dashboard/server.py. Searched app bundle, Homebrew, and ~/.claude/scripts/")?;
    let program = server_program();
    match start_with(&program, &script).await {
        Err(error) if is_compiled(&program) => {
            log::warn!("{}; trying server.py with Python", error);
            stop_dashboard_server().await;
            COMPILED_FAILED.store(true, Ordering::Relaxed);
            start_with(&find_python(), &script)
                .await
                .map_err(Into::into)
        }
        result => result.map_err(Into::into),
    }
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

/// Spawn `program` for `script` and wait up to five seconds for it to answer.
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

    for attempt in 1..=5 {
        sleep(Duration::from_secs(1)).await;
        if let Some(status) = server_exit_status().await {
            let reason = format!("exited immediately ({})", status);
            return Err(start_failure_message(program, script, &reason, &tail));
        }
        if let Ok(true) = check_server_health().await {
            log::info!("Dashboard server is healthy (attempt {})", attempt);
            return Ok(());
        }
        log::debug!("Health check attempt {}/5 failed, retrying…", attempt);
    }

    Err(start_failure_message(
        program,
        script,
        "did not become healthy after 5 checks",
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

/// Check whether any Claude Code session is open: "active" or "idle". The dashboard calls a
/// session idle after 30 minutes without activity while Claude Code is still open, so idle
/// sessions count too; only "closed" ones do not.
pub async fn has_live_sessions() -> bool {
    match fetch_timeline().await {
        Some(json) => any_live_session(&json),
        None => false,
    }
}

async fn fetch_timeline() -> Option<serde_json::Value> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .ok()?;
    let resp = client
        .get("http://localhost:8765/api/timeline")
        .send()
        .await
        .ok()?;
    let body = resp.text().await.ok()?;
    serde_json::from_str(&body).ok()
}

fn is_live_status(status: &serde_json::Value) -> bool {
    matches!(status.as_str(), Some("active" | "idle"))
}

/// `session_status` is only in /api/timeline, not /api/stats.
fn any_live_session(timeline: &serde_json::Value) -> bool {
    timeline
        .get("session_status")
        .and_then(|v| v.as_object())
        .is_some_and(|statuses| statuses.values().any(is_live_status))
}

/// Start a background loop that periodically checks server health and restarts
/// the child process if it becomes unresponsive. Also exposes session liveness
/// for tray visibility toggling.
pub fn start_health_monitor() {
    tauri::async_runtime::spawn(async move {
        let mut ticker = interval(Duration::from_secs(POLL_INTERVAL_SECS));
        let mut consecutive_failures: u32 = 0;

        loop {
            ticker.tick().await;

            if stopped_on_purpose() {
                consecutive_failures = 0;
                continue;
            }

            match check_server_health().await {
                Ok(true) => {
                    consecutive_failures = 0;
                }
                _ => {
                    consecutive_failures += 1;
                    log::warn!(
                        "Health check failed ({}/{})",
                        consecutive_failures,
                        MAX_CONSECUTIVE_FAILURES
                    );

                    if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                        log::error!(
                            "Server unresponsive after {} checks, restarting",
                            MAX_CONSECUTIVE_FAILURES
                        );
                        stop_dashboard_server().await;
                        restart_server(&mut consecutive_failures).await;
                    }
                }
            }
        }
    });
}

async fn restart_server(consecutive_failures: &mut u32) {
    let Some(script) = find_server_script() else {
        return;
    };
    give_up_on_compiled_server();
    let mut program = server_program();
    log::info!("Restarting dashboard server: {} {}", program, script);
    let mut spawned = spawn_server(&program, &script);
    if spawned.is_err() && COMPILED_FAILED.swap(false, Ordering::Relaxed) {
        log::warn!(
            "Could not start {}; going back to the compiled server",
            program
        );
        program = server_program();
        spawned = spawn_server(&program, &script);
    }
    match spawned {
        Ok((child, _tail)) => {
            *SERVER_PROCESS.lock().await = Some(child);
            *consecutive_failures = 0;
            log::info!("Dashboard server restarted successfully");
        }
        Err(e) => log::error!("Failed to restart dashboard server {}: {}", program, e),
    }
}

/// A compiled server that stopped answering is not started again: Python takes over.
fn give_up_on_compiled_server() {
    if is_compiled(&server_program()) {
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

    fn timeline(statuses: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "session_status": statuses })
    }

    #[test]
    fn an_idle_session_still_counts_as_live() {
        assert!(any_live_session(&timeline(
            serde_json::json!({"a": "idle"})
        )));
        assert!(any_live_session(&timeline(
            serde_json::json!({"a": "closed", "b": "active"})
        )));
    }

    #[test]
    fn only_closed_or_missing_sessions_are_not_live() {
        assert!(!any_live_session(&timeline(
            serde_json::json!({"a": "closed"})
        )));
        assert!(!any_live_session(&timeline(serde_json::json!({}))));
        assert!(!any_live_session(&serde_json::json!({})));
    }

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
