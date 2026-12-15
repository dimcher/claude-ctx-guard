use crate::command::OUR_SCRIPTS;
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

pub fn script_path(hook: &Value) -> String {
    command_tokens(hook).pop().unwrap_or_default()
}

fn is_our_script_name(path: &str) -> bool {
    OUR_SCRIPTS.contains(&basename(path))
}

fn is_brew_hooks_dir(normal: &str) -> bool {
    normal.ends_with("/libexec/hooks") && normal.contains("claude-ctx-guard")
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
    has_guarded_shape(hook) || is_known_hooks_dir(&dirname(&path), hooks_dir)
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
    fn the_guarded_shape_is_ours_from_any_dir() {
        let command = "[ -f /z/ctxwarn ] || exit 0; exec /usr/bin/python3 -S /z/ctxwarn";
        assert!(is_ours(&hook(command), None));
    }
}
