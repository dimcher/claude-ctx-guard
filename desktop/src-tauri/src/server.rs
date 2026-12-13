use std::process::Stdio;
use std::sync::Arc;
use tauri::AppHandle;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio::time::{interval, sleep, Duration};

/// Global handle to the managed dashboard server process.
static SERVER_PROCESS: once_cell::sync::Lazy<Arc<Mutex<Option<Child>>>> =
    once_cell::sync::Lazy::new(|| Arc::new(Mutex::new(None)));

/// Interval for periodic health checks and session liveness polling (seconds).
const POLL_INTERVAL_SECS: u64 = 30;
/// Number of consecutive failed health checks before restarting the server.
const MAX_CONSECUTIVE_FAILURES: u32 = 3;

/// Locate `dashboard/server.py` by searching known install paths.
fn find_server_script() -> Option<String> {
    // 1. Relative to the running executable (production bundle)
    if let Ok(exe) = std::env::current_exe() {
        let exe_dir = exe.parent()?;
        // macOS .app bundle: CtxGuard.app/Contents/Resources/dashboard/server.py
        let bundled = exe_dir.join("Resources").join("dashboard").join("server.py");
        if bundled.is_file() {
            return Some(bundled.to_string_lossy().to_string());
        }
        // Linux/Windows: sibling directory
        let sibling = exe_dir.join("dashboard").join("server.py");
        if sibling.is_file() {
            return Some(sibling.to_string_lossy().to_string());
        }
    }

    let home = dirs::home_dir()?;

    #[cfg(target_os = "windows")]
    let candidates = vec![
        // Homebrew-equivalent on Windows is rare; check common manual installs
        format!(r"{}\GitHub\claude-ctx-guard\dashboard\server.py", home.display()),
        format!(r"{}\.claude\scripts\dashboard\server.py", home.display()),
    ];

    #[cfg(not(target_os = "windows"))]
    let candidates = vec![
        // Development: repo checkout (generic, not user-specific)
        format!("{}/GitHub/claude-ctx-guard/dashboard/server.py", home.display()),
        // Homebrew install (Apple Silicon + Intel)
        "/opt/homebrew/opt/claude-ctx-guard/libexec/dashboard/server.py".to_string(),
        "/usr/local/opt/claude-ctx-guard/libexec/dashboard/server.py".to_string(),
        // Manual/curl install
        format!("{}/.claude/scripts/dashboard/server.py", home.display()),
    ];

    candidates.into_iter().find(|p| std::path::Path::new(p).is_file())
}

/// Find a usable Python 3 interpreter across platforms.
fn find_python() -> String {
    #[cfg(target_os = "windows")]
    {
        let local_app_data = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let program_files = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
        let candidates = [
            // Python Launcher for Windows (always on PATH when Python is installed)
            "py.exe".to_string(),
            // User-installed Python via python.org installer
            format!(r"{}\Programs\Python\Python313\python.exe", local_app_data),
            format!(r"{}\Programs\Python\Python312\python.exe", local_app_data),
            format!(r"{}\Programs\Python\Python311\python.exe", local_app_data),
            format!(r"{}\Programs\Python\Python310\python.exe", local_app_data),
            // System-wide installs
            format!(r"{}\Python313\python.exe", program_files),
            format!(r"{}\Python312\python.exe", program_files),
            format!(r"{}\Python311\python.exe", program_files),
            // Fallback
            "python.exe".to_string(),
            "python3.exe".to_string(),
        ];
        for p in &candidates {
            if std::path::Path::new(p).is_file() {
                return p.clone();
            }
        }
        // Last resort: hope it's on PATH
        "python".to_string()
    }

    #[cfg(not(target_os = "windows"))]
    {
        let candidates = [
            "/opt/homebrew/bin/python3",
            "/usr/local/bin/python3",
            "/usr/bin/python3",
        ];
        for p in &candidates {
            if std::path::Path::new(p).is_file() {
                return p.to_string();
            }
        }
        "python3".to_string()
    }
}

