use std::process::Command;
use std::time::Duration;
use tokio::time::sleep;

const GONE_POLLS: u32 = 50;
const GONE_POLL: Duration = Duration::from_millis(100);

/// What was found on the dashboard port.
#[derive(Debug, PartialEq)]
pub enum Listener {
    Nobody,
    Ours(i32),
    Foreign(i32),
}

fn tool_output(program: &str, args: &[&str]) -> Option<String> {
    let mut command = Command::new(program);
    crate::proc::hide_console(command.args(args));
    let done = command.output().ok()?;
    Some(String::from_utf8_lossy(&done.stdout).to_string())
}

#[cfg(not(windows))]
fn listener_pid(port: u16) -> Option<i32> {
    let spec = format!("-iTCP:{port}");
    let out = tool_output("lsof", &["-nP", &spec, "-sTCP:LISTEN", "-t"])?;
    out.split_whitespace().next()?.parse().ok()
}

#[cfg(windows)]
fn listener_pid(port: u16) -> Option<i32> {
    let out = tool_output("netstat", &["-ano", "-p", "TCP"])?;
    netstat_listener(&out, port)
}

/// The pid on the first `netstat -ano` row that listens on `port`. A listening row has
/// no remote peer (`:0`), which holds in every Windows language, unlike the state word.
#[cfg(any(windows, test))]
fn netstat_listener(text: &str, port: u16) -> Option<i32> {
    let suffix = format!(":{port}");
    text.lines().find_map(|line| {
        let columns: Vec<&str> = line.split_whitespace().collect();
        let [_, local, remote, .., pid] = columns[..] else {
            return None;
        };
        (local.ends_with(&suffix) && remote.ends_with(":0")).then(|| pid.parse().ok())?
    })
}

