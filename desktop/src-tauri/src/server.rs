use std::process::Stdio;
use std::sync::OnceLock;
use tauri::AppHandle;
use tokio::process::{Child, Command};
use tokio::time::{sleep, Duration};

/// Global handle to the managed dashboard server process.
static SERVER_PROCESS: OnceLock<tokio::sync::Mutex<Option<Child>>> = OnceLock::new();

fn process_lock() -> &'static tokio::sync::Mutex<Option<Child>> {
    SERVER_PROCESS.get_or_init(|| tokio::sync::Mutex::new(None))
}

/// Locate `dashboard/server.py` by searching known install paths.
fn find_server_script() -> Option<String> {
    let home = dirs::home_dir()?;
    let candidates = [
        // Development: repo checkout
        format!(
            "{}/GitHub/claude-ctx-guard/dashboard/server.py",
            home.display()
        ),
        // Homebrew install
        "/opt/homebrew/opt/claude-ctx-guard/libexec/dashboard/server.py".to_string(),
        "/usr/local/opt/claude-ctx-guard/libexec/dashboard/server.py".to_string(),
        // Manual/curl install
        format!("{}/.claude/scripts/dashboard/server.py", home.display()),
    ];

    candidates
        .into_iter()
        .find(|path| std::path::Path::new(path).is_file())
}

/// Find a usable Python 3 interpreter.
fn find_python() -> String {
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

/// Start the dashboard server as a managed child process.
pub async fn start_dashboard_server(_app: &AppHandle) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let script = find_server_script()
        .ok_or("Could not locate dashboard/server.py")?;
    let python = find_python();

    log::info!("Starting dashboard server: {} {}", python, script);

    let child = Command::new(&python)
        .arg(&script)
        .arg("--port")
        .arg("8765")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    let pid = child.id();
    {
        let mut lock = process_lock().lock().await;
        *lock = Some(child);
    }

    log::info!("Dashboard server started (PID {:?})", pid);

    // Wait briefly then verify it's responding
    sleep(Duration::from_secs(2)).await;
    match check_server_health().await {
        Ok(true) => log::info!("Dashboard server is healthy"),
        _ => log::warn!("Dashboard server may not be ready yet"),
    }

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

/// Stop the managed server process gracefully.
#[allow(dead_code)]
pub async fn stop_dashboard_server() {
    let mut lock = process_lock().lock().await;
    if let Some(mut child) = lock.take() {
        log::info!("Stopping dashboard server");
        let _ = child.kill().await;
    }
}