const SEP: char = '\\';

fn is_sep(c: char) -> bool {
    c == '\\' || c == '/'
}

/// The text from character `n` on, or "" when the text is shorter.
fn from_char(text: &str, n: usize) -> &str {
    text.char_indices().nth(n).map_or("", |(at, _)| &text[at..])
}

/// The first `n` characters of the text, or all of it when it is shorter.
fn upto_char(text: &str, n: usize) -> &str {
    text.char_indices()
        .nth(n)
        .map_or(text, |(at, _)| &text[..at])
}

fn char_at(text: &str, n: usize) -> Option<char> {
    text.chars().nth(n)
}

/// `ntpath.splitroot`: (drive, root, rest), e.g. `C:` + `\` + `x\y`, or `\\server\share` + `\` + `x`.
pub fn splitroot(path: &str) -> (&str, &str, &str) {
    let first_is_sep = char_at(path, 0).is_some_and(is_sep);
    if first_is_sep && char_at(path, 1).is_some_and(is_sep) {
        return split_unc(path);
    }
    if first_is_sep {
        return ("", upto_char(path, 1), from_char(path, 1));
    }
    if char_at(path, 1) == Some(':') {
        let drive = upto_char(path, 2);
        if char_at(path, 2).is_some_and(is_sep) {
            return (
                drive,
                &path[drive.len()..drive.len() + 1],
                from_char(path, 3),
            );
        }
        return (drive, "", from_char(path, 2));
    }
    ("", "", path)
}

fn split_unc(path: &str) -> (&str, &str, &str) {
    let normal = path.replace('/', "\\");
    let start = if upto_char(&normal, 8).to_uppercase() == "\\\\?\\UNC\\" {
        8
    } else {
        2
    };
    let Some(first) = find_sep_from(&normal, start) else {
        return (path, "", "");
    };
    let Some(second) = find_sep_from(&normal, first + 1) else {
        return (path, "", "");
    };
    (
        &path[..second],
        &path[second..second + 1],
        &path[second + 1..],
    )
}

/// Byte position of the first `\` at or after byte `start`; the prefixes before it are ASCII.
fn find_sep_from(text: &str, start: usize) -> Option<usize> {
    text.get(start..)?.find(SEP).map(|at| at + start)
}

/// `ntpath.split`: the head loses its trailing separators, but never its drive or root.
pub fn split(path: &str) -> (String, &str) {
    let (drive, root, rest) = splitroot(path);
    let cut = rest.rfind(is_sep).map_or(0, |at| at + 1);
    let head = rest[..cut].trim_end_matches(is_sep);
    (format!("{drive}{root}{head}"), &rest[cut..])
}

pub fn basename(path: &str) -> &str {
    split(path).1
}

pub fn dirname(path: &str) -> String {
    split(path).0
}

/// `ntpath.isabs` as of Python 3.13: a drive with a root, or a UNC or device path.
/// A path with a root and no drive, such as `\x`, is not absolute.
pub fn isabs(path: &str) -> bool {
    let start = upto_char(path, 3).replace('/', "\\");
    start.starts_with("\\\\") || from_char(&start, 1).starts_with(":\\")
}

/// `ntpath.normpath`: `/` becomes `\`, `.` and empty parts go, `..` eats the part before it.
pub fn normpath(path: &str) -> String {
    let path = path.replace('/', "\\");
    let (drive, root, rest) = splitroot(&path);
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split(SEP) {
        push_normal_part(&mut parts, part, !root.is_empty());
    }
    if drive.is_empty() && root.is_empty() && parts.is_empty() {
        parts.push(".");
    }
    format!("{drive}{root}{}", parts.join("\\"))
}

fn push_normal_part<'a>(parts: &mut Vec<&'a str>, part: &'a str, rooted: bool) {
    if part.is_empty() || part == "." {
        return;
    }
    if part != ".." {
        parts.push(part);
        return;
    }
    match parts.last() {
        Some(&last) if last != ".." => {
            parts.pop();
        }
        None if rooted => {}
        _ => parts.push(part),
    }
}

/// `ntpath.join(first, second)`.
pub fn join(first: &str, second: &str) -> String {
    let (first_drive, first_root, first_rest) = splitroot(first);
    let (drive, root, rest) = joined_parts(first_drive, first_root, first_rest, second);
    let unc_needs_sep = !rest.is_empty()
        && root.is_empty()
        && drive
            .chars()
            .last()
            .is_some_and(|c| !(c == ':' || is_sep(c)));
    if unc_needs_sep {
        format!("{drive}\\{rest}")
    } else {
        format!("{drive}{root}{rest}")
    }
}

