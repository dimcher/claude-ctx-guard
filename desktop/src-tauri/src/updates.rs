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

/// Guards against two clicks spawning two downloads and two swap helpers.
static INSTALLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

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
            "Version {tag} is out. Click Update in the popover to install it."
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

/// The tray archive attached to each release for this platform.
#[cfg(target_os = "macos")]
fn asset_name() -> &'static str {
    "ctx-guard-tray-macos.zip"
}

#[cfg(windows)]
fn asset_name() -> &'static str {
    "ctx-guard-tray-windows.zip"
}

#[cfg(not(any(target_os = "macos", windows)))]
fn asset_name() -> &'static str {
    ""
}

/// Pick the download URL for `name` out of a release's assets.
fn find_asset(assets: &[(String, String)], name: &str) -> Option<String> {
    assets
        .iter()
        .find(|(asset_name, _)| asset_name == name)
        .map(|(_, url)| url.clone())
}

fn version_path() -> Option<std::path::PathBuf> {
    crate::proc::home_dir().map(|home| home.join(".claude").join("scripts").join("VERSION"))
}

/// Fetch the latest release with its asset download URLs.
async fn latest_release_assets() -> Option<(String, Vec<(String, String)>)> {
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
    let assets = body
        .get("assets")?
        .as_array()?
        .iter()
        .filter_map(|asset| {
            Some((
                asset.get("name")?.as_str()?.to_string(),
                asset.get("browser_download_url")?.as_str()?.to_string(),
            ))
        })
        .collect();
    Some((tag, assets))
}

async fn download_asset(url: &str, dest: &std::path::Path) -> bool {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .ok();
    let Some(client) = client else { return false };
    let Ok(response) = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "ctx-guard-tray")
        .send()
        .await
    else {
        return false;
    };
    if !response.status().is_success() {
        return false;
    }
    let Ok(bytes) = response.bytes().await else {
        return false;
    };
    std::fs::write(dest, bytes).is_ok()
}

#[cfg(target_os = "macos")]
fn unpack_zip(zip: &std::path::Path, dest: &std::path::Path) -> bool {
    std::process::Command::new("ditto")
        .arg("-x")
        .arg("-k")
        .arg(zip)
        .arg(dest)
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(windows)]
fn unpack_zip(zip: &std::path::Path, dest: &std::path::Path) -> bool {
    let script = format!(
        "Expand-Archive -Force -LiteralPath '{}' -DestinationPath '{}'",
        zip.display(),
        dest.display()
    );
    for shell in ["powershell", "pwsh"] {
        let mut command = std::process::Command::new(shell);
        crate::proc::hide_console(&mut command);
        let ok = command
            .arg("-NoProfile")
            .arg("-Command")
            .arg(&script)
            .status()
            .is_ok_and(|status| status.success());
        if ok {
            return true;
        }
    }
    false
}

#[cfg(not(any(target_os = "macos", windows)))]
fn unpack_zip(_zip: &std::path::Path, _dest: &std::path::Path) -> bool {
    false
}

