use crate::run::run_ok;
use std::env;

#[cfg(unix)]
const LIST_SEPARATOR: char = ':';
#[cfg(not(unix))]
const LIST_SEPARATOR: char = ';';

/// The commands in `BROWSER`, in the order `webbrowser` tries them.
fn user_browsers() -> Vec<String> {
    env::var("BROWSER")
        .map(|value| {
            value
                .split(LIST_SEPARATOR)
                .filter(|entry| !entry.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn system_browser(url: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let script = format!("open location \"{}\"", url.replace('"', "%22"));
    let Ok(mut child) = Command::new("/usr/bin/osascript")
        .stdin(Stdio::piped())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(script.as_bytes());
    }
    child.wait().map(|status| status.success()).unwrap_or(false)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn system_browser(url: &str) -> bool {
    run_ok(&["xdg-open".to_string(), url.to_string()])
}

#[cfg(windows)]
fn system_browser(url: &str) -> bool {
    let argv = ["cmd", "/c", "start", "", url].map(String::from);
    run_ok(&argv)
}

/// `webbrowser.open(url)`: each `BROWSER` command with the URL, then the system's own opener.
pub fn open(url: &str) {
    for browser in user_browsers() {
        if run_ok(&[browser, url.to_string()]) {
            return;
        }
    }
    system_browser(url);
}
