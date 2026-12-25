use crate::command::{build_entry, can_run, hook_command, Spec, HOOK_SPECS, READ_ONLY_MATCHER};
use crate::ours::{is_our_statusline, is_ours, our_script_name};
use crate::shlex::is_py_space;
use crate::surrogates::Surrogates;
use ctx_guard_common::pyjson::Value;

/// What every step of a merge or a removal needs to know.
pub struct Wiring<'a> {
    pub hooks_dir: Option<&'a str>,
    pub python: &'a str,
    pub surrogates: Surrogates,
}

impl Wiring<'_> {
    fn warn_skipped(&self, what: &str) {
        eprintln!(
            "ctx_guard_settings: skipped {}: expected a list",
            self.surrogates.display(what)
        );
    }
}

fn get_mut<'v>(pairs: &'v mut [(String, Value)], key: &str) -> Option<&'v mut Value> {
    pairs.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn set(pairs: &mut Vec<(String, Value)>, key: &str, value: Value) {
    match get_mut(pairs, key) {
        Some(slot) => *slot = value,
        None => pairs.push((key.to_string(), value)),
    }
}

fn bash_wrap_off(settings: &Value) -> bool {
    match settings.get("env").and_then(|env| match env {
        Value::Dict(_) => env.get("CONTEXT_GUARD_BASH_WRAP"),
        _ => None,
    }) {
        Some(Value::Str(value)) => value.trim_matches(is_py_space).eq_ignore_ascii_case("off"),
        _ => false,
    }
}

fn spec_matcher(spec: &Spec, wrap_off: bool) -> Option<&'static str> {
    if spec.event == "PreToolUse" && spec.script == "context-guard" && wrap_off {
        return Some(READ_ONLY_MATCHER);
    }
    spec.matcher
}

fn hooks_list(entry: &Value) -> Option<&Vec<Value>> {
    match entry.get("hooks") {
        Some(Value::List(hooks)) => Some(hooks),
        _ => None,
    }
}

fn replaced_scripts(entry: &Value, wiring: &Wiring) -> Vec<String> {
    let Some(hooks) = hooks_list(entry) else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    for hook in hooks.iter().filter(|hook| is_ours(hook, wiring.hooks_dir)) {
        let name = our_script_name(hook);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn without_our_hooks_in_entry(mut entry: Value, wiring: &Wiring) -> Option<Value> {
    let Value::Dict(pairs) = &mut entry else {
        return (!matches!(entry, Value::Null)).then_some(entry);
    };
    let Some(Value::List(hooks)) = get_mut(pairs, "hooks") else {
        wiring.warn_skipped("an entry whose hooks is not a list");
        return Some(entry);
    };
    hooks.retain(|hook| !is_ours(hook, wiring.hooks_dir));
    if hooks.is_empty() {
        return None;
    }
    Some(entry)
}

fn without_our_hooks(entries: Vec<Value>, wiring: &Wiring) -> Vec<Value> {
    entries
        .into_iter()
        .filter_map(|entry| without_our_hooks_in_entry(entry, wiring))
        .collect()
}

/// Groups the specs per event, so two specs on one event (PostToolUse) do not remove each other.
/// An event with nothing runnable stays listed with no specs, so our old entries there are removed.
fn specs_by_event(python: &str) -> Vec<(&'static str, Vec<&'static Spec>)> {
    let mut grouped: Vec<(&'static str, Vec<&'static Spec>)> = Vec::new();
    for spec in HOOK_SPECS.iter() {
        if !grouped.iter().any(|(event, _)| *event == spec.event) {
            grouped.push((spec.event, Vec::new()));
        }
        if can_run(spec, python) {
            if let Some((_, specs)) = grouped.iter_mut().find(|(event, _)| *event == spec.event) {
                specs.push(spec);
            }
        }
    }
    grouped
}

/// Our new entry takes the place of the old one; an entry is appended only when we had none.
fn merged_entries(
    existing: Vec<Value>,
    specs: &[&Spec],
    wiring: &Wiring,
    wrap_off: bool,
) -> Vec<Value> {
    let mut pending: Vec<&Spec> = specs.to_vec();
    let build = |spec: &Spec| {
        build_entry(
            spec,
            spec_matcher(spec, wrap_off),
            wiring.hooks_dir.unwrap_or_default(),
            wiring.python,
        )
    };
    let mut merged = Vec::new();
    for entry in existing {
        let scripts = replaced_scripts(&entry, wiring);
        merged.extend(without_our_hooks_in_entry(entry, wiring));
        for script in scripts {
            if let Some(index) = pending.iter().position(|spec| spec.script == script) {
                merged.push(build(pending.remove(index)));
            }
        }
    }
    merged.extend(pending.into_iter().map(build));
    merged
}

fn merge_event(
    hooks: &mut Vec<(String, Value)>,
    event: &str,
    specs: &[&Spec],
    wiring: &Wiring,
    wrap_off: bool,
) {
    let existing = match get_mut(hooks, event) {
        None => Vec::new(),
        Some(Value::List(entries)) => std::mem::take(entries),
        Some(_) => {
            wiring.warn_skipped(&format!("hooks.{event}"));
            return;
        }
    };
    let had_entries = !existing.is_empty();
    let merged = merged_entries(existing, specs, wiring, wrap_off);
    if !merged.is_empty() {
        set(hooks, event, Value::List(merged));
    } else if had_entries {
        hooks.retain(|(key, _)| key != event);
    }
}

fn hooks_section<'v>(
    settings: &'v mut Vec<(String, Value)>,
    wiring: &Wiring,
) -> Option<&'v mut Vec<(String, Value)>> {
    if get_mut(settings, "hooks").is_none() {
        settings.push(("hooks".to_string(), Value::Dict(Vec::new())));
    }
    match get_mut(settings, "hooks") {
        Some(Value::Dict(hooks)) => Some(hooks),
        _ => {
            wiring.warn_skipped("\"hooks\"");
            None
        }
    }
}

