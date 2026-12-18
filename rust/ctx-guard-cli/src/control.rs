use crate::dashboard::{compiled_server, find_server, ours_is_running, python_server};
use crate::paths::{dirname, expand_home};
use crate::run::{run_captured, spawn_logged, Input};
use ctx_guard_common::pyout::{exit, say, warn};
use std::fs::{self, File, OpenOptions};
use std::process::Child;
use std::thread;
use std::time::{Duration, Instant};

const STOP_MARKER: &str = "dashboard-stopped";
const DASHBOARD_LOG: &str = "dashboard.log";
const START_WAIT: Duration = Duration::from_secs(10);
const STOP_WAIT: Duration = Duration::from_secs(5);
const TOOL_TIMEOUT: Duration = Duration::from_secs(5);
const ANSWER_POLL: Duration = Duration::from_millis(200);
const GONE_POLL: Duration = Duration::from_millis(100);

/// The actions of `ctx-guard dashboard start|stop|restart|status`.
pub const ACTIONS: [&str; 4] = ["start", "stop", "restart", "status"];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Compiled,
    Python,
}

#[derive(Debug, PartialEq)]
enum State {
    Ours(Option<i32>, Option<Kind>),
    Foreign(i32),
    Free,
}

fn context_path(name: &str) -> String {
    expand_home(&format!(".claude/context-guard/{name}"))
}

fn write_stop_marker() {
    let _ = fs::create_dir_all(dirname(&context_path(STOP_MARKER)));
    let _ = File::create(context_path(STOP_MARKER));
}

fn remove_stop_marker() {
    let _ = fs::remove_file(context_path(STOP_MARKER));
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

fn tool_output(words: &[&str]) -> Option<String> {
    run_captured(&argv(words), Input::Null, TOOL_TIMEOUT)
        .ok()
        .map(|done| done.stdout)
}

/// The pid listening on the port, from lsof; `None` when nothing listens or lsof is missing.
fn listener_pid(port: i64) -> Option<i32> {
    if cfg!(windows) {
        return None;
    }
    let spec = format!("-iTCP:{port}");
    let out = tool_output(&["lsof", "-nP", &spec, "-sTCP:LISTEN", "-t"])?;
    let word = out.split_whitespace().next()?;
    word.chars()
        .all(|c| c.is_ascii_digit())
        .then(|| word.parse().ok())
        .flatten()
}

fn process_command(pid: i32) -> String {
    tool_output(&["ps", "-p", &pid.to_string(), "-o", "command="])
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

fn is_compiled_word(word: &str) -> bool {
    word == "ctx-guard-dashboard" || word.ends_with("/ctx-guard-dashboard")
}

fn is_python_word(word: &str) -> bool {
    word == "dashboard/server.py" || word.ends_with("/dashboard/server.py")
}

fn is_relative_script_word(word: &str) -> bool {
    word == "server.py" || word == "./server.py"
}

fn has_relative_script(command: &str) -> bool {
    command.split_whitespace().any(is_relative_script_word)
}

fn last_dir_name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// The working directory of a process from lsof; empty when it cannot be read.
fn process_cwd(pid: i32) -> String {
    tool_output(&["lsof", "-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix('n').map(str::to_string))
        })
        .unwrap_or_default()
}

/// Our server when a whole path word matches; a bare `server.py` counts only when cwd is a dashboard directory.
fn server_kind(command: &str, cwd: &str) -> Option<Kind> {
    let mut words = command.split_whitespace();
    if words.clone().any(is_compiled_word) {
        Some(Kind::Compiled)
    } else if words.any(is_python_word)
        || (has_relative_script(command) && last_dir_name(cwd) == "dashboard")
    {
        Some(Kind::Python)
    } else {
        None
    }
}

fn command_kind(pid: i32, command: &str) -> Option<Kind> {
    let cwd = if has_relative_script(command) {
        process_cwd(pid)
    } else {
        String::new()
    };
    server_kind(command, &cwd)
}

fn dashboard_state(port: i64) -> State {
    let Some(pid) = listener_pid(port) else {
        return if ours_is_running(&port.to_string()) {
            State::Ours(None, None)
        } else {
            State::Free
        };
    };
    match command_kind(pid, &process_command(pid)) {
        Some(kind) => State::Ours(Some(pid), Some(kind)),
        None => State::Foreign(pid),
    }
}

fn report_port_in_use(port: i64, pid: i32) {
    warn(&format!(
        "Error: port {port} is held by another program (pid {pid}), not the ctx-guard dashboard."
    ));
    warn("Nothing was stopped. Use --port to pick another port.");
}

fn open_log() -> Option<File> {
    let path = context_path(DASHBOARD_LOG);
    let _ = fs::create_dir_all(dirname(&path));
    OpenOptions::new().create(true).append(true).open(path).ok()
}

fn launch_command(server: &str, port: &str) -> Vec<String> {
    compiled_server(server, port)
        .or_else(|| python_server(server, port))
        .unwrap_or_else(|| crate::dashboard::no_python(server))
}

fn wait_until_answers(port: &str, child: &mut Child) -> bool {
    let deadline = Instant::now() + START_WAIT;
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return false;
        }
        if ours_is_running(port) {
            return true;
        }
        thread::sleep(ANSWER_POLL);
    }
    false
}