#[cfg(not(windows))]
fn process_command(pid: i32) -> String {
    tool_output("ps", &["-p", &pid.to_string(), "-o", "command="])
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

#[cfg(windows)]
fn process_command(pid: i32) -> String {
    let query = format!("(Get-CimInstance Win32_Process -Filter 'ProcessId={pid}').CommandLine");
    tool_output(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", &query],
    )
    .map(|text| text.trim().to_string())
    .unwrap_or_default()
}

#[cfg(not(windows))]
fn process_cwd(pid: i32) -> String {
    tool_output("lsof", &["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix('n').map(str::to_string))
        })
        .unwrap_or_default()
}

#[cfg(windows)]
fn process_cwd(_pid: i32) -> String {
    String::new()
}

/// A command word as a path with `/` separators, without quotes, in lower case,
/// so `"C:\Users\u\bin\ctx-guard-dashboard.EXE"` and `/h/bin/ctx-guard-dashboard` read alike.
fn path_word(word: &str) -> String {
    let plain = word.trim_matches('"').replace('\\', "/").to_lowercase();
    plain
        .strip_suffix(".exe")
        .map(str::to_string)
        .unwrap_or(plain)
}

fn is_path_word(word: &str, tail: &str) -> bool {
    let word = path_word(word);
    word == tail || word.ends_with(&format!("/{tail}"))
}

fn is_compiled_word(word: &str) -> bool {
    is_path_word(word, "ctx-guard-dashboard")
}

fn is_absolute_word(word: &str) -> bool {
    word.starts_with('/') || word.as_bytes().get(1) == Some(&b':')
}

fn is_trusted_script(word: &str, trusted: &[String]) -> bool {
    let word = path_word(word);
    trusted.iter().any(|known| path_word(known) == word)
}

/// An absolute `server.py` path, which must be one of the places the app launches the server from.
fn is_python_word(word: &str, trusted: &[String]) -> bool {
    is_absolute_word(&path_word(word)) && is_trusted_script(word, trusted)
}

fn is_relative_script_word(word: &str) -> bool {
    !is_absolute_word(&path_word(word)) && is_path_word(word, "server.py")
}

fn has_relative_script(command: &str) -> bool {
    command.split_whitespace().any(is_relative_script_word)
}

/// Whether a relative script, seen from the working directory, is one of the trusted places.
fn is_trusted_from(cwd: &str, word: &str, trusted: &[String]) -> bool {
    let script = word.trim_start_matches("./");
    !cwd.is_empty()
        && is_trusted_script(&format!("{}/{script}", cwd.trim_end_matches('/')), trusted)
}

/// Whether the command line is our dashboard server: a whole path word matches, never a substring.
/// A relative `server.py` counts only when it is one of the places the app launches the server from.
pub fn is_our_server(command: &str, cwd: &str) -> bool {
    is_our_server_among(command, cwd, &crate::server::server_script_candidates())
}

fn is_our_server_among(command: &str, cwd: &str, trusted: &[String]) -> bool {
    command.split_whitespace().any(|word| {
        is_compiled_word(word)
            || is_python_word(word, trusted)
            || (is_relative_script_word(word) && is_trusted_from(cwd, word, trusted))
    })
}

fn classify(pid: i32) -> Listener {
    let command = process_command(pid);
    let cwd = if has_relative_script(&command) {
        process_cwd(pid)
    } else {
        String::new()
    };
    if is_our_server(&command, &cwd) {
        Listener::Ours(pid)
    } else {
        Listener::Foreign(pid)
    }
}

/// Who listens on the port, proved by lsof for the pid and ps for its command line.
pub fn listener_on(port: u16) -> Listener {
    match listener_pid(port) {
        Some(pid) => classify(pid),
        None => Listener::Nobody,
    }
}

#[cfg(unix)]
fn send_term(pid: i32) -> bool {
    let sent = unsafe { libc::kill(pid, libc::SIGTERM) } == 0;
    sent || std::io::Error::last_os_error().raw_os_error() != Some(libc::EPERM)
}

#[cfg(windows)]
fn send_term(pid: i32) -> bool {
    kill_tree(pid) || is_gone(pid)
}

#[cfg(not(any(unix, windows)))]
fn send_term(_pid: i32) -> bool {
    true
}

#[cfg(windows)]
fn force_stop(pid: i32) -> bool {
    kill_tree(pid)
}

#[cfg(not(windows))]
fn force_stop(_pid: i32) -> bool {
    false
}

/// Ends a process and its children at once. A windowless console program such as the
/// dashboard server ignores a polite `taskkill`, so there is no gentle form.
#[cfg(windows)]
pub fn kill_tree(pid: i32) -> bool {
    let mut command = Command::new("taskkill");
    crate::proc::hide_console(command.args(["/PID", &pid.to_string(), "/T", "/F"]));
    command.output().is_ok_and(|done| done.status.success())
}

#[cfg(unix)]
fn is_gone(pid: i32) -> bool {
    let alive = unsafe { libc::kill(pid, 0) } == 0;
    !alive && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(windows)]
fn is_gone(pid: i32) -> bool {
    let filter = format!("PID eq {pid}");
    tool_output("tasklist", &["/FI", &filter, "/NH", "/FO", "CSV"])
        .is_none_or(|text| !tasklist_has(&text, pid))
}

#[cfg(not(any(unix, windows)))]
fn is_gone(_pid: i32) -> bool {
    true
}

/// Whether `tasklist /FO CSV` lists the pid: its second quoted field.
#[cfg(any(windows, test))]
fn tasklist_has(text: &str, pid: i32) -> bool {
    let wanted = pid.to_string();
    text.lines()
        .filter_map(|line| line.split(',').nth(1))
        .any(|field| field.trim().trim_matches('"') == wanted)
}

async fn wait_gone(pid: i32) -> bool {
    for _ in 0..GONE_POLLS {
        if is_gone(pid) {
            return true;
        }
        sleep(GONE_POLL).await;
    }
    is_gone(pid)
}

/// Stop whichever dashboard server of ours listens on the port, whoever started it.
/// SIGTERM only. `Ok(true)` when one was stopped, `Ok(false)` when nobody listened;
/// an error says what blocked it (another program on the port, refused or ignored signal).
pub async fn stop_owned_listener(port: u16) -> Result<bool, String> {
    match listener_on(port) {
        Listener::Nobody => Ok(false),
        Listener::Foreign(pid) => Err(format!(
            "port {port} is held by another program (pid {pid}); nothing was stopped"
        )),
        Listener::Ours(pid) => stop_pid(pid).await.map(|_| true),
    }
}

async fn stop_pid(pid: i32) -> Result<(), String> {
    if !send_term(pid) {
        return Err(format!("not allowed to stop the dashboard (pid {pid})"));
    }
    if wait_gone(pid).await || force_stop(pid) && wait_gone(pid).await {
        Ok(())
    } else {
        Err(format!(
            "the dashboard (pid {pid}) is still running after the stop request"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{is_our_server_among, netstat_listener, tasklist_has};

    fn trusted() -> Vec<String> {
        [
            "/h/.claude/scripts/dashboard/server.py",
            r"C:\Users\u\.claude\scripts\dashboard\server.py",
        ]
        .map(str::to_string)
        .to_vec()
    }

    fn is_our_server(command: &str, cwd: &str) -> bool {
        is_our_server_among(command, cwd, &trusted())
    }

    #[test]
    fn only_whole_path_words_match() {
        assert!(is_our_server(
            "/h/.claude/scripts/bin/ctx-guard-dashboard --port 8765",
            ""
        ));
        assert!(is_our_server(
            "python3 /h/.claude/scripts/dashboard/server.py --port 8765",
            ""
        ));
        assert!(!is_our_server("vim /x/notdashboard/server.py", ""));
        assert!(!is_our_server("/bin/x-ctx-guard-dashboard-old", ""));
        assert!(!is_our_server("nginx: master process", ""));
    }

    #[test]
    fn a_dashboard_server_py_from_a_foreign_folder_is_not_ours() {
        assert!(!is_our_server("python3 /opt/other/dashboard/server.py", ""));
        assert!(!is_our_server(
            r"python.exe C:\work\app\dashboard\server.py",
            ""
        ));
        assert!(!is_our_server(
            "python3 /h2/.claude/scripts/dashboard/server.py",
            ""
        ));
    }

    #[test]
    fn a_relative_server_py_is_ours_only_from_a_place_the_app_launches_from() {
        let trusted = ["/h/.claude/scripts/dashboard/server.py".to_string()];
        let ours = |command: &str, cwd: &str| is_our_server_among(command, cwd, &trusted);
        assert!(ours(
            "python3 server.py --port 8765",
            "/h/.claude/scripts/dashboard"
        ));
        assert!(ours("python3 ./server.py", "/h/.claude/scripts/dashboard/"));
        assert!(ours("python3 dashboard/server.py", "/h/.claude/scripts"));
        assert!(!ours(
            "python3 server.py --port 8765",
            "/work/shop/dashboard"
        ));
        assert!(!ours("python3 dashboard/server.py", "/work/shop"));
        assert!(!ours("python3 dashboard/server.py", ""));
        assert!(!ours("python3 server.py --port 8765", ""));
    }

    #[test]
    fn windows_paths_match_with_either_separator_and_an_exe_suffix() {
        assert!(is_our_server(
            r#""C:\Users\u\.claude\scripts\bin\ctx-guard-dashboard.exe" --dir C:\x --port 8765"#,
            ""
        ));
        assert!(is_our_server(
            r"C:\Python313\python.exe C:\Users\u\.claude\scripts\dashboard\server.py --port 8765",
            ""
        ));
        assert!(is_our_server(
            "C:/Users/u/.claude/scripts/dashboard/server.py",
            ""
        ));
        assert!(!is_our_server(r"C:\tools\x-ctx-guard-dashboard.exe", ""));
        assert!(!is_our_server(r"C:\tools\notdashboard\server.py", ""));
    }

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
        assert_eq!(netstat_listener(NETSTAT, 135), Some(1020));
        assert_eq!(netstat_listener(NETSTAT, 9000), None);
    }

    #[test]
    fn tasklist_lists_the_pid_only_when_it_is_running() {
        let running = "\"python.exe\",\"4242\",\"Console\",\"1\",\"20,000 K\"\n";
        assert!(tasklist_has(running, 4242));
        assert!(!tasklist_has(running, 424));
        assert!(!tasklist_has(
            "INFO: No tasks are running which match the specified criteria.",
            4242
        ));
    }
}
