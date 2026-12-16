use std::io;

/// The two ways the Python script can end badly, worded as Python words them.
pub enum Failure {
    /// `UnreadableSettings`: the script prints one line and exits with status 2.
    Unreadable(String),
    /// Any other exception: Python prints a traceback and exits with status 1.
    Raised { kind: &'static str, message: String },
}

impl Failure {
    pub fn raised(kind: &'static str, message: impl Into<String>) -> Failure {
        Failure::Raised {
            kind,
            message: message.into(),
        }
    }

    pub fn os(error: &io::Error, filename: &str) -> Failure {
        Failure::raised(os_error_kind(error), os_error_text(error, filename))
    }

    /// An error that names no file, as `_winapi.CopyFile2` raises it.
    #[cfg(windows)]
    pub fn os_bare(error: &io::Error) -> Failure {
        Failure::raised(os_error_kind(error), errno_prefix(error))
    }

    /// An error from a C runtime call such as `open()`, which Windows Python words with an errno.
    pub fn crt(error: &io::Error, filename: &str) -> Failure {
        Failure::raised(os_error_kind(error), crt_error_text(error, filename))
    }

    pub fn crt_bare(error: &io::Error) -> Failure {
        Failure::raised(os_error_kind(error), crt_prefix(error))
    }

    pub fn os_pair(error: &io::Error, source: &str, target: &str) -> Failure {
        let text = format!(
            "{}: {} -> {}",
            errno_prefix(error),
            py_repr(source),
            py_repr(target)
        );
        Failure::raised(os_error_kind(error), text)
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Failure::Unreadable(_) => 2,
            Failure::Raised { .. } => 1,
        }
    }

    pub fn stderr_text(&self) -> String {
        match self {
            Failure::Unreadable(detail) => format!(
                "ctx_guard_settings: not touching settings.json, it does not parse ({detail})\n"
            ),
            Failure::Raised { kind, message } => format!(
                "Traceback (most recent call last):\n  File \"ctx-guard-settings\", in <module>\n{kind}: {message}\n"
            ),
        }
    }
}

/// `str(OSError)`: `[Errno 13] Permission denied: 'path'`.
pub fn os_error_text(error: &io::Error, filename: &str) -> String {
    format!("{}: {}", errno_prefix(error), py_repr(filename))
}

/// `str(OSError)` for a C runtime call, which reports an errno on every system.
pub fn crt_error_text(error: &io::Error, filename: &str) -> String {
    format!("{}: {}", crt_prefix(error), py_repr(filename))
}

#[cfg(unix)]
fn crt_prefix(error: &io::Error) -> String {
    errno_prefix(error)
}

#[cfg(windows)]
fn crt_prefix(error: &io::Error) -> String {
    ctx_guard_common::winerror::crt_prefix(error)
}

#[cfg(unix)]
fn errno_prefix(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => format!("[Errno {code}] {}", strerror(code)),
        None => error.to_string(),
    }
}

#[cfg(unix)]
fn strerror(code: i32) -> String {
    let message = unsafe { std::ffi::CStr::from_ptr(libc::strerror(code)) };
    message.to_string_lossy().into_owned()
}

#[cfg(unix)]
fn os_error_kind(error: &io::Error) -> &'static str {
    match error.raw_os_error() {
        Some(libc::EACCES) | Some(libc::EPERM) => "PermissionError",
        Some(libc::ENOENT) => "FileNotFoundError",
        Some(libc::EEXIST) => "FileExistsError",
        Some(libc::EISDIR) => "IsADirectoryError",
        Some(libc::ENOTDIR) => "NotADirectoryError",
        _ => "OSError",
    }
}

/// `str(OSError)` for a Windows API call: `[WinError 5] Access is denied`, with the trailing dot
/// of the system message dropped as CPython does.
#[cfg(windows)]
fn errno_prefix(error: &io::Error) -> String {
    ctx_guard_common::winerror::win_prefix(error)
}

/// The `OSError` subclass Windows Python picks, through its Windows error to errno table.
#[cfg(windows)]
fn os_error_kind(error: &io::Error) -> &'static str {
    use ctx_guard_common::winerror::{errno_kind, to_errno};
    error
        .raw_os_error()
        .map_or("OSError", |code| errno_kind(to_errno(code)))
}

/// `repr(str)`: single quotes unless the text holds one and no double quote.
pub fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        push_repr_char(&mut out, c, quote);
    }
    out.push(quote);
    out
}

fn push_repr_char(out: &mut String, c: char, quote: char) {
    match c {
        '\\' => out.push_str("\\\\"),
        '\t' => out.push_str("\\t"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        c if c == quote => {
            out.push('\\');
            out.push(c);
        }
        c if is_printable(c) => out.push(c),
        c => out.push_str(&hex_escape(c as u32)),
    }
}

fn hex_escape(code: u32) -> String {
    match code {
        0..=0xff => format!("\\x{code:02x}"),
        0x100..=0xffff => format!("\\u{code:04x}"),
        _ => format!("\\U{code:08x}"),
    }
}

/// `str.isprintable` for the characters a path is likely to hold; unassigned code points are not
/// known here and count as printable.
fn is_printable(c: char) -> bool {
    let code = c as u32;
    if code < 0x20 || (0x7f..=0xa0).contains(&code) {
        return false;
    }
    !matches!(
        code,
        0xad | 0x600..=0x605
            | 0x61c
            | 0x6dd
            | 0x70f
            | 0x1680
            | 0x180e
            | 0x2000..=0x200f
            | 0x2028..=0x202f
            | 0x205f..=0x2064
            | 0x2066..=0x206f
            | 0x3000
            | 0xe000..=0xf8ff
            | 0xfeff
            | 0xfff9..=0xfffb
            | 0xe0001
            | 0xe0020..=0xe007f
            | 0xf0000..=0x10ffff
    )
}

#[cfg(test)]
mod tests {
    use super::py_repr;

    #[test]
    fn repr_picks_double_quotes_only_for_a_lone_single_quote() {
        assert_eq!(py_repr("a b"), "'a b'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("it's \"x\""), "'it\\'s \"x\"'");
    }

    #[test]
    fn repr_escapes_control_characters() {
        assert_eq!(py_repr("a\nb\x01\u{85}é"), "'a\\nb\\x01\\x85é'");
    }
}
