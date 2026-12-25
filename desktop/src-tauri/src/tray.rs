use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Wry};

use crate::server;

/// What the last session check showed: whether the tray is awake and how many sessions are open
/// (`None` until a check could tell), kept so the menu toggle can redraw the icon at once.
static LAST_CHECK: Mutex<(bool, Option<usize>)> = Mutex::new((true, None));

/// Keep the icon's tooltip, count and visibility (when hiding is opted in) in step
/// with whether the tray is awake (a Claude Code session is open).
pub fn show_mode(handle: &AppHandle<Wry>, awake: bool, count: Option<usize>) {
    store_check((awake, count));
    let target = handle.clone();
    let _ = handle.run_on_main_thread(move || apply_latest_state(&target));
    refresh_menu(handle);
}

fn last_check() -> (bool, Option<usize>) {
    LAST_CHECK.lock().map(|last| *last).unwrap_or((true, None))
}

fn store_check(check: (bool, Option<usize>)) {
    if let Ok(mut last) = LAST_CHECK.lock() {
        *last = check;
    }
}

/// Never call this while holding a lock: the tray setters wait for the main thread.
fn apply_latest_state(handle: &AppHandle<Wry>) {
    apply_session_state(handle, last_check());
}

fn apply_session_state(handle: &AppHandle<Wry>, (has_sessions, count): (bool, Option<usize>)) {
    let Some(tray) = handle.tray_by_id(TRAY_ID) else {
        return;
    };
    let (title, tooltip) = count_display(
        has_sessions,
        count,
        session_count_shown(),
        cfg!(target_os = "macos"),
    );
    let _ = tray.set_visible(icon_visible(has_sessions, hide_when_idle()));
    let _ = tray.set_tooltip(Some(tooltip));
    let _ = tray.set_title(title);
}

/// The icon title and tooltip: the count is the title on macOS and in the tooltip elsewhere,
/// and neither shows it when the user turned it off.
fn count_display(
    has_sessions: bool,
    count: Option<usize>,
    count_on: bool,
    macos: bool,
) -> (Option<String>, String) {
    let shown = count.filter(|_| count_on);
    let title = shown
        .filter(|_| macos)
        .and_then(|count| title_for(Some(count)));
    let tooltip_count = shown.filter(|_| !macos);
    (title, tooltip_for(has_sessions, tooltip_count))
}

fn icon_visible(has_sessions: bool, hide_when_idle: bool) -> bool {
    has_sessions || !hide_when_idle
}

/// The number beside the menu bar icon; nothing for zero or when no check could tell yet.
fn title_for(count: Option<usize>) -> Option<String> {
    count
        .filter(|count| *count > 0)
        .map(|count| count.to_string())
}

fn tooltip_for(has_sessions: bool, count: Option<usize>) -> String {
    match count.filter(|count| *count > 0) {
        Some(1) => "CtxGuard — watching 1 open Claude Code session".to_string(),
        Some(count) => format!("CtxGuard — watching {} open Claude Code sessions", count),
        None if has_sessions => "CtxGuard — watching open Claude Code sessions".to_string(),
        None => "CtxGuard — no open Claude Code sessions".to_string(),
    }
}

fn context_guard_file(name: &str) -> Option<std::path::PathBuf> {
    crate::proc::home_dir().map(|home| home.join(".claude").join("context-guard").join(name))
}

/// Hiding the icon while no session is open is opt-in: it is turned on by
/// creating `~/.claude/context-guard/tray-hide-when-idle`.
fn hide_when_idle() -> bool {
    context_guard_file("tray-hide-when-idle").is_some_and(|path| path.is_file())
}

/// File in `~/.claude/context-guard` whose presence turns the session count off.
const HIDE_COUNT_MARKER: &str = "tray-hide-session-count";

fn session_count_shown() -> bool {
    context_guard_file(HIDE_COUNT_MARKER).is_none_or(|path| !path.is_file())
}

