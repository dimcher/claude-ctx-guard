#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod owned;
mod proc;
mod server;
mod sessions;
mod tray;
mod updates;
mod wake;

fn main() {
    env_logger::init();

    app_builder()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            #[cfg(not(windows))]
            if !acquire_single_instance() {
                app.handle().exit(0);
                return Ok(());
            }

            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            tray::setup_tray(app.handle())?;

            // Start background health monitor (restarts server if unresponsive)
            server::start_health_monitor();

            wake::start(app.handle());

            // Announce a newer release when one comes out.
            updates::start(app.handle());

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            cmd_get_server_status,
            cmd_trigger_compact,
            cmd_open_browser,
            tray::cmd_health_check,
            tray::cmd_compact_session,
            tray::cmd_panel_data,
            tray::cmd_open_update,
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

/// One tray on macOS/Linux: a pidfile lock, so a second launch exits instead
/// of racing the first for port 8765. A stale lock from a crashed tray is
/// reclaimed when its pid is no longer running.
#[cfg(not(windows))]
fn acquire_single_instance() -> bool {
    use std::io::Write;
    let Some(home) = crate::proc::home_dir() else {
        return true;
    };
    let dir = home.join(".claude").join("context-guard");
    let lock = dir.join("tray.lock");
    let mut options = std::fs::OpenOptions::new();
    let options = options.write(true).create_new(true);
    match options.open(&lock) {
        Ok(mut file) => {
            let _ = writeln!(file, "{}", std::process::id());
            // Keep the handle alive for the process lifetime.
            std::mem::forget(file);
            true
        }
        Err(_) => {
            let pid: Option<i32> = std::fs::read_to_string(&lock)
                .ok()
                .and_then(|text| text.trim().parse().ok());
            let alive = pid.is_some_and(|pid| unsafe { libc::kill(pid, 0) == 0 });
            if alive {
                false
            } else {
                let _ = std::fs::remove_file(&lock);
                acquire_single_instance()
            }
        }
    }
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
