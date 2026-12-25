use crate::pypath::expand_home;
use crate::shlex::quote;
use ctx_guard_common::pyjson::Value;

pub const OUR_SCRIPTS: [&str; 9] = [
    "context-guard",
    "ctxwarn",
    "idle-compact",
    "bash-budget",
    "output-budget",
    "ctx-status",
    "session-snapshot",
    "recall",
    "ctx-statusline",
];

/// Hooks that run on every prompt or tool call start with `-S` (no site module).
const FAST_START_SCRIPTS: [&str; 8] = [
    "context-guard",
    "ctxwarn",
    "bash-budget",
    "output-budget",
    "ctx-status",
    "session-snapshot",
    "recall",
    "ctx-statusline",
];

/// context-guard does nothing on Bash when CONTEXT_GUARD_BASH_WRAP=off, so it is not started for Bash.
pub const READ_ONLY_MATCHER: &str = "Read";

/// Hook script name -> compiled binary under ~/.claude/scripts/bin.
const COMPILED: [(&str, &str); 8] = [
    ("context-guard", "context-guard"),
    ("bash-budget", "bash-budget"),
    ("output-budget", "output-budget"),
    ("ctxwarn", "ctxwarn"),
    ("idle-compact", "idle-compact"),
    ("ctx-status", "ctx-status"),
    ("session-snapshot", "session-snapshot"),
    ("recall", "recall"),
];

pub struct Spec {
    pub event: &'static str,
    pub matcher: Option<&'static str>,
    pub script: &'static str,
    pub timeout: u32,
}

pub const HOOK_SPECS: [Spec; 9] = [
    spec("PreToolUse", Some("Bash|Read"), "context-guard", 30),
    spec("PostToolUse", Some("Bash"), "bash-budget", 15),
    spec("PostToolUse", Some("mcp__.*"), "output-budget", 15),
    spec("SessionStart", Some("compact"), "context-guard", 15),
    spec("UserPromptSubmit", None, "ctxwarn", 15),
    spec("UserPromptSubmit", None, "ctx-status", 10),
    spec("UserPromptSubmit", None, "recall", 10),
    spec("Notification", Some("idle_prompt"), "idle-compact", 15),
    spec("Stop", None, "session-snapshot", 10),
];

const fn spec(
    event: &'static str,
    matcher: Option<&'static str>,
    script: &'static str,
    timeout: u32,
) -> Spec {
    Spec {
        event,
        matcher,
        script,
        timeout,
    }
}

/// `-X utf8` on Windows, where stdout and files default to the ANSI code page, not UTF-8.
fn python_flags(script: &str) -> String {
    let flags = if FAST_START_SCRIPTS.contains(&script) {
        " -S"
    } else {
        ""
    };
    if cfg!(windows) {
        format!("{flags} -X utf8")
    } else {
        flags.to_string()
    }
}

fn python_call(python: &str, hook: &str, script: &str) -> String {
    format!("{}{} {hook}", quote(python), python_flags(script))
}

/// Scripts named in CTX_GUARD_KEEP_HOOKS belong to the user: never wired, replaced or removed.
pub fn is_kept_script(name: &str) -> bool {
    std::env::var("CTX_GUARD_KEEP_HOOKS")
        .map(|kept| kept.split_whitespace().any(|kept_name| kept_name == name))
        .unwrap_or(false)
}

/// Without Python only the hooks that have a compiled binary can run.
pub fn can_run(spec: &Spec, python: &str) -> bool {
    (!python.is_empty() || compiled_binary(spec.script).is_some()) && !is_kept_script(spec.script)
}

fn compiled_binary(script: &str) -> Option<&'static str> {
    COMPILED
        .iter()
        .find(|(name, _)| *name == script)
        .map(|(_, binary)| *binary)
}

fn compiled_bin_path(binary: &str) -> String {
    let home_path = expand_home(&format!(".claude/scripts/bin/{binary}"));
    quote(&home_path.replace(std::path::MAIN_SEPARATOR, "/"))
}

fn compiled_prefix(binary: &str) -> String {
    let bin_path = compiled_bin_path(binary);
    format!(
        "[ \"${{CTX_GUARD_COMPILED:-}}\" != off ] && [ -x {bin_path} ] && \
         {{ {bin_path}; s=$?; [ $s -eq 126 ] || [ $s -eq 127 ] || exit $s; }}; "
    )
}

/// Runs the binary and nothing else; without it, or with CTX_GUARD_COMPILED=off, exits 0.
fn compiled_only_command(binary: &str) -> String {
    let bin_path = compiled_bin_path(binary);
    format!(
        "[ \"${{CTX_GUARD_COMPILED:-}}\" != off ] && [ -x {bin_path} ] && exec {bin_path}; exit 0"
    )
}

/// Runs the compiled binary when present, else the Python hook; a missing script exits 0.
/// An empty python gives the compiled-only command.
pub fn hook_command(python: &str, hooks_dir: &str, script: &str) -> String {
    if let Some(binary) = compiled_binary(script).filter(|_| python.is_empty()) {
        return compiled_only_command(binary);
    }
    let compiled = compiled_binary(script)
        .map(compiled_prefix)
        .unwrap_or_default();
    let hook = quote(&format!("{hooks_dir}/{script}"));
    format!(
        "[ -f {hook} ] || exit 0; {compiled}exec {}",
        python_call(python, &hook, script)
    )
}

fn text(value: &str) -> Value {
    Value::Str(value.to_string())
}

pub fn build_entry(spec: &Spec, matcher: Option<&str>, hooks_dir: &str, python: &str) -> Value {
    let mut entry = Vec::new();
    if let Some(matcher) = matcher.filter(|matcher| !matcher.is_empty()) {
        entry.push(("matcher".to_string(), text(matcher)));
    }
    let command = Value::Dict(vec![
        ("type".to_string(), text("command")),
        (
            "command".to_string(),
            text(&hook_command(python, hooks_dir, spec.script)),
        ),
        ("timeout".to_string(), Value::Int(spec.timeout.to_string())),
    ]);
    entry.push(("hooks".to_string(), Value::List(vec![command])));
    Value::Dict(entry)
}

#[cfg(test)]
mod tests {
    use super::{hook_command, python_flags};

    #[test]
    fn the_command_quotes_paths_with_spaces() {
        let command = hook_command("/usr/bin/python3", "/a b/hooks", "ctx-status");
        assert!(command.starts_with("[ -f '/a b/hooks/ctx-status' ] || exit 0; "));
        let flags = python_flags("ctx-status");
        assert!(command.ends_with(&format!(
            "; exec /usr/bin/python3{flags} '/a b/hooks/ctx-status'"
        )));
    }

    #[test]
    fn an_empty_python_runs_only_the_binary() {
        let command = hook_command("", "/a b/hooks", "ctxwarn");
        assert!(command.starts_with("[ \"${CTX_GUARD_COMPILED:-}\" != off ] && [ -x "));
        assert!(command.ends_with("/.claude/scripts/bin/ctxwarn; exit 0"));
        assert!(!command.contains("/a b/hooks"));
    }
}