fn set_session_count_marker(path: &std::path::Path, shown: bool) -> std::io::Result<()> {
    if shown {
        server::remove_marker(path)
    } else {
        server::write_marker(path)
    }
}

fn toggle_session_count(handle: &AppHandle<Wry>) {
    let Some(path) = context_guard_file(HIDE_COUNT_MARKER) else {
        return;
    };
    if let Err(error) = set_session_count_marker(&path, !session_count_shown()) {
        log::warn!("Could not update {}: {}", path.display(), error);
    }
    sync_count_tick();
    apply_latest_state(handle);
}

static COUNT_ITEM: Mutex<Option<tauri::menu::CheckMenuItem<Wry>>> = Mutex::new(None);

fn sync_count_tick() {
    let item = COUNT_ITEM.lock().ok().and_then(|item| item.clone());
    if let Some(item) = item {
        let _ = item.set_checked(session_count_shown());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_full_session_id_is_passed_to_ctx_guard() {
        assert!(is_session_id("063cb4e5-fe55-4cf7-90d0-2093a7333b16"));
        assert!(!is_session_id("063c"));
        assert!(!is_session_id("063cb4e5-fe55-4cf7-90d0-2093a7333b1; rm"));
        assert!(!is_session_id("--session"));
    }

    #[test]
    fn the_icon_stays_visible_when_idle_by_default() {
        assert!(icon_visible(false, false));
    }

    #[test]
    fn the_icon_hides_when_idle_only_when_opted_in() {
        assert!(!icon_visible(false, true));
        assert!(icon_visible(true, true));
    }

    const SCREEN: Area = Area {
        x: 0.0,
        y: 0.0,
        w: 3024.0,
        h: 1964.0,
    };

    const PANEL: (f64, f64) = (600.0, 680.0);

    #[test]
    fn the_panel_is_centred_under_the_icon() {
        let icon = Area {
            x: 2000.0,
            y: 0.0,
            w: 44.0,
            h: 48.0,
        };
        assert_eq!(panel_origin(icon, SCREEN, PANEL, 2.0), (1722.0, 60.0));
    }

    #[test]
    fn the_panel_stays_on_screen_near_the_right_edge() {
        let icon = Area {
            x: 2980.0,
            y: 0.0,
            w: 44.0,
            h: 48.0,
        };
        assert_eq!(
            panel_origin(icon, SCREEN, PANEL, 2.0).0,
            3024.0 - 600.0 - 16.0
        );
    }

    #[test]
    fn the_panel_opens_above_an_icon_in_the_lower_half_of_the_screen() {
        let screen = Area {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        let icon = Area {
            x: 1800.0,
            y: 1040.0,
            w: 24.0,
            h: 40.0,
        };
        let (x, y) = panel_origin(icon, screen, (300.0, 340.0), 1.0);
        assert_eq!(y, 1040.0 - 340.0 - PANEL_GAP);
        assert_eq!(x, 1920.0 - 300.0 - PANEL_MARGIN);
    }

    #[test]
    fn the_panel_never_leaves_the_screen_vertically() {
        let short = Area {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 400.0,
        };
        let low_icon = Area {
            x: 700.0,
            y: 360.0,
            w: 24.0,
            h: 40.0,
        };
        let (_, y) = panel_origin(low_icon, short, (300.0, 390.0), 1.0);
        assert_eq!(y, PANEL_MARGIN);
    }

    #[test]
    fn the_panel_opens_on_the_screen_that_holds_the_icon() {
        let left_screen = Area {
            x: -1920.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        let icon = Area {
            x: -40.0,
            y: 0.0,
            w: 22.0,
            h: 24.0,
        };
        let (x, _) = panel_origin(icon, left_screen, (300.0, 340.0), 1.0);
        assert!(x >= -1920.0 && x + 300.0 <= 0.0);
    }

    #[test]
    fn only_the_release_of_a_left_click_toggles_the_panel() {
        let click = |button, button_state| TrayIconEvent::Click {
            id: tauri::tray::TrayIconId::new("t"),
            position: tauri::PhysicalPosition::new(0.0, 0.0),
            rect: tauri::Rect::default(),
            button,
            button_state,
        };
        assert!(is_left_click_release(&click(MouseButton::Left, MouseButtonState::Up)).is_some());
        assert!(is_left_click_release(&click(MouseButton::Left, MouseButtonState::Down)).is_none());
        assert!(is_left_click_release(&click(MouseButton::Right, MouseButtonState::Up)).is_none());
    }

    #[test]
    fn the_menu_offers_start_only_while_the_dashboard_is_stopped() {
        assert_eq!(toggle_label(true), "Start Dashboard");
        assert_eq!(toggle_label(false), "Stop Dashboard");
    }

    #[test]
    fn the_menu_item_ids_are_all_different() {
        let ids = [
            MENU_OPEN_DASHBOARD,
            MENU_RESTART_DASHBOARD,
            MENU_TOGGLE_DASHBOARD,
            MENU_SHOW_COUNT,
            MENU_QUIT,
        ];
        let unique: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len());
    }

    #[test]
    fn windows_never_runs_the_script_without_a_recorded_python() {
        let dir = std::env::temp_dir().join(format!("ctxguard-nopy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ctx-guard"), "").unwrap();
        let none = windows_invocation(&dir, || None);
        assert_eq!(none, [std::ffi::OsString::from("ctx-guard-cli.exe")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn windows_runs_the_compiled_cli_before_the_python_script() {
        let dir = std::env::temp_dir().join(format!("ctxguard-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ctx-guard"), "").unwrap();
        let with_script = windows_invocation(&dir, || Some("py.exe".to_string()));
        assert_eq!(
            with_script,
            [
                std::ffi::OsString::from("py.exe"),
                dir.join("ctx-guard").into()
            ]
        );
        std::fs::write(dir.join("ctx-guard-cli.exe"), "").unwrap();
        let with_exe = windows_invocation(&dir, || Some("py.exe".to_string()));
        assert_eq!(
            with_exe,
            [std::ffi::OsString::from(dir.join("ctx-guard-cli.exe"))]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_tooltip_says_whether_sessions_are_open() {
        assert!(tooltip_for(true, None).contains("watching"));
        assert!(tooltip_for(false, None).contains("no open"));
        assert!(tooltip_for(false, Some(0)).contains("no open"));
    }

    #[test]
    fn the_tooltip_gives_the_count_when_there_is_one() {
        assert_eq!(
            tooltip_for(true, Some(1)),
            "CtxGuard — watching 1 open Claude Code session"
        );
        assert_eq!(
            tooltip_for(true, Some(3)),
            "CtxGuard — watching 3 open Claude Code sessions"
        );
    }

    const OFF_MACOS: bool = false;
    const ON_MACOS: bool = true;

    #[test]
    fn on_macos_the_count_is_the_title_and_the_tooltip_stays_plain() {
        let (title, tooltip) = count_display(true, Some(3), true, ON_MACOS);
        assert_eq!(title, Some("3".to_string()));
        assert_eq!(tooltip, "CtxGuard — watching open Claude Code sessions");
    }

    #[test]
    fn off_macos_the_count_is_in_the_tooltip_and_there_is_no_title() {
        let (title, tooltip) = count_display(true, Some(3), true, OFF_MACOS);
        assert_eq!(title, None);
        assert_eq!(tooltip, "CtxGuard — watching 3 open Claude Code sessions");
        let (_, one) = count_display(true, Some(1), true, OFF_MACOS);
        assert_eq!(one, "CtxGuard — watching 1 open Claude Code session");
    }

    #[test]
    fn turned_off_gives_no_title_and_the_plain_tooltip() {
        for macos in [ON_MACOS, OFF_MACOS] {
            let (title, tooltip) = count_display(true, Some(3), false, macos);
            assert_eq!(title, None);
            assert_eq!(tooltip, "CtxGuard — watching open Claude Code sessions");
        }
    }

    #[test]
    fn zero_or_unknown_gives_no_title_and_the_idle_tooltip() {
        for macos in [ON_MACOS, OFF_MACOS] {
            for count in [Some(0), None] {
                let (title, tooltip) = count_display(false, count, true, macos);
                assert_eq!(title, None);
                assert_eq!(tooltip, "CtxGuard — no open Claude Code sessions");
            }
        }
    }

    #[test]
    fn an_unsure_check_while_awake_shows_no_number_beside_the_icon() {
        let (title, tooltip) = count_display(true, None, true, ON_MACOS);
        assert_eq!(title, None);
        assert_eq!(tooltip, "CtxGuard — watching open Claude Code sessions");
    }

    #[test]
    fn the_title_is_the_count_and_empty_for_zero_or_unknown() {
        assert_eq!(title_for(Some(3)), Some("3".to_string()));
        assert_eq!(title_for(Some(12)), Some("12".to_string()));
        assert_eq!(title_for(Some(0)), None);
        assert_eq!(title_for(None), None);
    }

    #[test]
    fn the_count_marker_turns_the_count_off_and_removing_it_turns_it_on() {
        let dir = std::env::temp_dir().join(format!("ctxguard-count-{}", std::process::id()));
        let marker = dir.join("tray-hide-session-count");
        set_session_count_marker(&marker, false).unwrap();
        assert!(marker.is_file());
        set_session_count_marker(&marker, true).unwrap();
        assert!(!marker.exists());
        set_session_count_marker(&marker, true).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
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

/// Shared helper: trigger /compact via iTerm2 (macOS) or the newest session's terminal (Windows).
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
        // Windows: compact the newest session through the same path the panel uses.
        let dir = std::path::Path::new(&std::env::var("USERPROFILE").unwrap_or_default())
            .join(".claude/sessions");
        let newest = std::fs::read_dir(&dir)
            .ok()
            .and_then(|entries| {
                entries
                    .flatten()
                    .filter_map(|entry| Some(entry.path()))
                    .filter(|path| path.extension().map_or(false, |ext| ext == "json"))
                    .max_by_key(|path| path.metadata().and_then(|meta| meta.modified()).ok())
            })
            .ok_or("No session found")?;
        let text = std::fs::read_to_string(&newest).map_err(|e| e.to_string())?;
        let session_id = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|value| {
                value
                    .get("sessionId")
                    .and_then(|id| id.as_str())
                    .map(str::to_string)
            })
            .ok_or("No session id in the newest session file")?;
        let output = ctx_guard_command(&["compact-session", &session_id])
            .output()
            .await
            .map_err(|e| format!("Failed to run ctx-guard: {e}"))?;
        if output.status.success() {
            Ok("Sent /compact".to_string())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
        }
    }
}

const PANEL_LABEL: &str = "monitor";
const PANEL_WIDTH: f64 = 300.0;
const PANEL_HEIGHT: f64 = 340.0;
const PANEL_GAP: f64 = 6.0;
const PANEL_MARGIN: f64 = 8.0;
/// A click on the icon while the panel is open first takes focus away from the
/// panel, which hides it; the click that follows must not open it again.
const REOPEN_GUARD: Duration = Duration::from_millis(400);

static LAST_BLUR_HIDE: Mutex<Option<Instant>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn panel_x(icon: Area, screen: Area, panel_w: f64, scale: f64) -> f64 {
    let margin = PANEL_MARGIN * scale;
    let centred = icon.x + icon.w / 2.0 - panel_w / 2.0;
    let left = screen.x + margin;
    let right = (screen.x + screen.w - panel_w - margin).max(left);
    centred.clamp(left, right)
}

fn icon_in_lower_half(icon: Area, screen: Area) -> bool {
    icon.y + icon.h / 2.0 > screen.y + screen.h / 2.0
}

fn panel_y(icon: Area, screen: Area, panel_h: f64, scale: f64) -> f64 {
    let (margin, gap) = (PANEL_MARGIN * scale, PANEL_GAP * scale);
    let wanted = if icon_in_lower_half(icon, screen) {
        icon.y - panel_h - gap
    } else {
        icon.y + icon.h + gap
    };
    let top = screen.y + margin;
    let bottom = (screen.y + screen.h - panel_h - margin).max(top);
    wanted.clamp(top, bottom)
}

/// Top-left corner for the panel (`panel` is its width and height): centred on the icon,
/// below it when the icon is in the upper half of its screen (macOS menu bar), above it when
/// the icon is in the lower half (Windows taskbar), and kept inside the screen.
fn panel_origin(icon: Area, screen: Area, panel: (f64, f64), scale: f64) -> (f64, f64) {
    (
        panel_x(icon, screen, panel.0, scale),
        panel_y(icon, screen, panel.1, scale),
    )
}

fn icon_area(rect: &tauri::Rect) -> Area {
    let position = rect.position.to_physical::<f64>(1.0);
    let size = rect.size.to_physical::<f64>(1.0);
    Area {
        x: position.x,
        y: position.y,
        w: size.width,
        h: size.height,
    }
}

fn monitor_area(monitor: &tauri::Monitor) -> Area {
    let position = monitor.position();
    let size = monitor.size();
    Area {
        x: f64::from(position.x),
        y: f64::from(position.y),
        w: f64::from(size.width),
        h: f64::from(size.height),
    }
}

fn contains(area: Area, x: f64, y: f64) -> bool {
    x >= area.x && x < area.x + area.w && y >= area.y && y < area.y + area.h
}

fn monitor_under(app: &AppHandle<Wry>, icon: Area) -> Option<tauri::Monitor> {
    let (x, y) = (icon.x + icon.w / 2.0, icon.y + icon.h / 2.0);
    app.available_monitors()
        .ok()?
        .into_iter()
        .find(|m| contains(monitor_area(m), x, y))
}

fn panel_height(window: &tauri::WebviewWindow<Wry>, scale: f64) -> f64 {
    match (window.outer_size(), window.scale_factor()) {
        (Ok(size), Ok(own)) if own > 0.0 && size.height > 0 => f64::from(size.height) / own * scale,
        _ => PANEL_HEIGHT * scale,
    }
}

/// Works in the pixels of the screen that holds the icon and sets a logical
/// position, so a panel last shown on a screen with another scale lands right.
fn place_panel(app: &AppHandle<Wry>, window: &tauri::WebviewWindow<Wry>, rect: &tauri::Rect) {
    let icon = icon_area(rect);
    let Some(monitor) = monitor_under(app, icon) else {
        return;
    };
    let scale = monitor.scale_factor();
    let panel = (PANEL_WIDTH * scale, panel_height(window, scale));
    let (x, y) = panel_origin(icon, monitor_area(&monitor), panel, scale);
    let _ = window.set_position(tauri::LogicalPosition::new(x / scale, y / scale));
}

fn just_hidden_by_blur() -> bool {
    LAST_BLUR_HIDE
        .lock()
        .ok()
        .and_then(|last| *last)
        .is_some_and(|at| at.elapsed() < REOPEN_GUARD)
}

fn show_panel(app: &AppHandle<Wry>, window: &tauri::WebviewWindow<Wry>, rect: &tauri::Rect) {
    crate::wake::spawn_dashboard_on_demand(app);
    place_panel(app, window, rect);
    let _ = window.show();
    let _ = window.set_focus();
    let _ = window.emit("panel-shown", ());
}

/// Open the panel under the icon, or close it when it is already open.
fn toggle_panel(app: &AppHandle<Wry>, rect: &tauri::Rect) {
    let Some(window) = app.get_webview_window(PANEL_LABEL) else {
        return;
    };
    if window.is_visible().unwrap_or(false) {
        let _ = window.hide();
    } else if !just_hidden_by_blur() {
        show_panel(app, &window, rect);
    }
}

/// Close the panel when it loses focus, like a menu bar popover.
pub fn hide_panel_on_blur(app: &AppHandle<Wry>) {
    let Some(window) = app.get_webview_window(PANEL_LABEL) else {
        return;
    };
    let panel = window.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::Focused(false) = event {
            if let Ok(mut last) = LAST_BLUR_HIDE.lock() {
                *last = Some(Instant::now());
            }
            let _ = panel.hide();
        }
    });
}

fn is_left_click_release(event: &TrayIconEvent) -> Option<tauri::Rect> {
    match event {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            rect,
            ..
        } => Some(*rect),
        _ => None,
    }
}

fn toggle_label(stopped: bool) -> &'static str {
    if stopped {
        "Start Dashboard"
    } else {
        "Stop Dashboard"
    }
}

/// What the menu's Stop/Start item says now, so the menu is only rebuilt when that changes.
static MENU_SHOWS_STOPPED: AtomicBool = AtomicBool::new(false);
/// Whether the menu currently shows the "Update available" item.
static MENU_SHOWS_UPDATE: AtomicBool = AtomicBool::new(false);

fn build_menu(app: &AppHandle<Wry>) -> tauri::Result<tauri::menu::Menu<Wry>> {
    let stopped = server::stopped_on_purpose();
    MENU_SHOWS_STOPPED.store(stopped, Ordering::Relaxed);
    let show_count =
        tauri::menu::CheckMenuItemBuilder::with_id(MENU_SHOW_COUNT, "Show session count")
            .checked(session_count_shown())
            .build(app)?;
    if let Ok(mut item) = COUNT_ITEM.lock() {
        *item = Some(show_count.clone());
    }
    let mut builder = tauri::menu::MenuBuilder::new(app)
        .text(MENU_OPEN_DASHBOARD, "Open Dashboard")
        .text(MENU_RESTART_DASHBOARD, "Restart Dashboard")
        .text(MENU_TOGGLE_DASHBOARD, toggle_label(stopped))
        .separator()
        .item(&show_count);
    if let Some(tag) = crate::updates::available() {
        MENU_SHOWS_UPDATE.store(true, Ordering::Relaxed);
        builder = builder
            .separator()
            .text(MENU_UPDATE, format!("Update available: {tag}"));
    } else {
        MENU_SHOWS_UPDATE.store(false, Ordering::Relaxed);
    }
    builder.separator().text(MENU_QUIT, "Quit CtxGuard").build()
}

/// Rebuild the menu so "Stop Dashboard" / "Start Dashboard" matches the stop marker
/// and the "Update available" item matches the latest release check.
pub fn refresh_menu(app: &AppHandle<Wry>) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    if MENU_SHOWS_STOPPED.load(Ordering::Relaxed) == server::stopped_on_purpose()
        && MENU_SHOWS_UPDATE.load(Ordering::Relaxed) == crate::updates::available().is_some()
    {
        return;
    }
    if let Ok(menu) = build_menu(app) {
        let _ = tray.set_menu(Some(menu));
    }
}

async fn restart_and_refresh(app: &AppHandle<Wry>) -> Result<(), String> {
    let result = server::restart_dashboard_on_purpose().await;
    refresh_menu(app);
    result
}

async fn toggle_and_refresh(app: &AppHandle<Wry>) {
    let result = if server::stopped_on_purpose() {
        server::start_dashboard_on_purpose().await
    } else {
        server::stop_dashboard_on_purpose().await
    };
    if let Err(error) = result {
        log::error!("Could not change the dashboard: {}", error);
    }
    refresh_menu(app);
}

const TRAY_ID: &str = "ctx-guard-tray";
const MENU_OPEN_DASHBOARD: &str = "open-dashboard";
const MENU_RESTART_DASHBOARD: &str = "restart-dashboard";
const MENU_TOGGLE_DASHBOARD: &str = "toggle-dashboard";
const MENU_SHOW_COUNT: &str = "show-session-count";
const MENU_UPDATE: &str = "update-available";
const MENU_QUIT: &str = "quit";

fn on_menu(app: &AppHandle<Wry>, id: &str) {
    match id {
        MENU_OPEN_DASHBOARD => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                crate::wake::dashboard_on_demand(&app).await;
                let _ = open::that_detached("http://localhost:8765");
            });
        }
        MENU_RESTART_DASHBOARD => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) = restart_and_refresh(&app).await {
                    log::error!("Could not restart the dashboard: {}", error);
                }
            });
        }
        MENU_TOGGLE_DASHBOARD => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move { toggle_and_refresh(&app).await });
        }
        MENU_SHOW_COUNT => toggle_session_count(app),
        MENU_UPDATE => crate::updates::install_update(app),
        MENU_QUIT => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                server::stop_dashboard_server().await;
                app.exit(0);
            });
        }
        _ => {}
    }
}

