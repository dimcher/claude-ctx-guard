#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod server;
mod tray;

use tauri::Manager;

fn main() {
    env_logger::init();

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .setup(|app| {
            // Start the Python dashboard server as a managed child process
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = server::start_dashboard_server(&handle).await {
                    log::error!("Failed to start dashboard server: {}", e);
                }
            });

            // Set up the system tray with action menu
            tray::setup_tray(app)?;

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            cmd_get_server_status,
            cmd_trigger_compact,
            cmd_open_browser,
        ])
        .run(tauri::generate_context!())
        .expect("error while running CtxGuard desktop");
}

/// Returns whether the dashboard server is responding.
#[tauri::command]
async fn cmd_get_server_status() -> Result<bool, String> {
    server::check_server_health().await.map_err(|e| e.to_string())
}

/// Sends /compact to the active iTerm2 session (macOS only).
#[tauri::command]
async fn cmd_trigger_compact() -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        let output = tokio::process::Command::new("osascript")
            .arg("-e")
            .arg(r#"tell application "iTerm2" to tell current window to tell current session to write text "/compact""#)
            .output()
            .await
            .map_err(|e| format!("Failed to run osascript: {}", e))?;

        if output.status.success() {
            Ok("Sent /compact to iTerm2".to_string())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(format!("osascript failed: {}", stderr))
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        Err("Trigger compaction is only supported on macOS".to_string())
    }
}

/// Opens the dashboard in the default browser.
#[tauri::command]
async fn cmd_open_browser() -> Result<(), String> {
    open::that("http://localhost:8765").map_err(|e| format!("Failed to open browser: {}", e))
}