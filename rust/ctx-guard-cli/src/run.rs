use crate::interrupt;
#[cfg(unix)]
use crate::paths;
use ctx_guard_common::pyerror::{class_name, errno_text, py_repr};
use std::io::{self, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Set by the Python script when it hands over, and kept from the tools this one starts.
pub const PYTHON_ENV: &str = "CTX_GUARD_CLI_PYTHON";

const POLL: Duration = Duration::from_millis(10);
/// How long `subprocess.run` lets a child finish after Ctrl+C before it kills it.
const INTERRUPT_GRACE: Duration = Duration::from_millis(250);

fn command(argv: &[String]) -> io::Result<Command> {
    refuse_unknown_format(&argv[0])?;
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]).env_remove(PYTHON_ENV);
    Ok(command)
}

/// Magic bytes `execve` accepts: a `#!` script, ELF, and Mach-O thin or fat in either byte order.
#[cfg(any(unix, test))]
const KNOWN_FORMATS: [&[u8]; 8] = [
    b"#!",
    b"\x7fELF",
    b"\xcf\xfa\xed\xfe",
    b"\xce\xfa\xed\xfe",
    b"\xfe\xed\xfa\xcf",
    b"\xfe\xed\xfa\xce",
    b"\xca\xfe\xba\xbe",
    b"\xca\xfe\xba\xbf",
];

#[cfg(any(unix, test))]
fn known_format(head: &[u8]) -> bool {
    KNOWN_FORMATS.iter().any(|magic| head.starts_with(magic))
}

#[cfg(unix)]
fn file_head(path: &str) -> Option<Vec<u8>> {
    let mut head = [0u8; 4];
    let read = std::fs::File::open(path)
        .and_then(|mut file| file.read(&mut head))
        .ok()?;
    Some(head[..read].to_vec())
}

/// Python starts children with `execve`, which fails with ENOEXEC for a file it cannot run,
/// where Rust's spawn would hand the file to `/bin/sh`. Such a file is refused the same way.
#[cfg(unix)]
fn refuse_unknown_format(program: &str) -> io::Result<()> {
    let Some(head) = paths::which(program).and_then(|path| file_head(&path)) else {
        return Ok(());
    };
    if known_format(&head) {
        return Ok(());
    }
    Err(io::Error::from_raw_os_error(libc::ENOEXEC))
}

#[cfg(not(unix))]
fn refuse_unknown_format(_program: &str) -> io::Result<()> {
    Ok(())
}

/// `Popen.returncode`: the exit code, or minus the signal that ended the child.
pub fn python_status(status: ExitStatus) -> i64 {
    if let Some(code) = status.code() {
        return i64::from(code);
    }
    signal_status(status)
}

#[cfg(unix)]
fn signal_status(status: ExitStatus) -> i64 {
    use std::os::unix::process::ExitStatusExt;
    -i64::from(status.signal().unwrap_or(0))
}

#[cfg(not(unix))]
fn signal_status(_status: ExitStatus) -> i64 {
    1
}

/// `str(error)` for an `OSError` from starting `program`.
pub fn spawn_error_text(error: &io::Error, program: &str) -> String {
    errno_text(error, program)
}

/// The traceback's last line for an `OSError` from starting `program`.
pub fn spawn_crash_line(error: &io::Error, program: &str) -> String {
    format!(
        "{}: {}",
        class_name(error),
        spawn_error_text(error, program)
    )
}

/// `str(TimeoutExpired)`.
pub fn timeout_text(argv: &[String], seconds: u64) -> String {
    let items: Vec<String> = argv.iter().map(|arg| py_repr(arg)).collect();
    format!(
        "Command '[{}]' timed out after {seconds} seconds",
        items.join(", ")
    )
}

/// How an inherited-output run ended.
pub enum Ended {
    Exited(i64),
    Interrupted,
}

fn stop_after_grace(child: &mut Child) {
    let deadline = Instant::now() + INTERRUPT_GRACE;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        thread::sleep(POLL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn wait_or_interrupt(child: &mut Child) -> io::Result<Ended> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Ended::Exited(python_status(status)));
        }
        if interrupt::pending() {
            stop_after_grace(child);
            return Ok(Ended::Interrupted);
        }
        thread::sleep(POLL);
    }
}

/// `subprocess.run(argv)` with the terminal shared; Ctrl+C ends it as `KeyboardInterrupt` would.
pub fn run_inherit(argv: &[String]) -> io::Result<Ended> {
    run_inherit_with(argv, &[])
}

/// `run_inherit` with extra environment values for the child.
pub fn run_inherit_with(argv: &[String], env: &[(&str, &str)]) -> io::Result<Ended> {
    let _guard = interrupt::catch();
    let mut child = command(argv)?.envs(env.iter().copied()).spawn()?;
    wait_or_interrupt(&mut child)
}