/// A template image lets macOS draw the icon white on a dark menu bar and black on a light one.
#[cfg(target_os = "macos")]
fn with_tray_icon(builder: TrayIconBuilder<Wry>, app: &AppHandle<Wry>) -> TrayIconBuilder<Wry> {
    match tauri::image::Image::from_bytes(include_bytes!("../icons/tray-template.png")) {
        Ok(icon) => builder.icon_templated(icon),
        Err(_) => with_window_icon(builder, app),
    }
}

/// Windows has no template recoloring, so use the white version of the same
/// shield: visible on the dark taskbar, like the macOS icon on a dark menu bar.
#[cfg(not(target_os = "macos"))]
fn with_tray_icon(builder: TrayIconBuilder<Wry>, app: &AppHandle<Wry>) -> TrayIconBuilder<Wry> {
    match tauri::image::Image::from_bytes(include_bytes!("../icons/tray-template-white.png")) {
        Ok(icon) => builder.icon(icon),
        Err(_) => with_window_icon(builder, app),
    }
}

fn with_window_icon(builder: TrayIconBuilder<Wry>, app: &AppHandle<Wry>) -> TrayIconBuilder<Wry> {
    match app.default_window_icon().cloned() {
        Some(icon) => builder.icon(icon),
        None => builder,
    }
}

