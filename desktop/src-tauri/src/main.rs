#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod owned;
mod proc;
mod server;
mod tray;

fn main() {
    env_logger::init();

    app_builder()
        .plugin(tauri_plugin_shell::init())
        .setup(|app| {
            // Start the Python dashboard server as a managed child process
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = server::start_dashboard_server(&handle).await {
                    log::error!("Failed to start dashboard server: {}", e);
                    tray::show_startup_error(&handle, &e.to_string());
                }
            });

            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            tray::setup_tray(app.handle())?;

            // Start background health monitor (restarts server if unresponsive)
            server::start_health_monitor();

            // Start session-aware tray visibility monitor
            tray::start_visibility_monitor(app.handle());

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            cmd_get_server_status,
            cmd_trigger_compact,
            cmd_open_browser,
            tray::cmd_health_check,
            tray::cmd_compact_session,
            tray::cmd_panel_data,
            tray::cmd_restart_dashboard,
            tray::cmd_hide_panel,
        ])
        .run(tauri::generate_context!())
        .expect("error while running CtxGuard desktop");
}

/// A second launch (the login entry plus a manual start) hands over to the running copy and exits.
#[cfg(windows)]
fn app_builder() -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default().plugin(tauri_plugin_single_instance::init(|_app, _args, _cwd| {}))
}

#[cfg(not(windows))]
fn app_builder() -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default()
}

/// Returns whether the dashboard server is responding.
#[tauri::command]
async fn cmd_get_server_status() -> Result<bool, String> {
    server::check_server_health()
        .await
        .map_err(|e| e.to_string())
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
    tokio::task::spawn_blocking(|| open::that_detached("http://localhost:8765"))
        .await
        .map_err(|e| format!("Task join error: {}", e))?
        .map_err(|e| format!("Failed to open browser: {}", e))
}
