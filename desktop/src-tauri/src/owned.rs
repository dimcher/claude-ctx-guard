use std::path::Path;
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
    let done = Command::new(program).args(args).output().ok()?;
    Some(String::from_utf8_lossy(&done.stdout).to_string())
}

fn listener_pid(port: u16) -> Option<i32> {
    let spec = format!("-iTCP:{port}");
    let out = tool_output("lsof", &["-nP", &spec, "-sTCP:LISTEN", "-t"])?;
    out.split_whitespace().next()?.parse().ok()
}

fn process_command(pid: i32) -> String {
    tool_output("ps", &["-p", &pid.to_string(), "-o", "command="])
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

fn process_cwd(pid: i32) -> String {
    tool_output("lsof", &["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix('n').map(str::to_string))
        })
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

fn in_dashboard_dir(cwd: &str) -> bool {
    Path::new(cwd.trim_end_matches('/')).file_name() == Some("dashboard".as_ref())
}

/// Whether the command line is our dashboard server: a whole path word matches, never a substring.
/// A bare `server.py` counts only when the working directory is a dashboard directory.
pub fn is_our_server(command: &str, cwd: &str) -> bool {
    command
        .split_whitespace()
        .any(|word| is_compiled_word(word) || is_python_word(word))
        || (has_relative_script(command) && in_dashboard_dir(cwd))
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

#[cfg(not(unix))]
fn send_term(_pid: i32) -> bool {
    true
}

#[cfg(unix)]
fn is_gone(pid: i32) -> bool {
    let alive = unsafe { libc::kill(pid, 0) } == 0;
    !alive && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn is_gone(_pid: i32) -> bool {
    true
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
    if wait_gone(pid).await {
        Ok(())
    } else {
        Err(format!(
            "the dashboard (pid {pid}) is still running after SIGTERM"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::is_our_server;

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
    fn a_bare_server_py_needs_a_dashboard_working_directory() {
        assert!(is_our_server(
            "python3 server.py --port 8765",
            "/a/dashboard"
        ));
        assert!(!is_our_server("python3 server.py --port 8765", "/a/other"));
        assert!(!is_our_server("python3 server.py --port 8765", ""));
    }
}