fn joined_parts<'a>(
    drive: &'a str,
    root: &'a str,
    rest: &str,
    second: &'a str,
) -> (&'a str, &'a str, String) {
    let (p_drive, p_root, p_rest) = splitroot(second);
    if !p_root.is_empty() {
        let drive = if !p_drive.is_empty() || drive.is_empty() {
            p_drive
        } else {
            drive
        };
        return (drive, p_root, p_rest.to_string());
    }
    if !p_drive.is_empty() && p_drive.to_lowercase() != drive.to_lowercase() {
        return (p_drive, p_root, p_rest.to_string());
    }
    let drive = if p_drive.is_empty() { drive } else { p_drive };
    let mut joined = rest.to_string();
    if rest.chars().last().is_some_and(|c| !is_sep(c)) {
        joined.push(SEP);
    }
    joined.push_str(p_rest);
    (drive, root, joined)
}

/// The home `ntpath.expanduser` uses: `USERPROFILE`, else `HOMEDRIVE` joined to `HOMEPATH`.
pub fn user_home(profile: Option<&str>, drive: Option<&str>, path: Option<&str>) -> Option<String> {
    if let Some(profile) = profile {
        return Some(profile.to_string());
    }
    path.map(|path| join(drive.unwrap_or(""), path))
}

/// `ntpath.expanduser("~/" + rest)`: the home, then `/` and `rest` as written; unchanged without a home.
pub fn expand_home(home: Option<&str>, rest: &str) -> String {
    format!("{}/{rest}", home.unwrap_or("~"))
}

const VERBATIM: &str = "\\\\?\\";
const VERBATIM_UNC: &str = "\\\\?\\UNC\\";

/// What `nt._getfinalpathname` gives for a path: the final path, or the Windows error code.
pub type FinalPath<'a> = &'a dyn Fn(&str) -> Result<String, Option<i32>>;

/// `ntpath.realpath(path)` (not strict), with `final_path` standing in for `_getfinalpathname`.
/// A missing tail is kept as written. Links the system cannot resolve are not followed by hand.
pub fn realpath(path: &str, cwd: &str, final_path: FinalPath) -> String {
    let mut path = normpath(path);
    if path.to_lowercase() == "nul" {
        return "\\\\.\\NUL".to_string();
    }
    let had_prefix = path.starts_with(VERBATIM);
    if !had_prefix && !isabs(&path) {
        path = join(cwd, &path);
    }
    let (resolved, first_error) = match final_path(&path) {
        Ok(found) => (found, None),
        Err(error) => (final_path_nonstrict(&path, final_path), error),
    };
    if had_prefix || !resolved.starts_with(VERBATIM) {
        return resolved;
    }
    let short = without_verbatim(&resolved);
    match final_path(&short) {
        Ok(again) if again == resolved => short,
        Err(error) if error == first_error => short,
        _ => resolved,
    }
}

fn without_verbatim(path: &str) -> String {
    match path.strip_prefix(VERBATIM_UNC) {
        Some(rest) => format!("\\\\{rest}"),
        None => path[VERBATIM.len()..].to_string(),
    }
}

/// `_getfinalpathname_nonstrict`: resolve as much of the front as exists and add the rest back.
/// Two gaps against Python 3.13: any failure steps up one folder, where Python raises `OSError`
/// for a Windows error outside its allowed list (1, 2, 3, 5, 21, 32, 50, 53, 65, 67, 87, 123,
/// 161, 1920, 1921); and a link that cannot be resolved is not followed by hand (`_readlink_deep`).
fn final_path_nonstrict(path: &str, final_path: FinalPath) -> String {
    let mut path = path.to_string();
    let mut tail = String::new();
    while !path.is_empty() {
        if let Ok(found) = final_path(&path) {
            return joined_tail(&found, tail);
        }
        let (head, name) = split(&path);
        if !head.is_empty() && name.is_empty() {
            return head + &tail;
        }
        tail = if tail.is_empty() {
            name.to_string()
        } else {
            join(name, &tail)
        };
        path = head;
    }
    tail
}

