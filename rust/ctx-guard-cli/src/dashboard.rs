use crate::browser;
use crate::control::{run_action, ACTIONS};
use crate::hooks::{brew_prefix, compiled_tool};
use crate::http;
use crate::paths::{abspath, dirname, expand_home, is_file, join, realpath};
use crate::python::preferred_python;
use crate::run::{run_inherit, spawn_crash_line, Ended};
use ctx_guard_common::pyint::PyInt;
use ctx_guard_common::pyjson::{parse, Value};
use ctx_guard_common::pyout::{crash, exit, say, warn};
use std::thread;
use std::time::Duration;

const DEFAULT_PORT: i64 = 8765;
const BROWSER_DELAY: Duration = Duration::from_millis(1500);

/// The `--port N` loop: the last valid `--port` wins; a bad number stops with an error.
pub(crate) fn parse_port(args: &[String]) -> PyInt {
    let mut port = PyInt::from_i64(DEFAULT_PORT);
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--port" && i + 1 < args.len() {
            port = PyInt::parse(&args[i + 1]).unwrap_or_else(|| {
                warn(&format!("Error: invalid port number '{}'", args[i + 1]));
                exit(1)
            });
            i += 2;
        } else {
            i += 1;
        }
    }
    port
}

fn server_candidates(cli_file: &str) -> Vec<String> {
    let script_dir = dirname(&realpath(cli_file));
    let mut candidates = vec![
        join(&[&script_dir, "..", "dashboard", "server.py"]),
        join(&[&script_dir, "dashboard", "server.py"]),
        join(&[&script_dir, "..", "libexec", "dashboard", "server.py"]),
    ];
    if let Some(prefix) = brew_prefix() {
        candidates.push(join(&[
            &prefix,
            "opt",
            "claude-ctx-guard",
            "libexec",
            "dashboard",
            "server.py",
        ]));
    }
    candidates.push(expand_home(".claude/scripts/dashboard/server.py"));
    candidates
}

/// The first candidate whose folder holds `index.html`: the compiled server needs only
/// the folder, so `server.py` itself may be missing.
fn first_dashboard_server(candidates: Vec<String>) -> Option<String> {
    candidates
        .into_iter()
        .find(|c| is_file(&join(&[&dirname(c), "index.html"])))
}

pub(crate) fn find_server(cli_file: &str) -> String {
    match first_dashboard_server(server_candidates(cli_file)) {
        Some(path) => abspath(&path),
        None => {
            warn("Error: dashboard/index.html not found.");
            warn("Searched: repo dashboard/, Homebrew libexec/dashboard/, ~/.claude/scripts/dashboard/");
            exit(1)
        }
    }
}

/// `x in data` for `json.loads` output: a dict's keys, a list's items, a string's text.
fn contains(data: &Value, key: &str) -> bool {
    match data {
        Value::Dict(pairs) => pairs.iter().any(|(k, _)| k == key),
        Value::List(items) => items
            .iter()
            .any(|item| matches!(item, Value::Str(s) if s == key)),
        Value::Str(text) => text.contains(key),
        _ => false,
    }
}

fn json_body(bytes: &[u8]) -> Option<Value> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    parse(std::str::from_utf8(bytes).ok()?).ok()
}

/// Whether our dashboard already answers on this port.
pub(crate) fn ours_is_running(port: &str) -> bool {
    let Ok(port) = port.parse::<i64>() else {
        return false;
    };
    let Some(reply) = http::get(port, "/api/stats").filter(|r| r.status == 200) else {
        return false;
    };
    reply
        .body()
        .and_then(|body| json_body(&body))
        .is_some_and(|data| contains(&data, "log_entries") && contains(&data, "hooks"))
}

pub(crate) fn python_server(server: &str, port: &str) -> Option<Vec<String>> {
    let python = preferred_python()?;
    if !is_file(server) {
        warn("Error: dashboard/server.py not found.");
        exit(1)
    }
    Some(vec![python, server.into(), "--port".into(), port.into()])
}

pub(crate) fn compiled_server(server: &str, port: &str) -> Option<Vec<String>> {
    let binary = compiled_tool("ctx-guard-dashboard")?;
    Some(vec![
        binary,
        "--dir".into(),
        dirname(server),
        "--port".into(),
        port.into(),
    ])
}

pub(crate) fn no_python(server: &str) -> ! {
    warn(&format!(
        "Error: {server} needs Python 3, and python3 was not found."
    ));
    warn("Install Python 3, or run install.sh again to get the compiled ctx-guard-dashboard.");
    exit(1)
}

