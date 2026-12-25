use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How far the process start time may drift from the file's `startedAt` and still be the same
/// process; the dashboard server uses the same limit.
const START_MATCH_SECONDS: f64 = 120.0;
/// A file that cannot be read or parsed may be half written for this long; after that it is
/// treated as left behind, so a stale bad file cannot keep the state stuck.
const MID_WRITE: Duration = Duration::from_secs(60);

/// Whether any Claude Code session is open right now, and how many.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sessions {
    Open(usize),
    NoneOpen,
    Unknown,
}

/// Start time in seconds since the epoch of each listed pid that runs; `None` when the check failed.
type StartTimes = Option<HashMap<u32, u64>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Live(u32),
    Gone,
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
struct SessionFile {
    pid: u32,
    started_secs: f64,
}

/// One `*.json` from the folder: its text (`None` when it could not be read) and how long ago
/// it was last written (`None` when that is not known).
#[derive(Clone, Debug, PartialEq)]
struct RawFile {
    text: Option<String>,
    age: Option<Duration>,
}

/// `~/.claude/sessions`, where Claude Code writes one `<pid>.json` per open session.
pub fn sessions_dir() -> Option<PathBuf> {
    claude_dir().map(|dir| dir.join("sessions"))
}

pub fn claude_dir() -> Option<PathBuf> {
    crate::proc::home_dir().map(|home| home.join(".claude"))
}

/// Read the session files and check each one's process. Blocking: run it off the async runtime.
pub fn check_sessions() -> Sessions {
    let Some(dir) = sessions_dir() else {
        return Sessions::Unknown;
    };
    match read_session_files(&dir) {
        Ok(files) => judge_files(&files, &live_start_times),
        Err(SessionsUnreadable) => Sessions::Unknown,
    }
}

fn judge_files(all: &[RawFile], start_times: &dyn Fn(&[u32]) -> StartTimes) -> Sessions {
    let raw: Vec<&RawFile> = all.iter().filter(|file| !is_headless_run(file)).collect();
    let files: Vec<Option<SessionFile>> = raw
        .iter()
        .map(|file| file.text.as_deref().and_then(parse_session))
        .collect();
    let pids: Vec<u32> = files.iter().flatten().map(|file| file.pid).collect();
    let starts = if pids.is_empty() {
        HashMap::new()
    } else {
        match start_times(&pids) {
            Some(starts) => starts,
            None => return Sessions::Unknown,
        }
    };
    combine(raw.iter().zip(&files).map(|(raw, file)| match file {
        Some(file) => judge_file(file, starts.get(&file.pid).copied()),
        None => bad_file_verdict(raw.age),
    }))
}

/// `claude -p` and other SDK runs write a session file too, marked with an `sdk-` entrypoint.
/// They are scripted runs, not sessions someone has open.
fn is_headless_run(file: &RawFile) -> bool {
    file.text
        .as_deref()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .and_then(|value| value.get("entrypoint")?.as_str().map(str::to_string))
        .is_some_and(|entrypoint| entrypoint.starts_with("sdk"))
}

fn bad_file_verdict(age: Option<Duration>) -> Verdict {
    match age {
        Some(age) if age < MID_WRITE => Verdict::Unknown,
        _ => Verdict::Gone,
    }
}

struct SessionsUnreadable;

/// Every `*.json` in the folder. A missing folder means no session was ever started here.
fn read_session_files(dir: &Path) -> Result<Vec<RawFile>, SessionsUnreadable> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(SessionsUnreadable),
    };
    let paths: Vec<PathBuf> = entries
        .map(|entry| entry.map(|e| e.path()).map_err(|_| SessionsUnreadable))
        .collect::<Result<_, _>>()?;
    Ok(paths
        .iter()
        .filter(|path| is_session_file(path))
        .filter_map(|path| read_file(path))
        .collect())
}

fn is_session_file(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "json")
}

/// `None` when the file vanished between listing and reading (a session that just closed).
fn read_file(path: &Path) -> Option<RawFile> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == ErrorKind::NotFound => return None,
        Err(_) => None,
    };
    Some(RawFile {
        text,
        age: file_age(path),
    })
}

fn file_age(path: &Path) -> Option<Duration> {
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    SystemTime::now().duration_since(modified).ok()
}

fn parse_session(text: &str) -> Option<SessionFile> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let pid = value.get("pid")?.as_u64().filter(|pid| *pid > 1)?;
    let started_ms = value.get("startedAt")?.as_f64()?;
    Some(SessionFile {
        pid: u32::try_from(pid).ok()?,
        started_secs: started_ms / 1000.0,
    })
}

fn judge_file(file: &SessionFile, process_start: Option<u64>) -> Verdict {
    match process_start {
        Some(start) if starts_match(start, file.started_secs) => Verdict::Live(file.pid),
        _ => Verdict::Gone,
    }
}