/// Left click opens the panel; right click shows a short menu.
pub fn setup_tray(app: &AppHandle<Wry>) -> Result<(), Box<dyn std::error::Error>> {
    let builder = TrayIconBuilder::with_id(TRAY_ID).tooltip("CtxGuard — Context Window Monitor");
    with_tray_icon(builder, app)
        .menu(&build_menu(app)?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| on_menu(app, event.id().as_ref()))
        .on_tray_icon_event(|tray, event| {
            if let Some(rect) = is_left_click_release(&event) {
                toggle_panel(tray.app_handle(), &rect);
            }
        })
        .build(app)?;
    hide_panel_on_blur(app);
    Ok(())
}

fn cli_override() -> Option<std::ffi::OsString> {
    std::env::var_os("CTX_GUARD_CLI").filter(|p| !p.is_empty())
}

fn installed_bin_dir() -> Option<std::path::PathBuf> {
    crate::proc::home_dir().map(|home| home.join(".claude").join("scripts").join("bin"))
}

/// The program and its leading arguments that run the installed `ctx-guard`.
/// launchd starts the app with a bare PATH, so the installed copy is tried before PATH.
#[cfg(not(windows))]
fn ctx_guard_invocation() -> Vec<std::ffi::OsString> {
    let installed = installed_bin_dir()
        .map(|dir| dir.join("ctx-guard"))
        .filter(|path| path.is_file());
    vec![installed.map_or_else(|| "ctx-guard".into(), Into::into)]
}

