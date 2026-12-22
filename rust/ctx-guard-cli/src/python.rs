use crate::paths::{executable, expand_home, which};
use crate::run::{decode_text, PYTHON_ENV};
use ctx_guard_common::pyint::py_strip;
use std::env;
use std::process::{Command, Stdio};

#[cfg(windows)]
const PYTHON_NAMES: [&str; 2] = ["python", "python3"];
#[cfg(not(windows))]
const PYTHON_NAMES: [&str; 2] = ["python3", "python"];

/// `recorded_python()`: the interpreter install.sh wrote down, if it still exists and runs.
pub fn recorded_python() -> Option<String> {
    let bytes = std::fs::read(expand_home(".claude/context-guard/python")).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let path = py_strip(&text);
    (!path.is_empty() && executable(path) && !macos_stub(path)).then(|| path.to_string())
}

/// What `sys.executable` was for the Python script that handed over, else a `python3` on PATH.
pub fn own_python() -> Option<String> {
    let handed = env::var(PYTHON_ENV)
        .ok()
        .filter(|p| !p.is_empty() && executable(p));
    handed.or_else(|| {
        PYTHON_NAMES
            .iter()
            .find_map(|name| which(name).filter(|p| !macos_stub(p)))
    })
}

/// Where macOS keeps the `python3` shim that opens the install dialog without developer tools.
fn stub_path() -> String {
    env::var("CTX_GUARD_MACOS_PYTHON_STUB")
        .ok()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "/usr/bin/python3".to_string())
}

/// `xcode-select -p` fails, or names a folder that is gone; false when xcode-select is absent.
fn developer_tools_missing() -> bool {
    let Some(tool) = which("xcode-select") else {
        return false;
    };
    let output = Command::new(tool)
        .arg("-p")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match output {
        Ok(out) if out.status.success() => {
            !std::path::Path::new(py_strip(&decode_text(&out.stdout))).is_dir()
        }
        _ => true,
    }
}

fn resolved(path: &str) -> String {
    std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string())
}

/// True for the stub: same file as `stub`, and the developer tools check says they are missing.
fn is_stub(path: &str, stub: &str, tools_missing: impl FnOnce() -> bool) -> bool {
    path == stub && tools_missing()
}

pub fn macos_stub(path: &str) -> bool {
    is_stub(
        &resolved(path),
        &resolved(&stub_path()),
        developer_tools_missing,
    )
}

/// `recorded_python() or sys.executable`.
pub fn preferred_python() -> Option<String> {
    recorded_python().or_else(own_python)
}

#[cfg(test)]
mod tests {
    use super::is_stub;

    #[test]
    fn the_stub_without_developer_tools_is_skipped() {
        assert!(is_stub("/usr/bin/python3", "/usr/bin/python3", || true));
    }

    #[test]
    fn the_stub_with_developer_tools_is_kept() {
        assert!(!is_stub("/usr/bin/python3", "/usr/bin/python3", || false));
    }

    #[test]
    fn another_python_is_never_skipped_and_the_check_does_not_run() {
        assert!(!is_stub(
            "/opt/homebrew/bin/python3",
            "/usr/bin/python3",
            || { panic!("tools check must not run") }
        ));
    }
}
