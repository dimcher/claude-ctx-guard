//! Finds the iTerm2 app bundle that owns a tty, so AppleScript talks to the right copy when several are installed.
use crate::log::log;
use ctx_guard_common::bounded::{run_capture, DEFAULT_TIMEOUT};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

const ITERM_EXECUTABLE_SUFFIX: &str = ".app/Contents/MacOS/iTerm2";
const ITERM_EXECUTABLE_TAIL: &str = "/Contents/MacOS/iTerm2";
const PROCESS_WALK_LIMIT: usize = 64;

const ITERM_PROBE_SCRIPT: &str = r#"
on run argv
  set ttyName to item 1 of argv
  set appPath to item 2 of argv
  if application appPath is not running then return "no"
  using terms from application "iTerm2"
    tell application appPath
      repeat with w in windows
        repeat with t in tabs of w
          repeat with s in sessions of t
            if tty of s is ttyName then return "yes"
          end repeat
        end repeat
      end repeat
    end tell
  end using terms from
  return "no"
end run
"#;

struct ProcessRow {
    parent: i64,
    tty: String,
    executable: String,
}

type ProcessTable = BTreeMap<i64, ProcessRow>;

#[derive(Debug, PartialEq)]
enum Route {
    Walk,
    Single,
    Probe,
    Unresolved,
    None,
}

impl Route {
    fn label(&self) -> &'static str {
        match self {
            Route::Walk => "walk",
            Route::Single => "single",
            Route::Probe => "probe",
            Route::Unresolved => "unresolved",
            Route::None => "none",
        }
    }

    fn is_logged(&self) -> bool {
        matches!(self, Route::Single | Route::Probe | Route::Unresolved)
    }
}

fn all_digits(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_digit())
}

fn next_token(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    (end > 0).then(|| (&text[..end], &text[end..]))
}

fn parse_process_row(line: &str) -> Option<(i64, ProcessRow)> {
    let (pid, rest) = next_token(line)?;
    let (parent, rest) = next_token(rest)?;
    let (tty, rest) = next_token(rest)?;
    let executable = rest.trim();
    if !all_digits(pid) || !all_digits(parent) || executable.is_empty() {
        return None;
    }
    Some((
        pid.parse().ok()?,
        ProcessRow {
            parent: parent.parse().ok()?,
            tty: tty.to_string(),
            executable: executable.to_string(),
        },
    ))
}

fn parse_process_table(output: &str) -> ProcessTable {
    output.lines().filter_map(parse_process_row).collect()
}

fn process_table() -> Option<ProcessTable> {
    let output = run_capture("ps", &["-axo", "pid=,ppid=,tty=,comm="], DEFAULT_TIMEOUT)?;
    Some(parse_process_table(&output))
}

fn iterm_bundle(executable: &str) -> Option<&str> {
    executable
        .ends_with(ITERM_EXECUTABLE_SUFFIX)
        .then(|| &executable[..executable.len() - ITERM_EXECUTABLE_TAIL.len()])
}

fn bundle_above(start: i64, table: &ProcessTable) -> Option<String> {
    let mut seen = HashSet::new();
    let mut pid = start;
    while pid > 1 && seen.len() < PROCESS_WALK_LIMIT && seen.insert(pid) {
        let row = table.get(&pid)?;
        if let Some(bundle) = iterm_bundle(&row.executable) {
            return Some(bundle.to_string());
        }
        pid = row.parent;
    }
    None
}

fn bundle_for_tty(table: &ProcessTable, tty: &str) -> Option<String> {
    let name = tty.strip_prefix("/dev/").unwrap_or(tty);
    table
        .iter()
        .filter(|(_, row)| row.tty == name)
        .find_map(|(pid, _)| bundle_above(*pid, table))
}

fn running_bundles(table: &ProcessTable) -> Vec<String> {
    let mut bundles: Vec<String> = table
        .values()
        .filter_map(|row| iterm_bundle(&row.executable).map(str::to_string))
        .collect();
    bundles.sort();
    bundles.dedup();
    bundles
}

