//! Runs a short command with a time limit and keeps its text output.
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(10);

fn read_all(mut stream: impl Read) -> Vec<u8> {
    let mut data = Vec::new();
    let _ = stream.read_to_end(&mut data);
    data
}

fn wait_within(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            return true;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        thread::sleep(POLL);
    }
}

/// The stdout of `program`, decoded with replacement characters; None when it cannot start or runs past `timeout`.
pub fn run_capture(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    run_capture_with_code(program, args, timeout).map(|(_, text)| text)
}

/// Like `run_capture`, with the exit code too (None when a signal ended it).
pub fn run_capture_with_code(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Option<(Option<i32>, String)> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take();
    let reader = thread::spawn(move || stdout.map(read_all).unwrap_or_default());
    let finished = wait_within(&mut child, timeout);
    let bytes = reader.join().unwrap_or_default();
    let code = child
        .try_wait()
        .ok()
        .flatten()
        .and_then(|status| status.code());
    finished.then(|| (code, String::from_utf8_lossy(&bytes).into_owned()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_exit_code_is_returned() {
        let (code, text) = run_capture_with_code("sh", &["-c", "exit 1"], DEFAULT_TIMEOUT).unwrap();
        assert_eq!((code, text.as_str()), (Some(1), ""));
    }

    #[test]
    fn output_is_returned() {
        assert_eq!(
            run_capture("echo", &["hi"], DEFAULT_TIMEOUT).as_deref(),
            Some("hi\n")
        );
    }

    #[test]
    fn a_slow_command_is_cut_off() {
        let started = Instant::now();
        assert_eq!(
            run_capture("sleep", &["5"], Duration::from_millis(200)),
            None
        );
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_missing_program_gives_nothing() {
        assert_eq!(
            run_capture("no-such-program-xyz", &[], DEFAULT_TIMEOUT),
            None
        );
    }

    #[test]
    fn bad_bytes_are_replaced() {
        let out = run_capture("printf", &["a\\377b"], DEFAULT_TIMEOUT);
        assert_eq!(out.as_deref(), Some("a\u{fffd}b"));
    }
}
