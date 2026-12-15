//! The app version: `git describe` near the install, else a VERSION file, else `unknown`.
use crate::pynum::{Py, Stop};
use crate::pystr::strip;
use crate::textfile::translate_newlines;
use ctx_guard_common::home;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const GIT_TIMEOUT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(5);

/// The folder above the one holding this program, as the Python hook takes the folder above
/// `hooks/`. The invoked path is used rather than the resolved one, as Python's `__file__` is.
fn install_dir() -> Option<PathBuf> {
    let invoked = std::env::args_os().next().map(PathBuf::from)?;
    let absolute = if invoked.is_absolute() {
        invoked
    } else {
        std::env::current_dir().ok()?.join(invoked)
    };
    Some(absolute.parent()?.parent()?.to_path_buf())
}

fn wait_with_timeout(child: &mut Child) -> Option<ExitStatus> {
    let deadline = Instant::now() + GIT_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait().ok()? {
            return Some(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        sleep(POLL);
    }
}

fn git_describe(dir: &Path) -> Option<String> {
    let mut child = Command::new("git")
        .args(["describe", "--tags", "--always"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let status = wait_with_timeout(&mut child)?;
    let mut output = Vec::new();
    child.stdout.take()?.read_to_end(&mut output).ok()?;
    if !status.success() {
        return None;
    }
    let text = translate_newlines(&String::from_utf8(output).ok()?);
    let version = strip(&text);
    (!version.is_empty()).then(|| version.to_string())
}

/// Bytes that are not UTF-8 make the Python hook's read raise, which it does not catch.
fn version_file(dir: &Path) -> Py<Option<String>> {
    let path = dir.join("VERSION");
    if !path.is_file() {
        return Ok(None);
    }
    let Ok(bytes) = fs::read(&path) else {
        return Ok(None);
    };
    let text = String::from_utf8(bytes).map_err(|_| Stop)?;
    Ok(Some(strip(&translate_newlines(&text)).to_string()))
}

pub fn read_version() -> Py<String> {
    let install = install_dir();
    let scripts = home().join(".claude/scripts");
    let candidates = install.iter().chain(std::iter::once(&scripts));
    if let Some(version) = candidates.filter_map(|dir| git_describe(dir)).next() {
        return Ok(version);
    }
    let from_file = match &install {
        Some(dir) => version_file(dir)?,
        None => None,
    };
    Ok(from_file.unwrap_or_else(|| "unknown".to_string()))
}