fn start(port: i64, cli_file: &str) -> i64 {
    let port_text = port.to_string();
    let url = format!("http://localhost:{port}");
    match dashboard_state(port) {
        State::Foreign(pid) => {
            report_port_in_use(port, pid);
            return 1;
        }
        State::Ours(..) => {
            remove_stop_marker();
            say(&format!("✅ Dashboard already running at {url}"));
            return 0;
        }
        State::Free => remove_stop_marker(),
    }
    let server = find_server(cli_file);
    let command = launch_command(&server, &port_text);
    let log = context_path(DASHBOARD_LOG);
    say(&format!("📊 Starting ctx-guard dashboard at {url}"));
    let shown = if compiled_server(&server, &port_text).is_some() {
        command[0].as_str()
    } else {
        server.as_str()
    };
    say(&format!("   Server: {shown}"));
    say(&format!("   Log: {log}"));
    let child = open_log().and_then(|file| spawn_logged(&command, file).ok());
    let Some(mut child) = child else {
        warn(&format!("Error: could not start the dashboard. See {log}"));
        return 1;
    };
    if wait_until_answers(&port_text, &mut child) {
        say(&format!(
            "✅ Dashboard started at {url} (pid {})",
            child.id()
        ));
        return 0;
    }
    warn(&format!(
        "Error: the dashboard did not answer on port {port}. See {log}"
    ));
    1
}

#[cfg(unix)]
fn terminate(pid: i32) -> bool {
    let sent = unsafe { libc::kill(pid, libc::SIGTERM) } == 0;
    sent || std::io::Error::last_os_error().raw_os_error() != Some(libc::EPERM)
}

#[cfg(not(unix))]
fn terminate(_pid: i32) -> bool {
    true
}

#[cfg(unix)]
fn process_is_gone(pid: i32) -> bool {
    let alive = unsafe { libc::kill(pid, 0) } == 0
        || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
    !alive
}

#[cfg(not(unix))]
fn process_is_gone(_pid: i32) -> bool {
    true
}

fn wait_until_gone(pid: i32) -> bool {
    let deadline = Instant::now() + STOP_WAIT;
    while Instant::now() < deadline {
        if process_is_gone(pid) {
            return true;
        }
        thread::sleep(GONE_POLL);
    }
    process_is_gone(pid)
}

