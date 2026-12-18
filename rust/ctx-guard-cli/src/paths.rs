#[cfg(windows)]
use ctx_guard_common::ntpath;
use std::env;
use std::path::Path;

/// `os.path.expanduser("~/" + rest)`: `HOME` without its trailing `/`, then the rest.
pub fn expand_home(rest: &str) -> String {
    let home = ctx_guard_common::home();
    let home = home.to_string_lossy();
    format!("{}/{rest}", home.trim_end_matches('/'))
}

/// `os.path.join(a, b, ...)` with POSIX rules: an absolute part starts over.
#[cfg(not(windows))]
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

/// `os.path.join(a, b, ...)` with Windows rules, as `ntpath.join` folds them.
#[cfg(windows)]
pub fn join(parts: &[&str]) -> String {
    parts
        .iter()
        .fold(String::new(), |out, part| ntpath::join(&out, part))
}

/// `os.path.dirname`.
#[cfg(not(windows))]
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

#[cfg(windows)]
pub fn dirname(path: &str) -> String {
    ntpath::dirname(path)
}

#[cfg(not(windows))]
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
#[cfg(not(windows))]
pub fn normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".into();
    }
    let lead = leading_slashes(path);
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if lead.is_empty() && parts.last().is_none_or(|p| *p == "..") => parts.push(part),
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

#[cfg(windows)]
pub fn normpath(path: &str) -> String {
    ntpath::normpath(path)
}

#[cfg(not(windows))]
fn is_absolute(path: &str) -> bool {
    path.starts_with('/')
}

#[cfg(windows)]
fn is_absolute(path: &str) -> bool {
    ntpath::isabs(path)
}

fn current_dir() -> String {
    env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `os.path.abspath`.
pub fn abspath(path: &str) -> String {
    if is_absolute(path) {
        return normpath(path);
    }
    normpath(&join(&[&current_dir(), path]))
}

/// `os.path.realpath`, falling back to the plain absolute path when it cannot be resolved.
#[cfg(not(windows))]
pub fn realpath(path: &str) -> String {
    match std::fs::canonicalize(path) {
        Ok(real) => real.to_string_lossy().into_owned(),
        Err(_) => abspath(path),
    }
}

/// `nt._getfinalpathname`: the path the system opens, with its `\\?\` prefix.
#[cfg(windows)]
fn final_path(path: &str) -> Result<String, Option<i32>> {
    std::fs::canonicalize(path)
        .map(|found| found.to_string_lossy().into_owned())
        .map_err(|error| error.raw_os_error())
}

/// `os.path.realpath` in Windows Python, which drops the `\\?\` prefix `canonicalize` adds.
#[cfg(windows)]
pub fn realpath(path: &str) -> String {
    ntpath::realpath(path, &current_dir(), &final_path)
}

/// True when the text names a folder part, as `/` does everywhere and `\` does on Windows.
pub fn has_separator(text: &str) -> bool {
    text.contains('/') || (cfg!(windows) && text.contains('\\'))
}

/// Same file by name: on Windows case and `/` against `\` do not matter.
pub fn same_path(first: &str, second: &str) -> bool {
    if cfg!(windows) {
        normpath(first).to_lowercase() == normpath(second).to_lowercase()
    } else {
        first == second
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

fn is_program(candidate: &str) -> bool {
    Path::new(candidate).exists() && executable(candidate) && !is_dir(candidate)
}

#[cfg(windows)]
fn path_extensions() -> Vec<String> {
    env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
        .split(';')
        .filter(|ext| !ext.is_empty())
        .map(str::to_string)
        .collect()
}

/// True when the name ends in a `PATHEXT` extension, so Windows can start it as it is.
#[cfg(windows)]
pub fn has_program_extension(name: &str) -> bool {
    let upper = name.to_uppercase();
    path_extensions()
        .iter()
        .any(|ext| upper.ends_with(&ext.to_uppercase()))
}

#[cfg(not(windows))]
pub fn has_program_extension(_name: &str) -> bool {
    false
}

/// The names `shutil.which` tries on Windows: each `PATHEXT` extension added, after the name as
/// given when it already ends in one.
#[cfg(windows)]
fn program_names(name: &str) -> Vec<String> {
    let mut names: Vec<String> = path_extensions()
        .iter()
        .map(|ext| format!("{name}{ext}"))
        .collect();
    if has_program_extension(name) {
        names.insert(0, name.to_string());
    }
    names
}

#[cfg(not(windows))]
fn program_names(name: &str) -> Vec<String> {
    vec![name.to_string()]
}

/// `shutil.which(name)`: the first `PATH` entry that is an executable non-folder.
pub fn which(name: &str) -> Option<String> {
    let names = program_names(name);
    if has_separator(name) {
        return names.into_iter().find(|candidate| is_program(candidate));
    }
    search_dirs()?.iter().find_map(|dir| {
        names
            .iter()
            .map(|program| which_candidate(dir, program))
            .find(|candidate| is_program(candidate))
    })
}

#[cfg(all(test, not(windows)))]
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

#[cfg(all(test, windows))]
mod windows_tests {
    use super::{abspath, dirname, has_separator, join, normpath, same_path};

    #[test]
    fn joins_and_splits_like_ntpath() {
        assert_eq!(
            join(&[
                "C:/Users/x/.claude/scripts/bin",
                "..",
                "dashboard",
                "server.py"
            ]),
            "C:/Users/x/.claude/scripts/bin\\..\\dashboard\\server.py"
        );
        assert_eq!(dirname("C:\\Users\\x\\bin\\ctx-guard"), "C:\\Users\\x\\bin");
        assert_eq!(dirname("C:/Users/x/bin/ctx-guard"), "C:/Users/x/bin");
        assert_eq!(
            normpath("C:/a/bin/../dashboard/./server.py"),
            "C:\\a\\dashboard\\server.py"
        );
    }

    #[test]
    fn keeps_a_drive_path_absolute() {
        assert_eq!(abspath("C:/Users/x/server.py"), "C:\\Users\\x\\server.py");
        assert_eq!(
            abspath("C:\\Users\\x\\server.py"),
            "C:\\Users\\x\\server.py"
        );
    }

    #[test]
    fn compares_paths_without_case_or_slash_kind() {
        assert!(same_path(
            "C:/Users/X/bin/a.exe",
            "c:\\users\\x\\BIN\\a.exe"
        ));
        assert!(has_separator("C:\\x"));
    }
}
