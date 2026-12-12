use tauri::{
    menu::{MenuBuilder, MenuItemBuilder},
    tray::TrayIconBuilder,
    AppHandle, Manager, Runtime,
};

/// Shared helper: trigger /compact via iTerm2 (macOS only).
pub async fn trigger_compact_impl() -> Result<String, String> {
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

/// Set up the system tray icon and action menu.
pub fn setup_tray<R: Runtime>(app: &tauri::App<R>) -> Result<(), Box<dyn std::error::Error>> {
    let open_dashboard = MenuItemBuilder::with_id("open_dashboard", "Open Dashboard in Browser")
        .build(app)?;
    let trigger_compact = MenuItemBuilder::with_id("trigger_compact", "Trigger Compaction")
        .build(app)?;
    let health_check = MenuItemBuilder::with_id("health_check", "Run Health Check")
        .build(app)?;
    let separator1 = tauri::menu::PredefinedMenuItem::separator(app)?;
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

    // Use the tray icon from config (tauri.conf.json trayIcon) — no programmatic duplicate.
    // If no icon is configured, fall back to a default safely.
    let icon = app
        .default_window_icon()
        .cloned();

    let mut builder = TrayIconBuilder::with_id("ctx-guard-tray")
        .tooltip("CtxGuard — Context Window Monitor")
        .menu(&menu);

    if let Some(icon) = icon {
        builder = builder.icon(icon);
    }

    builder
        .on_menu_event(move |app_handle, event| match event.id().as_ref() {
            "open_dashboard" => {
                // Spawn on async runtime to avoid blocking the menu callback thread
                tauri::async_runtime::spawn(async {
                    let _ = open::that_detached("http://localhost:8765");
                });
            }
            "trigger_compact" => {
                tauri::async_runtime::spawn(async {
                    match trigger_compact_impl().await {
                        Ok(msg) => log::info!("{}", msg),
                        Err(e) => log::error!("{}", e),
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

/// Run `ctx-guard health` and show the output safely via JSON serialization (no JS injection).
async fn run_health_check(app: AppHandle) {
    let output = tokio::process::Command::new("ctx-guard")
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

    log::info!("Health check result:\n{}", message);

    // Safely display via JSON-serialized alert — prevents JS injection
    if let Some(window) = app.get_webview_window("main") {
        let json_msg = serde_json::to_string(&message).unwrap_or_else(|_| "\"(error)\"".to_string());
        let js = format!("alert({})", json_msg);
        let _ = window.eval(&js);
    }
}