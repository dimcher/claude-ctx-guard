use tauri::{
    menu::{MenuBuilder, MenuItemBuilder},
    tray::TrayIconBuilder,
    AppHandle, Manager, Runtime,
};

/// Set up the system tray icon and action menu.
pub fn setup_tray<R: Runtime>(app: &tauri::App<R>) -> Result<(), Box<dyn std::error::Error>> {
    let open_dashboard = MenuItemBuilder::with_id("open_dashboard", "Open Dashboard in Browser")
        .build(app)?;
    let trigger_compact = MenuItemBuilder::with_id("trigger_compact", "Trigger Compaction")
        .build(app)?;
    let health_check = MenuItemBuilder::with_id("health_check", "Run Health Check")
        .build(app)?;
    let separator1 = tauri::menu::PredefinedMenuItem::separator(app)?;
    let separator2 = tauri::menu::PredefinedMenuItem::separator(app)?;
    let quit = MenuItemBuilder::with_id("quit", "Quit CtxGuard")
        .accelerator("CmdOrCtrl+Q")
        .build(app)?;

    let menu = MenuBuilder::new(app)
        .item(&open_dashboard)
        .item(&trigger_compact)
        .item(&health_check)
        .item(&separator1)
        .item(&quit)
        .build()?;

    TrayIconBuilder::with_id("ctx-guard-tray")
        .tooltip("CtxGuard — Context Window Monitor")
        .icon(app.default_window_icon().unwrap().clone())
        .menu(&menu)
        .on_menu_event(move |app_handle, event| match event.id().as_ref() {
            "open_dashboard" => {
                let _ = open::that("http://localhost:8765");
            }
            "trigger_compact" => {
                let handle = app_handle.clone();
                tauri::async_runtime::spawn(async move {
                    #[cfg(target_os = "macos")]
                    {
                        let _ = tokio::process::Command::new("osascript")
                            .arg("-e")
                            .arg(r#"tell application "iTerm2" to tell current window to tell current session to write text "/compact""#)
                            .output()
                            .await;
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        log::warn!("Trigger compaction is only supported on macOS");
                    }
                });
            }
            "health_check" => {
                let handle = app_handle.clone();
                tauri::async_runtime::spawn(async move {
                    run_health_check(handle).await;
                });
            }
            "quit" => {
                // Stop the server before quitting
                let handle = app_handle.clone();
                tauri::async_runtime::spawn(async move {
                    crate::server::stop_dashboard_server().await;
                    handle.exit(0);
                });
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // Left-click opens the main window
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                ..
            } = event
            {
                let app = tray.app_handle();
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
        })
        .build(app)?;

    Ok(())
}

/// Run `ctx-guard health` and show the output in a dialog.
async fn run_health_check(app: AppHandle) {
    let output = tokio::process::Command::new("env")
        .arg("ctx-guard")
        .arg("health")
        .output()
        .await;

    let message = match output {
        Ok(o) => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            let stderr = String::from_utf8_lossy(&o.stderr);
            if stdout.is_empty() {
                format!("Health check completed with warnings:\n{}", stderr)
            } else {
                stdout.to_string()
            }
        }
        Err(e) => format!("Failed to run health check: {}", e),
    };

    // Show result via a simple dialog (requires dialog plugin or webview alert)
    // For now, log it; a future iteration can add tauri-plugin-dialog
    log::info!("Health check result:\n{}", message);

    // Attempt to show in the webview as an alert
    if let Some(window) = app.get_webview_window("main") {
        let escaped = message.replace('\\', "\\\\").replace('`', "\\`");
        let js = format!("alert(`{}`)", escaped);
        let _ = window.eval(&js);
    }
}