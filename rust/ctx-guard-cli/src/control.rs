use crate::dashboard::{compiled_server, find_server, ours_is_running, python_server};
use crate::paths::{dirname, expand_home, realpath};
use crate::run::{run_captured, spawn_logged, Input};
use ctx_guard_common::pyout::{exit, say, warn};
use std::fs::{self, File, OpenOptions};
use std::path::Path;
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

/// The pid on the first `netstat -ano` row that listens on `port`. A listening row has
/// no remote peer (`:0`), which holds in every Windows language, unlike the state word.
#[cfg(any(windows, test))]
fn netstat_listener(text: &str, port: i64) -> Option<i32> {
    let suffix = format!(":{port}");
    text.lines().find_map(|line| {
        let columns: Vec<&str> = line.split_whitespace().collect();
        let [_, local, remote, .., pid] = columns[..] else {
            return None;
        };
        if !local.ends_with(&suffix) || !remote.ends_with(":0") {
            return None;
        }
        pid.parse().ok()
    })
}

/// The pid listening on the port, from lsof (or netstat on Windows); `None` when nothing listens.
fn listener_pid(port: i64) -> Option<i32> {
    #[cfg(windows)]
    {
        let out = tool_output(&["netstat", "-ano", "-p", "TCP"])?;
        netstat_listener(&out, port)
    }
    #[cfg(not(windows))]
    {
        let spec = format!("-iTCP:{port}");
        let out = tool_output(&["lsof", "-nP", &spec, "-sTCP:LISTEN", "-t"])?;
        let word = out.split_whitespace().next()?;
        word.chars()
            .all(|c| c.is_ascii_digit())
            .then(|| word.parse().ok())
            .flatten()
    }
}

fn process_command(pid: i32) -> String {
    #[cfg(windows)]
    {
        let query =
            format!("(Get-CimInstance Win32_Process -Filter 'ProcessId={pid}').CommandLine");
        tool_output(&[
            "powershell",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &query,
        ])
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        tool_output(&["ps", "-p", &pid.to_string(), "-o", "command="])
            .map(|text| text.trim().to_string())
            .unwrap_or_default()
    }
}

/// A command word as a lower-case path with `/` separators, without an `.exe`
/// suffix, so Windows backslash paths read like the POSIX ones.
fn path_word(word: &str) -> String {
    let plain = word.replace('\\', "/").to_lowercase();
    plain
        .strip_suffix(".exe")
        .map(str::to_string)
        .unwrap_or(plain)
}

