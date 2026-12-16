use crate::Crash;
use ctx_guard_common::bigint::BigInt;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const SECONDS_PER_DAY: u64 = 86400;
const NANOS_PER_SECOND: i128 = 1_000_000_000;
const SUBAGENTS: &[u8] = b"/subagents/";
const SUFFIX: &[u8] = b".jsonl";

#[cfg(windows)]
const SEPARATOR: u8 = b'\\';
#[cfg(not(windows))]
const SEPARATOR: u8 = b'/';

/// A path as the bytes Python's `str` path would encode to.
type Bytes = Vec<u8>;

fn is_separator(byte: u8) -> bool {
    byte == b'/' || (cfg!(windows) && byte == b'\\')
}

/// `time.time()`: whole seconds exactly, else nanoseconds divided by 1e9.
fn python_time_now() -> f64 {
    let nanos = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    };
    if nanos % NANOS_PER_SECOND == 0 {
        return (nanos / NANOS_PER_SECOND) as f64;
    }
    nanos as f64 / 1e9
}

/// `time.time() - days * 86400`; a product too large for a float raises `OverflowError`.
fn cutoff(days: &BigInt) -> Result<f64, Crash> {
    let now = python_time_now();
    let span = days
        .mul_small(SECONDS_PER_DAY)
        .to_f64()
        .ok_or(Crash("int too large to convert to float"))?;
    Ok(now - span)
}

#[cfg(unix)]
fn bytes_of(path: &OsStr) -> Bytes {
    use std::os::unix::ffi::OsStrExt;
    path.as_bytes().to_vec()
}

#[cfg(not(unix))]
fn bytes_of(path: &OsStr) -> Bytes {
    path.to_string_lossy().into_owned().into_bytes()
}

#[cfg(unix)]
fn path_of(bytes: Bytes) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(bytes))
}

#[cfg(not(unix))]
fn path_of(bytes: Bytes) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// `os.path.join(a, b)` for a relative `b`.
fn join(a: &[u8], b: &[u8]) -> Bytes {
    let mut joined = a.to_vec();
    if !a.is_empty() && !a.last().is_some_and(|&byte| is_separator(byte)) {
        joined.push(SEPARATOR);
    }
    joined.extend_from_slice(b);
    joined
}

/// The folder part `os.path.split` gives for `projects/**`: trailing separators go, unless the
/// folder is made of nothing else.
fn glob_root(projects: &[u8]) -> Bytes {
    let kept = projects
        .iter()
        .rposition(|&byte| !is_separator(byte))
        .map_or(0, |last| last + 1);
    if kept == 0 {
        return projects.to_vec();
    }
    projects[..kept].to_vec()
}

fn is_hidden(name: &[u8]) -> bool {
    name.first() == Some(&b'.')
}

/// `fnmatch(name, "*.jsonl")`, which ignores case on Windows.
fn matches_suffix(name: &[u8]) -> bool {
    if cfg!(windows) {
        return name.to_ascii_lowercase().ends_with(SUFFIX);
    }
    name.ends_with(SUFFIX)
}

fn listing_target(dir: &[u8]) -> PathBuf {
    if dir.is_empty() {
        return PathBuf::from(".");
    }
    path_of(dir.to_vec())
}

/// `entry.is_dir()`, which follows a symlink.
fn entry_is_dir(entry: &fs::DirEntry) -> bool {
    match entry.file_type() {
        Ok(kind) if kind.is_symlink() => fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()),
        Ok(kind) => kind.is_dir(),
        Err(_) => false,
    }
}

/// Entry names of a folder in the order the system lists them; an unreadable folder has none.
fn list_names(dir: &[u8], dirs_only: bool) -> Vec<Bytes> {
    let Ok(entries) = fs::read_dir(listing_target(dir)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| !dirs_only || entry_is_dir(entry))
        .map(|entry| bytes_of(&entry.file_name()))
        .collect()
}