fn bundle_has_tty(bundle: &str, tty: &str) -> bool {
    run_capture(
        "osascript",
        &["-e", ITERM_PROBE_SCRIPT, tty, bundle],
        DEFAULT_TIMEOUT,
    )
    .is_some_and(|answer| answer.trim() == "yes")
}

fn locate_bundle(tty: &str, table: &ProcessTable) -> (String, Route) {
    if let Some(walked) = bundle_for_tty(table, tty) {
        return (walked, Route::Walk);
    }
    let bundles = running_bundles(table);
    match bundles.len() {
        0 => (String::new(), Route::None),
        1 => (bundles[0].clone(), Route::Single),
        _ => match bundles.iter().find(|bundle| bundle_has_tty(bundle, tty)) {
            Some(found) => (found.clone(), Route::Probe),
            None => (String::new(), Route::Unresolved),
        },
    }
}

/// The iTerm2 bundle that owns tty, found by the parent walk, else the only running copy, else a read-only probe of each; empty when none is found.
pub fn iterm_app_path(tty: &str) -> String {
    let Some(table) = process_table() else {
        return String::new();
    };
    let (path, route) = locate_bundle(tty, &table);
    if route.is_logged() {
        log(json!({"result": "iterm-bundle", "via": route.label(), "app": path}));
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAIN: &str = "100 1 ?? /Users/a b/Applications/iTerm.app/Contents/MacOS/iTerm2\n\
        101 100 ?? /usr/libexec/iTermServer-x\n\
        102 101 ttys004 /usr/bin/login\n\
        103 102 ttys004 claude\n\
        200 1 ttys009 tmux\n\
        bad line\n";

    #[test]
    fn the_bundle_owning_the_tty_is_found_through_the_parent_chain() {
        let table = parse_process_table(CHAIN);
        assert_eq!(
            bundle_for_tty(&table, "/dev/ttys004").as_deref(),
            Some("/Users/a b/Applications/iTerm.app")
        );
    }

    #[test]
    fn a_tty_whose_chain_misses_iterm_has_no_bundle() {
        let table = parse_process_table(CHAIN);
        assert_eq!(bundle_for_tty(&table, "/dev/ttys009"), None);
        assert_eq!(bundle_for_tty(&table, "/dev/ttys777"), None);
    }

    #[test]
    fn a_parent_loop_ends() {
        let table = parse_process_table("5 6 ttys1 a\n6 5 ttys1 b\n");
        assert_eq!(bundle_for_tty(&table, "ttys1"), None);
    }

    #[test]
    fn a_broken_chain_uses_the_only_running_bundle() {
        let table = parse_process_table(
            "100 1 ?? /A/iTerm.app/Contents/MacOS/iTerm2\n102 999 ttys004 /usr/bin/login\n",
        );
        assert_eq!(
            locate_bundle("/dev/ttys004", &table),
            ("/A/iTerm.app".to_string(), Route::Single)
        );
    }

    #[test]
    fn no_running_bundle_means_none() {
        let table = parse_process_table("102 999 ttys004 /usr/bin/login\n");
        assert_eq!(
            locate_bundle("/dev/ttys004", &table),
            (String::new(), Route::None)
        );
    }

    #[test]
    fn running_bundles_are_sorted_and_unique() {
        let table = parse_process_table(
            "1 0 ?? /Z/iTerm.app/Contents/MacOS/iTerm2\n2 0 ?? /A/iTerm.app/Contents/MacOS/iTerm2\n3 0 ?? /A/iTerm.app/Contents/MacOS/iTerm2\n",
        );
        assert_eq!(running_bundles(&table), ["/A/iTerm.app", "/Z/iTerm.app"]);
    }

    #[test]
    fn processes_are_walked_in_pid_order() {
        let table = parse_process_table(
            "9 1 ttys1 /B/iTerm.app/Contents/MacOS/iTerm2\n3 1 ttys1 /A/iTerm.app/Contents/MacOS/iTerm2\n",
        );
        assert_eq!(
            bundle_for_tty(&table, "ttys1").as_deref(),
            Some("/A/iTerm.app")
        );
    }
}