/// Windows cannot run the extensionless `ctx-guard` script itself: the compiled
/// `ctx-guard-cli.exe` is preferred, else the recorded Python runs the script.
#[cfg(windows)]
fn ctx_guard_invocation() -> Vec<std::ffi::OsString> {
    match installed_bin_dir() {
        Some(dir) => windows_invocation(&dir, server::real_python),
        None => vec!["ctx-guard-cli.exe".into()],
    }
}

#[cfg(any(windows, test))]
fn windows_invocation(
    bin_dir: &std::path::Path,
    recorded_python: impl FnOnce() -> Option<String>,
) -> Vec<std::ffi::OsString> {
    let compiled = bin_dir.join("ctx-guard-cli.exe");
    let script = bin_dir.join("ctx-guard");
    if compiled.is_file() {
        return vec![compiled.into()];
    }
    match recorded_python().filter(|_| script.is_file()) {
        Some(python) => vec![python.into(), script.into()],
        None => vec!["ctx-guard-cli.exe".into()],
    }
}

fn ctx_guard_command(args: &[&str]) -> tokio::process::Command {
    let mut parts = cli_override()
        .map(|program| vec![program])
        .unwrap_or_else(ctx_guard_invocation)
        .into_iter();
    let program = parts.next().unwrap_or_else(|| "ctx-guard".into());
    let mut command = tokio::process::Command::new(program);
    crate::proc::hide_console_async(command.args(parts).args(args));
    command
}