/// `subprocess.run(argv, input=text, stdout=PIPE, text=True)` with stderr shared; Ctrl+C ends it
/// as `KeyboardInterrupt` would.
pub fn run_fed(argv: &[String], env: &[(&str, &str)], input: &str) -> io::Result<(Ended, String)> {
    let _guard = interrupt::catch();
    let mut child = command(argv)?
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    feed_script(&mut child, Input::Script(input.to_string()));
    let out = child.stdout.take().map(reader);
    let ended = wait_or_interrupt(&mut child)?;
    Ok((ended, joined(out)))
}

/// What a captured run gave back, decoded the way `text=True` decodes it.
pub struct Captured {
    pub status: i64,
    pub stdout: String,
    pub stderr: String,
}

pub enum CaptureError {
    Spawn(io::Error),
    Timeout,
}

pub enum Input {
    Inherit,
    Null,
    Script(String),
}

fn reader(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        bytes
    })
}

/// `text=True` decoding: UTF-8 with `\r\n` and `\r` read as `\n`.
pub fn decode_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        thread::sleep(POLL);
    }
}

fn joined(handle: Option<thread::JoinHandle<Vec<u8>>>) -> String {
    let bytes = handle.and_then(|h| h.join().ok()).unwrap_or_default();
    decode_text(&bytes)
}

fn stdin_for(input: &Input) -> Stdio {
    match input {
        Input::Inherit => Stdio::inherit(),
        Input::Null => Stdio::null(),
        Input::Script(_) => Stdio::piped(),
    }
}

fn feed_script(child: &mut Child, input: Input) {
    let (Input::Script(text), Some(mut pipe)) = (input, child.stdin.take()) else {
        return;
    };
    thread::spawn(move || {
        let _ = pipe.write_all(text.as_bytes());
    });
}

/// `subprocess.run(argv, capture_output=True, text=True, timeout=...)`.
pub fn run_captured(
    argv: &[String],
    input: Input,
    timeout: Duration,
) -> Result<Captured, CaptureError> {
    let mut child = command(argv)
        .map_err(CaptureError::Spawn)?
        .stdin(stdin_for(&input))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(CaptureError::Spawn)?;
    feed_script(&mut child, input);
    let out = child.stdout.take().map(reader);
    let err = child.stderr.take().map(reader);
    let status = wait_with_timeout(&mut child, timeout).ok_or(CaptureError::Timeout)?;
    Ok(Captured {
        status: python_status(status),
        stdout: joined(out),
        stderr: joined(err),
    })
}

/// `subprocess.check_output(argv, text=True)`: stdout when the exit code is 0, stderr shared.
pub fn check_output(argv: &[String]) -> Option<String> {
    let output = command(argv)
        .ok()?
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output()
        .ok()?;
    output.status.success().then(|| decode_text(&output.stdout))
}

/// `subprocess.Popen(argv, stdout=DEVNULL, stderr=DEVNULL)`: started and left to run.
pub fn start_detached(argv: &[String]) -> io::Result<()> {
    command(argv)?
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

/// `subprocess.Popen(argv, stdin=DEVNULL, stdout=DEVNULL, stderr=DEVNULL)` in its own session
/// (on Windows detached from this console): the tray app keeps running after the command exits.
pub fn start_apart(argv: &[String]) -> io::Result<()> {
    let mut command = command(argv)?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut command);
    command.spawn().map(|_| ())
}

/// `subprocess.Popen(argv, stdin=DEVNULL, stdout=log, stderr=log, start_new_session=True)`.
pub fn spawn_logged(argv: &[String], log: std::fs::File) -> io::Result<Child> {
    let mut command = command(argv)?;
    command
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    detach(&mut command);
    command.spawn()
}

#[cfg(unix)]
fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
}

#[cfg(windows)]
fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

/// `subprocess.Popen(argv).wait() == 0`, as `webbrowser`'s generic browser runs a command.
pub fn run_ok(argv: &[String]) -> bool {
    command(argv)
        .and_then(|mut command| command.status())
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::{decode_text, known_format, timeout_text};

    #[test]
    fn knows_the_formats_execve_runs() {
        assert!(known_format(b"#!/bin/sh"));
        assert!(known_format(b"\x7fELF"));
        assert!(known_format(b"\xcf\xfa\xed\xfe"));
        assert!(known_format(b"\xca\xfe\xba\xbe"));
        assert!(!known_format(b"echo"));
        assert!(!known_format(b""));
    }

    #[test]
    fn words_timeouts_like_python() {
        let argv = vec!["pgrep".to_string(), "-x".into(), "it's".into()];
        assert_eq!(
            timeout_text(&argv, 5),
            "Command '['pgrep', '-x', \"it's\"]' timed out after 5 seconds"
        );
    }

    #[test]
    fn reads_newlines_like_text_mode() {
        assert_eq!(decode_text(b"a\r\nb\rc\n"), "a\nb\nc\n");
    }
}