fn joined_tail(found: &str, tail: String) -> String {
    if tail.is_empty() {
        found.to_string()
    } else {
        join(found, &tail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitroot_matches_ntpath() {
        assert_eq!(splitroot("C:\\x\\y"), ("C:", "\\", "x\\y"));
        assert_eq!(splitroot("C:/x"), ("C:", "/", "x"));
        assert_eq!(splitroot("C:x"), ("C:", "", "x"));
        assert_eq!(splitroot("\\x"), ("", "\\", "x"));
        assert_eq!(splitroot("\\\\srv/sh/x"), ("\\\\srv/sh", "/", "x"));
        assert_eq!(
            splitroot("\\\\?\\UNC\\srv\\sh\\x"),
            ("\\\\?\\UNC\\srv\\sh", "\\", "x")
        );
        assert_eq!(splitroot("\\\\?\\C:\\x"), ("\\\\?\\C:", "\\", "x"));
        assert_eq!(splitroot("\\\\server"), ("\\\\server", "", ""));
        assert_eq!(splitroot("plain"), ("", "", "plain"));
        assert_eq!(splitroot("é:x"), ("é:", "", "x"));
    }

    #[test]
    fn split_keeps_the_drive_and_root() {
        assert_eq!(split("C:\\x\\y"), ("C:\\x".to_string(), "y"));
        assert_eq!(split("C:\\x"), ("C:\\".to_string(), "x"));
        assert_eq!(split("C:/a//b"), ("C:/a".to_string(), "b"));
        assert_eq!(split("C:\\"), ("C:\\".to_string(), ""));
        assert_eq!(split("x/y\\"), ("x/y".to_string(), ""));
        assert_eq!(split("plain"), (String::new(), "plain"));
        assert_eq!(split("\\\\srv\\sh\\f"), ("\\\\srv\\sh\\".to_string(), "f"));
        assert_eq!(basename("C:/a/b.json"), "b.json");
        assert_eq!(dirname("C:/a/b.json"), "C:/a");
    }

    #[test]
    fn normpath_matches_ntpath() {
        assert_eq!(normpath(""), ".");
        assert_eq!(normpath("C:/a/./b/../c"), "C:\\a\\c");
        assert_eq!(normpath("C:\\..\\x"), "C:\\x");
        assert_eq!(normpath("C:..\\x"), "C:..\\x");
        assert_eq!(normpath("..\\a\\..\\..\\b"), "..\\..\\b");
        assert_eq!(normpath("a/.."), ".");
        assert_eq!(normpath("\\\\srv/sh/a//b/"), "\\\\srv\\sh\\a\\b");
        assert_eq!(normpath("C:"), "C:");
    }

    #[test]
    fn isabs_needs_a_drive_and_root_or_a_unc_start() {
        assert!(isabs("C:\\x"));
        assert!(isabs("c:/x"));
        assert!(isabs("\\\\srv\\sh"));
        assert!(!isabs("\\x"));
        assert!(!isabs("C:x"));
        assert!(!isabs("x"));
    }

    #[test]
    fn join_matches_ntpath() {
        assert_eq!(join("C:\\a", "b"), "C:\\a\\b");
        assert_eq!(join("C:\\a\\", "b"), "C:\\a\\b");
        assert_eq!(join("C:\\a", "\\b"), "C:\\b");
        assert_eq!(join("C:\\a", "D:b"), "D:b");
        assert_eq!(join("C:\\a", "c:b"), "c:\\a\\b");
        assert_eq!(join("C:", "\\Users\\me"), "C:\\Users\\me");
        assert_eq!(join("", "\\Users\\me"), "\\Users\\me");
        assert_eq!(join("C:", "x"), "C:x");
        assert_eq!(join("\\\\srv\\sh", "x"), "\\\\srv\\sh\\x");
        assert_eq!(join("", "x"), "x");
    }

    #[test]
    fn the_home_follows_userprofile_then_homepath() {
        assert_eq!(
            user_home(Some("C:\\P"), Some("D:"), Some("\\H")),
            Some("C:\\P".into())
        );
        assert_eq!(
            user_home(None, Some("D:"), Some("\\H")),
            Some("D:\\H".into())
        );
        assert_eq!(user_home(None, None, Some("\\H")), Some("\\H".into()));
        assert_eq!(user_home(None, Some("D:"), None), None);
        assert_eq!(expand_home(Some("C:\\P"), ".claude/x"), "C:\\P/.claude/x");
        assert_eq!(expand_home(None, ".claude/x"), "~/.claude/x");
    }

    fn fake_disk(path: &str) -> Result<String, Option<i32>> {
        let known = ["C:\\real", "C:\\real\\settings.json", "C:\\link"];
        match known.iter().position(|k| k.eq_ignore_ascii_case(path)) {
            Some(2) => Ok("\\\\?\\C:\\real".to_string()),
            Some(at) => Ok(format!("\\\\?\\{}", known[at])),
            None if path.starts_with("\\\\?\\") => fake_disk(&path[4..]),
            None => Err(Some(2)),
        }
    }

    #[test]
    fn realpath_follows_what_the_system_resolves_and_drops_the_prefix() {
        assert_eq!(
            realpath("C:/real/settings.json", "C:\\", &fake_disk),
            "C:\\real\\settings.json"
        );
        assert_eq!(
            realpath("C:\\link\\new.json", "C:\\", &fake_disk),
            "C:\\real\\new.json"
        );
        assert_eq!(
            realpath("settings.json", "C:\\real", &fake_disk),
            "C:\\real\\settings.json"
        );
        assert_eq!(realpath("D:\\gone\\x", "C:\\", &fake_disk), "D:\\gone\\x");
        assert_eq!(realpath("nul", "C:\\", &fake_disk), "\\\\.\\NUL");
    }

    #[test]
    fn realpath_keeps_a_prefix_the_caller_wrote() {
        assert_eq!(
            realpath("\\\\?\\C:\\real", "C:\\", &fake_disk),
            "\\\\?\\C:\\real"
        );
    }
}
