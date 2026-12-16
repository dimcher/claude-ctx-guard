use std::io;

/// Python's `repr()` of a string: single quotes unless the text holds only `'`, with escapes.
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
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        c if c == quote => {
            out.push('\\');
            out.push(c);
        }
        c if (c as u32) < 0x20 || (0x7f..0xa0).contains(&(c as u32)) => {
            out.push_str(&format!("\\x{:02x}", c as u32))
        }
        c => out.push(c),
    }
}

/// The `strerror` text Python shows: the OS message without Rust's ` (os error N)` tail.
pub fn strerror(error: &io::Error) -> String {
    let text = error.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

#[cfg(unix)]
fn class_for_errno(code: i32) -> &'static str {
    match code {
        libc::ENOENT => "FileNotFoundError",
        libc::EEXIST => "FileExistsError",
        libc::EACCES | libc::EPERM => "PermissionError",
        libc::EISDIR => "IsADirectoryError",
        libc::ENOTDIR => "NotADirectoryError",
        libc::EINTR => "InterruptedError",
        libc::ECHILD => "ChildProcessError",
        libc::ESRCH => "ProcessLookupError",
        libc::ETIMEDOUT => "TimeoutError",
        libc::EPIPE | libc::ESHUTDOWN => "BrokenPipeError",
        libc::ECONNREFUSED => "ConnectionRefusedError",
        libc::ECONNRESET => "ConnectionResetError",
        libc::ECONNABORTED => "ConnectionAbortedError",
        libc::EAGAIN | libc::EALREADY | libc::EINPROGRESS => "BlockingIOError",
        _ => "OSError",
    }
}

#[cfg(not(unix))]
fn class_for_errno(_code: i32) -> &'static str {
    "OSError"
}

fn class_for_kind(kind: io::ErrorKind) -> &'static str {
    match kind {
        io::ErrorKind::NotFound => "FileNotFoundError",
        io::ErrorKind::AlreadyExists => "FileExistsError",
        io::ErrorKind::PermissionDenied => "PermissionError",
        io::ErrorKind::TimedOut => "TimeoutError",
        io::ErrorKind::BrokenPipe => "BrokenPipeError",
        io::ErrorKind::ConnectionRefused => "ConnectionRefusedError",
        _ => "OSError",
    }
}

/// The `OSError` subclass Python raises for this error.
pub fn class_name(error: &io::Error) -> &'static str {
    match error.raw_os_error() {
        Some(code) if class_for_errno(code) != "OSError" => class_for_errno(code),
        Some(_) => "OSError",
        None => class_for_kind(error.kind()),
    }
}

/// `str(OSError)` for a call on one path: `[Errno 2] No such file or directory: 'name'`.
pub fn errno_text(error: &io::Error, path: &str) -> String {
    match error.raw_os_error() {
        Some(code) => format!("[Errno {code}] {}: {}", strerror(error), py_repr(path)),
        None => format!("{}: {}", strerror(error), py_repr(path)),
    }
}

/// `str(OSError)` for a call on two paths, as `os.replace` raises it.
pub fn errno_text2(error: &io::Error, source: &str, target: &str) -> String {
    format!("{} -> {}", errno_text(error, source), py_repr(target))
}

/// The last line of the traceback Python prints for this error on `path`.
pub fn traceback_line(error: &io::Error, path: &str) -> String {
    format!("{}: {}", class_name(error), errno_text(error, path))
}

#[cfg(test)]
mod tests {
    use super::py_repr;

    #[test]
    fn quotes_like_python_repr() {
        assert_eq!(py_repr("a/b"), "'a/b'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("a'\"b"), "'a\\'\"b'");
        assert_eq!(py_repr("x\ny\u{1}"), "'x\\ny\\x01'");
    }

    #[cfg(unix)]
    #[test]
    fn formats_os_errors_like_python() {
        use super::{errno_text, traceback_line};
        use std::io;
        let error = io::Error::from_raw_os_error(libc::ENOENT);
        assert_eq!(
            errno_text(&error, "/x"),
            "[Errno 2] No such file or directory: '/x'"
        );
        let denied = io::Error::from_raw_os_error(libc::EACCES);
        assert_eq!(
            traceback_line(&denied, "/y"),
            "PermissionError: [Errno 13] Permission denied: '/y'"
        );
    }
}
