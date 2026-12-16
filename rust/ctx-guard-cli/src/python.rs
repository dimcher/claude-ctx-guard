use crate::paths::{executable, expand_home, which};
use crate::run::PYTHON_ENV;
use ctx_guard_common::pyint::py_strip;
use std::env;

#[cfg(windows)]
const PYTHON_NAMES: [&str; 2] = ["python", "python3"];
#[cfg(not(windows))]
const PYTHON_NAMES: [&str; 2] = ["python3", "python"];

/// `recorded_python()`: the interpreter install.sh wrote down, if it still exists and runs.
pub fn recorded_python() -> Option<String> {
    let bytes = std::fs::read(expand_home(".claude/context-guard/python")).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let path = py_strip(&text);
    (!path.is_empty() && executable(path)).then(|| path.to_string())
}

/// What `sys.executable` was for the Python script that handed over, else a `python3` on PATH.
pub fn own_python() -> Option<String> {
    let handed = env::var(PYTHON_ENV)
        .ok()
        .filter(|p| !p.is_empty() && executable(p));
    handed.or_else(|| PYTHON_NAMES.iter().find_map(|name| which(name)))
}

/// `recorded_python() or sys.executable`.
pub fn preferred_python() -> Option<String> {
    recorded_python().or_else(own_python)
}
