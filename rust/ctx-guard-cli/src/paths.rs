use std::env;
use std::path::Path;

/// `os.path.expanduser("~/" + rest)`: `HOME` without its trailing `/`, then the rest.
pub fn expand_home(rest: &str) -> String {
    let home = ctx_guard_common::home();
    let home = home.to_string_lossy();
    format!("{}/{rest}", home.trim_end_matches('/'))
}

/// `os.path.join(a, b, ...)` with POSIX rules: an absolute part starts over.
pub fn join(parts: &[&str]) -> String {
    let mut out = String::new();
    for part in parts {
        if part.starts_with('/') || out.is_empty() {
            out = part.to_string();
        } else if out.ends_with('/') {
            out.push_str(part);
        } else {
            out.push('/');
            out.push_str(part);
        }
    }
    out
}

/// `os.path.dirname`.
pub fn dirname(path: &str) -> String {
    let Some(at) = path.rfind('/') else {
        return String::new();
    };
    let head = &path[..=at];
    if head.chars().all(|c| c == '/') {
        head.to_string()
    } else {
        head.trim_end_matches('/').to_string()
    }
}

fn leading_slashes(path: &str) -> &'static str {
    if path.starts_with("//") && !path.starts_with("///") {
        "//"
    } else if path.starts_with('/') {
        "/"
    } else {
        ""
    }
}

/// `os.path.normpath`: `.` and `..` worked out on the text alone.
pub fn normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".into();
    }
    let lead = leading_slashes(path);
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if lead.is_empty() && parts.last().map_or(true, |p| *p == "..") => {
                parts.push(part)
            }
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    let text = format!("{lead}{}", parts.join("/"));
    if text.is_empty() {
        ".".into()
    } else {
        text
    }
}

/// `os.path.abspath`.
pub fn abspath(path: &str) -> String {
    if path.starts_with('/') {
        return normpath(path);
    }
    let cwd = env::current_dir().unwrap_or_default();
    normpath(&join(&[&cwd.to_string_lossy(), path]))
}

/// `os.path.realpath`, falling back to the plain absolute path when it cannot be resolved.
pub fn realpath(path: &str) -> String {
    match std::fs::canonicalize(path) {
        Ok(real) => real.to_string_lossy().into_owned(),
        Err(_) => abspath(path),
    }
}

pub fn is_file(path: &str) -> bool {
    Path::new(path).is_file()
}

pub fn is_dir(path: &str) -> bool {
    Path::new(path).is_dir()
}

#[cfg(unix)]
fn access(path: &str, mode: libc::c_int) -> bool {
    let Ok(text) = std::ffi::CString::new(path) else {
        return false;
    };
    unsafe { libc::access(text.as_ptr(), mode) == 0 }
}

/// `os.access(path, os.X_OK)`.
#[cfg(unix)]
pub fn executable(path: &str) -> bool {
    access(path, libc::X_OK)
}

/// `os.access(path, os.X_OK | os.R_OK)`.
#[cfg(unix)]
pub fn readable_executable(path: &str) -> bool {
    access(path, libc::X_OK | libc::R_OK)
}

#[cfg(not(unix))]
pub fn executable(path: &str) -> bool {
    Path::new(path).exists()
}

#[cfg(not(unix))]
pub fn readable_executable(path: &str) -> bool {
    Path::new(path).exists()
}

/// A file that `os.path.isfile` and `os.access(X_OK)` both accept.
pub fn runnable_file(path: &str) -> bool {
    is_file(path) && executable(path)
}

const DEFAULT_PATH: &str = "/bin:/usr/bin";

fn search_dirs() -> Option<Vec<String>> {
    let path = match env::var_os("PATH") {
        Some(value) => value.to_string_lossy().into_owned(),
        None => DEFAULT_PATH.to_string(),
    };
    if path.is_empty() {
        return None;
    }
    let mut seen: Vec<String> = Vec::new();
    for dir in path.split(PATH_SEPARATOR) {
        if !seen.iter().any(|d| d == dir) {
            seen.push(dir.to_string());
        }
    }
    Some(seen)
}

#[cfg(unix)]
const PATH_SEPARATOR: char = ':';
#[cfg(not(unix))]
const PATH_SEPARATOR: char = ';';

fn which_candidate(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        join(&[dir, name])
    }
}

/// `shutil.which(name)`: the first `PATH` entry that is an executable non-folder.
pub fn which(name: &str) -> Option<String> {
    if name.contains('/') {
        return (Path::new(name).exists() && executable(name) && !is_dir(name))
            .then(|| name.to_string());
    }
    search_dirs()?
        .iter()
        .map(|dir| which_candidate(dir, name))
        .find(|candidate| {
            Path::new(candidate).exists() && executable(candidate) && !is_dir(candidate)
        })
}

#[cfg(test)]
mod tests {
    use super::{dirname, join, normpath};

    #[test]
    fn joins_and_splits_like_posixpath() {
        assert_eq!(join(&["/a/bin", "..", "hooks", "x"]), "/a/bin/../hooks/x");
        assert_eq!(join(&["/a/", "/b"]), "/b");
        assert_eq!(dirname("/a/b/c"), "/a/b");
        assert_eq!(dirname("/a"), "/");
        assert_eq!(dirname("a"), "");
        assert_eq!(dirname("/a//b"), "/a");
    }

    #[test]
    fn normalizes_like_posixpath() {
        assert_eq!(
            normpath("/a/bin/../dashboard/./server.py"),
            "/a/dashboard/server.py"
        );
        assert_eq!(normpath("/../a"), "/a");
        assert_eq!(normpath("//a//b/"), "//a/b");
        assert_eq!(normpath("///a"), "/a");
        assert_eq!(normpath("../x/.."), "..");
        assert_eq!(normpath(""), ".");
    }
}
