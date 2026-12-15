use crate::key::{Counter, Key};
use crate::num::{py_sum, Num};
use crate::transcript::for_each_entry;
use crate::Crash;
use ctx_guard_common::pyjson::Value;
use std::borrow::Cow;
use std::path::Path;

const META_KEYS: [&str; 12] = [
    "type",
    "uuid",
    "parentUuid",
    "timestamp",
    "sessionId",
    "cwd",
    "version",
    "gitBranch",
    "addedNames",
    "removedNames",
    "readdedNames",
    "wireHiddenNames",
];
const USAGE_KEYS: [&str; 3] = [
    "input_tokens",
    "cache_read_input_tokens",
    "cache_creation_input_tokens",
];

/// How deep `text_size` may call itself, counting the first call, before Python's recursion
/// limit stops it.
const TEXT_SIZE_DEPTH: usize = 497;

/// One compact: what started it, the prompt tokens of the first call after it, and the
/// characters attached again before that call.
pub struct Compact {
    pub trigger: Value,
    pub tokens: Option<Num>,
    pub parts: Counter,
    pub skills: Counter,
}

pub struct Scan {
    pub first_call: Option<Num>,
    pub compacts: Vec<Compact>,
}

fn is_text(value: Option<&Value>, expected: &str) -> bool {
    matches!(value, Some(Value::Str(text)) if text == expected)
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(Value::truthy)
}

/// `(value or {})`, ready for `.get()`: a truthy value that is not a dict raises `AttributeError`.
fn dict_or_empty(value: Option<&Value>) -> Result<Option<&Value>, Crash> {
    match value {
        Some(dict @ Value::Dict(_)) => Ok(Some(dict)),
        Some(other) if other.truthy() => Err(Crash("object has no attribute 'get'")),
        _ => Ok(None),
    }
}

fn get<'a>(dict: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    dict.and_then(|dict| dict.get(key))
}

/// `usage.get(key) or 0` as a number; text, lists and dicts make `sum()` raise.
fn usage_value(value: Option<&Value>) -> Result<Num, Crash> {
    match value {
        Some(value) if value.truthy() => {
            Num::of(value).ok_or(Crash("unsupported operand type(s) for +"))
        }
        _ => Ok(Num::small(0)),
    }
}

/// Prompt tokens of an assistant call (input plus cache read and write), or 0.
fn usage_tokens(entry: &Value) -> Result<Num, Crash> {
    if !is_text(entry.get("type"), "assistant") {
        return Ok(Num::small(0));
    }
    let message = dict_or_empty(entry.get("message"))?;
    let usage = dict_or_empty(get(message, "usage"))?;
    let values = USAGE_KEYS
        .iter()
        .map(|key| usage_value(get(usage, key)))
        .collect::<Result<Vec<Num>, Crash>>()?;
    py_sum(&values)
}

/// Characters of text in a nested value, leaving out bookkeeping keys.
pub fn text_size(value: &Value) -> Result<u64, Crash> {
    text_size_at(value, 1)
}

fn text_size_at(value: &Value, depth: usize) -> Result<u64, Crash> {
    if depth > TEXT_SIZE_DEPTH {
        return Err(Crash("maximum recursion depth exceeded"));
    }
    match value {
        Value::Str(text) => Ok(text.chars().count() as u64),
        Value::List(items) => items
            .iter()
            .try_fold(0, |total, item| Ok(total + text_size_at(item, depth + 1)?)),
        Value::Dict(pairs) => pairs
            .iter()
            .filter(|(key, _)| !META_KEYS.contains(&key.as_str()))
            .try_fold(0, |total, (_, item)| {
                Ok(total + text_size_at(item, depth + 1)?)
            }),
        _ => Ok(0),
    }
}

fn attachment_dict(entry: &Value) -> Option<&Value> {
    entry
        .get("attachment")
        .filter(|value| matches!(value, Value::Dict(_)))
}

/// Attachment type, `summary` for the compact summary, or `None` for anything else.
fn attachment_kind(entry: &Value) -> Result<Option<Key>, Crash> {
    if let Some(attachment) = attachment_dict(entry) {
        return match attachment.get("type") {
            Some(kind) if kind.truthy() => Key::of(kind).map(Some),
            _ => Ok(Some(Key::text("unknown"))),
        };
    }
    if truthy(entry.get("isCompactSummary")) {
        return Ok(Some(Key::text("summary")));
    }
    Ok(None)
}

/// Characters the model sees for this attachment or summary.
fn attachment_chars(entry: &Value) -> Result<u64, Crash> {
    if let Some(attachment) = attachment_dict(entry) {
        return text_size(attachment);
    }
    let message = dict_or_empty(entry.get("message"))?;
    match get(message, "content") {
        Some(content) => text_size(content),
        None => Ok(0),
    }
}

/// The first truthy value among `keys`, or `None` when every one is missing or falsy.
fn first_truthy<'a>(dict: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .filter_map(|key| dict.get(key))
        .find(|value| value.truthy())
}

/// The items `for item in value` visits, for the kinds a JSON value can be: chars of text, keys
/// of a dict, items of a list. A number or `true` is not iterable and raises `TypeError`.
pub fn iterated(value: &Value) -> Result<Vec<Cow<'_, Value>>, Crash> {
    match value {
        Value::Str(text) => Ok(text
            .chars()
            .map(|c| Cow::Owned(Value::Str(c.to_string())))
            .collect()),
        Value::Dict(pairs) => Ok(pairs
            .iter()
            .map(|(k, _)| Cow::Owned(Value::Str(k.clone())))
            .collect()),
        Value::List(items) => Ok(items.iter().map(Cow::Borrowed).collect()),
        _ => Err(Crash("object is not iterable")),
    }
}