/// Folders whose servers are ours: this CLI's own install and the current HOME's install.
fn install_roots(cli_file: &str) -> Vec<String> {
    let own = dirname(&dirname(&realpath(cli_file)));
    let mut roots: Vec<String> = Vec::new();
    for base in [own, expand_home(".claude/scripts")] {
        for form in [base.clone(), realpath(&base)] {
            let root = path_word(&form).trim_end_matches('/').to_string();
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    roots
}

/// The path word, and its resolved form when it is an absolute path.
fn word_forms(word: &str) -> Vec<String> {
    let mut forms = vec![path_word(word)];
    if forms[0].contains('/') && Path::new(word).is_absolute() {
        forms.push(path_word(&realpath(word)));
    }
    forms
}

fn is_under_roots(word: &str, roots: &[String]) -> bool {
    word_forms(word).iter().any(|form| {
        roots.iter().any(|root| {
            form.strip_prefix(root.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        })
    })
}

fn is_compiled_word(word: &str, roots: &[String]) -> bool {
    path_word(word).ends_with("/ctx-guard-dashboard") && is_under_roots(word, roots)
}

fn is_python_word(word: &str, roots: &[String]) -> bool {
    path_word(word).ends_with("/dashboard/server.py") && is_under_roots(word, roots)
}

const MAX_PATH_WORDS: usize = 8;

/// A word that can begin an absolute path: a leading `/` or a Windows drive letter.
fn starts_a_path(word: &str) -> bool {
    let mut chars = word.chars();
    word.starts_with('/')
        || matches!((chars.next(), chars.next()), (Some(a), Some(':')) if a.is_alphabetic())
}

/// Every word, and every run of up to `MAX_PATH_WORDS` words that starts like an absolute path
/// and names an existing file, so a HOME with a space still reads as one path.
fn path_candidates(command: &str) -> Vec<String> {
    let words: Vec<&str> = command.split_whitespace().collect();
    let mut found: Vec<String> = words.iter().map(|word| word.to_string()).collect();
    for (start, first) in words.iter().enumerate() {
        if !starts_a_path(first) {
            continue;
        }
        let last = words.len().min(start + MAX_PATH_WORDS);
        for end in start + 1..last {
            let candidate = words[start..=end].join(" ");
            if Path::new(&candidate).is_file() {
                found.push(candidate);
            }
        }
    }
    found
}

fn is_relative_script_word(word: &str) -> bool {
    word == "server.py" || word == "./server.py"
}

fn has_relative_script(command: &str) -> bool {
    command.split_whitespace().any(is_relative_script_word)
}

fn is_install_dashboard_dir(cwd: &str, roots: &[String]) -> bool {
    let folder = path_word(cwd);
    let folder = folder.trim_end_matches('/');
    roots
        .iter()
        .any(|root| folder.strip_prefix(root.as_str()) == Some("/dashboard"))
}

/// The working directory of a process from lsof; empty when it cannot be read.
/// Windows has no cheap cwd read, so a bare `server.py` there is never treated as ours.
fn process_cwd(pid: i32) -> String {
    #[cfg(windows)]
    {
        let _ = pid;
        String::new()
    }
    #[cfg(not(windows))]
    {
        tool_output(&["lsof", "-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
            .and_then(|text| {
                text.lines()
                    .find_map(|line| line.strip_prefix('n').map(str::to_string))
            })
            .unwrap_or_default()
    }
}

/// The server of this install when a whole path word under the install folders matches; a bare
/// `server.py` counts only when cwd is the install's dashboard folder.
fn server_kind(command: &str, cwd: &str, roots: &[String]) -> Option<Kind> {
    let paths = path_candidates(command);
    if paths.iter().any(|word| is_compiled_word(word, roots)) {
        Some(Kind::Compiled)
    } else if paths.iter().any(|word| is_python_word(word, roots))
        || (has_relative_script(command) && is_install_dashboard_dir(cwd, roots))
    {
        Some(Kind::Python)
    } else {
        None
    }
}

fn command_kind(pid: i32, command: &str, roots: &[String]) -> Option<Kind> {
    let cwd = if has_relative_script(command) {
        process_cwd(pid)
    } else {
        String::new()
    };
    server_kind(command, &cwd, roots)
}

fn dashboard_state(port: i64, cli_file: &str) -> State {
    let Some(pid) = listener_pid(port) else {
        return if ours_is_running(&port.to_string()) {
            State::Ours(None, None)
        } else {
            State::Free
        };
    };
    match command_kind(pid, &process_command(pid), &install_roots(cli_file)) {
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
    match dashboard_state(port, cli_file) {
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

/// Ends a windowless console program such as the dashboard server with taskkill;
/// a pid already gone counts as sent.
#[cfg(windows)]
fn terminate(pid: i32) -> bool {
    let sent = tool_output(&["taskkill", "/PID", &pid.to_string(), "/T", "/F"]).is_some();
    sent || process_is_gone(pid)
}

#[cfg(not(unix))]
#[cfg(not(windows))]
fn terminate(_pid: i32) -> bool {
    true
}

#[cfg(unix)]
fn process_is_gone(pid: i32) -> bool {
    let alive = unsafe { libc::kill(pid, 0) } == 0
        || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
    !alive
}

#[cfg(windows)]
fn process_is_gone(pid: i32) -> bool {
    match tool_output(&[
        "tasklist",
        "/NH",
        "/FO",
        "CSV",
        "/FI",
        &format!("PID eq {pid}"),
    ]) {
        None => false,
        Some(text) => !text.lines().any(|line| {
            line.split(',')
                .nth(1)
                .is_some_and(|field| field.trim_matches('"') == pid.to_string())
        }),
    }
}

#[cfg(not(unix))]
#[cfg(not(windows))]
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

fn stop(port: i64, cli_file: &str) -> i64 {
    let pid = match dashboard_state(port, cli_file) {
        State::Foreign(pid) => {
            report_port_in_use(port, pid);
            return 1;
        }
        State::Ours(None, _) => {
            #[cfg(windows)]
            warn("Error: cannot find the dashboard process. End it in Task Manager, or stop it by hand.");
            #[cfg(not(windows))]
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
    #[cfg(windows)]
    let how = "taskkill";
    #[cfg(not(windows))]
    let how = "SIGTERM";
    warn(&format!(
        "Error: the dashboard (pid {pid}) is still running {} seconds after {how}.",
        STOP_WAIT.as_secs()
    ));
    1
}

fn restart(port: i64, cli_file: &str) -> i64 {
    match stop(port, cli_file) {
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

fn status(port: i64, cli_file: &str) -> i64 {
    let state = dashboard_state(port, cli_file);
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
        "stop" => stop(port, cli_file),
        "restart" => restart(port, cli_file),
        _ => status(port, cli_file),
    };
    exit(code)
}

#[cfg(test)]
mod tests {
    use super::{describe_running, netstat_listener, server_kind, server_label, Kind};

    const NETSTAT: &str = r#"
Active Connections

  Proto  Local Address          Foreign Address        State           PID
  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       1020
  TCP    127.0.0.1:18765        0.0.0.0:0              LISTENING       7
  TCP    127.0.0.1:8765         0.0.0.0:0              LISTENING       4242
  TCP    127.0.0.1:50000        127.0.0.1:8765         ESTABLISHED     99
"#;

    #[test]
    fn netstat_gives_the_pid_that_listens_on_the_port() {
        assert_eq!(netstat_listener(NETSTAT, 8765), Some(4242));
        assert_eq!(netstat_listener(NETSTAT, 9999), None);
    }

    fn roots() -> Vec<String> {
        vec!["/home/u/.claude/scripts".to_string()]
    }

    #[test]
    fn only_our_two_servers_are_recognised() {
        let roots = roots();
        let compiled = "/home/u/.claude/scripts/bin/ctx-guard-dashboard --dir /x --port 8765";
        assert_eq!(server_kind(compiled, "", &roots), Some(Kind::Compiled));
        let python = "/usr/bin/python3 /home/u/.claude/scripts/dashboard/server.py --port 8765";
        assert_eq!(server_kind(python, "", &roots), Some(Kind::Python));
        assert_eq!(server_kind("nginx: master process", "", &roots), None);
        assert_eq!(server_kind("python3 -m http.server 8765", "", &roots), None);
        assert_eq!(server_kind("", "", &roots), None);
        assert_eq!(
            server_kind("vim /x/notdashboard/server.py", "", &roots),
            None
        );
        assert_eq!(
            server_kind("/bin/x-ctx-guard-dashboard-old", "", &roots),
            None
        );
        assert_eq!(server_kind("python3 server.py --port 1", "", &roots), None);
        let install_dashboard = "/home/u/.claude/scripts/dashboard";
        assert_eq!(
            server_kind("python3 server.py --port 1", install_dashboard, &roots),
            Some(Kind::Python)
        );
        assert_eq!(
            server_kind("python3 server.py --port 1", "/a/other", &roots),
            None
        );
    }

    fn spaced_home() -> std::path::PathBuf {
        let home = std::env::temp_dir().join(format!("ctxg-spaced-{}", std::process::id()));
        let dashboard = home.join("John Smith \u{fc}/.claude/scripts/dashboard");
        std::fs::create_dir_all(&dashboard).unwrap();
        std::fs::write(dashboard.join("server.py"), "").unwrap();
        home
    }

    #[test]
    fn a_home_with_a_space_and_unicode_is_still_ours() {
        let home = spaced_home();
        let real_root = format!("{}/John Smith \u{fc}/.claude/scripts", home.display());
        let roots = vec![super::path_word(&real_root)];
        let python = format!("/usr/bin/python3 {real_root}/dashboard/server.py --port 8765");
        assert_eq!(server_kind(&python, "", &roots), Some(Kind::Python));
        let gone = format!("python3 {real_root}/dashboard/gone/dashboard/server.py");
        assert_eq!(server_kind(&gone, "", &roots), None);
        let other = format!("vim {}/notes.txt /x/dashboard/server.py", home.display());
        assert_eq!(server_kind(&other, "", &roots), None);
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn a_server_from_another_home_is_not_ours() {
        let roots = roots();
        let other_compiled = "/Users/real/.claude/scripts/bin/ctx-guard-dashboard --port 8765";
        assert_eq!(server_kind(other_compiled, "", &roots), None);
        let other_python = "python3 /Users/real/.claude/scripts/dashboard/server.py --port 8765";
        assert_eq!(server_kind(other_python, "", &roots), None);
        let other_dir = "/Users/real/.claude/scripts/dashboard";
        assert_eq!(server_kind("python3 server.py", other_dir, &roots), None);
        assert_eq!(
            server_kind("ctx-guard-dashboard --port 8765", "", &roots),
            None
        );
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
