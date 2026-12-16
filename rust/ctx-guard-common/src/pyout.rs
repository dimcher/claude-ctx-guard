use std::io::{self, IsTerminal, Write};
use std::sync::Mutex;

/// Python's block buffer size: past it the buffered text goes out.
const BUFFER_LIMIT: usize = 8192;

/// Text printed but not yet written, as Python's stdout holds it when it is not a terminal.
static PENDING: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn write_now(bytes: &[u8]) {
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(bytes);
    let _ = stdout.flush();
}

/// `sys.stdout.write(text)`: a terminal gets each finished line at once; a pipe gets the text
/// when the buffer fills or the program ends, so output written in between comes first.
pub fn put(text: &str) {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    pending.extend_from_slice(text.as_bytes());
    let line_done = io::stdout().is_terminal() && text.contains('\n');
    if line_done || pending.len() > BUFFER_LIMIT {
        write_now(&pending);
        pending.clear();
    }
}

/// `print(text)`.
pub fn say(text: &str) {
    put(&format!("{text}\n"));
}

/// `print(text, file=sys.stderr)`: stderr is written at once.
pub fn warn(text: &str) {
    let _ = writeln!(io::stderr(), "{text}");
}

/// `sys.stdout.flush()`, as `input()` and the exit do it.
pub fn flush() {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if !pending.is_empty() {
        write_now(&pending);
        pending.clear();
    }
}

/// `sys.exit(status)`: flush stdout, then exit with the status as the OS keeps it.
pub fn exit(status: i64) -> ! {
    flush();
    std::process::exit(os_status(status))
}

#[cfg(unix)]
fn os_status(status: i64) -> i32 {
    status.rem_euclid(256) as i32
}

#[cfg(not(unix))]
fn os_status(status: i64) -> i32 {
    status as i32
}

/// An error Python does not catch: the traceback goes to stderr first, then stdout is
/// flushed as the interpreter shuts down, and the exit status is 1.
pub fn crash(line: &str) -> ! {
    warn(&format!("Traceback (most recent call last):\n{line}"));
    exit(1)
}
