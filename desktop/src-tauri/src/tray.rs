use tauri::{
    tray::TrayIconBuilder,
    AppHandle, Manager, Wry,
};

use crate::server;

/// Start a background loop that polls for active sessions and toggles
/// tray icon visibility accordingly. Shows briefly on first launch so
/// the user knows the app started.
pub fn start_visibility_monitor(app: &AppHandle<Wry>) {
    let handle = app.clone();
    tokio::spawn(async move {
        // Show tray icon briefly on startup so user knows app is running
        if let Some(tray) = handle.tray_by_id("ctx-guard-tray") {
            let _ = tray.set_visible(true);
        }
        tokio::time::sleep(tokio::time::Duration::from_secs(5)).await;

        let mut ticker = tokio::time::interval(tokio::time::Duration::from_secs(30));
        loop {
            ticker.tick().await;
            let has_sessions = server::has_active_sessions().await;
            if let Some(tray) = handle.tray_by_id("ctx-guard-tray") {
                let _ = tray.set_visible(has_sessions);
            }
        }
    });
}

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

/// Toggle the compact monitor overlay near the tray icon (popover style).
fn toggle_monitor(app: &AppHandle<Wry>) {
    if let Some(window) = app.get_webview_window("monitor") {
        let is_visible = window.is_visible().unwrap_or(false);
        if is_visible {
            let _ = window.hide();
        } else {
            // Position below menu bar, right-aligned on macOS
            #[cfg(target_os = "macos")]
            {
                if let Ok(Some(monitor)) = window.current_monitor() {
                    let screen = monitor.size();
                    let scale = monitor.scale_factor();
                    let win_w = 300.0 * scale;
                    let x = (screen.width as f64) - win_w - (20.0 * scale);
                    let y = 30.0 * scale; // just below menu bar
                    let _ = window.set_position(tauri::PhysicalPosition::new(
                        x as i32,
                        y as i32,
                    ));
                }
            }
            let _ = window.show();
            // Do NOT call set_focus() here — on macOS, focusing a transparent
            // always-on-top window steals input from the entire screen region
            // it covers, making browser tabs and tray icons unclickable.
            // The monitor is a passive overlay; it should never take focus.
            let _ = window.set_always_on_top(true);
            // Let clicks pass through transparent areas of the overlay so
            // underlying windows (browser tabs, menu bar icons) remain clickable.
            let _ = window.set_ignore_cursor_events(true);
        }
    }
}

/// Set up the system tray icon (no native menu — all actions are in the unified popover panel).
pub fn setup_tray(app: &AppHandle<Wry>) -> Result<(), Box<dyn std::error::Error>> {
    let icon = app.default_window_icon().cloned();

    let mut builder = TrayIconBuilder::with_id("ctx-guard-tray")
        .tooltip("CtxGuard — Context Window Monitor");

    if let Some(icon) = icon {
        builder = builder.icon(icon);
    }

    // Tauri v2 on macOS requires a menu (even empty) for tray click events to fire
    let menu = tauri::menu::MenuBuilder::new(app).build()?;

    builder
        .menu(&menu)
        .on_menu_event(|app, _event| {
            // Menu events are unused; all actions go through the monitor popover
            let _ = app;
        })
        .on_tray_icon_event(|tray, event| {
            log::info!("tray icon event received: {:?}", event);
            // Left-click toggles the unified monitor popover
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                ..
            } = event
            {
                let app = tray.app_handle();
                toggle_monitor(app);
            }
            // Right-click also toggles the popover (replaces the old native menu)
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Right,
                ..
            } = event
            {
                let app = tray.app_handle();
                toggle_monitor(app);
            }
        })
        .build(app)?;

    Ok(())
}

/// Run `ctx-guard health` and display result in the visible window.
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

    // Show in whichever window is currently visible
    let target = app
        .get_webview_window("monitor")
        .filter(|w| w.is_visible().unwrap_or(false))
        .or_else(|| app.get_webview_window("main"));

    if let Some(window) = target {
        let json_msg =
            serde_json::to_string(&message).unwrap_or_else(|_| "\"(error)\"".to_string());
        let js = format!("alert({})", json_msg);
        let _ = window.eval(&js);
    }
}

/// Tauri command: display health check result in the monitor window.
#[tauri::command]
pub async fn cmd_health_check_display(app: AppHandle) -> Result<(), String> {
    run_health_check(app).await;
    Ok(())
}

/// Tauri command: toggle cursor event passthrough on the monitor window.
/// Called from the frontend when hovering over interactive elements (buttons, links)
/// so those elements remain clickable while transparent areas stay click-through.
#[tauri::command]
pub async fn cmd_set_monitor_interactive(app: AppHandle, interactive: bool) -> Result<(), String> {
    if let Some(window) = app.get_webview_window("monitor") {
        // When interactive=true, disable ignore_cursor_events so clicks register.
        // When interactive=false, re-enable ignore_cursor_events for click-through.
        let _ = window.set_ignore_cursor_events(!interactive);
    }
    Ok(())
}