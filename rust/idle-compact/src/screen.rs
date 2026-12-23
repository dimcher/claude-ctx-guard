//! Judges whether the iTerm2 screen is safe to type `/compact` into, and drives iTerm2 through osascript.
use crate::bundle::iterm_app_path;
use crate::pyfmt::{first_chars, io_text, repr_str, rstrip, split_lines, strip, R};
use regex::Regex;
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const SCREEN_TAIL_LINES: usize = 14;
const PROMPT_LINE_LOG_CHARS: usize = 80;
const OSASCRIPT_TIMEOUT_SECONDS: u64 = 10;
const DIALOG_MARKERS: [&str; 7] = [
    "Esc to cancel",
    "Do you want",
    "Enter to select",
    "Enter to confirm",
    "-- NORMAL --",
    "reverse-i-search",
    "(esc to",
];
/// "↓ to manage" and the "◯ name" rows show this session's own running subagents, which have no counted pill.
const BUSY_PATTERN: &str =
    r"(?m)esc to interrupt|\d+ (agents?|shells?|tasks?|monitors?)\b|↓ to manage|^\s*◯ \S";
const AGENT_VIEW_PILL: &str = r"←\s*\d+ agents?\b";
const PROMPT_CHAR: &str = "❯";
const BOX_EDGE_CHAR: char = '─';
const PROMPT_HINT: &str = r#"^❯[ \x{a0}](?:Try "[^"]*"|Message @[^\s…]+…)$"#;

const ITERM_SCRIPT: &str = r#"
on run argv
  set ttyName to item 1 of argv
  set action to item 2 of argv
  set expectedPath to item 3 of argv
  set appPath to item 4 of argv
  if appPath is "" then set appPath to "iTerm2"
  if application appPath is not running then return "no-iterm"
  using terms from application "iTerm2"
  tell application appPath
    repeat with w in windows
      repeat with t in tabs of w
        repeat with s in sessions of t
          if tty of s is ttyName then
            set screenText to contents of s
            if action is "read" then return screenText
            set expected to my readExpected(expectedPath)
            considering case, white space and punctuation
              set unchanged to (screenText is expected)
            end considering
            if not unchanged then return "screen-changed"
            if action is "send" then
              tell s to write text "/compact"
              return "sent"
            end if
            return "same"
          end if
        end repeat
      end repeat
    end repeat
    return "no-match"
  end tell
  end using terms from
end run

on readExpected(expectedPath)
  try
    return read (POSIX file expectedPath) as «class utf8»
  on error
    return ""
  end try
end readExpected
"#;

fn universal_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn strip_osascript_newline(text: &str) -> String {
    text.strip_suffix('\n').unwrap_or(text).to_string()
}

fn command_text(tty: &str, action: &str, expected: &str, app_path: &str) -> String {
    let parts = [
        "osascript",
        "-e",
        ITERM_SCRIPT,
        tty,
        action,
        expected,
        app_path,
    ];
    format!(
        "[{}]",
        parts
            .iter()
            .map(|part| repr_str(part))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn read_all(mut stream: impl Read) -> Vec<u8> {
    let mut data = Vec::new();
    let _ = stream.read_to_end(&mut data);
    data
}

/// The expected screen handed to osascript as a temporary file, since a long scrollback would overflow the
/// argument limit. A read compares nothing and gets an empty path. The file goes away when this drops.
struct ExpectedScreen {
    path: Option<PathBuf>,
}

impl ExpectedScreen {
    fn create(action: &str, expected: &str) -> R<Self> {
        if action == "read" {
            return Ok(Self { path: None });
        }
        let path = unique_screen_path();
        write_private(&path, expected.as_bytes())
            .map_err(|error| io_text(&error, &path.to_string_lossy()))?;
        Ok(Self { path: Some(path) })
    }

    fn arg(&self) -> String {
        self.path
            .as_ref()
            .map_or_else(String::new, |path| path.to_string_lossy().into_owned())
    }
}

impl Drop for ExpectedScreen {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
        }
    }
}

fn unique_screen_path() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    std::env::temp_dir().join(format!(
        "idle-compact-screen-{}-{}",
        std::process::id(),
        nanos
    ))
}

