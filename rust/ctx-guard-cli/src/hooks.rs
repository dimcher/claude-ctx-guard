use crate::paths::{
    dirname, executable, expand_home, has_program_extension, is_file, join, readable_executable,
    realpath, runnable_file, same_path, which,
};
use crate::python::own_python;
use crate::run::{check_output, run_fed, run_inherit_with, spawn_crash_line, Ended};
use ctx_guard_common::pyint::py_strip;
use ctx_guard_common::pyjson::{self, Value};
use ctx_guard_common::pyout::{crash, exit, put, say, warn};
use std::io::{ErrorKind, Read};

/// Exit codes a shell gives for a program that could not start; the Python script is tried then.
const NOT_STARTED: [i64; 2] = [126, 127];

/// `$(brew --prefix)`, or `None` when brew is missing or fails.
pub fn brew_prefix() -> Option<String> {
    let text = check_output(&["brew".to_string(), "--prefix".to_string()])?;
    Some(py_strip(&text).to_string())
}

fn brew_libexec(parts: &[&str]) -> Option<String> {
    let prefix = brew_prefix()?;
    let mut all = vec![prefix.as_str(), "opt", "claude-ctx-guard", "libexec"];
    all.extend_from_slice(parts);
    Some(join(&all))
}

fn home_hook(name: &str) -> String {
    expand_home(&format!(".claude/scripts/hooks/{name}"))
}

/// `resolve_hook(name)`: PATH, then Homebrew's libexec, then `~/.claude/scripts/hooks`.
/// `skip` is left out of the PATH match, so a failed compiled tool is not found again.
pub fn resolve_hook(name: &str, skip: Option<&str>) -> Option<String> {
    let skipped = |found: &String| skip.is_some_and(|skip| same_path(found, skip));
    if let Some(found) = which(name).filter(|found| !skipped(found)) {
        return Some(found);
    }
    let usable = |path: &String| is_file(path) && readable_executable(path);
    if let Some(found) = brew_libexec(&["hooks", name]).filter(usable) {
        return Some(found);
    }
    Some(home_hook(name)).filter(usable)
}

/// `installed_hook(name)`: the hook script itself, beside this CLI first, never PATH.
pub fn installed_hook(name: &str, cli_file: &str) -> Option<String> {
    let beside = join(&[&dirname(&realpath(cli_file)), "..", "hooks", name]);
    if is_file(&beside) {
        return Some(beside);
    }
    if let Some(found) = brew_libexec(&["hooks", name]).filter(|p| is_file(p)) {
        return Some(found);
    }
    Some(home_hook(name)).filter(|p| is_file(p))
}

/// The compiled tool in `~/.claude/scripts/bin`, unless `CTX_GUARD_COMPILED=off`.
pub fn compiled_tool(name: &str) -> Option<String> {
    if std::env::var("CTX_GUARD_COMPILED").as_deref() == Ok("off") {
        return None;
    }
    let file = format!(".claude/scripts/bin/{name}{}", std::env::consts::EXE_SUFFIX);
    Some(expand_home(&file)).filter(|p| runnable_file(p))
}

fn first_line(path: &str) -> String {
    let mut head = [0u8; 256];
    let read = std::fs::File::open(path)
        .and_then(|mut file| file.read(&mut head))
        .unwrap_or(0);
    let text = String::from_utf8_lossy(&head[..read]).into_owned();
    text.lines().next().unwrap_or("").to_string()
}

/// The interpreter a `#!` line names, looked through `env` when it uses it.
fn shebang_program(line: &str) -> Option<String> {
    let words: Vec<&str> = line.strip_prefix("#!")?.split_whitespace().collect();
    let first = *words.first()?;
    if first.ends_with("/env") {
        return words[1..]
            .iter()
            .find(|w| !w.starts_with('-'))
            .map(|w| w.to_string());
    }
    Some(first.to_string())
}

/// A Python script whose interpreter cannot be found, so it would only fail to start.
fn python_script_without_python(path: &str) -> bool {
    let line = first_line(path);
    let Some(program) = shebang_program(&line).filter(|p| p.contains("python")) else {
        return false;
    };
    let found = if program.contains('/') {
        executable(&program) && !crate::python::macos_stub(&program)
    } else {
        which(&program).is_some_and(|path| !crate::python::macos_stub(&path))
    };
    !found
}

fn needs_python(hook: &str, path: &str) -> ! {
    warn(&format!(
        "Error: {path} needs Python 3, and python3 was not found."
    ));
    warn(&format!(
        "Install Python 3, or run install.sh again to get the compiled {hook} where one is built."
    ));
    exit(1)
}

fn not_found(hook: &str) -> ! {
    warn(&format!("Error: hook '{hook}' not found."));
    warn("Searched: PATH, $(brew --prefix)/opt/claude-ctx-guard/libexec/hooks/, ~/.claude/scripts/hooks/");
    warn("Install via: brew install dimcher/tap/claude-ctx-guard");
    exit(1)
}

/// Windows starts only files with a `PATHEXT` extension, so a hook script there runs through Python.
fn windows_script(path: &str) -> bool {
    cfg!(windows) && !has_program_extension(path)
}