pub fn merge_hooks(settings: &mut Value, wiring: &Wiring) {
    let wrap_off = bash_wrap_off(settings);
    let Value::Dict(pairs) = settings else {
        return;
    };
    let Some(hooks) = hooks_section(pairs, wiring) else {
        return;
    };
    for (event, specs) in specs_by_event(wiring.python) {
        merge_event(hooks, event, &specs, wiring, wrap_off);
    }
}

fn remove_event(hooks: &mut [(String, Value)], index: usize, wiring: &Wiring) -> bool {
    let (event, value) = &mut hooks[index];
    let Value::List(entries) = value else {
        wiring.warn_skipped(&format!("hooks.{event}"));
        return true;
    };
    let kept = without_our_hooks(std::mem::take(entries), wiring);
    let keep = !kept.is_empty();
    *entries = kept;
    keep
}

/// Set our statusLine only when the user has none; never overwrite theirs.
/// Without Python there is no compiled statusline, so there is nothing to wire.
pub fn merge_statusline(settings: &mut Value, wiring: &Wiring) {
    if wiring.python.is_empty() {
        return;
    }
    let Value::Dict(pairs) = settings else {
        return;
    };
    if pairs.iter().any(|(key, _)| key == "statusLine") {
        return;
    }
    let command = Value::Dict(vec![
        ("type".to_string(), Value::Str("command".to_string())),
        (
            "command".to_string(),
            Value::Str(hook_command(
                wiring.python,
                wiring.hooks_dir.unwrap_or(""),
                "ctx-statusline",
            )),
        ),
    ]);
    pairs.push(("statusLine".to_string(), command));
}

pub fn remove_statusline(settings: &mut Value, wiring: &Wiring) {
    let Value::Dict(pairs) = settings else {
        return;
    };
    if let Some(position) = pairs.iter().position(|(key, _)| key == "statusLine") {
        if is_our_statusline(&pairs[position].1, wiring.hooks_dir) {
            pairs.remove(position);
        }
    }
}

pub fn remove_hooks(settings: &mut Value, wiring: &Wiring) {
    let Value::Dict(pairs) = settings else {
        return;
    };
    let Some(Value::Dict(hooks)) = get_mut(pairs, "hooks") else {
        return;
    };
    let mut index = 0;
    while index < hooks.len() {
        if remove_event(hooks, index, wiring) {
            index += 1;
        } else {
            hooks.remove(index);
        }
    }
    if hooks.is_empty() {
        pairs.retain(|(key, _)| key != "hooks");
    }
}

#[cfg(test)]
mod tests {
    use super::{merge_hooks, remove_hooks, Wiring};
    use crate::surrogates::Surrogates;
    use ctx_guard_common::pyjson::{dumps, parse, Value};

    fn wiring() -> Wiring<'static> {
        Wiring {
            hooks_dir: Some("/h"),
            python: "/py",
            surrogates: Surrogates::default(),
        }
    }

    fn merged(text: &str) -> Value {
        let mut settings = parse(text).ok().expect("parses");
        merge_hooks(&mut settings, &wiring());
        settings
    }

    #[test]
    fn an_empty_object_gets_every_event() {
        let settings = merged("{}");
        let hooks = settings.get("hooks").expect("hooks");
        let Value::Dict(events) = hooks else {
            panic!("hooks is an object")
        };
        let names: Vec<&str> = events.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "PreToolUse",
                "PostToolUse",
                "SessionStart",
                "UserPromptSubmit",
                "Notification",
                "Stop"
            ]
        );
    }

    #[test]
    fn a_wrapper_switched_off_leaves_bash_out() {
        let settings = merged(r#"{"env": {"CONTEXT_GUARD_BASH_WRAP": " OFF\u001c"}}"#);
        let text = dumps(&settings, false);
        assert!(text.contains(r#""PreToolUse": [{"matcher": "Read""#));
    }

    #[test]
    fn removing_twice_gives_the_same_result_as_once() {
        let mut settings = merged(r#"{"hooks": {"Stop": [{"hooks": [{"command": "x"}]}]}}"#);
        remove_hooks(&mut settings, &wiring());
        let once = dumps(&settings, false);
        remove_hooks(&mut settings, &wiring());
        assert_eq!(once, dumps(&settings, false));
        assert_eq!(
            once,
            r#"{"hooks": {"Stop": [{"hooks": [{"command": "x"}]}]}}"#
        );
    }
}
