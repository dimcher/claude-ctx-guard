//! Tell the user when a newer release is out, so they can update.
//!
//! The installed version comes from `~/.claude/scripts/VERSION`, which the
//! installer writes on every install. The latest release is read from the
//! GitHub API once at startup and then every six hours. A newer release adds
//! an "Update available" item to the tray menu and fires one native
//! notification per version, so the user is not nagged on every check.

use std::sync::Mutex;
use std::time::Duration;

use tauri::{AppHandle, Wry};
use tauri_plugin_notification::NotificationExt;

const REPO: &str = "dimcher/claude-ctx-guard";
const LATEST_URL: &str = "https://api.github.com/repos/dimcher/claude-ctx-guard/releases/latest";
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);

/// The newest release tag found, e.g. `v0.4.0`. `None` until a check finds one newer
/// than the installed version.
static AVAILABLE: Mutex<Option<String>> = Mutex::new(None);

pub fn available() -> Option<String> {
    AVAILABLE.lock().ok().and_then(|slot| slot.clone())
}

fn set_available(tag: Option<String>) {
    if let Ok(mut slot) = AVAILABLE.lock() {
        *slot = tag;
    }
}

/// The version the installer recorded, e.g. `v0.3.0`. `None` when no version file
/// exists (a dev build, or an install from before version files), in which case
/// there is nothing to compare against and no update is announced.
pub fn current_version() -> Option<String> {
    let home = crate::proc::home_dir()?;
    let text =
        std::fs::read_to_string(home.join(".claude").join("scripts").join("VERSION")).ok()?;
    let first = text.lines().next()?.trim();
    (!first.is_empty()).then(|| first.to_string())
}

fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.strip_prefix('v').unwrap_or(text);
    let text = text.split('-').next()?; // ignore any pre-release suffix
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn is_newer(latest: &str, current: &str) -> bool {
    // Only stable releases are announced: a pre-release tag (v0.4.0-beta.1) is
    // not an update the user should be told about yet.
    if latest.contains('-') {
        return false;
    }
    match (parse_version(latest), parse_version(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

async fn latest_release() -> Option<(String, String)> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .ok()?;
    let response = client
        .get(LATEST_URL)
        .header(reqwest::header::USER_AGENT, "ctx-guard-tray")
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body: serde_json::Value = serde_json::from_str(&response.text().await.ok()?).ok()?;
    let tag = body.get("tag_name")?.as_str()?.to_string();
    let url = body
        .get("html_url")
        .and_then(|value| value.as_str())
        .unwrap_or("https://github.com/dimcher/claude-ctx-guard/releases")
        .to_string();
    Some((tag, url))
}

fn seen_path() -> Option<std::path::PathBuf> {
    crate::proc::home_dir().map(|home| {
        home.join(".claude")
            .join("context-guard")
            .join("update-notified")
    })
}

/// Whether this version was already notified about, so a restart does not repeat it.
fn already_notified(tag: &str) -> bool {
    seen_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .is_some_and(|seen| seen.trim() == tag)
}

fn mark_notified(tag: &str) {
    let Some(path) = seen_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, tag);
}

fn notify(app: &AppHandle<Wry>, tag: &str) -> bool {
    match app
        .notification()
        .builder()
        .title("CtxGuard update available")
        .body(format!(
            "Version {tag} is out. Open the tray menu to update."
        ))
        .show()
    {
        Ok(()) => true,
        Err(error) => {
            log::warn!("Could not show update notification: {error}");
            false
        }
    }
}

async fn check(app: &AppHandle<Wry>) {
    let Some((tag, _url)) = latest_release().await else {
        return;
    };
    let newer = match current_version() {
        // No version file (dev build): nothing to compare, and any stale item goes.
        None => {
            set_available(None);
            crate::tray::refresh_menu(app);
            return;
        }
        // A version file that does not parse (e.g. a bare commit hash from an
        // untagged clone) cannot be compared, so announce the latest release.
        Some(current) => parse_version(&current).is_none() || is_newer(&tag, &current),
    };
    if !newer {
        // Already up to date: drop a stale item left by an earlier check.
        if available().is_some() {
            set_available(None);
            crate::tray::refresh_menu(app);
        }
        return;
    }
    let first_time = !already_notified(&tag);
    set_available(Some(tag.clone()));
    crate::tray::refresh_menu(app);
    if first_time && notify(app, &tag) {
        // Only remember it once shown, so a failed notification retries next check.
        mark_notified(&tag);
    }
}

/// Check once shortly after startup, then every six hours. A failed check
/// (offline, no version file) just waits for the next one.
pub fn start(app: &AppHandle<Wry>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK_DELAY).await;
        loop {
            check(&app).await;
            tokio::time::sleep(CHECK_INTERVAL).await;
        }
    });
}

/// Open the release page for the available update, if any.
pub fn open_release_page() {
    let Some(tag) = available() else {
        return;
    };
    let _ = open::that_detached(format!("https://github.com/{REPO}/releases/tag/{tag}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers_not_strings() {
        assert!(is_newer("v0.10.0", "v0.9.9"));
        assert!(!is_newer("v0.9.9", "v0.10.0"));
        assert!(!is_newer("v0.3.0", "v0.3.0"));
        assert!(is_newer("v1.0.0", "v0.99.99"));
    }

    #[test]
    fn a_leading_v_and_a_pre_release_suffix_are_ignored() {
        assert_eq!(parse_version("v0.3.0"), Some((0, 3, 0)));
        assert_eq!(parse_version("0.3.0"), Some((0, 3, 0)));
        assert_eq!(parse_version("v0.3.0-beta.1"), Some((0, 3, 0)));
    }

    #[test]
    fn pre_releases_are_not_announced() {
        assert!(!is_newer("v0.4.0-beta.1", "v0.3.0"));
        assert!(is_newer("v0.4.0", "v0.3.0"));
    }

    #[test]
    fn unparseable_versions_are_not_newer() {
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("v1"), None);
        assert_eq!(parse_version("v1.2.3.4"), None);
        assert_eq!(parse_version("latest"), None);
        assert!(!is_newer("v0.4.0", "unknown"));
        assert!(!is_newer("unknown", "v0.3.0"));
    }
}
