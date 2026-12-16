use crate::key::{py_str_cmp, Counter, Key, KeySet};
use crate::scan::iterated;
use crate::transcript::for_each_entry;
use crate::Crash;
use ctx_guard_common::pyjson::Value;
use std::path::{Path, PathBuf};

const TOP_ITEMS: usize = 10;
const LOGIN_STUB_SUFFIXES: [&str; 2] = ["__authenticate", "__complete_authentication"];
const BUILT_IN: &str = "built-in";

pub struct DeferredSummary {
    pub total: usize,
    pub unconnected_servers: usize,
    pub unconnected_tools: u64,
    pub per_server: Vec<(Key, u64)>,
}

/// The names `names.update(value or [])` and friends walk over.
fn listed_names(attachment: &Value, key: &str) -> Result<Vec<Key>, Crash> {
    match attachment.get(key) {
        Some(value) if value.truthy() => {
            iterated(value)?.iter().map(|name| Key::of(name)).collect()
        }
        _ => Ok(Vec::new()),
    }
}

fn delta_attachment(entry: &Value) -> Option<&Value> {
    let attachment = entry.get("attachment")?;
    let is_delta =
        matches!(attachment.get("type"), Some(Value::Str(kind)) if kind == "deferred_tools_delta");
    (matches!(attachment, Value::Dict(_)) && is_delta).then_some(attachment)
}

fn apply_delta(names: &mut KeySet, attachment: &Value) -> Result<(), Crash> {
    for name in listed_names(attachment, "addedNames")? {
        names.insert(name);
    }
    for name in listed_names(attachment, "readdedNames")? {
        names.insert(name);
    }
    for name in listed_names(attachment, "removedNames")? {
        names.discard(&name);
    }
    Ok(())
}

/// Deferred tool names in effect at the end of a transcript.
fn deferred_tools(path: &Path) -> Result<KeySet, Crash> {
    let mut names = KeySet::default();
    for_each_entry(path, |entry| match delta_attachment(&entry) {
        Some(attachment) => apply_delta(&mut names, attachment),
        None => Ok(()),
    })?;
    Ok(names)
}

/// Deferred tools from the newest transcript that lists any.
pub fn newest_with_deferred(paths: &[PathBuf]) -> Result<KeySet, Crash> {
    for path in paths.iter().rev() {
        let names = deferred_tools(path)?;
        if !names.is_empty() {
            return Ok(names);
        }
    }
    Ok(KeySet::default())
}

/// Every name as text; `name.startswith` raises `AttributeError` for anything else.
fn name_texts(names: &KeySet) -> Result<Vec<&str>, Crash> {
    names
        .iter()
        .map(|name| match name {
            Key::Str(text) => Ok(text.as_str()),
            _ => Err(Crash("object has no attribute 'startswith'")),
        })
        .collect()
}

pub fn server_of(name: &str) -> &str {
    if name.starts_with("mcp__") && name.matches("__").count() >= 2 {
        return name.split("__").nth(1).unwrap_or(BUILT_IN);
    }
    BUILT_IN
}

fn is_login_stub(tool: &str) -> bool {
    LOGIN_STUB_SUFFIXES
        .iter()
        .any(|suffix| tool.ends_with(suffix))
}

/// Servers whose only deferred tools are login stubs, sorted.
fn unconnected_servers<'a>(names: &[&'a str]) -> Vec<&'a str> {
    let mut tools_by_server: Vec<(&str, bool)> = Vec::new();
    for name in names {
        let server = server_of(name);
        let stub = is_login_stub(name);
        match tools_by_server
            .iter_mut()
            .find(|(known, _)| *known == server)
        {
            Some((_, all_stubs)) => *all_stubs &= stub,
            None => tools_by_server.push((server, stub)),
        }
    }
    let mut servers: Vec<&str> = tools_by_server
        .into_iter()
        .filter(|(server, all_stubs)| *server != BUILT_IN && *all_stubs)
        .map(|(server, _)| server)
        .collect();
    servers.sort_by(|a, b| py_str_cmp(a, b));
    servers
}

/// Deferred tools per server, and the servers that are listed but not connected.
pub fn deferred_summary(names: &KeySet) -> Result<DeferredSummary, Crash> {
    let texts = name_texts(names)?;
    let mut per_server = Counter::default();
    for name in &texts {
        per_server.add(Key::text(server_of(name)), 1);
    }
    let unconnected = unconnected_servers(&texts);
    let unconnected_tools = unconnected
        .iter()
        .map(|server| per_server.get(&Key::text(server)))
        .sum();
    let mut top = per_server.most_common();
    top.truncate(TOP_ITEMS);
    Ok(DeferredSummary {
        total: names.len(),
        unconnected_servers: unconnected.len(),
        unconnected_tools,
        per_server: top,
    })
}

#[cfg(test)]
mod tests {
    use super::{server_of, unconnected_servers};

    #[test]
    fn server_is_the_part_after_mcp() {
        assert_eq!(server_of("mcp__github__list"), "github");
        assert_eq!(server_of("mcp__x"), "built-in");
        assert_eq!(server_of("Read"), "built-in");
        assert_eq!(server_of("mcp_____x"), "");
    }

    #[test]
    fn a_server_with_only_login_stubs_is_unconnected() {
        let names = [
            "mcp__b__authenticate",
            "mcp__a__complete_authentication",
            "mcp__a__authenticate",
            "mcp__c__authenticate",
            "mcp__c__read",
            "Read",
        ];
        assert_eq!(unconnected_servers(&names), ["a", "b"]);
    }
}
