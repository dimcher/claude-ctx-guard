use crate::command::{is_kept_script, OUR_SCRIPTS};
use crate::pypath::{basename, dirname, normpath};
use crate::shlex;
use ctx_guard_common::pyjson::Value;

const HOME_HOOKS_DIR_SUFFIX: &str = "/.claude/scripts/hooks";

fn split_command(command: &str) -> Vec<String> {
    shlex::split(command).unwrap_or_else(|| shlex::split_whitespace(command))
}

fn command_tokens(hook: &Value) -> Vec<String> {
    match hook.get("command") {
        None => Vec::new(),
        Some(Value::Str(command)) => split_command(command),
        Some(_) => Vec::new(),
    }
}

const COMPILED_ONLY_HEAD: [&str; 8] = [
    "[",
    "${CTX_GUARD_COMPILED:-}",
    "!=",
    "off",
    "]",
    "&&",
    "[",
    "-x",
];

/// The binary path when the tokens are exactly the compiled-only command `hook_command` builds.
fn compiled_only_binary(tokens: &[String]) -> Option<&str> {
    if tokens.len() != 15 || tokens[..8] != COMPILED_ONLY_HEAD {
        return None;
    }
    let binary = tokens[8].as_str();
    let ending = format!("{binary};");
    let tail = ["]", "&&", "exec", ending.as_str(), "exit", "0"];
    (tokens[9..] == tail).then_some(binary)
}

/// The script a command runs: the binary of a compiled-only command, else the last token.
pub fn script_path(hook: &Value) -> String {
    let mut tokens = command_tokens(hook);
    if let Some(binary) = compiled_only_binary(&tokens).filter(|binary| !binary.is_empty()) {
        return binary.to_string();
    }
    tokens.pop().unwrap_or_default()
}

fn has_compiled_only_shape(hook: &Value) -> bool {
    compiled_only_binary(&command_tokens(hook)).is_some()
}

fn is_our_script_name(path: &str) -> bool {
    let name = basename(path);
    OUR_SCRIPTS.contains(&name) && !is_kept_script(name)
}

fn is_brew_hooks_dir(normal: &str) -> bool {
    normal.ends_with("/libexec/hooks") && normal.contains("context-guard")
}

/// normpath with forward slashes, without case on Windows, where C:\x and c:/X are one folder.
fn comparable_dir(directory: &str) -> String {
    let normal = normpath(directory).replace('\\', "/");
    if cfg!(windows) {
        normal.to_lowercase()
    } else {
        normal
    }
}

fn is_known_hooks_dir(directory: &str, hooks_dir: Option<&str>) -> bool {
    let normal = comparable_dir(directory);
    if hooks_dir.is_some_and(|dir| !dir.is_empty() && normal == comparable_dir(dir)) {
        return true;
    }
    normal.ends_with(HOME_HOOKS_DIR_SUFFIX) || is_brew_hooks_dir(&normal)
}

fn ends_with_interpreter_exec(tokens: &[String]) -> bool {
    let Some(last_exec) = tokens.iter().rposition(|token| token == "exec") else {
        return false;
    };
    let call = &tokens[last_exec + 1..];
    if call.len() < 2 || call[0] == call[call.len() - 1] {
        return false;
    }
    call[1..call.len() - 1]
        .iter()
        .all(|flag| flag.starts_with('-'))
}

/// True only for the exact command `hook_command` builds:
/// `[ -f path ] || exit 0; ... exec <python> [flags] path`.
fn has_guarded_shape(hook: &Value) -> bool {
    let tokens = command_tokens(hook);
    tokens.len() > 9
        && tokens[..2] == ["[", "-f"]
        && tokens[3..7] == ["]", "||", "exit", "0;"]
        && tokens[2] == tokens[tokens.len() - 1]
        && ends_with_interpreter_exec(&tokens)
}

pub fn is_ours(hook: &Value, hooks_dir: Option<&str>) -> bool {
    if !matches!(hook, Value::Dict(_)) {
        return false;
    }
    let path = script_path(hook);
    if !is_our_script_name(&path) {
        return false;
    }
    if has_guarded_shape(hook) || has_compiled_only_shape(hook) {
        return true;
    }
    is_known_hooks_dir(&dirname(&path), hooks_dir)
}

pub fn is_our_statusline(entry: &Value, hooks_dir: Option<&str>) -> bool {
    if !matches!(entry, Value::Dict(_)) {
        return false;
    }
    if entry.get("type") != Some(&Value::Str("command".to_string())) {
        return false;
    }
    let path = script_path(entry);
    if path.is_empty() || !is_our_script_name(&path) {
        return false;
    }
    has_guarded_shape(entry)
        || has_compiled_only_shape(entry)
        || is_known_hooks_dir(&dirname(&path), hooks_dir)
}

pub fn our_script_name(hook: &Value) -> String {
    basename(&script_path(hook)).to_string()
}

#[cfg(test)]
mod tests {
    use super::is_ours;
    use ctx_guard_common::pyjson::Value;

    fn hook(command: &str) -> Value {
        Value::Dict(vec![(
            "command".to_string(),
            Value::Str(command.to_string()),
        )])
    }

    #[test]
    fn a_script_in_the_home_hooks_dir_is_ours() {
        assert!(is_ours(
            &hook("python3 /x/.claude/scripts/hooks/ctxwarn"),
            None
        ));
    }

    #[test]
    fn a_same_named_script_elsewhere_is_not_ours() {
        assert!(!is_ours(&hook("python3 /opt/tools/ctxwarn"), None));
        assert!(is_ours(
            &hook("python3 /opt/tools/ctxwarn"),
            Some("/opt/tools")
        ));
    }

    #[test]
    fn the_compiled_only_shape_is_ours() {
        let command = "[ \"${CTX_GUARD_COMPILED:-}\" != off ] && [ -x /b/ctxwarn ] && exec /b/ctxwarn; exit 0";
        assert!(is_ours(&hook(command), None));
        assert!(!is_ours(&hook(&command.replace("ctxwarn", "other")), None));
    }

    #[test]
    fn the_guarded_shape_is_ours_from_any_dir() {
        let command = "[ -f /z/ctxwarn ] || exit 0; exec /usr/bin/python3 -S /z/ctxwarn";
        assert!(is_ours(&hook(command), None));
    }
}
