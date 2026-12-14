use tauri::{tray::TrayIconBuilder, AppHandle, Manager, Wry};

use crate::server;

/// Start a background loop that polls for active sessions and keeps the
/// tray icon's tooltip, and its visibility when hiding is opted in, in step.
pub fn start_visibility_monitor(app: &AppHandle<Wry>) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        apply_session_state(&handle, false);
        let mut ticker = tokio::time::interval(tokio::time::Duration::from_secs(30));
        loop {
            ticker.tick().await;
            let has_sessions = server::has_active_sessions().await;
            apply_session_state(&handle, has_sessions);
        }
    });
}

fn apply_session_state(handle: &AppHandle<Wry>, has_sessions: bool) {
    let Some(tray) = handle.tray_by_id("ctx-guard-tray") else {
        return;
    };
    let _ = tray.set_visible(icon_visible(has_sessions, hide_when_idle()));
    let _ = tray.set_tooltip(Some(tooltip_for(has_sessions)));
}

fn icon_visible(has_sessions: bool, hide_when_idle: bool) -> bool {
    has_sessions || !hide_when_idle
}

fn tooltip_for(has_sessions: bool) -> &'static str {
    if has_sessions {
        "CtxGuard — watching active Claude Code sessions"
    } else {
        "CtxGuard — no active Claude Code sessions"
    }
}

/// Hiding the icon while no session is active is opt-in: it is turned on by
/// creating `~/.claude/context-guard/tray-hide-when-idle`.
fn hide_when_idle() -> bool {
    dirs::home_dir()
        .map(|home| {
            home.join(".claude")
                .join("context-guard")
                .join("tray-hide-when-idle")
                .is_file()
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_stays_visible_when_idle_by_default() {
        assert!(icon_visible(false, false));
    }

    #[test]
    fn the_icon_hides_when_idle_only_when_opted_in() {
        assert!(!icon_visible(false, true));
        assert!(icon_visible(true, true));
    }

    #[test]
    fn the_tooltip_says_whether_sessions_are_active() {
        assert!(tooltip_for(true).contains("watching"));
        assert!(tooltip_for(false).contains("no active"));
    }
}

/// Show why the dashboard server did not start in the main window.
pub fn show_startup_error(app: &AppHandle<Wry>, message: &str) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let json_msg = serde_json::to_string(message).unwrap_or_else(|_| "\"(error)\"".to_string());
    let js = format!(
        "document.getElementById('status-text').textContent = {}",
        json_msg
    );
    let _ = window.eval(&js);
    let _ = window.show();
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
            #[cfg(target_os = "macos")]
            {
                if let Ok(Some(monitor)) = window.current_monitor() {
                    let screen = monitor.size();
                    let scale = monitor.scale_factor();
                    let win_w = 300.0 * scale;
                    let x = (screen.width as f64) - win_w - (20.0 * scale);
                    let y = 30.0 * scale;
                    let _ = window.set_position(tauri::PhysicalPosition::new(x as i32, y as i32));
                }
            }
            let _ = window.show();
            let _ = window.set_always_on_top(true);
            let _ = window.set_ignore_cursor_events(true);
        }
    }
}

/// Set up the system tray icon (no native menu — all actions are in the unified popover panel).
pub fn setup_tray(app: &AppHandle<Wry>) -> Result<(), Box<dyn std::error::Error>> {
    let icon = app.default_window_icon().cloned();

    let mut builder =
        TrayIconBuilder::with_id("ctx-guard-tray").tooltip("CtxGuard — Context Window Monitor");

    if let Some(icon) = icon {
        builder = builder.icon(icon);
    }

    let menu = tauri::menu::MenuBuilder::new(app).build()?;

    builder
        .menu(&menu)
        .on_menu_event(|app, _event| {
            let _ = app;
        })
        .on_tray_icon_event(|tray, event| {
            log::info!("tray icon event received: {:?}", event);
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                ..
            } = event
            {
                let app = tray.app_handle();
                toggle_monitor(app);
            }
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
/// launchd starts the app with a bare PATH, so the installed copy is tried before PATH.
fn ctx_guard_command() -> std::path::PathBuf {
    dirs::home_dir()
        .map(|home| {
            home.join(".claude")
                .join("scripts")
                .join("bin")
                .join("ctx-guard")
        })
        .filter(|path| path.is_file())
        .unwrap_or_else(|| std::path::PathBuf::from("ctx-guard"))
}

async fn run_health_check(app: AppHandle) {
    let output = tokio::process::Command::new(ctx_guard_command())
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
        let _ = window.set_ignore_cursor_events(!interactive);
    }
    Ok(())
}