fn stop(port: i64) -> i64 {
    if cfg!(windows) {
        warn(
            "Stopping the dashboard is not supported on Windows. End the process in Task Manager.",
        );
        return 1;
    }
    let pid = match dashboard_state(port) {
        State::Foreign(pid) => {
            report_port_in_use(port, pid);
            return 1;
        }
        State::Ours(None, _) => {
            warn("Error: cannot find the dashboard process. Install lsof, or stop it by hand.");
            return 1;
        }
        State::Ours(Some(pid), _) => pid,
        State::Free => {
            write_stop_marker();
            say(&format!("ℹ️  Dashboard is not running on port {port}"));
            return 0;
        }
    };
    write_stop_marker();
    if !terminate(pid) {
        warn(&format!(
            "Error: not allowed to stop the dashboard (pid {pid})."
        ));
        return 1;
    }
    if wait_until_gone(pid) {
        say(&format!("🛑 Dashboard stopped (pid {pid})"));
        return 0;
    }
    warn(&format!(
        "Error: the dashboard (pid {pid}) is still running {} seconds after SIGTERM.",
        STOP_WAIT.as_secs()
    ));
    1
}

fn restart(port: i64, cli_file: &str) -> i64 {
    match stop(port) {
        0 => start(port, cli_file),
        failed => failed,
    }
}

fn server_label(kind: Option<Kind>) -> &'static str {
    match kind {
        Some(Kind::Compiled) => "compiled server",
        _ => "Python server.py",
    }
}

fn describe_running(url: &str, pid: Option<i32>, kind: Option<Kind>) -> String {
    match pid {
        None => format!("✅ Dashboard is running at {url}"),
        Some(pid) => format!(
            "✅ Dashboard is running at {url} (pid {pid}, {})",
            server_label(kind)
        ),
    }
}

fn status(port: i64) -> i64 {
    let state = dashboard_state(port);
    let running = match state {
        State::Foreign(pid) => {
            report_port_in_use(port, pid);
            return 1;
        }
        State::Ours(pid, kind) => {
            say(&describe_running(
                &format!("http://localhost:{port}"),
                pid,
                kind,
            ));
            true
        }
        State::Free => {
            say(&format!("❌ Dashboard is not running on port {port}"));
            false
        }
    };
    if std::path::Path::new(&context_path(STOP_MARKER)).exists() {
        say("   Stopped on purpose: a tray app of this version will not start it (older trays may). Run 'ctx-guard dashboard start' to undo.");
    }
    i64::from(!running)
}

/// `cmd_dashboard` with an action word: run it and exit with its status.
pub fn run_action(action: &str, port: &str, cli_file: &str) -> ! {
    let port: i64 = port.parse().unwrap_or(0);
    let code = match action {
        "start" => start(port, cli_file),
        "stop" => stop(port),
        "restart" => restart(port, cli_file),
        _ => status(port),
    };
    exit(code)
}

#[cfg(test)]
mod tests {
    use super::{describe_running, server_kind, server_label, Kind};

    #[test]
    fn only_our_two_servers_are_recognised() {
        let compiled = "/home/u/.claude/scripts/bin/ctx-guard-dashboard --dir /x --port 8765";
        assert_eq!(server_kind(compiled, ""), Some(Kind::Compiled));
        let python = "/usr/bin/python3 /home/u/.claude/scripts/dashboard/server.py --port 8765";
        assert_eq!(server_kind(python, ""), Some(Kind::Python));
        assert_eq!(server_kind("nginx: master process", ""), None);
        assert_eq!(server_kind("python3 -m http.server 8765", ""), None);
        assert_eq!(server_kind("", ""), None);
        assert_eq!(server_kind("vim /x/notdashboard/server.py", ""), None);
        assert_eq!(server_kind("/bin/x-ctx-guard-dashboard-old", ""), None);
        assert_eq!(server_kind("python3 server.py --port 1", ""), None);
        assert_eq!(
            server_kind("python3 server.py --port 1", "/a/dashboard"),
            Some(Kind::Python)
        );
        assert_eq!(server_kind("python3 server.py --port 1", "/a/other"), None);
    }

    #[test]
    fn the_status_line_names_the_server() {
        assert_eq!(server_label(Some(Kind::Compiled)), "compiled server");
        let line = describe_running("http://localhost:1", Some(7), Some(Kind::Python));
        assert_eq!(
            line,
            "✅ Dashboard is running at http://localhost:1 (pid 7, Python server.py)"
        );
        assert_eq!(
            describe_running("http://localhost:1", None, None),
            "✅ Dashboard is running at http://localhost:1"
        );
    }
}