fn health_text(output: std::io::Result<std::process::Output>) -> String {
    match output {
        Ok(o) if !o.stdout.is_empty() => String::from_utf8_lossy(&o.stdout).to_string(),
        Ok(o) => format!(
            "Health check finished with warnings:\n{}",
            String::from_utf8_lossy(&o.stderr)
        ),
        Err(e) => format!("Could not run the health check: {}", e),
    }
}

fn is_session_id(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    let sizes = [8, 4, 4, 4, 12];
    groups.len() == sizes.len()
        && groups.iter().zip(sizes).all(|(group, size)| {
            group.len() == size && group.chars().all(|c| c.is_ascii_hexdigit())
        })
}

fn compact_reply(output: std::io::Result<std::process::Output>) -> Result<String, String> {
    let output = output.map_err(|e| format!("Could not run ctx-guard: {}", e))?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let text = if text.is_empty() {
        String::from_utf8_lossy(&output.stderr).trim().to_string()
    } else {
        text
    };
    if output.status.success() {
        Ok(text)
    } else {
        Err(text)
    }
}

/// Tauri command: type /compact into one session's iTerm2 tab, after the same screen checks idle-compact uses.
#[tauri::command]
pub async fn cmd_compact_session(session_id: String) -> Result<String, String> {
    if !is_session_id(&session_id) {
        return Err("Not a session id".to_string());
    }
    let output = ctx_guard_command(&["compact-session", &session_id])
        .output()
        .await;
    compact_reply(output)
}