fn starts_match(process_start: u64, file_start: f64) -> bool {
    (process_start as f64 - file_start).abs() <= START_MATCH_SECONDS
}

/// A file being written (Unknown) next to a live one may leave the count one short for one check.
fn combine(verdicts: impl Iterator<Item = Verdict>) -> Sessions {
    let verdicts: Vec<Verdict> = verdicts.collect();
    let live = distinct_live(&verdicts);
    if live > 0 {
        Sessions::Open(live)
    } else if verdicts.contains(&Verdict::Unknown) {
        Sessions::Unknown
    } else {
        Sessions::NoneOpen
    }
}

fn distinct_live(verdicts: &[Verdict]) -> usize {
    verdicts
        .iter()
        .filter_map(|verdict| match verdict {
            Verdict::Live(pid) => Some(*pid),
            _ => None,
        })
        .collect::<HashSet<u32>>()
        .len()
}

/// Start times (seconds since the epoch) of the listed pids that are running.
/// Only those pids are refreshed, never the whole process table.
fn live_start_times(pids: &[u32]) -> StartTimes {
    let mut system = sysinfo::System::new().ok()?;
    let wanted: Vec<sysinfo::Pid> = pids
        .iter()
        .map(|pid| sysinfo::Pid::from_u32(*pid))
        .collect();
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&wanted),
        true,
        sysinfo::ProcessRefreshKind::nothing(),
    );
    Some(
        wanted
            .iter()
            .filter_map(|pid| {
                let process = system.process(*pid)?;
                // A reused pid can belong to any process; only a claude/node
                // command is the session. An empty name keeps the start-time
                // verdict, since the platform did not report one.
                let name = process.name().to_string_lossy().to_lowercase();
                if !name.is_empty()
                    && !name.contains("claude")
                    && !name.contains("node")
                    && !name.contains("ctx-guard")
                    && !name.contains("ctx_guard")
                {
                    return None;
                }
                Some((pid.as_u32(), process.start_time()))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const STARTED_MS: u64 = 1_797_704_523_170;
    const STARTED_SECS: u64 = STARTED_MS / 1000;

    fn file_text(pid: u32) -> String {
        format!(
            r#"{{"pid":{pid},"sessionId":"513f","startedAt":{STARTED_MS},"kind":"interactive","pidDomain":"darwin","status":"idle"}}"#
        )
    }

    fn raw(text: Option<&str>, age_secs: u64) -> RawFile {
        RawFile {
            text: text.map(str::to_string),
            age: Some(Duration::from_secs(age_secs)),
        }
    }

    fn good(pid: u32) -> RawFile {
        raw(Some(&file_text(pid)), 3600)
    }

    fn running(starts: &[(u32, u64)]) -> impl Fn(&[u32]) -> StartTimes + '_ {
        move |_| Some(starts.iter().copied().collect())
    }

    fn judge(files: &[RawFile], starts: &[(u32, u64)]) -> Sessions {
        judge_files(files, &running(starts))
    }

    #[test]
    fn a_good_file_is_parsed() {
        let file = parse_session(&file_text(27297)).unwrap();
        assert_eq!(file.pid, 27297);
        assert_eq!(file.started_secs, STARTED_MS as f64 / 1000.0);
    }

    #[test]
    fn corrupt_json_is_not_parsed() {
        assert_eq!(parse_session("{\"pid\": 12"), None);
        assert_eq!(parse_session("[]"), None);
    }

    #[test]
    fn a_file_without_pid_or_start_is_not_parsed() {
        assert_eq!(parse_session(r#"{"startedAt": 1797704523170}"#), None);
        assert_eq!(parse_session(r#"{"pid": 27297}"#), None);
        assert_eq!(parse_session(r#"{"pid": "27297", "startedAt": 1}"#), None);
        assert_eq!(parse_session(r#"{"pid": 1, "startedAt": 1}"#), None);
    }

    #[test]
    fn a_running_process_that_started_with_the_file_is_open() {
        assert_eq!(
            judge(&[good(27297)], &[(27297, STARTED_SECS + 1)]),
            Sessions::Open(1)
        );
    }

    #[test]
    fn a_dead_pid_means_none_open() {
        assert_eq!(judge(&[good(27297)], &[]), Sessions::NoneOpen);
    }

    #[test]
    fn a_reused_pid_that_started_much_later_means_none_open() {
        let files = [good(27297)];
        assert_eq!(
            judge(&files, &[(27297, STARTED_SECS + 121)]),
            Sessions::NoneOpen
        );
        assert_eq!(
            judge(&files, &[(27297, STARTED_SECS + 120)]),
            Sessions::Open(1)
        );
    }

    #[test]
    fn the_pid_domain_is_ignored() {
        let text = file_text(27297).replace("darwin", "linux");
        let files = [raw(Some(&text), 3600)];
        assert_eq!(judge(&files, &[(27297, STARTED_SECS)]), Sessions::Open(1));
        let bare = format!(r#"{{"pid":27297,"startedAt":{STARTED_MS}}}"#);
        assert_eq!(
            judge(&[raw(Some(&bare), 3600)], &[(27297, STARTED_SECS)]),
            Sessions::Open(1)
        );
    }

    fn with_entrypoint(pid: u32, entrypoint: &str) -> RawFile {
        let text = file_text(pid).replace(
            r#""kind""#,
            &format!(r#""entrypoint":"{entrypoint}","kind""#),
        );
        raw(Some(&text), 3600)
    }

    #[test]
    fn a_running_claude_p_run_is_not_counted() {
        assert_eq!(
            judge(
                &[with_entrypoint(27297, "sdk-cli")],
                &[(27297, STARTED_SECS)]
            ),
            Sessions::NoneOpen
        );
    }

    #[test]
    fn a_claude_p_run_beside_an_open_session_leaves_the_count_at_one() {
        let files = [
            with_entrypoint(27297, "sdk-ts"),
            with_entrypoint(27298, "cli"),
        ];
        let starts = [(27297, STARTED_SECS), (27298, STARTED_SECS)];
        assert_eq!(judge(&files, &starts), Sessions::Open(1));
    }

    #[test]
    fn a_session_with_another_entrypoint_is_counted() {
        let files = [with_entrypoint(27297, "claude-vscode")];
        assert_eq!(judge(&files, &[(27297, STARTED_SECS)]), Sessions::Open(1));
    }

    #[test]
    fn an_empty_folder_means_none_open() {
        assert_eq!(judge(&[], &[]), Sessions::NoneOpen);
    }

    #[test]
    fn a_new_corrupt_file_is_unknown_since_it_may_be_mid_write() {
        assert_eq!(judge(&[raw(Some("{oops"), 5)], &[]), Sessions::Unknown);
    }

    #[test]
    fn an_old_corrupt_file_counts_as_gone() {
        assert_eq!(judge(&[raw(Some("{oops"), 61)], &[]), Sessions::NoneOpen);
        let no_age = RawFile {
            text: Some("{oops".to_string()),
            age: None,
        };
        assert_eq!(judge(&[no_age], &[]), Sessions::NoneOpen);
    }

    #[test]
    fn an_unreadable_file_follows_the_same_age_rule() {
        assert_eq!(judge(&[raw(None, 5)], &[]), Sessions::Unknown);
        assert_eq!(judge(&[raw(None, 600)], &[]), Sessions::NoneOpen);
    }

    #[test]
    fn a_live_file_wins_over_a_new_corrupt_one() {
        let files = [raw(Some("{oops"), 5), good(27297)];
        assert_eq!(judge(&files, &[(27297, STARTED_SECS)]), Sessions::Open(1));
    }

    #[test]
    fn every_live_session_is_counted() {
        let files = [good(100), good(200), good(300)];
        let starts = [(100, STARTED_SECS), (200, STARTED_SECS)];
        assert_eq!(judge(&files, &starts), Sessions::Open(2));
    }

    #[test]
    fn two_files_with_the_same_pid_count_once() {
        let files = [good(100), good(100)];
        assert_eq!(judge(&files, &[(100, STARTED_SECS)]), Sessions::Open(1));
    }

    #[test]
    fn dead_pids_and_new_corrupt_files_do_not_add_to_the_count() {
        let files = [good(100), good(200), raw(Some("{oops"), 5)];
        assert_eq!(judge(&files, &[(100, STARTED_SECS)]), Sessions::Open(1));
    }

    #[test]
    fn a_failed_process_check_is_unknown() {
        assert_eq!(judge_files(&[good(27297)], &|_| None), Sessions::Unknown);
    }

    fn scratch_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ctxguard-sessions-{}-{}", name, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_json_files_are_read_and_a_missing_folder_is_empty() {
        let dir = scratch_dir("read");
        std::fs::write(dir.join("27297.json"), file_text(27297)).unwrap();
        std::fs::write(dir.join("27297.abc.key"), "secret").unwrap();
        let files = read_session_files(&dir).ok().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].text, Some(file_text(27297)));
        assert!(files[0].age.is_some_and(|age| age < MID_WRITE));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(read_session_files(&dir).ok().unwrap().is_empty());
    }

    #[test]
    fn this_test_process_is_found_with_its_start_time() {
        let pid = std::process::id();
        let starts = live_start_times(&[pid]).unwrap();
        assert!(starts.get(&pid).is_some_and(|start| *start > 0));
    }
}