fn run_python_server(server: &str, port: &str) -> Ended {
    let argv = python_server(server, port).unwrap_or_else(|| no_python(server));
    run_inherit(&argv).unwrap_or_else(|error| crash(&spawn_crash_line(&error, &argv[0])))
}

/// `run_dashboard`: a compiled server that fails or cannot start hands over to server.py.
fn run_dashboard(compiled: Option<Vec<String>>, server: &str, port: &str) -> Ended {
    let Some(argv) = compiled else {
        return run_python_server(server, port);
    };
    let failure = match run_inherit(&argv) {
        Ok(Ended::Exited(status)) if status <= 0 => return Ended::Exited(status),
        Ok(Ended::Interrupted) => return Ended::Interrupted,
        Ok(Ended::Exited(status)) => format!("exited with {status}"),
        Err(_) => "could not start".to_string(),
    };
    warn(&format!(
        "   The compiled server {failure}; starting {server} instead"
    ));
    run_python_server(server, port)
}

fn open_browser_later(url: String) {
    thread::spawn(move || {
        thread::sleep(BROWSER_DELAY);
        browser::open(&url);
    });
}

fn reject_unknown_action(args: &[String]) {
    if args.first().is_some_and(|first| !first.starts_with('-')) {
        warn("Usage: ctx-guard dashboard [start|stop|restart|status] [--port N]");
        exit(2)
    }
}

/// `cmd_dashboard`: start the web dashboard and open it, or open the one already running.
pub fn dashboard(args: &[String], cli_file: &str) -> ! {
    if let Some(action) = args.first().filter(|a| ACTIONS.contains(&a.as_str())) {
        run_action(action, &parse_port(&args[1..]).to_string(), cli_file)
    }
    reject_unknown_action(args);
    let port = parse_port(args).to_string();
    let server = find_server(cli_file);
    let url = format!("http://localhost:{port}");
    if ours_is_running(&port) {
        say(&format!("✅ Dashboard already running at {url}"));
        browser::open(&url);
        exit(0)
    }
    say(&format!("📊 Starting ctx-guard dashboard at {url}"));
    let compiled = compiled_server(&server, &port);
    let shown = compiled
        .as_ref()
        .map_or(server.as_str(), |argv| argv[0].as_str());
    say(&format!("   Server: {shown}"));
    say("   Press Ctrl+C to stop\n");
    open_browser_later(url);
    match run_dashboard(compiled, &server, &port) {
        Ended::Exited(status) => exit(status),
        Ended::Interrupted => {
            say("\nShutting down dashboard.");
            exit(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{contains, first_dashboard_server, json_body};
    use ctx_guard_common::pyjson::Value;
    use std::path::{Path, PathBuf};

    fn dashboard_folder(name: &str, files: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ctxguard-dash-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for file in files {
            std::fs::write(dir.join(file), "").unwrap();
        }
        dir
    }

    fn server_in(dir: &Path) -> String {
        dir.join("server.py").to_string_lossy().to_string()
    }

    #[test]
    fn the_dashboard_is_found_by_index_html_in_search_order() {
        let without = dashboard_folder("order-a", &["server.py"]);
        let with = dashboard_folder("order-b", &["index.html", "server.py"]);
        let later = dashboard_folder("order-c", &["index.html"]);
        let found = first_dashboard_server(vec![
            server_in(&without),
            server_in(&with),
            server_in(&later),
        ]);
        assert_eq!(found, Some(server_in(&with)));
    }

    #[test]
    fn a_folder_with_index_html_and_no_server_py_is_found() {
        let dir = dashboard_folder("no-py", &["index.html"]);
        assert_eq!(
            first_dashboard_server(vec![server_in(&dir)]),
            Some(server_in(&dir))
        );
    }

    #[test]
    fn a_folder_with_only_server_py_is_not_a_dashboard() {
        let dir = dashboard_folder("only-py", &["server.py"]);
        assert_eq!(first_dashboard_server(vec![server_in(&dir)]), None);
    }

    #[test]
    fn checks_membership_like_python_in() {
        let dict = json_body(br#"{"log_entries": 1, "hooks": []}"#).unwrap();
        assert!(contains(&dict, "hooks"));
        let list = json_body(br#"["hooks", 1]"#).unwrap();
        assert!(contains(&list, "hooks") && !contains(&list, "log_entries"));
        assert!(contains(&Value::Str("my hooks".into()), "hooks"));
        assert!(!contains(&Value::Int("1".into()), "hooks"));
        assert!(json_body(b"\xef\xbb\xbf{}").is_some());
    }
}