fn join_unless_empty(a: &[u8], b: &[u8]) -> Bytes {
    if a.is_empty() {
        return b.to_vec();
    }
    join(a, b)
}

/// Folders under `dir` as `glob`'s `**` walks them: depth first, hidden ones skipped.
fn walk_folders(dir: &[u8], relative: &[u8], found: &mut Vec<Bytes>) {
    for name in list_names(dir, true) {
        if is_hidden(&name) {
            continue;
        }
        let below = join_unless_empty(relative, &name);
        found.push(below.clone());
        walk_folders(&join_unless_empty(dir, &name), &below, found);
    }
}

fn is_folder(path: &[u8]) -> bool {
    fs::metadata(path_of(path.to_vec())).is_ok_and(|m| m.is_dir())
}

/// The folders `glob.glob(join(root, "**"), recursive=True)` gives, as relative names.
fn folders(root: &[u8]) -> Vec<Bytes> {
    let mut found = Vec::new();
    if root.is_empty() || is_folder(root) {
        found.push(Vec::new());
    }
    walk_folders(root, b"", &mut found);
    found
}

fn jsonl_in(dir: &[u8]) -> Vec<Bytes> {
    list_names(dir, false)
        .into_iter()
        .filter(|name| !is_hidden(name) && matches_suffix(name))
        .map(|name| join(dir, &name))
        .collect()
}

/// `glob.glob(os.path.join(projects, "**", "*.jsonl"), recursive=True)`.
fn glob_transcripts(projects: &[u8]) -> Vec<Bytes> {
    let root = glob_root(projects);
    folders(&root)
        .iter()
        .flat_map(|relative| jsonl_in(&join_unless_empty(&root, relative)))
        .collect()
}

/// `os.path.getmtime`: a missing file raises.
fn modified_time(path: &Path) -> Result<f64, Crash> {
    let meta = fs::metadata(path).map_err(|_| Crash("No such file or directory"))?;
    Ok(seconds_of(&meta))
}

#[cfg(unix)]
fn seconds_of(meta: &fs::Metadata) -> f64 {
    use std::os::unix::fs::MetadataExt;
    meta.mtime() as f64 + meta.mtime_nsec() as f64 * 1e-9
}

#[cfg(not(unix))]
fn seconds_of(meta: &fs::Metadata) -> f64 {
    match meta.modified().map(|time| time.duration_since(UNIX_EPOCH)) {
        Ok(Ok(after)) => after.as_secs() as f64 + f64::from(after.subsec_nanos()) * 1e-9,
        Ok(Err(before)) => -before.duration().as_secs_f64(),
        Err(_) => 0.0,
    }
}

/// Main-thread transcripts changed in the last `days` days, oldest first.
pub fn transcript_paths(projects: &OsStr, days: &BigInt) -> Result<Vec<PathBuf>, Crash> {
    let cutoff = cutoff(days)?;
    let mut dated = Vec::new();
    for found in glob_transcripts(&bytes_of(projects)) {
        if contains(&found, SUBAGENTS) {
            continue;
        }
        let path = path_of(found);
        let mtime = modified_time(&path)?;
        if mtime >= cutoff {
            dated.push((mtime, path));
        }
    }
    dated.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(dated.into_iter().map(|(_, path)| path).collect())
}

#[cfg(all(test, unix))]
mod tests {
    use super::{glob_root, join};

    #[test]
    fn join_adds_one_separator() {
        assert_eq!(join(b"a", b"b"), b"a/b");
        assert_eq!(join(b"a/", b"b"), b"a/b");
        assert_eq!(join(b"", b"b"), b"b");
        assert_eq!(join(b"a", b""), b"a/");
    }

    #[test]
    fn glob_root_drops_trailing_separators() {
        assert_eq!(glob_root(b"a//"), b"a");
        assert_eq!(glob_root(b"///"), b"///");
        assert_eq!(glob_root(b""), b"");
    }
}