/// Start the dashboard server as a managed child process.
/// If a healthy dashboard is already running on port 8765, skip spawning
/// a child and reuse the existing server instead.
pub async fn start_dashboard_server(_app: &AppHandle) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Check if a dashboard server is already running and healthy
    match check_server_health().await {
        Ok(true) => {
            log::info!("Dashboard server already running on port 8765, reusing existing instance");
            return Ok(());
        }
        _ => {}
    }

    let script = find_server_script()
        .ok_or("Could not locate dashboard/server.py. Searched app bundle, Homebrew, and ~/.claude/scripts/")?;
    let python = find_python();

    log::info!("Starting dashboard server: {} {}", python, script);

    let mut child = Command::new(&python)
        .arg(&script)
        .arg("--port")
        .arg("8765")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;

    // Forward stderr to log so startup failures are visible
    if let Some(stderr) = child.stderr.take() {
        let reader = BufReader::new(stderr);
        tokio::spawn(async move {
            let mut lines = reader.lines();
            while let Ok(Some(line)) = lines.next_line().await {
                log::warn!("[dashboard-server] {}", line);
            }
        });
    }

    let pid = child.id();
    {
        let mut lock = SERVER_PROCESS.lock().await;
        *lock = Some(child);
    }

    log::info!("Dashboard server started (PID {:?})", pid);

    // Retry health check up to 5 times with 1s intervals
    for attempt in 1..=5 {
        sleep(Duration::from_secs(1)).await;
        match check_server_health().await {
            Ok(true) => {
                log::info!("Dashboard server is healthy (attempt {})", attempt);
                return Ok(());
            }
            _ => log::debug!("Health check attempt {}/5 failed, retrying…", attempt),
        }
    }

    log::warn!("Dashboard server may not be ready after 5 health check attempts");
    Ok(())
}

/// Check whether the dashboard server is responding on port 8765.
pub async fn check_server_health() -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()?;

    let resp = client.get("http://localhost:8765/api/stats").send().await?;
    Ok(resp.status().is_success())
}

/// Check whether any Claude Code sessions are currently active.
/// Returns true if at least one session has status "active" in the dashboard API.
pub async fn has_active_sessions() -> bool {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
    {
        Ok(c) => c,
        Err(_) => return false,
    };

let resp = match client.get("http://localhost:8765/api/timeline").send().await {
        Ok(r) => r,
        Err(_) => return false,
    };

    let body = match resp.text().await {
        Ok(b) => b,
        Err(_) => return false,
    };

// Parse session_status from the timeline JSON response
    // (/api/stats does not include session_status; /api/timeline does)
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) {
        if let Some(statuses) = json.get("session_status").and_then(|v| v.as_object()) {
            return statuses.values().any(|v| v.as_str() == Some("active"));
        }
    }

    false
}

/// Start a background loop that periodically checks server health and restarts
/// the child process if it becomes unresponsive. Also exposes session liveness
/// for tray visibility toggling.
pub fn start_health_monitor() {
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(POLL_INTERVAL_SECS));
        let mut consecutive_failures: u32 = 0;

        loop {
            ticker.tick().await;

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
                        log::error!("Server unresponsive after {} checks, restarting", MAX_CONSECUTIVE_FAILURES);
                        stop_dashboard_server().await;
                        // Attempt restart — find paths again in case install changed
                        if let Some(script) = find_server_script() {
                            let python = find_python();
                            log::info!("Restarting dashboard server: {} {}", python, script);
                            match Command::new(&python)
                                .arg(&script)
                                .arg("--port")
                                .arg("8765")
                                .stdout(Stdio::null())
                                .stderr(Stdio::piped())
                                .spawn()
                            {
                                Ok(mut child) => {
                                    if let Some(stderr) = child.stderr.take() {
                                        let reader = BufReader::new(stderr);
                                        tokio::spawn(async move {
                                            let mut lines = reader.lines();
                                            while let Ok(Some(line)) = lines.next_line().await {
                                                log::warn!("[dashboard-server] {}", line);
                                            }
                                        });
                                    }
                                    let mut lock = SERVER_PROCESS.lock().await;
                                    *lock = Some(child);
                                    consecutive_failures = 0;
                                    log::info!("Dashboard server restarted successfully");
                                }
                                Err(e) => {
                                    log::error!("Failed to restart dashboard server: {}", e);
                                }
                            }
                        }
                    }
                }
            }
        }
    });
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
            // Windows: just kill (no SIGTERM equivalent for child processes)
            let _ = child.kill().await;
            log::info!("Dashboard server killed (Windows)");
        }

        #[cfg(not(any(unix, windows)))]
        {
            let _ = child.kill().await;
        }
    }
}