/// The command `main()` builds: Python scripts by name or without the execute bit get Python.
fn hook_command(hook: &str, path: &str, remaining: &[String]) -> Vec<String> {
    let mut argv = Vec::new();
    if path.ends_with(".py") || !executable(path) || windows_script(path) {
        argv.push(own_python().unwrap_or_else(|| needs_python(hook, path)));
    } else if python_script_without_python(path) {
        needs_python(hook, path);
    }
    argv.push(path.to_string());
    argv.extend_from_slice(remaining);
    argv
}

/// What a hook run gave back: how it ended and the output it still has to print.
type Finished = (Ended, String);

fn finish(finished: Finished, show: Show) -> ! {
    let (ended, output) = finished;
    match ended {
        Ended::Exited(status) => {
            show(&output);
            exit(status)
        }
        Ended::Interrupted => exit(130),
    }
}

/// The text of the hook's `systemMessage`, when its output is that JSON object.
fn system_message(output: &str) -> Option<String> {
    match pyjson::parse(output).ok()?.get("systemMessage")? {
        Value::Str(message) => Some(message.clone()),
        _ => None,
    }
}

/// The `/ctx-status` request the hook reads on stdin, as the prompt hook gets it.
fn status_request(remaining: &[String]) -> String {
    let verbose = remaining.iter().any(|arg| arg == "--verbose");
    let flag = if verbose { " --verbose" } else { "" };
    format!("{{\"prompt\": \"/ctx-status{flag}\"}}")
}

fn print_status(output: &str) {
    match system_message(output) {
        Some(message) => say(&message),
        None => put(output),
    }
}

/// A child killed by signal N gives 128 + N, the shell's way, instead of a negative code.
fn shell_status(ended: Ended) -> Ended {
    match ended {
        Ended::Exited(status) if status < 0 => Ended::Exited(128 - status),
        other => other,
    }
}

fn run_with_input(argv: &[String], env: &[(&str, &str)], input: &str) -> std::io::Result<Finished> {
    let (ended, output) = run_fed(argv, env, input)?;
    Ok((shell_status(ended), output))
}

/// How a hook program is run: with the terminal shared, or fed a request and its output held back.
type Runner<'a> = &'a dyn Fn(&[String], &[(&str, &str)]) -> std::io::Result<Finished>;

/// What prints a finished run's held-back output, once the run is known to be the final one.
type Show<'a> = &'a dyn Fn(&str);

/// Runs the compiled tool; returns only when it could not start, so Python can take over.
/// Nothing is printed for a run that did not start.
fn try_compiled(binary: &str, remaining: &[String], run: Runner, show: Show) {
    let mut argv = vec![binary.to_string()];
    argv.extend_from_slice(remaining);
    match run(&argv, &[]) {
        Ok((Ended::Exited(status), _)) if NOT_STARTED.contains(&status) => {}
        Ok(finished) => finish(finished, show),
        Err(_) => {}
    }
}

/// A script run after its compiled twin failed gets `CTX_GUARD_COMPILED=off`, so it cannot
/// hand over to that same binary again and run the command twice.
fn fallback_env(after_compiled: bool) -> &'static [(&'static str, &'static str)] {
    if after_compiled {
        &[("CTX_GUARD_COMPILED", "off")]
    } else {
        &[]
    }
}

fn run_hook_with(hook: &str, remaining: &[String], run: Runner, show: Show) -> ! {
    let compiled = compiled_tool(hook);
    if let Some(binary) = &compiled {
        try_compiled(binary, remaining, run, show);
    }
    let path = resolve_hook(hook, compiled.as_deref()).unwrap_or_else(|| not_found(hook));
    let argv = hook_command(hook, &path, remaining);
    match run(&argv, fallback_env(compiled.is_some())) {
        Ok(finished) => finish(finished, show),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            warn(&format!("Error: could not execute {path}"));
            exit(1)
        }
        Err(error) => crash(&spawn_crash_line(&error, &argv[0])),
    }
}

/// A hook subcommand: the compiled tool when installed, else the hook script, as `main()` runs it.
pub fn run_hook(hook: &str, remaining: &[String]) -> ! {
    run_hook_with(
        hook,
        remaining,
        &|argv, env| run_inherit_with(argv, env).map(|ended| (ended, String::new())),
        &|_| {},
    )
}

/// `ctx-guard status`: the `/ctx-status` request goes to the hook, and its message is printed
/// as plain text. The caller's stdin is never read.
pub fn run_status(hook: &str, remaining: &[String]) -> ! {
    let request = status_request(remaining);
    run_hook_with(
        hook,
        &[],
        &|argv, env| run_with_input(argv, env, &request),
        &print_status,
    )
}

#[cfg(test)]
mod tests {
    use super::shebang_program;

    #[test]
    fn reads_the_interpreter_from_a_shebang() {
        assert_eq!(
            shebang_program("#!/usr/bin/env python3"),
            Some("python3".into())
        );
        assert_eq!(
            shebang_program("#!/usr/bin/env -S python3 -u"),
            Some("python3".into())
        );
        assert_eq!(
            shebang_program("#!/opt/py/bin/python3"),
            Some("/opt/py/bin/python3".into())
        );
        assert_eq!(shebang_program("#!/bin/sh"), Some("/bin/sh".into()));
        assert_eq!(shebang_program("echo"), None);
    }
}