fn write_private(path: &PathBuf, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)
}

fn collect_output(tty: &str, action: &str, expected: &str, app_path: &str) -> R<String> {
    let screen = ExpectedScreen::create(action, expected)?;
    let path_arg = screen.arg();
    let mut child = Command::new("osascript")
        .args(["-e", ITERM_SCRIPT, tty, action, &path_arg, app_path])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| io_text(&error, "osascript"))?;
    let stdout = child.stdout.take();
    let reader = thread::spawn(move || stdout.map(read_all).unwrap_or_default());
    wait_or_kill(&mut child, [tty, action, &path_arg, app_path])?;
    let bytes = reader.join().unwrap_or_default();
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn wait_or_kill(child: &mut std::process::Child, call: [&str; 4]) -> R<()> {
    let deadline = Instant::now() + Duration::from_secs(OSASCRIPT_TIMEOUT_SECONDS);
    loop {
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "Command '{}' timed out after {} seconds",
                command_text(call[0], call[1], call[2], call[3]),
                OSASCRIPT_TIMEOUT_SECONDS
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Runs one iTerm2 action (read, check or send). The tty travels as argv and the expected screen as a temporary
/// file named in argv, never in the script text, and check and send compare the live screen with `expected`
/// inside the same AppleScript call.
pub fn run_iterm(tty: &str, action: &str, expected: &str) -> R<String> {
    let app_path = iterm_app_path(tty);
    let text = universal_newlines(&collect_output(tty, action, expected, &app_path)?);
    Ok(strip_osascript_newline(&text))
}

pub fn is_timeout(error: &str) -> bool {
    error.starts_with("Command '") && error.contains("' timed out after ")
}

pub fn screen_tail(screen: &str) -> Vec<String> {
    let mut lines: Vec<String> = split_lines(screen)
        .into_iter()
        .map(|line| rstrip(line).to_string())
        .collect();
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    let skip = lines.len().saturating_sub(SCREEN_TAIL_LINES);
    lines.split_off(skip)
}

fn has_dialog(lines: &[String]) -> bool {
    let text = lines.join("\n");
    DIALOG_MARKERS.iter().any(|marker| text.contains(marker))
}

fn prompt_lines(lines: &[String]) -> Vec<&str> {
    lines
        .iter()
        .map(|line| strip(line))
        .filter(|line| line.starts_with(PROMPT_CHAR))
        .collect()
}

fn prompt_is_empty(lines: &[String]) -> bool {
    lines
        .iter()
        .rposition(|line| strip(line).starts_with(PROMPT_CHAR))
        .is_some_and(|row| shows_no_typed_text(strip(&lines[row])) && fills_its_box(lines, row))
}

/// Typed text is indented, so only the input box itself draws a line from the first column.
fn is_box_edge(line: &str) -> bool {
    line.starts_with(BOX_EDGE_CHAR)
}

/// True when the prompt on this row is all the input box holds. A draft of several lines can end in a line that
/// looks like an empty prompt. A screen with no edge below the prompt has no box to check.
fn fills_its_box(lines: &[String], row: usize) -> bool {
    let below = &lines[row + 1..];
    match below.iter().position(|line| is_box_edge(line)) {
        None => true,
        Some(edge) => {
            row > 0
                && is_box_edge(&lines[row - 1])
                && below[..edge].iter().all(|line| strip(line).is_empty())
        }
    }
}

/// An empty prompt shows a grey hint, `Try "how does <filepath> work?"` or, with an agent selected,
/// `Message @<agent>…`; neither is typed text.
fn shows_no_typed_text(prompt: &str) -> bool {
    prompt == PROMPT_CHAR || Regex::new(PROMPT_HINT).is_ok_and(|hint| hint.is_match(prompt))
}

/// The footer's "← N agents" pill counts other sessions on the machine, not this one's work.
fn work_text(lines: &[String]) -> String {
    let joined = lines.join("\n");
    match Regex::new(AGENT_VIEW_PILL) {
        Ok(pill) => pill.replace_all(&joined, "").into_owned(),
        Err(_) => joined,
    }
}

fn has_background_work(lines: &[String]) -> bool {
    Regex::new(BUSY_PATTERN).is_ok_and(|pattern| pattern.is_match(&work_text(lines)))
}

fn busy_match(lines: &[String]) -> String {
    Regex::new(BUSY_PATTERN)
        .ok()
        .and_then(|pattern| {
            pattern
                .find(&work_text(lines))
                .map(|found| found.as_str().to_string())
        })
        .unwrap_or_default()
}

fn last_prompt_line(lines: &[String]) -> String {
    prompt_lines(lines)
        .last()
        .map_or_else(String::new, |last| first_chars(last, PROMPT_LINE_LOG_CHARS))
}

fn screen_unsafe_reason(lines: &[String]) -> Option<&'static str> {
    if !prompt_is_empty(lines) {
        return Some("prompt-not-empty");
    }
    if has_dialog(lines) {
        return Some("dialog");
    }
    if has_background_work(lines) {
        return Some("background-work");
    }
    None
}

pub fn screen_check(screen: &str) -> (Option<&'static str>, String) {
    let lines = screen_tail(screen);
    (screen_unsafe_reason(&lines), last_prompt_line(&lines))
}

fn unsafe_details(screen: &str, reason: &str, prompt_line: String) -> Value {
    let mut details = json!({"failed_check": reason, "last_prompt_line": prompt_line});
    if reason == "background-work" {
        details["busy_match"] = Value::String(busy_match(&screen_tail(screen)));
    }
    details
}

fn shadow_mode() -> bool {
    std::env::var("IDLE_COMPACT").is_ok_and(|value| value == "shadow")
}

fn send_or_shadow(tty: &str, screen: &str) -> R<String> {
    if shadow_mode() {
        return Ok("would-send".to_string());
    }
    Ok(strip(&run_iterm(tty, "send", screen)?).to_string())
}

/// The result text and the extra log fields of one compact attempt.
pub fn attempt_compact(tty: &str) -> R<(String, Value)> {
    let screen = run_iterm(tty, "read", "")?;
    match screen_check(&screen) {
        (None, _) => Ok((send_or_shadow(tty, &screen)?, json!({}))),
        (Some(reason), prompt_line) => Ok((
            "screen-not-safe".to_string(),
            unsafe_details(&screen, reason, prompt_line),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason(screen: &str) -> Option<&'static str> {
        screen_check(screen).0
    }

    const SAMPLES: &str = include_str!("../../../tests/fixtures/idle-compact-screens.json");

    fn sample_screen(sample: &Value) -> String {
        let lines = sample["screen"]
            .as_array()
            .expect("screen is a list of lines");
        lines
            .iter()
            .map(|line| line.as_str().expect("line is text"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn only_the_osascript_timeout_text_is_a_timeout() {
        let timeout = "Command '[osascript]' timed out after 20 seconds";
        assert!(is_timeout(timeout));
        assert!(!is_timeout("osascript: No such file or directory"));
    }

    #[test]
    fn every_shared_screen_sample_gets_its_verdict() {
        let samples: Value = serde_json::from_str(SAMPLES).expect("samples parse");
        let wrong: Vec<String> = samples
            .as_array()
            .expect("samples are a list")
            .iter()
            .filter_map(wrong_verdict)
            .collect();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    fn wrong_verdict(sample: &Value) -> Option<String> {
        let verdict = reason(&sample_screen(sample)).unwrap_or("safe");
        let expected = sample["expected"].as_str().expect("expected is text");
        (verdict != expected)
            .then(|| format!("{}: got {verdict}, expected {expected}", sample["name"]))
    }

    #[test]
    fn last_prompt_line_is_cut_at_eighty_code_points() {
        let screen = format!("❯ {}", "é".repeat(100));
        assert_eq!(screen_check(&screen).1.chars().count(), 80);
    }

    #[test]
    fn screen_tail_drops_trailing_blank_lines() {
        assert_eq!(screen_tail("a  \nb\n\n  \n"), vec!["a", "b"]);
    }

    #[test]
    fn osascript_output_gets_universal_newlines_and_one_newline_stripped() {
        assert_eq!(
            strip_osascript_newline(&universal_newlines("a\r\nb\r\n")),
            "a\nb"
        );
    }
}
