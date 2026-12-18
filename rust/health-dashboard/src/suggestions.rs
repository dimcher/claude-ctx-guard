use crate::anomalies::Anomaly;
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pyobj::py_str;

const PROMPT_SUGGESTION_ENV: &str = "CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION";

fn is_text(value: Option<&Value>, expected: &str) -> bool {
    matches!(value, Some(Value::Str(text)) if text == expected)
}

/// Off when settings.json sets `promptSuggestionEnabled` to false, or the env var is `"false"`.
/// settings.json's env wins over the shell, as for `CTX_GUARD_COMPILED`.
pub fn prompt_suggestions_off(settings: &Value, env: &[(String, Value)]) -> bool {
    if matches!(
        settings.get("promptSuggestionEnabled"),
        Some(Value::Bool(false))
    ) {
        return true;
    }
    match env.iter().find(|(key, _)| key == PROMPT_SUGGESTION_ENV) {
        Some((_, value)) => py_str(value) == "false",
        None => std::env::var_os(PROMPT_SUGGESTION_ENV).is_some_and(|value| value == "false"),
    }
}

fn is_prompt_refusal(entry: &Value) -> bool {
    is_text(entry.get("hook"), "idle-compact")
        && is_text(entry.get("result"), "screen-not-safe")
        && is_text(entry.get("failed_check"), "prompt-not-empty")
}

pub fn prompt_suggestion_anomaly(entries: &[Value], suggestions_off: bool) -> Option<Anomaly> {
    let refusals = entries
        .iter()
        .filter(|entry| is_prompt_refusal(entry))
        .count();
    if refusals == 0 || suggestions_off {
        return None;
    }
    Some(Anomaly {
        kind: "prompt_suggestions_on",
        count: refusals,
        description: format!(
            "{refusals} compacts were refused because the prompt was not empty, and prompt suggestions are not turned off. A grey suggestion reads as typed text to the screen check. Turn them off in /config, or set promptSuggestionEnabled to false in settings.json."
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctx_guard_common::pytext::loads;

    fn value(text: &str) -> Value {
        loads(text).unwrap().unwrap()
    }

    fn refusal() -> Value {
        value(
            r#"{"hook": "idle-compact", "result": "screen-not-safe", "failed_check": "prompt-not-empty"}"#,
        )
    }

    #[test]
    fn prompt_refusals_warn_while_suggestions_are_on() {
        let entries = [
            refusal(),
            refusal(),
            value(r#"{"hook": "idle-compact", "result": "sent"}"#),
        ];
        let anomaly = prompt_suggestion_anomaly(&entries, false).unwrap();
        assert_eq!(anomaly.count, 2);
        assert!(prompt_suggestion_anomaly(&entries, true).is_none());
        assert!(prompt_suggestion_anomaly(&entries[2..], false).is_none());
    }

    #[test]
    fn the_setting_or_the_settings_env_turns_suggestions_off() {
        let off = value(r#"{"promptSuggestionEnabled": false}"#);
        assert!(prompt_suggestions_off(&off, &[]));
        let env = vec![(PROMPT_SUGGESTION_ENV.to_string(), value(r#""false""#))];
        assert!(prompt_suggestions_off(&value("{}"), &env));
        let on = vec![(PROMPT_SUGGESTION_ENV.to_string(), value(r#""true""#))];
        assert!(!prompt_suggestions_off(
            &value(r#"{"promptSuggestionEnabled": 0}"#),
            &on
        ));
    }
}
