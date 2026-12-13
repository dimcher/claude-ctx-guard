#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod server;
mod tray;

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
            tray::setup_tray(app.handle())?;

            // Start background health monitor (restarts server if unresponsive)
            tauri::async_runtime::spawn(async {
                server::start_health_monitor().await;
            });

            // Start session-aware tray visibility monitor
            let vis_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tray::start_visibility_monitor(&vis_handle).await;
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            cmd_get_server_status,
            cmd_trigger_compact,
            cmd_open_browser,
            tray::cmd_health_check_display,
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
/// Delegates to shared implementation in tray module to avoid duplication.
#[tauri::command]
async fn cmd_trigger_compact() -> Result<String, String> {
    tray::trigger_compact_impl().await
}

/// Opens the dashboard in the default browser (non-blocking).
#[tauri::command]
async fn cmd_open_browser() -> Result<(), String> {
    // Use spawn_blocking to avoid blocking the async executor thread
    tokio::task::spawn_blocking(|| {
        open::that_detached("http://localhost:8765")
    })
    .await
    .map_err(|e| format!("Task join error: {}", e))?
    .map_err(|e| format!("Failed to open browser: {}", e))
}