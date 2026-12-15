use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

pub fn exists(path: &str) -> bool {
    fs::metadata(path).is_ok()
}

pub fn is_dir(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}

pub fn basename(path: &str) -> &str {
    &path[path.rfind('/').map_or(0, |index| index + 1)..]
}

/// `posixpath.split`: the head loses its trailing slashes unless it is nothing but slashes.
pub fn split(path: &str) -> (String, &str) {
    let cut = path.rfind('/').map_or(0, |index| index + 1);
    let head = &path[..cut];
    let head = if head.chars().any(|c| c != '/') {
        head.trim_end_matches('/')
    } else {
        head
    };
    (head.to_string(), &path[cut..])
}

pub fn dirname(path: &str) -> String {
    split(path).0
}

/// `posixpath.normpath`: exactly two leading slashes are kept, three or more become one.
pub fn normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let slashes = leading_slashes(path);
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        push_normal_part(&mut parts, part, slashes > 0);
    }
    let joined = format!("{}{}", "/".repeat(slashes), parts.join("/"));
    if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

fn leading_slashes(path: &str) -> usize {
    match (path.starts_with("//"), path.starts_with("///")) {
        (true, false) => 2,
        _ => usize::from(path.starts_with('/')),
    }
}

fn push_normal_part<'a>(parts: &mut Vec<&'a str>, part: &'a str, absolute: bool) {
    if part.is_empty() || part == "." {
        return;
    }
    let keeps_dotdot = (!absolute && parts.is_empty()) || parts.last() == Some(&"..");
    if part != ".." || keeps_dotdot {
        parts.push(part);
    } else {
        parts.pop();
    }
}

/// `os.path.expanduser` of `~/<rest>`.
pub fn expand_home(rest: &str) -> String {
    let home = home_dir();
    let joined = format!("{}/{rest}", home.trim_end_matches('/'));
    if joined.is_empty() {
        "/".to_string()
    } else {
        joined
    }
}

fn home_dir() -> String {
    match std::env::var_os("HOME") {
        Some(home) => home.to_string_lossy().into_owned(),
        None => password_home().unwrap_or_else(|| "~".to_string()),
    }
}

fn password_home() -> Option<String> {
    let entry = unsafe { libc::getpwuid(libc::getuid()) };
    if entry.is_null() {
        return None;
    }
    let dir = unsafe { std::ffi::CStr::from_ptr((*entry).pw_dir) };
    Some(dir.to_string_lossy().into_owned())
}

enum Part {
    Name(Vec<u8>),
    Resolved(Vec<u8>),
}

struct Resolver {
    rest: Vec<Part>,
    part_count: usize,
    path: Vec<u8>,
    seen: HashMap<Vec<u8>, Option<Vec<u8>>>,
}

/// `os.path.realpath(path)` (not strict): links are followed part by part, a missing part is kept.
pub fn realpath(filename: &str) -> String {
    let bytes = filename.as_bytes();
    let mut resolver = Resolver {
        rest: names_reversed(bytes),
        part_count: 0,
        path: start_path(bytes),
        seen: HashMap::new(),
    };
    resolver.part_count = resolver.rest.len();
    resolver.run();
    String::from_utf8_lossy(&resolver.path).into_owned()
}

fn names_reversed(bytes: &[u8]) -> Vec<Part> {
    bytes
        .split(|byte| *byte == b'/')
        .rev()
        .map(|name| Part::Name(name.to_vec()))
        .collect()
}

fn start_path(bytes: &[u8]) -> Vec<u8> {
    if bytes.starts_with(b"/") {
        return b"/".to_vec();
    }
    std::env::current_dir()
        .map(|dir| dir.into_os_string().into_vec())
        .unwrap_or_else(|_| b"/".to_vec())
}

impl Resolver {
    fn run(&mut self) {
        while self.part_count > 0 {
            match self.rest.pop() {
                Some(Part::Resolved(link)) => {
                    self.seen.insert(link, Some(self.path.clone()));
                }
                Some(Part::Name(name)) => {
                    self.part_count -= 1;
                    self.step(name);
                }
                None => break,
            }
        }
    }

    fn step(&mut self, name: Vec<u8>) {
        if name.is_empty() || name == b"." {
            return;
        }
        if name == b".." {
            self.go_up();
            return;
        }
        let newpath = self.joined(&name);
        self.enter(newpath);
    }

    fn go_up(&mut self) {
        let cut = self
            .path
            .iter()
            .rposition(|byte| *byte == b'/')
            .unwrap_or(0);
        self.path.truncate(cut);
        if self.path.is_empty() {
            self.path = b"/".to_vec();
        }
    }

    fn joined(&self, name: &[u8]) -> Vec<u8> {
        let mut newpath = self.path.clone();
        if newpath != b"/" {
            newpath.push(b'/');
        }
        newpath.extend_from_slice(name);
        newpath
    }

    fn enter(&mut self, newpath: Vec<u8>) {
        let as_path = Path::new(OsStr::from_bytes(&newpath));
        let is_link = fs::symlink_metadata(as_path).is_ok_and(|meta| meta.file_type().is_symlink());
        if !is_link {
            self.path = newpath;
            return;
        }
        if let Some(cached) = self.seen.get(&newpath) {
            self.path = cached.clone().unwrap_or(newpath);
            return;
        }
        match fs::read_link(as_path) {
            Ok(target) => self.follow(newpath, target.into_os_string().into_vec()),
            Err(_) => self.path = newpath,
        }
    }

    fn follow(&mut self, link: Vec<u8>, target: Vec<u8>) {
        if target.starts_with(b"/") {
            self.path = b"/".to_vec();
        }
        self.seen.insert(link.clone(), None);
        self.rest.push(Part::Resolved(link));
        let parts = names_reversed(&target);
        self.part_count += parts.len();
        self.rest.extend(parts);
    }
}

#[cfg(test)]
mod tests {
    use super::{dirname, normpath, split};

    #[test]
    fn normpath_matches_posixpath() {
        assert_eq!(normpath(""), ".");
        assert_eq!(normpath("//a//b/../c/."), "//a/c");
        assert_eq!(normpath("///a"), "/a");
        assert_eq!(normpath("../a/../../b"), "../../b");
        assert_eq!(normpath("/.."), "/");
        assert_eq!(normpath("a/.."), ".");
    }

    #[test]
    fn split_keeps_a_root_of_only_slashes() {
        assert_eq!(split("//x"), ("//".to_string(), "x"));
        assert_eq!(split("a//b"), ("a".to_string(), "b"));
        assert_eq!(dirname("plain"), "");
    }
}
