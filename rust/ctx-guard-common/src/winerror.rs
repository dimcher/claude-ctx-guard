#[cfg(windows)]
use std::io;

const EPERM: i32 = 1;
const ENOENT: i32 = 2;
const ESRCH: i32 = 3;
const EINTR: i32 = 4;
const E2BIG: i32 = 7;
const ENOEXEC: i32 = 8;
const EBADF: i32 = 9;
const ECHILD: i32 = 10;
const EAGAIN: i32 = 11;
const ENOMEM: i32 = 12;
const EACCES: i32 = 13;
const EEXIST: i32 = 17;
const EXDEV: i32 = 18;
const ENOTDIR: i32 = 20;
const EISDIR: i32 = 21;
const EINVAL: i32 = 22;
const EMFILE: i32 = 24;
const ENOSPC: i32 = 28;
const EPIPE: i32 = 32;
const ENOTEMPTY: i32 = 41;
const EILSEQ: i32 = 42;

/// CPython's `winerror_to_errno` (PC/errmap.h), with the errno numbers of the Windows C runtime.
pub fn to_errno(winerror: i32) -> i32 {
    match winerror {
        2 | 3 | 15 | 18 | 53 | 67 | 161 | 206 => ENOENT,
        10 => E2BIG,
        11 | 188..=202 => ENOEXEC,
        6 | 114 | 130 => EBADF,
        128 | 129 => ECHILD,
        89 | 164 | 215 => EAGAIN,
        7..=9 | 1816 => ENOMEM,
        5 | 16 | 19..=36 | 65 | 82 | 83 | 108 | 132 | 158 | 167 => EACCES,
        80 | 183 => EEXIST,
        17 => EXDEV,
        267 => ENOTDIR,
        4 => EMFILE,
        112 => ENOSPC,
        109 | 232 => EPIPE,
        145 => ENOTEMPTY,
        1113 => EILSEQ,
        _ => EINVAL,
    }
}

/// The `OSError` subclass Python picks for an errno number of the Windows C runtime.
pub fn errno_kind(errno: i32) -> &'static str {
    match errno {
        EACCES | EPERM => "PermissionError",
        ENOENT => "FileNotFoundError",
        EEXIST => "FileExistsError",
        EISDIR => "IsADirectoryError",
        ENOTDIR => "NotADirectoryError",
        EAGAIN => "BlockingIOError",
        ECHILD => "ChildProcessError",
        EPIPE => "BrokenPipeError",
        EINTR => "InterruptedError",
        ESRCH => "ProcessLookupError",
        _ => "OSError",
    }
}

/// True when Python raises `PermissionError` for this Windows error code.
pub fn is_permission_error(winerror: i32) -> bool {
    errno_kind(to_errno(winerror)) == "PermissionError"
}

/// The system message as CPython keeps it: the `(os error N)` Rust adds is dropped, and so are
/// trailing spaces, line breaks and dots.
pub fn trimmed_message(text: &str, code: i32) -> &str {
    let suffix = format!(" (os error {code})");
    text.strip_suffix(suffix.as_str())
        .unwrap_or(text)
        .trim_end_matches(|c: char| c <= ' ' || c == '.')
}

/// `str(OSError)` up to the file name for a Windows API call: `[WinError 5] Access is denied`.
#[cfg(windows)]
pub fn win_prefix(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => format!(
            "[WinError {code}] {}",
            trimmed_message(&error.to_string(), code)
        ),
        None => error.to_string(),
    }
}

/// `str(OSError)` up to the file name for a C runtime call such as `open()`, which reports the
/// errno the runtime picked: `[Errno 13] Permission denied`.
#[cfg(windows)]
pub fn crt_prefix(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => {
            let errno = to_errno(code);
            format!("[Errno {errno}] {}", crt_strerror(errno))
        }
        None => error.to_string(),
    }
}

#[cfg(windows)]
fn crt_strerror(errno: i32) -> String {
    let text = unsafe { std::ffi::CStr::from_ptr(libc::strerror(errno)) };
    text.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::{errno_kind, is_permission_error, to_errno, trimmed_message};

    #[test]
    fn trailing_dots_and_line_breaks_are_dropped_like_cpython() {
        assert_eq!(
            trimmed_message("Access is denied. (os error 5)", 5),
            "Access is denied"
        );
        assert_eq!(
            trimmed_message("The system cannot find the file specified.\r\n", 2),
            "The system cannot find the file specified"
        );
        assert_eq!(trimmed_message("a.b ..", 1), "a.b");
    }

    #[test]
    fn sharing_and_lock_violations_are_permission_errors() {
        for code in [5, 32, 33] {
            assert!(is_permission_error(code), "{code}");
        }
        assert!(!is_permission_error(2));
        assert!(!is_permission_error(17));
    }

    #[test]
    fn windows_codes_map_to_the_errno_python_reports() {
        assert_eq!(to_errno(2), 2);
        assert_eq!(to_errno(5), 13);
        assert_eq!(to_errno(183), 17);
        assert_eq!(to_errno(267), 20);
        assert_eq!(to_errno(9999), 22);
        assert_eq!(errno_kind(to_errno(80)), "FileExistsError");
        assert_eq!(errno_kind(to_errno(87)), "OSError");
    }
}