/// Quote a path for a single-quoted shell string.
fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Hand the swap to a detached helper, then let it replace the running app and
/// restart it. The helper runs after this process exits, so the running binary
/// is never overwritten from under itself. It backs the old bundle up first,
/// verifies the new one before writing VERSION, and restores the backup if
/// the copy or signature check fails.
#[cfg(target_os = "macos")]
fn swap_and_restart(source: &std::path::Path, tag: &str) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(bundle) = exe
        .parent()
        .and_then(|macos| macos.parent())
        .and_then(|contents| contents.parent())
    else {
        return false;
    };
    // Only swap a real .app bundle: a dev build resolves to the source tree
    // itself, and rm -rf on that would delete the checkout.
    if bundle.extension().is_none_or(|ext| ext != "app")
        || !bundle.join("Contents").join("Info.plist").exists()
    {
        return false;
    }
    let Some(version) = version_path() else {
        return false;
    };
    let backup = format!("{}.bak", bundle.display());
    let script = format!(
        "#!/bin/sh\n\
         sleep 1\n\
         pkill -f 'CtxGuard.app/Contents/MacOS/ctx-guard-desktop' 2>/dev/null\n\
         sleep 1\n\
         if [ -d {} ]; then mv {} {}; fi\n\
         if cp -R {} {} && [ -d {}/Contents/MacOS ] && codesign --force --deep --sign - {} 2>/dev/null && codesign --verify {} 2>/dev/null; then\n\
           printf '%s\\n' {} > {}.tmp && mv -f {}.tmp {}\n\
           rm -rf -- {}\n\
           if [ -f \"$HOME/Library/LaunchAgents/com.ctxguard.tray.plist\" ]; then\n\
             launchctl bootstrap \"gui/$(id -u)\" \"$HOME/Library/LaunchAgents/com.ctxguard.tray.plist\" 2>/dev/null || open -a {}\n\
           else\n\
             open -a {}\n\
           fi\n\
         else\n\
           rm -rf -- {}\n\
           if [ -d {} ]; then mv {} {}; fi\n\
           [ -d {} ] && open -a {}\n\
         fi\n",
        sh_quote(&bundle.display().to_string()),
        sh_quote(&bundle.display().to_string()),
        sh_quote(&backup),
        sh_quote(&source.display().to_string()),
        sh_quote(&bundle.display().to_string()),
        sh_quote(&bundle.display().to_string()),
        sh_quote(&bundle.display().to_string()),
        sh_quote(&bundle.display().to_string()),
        sh_quote(tag),
        sh_quote(&version.display().to_string()),
        sh_quote(&version.display().to_string()),
        sh_quote(&version.display().to_string()),
        sh_quote(&backup),
        sh_quote(&bundle.display().to_string()),
        sh_quote(&bundle.display().to_string()),
        sh_quote(&bundle.display().to_string()),
        sh_quote(&backup),
        sh_quote(&backup),
        sh_quote(&bundle.display().to_string()),
        sh_quote(&bundle.display().to_string()),
        sh_quote(&bundle.display().to_string()),
    );
    let script_path = source.with_extension("sh");
    if std::fs::write(&script_path, script).is_err() {
        return false;
    }
    std::process::Command::new("sh")
        .arg(&script_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

#[cfg(windows)]
fn swap_and_restart(source: &std::path::Path, tag: &str) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    // Only swap the installed exe, never a dev build named differently.
    if !exe
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("CtxGuard.exe"))
    {
        return false;
    }
    let Some(version) = version_path() else {
        return false;
    };
    let backup = format!("{}.bak", exe.display());
    let script = format!(
        "Start-Sleep -Seconds 1\n\
         Get-Process -Name 'CtxGuard' -ErrorAction SilentlyContinue | Stop-Process -Force\n\
         Start-Sleep -Seconds 1\n\
         Copy-Item -Force '{}' '{}' -ErrorAction SilentlyContinue\n\
         $ok = $false\n\
         try {{ Copy-Item -Force '{}' '{}' -ErrorAction Stop; $ok = $true }} catch {{}}\n\
         if ($ok) {{\n\
           Set-Content -Path '{}.tmp' -Value '{}'\n\
           Move-Item -Force '{}.tmp' '{}'\n\
           Remove-Item -Force '{}' -ErrorAction SilentlyContinue\n\
         }} elseif (Test-Path '{}') {{\n\
           Copy-Item -Force '{}' '{}'\n\
         }}\n\
         Start-Process '{}'\n",
        exe.display(),
        backup,
        source.display(),
        exe.display(),
        version.display(),
        tag,
        version.display(),
        version.display(),
        backup,
        backup,
        backup,
        exe.display(),
        exe.display(),
    );
    let script_path = source.with_extension("ps1");
    if std::fs::write(&script_path, script).is_err() {
        return false;
    }
    let mut command = std::process::Command::new("powershell");
    crate::proc::hide_console(&mut command);
    command
        .arg("-NoProfile")
        .arg("-ExecutionPolicy")
        .arg("Bypass")
        .arg("-File")
        .arg(&script_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

#[cfg(not(any(target_os = "macos", windows)))]
fn swap_and_restart(_source: &std::path::Path, _tag: &str) -> bool {
    false
}

/// Download the tray archive for the available update, swap it in, and restart.
/// Falls back to opening the release page when anything goes wrong, so a click
/// always does something.
pub fn install_update(app: &AppHandle<Wry>) {
    if INSTALLING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(tag) = available() else {
            INSTALLING.store(false, std::sync::atomic::Ordering::SeqCst);
            return;
        };
        let installed = async {
            let Some((latest, assets)) = latest_release_assets().await else {
                return false;
            };
            if latest != tag {
                return false;
            }
            let Some(url) = find_asset(&assets, asset_name()) else {
                return false;
            };
            let Some(home) = crate::proc::home_dir() else {
                return false;
            };
            let work = home
                .join(".claude")
                .join("context-guard")
                .join(format!("update-{tag}"));
            let _ = std::fs::remove_dir_all(&work);
            if std::fs::create_dir_all(&work).is_err() {
                return false;
            }
            let zip = work.join("tray.zip");
            if !download_asset(&url, &zip).await {
                return false;
            }
            let unpacked = work.join("unpacked");
            if !unpack_zip(&zip, &unpacked) {
                return false;
            }
            let source = if cfg!(target_os = "macos") {
                unpacked.join("CtxGuard.app")
            } else {
                unpacked.join("CtxGuard.exe")
            };
            if !source.exists() {
                return false;
            }
            swap_and_restart(&source, &tag)
        }
        .await;
        INSTALLING.store(false, std::sync::atomic::Ordering::SeqCst);
        if installed {
            set_available(None);
            crate::tray::refresh_menu(&app);
        } else {
            open_release_page();
        }
    });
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

    #[test]
    fn find_asset_picks_the_named_download() {
        let assets = vec![
            (
                "ctx-guard-tray-macos.zip".to_string(),
                "https://example/macos".to_string(),
            ),
            (
                "ctx-guard-tray-windows.zip".to_string(),
                "https://example/windows".to_string(),
            ),
        ];
        assert_eq!(
            find_asset(&assets, "ctx-guard-tray-macos.zip").as_deref(),
            Some("https://example/macos")
        );
        assert_eq!(find_asset(&assets, "ctx-guard-tray-linux.zip"), None);
        assert_eq!(find_asset(&[], "ctx-guard-tray-macos.zip"), None);
    }

    #[test]
    fn sh_quote_escapes_embedded_quotes() {
        assert_eq!(
            sh_quote("/Applications/CtxGuard.app"),
            "'/Applications/CtxGuard.app'"
        );
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
    }
}