fn skill_name(skill: &Value) -> Result<Key, Crash> {
    match first_truthy(skill, &["name", "skillName"]) {
        Some(name) => Key::of(name),
        None => Ok(Key::text("unknown")),
    }
}

/// Characters per skill in an invoked_skills attachment.
fn invoked_skill_chars(entry: &Value) -> Result<Counter, Crash> {
    let mut sizes = Counter::default();
    let Some(attachment) = attachment_dict(entry) else {
        return Ok(sizes);
    };
    let Some(skills) = first_truthy(attachment, &["skills", "content"]) else {
        return Ok(sizes);
    };
    for skill in iterated(skills)? {
        if let Value::Dict(_) = skill.as_ref() {
            let name = skill_name(&skill)?;
            sizes.add(name, text_size(&skill)?);
        }
    }
    Ok(sizes)
}

/// The trigger of a compact boundary, `None` for any other entry.
fn compact_trigger(entry: &Value) -> Result<Option<Value>, Crash> {
    if !is_text(entry.get("type"), "system") || !is_text(entry.get("subtype"), "compact_boundary") {
        return Ok(None);
    }
    let metadata = dict_or_empty(entry.get("compactMetadata"))?;
    Ok(Some(match get(metadata, "trigger") {
        Some(trigger) if trigger.truthy() => trigger.clone(),
        _ => Value::Str("unknown".to_string()),
    }))
}

fn new_compact(trigger: Value) -> Compact {
    Compact {
        trigger,
        tokens: None,
        parts: Counter::default(),
        skills: Counter::default(),
    }
}

/// Adds one post-compact attachment to the open compact record.
fn note_attachment(compact: &mut Compact, entry: &Value) -> Result<(), Crash> {
    let Some(kind) = attachment_kind(entry)? else {
        return Ok(());
    };
    let is_skills = matches!(&kind, Key::Str(text) if text == "invoked_skills");
    compact.parts.add(kind, attachment_chars(entry)?);
    if is_skills {
        compact.skills.update(&invoked_skill_chars(entry)?);
    }
    Ok(())
}

/// What one transcript has shown so far, and whether the newest compact still waits for tokens.
#[derive(Default)]
struct ScanState {
    first_call: Option<Num>,
    compacts: Vec<Compact>,
    open: bool,
}

impl ScanState {
    fn visit(&mut self, entry: Value) -> Result<(), Crash> {
        if let Some(trigger) = compact_trigger(&entry)? {
            self.compacts.push(new_compact(trigger));
            self.open = true;
            return Ok(());
        }
        let tokens = usage_tokens(&entry)?;
        self.note_first_call(&tokens);
        self.note_after_compact(tokens, &entry)
    }

    fn note_first_call(&mut self, tokens: &Num) {
        if tokens.truthy() && self.first_call.is_none() {
            self.first_call = Some(tokens.clone());
        }
    }

    fn note_after_compact(&mut self, tokens: Num, entry: &Value) -> Result<(), Crash> {
        let open = self.open;
        let Some(compact) = self.compacts.last_mut().filter(|_| open) else {
            return Ok(());
        };
        if tokens.truthy() {
            compact.tokens = Some(tokens);
            self.open = false;
            return Ok(());
        }
        note_attachment(compact, entry)
    }

    fn finish(mut self) -> Scan {
        self.compacts.retain(|compact| compact.tokens.is_some());
        Scan {
            first_call: self.first_call,
            compacts: self.compacts,
        }
    }
}

/// First-call tokens and one record per compact for one transcript.
pub fn scan_transcript(path: &Path) -> Result<Scan, Crash> {
    let mut state = ScanState::default();
    for_each_entry(path, |entry| state.visit(entry))?;
    Ok(state.finish())
}

#[cfg(test)]
mod tests {
    use super::{text_size, usage_tokens};
    use ctx_guard_common::pyjson::{parse, Value};

    fn value(text: &str) -> Value {
        parse(text).ok().unwrap()
    }

    fn nested_lists(depth: usize, leaf: &str) -> Value {
        value(&format!("{}{leaf}{}", "[".repeat(depth), "]".repeat(depth)))
    }

    #[test]
    fn text_size_skips_bookkeeping_keys() {
        let entry = value(r#"{"type": "abc", "text": "hello", "more": ["ab", 3, {"cwd": "x"}]}"#);
        assert_eq!(text_size(&entry).ok(), Some(7));
    }

    #[test]
    fn text_size_stops_where_python_runs_out_of_recursion() {
        assert!(text_size(&nested_lists(497, "")).is_ok());
        assert!(text_size(&nested_lists(498, "")).is_err());
        assert!(text_size(&nested_lists(496, "\"x\"")).is_ok());
        assert!(text_size(&nested_lists(497, "\"x\"")).is_err());
    }

    #[test]
    fn usage_tokens_add_the_three_counts() {
        let entry = value(
            r#"{"type": "assistant", "message": {"usage": {"input_tokens": 3, "cache_read_input_tokens": true, "cache_creation_input_tokens": null}}}"#,
        );
        assert_eq!(
            usage_tokens(&entry)
                .ok()
                .and_then(|n| n.text().ok())
                .as_deref(),
            Some("4")
        );
    }

    #[test]
    fn usage_text_or_a_non_dict_message_crashes() {
        let text = value(r#"{"type": "assistant", "message": {"usage": {"input_tokens": "3"}}}"#);
        let list = value(r#"{"type": "assistant", "message": [1]}"#);
        assert!(usage_tokens(&text).is_err());
        assert!(usage_tokens(&list).is_err());
    }
}