/// Tauri command: run `ctx-guard health` and hand the text back to the panel.
#[tauri::command]
pub async fn cmd_health_check() -> Result<String, String> {
    let output = ctx_guard_command(&["health"]).output().await;
    Ok(health_text(output))
}

/// Tauri command: today's stats and timeline for the panel, plus the newest
/// release tag when one is newer than the installed version.
#[tauri::command]
pub async fn cmd_panel_data() -> Result<serde_json::Value, String> {
    let mut data = server::panel_data().await?;
    data["update"] = match crate::updates::available() {
        Some(tag) => serde_json::json!({
            "tag": tag,
            "url": format!("https://github.com/dimcher/claude-ctx-guard/releases/tag/{tag}"),
        }),
        None => serde_json::Value::Null,
    };
    Ok(data)
}

/// Tauri command: download and install the available update (the panel's banner).
#[tauri::command]
pub fn cmd_open_update(app: AppHandle<Wry>) {
    crate::updates::install_update(&app);
}

/// Tauri command: restart the dashboard server and return once it answers (the panel's Restart button).
#[tauri::command]
pub async fn cmd_restart_dashboard(app: AppHandle) -> Result<(), String> {
    restart_and_refresh(&app).await
}

/// Tauri command: close the panel (Esc).
#[tauri::command]
pub fn cmd_hide_panel(app: AppHandle) {
    if let Some(window) = app.get_webview_window(PANEL_LABEL) {
        let _ = window.hide();
    }
}
