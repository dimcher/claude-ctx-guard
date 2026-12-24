mod compute;
mod config;
mod http;
mod info;
mod isotime;
mod jsonl;
mod live;
mod localtime;
mod output;
mod pytext;
mod recall;
mod routes;
mod sessions;
mod url;
mod values;

use crate::http::{read_request, Outcome};
use crate::live::Store;
use crate::routes::{dispatch, module_path, App};
use std::io::{BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// Python raised inside a request handler: the connection closes with no answer.
pub use ctx_guard_common::pynum::Crash;
use ctx_guard_common::{bigint, pykeys as keys, pynum as num};

const DEFAULT_PORT: u16 = 8765;
const MIN_PORT: i64 = 1024;
const MAX_PORT: i64 = 65535;
const HANDLER_STACK: usize = 256 * 1024 * 1024;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    SHUTDOWN.store(true, Ordering::SeqCst);
}

fn install_signal_handlers() {
    let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    unsafe {
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
    }
}

/// The command line: `--port N` as the Python server takes it, and `--dir` for the dashboard files.
struct Args {
    port: Option<String>,
    dir: Option<String>,
}

enum ArgError {
    Missing(&'static str),
    Unknown(String),
}

fn take_value(
    name: &'static str,
    arg: &str,
    rest: &mut impl Iterator<Item = String>,
) -> Result<Option<String>, ArgError> {
    if let Some(value) = arg.strip_prefix(&format!("{name}=")) {
        return Ok(Some(value.to_string()));
    }
    if arg == name {
        return rest.next().map(Some).ok_or(ArgError::Missing(name));
    }
    Ok(None)
}

fn parse_args(raw: Vec<String>) -> Result<Args, ArgError> {
    let mut args = Args {
        port: None,
        dir: None,
    };
    let mut rest = raw.into_iter();
    while let Some(arg) = rest.next() {
        if let Some(port) = take_value("--port", &arg, &mut rest)? {
            args.port = Some(port);
        } else if let Some(dir) = take_value("--dir", &arg, &mut rest)? {
            args.dir = Some(dir);
        } else {
            return Err(ArgError::Unknown(arg));
        }
    }
    Ok(args)
}

const USAGE: &str = "usage: ctx-guard-dashboard [-h] [--port PORT] [--dir DIR]";

fn usage_error(text: &str) -> ExitCode {
    eprintln!("{USAGE}\nctx-guard-dashboard: error: {text}");
    ExitCode::from(2)
}

fn default_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    let bin = exe.parent().map(PathBuf::from).unwrap_or_default();
    bin.join("..").join("dashboard")
}

fn dashboard_dir(arg: Option<&str>) -> PathBuf {
    let dir = arg.map(PathBuf::from).unwrap_or_else(default_dir);
    ctx_guard_common::canonical(&dir).unwrap_or(dir)
}

fn make_app(port: u16, dir: PathBuf) -> &'static App {
    let home = ctx_guard_common::home();
    let store = Store::new(&home, module_path(&dir));
    Box::leak(Box::new(App {
        port,
        dashboard_dir: dir,
        started_at: info::now_seconds(),
        store: Mutex::new(store),
        shutdown: &SHUTDOWN,
        version_file: home.join(".claude").join("scripts").join("VERSION"),
        started_epoch: ctx_guard_common::now_secs(),
    }))
}

fn handle_connection(app: &App, stream: TcpStream) {
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_half);
    if let Ok(Outcome::Request(request)) = read_request(&mut reader, &stream) {
        let _ = dispatch(app, &request, &mut reader, &stream);
    }
    let mut writer = &stream;
    let _ = writer.flush();
    let _ = stream.shutdown(Shutdown::Write);
}

fn spawn_handler(app: &'static App, stream: TcpStream) {
    let _ = stream.set_nonblocking(false);
    let started = std::thread::Builder::new()
        .stack_size(HANDLER_STACK)
        .spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                handle_connection(app, stream)
            }));
        });
    drop(started);
}

fn serve(app: &'static App, listener: TcpListener) {
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    while !SHUTDOWN.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => spawn_handler(app, stream),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn print_banner(port: u16) {
    println!("Dashboard: http://127.0.0.1:{port}");
    println!("API:       http://127.0.0.1:{port}/api/stats");
    println!("SSE:       http://127.0.0.1:{port}/api/live");
    println!("Press Ctrl+C to stop");
}

fn checked_port(text: Option<&str>) -> Result<u16, ExitCode> {
    let Some(text) = text else {
        return Ok(DEFAULT_PORT);
    };
    let Some(port) = pytext::py_int(text) else {
        let shown = pytext::py_repr(text);
        return Err(usage_error(&format!(
            "argument --port: invalid int value: {shown}"
        )));
    };
    match port.to_i64() {
        Some(port) if (MIN_PORT..=MAX_PORT).contains(&port) => Ok(port as u16),
        _ => {
            eprintln!("Error: port must be between {MIN_PORT} and {MAX_PORT}");
            Err(ExitCode::from(1))
        }
    }
}

fn run_server(args: Args) -> ExitCode {
    let port = match checked_port(args.port.as_deref()) {
        Ok(port) => port,
        Err(code) => return code,
    };
    let app = make_app(port, dashboard_dir(args.dir.as_deref()));
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("Error: cannot listen on 127.0.0.1:{port}: {error}");
            return ExitCode::from(1);
        }
    };
    install_signal_handlers();
    print_banner(port);
    serve(app, listener);
    println!("\nShutting down...");
    println!("Server stopped.");
    ExitCode::SUCCESS
}

/// With no arguments, as the install smoke test runs it: print the stats once and exit.
fn print_stats_once() -> ExitCode {
    let app = make_app(DEFAULT_PORT, dashboard_dir(None));
    let worker = std::thread::Builder::new()
        .stack_size(HANDLER_STACK)
        .spawn(move || {
            let mut store = app.store.lock().ok()?;
            let (stats, _) = store.live_data(0).ok()?;
            output::indented(&stats).ok()
        });
    let text = worker.ok().and_then(|w| w.join().ok()).flatten();
    match text {
        Some(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        None => ExitCode::from(1),
    }
}

fn main() -> ExitCode {
    std::panic::set_hook(Box::new(|_| {}));
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.is_empty() {
        return print_stats_once();
    }
    if raw.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match parse_args(raw) {
        Ok(args) => run_server(args),
        Err(ArgError::Missing(name)) => {
            usage_error(&format!("argument {name}: expected one argument"))
        }
        Err(ArgError::Unknown(arg)) => usage_error(&format!("unrecognized arguments: {arg}")),
    }
}
